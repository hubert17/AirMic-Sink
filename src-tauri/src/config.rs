use airmic_audio::DspSettings;
use airmic_protocol::TurnConfig;
use directories::BaseDirs;
use rand::Rng;
use serde::{Deserialize, Serialize};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct PersistedConfig {
    pub server_port: u16,
    pub bind_all_interfaces: bool,
    pub public_tunnel_url: String,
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
            auto_start_server: true,
            has_saved_routing: false,
            output_sink_uid: None,
            input_capture_uid: None,
            output_gain_pct: 100.0,
            dsp: DspSettings::default(),
            turn: TurnConfig::default(),
            global_mute_shortcut: "CommandOrControl+Shift+M".to_string(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct PersistedSecrets {
    pub stream_passcode: String,
    pub turn_secret: String,
}

impl Default for PersistedSecrets {
    fn default() -> Self {
        Self {
            stream_passcode: generate_passcode(),
            turn_secret: String::new(),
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
        let dir = base
            .home_dir()
            .join("Library")
            .join("Application Support")
            .join("AirMic");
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
    let path = app_support_dir().join("config.json");
    if let Ok(json) = serde_json::to_string_pretty(cfg) {
        let _ = fs::write(path, json);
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
    let path = app_support_dir().join(".secrets.json");
    if let Ok(json) = serde_json::to_string_pretty(secrets)
        && fs::write(&path, json.as_bytes()).is_ok()
    {
        let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
    }
}
