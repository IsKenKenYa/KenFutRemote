use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

const MAX_TIMER_CATCH_UP: Duration = Duration::from_millis(2);

#[derive(Default)]
pub struct Pacer {
    urgent: VecDeque<Vec<u8>>,
    video: VecDeque<Vec<u8>>,
    queued_bytes: usize,
    next: Option<Instant>,
    rate_bps: f64,
    unpaced: bool,
}

impl Pacer {
    pub fn set_unpaced(&mut self, unpaced: bool) {
        if unpaced {
            self.next = None;
        }
        self.unpaced = unpaced;
    }

    pub fn push_frame(
        &mut self,
        now: Instant,
        packets: Vec<Vec<u8>>,
        target_bps: u64,
        frame_interval: Duration,
    ) {
        self.queued_bytes += packets.iter().map(Vec::len).sum::<usize>();
        self.video.extend(packets);
        let spread = (frame_interval / 2).max(Duration::from_micros(1));
        let burst_rate = self.queued_bytes as f64 * 8.0 / spread.as_secs_f64();
        self.rate_bps = if target_bps > 0 {
            let min_rate = target_bps as f64 * 1.5;
            let max_rate = target_bps as f64 * 2.5;
            burst_rate.clamp(min_rate, max_rate)
        } else {
            burst_rate.max(1.0)
        };
        if !self.unpaced && self.next.is_none() {
            self.next = Some(now);
        }
    }

    pub fn push_urgent(&mut self, packet: Vec<u8>) {
        self.urgent.push_back(packet);
    }

    pub fn poll(&mut self, now: Instant) -> Option<Vec<u8>> {
        if let Some(packet) = self.urgent.pop_front() {
            return Some(packet);
        }
        if self.next.is_some_and(|when| when > now) {
            return None;
        }
        let packet = self.video.pop_front()?;
        self.queued_bytes -= packet.len();
        self.next = if self.unpaced || self.video.is_empty() {
            None
        } else {
            let earliest = now.checked_sub(MAX_TIMER_CATCH_UP).unwrap_or(now);
            let scheduled = self.next.unwrap_or(now).max(earliest);
            Some(scheduled + Duration::from_secs_f64(packet.len() as f64 * 8.0 / self.rate_bps))
        };
        Some(packet)
    }

    /// When queued work next becomes available. None means there is no timer to arm.
    pub fn poll_timeout(&self) -> Option<Instant> {
        if !self.urgent.is_empty() {
            return Some(Instant::now());
        }
        (!self.video.is_empty()).then(|| self.next.unwrap_or_else(Instant::now))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spreads_frame_and_allows_urgent_bypass() {
        let mut pacer = Pacer::default();
        let start = Instant::now();
        // 10 * 1000 bytes over 20ms at target_bps = 2_000_000 -> capped at 2.5x = 5_000_000 bps (1.6ms/pkt).
        pacer.push_frame(
            start,
            vec![vec![0; 1_000]; 10],
            2_000_000,
            Duration::from_millis(20),
        );
        assert_eq!(pacer.poll(start).unwrap().len(), 1_000);
        assert!(pacer.poll(start).is_none());
        pacer.push_urgent(vec![7]);
        assert!(pacer.poll_timeout().unwrap() <= Instant::now());
        assert_eq!(pacer.poll(start), Some(vec![7]));
        for i in 1..10 {
            let now = start + Duration::from_micros(1_600 * i);
            assert_eq!(pacer.poll_timeout(), Some(now));
            assert!(pacer.poll(now).is_some());
        }
        assert!(pacer.poll_timeout().is_none());
    }

    #[test]
    fn giant_keyframe_is_capped_by_target_bandwidth() {
        let mut pacer = Pacer::default();
        let start = Instant::now();
        // 100 KiB I-frame at 10 Mbps target -> max pacing 25 Mbps (320us per 1000B packet), not 100 Mbps.
        pacer.push_frame(
            start,
            vec![vec![0; 1_000]; 100],
            10_000_000,
            Duration::from_millis(16),
        );
        assert!(pacer.poll(start).is_some());
        assert_eq!(
            pacer.poll_timeout(),
            Some(start + Duration::from_micros(320))
        );
    }

    #[test]
    fn minimum_rate_and_unpaced_transition() {
        let mut pacer = Pacer::default();
        let now = Instant::now();
        pacer.push_frame(
            now,
            vec![vec![0; 1_500]; 4],
            8_000_000,
            Duration::from_millis(20),
        );
        assert!(pacer.poll(now).is_some());
        assert_eq!(pacer.poll_timeout(), Some(now + Duration::from_millis(1)));
        pacer.set_unpaced(true);
        assert_eq!(std::iter::from_fn(|| pacer.poll(now)).count(), 3);
    }
}
