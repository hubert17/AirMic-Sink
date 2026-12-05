use crate::asrc::ClockDriftResampler;
use crate::dsp::VoiceDspChain;
use crate::jitter_buffer::{AdaptiveJitterBuffer, PlayoutAction, RtpAudioPacket};
use crate::opus_codec::OpusAudioDecoder;
use crate::{AudioRuntimeControls, AudioSink, TARGET_SAMPLE_RATE, compute_rms_f32};
use airmic_protocol::AudioPreset;
use anyhow::Result;
use parking_lot::Mutex;
use rtrb::{Producer, RingBuffer};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const RTP_QUEUE_CAPACITY: usize = 256;
const MAX_OPUS_FRAME_SAMPLES: usize = 5760; // 120ms @ 48kHz

/// Shared acoustic latency probe tracker:
/// When the receiver plays a short 2 kHz click toward the phone, `armed_at` records `Instant::now()`.
/// When incoming audio RMS spikes above threshold while armed, measured acoustic RTT is recorded.
#[derive(Default)]
pub struct AcousticProbeState {
    armed_at: Mutex<Option<Instant>>,
}

impl AcousticProbeState {
    pub fn arm(&self) {
        *self.armed_at.lock() = Some(Instant::now());
    }

    pub fn check_incoming(&self, samples: &[f32], controls: &AudioRuntimeControls) {
        let mut guard = self.armed_at.lock();
        let Some(t0) = *guard else {
            return;
        };
        if t0.elapsed() > Duration::from_secs(3) {
            *guard = None;
            return;
        }
        // Ignore the first 15ms to avoid any internal bleed
        if t0.elapsed() < Duration::from_millis(15) {
            return;
        }
        let rms = compute_rms_f32(samples);
        if rms > 0.08 {
            let rtt_ms = t0.elapsed().as_secs_f32() * 1000.0;
            controls.store_measured_acoustic_rtt_ms(Some(rtt_ms));
            *guard = None;
            tracing::info!("Acoustic latency probe measured round-trip: {:.1} ms", rtt_ms);
        }
    }
}

/// Real-time worker thread driving:
/// `RTP rtrb -> AdaptiveJitterBuffer -> OpusAudioDecoder (FEC/PLC) -> Rubato PI-ASRC -> VoiceDspChain -> AudioSink`
pub struct AudioPlayoutWorker {
    running: Arc<AtomicBool>,
    rtp_tx: Mutex<Producer<RtpAudioPacket>>,
    preset_slot: Arc<Mutex<Option<AudioPreset>>>,
    worker: Option<JoinHandle<()>>,
    probe: Arc<AcousticProbeState>,
}

