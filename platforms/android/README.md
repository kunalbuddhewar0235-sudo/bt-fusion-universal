# BT-Fusion Android adapter

This is the first Android platform adapter for the transport-independent Rust core. The core remains Rust; a small Kotlin/Android layer is used here because Android's Bluetooth transports are surfaced through framework classes and asynchronous callbacks.

## Implemented adapter surface

- BLE service discovery scan filtered to the BT-Fusion service UUID.
- GATT central/client: connect, service discovery, ATT MTU request, negotiated MTU tracking, notifications/indications subscription, ordered Write Requests, frame chunking and reassembly.
- GATT peripheral/server: register the matching service, advertise it, accept writes, reassemble frames and send notifications/indications to connected peers.
- Secure-by-default GATT characteristics: encrypted access is required unless the host explicitly opts out when constructing `AndroidGattPeripheral`.
- LE PHY preference requests for 2M and Coded PHY, plus an HDT request path gated on both positive local API 37 controller support and explicit peer agreement from Rust capability negotiation.
- Actual active TX/RX PHY values are reported only from Android's PHY callbacks. A requested PHY is not reported as active.
- Secure LE L2CAP CoC client and server. Server PSM is exposed to the caller and must be conveyed to the peer over a separate BT-Fusion control channel or another trusted pairing mechanism.
- Secure Classic RFCOMM client and server.
- BTF2 stream framing for CoC/RFCOMM and bounded GATT fragment reassembly.

## GATT service UUIDs

- Service: `f7b10000-7b3a-4d5e-9c2a-5e7c3b5a0001`
- RX characteristic (central writes): `f7b10001-7b3a-4d5e-9c2a-5e7c3b5a0001`
- TX characteristic (central subscribes): `f7b10002-7b3a-4d5e-9c2a-5e7c3b5a0001`
- CCCD: standard `0x2902`

Both BT-Fusion peers must implement this same service for the custom GATT transport. The default delivery mode is ATT indication (confirmed by the ATT peer); `LOW_LATENCY_NOTIFICATION` is an optional mode with lower protocol overhead but no ATT-level confirmation for each value. Both peers must select a matching mode.

The GATT envelope is exactly compatible with `src/transport.rs`: 8-byte header (`0xB7`, envelope version 1, little-endian transfer id, little-endian chunk index and count), followed by frame bytes. It uses the negotiated ATT characteristic value limit (`ATT MTU - 3`) and does not assume 244 bytes.

## Usage outline

The host application must request runtime permissions before calling the adapter:

- Android 12/API 31+: `BLUETOOTH_SCAN`, `BLUETOOTH_CONNECT`, and `BLUETOOTH_ADVERTISE` for the operations used.
- Android 11/API 30 and lower: legacy Bluetooth permissions plus fine location at runtime for BLE scanning.

`AndroidDeviceDiscovery` finds BT-Fusion peripherals. Connect with `AndroidGattClient`; expose your device with `AndroidGattPeripheral`. `AndroidL2capServer.listen()` returns a dynamic PSM. Exchange that PSM with the peer over GATT/control channel, then call `AndroidL2capServer.connect()` from the initiating device. RFCOMM uses the BT-Fusion service UUID and secure RFCOMM sockets.

Call blocking `connect()` methods for L2CAP CoC and RFCOMM from a worker thread, never from the Android main/UI thread. Socket `sendFrame()` may block and must also run on a worker thread. GATT `sendFrame()` enqueues asynchronously and applies a bounded queue. Bulk-lane frames automatically request Android's high-connection-priority mode for the active burst; the client requests balanced priority again when its write queue drains. Both calls are hints and the stack/controller may decline or constrain them.

All received values are complete BTF2 wire frames after adapter-level reassembly. Pass them into the Rust `BtFusionReceiver::push_wire_frame`; its CRC and protocol validation remain authoritative. Feed `BtFusionEngine::next_wire_frames` output to the selected adapter's `sendFrame` method.

### Bluetooth 7 capability handshake

For each connection, create a Rust `CapabilityExchange` with that connection's stream ID and a local `CapabilityReport`. Send `local_advertisement_wire(sequence)` in both directions as a BTF2 Control/Raw frame. Pass each received complete BTF2 frame to `accept_peer_frame`; GATT callers use `AndroidGattClient.Listener.onFrame` / `AndroidGattPeripheral.Listener.onFrame` after adapter reassembly. Both peers must send their own hello before either side has a negotiated profile.

