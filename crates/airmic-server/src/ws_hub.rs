use crate::ServerState;
use crate::auth::{extract_client_ip, verify_passcode};
use airmic_protocol::{ClientToServerMessage, ServerToClientMessage};
use axum::extract::ws::{Message, WebSocket};
use axum::extract::{ConnectInfo, State, WebSocketUpgrade};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use futures_util::{SinkExt, StreamExt};
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::sync::mpsc;

const AUTH_TIMEOUT: Duration = Duration::from_secs(5);
const WS_KEEPALIVE_INTERVAL: Duration = Duration::from_secs(25);
const WS_MAX_MESSAGE_BYTES: usize = 64 * 1024;
const RECEIVER_QUEUE_CAPACITY: usize = 128;
const CLIENT_OUT_CAPACITY: usize = 64;

pub struct ActiveWsClient {
    pub tx: mpsc::Sender<ServerToClientMessage>,
    pub replaced: Arc<AtomicBool>,
}

/// Zero-hop in-process signaling bridge connecting `airmic-server` WebSocket hub
/// directly to `airmic-rtc` inside the desktop app.
pub struct InProcessSignalingBridge {
    /// Messages arriving from the authenticated mobile browser -> receiver engine.
    pub to_receiver_tx: mpsc::Sender<ClientToServerMessage>,
    /// Receiver engine -> mobile browser sender slot (swapped when a new phone connects).
    pub active_client: parking_lot::Mutex<Option<ActiveWsClient>>,
}

impl InProcessSignalingBridge {
    pub fn new() -> (Self, mpsc::Receiver<ClientToServerMessage>) {
        let (tx, rx) = mpsc::channel(RECEIVER_QUEUE_CAPACITY);
        (
            Self {
                to_receiver_tx: tx,
                active_client: parking_lot::Mutex::new(None),
            },
            rx,
        )
    }

    pub fn send_to_mobile(&self, msg: ServerToClientMessage) {
        if let Some(client) = self.active_client.lock().as_ref() {
            let _ = client.tx.try_send(msg);
        }
    }

    pub fn set_test_active_client(&self, tx: mpsc::Sender<ServerToClientMessage>) {
        *self.active_client.lock() = Some(ActiveWsClient {
            tx,
            replaced: Arc::new(AtomicBool::new(false)),
        });
    }
}

fn is_allowed_ws_origin(headers: &HeaderMap, allowed_origin: Option<&(String, String, Option<u16>)>) -> bool {
    let Some(origin_raw) = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) else {
        // Native clients and non-browser WebSocket tests omit Origin
        return true;
    };
    let Ok(origin_url) = url::Url::parse(origin_raw.trim()) else {
        return false;
    };
    let Some(origin_host) = origin_url.host_str() else {
        return false;
    };
    if matches!(origin_host, "localhost" | "127.0.0.1" | "::1" | "[::1]") {
        return true;
    }
    if let Some(host_hdr) = headers.get(header::HOST).and_then(|v| v.to_str().ok()) {
        let host_only = host_hdr
            .trim()
            .strip_prefix('[')
            .and_then(|s| s.split(']').next())
            .unwrap_or_else(|| host_hdr.trim().split(':').next().unwrap_or(""));
        if !host_only.is_empty() && origin_host.eq_ignore_ascii_case(host_only) {
            return true;
        }
    }
    if let Some((scheme, host, port)) = allowed_origin
        && origin_url.scheme().eq_ignore_ascii_case(scheme)
        && origin_host.eq_ignore_ascii_case(host)
        && (port.is_none() || origin_url.port_or_known_default() == *port)
    {
        return true;
    }
    false
}

pub async fn ws_handler(
    ws: WebSocketUpgrade,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    State(state): State<Arc<ServerState>>,
) -> Response {
    let allowed_origin = state.allowed_origin.read().clone();
    if !is_allowed_ws_origin(&headers, allowed_origin.as_ref()) {
        tracing::warn!("Rejected WebSocket upgrade with disallowed Origin from {peer}");
        return (StatusCode::FORBIDDEN, "Disallowed WebSocket Origin").into_response();
    }

    let client_ip = extract_client_ip(&headers, peer);
    if state.rate_limiter.is_blocked(client_ip) {
        tracing::warn!("Blocked rate-limited WebSocket upgrade from {client_ip}");
        return (StatusCode::TOO_MANY_REQUESTS, "Too many failed auth attempts").into_response();
    }

    let mut resp = ws
        .max_message_size(WS_MAX_MESSAGE_BYTES)
        .max_frame_size(WS_MAX_MESSAGE_BYTES)
        .on_upgrade(move |socket| handle_socket(socket, client_ip, state));
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp.headers_mut().insert(
        header::HeaderName::from_static("x-accel-buffering"),
        HeaderValue::from_static("no"),
    );
    resp
}

