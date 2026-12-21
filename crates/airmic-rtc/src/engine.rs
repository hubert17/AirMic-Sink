use crate::sdp::{extract_opus_payload_type, force_sdp_opus_fmtp};
use crate::upstream::{OutgoingAudioConfig, spawn_upstream_worker};
use airmic_audio::jitter_buffer::RtpAudioPacket;
use airmic_audio::pipeline::{AcousticProbeState, AudioPlayoutWorker};
use airmic_audio::{AudioRuntimeControls, AudioSink, AudioSource, TARGET_SAMPLE_RATE};
use airmic_protocol::{
    AudioPreset, ClientToServerMessage, DataChannelMessage, IceCandidatePayload,
    ReceiverTelemetrySnapshot, ServerToClientMessage, ensure_candidate_prefix,
};
use airmic_server::ice_endpoint::IceServerResolver;
use airmic_server::ws_hub::InProcessSignalingBridge;
use anyhow::Result;
use parking_lot::Mutex;
use rtc::interceptor::Registry;
use rtc::media_stream::MediaStreamTrack;
use rtc::peer_connection::configuration::RTCConfigurationBuilder;
use rtc::peer_connection::configuration::interceptor_registry::register_default_interceptors;
use rtc::peer_connection::configuration::media_engine::{MIME_TYPE_OPUS, MediaEngine};
use rtc::peer_connection::sdp::RTCSessionDescription;
use rtc::peer_connection::transport::{RTCIceCandidateInit, RTCIceServer};
use rtc::rtp_transceiver::rtp_sender::{
    RTCRtpCodec, RTCRtpCodecParameters, RTCRtpCodingParameters, RTCRtpEncodingParameters,
    RtpCodecKind,
};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use webrtc::data_channel::{DataChannel, DataChannelEvent};
use webrtc::media_stream::track_local::TrackLocal;
use webrtc::media_stream::track_local::static_sample::TrackLocalStaticSample;
use webrtc::media_stream::track_remote::{TrackRemote, TrackRemoteEvent};
use webrtc::peer_connection::crypto::providers::RingProvider;
use webrtc::peer_connection::{
    PeerConnection, PeerConnectionBuilder, PeerConnectionEventHandler, RTCIceGatheringState,
    RTCPeerConnectionIceEvent, RTCPeerConnectionState, SettingEngineBuilder,
};
use webrtc::runtime::TokioRuntime;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionState {
    Stopped,
    WaitingForClient,
    Connected(AudioPreset),
}

pub type SinkFactory = Arc<dyn Fn(&AudioRuntimeControls) -> Result<Box<dyn AudioSink>> + Send + Sync>;
pub type SourceFactory =
    Arc<dyn Fn(&AudioRuntimeControls) -> Result<Box<dyn AudioSource>> + Send + Sync>;

pub struct ReceiverEngineConfig {
    pub output_sink_uid: Option<String>,
    pub input_capture_uid: Option<String>,
    pub logs_dir: PathBuf,
    pub ice_resolver: Arc<IceServerResolver>,
    pub sink_factory: SinkFactory,
    pub source_factory: Option<SourceFactory>,
}

struct ActivePeer {
    id: u64,
    pc: Arc<dyn PeerConnection>,
    stop_tx: watch::Sender<bool>,
    data_channel: Arc<Mutex<Option<Arc<dyn DataChannel>>>>,
    impulse_tx: Option<mpsc::UnboundedSender<()>>,
    negotiated_pt: Arc<std::sync::atomic::AtomicU8>,
    sender: Option<Arc<dyn webrtc::rtp_transceiver::RtpSender>>,
}

impl ActivePeer {
    async fn shutdown(self) {
        let _ = self.stop_tx.send(true);
        let _ = self.pc.close().await;
    }
}

impl Drop for ActivePeer {
    fn drop(&mut self) {
        let _ = self.stop_tx.send(true);
    }
}

pub struct ReceiverEngineHandle {
    cancel_tx: watch::Sender<bool>,
    state_rx: watch::Receiver<SessionState>,
    probe_trigger_tx: mpsc::UnboundedSender<()>,
    current_ice_type: Arc<Mutex<String>>,
    last_rtt_ms: Arc<Mutex<f32>>,
    has_upstream: Arc<AtomicBool>,
    task_handle: Option<JoinHandle<()>>,
}

