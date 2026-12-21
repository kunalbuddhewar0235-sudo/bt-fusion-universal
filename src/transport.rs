//! Platform adapter contract. Concrete Android/BlueZ/Windows/Apple implementations belong
//! in separate crates and must report the actually negotiated limits, not version guesses.

use crate::capability::TransportKind;
use std::fmt;
use std::collections::HashMap;
use std::time::{Duration, Instant};

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TransportError { NotConnected, Unsupported, Backpressure, Platform(String) }
impl fmt::Display for TransportError { fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { write!(f, "{self:?}") } }
impl std::error::Error for TransportError {}

/// A platform adapter sends one complete BT-Fusion wire frame per call. A GATT adapter must
/// split that logical frame into ATT characteristic values using `fragment_gatt_frame` and
/// reconstruct it with `GattChunkAssembler`; CoC uses OS-managed SDU/MPS segmentation;
/// RFCOMM is a byte stream and the adapter must preserve frame boundaries.
pub trait BluetoothTransport {
    fn kind(&self) -> TransportKind;
    /// Maximum complete BTF frame length the adapter accepts. GATT adapters may segment it.
    fn max_wire_frame_len(&self) -> usize;
    fn is_connected(&self) -> bool;
    /// Enqueue a complete BTF frame for transmission. Platform adapters may complete sends
    /// asynchronously; return Backpressure when their bounded native queue is full.
    fn send_frame(&mut self, frame: &[u8]) -> Result<(), TransportError>;
}


const GATT_CHUNK_MAGIC: u8 = 0xb7;
const GATT_CHUNK_HEADER: usize = 8;
const MAX_GATT_CHUNKS: usize = u16::MAX as usize;
pub const MAX_GATT_FRAME_BYTES: usize = 2 * 1024 * 1024;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum GattChunkError { PayloadLimitTooSmall, FrameTooLarge, TooManyChunks, Truncated, InvalidHeader, Inconsistent, Duplicate, Capacity }

/// Split a complete BT-Fusion wire frame into ATT characteristic values. `value_limit` is
/// ATT MTU minus the 3-byte ATT opcode/handle overhead. At the legacy MTU 23 this still
/// works, carrying 12 frame bytes per operation with this 8-byte envelope.
pub fn fragment_gatt_frame(frame: &[u8], value_limit: usize, transfer_id: u16) -> Result<Vec<Vec<u8>>, GattChunkError> {
    if frame.is_empty() { return Err(GattChunkError::InvalidHeader); }
    if frame.len() > MAX_GATT_FRAME_BYTES { return Err(GattChunkError::FrameTooLarge); }
    if value_limit <= GATT_CHUNK_HEADER { return Err(GattChunkError::PayloadLimitTooSmall); }
    let chunk_size = value_limit - GATT_CHUNK_HEADER;
    let count = if frame.is_empty() { 1 } else { 1 + (frame.len() - 1) / chunk_size };
    if count > MAX_GATT_CHUNKS || count > u16::MAX as usize { return Err(GattChunkError::TooManyChunks); }
    let mut chunks = Vec::with_capacity(count);
    for index in 0..count {
        let start = index * chunk_size;
        let end = (start + chunk_size).min(frame.len());
        let mut value = Vec::with_capacity(GATT_CHUNK_HEADER + end.saturating_sub(start));
        value.push(GATT_CHUNK_MAGIC);
        value.push(1); // GATT envelope version
        value.extend_from_slice(&transfer_id.to_le_bytes());
        value.extend_from_slice(&(index as u16).to_le_bytes());
        value.extend_from_slice(&(count as u16).to_le_bytes());
        if !frame.is_empty() { value.extend_from_slice(&frame[start..end]); }
        chunks.push(value);
    }
    Ok(chunks)
}

struct GattPending { count: u16, chunks: Vec<Option<Vec<u8>>>, bytes: usize, created_at: Instant }

