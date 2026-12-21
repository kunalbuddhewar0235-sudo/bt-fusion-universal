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

The BFC1 exchange negotiates metadata only. It does not authenticate the remote peer or carry EKS/TAK material; Bluetooth link encryption and any required reviewed end-to-end authentication remain separate. The Android AAR now contains a JNI library that owns the Rust `CapabilityExchange`, `BtFusionEngine` and `BtFusionReceiver` for one GATT connection. Kotlin supplies only the live Android capability facts and forwards complete frames.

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
- Native Rust target: `aarch64-linux-android`, packaged as `arm64-v8a`.
- Android NDK: 27.2.12479018 (or a compatible installed NDK with the API 26 Clang target linker).
- This module is an **Android library**, not an application. `assembleDebug` and `assembleRelease` produce AARs; they do not produce an installable APK.

From the repository root, with Android SDK platform 36, Build Tools 36.0.0, Android NDK 27.2.12479018, Rust stable, JDK 17 and Gradle 9.8.1 installed:

```sh
gradle --no-daemon -p platforms/android \
  :android-adapter:testDebugUnitTest \
  :android-adapter:lintDebug \
  :android-adapter:assembleDebug \
  :android-adapter:assembleRelease
```

The Android Gradle pre-build task installs the Rust Android target when needed, cross-compiles the JNI library, and adds `libbt_fusion_core.so` under `jni/arm64-v8a` in the AAR. The CI workflow runs these tasks and uploads the debug/release AARs and test/lint reports as the `bt-fusion-android-build` artifact.

## Validation status

- Pure Kotlin GATT chunking/assembler and BTF2 stream framer compile with `kotlinc`; smoke checks pass at ATT MTUs 23, 64, 185, 247 and 517, including out-of-order assembly, duplicate/conflict handling, expiry, stream short reads and oversized-frame rejection.
- GitHub Actions run #34 passed on commit `8f8bdcddce19868e6c9a5c8956c3909a322697cc`: Rust formatting/tests/Clippy, Android unit tests, lint, and debug/release AAR builds all succeeded. The additional local/peer HDT gate regression is included in the latest branch validation run.
- No physical Nothing Phone 3a / API 37 controller run has been performed. The build validates the reflective API path and tests status mapping, not real HDT controller support or activation.
- Rust bridge tests cover symmetric BFC1 negotiation, application data only after negotiation, message transfer, conservative HDT intersection, non-inference of unexposed Bluetooth 7 features, foreign-stream rejection, live ATT-MTU/active-PHY capability refresh, and isolated per-peer sessions.
- The JNI bridge is packaged for arm64-v8a. Managed wrappers now cover GATT central, multi-peer GATT peripheral, CoC and RFCOMM client/server sessions; no physical Nothing Phone 3a / Android API 37 radio/controller test has yet been performed.


### Managed Rust-backed GATT client session (recommended)

For a GATT-central connection, `RustGattClientSession` removes the manual callback/pump wiring. It creates the JNI-backed Rust session after the Android GATT service is ready, sends the local BFC1 hello, forwards complete incoming frames to Rust, sends Rust-generated frames, and delivers decoded application messages to the host listener.

~~~kotlin
val session = RustGattClientSession(
    context = context,
    listener = object : RustGattSessionListener {
        override fun onReady(capabilities: AndroidCapabilitySnapshot) {
            // GATT is ready; the Rust capability hello is already being exchanged.
        }

        override fun onNegotiated(featureMask: Long) {
            // Both sides have accepted BFC1; application sends can now begin.
        }

        override fun onMessage(message: RustCoreMessage) {
            // Consume message.payload; message.lane and message.sequence are preserved.
        }

        override fun onDisconnected(status: Int) { /* update connection UI/state */ }
        override fun onError(message: String, cause: Throwable?) { /* log/report */ }
    },
    workload = RustCoreWorkload.BULK,
)
session.connect(device)

// Send opaque bytes once both BFC1 capability advertisements have been accepted.
if (session.isNegotiated()) {
    session.sendMessage(RustCoreLane.BULK, payload)
}

