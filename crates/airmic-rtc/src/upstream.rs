use airmic_audio::opus_codec::OpusAudioEncoder;
use airmic_audio::pipeline::AcousticProbeState;
use airmic_audio::{AudioRuntimeControls, AudioSource, TARGET_SAMPLE_RATE, compute_rms_f32};
use airmic_protocol::AudioPreset;
use bytes::Bytes;
use parking_lot::Mutex;
use rtc::media::Sample;
use std::collections::VecDeque;
use std::io::BufWriter;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, watch};
use webrtc::media_stream::Track;
use webrtc::media_stream::track_local::static_sample::TrackLocalStaticSample;

const SILENCE_THRESHOLD: f32 = 0.015;
const SILENCE_DURATION_LIMIT_SECS: f64 = 1.2;
const MAX_TEST_RECORD_SECONDS: usize = 30;
const SILENT_OPUS_MONO: [u8; 3] = [0xf8, 0xff, 0xfe];
const SILENT_OPUS_STEREO: [u8; 3] = [0xfc, 0xff, 0xfe];

pub struct OutgoingAudioConfig {
    pub source: Box<dyn AudioSource>,
    pub capture_uid: String,
    pub is_test_mode: bool,
    pub preset: AudioPreset,
    pub local_track: Arc<TrackLocalStaticSample>,
    pub payload_type: Arc<AtomicU8>,
    pub controls: Arc<AudioRuntimeControls>,
    pub probe: Arc<AcousticProbeState>,
    pub logs_dir: PathBuf,
    pub stop_rx: watch::Receiver<bool>,
    pub impulse_rx: mpsc::UnboundedReceiver<()>,
}

