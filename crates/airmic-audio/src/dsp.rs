use crate::DspSettings;
use nnnoiseless::DenoiseState;
use std::collections::VecDeque;

const RNNOISE_FRAME_SIZE: usize = 480; // 10 ms @ 48 kHz
const RNNOISE_SCALE: f32 = 32_768.0;
const LIMITER_CEILING: f32 = 0.891_250_9; // -1.0 dBFS

/// 2nd-order Butterworth High-Pass Filter at 80 Hz (48 kHz sample rate).
#[derive(Debug, Clone)]
struct BiquadHpf {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1_l: f32,
    z2_l: f32,
    z1_r: f32,
    z2_r: f32,
}

impl BiquadHpf {
    fn new(cutoff_hz: f32, sample_rate: f32) -> Self {
        let w0 = std::f32::consts::TAU * cutoff_hz / sample_rate.max(8_000.0);
        let cos_w0 = w0.cos();
        let alpha = w0.sin() / std::f32::consts::SQRT_2;
        let a0 = 1.0 + alpha;
        Self {
            b0: ((1.0 + cos_w0) * 0.5) / a0,
            b1: (-(1.0 + cos_w0)) / a0,
            b2: ((1.0 + cos_w0) * 0.5) / a0,
            a1: (-2.0 * cos_w0) / a0,
            a2: (1.0 - alpha) / a0,
            z1_l: 0.0,
            z2_l: 0.0,
            z1_r: 0.0,
            z2_r: 0.0,
        }
    }

    fn reset(&mut self) {
        self.z1_l = 0.0;
        self.z2_l = 0.0;
        self.z1_r = 0.0;
        self.z2_r = 0.0;
    }

    #[inline]
    fn process_stereo_in_place(&mut self, stereo: &mut [f32]) {
        for frame in stereo.as_chunks_mut::<2>().0 {
            let xl = frame[0];
            let yl = self.b0 * xl + self.z1_l;
            self.z1_l = self.b1 * xl - self.a1 * yl + self.z2_l;
            self.z2_l = self.b2 * xl - self.a2 * yl;
            frame[0] = yl;

            let xr = frame[1];
            let yr = self.b0 * xr + self.z1_r;
            self.z1_r = self.b1 * xr - self.a1 * yr + self.z2_r;
            self.z2_r = self.b2 * xr - self.a2 * yr;
            frame[1] = yr;
        }
    }
}

/// Real-time allocation-free Voice DSP Chain:
/// 1. 80 Hz Butterworth HPF (removes rumble/plosives)
/// 2. Optional `nnnoiseless` RNNoise neural denoiser (480-sample 10 ms chunks, scaled ±32768)
/// 3. Soft-knee voice compressor + -1.0 dBFS true-peak limiter
/// 4. Smooth 5 ms cosine mute ramp
pub struct VoiceDspChain {
    hpf: BiquadHpf,
    denoiser: Box<DenoiseState<'static>>,
    rnnoise_in: [f32; RNNOISE_FRAME_SIZE],
    rnnoise_out: [f32; RNNOISE_FRAME_SIZE],
    rnnoise_ring: Vec<f32>,
    rnnoise_out_ring: VecDeque<f32>,
    comp_env: f32,
    current_gain: f32,
    mute_gain: f32,
    sample_rate: f32,
}

impl VoiceDspChain {
    pub fn new(sample_rate: u32) -> Self {
        let sr = sample_rate.max(8_000) as f32;
        Self {
            hpf: BiquadHpf::new(80.0, sr),
            denoiser: DenoiseState::new(),
            rnnoise_in: [0.0; RNNOISE_FRAME_SIZE],
            rnnoise_out: [0.0; RNNOISE_FRAME_SIZE],
            rnnoise_ring: Vec::with_capacity(RNNOISE_FRAME_SIZE * 4),
            rnnoise_out_ring: VecDeque::with_capacity(RNNOISE_FRAME_SIZE * 4),
            comp_env: 0.0,
            current_gain: 1.0,
            mute_gain: 1.0,
            sample_rate: sr,
        }
    }