async fn handle_socket(
    mut socket: WebSocket,
    client_ip: std::net::IpAddr,
    state: Arc<ServerState>,
) {
    let auth_permit = match state.auth_semaphore.clone().try_acquire_owned() {
        Ok(permit) => permit,
        Err(_) => {
            tracing::warn!("Too many concurrent unauthenticated WebSocket handshakes; closing {client_ip}");
            let _ = socket.close().await;
            return;
        }
    };

    let (mut ws_tx, mut ws_rx) = socket.split();

    // 1. Require first-frame Auth message within AUTH_TIMEOUT (keeps passcode out of URL logs)
    let auth_frame = tokio::time::timeout(AUTH_TIMEOUT, ws_rx.next()).await;
    let passcode = match auth_frame {
        Ok(Some(Ok(Message::Text(txt)))) => {
            match serde_json::from_str::<ClientToServerMessage>(&txt) {
                Ok(ClientToServerMessage::Auth { passcode }) => passcode,
                _ => {
                    let err_msg = ServerToClientMessage::AuthError {
                        reason: "First message must be Auth".to_string(),
                    };
                    let _ = ws_tx
                        .send(Message::Text(
                            serde_json::to_string(&err_msg).unwrap_or_default().into(),
                        ))
                        .await;
                    let _ = ws_tx.close().await;
                    return;
                }
            }
        }
        _ => {
            let _ = ws_tx.close().await;
            return;
        }
    };

    // Re-check rate limiter inside handle_socket to prevent concurrent-upgrade TOCTOU bypass
    if state.rate_limiter.is_blocked(client_ip) {
        let err_msg = ServerToClientMessage::AuthError {
            reason: "Too many failed auth attempts".to_string(),
        };
        let _ = ws_tx
            .send(Message::Text(
                serde_json::to_string(&err_msg).unwrap_or_default().into(),
            ))
            .await;
        let _ = ws_tx.close().await;
        return;
    }

    let expected = state.passcode.read().clone();
    if !verify_passcode(&passcode, &expected) {
        state.rate_limiter.record_failure(client_ip);
        tracing::warn!("Rejected invalid WebSocket passcode from {client_ip}");
        let err_msg = ServerToClientMessage::AuthError {
            reason: "Invalid passcode".to_string(),
        };
        let _ = ws_tx
            .send(Message::Text(
                serde_json::to_string(&err_msg).unwrap_or_default().into(),
            ))
            .await;
        let _ = ws_tx.close().await;
        return;
    }
    drop(auth_permit);

    state.rate_limiter.clear_ip(client_ip);
    let session_id = format!("sess-{:08x}", rand::random::<u32>());
    tracing::info!("Mobile client authenticated from {client_ip} (session={session_id})");

    // 2. Confirm AuthOk BEFORE evicting any existing phone session
    let ok_msg = ServerToClientMessage::AuthOk {
        session_id: session_id.clone(),
        server_version: env!("CARGO_PKG_VERSION").to_string(),
    };
    if ws_tx
        .send(Message::Text(
            serde_json::to_string(&ok_msg).unwrap_or_default().into(),
        ))
        .await
        .is_err()
    {
        return;
    }

    // 3. Install this connection as active & notify any prior session cleanly
    let (out_tx, mut out_rx) = mpsc::channel::<ServerToClientMessage>(CLIENT_OUT_CAPACITY);
    let replaced_flag = Arc::new(AtomicBool::new(false));
    {
        let mut active = state.bridge.active_client.lock();
        if let Some(prev) = active.replace(ActiveWsClient {
            tx: out_tx.clone(),
            replaced: replaced_flag.clone(),
        }) {
            prev.replaced.store(true, Ordering::Release);
            let _ = prev.tx.try_send(ServerToClientMessage::Replaced);
        }
    }

    let mut shutdown_rx = state.shutdown_rx.clone();
    let mut keepalive = tokio::time::interval_at(
        tokio::time::Instant::now() + WS_KEEPALIVE_INTERVAL,
        WS_KEEPALIVE_INTERVAL,
    );
    keepalive.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut awaiting_pong = false;

    loop {
        tokio::select! {
            biased;
            res = shutdown_rx.changed() => {
                if res.is_err() || *shutdown_rx.borrow() {
                    let _ = ws_tx.close().await;
                    break;
                }
            }
            maybe_out = out_rx.recv() => {
                let Some(msg) = maybe_out else {
                    break;
                };
                let is_replaced = matches!(msg, ServerToClientMessage::Replaced);
                if let Ok(json) = serde_json::to_string(&msg)
                    && ws_tx.send(Message::Text(json.into())).await.is_err()
                {
                    break;
                }
                if is_replaced {
                    let _ = ws_tx.close().await;
                    break;
                }
            }
            _ = keepalive.tick() => {
                if awaiting_pong {
                    tracing::debug!("WebSocket keepalive pong timeout ({client_ip}, session={session_id})");
                    let _ = ws_tx.close().await;
                    break;
                }
                // Beats Cloudflare Tunnel's 100s idle WebSocket timeout
                awaiting_pong = true;
                if ws_tx.send(Message::Ping(Vec::new().into())).await.is_err() {
                    break;
                }
            }
            maybe_in = ws_rx.next() => {
                match maybe_in {
                    Some(Ok(Message::Text(txt))) => {
                        awaiting_pong = false;
                        if replaced_flag.load(Ordering::Acquire) {
                            continue;
                        }
                        if let Ok(parsed) = serde_json::from_str::<ClientToServerMessage>(&txt) {
                            match parsed {
                                ClientToServerMessage::Ping => {
                                    let _ = out_tx.try_send(ServerToClientMessage::Pong);
                                }
                                ClientToServerMessage::Auth { .. } => {}
                                other => {
                                    if !replaced_flag.load(Ordering::Acquire) {
                                        let _ = state.bridge.to_receiver_tx.try_send(other);
                                    }
                                }
                            }
                        }
                    }
                    Some(Ok(Message::Pong(_))) => {
                        awaiting_pong = false;
                    }
                    Some(Ok(Message::Close(_))) | None => break,
                    Some(Ok(_)) => {
                        awaiting_pong = false;
                    }
                    Some(Err(err)) => {
                        tracing::debug!("WS read error ({client_ip}): {err}");
                        break;
                    }
                }
            }
        }
    }

    // Clear slot only if we are still the active sender
    {
        let mut active = state.bridge.active_client.lock();
        if let Some(current) = active.as_ref()
            && current.tx.same_channel(&out_tx)
        {
            *active = None;
        }
    }
    tracing::info!("Mobile client disconnected ({client_ip}, session={session_id})");
}