// HDT remains an explicit controller preference, and is gated by the local API probe
// plus the mutually negotiated Rust feature intersection.
if (session.canRequestLeHdt()) {
    session.requestPreferredPhy(AndroidGattClient.PhyPreference.LE_HDT)
}
~~~

The wrapper reads the Android client's current `negotiatedAttMtu` after MTU negotiation. Later MTU/active-PHY callbacks refresh the local Rust capability report and append a new BFC1 advertisement to the outgoing frame queue. The host receives `onNegotiated(featureMask)` once mutual negotiation completes. When a batch of Rust frames drains from Android's acknowledged GATT write queue, the wrapper automatically polls and sends the next batch, so large transfers do not stop after the first 16 frames. It does not claim a PHY is active until Android reports it. Each connection owns an isolated Rust session; `streamId = 0` is therefore the default on both ends unless the host has a separate reliable way to agree a different ID. Call `close()` on the session when finished.

### Managed multi-peer Rust-backed GATT peripheral

For a peripheral/server, use `RustGattPeripheralSessions`. It owns the Android GATT server and creates one independent native Rust session for each peer after that peer subscribes to the TX characteristic. Each peer has its own BFC1 exchange, sender/receiver, sequence spaces and notification backpressure; the default stream ID can be shared because the native sessions and Bluetooth connections are isolated.

~~~kotlin
val server = RustGattPeripheralSessions(
    context = context,
    listener = object : RustGattPeripheralListener {
        override fun onPeerConnected(device: BluetoothDevice) {
            // A central connected; it may still be discovering services/subscribing.
        }

        override fun onPeerReady(
            device: BluetoothDevice,
            capabilities: AndroidCapabilitySnapshot,
        ) {
            // CCCD subscription succeeded and the local Rust hello has been queued.
        }

        override fun onNegotiated(device: BluetoothDevice, featureMask: Long) {
            // This specific peer completed mutual BFC1 negotiation.
        }

        override fun onMessage(device: BluetoothDevice, message: RustCoreMessage) {
            // Route message.payload to the application for this device.
        }

        override fun onPeerNotReady(device: BluetoothDevice) {
            // The peer disabled CCCD notifications/indications; application sends pause.
        }

        override fun onPeerDisconnected(device: BluetoothDevice) {
            // The peer's Rust session and queues have been released.
        }

        override fun onError(message: String, cause: Throwable?) {
            // Log/report adapter or per-peer protocol errors.
        }
    },
    workload = RustCoreWorkload.BULK,
    maxPeers = 4,
)
server.start()

// Send only after this peer has completed its own negotiation.
if (server.isNegotiated(device)) {
    server.sendMessage(device, RustCoreLane.BULK, payload)
}

// HDT is checked separately for the target peer, never globally for all connections.
if (server.canRequestLeHdt(device)) {
    server.requestPreferredPhy(device, AndroidGattPeripheral.PhyPreference.LE_HDT)
}

server.close()
~~~

The peripheral starts a Rust session only after notifications/indications are enabled, so its initial BFC1 hello can be transmitted immediately. MTU and active-PHY updates refresh only that peer's local capability report. When a peer's acknowledged notification/indication queue drains, the wrapper polls the next Rust frame batch for that peer. Incoming ATT write responses are sent before the completed BTF2 frame is handed to Rust, preserving GATT transaction ordering.

The Android server remains responsible for the shared GATT service and per-peer ATT queues. The Rust session map is isolated by the connected `BluetoothDevice`; a disconnect closes only that peer's sender, receiver and native handle. When a peer disables the CCCD, the wrapper reports `onPeerNotReady` and blocks application sends until that peer subscribes again. The connection-scoped Rust session is retained during this temporary subscription pause.

### Managed Rust-backed L2CAP CoC and RFCOMM sessions

Use `RustSocketClientSession` for a single outgoing CoC or RFCOMM connection, or `RustSocketServerSessions` for multiple accepted peers. Every connected socket gets its own JNI-backed Rust sender, receiver, BFC1 exchange and application sequence spaces. Socket reads start only after the local BFC1 hello has been queued to the connected stream.

**L2CAP CoC client**

