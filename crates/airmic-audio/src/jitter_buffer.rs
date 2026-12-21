use std::collections::VecDeque;
use std::time::Instant;

const RING_CAPACITY: usize = 64;
const MAX_CONSECUTIVE_PLC: u32 = 5;

#[derive(Debug, Clone)]
pub struct RtpAudioPacket {
    pub seq: u16,
    pub timestamp: u32,
    pub arrival: Instant,
    pub payload: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlayoutAction {
    DecodePacket(Vec<u8>),
    DecodeFec(Vec<u8>),
    ConcealLoss,
    FadeToSilence,
    Silence,
}

#[derive(Debug, Clone)]
struct Slot {
    seq: u16,
    payload: Vec<u8>,
}

/// Sequence-ordered RTP adaptive jitter buffer with RFC 3550 EWMA jitter tracking,
/// In-Band FEC lookahead, bounded PLC fallback, and silence-aware contraction.
pub struct AdaptiveJitterBuffer {
    slots: Vec<Option<Slot>>,
    initialized: bool,
    started_playout: bool,
    next_play_seq: u16,
    highest_recv_seq: u16,

    // RFC 3550 EWMA jitter state (in ms)
    prev_arrival: Option<Instant>,
    prev_rtp_ts: Option<u32>,
    jitter_ms: f32,

    // Rolling loss history (1 = lost, 0 = received)
    loss_window: VecDeque<bool>,
    consecutive_plc: u32,

    // Adaptive delay bounds (ms)
    frame_ms: f32,
    min_floor_ms: f32,
    floor_ms: f32,
    ceiling_ms: f32,
    target_delay_ms: f32,
    buffered_packets: usize,
}

impl AdaptiveJitterBuffer {
    pub fn new(frame_ms: u16, ceiling_ms: u16) -> Self {
        let frame_f = (frame_ms as f32).clamp(10.0, 20.0);
        let floor_ms = (frame_f * 1.5).max(20.0);
        let ceiling_f = (ceiling_ms as f32).max(floor_ms + 20.0);
        Self {
            slots: vec![None; RING_CAPACITY],
            initialized: false,
            started_playout: false,
            next_play_seq: 0,
            highest_recv_seq: 0,
            prev_arrival: None,
            prev_rtp_ts: None,
            jitter_ms: 0.0,
            loss_window: VecDeque::with_capacity(128),
            consecutive_plc: 0,
            frame_ms: frame_f,
            min_floor_ms: 0.0,
            floor_ms,
            ceiling_ms: ceiling_f,
            target_delay_ms: floor_ms + 10.0,
            buffered_packets: 0,
        }
    }

    pub fn set_frame_ms(&mut self, frame_ms: u16) {
        let frame_f = (frame_ms as f32).clamp(10.0, 20.0);
        self.frame_ms = frame_f;
        self.floor_ms = (frame_f * 1.5).max(20.0).max(self.min_floor_ms);
        self.target_delay_ms = self.target_delay_ms.clamp(self.floor_ms, self.ceiling_ms);
    }

    pub fn set_min_floor_ms(&mut self, min_floor_ms: u16) {
        self.min_floor_ms = min_floor_ms as f32;
        self.floor_ms = (self.frame_ms * 1.5).max(20.0).max(self.min_floor_ms);
        self.ceiling_ms = self.ceiling_ms.max(self.floor_ms + 20.0);
        self.target_delay_ms = self.target_delay_ms.clamp(self.floor_ms, self.ceiling_ms);
    }

    pub fn set_ceiling_ms(&mut self, ceiling_ms: u16) {
        self.ceiling_ms = (ceiling_ms as f32).max(self.floor_ms + 20.0);
        self.target_delay_ms = self.target_delay_ms.clamp(self.floor_ms, self.ceiling_ms);
    }

    pub fn reset(&mut self) {
        self.slots.fill(None);
        self.initialized = false;
        self.started_playout = false;
        self.prev_arrival = None;
        self.prev_rtp_ts = None;
        self.jitter_ms = 0.0;
        self.loss_window.clear();
        self.consecutive_plc = 0;
        self.buffered_packets = 0;
        self.target_delay_ms = (self.floor_ms + 10.0).min(self.ceiling_ms);
    }

    #[inline]
    fn seq_cmp(a: u16, b: u16) -> i16 {
        a.wrapping_sub(b) as i16
    }

