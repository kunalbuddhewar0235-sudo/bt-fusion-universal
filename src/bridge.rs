//! Connection-scoped bridge between Android's GATT callbacks and the Rust engine.
//!
//! Android remains responsible for controller operations. This module only exchanges
//! capability metadata, negotiates the common profile, and moves complete BTF2 frames
//! between the platform adapter and the portable Rust sender/receiver.

use crate::capability::{CapabilityReport, FeatureBits, Phy, TransportKind, Workload};
use crate::capability_exchange::{CapabilityExchange, CAPABILITY_MAGIC};
use crate::protocol::{CodecId, Frame, Lane};
use crate::{BtFusionEngine, BtFusionReceiver};
use std::collections::VecDeque;
use std::fmt;
use std::time::Duration;

const MAX_OUTGOING_FRAMES: usize = 512;
const MAX_INCOMING_MESSAGES: usize = 128;
const MAX_INCOMING_BYTES: usize = 4 * 1024 * 1024;
const MAX_POLL_BATCH: usize = 1024;
const MAX_MESSAGE_TTL_MS: u64 = 24 * 60 * 60 * 1000;

/// Runtime facts collected by the Android adapter for one connected GATT session.
/// A missing/false capability is never inferred from a Bluetooth version label.
#[derive(Clone, Debug)]
pub struct AndroidGattBridgeConfig {
    pub ble_supported: bool,
    pub bluetooth_enabled: bool,
    pub le2m_supported: bool,
    pub le_coded_supported: bool,
    pub le_hdt_supported: bool,
    pub hdt_phy_mask_available: bool,
    pub data_length_extension_supported: bool,
    pub extended_advertising_supported: bool,
    pub eatt_supported: bool,
    pub le_isochronous_supported: bool,
    pub shorter_connection_interval_supported: bool,
    pub att_mtu: Option<u16>,
    /// Normalized Rust PHY enum values derived from Android's active-PHY callback.
    pub active_tx_phy: Option<Phy>,
    pub active_rx_phy: Option<Phy>,
}

impl AndroidGattBridgeConfig {
    fn capability_report(&self) -> CapabilityReport {
        let mut features = 0u64;
        if self.data_length_extension_supported {
            features |= FeatureBits::DATA_LENGTH_EXTENSION;
        }
        if self.extended_advertising_supported {
            features |= FeatureBits::EXTENDED_ADVERTISING;
        }
        if self.eatt_supported {
            features |= FeatureBits::EATT;
        }
        if self.le_isochronous_supported {
            features |= FeatureBits::CIS;
        }
        if self.shorter_connection_interval_supported {
            features |= FeatureBits::SHORTER_CONNECTION_INTERVAL;
        }

        // Android API 37 support alone is insufficient if the matching PHY mask is not
        // exposed by this runtime. Do not infer PF0/PF1, EKS, TAK, or IPU support.
        let hdt_available_to_request =
            self.le_hdt_supported && self.hdt_phy_mask_available;
        if hdt_available_to_request {
            features |= FeatureBits::HDT;
        }

        let mut phy_mask = 0u32;
        let mut transport_mask = 0u32;
        if self.ble_supported {
            phy_mask |= 1 << (Phy::Le1M as u8);
            transport_mask |= 1 << (TransportKind::Gatt as u8);
            if self.le2m_supported {
                phy_mask |= 1 << (Phy::Le2M as u8);
            }
            if self.le_coded_supported {
                phy_mask |= 1 << (Phy::LeCoded as u8);
            }
            if hdt_available_to_request {
                phy_mask |= 1 << (Phy::LeHdt as u8);
            }
        }

        let link_available = self.ble_supported && self.bluetooth_enabled;
        // RAW and the implemented independent LZ4 block codec are advertised. Zstd is not.
        let codec_mask = (1 << CodecId::Raw as u8) | (1 << CodecId::Lz4Block as u8);

        CapabilityReport {
            supported_features: FeatureBits(features),
            available_features: FeatureBits(if link_available { features } else { 0 }),
            // The public Android APIs queried here do not report these as active link features.
            active_features: FeatureBits::default(),
            active_transport: link_available.then_some(TransportKind::Gatt),
            active_tx_phy: self.active_tx_phy,
            active_rx_phy: self.active_rx_phy,
            phy_mask,
            available_phy_mask: if link_available { phy_mask } else { 0 },
            transport_mask,
            available_transport_mask: if link_available { transport_mask } else { 0 },
            codec_mask,
            available_codec_mask: if link_available { codec_mask } else { 1 },
            att_mtu: self.att_mtu,
            ..CapabilityReport::default()
        }
    }
}

