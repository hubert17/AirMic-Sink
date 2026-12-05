pub mod audio_preset;
pub mod control;
pub mod ice;
pub mod signaling;

pub use audio_preset::{AudioPreset, PresetSpec};
pub use control::{DataChannelMessage, ReceiverTelemetrySnapshot};
pub use ice::{IceServerEntry, TurnConfig, TurnProvider, default_stun_servers};
pub use signaling::{
    ClientToServerMessage, IceCandidatePayload, ServerToClientMessage, ensure_candidate_prefix,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preset_fmtp_matches_expected_codec_flags() {
        let studio = AudioPreset::StudioVoice.opus_fmtp();
        assert!(studio.contains("ptime=20"));
        assert!(studio.contains("useinbandfec=1"));
        assert!(studio.contains("maxaveragebitrate=48000"));
        assert!(studio.contains("stereo=0"));

        let lan = AudioPreset::UltraLowLan.opus_fmtp();
        assert!(lan.contains("minptime=10;ptime=10"));
        assert!(lan.contains("useinbandfec=1"));

        let travel = AudioPreset::TravelResilient.opus_fmtp();
        assert!(travel.contains("cbr=1"));
        assert!(travel.contains("maxaveragebitrate=24000"));

        let music = AudioPreset::MusicHiFi.opus_fmtp();
        assert!(music.contains("stereo=1;sprop-stereo=1"));
        assert!(music.contains("useinbandfec=0"));
        assert!(music.contains("maxaveragebitrate=128000"));
    }

    #[test]
    fn signaling_and_control_roundtrip() {
        let offer = ClientToServerMessage::Offer {
            sdp: "v=0".to_string(),
            preset: AudioPreset::UltraLowLan,
            is_test: false,
            ice_restart: true,
        };
        let json = serde_json::to_string(&offer).unwrap();
        assert!(json.contains(r#""type":"offer""#));
        assert!(json.contains(r#""preset":"ultraLowLan""#));
        assert!(json.contains(r#""iceRestart":true"#));
        let decoded: ClientToServerMessage = serde_json::from_str(&json).unwrap();
        assert_eq!(offer, decoded);

        let dc = DataChannelMessage::LatencyProbePing {
            id: 7,
            sent_ms: 123_456,
        };
        let dc_json = serde_json::to_string(&dc).unwrap();
        let dc_decoded: DataChannelMessage = serde_json::from_str(&dc_json).unwrap();
        assert_eq!(dc, dc_decoded);
    }

    #[test]
    fn candidate_prefix_helper_normalizes_candidates() {
        assert_eq!(
            ensure_candidate_prefix("123 1 udp 100 1.2.3.4 5000 typ srflx"),
            "candidate:123 1 udp 100 1.2.3.4 5000 typ srflx"
        );
        assert_eq!(
            ensure_candidate_prefix("candidate:123 1 udp 100 1.2.3.4 5000 typ host"),
            "candidate:123 1 udp 100 1.2.3.4 5000 typ host"
        );
    }
}
