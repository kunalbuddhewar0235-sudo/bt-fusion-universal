//! Capability discovery model and conservative peer negotiation.
//!
//! Bluetooth version labels are informational only. A feature is selected only when both
//! endpoints report it as supported and available, and the platform adapter confirms that
//! the active connection can use it.

use std::fmt;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum TransportKind { Gatt = 0, LeL2capCoc = 1, ClassicRfcomm = 2, LeIsochronous = 3 }

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum Phy { Le1M = 0, Le2M = 1, LeCoded = 2, LeHdt = 3, ClassicEdr = 4 }

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Workload { Interactive, Balanced, Bulk, RangeReliable, Media }

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct FeatureBits(pub u64);
impl FeatureBits {
    pub const DATA_LENGTH_EXTENSION: u64 = 1 << 0;
    pub const EXTENDED_ADVERTISING: u64 = 1 << 1;
    pub const EATT: u64 = 1 << 2;
    pub const CIS: u64 = 1 << 3;
    pub const BIS: u64 = 1 << 4;
    pub const SHORTER_CONNECTION_INTERVAL: u64 = 1 << 5;
    pub const HDT: u64 = 1 << 6;
    pub const HDT_PACKET_FORMAT_1: u64 = 1 << 7;
    pub const CHANNEL_SOUNDING: u64 = 1 << 8;
    pub const PAWR: u64 = 1 << 9;
    /// Bluetooth 7.0 Encryption Key Schedule (controller/host managed).
    pub const EKS: u64 = 1 << 10;
    /// Bluetooth 7.0 Transient Application Key (platform security integration required).
    pub const TAK: u64 = 1 << 11;
    /// Bluetooth 7.0 LE CIS parameter update (IPU).
    pub const CIS_PARAMETER_UPDATE: u64 = 1 << 12;
    /// HDT Packet Format 0 support; PF1 is represented by HDT_PACKET_FORMAT_1.
    pub const HDT_PACKET_FORMAT_0: u64 = 1 << 13;

    pub fn contains(self, bit: u64) -> bool { self.0 & bit == bit }
    pub fn intersection(self, other: Self) -> Self { Self(self.0 & other.0) }
}

#[derive(Clone, Debug)]
pub struct CapabilityReport {
    /// Informational string only; never used to infer individual features.
    pub bluetooth_version_label: Option<String>,
    pub supported_features: FeatureBits,
    pub available_features: FeatureBits,
    pub active_features: FeatureBits,
    /// Transport actually active on this live connection, if known.
    pub active_transport: Option<TransportKind>,
    /// Actual controller-reported PHYs on the local live connection, if exposed.
    pub active_tx_phy: Option<Phy>,
    pub active_rx_phy: Option<Phy>,
    /// PHY support reported by the local controller/peer.
    pub phy_mask: u32,
    /// PHY choices the platform says are currently available to request on this link.
    pub available_phy_mask: u32,
    /// Transports implemented by the local controller/OS or peer software.
    pub transport_mask: u32,
    /// Transports available for this application and current connection.
    pub available_transport_mask: u32,
    /// Codecs implemented by this endpoint.
    pub codec_mask: u32,
    /// Codecs enabled and usable for this session.
    pub available_codec_mask: u32,
    /// ATT MTU negotiated/reported by the platform adapter, if known.
    pub att_mtu: Option<u16>,
    /// L2CAP CoC SDU and MPS limits, if known. MPS is not the application SDU limit.
    pub coc_mtu: Option<u16>,
    pub coc_mps: Option<u16>,
    pub classic_max_frame: Option<u16>,
    /// LE ISO SDU limit, if the platform exposes it.
    pub iso_max_sdu: Option<u16>,
    /// Connection interval bounds in microseconds, if exposed by the platform.
    pub min_connection_interval_us: Option<u32>,
    pub max_connection_interval_us: Option<u32>,
}

impl Default for CapabilityReport {
    fn default() -> Self {
        Self {
            bluetooth_version_label: None,
            supported_features: FeatureBits::default(),
            available_features: FeatureBits::default(),
            active_features: FeatureBits::default(),
            active_transport: None,
            active_tx_phy: None,
            active_rx_phy: None,
            phy_mask: 0,
            available_phy_mask: 0,
            transport_mask: 0,
            available_transport_mask: 0,
            codec_mask: 1, // RAW is mandatory in protocol v2.
            available_codec_mask: 1,
            att_mtu: None,
            coc_mtu: None,
            coc_mps: None,
            classic_max_frame: None,
            iso_max_sdu: None,
            min_connection_interval_us: None,
            max_connection_interval_us: None,
        }
    }
}

