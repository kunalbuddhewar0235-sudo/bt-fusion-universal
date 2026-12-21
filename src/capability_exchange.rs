//! Symmetric, bounded Bluetooth capability exchange over BTF2 Control/Raw frames.
//!
//! Advertisements contain capability metadata only. EKS/TAK key material is never carried
//! here, and this checksum-protected handshake is not an authentication protocol.

use crate::capability::{
    negotiate, CapabilityReport, FeatureBits, NegotiatedConfig, NegotiationError, Phy,
    TransportKind, Workload,
};
use crate::protocol::{CodecId, Frame, FrameError, FragmentAssembler, Lane};
use std::fmt;

pub const CAPABILITY_MAGIC: [u8; 4] = *b"BFC1";
pub const CAPABILITY_VERSION: u8 = 1;
pub const CAPABILITY_FIXED_LEN: usize = 76;
pub const MAX_VERSION_LABEL_LEN: usize = 32;
pub const MAX_CAPABILITY_ADVERTISEMENT_LEN: usize = CAPABILITY_FIXED_LEN + MAX_VERSION_LABEL_LEN;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CapabilityWireError {
    Truncated,
    InvalidMagic,
    UnsupportedVersion,
    InvalidField,
    InvalidUtf8,
    InconsistentReport,
    TooLarge,
    Protocol(FrameError),
    Negotiation(NegotiationError),
}
impl fmt::Display for CapabilityWireError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { write!(f, "{self:?}") }
}
impl std::error::Error for CapabilityWireError {}
impl From<FrameError> for CapabilityWireError {
    fn from(value: FrameError) -> Self { Self::Protocol(value) }
}
impl From<NegotiationError> for CapabilityWireError {
    fn from(value: NegotiationError) -> Self { Self::Negotiation(value) }
}

fn valid_report(report: &CapabilityReport) -> bool {
    report.available_features.0 & !report.supported_features.0 == 0
        && report.active_features.0 & !report.available_features.0 == 0
        && report.available_phy_mask & !report.phy_mask == 0
        && report.available_transport_mask & !report.transport_mask == 0
        && report.available_codec_mask & !report.codec_mask == 0
        && !matches!(
            (report.min_connection_interval_us, report.max_connection_interval_us),
            (Some(min), Some(max)) if min > max
        )
        && match report.bluetooth_version_label.as_ref() {
            None => true,
            Some(label) => label.len() <= MAX_VERSION_LABEL_LEN
                && !label.chars().any(char::is_control),
        }
}
fn put_u16(out: &mut Vec<u8>, value: Option<u16>) {
    out.extend_from_slice(&value.unwrap_or(0).to_le_bytes());
}
fn put_u32(out: &mut Vec<u8>, value: Option<u32>) {
    out.extend_from_slice(&value.unwrap_or(0).to_le_bytes());
}

/// Encode the fixed-width BFC1 report. Unknown optional numbers are encoded as zero.
pub fn encode_capability_report(report: &CapabilityReport) -> Result<Vec<u8>, CapabilityWireError> {
    if !valid_report(report) { return Err(CapabilityWireError::InconsistentReport); }
    let label = report.bluetooth_version_label.as_deref().unwrap_or("").as_bytes();
    if label.len() > MAX_VERSION_LABEL_LEN { return Err(CapabilityWireError::TooLarge); }

    let mut out = Vec::with_capacity(CAPABILITY_FIXED_LEN + label.len());
    out.extend_from_slice(&CAPABILITY_MAGIC);
    out.push(CAPABILITY_VERSION);
    out.push(label.len() as u8);
    out.push(0);
    out.push(report.active_transport.map_or(0xff, |value| value as u8));
    out.push(report.active_tx_phy.map_or(0xff, |value| value as u8));
    out.push(report.active_rx_phy.map_or(0xff, |value| value as u8));
    out.extend_from_slice(&report.supported_features.0.to_le_bytes());
    out.extend_from_slice(&report.available_features.0.to_le_bytes());
    out.extend_from_slice(&report.active_features.0.to_le_bytes());
    for value in [
        report.phy_mask,
        report.available_phy_mask,
        report.transport_mask,
        report.available_transport_mask,
        report.codec_mask,
        report.available_codec_mask,
    ] { out.extend_from_slice(&value.to_le_bytes()); }
    put_u16(&mut out, report.att_mtu);
    put_u16(&mut out, report.coc_mtu);
    put_u16(&mut out, report.coc_mps);
    put_u16(&mut out, report.classic_max_frame);
    put_u16(&mut out, report.iso_max_sdu);
    put_u32(&mut out, report.min_connection_interval_us);
    put_u32(&mut out, report.max_connection_interval_us);
    out.extend_from_slice(label);
    debug_assert_eq!(out.len(), CAPABILITY_FIXED_LEN + label.len());
    Ok(out)
}