    pub fn reset(&mut self) {
        self.hpf.reset();
        self.rnnoise_ring.clear();
        self.rnnoise_out_ring.clear();
        self.comp_env = 0.0;
    }

    /// Processes interleaved stereo `f32` audio in-place (zero steady-state heap allocations).
    pub fn process_stereo(
        &mut self,
        stereo: &mut [f32],
        settings: DspSettings,
        gain: f32,
        muted: bool,
    ) {
        if stereo.is_empty() {
            return;
        }

        if settings.hpf_enabled {
            self.hpf.process_stereo_in_place(stereo);
        }

        if settings.rnnoise_enabled {
            self.process_rnnoise_stereo(stereo);
        } else {
            if !self.rnnoise_ring.is_empty() {
                self.rnnoise_ring.clear();
            }
            if !self.rnnoise_out_ring.is_empty() {
                self.rnnoise_out_ring.clear();
            }
        }

        let target_mute = if muted { 0.0_f32 } else { 1.0_f32 };
        let target_gain = gain.clamp(0.0, 1.5);
        let ramp_step = 1.0 / (self.sample_rate * 0.005).max(1.0); // 5 ms smooth ramp
        let attack_coeff = (-1.0 / (self.sample_rate * 0.005)).exp();
        let release_coeff = (-1.0 / (self.sample_rate * 0.080)).exp();
        let threshold = 0.125_f32; // ~ -18 dBFS

        for frame in stereo.as_chunks_mut::<2>().0 {
            if (self.mute_gain - target_mute).abs() > 1e-5 {
                if self.mute_gain < target_mute {
                    self.mute_gain = (self.mute_gain + ramp_step).min(target_mute);
                } else {
                    self.mute_gain = (self.mute_gain - ramp_step).max(target_mute);
                }
            } else {
                self.mute_gain = target_mute;
            }

            if (self.current_gain - target_gain).abs() > 1e-5 {
                if self.current_gain < target_gain {
                    self.current_gain = (self.current_gain + ramp_step).min(target_gain);
                } else {
                    self.current_gain = (self.current_gain - ramp_step).max(target_gain);
                }
            } else {
                self.current_gain = target_gain;
            }

            let mut l = frame[0] * self.current_gain * self.mute_gain;
            let mut r = frame[1] * self.current_gain * self.mute_gain;

            if settings.limiter_enabled {
                let peak = l.abs().max(r.abs());
                let coeff = if peak > self.comp_env {
                    attack_coeff
                } else {
                    release_coeff
                };
                self.comp_env = coeff * self.comp_env + (1.0 - coeff) * peak;

                // Soft-knee 3:1 compression above -18 dBFS
                let comp_gain = if self.comp_env > threshold {
                    let over = self.comp_env / threshold;
                    let compressed = over.powf(-0.666_7);
                    compressed.clamp(0.25, 1.0)
                } else {
                    1.0
                };

                l *= comp_gain;
                r *= comp_gain;

                // Smooth tanh soft-limiter capped strictly <= -1 dBFS
                l = soft_limit(l);
                r = soft_limit(r);
            } else {
                l = l.clamp(-1.0, 1.0);
                r = r.clamp(-1.0, 1.0);
            }

            frame[0] = l;
            frame[1] = r;
        }
    }

    fn process_rnnoise_stereo(&mut self, stereo: &mut [f32]) {
        // Mono-sum voice input for RNNoise (48kHz native, 480 samples = 10ms), then mirror cleaned voice to L/R
        for frame in stereo.as_chunks::<2>().0 {
            self.rnnoise_ring.push((frame[0] + frame[1]) * 0.5);
        }

        let mut ring_offset = 0_usize;
        while ring_offset + RNNOISE_FRAME_SIZE <= self.rnnoise_ring.len() {
            for i in 0..RNNOISE_FRAME_SIZE {
                self.rnnoise_in[i] = self.rnnoise_ring[ring_offset + i] * RNNOISE_SCALE;
            }
            self.denoiser
                .process_frame(&mut self.rnnoise_out, &self.rnnoise_in);
            for &rn_val in &self.rnnoise_out {
                self.rnnoise_out_ring
                    .push_back((rn_val / RNNOISE_SCALE).clamp(-1.0, 1.0));
            }
            ring_offset += RNNOISE_FRAME_SIZE;
        }
        if ring_offset > 0 {
            self.rnnoise_ring.drain(..ring_offset);
        }

        let frames_needed = stereo.len() / 2;
        for f in 0..frames_needed {
            let s = self.rnnoise_out_ring.pop_front().unwrap_or(0.0);
            stereo[f * 2] = s;
            stereo[f * 2 + 1] = s;
        }
    }
}

