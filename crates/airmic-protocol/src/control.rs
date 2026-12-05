use crate::audio_preset::AudioPreset;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum DataChannelMessage {
    ClientTelemetry {
        muted: bool,
        mic_label: String,
        is_bluetooth_suspect: bool,
        wake_lock_active: bool,
        preset: AudioPreset,
    },
    ReceiverTelemetry(ReceiverTelemetrySnapshot),
    LatencyProbePing {
        id: u32,
        sent_ms: u64,
    },
    LatencyProbePong {
        id: u32,
        sent_ms: u64,
    },
    AudioLatencyImpulse {
        probe_id: u32,
    },
    AudioLatencyResult {
        probe_id: u32,
        round_trip_ms: f32,
    },
    SetMute {
        muted: bool,
    },
    SetPreset {
        preset: AudioPreset,
    },
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReceiverTelemetrySnapshot {
    pub rtt_ms: f32,
    pub jitter_ms: f32,
    pub packet_loss_pct: f32,
    pub buffer_fill_ms: f32,
    pub target_buffer_ms: f32,
    pub fec_recovered: u64,
    pub plc_frames: u64,
    pub underruns: u64,
    pub incoming_vu: f32,
    pub outgoing_vu: f32,
    pub rnnoise_active: bool,
    pub active_frame_ms: u16,
    pub ice_candidate_type: String,
    pub measured_acoustic_rtt_ms: Option<f32>,
}
