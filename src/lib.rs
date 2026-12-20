//! BT-Fusion Universal: portable protocol, codecs, capability negotiation and scheduling.
//!
//! This crate deliberately contains no operating-system Bluetooth API calls. Platform
//! adapters are separate so the core can be reused on Android, Windows, Linux, macOS and
//! other systems without assuming that their Bluetooth APIs expose identical features.

pub mod bridge;
pub mod capability;
pub mod capability_exchange;
pub mod codec;
pub mod protocol;
pub mod scheduler;
pub mod transport;

#[cfg(target_os = "android")]
mod android_jni;

use capability::{NegotiatedConfig, Workload};
use codec::{encode_with_hint, CodecError, CodecHint};
use protocol::{fragment_message, CompletedMessage, FragmentAssembler, Frame, FrameError, Lane};
use scheduler::{EnqueueError, ScheduledPacket, Scheduler, SchedulerConfig};
use std::time::Duration;

/// High-level, transport-independent BT-Fusion sender core.
pub struct BtFusionEngine {
    stream_id: u32,
    next_sequence: [u32; 3],
    scheduler: Scheduler,
}

impl BtFusionEngine {
    pub fn new(stream_id: u32, config: SchedulerConfig) -> Self {
        Self { stream_id, next_sequence: [0; 3], scheduler: Scheduler::new(config) }
    }

    /// Queue a message. Control and media queues are bounded and may evict stale/old
    /// realtime messages; bulk enqueue applies backpressure instead of growing forever.
    pub fn enqueue(
        &mut self,
        lane: Lane,
        data: Vec<u8>,
        ttl: Option<Duration>,
    ) -> Result<u32, EnqueueError> {
        if data.len() > protocol::MAX_ORIGINAL_LEN { return Err(EnqueueError::PacketTooLarge); }
        self.enqueue_with_hint(lane, data, ttl, CodecHint::General)
    }

    /// Queue a message with an explicit semantic hint. Use I32Le only for a byte slice
    /// containing little-endian i32 values, and Pcm16Le only for raw little-endian PCM16.
    pub fn enqueue_with_hint(
        &mut self,
        lane: Lane,
        data: Vec<u8>,
        ttl: Option<Duration>,
        codec_hint: CodecHint,
    ) -> Result<u32, EnqueueError> {
        if data.len() > protocol::MAX_ORIGINAL_LEN { return Err(EnqueueError::PacketTooLarge); }
        let idx = lane as usize;
        let sequence = self.next_sequence[idx];
        self.scheduler.enqueue(ScheduledPacket { lane, sequence, data, ttl, codec_hint })?;
        self.next_sequence[idx] = self.next_sequence[idx].wrapping_add(1);
        Ok(sequence)
    }

    /// Encode the next scheduled message and fragment it to the negotiated application
    /// payload limit. This does not itself send Bluetooth packets. A permanent codec or
    /// framing error consumes that dequeued message and is returned to the caller, which
    /// can correct the hint/transfer size and explicitly enqueue it again.
    pub fn next_frames(
        &mut self,
        negotiated: &NegotiatedConfig,
    ) -> Result<Vec<Frame>, EngineError> {
        let packet = match self.scheduler.pop_next() {
            Some(packet) => packet,
            None => return Ok(Vec::new()),
        };
        let encoded = encode_with_hint(packet.codec_hint, &packet.data, negotiated.codec_mask)?;
        Ok(fragment_message(
            self.stream_id,
            packet.sequence,
            packet.lane,
            encoded.codec,
            packet.data.len(),
            &encoded.bytes,
            negotiated.max_wire_frame_len as usize,
        )?)
    }

    /// Serialize every scheduled protocol frame for a platform adapter.
    pub fn next_wire_frames(&mut self, negotiated: &NegotiatedConfig) -> Result<Vec<Vec<u8>>, EngineError> {
        self.next_frames(negotiated)?.into_iter().map(|frame| Ok(frame.to_wire()?)).collect()
    }

    pub fn queued_bytes(&self) -> [usize; 3] { self.scheduler.queued_bytes() }
    pub fn dropped_realtime_messages(&self) -> u64 { self.scheduler.dropped_realtime_messages() }
}

#[derive(Debug)]
pub enum EngineError {
    Codec(CodecError),
    Frame(FrameError),
}
impl From<CodecError> for EngineError { fn from(value: CodecError) -> Self { Self::Codec(value) } }
impl From<FrameError> for EngineError { fn from(value: FrameError) -> Self { Self::Frame(value) } }

/// Select a negotiated connection profile before constructing the sender/receiver.
pub fn negotiate(local: &capability::CapabilityReport, peer: &capability::CapabilityReport, workload: Workload) -> Result<NegotiatedConfig, capability::NegotiationError> {
    capability::negotiate(local, peer, workload)
}

/// Bounded receiver for complete BTF2 frames delivered by a platform adapter. For GATT,
/// first pass ATT values through GattChunkAssembler, then pass its completed frame here.
#[derive(Default)]
pub struct BtFusionReceiver {
    assembler: FragmentAssembler,
}
impl BtFusionReceiver {
    pub fn new(max_pending_messages: usize, max_pending_bytes: usize) -> Self {
        Self { assembler: FragmentAssembler::new(max_pending_messages, max_pending_bytes) }
    }
    pub fn push_wire_frame(&mut self, wire: &[u8]) -> Result<Option<CompletedMessage>, FrameError> {
        self.assembler.push_wire(wire)
    }
    pub fn reset(&mut self) { self.assembler.clear(); }
}
