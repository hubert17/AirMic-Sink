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
use std::time::Duration;
use tokio::sync::mpsc;

const AUTH_TIMEOUT: Duration = Duration::from_secs(5);
const WS_KEEPALIVE_INTERVAL: Duration = Duration::from_secs(25);

/// Zero-hop in-process signaling bridge connecting `airmic-server` WebSocket hub
/// directly to `airmic-rtc` inside the desktop app.
pub struct InProcessSignalingBridge {
    /// Messages arriving from the authenticated mobile browser -> receiver engine.
    pub to_receiver_tx: mpsc::UnboundedSender<ClientToServerMessage>,
    /// Receiver engine -> mobile browser sender slot (swapped when a new phone connects).
    pub active_client_tx: parking_lot::Mutex<Option<mpsc::UnboundedSender<ServerToClientMessage>>>,
}

impl InProcessSignalingBridge {
    pub fn new() -> (Self, mpsc::UnboundedReceiver<ClientToServerMessage>) {
        let (tx, rx) = mpsc::unbounded_channel();
        (
            Self {
                to_receiver_tx: tx,
                active_client_tx: parking_lot::Mutex::new(None),
            },
            rx,
        )
    }

    pub fn send_to_mobile(&self, msg: ServerToClientMessage) {
        if let Some(tx) = self.active_client_tx.lock().as_ref() {
            let _ = tx.send(msg);
        }
    }
}

pub async fn ws_handler(
    ws: WebSocketUpgrade,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    State(state): State<Arc<ServerState>>,
) -> Response {
    let client_ip = extract_client_ip(&headers, peer);
    if state.rate_limiter.is_blocked(client_ip) {
        tracing::warn!("Blocked rate-limited WebSocket upgrade from {client_ip}");
        return (StatusCode::TOO_MANY_REQUESTS, "Too many failed auth attempts").into_response();
    }

    let mut resp = ws.on_upgrade(move |socket| handle_socket(socket, client_ip, state));
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp.headers_mut().insert(
        header::HeaderName::from_static("x-accel-buffering"),
        HeaderValue::from_static("no"),
    );
    resp
}

async fn handle_socket(
    socket: WebSocket,
    client_ip: std::net::IpAddr,
    state: Arc<ServerState>,
) {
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

    state.rate_limiter.clear_ip(client_ip);
    let session_id = format!("sess-{:08x}", rand::random::<u32>());
    tracing::info!("Mobile client authenticated from {client_ip} (session={session_id})");

    // 2. Replace any previously connected mobile client cleanly
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<ServerToClientMessage>();
    {
        let mut active = state.bridge.active_client_tx.lock();
        if let Some(prev_tx) = active.replace(out_tx.clone()) {
            let _ = prev_tx.send(ServerToClientMessage::Replaced);
        }
    }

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

    let mut keepalive = tokio::time::interval_at(
        tokio::time::Instant::now() + WS_KEEPALIVE_INTERVAL,
        WS_KEEPALIVE_INTERVAL,
    );
    keepalive.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    loop {
        tokio::select! {
            _ = keepalive.tick() => {
                // Beats Cloudflare Tunnel's 100s idle WebSocket timeout
                if ws_tx.send(Message::Ping(Vec::new().into())).await.is_err() {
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
            maybe_in = ws_rx.next() => {
                match maybe_in {
                    Some(Ok(Message::Text(txt))) => {
                        if let Ok(parsed) = serde_json::from_str::<ClientToServerMessage>(&txt) {
                            match parsed {
                                ClientToServerMessage::Ping => {
                                    let _ = out_tx.send(ServerToClientMessage::Pong);
                                }
                                ClientToServerMessage::Auth { .. } => {}
                                other => {
                                    let _ = state.bridge.to_receiver_tx.send(other);
                                }
                            }
                        }
                    }
                    Some(Ok(Message::Close(_))) | None => break,
                    Some(Ok(_)) => {}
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
        let mut active = state.bridge.active_client_tx.lock();
        if let Some(current) = active.as_ref()
            && current.same_channel(&out_tx)
        {
            *active = None;
        }
    }
    tracing::info!("Mobile client disconnected ({client_ip}, session={session_id})");
}