/// Bounded GATT-level reassembly. The caller then passes the returned complete byte vector
/// to `Frame::from_wire`, which verifies the BT-Fusion frame checksum and version.
pub struct GattChunkAssembler {
    pending: HashMap<u16, GattPending>,
    pending_bytes: usize,
    max_transfers: usize,
    max_bytes: usize,
    reassembly_timeout: Duration,
}
impl Default for GattChunkAssembler { fn default() -> Self { Self::new(4, 2 * 1024 * 1024) } }
impl GattChunkAssembler {
    pub fn new(max_transfers: usize, max_bytes: usize) -> Self {
        Self::with_timeout(max_transfers, max_bytes, Duration::from_secs(30))
    }
    pub fn with_timeout(max_transfers: usize, max_bytes: usize, reassembly_timeout: Duration) -> Self {
        Self {
            pending: HashMap::new(), pending_bytes: 0,
            max_transfers: max_transfers.max(1), max_bytes: max_bytes.max(1),
            reassembly_timeout: reassembly_timeout.max(Duration::from_millis(1)),
        }
    }
    pub fn clear(&mut self) { self.pending.clear(); self.pending_bytes = 0; }
    /// Expire incomplete ATT-value transfers and release their memory.
    pub fn expire(&mut self) -> usize {
        let now = Instant::now();
        let expired: Vec<u16> = self.pending.iter()
            .filter_map(|(id, value)| (now.duration_since(value.created_at) >= self.reassembly_timeout).then_some(*id))
            .collect();
        for id in &expired {
            if let Some(value) = self.pending.remove(id) {
                self.pending_bytes = self.pending_bytes.saturating_sub(value.bytes);
            }
        }
        expired.len()
    }
    pub fn pending_transfers(&self) -> usize { self.pending.len() }
    pub fn pending_bytes(&self) -> usize { self.pending_bytes }
    pub fn push(&mut self, value: &[u8]) -> Result<Option<Vec<u8>>, GattChunkError> {
        self.expire();
        if value.len() < GATT_CHUNK_HEADER { return Err(GattChunkError::Truncated); }
        if value[0] != GATT_CHUNK_MAGIC || value[1] != 1 { return Err(GattChunkError::InvalidHeader); }
        let id = u16::from_le_bytes([value[2], value[3]]);
        let index = u16::from_le_bytes([value[4], value[5]]);
        let count = u16::from_le_bytes([value[6], value[7]]);
        if count == 0 || count as usize > MAX_GATT_CHUNKS || index >= count || value.len() == GATT_CHUNK_HEADER { return Err(GattChunkError::InvalidHeader); }
        if !self.pending.contains_key(&id) {
            if self.pending.len() >= self.max_transfers { return Err(GattChunkError::Capacity); }
            self.pending.insert(id, GattPending {
                count, chunks: vec![None; count as usize], bytes: 0, created_at: Instant::now(),
            });
        }
        let pending = self.pending.get_mut(&id).ok_or(GattChunkError::Capacity)?;
        if pending.count != count { return Err(GattChunkError::Inconsistent); }
        if pending.chunks[index as usize].is_some() { return Err(GattChunkError::Duplicate); }
        let chunk = value[GATT_CHUNK_HEADER..].to_vec();
        let next_total = self.pending_bytes.checked_add(chunk.len()).ok_or(GattChunkError::Capacity)?;
        if next_total > self.max_bytes { return Err(GattChunkError::Capacity); }
        pending.bytes += chunk.len();
        pending.chunks[index as usize] = Some(chunk);
        self.pending_bytes = next_total;
        if pending.chunks.iter().any(Option::is_none) { return Ok(None); }
        let completed = self.pending.remove(&id).ok_or(GattChunkError::Capacity)?;
        self.pending_bytes = self.pending_bytes.saturating_sub(completed.bytes);
        let mut frame = Vec::with_capacity(completed.bytes);
        for chunk in completed.chunks { frame.extend_from_slice(&chunk.ok_or(GattChunkError::Inconsistent)?); }
        Ok(Some(frame))
    }
}

#[cfg(test)]
mod gatt_tests {
    use super::*;
    #[test]
    fn incomplete_gatt_transfers_expire_and_release_capacity() {
        let chunks = fragment_gatt_frame(b"abcdef", 11, 17).unwrap();
        assert!(chunks.len() > 1);
        let mut assembler = GattChunkAssembler::with_timeout(1, 1024, Duration::from_millis(1));
        assert_eq!(assembler.push(&chunks[0]).unwrap(), None);
        assert_eq!(assembler.pending_transfers(), 1);
        std::thread::sleep(Duration::from_millis(3));
        assert_eq!(assembler.expire(), 1);
        assert_eq!(assembler.pending_transfers(), 0);
        assert_eq!(assembler.pending_bytes(), 0);
    }

    #[test]
    fn legacy_att_mtu_chunks_and_reassembles() {
        let input: Vec<u8> = (0..2048).map(|i| (i * 37) as u8).collect();
        let chunks = fragment_gatt_frame(&input, 20, 99).unwrap();
        assert!(chunks.iter().all(|c| c.len() <= 20));
        let mut assembler = GattChunkAssembler::default();
        let mut output = None;
        for chunk in chunks.iter().rev() {
            if let Some(frame) = assembler.push(chunk).unwrap() { output = Some(frame); }
        }
        assert_eq!(output.unwrap(), input);
    }
}