/// Spawns an event-paced upstream capture worker (no `block_on` or polling sleep):
/// OS audio capture wakes via `AudioSource::wait_for_data`, encodes Opus frames, and pushes
/// them over a bounded Tokio channel to an async WebRTC `SampleWriter` task.
pub fn spawn_upstream_worker(cfg: OutgoingAudioConfig) {
    let OutgoingAudioConfig {
        mut source,
        capture_uid,
        is_test_mode,
        preset,
        local_track,
        payload_type,
        controls,
        probe,
        logs_dir,
        stop_rx,
        mut impulse_rx,
    } = cfg;

    let (opus_tx, mut opus_rx) = mpsc::channel::<(Bytes, Duration)>(32);

    // Async writer task pushing encoded Opus frames to TrackLocalStaticSample
    let mut stop_writer = stop_rx.clone();
    tokio::spawn(async move {
        let ssrcs = local_track.ssrcs().await;
        let Some(&ssrc) = ssrcs.first() else {
            tracing::warn!("Upstream local track has no SSRC; writer exiting.");
            return;
        };

        let cached_impulse = encode_latency_impulse(preset).ok();
        let impulse_dur = Duration::from_millis(preset.spec().ptime_ms as u64);
        let mut impulse_open = true;
        let mut first_sent = true;

        loop {
            tokio::select! {
                res = stop_writer.changed() => {
                    if res.is_err() || *stop_writer.borrow() {
                        break;
                    }
                }
                maybe_imp = impulse_rx.recv(), if impulse_open => {
                    match maybe_imp {
                        Some(()) => {
                            if let Some(ref imp) = cached_impulse {
                                probe.arm();
                                let sample = Sample {
                                    data: imp.clone(),
                                    duration: impulse_dur,
                                    ..Sample::new(Instant::now())
                                };
                                let pt = payload_type.load(Ordering::Acquire);
                                if let Err(err) = local_track
                                    .sample_writer(ssrc, pt)
                                    .write_sample(&sample)
                                    .await
                                {
                                    tracing::warn!(
                                        "Upstream WebRTC write_sample failed for latency impulse (ssrc={ssrc}, pt={pt}): {err}"
                                    );
                                    break;
                                }
                            }
                        }
                        None => {
                            impulse_open = false;
                        }
                    }
                }
                maybe_pkt = opus_rx.recv() => {
                    let Some((data, duration)) = maybe_pkt else {
                        break;
                    };
                    let pkt_len = data.len();
                    let sample = Sample {
                        data,
                        duration,
                        ..Sample::new(Instant::now())
                    };
                    let pt = payload_type.load(Ordering::Acquire);
                    if let Err(err) = local_track
                        .sample_writer(ssrc, pt)
                        .write_sample(&sample)
                        .await
                    {
                        tracing::warn!(
                            "Upstream WebRTC write_sample failed (ssrc={ssrc}, pt={pt}): {err}"
                        );
                        break;
                    }
                    if first_sent {
                        first_sent = false;
                        tracing::info!(
                            "First outgoing return-audio Opus RTP packet sent (ssrc={ssrc}, pt={pt}, bytes={pkt_len})."
                        );
                    }
                }
            }
        }
    });

    // Dedicated OS capture & Opus encoding thread
    std::thread::Builder::new()
        .name("airmic-upstream-capture".to_string())
        .spawn(move || {
            if let Err(err) = source.initialize(&capture_uid) {
                tracing::error!("Failed initializing virtual capture device: {err}");
                return;
            }
            if let Err(err) = source.start() {
                tracing::error!("Failed starting virtual capture device: {err}");
                return;
            }
            tracing::info!("Upstream capture active on '{}'", source.device_name());

            let spec = preset.spec();
            let mut encoder = match OpusAudioEncoder::new(
                TARGET_SAMPLE_RATE,
                spec.channels,
                preset.is_voice(),
                spec.bitrate_bps as i32,
            ) {
                Ok(e) => e,
                Err(err) => {
                    tracing::error!("Failed creating upstream Opus encoder: {err}");
                    source.stop();
                    return;
                }
            };

            let src_rate = source.device_sample_rate();
            let frame_ms = spec.ptime_ms as u64;
            let frame_per_ch = (TARGET_SAMPLE_RATE as usize / 1000) * (spec.ptime_ms as usize);
            let frame_samples_total = frame_per_ch * (spec.channels as usize);

            let mut stereo_read = vec![0.0_f32; 4096];
            let mut converted = Vec::<f32>::with_capacity(4096);
            let mut resampler = LinearResampler::new(src_rate, TARGET_SAMPLE_RATE, spec.channels);
            let mut pcm_queue = VecDeque::<f32>::with_capacity(TARGET_SAMPLE_RATE as usize * 2);
            let mut pcm_frame = vec![0.0_f32; frame_samples_total];
            let mut opus_out = vec![0_u8; 1275];

            let loopback = Arc::new(Mutex::new(LoopbackRecorder::new()));
            let mut logged_live_audio = false;
            let mut logged_encode_err = false;

            while stop_rx.has_changed().is_ok() && !*stop_rx.borrow() {
                let n = source.read_stereo_f32(&mut stereo_read);
                if n == 0 {
                    source.wait_for_data(Duration::from_millis(8));
                    continue;
                }

                resampler.process(&stereo_read[..n], &mut converted);

                if !is_test_mode && !logged_live_audio {
                    let rms = compute_rms_f32(&converted);
                    if rms > 0.001 {
                        logged_live_audio = true;
                        tracing::info!(
                            "Upstream capture detected live return audio on '{}' (rms={rms:.4}).",
                            source.device_name()
                        );
                    }
                }

                if is_test_mode {
                    let rms = compute_rms_f32(&converted);
                    let mut trigger_pb: Option<Vec<f32>> = None;
                    {
                        let mut lb = loopback.lock();
                        if rms >= SILENCE_THRESHOLD {
                            lb.last_active = Instant::now();
                            if !lb.is_recording && !lb.is_playing.load(Ordering::Acquire) {
                                lb.recorded.clear();
                                lb.is_recording = true;
                                tracing::info!("Test Loopback: Speech detected, recording...");
                            }
                        }
                        if lb.is_recording {
                            lb.recorded.extend_from_slice(&converted);
                            let max_samples = TARGET_SAMPLE_RATE as usize
                                * spec.channels as usize
                                * MAX_TEST_RECORD_SECONDS;
                            if lb.recorded.len() >= max_samples
                                || lb.last_active.elapsed().as_secs_f64()
                                    >= SILENCE_DURATION_LIMIT_SECS
                            {
                                lb.is_recording = false;
                                let data = std::mem::take(&mut lb.recorded);
                                if !data.is_empty() {
                                    // Mark playing synchronously under the lock to prevent re-trigger races
                                    lb.is_playing.store(true, Ordering::Release);
                                    trigger_pb = Some(data);
                                }
                            }
                        }
                    }

                    if let Some(pcm_rec) = trigger_pb {
                        let wav_path = logs_dir.join("loopback_test.wav");
                        let lb_ref = loopback.clone();
                        let tx_pb = opus_tx.clone();
                        let mut stop_pb = stop_rx.clone();
                        if std::thread::Builder::new()
                            .name("airmic-loopback-pb".to_string())
                            .spawn(move || {
                                struct PlayingGuard(Arc<AtomicBool>);
                                impl Drop for PlayingGuard {
                                    fn drop(&mut self) {
                                        self.0.store(false, Ordering::Release);
                                    }
                                }
                                let flag = lb_ref.lock().is_playing.clone();
                                let _guard = PlayingGuard(flag);

                                if let Err(err) =
                                    write_loopback_wav(&wav_path, &pcm_rec, spec.channels)
                                {
                                    tracing::warn!("Failed writing loopback_test.wav: {err}");
                                } else {
                                    tracing::info!(
                                        "Test Loopback saved to {}",
                                        wav_path.display()
                                    );
                                }
                                play_recorded_loopback(
                                    pcm_rec,
                                    spec.channels,
                                    preset,
                                    frame_per_ch,
                                    tx_pb,
                                    &mut stop_pb,
                                );
                            })
                            .is_err()
                        {
                            loopback.lock().is_playing.store(false, Ordering::Release);
                        }
                    }

                    if !loopback.lock().is_playing.load(Ordering::Acquire) {
                        pcm_queue.extend(converted.iter().copied());
                        let silent = if spec.channels == 1 {
                            Bytes::from_static(&SILENT_OPUS_MONO)
                        } else {
                            Bytes::from_static(&SILENT_OPUS_STEREO)
                        };
                        while pcm_queue.len() >= frame_samples_total {
                            pcm_queue.drain(..frame_samples_total);
                            if let Err(mpsc::error::TrySendError::Closed(_)) =
                                opus_tx.try_send((silent.clone(), Duration::from_millis(frame_ms)))
                            {
                                source.stop();
                                controls.clear_outgoing_vu();
                                return;
                            }
                        }
                    } else {
                        pcm_queue.clear();
                    }
                    continue;
                }

                // Normal bidirectional meeting speaker return capture
                if pcm_queue.len() > TARGET_SAMPLE_RATE as usize * spec.channels as usize {
                    pcm_queue.clear();
                }
                pcm_queue.extend(converted.iter().copied());

                while pcm_queue.len() >= frame_samples_total {
                    for slot in &mut pcm_frame {
                        *slot = pcm_queue.pop_front().unwrap_or(0.0);
                    }
                    match encoder.encode_float(&pcm_frame, &mut opus_out) {
                        Ok(len) if len > 0 => {
                            let bytes = Bytes::copy_from_slice(&opus_out[..len]);
                            if let Err(mpsc::error::TrySendError::Closed(_)) =
                                opus_tx.try_send((bytes, Duration::from_millis(frame_ms)))
                            {
                                tracing::warn!(
                                    "Upstream Opus channel closed; stopping capture on '{}'.",
                                    source.device_name()
                                );
                                source.stop();
                                controls.clear_outgoing_vu();
                                return;
                            }
                        }
                        Ok(_) => {}
                        Err(err) => {
                            if !logged_encode_err {
                                logged_encode_err = true;
                                tracing::warn!(
                                    "Upstream Opus encode_float failed on '{}': {err}",
                                    source.device_name()
                                );
                            }
                        }
                    }
                }
            }

            source.stop();
            controls.clear_outgoing_vu();
        })
        .ok();
}

