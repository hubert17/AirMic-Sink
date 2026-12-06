pub mod auth;
pub mod ice_endpoint;
pub mod static_assets;
pub mod ws_hub;

use crate::auth::{IpRateLimiter, extract_client_ip, verify_passcode};
use crate::ice_endpoint::IceServerResolver;
use crate::static_assets::serve_static_asset;
use crate::ws_hub::{InProcessSignalingBridge, ws_handler};
use airmic_protocol::TurnConfig;
use anyhow::Result;
use axum::extract::{ConnectInfo, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use parking_lot::RwLock;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Semaphore, watch};
use tokio::task::JoinHandle;

#[derive(Debug, Clone)]
pub struct ServerConfig {
    pub port: u16,
    pub bind_all_interfaces: bool,
    pub public_tunnel_url: String,
    pub passcode: String,
    pub turn: TurnConfig,
    pub turn_secret: String,
}

pub struct ServerState {
    pub passcode: RwLock<String>,
    pub ice_resolver: Arc<IceServerResolver>,
    pub rate_limiter: IpRateLimiter,
    pub bridge: Arc<InProcessSignalingBridge>,
    pub allowed_origin: RwLock<Option<(String, String, Option<u16>)>>,
    pub auth_semaphore: Arc<Semaphore>,
    pub shutdown_rx: watch::Receiver<bool>,
}

pub struct EmbeddedServerHandle {
    pub local_addr: SocketAddr,
    state: Arc<ServerState>,
    shutdown_tx: watch::Sender<bool>,
    task_handle: Option<JoinHandle<()>>,
}

fn parse_allowed_origin(tunnel_url: &str) -> Option<(String, String, Option<u16>)> {
    let trimmed = tunnel_url.trim();
    if trimmed.is_empty() {
        return None;
    }
    let parsed = url::Url::parse(trimmed).ok()?;
    let host = parsed.host_str()?.to_string();
    Some((
        parsed.scheme().to_string(),
        host,
        parsed.port_or_known_default(),
    ))
}

impl EmbeddedServerHandle {
    pub async fn start(
        cfg: ServerConfig,
        bridge: Arc<InProcessSignalingBridge>,
    ) -> Result<Self> {
        if cfg.port != 0 {
            let v4_probe = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), cfg.port);
            let v6_probe = SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), cfg.port);
            let probe_timeout = Duration::from_millis(120);
            let in_use = matches!(
                tokio::time::timeout(probe_timeout, TcpStream::connect(v4_probe)).await,
                Ok(Ok(_))
            ) || matches!(
                tokio::time::timeout(probe_timeout, TcpStream::connect(v6_probe)).await,
                Ok(Ok(_))
            );
            if in_use {
                anyhow::bail!(
                    "Port {} is already in use by another app or Docker/OrbStack container. Stop it or pick a different port in Pair / Tunnel.",
                    cfg.port
                );
            }
        }

        let host = if cfg.bind_all_interfaces {
            IpAddr::V4(Ipv4Addr::UNSPECIFIED)
        } else {
            IpAddr::V4(Ipv4Addr::LOCALHOST)
        };
        let bind_addr = SocketAddr::new(host, cfg.port);
        let listener = TcpListener::bind(bind_addr).await?;
        let local_addr = listener.local_addr()?;

        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
        let ice_resolver = Arc::new(IceServerResolver::new(cfg.turn, cfg.turn_secret));
        let state = Arc::new(ServerState {
            passcode: RwLock::new(cfg.passcode),
            ice_resolver,
            rate_limiter: IpRateLimiter::default(),
            bridge,
            allowed_origin: RwLock::new(parse_allowed_origin(&cfg.public_tunnel_url)),
            auth_semaphore: Arc::new(Semaphore::new(32)),
            shutdown_rx: shutdown_rx.clone(),
        });

        let app = Router::new()
            .route("/healthz", get(healthz_handler))
            .route("/api/ice-servers", get(ice_servers_handler))
            .route("/ws", get(ws_handler))
            .fallback(serve_static_asset)
            .with_state(state.clone());

        let task_handle = tokio::spawn(async move {
            tracing::info!("Embedded AirMic server listening on http://{local_addr}");
            let server = axum::serve(
                listener,
                app.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .with_graceful_shutdown(async move {
                while !*shutdown_rx.borrow() {
                    if shutdown_rx.changed().await.is_err() {
                        break;
                    }
                }
            });

            if let Err(err) = server.await {
                tracing::error!("Embedded AirMic server error: {err}");
            }
            tracing::info!("Embedded AirMic server stopped.");
        });

        Ok(Self {
            local_addr,
            state,
            shutdown_tx,
            task_handle: Some(task_handle),
        })
    }

    pub fn ice_resolver(&self) -> Arc<IceServerResolver> {
        self.state.ice_resolver.clone()
    }

    pub fn update_passcode(&self, passcode: String) {
        *self.state.passcode.write() = passcode;
    }

    pub fn update_turn(&self, turn: TurnConfig, turn_secret: String) {
        self.state.ice_resolver.update_turn(turn, turn_secret);
    }

    pub fn update_public_tunnel_url(&self, tunnel_url: &str) {
        *self.state.allowed_origin.write() = parse_allowed_origin(tunnel_url);
    }

    pub fn stop(&mut self) {
        let _ = self.shutdown_tx.send(true);
    }

    pub async fn shutdown(mut self) {
        let _ = self.shutdown_tx.send(true);
        if let Some(mut handle) = self.task_handle.take()
            && tokio::time::timeout(Duration::from_secs(2), &mut handle)
                .await
                .is_err()
        {
            handle.abort();
            let _ = handle.await;
        }
    }
}