~~~kotlin
val socketClient = RustSocketClientSession(
    context = context,
    device = device,
    socketTransport = RustSocketTransport.LE_L2CAP_COC,
    listener = socketListener,
    workload = RustCoreWorkload.BULK,
)
socketClient.connectL2cap(peerPsm) // worker thread; connect() blocks

if (socketClient.isNegotiated()) {
    socketClient.sendMessage(RustCoreLane.BULK, payload)
}
socketClient.close()
~~~

**RFCOMM client**

~~~kotlin
val socketClient = RustSocketClientSession(
    context = context,
    device = device,
    socketTransport = RustSocketTransport.CLASSIC_RFCOMM,
    listener = socketListener,
)
socketClient.connectRfcomm() // worker thread; connect() blocks
socketClient.sendMessage(RustCoreLane.BULK, payload)
socketClient.close()
~~~

**Multi-peer server**

~~~kotlin
val socketServer = RustSocketServerSessions(
    context = context,
    adapter = bluetoothAdapter,
    socketTransport = RustSocketTransport.LE_L2CAP_COC,
    listener = socketListener,
    maxConnections = 4,
)
val localPsm = socketServer.listenL2cap()
// Exchange localPsm out-of-band or over an already established BT-Fusion control channel.

if (socketServer.isNegotiated(device)) {
    socketServer.sendMessage(device, RustCoreLane.BULK, payload)
}
socketServer.close()
~~~

For RFCOMM servers, select `RustSocketTransport.CLASSIC_RFCOMM` and call `listenRfcomm(serviceName)`; clients connect with `connectRfcomm()`. The `RustSocketSessionListener` receives per-device connection, BFC1 negotiation, message, close and error callbacks. Route each message using its BluetoothDevice and lane.

All CoC/RFCOMM connect operations and socket writes can block and must run on worker threads, not the Android UI thread. A CoC PSM is dynamic; communicate it to the peer over a separate authenticated/control channel. The Rust socket capability report advertises only the selected connected bearer and does not invent PHY, controller feature or CoC SDU values. If Android does not report a CoC SDU MTU, Rust limits each logical BTF frame to 16 KiB and lets the socket stream perform its own segmentation. RFCOMM is also framed as a bounded 16 KiB byte-stream record.

The Android platform socket and Bluetooth stack still own radio scheduling, controller PHY behavior and link retransmission. This wrapper only provides the same BTF2/BFC1 protocol, bounded queues, codecs and Rust application-message path as the GATT session wrappers.

### Low-level native Rust session bridge

Use `JniRustCoreFrameBridge` and `RustCoreTransportPump` directly only when integrating a custom transport callback path. Both endpoints must use the same connection-scoped streamId so the BFC1 hello frames belong to the same BTF2 stream.

~~~kotlin
val bridge = JniRustCoreFrameBridge(
    capabilities = latestSnapshot,
    streamId = sharedConnectionStreamId,
    workload = RustCoreWorkload.BULK,
    attMtu = negotiatedAttMtu,
)
val pump = RustCoreTransportPump(bridge)

// On every complete frame received from AndroidGattClient.Listener.onFrame:
pump.onIncomingFrame(frame)
pump.flush(send = gattClient::sendFrame)

// Queue application data after isNegotiated() becomes true:
bridge.enqueueMessage(RustCoreLane.BULK, payload)
pump.flush(send = gattClient::sendFrame)

// Drain decoded application messages on the host application's worker:
val received = bridge.pollIncomingMessages()
~~~

The first flush sends the local BFC1 hello. Receiving the peer hello completes mutual negotiation; flush again to send any queued Rust frames. Each RustCoreMessage preserves its control/media/bulk lane and sequence. Close the bridge on disconnect. Keep calls off the Android UI thread where the surrounding transport operation may block.

bridge.canRequestLeHdt() is true only when the local API 37 probe and the Rust peer feature intersection both report HDT. The host may then call requestPreferredPhy(LE_HDT, peerSupportsHdt = true); Android still independently checks local controller support, and only the callback can confirm an active PHY. The GATT wrappers manage GATT links; the socket wrappers described above manage CoC/RFCOMM sessions using the same Rust core.