    pub fn push(&mut self, pkt: RtpAudioPacket) {
        if !self.initialized {
            self.initialized = true;
            self.next_play_seq = pkt.seq;
            self.highest_recv_seq = pkt.seq;
            self.prev_arrival = Some(pkt.arrival);
            self.prev_rtp_ts = Some(pkt.timestamp);
            let idx = (pkt.seq as usize) % RING_CAPACITY;
            self.slots[idx] = Some(Slot {
                seq: pkt.seq,
                payload: pkt.payload,
            });
            self.buffered_packets = 1;
            return;
        }

        let diff_from_next = Self::seq_cmp(pkt.seq, self.next_play_seq);
        if !(-32..=64).contains(&diff_from_next) {
            // Large jump / stream reset (e.g. sender restarted or wraparound after outage)
            self.reset();
            self.initialized = true;
            self.next_play_seq = pkt.seq;
            self.highest_recv_seq = pkt.seq;
            self.prev_arrival = Some(pkt.arrival);
            self.prev_rtp_ts = Some(pkt.timestamp);
            let idx = (pkt.seq as usize) % RING_CAPACITY;
            self.slots[idx] = Some(Slot {
                seq: pkt.seq,
                payload: pkt.payload,
            });
            self.buffered_packets = 1;
            return;
        }

        if diff_from_next < 0 {
            // Late packet behind playout cursor: drop without polluting RFC 3550 jitter state
            return;
        }

        let idx = (pkt.seq as usize) % RING_CAPACITY;
        if self.slots[idx]
            .as_ref()
            .is_some_and(|s| s.seq == pkt.seq)
        {
            // Duplicate packet: ignore without polluting jitter
            return;
        }

        // Update RFC 3550 interarrival jitter for valid in-window packets
        if let (Some(prev_arr), Some(prev_ts)) = (self.prev_arrival, self.prev_rtp_ts) {
            let arrival_delta_ms =
                pkt.arrival.saturating_duration_since(prev_arr).as_secs_f32() * 1000.0;
            let ts_delta_samples = pkt.timestamp.wrapping_sub(prev_ts) as i32;
            let ts_delta_ms = (ts_delta_samples as f32) / 48.0; // 48kHz RTP clock
            let d = (arrival_delta_ms - ts_delta_ms).abs().min(500.0);
            self.jitter_ms += (d - self.jitter_ms) / 16.0;
            let desired =
                (self.floor_ms + 2.5 * self.jitter_ms).clamp(self.floor_ms, self.ceiling_ms);
            // Fast attack on jitter spike, slow decay during normal operation
            if desired > self.target_delay_ms {
                self.target_delay_ms = desired;
            } else {
                self.target_delay_ms = (self.target_delay_ms * 0.99 + desired * 0.01)
                    .clamp(self.floor_ms, self.ceiling_ms);
            }
        }
        self.prev_arrival = Some(pkt.arrival);
        self.prev_rtp_ts = Some(pkt.timestamp);

        if Self::seq_cmp(pkt.seq, self.highest_recv_seq) > 0 {
            self.highest_recv_seq = pkt.seq;
        }

        // If buffer surged far past ceiling + 2 frames, advance playout cursor safely
        let queued_span = Self::seq_cmp(self.highest_recv_seq, self.next_play_seq);
        let max_span = ((self.ceiling_ms / self.frame_ms).ceil() as i16 + 4).min(56);
        if queued_span > max_span {
            let advance = queued_span - ((self.target_delay_ms / self.frame_ms).round() as i16);
            if advance > 0 {
                for _ in 0..advance {
                    let adv_idx = (self.next_play_seq as usize) % RING_CAPACITY;
                    if self.slots[adv_idx]
                        .as_ref()
                        .is_some_and(|s| s.seq == self.next_play_seq)
                    {
                        self.slots[adv_idx] = None;
                        self.buffered_packets = self.buffered_packets.saturating_sub(1);
                    }
                    self.next_play_seq = self.next_play_seq.wrapping_add(1);
                }
            }
        }

        if self.slots[idx].is_none() {
            self.buffered_packets += 1;
        }
        self.slots[idx] = Some(Slot {
            seq: pkt.seq,
            payload: pkt.payload,
        });
    }