fn read_u16(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([bytes[offset], bytes[offset + 1]])
}
fn read_u32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().expect("fixed BFC1 length checked"))
}
fn read_u64(bytes: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(bytes[offset..offset + 8].try_into().expect("fixed BFC1 length checked"))
}
fn optional_u16(value: u16) -> Option<u16> { (value != 0).then_some(value) }
fn optional_u32(value: u32) -> Option<u32> { (value != 0).then_some(value) }

fn decode_transport(value: u8) -> Result<Option<TransportKind>, CapabilityWireError> {
    Ok(match value {
        0xff => None,
        0 => Some(TransportKind::Gatt),
        1 => Some(TransportKind::LeL2capCoc),
        2 => Some(TransportKind::ClassicRfcomm),
        3 => Some(TransportKind::LeIsochronous),
        _ => return Err(CapabilityWireError::InvalidField),
    })
}
fn decode_phy(value: u8) -> Result<Option<Phy>, CapabilityWireError> {
    Ok(match value {
        0xff => None,
        0 => Some(Phy::Le1M),
        1 => Some(Phy::Le2M),
        2 => Some(Phy::LeCoded),
        3 => Some(Phy::LeHdt),
        4 => Some(Phy::ClassicEdr),
        _ => return Err(CapabilityWireError::InvalidField),
    })
}

/// Decode and validate a BFC1 report. Unknown future feature bits are preserved.
pub fn decode_capability_report(bytes: &[u8]) -> Result<CapabilityReport, CapabilityWireError> {
    if bytes.len() < CAPABILITY_FIXED_LEN { return Err(CapabilityWireError::Truncated); }
    if bytes.len() > MAX_CAPABILITY_ADVERTISEMENT_LEN { return Err(CapabilityWireError::TooLarge); }
    if bytes[0..4] != CAPABILITY_MAGIC { return Err(CapabilityWireError::InvalidMagic); }
    if bytes[4] != CAPABILITY_VERSION { return Err(CapabilityWireError::UnsupportedVersion); }

    let label_len = bytes[5] as usize;
    if bytes[6] != 0
        || label_len > MAX_VERSION_LABEL_LEN
        || bytes.len() != CAPABILITY_FIXED_LEN + label_len
    { return Err(CapabilityWireError::InvalidField); }

    let label = std::str::from_utf8(&bytes[CAPABILITY_FIXED_LEN..])
        .map_err(|_| CapabilityWireError::InvalidUtf8)?;
    if label.chars().any(char::is_control) { return Err(CapabilityWireError::InvalidField); }

    let report = CapabilityReport {
        bluetooth_version_label: (!label.is_empty()).then(|| label.to_owned()),
        active_transport: decode_transport(bytes[7])?,
        active_tx_phy: decode_phy(bytes[8])?,
        active_rx_phy: decode_phy(bytes[9])?,
        supported_features: FeatureBits(read_u64(bytes, 10)),
        available_features: FeatureBits(read_u64(bytes, 18)),
        active_features: FeatureBits(read_u64(bytes, 26)),
        phy_mask: read_u32(bytes, 34),
        available_phy_mask: read_u32(bytes, 38),
        transport_mask: read_u32(bytes, 42),
        available_transport_mask: read_u32(bytes, 46),
        codec_mask: read_u32(bytes, 50),
        available_codec_mask: read_u32(bytes, 54),
        att_mtu: optional_u16(read_u16(bytes, 58)),
        coc_mtu: optional_u16(read_u16(bytes, 60)),
        coc_mps: optional_u16(read_u16(bytes, 62)),
        classic_max_frame: optional_u16(read_u16(bytes, 64)),
        iso_max_sdu: optional_u16(read_u16(bytes, 66)),
        min_connection_interval_us: optional_u32(read_u32(bytes, 68)),
        max_connection_interval_us: optional_u32(read_u32(bytes, 72)),
    };
    if !valid_report(&report) { return Err(CapabilityWireError::InconsistentReport); }
    Ok(report)
}