/// Local transport facts for a connected Android BluetoothSocket session.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AndroidSocketBridgeConfig {
    /// Use only LE L2CAP CoC or Classic RFCOMM for a socket session.
    pub transport: TransportKind,
}

impl AndroidSocketBridgeConfig {
    fn capability_report(self) -> CapabilityReport {
        let transport_bit = 1u32 << (self.transport as u8);
        let codec_mask = (1 << CodecId::Raw as u8) | (1 << CodecId::Lz4Block as u8);
        CapabilityReport {
            active_transport: Some(self.transport),
            // Only the socket bearer is active/available in this isolated session.
            transport_mask: transport_bit,
            available_transport_mask: transport_bit,
            codec_mask,
            available_codec_mask: codec_mask,
            ..CapabilityReport::default()
        }
    }
}

/// A decoded application message delivered by the Rust receiver.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BridgeMessage {
    pub lane: Lane,
    pub sequence: u32,
    pub payload: Vec<u8>,
}

/// Errors crossing the Kotlin/JNI boundary. The strings are diagnostic only.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BridgeError(pub String);

impl fmt::Display for BridgeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for BridgeError {}

/// Owns the Rust capability exchange, sender and receiver for one GATT connection.
pub struct RustBridgeSession {
    stream_id: u32,
    exchange: CapabilityExchange,
    negotiated: Option<crate::capability::NegotiatedConfig>,
    sender: BtFusionEngine,
    receiver: BtFusionReceiver,
    pending_outgoing: VecDeque<Vec<u8>>,
    next_hello_sequence: u32,
    incoming: VecDeque<BridgeMessage>,
    incoming_bytes: usize,
}

impl RustBridgeSession {
    pub fn new(
        config: AndroidGattBridgeConfig,
        workload: Workload,
        stream_id: u32,
    ) -> Result<Self, BridgeError> {
        Self::from_capability_report(config.capability_report(), workload, stream_id)
    }

    /// Construct the same Rust sender/receiver for an isolated L2CAP CoC or RFCOMM stream.
    pub fn new_for_socket(
        config: AndroidSocketBridgeConfig,
        workload: Workload,
        stream_id: u32,
    ) -> Result<Self, BridgeError> {
        if !matches!(config.transport, TransportKind::LeL2capCoc | TransportKind::ClassicRfcomm) {
            return Err(BridgeError("socket bridge requires LE L2CAP CoC or Classic RFCOMM".into()));
        }
        Self::from_capability_report(config.capability_report(), workload, stream_id)
    }

    fn from_capability_report(
        local: CapabilityReport,
        workload: Workload,
        stream_id: u32,
    ) -> Result<Self, BridgeError> {
        let exchange = CapabilityExchange::new(local, workload, stream_id);
        let hello = exchange
            .local_advertisement_wire(0)
            .map_err(|error| BridgeError(format!("could not encode local capability hello: {error}")))?;

        let mut pending_outgoing = VecDeque::new();
        pending_outgoing.push_back(hello);

        Ok(Self {
            stream_id,
            exchange,
            negotiated: None,
            sender: BtFusionEngine::new(stream_id, Default::default()),
            receiver: BtFusionReceiver::default(),
            pending_outgoing,
            next_hello_sequence: 1,
            incoming: VecDeque::new(),
            incoming_bytes: 0,
        })
    }

    pub fn is_negotiated(&self) -> bool {
        self.negotiated.is_some()
    }

    pub fn negotiated_feature_mask(&self) -> u64 {
        self.negotiated.as_ref().map_or(0, |config| config.features.0)
    }

    pub fn local_capabilities(&self) -> &CapabilityReport {
        self.exchange.local_report()
    }