    fn record_loss(&mut self, lost: bool) {
        if self.loss_window.len() >= 100 {
            self.loss_window.pop_front();
        }
        self.loss_window.push_back(lost);
    }

    pub fn pop_playout(&mut self, last_frame_was_silence: bool) -> PlayoutAction {
        if !self.initialized {
            return PlayoutAction::Silence;
        }

        let target_packets = ((self.target_delay_ms / self.frame_ms).round() as usize).max(1);
        if !self.started_playout {
            if self.buffered_packets < target_packets {
                return PlayoutAction::Silence;
            }
            self.started_playout = true;
        }

        // Smooth contraction during VAD silence if queued packets exceed target + 1 frame
        if last_frame_was_silence && self.buffered_packets > target_packets + 1 {
            let skip_idx = (self.next_play_seq as usize) % RING_CAPACITY;
            if self.slots[skip_idx]
                .as_ref()
                .is_some_and(|s| s.seq == self.next_play_seq)
            {
                self.slots[skip_idx] = None;
                self.buffered_packets = self.buffered_packets.saturating_sub(1);
                self.next_play_seq = self.next_play_seq.wrapping_add(1);
            }
        }

        let seq = self.next_play_seq;
        let idx = (seq as usize) % RING_CAPACITY;

        if self.slots[idx].as_ref().is_some_and(|s| s.seq == seq) {
            let slot = self.slots[idx].take().unwrap();
            self.buffered_packets = self.buffered_packets.saturating_sub(1);
            self.next_play_seq = seq.wrapping_add(1);
            self.consecutive_plc = 0;
            self.record_loss(false);
            return PlayoutAction::DecodePacket(slot.payload);
        }

        // Check if seq + 1 is buffered -> In-Band FEC lookahead!
        let next_seq = seq.wrapping_add(1);
        let next_idx = (next_seq as usize) % RING_CAPACITY;
        if let Some(next_slot) = self.slots[next_idx].as_ref()
            && next_slot.seq == next_seq
        {
            let payload = next_slot.payload.clone();
            self.next_play_seq = next_seq;
            self.consecutive_plc = 0;
            self.record_loss(true);
            return PlayoutAction::DecodeFec(payload);
        }

        // If we haven't received anything beyond seq and buffer is empty, wait/conceal cleanly
        self.next_play_seq = next_seq;
        self.consecutive_plc += 1;
        self.record_loss(true);

        if self.consecutive_plc <= MAX_CONSECUTIVE_PLC {
            PlayoutAction::ConcealLoss
        } else {
            if self.consecutive_plc > MAX_CONSECUTIVE_PLC + 20 {
                // Re-anchor playout cleanly after prolonged outage so recovery resumes immediately
                self.initialized = false;
                self.started_playout = false;
                self.slots.fill(None);
                self.buffered_packets = 0;
                self.consecutive_plc = 0;
                self.prev_arrival = None;
                self.prev_rtp_ts = None;
            }
            PlayoutAction::FadeToSilence
        }
    }

    pub fn jitter_ms(&self) -> f32 {
        self.jitter_ms
    }

    pub fn target_delay_ms(&self) -> f32 {
        self.target_delay_ms
    }

    pub fn buffered_ms(&self) -> f32 {
        self.buffered_packets as f32 * self.frame_ms
    }

