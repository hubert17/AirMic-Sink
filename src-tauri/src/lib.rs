mod config;
mod logging;
mod tray;
mod tunnel;

use airmic_audio::platform::{
    DeviceChangeWatcher, audio_input_permission_status, check_driver_setup_status_from_devices,
    create_virtual_sink, create_virtual_source, enumerate_virtual_devices,
    install_virtual_driver as install_platform_driver, missing_virtual_sink_message,
    request_audio_input_permission, sanitize_routing_selection, select_default_routing,
    virtual_driver_download_url,
};
use airmic_audio::test_tone::SineWaveTestRunner;
use airmic_audio::{
    AudioInputPermissionStatus, AudioRuntimeControls, DriverSetupStatus, DspSettings,
    VirtualAudioDevice,
};
use airmic_protocol::{ReceiverTelemetrySnapshot, TurnConfig};
use airmic_rtc::{
    ReceiverEngineConfig, ReceiverEngineHandle, SessionState, build_telemetry_snapshot,
};
use airmic_server::ws_hub::InProcessSignalingBridge;
use airmic_server::{EmbeddedServerHandle, ServerConfig};
use config::{
    PersistedConfig, PersistedSecrets, TunnelMode, TunnelProtocol, app_support_dir,
    generate_passcode, load_config, load_or_create_secrets, save_config, save_secrets,
};
use logging::{LogBuffer, UiLogEntry, init_logging};
use parking_lot::Mutex;
use serde::Serialize;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager, WindowEvent};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, ShortcutState};
use tauri_plugin_opener::OpenerExt;
use tunnel::{TunnelManager, TunnelRuntimeSnapshot, normalize_tunnel_token};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppStateSnapshot {
    pub server_running: bool,
    pub server_addr: String,
    pub server_error: Option<String>,
    pub session_status: String,
    pub active_preset: Option<String>,
    pub muted: bool,
    pub test_tone_active: bool,
    pub config: PersistedConfig,
    pub stream_passcode: String,
    pub has_turn_secret: bool,
    pub has_tunnel_token: bool,
    pub magic_link: String,
    pub orbstack_origin: String,
    pub tunnel: TunnelRuntimeSnapshot,
    pub virtual_devices: Vec<VirtualAudioDevice>,
    pub driver_status: DriverSetupStatus,
    pub mic_permission: AudioInputPermissionStatus,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TelemetryEventPayload {
    pub session_status: String,
    pub server_running: bool,
    pub muted: bool,
    pub has_upstream: bool,
    pub telemetry: ReceiverTelemetrySnapshot,
}

pub struct AppState {
    pub controls: Arc<AudioRuntimeControls>,
    pub config: Mutex<PersistedConfig>,
    pub secrets: Mutex<PersistedSecrets>,
    pub virtual_devices: Mutex<Vec<VirtualAudioDevice>>,
    pub logs: LogBuffer,
    pub logs_dir: PathBuf,
    pub tunnel: Arc<TunnelManager>,
    server_handle: tokio::sync::Mutex<Option<EmbeddedServerHandle>>,
    rtc_handle: Mutex<Option<ReceiverEngineHandle>>,
    sine_test: Mutex<Option<SineWaveTestRunner>>,
    last_server_error: Mutex<Option<String>>,
    saved_vertical_bounds: Mutex<Option<(i32, u32)>>,
}

impl AppState {
    pub fn is_server_running(&self) -> bool {
        self.server_handle
            .try_lock()
            .map(|g| g.is_some())
            .unwrap_or(true)
    }

    pub fn stop_440hz_test(&self) {
        if let Some(mut runner) = self.sine_test.lock().take() {
            runner.stop();
        }
    }

    pub fn effective_tunnel_url(&self) -> String {
        let cfg = self.config.lock().clone();
        let tunnel = self.tunnel.snapshot();
        match cfg.tunnel_mode {
            TunnelMode::QuickTunnel => tunnel.active_url.unwrap_or_default(),
            TunnelMode::ManagedToken => {
                let configured = cfg.public_tunnel_url.trim();
                if !configured.is_empty() {
                    configured.to_string()
                } else {
                    tunnel.active_url.unwrap_or_default()
                }
            }
            TunnelMode::External => cfg.public_tunnel_url.trim().to_string(),
        }
    }

    pub async fn start_server(&self) -> Result<(), String> {
        let mut srv_guard = self.server_handle.lock().await;
        if srv_guard.is_some() {
            return Ok(());
        }

        self.stop_440hz_test();
        *self.last_server_error.lock() = None;

        let cfg = self.config.lock().clone();
        let secrets = self.secrets.lock().clone();
        let effective_url = self.effective_tunnel_url();

        let Some(output_uid) = cfg.output_sink_uid.clone() else {
            let msg = missing_virtual_sink_message().to_string();
            *self.last_server_error.lock() = Some(msg.clone());
            return Err(msg);
        };

        let (bridge, sig_rx) = InProcessSignalingBridge::new();
        let bridge = Arc::new(bridge);

        let srv = EmbeddedServerHandle::start(
            ServerConfig {
                port: cfg.server_port,
                bind_all_interfaces: cfg.bind_all_interfaces,
                public_tunnel_url: effective_url,
                passcode: secrets.stream_passcode.clone(),
                turn: cfg.turn.clone(),
                turn_secret: secrets.turn_secret.clone(),
            },
            bridge.clone(),
        )
        .await
        .map_err(|e| {
            let msg = format!("Failed starting server on port {}: {e}", cfg.server_port);
            *self.last_server_error.lock() = Some(msg.clone());
            msg
        })?;

        let ctrl_for_sink = self.controls.clone();
        let ctrl_for_src = self.controls.clone();
        let rtc = ReceiverEngineHandle::start(
            bridge,
            sig_rx,
            self.controls.clone(),
            ReceiverEngineConfig {
                output_sink_uid: Some(output_uid),
                input_capture_uid: cfg.input_capture_uid.clone(),
                logs_dir: self.logs_dir.clone(),
                ice_resolver: srv.ice_resolver(),
                sink_factory: Arc::new(move |_| Ok(create_virtual_sink(ctrl_for_sink.clone()))),
                source_factory: Some(Arc::new(move |_| {
                    Ok(create_virtual_source(ctrl_for_src.clone()))
                })),
            },
        );

        *self.rtc_handle.lock() = Some(rtc);
        *srv_guard = Some(srv);
        drop(srv_guard);

        if cfg.tunnel_mode != TunnelMode::External
            && cfg.auto_start_tunnel
            && !self.tunnel.is_active()
        {
            let has_bin = self.tunnel.has_binary_installed();
            let token_opt = if cfg.tunnel_mode == TunnelMode::ManagedToken {
                let t = secrets.cloudflare_tunnel_token.trim().to_string();
                if t.is_empty() { None } else { Some(t) }
            } else {
                None
            };

            if !has_bin {
                tracing::info!(
                    "Cloudflare tunnel auto-start skipped: cloudflared is not installed yet. Open Pair / Tunnel to download and start it."
                );
            } else if cfg.tunnel_mode == TunnelMode::ManagedToken && token_opt.is_none() {
                tracing::warn!(
                    "Cloudflare tunnel auto-start skipped: no Cloudflare Tunnel Token is saved."
                );
            } else if let Err(err) = self
                .tunnel
                .start(cfg.tunnel_mode, cfg.tunnel_protocol, cfg.server_port, token_opt)
                .await
            {
                tracing::warn!("Cloudflare tunnel auto-start failed: {err}");
            }
        }
        Ok(())
    }

    pub async fn stop_server(&self) {
        *self.last_server_error.lock() = None;
        self.tunnel.stop().await;
        let rtc_opt = self.rtc_handle.lock().take();
        if let Some(rtc) = rtc_opt {
            rtc.shutdown().await;
        }
        let srv_opt = self.server_handle.lock().await.take();
        if let Some(srv) = srv_opt {
            srv.shutdown().await;
        }
        self.controls.reset_session_stats();
    }

    pub fn telemetry_payload(&self) -> TelemetryEventPayload {
        let server_running = self.is_server_running();
        let (session_status, rtt_ms, ice_type, has_upstream) = match self.rtc_handle.lock().as_ref() {
            Some(rtc) => {
                let status = match rtc.state() {
                    SessionState::Stopped => "Stopped".to_string(),
                    SessionState::WaitingForClient => "Waiting for Phone".to_string(),
                    SessionState::Connected(p) => format!("Streaming · {}", p.label()),
                };
                (
                    status,
                    rtc.current_rtt_ms(),
                    rtc.current_ice_type(),
                    rtc.has_upstream(),
                )
            }
            None => (
                if server_running {
                    "Waiting for Phone".to_string()
                } else {
                    "Idle".to_string()
                },
                0.0,
                "unknown".to_string(),
                false,
            ),
        };

        TelemetryEventPayload {
            session_status,
            server_running,
            muted: self.controls.is_mute_incoming(),
            has_upstream,
            telemetry: build_telemetry_snapshot(&self.controls, rtt_ms, ice_type),
        }
    }

    pub fn snapshot(&self) -> AppStateSnapshot {
        let cfg = self.config.lock().clone();
        let secrets = self.secrets.lock().clone();
        let devices = self.virtual_devices.lock().clone();

        let (server_running, server_addr) = match self.server_handle.try_lock() {
            Ok(guard) => match guard.as_ref() {
                Some(srv) => (true, format!("http://{}", srv.local_addr)),
                None => (
                    false,
                    format!(
                        "http://{}:{}",
                        if cfg.bind_all_interfaces {
                            "0.0.0.0"
                        } else {
                            "127.0.0.1"
                        },
                        cfg.server_port
                    ),
                ),
            },
            Err(_) => (true, format!("http://127.0.0.1:{}", cfg.server_port)),
        };

        let (session_status, active_preset) = match self.rtc_handle.lock().as_ref() {
            Some(rtc) => match rtc.state() {
                SessionState::Stopped => ("Stopped".to_string(), None),
                SessionState::WaitingForClient => ("Waiting for Phone".to_string(), None),
                SessionState::Connected(p) => (
                    format!("Streaming · {}", p.label()),
                    Some(p.label().to_string()),
                ),
            },
            None => (
                if server_running {
                    "Waiting for Phone".to_string()
                } else {
                    "Idle".to_string()
                },
                None,
            ),
        };

        let effective_url = self.effective_tunnel_url();
        let base_url = if effective_url.trim().is_empty() {
            format!("http://127.0.0.1:{}", cfg.server_port)
        } else {
            effective_url.trim().trim_end_matches('/').to_string()
        };
        let magic_link = format!("{base_url}/#key={}", secrets.stream_passcode);
        let orbstack_origin = format!("http://host.docker.internal:{}", cfg.server_port);

        let driver_status = check_driver_setup_status_from_devices(&devices);
        let mic_permission = audio_input_permission_status();

        AppStateSnapshot {
            server_running,
            server_addr,
            server_error: self.last_server_error.lock().clone(),
            session_status,
            active_preset,
            muted: self.controls.is_mute_incoming(),
            test_tone_active: self.sine_test.lock().is_some(),
            config: cfg,
            stream_passcode: secrets.stream_passcode,
            has_turn_secret: !secrets.turn_secret.trim().is_empty(),
            has_tunnel_token: !secrets.cloudflare_tunnel_token.trim().is_empty(),
            magic_link,
            orbstack_origin,
            tunnel: self.tunnel.snapshot(),
            virtual_devices: devices,
            driver_status,
            mic_permission,
        }
    }
}

#[tauri::command]
fn get_app_state(state: tauri::State<'_, AppState>) -> AppStateSnapshot {
    state.snapshot()
}

#[tauri::command]
async fn start_server(state: tauri::State<'_, AppState>) -> Result<AppStateSnapshot, String> {
    state.start_server().await?;
    Ok(state.snapshot())
}

#[tauri::command]
async fn stop_server(state: tauri::State<'_, AppState>) -> Result<AppStateSnapshot, String> {
    state.stop_server().await;
    Ok(state.snapshot())
}

#[tauri::command]
async fn update_server_settings(
    port: u16,
    bind_all_interfaces: bool,
    public_tunnel_url: String,
    auto_start_server: bool,
    state: tauri::State<'_, AppState>,
) -> Result<AppStateSnapshot, String> {
    let was_running = state.is_server_running();
    let tunnel_was_active = state.tunnel.is_active();
    let (restart_needed, port_changed, next_port, mode, protocol) = {
        let mut cfg = state.config.lock();
        let clamped_port = port.max(1024);
        let port_changed = cfg.server_port != clamped_port;
        let changed_bind = port_changed || cfg.bind_all_interfaces != bind_all_interfaces;
        cfg.server_port = clamped_port;
        cfg.bind_all_interfaces = bind_all_interfaces;
        cfg.public_tunnel_url = public_tunnel_url.trim().to_string();
        cfg.auto_start_server = auto_start_server;
        save_config(&cfg);
        (
            changed_bind,
            port_changed,
            cfg.server_port,
            cfg.tunnel_mode,
            cfg.tunnel_protocol,
        )
    };

    if was_running && restart_needed {
        state.stop_server().await;
        state.start_server().await?;
    } else if was_running {
        let effective_url = state.effective_tunnel_url();
        if let Some(srv) = state.server_handle.lock().await.as_ref() {
            srv.update_public_tunnel_url(&effective_url);
        }
    }

    if port_changed && tunnel_was_active && !was_running && mode != TunnelMode::External {
        let token = if mode == TunnelMode::ManagedToken {
            let t = state.secrets.lock().cloudflare_tunnel_token.clone();
            if t.trim().is_empty() { None } else { Some(t) }
        } else {
            None
        };
        let _ = state.tunnel.start(mode, protocol, next_port, token).await;
    }
    Ok(state.snapshot())
}

#[tauri::command]
async fn update_tunnel_settings(
    mode: TunnelMode,
    protocol: TunnelProtocol,
    auto_start_tunnel: bool,
    tunnel_token: Option<String>,
    clear_tunnel_token: Option<bool>,
    state: tauri::State<'_, AppState>,
) -> Result<AppStateSnapshot, String> {
    let mut token_changed = false;
    let cleared = clear_tunnel_token.unwrap_or(false);

    let normalized_new_token = if !cleared
        && let Some(raw_tok) = tunnel_token.as_deref()
        && !raw_tok.trim().is_empty()
    {
        Some(normalize_tunnel_token(raw_tok)?)
    } else {
        None
    };

    {
        let mut sec = state.secrets.lock();
        if cleared {
            if !sec.cloudflare_tunnel_token.is_empty() {
                sec.cloudflare_tunnel_token.clear();
                save_secrets(&sec);
                token_changed = true;
            }
        } else if let Some(tok) = normalized_new_token
            && sec.cloudflare_tunnel_token != tok
        {
            sec.cloudflare_tunnel_token = tok;
            save_secrets(&sec);
            token_changed = true;
        }
    }

    let (mode_changed, protocol_changed, server_port) = {
        let mut cfg = state.config.lock();
        let mode_changed = cfg.tunnel_mode != mode;
        let protocol_changed = cfg.tunnel_protocol != protocol;
        cfg.tunnel_mode = mode;
        cfg.tunnel_protocol = protocol;
        cfg.auto_start_tunnel = auto_start_tunnel;
        save_config(&cfg);
        (mode_changed, protocol_changed, cfg.server_port)
    };

    let was_active = state.tunnel.is_active();
    if mode == TunnelMode::External {
        state.tunnel.stop().await;
        state.tunnel.set_mode_and_protocol(mode, protocol);
    } else if was_active && (mode_changed || protocol_changed || token_changed) {
        if cleared && mode == TunnelMode::ManagedToken {
            state.tunnel.stop().await;
            state.tunnel.set_mode_and_protocol(mode, protocol);
        } else {
            let token = if mode == TunnelMode::ManagedToken {
                let t = state.secrets.lock().cloudflare_tunnel_token.clone();
                if t.trim().is_empty() { None } else { Some(t) }
            } else {
                None
            };
            if mode == TunnelMode::ManagedToken && token.is_none() {
                state.tunnel.stop().await;
                state.tunnel.set_mode_and_protocol(mode, protocol);
            } else {
                state.tunnel.start(mode, protocol, server_port, token).await?;
            }
        }
    } else {
        state.tunnel.set_mode_and_protocol(mode, protocol);
    }

    let effective_url = state.effective_tunnel_url();
    if let Some(srv) = state.server_handle.lock().await.as_ref() {
        srv.update_public_tunnel_url(&effective_url);
    }
    Ok(state.snapshot())
}

#[tauri::command]
async fn start_tunnel(state: tauri::State<'_, AppState>) -> Result<AppStateSnapshot, String> {
    let (mode, protocol, server_port) = {
        let cfg = state.config.lock();
        (cfg.tunnel_mode, cfg.tunnel_protocol, cfg.server_port)
    };
    let token = if mode == TunnelMode::ManagedToken {
        let t = state.secrets.lock().cloudflare_tunnel_token.clone();
        if t.trim().is_empty() { None } else { Some(t) }
    } else {
        None
    };

    state.tunnel.start(mode, protocol, server_port, token).await?;
    let effective_url = state.effective_tunnel_url();
    if let Some(srv) = state.server_handle.lock().await.as_ref() {
        srv.update_public_tunnel_url(&effective_url);
    }
    Ok(state.snapshot())
}

#[tauri::command]
async fn stop_tunnel(state: tauri::State<'_, AppState>) -> Result<AppStateSnapshot, String> {
    state.tunnel.stop().await;
    let effective_url = state.effective_tunnel_url();
    if let Some(srv) = state.server_handle.lock().await.as_ref() {
        srv.update_public_tunnel_url(&effective_url);
    }
    Ok(state.snapshot())
}

#[tauri::command]
async fn install_or_update_cloudflared(
    state: tauri::State<'_, AppState>,
) -> Result<AppStateSnapshot, String> {
    state.tunnel.install_or_update().await?;
    Ok(state.snapshot())
}

#[tauri::command]
async fn check_cloudflared_update(
    force: Option<bool>,
    state: tauri::State<'_, AppState>,
) -> Result<AppStateSnapshot, String> {
    if let Err(err) = state
        .tunnel
        .check_latest_release(force.unwrap_or(false))
        .await
    {
        tracing::debug!("Skipping cloudflared release check: {err}");
    }
    Ok(state.snapshot())
}

#[tauri::command]
async fn regenerate_passcode(state: tauri::State<'_, AppState>) -> Result<AppStateSnapshot, String> {
    let new_code = generate_passcode();
    {
        let mut sec = state.secrets.lock();
        sec.stream_passcode = new_code.clone();
        save_secrets(&sec);
    }
    if let Some(srv) = state.server_handle.lock().await.as_ref() {
        srv.update_passcode(new_code);
    }
    Ok(state.snapshot())
}

#[tauri::command]
async fn set_custom_passcode(
    passcode: String,
    state: tauri::State<'_, AppState>,
) -> Result<AppStateSnapshot, String> {
    let trimmed = passcode.trim().to_string();
    if trimmed.len() < 4 {
        return Err("Passcode must be at least 4 characters.".to_string());
    }
    {
        let mut sec = state.secrets.lock();
        sec.stream_passcode = trimmed.clone();
        save_secrets(&sec);
    }
    if let Some(srv) = state.server_handle.lock().await.as_ref() {
        srv.update_passcode(trimmed);
    }
    Ok(state.snapshot())
}

#[tauri::command]
async fn rescan_virtual_devices(state: tauri::State<'_, AppState>) -> Result<AppStateSnapshot, String> {
    let updated = tokio::task::spawn_blocking(enumerate_virtual_devices)
        .await
        .map_err(|e| e.to_string())?;
    {
        let mut cfg = state.config.lock();
        let prev_empty = state.virtual_devices.lock().is_empty();
        let routing = if prev_empty && !updated.is_empty() {
            select_default_routing(&updated)
        } else {
            sanitize_routing_selection(
                &updated,
                cfg.output_sink_uid.as_deref(),
                cfg.input_capture_uid.as_deref(),
            )
        };
        cfg.output_sink_uid = routing.output_sink_uid;
        cfg.input_capture_uid = routing.input_capture_uid;
        cfg.has_saved_routing = true;
        save_config(&cfg);
    }
    *state.virtual_devices.lock() = updated;
    Ok(state.snapshot())
}

#[tauri::command]
async fn set_audio_routing(
    output_sink_uid: Option<String>,
    input_capture_uid: Option<String>,
    state: tauri::State<'_, AppState>,
) -> Result<AppStateSnapshot, String> {
    let devices = state.virtual_devices.lock().clone();
    let sanitized = sanitize_routing_selection(
        &devices,
        output_sink_uid.as_deref(),
        input_capture_uid.as_deref(),
    );
    let needs_mic_prompt = sanitized.input_capture_uid.is_some()
        && audio_input_permission_status() == AudioInputPermissionStatus::NotDetermined;
    {
        let mut cfg = state.config.lock();
        cfg.output_sink_uid = sanitized.output_sink_uid;
        cfg.input_capture_uid = sanitized.input_capture_uid;
        cfg.has_saved_routing = true;
        save_config(&cfg);
    }
    if needs_mic_prompt {
        let perm = tokio::task::spawn_blocking(request_audio_input_permission)
            .await
            .map_err(|e| e.to_string())?;
        tracing::info!("Audio input permission result after routing update: {perm:?}");
    }
    if state.is_server_running() {
        state.stop_server().await;
        state.start_server().await?;
    }
    Ok(state.snapshot())
}

#[tauri::command]
async fn request_mic_permission(
    state: tauri::State<'_, AppState>,
) -> Result<AppStateSnapshot, String> {
    let perm = tokio::task::spawn_blocking(request_audio_input_permission)
        .await
        .map_err(|e| e.to_string())?;
    tracing::info!("Audio input permission check/request returned: {perm:?}");
    Ok(state.snapshot())
}

#[tauri::command]
fn open_mic_privacy_settings() -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        let status = std::process::Command::new("open")
            .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone")
            .status()
            .map_err(|e| format!("Failed opening System Settings: {e}"))?;
        if !status.success() {
            return Err("Failed opening macOS Microphone Privacy settings.".to_string());
        }
    }
    Ok(())
}

