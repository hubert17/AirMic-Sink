use airmic_protocol::{IceServerEntry, TurnConfig, TurnProvider, default_stun_servers};
use anyhow::{Result, bail};
use serde::Deserialize;
use std::time::Duration;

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

/// Resolves ICE servers for both desktop receiver and mobile browser.
/// Always includes free STUN servers (`stun.cloudflare.com:3478` + `stun.l.google.com:19302`).
/// When Cloudflare Realtime TURN is configured, mints short-lived TURN credentials server-side
/// so the API token never leaves the host Mac.
pub async fn resolve_ice_servers(
    turn: &TurnConfig,
    turn_secret: &str,
) -> Vec<IceServerEntry> {
    let mut servers = default_stun_servers();
    if !turn.enabled {
        return servers;
    }

    match &turn.provider {
        Some(TurnProvider::CloudflareRealtime { key_id })
            if !key_id.trim().is_empty() && !turn_secret.trim().is_empty() =>
        {
            match fetch_cloudflare_turn_credentials(key_id.trim(), turn_secret.trim()).await {
                Ok(mut cf_servers) => {
                    servers.append(&mut cf_servers);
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
                    Some(turn_secret.to_string())
                },
            });
        }
        _ => {}
    }

    servers
}

async fn fetch_cloudflare_turn_credentials(
    key_id: &str,
    api_token: &str,
) -> Result<Vec<IceServerEntry>> {
    let url = format!(
        "https://rtc.live.cloudflare.com/v1/turn/keys/{key_id}/credentials/generate-ice-servers"
    );
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(6))
        .build()?;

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