impl AudioPlayoutWorker {
    pub fn start(
        mut sink: Box<dyn AudioSink>,
        controls: Arc<AudioRuntimeControls>,
        initial_preset: AudioPreset,
        probe: Arc<AcousticProbeState>,
    ) -> Result<Self> {
        sink.start()?;
        let sink_rate = sink.device_sample_rate();
        let wg_addr = sink.os_workgroup_addr();

        let (rtp_tx, mut rtp_rx) = RingBuffer::<RtpAudioPacket>::new(RTP_QUEUE_CAPACITY);
        let running = Arc::new(AtomicBool::new(true));
        let running_flag = running.clone();
        let preset_slot = Arc::new(Mutex::new(Some(initial_preset)));
        let preset_slot_worker = preset_slot.clone();
        let probe_worker = probe.clone();

        let worker = thread::Builder::new()
            .name("airmic-audio-worker".to_string())
            .spawn(move || {
                #[cfg(target_os = "macos")]
                let _qos_guard = crate::macos::qos::AudioThreadQosGuard::enter(
                    wg_addr.map(|addr| addr as *mut std::ffi::c_void),
                );
                #[cfg(not(target_os = "macos"))]
                let _ = wg_addr;

                let spec = initial_preset.spec();
                let mut current_preset = initial_preset;
                let mut decoder = match OpusAudioDecoder::new(
                    TARGET_SAMPLE_RATE,
                    spec.channels,
                    spec.osce_complexity,
                ) {
                    Ok(d) => d,
                    Err(e) => {
                        tracing::error!("Failed initializing OpusAudioDecoder: {e}");
                        sink.stop();
                        return;
                    }
                };
                let mut jb = AdaptiveJitterBuffer::new(spec.ptime_ms, spec.max_jitter_ceiling_ms);
                let mut asrc = match ClockDriftResampler::new(
                    TARGET_SAMPLE_RATE,
                    sink_rate,
                    (TARGET_SAMPLE_RATE / 100) as usize, // 10ms = 480f chunk
                ) {
                    Ok(r) => r,
                    Err(e) => {
                        tracing::error!("Failed initializing ClockDriftResampler: {e}");
                        sink.stop();
                        return;
                    }
                };
                let mut dsp = VoiceDspChain::new(sink_rate);

                let mut decode_pcm = vec![0.0_f32; MAX_OPUS_FRAME_SAMPLES * 2];
                let mut stereo_pcm = Vec::<f32>::with_capacity(MAX_OPUS_FRAME_SAMPLES * 2);
                let mut resampled_pcm = Vec::<f32>::with_capacity(MAX_OPUS_FRAME_SAMPLES * 2);
                let mut last_frame_samples_per_ch: usize = (spec.ptime_ms as usize) * 48;
                let mut last_frame_was_silence = true;
                let mut fade_gain = 1.0_f32;

                let mut next_tick = Instant::now();
                let mut tick_period = Duration::from_millis(spec.ptime_ms as u64);

                while running_flag.load(Ordering::Relaxed) {
                    // Apply preset update if requested
                    if let Some(new_preset) = preset_slot_worker.lock().take()
                        && new_preset != current_preset
                    {
                        current_preset = new_preset;
                        let ns = new_preset.spec();
                        if let Ok(new_dec) = OpusAudioDecoder::new(
                            TARGET_SAMPLE_RATE,
                            ns.channels,
                            ns.osce_complexity,
                        ) {
                            decoder = new_dec;
                        }
                        jb.set_frame_ms(ns.ptime_ms);
                        jb.set_ceiling_ms(ns.max_jitter_ceiling_ms);
                        jb.reset();
                        asrc.reset();
                        dsp.reset();
                        last_frame_samples_per_ch = (ns.ptime_ms as usize) * 48;
                        tick_period = Duration::from_millis(ns.ptime_ms as u64);
                    }

                    // Drain all newly arrived RTP packets from lock-free rtrb
                    while let Ok(pkt) = rtp_rx.pop() {
                        jb.push(pkt);
                    }

                    controls.store_jitter_ms(jb.jitter_ms());
                    controls.store_target_buffer_ms(jb.target_delay_ms());
                    controls.store_packet_loss_pct(jb.packet_loss_pct());

                    let action = jb.pop_playout(last_frame_was_silence);
                    let mut decoded_frames = 0_usize;

                    match action {
                        PlayoutAction::DecodePacket(payload) => {
                            if let Ok(n) = decoder.decode_float(&payload, &mut decode_pcm)
                                && n > 0
                            {
                                decoded_frames = n;
                                fade_gain = 1.0;
                                if (n == 480 || n == 960) && n != last_frame_samples_per_ch {
                                    last_frame_samples_per_ch = n;
                                    let new_ms = (n / 48) as u16;
                                    jb.set_frame_ms(new_ms);
                                    tick_period = Duration::from_millis(new_ms as u64);
                                    controls.set_active_frame_ms(new_ms);
                                }
                            }
                        }
                        PlayoutAction::DecodeFec(next_payload) => {
                            if let Ok(n) = decoder.decode_fec_float(
                                &next_payload,
                                &mut decode_pcm,
                                last_frame_samples_per_ch,
                            ) && n > 0
                            {
                                decoded_frames = n;
                                fade_gain = 1.0;
                                controls.inc_fec_recovered();
                            }
                        }
                        PlayoutAction::ConcealLoss => {
                            if let Ok(n) =
                                decoder.decode_plc_float(&mut decode_pcm, last_frame_samples_per_ch)
                                && n > 0
                            {
                                decoded_frames = n;
                                fade_gain = 1.0;
                                controls.inc_plc_frames();
                            }
                        }
                        PlayoutAction::FadeToSilence => {
                            if fade_gain > 0.01 {
                                if let Ok(n) = decoder.decode_plc_float(
                                    &mut decode_pcm,
                                    last_frame_samples_per_ch,
                                ) && n > 0
                                {
                                    let ch = decoder.channels() as usize;
                                    for i in 0..n {
                                        fade_gain *= 0.992;
                                        for c in 0..ch {
                                            decode_pcm[i * ch + c] *= fade_gain;
                                        }
                                    }
                                    decoded_frames = n;
                                }
                            } else {
                                decoded_frames = last_frame_samples_per_ch;
                                let ch = decoder.channels() as usize;
                                decode_pcm[..decoded_frames * ch].fill(0.0);
                            }
                        }
                        PlayoutAction::Silence => {
                            decoded_frames = last_frame_samples_per_ch;
                            let ch = decoder.channels() as usize;
                            decode_pcm[..decoded_frames * ch].fill(0.0);
                        }
                    }

                    if decoded_frames > 0 {
                        let ch = decoder.channels() as usize;
                        let pcm_slice = &decode_pcm[..decoded_frames * ch];
                        probe_worker.check_incoming(pcm_slice, &controls);

                        let rms = compute_rms_f32(pcm_slice);
                        last_frame_was_silence = rms < 0.005;

                        stereo_pcm.clear();
                        stereo_pcm.reserve(decoded_frames * 2);
                        if ch == 1 {
                            for &s in pcm_slice {
                                stereo_pcm.push(s);
                                stereo_pcm.push(s);
                            }
                        } else {
                            stereo_pcm.extend_from_slice(pcm_slice);
                        }

                        // PI Clock-drift compensation based on sink ring fill vs ~30ms target cushion
                        let target_sink_frames = (sink_rate as f64) * 0.030;
                        let fill_err = target_sink_frames - (sink.buffered_frames() as f64);
                        asrc.update_drift_control(fill_err);

                        if asrc
                            .process_stereo_interleaved(&stereo_pcm, &mut resampled_pcm)
                            .is_ok()
                            && !resampled_pcm.is_empty()
                        {
                            dsp.process_stereo(
                                &mut resampled_pcm,
                                controls.dsp_settings(),
                                controls.output_gain(),
                                controls.is_mute_incoming(),
                            );
                            let _ = sink.write_stereo_f32(&resampled_pcm);
                        }
                    }

                    next_tick += tick_period;
                    let now = Instant::now();
                    if next_tick > now {
                        thread::sleep(next_tick - now);
                    } else if now.duration_since(next_tick) > Duration::from_millis(80) {
                        next_tick = now;
                    }
                }

                sink.stop();
                controls.reset_session_stats();
            })?;

        Ok(Self {
            running,
            rtp_tx: Mutex::new(rtp_tx),
            preset_slot,
            worker: Some(worker),
            probe,
        })
    }

    pub fn push_rtp_packet(&self, pkt: RtpAudioPacket) {
        let _ = self.rtp_tx.lock().push(pkt);
    }

    pub fn set_preset(&self, preset: AudioPreset) {
        *self.preset_slot.lock() = Some(preset);
    }

    pub fn arm_latency_probe(&self) {
        self.probe.arm();
    }

    pub fn stop(&mut self) {
        self.running.store(false, Ordering::Relaxed);
        if let Some(h) = self.worker.take() {
            let _ = h.join();
        }
    }
}

impl Drop for AudioPlayoutWorker {
    fn drop(&mut self) {
        self.stop();
    }
}