impl ReceiverEngineHandle {
    pub fn start(
        bridge: Arc<InProcessSignalingBridge>,
        mut sig_rx: mpsc::Receiver<ClientToServerMessage>,
        controls: Arc<AudioRuntimeControls>,
        cfg: ReceiverEngineConfig,
    ) -> Self {
        let (cancel_tx, mut cancel_rx) = watch::channel(false);
        let (state_tx, state_rx) = watch::channel(SessionState::WaitingForClient);
        let (probe_trigger_tx, mut probe_trigger_rx) = mpsc::unbounded_channel::<()>();
        let current_ice_type = Arc::new(Mutex::new("unknown".to_string()));
        let last_rtt_ms = Arc::new(Mutex::new(0.0_f32));
        let has_upstream = Arc::new(AtomicBool::new(false));

        let ice_type_task = current_ice_type.clone();
        let rtt_task = last_rtt_ms.clone();
        let has_upstream_task = has_upstream.clone();

        let task_handle = tokio::spawn(async move {
            let probe_state = Arc::new(AcousticProbeState::default());

            // Initialize playout worker immediately so sink is hot & ready with zero startup glitch
            let sink = match (cfg.sink_factory)(&controls) {
                Ok(mut s) => {
                    if let Err(err) = s.initialize(TARGET_SAMPLE_RATE, cfg.output_sink_uid.as_deref()) {
                        tracing::error!("AudioSink initialize failed: {err}");
                        let _ = state_tx.send(SessionState::Stopped);
                        return;
                    }
                    s
                }
                Err(err) => {
                    tracing::error!("SinkFactory failed: {err}");
                    let _ = state_tx.send(SessionState::Stopped);
                    return;
                }
            };

            let playout = match AudioPlayoutWorker::start(
                sink,
                controls.clone(),
                AudioPreset::StudioVoice,
                probe_state.clone(),
            ) {
                Ok(w) => w,
                Err(err) => {
                    tracing::error!("Failed starting AudioPlayoutWorker: {err}");
                    let _ = state_tx.send(SessionState::Stopped);
                    return;
                }
            };
            let playout = Arc::new(Mutex::new(Some(playout)));

            let mut _latency_guard: Option<airmic_audio::platform::LatencyActivityGuard> = None;

            let (peer_lost_tx, mut peer_lost_rx) = mpsc::unbounded_channel::<(u64, String)>();
            let active_peer_id = Arc::new(AtomicU64::new(0));
            let mut next_peer_id = 1_u64;
            let mut active_peer: Option<ActivePeer> = None;

            let mut telem_interval = tokio::time::interval(Duration::from_millis(33)); // ~30Hz
            telem_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

            loop {
                tokio::select! {
                    _ = cancel_rx.changed() => {
                        if *cancel_rx.borrow() {
                            break;
                        }
                    }
                    Some(()) = probe_trigger_rx.recv() => {
                        if let Some(peer) = active_peer.as_ref()
                            && let Some(tx) = peer.impulse_tx.as_ref()
                        {
                            let _ = tx.send(());
                        }
                    }
                    _ = telem_interval.tick() => {
                        let dc_opt = active_peer.as_ref().and_then(|p| p.data_channel.lock().clone());
                        if let Some(dc) = dc_opt {
                            let ice_type = ice_type_task.lock().clone();
                            let rtt = *rtt_task.lock();
                            let snap = build_telemetry_snapshot(&controls, rtt, ice_type);
                            let msg = DataChannelMessage::ReceiverTelemetry(snap);
                            if let Ok(txt) = serde_json::to_string(&msg) {
                                let _ = tokio::time::timeout(
                                    Duration::from_millis(40),
                                    dc.send_text(&txt),
                                )
                                .await;
                            }
                        }
                    }
                    Some((lost_id, reason)) = peer_lost_rx.recv() => {
                        if active_peer.as_ref().map(|p| p.id) != Some(lost_id) {
                            // Stale PeerConnection event from an already-replaced session; ignore
                            continue;
                        }
                        tracing::warn!("WebRTC session ended: {reason}");
                        active_peer_id.store(0, Ordering::Release);
                        if let Some(peer) = active_peer.take() {
                            peer.shutdown().await;
                        }
                        _latency_guard = None;
                        has_upstream_task.store(false, Ordering::Release);
                        *ice_type_task.lock() = "unknown".to_string();
                        *rtt_task.lock() = 0.0;
                        controls.reset_session_stats();
                        let _ = state_tx.send(SessionState::WaitingForClient);
                    }
                    maybe_msg = sig_rx.recv() => {
                        let Some(msg) = maybe_msg else {
                            break;
                        };
                        match msg {
                            ClientToServerMessage::Offer { sdp, preset, is_test, ice_restart } => {
                                // Reuse existing PeerConnection on ICE restart if present!
                                if ice_restart && let Some(peer) = active_peer.as_mut() {
                                    if let Some(p) = playout.lock().as_ref() {
                                        p.set_preset(preset);
                                    }
                                    match handle_ice_restart(
                                        &peer.pc,
                                        &sdp,
                                        preset,
                                        &peer.negotiated_pt,
                                        peer.sender.as_ref(),
                                    )
                                    .await
                                    {
                                        Ok(answer_sdp) => {
                                            bridge.send_to_mobile(ServerToClientMessage::Answer { sdp: answer_sdp });
                                            tracing::info!("Completed seamless ICE Restart ({})", preset.label());
                                            continue;
                                        }
                                        Err(err) => {
                                            tracing::warn!("ICE Restart failed ({err}); recreating PeerConnection.");
                                        }
                                    }
                                }

                                // Clear previous peer completely and reset playout jitter/ASRC/DSP state
                                active_peer_id.store(0, Ordering::Release);
                                if let Some(prev) = active_peer.take() {
                                    prev.shutdown().await;
                                }
                                _latency_guard = None;
                                has_upstream_task.store(false, Ordering::Release);
                                *ice_type_task.lock() = "unknown".to_string();
                                *rtt_task.lock() = 0.0;
                                controls.reset_session_stats();
                                let _ = state_tx.send(SessionState::WaitingForClient);
                                if let Some(p) = playout.lock().as_ref() {
                                    p.reset_session(preset);
                                }

                                let peer_id = next_peer_id;
                                next_peer_id = next_peer_id.wrapping_add(1).max(1);
                                active_peer_id.store(peer_id, Ordering::Release);

                                match create_peer_session(
                                    OfferArgs {
                                        peer_id,
                                        active_peer_id: active_peer_id.clone(),
                                        offer_sdp: sdp,
                                        preset,
                                        is_test,
                                        cfg: &cfg,
                                        bridge: bridge.clone(),
                                        controls: controls.clone(),
                                        playout: playout.clone(),
                                        probe_state: probe_state.clone(),
                                        peer_lost_tx: peer_lost_tx.clone(),
                                        state_tx: state_tx.clone(),
                                        ice_type_out: ice_type_task.clone(),
                                        rtt_out: rtt_task.clone(),
                                    }
                                ).await {
                                    Ok(new_peer) => {
                                        _latency_guard = Some(
                                            airmic_audio::platform::LatencyActivityGuard::acquire(
                                                "AirMic low-latency WebRTC audio streaming",
                                            ),
                                        );
                                        has_upstream_task.store(
                                            new_peer.impulse_tx.is_some(),
                                            Ordering::Release,
                                        );
                                        active_peer = Some(new_peer);
                                    }
                                    Err(err) => {
                                        active_peer_id.store(0, Ordering::Release);
                                        tracing::error!("Failed handling SDP Offer: {err}");
                                        bridge.send_to_mobile(ServerToClientMessage::Error {
                                            message: err.to_string(),
                                        });
                                    }
                                }
                            }
                            ClientToServerMessage::Candidate { candidate } => {
                                if let Some(peer) = active_peer.as_mut()
                                    && !candidate.candidate.trim().is_empty()
                                {
                                    let init = RTCIceCandidateInit {
                                        candidate: candidate.candidate,
                                        sdp_mid: candidate.sdp_mid,
                                        sdp_mline_index: candidate.sdp_m_line_index,
                                        username_fragment: None,
                                        ..Default::default()
                                    };
                                    if let Err(err) = peer.pc.add_ice_candidate(init).await {
                                        tracing::debug!("Ignoring remote ICE candidate error: {err}");
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }

            active_peer_id.store(0, Ordering::Release);
            has_upstream_task.store(false, Ordering::Release);
            if let Some(peer) = active_peer.take() {
                peer.shutdown().await;
            }
            let worker_opt = playout.lock().take();
            if let Some(mut worker) = worker_opt {
                let _ = tokio::task::spawn_blocking(move || worker.stop()).await;
            }
            let _ = state_tx.send(SessionState::Stopped);
        });

        Self {
            cancel_tx,
            state_rx,
            probe_trigger_tx,
            current_ice_type,
            last_rtt_ms,
            has_upstream,
            task_handle: Some(task_handle),
        }
    }

    pub fn state(&self) -> SessionState {
        *self.state_rx.borrow()
    }

    pub fn current_rtt_ms(&self) -> f32 {
        *self.last_rtt_ms.lock()
    }

    pub fn current_ice_type(&self) -> String {
        self.current_ice_type.lock().clone()
    }

    pub fn has_upstream(&self) -> bool {
        self.has_upstream.load(Ordering::Acquire)
    }

    pub fn trigger_acoustic_latency_probe(&self) {
        let _ = self.probe_trigger_tx.send(());
    }

    pub fn stop(&self) {
        let _ = self.cancel_tx.send(true);
    }

    pub async fn shutdown(mut self) {
        let _ = self.cancel_tx.send(true);
        if let Some(mut handle) = self.task_handle.take()
            && tokio::time::timeout(Duration::from_secs(3), &mut handle)
                .await
                .is_err()
        {
            handle.abort();
            let _ = handle.await;
        }
    }
}

impl Drop for ReceiverEngineHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

pub fn build_telemetry_snapshot(
    controls: &AudioRuntimeControls,
    rtt_ms: f32,
    ice_candidate_type: String,
) -> ReceiverTelemetrySnapshot {
    ReceiverTelemetrySnapshot {
        rtt_ms,
        jitter_ms: controls.jitter_ms(),
        packet_loss_pct: controls.packet_loss_pct(),
        buffer_fill_ms: controls.buffer_fill_ms(),
        target_buffer_ms: controls.target_buffer_ms(),
        fec_recovered: controls.fec_recovered(),
        plc_frames: controls.plc_frames(),
        underruns: controls.underruns(),
        incoming_vu: controls.incoming_vu(),
        outgoing_vu: controls.outgoing_vu(),
        rnnoise_active: controls.dsp_settings().rnnoise_enabled,
        active_frame_ms: controls.active_frame_ms(),
        ice_candidate_type,
        measured_acoustic_rtt_ms: controls.measured_acoustic_rtt_ms(),
    }
}

struct OfferArgs<'a> {
    peer_id: u64,
    active_peer_id: Arc<AtomicU64>,
    offer_sdp: String,
    preset: AudioPreset,
    is_test: bool,
    cfg: &'a ReceiverEngineConfig,
    bridge: Arc<InProcessSignalingBridge>,
    controls: Arc<AudioRuntimeControls>,
    playout: Arc<Mutex<Option<AudioPlayoutWorker>>>,
    probe_state: Arc<AcousticProbeState>,
    peer_lost_tx: mpsc::UnboundedSender<(u64, String)>,
    state_tx: watch::Sender<SessionState>,
    ice_type_out: Arc<Mutex<String>>,
    rtt_out: Arc<Mutex<f32>>,
}

struct PeerEventHandler {
    peer_id: u64,
    active_peer_id: Arc<AtomicU64>,
    preset: AudioPreset,
    is_test: bool,
    bridge: Arc<InProcessSignalingBridge>,
    controls: Arc<AudioRuntimeControls>,
    playout: Arc<Mutex<Option<AudioPlayoutWorker>>>,
    peer_lost_tx: mpsc::UnboundedSender<(u64, String)>,
    state_tx: watch::Sender<SessionState>,
    data_channel_slot: Arc<Mutex<Option<Arc<dyn DataChannel>>>>,
    ice_type_out: Arc<Mutex<String>>,
    rtt_out: Arc<Mutex<f32>>,
    stop_rx: watch::Receiver<bool>,
    capture_started: Arc<AtomicBool>,
    upstream_args: Option<UpstreamStartArgs>,
}

impl PeerEventHandler {
    #[inline]
    fn is_current(&self) -> bool {
        self.peer_id == self.active_peer_id.load(Ordering::Acquire)
    }
}

struct UpstreamStartArgs {
    source_factory: SourceFactory,
    capture_uid: String,
    local_track: Arc<TrackLocalStaticSample>,
    payload_type: Arc<std::sync::atomic::AtomicU8>,
    probe: Arc<AcousticProbeState>,
    logs_dir: PathBuf,
    stop_rx: watch::Receiver<bool>,
    impulse_rx: Mutex<Option<mpsc::UnboundedReceiver<()>>>,
}

#[async_trait::async_trait]
impl PeerConnectionEventHandler for PeerEventHandler {
    async fn on_ice_candidate(&self, event: RTCPeerConnectionIceEvent) {
        if !self.is_current() {
            return;
        }
        if let Ok(json_cand) = event.candidate.to_json()
            && !json_cand.candidate.trim().is_empty()
        {
            let formatted = ensure_candidate_prefix(&json_cand.candidate);
            let cand_type = format!("{:?}", event.candidate.typ).to_lowercase();
            {
                let mut ice_t = self.ice_type_out.lock();
                if *ice_t == "unknown" {
                    *ice_t = cand_type;
                }
            }
            self.bridge.send_to_mobile(ServerToClientMessage::Candidate {
                candidate: IceCandidatePayload {
                    candidate: formatted,
                    sdp_mid: json_cand.sdp_mid,
                    sdp_m_line_index: json_cand.sdp_mline_index,
                },
            });
        }
    }

    async fn on_ice_gathering_state_change(&self, _state: RTCIceGatheringState) {}

    async fn on_connection_state_change(&self, state: RTCPeerConnectionState) {
        if !self.is_current() {
            return;
        }
        tracing::debug!("[WebRTC] PeerConnection state: {state}");
        match state {
            RTCPeerConnectionState::Connected => {
                tracing::info!("[+] WebRTC Audio Stream connected ({})!", self.preset.label());
                let _ = self.state_tx.send(SessionState::Connected(self.preset));

                if let Some(up) = &self.upstream_args
                    && !self.capture_started.swap(true, Ordering::AcqRel)
                    && let Ok(source) = (up.source_factory)(&self.controls)
                    && let Some(impulse_rx) = up.impulse_rx.lock().take()
                {
                    spawn_upstream_worker(OutgoingAudioConfig {
                        source,
                        capture_uid: up.capture_uid.clone(),
                        is_test_mode: self.is_test,
                        preset: self.preset,
                        local_track: up.local_track.clone(),
                        payload_type: up.payload_type.clone(),
                        controls: self.controls.clone(),
                        probe: up.probe.clone(),
                        logs_dir: up.logs_dir.clone(),
                        stop_rx: up.stop_rx.clone(),
                        impulse_rx,
                    });
                }
            }
            RTCPeerConnectionState::Failed | RTCPeerConnectionState::Closed => {
                let _ = self
                    .peer_lost_tx
                    .send((self.peer_id, format!("WebRTC connection {state}")));
            }
            _ => {}
        }
    }

    async fn on_data_channel(&self, dc: Arc<dyn DataChannel>) {
        if !self.is_current() {
            return;
        }
        let dc_slot = self.data_channel_slot.clone();
        let controls = self.controls.clone();
        let playout = self.playout.clone();
        let rtt_out = self.rtt_out.clone();
        let peer_id = self.peer_id;
        let active_peer_id = self.active_peer_id.clone();
        let mut stop_rx = self.stop_rx.clone();

        tokio::spawn(async move {
            loop {
                tokio::select! {
                    res = stop_rx.changed() => {
                        if res.is_err() || *stop_rx.borrow() {
                            break;
                        }
                    }
                    maybe_ev = dc.poll() => {
                        let Some(ev) = maybe_ev else {
                            break;
                        };
                        if peer_id != active_peer_id.load(Ordering::Acquire) {
                            break;
                        }
                        match ev {
                            DataChannelEvent::OnOpen => {
                                *dc_slot.lock() = Some(dc.clone());
                            }
                            DataChannelEvent::OnMessage(msg) => {
                                let txt = String::from_utf8_lossy(&msg.data);
                                if let Ok(parsed) = serde_json::from_str::<DataChannelMessage>(&txt) {
                                    match parsed {
                                        DataChannelMessage::SetMute { muted } => {
                                            controls.set_mute_incoming(muted);
                                        }
                                        DataChannelMessage::SetPreset { preset } => {
                                            if let Some(p) = playout.lock().as_ref() {
                                                p.set_preset(preset);
                                            }
                                        }
                                        DataChannelMessage::LatencyProbePing { id, sent_ms } => {
                                            let pong = DataChannelMessage::LatencyProbePong { id, sent_ms };
                                            if let Ok(s) = serde_json::to_string(&pong) {
                                                let _ = dc.send_text(&s).await;
                                            }
                                        }
                                        DataChannelMessage::LatencyProbePong { sent_ms, .. } => {
                                            let now_ms = std::time::SystemTime::now()
                                                .duration_since(std::time::UNIX_EPOCH)
                                                .unwrap_or_default()
                                                .as_millis() as u64;
                                            if now_ms >= sent_ms {
                                                *rtt_out.lock() = (now_ms - sent_ms) as f32;
                                            }
                                        }
                                        DataChannelMessage::ClientTelemetry { muted, .. } => {
                                            controls.set_mute_incoming(muted);
                                        }
                                        _ => {}
                                    }
                                }
                            }
                            DataChannelEvent::OnClose => {
                                let mut g = dc_slot.lock();
                                *g = None;
                                break;
                            }
                            _ => {}
                        }
                    }
                }
            }
        });
    }

    async fn on_track(&self, track: Arc<dyn TrackRemote>) {
        if !self.is_current() || track.kind().await != RtpCodecKind::Audio {
            return;
        }
        let playout = self.playout.clone();
        let peer_id = self.peer_id;
        let active_peer_id = self.active_peer_id.clone();
        let mut stop_rx = self.stop_rx.clone();

        tokio::spawn(async move {
            let mut first = true;
            loop {
                tokio::select! {
                    res = stop_rx.changed() => {
                        if res.is_err() || *stop_rx.borrow() {
                            break;
                        }
                    }
                    maybe_ev = track.poll() => {
                        let Some(ev) = maybe_ev else {
                            break;
                        };
                        if peer_id != active_peer_id.load(Ordering::Acquire) {
                            break;
                        }
                        match ev {
                            TrackRemoteEvent::OnRtpPacket(pkt) => {
                                if pkt.payload.is_empty() {
                                    continue;
                                }
                                if first {
                                    first = false;
                                    tracing::info!("First incoming Opus RTP packet received from mobile client.");
                                }
                                if let Some(worker) = playout.lock().as_ref() {
                                    worker.push_rtp_packet(RtpAudioPacket {
                                        seq: pkt.header.sequence_number,
                                        timestamp: pkt.header.timestamp,
                                        arrival: Instant::now(),
                                        payload: pkt.payload.to_vec(),
                                    });
                                }
                            }
                            TrackRemoteEvent::OnEnded => break,
                            _ => {}
                        }
                    }
                }
            }
        });
    }
}

async fn handle_ice_restart(
    pc: &Arc<dyn PeerConnection>,
    offer_sdp: &str,
    preset: AudioPreset,
    negotiated_pt: &Arc<std::sync::atomic::AtomicU8>,
    sender: Option<&Arc<dyn webrtc::rtp_transceiver::RtpSender>>,
) -> Result<String> {
    let remote = RTCSessionDescription::offer(offer_sdp.to_string())?;
    pc.set_remote_description(remote).await?;
    let answer = pc.create_answer(None).await?;
    let tuned_sdp = force_sdp_opus_fmtp(&answer.sdp, preset);
    if let Some(pt) = extract_opus_payload_type(&tuned_sdp) {
        negotiated_pt.store(pt, Ordering::Release);
    }
    pc.set_local_description(answer).await?;
    if let Some(sender) = sender
        && let Ok(params) = sender.get_parameters().await
        && let Some(codec) = params.rtp_parameters.codecs.first()
    {
        negotiated_pt.store(codec.payload_type, Ordering::Release);
    }
    Ok(tuned_sdp)
}

async fn create_peer_session(args: OfferArgs<'_>) -> Result<ActivePeer> {
    let opus_fmtp = args.preset.opus_fmtp();
    let opus_codec = RTCRtpCodec {
        mime_type: MIME_TYPE_OPUS.to_owned(),
        clock_rate: TARGET_SAMPLE_RATE,
        channels: 2,
        sdp_fmtp_line: opus_fmtp,
        rtcp_feedback: Vec::new(),
    };

    let mut media_engine = MediaEngine::default();
    media_engine.register_codec(
        RTCRtpCodecParameters {
            rtp_codec: opus_codec.clone(),
            payload_type: 111,
        },
        RtpCodecKind::Audio,
    )?;

    let registry = register_default_interceptors(Registry::new(), &mut media_engine)?;

    let resolved_ice = args.cfg.ice_resolver.resolve().await;
    let rtc_ice_servers: Vec<RTCIceServer> = resolved_ice
        .iter()
        .map(|e| RTCIceServer {
            urls: e.urls.clone(),
            username: e.username.clone().unwrap_or_default(),
            credential: e.credential.clone().unwrap_or_default(),
        })
        .collect();

    let rtc_config = RTCConfigurationBuilder::new()
        .with_ice_servers(rtc_ice_servers)
        .build();

    let setting_engine = SettingEngineBuilder::default()
        .with_crypto_provider(Arc::new(RingProvider::new()))
        .build();

    let (stop_tx, stop_rx) = watch::channel(false);
    let data_channel_slot = Arc::new(Mutex::new(None));
    let (impulse_tx, impulse_rx) = mpsc::unbounded_channel::<()>();

    // Determine optional upstream capture UID (for meeting speaker return OR loopback test)
    let effective_capture = if args.is_test {
        args.cfg
            .output_sink_uid
            .clone()
            .or_else(|| args.cfg.input_capture_uid.clone())
    } else {
        args.cfg.input_capture_uid.clone()
    };

    let local_track_opt: Option<Arc<TrackLocalStaticSample>> =
        if effective_capture.is_some() && args.cfg.source_factory.is_some() {
            let ssrc = rand::random::<u32>();
            let track = Arc::new(TrackLocalStaticSample::new(
                Instant::now(),
                MediaStreamTrack::new(
                    "airmic-stream".to_string(),
                    "airmic-return-audio".to_string(),
                    "AirMic Return Audio".to_string(),
                    RtpCodecKind::Audio,
                    vec![RTCRtpEncodingParameters {
                        rtp_coding_parameters: RTCRtpCodingParameters {
                            ssrc: Some(ssrc),
                            ..Default::default()
                        },
                        codec: opus_codec,
                        ..Default::default()
                    }],
                ),
            )?);
            Some(track)
        } else {
            None
        };

    let negotiated_pt = Arc::new(std::sync::atomic::AtomicU8::new(111));
    let upstream_args = match (&local_track_opt, effective_capture, &args.cfg.source_factory) {
        (Some(track), Some(uid), Some(factory)) => Some(UpstreamStartArgs {
            source_factory: factory.clone(),
            capture_uid: uid,
            local_track: track.clone(),
            payload_type: negotiated_pt.clone(),
            probe: args.probe_state,
            logs_dir: args.cfg.logs_dir.clone(),
            stop_rx: stop_rx.clone(),
            impulse_rx: Mutex::new(Some(impulse_rx)),
        }),
        _ => None,
    };
    let has_upstream = upstream_args.is_some();

    let handler = Arc::new(PeerEventHandler {
        peer_id: args.peer_id,
        active_peer_id: args.active_peer_id,
        preset: args.preset,
        is_test: args.is_test,
        bridge: args.bridge.clone(),
        controls: args.controls,
        playout: args.playout,
        peer_lost_tx: args.peer_lost_tx,
        state_tx: args.state_tx,
        data_channel_slot: data_channel_slot.clone(),
        ice_type_out: args.ice_type_out,
        rtt_out: args.rtt_out,
        stop_rx,
        capture_started: Arc::new(AtomicBool::new(false)),
        upstream_args,
    });

    let udp_addrs = if cfg!(test) {
        vec!["127.0.0.1:0".to_string()]
    } else {
        select_udp_bind_addrs()
    };
    let pc: Arc<dyn PeerConnection> = Arc::new(
        PeerConnectionBuilder::new()
            .with_configuration(rtc_config)
            .with_setting_engine(setting_engine)
            .with_media_engine(media_engine)
            .with_interceptor_registry(registry)
            .with_handler(handler)
            .with_runtime(Arc::new(TokioRuntime))
            .with_udp_addrs(udp_addrs)
            .build()
            .await?,
    );

    let sender_opt = if let Some(track) = local_track_opt {
        Some(pc.add_track(track as Arc<dyn TrackLocal>).await?)
    } else {
        None
    };

    let remote_desc = RTCSessionDescription::offer(args.offer_sdp)?;
    pc.set_remote_description(remote_desc).await?;

    let answer = pc.create_answer(None).await?;
    let tuned_answer_sdp = force_sdp_opus_fmtp(&answer.sdp, args.preset);
    if let Some(pt) = extract_opus_payload_type(&tuned_answer_sdp) {
        negotiated_pt.store(pt, Ordering::Release);
    }
    pc.set_local_description(answer).await?;

    if let Some(ref sender) = sender_opt
        && let Ok(params) = sender.get_parameters().await
        && let Some(codec) = params.rtp_parameters.codecs.first()
    {
        negotiated_pt.store(codec.payload_type, Ordering::Release);
    }

    args.bridge.send_to_mobile(ServerToClientMessage::Answer {
        sdp: tuned_answer_sdp,
    });

    Ok(ActivePeer {
        id: args.peer_id,
        pc,
        stop_tx,
        data_channel: data_channel_slot,
        impulse_tx: if has_upstream { Some(impulse_tx) } else { None },
        negotiated_pt,
        sender: sender_opt,
    })
}

fn is_excluded_virtual_interface(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    const CROSS_PLATFORM_PREFIXES: &[&str] =
        &["docker", "br-", "virbr", "veth", "vmnet", "vboxnet"];
    if CROSS_PLATFORM_PREFIXES
        .iter()
        .any(|prefix| lower.starts_with(prefix))
    {
        return true;
    }
    if cfg!(target_os = "macos") {
        const MACOS_VIRTUAL_PREFIXES: &[&str] =
            &["bridge", "vmenet", "awdl", "llw", "anpi", "ap"];
        if MACOS_VIRTUAL_PREFIXES
            .iter()
            .any(|prefix| lower.starts_with(prefix))
        {
            return true;
        }
    }
    false
}

fn select_udp_bind_addrs() -> Vec<String> {
    let mut addrs = Vec::new();
    match rtc::shared::ifaces::ifaces() {
        Ok(interfaces) => {
            for iface in interfaces {
                if is_excluded_virtual_interface(&iface.name) {
                    continue;
                }
                let Some(sock_addr) = iface.addr else {
                    continue;
                };
                if let std::net::IpAddr::V4(v4) = sock_addr.ip()
                    && !v4.is_loopback()
                    && !v4.is_unspecified()
                    && !v4.is_link_local()
                {
                    let candidate = format!("{v4}:0");
                    if !addrs.contains(&candidate) {
                        addrs.push(candidate);
                    }
                }
            }
        }
        Err(err) => {
            tracing::warn!("Failed enumerating local interfaces for WebRTC UDP bind: {err}");
        }
    }
    if addrs.is_empty() {
        addrs.push("0.0.0.0:0".to_string());
    }
    tracing::debug!("Selected WebRTC UDP bind addresses: {:?}", addrs);
    addrs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_virtual_bridge_interfaces_but_keeps_real_and_vpn() {
        assert!(!is_excluded_virtual_interface("en0"));
        assert!(!is_excluded_virtual_interface("utun4"));
        assert!(!is_excluded_virtual_interface("eth0"));
        assert!(!is_excluded_virtual_interface("wlan0"));
        assert!(!is_excluded_virtual_interface("tailscale0"));

        assert!(is_excluded_virtual_interface("docker0"));
        assert!(is_excluded_virtual_interface("br-1234abcd"));
        assert!(is_excluded_virtual_interface("vmnet8"));
        assert!(is_excluded_virtual_interface("veth123"));
        assert!(is_excluded_virtual_interface("vboxnet0"));
        assert!(is_excluded_virtual_interface("virbr0"));

        if cfg!(target_os = "macos") {
            assert!(is_excluded_virtual_interface("bridge103"));
            assert!(is_excluded_virtual_interface("vmenet4"));
            assert!(is_excluded_virtual_interface("awdl0"));
            assert!(is_excluded_virtual_interface("llw0"));
            assert!(is_excluded_virtual_interface("anpi0"));
            assert!(is_excluded_virtual_interface("ap1"));
        }
    }
}
