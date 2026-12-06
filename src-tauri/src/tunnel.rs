use crate::config::{TunnelMode, TunnelProtocol};
use flate2::read::GzDecoder;
use parking_lot::Mutex;
use regex::Regex;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use tar::Archive;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::{Mutex as AsyncMutex, oneshot};
use tokio::task::JoinHandle;

const GITHUB_LATEST_RELEASE_URL: &str =
    "https://api.github.com/repos/cloudflare/cloudflared/releases/latest";
const RELEASE_CHECK_TTL: Duration = Duration::from_secs(15 * 60);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum TunnelStatus {
    Disabled,
    Stopped,
    Downloading,
    Starting,
    Connected,
    Error,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TunnelBinaryInfo {
    pub installed: bool,
    pub path: Option<String>,
    pub version: Option<String>,
    pub source: String,
    pub latest_version: Option<String>,
    pub update_available: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TunnelRuntimeSnapshot {
    pub mode: TunnelMode,
    pub protocol: TunnelProtocol,
    pub status: TunnelStatus,
    pub active_url: Option<String>,
    pub ready_connections: u32,
    pub active_protocol: Option<String>,
    pub ingress_warning: Option<String>,
    pub last_error: Option<String>,
    pub download_progress_pct: Option<u8>,
    pub binary: TunnelBinaryInfo,
}

#[derive(Debug, Clone)]
struct TunnelInnerState {
    mode: TunnelMode,
    protocol: TunnelProtocol,
    status: TunnelStatus,
    active_url: Option<String>,
    ready_connections: u32,
    active_protocol: Option<String>,
    ingress_warning: Option<String>,
    last_error: Option<String>,
    download_progress_pct: Option<u8>,
    binary: TunnelBinaryInfo,
    resolved_path: Option<PathBuf>,
}

impl TunnelInnerState {
    fn to_snapshot(&self) -> TunnelRuntimeSnapshot {
        TunnelRuntimeSnapshot {
            mode: self.mode,
            protocol: self.protocol,
            status: self.status,
            active_url: self.active_url.clone(),
            ready_connections: self.ready_connections,
            active_protocol: self.active_protocol.clone(),
            ingress_warning: self.ingress_warning.clone(),
            last_error: self.last_error.clone(),
            download_progress_pct: self.download_progress_pct,
            binary: self.binary.clone(),
        }
    }
}

struct RunningTunnel {
    stop_tx: Option<oneshot::Sender<()>>,
    supervisor_task: JoinHandle<()>,
}

type TunnelChangeCallback = Arc<dyn Fn() + Send + Sync>;

pub struct TunnelManager {
    bin_dir: PathBuf,
    state: Arc<Mutex<TunnelInnerState>>,
    lifecycle_lock: AsyncMutex<()>,
    running: Arc<AsyncMutex<Option<RunningTunnel>>>,
    active_pid: Arc<AtomicU32>,
    last_release_check: Arc<Mutex<Option<(Instant, String)>>>,
    on_change: Arc<Mutex<Option<TunnelChangeCallback>>>,
}

impl TunnelManager {
    pub fn new(bin_dir: PathBuf, mode: TunnelMode, protocol: TunnelProtocol) -> Self {
        let initial_status = if mode == TunnelMode::External {
            TunnelStatus::Disabled
        } else {
            TunnelStatus::Stopped
        };

        let mgr = Self {
            bin_dir,
            state: Arc::new(Mutex::new(TunnelInnerState {
                mode,
                protocol,
                status: initial_status,
                active_url: None,
                ready_connections: 0,
                active_protocol: None,
                ingress_warning: None,
                last_error: None,
                download_progress_pct: None,
                binary: TunnelBinaryInfo {
                    installed: false,
                    path: None,
                    version: None,
                    source: "none".to_string(),
                    latest_version: None,
                    update_available: false,
                },
                resolved_path: None,
            })),
            lifecycle_lock: AsyncMutex::new(()),
            running: Arc::new(AsyncMutex::new(None)),
            active_pid: Arc::new(AtomicU32::new(0)),
            last_release_check: Arc::new(Mutex::new(None)),
            on_change: Arc::new(Mutex::new(None)),
        };
        mgr.refresh_binary_info();
        mgr
    }

    pub fn set_on_change(&self, cb: impl Fn() + Send + Sync + 'static) {
        *self.on_change.lock() = Some(Arc::new(cb));
    }

    fn notify_change(&self) {
        notify_callback(&self.on_change);
    }

    pub fn snapshot(&self) -> TunnelRuntimeSnapshot {
        self.state.lock().to_snapshot()
    }

    pub fn is_active(&self) -> bool {
        matches!(
            self.state.lock().status,
            TunnelStatus::Downloading | TunnelStatus::Starting | TunnelStatus::Connected
        )
    }

    pub fn has_binary_installed(&self) -> bool {
        self.state.lock().binary.installed
    }

    pub fn set_mode_and_protocol(&self, mode: TunnelMode, protocol: TunnelProtocol) {
        {
            let mut st = self.state.lock();
            let mode_changed = st.mode != mode;
            st.mode = mode;
            st.protocol = protocol;
            if !matches!(
                st.status,
                TunnelStatus::Downloading | TunnelStatus::Starting | TunnelStatus::Connected
            ) {
                st.status = if mode == TunnelMode::External {
                    TunnelStatus::Disabled
                } else {
                    TunnelStatus::Stopped
                };
                if mode_changed || mode == TunnelMode::External {
                    st.active_url = None;
                    st.ingress_warning = None;
                    st.last_error = None;
                }
            }
        }
        self.notify_change();
    }

    pub fn refresh_binary_info(&self) -> TunnelBinaryInfo {
        let managed = managed_binary_path(&self.bin_dir);
        let (resolved, source) = if managed.is_file() {
            (Some(managed), "managed")
        } else if let Some(sys) = find_system_cloudflared() {
            (Some(sys), "system")
        } else {
            (None, "none")
        };

        let latest_version = self
            .last_release_check
            .lock()
            .as_ref()
            .map(|(_, tag)| tag.clone());

        let info = match resolved.as_ref() {
            Some(path) => {
                let version = probe_binary_version(path);
                let update_available = version
                    .as_deref()
                    .zip(latest_version.as_deref())
                    .is_some_and(|(inst, lat)| is_newer_version(inst, lat));
                TunnelBinaryInfo {
                    installed: true,
                    path: Some(path.to_string_lossy().to_string()),
                    version,
                    source: source.to_string(),
                    latest_version,
                    update_available,
                }
            }
            None => TunnelBinaryInfo {
                installed: false,
                path: None,
                version: None,
                source: "none".to_string(),
                latest_version,
                update_available: false,
            },
        };

        let mut st = self.state.lock();
        st.binary = info.clone();
        st.resolved_path = resolved;
        info
    }

    pub async fn check_latest_release(&self, force: bool) -> Result<TunnelBinaryInfo, String> {
        let current = self.refresh_binary_info();
        if !force
            && let Some((checked_at, _)) = self.last_release_check.lock().as_ref()
            && checked_at.elapsed() < RELEASE_CHECK_TTL
        {
            return Ok(current);
        }

        let client = reqwest::Client::builder()
            .user_agent(concat!("AirMic-Sink/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(8))
            .build()
            .map_err(|e| format!("Failed creating HTTP client: {e}"))?;

        let release: serde_json::Value = client
            .get(GITHUB_LATEST_RELEASE_URL)
            .header("Accept", "application/vnd.github+json")
            .send()
            .await
            .map_err(|e| format!("Failed checking latest cloudflared release: {e}"))?
            .error_for_status()
            .map_err(|e| format!("GitHub release check returned error: {e}"))?
            .json()
            .await
            .map_err(|e| format!("Invalid GitHub release JSON: {e}"))?;

        let tag = release
            .get("tag_name")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().trim_start_matches(['v', 'V']).to_string())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "Latest cloudflared release missing tag_name".to_string())?;

        *self.last_release_check.lock() = Some((Instant::now(), tag));
        let updated = self.refresh_binary_info();
        self.notify_change();
        Ok(updated)
    }

    pub async fn ensure_binary(&self) -> Result<PathBuf, String> {
        let info = self.refresh_binary_info();
        if info.installed
            && let Some(path) = self.state.lock().resolved_path.clone()
        {
            return Ok(path);
        }
        self.download_managed_binary().await?;
        self.state
            .lock()
            .resolved_path
            .clone()
            .ok_or_else(|| "cloudflared binary missing after download".to_string())
    }

    pub async fn install_or_update(&self) -> Result<TunnelBinaryInfo, String> {
        let _guard = self.lifecycle_lock.lock().await;
        // Stop any running tunnel before replacing the binary (required on Windows due to file locks).
        self.stop_locked().await;
        let info = self.download_managed_binary().await?;
        self.notify_change();
        Ok(info)
    }

    async fn download_managed_binary(&self) -> Result<TunnelBinaryInfo, String> {
        let (asset_name, is_tgz) = platform_asset_spec()?;

        {
            let mut st = self.state.lock();
            st.status = TunnelStatus::Downloading;
            st.download_progress_pct = Some(0);
            st.last_error = None;
        }
        self.notify_change();

        let result = self.perform_verified_download(asset_name, is_tgz).await;
        match result {
            Ok(info) => {
                {
                    let mut st = self.state.lock();
                    st.download_progress_pct = None;
                    if st.status == TunnelStatus::Downloading {
                        st.status = if st.mode == TunnelMode::External {
                            TunnelStatus::Disabled
                        } else {
                            TunnelStatus::Stopped
                        };
                    }
                }
                self.notify_change();
                Ok(info)
            }
            Err(err) => {
                {
                    let mut st = self.state.lock();
                    st.download_progress_pct = None;
                    st.status = TunnelStatus::Error;
                    st.last_error = Some(err.clone());
                }
                self.notify_change();
                Err(err)
            }
        }
    }

    async fn perform_verified_download(
        &self,
        asset_name: &str,
        is_tgz: bool,
    ) -> Result<TunnelBinaryInfo, String> {
        tracing::info!("Fetching latest Cloudflare tunnel release metadata for {asset_name}...");
        let client = reqwest::Client::builder()
            .user_agent(concat!("AirMic-Sink/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(15))
            .timeout(Duration::from_secs(180))
            .build()
            .map_err(|e| format!("Failed creating HTTP client: {e}"))?;

        let release: serde_json::Value = client
            .get(GITHUB_LATEST_RELEASE_URL)
            .header("Accept", "application/vnd.github+json")
            .send()
            .await
            .map_err(|e| format!("Failed querying cloudflared release metadata: {e}"))?
            .error_for_status()
            .map_err(|e| format!("GitHub release metadata request failed: {e}"))?
            .json()
            .await
            .map_err(|e| format!("Invalid GitHub release JSON: {e}"))?;

        let assets = release
            .get("assets")
            .and_then(|v| v.as_array())
            .ok_or_else(|| "Release metadata missing assets list".to_string())?;

        let asset = assets
            .iter()
            .find(|a| a.get("name").and_then(|n| n.as_str()) == Some(asset_name))
            .ok_or_else(|| format!("Release asset '{asset_name}' not found in latest release"))?;

        let download_url = asset
            .get("browser_download_url")
            .and_then(|u| u.as_str())
            .ok_or_else(|| format!("Asset '{asset_name}' missing download URL"))?;

        let expected_sha = asset
            .get("digest")
            .and_then(|d| d.as_str())
            .and_then(|s| s.strip_prefix("sha256:"))
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| s.len() == 64 && s.chars().all(|c| c.is_ascii_hexdigit()))
            .or_else(|| {
                release
                    .get("body")
                    .and_then(|b| b.as_str())
                    .and_then(|body| extract_sha256_from_release_body(body, asset_name))
            })
            .ok_or_else(|| {
                format!(
                    "Refusing unverified download: SHA-256 checksum for '{asset_name}' was not found in release metadata."
                )
            })?;

        let mut resp = client
            .get(download_url)
            .send()
            .await
            .map_err(|e| format!("Failed downloading {asset_name}: {e}"))?
            .error_for_status()
            .map_err(|e| format!("Download returned error for {asset_name}: {e}"))?;

        let total_bytes = resp.content_length();
        let mut downloaded = Vec::with_capacity(total_bytes.unwrap_or(24 * 1024 * 1024) as usize);
        let mut hasher = Sha256::new();
        let mut last_pct: u8 = 0;

        while let Some(chunk) = resp
            .chunk()
            .await
            .map_err(|e| format!("Download stream failed for {asset_name}: {e}"))?
        {
            hasher.update(&chunk);
            downloaded.extend_from_slice(&chunk);
            if let Some(total) = total_bytes
                && total > 0
            {
                let pct = ((downloaded.len() as u128 * 100) / total as u128).min(100) as u8;
                if pct >= last_pct.saturating_add(10) || pct == 100 {
                    last_pct = pct;
                    self.state.lock().download_progress_pct = Some(pct);
                    self.notify_change();
                }
            }
        }

        let actual_sha = hex::encode(hasher.finalize());
        if !actual_sha.eq_ignore_ascii_case(&expected_sha) {
            return Err(format!(
                "SHA-256 verification failed for {asset_name} (expected {expected_sha}, got {actual_sha})."
            ));
        }
        tracing::info!("Verified SHA-256 checksum for {asset_name}.");

        let binary_bytes = if is_tgz {
            tokio::task::spawn_blocking(move || extract_binary_from_tgz(&downloaded))
                .await
                .map_err(|e| format!("Archive extraction task failed: {e}"))??
        } else {
            downloaded
        };

        std::fs::create_dir_all(&self.bin_dir)
            .map_err(|e| format!("Failed creating bin directory: {e}"))?;
        let target_path = managed_binary_path(&self.bin_dir);
        let tmp_path = self.bin_dir.join("cloudflared.tmp");

        tokio::fs::write(&tmp_path, &binary_bytes)
            .await
            .map_err(|e| format!("Failed writing cloudflared binary: {e}"))?;

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&tmp_path, std::fs::Permissions::from_mode(0o755));
        }

        #[cfg(target_os = "windows")]
        if let Err(first_err) = tokio::fs::rename(&tmp_path, &target_path).await {
            let _ = tokio::fs::remove_file(&target_path).await;
            tokio::fs::rename(&tmp_path, &target_path)
                .await
                .map_err(|_| format!("Failed installing cloudflared binary: {first_err}"))?;
        }
        #[cfg(not(target_os = "windows"))]
        tokio::fs::rename(&tmp_path, &target_path)
            .await
            .map_err(|e| format!("Failed installing cloudflared binary: {e}"))?;

        if let Some(tag) = release
            .get("tag_name")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().trim_start_matches(['v', 'V']).to_string())
            .filter(|s| !s.is_empty())
        {
            *self.last_release_check.lock() = Some((Instant::now(), tag));
        }

        let info = self.refresh_binary_info();
        tracing::info!(
            "Installed managed cloudflared {} at {}",
            info.version.as_deref().unwrap_or("unknown"),
            target_path.display()
        );
        Ok(info)
    }

    pub async fn start(
        &self,
        mode: TunnelMode,
        protocol: TunnelProtocol,
        server_port: u16,
        token: Option<String>,
    ) -> Result<(), String> {
        let _guard = self.lifecycle_lock.lock().await;
        if mode == TunnelMode::External {
            self.stop_locked().await;
            self.set_mode_and_protocol(mode, protocol);
            return Err(
                "Tunnel mode is set to External. Switch to Built-in Token or Quick Tunnel first."
                    .to_string(),
            );
        }

        let normalized_token = if mode == TunnelMode::ManagedToken {
            let raw = token.unwrap_or_default();
            if raw.trim().is_empty() {
                return Err(
                    "Paste a Cloudflare Tunnel Token before starting Built-in Token mode."
                        .to_string(),
                );
            }
            Some(normalize_tunnel_token(&raw)?)
        } else {
            None
        };

        self.stop_locked().await;
        {
            let mut st = self.state.lock();
            st.mode = mode;
            st.protocol = protocol;
            st.active_url = None;
            st.ready_connections = 0;
            st.active_protocol = None;
            st.ingress_warning = None;
            st.last_error = None;
        }

        let bin_path = self.ensure_binary().await?;

        let metrics_port = reserve_ephemeral_port()?;
        let metrics_addr = format!("127.0.0.1:{metrics_port}");

        let mut cmd = Command::new(&bin_path);
        cmd.arg("tunnel")
            .arg("--no-autoupdate")
            .arg("--metrics")
            .arg(&metrics_addr)
            .arg("--protocol")
            .arg(protocol.as_cli_arg())
            .arg("--loglevel")
            .arg("info");

        match mode {
            TunnelMode::ManagedToken => {
                cmd.arg("run");
                if let Some(tok) = normalized_token.as_deref() {
                    // Secret passed via environment variable so it stays out of ps / Task Manager CLI args.
                    cmd.env("TUNNEL_TOKEN", tok);
                }
            }
            TunnelMode::QuickTunnel => {
                cmd.env_remove("TUNNEL_TOKEN");
                cmd.arg("--url")
                    .arg(format!("http://127.0.0.1:{server_port}"));
            }
            TunnelMode::External => unreachable!(),
        }

        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        #[cfg(target_os = "windows")]
        {
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("Failed launching cloudflared sidecar: {e}"))?;

        let child_pid = child.id();
        self.active_pid.store(child_pid.unwrap_or(0), Ordering::SeqCst);

        #[cfg(target_os = "windows")]
        let win_job = child
            .raw_handle()
            .and_then(|h| match win_job::WinJobObject::attach(h) {
                Ok(job) => Some(job),
                Err(err) => {
                    tracing::warn!("Could not attach cloudflared to Windows Job Object: {err}");
                    None
                }
            });

        {
            let mut st = self.state.lock();
            st.status = TunnelStatus::Starting;
            st.last_error = None;
        }
        self.notify_change();
        tracing::info!(
            "Started cloudflared ({mode:?}, protocol={}, metrics={metrics_addr})",
            protocol.as_cli_arg()
        );

        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let state_ref = self.state.clone();
        let on_change_ref = self.on_change.clone();
        let active_pid_ref = self.active_pid.clone();

        let (stop_tx, stop_rx) = oneshot::channel::<()>();

        let supervisor_task = tokio::spawn(async move {
            #[cfg(target_os = "windows")]
            let _win_job = win_job;

            let redact_secret = normalized_token.clone();
            let mut reader_tasks: Vec<JoinHandle<()>> = Vec::new();
            if let Some(out) = stdout {
                reader_tasks.push(spawn_log_reader(
                    out,
                    mode,
                    server_port,
                    redact_secret.clone(),
                    state_ref.clone(),
                    on_change_ref.clone(),
                ));
            }
            if let Some(err) = stderr {
                reader_tasks.push(spawn_log_reader(
                    err,
                    mode,
                    server_port,
                    redact_secret,
                    state_ref.clone(),
                    on_change_ref.clone(),
                ));
            }

            let poller_task = spawn_readiness_poller(
                metrics_port,
                mode,
                state_ref.clone(),
                on_change_ref.clone(),
            );

            let intentional_stop = tokio::select! {
                _ = stop_rx => {
                    graceful_terminate_child(&mut child, child_pid).await;
                    true
                }
                wait_res = child.wait() => {
                    let msg = match wait_res {
                        Ok(status) if status.success() => {
                            "cloudflared exited unexpectedly with status 0.".to_string()
                        }
                        Ok(status) => format!("cloudflared exited with {status}."),
                        Err(err) => format!("cloudflared wait error: {err}"),
                    };
                    let mut st = state_ref.lock();
                    if st.last_error.is_none() {
                        st.last_error = Some(msg.clone());
                    }
                    st.status = TunnelStatus::Error;
                    st.ready_connections = 0;
                    tracing::error!("{msg}");
                    false
                }
            };

            poller_task.abort();
            for t in reader_tasks {
                t.abort();
            }
            active_pid_ref.store(0, Ordering::SeqCst);

            if intentional_stop {
                let mut st = state_ref.lock();
                st.status = if st.mode == TunnelMode::External {
                    TunnelStatus::Disabled
                } else {
                    TunnelStatus::Stopped
                };
                st.ready_connections = 0;
                st.active_protocol = None;
                if mode == TunnelMode::QuickTunnel {
                    st.active_url = None;
                }
            }
            notify_callback(&on_change_ref);
        });

        *self.running.lock().await = Some(RunningTunnel {
            stop_tx: Some(stop_tx),
            supervisor_task,
        });

        Ok(())
    }

    pub async fn stop(&self) {
        let _guard = self.lifecycle_lock.lock().await;
        self.stop_locked().await;
    }

    async fn stop_locked(&self) {
        let prev = self.running.lock().await.take();
        if let Some(mut handle) = prev {
            if let Some(tx) = handle.stop_tx.take() {
                let _ = tx.send(());
            }
            let _ = tokio::time::timeout(Duration::from_secs(4), &mut handle.supervisor_task).await;
        }
        let mut st = self.state.lock();
        if !matches!(st.status, TunnelStatus::Downloading) {
            st.status = if st.mode == TunnelMode::External {
                TunnelStatus::Disabled
            } else {
                TunnelStatus::Stopped
            };
        }
        st.ready_connections = 0;
        st.active_protocol = None;
        if st.mode == TunnelMode::QuickTunnel {
            st.active_url = None;
        }
        self.notify_change();
    }

    pub fn force_kill_sync(&self) {
        let pid = self.active_pid.swap(0, Ordering::SeqCst);
        if pid == 0 {
            return;
        }
        #[cfg(unix)]
        unsafe {
            libc::kill(pid as libc::pid_t, libc::SIGTERM);
        }
        #[cfg(target_os = "windows")]
        {
            use windows::Win32::Foundation::CloseHandle;
            use windows::Win32::System::Threading::{OpenProcess, PROCESS_TERMINATE, TerminateProcess};
            unsafe {
                if let Ok(handle) = OpenProcess(PROCESS_TERMINATE, false, pid) {
                    let _ = TerminateProcess(handle, 1);
                    let _ = CloseHandle(handle);
                }
            }
        }
    }
}