struct LoopbackRecorder {
    is_recording: bool,
    last_active: Instant,
    recorded: Vec<f32>,
    is_playing: Arc<AtomicBool>,
}

impl LoopbackRecorder {
    fn new() -> Self {
        Self {
            is_recording: false,
            last_active: Instant::now(),
            recorded: Vec::new(),
            is_playing: Arc::new(AtomicBool::new(false)),
        }
    }
}

fn play_recorded_loopback(
    pcm: Vec<f32>,
    channels: u16,
    preset: AudioPreset,
    frame_per_ch: usize,
    opus_tx: mpsc::Sender<(Bytes, Duration)>,
    stop_rx: &mut watch::Receiver<bool>,
) {
    let spec = preset.spec();
    let Ok(mut enc) = OpusAudioEncoder::new(
        TARGET_SAMPLE_RATE,
        channels,
        preset.is_voice(),
        spec.bitrate_bps as i32,
    ) else {
        return;
    };

    let frame_len = frame_per_ch * (channels as usize);
    let mut frame_buf = vec![0.0_f32; frame_len];
    let mut opus_out = vec![0_u8; 1275];
    let mut offset = 0_usize;
    let mut sent = 0_u64;
    let start = Instant::now();

    while offset < pcm.len() && stop_rx.has_changed().is_ok() && !*stop_rx.borrow() {
        let n = frame_len.min(pcm.len() - offset);
        if n < frame_len {
            frame_buf.fill(0.0);
        }
        frame_buf[..n].copy_from_slice(&pcm[offset..offset + n]);
        if let Ok(len) = enc.encode_float(&frame_buf, &mut opus_out)
            && len > 0
            && opus_tx
                .blocking_send((
                    Bytes::copy_from_slice(&opus_out[..len]),
                    Duration::from_millis(spec.ptime_ms as u64),
                ))
                .is_err()
        {
            break;
        }
        offset += frame_len;
        sent += 1;
        let target = Duration::from_millis(sent * spec.ptime_ms as u64);
        let elapsed = start.elapsed();
        if target > elapsed {
            std::thread::sleep(target - elapsed);
        }
    }
}