    /// Refresh controller/link facts after Android reports a new MTU or active PHY.
    /// A fresh local advertisement is appended after already-framed outgoing data so
    /// the peer observes the same wire order as this session's transport queue.
    pub fn update_runtime_config(
        &mut self,
        config: AndroidGattBridgeConfig,
    ) -> Result<(), BridgeError> {
        if self.pending_outgoing.len() >= MAX_OUTGOING_FRAMES {
            return Err(BridgeError("outgoing frame queue is full; retry the capability refresh".into()));
        }
        self.exchange
            .update_local_report(config.capability_report())
            .map_err(|error| BridgeError(format!("could not refresh local capability report: {error}")))?;
        self.negotiated = self.exchange.negotiated().cloned();
        let hello = self.exchange
            .local_advertisement_wire(self.next_hello_sequence)
            .map_err(|error| BridgeError(format!("could not encode refreshed capability hello: {error}")))?;
        self.next_hello_sequence = self.next_hello_sequence.wrapping_add(1);
        self.pending_outgoing.push_back(hello);
        Ok(())
    }

    /// Queue one application payload. RAW and LZ4 are negotiated conservatively.
    pub fn enqueue_message(
        &mut self,
        lane: u8,
        payload: Vec<u8>,
        ttl_millis: u64,
    ) -> Result<u32, BridgeError> {
        if self.negotiated.is_none() {
            return Err(BridgeError("peer capability exchange is not complete".into()));
        }
        let lane = Lane::try_from(lane)
            .map_err(|error| BridgeError(format!("invalid message lane: {error}")))?;
        if ttl_millis > MAX_MESSAGE_TTL_MS {
            return Err(BridgeError("message TTL exceeds the 24-hour bridge limit".into()));
        }
        let ttl = (ttl_millis != 0).then(|| Duration::from_millis(ttl_millis));
        self.sender
            .enqueue(lane, payload, ttl)
            .map_err(|error| BridgeError(format!("Rust sender rejected the message: {error:?}")))
    }

    /// Accept a complete BTF2 frame from the Android GATT adapter.
    pub fn push_incoming_frame(&mut self, wire: &[u8]) -> Result<(), BridgeError> {
        let frame = Frame::from_wire(wire)
            .map_err(|error| BridgeError(format!("invalid incoming BTF2 frame: {error}")))?;
        if frame.stream_id != self.stream_id {
            return Err(BridgeError(
                "incoming frame belongs to a different connection stream".into(),
            ));
        }

        // BFC1 is reserved for a single Control/Raw frame on this connection.
        if frame.stream_id == self.stream_id
            && frame.lane == Lane::Control
            && frame.codec == CodecId::Raw
            && frame.fragment_count == 1
            && frame.payload.starts_with(&CAPABILITY_MAGIC)
        {
            self.exchange
                .accept_peer_frame(wire)
                .map_err(|error| BridgeError(format!("peer capability exchange failed: {error}")))?;
            self.negotiated = self.exchange.negotiated().cloned();
            return Ok(());
        }

        if self.negotiated.is_none() {
            return Err(BridgeError(
                "application data arrived before mutual capability negotiation".into(),
            ));
        }

        if let Some(message) = self
            .receiver
            .push_wire_frame(wire)
            .map_err(|error| BridgeError(format!("Rust receiver rejected the frame: {error}")))?
        {
            let next_bytes = self
                .incoming_bytes
                .checked_add(message.payload.len())
                .ok_or_else(|| BridgeError("incoming message byte count overflow".into()))?;
            if self.incoming.len() >= MAX_INCOMING_MESSAGES || next_bytes > MAX_INCOMING_BYTES {
                return Err(BridgeError(
                    "incoming message queue is full; poll messages before receiving more".into(),
                ));
            }
            self.incoming_bytes = next_bytes;
            self.incoming.push_back(BridgeMessage {
                lane: message.lane,
                sequence: message.sequence,
                payload: message.payload,
            });
        }
        Ok(())
    }

