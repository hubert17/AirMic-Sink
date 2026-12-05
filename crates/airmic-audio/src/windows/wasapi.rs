use crate::{AudioRuntimeControls, AudioSink, AudioSource, TARGET_SAMPLE_RATE};
use anyhow::{Result, bail};
use std::sync::Arc;
use std::time::Duration;

/// Phase 3 Windows 11 (`x64` & `ARM64`) WASAPI Exclusive Sink scaffold.
/// Uses `wasapi` crate (`ShareMode::Exclusive` + `StreamFlags::EventDriven` with Shared fallback).
pub struct WasapiVirtualSink {
    _controls: Arc<AudioRuntimeControls>,
    device_name: String,
    sample_rate: u32,
}

impl WasapiVirtualSink {
    pub fn new(controls: Arc<AudioRuntimeControls>) -> Self {
        Self {
            _controls: controls,
            device_name: String::new(),
            sample_rate: TARGET_SAMPLE_RATE,
        }
    }
}

impl AudioSink for WasapiVirtualSink {
    fn initialize(&mut self, _sample_rate: u32, _target_device_uid: Option<&str>) -> Result<()> {
        bail!("WASAPI sink is scheduled for Phase 3 (Windows 11 x64/ARM64).")
    }
    fn start(&mut self) -> Result<()> {
        bail!("WASAPI sink not implemented yet.")
    }
    fn stop(&mut self) {}
    fn write_stereo_f32(&mut self, _stereo_f32: &[f32]) -> usize {
        0
    }
    fn buffered_frames(&self) -> usize {
        0
    }
    fn device_name(&self) -> &str {
        &self.device_name
    }
    fn device_sample_rate(&self) -> u32 {
        self.sample_rate
    }
}

/// Phase 3 Windows 11 WASAPI Loopback Capture scaffold.
pub struct WasapiVirtualSource {
    _controls: Arc<AudioRuntimeControls>,
    device_name: String,
    sample_rate: u32,
}

impl WasapiVirtualSource {
    pub fn new(controls: Arc<AudioRuntimeControls>) -> Self {
        Self {
            _controls: controls,
            device_name: String::new(),
            sample_rate: TARGET_SAMPLE_RATE,
        }
    }
}

impl AudioSource for WasapiVirtualSource {
    fn initialize(&mut self, _target_device_uid: &str) -> Result<()> {
        bail!("WASAPI source is scheduled for Phase 3 (Windows 11 x64/ARM64).")
    }
    fn start(&mut self) -> Result<()> {
        bail!("WASAPI source not implemented yet.")
    }
    fn stop(&mut self) {}
    fn read_stereo_f32(&mut self, _out: &mut [f32]) -> usize {
        0
    }
    fn wait_for_data(&self, timeout: Duration) {
        std::thread::sleep(timeout);
    }
    fn device_sample_rate(&self) -> u32 {
        self.sample_rate
    }
    fn device_name(&self) -> &str {
        &self.device_name
    }
}
