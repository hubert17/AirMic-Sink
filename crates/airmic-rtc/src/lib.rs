pub mod engine;
pub mod sdp;
pub mod upstream;

pub use engine::{
    ReceiverEngineConfig, ReceiverEngineHandle, SessionState, SinkFactory, SourceFactory,
    build_telemetry_snapshot,
};

#[cfg(test)]
mod tests {
    use super::*;
    use airmic_audio::opus_codec::OpusAudioEncoder;
    use airmic_audio::{AudioRuntimeControls, AudioSink, TARGET_SAMPLE_RATE, compute_rms_f32};
    use airmic_protocol::{
        AudioPreset, ClientToServerMessage, IceCandidatePayload, ServerToClientMessage,
    };
    use airmic_server::ice_endpoint::IceServerResolver;
    use airmic_server::ws_hub::InProcessSignalingBridge;
    use bytes::Bytes;
    use parking_lot::Mutex;
    use rtc::interceptor::Registry;
    use rtc::media::Sample;
    use rtc::media_stream::MediaStreamTrack;
    use rtc::peer_connection::configuration::RTCConfigurationBuilder;
    use rtc::peer_connection::configuration::interceptor_registry::register_default_interceptors;
    use rtc::peer_connection::configuration::media_engine::{MIME_TYPE_OPUS, MediaEngine};
    use rtc::peer_connection::sdp::RTCSessionDescription;
    use rtc::peer_connection::transport::RTCIceCandidateInit;
    use rtc::rtp_transceiver::rtp_sender::{
        RTCRtpCodec, RTCRtpCodecParameters, RTCRtpCodingParameters, RTCRtpEncodingParameters,
        RtpCodecKind,
    };
    use std::sync::Arc;
    use std::time::{Duration, Instant};
    use tokio::sync::mpsc;
    use webrtc::media_stream::track_local::TrackLocal;
    use webrtc::media_stream::track_local::static_sample::TrackLocalStaticSample;
    use webrtc::peer_connection::crypto::providers::RingProvider;
    use webrtc::peer_connection::{
        PeerConnection, PeerConnectionBuilder, PeerConnectionEventHandler,
        RTCPeerConnectionIceEvent, SettingEngineBuilder,
    };
    use webrtc::runtime::TokioRuntime;

    struct MockAudioSink {
        controls: Arc<AudioRuntimeControls>,
        frames_written: Arc<Mutex<usize>>,
        peak_vu: Arc<Mutex<f32>>,
    }

    impl AudioSink for MockAudioSink {
        fn initialize(&mut self, _sample_rate: u32, _uid: Option<&str>) -> anyhow::Result<()> {
            Ok(())
        }
        fn start(&mut self) -> anyhow::Result<()> {
            Ok(())
        }
        fn stop(&mut self) {}
        fn write_stereo_f32(&mut self, stereo_f32: &[f32]) -> usize {
            let frames = stereo_f32.len() / 2;
            *self.frames_written.lock() += frames;
            let rms = compute_rms_f32(stereo_f32);
            self.controls.store_incoming_vu(rms);
            let mut p = self.peak_vu.lock();
            if rms > *p {
                *p = rms;
            }
            frames
        }
        fn buffered_frames(&self) -> usize {
            1440 // ~30ms steady cushion for ASRC test
        }
        fn device_name(&self) -> &str {
            "MockSink"
        }
        fn device_sample_rate(&self) -> u32 {
            TARGET_SAMPLE_RATE
        }
    }

    struct ClientHandler {
        cand_tx: mpsc::UnboundedSender<IceCandidatePayload>,
    }