    /// Return queued capability/data frames in order. The initial BFC1 hello is sent first.
    pub fn poll_outgoing_frames(&mut self, max_frames: usize) -> Result<Vec<Vec<u8>>, BridgeError> {
        if !(1..=MAX_POLL_BATCH).contains(&max_frames) {
            return Err(BridgeError("max_frames must be between 1 and 1024".into()));
        }

        let mut result = Vec::with_capacity(max_frames);
        while result.len() < max_frames {
            if let Some(frame) = self.pending_outgoing.pop_front() {
                result.push(frame);
                continue;
            }

            let Some(negotiated) = self.negotiated.as_ref() else {
                break;
            };
            let frames = self
                .sender
                .next_wire_frames(negotiated)
                .map_err(|error| BridgeError(format!("Rust sender could not frame data: {error:?}")))?;
            if frames.is_empty() {
                break;
            }
            if frames.len() > MAX_OUTGOING_FRAMES {
                return Err(BridgeError("outgoing frame batch exceeds the bridge bound".into()));
            }
            self.pending_outgoing.extend(frames);
        }
        Ok(result)
    }

    /// Drain decoded application messages. Each item retains its lane and sequence number.
    pub fn poll_incoming_messages(
        &mut self,
        max_messages: usize,
    ) -> Result<Vec<BridgeMessage>, BridgeError> {
        if !(1..=MAX_POLL_BATCH).contains(&max_messages) {
            return Err(BridgeError("max_messages must be between 1 and 1024".into()));
        }

        let mut result = Vec::with_capacity(max_messages.min(self.incoming.len()));
        for _ in 0..max_messages {
            let Some(message) = self.incoming.pop_front() else {
                break;
            };
            self.incoming_bytes = self.incoming_bytes.saturating_sub(message.payload.len());
            result.push(message);
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capability::FeatureBits;

    fn android_config(hdt: bool) -> AndroidGattBridgeConfig {
        AndroidGattBridgeConfig {
            ble_supported: true,
            bluetooth_enabled: true,
            le2m_supported: true,
            le_coded_supported: true,
            le_hdt_supported: hdt,
            hdt_phy_mask_available: hdt,
            data_length_extension_supported: true,
            extended_advertising_supported: true,
            eatt_supported: false,
            le_isochronous_supported: false,
            shorter_connection_interval_supported: false,
            att_mtu: Some(247),
            active_tx_phy: Some(Phy::Le2M),
            active_rx_phy: Some(Phy::Le2M),
        }
    }

    fn exchange(left: &mut RustBridgeSession, right: &mut RustBridgeSession) {
        let left_hello = left.poll_outgoing_frames(8).unwrap();
        let right_hello = right.poll_outgoing_frames(8).unwrap();
        assert_eq!(left_hello.len(), 1);
        assert_eq!(right_hello.len(), 1);
        left.push_incoming_frame(&right_hello[0]).unwrap();
        right.push_incoming_frame(&left_hello[0]).unwrap();
    }

    #[test]
    fn both_endpoints_exchange_hello_and_transfer_a_message() {
        let mut left = RustBridgeSession::new(android_config(true), Workload::Bulk, 0x1234).unwrap();
        let mut right = RustBridgeSession::new(android_config(true), Workload::Bulk, 0x1234).unwrap();

        exchange(&mut left, &mut right);
        assert!(left.is_negotiated());
        assert!(right.is_negotiated());
        assert_ne!(left.negotiated_feature_mask() & FeatureBits::HDT, 0);

        let sequence = left.enqueue_message(Lane::Bulk as u8, b"native bridge works".to_vec(), 0).unwrap();
        let outgoing = left.poll_outgoing_frames(16).unwrap();
        assert!(!outgoing.is_empty());
        for frame in outgoing {
            right.push_incoming_frame(&frame).unwrap();
        }

        let received = right.poll_incoming_messages(16).unwrap();
        assert_eq!(received.len(), 1);
        assert_eq!(received[0].lane, Lane::Bulk);
        assert_eq!(received[0].sequence, sequence);
        assert_eq!(received[0].payload, b"native bridge works");
    }

    #[test]
    fn hdt_requires_both_runtime_reports_and_mask_visibility() {
        let mut local = RustBridgeSession::new(android_config(false), Workload::Bulk, 7).unwrap();
        let mut peer = RustBridgeSession::new(android_config(true), Workload::Bulk, 7).unwrap();
        exchange(&mut local, &mut peer);

        assert_eq!(local.negotiated_feature_mask() & FeatureBits::HDT, 0);
        assert_eq!(local.negotiated.as_ref().unwrap().preferred_phy, Some(Phy::Le2M));
    }

    #[test]
    fn android_adapter_does_not_infer_unexposed_bluetooth_7_features() {
        let session = RustBridgeSession::new(android_config(true), Workload::Bulk, 9).unwrap();
        let unsupported_or_unreported = FeatureBits::HDT_PACKET_FORMAT_0
            | FeatureBits::HDT_PACKET_FORMAT_1
            | FeatureBits::EKS
            | FeatureBits::TAK
            | FeatureBits::CIS_PARAMETER_UPDATE;
        assert_eq!(session.local_capabilities().supported_features.0 & unsupported_or_unreported, 0);
    }

    #[test]
    fn socket_bridge_advertises_only_its_active_bearer() {
        for transport in [TransportKind::LeL2capCoc, TransportKind::ClassicRfcomm] {
            let session = RustBridgeSession::new_for_socket(
                AndroidSocketBridgeConfig { transport },
                Workload::Bulk,
                900 + transport as u32,
            ).unwrap();
            let report = session.local_capabilities();
            assert_eq!(report.active_transport, Some(transport));
            assert_eq!(report.transport_mask, 1 << (transport as u8));
            assert_eq!(report.available_transport_mask, report.transport_mask);
            assert_eq!(report.available_phy_mask, 0);
            assert_eq!(report.supported_features.0, 0);
        }
        assert!(RustBridgeSession::new_for_socket(
            AndroidSocketBridgeConfig { transport: TransportKind::Gatt },
            Workload::Balanced,
            99,
        ).is_err());
    }

    #[test]
    fn socket_session_drains_large_payload_across_multiple_frame_batches() {
        let config = AndroidSocketBridgeConfig { transport: TransportKind::LeL2capCoc };
        let mut local = RustBridgeSession::new_for_socket(config, Workload::Bulk, 902).unwrap();
        let mut peer = RustBridgeSession::new_for_socket(config, Workload::Bulk, 902).unwrap();
        exchange(&mut local, &mut peer);

        // Deterministic xorshift bytes avoid LZ4 collapsing the test to a single frame.
        let mut state = 0x6d2b_79f5u32;
        let payload: Vec<u8> = (0..300 * 1024)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                (state >> 24) as u8
            })
            .collect();
        let sequence = local.enqueue_message(Lane::Bulk as u8, payload.clone(), 0).unwrap();
        let mut frame_count = 0usize;
        loop {
            let batch = local.poll_outgoing_frames(16).unwrap();
            if batch.is_empty() { break; }
            frame_count += batch.len();
            for frame in batch {
                peer.push_incoming_frame(&frame).unwrap();
            }
        }

        assert!(frame_count > 16, "the transfer must require multiple batches");
        let received = peer.poll_incoming_messages(8).unwrap();
        assert_eq!(received.len(), 1);
        assert_eq!(received[0].sequence, sequence);
        assert_eq!(received[0].payload, payload);
    }

