use anyhow::Result;
use audioadapter_buffers::direct::SequentialSliceOfVecs;
use rubato::{Adjustable, Async, FixedAsync, PolynomialDegree, Resampler};

/// Continuous clock-drift Asynchronous Sample Rate Converter (ASRC) using `rubato`.
/// Eliminates hardware oscillator drift between mobile microphone clocks and macOS/Windows audio sinks
/// using an imperceptible PI-controlled fractional ratio skew (<= ±0.3%).
pub struct ClockDriftResampler {
    resampler: Async<f32>,
    base_ratio: f64,
    in_channels: Vec<Vec<f32>>,
    out_channels: Vec<Vec<f32>>,
    in_pending: usize,
    chunk_frames: usize,
    pi_integral: f64,
    current_rel_ratio: f64,
}

impl ClockDriftResampler {
    pub fn new(src_rate: u32, dst_rate: u32, chunk_frames: usize) -> Result<Self> {
        let base_ratio = (dst_rate.max(8_000) as f64) / (src_rate.max(8_000) as f64);
        let chunk = chunk_frames.max(120);
        let resampler = Async::<f32>::new_poly(
            base_ratio,
            1.01,
            PolynomialDegree::Cubic,
            chunk,
            2,
            FixedAsync::Input,
        )?;
        let out_cap = resampler.output_frames_max().max(chunk * 2);
        Ok(Self {
            resampler,
            base_ratio,
            in_channels: vec![vec![0.0_f32; chunk], vec![0.0_f32; chunk]],
            out_channels: vec![vec![0.0_f32; out_cap], vec![0.0_f32; out_cap]],
            in_pending: 0,
            chunk_frames: chunk,
            pi_integral: 0.0,
            current_rel_ratio: 1.0,
        })
    }

    pub fn reset(&mut self) {
        self.resampler.reset();
        self.in_pending = 0;
        self.pi_integral = 0.0;
        self.current_rel_ratio = 1.0;
        let _ = self.resampler.set_resample_ratio_relative(1.0, false);
    }

    /// Updates the PI fill-level controller based on `(target_fill_frames - actual_fill_frames)`.
    /// Positive error (buffer draining low) nudges ratio slightly > 1.0 to emit slightly more output frames.
    pub fn update_drift_control(&mut self, fill_error_frames: f64) {
        // Normalize error by 4800 frames (~100ms)
        let norm_err = (fill_error_frames / 4_800.0).clamp(-1.0, 1.0);
        self.pi_integral = (self.pi_integral + norm_err * 0.002).clamp(-0.0025, 0.0025);
        let skew = (norm_err * 0.0015 + self.pi_integral).clamp(-0.003, 0.003);
        let target_rel = 1.0 + skew;
        if (target_rel - self.current_rel_ratio).abs() > 1e-5 {
            self.current_rel_ratio = target_rel;
            let _ = self.resampler.set_resample_ratio_relative(target_rel, true);
        }
    }

    pub fn current_skew_ppm(&self) -> f64 {
        (self.current_rel_ratio - 1.0) * 1_000_000.0
    }

    pub fn base_ratio(&self) -> f64 {
        self.base_ratio
    }

    /// Pushes interleaved stereo `f32` frames and appends resampled interleaved stereo `f32` frames to `out_stereo`.
    /// Zero heap allocations during steady-state operation.
    pub fn process_stereo_interleaved(&mut self, stereo_in: &[f32], out_stereo: &mut Vec<f32>) -> Result<()> {
        out_stereo.clear();
        let total_frames = stereo_in.len() / 2;
        let mut cursor = 0;

        while cursor < total_frames {
            let need = self.chunk_frames - self.in_pending;
            let copy = need.min(total_frames - cursor);

            for i in 0..copy {
                let idx = (cursor + i) * 2;
                self.in_channels[0][self.in_pending + i] = stereo_in[idx];
                self.in_channels[1][self.in_pending + i] = stereo_in[idx + 1];
            }
            self.in_pending += copy;
            cursor += copy;

            if self.in_pending == self.chunk_frames {
                let in_adapter = SequentialSliceOfVecs::new(&self.in_channels, 2, self.chunk_frames)?;
                let out_frames_max = self.resampler.output_frames_next();
                if self.out_channels[0].len() < out_frames_max {
                    self.out_channels[0].resize(out_frames_max, 0.0);
                    self.out_channels[1].resize(out_frames_max, 0.0);
                }
                let mut out_adapter =
                    SequentialSliceOfVecs::new_mut(&mut self.out_channels, 2, out_frames_max)?;
                let (_, produced) =
                    self.resampler
                        .process_into_buffer(&in_adapter, &mut out_adapter, None)?;

                out_stereo.reserve(produced * 2);
                for f in 0..produced {
                    out_stereo.push(self.out_channels[0][f]);
                    out_stereo.push(self.out_channels[1][f]);
                }
                self.in_pending = 0;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_drift_asrc_stabilizes_buffer_under_50ppm_skew() {
        let mut asrc = ClockDriftResampler::new(48_000, 48_000, 480).unwrap();
        let target_fill = 1_440.0_f64; // 30ms @ 48kHz
        let mut simulated_fill = target_fill;
        let mut out = Vec::with_capacity(2048);

        // 10ms stereo chunk (480 frames)
        let input = vec![0.1_f32; 480 * 2];

        // Simulate 30 seconds (3000 * 10ms ticks) where consumer clock runs +50 ppm faster
        // (+50 ppm of 480 = +0.024 frames/tick extra consumed)
        for _ in 0..3_000 {
            let err = target_fill - simulated_fill;
            asrc.update_drift_control(err);
            asrc.process_stereo_interleaved(&input, &mut out).unwrap();
            let produced_frames = (out.len() / 2) as f64;
            let consumed_frames = 480.0 * 1.000_050; // +50 ppm faster sink
            simulated_fill = simulated_fill + produced_frames - consumed_frames;
        }

        let final_err_ms = (simulated_fill - target_fill).abs() / 48.0;
        assert!(
            final_err_ms < 2.0,
            "Expected drift error < 2.0 ms after 30s, got {final_err_ms:.3} ms"
        );
    }
}
