pub mod asrc;
pub mod dsp;
pub mod jitter_buffer;
pub mod opus_codec;
pub mod pipeline;
pub mod platform;
pub mod test_tone;

#[cfg(target_os = "macos")]
pub mod macos;

#[cfg(target_os = "windows")]
pub mod windows;

use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU32, AtomicU64, Ordering};

pub const TARGET_SAMPLE_RATE: u32 = 48_000;
pub const RING_BUFFER_DURATION_MS: usize = 350;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VirtualAudioDevice {
    pub id: u32,
    pub uid: String,
    pub name: String,
    pub manufacturer: String,
    pub input_channels: u32,
    pub output_channels: u32,
    pub sample_rate: u32,
    pub priority: u8,
    #[serde(default)]
    pub is_default_output: bool,
}

impl VirtualAudioDevice {
    pub fn has_output(&self) -> bool {
        self.output_channels > 0
    }

    pub fn has_input(&self) -> bool {
        self.input_channels > 0
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoutingSelection {
    pub output_sink_uid: Option<String>,
    pub input_capture_uid: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DriverSetupStatus {
    pub platform: String,
    pub has_virtual_driver: bool,
    pub homebrew_available: bool,
    pub auto_install_available: bool,
    pub recommended_driver_name: String,
    pub install_button_label: String,
    pub download_button_label: String,
    pub detected_names: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AudioInputPermissionStatus {
    Authorized,
    NotDetermined,
    Denied,
    Restricted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DspSettings {
    pub hpf_enabled: bool,
    pub rnnoise_enabled: bool,
    pub limiter_enabled: bool,
}

impl Default for DspSettings {
    fn default() -> Self {
        Self {
            hpf_enabled: true,
            rnnoise_enabled: false,
            limiter_enabled: true,
        }
    }
}

/// Platform-agnostic sink receiving interleaved stereo `f32` frames at the device's native rate.
pub trait AudioSink: Send {
    fn initialize(&mut self, sample_rate: u32, target_device_uid: Option<&str>) -> Result<()>;
    fn start(&mut self) -> Result<()>;
    fn stop(&mut self);
    fn write_stereo_f32(&mut self, stereo_f32: &[f32]) -> usize;
    fn buffered_frames(&self) -> usize;
    fn device_name(&self) -> &str;
    fn device_sample_rate(&self) -> u32;
    fn os_workgroup_addr(&self) -> Option<usize> {
        None
    }
}

/// Platform-agnostic capture source reading interleaved stereo `f32` frames from a virtual bus.
pub trait AudioSource: Send {
    fn initialize(&mut self, target_device_uid: &str) -> Result<()>;
    fn start(&mut self) -> Result<()>;
    fn stop(&mut self);
    fn read_stereo_f32(&mut self, out: &mut [f32]) -> usize;
    fn wait_for_data(&self, timeout: std::time::Duration);
    fn device_sample_rate(&self) -> u32;
    fn device_name(&self) -> &str;
}

/// Lock-free runtime controls & telemetry shared across network, worker, real-time audio, and UI threads.
pub struct AudioRuntimeControls {
    mute_incoming: AtomicBool,
    output_gain_bits: AtomicU32,
    hpf_enabled: AtomicBool,
    rnnoise_enabled: AtomicBool,
    limiter_enabled: AtomicBool,
    incoming_vu_bits: AtomicU32,
    outgoing_vu_bits: AtomicU32,
    buffer_fill_ms_bits: AtomicU32,
    target_buffer_ms_bits: AtomicU32,
    jitter_ms_bits: AtomicU32,
    packet_loss_pct_bits: AtomicU32,
    fec_recovered: AtomicU64,
    plc_frames: AtomicU64,
    underruns: AtomicU64,
    active_frame_ms: AtomicU16,
    device_sample_rate: AtomicU32,
    measured_acoustic_rtt_bits: AtomicU32,
}

impl Default for AudioRuntimeControls {
    fn default() -> Self {
        Self::new()
    }
}

impl AudioRuntimeControls {
    pub fn new() -> Self {
        Self {
            mute_incoming: AtomicBool::new(false),
            output_gain_bits: AtomicU32::new(1.0_f32.to_bits()),
            hpf_enabled: AtomicBool::new(true),
            rnnoise_enabled: AtomicBool::new(false),
            limiter_enabled: AtomicBool::new(true),
            incoming_vu_bits: AtomicU32::new(0.0_f32.to_bits()),
            outgoing_vu_bits: AtomicU32::new(0.0_f32.to_bits()),
            buffer_fill_ms_bits: AtomicU32::new(0.0_f32.to_bits()),
            target_buffer_ms_bits: AtomicU32::new(30.0_f32.to_bits()),
            jitter_ms_bits: AtomicU32::new(0.0_f32.to_bits()),
            packet_loss_pct_bits: AtomicU32::new(0.0_f32.to_bits()),
            fec_recovered: AtomicU64::new(0),
            plc_frames: AtomicU64::new(0),
            underruns: AtomicU64::new(0),
            active_frame_ms: AtomicU16::new(20),
            device_sample_rate: AtomicU32::new(TARGET_SAMPLE_RATE),
            measured_acoustic_rtt_bits: AtomicU32::new((-1.0_f32).to_bits()),
        }
    }

    #[inline]
    pub fn set_mute_incoming(&self, mute: bool) {
        self.mute_incoming.store(mute, Ordering::Relaxed);
    }

    #[inline]
    pub fn is_mute_incoming(&self) -> bool {
        self.mute_incoming.load(Ordering::Relaxed)
    }

    #[inline]
    pub fn set_output_gain(&self, gain: f32) {
        self.output_gain_bits
            .store(gain.clamp(0.0, 1.5).to_bits(), Ordering::Relaxed);
    }

    #[inline]
    pub fn output_gain(&self) -> f32 {
        f32::from_bits(self.output_gain_bits.load(Ordering::Relaxed))
    }

    pub fn set_dsp_settings(&self, dsp: DspSettings) {
        self.hpf_enabled.store(dsp.hpf_enabled, Ordering::Relaxed);
        self.rnnoise_enabled
            .store(dsp.rnnoise_enabled, Ordering::Relaxed);
        self.limiter_enabled
            .store(dsp.limiter_enabled, Ordering::Relaxed);
    }

    pub fn dsp_settings(&self) -> DspSettings {
        DspSettings {
            hpf_enabled: self.hpf_enabled.load(Ordering::Relaxed),
            rnnoise_enabled: self.rnnoise_enabled.load(Ordering::Relaxed),
            limiter_enabled: self.limiter_enabled.load(Ordering::Relaxed),
        }
    }

    #[inline]
    pub fn set_device_sample_rate(&self, rate: u32) {
        self.device_sample_rate
            .store(rate.max(8_000), Ordering::Relaxed);
    }

    #[inline]
    pub fn device_sample_rate(&self) -> u32 {
        self.device_sample_rate.load(Ordering::Relaxed)
    }

    #[inline]
    pub fn store_incoming_vu(&self, rms: f32) {
        let prev = self.incoming_vu();
        let smoothed = if rms >= prev {
            rms.min(1.0)
        } else {
            (prev * 0.82 + rms * 0.18).max(0.0)
        };
        self.incoming_vu_bits
            .store(smoothed.to_bits(), Ordering::Relaxed);
    }

    #[inline]
    pub fn incoming_vu(&self) -> f32 {
        f32::from_bits(self.incoming_vu_bits.load(Ordering::Relaxed))
    }

    #[inline]
    pub fn clear_incoming_vu(&self) {
        self.incoming_vu_bits
            .store(0.0_f32.to_bits(), Ordering::Relaxed);
    }

    #[inline]
    pub fn store_outgoing_vu(&self, rms: f32) {
        let prev = self.outgoing_vu();
        let smoothed = if rms >= prev {
            rms.min(1.0)
        } else {
            (prev * 0.82 + rms * 0.18).max(0.0)
        };
        self.outgoing_vu_bits
            .store(smoothed.to_bits(), Ordering::Relaxed);
    }

    #[inline]
    pub fn outgoing_vu(&self) -> f32 {
        f32::from_bits(self.outgoing_vu_bits.load(Ordering::Relaxed))
    }

    #[inline]
    pub fn clear_outgoing_vu(&self) {
        self.outgoing_vu_bits
            .store(0.0_f32.to_bits(), Ordering::Relaxed);
    }

    #[inline]
    pub fn store_buffer_fill_ms(&self, ms: f32) {
        self.buffer_fill_ms_bits
            .store(ms.max(0.0).to_bits(), Ordering::Relaxed);
    }

    #[inline]
    pub fn buffer_fill_ms(&self) -> f32 {
        f32::from_bits(self.buffer_fill_ms_bits.load(Ordering::Relaxed))
    }

    #[inline]
    pub fn store_target_buffer_ms(&self, ms: f32) {
        self.target_buffer_ms_bits
            .store(ms.max(0.0).to_bits(), Ordering::Relaxed);
    }

    #[inline]
    pub fn target_buffer_ms(&self) -> f32 {
        f32::from_bits(self.target_buffer_ms_bits.load(Ordering::Relaxed))
    }

    #[inline]
    pub fn store_jitter_ms(&self, ms: f32) {
        self.jitter_ms_bits
            .store(ms.max(0.0).to_bits(), Ordering::Relaxed);
    }

    #[inline]
    pub fn jitter_ms(&self) -> f32 {
        f32::from_bits(self.jitter_ms_bits.load(Ordering::Relaxed))
    }

    #[inline]
    pub fn store_packet_loss_pct(&self, pct: f32) {
        self.packet_loss_pct_bits
            .store(pct.clamp(0.0, 100.0).to_bits(), Ordering::Relaxed);
    }

    #[inline]
    pub fn packet_loss_pct(&self) -> f32 {
        f32::from_bits(self.packet_loss_pct_bits.load(Ordering::Relaxed))
    }

    #[inline]
    pub fn inc_fec_recovered(&self) {
        self.fec_recovered.fetch_add(1, Ordering::Relaxed);
    }

    #[inline]
    pub fn fec_recovered(&self) -> u64 {
        self.fec_recovered.load(Ordering::Relaxed)
    }

    #[inline]
    pub fn inc_plc_frames(&self) {
        self.plc_frames.fetch_add(1, Ordering::Relaxed);
    }

    #[inline]
    pub fn plc_frames(&self) -> u64 {
        self.plc_frames.load(Ordering::Relaxed)
    }

    #[inline]
    pub fn inc_underruns(&self) {
        self.underruns.fetch_add(1, Ordering::Relaxed);
    }

    #[inline]
    pub fn underruns(&self) -> u64 {
        self.underruns.load(Ordering::Relaxed)
    }

    #[inline]
    pub fn set_active_frame_ms(&self, frame_ms: u16) {
        self.active_frame_ms.store(frame_ms, Ordering::Relaxed);
    }

    #[inline]
    pub fn active_frame_ms(&self) -> u16 {
        self.active_frame_ms.load(Ordering::Relaxed)
    }

    #[inline]
    pub fn store_measured_acoustic_rtt_ms(&self, ms: Option<f32>) {
        let val = ms.unwrap_or(-1.0);
        self.measured_acoustic_rtt_bits
            .store(val.to_bits(), Ordering::Relaxed);
    }

    #[inline]
    pub fn measured_acoustic_rtt_ms(&self) -> Option<f32> {
        let val = f32::from_bits(self.measured_acoustic_rtt_bits.load(Ordering::Relaxed));
        if val >= 0.0 { Some(val) } else { None }
    }

    pub fn reset_session_stats(&self) {
        self.incoming_vu_bits
            .store(0.0_f32.to_bits(), Ordering::Relaxed);
        self.outgoing_vu_bits
            .store(0.0_f32.to_bits(), Ordering::Relaxed);
        self.buffer_fill_ms_bits
            .store(0.0_f32.to_bits(), Ordering::Relaxed);
        self.jitter_ms_bits
            .store(0.0_f32.to_bits(), Ordering::Relaxed);
        self.packet_loss_pct_bits
            .store(0.0_f32.to_bits(), Ordering::Relaxed);
        self.fec_recovered.store(0, Ordering::Relaxed);
        self.plc_frames.store(0, Ordering::Relaxed);
        self.underruns.store(0, Ordering::Relaxed);
        self.measured_acoustic_rtt_bits
            .store((-1.0_f32).to_bits(), Ordering::Relaxed);
    }
}

#[inline]
pub fn compute_rms_f32(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum_sq: f32 = samples.iter().map(|&s| s * s).sum();
    (sum_sq / samples.len() as f32).sqrt()
}

pub type SharedControls = Arc<AudioRuntimeControls>;