impl CapabilityReport {
    pub fn supports_phy(&self, phy: Phy) -> bool { self.phy_mask & (1u32 << (phy as u8)) != 0 }
    pub fn supports_transport(&self, transport: TransportKind) -> bool { self.transport_mask & (1u32 << (transport as u8)) != 0 }
    pub fn available_transport(&self, transport: TransportKind) -> bool { self.available_transport_mask & (1u32 << (transport as u8)) != 0 }
    pub fn supports_codec(&self, codec_id: u8) -> bool { codec_id < 32 && self.codec_mask & (1u32 << codec_id) != 0 }
    pub fn available_codec(&self, codec_id: u8) -> bool { codec_id < 32 && self.available_codec_mask & (1u32 << codec_id) != 0 }
    pub fn supports_feature(&self, bit: u64) -> bool { self.supported_features.contains(bit) }
    pub fn available_feature(&self, bit: u64) -> bool { self.available_features.contains(bit) }
}

#[derive(Clone, Debug, PartialEq)]
pub struct NegotiatedConfig {
    pub transport: TransportKind,
    /// Preferred PHY to request, not proof that the controller has activated it.
    pub preferred_phy: Option<Phy>,
    /// Features supported and available on both endpoints.
    pub features: FeatureBits,
    /// Features already reported active on both endpoints.
    pub active_features: FeatureBits,
    /// Set only when both endpoints report the selected bearer active on the live link.
    pub active_transport: Option<TransportKind>,
    pub local_active_tx_phy: Option<Phy>,
    pub local_active_rx_phy: Option<Phy>,
    pub peer_active_tx_phy: Option<Phy>,
    pub peer_active_rx_phy: Option<Phy>,
    /// Codecs implemented and enabled on both endpoints for this session.
    pub codec_mask: u32,
    /// Common connection interval range, if both platform adapters report one.
    pub common_connection_interval_range_us: Option<(u32, u32)>,
    /// Maximum complete BT-Fusion wire frame accepted by the transport adapter. For GATT,
    /// this is a logical frame limit; the adapter segments it into ATT values.
    pub max_wire_frame_len: u16,
    /// Maximum GATT characteristic value bytes per ATT operation (ATT MTU minus 3).
    pub max_att_value_payload: Option<u16>,
    pub max_att_mtu: Option<u16>,
    pub max_coc_mtu: Option<u16>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum NegotiationError { NoCommonTransport, NoUsablePayload }
impl fmt::Display for NegotiationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self { Self::NoCommonTransport => write!(f, "no common Bluetooth transport"), Self::NoUsablePayload => write!(f, "no usable negotiated payload limit") }
    }
}
impl std::error::Error for NegotiationError {}

fn common_transport(a: &CapabilityReport, b: &CapabilityReport, t: TransportKind) -> bool {
    a.supports_transport(t) && b.supports_transport(t) && a.available_transport(t) && b.available_transport(t)
}
fn min_known(a: Option<u16>, b: Option<u16>) -> Option<u16> { Some(a?.min(b?)) }
fn min_with_fallback(a: Option<u16>, b: Option<u16>, fallback: u16) -> u16 {
    match (a, b) {
        (Some(a), Some(b)) => a.min(b),
        (Some(a), None) => a,
        (None, Some(b)) => b,
        (None, None) => fallback,
    }
}