    #[test]
    fn socket_sessions_negotiate_and_transfer_application_payloads() {
        let config = AndroidSocketBridgeConfig { transport: TransportKind::LeL2capCoc };
        let mut local = RustBridgeSession::new_for_socket(config, Workload::Bulk, 901).unwrap();
        let mut peer = RustBridgeSession::new_for_socket(config, Workload::Bulk, 901).unwrap();
        exchange(&mut local, &mut peer);
        assert!(local.is_negotiated() && peer.is_negotiated());
        assert_eq!(local.negotiated.as_ref().unwrap().transport, TransportKind::LeL2capCoc);
        let sequence = local.enqueue_message(Lane::Bulk as u8, b"socket stream".to_vec(), 0).unwrap();
        for frame in local.poll_outgoing_frames(8).unwrap() {
            peer.push_incoming_frame(&frame).unwrap();
        }
        let received = peer.poll_incoming_messages(8).unwrap();
        assert_eq!(received.len(), 1);
        assert_eq!(received[0].sequence, sequence);
        assert_eq!(received[0].payload, b"socket stream");
    }

    #[test]
    fn independent_peer_sessions_keep_negotiation_and_sequences_isolated() {
        let mut local_a = RustBridgeSession::new(android_config(false), Workload::Balanced, 100).unwrap();
        let mut peer_a = RustBridgeSession::new(android_config(false), Workload::Balanced, 100).unwrap();
        let mut local_b = RustBridgeSession::new(android_config(false), Workload::Balanced, 200).unwrap();
        let mut peer_b = RustBridgeSession::new(android_config(false), Workload::Balanced, 200).unwrap();

        exchange(&mut local_a, &mut peer_a);
        exchange(&mut local_b, &mut peer_b);
        assert!(local_a.is_negotiated() && peer_a.is_negotiated());
        assert!(local_b.is_negotiated() && peer_b.is_negotiated());

        let seq_a = local_a.enqueue_message(Lane::Bulk as u8, b"peer-a".to_vec(), 0).unwrap();
        let seq_b = local_b.enqueue_message(Lane::Bulk as u8, b"peer-b".to_vec(), 0).unwrap();
        assert_eq!(seq_a, 0);
        assert_eq!(seq_b, 0);

        let frames_a = local_a.poll_outgoing_frames(8).unwrap();
        let frames_b = local_b.poll_outgoing_frames(8).unwrap();
        for frame in frames_a { peer_a.push_incoming_frame(&frame).unwrap(); }
        for frame in frames_b { peer_b.push_incoming_frame(&frame).unwrap(); }

        assert_eq!(peer_a.poll_incoming_messages(8).unwrap()[0].payload, b"peer-a");
        assert_eq!(peer_b.poll_incoming_messages(8).unwrap()[0].payload, b"peer-b");
    }