fn notify_callback(cb_slot: &Mutex<Option<TunnelChangeCallback>>) {
    let cb = cb_slot.lock().clone();
    if let Some(f) = cb {
        f();
    }
}

async fn graceful_terminate_child(child: &mut tokio::process::Child, pid: Option<u32>) {
    #[cfg(unix)]
    if let Some(raw_pid) = pid {
        unsafe {
            libc::kill(raw_pid as libc::pid_t, libc::SIGINT);
        }
        if tokio::time::timeout(Duration::from_millis(2500), child.wait())
            .await
            .is_ok()
        {
            return;
        }
    }
    #[cfg(not(unix))]
    let _ = pid;

    let _ = child.kill().await;
    let _ = tokio::time::timeout(Duration::from_secs(1), child.wait()).await;
}

fn spawn_log_reader<R: tokio::io::AsyncRead + Unpin + Send + 'static>(
    stream: R,
    mode: TunnelMode,
    expected_port: u16,
    redact_secret: Option<String>,
    state: Arc<Mutex<TunnelInnerState>>,
    on_change: Arc<Mutex<Option<TunnelChangeCallback>>>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut lines = BufReader::new(stream).lines();
        while let Ok(Some(raw_line)) = lines.next_line().await {
            let line = match redact_secret.as_deref() {
                Some(sec) if !sec.is_empty() && raw_line.contains(sec) => {
                    raw_line.replace(sec, "[REDACTED]")
                }
                _ => raw_line,
            };

            if line.contains(" ERR ") || line.starts_with("ERR ") {
                tracing::error!("[cloudflared] {line}");
            } else if line.contains(" WRN ") || line.starts_with("WRN ") {
                tracing::warn!("[cloudflared] {line}");
            } else {
                tracing::info!("[cloudflared] {line}");
            }

            let mut changed = false;

            if mode == TunnelMode::QuickTunnel
                && let Some(url) = parse_quick_tunnel_url(&line)
            {
                let mut st = state.lock();
                if st.active_url.as_deref() != Some(&url) {
                    st.active_url = Some(url);
                    changed = true;
                }
            }

            if mode == TunnelMode::ManagedToken
                && let Some((detected_url, warning)) = parse_ingress_config_line(&line, expected_port)
            {
                let mut st = state.lock();
                if let Some(url) = detected_url
                    && st.active_url.as_deref() != Some(&url)
                {
                    st.active_url = Some(url);
                    changed = true;
                }
                if st.ingress_warning != warning {
                    st.ingress_warning = warning;
                    changed = true;
                }
            }

            if let Some(proto) = parse_connection_protocol(&line) {
                let mut st = state.lock();
                if st.active_protocol.as_deref() != Some(&proto) {
                    st.active_protocol = Some(proto);
                    changed = true;
                }
            }

            if let Some(err_msg) = classify_tunnel_error(&line) {
                let mut st = state.lock();
                if st.last_error.as_deref() != Some(&err_msg) {
                    st.last_error = Some(err_msg);
                    changed = true;
                }
            }

            if changed {
                notify_callback(&on_change);
            }
        }
    })
}

