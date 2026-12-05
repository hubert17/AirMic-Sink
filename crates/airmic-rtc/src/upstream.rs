use airmic_audio::opus_codec::OpusAudioEncoder;
use airmic_audio::{AudioRuntimeControls, AudioSource, TARGET_SAMPLE_RATE, compute_rms_f32};
use airmic_protocol::AudioPreset;
use bytes::Bytes;
use parking_lot::Mutex;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, watch};
use rtc::media::Sample;
use rtc::rtp_transceiver::PayloadType;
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
    pub payload_type: PayloadType,
    pub controls: Arc<AudioRuntimeControls>,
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

        let mut impulse_pending = false;
        loop {
            tokio::select! {
                _ = stop_writer.changed() => {
                    if *stop_writer.borrow() {
                        break;
                    }
                }
                maybe_imp = impulse_rx.recv() => {
                    if maybe_imp.is_some() {
                        impulse_pending = true;
                    }
                }
                maybe_pkt = opus_rx.recv() => {
                    let Some((mut data, duration)) = maybe_pkt else {
                        break;
                    };
                    if impulse_pending {
                        impulse_pending = false;
                        // Encode a crisp 10ms 2kHz acoustic impulse packet to measure end-to-end RTT
                        if let Ok(imp) = encode_latency_impulse(preset) {
                            data = imp;
                        }
                    }
                    let sample = Sample {
                        data,
                        duration,
                        ..Sample::new(Instant::now())
                    };
                    if local_track
                        .sample_writer(ssrc, payload_type)
                        .write_sample(&sample)
                        .await
                        .is_err()
                    {
                        break;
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
            let mut pcm_queue = VecDeque::<f32>::with_capacity(TARGET_SAMPLE_RATE as usize * 2);
            let mut pcm_frame = vec![0.0_f32; frame_samples_total];
            let mut opus_out = vec![0_u8; 1275];

            let loopback = Arc::new(Mutex::new(LoopbackRecorder::new()));

            while !*stop_rx.borrow() {
                let n = source.read_stereo_f32(&mut stereo_read);
                if n == 0 {
                    source.wait_for_data(Duration::from_millis(8));
                    continue;
                }

                resample_stereo_to_target(
                    &stereo_read[..n],
                    src_rate,
                    TARGET_SAMPLE_RATE,
                    spec.channels,
                    &mut converted,
                );

                if is_test_mode {
                    let rms = compute_rms_f32(&converted);
                    let mut trigger_pb: Option<Vec<f32>> = None;
                    {
                        let mut lb = loopback.lock();
                        if rms >= SILENCE_THRESHOLD {
                            lb.last_active = Instant::now();
                            if !lb.is_recording && !lb.is_playing.load(Ordering::Relaxed) {
                                lb.recorded.clear();
                                lb.is_recording = true;
                                tracing::info!("Test Loopback: Speech detected, recording...");
                            }
                        }
                        if lb.is_recording {
                            lb.recorded.extend_from_slice(&converted);
                            let max_samples =
                                TARGET_SAMPLE_RATE as usize * spec.channels as usize * MAX_TEST_RECORD_SECONDS;
                            if lb.recorded.len() >= max_samples
                                || lb.last_active.elapsed().as_secs_f64() >= SILENCE_DURATION_LIMIT_SECS
                            {
                                lb.is_recording = false;
                                let data = std::mem::take(&mut lb.recorded);
                                if !data.is_empty() {
                                    trigger_pb = Some(data);
                                }
                            }
                        }
                    }

                    if let Some(pcm_rec) = trigger_pb {
                        let wav_path = logs_dir.join("loopback_test.wav");
                        if let Err(err) = write_loopback_wav(&wav_path, &pcm_rec, spec.channels) {
                            tracing::warn!("Failed writing loopback_test.wav: {err}");
                        } else {
                            tracing::info!("Test Loopback saved to {}", wav_path.display());
                        }
                        let lb_ref = loopback.clone();
                        let tx_pb = opus_tx.clone();
                        let mut stop_pb = stop_rx.clone();
                        std::thread::spawn(move || {
                            play_recorded_loopback(
                                pcm_rec,
                                spec.channels,
                                preset,
                                frame_per_ch,
                                tx_pb,
                                &lb_ref,
                                &mut stop_pb,
                            );
                        });
                    }

                    if !loopback.lock().is_playing.load(Ordering::Relaxed) {
                        pcm_queue.extend(converted.iter().copied());
                        let silent = if spec.channels == 1 {
                            Bytes::from_static(&SILENT_OPUS_MONO)
                        } else {
                            Bytes::from_static(&SILENT_OPUS_STEREO)
                        };
                        while pcm_queue.len() >= frame_samples_total {
                            pcm_queue.drain(..frame_samples_total);
                            let _ = opus_tx.try_send((silent.clone(), Duration::from_millis(frame_ms)));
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
                    if let Ok(len) = encoder.encode_float(&pcm_frame, &mut opus_out)
                        && len > 0
                    {
                        let bytes = Bytes::copy_from_slice(&opus_out[..len]);
                        let _ = opus_tx.try_send((bytes, Duration::from_millis(frame_ms)));
                    }
                }
            }

            source.stop();
            controls.store_outgoing_vu(0.0);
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
    lb: &Arc<Mutex<LoopbackRecorder>>,
    stop_rx: &mut watch::Receiver<bool>,
) {
    lb.lock().is_playing.store(true, Ordering::Relaxed);
    let spec = preset.spec();
    let Ok(mut enc) = OpusAudioEncoder::new(
        TARGET_SAMPLE_RATE,
        channels,
        preset.is_voice(),
        spec.bitrate_bps as i32,
    ) else {
        lb.lock().is_playing.store(false, Ordering::Relaxed);
        return;
    };

    let frame_len = frame_per_ch * (channels as usize);
    let mut frame_buf = vec![0.0_f32; frame_len];
    let mut opus_out = vec![0_u8; 1275];
    let mut offset = 0_usize;
    let mut sent = 0_u64;
    let start = Instant::now();

    while offset < pcm.len() && !*stop_rx.borrow() {
        let n = frame_len.min(pcm.len() - offset);
        if n < frame_len {
            frame_buf.fill(0.0);
        }
        frame_buf[..n].copy_from_slice(&pcm[offset..offset + n]);
        if let Ok(len) = enc.encode_float(&frame_buf, &mut opus_out)
            && len > 0
        {
            let _ = opus_tx.blocking_send((
                Bytes::copy_from_slice(&opus_out[..len]),
                Duration::from_millis(spec.ptime_ms as u64),
            ));
        }
        offset += frame_len;
        sent += 1;
        let target = Duration::from_millis(sent * spec.ptime_ms as u64);
        let elapsed = start.elapsed();
        if target > elapsed {
            std::thread::sleep(target - elapsed);
        }
    }
    lb.lock().is_playing.store(false, Ordering::Relaxed);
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
    let mut out = vec![0_u8; 512];
    let len = enc.encode_float(&pcm, &mut out)?;
    Ok(Bytes::copy_from_slice(&out[..len]))
}

fn resample_stereo_to_target(
    stereo_in: &[f32],
    src_rate: u32,
    dst_rate: u32,
    target_channels: u16,
    out: &mut Vec<f32>,
) {
    out.clear();
    let src_frames = stereo_in.len() / 2;
    if src_frames == 0 {
        return;
    }
    let ch = target_channels.clamp(1, 2) as usize;

    if src_rate == dst_rate {
        out.reserve(src_frames * ch);
        for f in 0..src_frames {
            let l = stereo_in[f * 2];
            let r = stereo_in[f * 2 + 1];
            if ch == 1 {
                out.push(((l + r) * 0.5).clamp(-1.0, 1.0));
            } else {
                out.push(l.clamp(-1.0, 1.0));
                out.push(r.clamp(-1.0, 1.0));
            }
        }
        return;
    }

    let ratio = (dst_rate as f64) / (src_rate as f64);
    let dst_frames = ((src_frames as f64) * ratio) as usize;
    out.reserve(dst_frames * ch);
    for i in 0..dst_frames {
        let pos = (i as f64) / ratio;
        let f0 = (pos.floor() as usize).min(src_frames - 1);
        let f1 = (f0 + 1).min(src_frames - 1);
        let w = (pos - f0 as f64) as f32;
        let l = stereo_in[f0 * 2] * (1.0 - w) + stereo_in[f1 * 2] * w;
        let r = stereo_in[f0 * 2 + 1] * (1.0 - w) + stereo_in[f1 * 2 + 1] * w;
        if ch == 1 {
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
    let mut writer = hound::WavWriter::create(path, spec)?;
    for &s in samples {
        let i = (s.clamp(-1.0, 1.0) * i16::MAX as f32) as i16;
        writer.write_sample(i)?;
    }
    writer.finalize()?;
    Ok(())
}