/// Per-connection, symmetric capability negotiation.
///
/// Both peers send a local advertisement; each passes received complete BTF2 frames to
/// accept_peer_frame. The caller remains responsible for moving frames over its bearer.
pub struct CapabilityExchange {
    local: CapabilityReport,
    workload: Workload,
    stream_id: u32,
    assembler: FragmentAssembler,
    peer: Option<CapabilityReport>,
    negotiated: Option<NegotiatedConfig>,
}
impl CapabilityExchange {
    pub fn new(local: CapabilityReport, workload: Workload, stream_id: u32) -> Self {
        Self {
            local,
            workload,
            stream_id,
            assembler: FragmentAssembler::default(),
            peer: None,
            negotiated: None,
        }
    }
    pub fn local_report(&self) -> &CapabilityReport { &self.local }
    pub fn peer_report(&self) -> Option<&CapabilityReport> { self.peer.as_ref() }
    pub fn negotiated(&self) -> Option<&NegotiatedConfig> { self.negotiated.as_ref() }
    pub fn is_ready(&self) -> bool { self.negotiated.is_some() }

    pub fn local_advertisement_frame(&self, sequence: u32) -> Result<Frame, CapabilityWireError> {
        let payload = encode_capability_report(&self.local)?;
        Ok(Frame {
            flags: 0,
            lane: Lane::Control,
            codec: CodecId::Raw,
            stream_id: self.stream_id,
            sequence,
            original_len: payload.len() as u32,
            fragment_index: 0,
            fragment_count: 1,
            payload,
        })
    }
    pub fn local_advertisement_wire(&self, sequence: u32) -> Result<Vec<u8>, CapabilityWireError> {
        Ok(self.local_advertisement_frame(sequence)?.to_wire()?)
    }

    /// Ignore unrelated application frames and advertisements from a different connection.
    pub fn accept_peer_frame(
        &mut self,
        wire: &[u8],
    ) -> Result<Option<&NegotiatedConfig>, CapabilityWireError> {
        let header = Frame::from_wire(wire)?;
        if header.lane != Lane::Control
            || header.codec != CodecId::Raw
            || header.stream_id != self.stream_id
        { return Ok(None); }

        let Some(message) = self.assembler.push_wire(wire)? else { return Ok(None); };
        if message.stream_id != self.stream_id
            || message.lane != Lane::Control
            || !message.payload.starts_with(&CAPABILITY_MAGIC)
        { return Ok(None); }

        let peer = decode_capability_report(&message.payload)?;
        let config = negotiate(&self.local, &peer, self.workload)?;
        self.peer = Some(peer);
        self.negotiated = Some(config);
        Ok(self.negotiated.as_ref())
    }

