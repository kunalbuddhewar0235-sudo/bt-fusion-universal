//! Bounded three-lane queue with weighted fairness and realtime expiry.

use crate::protocol::Lane;
use crate::codec::CodecHint;
use std::collections::VecDeque;
use std::time::{Duration, Instant};

#[derive(Clone, Debug)]
pub struct ScheduledPacket { pub lane: Lane, pub sequence: u32, pub data: Vec<u8>, pub ttl: Option<Duration>, pub codec_hint: CodecHint }
struct Queued { packet: ScheduledPacket, enqueued_at: Instant }

#[derive(Clone, Copy, Debug)]
pub struct SchedulerConfig {
    pub control_max_messages: usize,
    pub media_max_messages: usize,
    pub bulk_max_messages: usize,
    pub control_max_bytes: usize,
    pub media_max_bytes: usize,
    pub bulk_max_bytes: usize,
}
impl Default for SchedulerConfig {
    fn default() -> Self {
        Self { control_max_messages: 64, media_max_messages: 128, bulk_max_messages: 256,
            control_max_bytes: 64 * 1024, media_max_bytes: 512 * 1024, bulk_max_bytes: 4 * 1024 * 1024 }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EnqueueError { Empty, PacketTooLarge, BulkBackpressure }

pub struct Scheduler {
    queues: [VecDeque<Queued>; 3],
    bytes: [usize; 3],
    config: SchedulerConfig,
    dropped_realtime: u64,
    cursor: usize,
}
const WEIGHTED_ORDER: [usize; 13] = [0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2];

impl Scheduler {
    pub fn new(config: SchedulerConfig) -> Self {
        Self { queues: [VecDeque::new(), VecDeque::new(), VecDeque::new()], bytes: [0; 3], config, dropped_realtime: 0, cursor: 0 }
    }
    pub fn enqueue(&mut self, packet: ScheduledPacket) -> Result<(), EnqueueError> {
        if packet.data.is_empty() { return Err(EnqueueError::Empty); }
        let lane = packet.lane as usize;
        let (max_messages, max_bytes) = self.limits(lane);
        if packet.data.len() > max_bytes { return Err(EnqueueError::PacketTooLarge); }
        if lane == Lane::Bulk as usize {
            if self.queues[lane].len() >= max_messages || self.bytes[lane].saturating_add(packet.data.len()) > max_bytes { return Err(EnqueueError::BulkBackpressure); }
        } else {
            while self.queues[lane].len() >= max_messages || self.bytes[lane].saturating_add(packet.data.len()) > max_bytes {
                if let Some(old) = self.queues[lane].pop_front() {
                    self.bytes[lane] = self.bytes[lane].saturating_sub(old.packet.data.len());
                    self.dropped_realtime = self.dropped_realtime.saturating_add(1);
                } else { return Err(EnqueueError::PacketTooLarge); }
            }
        }
        self.bytes[lane] += packet.data.len();
        self.queues[lane].push_back(Queued { packet, enqueued_at: Instant::now() });
        Ok(())
    }
    fn limits(&self, lane: usize) -> (usize, usize) {
        match lane { 0 => (self.config.control_max_messages.max(1), self.config.control_max_bytes.max(1)),
            1 => (self.config.media_max_messages.max(1), self.config.media_max_bytes.max(1)),
            _ => (self.config.bulk_max_messages.max(1), self.config.bulk_max_bytes.max(1)) }
    }
    pub fn pop_next(&mut self) -> Option<ScheduledPacket> {
        let now = Instant::now();
        for _ in 0..WEIGHTED_ORDER.len() {
            let lane = WEIGHTED_ORDER[self.cursor];
            self.cursor = (self.cursor + 1) % WEIGHTED_ORDER.len();
            loop {
                let expired = self.queues[lane].front().map(|entry| entry.packet.ttl.is_some_and(|ttl| now.duration_since(entry.enqueued_at) >= ttl)).unwrap_or(false);
                if !expired { break; }
                if let Some(old) = self.queues[lane].pop_front() {
                    self.bytes[lane] = self.bytes[lane].saturating_sub(old.packet.data.len());
                    self.dropped_realtime = self.dropped_realtime.saturating_add(1);
                }
            }
            if let Some(entry) = self.queues[lane].pop_front() {
                self.bytes[lane] = self.bytes[lane].saturating_sub(entry.packet.data.len());
                return Some(entry.packet);
            }
        }
        None
    }
    pub fn requeue_front(&mut self, packet: ScheduledPacket) {
        let lane = packet.lane as usize;
        self.bytes[lane] = self.bytes[lane].saturating_add(packet.data.len());
        self.queues[lane].push_front(Queued { packet, enqueued_at: Instant::now() });
    }
    pub fn queued_bytes(&self) -> [usize; 3] { self.bytes }
    pub fn dropped_realtime_messages(&self) -> u64 { self.dropped_realtime }
    pub fn queued_messages(&self) -> [usize; 3] { [self.queues[0].len(), self.queues[1].len(), self.queues[2].len()] }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn packet(lane: Lane, n: usize) -> ScheduledPacket { ScheduledPacket { lane, sequence: 0, data: vec![1; n], ttl: None, codec_hint: CodecHint::General } }
    #[test]
    fn bulk_queue_applies_backpressure() {
        let config = SchedulerConfig { bulk_max_messages: 1, bulk_max_bytes: 4, ..SchedulerConfig::default() };
        let mut s = Scheduler::new(config);
        s.enqueue(packet(Lane::Bulk, 4)).unwrap();
        assert_eq!(s.enqueue(packet(Lane::Bulk, 1)), Err(EnqueueError::BulkBackpressure));
    }
    #[test]
    fn realtime_queue_is_bounded_and_drops_oldest() {
        let config = SchedulerConfig { control_max_messages: 1, control_max_bytes: 8, ..SchedulerConfig::default() };
        let mut s = Scheduler::new(config);
        s.enqueue(packet(Lane::Control, 4)).unwrap(); s.enqueue(packet(Lane::Control, 4)).unwrap();
        assert_eq!(s.dropped_realtime_messages(), 1);
        assert_eq!(s.queued_bytes()[0], 4);
    }
    #[test]
    fn ttl_expiration_drops_stale_control_message() {
        let mut s = Scheduler::new(SchedulerConfig::default());
        s.enqueue(ScheduledPacket { lane: Lane::Control, sequence: 1, data: vec![1], ttl: Some(Duration::from_millis(0)), codec_hint: CodecHint::General }).unwrap();
        assert!(s.pop_next().is_none());
        assert_eq!(s.dropped_realtime_messages(), 1);
    }
}