Only set local HDT supported/available fields when `AndroidCapabilityProbe.inspect(...).leHdtSupported == true` and the reflectively discovered `PHY_LE_HDT_MASK` exists. Do not infer EKS, TAK, IPU or HDT packet-format support from the Bluetooth version or from HDT support alone; keep those fields unknown until a platform source reports them. After both peers negotiate, request HDT with `AndroidGattClient.requestPreferredPhy(AndroidGattClient.PhyPreference.LE_HDT, peerSupportsHdt = true)` or the corresponding `AndroidGattPeripheral` method only when the negotiated feature intersection includes HDT. Both GATT central and peripheral methods independently re-check local support and peer agreement. The callback-reported active PHY remains authoritative.

The BFC1 exchange negotiates metadata only. It does not authenticate the remote peer or carry EKS/TAK material; Bluetooth link encryption and any required reviewed end-to-end authentication remain separate. The Android adapter exposes transport callbacks but does not yet include the JNI implementation that automatically constructs and owns the Rust `CapabilityExchange`; the host application's Rust bridge must perform that connection-scoped exchange.

## Capability semantics and limits

`AndroidCapabilityProbe` reports the capabilities exposed by the running Android framework/controller. An unavailable reflective API is reported as `null` (unknown), not `false` or inferred from a Bluetooth version label. Android does not expose every controller feature to third-party apps. For example, connection interval and some controller/link-layer parameters may remain unknown.

`requestPreferredPhy` and Android's `setPreferredPhy` are preference requests. Only `onPhyRead` / `onPhyUpdate` callbacks provide active PHY values. The HDT request is attempted only when the runtime exposes positive local HDT support and the caller supplies peer agreement from the negotiated Rust feature intersection. The adapter does not bypass the Android Bluetooth stack, alter controller firmware, or implement HDT over unsupported radios.

The app-level code cannot directly control Data Length Extension negotiation, link-layer packet aggregation, retransmission policy, or the low-level HDT scheduler. These remain controller/host-stack responsibilities. The adapter requests/observes public settings and uses the resulting limits.

For GATT, the default mode uses acknowledged Write Requests in the client-to-server direction and indications in the server-to-client direction. `LOW_LATENCY_NOTIFICATION` is optional; reliable bulk transfer should include protocol-level acknowledgement/resume at the BT-Fusion layer before relying on notification mode. CoC/RFCOMM are byte streams and use the BTF2 length field for record framing.

CRC-32 is for accidental corruption detection only. Secure L2CAP CoC and RFCOMM APIs request authenticated/encrypted sockets. GATT defaults to encrypted characteristic/CCCD access (pairing may be required); the end-to-end application must still add reviewed authenticated session protection before treating the protocol as secure against malicious peers.

## Build configuration and outputs

- Compile SDK: Android 16 / API 36. API 37 HDT discovery is reflective, so the newer runtime method can be queried without compiling against API 37.
- Android Gradle Plugin: 9.5.3; Gradle: 9.8.1; JDK: 17. Kotlin uses the Android Gradle Plugin's built-in Kotlin support.
- Minimum Android API: 26 (Android 8.0).
- This module is an **Android library**, not an application. `assembleDebug` and `assembleRelease` produce AARs; they do not produce an installable APK.

From the repository root, with Android SDK platform 36, Build Tools 36.0.0, JDK 17 and Gradle 9.8.1 installed:

```sh
gradle --no-daemon -p platforms/android \
  :android-adapter:testDebugUnitTest \
  :android-adapter:lintDebug \
  :android-adapter:assembleDebug \
  :android-adapter:assembleRelease
```

The Android CI workflow runs these same tasks and uploads the debug/release AARs and test/lint reports as the `bt-fusion-android-build` artifact.

## Validation status

- Pure Kotlin GATT chunking/assembler and BTF2 stream framer compile with `kotlinc`; smoke checks pass at ATT MTUs 23, 64, 185, 247 and 517, including out-of-order assembly, duplicate/conflict handling, expiry, stream short reads and oversized-frame rejection.
- GitHub Actions run #34 passed on commit `8f8bdcddce19868e6c9a5c8956c3909a322697cc`: Rust formatting/tests/Clippy, Android unit tests, lint, and debug/release AAR builds all succeeded. The additional local/peer HDT gate regression is included in the latest branch validation run.
- No physical Nothing Phone 3a / API 37 controller run has been performed. The build validates the reflective API path and tests status mapping, not real HDT controller support or activation.
- The Android adapter does not yet include the JNI bridge that automatically owns the Rust engine and `CapabilityExchange`; the host application still connects complete wire frames to the Rust receiver/exchange/sender.