    pub fn packet_loss_pct(&self) -> f32 {
        if self.loss_window.is_empty() {
            return 0.0;
        }
        let lost = self.loss_window.iter().filter(|&&l| l).count();
        (lost as f32 * 100.0) / (self.loss_window.len() as f32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn pkt(seq: u16, ts: u32, t: Instant) -> RtpAudioPacket {
        RtpAudioPacket {
            seq,
            timestamp: ts,
            arrival: t,
            payload: vec![seq as u8, (seq >> 8) as u8],
        }
    }

    #[test]
    fn reorders_out_of_order_and_handles_u16_wraparound() {
        let mut jb = AdaptiveJitterBuffer::new(20, 120);
        let t0 = Instant::now();

        // Push 65534, 0, 65535 (wraparound + out-of-order)
        jb.push(pkt(65534, 0, t0));
        jb.push(pkt(0, 1920, t0 + Duration::from_millis(40)));
        jb.push(pkt(65535, 960, t0 + Duration::from_millis(20)));

        // Force prefill target satisfied
        jb.push(pkt(1, 2880, t0 + Duration::from_millis(60)));

        assert_eq!(
            jb.pop_playout(false),
            PlayoutAction::DecodePacket(vec![65534_u16 as u8, (65534_u16 >> 8) as u8])
        );
        assert_eq!(
            jb.pop_playout(false),
            PlayoutAction::DecodePacket(vec![65535_u16 as u8, (65535_u16 >> 8) as u8])
        );
        assert_eq!(
            jb.pop_playout(false),
            PlayoutAction::DecodePacket(vec![0, 0])
        );
        assert_eq!(
            jb.pop_playout(false),
            PlayoutAction::DecodePacket(vec![1, 0])
        );
    }

    #[test]
    fn missing_packet_with_successor_triggers_fec_and_long_loss_triggers_plc_then_fade() {
        let mut jb = AdaptiveJitterBuffer::new(20, 120);
        let t0 = Instant::now();

        jb.push(pkt(10, 0, t0));
        // Skip seq 11!
        jb.push(pkt(12, 1920, t0 + Duration::from_millis(40)));
        jb.push(pkt(13, 2880, t0 + Duration::from_millis(60)));

        assert_eq!(
            jb.pop_playout(false),
            PlayoutAction::DecodePacket(vec![10, 0])
        );
        // Seq 11 missing, seq 12 buffered -> DecodeFec using seq 12's payload
        assert_eq!(
            jb.pop_playout(false),
            PlayoutAction::DecodeFec(vec![12, 0])
        );
        assert_eq!(
            jb.pop_playout(false),
            PlayoutAction::DecodePacket(vec![12, 0])
        );
        assert_eq!(
            jb.pop_playout(false),
            PlayoutAction::DecodePacket(vec![13, 0])
        );

        // Next 5 missing -> ConcealLoss, 6th -> FadeToSilence
        for _ in 0..5 {
            assert_eq!(jb.pop_playout(false), PlayoutAction::ConcealLoss);
        }
        assert_eq!(jb.pop_playout(false), PlayoutAction::FadeToSilence);
    }

    #[test]
    fn recovers_immediately_after_prolonged_outage_or_forward_jump() {
        let mut jb = AdaptiveJitterBuffer::new(20, 120);
        let t0 = Instant::now();
        jb.push(pkt(100, 0, t0));
        jb.push(pkt(101, 960, t0 + Duration::from_millis(20)));
        assert!(matches!(jb.pop_playout(false), PlayoutAction::DecodePacket(_)));
        assert!(matches!(jb.pop_playout(false), PlayoutAction::DecodePacket(_)));

        // Simulate prolonged outage (>25 ticks)
        for _ in 0..27 {
            let _ = jb.pop_playout(false);
        }
        assert_eq!(jb.pop_playout(false), PlayoutAction::Silence);

        // Resuming right at seq 102 must re-anchor and decode once prefilled without dropping 102
        jb.push(pkt(102, 1920, t0 + Duration::from_millis(600)));
        jb.push(pkt(103, 2880, t0 + Duration::from_millis(620)));
        assert_eq!(jb.pop_playout(false), PlayoutAction::DecodePacket(vec![102, 0]));

        // Large forward jump (+1000) resets cleanly instead of spinning
        jb.push(pkt(1103, 96000, t0 + Duration::from_millis(700)));
        jb.push(pkt(1104, 96960, t0 + Duration::from_millis(720)));
        assert_eq!(
            jb.pop_playout(false),
            PlayoutAction::DecodePacket(vec![1103_u16 as u8, (1103_u16 >> 8) as u8])
        );
    }

    #[test]
    fn min_floor_ms_enforces_higher_music_hifi_floor_under_zero_jitter() {
        let mut jb = AdaptiveJitterBuffer::new(20, 180);
        jb.set_min_floor_ms(60);
        jb.reset();
        assert!((jb.target_delay_ms() - 70.0).abs() < 0.01);

        let t0 = Instant::now();
        for seq in 0..100_u16 {
            jb.push(pkt(seq, seq as u32 * 960, t0 + Duration::from_millis(seq as u64 * 20)));
            let _ = jb.pop_playout(false);
            assert!(
                jb.target_delay_ms() >= 60.0,
                "target_delay_ms decayed below 60 ms floor: {}",
                jb.target_delay_ms()
            );
        }
    }
}