impl Drop for EmbeddedServerHandle {
    fn drop(&mut self) {
        self.stop();
        if let Some(handle) = self.task_handle.take() {
            handle.abort();
        }
    }
}

async fn healthz_handler() -> Response {
    let mut resp = (
        StatusCode::OK,
        Json(serde_json::json!({
            "ok": true,
            "service": "airmic-sink",
            "version": env!("CARGO_PKG_VERSION"),
        })),
    )
        .into_response();
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

async fn ice_servers_handler(
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    State(state): State<Arc<ServerState>>,
) -> Response {
    let client_ip = extract_client_ip(&headers, peer);
    if state.rate_limiter.is_blocked(client_ip) {
        return (StatusCode::TOO_MANY_REQUESTS, "Rate limited").into_response();
    }

    let provided = headers
        .get("x-airmic-passcode")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let expected = state.passcode.read().clone();
    if !verify_passcode(provided, &expected) {
        state.rate_limiter.record_failure(client_ip);
        return (StatusCode::UNAUTHORIZED, "Invalid passcode").into_response();
    }

    state.rate_limiter.clear_ip(client_ip);
    let ice_servers = state.ice_resolver.resolve().await;

    let mut resp = (StatusCode::OK, Json(serde_json::json!({ "iceServers": ice_servers }))).into_response();
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp.headers_mut().insert(
        header::HeaderName::from_static("x-accel-buffering"),
        HeaderValue::from_static("no"),
    );
    resp
}

#[cfg(test)]
mod tests {
    use super::*;
    use airmic_protocol::{AudioPreset, ClientToServerMessage, ServerToClientMessage};
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::connect_async;
    use tokio_tungstenite::tungstenite::Message as WsMsg;

    #[tokio::test]
    async fn healthz_ice_auth_and_ws_signaling_roundtrip() {
        let (bridge, mut to_rx) = InProcessSignalingBridge::new();
        let bridge = Arc::new(bridge);

        let srv = EmbeddedServerHandle::start(
            ServerConfig {
                port: 0,
                bind_all_interfaces: false,
                public_tunnel_url: String::new(),
                passcode: "ABCD-EFGH".to_string(),
                turn: TurnConfig::default(),
                turn_secret: String::new(),
            },
            bridge.clone(),
        )
        .await
        .unwrap();

        let base_http = format!("http://{}", srv.local_addr);
        let client = reqwest::Client::new();

        let h = client.get(format!("{base_http}/healthz")).send().await.unwrap();
        assert_eq!(h.status(), 200);
        assert_eq!(h.headers().get("cache-control").unwrap(), "no-store");

        let unauth = client
            .get(format!("{base_http}/api/ice-servers"))
            .send()
            .await
            .unwrap();
        assert_eq!(unauth.status(), 401);

        let ok_ice = client
            .get(format!("{base_http}/api/ice-servers"))
            .header("x-airmic-passcode", "ABCD-EFGH")
            .send()
            .await
            .unwrap();
        assert_eq!(ok_ice.status(), 200);
        let body: serde_json::Value = ok_ice.json().await.unwrap();
        assert!(!body["iceServers"].as_array().unwrap().is_empty());

        // WS handshake + single client replacement test
        let ws_url = format!("ws://{}/ws", srv.local_addr);
        let (ws1, _) = connect_async(&ws_url).await.unwrap();
        let (mut w1, mut r1) = ws1.split();
        w1.send(WsMsg::Text(
            serde_json::to_string(&ClientToServerMessage::Auth {
                passcode: "ABCD-EFGH".to_string(),
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();

        let first = r1.next().await.unwrap().unwrap();
        let parsed: ServerToClientMessage = serde_json::from_str(first.to_text().unwrap()).unwrap();
        assert!(matches!(parsed, ServerToClientMessage::AuthOk { .. }));

        // Offer forwarding into InProcessSignalingBridge
        w1.send(WsMsg::Text(
            serde_json::to_string(&ClientToServerMessage::Offer {
                sdp: "v=0".to_string(),
                preset: AudioPreset::StudioVoice,
                is_test: false,
                ice_restart: false,
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();
        let recv = to_rx.recv().await.unwrap();
        assert!(matches!(recv, ClientToServerMessage::Offer { .. }));

        // Second phone replaces first phone
        let (ws2, _) = connect_async(&ws_url).await.unwrap();
        let (mut w2, mut r2) = ws2.split();
        w2.send(WsMsg::Text(
            serde_json::to_string(&ClientToServerMessage::Auth {
                passcode: "ABCD-EFGH".to_string(),
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();
        let ok2: ServerToClientMessage =
            serde_json::from_str(r2.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
        assert!(matches!(ok2, ServerToClientMessage::AuthOk { .. }));

        let replaced_msg: ServerToClientMessage = loop {
            match r1.next().await.unwrap().unwrap() {
                WsMsg::Text(txt) => break serde_json::from_str(&txt).unwrap(),
                WsMsg::Ping(_) | WsMsg::Pong(_) => continue,
                other => panic!("Unexpected WS frame: {other:?}"),
            }
        };
        assert!(matches!(replaced_msg, ServerToClientMessage::Replaced));

        // Static security headers & non-API SPA fallback rejection
        let missing_api = client
            .get(format!("{base_http}/api/nonexistent"))
            .send()
            .await
            .unwrap();
        assert_eq!(missing_api.status(), 404);

        let bad_method = client
            .post(format!("{base_http}/"))
            .send()
            .await
            .unwrap();
        assert_eq!(bad_method.status(), 405);

        let bound_port = srv.local_addr.port();
        srv.shutdown().await;
        // Port must be immediately re-bindable after shutdown()
        let rebound = TcpListener::bind(("127.0.0.1", bound_port)).await;
        assert!(rebound.is_ok(), "Port stayed bound after shutdown()");
    }

    #[tokio::test]
    async fn rejects_port_already_in_use() {
        let occupied = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = occupied.local_addr().unwrap().port();
        let (bridge, _rx) = InProcessSignalingBridge::new();

        let err = match EmbeddedServerHandle::start(
            ServerConfig {
                port,
                bind_all_interfaces: false,
                public_tunnel_url: String::new(),
                passcode: "ABCD-EFGH".to_string(),
                turn: TurnConfig::default(),
                turn_secret: String::new(),
            },
            Arc::new(bridge),
        )
        .await
        {
            Ok(_) => panic!("expected port-in-use error"),
            Err(err) => err,
        };
        assert!(
            err.to_string().contains("already in use"),
            "unexpected error: {err}"
        );
    }

    #[tokio::test]
    async fn updates_allowed_origin_live_when_tunnel_url_changes() {
        let (bridge, _rx) = InProcessSignalingBridge::new();
        let srv = EmbeddedServerHandle::start(
            ServerConfig {
                port: 0,
                bind_all_interfaces: false,
                public_tunnel_url: String::new(),
                passcode: "ABCD-EFGH".to_string(),
                turn: TurnConfig::default(),
                turn_secret: String::new(),
            },
            Arc::new(bridge),
        )
        .await
        .unwrap();

        assert!(srv.state.allowed_origin.read().is_none());
        srv.update_public_tunnel_url("https://mic.example.com");
        assert_eq!(
            srv.state.allowed_origin.read().clone(),
            Some(("https".to_string(), "mic.example.com".to_string(), Some(443)))
        );
        srv.update_public_tunnel_url("");
        assert!(srv.state.allowed_origin.read().is_none());

        srv.shutdown().await;
    }
}