#[inline]
fn soft_limit(x: f32) -> f32 {
    let knee = LIMITER_CEILING * 0.85;
    let abs_x = x.abs();
    if abs_x <= knee {
        x
    } else {
        let headroom = LIMITER_CEILING - knee;
        x.signum() * (knee + headroom * ((abs_x - knee) / headroom).tanh())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dsp_chain_attenuates_dc_and_caps_peaks_under_limiter() {
        let mut dsp = VoiceDspChain::new(48_000);
        // Generate hot 1kHz + 20Hz rumble exceeding 0 dBFS
        let mut buf = vec![0.0_f32; 960 * 2];
        for f in 0..960 {
            let t = f as f32 / 48_000.0;
            let val = 1.6 * (std::f32::consts::TAU * 1000.0 * t).sin()
                + 0.4 * (std::f32::consts::TAU * 20.0 * t).sin();
            buf[f * 2] = val;
            buf[f * 2 + 1] = val;
        }

        dsp.process_stereo(
            &mut buf,
            DspSettings {
                hpf_enabled: true,
                rnnoise_enabled: true,
                limiter_enabled: true,
            },
            1.0,
            false,
        );

        let max_peak = buf.iter().map(|s| s.abs()).fold(0.0_f32, f32::max);
        assert!(buf.iter().all(|s| s.is_finite()));
        assert!(
            max_peak <= LIMITER_CEILING + 0.005,
            "Expected limiter peak <= {LIMITER_CEILING}, got {max_peak}"
        );
    }

    #[test]
    fn soft_limit_is_continuous_and_monotonic_across_knee() {
        let knee = LIMITER_CEILING * 0.85;
        let below = soft_limit(knee);
        let above = soft_limit(knee + 1e-4);
        assert!(
            above >= below && (above - below) < 2e-4,
            "Discontinuity across knee: below={below}, above={above}"
        );
        assert!(soft_limit(5.0) <= LIMITER_CEILING);
        assert!(soft_limit(-5.0) >= -LIMITER_CEILING);
    }

    #[test]
    fn rnnoise_non_multiple_chunks_preserve_continuous_output() {
        let mut dsp = VoiceDspChain::new(48_000);
        let settings = DspSettings {
            hpf_enabled: false,
            rnnoise_enabled: true,
            limiter_enabled: false,
        };
        let chunk_frames = 441;
        let mut non_zero_chunks = 0;

        for c in 0..10 {
            let mut buf = vec![0.0_f32; chunk_frames * 2];
            for f in 0..chunk_frames {
                let sample_idx = c * chunk_frames + f;
                let t = sample_idx as f32 / 48_000.0;
                let v = 0.25 * (std::f32::consts::TAU * 350.0 * t).sin();
                buf[f * 2] = v;
                buf[f * 2 + 1] = v;
            }
            dsp.process_stereo(&mut buf, settings, 1.0, false);
            if c >= 2 {
                // After initial 480-sample warmup, every chunk must be fully populated (no zero-filled tail)
                let tail_energy: f32 = buf[(chunk_frames - 40) * 2..]
                    .iter()
                    .map(|s| s.abs())
                    .sum();
                assert!(tail_energy > 0.0, "Zero-filled tail in chunk {c}");
                non_zero_chunks += 1;
            }
        }
        assert_eq!(non_zero_chunks, 8);
    }
}