    /// Refresh local controller/link state, then re-evaluate a connected peer.
    /// Send a fresh local advertisement after this method returns.
    pub fn update_local_report(&mut self, local: CapabilityReport) -> Result<(), CapabilityWireError> {
        if !valid_report(&local) { return Err(CapabilityWireError::InconsistentReport); }
        self.local = local;
        self.negotiated = match self.peer.as_ref() {
            Some(peer) => Some(negotiate(&self.local, peer, self.workload)?),
            None => None,
        };
        Ok(())
    }
    pub fn reset_peer(&mut self) {
        self.assembler.clear();
        self.peer = None;
        self.negotiated = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn endpoint() -> CapabilityReport {
        let transports = 1 << TransportKind::Gatt as u8;
        let phys = (1 << Phy::Le1M as u8) | (1 << Phy::Le2M as u8);
        let features = FeatureBits::HDT
            | FeatureBits::HDT_PACKET_FORMAT_0
            | FeatureBits::HDT_PACKET_FORMAT_1
            | FeatureBits::EKS
            | FeatureBits::TAK
            | FeatureBits::CIS_PARAMETER_UPDATE;
        CapabilityReport {
            bluetooth_version_label: Some("BT 7.0".to_owned()),
            supported_features: FeatureBits(features),
            available_features: FeatureBits(features),
            transport_mask: transports,
            available_transport_mask: transports,
            codec_mask: 1,
            available_codec_mask: 1,
            phy_mask: phys,
            available_phy_mask: phys,
            att_mtu: Some(247),
            min_connection_interval_us: Some(7_500),
            max_connection_interval_us: Some(30_000),
            ..CapabilityReport::default()
        }
    }

    #[test]
    fn advertisement_round_trip_preserves_bluetooth_7_capabilities_and_limits() {
        let report = endpoint();
        let decoded = decode_capability_report(&encode_capability_report(&report).unwrap()).unwrap();
        assert_eq!(decoded.bluetooth_version_label, report.bluetooth_version_label);
        assert_eq!(decoded.supported_features, report.supported_features);
        assert_eq!(decoded.available_features, report.available_features);
        assert_eq!(decoded.att_mtu, report.att_mtu);
        assert_eq!(decoded.min_connection_interval_us, report.min_connection_interval_us);
        assert_eq!(decoded.max_connection_interval_us, report.max_connection_interval_us);
    }

    #[test]
    fn decoder_rejects_malformed_headers_and_inconsistent_masks() {
        let report = endpoint();
        let mut wire = encode_capability_report(&report).unwrap();
        wire[0] ^= 1;
        assert!(matches!(decode_capability_report(&wire), Err(CapabilityWireError::InvalidMagic)));

        let mut wire = encode_capability_report(&report).unwrap();
        wire[4] = CAPABILITY_VERSION + 1;
        assert!(matches!(decode_capability_report(&wire), Err(CapabilityWireError::UnsupportedVersion)));

        let mut wire = encode_capability_report(&report).unwrap();
        wire[6] = 1;
        assert!(matches!(decode_capability_report(&wire), Err(CapabilityWireError::InvalidField)));

        let mut invalid = report;
        invalid.available_features.0 |= 1 << 63;
        assert!(matches!(encode_capability_report(&invalid), Err(CapabilityWireError::InconsistentReport)));
    }

    #[test]
    fn both_peers_exchange_bfc1_and_negotiate_only_mutual_features() {
        let mut local_a = endpoint();
        let mut local_b = endpoint();
        local_a.phy_mask |= 1 << Phy::LeHdt as u8;
        local_a.available_phy_mask |= 1 << Phy::LeHdt as u8;
        local_b.phy_mask |= 1 << Phy::LeHdt as u8;
        local_b.available_phy_mask |= 1 << Phy::LeHdt as u8;
        local_b.available_features.0 &= !FeatureBits::TAK;

        let mut a = CapabilityExchange::new(local_a.clone(), Workload::Bulk, 77);
        let mut b = CapabilityExchange::new(local_b.clone(), Workload::Bulk, 77);
        let a_hello = a.local_advertisement_wire(0).unwrap();
        let b_hello = b.local_advertisement_wire(0).unwrap();

        assert!(!a.is_ready());
        assert!(!b.is_ready());
        assert!(a.accept_peer_frame(&b_hello).unwrap().is_some());
        assert!(b.accept_peer_frame(&a_hello).unwrap().is_some());

        let agreed = a.negotiated().unwrap();
        assert_eq!(agreed.features, b.negotiated().unwrap().features);
        assert_eq!(agreed.features.0 & FeatureBits::TAK, 0);
        assert_ne!(agreed.features.0 & FeatureBits::EKS, 0);
        assert_eq!(agreed.preferred_phy, Some(Phy::LeHdt));

        local_a.available_features.0 &= !FeatureBits::HDT;
        a.update_local_report(local_a).unwrap();
        assert_ne!(a.negotiated().unwrap().preferred_phy, Some(Phy::LeHdt));
        assert_eq!(a.negotiated().unwrap().features.0 & FeatureBits::HDT, 0);
    }

    #[test]
    fn mismatched_connection_stream_is_ignored() {
        let mut receiver = CapabilityExchange::new(endpoint(), Workload::Bulk, 99);
        let sender = CapabilityExchange::new(endpoint(), Workload::Bulk, 100);
        let hello = sender.local_advertisement_wire(0).unwrap();
        assert!(receiver.accept_peer_frame(&hello).unwrap().is_none());
        assert!(!receiver.is_ready());
    }

    #[test]
    fn unrelated_control_payload_is_ignored() {
        let mut exchange = CapabilityExchange::new(endpoint(), Workload::Bulk, 1);
        let frame = Frame {
            flags: 0,
            lane: Lane::Control,
            codec: CodecId::Raw,
            stream_id: 1,
            sequence: 9,
            original_len: 3,
            fragment_index: 0,
            fragment_count: 1,
            payload: b"cmd".to_vec(),
        }.to_wire().unwrap();
        assert!(exchange.accept_peer_frame(&frame).unwrap().is_none());
    }
}
