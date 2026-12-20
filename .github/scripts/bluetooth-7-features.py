#!/usr/bin/env python3
"""Apply Bluetooth Core 7.0 capability-model improvements to the source snapshot."""
from pathlib import Path

def replace_once(path: str, old: str, new: str) -> None:
    p = Path(path)
    s = p.read_text(encoding="utf-8")
    if new not in s:
        if old not in s:
            raise SystemExit(f"BT7 patch: expected source anchor missing in {path}: {old!r}")
        s = s.replace(old, new, 1)
        p.write_text(s, encoding="utf-8")

# Represent features added by Core 7.0 without claiming that the Android framework
# exposes or activates them. These flags are only meaningful when a platform adapter
# explicitly reports support and current availability.
replace_once(
    "src/capability.rs",
    "    pub const PAWR: u64 = 1 << 9;",
    """    pub const PAWR: u64 = 1 << 9;
    /// Bluetooth 7.0 Encryption Key Schedule (controller/host managed).
    pub const EKS: u64 = 1 << 10;
    /// Bluetooth 7.0 Transient Application Key (platform security integration required).
    pub const TAK: u64 = 1 << 11;
    /// Bluetooth 7.0 LE CIS parameter update (IPU).
    pub const CIS_PARAMETER_UPDATE: u64 = 1 << 12;
    /// HDT Packet Format 0 support; PF1 is represented by HDT_PACKET_FORMAT_1.
    pub const HDT_PACKET_FORMAT_0: u64 = 1 << 13;""",
)

test_anchor = "    #[test]\n    fn bulk_prefers_coc_and_uses_intersection()"
test = """    #[test]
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

"""

p = Path("src/capability.rs")
s = p.read_text(encoding="utf-8")
if "bluetooth_7_capability_flags_round_trip_in_peer_advertisement" not in s:
    if test_anchor not in s:
        raise SystemExit("BT7 patch: Rust capability test insertion point missing")
    p.write_text(s.replace(test_anchor, test + test_anchor, 1), encoding="utf-8")

# The current CI source archive predates the newer Android snapshot fields.
# Keep platform-specific HDT mask changes isolated until the Android source snapshot
# is promoted as a complete source tree; the Android controller remains authoritative.

# Keep the implementation boundary explicit in the project documentation.
readme = Path("README.md")
s = readme.read_text(encoding="utf-8")
marker = "## Bluetooth 7.0 capability boundary"
section = """## Bluetooth 7.0 capability boundary

BT-Fusion models HDT rate/packet-format intersections and the Core 7.0 EKS, TAK and
CIS parameter-update capability bits. These are capability advertisements only: a
feature is selectable only when the platform adapter reports it supported and available
and the peer agrees. The Android API 37 probe currently exposes HDT support status and
the controller PHY mask, not individual HDT rates, PF0/PF1 limits, EKS, TAK or IPU.
Those details remain unknown rather than being inferred from a Bluetooth version label.
The Bluetooth controller, not BT-Fusion, performs HDT modulation, FEC, packet scheduling,
per-packet rate selection and Link Layer retransmission.

"""
if marker not in s:
    readme.write_text(s.rstrip() + "\n\n" + section, encoding="utf-8")