fn spawn_readiness_poller(
    metrics_port: u16,
    mode: TunnelMode,
    state: Arc<Mutex<TunnelInnerState>>,
    on_change: Arc<Mutex<Option<TunnelChangeCallback>>>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let ready_url = format!("http://127.0.0.1:{metrics_port}/ready");
        let client = match reqwest::Client::builder()
            .timeout(Duration::from_secs(1))
            .build()
        {
            Ok(c) => c,
            Err(_) => return,
        };

        let mut consecutive_failures: u32 = 0;

        loop {
            let is_connected = state.lock().status == TunnelStatus::Connected;
            let delay = if is_connected {
                Duration::from_secs(5)
            } else {
                Duration::from_millis(1500)
            };
            tokio::time::sleep(delay).await;

            match client.get(&ready_url).send().await {
                Ok(resp) => {
                    let ok_status = resp.status().is_success();
                    let body = resp.text().await.unwrap_or_default();
                    let ready_conns = serde_json::from_str::<serde_json::Value>(&body)
                        .ok()
                        .and_then(|v| v.get("readyConnections").and_then(|c| c.as_u64()))
                        .unwrap_or(if ok_status { 1 } else { 0 }) as u32;

                    if ok_status {
                        consecutive_failures = 0;
                        let mut st = state.lock();
                        let url_ready = mode != TunnelMode::QuickTunnel || st.active_url.is_some();
                        let next_status = if url_ready {
                            TunnelStatus::Connected
                        } else {
                            TunnelStatus::Starting
                        };
                        if st.status != next_status || st.ready_connections != ready_conns {
                            st.status = next_status;
                            st.ready_connections = ready_conns;
                            if next_status == TunnelStatus::Connected {
                                st.last_error = None;
                            }
                            drop(st);
                            notify_callback(&on_change);
                        }
                    } else {
                        consecutive_failures += 1;
                        if consecutive_failures >= 2 {
                            let mut st = state.lock();
                            if st.status == TunnelStatus::Connected || st.ready_connections != 0 {
                                st.status = TunnelStatus::Starting;
                                st.ready_connections = 0;
                                drop(st);
                                notify_callback(&on_change);
                            }
                        }
                    }
                }
                Err(_) => {
                    consecutive_failures += 1;
                    if consecutive_failures >= 2 {
                        let mut st = state.lock();
                        if st.status == TunnelStatus::Connected {
                            st.status = TunnelStatus::Starting;
                            st.ready_connections = 0;
                            drop(st);
                            notify_callback(&on_change);
                        }
                    }
                }
            }
        }
    })
}