    #[async_trait::async_trait]
    impl PeerConnectionEventHandler for ClientHandler {
        async fn on_ice_candidate(&self, event: RTCPeerConnectionIceEvent) {
            if let Ok(j) = event.candidate.to_json() {
                let _ = self.cand_tx.send(IceCandidatePayload {
                    candidate: j.candidate,
                    sdp_mid: j.sdp_mid,
                    sdp_m_line_index: j.sdp_mline_index,
                });
            }
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn end_to_end_webrtc_021_opus_to_audio_pipeline() {
        let (bridge, sig_rx) = InProcessSignalingBridge::new();
        let bridge = Arc::new(bridge);
        let (to_client_tx, mut to_client_rx) = mpsc::channel::<ServerToClientMessage>(64);
        bridge.set_test_active_client(to_client_tx);

        let controls = Arc::new(AudioRuntimeControls::new());
        let frames_written = Arc::new(Mutex::new(0_usize));
        let peak_vu = Arc::new(Mutex::new(0.0_f32));
        let fw_clone = frames_written.clone();
        let vu_clone = peak_vu.clone();

        let sink_factory: SinkFactory = Arc::new(move |_ctrl| {
            Ok(Box::new(MockAudioSink {
                controls: Arc::new(AudioRuntimeControls::new()),
                frames_written: fw_clone.clone(),
                peak_vu: vu_clone.clone(),
            }) as Box<dyn AudioSink>)
        });
        let _ = sink_factory; // Ensure closure matches signature

        // Re-create using same `controls` Arc so engine reads live VU too
        let fw2 = frames_written.clone();
        let vu2 = peak_vu.clone();
        let ctrl_ref = controls.clone();
        let engine = ReceiverEngineHandle::start(
            bridge.clone(),
            sig_rx,
            controls.clone(),
            ReceiverEngineConfig {
                output_sink_uid: None,
                input_capture_uid: None,
                logs_dir: std::env::temp_dir(),
                ice_resolver: Arc::new(IceServerResolver::new_offline_empty()),
                sink_factory: Arc::new(move |_| {
                    Ok(Box::new(MockAudioSink {
                        controls: ctrl_ref.clone(),
                        frames_written: fw2.clone(),
                        peak_vu: vu2.clone(),
                    }))
                }),
                source_factory: None,
            },
        );

        // Simulated mobile WebRTC sender
        let opus_codec = RTCRtpCodec {
            mime_type: MIME_TYPE_OPUS.to_owned(),
            clock_rate: 48_000,
            channels: 2,
            sdp_fmtp_line: AudioPreset::StudioVoice.opus_fmtp(),
            rtcp_feedback: Vec::new(),
        };
        let mut m = MediaEngine::default();
        m.register_codec(
            RTCRtpCodecParameters {
                rtp_codec: opus_codec.clone(),
                payload_type: 111,
            },
            RtpCodecKind::Audio,
        )
        .unwrap();
        let reg = register_default_interceptors(Registry::new(), &mut m).unwrap();

        let (cand_tx, mut cand_rx) = mpsc::unbounded_channel();
        let client_pc = Arc::new(
            PeerConnectionBuilder::new()
                .with_configuration(RTCConfigurationBuilder::new().build())
                .with_setting_engine(
                    SettingEngineBuilder::default()
                        .with_crypto_provider(Arc::new(RingProvider::new()))
                        .build(),
                )
                .with_media_engine(m)
                .with_interceptor_registry(reg)
                .with_handler(Arc::new(ClientHandler { cand_tx }))
                .with_runtime(Arc::new(TokioRuntime))
                .with_udp_addrs(vec!["127.0.0.1:0".to_string()])
                .build()
                .await
                .unwrap(),
        );

        let track = Arc::new(
            TrackLocalStaticSample::new(
                Instant::now(),
                MediaStreamTrack::new(
                    "s".to_string(),
                    "t".to_string(),
                    "mic".to_string(),
                    RtpCodecKind::Audio,
                    vec![RTCRtpEncodingParameters {
                        rtp_coding_parameters: RTCRtpCodingParameters {
                            ssrc: Some(424242),
                            ..Default::default()
                        },
                        codec: opus_codec,
                        ..Default::default()
                    }],
                ),
            )
            .unwrap(),
        );
        client_pc
            .add_track(track.clone() as Arc<dyn TrackLocal>)
            .await
            .unwrap();

        let offer = client_pc.create_offer(None).await.unwrap();
        client_pc.set_local_description(offer.clone()).await.unwrap();
        let _ = bridge
            .to_receiver_tx
            .try_send(ClientToServerMessage::Offer {
                sdp: offer.sdp,
                preset: AudioPreset::StudioVoice,
                is_test: false,
                ice_restart: false,
            });

        let bridge_cand = bridge.clone();
        tokio::spawn(async move {
            while let Some(c) = cand_rx.recv().await {
                let _ = bridge_cand
                    .to_receiver_tx
                    .try_send(ClientToServerMessage::Candidate { candidate: c });
            }
        });

        // Wait for Answer and apply remote candidates (buffering any received before Answer)
        let mut got_answer = false;
        let mut pending_candidates: Vec<RTCIceCandidateInit> = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if let Ok(Some(msg)) = tokio::time::timeout(Duration::from_millis(200), to_client_rx.recv()).await {
                match msg {
                    ServerToClientMessage::Answer { sdp } => {
                        assert!(sdp.contains("maxaveragebitrate=48000"));
                        client_pc
                            .set_remote_description(RTCSessionDescription::answer(sdp).unwrap())
                            .await
                            .unwrap();
                        for c in pending_candidates.drain(..) {
                            let _ = client_pc.add_ice_candidate(c).await;
                        }
                        got_answer = true;
                        break;
                    }
                    ServerToClientMessage::Candidate { candidate } => {
                        pending_candidates.push(RTCIceCandidateInit {
                            candidate: candidate.candidate,
                            sdp_mid: candidate.sdp_mid,
                            sdp_mline_index: candidate.sdp_m_line_index,
                            username_fragment: None,
                            ..Default::default()
                        });
                    }
                    ServerToClientMessage::Error { message } => {
                        panic!("Engine returned error: {message}");
                    }
                    _ => {}
                }
            }
        }
        assert!(got_answer, "Timed out waiting for SDP Answer");

        let pc_cand_rx = client_pc.clone();
        tokio::spawn(async move {
            while let Some(msg) = to_client_rx.recv().await {
                if let ServerToClientMessage::Candidate { candidate } = msg {
                    let _ = pc_cand_rx
                        .add_ice_candidate(RTCIceCandidateInit {
                            candidate: candidate.candidate,
                            sdp_mid: candidate.sdp_mid,
                            sdp_mline_index: candidate.sdp_m_line_index,
                            username_fragment: None,
                            ..Default::default()
                        })
                        .await;
                }
            }
        });

        let wait_start = Instant::now();
        while !matches!(engine.state(), SessionState::Connected(_)) {
            assert!(
                wait_start.elapsed() < Duration::from_secs(5),
                "Timed out waiting for WebRTC Connected state"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        // Send 30 x 20ms Opus frames (600ms) of 440Hz tone
        let mut enc = OpusAudioEncoder::new(48_000, 1, true, 48_000).unwrap();
        let mut pcm = vec![0.0_f32; 960];
        let mut pkt = vec![0_u8; 512];
        let mut phase = 0.0_f32;
        for _ in 0..30 {
            for s in &mut pcm {
                *s = 0.4 * phase.sin();
                phase += std::f32::consts::TAU * 440.0 / 48_000.0;
            }
            let len = enc.encode_float(&pcm, &mut pkt).unwrap();
            track
                .sample_writer(424242, 111)
                .write_sample(&Sample {
                    data: Bytes::copy_from_slice(&pkt[..len]),
                    duration: Duration::from_millis(20),
                    ..Sample::new(Instant::now())
                })
                .await
                .unwrap();
            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        tokio::time::sleep(Duration::from_millis(120)).await;
        let peak = *peak_vu.lock();
        let written = *frames_written.lock();
        assert!(written > 10_000, "Expected >10000 decoded frames, got {written}");
        assert!(peak > 0.05, "Expected decoded 440Hz peak VU > 0.05, got {peak}");

        let _ = client_pc.close().await;
        engine.shutdown().await;
    }

    struct MockAudioSource {
        controls: Arc<AudioRuntimeControls>,
        started: bool,
        phase: f32,
        last_emit: Instant,
    }

    impl airmic_audio::AudioSource for MockAudioSource {
        fn initialize(&mut self, _uid: &str) -> anyhow::Result<()> {
            Ok(())
        }
        fn start(&mut self) -> anyhow::Result<()> {
            self.started = true;
            self.last_emit = Instant::now();
            Ok(())
        }
        fn stop(&mut self) {
            self.started = false;
        }
        fn read_stereo_f32(&mut self, out: &mut [f32]) -> usize {
            if !self.started || self.last_emit.elapsed() < Duration::from_millis(10) {
                return 0;
            }
            self.last_emit = Instant::now();
            let frames = (out.len() / 2).min(480);
            for f in 0..frames {
                let s = 0.4 * self.phase.sin();
                self.phase += std::f32::consts::TAU * 440.0 / TARGET_SAMPLE_RATE as f32;
                if self.phase > std::f32::consts::TAU {
                    self.phase -= std::f32::consts::TAU;
                }
                out[f * 2] = s;
                out[f * 2 + 1] = s;
            }
            let n = frames * 2;
            let rms = compute_rms_f32(&out[..n]);
            self.controls.store_outgoing_vu(rms);
            n
        }
        fn wait_for_data(&self, timeout: Duration) {
            std::thread::sleep(timeout.min(Duration::from_millis(5)));
        }
        fn device_sample_rate(&self) -> u32 {
            TARGET_SAMPLE_RATE
        }
        fn device_name(&self) -> &str {
            "MockVB-Cable"
        }
    }

    struct BidirectionalClientHandler {
        cand_tx: mpsc::UnboundedSender<IceCandidatePayload>,
        return_packets: Arc<Mutex<usize>>,
        return_peak_rms: Arc<Mutex<f32>>,
    }

    #[async_trait::async_trait]
    impl PeerConnectionEventHandler for BidirectionalClientHandler {
        async fn on_ice_candidate(&self, event: RTCPeerConnectionIceEvent) {
            if let Ok(j) = event.candidate.to_json() {
                let _ = self.cand_tx.send(IceCandidatePayload {
                    candidate: j.candidate,
                    sdp_mid: j.sdp_mid,
                    sdp_m_line_index: j.sdp_mline_index,
                });
            }
        }

        async fn on_track(
            &self,
            track: Arc<dyn webrtc::media_stream::track_remote::TrackRemote>,
        ) {
            if track.kind().await != RtpCodecKind::Audio {
                return;
            }
            let packets_ref = self.return_packets.clone();
            let peak_ref = self.return_peak_rms.clone();
            tokio::spawn(async move {
                let mut dec = airmic_audio::opus_codec::OpusAudioDecoder::new(48_000, 1, 6)
                    .expect("create return Opus decoder");
                let mut pcm = vec![0.0_f32; 5760];
                while let Some(ev) = track.poll().await {
                    match ev {
                        webrtc::media_stream::track_remote::TrackRemoteEvent::OnRtpPacket(pkt) => {
                            if pkt.payload.is_empty() {
                                continue;
                            }
                            *packets_ref.lock() += 1;
                            if let Ok(n) = dec.decode_float(&pkt.payload, &mut pcm)
                                && n > 0
                            {
                                let rms = compute_rms_f32(&pcm[..n]);
                                let mut peak = peak_ref.lock();
                                if rms > *peak {
                                    *peak = rms;
                                }
                            }
                        }
                        webrtc::media_stream::track_remote::TrackRemoteEvent::OnEnded => break,
                        _ => {}
                    }
                }
            });
        }
    }

    async fn run_bidirectional_return_audio_case(offer_pt: u8) {
        let (bridge, sig_rx) = InProcessSignalingBridge::new();
        let bridge = Arc::new(bridge);
        let (to_client_tx, mut to_client_rx) = mpsc::channel::<ServerToClientMessage>(64);
        bridge.set_test_active_client(to_client_tx);

        let controls = Arc::new(AudioRuntimeControls::new());
        let fw = Arc::new(Mutex::new(0_usize));
        let vu = Arc::new(Mutex::new(0.0_f32));
        let ctrl_sink = controls.clone();
        let ctrl_src = controls.clone();
        let engine = ReceiverEngineHandle::start(
            bridge.clone(),
            sig_rx,
            controls.clone(),
            ReceiverEngineConfig {
                output_sink_uid: None,
                input_capture_uid: Some("mock-vbcable".to_string()),
                logs_dir: std::env::temp_dir(),
                ice_resolver: Arc::new(IceServerResolver::new_offline_empty()),
                sink_factory: Arc::new(move |_| {
                    Ok(Box::new(MockAudioSink {
                        controls: ctrl_sink.clone(),
                        frames_written: fw.clone(),
                        peak_vu: vu.clone(),
                    }))
                }),
                source_factory: Some(Arc::new(move |_| {
                    Ok(Box::new(MockAudioSource {
                        controls: ctrl_src.clone(),
                        started: false,
                        phase: 0.0,
                        last_emit: Instant::now(),
                    }))
                })),
            },
        );

        let opus_codec = RTCRtpCodec {
            mime_type: MIME_TYPE_OPUS.to_owned(),
            clock_rate: 48_000,
            channels: 2,
            sdp_fmtp_line: AudioPreset::StudioVoice.opus_fmtp(),
            rtcp_feedback: Vec::new(),
        };
        let mut m = MediaEngine::default();
        m.register_codec(
            RTCRtpCodecParameters {
                rtp_codec: opus_codec.clone(),
                payload_type: offer_pt,
            },
            RtpCodecKind::Audio,
        )
        .unwrap();
        let reg = register_default_interceptors(Registry::new(), &mut m).unwrap();

        let (cand_tx, mut cand_rx) = mpsc::unbounded_channel();
        let return_packets = Arc::new(Mutex::new(0_usize));
        let return_peak_rms = Arc::new(Mutex::new(0.0_f32));
        let client_pc = Arc::new(
            PeerConnectionBuilder::new()
                .with_configuration(RTCConfigurationBuilder::new().build())
                .with_setting_engine(
                    SettingEngineBuilder::default()
                        .with_crypto_provider(Arc::new(RingProvider::new()))
                        .build(),
                )
                .with_media_engine(m)
                .with_interceptor_registry(reg)
                .with_handler(Arc::new(BidirectionalClientHandler {
                    cand_tx,
                    return_packets: return_packets.clone(),
                    return_peak_rms: return_peak_rms.clone(),
                }))
                .with_runtime(Arc::new(TokioRuntime))
                .with_udp_addrs(vec!["127.0.0.1:0".to_string()])
                .build()
                .await
                .unwrap(),
        );

        let track = Arc::new(
            TrackLocalStaticSample::new(
                Instant::now(),
                MediaStreamTrack::new(
                    "s".to_string(),
                    "t".to_string(),
                    "mic".to_string(),
                    RtpCodecKind::Audio,
                    vec![RTCRtpEncodingParameters {
                        rtp_coding_parameters: RTCRtpCodingParameters {
                            ssrc: Some(515151),
                            ..Default::default()
                        },
                        codec: opus_codec,
                        ..Default::default()
                    }],
                ),
            )
            .unwrap(),
        );
        client_pc
            .add_track(track as Arc<dyn TrackLocal>)
            .await
            .unwrap();

        let offer = client_pc.create_offer(None).await.unwrap();
        client_pc.set_local_description(offer.clone()).await.unwrap();
        let _ = bridge
            .to_receiver_tx
            .try_send(ClientToServerMessage::Offer {
                sdp: offer.sdp,
                preset: AudioPreset::StudioVoice,
                is_test: false,
                ice_restart: false,
            });

        let bridge_cand = bridge.clone();
        tokio::spawn(async move {
            while let Some(c) = cand_rx.recv().await {
                let _ = bridge_cand
                    .to_receiver_tx
                    .try_send(ClientToServerMessage::Candidate { candidate: c });
            }
        });

        let mut got_answer = false;
        let mut pending_candidates: Vec<RTCIceCandidateInit> = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if let Ok(Some(msg)) =
                tokio::time::timeout(Duration::from_millis(200), to_client_rx.recv()).await
            {
                match msg {
                    ServerToClientMessage::Answer { sdp } => {
                        assert!(
                            sdp.contains("a=sendrecv"),
                            "Expected sendrecv Answer SDP for offer_pt={offer_pt}, got:\n{sdp}"
                        );
                        assert!(
                            sdp.contains("a=ssrc:"),
                            "Expected a=ssrc: in Answer SDP for offer_pt={offer_pt}, got:\n{sdp}"
                        );
                        client_pc
                            .set_remote_description(RTCSessionDescription::answer(sdp).unwrap())
                            .await
                            .unwrap();
                        for c in pending_candidates.drain(..) {
                            let _ = client_pc.add_ice_candidate(c).await;
                        }
                        got_answer = true;
                        break;
                    }
                    ServerToClientMessage::Candidate { candidate } => {
                        pending_candidates.push(RTCIceCandidateInit {
                            candidate: candidate.candidate,
                            sdp_mid: candidate.sdp_mid,
                            sdp_mline_index: candidate.sdp_m_line_index,
                            username_fragment: None,
                            ..Default::default()
                        });
                    }
                    ServerToClientMessage::Error { message } => {
                        panic!("Engine returned error: {message}");
                    }
                    _ => {}
                }
            }
        }
        assert!(got_answer, "Timed out waiting for SDP Answer (pt={offer_pt})");

        let pc_cand_rx = client_pc.clone();
        tokio::spawn(async move {
            while let Some(msg) = to_client_rx.recv().await {
                if let ServerToClientMessage::Candidate { candidate } = msg {
                    let _ = pc_cand_rx
                        .add_ice_candidate(RTCIceCandidateInit {
                            candidate: candidate.candidate,
                            sdp_mid: candidate.sdp_mid,
                            sdp_mline_index: candidate.sdp_m_line_index,
                            username_fragment: None,
                            ..Default::default()
                        })
                        .await;
                }
            }
        });

        let wait_start = Instant::now();
        while !matches!(engine.state(), SessionState::Connected(_)) {
            assert!(
                wait_start.elapsed() < Duration::from_secs(5),
                "Timed out waiting for WebRTC Connected state (pt={offer_pt})"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(engine.has_upstream(), "Expected engine.has_upstream() == true");

        let rx_deadline = Instant::now() + Duration::from_secs(3);
        while *return_packets.lock() < 15 && Instant::now() < rx_deadline {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }

        let got_pkts = *return_packets.lock();
        let peak_rms = *return_peak_rms.lock();
        let outgoing_vu = controls.outgoing_vu();
        assert!(
            got_pkts >= 10,
            "Expected >=10 return Opus packets for offer_pt={offer_pt}, got {got_pkts}"
        );
        assert!(
            peak_rms > 0.05,
            "Expected decoded return 440Hz peak RMS > 0.05 for offer_pt={offer_pt}, got {peak_rms}"
        );
        assert!(
            outgoing_vu > 0.05,
            "Expected controls.outgoing_vu() > 0.05 for offer_pt={offer_pt}, got {outgoing_vu}"
        );

        let _ = client_pc.close().await;
        engine.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn end_to_end_bidirectional_webrtc_return_audio_pipeline() {
        run_bidirectional_return_audio_case(111).await;
        run_bidirectional_return_audio_case(109).await;
    }
}