fn encode_latency_impulse(preset: AudioPreset) -> anyhow::Result<Bytes> {
    let spec = preset.spec();
    let mut enc = OpusAudioEncoder::new(
        TARGET_SAMPLE_RATE,
        spec.channels,
        true,
        spec.bitrate_bps as i32,
    )?;
    let frames = (TARGET_SAMPLE_RATE as usize / 1000) * (spec.ptime_ms as usize);
    let ch = spec.channels as usize;
    let mut pcm = vec![0.0_f32; frames * ch];
    // Raised-cosine 2kHz 4ms burst (~192 frames)
    for f in 0..192.min(frames) {
        let env = 0.5 * (1.0 - (std::f32::consts::TAU * f as f32 / 192.0).cos());
        let s = 0.35 * env * (std::f32::consts::TAU * 2000.0 * f as f32 / 48_000.0).sin();
        for c in 0..ch {
            pcm[f * ch + c] = s;
        }
    }
    let mut out = vec![0_u8; 1275];
    let len = enc.encode_float(&pcm, &mut out)?;
    Ok(Bytes::copy_from_slice(&out[..len]))
}

struct LinearResampler {
    src_rate: u32,
    dst_rate: u32,
    channels: usize,
    phase: f64,
    prev_l: f32,
    prev_r: f32,
    has_prev: bool,
}