fn reserve_ephemeral_port() -> Result<u16, String> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0")
        .map_err(|e| format!("Failed binding ephemeral metrics port: {e}"))?;
    listener
        .local_addr()
        .map(|a| a.port())
        .map_err(|e| format!("Failed reading metrics port: {e}"))
}

fn managed_binary_path(bin_dir: &Path) -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        bin_dir.join("cloudflared.exe")
    }
    #[cfg(not(target_os = "windows"))]
    {
        bin_dir.join("cloudflared")
    }
}

fn find_system_cloudflared() -> Option<PathBuf> {
    let exe_name = if cfg!(target_os = "windows") {
        "cloudflared.exe"
    } else {
        "cloudflared"
    };

    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join(exe_name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }

    #[cfg(target_os = "macos")]
    for fallback in [
        "/opt/homebrew/bin/cloudflared",
        "/usr/local/bin/cloudflared",
    ] {
        let candidate = PathBuf::from(fallback);
        if candidate.is_file() {
            return Some(candidate);
        }
    }

    None
}

fn probe_binary_version(path: &Path) -> Option<String> {
    let mut cmd = std::process::Command::new(path);
    cmd.arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }

    let output = cmd.output().ok()?;
    let text = format!(
        "{} {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    // Typical output: "cloudflared version 2025.4.0 (built ...)"
    text.split_whitespace()
        .skip_while(|t| *t != "version")
        .nth(1)
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

pub fn is_newer_version(installed: &str, latest: &str) -> bool {
    let parse = |s: &str| -> Vec<u64> {
        s.trim()
            .trim_start_matches(['v', 'V'])
            .split(['.', '-', '+'])
            .take_while(|seg| !seg.is_empty() && seg.chars().all(|c| c.is_ascii_digit()))
            .filter_map(|seg| seg.parse::<u64>().ok())
            .collect()
    };

    let inst = parse(installed);
    let lat = parse(latest);
    if inst.is_empty() || lat.is_empty() {
        return false;
    }
    let max_len = inst.len().max(lat.len());
    for i in 0..max_len {
        let a = *inst.get(i).unwrap_or(&0);
        let b = *lat.get(i).unwrap_or(&0);
        if b != a {
            return b > a;
        }
    }
    false
}

pub fn normalize_tunnel_token(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Tunnel token cannot be empty.".to_string());
    }

    // Tier 1: Cloudflare tunnel tokens are base64-encoded JSON payloads starting with "eyJ".
    // Searching for the longest eyJ... token works across any single-line or multi-line dashboard command
    // (macOS brew+service install, Debian/RedHat multi-line scripts, Windows exe, Docker, etc.).
    static EYJ_RE: OnceLock<Regex> = OnceLock::new();
    let jwt_like = EYJ_RE.get_or_init(|| {
        Regex::new(r"eyJ[A-Za-z0-9+/_-]{16,}={0,2}").expect("valid eyJ regex")
    });
    if let Some(best) = jwt_like
        .find_iter(trimmed)
        .map(|m| m.as_str())
        .max_by_key(|s| s.len())
    {
        return Ok(best.to_string());
    }

    // Tier 2: Fallback for synthetic/non-eyJ tokens passed via --token, TUNNEL_TOKEN=, or service install.
    static CMD_RE: OnceLock<Regex> = OnceLock::new();
    let cmd_re = CMD_RE.get_or_init(|| {
        Regex::new(
            r#"(?:--token(?:=|\s+)|TUNNEL_TOKEN\s*[=:]\s*|service\s+install\s+)['"]?([^\s'"\\;&|]+)['"]?"#,
        )
        .expect("valid command token regex")
    });
    if let Some(last_cap) = cmd_re.captures_iter(trimmed).last()
        && let Some(tok) = last_cap.get(1).map(|m| m.as_str())
        && tok.len() >= 16
    {
        return Ok(tok.to_string());
    }

    // Tier 3: Raw token pasted directly (strip optional surrounding quotes/semicolons).
    let stripped = trimmed.trim_matches(|c| c == '"' || c == '\'' || c == ';');
    if stripped.contains(char::is_whitespace) {
        return Err(
            "Could not find a tunnel token in the pasted text. Paste the token or full Cloudflare install/run command."
                .to_string(),
        );
    }
    if stripped.len() < 16 {
        return Err("Tunnel token looks too short or invalid.".to_string());
    }
    Ok(stripped.to_string())
}

