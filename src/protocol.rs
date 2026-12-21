//! BT-Fusion v2 wire protocol. Multi-byte integers are explicitly little-endian.

use crate::codec::{decode, CodecError};
use std::collections::HashMap;
use std::fmt;
use std::time::{Duration, Instant};

pub const MAGIC: [u8; 4] = *b"BTF2";
pub const VERSION: u8 = 2;
pub const HEADER_LEN: usize = 32;
pub const MAX_ORIGINAL_LEN: usize = 4 * 1024 * 1024;
pub const MAX_ENCODED_LEN: usize = 4 * 1024 * 1024;
pub const MAX_FRAGMENTS: usize = u16::MAX as usize;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
#[repr(u8)]
pub enum Lane { Control = 0, Media = 1, Bulk = 2 }
impl TryFrom<u8> for Lane {
    type Error = FrameError;
    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value { 0 => Ok(Self::Control), 1 => Ok(Self::Media), 2 => Ok(Self::Bulk), _ => Err(FrameError::InvalidField) }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum CodecId { Raw = 0, DeltaVarint = 1, LpcPcm16 = 2, Lz4Block = 3, ZstdBlock = 4 }
impl TryFrom<u8> for CodecId {
    type Error = FrameError;
    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value { 0 => Ok(Self::Raw), 1 => Ok(Self::DeltaVarint), 2 => Ok(Self::LpcPcm16), 3 => Ok(Self::Lz4Block), 4 => Ok(Self::ZstdBlock), _ => Err(FrameError::UnsupportedCodec) }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Frame {
    pub flags: u8,
    pub lane: Lane,
    pub codec: CodecId,
    pub stream_id: u32,
    pub sequence: u32,
    pub original_len: u32,
    pub fragment_index: u16,
    pub fragment_count: u16,
    pub payload: Vec<u8>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FrameError { Truncated, InvalidMagic, UnsupportedVersion, UnsupportedCodec, InvalidField, InvalidLength, TooLarge, TooManyFragments, ChecksumMismatch, InconsistentFragments, DuplicateFragment, Capacity, Codec(CodecError) }
impl fmt::Display for FrameError { fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { write!(f, "{self:?}") } }
impl std::error::Error for FrameError {}
impl From<CodecError> for FrameError { fn from(value: CodecError) -> Self { Self::Codec(value) } }

impl Frame {
    pub fn to_wire(&self) -> Result<Vec<u8>, FrameError> {
        if self.flags != 0 || self.original_len as usize > MAX_ORIGINAL_LEN || self.payload.len() > MAX_ENCODED_LEN { return Err(FrameError::TooLarge); }
        if self.fragment_count == 0 || self.fragment_count as usize > MAX_FRAGMENTS || self.fragment_index >= self.fragment_count { return Err(FrameError::InvalidField); }
        if self.payload.len() > u32::MAX as usize { return Err(FrameError::TooLarge); }
        let mut wire = vec![0u8; HEADER_LEN + self.payload.len()];
        wire[0..4].copy_from_slice(&MAGIC);
        wire[4] = VERSION;
        wire[5] = self.flags;
        wire[6] = self.lane as u8;
        wire[7] = self.codec as u8;
        wire[8..12].copy_from_slice(&self.stream_id.to_le_bytes());
        wire[12..16].copy_from_slice(&self.sequence.to_le_bytes());
        wire[16..20].copy_from_slice(&self.original_len.to_le_bytes());
        wire[20..24].copy_from_slice(&(self.payload.len() as u32).to_le_bytes());
        wire[24..26].copy_from_slice(&self.fragment_index.to_le_bytes());
        wire[26..28].copy_from_slice(&self.fragment_count.to_le_bytes());
        wire[HEADER_LEN..].copy_from_slice(&self.payload);
        let checksum = crc32_parts(&wire[..28], &wire[HEADER_LEN..]);
        wire[28..32].copy_from_slice(&checksum.to_le_bytes());
        Ok(wire)
    }

    pub fn from_wire(wire: &[u8]) -> Result<Self, FrameError> {
        if wire.len() < HEADER_LEN { return Err(FrameError::Truncated); }
        if wire[0..4] != MAGIC { return Err(FrameError::InvalidMagic); }
        if wire[4] != VERSION { return Err(FrameError::UnsupportedVersion); }
        let flags = wire[5];
        if flags != 0 { return Err(FrameError::InvalidField); }
        let lane = Lane::try_from(wire[6])?;
        let codec = CodecId::try_from(wire[7])?;
        let stream_id = u32::from_le_bytes(wire[8..12].try_into().map_err(|_| FrameError::Truncated)?);
        let sequence = u32::from_le_bytes(wire[12..16].try_into().map_err(|_| FrameError::Truncated)?);
        let original_len = u32::from_le_bytes(wire[16..20].try_into().map_err(|_| FrameError::Truncated)?);
        let payload_len = u32::from_le_bytes(wire[20..24].try_into().map_err(|_| FrameError::Truncated)?) as usize;
        let fragment_index = u16::from_le_bytes(wire[24..26].try_into().map_err(|_| FrameError::Truncated)?);
        let fragment_count = u16::from_le_bytes(wire[26..28].try_into().map_err(|_| FrameError::Truncated)?);
        let expected_checksum = u32::from_le_bytes(wire[28..32].try_into().map_err(|_| FrameError::Truncated)?);
        if original_len as usize > MAX_ORIGINAL_LEN || payload_len > MAX_ENCODED_LEN { return Err(FrameError::TooLarge); }
        if wire.len() != HEADER_LEN + payload_len { return Err(FrameError::InvalidLength); }
        if fragment_count == 0 || fragment_count as usize > MAX_FRAGMENTS || fragment_index >= fragment_count { return Err(FrameError::InvalidField); }
        if crc32_parts(&wire[..28], &wire[HEADER_LEN..]) != expected_checksum { return Err(FrameError::ChecksumMismatch); }
        Ok(Self { flags, lane, codec, stream_id, sequence, original_len, fragment_index, fragment_count, payload: wire[HEADER_LEN..].to_vec() })
    }
}

pub fn fragment_message(stream_id: u32, sequence: u32, lane: Lane, codec: CodecId, original_len: usize, encoded: &[u8], max_wire_len: usize) -> Result<Vec<Frame>, FrameError> {
    if original_len > MAX_ORIGINAL_LEN || encoded.len() > MAX_ENCODED_LEN { return Err(FrameError::TooLarge); }
    if max_wire_len <= HEADER_LEN { return Err(FrameError::InvalidLength); }
    let chunk_size = max_wire_len - HEADER_LEN;
    let count = if encoded.is_empty() { 1 } else { 1 + (encoded.len() - 1) / chunk_size };
    if count > MAX_FRAGMENTS { return Err(FrameError::TooManyFragments); }
    let mut frames = Vec::with_capacity(count);
    for index in 0..count {
        let start = index * chunk_size;
        let end = (start + chunk_size).min(encoded.len());
        let payload = if encoded.is_empty() { Vec::new() } else { encoded[start..end].to_vec() };
        frames.push(Frame { flags: 0, lane, codec, stream_id, sequence, original_len: original_len as u32, fragment_index: index as u16, fragment_count: count as u16, payload });
    }
    Ok(frames)
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CompletedMessage { pub lane: Lane, pub stream_id: u32, pub sequence: u32, pub payload: Vec<u8> }
struct PendingMessage {
    first: Frame,
    fragments: Vec<Option<Vec<u8>>>,
    bytes: usize,
    created_at: Instant,
}

/// Bounded fragment reassembler. Callers should expire old sessions on disconnect; the
/// bounded pending-transfer and byte limits prevent untrusted peers from growing memory
/// without limit. Checksums detect accidental corruption, not malicious modification.
pub struct FragmentAssembler {
    pending: HashMap<(u32, u8, u32), PendingMessage>,
    pending_bytes: usize,
    max_pending_messages: usize,
    max_pending_bytes: usize,
    reassembly_timeout: Duration,
}
impl Default for FragmentAssembler { fn default() -> Self { Self::with_timeout(4, 8 * 1024 * 1024, Duration::from_secs(30)) } }
impl FragmentAssembler {
    pub fn new(max_pending_messages: usize, max_pending_bytes: usize) -> Self {
        Self::with_timeout(max_pending_messages, max_pending_bytes, Duration::from_secs(30))
    }
    pub fn with_timeout(max_pending_messages: usize, max_pending_bytes: usize, reassembly_timeout: Duration) -> Self {
        Self {
            pending: HashMap::new(), pending_bytes: 0,
            max_pending_messages: max_pending_messages.max(1),
            max_pending_bytes: max_pending_bytes.max(1),
            reassembly_timeout: reassembly_timeout.max(Duration::from_millis(1)),
        }
    }
    pub fn clear(&mut self) { self.pending.clear(); self.pending_bytes = 0; }
    /// Remove incomplete messages that exceeded the configured assembly deadline.
    /// Returns the number of expired assemblies.
    pub fn expire(&mut self) -> usize {
        let now = Instant::now();
        let expired: Vec<(u32, u8, u32)> = self.pending.iter()
            .filter_map(|(key, value)| (now.duration_since(value.created_at) >= self.reassembly_timeout).then_some(*key))
            .collect();
        for key in &expired {
            if let Some(value) = self.pending.remove(key) {
                self.pending_bytes = self.pending_bytes.saturating_sub(value.bytes);
            }
        }
        expired.len()
    }
    pub fn pending_messages(&self) -> usize { self.pending.len() }
    pub fn pending_bytes(&self) -> usize { self.pending_bytes }
    pub fn push_wire(&mut self, wire: &[u8]) -> Result<Option<CompletedMessage>, FrameError> {
        self.expire();
        let frame = Frame::from_wire(wire)?;
        let key = (frame.stream_id, frame.lane as u8, frame.sequence);
        if frame.fragment_count == 1 {
            let payload = decode(frame.codec, &frame.payload, frame.original_len as usize)?;
            return Ok(Some(CompletedMessage { lane: frame.lane, stream_id: frame.stream_id, sequence: frame.sequence, payload }));
        }
        if !self.pending.contains_key(&key) {
            if self.pending.len() >= self.max_pending_messages { return Err(FrameError::Capacity); }
            let mut metadata = frame.clone();
            metadata.payload.clear(); // payload bytes are stored once in the fragment vector
            self.pending.insert(key, PendingMessage {
                first: metadata,
                fragments: vec![None; frame.fragment_count as usize],
                bytes: 0,
                created_at: Instant::now(),
            });
        }
        let pending = self.pending.get_mut(&key).ok_or(FrameError::Capacity)?;
        if pending.first.lane != frame.lane || pending.first.codec != frame.codec || pending.first.original_len != frame.original_len || pending.first.fragment_count != frame.fragment_count || pending.first.flags != frame.flags {
            return Err(FrameError::InconsistentFragments);
        }
        let slot = &mut pending.fragments[frame.fragment_index as usize];
        if slot.is_some() { return Err(FrameError::DuplicateFragment); }
        let next_message = pending.bytes.checked_add(frame.payload.len()).ok_or(FrameError::Capacity)?;
        if next_message > MAX_ENCODED_LEN { return Err(FrameError::TooLarge); }
        let next_total = self.pending_bytes.checked_add(frame.payload.len()).ok_or(FrameError::Capacity)?;
        if next_total > self.max_pending_bytes { return Err(FrameError::Capacity); }
        *slot = Some(frame.payload);
        pending.bytes += slot.as_ref().map_or(0, Vec::len);
        self.pending_bytes = next_total;
        if pending.fragments.iter().any(Option::is_none) { return Ok(None); }
        let completed = self.pending.remove(&key).ok_or(FrameError::Capacity)?;
        self.pending_bytes = self.pending_bytes.saturating_sub(completed.bytes);
        let mut encoded = Vec::with_capacity(completed.bytes);
        for fragment in completed.fragments { encoded.extend_from_slice(&fragment.ok_or(FrameError::InconsistentFragments)?); }
        if encoded.len() > MAX_ENCODED_LEN { return Err(FrameError::TooLarge); }
        let decoded = decode(completed.first.codec, &encoded, completed.first.original_len as usize)?;
        Ok(Some(CompletedMessage { lane: completed.first.lane, stream_id: completed.first.stream_id, sequence: completed.first.sequence, payload: decoded }))
    }
}

fn crc32_parts(first: &[u8], second: &[u8]) -> u32 {
    let mut crc = !0u32;
    for byte in first.iter().chain(second.iter()) {
        crc ^= *byte as u32;
        for _ in 0..8 { crc = (crc >> 1) ^ (0xedb8_8320 & (0u32.wrapping_sub(crc & 1))); }
    }
    !crc
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn crc32_matches_ieee_check_vector() {
        assert_eq!(crc32_parts(b"123456789", b""), 0xcbf4_3926);
    }

    #[test]
    fn frame_round_trip_and_checksum() {
        let frame = Frame { flags: 0, lane: Lane::Bulk, codec: CodecId::Raw, stream_id: 7, sequence: 9, original_len: 3, fragment_index: 0, fragment_count: 1, payload: b"abc".to_vec() };
        let wire = frame.to_wire().unwrap();
        assert_eq!(Frame::from_wire(&wire).unwrap(), frame);
        let mut corrupt = wire; *corrupt.last_mut().unwrap() ^= 1;
        assert_eq!(Frame::from_wire(&corrupt), Err(FrameError::ChecksumMismatch));
    }
    #[test]
    fn fragmented_transfer_reassembles_out_of_order() {
        let original = vec![0x41; 2048];
        let frames = fragment_message(3, 11, Lane::Bulk, CodecId::Raw, original.len(), &original, 160).unwrap();
        assert!(frames.len() > 1);
        let wires: Vec<Vec<u8>> = frames.iter().map(|f| f.to_wire().unwrap()).collect();
        let mut assembler = FragmentAssembler::default();
        let mut result = None;
        for wire in wires.iter().rev() { if let Some(done) = assembler.push_wire(wire).unwrap() { result = Some(done); } }
        assert_eq!(result.unwrap().payload, original);
    }
    #[test]
    fn same_sequence_on_different_lanes_does_not_collide() {
        let make = |lane, byte| Frame {
            flags: 0, lane, codec: CodecId::Raw, stream_id: 9, sequence: 1,
            original_len: 2, fragment_index: 0, fragment_count: 2, payload: vec![byte],
        };
        let mut a = make(Lane::Control, b'a');
        let mut b = make(Lane::Bulk, b'B');
        let mut assembler = FragmentAssembler::default();
        assert_eq!(assembler.push_wire(&a.to_wire().unwrap()).unwrap(), None);
        assert_eq!(assembler.push_wire(&b.to_wire().unwrap()).unwrap(), None);
        a.fragment_index = 1; a.payload = vec![b'c'];
        b.fragment_index = 1; b.payload = vec![b'D'];
        let control = assembler.push_wire(&a.to_wire().unwrap()).unwrap().unwrap();
        let bulk = assembler.push_wire(&b.to_wire().unwrap()).unwrap().unwrap();
        assert_eq!(control.payload, b"ac");
        assert_eq!(bulk.payload, b"BD");
    }

    #[test]
    fn incomplete_reassemblies_expire_and_release_capacity() {
        let frame = Frame {
            flags: 0, lane: Lane::Bulk, codec: CodecId::Raw, stream_id: 1, sequence: 1,
            original_len: 2, fragment_index: 0, fragment_count: 2, payload: vec![1],
        };
        let mut assembler = FragmentAssembler::with_timeout(1, 1024, Duration::from_millis(1));
        assert_eq!(assembler.push_wire(&frame.to_wire().unwrap()).unwrap(), None);
        std::thread::sleep(Duration::from_millis(3));
        assert_eq!(assembler.expire(), 1);
        assert_eq!(assembler.pending_messages(), 0);
        assert_eq!(assembler.pending_bytes(), 0);
    }

    #[test]
    fn trailing_bytes_are_rejected() {
        let frame = Frame { flags: 0, lane: Lane::Control, codec: CodecId::Raw, stream_id: 1, sequence: 1, original_len: 1, fragment_index: 0, fragment_count: 1, payload: vec![1] };
        let mut wire = frame.to_wire().unwrap(); wire.push(0);
        assert_eq!(Frame::from_wire(&wire), Err(FrameError::InvalidLength));
    }
}