#[allow(clippy::needless_late_init)]
pub fn negotiate(local: &CapabilityReport, peer: &CapabilityReport, workload: Workload) -> Result<NegotiatedConfig, NegotiationError> {
    // Workload-specific preference. These are preferences, not claims that one bearer is
    // universally faster. All values are intersected with the actual peer reports.
    let preferences: &[TransportKind] = match workload {
        Workload::Interactive => &[TransportKind::Gatt, TransportKind::LeL2capCoc, TransportKind::ClassicRfcomm],
        Workload::Bulk => &[TransportKind::LeL2capCoc, TransportKind::ClassicRfcomm, TransportKind::Gatt],
        Workload::Media => &[TransportKind::LeIsochronous, TransportKind::LeL2capCoc, TransportKind::Gatt, TransportKind::ClassicRfcomm],
        Workload::Balanced | Workload::RangeReliable => &[TransportKind::LeL2capCoc, TransportKind::Gatt, TransportKind::ClassicRfcomm],
    };
    let transport = preferences.iter().copied().find(|t| common_transport(local, peer, *t)).ok_or(NegotiationError::NoCommonTransport)?;

    let features = local.supported_features.intersection(peer.supported_features)
        .intersection(local.available_features).intersection(peer.available_features);
    let preferred_phy;
    let phy_preferences: &[Phy] = match workload {
        Workload::RangeReliable => &[Phy::LeCoded, Phy::Le1M, Phy::Le2M],
        Workload::Bulk => &[Phy::LeHdt, Phy::Le2M, Phy::Le1M, Phy::LeCoded],
        _ => &[Phy::Le2M, Phy::Le1M, Phy::LeCoded],
    };
    if transport != TransportKind::ClassicRfcomm {
        preferred_phy = phy_preferences.iter().copied().find(|p| {
            let bit = 1u32 << (*p as u8);
            let supported = local.phy_mask & peer.phy_mask & bit != 0;
            let available = local.available_phy_mask & peer.available_phy_mask & bit != 0;
            let hdt_ready = *p != Phy::LeHdt || (features.contains(FeatureBits::HDT));
            supported && available && hdt_ready
        });
    } else {
        preferred_phy = Some(Phy::ClassicEdr);
    }

    let common_connection_interval_range_us = match (
        local.min_connection_interval_us, local.max_connection_interval_us,
        peer.min_connection_interval_us, peer.max_connection_interval_us,
    ) {
        (Some(amin), Some(amax), Some(bmin), Some(bmax)) => {
            let min = amin.max(bmin); let max = amax.min(bmax);
            if min <= max { Some((min, max)) } else { None }
        }
        _ => None,
    };

    // ATT starts at the Core default MTU of 23 when no exchange has been reported.
    // If both endpoint reports exist, use the smaller observed value conservatively.
    let max_att_mtu = match (local.att_mtu, peer.att_mtu) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (Some(a), None) => Some(a.min(23)),
        (None, Some(b)) => Some(b.min(23)),
        (None, None) => Some(23),
    };
    let max_coc_mtu = min_known(local.coc_mtu, peer.coc_mtu);
    let att_value_payload = max_att_mtu.map(|m| m.saturating_sub(3));
    // GATT can operate even at the legacy 23-byte ATT MTU: the platform adapter fragments
    // the logical BTF frame into ATT characteristic values. Keep this limit independent of
    // the negotiated ATT value size.
    const MAX_GATT_LOGICAL_FRAME: u16 = 16 * 1024;
    let wire_frame_limit = match transport {
        TransportKind::Gatt => {
            if att_value_payload.unwrap_or(0) <= 8 { return Err(NegotiationError::NoUsablePayload); }
            Some(MAX_GATT_LOGICAL_FRAME)
        }
        // Android exposes CoC as a byte stream. Use the reported mutual SDU MTU
        // when available; otherwise cap each logical BTF frame at 16 KiB and let the
        // platform socket perform its own SDU segmentation.
        TransportKind::LeL2capCoc => Some(
            min_with_fallback(local.coc_mtu, peer.coc_mtu, 16 * 1024).min(16 * 1024),
        ),
        // RFCOMM is a byte stream, not a fixed-size radio packet. Bound each BTF frame
        // to a portable 16 KiB chunk unless both adapters report a smaller cap.
        TransportKind::ClassicRfcomm => Some(min_with_fallback(local.classic_max_frame, peer.classic_max_frame, 16 * 1024).min(16 * 1024)),
        TransportKind::LeIsochronous => min_known(local.iso_max_sdu, peer.iso_max_sdu),
    }.ok_or(NegotiationError::NoUsablePayload)?;
    if wire_frame_limit as usize <= crate::protocol::HEADER_LEN { return Err(NegotiationError::NoUsablePayload); }

    Ok(NegotiatedConfig {
        transport,
        preferred_phy,
        features,
        active_features: local.active_features.intersection(peer.active_features).intersection(features),
        active_transport: if local.active_transport == Some(transport) && peer.active_transport == Some(transport) { Some(transport) } else { None },
        local_active_tx_phy: local.active_tx_phy,
        local_active_rx_phy: local.active_rx_phy,
        peer_active_tx_phy: peer.active_tx_phy,
        peer_active_rx_phy: peer.active_rx_phy,
        codec_mask: (local.codec_mask & peer.codec_mask & local.available_codec_mask & peer.available_codec_mask) | 1,
        common_connection_interval_range_us,
        max_wire_frame_len: wire_frame_limit,
        max_att_value_payload: att_value_payload,
        max_att_mtu,
        max_coc_mtu,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn endpoint() -> CapabilityReport {
        CapabilityReport {
            transport_mask: (1 << TransportKind::Gatt as u8) | (1 << TransportKind::LeL2capCoc as u8),
            available_transport_mask: (1 << TransportKind::Gatt as u8) | (1 << TransportKind::LeL2capCoc as u8),
            available_codec_mask: 0b1111,
            phy_mask: (1 << Phy::Le1M as u8) | (1 << Phy::Le2M as u8),
            available_phy_mask: (1 << Phy::Le1M as u8) | (1 << Phy::Le2M as u8),
            att_mtu: Some(247), coc_mtu: Some(4096), coc_mps: Some(247), codec_mask: 0b1111,
            ..CapabilityReport::default()
        }
    }
    #[test]
    fn bluetooth_7_capability_flags_intersect_only_when_both_peers_report_them() {
        let mut local = endpoint();
        let mut peer = endpoint();
        let features = FeatureBits::HDT
            | FeatureBits::HDT_PACKET_FORMAT_0
            | FeatureBits::HDT_PACKET_FORMAT_1
            | FeatureBits::EKS
            | FeatureBits::TAK
            | FeatureBits::CIS_PARAMETER_UPDATE;
        local.supported_features.0 = features;
        peer.supported_features.0 = features;
        local.available_features.0 = features;
        peer.available_features.0 = features;

        let both = negotiate(&local, &peer, Workload::Bulk).unwrap();
        assert_eq!(both.features.0, features);

        peer.available_features.0 &= !FeatureBits::TAK;
        let reduced = negotiate(&local, &peer, Workload::Bulk).unwrap();
        assert_eq!(reduced.features.0, features & !FeatureBits::TAK);
    }

    #[test]
    fn bulk_prefers_coc_and_uses_intersection() {
        let a = endpoint(); let b = endpoint();
        let n = negotiate(&a, &b, Workload::Bulk).unwrap();
        assert_eq!(n.transport, TransportKind::LeL2capCoc);
        assert_eq!(n.max_wire_frame_len, 4096);
        assert_eq!(n.preferred_phy, Some(Phy::Le2M));
    }
    #[test]
    fn legacy_att_mtu_23_uses_logical_frame_and_att_chunking() {
        let mut a = endpoint(); let mut b = endpoint();
        a.transport_mask = 1 << TransportKind::Gatt as u8;
        b.transport_mask = 1 << TransportKind::Gatt as u8;
        a.available_transport_mask = 1 << TransportKind::Gatt as u8;
        b.available_transport_mask = 1 << TransportKind::Gatt as u8;
        a.att_mtu = Some(23); b.att_mtu = Some(23);
        let n = negotiate(&a, &b, Workload::Interactive).unwrap();
        assert_eq!(n.max_att_value_payload, Some(20));
        assert!(n.max_wire_frame_len as usize > crate::protocol::HEADER_LEN);
    }
    #[test]
    fn gatt_without_mtu_exchange_uses_core_default_att_mtu() {
        let mut a = endpoint(); let mut b = endpoint();
        a.transport_mask = 1 << TransportKind::Gatt as u8;
        b.transport_mask = 1 << TransportKind::Gatt as u8;
        a.available_transport_mask = 1 << TransportKind::Gatt as u8;
        b.available_transport_mask = 1 << TransportKind::Gatt as u8;
        a.att_mtu = None; b.att_mtu = None;
        let n = negotiate(&a, &b, Workload::Interactive).unwrap();
        assert_eq!(n.max_att_mtu, Some(23));
        assert_eq!(n.max_att_value_payload, Some(20));
    }

    #[test]
    fn l2cap_coc_without_reported_mtu_uses_bounded_stream_frame_limit() {
        let mut a = CapabilityReport::default();
        let mut b = CapabilityReport::default();
        let coc = 1 << TransportKind::LeL2capCoc as u8;
        a.transport_mask = coc;
        b.transport_mask = coc;
        a.available_transport_mask = coc;
        b.available_transport_mask = coc;
        let n = negotiate(&a, &b, Workload::Bulk).unwrap();
        assert_eq!(n.transport, TransportKind::LeL2capCoc);
        assert_eq!(n.max_wire_frame_len, 16 * 1024);
        assert_eq!(n.max_coc_mtu, None);
    }

    #[test]
    fn classic_rfcomm_does_not_require_a_fictitious_radio_packet_size() {
        let mut a = CapabilityReport::default(); let mut b = CapabilityReport::default();
        a.transport_mask = 1 << TransportKind::ClassicRfcomm as u8;
        b.transport_mask = 1 << TransportKind::ClassicRfcomm as u8;
        a.available_transport_mask = a.transport_mask;
        b.available_transport_mask = b.transport_mask;
        let n = negotiate(&a, &b, Workload::Bulk).unwrap();
        assert_eq!(n.transport, TransportKind::ClassicRfcomm);
        assert_eq!(n.max_wire_frame_len, 16 * 1024);
    }

    #[test]
    fn supported_but_unavailable_transport_is_not_selected() {
        let mut a = endpoint(); let mut b = endpoint();
        a.available_transport_mask = 0;
        b.available_transport_mask = 0;
        assert_eq!(negotiate(&a, &b, Workload::Bulk), Err(NegotiationError::NoCommonTransport));
    }
    #[test]
    fn reports_active_transport_only_after_both_endpoints_confirm_it() {
        let mut a = endpoint(); let mut b = endpoint();
        a.active_transport = Some(TransportKind::LeL2capCoc);
        b.active_transport = Some(TransportKind::LeL2capCoc);
        let n = negotiate(&a, &b, Workload::Bulk).unwrap();
        assert_eq!(n.active_transport, Some(TransportKind::LeL2capCoc));
        b.active_transport = None;
        let n = negotiate(&a, &b, Workload::Bulk).unwrap();
        assert_eq!(n.active_transport, None);
    }
    #[test]
    fn classic_rfcomm_respects_a_single_reported_adapter_frame_limit() {
        let mut a = CapabilityReport::default(); let mut b = CapabilityReport::default();
        a.transport_mask = 1 << TransportKind::ClassicRfcomm as u8;
        b.transport_mask = 1 << TransportKind::ClassicRfcomm as u8;
        a.available_transport_mask = a.transport_mask;
        b.available_transport_mask = b.transport_mask;
        a.classic_max_frame = Some(2048);
        let n = negotiate(&a, &b, Workload::Bulk).unwrap();
        assert_eq!(n.max_wire_frame_len, 2048);
    }

    #[test]
    fn selects_hdt_only_when_both_endpoints_expose_it() {
        let mut a = endpoint(); let mut b = endpoint();
        let hdt_bit = 1 << Phy::LeHdt as u8;
        a.phy_mask |= hdt_bit; b.phy_mask |= hdt_bit;
        a.available_phy_mask |= hdt_bit; b.available_phy_mask |= hdt_bit;
        a.supported_features.0 |= FeatureBits::HDT;
        b.supported_features.0 |= FeatureBits::HDT;
        a.available_features.0 |= FeatureBits::HDT;
        b.available_features.0 |= FeatureBits::HDT;
        let n = negotiate(&a, &b, Workload::Bulk).unwrap();
        assert_eq!(n.preferred_phy, Some(Phy::LeHdt));
        b.available_features.0 &= !FeatureBits::HDT;
        let fallback = negotiate(&a, &b, Workload::Bulk).unwrap();
        assert_ne!(fallback.preferred_phy, Some(Phy::LeHdt));
    }
    #[test]
    fn never_infers_hdt_from_version_label() {
        let mut a = endpoint(); let mut b = endpoint();
        a.bluetooth_version_label = Some("7.0".into()); b.bluetooth_version_label = Some("7.0".into());
        let n = negotiate(&a, &b, Workload::Bulk).unwrap();
        assert_ne!(n.preferred_phy, Some(Phy::LeHdt));
    }
}