pub fn platform_asset_spec() -> Result<(&'static str, bool), String> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => Ok(("cloudflared-darwin-arm64.tgz", true)),
        ("macos", "x86_64") => Ok(("cloudflared-darwin-amd64.tgz", true)),
        ("windows", "x86_64") | ("windows", "aarch64") => {
            Ok(("cloudflared-windows-amd64.exe", false))
        }
        ("linux", "aarch64") => Ok(("cloudflared-linux-arm64", false)),
        ("linux", "x86_64") => Ok(("cloudflared-linux-amd64", false)),
        (os, arch) => Err(format!("Unsupported platform for cloudflared: {os}/{arch}")),
    }
}

pub fn extract_sha256_from_release_body(body: &str, asset_name: &str) -> Option<String> {
    let escaped = regex::escape(asset_name);
    // Matches "cloudflared-darwin-arm64.tgz: <64-hex>" or "| cloudflared-... | <64-hex> |"
    let after_name = Regex::new(&format!(r"{escaped}[^0-9a-fA-F\r\n]*([0-9a-fA-F]{{64}})")).ok()?;
    // Matches "<64-hex>  cloudflared-darwin-arm64.tgz"
    let before_name =
        Regex::new(&format!(r"([0-9a-fA-F]{{64}})[^0-9a-fA-F\r\n]+{escaped}")).ok()?;

    for line in body.lines() {
        if !line.contains(asset_name) {
            continue;
        }
        if let Some(caps) = after_name.captures(line)
            && let Some(m) = caps.get(1)
        {
            return Some(m.as_str().to_ascii_lowercase());
        }
        if let Some(caps) = before_name.captures(line)
            && let Some(m) = caps.get(1)
        {
            return Some(m.as_str().to_ascii_lowercase());
        }
    }
    None
}

