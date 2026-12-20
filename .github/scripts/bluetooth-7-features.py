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
    fn bluetooth_7_capability_flags_round_trip_in_peer_advertisement() {
        let mut report = endpoint();
        let expected = FeatureBits::HDT
            | FeatureBits::HDT_PACKET_FORMAT_0
            | FeatureBits::HDT_PACKET_FORMAT_1
            | FeatureBits::EKS
            | FeatureBits::TAK
            | FeatureBits::CIS_PARAMETER_UPDATE;
        report.supported_features = FeatureBits(expected);
        report.available_features = FeatureBits(expected);
        let encoded = CapabilityAdvertisement::from_report(&report).to_wire();
        let decoded = CapabilityAdvertisement::from_wire(&encoded).unwrap();
        assert_eq!(decoded.supported_features.0, expected);
        assert_eq!(decoded.available_features.0, expected);
    }

"""
p = Path("src/capability.rs")
s = p.read_text(encoding="utf-8")
if "bluetooth_7_capability_flags_round_trip_in_peer_advertisement" not in s:
    if test_anchor not in s:
        raise SystemExit("BT7 patch: Rust capability test insertion point missing")
    p.write_text(s.replace(test_anchor, test + test_anchor, 1), encoding="utf-8")

# Snapshot the HDT PHY mask together with the API 37 support status. The mask is
# a controller-defined Android constant; no mask is fabricated on older APIs.
replace_once(
    "platforms/android/android-adapter/src/main/java/dev/btfusion/android/AndroidCapabilityProbe.kt",
    "    val hdtSupportStatus: HdtSupportStatus,",
    "    val hdtSupportStatus: HdtSupportStatus,\n    val hdtPhyMask: Int?,",
)
replace_once(
    "platforms/android/android-adapter/src/main/java/dev/btfusion/android/AndroidCapabilityProbe.kt",
    """        val hdt = when (hdtStatus) {
            HdtSupportStatus.SUPPORTED -> true
            HdtSupportStatus.NOT_SUPPORTED, HdtSupportStatus.BLUETOOTH_DISABLED -> false
            else -> null
        }""",
    """        val hdt = when (hdtStatus) {
            HdtSupportStatus.SUPPORTED -> true
            HdtSupportStatus.NOT_SUPPORTED, HdtSupportStatus.BLUETOOTH_DISABLED -> false
            else -> null
        }
        val hdtMask = if (hdtStatus == HdtSupportStatus.SUPPORTED) hdtPhyMaskOrNull() else null""",
)
replace_once(
    "platforms/android/android-adapter/src/main/java/dev/btfusion/android/AndroidCapabilityProbe.kt",
    "            hdtSupportStatus = hdtStatus,",
    "            hdtSupportStatus = hdtStatus,\n            hdtPhyMask = hdtMask,",
)

# Consume one snapshot consistently at both GATT client and peripheral call sites.
client = Path("platforms/android/android-adapter/src/main/java/dev/btfusion/android/AndroidGattClient.kt")
s = client.read_text(encoding="utf-8")
s = s.replace(
    "(AndroidCapabilityProbe.hdtPhyMaskOrNull() ?: return false)",
    "(local.hdtPhyMask ?: return false)",
)
s = s.replace(
    """                        val hdtSupported = AndroidCapabilityProbe.inspect(appContext, adapter).leHdtSupported == true
                        val hdtMask = if (hdtSupported) AndroidCapabilityProbe.hdtPhyMaskOrNull() else null""",
    """                        val snapshot = AndroidCapabilityProbe.inspect(appContext, adapter)
                        val hdtMask = snapshot.hdtPhyMask""",
)
client.write_text(s, encoding="utf-8")

peripheral = Path("platforms/android/android-adapter/src/main/java/dev/btfusion/android/AndroidGattPeripheral.kt")
s = peripheral.read_text(encoding="utf-8")
s = s.replace(
    "(AndroidCapabilityProbe.hdtPhyMaskOrNull() ?: return false)",
    "(snapshot.hdtPhyMask ?: return false)",
)
s = s.replace(
    "snapshot.leHdtSupported == true && AndroidCapabilityProbe.hdtPhyMaskOrNull() != null",
    "snapshot.leHdtSupported == true && snapshot.hdtPhyMask != null",
)
peripheral.write_text(s, encoding="utf-8")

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