    #[test]
    fn runtime_capability_refresh_re_advertises_live_mtu_and_phy() {
        let mut local = RustBridgeSession::new(android_config(false), Workload::Balanced, 12).unwrap();
        let mut peer = RustBridgeSession::new(android_config(false), Workload::Balanced, 12).unwrap();
        exchange(&mut local, &mut peer);

        let mut refreshed = android_config(false);
        refreshed.att_mtu = Some(64);
        refreshed.active_tx_phy = Some(Phy::LeCoded);
        refreshed.active_rx_phy = Some(Phy::LeCoded);
        local.update_runtime_config(refreshed).unwrap();

        assert_eq!(local.local_capabilities().att_mtu, Some(64));
        assert_eq!(local.local_capabilities().active_tx_phy, Some(Phy::LeCoded));
        let update = local.poll_outgoing_frames(8).unwrap();
        assert_eq!(update.len(), 1);
        peer.push_incoming_frame(&update[0]).unwrap();
        let peer_report = peer.exchange.peer_report().unwrap();
        assert_eq!(peer_report.att_mtu, Some(64));
        assert_eq!(peer_report.active_tx_phy, Some(Phy::LeCoded));
    }

    #[test]
    fn application_frames_from_other_streams_are_rejected_after_negotiation() {
        let mut session = RustBridgeSession::new(android_config(false), Workload::Balanced, 10).unwrap();
        let mut peer = RustBridgeSession::new(android_config(false), Workload::Balanced, 10).unwrap();
        exchange(&mut session, &mut peer);

        let foreign = Frame {
            flags: 0,
            lane: Lane::Bulk,
            codec: CodecId::Raw,
            stream_id: 11,
            sequence: 1,
            original_len: 1,
            fragment_index: 0,
            fragment_count: 1,
            payload: vec![42],
        }
        .to_wire()
        .unwrap();

        assert!(session.push_incoming_frame(&foreign).is_err());
        assert!(session.poll_incoming_messages(8).unwrap().is_empty());
    }

    #[test]
    fn application_payload_is_rejected_until_the_peer_hello_is_accepted() {
        let mut session = RustBridgeSession::new(android_config(false), Workload::Balanced, 10).unwrap();
        let data = Frame {
            flags: 0,
            lane: Lane::Bulk,
            codec: CodecId::Raw,
            stream_id: 10,
            sequence: 1,
            original_len: 1,
            fragment_index: 0,
            fragment_count: 1,
            payload: vec![42],
        }.to_wire().unwrap();
        assert!(session.push_incoming_frame(&data).is_err());
    }
}
