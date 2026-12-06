use airmic_audio::DspSettings;
use airmic_protocol::TurnConfig;
use directories::BaseDirs;
use rand::Rng;
use serde::{Deserialize, Serialize};
use std::fs;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TunnelMode {
    #[default]
    External,
    ManagedToken,
    QuickTunnel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TunnelProtocol {
    #[default]
    Auto,
    Quic,
    Http2,
}

impl TunnelProtocol {
    pub fn as_cli_arg(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Quic => "quic",
            Self::Http2 => "http2",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct PersistedConfig {
    pub server_port: u16,
    pub bind_all_interfaces: bool,
    pub public_tunnel_url: String,
    pub tunnel_mode: TunnelMode,
    pub tunnel_protocol: TunnelProtocol,
    pub auto_start_tunnel: bool,
    pub auto_start_server: bool,
    pub has_saved_routing: bool,
    pub output_sink_uid: Option<String>,
    pub input_capture_uid: Option<String>,
    pub output_gain_pct: f32,
    pub dsp: DspSettings,
    pub turn: TurnConfig,
    pub global_mute_shortcut: String,
}

impl Default for PersistedConfig {
    fn default() -> Self {
        Self {
            server_port: 8443,
            bind_all_interfaces: false,
            public_tunnel_url: String::new(),
            tunnel_mode: TunnelMode::External,
            tunnel_protocol: TunnelProtocol::Auto,
            auto_start_tunnel: true,
            auto_start_server: true,
            has_saved_routing: false,
            output_sink_uid: None,
            input_capture_uid: None,
            output_gain_pct: 100.0,
            dsp: DspSettings::default(),
            turn: TurnConfig::default(),
            #[cfg(target_os = "windows")]
            global_mute_shortcut: "Ctrl+Alt+M".to_string(),
            #[cfg(not(target_os = "windows"))]
            global_mute_shortcut: "CommandOrControl+Shift+M".to_string(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct PersistedSecrets {
    pub stream_passcode: String,
    pub turn_secret: String,
    pub cloudflare_tunnel_token: String,
}

impl Default for PersistedSecrets {
    fn default() -> Self {
        Self {
            stream_passcode: generate_passcode(),
            turn_secret: String::new(),
            cloudflare_tunnel_token: String::new(),
        }
    }
}

pub fn generate_passcode() -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    let mut rng = rand::thread_rng();
    let mut code = String::with_capacity(9);
    for i in 0..8 {
        if i == 4 {
            code.push('-');
        }
        let idx = rng.gen_range(0..ALPHABET.len());
        code.push(ALPHABET[idx] as char);
    }
    code
}

pub fn app_support_dir() -> PathBuf {
    if let Some(base) = BaseDirs::new() {
        #[cfg(target_os = "macos")]
        let dir = base
            .home_dir()
            .join("Library")
            .join("Application Support")
            .join("AirMic");
        #[cfg(not(target_os = "macos"))]
        let dir = base.config_dir().join("AirMic");
        let _ = fs::create_dir_all(&dir);
        return dir;
    }
    let fallback = std::env::temp_dir().join("AirMic");
    let _ = fs::create_dir_all(&fallback);
    fallback
}

pub fn load_config() -> PersistedConfig {
    let path = app_support_dir().join("config.json");
    match fs::read_to_string(path) {
        Ok(raw) => serde_json::from_str(&raw).unwrap_or_default(),
        Err(_) => PersistedConfig::default(),
    }
}

pub fn save_config(cfg: &PersistedConfig) {
    let dir = app_support_dir();
    let path = dir.join("config.json");
    let tmp_path = dir.join("config.json.tmp");
    if let Ok(json) = serde_json::to_string_pretty(cfg)
        && fs::write(&tmp_path, json.as_bytes()).is_ok()
    {
        let _ = fs::rename(&tmp_path, &path);
    }
}

pub fn load_or_create_secrets() -> PersistedSecrets {
    let path = app_support_dir().join(".secrets.json");
    if let Ok(raw) = fs::read_to_string(&path)
        && let Ok(mut parsed) = serde_json::from_str::<PersistedSecrets>(&raw)
    {
        if parsed.stream_passcode.trim().is_empty() {
            parsed.stream_passcode = generate_passcode();
            save_secrets(&parsed);
        }
        return parsed;
    }
    let fresh = PersistedSecrets::default();
    save_secrets(&fresh);
    fresh
}

pub fn save_secrets(secrets: &PersistedSecrets) {
    let dir = app_support_dir();
    let path = dir.join(".secrets.json");
    let tmp_path = dir.join(".secrets.json.tmp");
    if let Ok(json) = serde_json::to_string_pretty(secrets)
        && fs::write(&tmp_path, json.as_bytes()).is_ok()
    {
        #[cfg(unix)]
        let _ = fs::set_permissions(&tmp_path, fs::Permissions::from_mode(0o600));
        let _ = fs::rename(&tmp_path, &path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corrupt_config_json_falls_back_to_default() {
        let parsed: PersistedConfig = serde_json::from_str("{not valid json").unwrap_or_default();
        assert_eq!(parsed.server_port, 8443);
        assert!(parsed.auto_start_server);
        assert_eq!(parsed.tunnel_mode, TunnelMode::External);
        assert_eq!(parsed.tunnel_protocol, TunnelProtocol::Auto);
        assert!(parsed.auto_start_tunnel);
    }

    #[test]
    fn legacy_config_and_secrets_deserialize_with_tunnel_defaults() {
        let legacy_cfg = r#"{"serverPort":9000,"bindAllInterfaces":true,"publicTunnelUrl":"https://mic.example.com"}"#;
        let parsed_cfg: PersistedConfig = serde_json::from_str(legacy_cfg).unwrap();
        assert_eq!(parsed_cfg.server_port, 9000);
        assert!(parsed_cfg.bind_all_interfaces);
        assert_eq!(parsed_cfg.tunnel_mode, TunnelMode::External);
        assert_eq!(parsed_cfg.tunnel_protocol, TunnelProtocol::Auto);
        assert!(parsed_cfg.auto_start_tunnel);

        let legacy_sec = r#"{"streamPasscode":"ABCD-1234","turnSecret":"secret"}"#;
        let parsed_sec: PersistedSecrets = serde_json::from_str(legacy_sec).unwrap();
        assert_eq!(parsed_sec.stream_passcode, "ABCD-1234");
        assert_eq!(parsed_sec.turn_secret, "secret");
        assert!(parsed_sec.cloudflare_tunnel_token.is_empty());
    }
}
