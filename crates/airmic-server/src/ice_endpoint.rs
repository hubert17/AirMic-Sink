use airmic_protocol::{IceServerEntry, TurnConfig, TurnProvider, default_stun_servers};
use anyhow::{Result, bail};
use parking_lot::{Mutex, RwLock};
use serde::Deserialize;
use std::time::{Duration, Instant};

const CF_CACHE_TTL: Duration = Duration::from_secs(12 * 3600);

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CfTurnResponse {
    ice_servers: Option<CfIceServerOrVec>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum CfIceServerOrVec {
    One(IceServerEntry),
    Many(Vec<IceServerEntry>),
}

struct CachedIce {
    servers: Vec<IceServerEntry>,
    expires_at: Instant,
}

/// Shared ICE/TURN resolver with a single atomic `(TurnConfig, secret)` lock,
/// reusable HTTP client, and 12h credential caching for Cloudflare Realtime TURN.
pub struct IceServerResolver {
    turn_state: RwLock<(TurnConfig, String)>,
    cache: Mutex<Option<CachedIce>>,
    http: reqwest::Client,
    include_default_stun: bool,
}

impl IceServerResolver {
    pub fn new(turn: TurnConfig, turn_secret: String) -> Self {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(6))
            .build()
            .unwrap_or_default();
        Self {
            turn_state: RwLock::new((turn, turn_secret)),
            cache: Mutex::new(None),
            http,
            include_default_stun: true,
        }
    }

    pub fn new_offline_empty() -> Self {
        Self {
            turn_state: RwLock::new((TurnConfig::default(), String::new())),
            cache: Mutex::new(None),
            http: reqwest::Client::new(),
            include_default_stun: false,
        }
    }

    pub fn update_turn(&self, turn: TurnConfig, turn_secret: String) {
        *self.turn_state.write() = (turn, turn_secret);
        *self.cache.lock() = None;
    }

    pub async fn resolve(&self) -> Vec<IceServerEntry> {
        let (turn, turn_secret) = self.turn_state.read().clone();
        if !turn.enabled {
            return if self.include_default_stun {
                default_stun_servers()
            } else {
                Vec::new()
            };
        }

        if let Some(TurnProvider::CloudflareRealtime { .. }) = &turn.provider {
            let now = Instant::now();
            if let Some(cached) = self.cache.lock().as_ref()
                && now < cached.expires_at
            {
                return cached.servers.clone();
            }
        }

        let mut servers = default_stun_servers();
        match &turn.provider {
            Some(TurnProvider::CloudflareRealtime { key_id })
                if !key_id.trim().is_empty() && !turn_secret.trim().is_empty() =>
            {
                match fetch_cloudflare_turn_credentials(&self.http, key_id.trim(), turn_secret.trim())
                    .await
                {
                    Ok(mut cf_servers) => {
                        servers.append(&mut cf_servers);
                        *self.cache.lock() = Some(CachedIce {
                            servers: servers.clone(),
                            expires_at: Instant::now() + CF_CACHE_TTL,
                        });
                    }
                    Err(err) => {
                        tracing::warn!("Failed minting Cloudflare Realtime TURN credentials: {err}");
                    }
                }
            }
            Some(TurnProvider::Custom { urls, username })
                if !urls.is_empty() && !username.trim().is_empty() =>
            {
                servers.push(IceServerEntry {
                    urls: urls.clone(),
                    username: Some(username.clone()),
                    credential: if turn_secret.trim().is_empty() {
                        None
                    } else {
                        Some(turn_secret)
                    },
                });
            }
            _ => {}
        }

        servers
    }
}

/// Resolves ICE servers for both desktop receiver and mobile browser.
/// Always includes free STUN servers (`stun.cloudflare.com:3478` + `stun.l.google.com:19302`).
pub async fn resolve_ice_servers(turn: &TurnConfig, turn_secret: &str) -> Vec<IceServerEntry> {
    let resolver = IceServerResolver::new(turn.clone(), turn_secret.to_string());
    resolver.resolve().await
}

pub fn validate_cf_key_id(key_id: &str) -> Result<()> {
    if key_id.is_empty()
        || key_id.len() > 128
        || !key_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        bail!("Invalid Cloudflare TURN key_id format");
    }
    Ok(())
}

async fn fetch_cloudflare_turn_credentials(
    client: &reqwest::Client,
    key_id: &str,
    api_token: &str,
) -> Result<Vec<IceServerEntry>> {
    validate_cf_key_id(key_id)?;
    let url = format!(
        "https://rtc.live.cloudflare.com/v1/turn/keys/{key_id}/credentials/generate-ice-servers"
    );

    let resp = client
        .post(&url)
        .bearer_auth(api_token)
        .json(&serde_json::json!({ "ttl": 86400 }))
        .send()
        .await?;

    if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        bail!("Cloudflare TURN API returned {status}: {body}");
    }

    let parsed: CfTurnResponse = resp.json().await?;
    let list = match parsed.ice_servers {
        Some(CfIceServerOrVec::One(single)) => vec![single],
        Some(CfIceServerOrVec::Many(many)) => many,
        None => Vec::new(),
    };
    Ok(list)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_path_injection_in_cloudflare_key_id() {
        assert!(validate_cf_key_id("abc_123-XYZ").is_ok());
        assert!(validate_cf_key_id("").is_err());
        assert!(validate_cf_key_id("../other").is_err());
        assert!(validate_cf_key_id("abc?foo=bar").is_err());
        assert!(validate_cf_key_id("abc/def").is_err());
    }
}