pub fn extract_binary_from_tgz(tgz_bytes: &[u8]) -> Result<Vec<u8>, String> {
    let gz = GzDecoder::new(tgz_bytes);
    let mut archive = Archive::new(gz);
    let entries = archive
        .entries()
        .map_err(|e| format!("Failed reading .tgz archive: {e}"))?;

    for entry_res in entries {
        let mut entry = entry_res.map_err(|e| format!("Corrupt .tgz entry: {e}"))?;
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let path = entry
            .path()
            .map_err(|e| format!("Invalid archive entry path: {e}"))?;
        let is_cloudflared = path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n == "cloudflared");
        if is_cloudflared {
            let mut buf = Vec::new();
            entry
                .read_to_end(&mut buf)
                .map_err(|e| format!("Failed reading cloudflared from archive: {e}"))?;
            return Ok(buf);
        }
    }

    Err("cloudflared binary not found inside .tgz archive".to_string())
}

pub fn parse_quick_tunnel_url(line: &str) -> Option<String> {
    static QUICK_URL_RE: OnceLock<Regex> = OnceLock::new();
    let re = QUICK_URL_RE.get_or_init(|| {
        Regex::new(r"https://[a-zA-Z0-9-]+\.trycloudflare\.com").expect("valid quick tunnel regex")
    });
    re.find(line).map(|m| m.as_str().to_string())
}

