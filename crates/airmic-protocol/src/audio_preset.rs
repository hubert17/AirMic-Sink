use serde::{Deserialize, Serialize};

/// Audio streaming presets balancing latency, packet-loss resilience, and fidelity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum AudioPreset {
    /// 48 kHz mono, 20 ms frames, 48 kbps VBR, FEC enabled, browser AEC/NS on, receiver RNNoise off.
    #[default]
    StudioVoice,
    /// 48 kHz mono, best-effort 10 ms frames, 48 kbps VBR, FEC enabled, browser AEC on.
    UltraLowLan,
    /// 48 kHz mono, 20 ms frames, 24 kbps CVBR, FEC enabled, OSCE complexity 7.
    TravelResilient,
    /// 48 kHz stereo, 20 ms frames, 128 kbps VBR, all voice DSP bypassed.
    MusicHiFi,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PresetSpec {
    pub preset: AudioPreset,
    pub channels: u16,
    pub sample_rate: u32,
    pub ptime_ms: u16,
    pub bitrate_bps: u32,
    pub use_inband_fec: bool,
    pub browser_aec: bool,
    pub browser_ns: bool,
    pub browser_agc: bool,
    pub default_rnnoise: bool,
    pub osce_complexity: i32,
    pub min_jitter_floor_ms: u16,
    pub max_jitter_ceiling_ms: u16,
}

impl AudioPreset {
    pub const fn spec(self) -> PresetSpec {
        match self {
            Self::StudioVoice => PresetSpec {
                preset: self,
                channels: 1,
                sample_rate: 48_000,
                ptime_ms: 20,
                bitrate_bps: 48_000,
                use_inband_fec: true,
                browser_aec: true,
                browser_ns: true,
                browser_agc: true,
                default_rnnoise: false,
                osce_complexity: 6,
                min_jitter_floor_ms: 30,
                max_jitter_ceiling_ms: 120,
            },
            Self::UltraLowLan => PresetSpec {
                preset: self,
                channels: 1,
                sample_rate: 48_000,
                ptime_ms: 10,
                bitrate_bps: 48_000,
                use_inband_fec: true,
                browser_aec: true,
                browser_ns: false,
                browser_agc: true,
                default_rnnoise: false,
                osce_complexity: 5,
                min_jitter_floor_ms: 20,
                max_jitter_ceiling_ms: 80,
            },
            Self::TravelResilient => PresetSpec {
                preset: self,
                channels: 1,
                sample_rate: 48_000,
                ptime_ms: 20,
                bitrate_bps: 24_000,
                use_inband_fec: true,
                browser_aec: true,
                browser_ns: true,
                browser_agc: true,
                default_rnnoise: false,
                osce_complexity: 7,
                min_jitter_floor_ms: 30,
                max_jitter_ceiling_ms: 150,
            },
            Self::MusicHiFi => PresetSpec {
                preset: self,
                channels: 2,
                sample_rate: 48_000,
                ptime_ms: 20,
                bitrate_bps: 128_000,
                use_inband_fec: false,
                browser_aec: false,
                browser_ns: false,
                browser_agc: false,
                default_rnnoise: false,
                osce_complexity: 5,
                min_jitter_floor_ms: 60,
                max_jitter_ceiling_ms: 180,
            },
        }
    }

    pub fn opus_fmtp(self) -> String {
        let s = self.spec();
        let fec = u8::from(s.use_inband_fec);
        let stereo = u8::from(s.channels == 2);
        let cbr = u8::from(matches!(self, Self::TravelResilient));
        format!(
            "minptime={};useinbandfec={};stereo={};sprop-stereo={};usedtx=0;cbr={};maxaveragebitrate={};maxplaybackrate=48000;sprop-maxcapturerate=48000",
            s.ptime_ms, fec, stereo, stereo, cbr, s.bitrate_bps
        )
    }

    pub const fn is_voice(self) -> bool {
        !matches!(self, Self::MusicHiFi)
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::StudioVoice => "Studio Voice",
            Self::UltraLowLan => "Ultra-Low Latency",
            Self::TravelResilient => "Travel Resilient",
            Self::MusicHiFi => "Music / Hi-Fi",
        }
    }
}