impl LinearResampler {
    fn new(src_rate: u32, dst_rate: u32, target_channels: u16) -> Self {
        let safe_src = if src_rate == 0 { dst_rate.max(8_000) } else { src_rate };
        Self {
            src_rate: safe_src,
            dst_rate: dst_rate.max(8_000),
            channels: target_channels.clamp(1, 2) as usize,
            phase: 0.0,
            prev_l: 0.0,
            prev_r: 0.0,
            has_prev: false,
        }
    }

    fn process(&mut self, stereo_in: &[f32], out: &mut Vec<f32>) {
        out.clear();
        let src_frames = stereo_in.len() / 2;
        if src_frames == 0 {
            return;
        }

        if self.src_rate == self.dst_rate {
            out.reserve(src_frames * self.channels);
            for f in 0..src_frames {
                let l = stereo_in[f * 2];
                let r = stereo_in[f * 2 + 1];
                self.push_frame(out, l, r);
            }
            return;
        }

        let step = (self.src_rate as f64) / (self.dst_rate as f64);
        let max_out = ((src_frames as f64 / step).ceil() as usize + 2) * self.channels;
        out.reserve(max_out);

        if !self.has_prev {
            self.prev_l = stereo_in[0];
            self.prev_r = stereo_in[1];
            self.has_prev = true;
            self.phase = 0.0;
        }

        // Virtual timeline: index 0 is (prev_l, prev_r), indices 1..=src_frames are stereo_in[0..]
        let limit = src_frames as f64;
        while self.phase < limit {
            let i0 = self.phase.floor() as usize;
            let frac = (self.phase - i0 as f64) as f32;
            let (l0, r0) = if i0 == 0 {
                (self.prev_l, self.prev_r)
            } else {
                let idx = (i0 - 1) * 2;
                (stereo_in[idx], stereo_in[idx + 1])
            };
            let (l1, r1) = {
                let idx = i0.min(src_frames - 1) * 2;
                (stereo_in[idx], stereo_in[idx + 1])
            };
            let l = l0 + (l1 - l0) * frac;
            let r = r0 + (r1 - r0) * frac;
            self.push_frame(out, l, r);
            self.phase += step;
        }

        self.phase -= limit;
        self.prev_l = stereo_in[(src_frames - 1) * 2];
        self.prev_r = stereo_in[(src_frames - 1) * 2 + 1];
    }

    #[inline]
    fn push_frame(&self, out: &mut Vec<f32>, l: f32, r: f32) {
        if self.channels == 1 {
            out.push(((l + r) * 0.5).clamp(-1.0, 1.0));
        } else {
            out.push(l.clamp(-1.0, 1.0));
            out.push(r.clamp(-1.0, 1.0));
        }
    }
}

fn write_loopback_wav(path: &std::path::Path, samples: &[f32], channels: u16) -> anyhow::Result<()> {
    let spec = hound::WavSpec {
        channels,
        sample_rate: TARGET_SAMPLE_RATE,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let file = std::fs::File::create(path)?;
    let mut writer = hound::WavWriter::new(BufWriter::new(file), spec)?;
    for &s in samples {
        let i = (s.clamp(-1.0, 1.0) * i16::MAX as f32) as i16;
        writer.write_sample(i)?;
    }
    writer.finalize()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linear_resampler_guards_zero_rate_and_preserves_fractional_frame_count() {
        let mut zero_guard = LinearResampler::new(0, 48_000, 1);
        let mut out = Vec::new();
        zero_guard.process(&[0.25, 0.25, -0.25, -0.25], &mut out);
        assert_eq!(out.len(), 2);

        // 100 chunks of 441 frames @ 44.1 kHz = 44,100 frames (1.0s) -> ~48,000 mono frames @ 48 kHz
        let mut resampler = LinearResampler::new(44_100, 48_000, 1);
        let chunk = vec![0.1_f32; 441 * 2];
        let mut total_out = 0usize;
        for _ in 0..100 {
            resampler.process(&chunk, &mut out);
            total_out += out.len();
        }
        assert!(
            (total_out as isize - 48_000).abs() <= 2,
            "Expected ~48000 frames, got {total_out}"
        );
    }
}
