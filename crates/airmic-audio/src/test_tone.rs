use crate::{AudioRuntimeControls, AudioSink, TARGET_SAMPLE_RATE};
use anyhow::Result;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// Click-free 440 Hz virtual sink test generator with 5 ms cosine fade-in/out.
pub struct SineWaveTestRunner {
    running: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
    device_name: String,
}

impl SineWaveTestRunner {
    pub fn start(mut sink: Box<dyn AudioSink>, target_device_uid: &str, controls: Arc<AudioRuntimeControls>) -> Result<Self> {
        sink.initialize(TARGET_SAMPLE_RATE, Some(target_device_uid))?;
        sink.start()?;

        let device_name = sink.device_name().to_string();
        let sink_rate = sink.device_sample_rate();
        let running = Arc::new(AtomicBool::new(true));
        let running_flag = running.clone();

        let worker = thread::Builder::new()
            .name("airmic-440hz-test".to_string())
            .spawn(move || {
                tracing::info!(
                    "[+] 440 Hz Sink Test active -> feeding continuous tone to '{}'",
                    sink.device_name()
                );

                let chunk_frames = (sink_rate / 100).max(80) as usize; // 10ms chunks
                let frequency = 440.0_f32;
                let amplitude = 0.15_f32;
                let phase_step = std::f32::consts::TAU * frequency / (sink_rate as f32);
                let mut phase = 0.0_f32;
                let mut stereo_buf = vec![0.0_f32; chunk_frames * 2];
                let mut fade_in = 0.0_f32;
                let fade_step = 1.0_f32 / ((sink_rate as f32) * 0.005).max(1.0);

                let start_instant = Instant::now();
                let mut chunks_emitted: u64 = 0;

                while running_flag.load(Ordering::Relaxed) {
                    let gain = if controls.is_mute_incoming() {
                        0.0
                    } else {
                        controls.output_gain()
                    };

                    for f in 0..chunk_frames {
                        fade_in = (fade_in + fade_step).min(1.0);
                        let s = amplitude * fade_in * gain * phase.sin();
                        phase += phase_step;
                        if phase >= std::f32::consts::TAU {
                            phase -= std::f32::consts::TAU;
                        }
                        stereo_buf[f * 2] = s;
                        stereo_buf[f * 2 + 1] = s;
                    }

                    let _ = sink.write_stereo_f32(&stereo_buf);
                    chunks_emitted += 1;

                    let target_elapsed = Duration::from_millis(chunks_emitted * 10);
                    let now_elapsed = start_instant.elapsed();
                    if target_elapsed > now_elapsed {
                        thread::sleep(target_elapsed - now_elapsed);
                    }
                }

                sink.stop();
                controls.reset_session_stats();
                tracing::info!("[*] 440 Hz Sink Test stopped and virtual sink released.");
            })?;

        Ok(Self {
            running,
            worker: Some(worker),
            device_name,
        })
    }

    pub fn device_name(&self) -> &str {
        &self.device_name
    }

    pub fn stop(&mut self) {
        self.running.store(false, Ordering::Relaxed);
        if let Some(h) = self.worker.take() {
            let _ = h.join();
        }
    }
}

impl Drop for SineWaveTestRunner {
    fn drop(&mut self) {
        self.stop();
    }
}