#[tauri::command]
async fn install_virtual_driver(
    state: tauri::State<'_, AppState>,
) -> Result<AppStateSnapshot, String> {
    tokio::task::spawn_blocking(install_platform_driver)
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())?;

    rescan_virtual_devices(state).await
}

const CLOUDFLARE_TURN_DASHBOARD_URL: &str =
    "https://dash.cloudflare.com/?to=/:account/realtime/turn/overview";

#[tauri::command]
fn open_driver_download(app: AppHandle) -> Result<(), String> {
    app.opener()
        .open_url(virtual_driver_download_url(), None::<&str>)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn open_cloudflare_turn_dashboard(app: AppHandle) -> Result<(), String> {
    app.opener()
        .open_url(CLOUDFLARE_TURN_DASHBOARD_URL, None::<&str>)
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn install_blackhole(state: tauri::State<'_, AppState>) -> Result<AppStateSnapshot, String> {
    install_virtual_driver(state).await
}

#[tauri::command]
fn open_blackhole_download(app: AppHandle) -> Result<(), String> {
    open_driver_download(app)
}

#[tauri::command]
fn set_mute(muted: bool, state: tauri::State<'_, AppState>) -> bool {
    state.controls.set_mute_incoming(muted);
    muted
}

#[tauri::command]
fn set_output_gain(
    gain_pct: f32,
    persist: Option<bool>,
    state: tauri::State<'_, AppState>,
) -> f32 {
    let clamped = gain_pct.clamp(0.0, 150.0);
    state.controls.set_output_gain(clamped / 100.0);
    let mut cfg = state.config.lock();
    cfg.output_gain_pct = clamped;
    if persist.unwrap_or(true) {
        save_config(&cfg);
    }
    clamped
}

#[tauri::command]
fn set_dsp_settings(dsp: DspSettings, state: tauri::State<'_, AppState>) -> DspSettings {
    state.controls.set_dsp_settings(dsp);
    let mut cfg = state.config.lock();
    cfg.dsp = dsp;
    save_config(&cfg);
    dsp
}

#[tauri::command]
async fn set_turn_settings(
    turn: TurnConfig,
    turn_secret: Option<String>,
    state: tauri::State<'_, AppState>,
) -> Result<AppStateSnapshot, String> {
    {
        let mut cfg = state.config.lock();
        cfg.turn = turn.clone();
        save_config(&cfg);
    }
    let effective_secret = {
        let mut sec = state.secrets.lock();
        if let Some(new_sec) = turn_secret {
            sec.turn_secret = new_sec.trim().to_string();
            save_secrets(&sec);
        }
        sec.turn_secret.clone()
    };

    if let Some(srv) = state.server_handle.lock().await.as_ref() {
        srv.update_turn(turn, effective_secret);
    }
    Ok(state.snapshot())
}

#[tauri::command]
async fn toggle_440hz_test(state: tauri::State<'_, AppState>) -> Result<AppStateSnapshot, String> {
    if let Some(mut active) = state.sine_test.lock().take() {
        active.stop();
        return Ok(state.snapshot());
    }

    if state.is_server_running() {
        state.stop_server().await;
    }

    let output_uid = state
        .config
        .lock()
        .output_sink_uid
        .clone()
        .ok_or_else(|| "No virtual output sink selected.".to_string())?;

    let sink = create_virtual_sink(state.controls.clone());
    let runner = SineWaveTestRunner::start(sink, &output_uid, state.controls.clone())
        .map_err(|e| format!("Failed starting 440 Hz test: {e}"))?;
    *state.sine_test.lock() = Some(runner);
    Ok(state.snapshot())
}

#[tauri::command]
fn run_latency_probe(state: tauri::State<'_, AppState>) -> Result<(), String> {
    if let Some(rtc) = state.rtc_handle.lock().as_ref() {
        if !rtc.has_upstream() {
            return Err(
                "Enable Return Audio Capture (or use Test Loopback mode) before measuring acoustic latency."
                    .to_string(),
            );
        }
        rtc.trigger_acoustic_latency_probe();
        Ok(())
    } else {
        Err("Connect a mobile client first to measure end-to-end acoustic latency.".to_string())
    }
}

#[tauri::command]
fn get_logs(state: tauri::State<'_, AppState>) -> Vec<UiLogEntry> {
    state.logs.snapshot()
}

#[tauri::command]
fn clear_logs(state: tauri::State<'_, AppState>) {
    state.logs.clear();
}

#[tauri::command]
fn start_window_drag(window: tauri::WebviewWindow) -> Result<(), String> {
    window.start_dragging().map_err(|e| e.to_string())
}

fn toggle_maximize_height_for_window(
    window: &tauri::WebviewWindow,
    state: &AppState,
) -> Result<(), String> {
    if window.is_maximized().unwrap_or(false) {
        let _ = window.unmaximize();
        return Ok(());
    }

    let monitor = window
        .current_monitor()
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "No active monitor".to_string())?;
    let work_area = monitor.work_area();
    let outer_pos = window.outer_position().map_err(|e| e.to_string())?;
    let outer_size = window.outer_size().map_err(|e| e.to_string())?;
    let inner_size = window.inner_size().map_err(|e| e.to_string())?;

    let frame_overhead = outer_size.height.saturating_sub(inner_size.height);
    let target_inner_h = work_area.size.height.saturating_sub(frame_overhead);

    let already_tall = (outer_pos.y - work_area.position.y).abs() <= 12
        && (outer_size.height as i64 - work_area.size.height as i64).abs() <= 16;

    if already_tall && let Some((prev_y, prev_inner_h)) = state.saved_vertical_bounds.lock().take()
    {
        window
            .set_position(tauri::PhysicalPosition::new(outer_pos.x, prev_y))
            .map_err(|e| e.to_string())?;
        window
            .set_size(tauri::PhysicalSize::new(inner_size.width, prev_inner_h))
            .map_err(|e| e.to_string())?;
    } else {
        *state.saved_vertical_bounds.lock() = Some((outer_pos.y, inner_size.height));
        window
            .set_position(tauri::PhysicalPosition::new(outer_pos.x, work_area.position.y))
            .map_err(|e| e.to_string())?;
        window
            .set_size(tauri::PhysicalSize::new(inner_size.width, target_inner_h))
            .map_err(|e| e.to_string())?;
    }

    Ok(())
}

#[tauri::command]
fn toggle_maximize_height(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, AppState>,
) -> Result<(), String> {
    toggle_maximize_height_for_window(&window, &state)
}

#[cfg(target_os = "windows")]
mod win_titlebar {
    use crate::{AppState, toggle_maximize_height_for_window};
    use tauri::{AppHandle, Manager};
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
    use windows::Win32::UI::WindowsAndMessaging::{HTCAPTION, WM_NCDESTROY, WM_NCLBUTTONDBLCLK};

    const SUBCLASS_ID: usize = 0x414D_5442;

    unsafe extern "system" fn subclass_proc(
        hwnd: HWND,
        umsg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        uidsubclass: usize,
        dwrefdata: usize,
    ) -> LRESULT {
        if umsg == WM_NCLBUTTONDBLCLK && wparam.0 == HTCAPTION as usize && dwrefdata != 0 {
            let app = unsafe { &*(dwrefdata as *const AppHandle) }.clone();
            let app_for_task = app.clone();
            let _ = app.run_on_main_thread(move || {
                if let Some(win) = app_for_task.get_webview_window("main") {
                    let state = app_for_task.state::<AppState>();
                    let _ = toggle_maximize_height_for_window(&win, &state);
                }
            });
            return LRESULT(0);
        }

        if umsg == WM_NCDESTROY {
            let _ = unsafe { RemoveWindowSubclass(hwnd, Some(subclass_proc), uidsubclass) };
            if dwrefdata != 0 {
                unsafe {
                    let _ = Box::from_raw(dwrefdata as *mut AppHandle);
                }
            }
        }

        unsafe { DefSubclassProc(hwnd, umsg, wparam, lparam) }
    }

    pub fn install(window: &tauri::WebviewWindow, app: AppHandle) {
        let Ok(raw_hwnd) = window.hwnd() else {
            return;
        };
        let hwnd = HWND(raw_hwnd.0.cast());
        let ptr = Box::into_raw(Box::new(app));
        let ok = unsafe { SetWindowSubclass(hwnd, Some(subclass_proc), SUBCLASS_ID, ptr as usize) };
        if !ok.as_bool() {
            unsafe {
                let _ = Box::from_raw(ptr);
            }
        }
    }
}

pub(crate) fn copy_text_to_clipboard(text: &str) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        use std::io::Write;
        use std::process::{Command, Stdio};

        let mut child = Command::new("pbcopy")
            .stdin(Stdio::piped())
            .spawn()
            .map_err(|e| format!("Failed launching pbcopy: {e}"))?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin
                .write_all(text.as_bytes())
                .map_err(|e| format!("Failed writing to pbcopy: {e}"))?;
        }
        let status = child
            .wait()
            .map_err(|e| format!("Failed waiting on pbcopy: {e}"))?;
        if !status.success() {
            return Err("pbcopy exited with non-zero status".to_string());
        }
        Ok(())
    }
    #[cfg(target_os = "windows")]
    {
        use windows::Win32::Foundation::{GlobalFree, HANDLE};
        use windows::Win32::System::DataExchange::{
            CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
        };
        use windows::Win32::System::Memory::{
            GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock,
        };

        const CF_UNICODETEXT: u32 = 13;
        struct ClipboardGuard;
        impl Drop for ClipboardGuard {
            fn drop(&mut self) {
                let _ = unsafe { CloseClipboard() };
            }
        }

        let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        let byte_len = wide.len() * std::mem::size_of::<u16>();

        unsafe {
            let mut open_err = None;
            for _ in 0..5 {
                match OpenClipboard(None) {
                    Ok(()) => {
                        open_err = None;
                        break;
                    }
                    Err(e) => {
                        open_err = Some(e);
                        std::thread::sleep(Duration::from_millis(15));
                    }
                }
            }
            if let Some(err) = open_err {
                return Err(format!("OpenClipboard failed: {err}"));
            }
            let _guard = ClipboardGuard;
            EmptyClipboard().map_err(|e| format!("EmptyClipboard failed: {e}"))?;
            let hmem = GlobalAlloc(GMEM_MOVEABLE, byte_len)
                .map_err(|e| format!("GlobalAlloc failed: {e}"))?;
            let ptr = GlobalLock(hmem) as *mut u16;
            if ptr.is_null() {
                let _ = GlobalFree(Some(hmem));
                return Err("GlobalLock returned null".to_string());
            }
            std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr, wide.len());
            let _ = GlobalUnlock(hmem);

            if let Err(err) = SetClipboardData(CF_UNICODETEXT, Some(HANDLE(hmem.0))) {
                let _ = GlobalFree(Some(hmem));
                return Err(format!("SetClipboardData failed: {err}"));
            }
        }
        Ok(())
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = text;
        Err("Clipboard command unsupported on this OS".to_string())
    }
}