pub fn parse_ingress_config_line(
    line: &str,
    expected_port: u16,
) -> Option<(Option<String>, Option<String>)> {
    if !line.contains("Updated to new configuration") || !line.contains("ingress") {
        return None;
    }

    // Handle both raw JSON and logfmt escaped JSON (e.g. config="{\"ingress\":[...]}")
    let normalized = line.replace("\\\"", "\"");
    static HOSTNAME_RE: OnceLock<Regex> = OnceLock::new();
    static SERVICE_RE: OnceLock<Regex> = OnceLock::new();
    let hostname_re = HOSTNAME_RE
        .get_or_init(|| Regex::new(r#""hostname"\s*:\s*"([^"]+)""#).expect("valid hostname regex"));
    let service_re = SERVICE_RE
        .get_or_init(|| Regex::new(r#""service"\s*:\s*"([^"]+)""#).expect("valid service regex"));

    let detected_url = hostname_re
        .captures(&normalized)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().trim())
        .filter(|h| !h.is_empty() && *h != "*")
        .map(|h| format!("https://{h}"));

    let mut warning = None;
    for cap in service_re.captures_iter(&normalized) {
        let Some(svc) = cap.get(1).map(|m| m.as_str()) else {
            continue;
        };
        if svc.starts_with("http_status:") {
            continue;
        }
        if svc.contains("host.docker.internal") {
            warning = Some(format!(
                "Cloudflare ingress points to '{svc}' (Docker/OrbStack). Update it to http://127.0.0.1:{expected_port} for built-in tunnel mode."
            ));
            break;
        }
        if let Ok(parsed) = url::Url::parse(svc)
            && matches!(parsed.host_str(), Some("127.0.0.1" | "localhost"))
            && let Some(port) = parsed.port()
            && port != expected_port
        {
            warning = Some(format!(
                "Cloudflare ingress points to '{svc}', but AirMic is configured for port {expected_port}."
            ));
            break;
        }
    }

    if detected_url.is_none() && warning.is_none() {
        return None;
    }
    Some((detected_url, warning))
}

pub fn parse_connection_protocol(line: &str) -> Option<String> {
    if !line.contains("Registered tunnel connection") {
        return None;
    }
    let lower = line.to_ascii_lowercase();
    if lower.contains("protocol=quic") {
        Some("quic".to_string())
    } else if lower.contains("protocol=http2") {
        Some("http2".to_string())
    } else {
        None
    }
}

pub fn classify_tunnel_error(line: &str) -> Option<String> {
    let lower = line.to_ascii_lowercase();
    if lower.contains("provided tunnel token is not valid")
        || lower.contains("failed to parse tunnel token")
        || lower.contains("invalid tunnel secret")
        || lower.contains("401 unauthorized")
        || lower.contains("unauthorized: ")
    {
        Some("Invalid or unauthorized Cloudflare Tunnel token.".to_string())
    } else {
        None
    }
}

#[cfg(target_os = "windows")]
mod win_job {
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject,
    };
    use windows::core::PCWSTR;

    pub struct WinJobObject(HANDLE);

    unsafe impl Send for WinJobObject {}
    unsafe impl Sync for WinJobObject {}

    impl Drop for WinJobObject {
        fn drop(&mut self) {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }

    impl WinJobObject {
        pub fn attach(raw_process_handle: *mut std::ffi::c_void) -> Result<Self, String> {
            unsafe {
                let job = CreateJobObjectW(None, PCWSTR::null())
                    .map_err(|e| format!("CreateJobObjectW failed: {e}"))?;
                let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
                info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                if let Err(err) = SetInformationJobObject(
                    job,
                    JobObjectExtendedLimitInformation,
                    (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                    std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                ) {
                    let _ = CloseHandle(job);
                    return Err(format!("SetInformationJobObject failed: {err}"));
                }
                if let Err(err) = AssignProcessToJobObject(job, HANDLE(raw_process_handle)) {
                    let _ = CloseHandle(job);
                    return Err(format!("AssignProcessToJobObject failed: {err}"));
                }
                Ok(Self(job))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::Compression;
    use flate2::write::GzEncoder;

    #[test]
    fn normalizes_all_cloudflare_dashboard_commands() {
        let tok = "eyJhIjoiYWJjZGVmMTIzNDU2Nzg5MCIsInQiOiIxMjM0NTY3OCIsInMiOiJ4eXphYmMxMjMifQ==";
        assert_eq!(normalize_tunnel_token(tok).unwrap(), tok);
        assert_eq!(
            normalize_tunnel_token(&format!("  brew install cloudflared && sudo cloudflared service install {tok}  ")).unwrap(),
            tok
        );
        assert_eq!(
            normalize_tunnel_token(&format!("sudo cloudflared service install {tok}")).unwrap(),
            tok
        );
        assert_eq!(
            normalize_tunnel_token(&format!("cloudflared.exe service install '{tok}'")).unwrap(),
            tok
        );
        assert_eq!(
            normalize_tunnel_token(&format!("cloudflared tunnel run --token \"{tok}\"")).unwrap(),
            tok
        );
        assert_eq!(
            normalize_tunnel_token(&format!(
                "curl -L --output cloudflared.deb https://example.com/cf.deb && \n sudo dpkg -i cloudflared.deb && \n sudo cloudflared service install {tok}"
            ))
            .unwrap(),
            tok
        );
        assert_eq!(
            normalize_tunnel_token(&format!(
                "docker run cloudflare/cloudflared:latest tunnel --no-autoupdate run --token {tok}"
            ))
            .unwrap(),
            tok
        );
        assert_eq!(
            normalize_tunnel_token(&format!("TUNNEL_TOKEN=\"{tok}\"")).unwrap(),
            tok
        );
        assert_eq!(
            normalize_tunnel_token(&format!("cloudflared tunnel run --token={tok}")).unwrap(),
            tok
        );
        let alt_tok = "non_jwt_tunnel_token_1234567890";
        assert_eq!(
            normalize_tunnel_token(&format!("cloudflared tunnel run --token {alt_tok}")).unwrap(),
            alt_tok
        );
        assert!(normalize_tunnel_token("").is_err());
        assert!(normalize_tunnel_token("short").is_err());
        assert!(normalize_tunnel_token("brew install cloudflared").is_err());
        assert!(normalize_tunnel_token("two random words here").is_err());
    }

    #[test]
    fn compares_cloudflared_versions_numerically() {
        assert!(is_newer_version("2025.11.1", "2026.2.0"));
        assert!(is_newer_version("2026.2.2", "v2026.2.10"));
        assert!(!is_newer_version("2026.2.10", "2026.2.10"));
        assert!(!is_newer_version("2026.3.0", "2026.2.10"));
    }

    #[test]
    fn extracts_sha256_from_release_body_variants() {
        let hash = "898c3fbb9660b56c1badc03e9cb978e9c503c206dc9ce611126da681de726d60";
        let body_colon = format!(
            "cloudflared-linux-amd64: 0000000000000000000000000000000000000000000000000000000000000000\n\
             cloudflared-darwin-arm64.tgz: {hash}\n"
        );
        assert_eq!(
            extract_sha256_from_release_body(&body_colon, "cloudflared-darwin-arm64.tgz")
                .as_deref(),
            Some(hash)
        );

        let body_sha256sum = format!("{hash}  cloudflared-darwin-arm64.tgz\n");
        assert_eq!(
            extract_sha256_from_release_body(&body_sha256sum, "cloudflared-darwin-arm64.tgz")
                .as_deref(),
            Some(hash)
        );
    }

    #[test]
    fn extracts_cloudflared_binary_from_tgz() {
        let payload = b"#!/bin/sh\necho cloudflared\n";
        let mut tgz_buf = Vec::new();
        {
            let enc = GzEncoder::new(&mut tgz_buf, Compression::default());
            let mut tar = tar::Builder::new(enc);
            let mut header = tar::Header::new_gnu();
            header.set_size(payload.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            tar.append_data(&mut header, "cloudflared", &payload[..])
                .unwrap();
            tar.finish().unwrap();
        }
        let extracted = extract_binary_from_tgz(&tgz_buf).unwrap();
        assert_eq!(extracted, payload);
    }

    #[test]
    fn parses_quick_tunnel_url_and_protocol() {
        let line = "2026-12-06T12:00:00Z INF |  https://cool-wind-1234.trycloudflare.com  |";
        assert_eq!(
            parse_quick_tunnel_url(line).as_deref(),
            Some("https://cool-wind-1234.trycloudflare.com")
        );
        assert_eq!(
            parse_connection_protocol(
                "2026-12-06T12:00:01Z INF Registered tunnel connection connIndex=0 protocol=quic"
            )
            .as_deref(),
            Some("quic")
        );
        assert_eq!(
            parse_connection_protocol(
                "2026-12-06T12:00:01Z INF Registered tunnel connection connIndex=0 protocol=http2"
            )
            .as_deref(),
            Some("http2")
        );
    }

    #[test]
    fn parses_ingress_config_for_hostname_and_warnings() {
        let logfmt_line = r#"2026-12-06T12:00:00Z INF Updated to new configuration config="{\"ingress\":[{\"hostname\":\"airmic.example.com\",\"service\":\"http://host.docker.internal:8443\"},{\"service\":\"http_status:404\"}]}" version=3"#;
        let (url, warn) = parse_ingress_config_line(logfmt_line, 8443).unwrap();
        assert_eq!(url.as_deref(), Some("https://airmic.example.com"));
        assert!(warn.as_deref().unwrap().contains("host.docker.internal"));

        let port_mismatch = r#"INF Updated to new configuration config={"ingress":[{"hostname":"mic.example.com","service":"http://127.0.0.1:9999"},{"service":"http_status:404"}]}"#;
        let (url2, warn2) = parse_ingress_config_line(port_mismatch, 8443).unwrap();
        assert_eq!(url2.as_deref(), Some("https://mic.example.com"));
        assert!(warn2.as_deref().unwrap().contains("8443"));

        let clean = r#"INF Updated to new configuration config={"ingress":[{"hostname":"mic.example.com","service":"http://127.0.0.1:8443"},{"service":"http_status:404"}]}"#;
        let (url3, warn3) = parse_ingress_config_line(clean, 8443).unwrap();
        assert_eq!(url3.as_deref(), Some("https://mic.example.com"));
        assert!(warn3.is_none());
    }

    #[test]
    fn classifies_invalid_token_errors() {
        assert!(
            classify_tunnel_error("ERR Provided Tunnel token is not valid.")
                .is_some()
        );
        assert!(
            classify_tunnel_error("INF Registered tunnel connection")
                .is_none()
        );
    }
}
