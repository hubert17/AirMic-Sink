use anyhow::{Result, bail};
use std::ffi::c_int;
use std::ptr;

/// Safe wrapper over `opusic_sys` libopus 1.5+ decoder supporting `decode_float`,
/// In-Band FEC (`fec = true`), PLC / Deep PLC (`complexity >= 5`), and OSCE (`complexity >= 6`).
pub struct OpusAudioDecoder {
    ptr: *mut opusic_sys::OpusDecoder,
    channels: u16,
    sample_rate: u32,
}

unsafe impl Send for OpusAudioDecoder {}

impl OpusAudioDecoder {
    pub fn new(sample_rate: u32, channels: u16, complexity: i32) -> Result<Self> {
        let ch = channels.clamp(1, 2);
        let mut err: c_int = 0;
        let ptr = unsafe {
            opusic_sys::opus_decoder_create(sample_rate as i32, ch as c_int, &mut err)
        };
        if err != opusic_sys::OPUS_OK as c_int || ptr.is_null() {
            bail!("opus_decoder_create failed with code {err}");
        }

        let mut dec = Self {
            ptr,
            channels: ch,
            sample_rate,
        };
        dec.set_complexity(complexity);
        Ok(dec)
    }

    pub fn set_complexity(&mut self, complexity: i32) {
        let clamped = complexity.clamp(0, 10) as c_int;
        unsafe {
            let _ = opusic_sys::opus_decoder_ctl(
                self.ptr,
                opusic_sys::OPUS_SET_COMPLEXITY_REQUEST as c_int,
                clamped,
            );
        }
    }

    pub fn channels(&self) -> u16 {
        self.channels
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// Decodes a packet into interleaved `f32` samples (mono or stereo matching `self.channels`).
    /// Returns decoded frames per channel.
    pub fn decode_float(&mut self, packet: &[u8], out_pcm: &mut [f32]) -> Result<usize> {
        self.decode_inner(packet, out_pcm, false)
    }

    /// Reconstructs the lost previous frame using In-Band LBRR FEC stored inside `next_packet`.
    /// Uses the `last_frame_size` hint (typically 480 for 10ms or 960 for 20ms at 48kHz).
    pub fn decode_fec_float(
        &mut self,
        next_packet: &[u8],
        out_pcm: &mut [f32],
        expected_frames: usize,
    ) -> Result<usize> {
        let ch = self.channels as usize;
        let capped_len = (expected_frames * ch).min(out_pcm.len());
        self.decode_inner(next_packet, &mut out_pcm[..capped_len], true)
    }

    /// Generates Packet Loss Concealment (PLC / Deep PLC) audio for `expected_frames` per channel.
    pub fn decode_plc_float(
        &mut self,
        out_pcm: &mut [f32],
        expected_frames: usize,
    ) -> Result<usize> {
        let ch = self.channels as usize;
        let capped_len = (expected_frames * ch).min(out_pcm.len());
        self.decode_inner(&[], &mut out_pcm[..capped_len], false)
    }

    fn decode_inner(&mut self, input: &[u8], out_pcm: &mut [f32], fec: bool) -> Result<usize> {
        let frame_size = (out_pcm.len() / self.channels as usize) as c_int;
        let data_ptr = if input.is_empty() {
            ptr::null()
        } else {
            input.as_ptr()
        };
        let decoded = unsafe {
            opusic_sys::opus_decode_float(
                self.ptr,
                data_ptr,
                input.len() as opusic_sys::opus_int32,
                out_pcm.as_mut_ptr(),
                frame_size,
                c_int::from(fec),
            )
        };
        if decoded < 0 {
            bail!("opus_decode_float failed with code {decoded}");
        }
        Ok(decoded as usize)
    }
}

impl Drop for OpusAudioDecoder {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            unsafe {
                opusic_sys::opus_decoder_destroy(self.ptr);
            }
            self.ptr = ptr::null_mut();
        }
    }
}

/// Safe wrapper over `opus::Encoder` configured for low-latency VoIP or Hi-Fi audio with In-Band FEC.
pub struct OpusAudioEncoder {
    inner: opus::Encoder,
    channels: u16,
}

impl OpusAudioEncoder {
    pub fn new(sample_rate: u32, channels: u16, is_voice: bool, bitrate_bps: i32) -> Result<Self> {
        let ch = if channels <= 1 {
            opus::Channels::Mono
        } else {
            opus::Channels::Stereo
        };
        let app = if is_voice {
            opus::Application::Voip
        } else {
            opus::Application::Audio
        };
        let mut inner = opus::Encoder::new(sample_rate, ch, app)?;
        let _ = inner.set_bitrate(opus::Bitrate::Bits(bitrate_bps));
        let _ = inner.set_inband_fec(is_voice);
        let _ = inner.set_packet_loss_perc(5);
        let _ = inner.set_complexity(6);
        Ok(Self {
            inner,
            channels: if channels <= 1 { 1 } else { 2 },
        })
    }

    pub fn encode_float(&mut self, pcm: &[f32], out_packet: &mut [u8]) -> Result<usize> {
        let n = self.inner.encode_float(pcm, out_packet)?;
        Ok(n)
    }

    pub fn channels(&self) -> u16 {
        self.channels
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opus_encode_decode_fec_and_plc_continuity() {
        let mut enc = OpusAudioEncoder::new(48_000, 1, true, 48_000).unwrap();
        let mut dec = OpusAudioDecoder::new(48_000, 1, 7).unwrap();

        let frame = 960;
        let mut phase = 0.0_f32;
        let mut packets = Vec::new();
        for _ in 0..8 {
            let mut pcm = vec![0.0_f32; frame];
            for s in &mut pcm {
                *s = 0.35 * phase.sin();
                phase += std::f32::consts::TAU * 440.0 / 48_000.0;
            }
            let mut pkt = vec![0_u8; 512];
            let len = enc.encode_float(&pcm, &mut pkt).unwrap();
            pkt.truncate(len);
            packets.push(pkt);
        }

        let mut out = vec![0.0_f32; 5760];
        // Normal decode frame 0..3
        for p in &packets[..4] {
            let n = dec.decode_float(p, &mut out).unwrap();
            assert_eq!(n, 960);
        }
        // Drop frame 4, recover via FEC from frame 5, or PLC
        let fec_n = dec.decode_fec_float(&packets[5], &mut out, 960).unwrap();
        assert_eq!(fec_n, 960);
        let plc_n = dec.decode_plc_float(&mut out, 960).unwrap();
        assert_eq!(plc_n, 960);
        let rms: f32 = (out[..plc_n].iter().map(|s| s * s).sum::<f32>() / plc_n as f32).sqrt();
        assert!(rms > 0.01, "Expected continuous PLC audio, got rms={rms}");
    }
}