#[tauri::command]
fn copy_to_clipboard(text: String) -> Result<(), String> {
    copy_text_to_clipboard(&text)
}

#[tauri::command]
fn open_logs_folder(app: AppHandle, state: tauri::State<'_, AppState>) -> Result<(), String> {
    let path = state.logs_dir.to_string_lossy().to_string();
    app.opener().open_path(path, None::<&str>).map_err(|e| e.to_string())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let support_dir = app_support_dir();
    let logs_dir = support_dir.join("logs");
    let (logs, _log_guard) = init_logging(logs_dir.clone());

    #[cfg(target_os = "windows")]
    let _single_instance_mutex = {
        use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError};
        use windows::Win32::System::Threading::CreateMutexW;
        use windows::Win32::UI::WindowsAndMessaging::{
            FindWindowW, SW_RESTORE, SW_SHOW, SetForegroundWindow, ShowWindow,
        };
        use windows::core::{PCWSTR, w};
        match unsafe { CreateMutexW(None, false, w!("Local\\AirMicSinkSingleInstance")) } {
            Ok(handle) => {
                if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
                    tracing::warn!(
                        "Another AirMic-Sink instance is already running; focusing existing window."
                    );
                    if let Ok(hwnd) = unsafe { FindWindowW(PCWSTR::null(), w!("AirMic")) }
                        && !hwnd.is_invalid()
                    {
                        unsafe {
                            let _ = ShowWindow(hwnd, SW_SHOW);
                            let _ = ShowWindow(hwnd, SW_RESTORE);
                            let _ = SetForegroundWindow(hwnd);
                        }
                    }
                    return;
                }
                Some(handle)
            }
            Err(_) => None,
        }
    };

    let mut cfg = load_config();
    let secrets = load_or_create_secrets();

    let controls = Arc::new(AudioRuntimeControls::new());
    controls.set_output_gain(cfg.output_gain_pct / 100.0);
    controls.set_dsp_settings(cfg.dsp);

    let devices = enumerate_virtual_devices();
    let routing = if cfg.has_saved_routing {
        sanitize_routing_selection(
            &devices,
            cfg.output_sink_uid.as_deref(),
            cfg.input_capture_uid.as_deref(),
        )
    } else {
        select_default_routing(&devices)
    };
    cfg.output_sink_uid = routing.output_sink_uid;
    cfg.input_capture_uid = routing.input_capture_uid;
    save_config(&cfg);

    let auto_start = cfg.auto_start_server && cfg.output_sink_uid.is_some();
    let prompt_mic_on_start = cfg.input_capture_uid.is_some()
        && audio_input_permission_status() == AudioInputPermissionStatus::NotDetermined;
    let shortcut_str = cfg.global_mute_shortcut.clone();
    let tunnel = Arc::new(TunnelManager::new(
        support_dir.join("bin"),
        cfg.tunnel_mode,
        cfg.tunnel_protocol,
    ));

    let app_state = AppState {
        controls,
        config: Mutex::new(cfg),
        secrets: Mutex::new(secrets),
        virtual_devices: Mutex::new(devices),
        logs,
        logs_dir,
        tunnel,
        server_handle: tokio::sync::Mutex::new(None),
        rtc_handle: Mutex::new(None),
        sine_test: Mutex::new(None),
        last_server_error: Mutex::new(None),
        saved_vertical_bounds: Mutex::new(None),
    };

    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(|app, _shortcut, event| {
                    if event.state() == ShortcutState::Pressed {
                        let state = app.state::<AppState>();
                        let next = !state.controls.is_mute_incoming();
                        state.controls.set_mute_incoming(next);
                        let _ = app.emit("airmic://mute-changed", next);
                    }
                })
                .build(),
        )
        .manage(app_state)
        .setup(move |app| {
            tray::setup_tray(app.handle())?;

            let handle_for_tunnel = app.handle().clone();
            app.state::<AppState>().tunnel.set_on_change(move || {
                let h = handle_for_tunnel.clone();
                tauri::async_runtime::spawn(async move {
                    let st = h.state::<AppState>();
                    let effective = st.effective_tunnel_url();
                    if let Some(srv) = st.server_handle.lock().await.as_ref() {
                        srv.update_public_tunnel_url(&effective);
                    }
                    let _ = h.emit("airmic://state-dirty", ());
                });
            });

            #[cfg(target_os = "windows")]
            if let Some(win) = app.get_webview_window("main") {
                win_titlebar::install(&win, app.handle().clone());
            }

            if let Err(err) = app.global_shortcut().register(shortcut_str.as_str()) {
                tracing::warn!("Could not register global mute shortcut '{shortcut_str}': {err}");
            }

            // Auto-start embedded server + WebRTC receiver if virtual sink is ready
            if auto_start {
                let handle = app.handle().clone();
                tauri::async_runtime::spawn(async move {
                    let st = handle.state::<AppState>();
                    if let Err(err) = st.start_server().await {
                        tracing::warn!("Auto-start skipped: {err}");
                    }
                    let _ = handle.emit("airmic://state-dirty", ());
                });
            }

            if prompt_mic_on_start {
                let handle = app.handle().clone();
                tauri::async_runtime::spawn(async move {
                    let perm = tokio::task::spawn_blocking(request_audio_input_permission).await;
                    if let Ok(status) = perm {
                        tracing::info!("Startup audio input permission status: {status:?}");
                    }
                    let _ = handle.emit("airmic://state-dirty", ());
                });
            }

            // Background 30Hz telemetry + OS audio hotplug device watcher
            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                let watcher = DeviceChangeWatcher::new();
                let mut tick = tokio::time::interval(Duration::from_millis(33));
                tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                loop {
                    tick.tick().await;
                    if watcher.take_dirty()
                        && let Ok(updated) = tokio::task::spawn_blocking(enumerate_virtual_devices).await
                    {
                        let st = handle.state::<AppState>();
                        let (routing_changed, has_sink) = {
                            let mut cfg = st.config.lock();
                            let prev_out = cfg.output_sink_uid.clone();
                            let prev_in = cfg.input_capture_uid.clone();
                            let routing = sanitize_routing_selection(
                                &updated,
                                prev_out.as_deref(),
                                prev_in.as_deref(),
                            );
                            let changed = routing.output_sink_uid != prev_out
                                || routing.input_capture_uid != prev_in;
                            cfg.output_sink_uid = routing.output_sink_uid;
                            cfg.input_capture_uid = routing.input_capture_uid;
                            save_config(&cfg);
                            (changed, cfg.output_sink_uid.is_some())
                        };
                        *st.virtual_devices.lock() = updated;
                        if routing_changed && st.is_server_running() {
                            st.stop_server().await;
                            if has_sink {
                                if let Err(err) = st.start_server().await {
                                    tracing::warn!("Failed restarting server after device change: {err}");
                                }
                            } else {
                                *st.last_server_error.lock() =
                                    Some(missing_virtual_sink_message().to_string());
                            }
                            let _ = handle.emit("airmic://state-dirty", ());
                        }
                        let _ = handle.emit("airmic://devices-changed", ());
                    }
                    let st = handle.state::<AppState>();
                    let _ = handle.emit("airmic://telemetry", st.telemetry_payload());
                }
            });

            Ok(())
        })
        .on_window_event(|win, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                let st = win.app_handle().state::<AppState>();
                if st.is_server_running()
                    || st.tunnel.is_active()
                    || st.sine_test.lock().is_some()
                {
                    api.prevent_close();
                    let _ = win.hide();
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            get_app_state,
            start_server,
            stop_server,
            update_server_settings,
            update_tunnel_settings,
            start_tunnel,
            stop_tunnel,
            install_or_update_cloudflared,
            check_cloudflared_update,
            regenerate_passcode,
            set_custom_passcode,
            rescan_virtual_devices,
            set_audio_routing,
            request_mic_permission,
            open_mic_privacy_settings,
            install_virtual_driver,
            open_driver_download,
            open_cloudflare_turn_dashboard,
            install_blackhole,
            open_blackhole_download,
            set_mute,
            set_output_gain,
            set_dsp_settings,
            set_turn_settings,
            toggle_440hz_test,
            run_latency_probe,
            get_logs,
            clear_logs,
            open_logs_folder,
            copy_to_clipboard,
            start_window_drag,
            toggle_maximize_height,
        ])
        .build(tauri::generate_context!())
        .expect("error while building AirMic Tauri application")
        .run(|app, event| {
            match event {
                #[cfg(target_os = "macos")]
                tauri::RunEvent::Reopen {
                    has_visible_windows: false,
                    ..
                } => {
                    tray::show_main_window(app);
                }
                tauri::RunEvent::Exit => {
                    app.state::<AppState>().tunnel.force_kill_sync();
                }
                _ => {}
            }
        });
}
