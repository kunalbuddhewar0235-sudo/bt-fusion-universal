# BT-Fusion Universal

A portable Rust core for capability-aware Bluetooth data transfer. The project is designed around one principle: **discover and use capabilities that both endpoints and their operating systems actually expose; never infer support from a Bluetooth version label.**

The Rust crate implements the transport-independent foundation. A separate Android library adapter has now been added for BLE discovery, GATT central/peripheral, LE L2CAP CoC, Classic RFCOMM and live PHY reporting. This is source code for an adapter library, not yet a ready-to-install consumer application.

## What is implemented in this initial core

- Rust library crate with no third-party runtime dependencies.
- Explicit little-endian BTF2 frame format with version, lane, codec, stream/message identity, fragment metadata, lengths and CRC-32.
- Bounded out-of-order fragment reassembly with lane-safe message identity, transfer and memory limits, and expiration of abandoned assemblies, plus a receiver wrapper.
- Legacy-GATT ATT-value chunking helper with bounded reassembly and timeout cleanup. At ATT MTU 23, it carries 12 bytes per characteristic value after its chunk envelope. GATT reassembly is capped at 2 MiB; sender and receiver enforce the same bound.
- Lossless RAW, explicitly requested Delta/Varint for little-endian i32 telemetry, explicitly requested predictive PCM16 residual coding, and independent LZ4 block compression/decompression. Lane priority does not silently reinterpret opaque application data as audio or integers.
- Codec selection is restricted to the peer-negotiated codec mask. Typed Delta/Varint and PCM16 transforms require explicit `CodecHint::I32Le` / `CodecHint::Pcm16Le`; a scheduling lane never silently defines the payload's representation.
- Bounded Control / Media / Bulk queues, TTL expiry for realtime data, drop-oldest handling for realtime queue pressure, bulk backpressure and weighted 8:4:1 scheduling.
- A capability report that separates **supported**, **available**, and **active** features, supported/available/active PHYs, transports and codecs, plus negotiated size limits and a common connection-interval range.
- Workload-specific transport and PHY preferences with conservative intersection of peer capabilities.
- CI workflow for formatting, tests and Clippy.

## Important scope boundaries

The Android adapter source is under `platforms/android/android-adapter`. It includes BLE scanning, a matching GATT central/peripheral service, negotiated ATT MTU tracking, PHY preference/active PHY callbacks, secure LE L2CAP CoC sockets and secure Classic RFCOMM sockets. It uses a small Kotlin Android API layer while keeping codecs, scheduler and protocol in Rust. The native JNI implementation that directly owns the Rust engine is still a follow-on integration task. Windows, Linux/BlueZ, macOS and iOS adapters are not implemented.

Bluetooth Core 6.x/7.x feature bits and PHY selections are capability-model entries, not evidence that a device implements them. The OS adapter must query the controller/OS, inspect the connected peer, negotiate what can be used, and update the report. A preferred PHY is only a request target; the adapter must read back the actual active PHY.

LE HDT is not software-emulatable. Both controllers and the OS stack must expose it. Devices without HDT continue through the common fallback (LE 2M, LE 1M, LE Coded, or available Classic transport).

CRC-32 detects accidental corruption; it is **not encryption or authentication**. Use Bluetooth pairing/link encryption where appropriate. A future end-to-end authenticated session must use a reviewed cryptographic implementation rather than custom cryptography.

## Minimal API pattern

Use `BtFusionEngine::enqueue` for opaque application data. Use `enqueue_with_hint` only when the producer knows the exact byte representation (for example, little-endian `i32` telemetry or raw little-endian PCM16). Negotiate a `NegotiatedConfig` from capability reports, call `next_wire_frames`, and pass each complete BTF2 frame to the selected platform adapter. For a receiving endpoint, reassemble GATT ATT values first when applicable, then pass BTF2 frames to `BtFusionReceiver`.

## Build and test

### Android adapter

The Android adapter compiles against API 36 with AGP 9.5.3, Gradle 9.8.1 and JDK 17. API 37 HDT discovery uses reflection so the library can query the newer framework without requiring API 37 at compile time. It is a library module, so it creates AAR artifacts rather than an installable APK. See [`platforms/android/README.md`](platforms/android/README.md) for the exact Gradle tasks and runtime integration notes. The Android GitHub Actions workflow uploads both debug and release AARs after tests and lint.

### Rust core

Requires Rust stable (MSRV declared as 1.75):

```sh
cargo fmt --all
cargo test --all-targets
cargo clippy --all-targets
```

The build environment used to prepare this archive did not contain `cargo`, `rustc` or `rustfmt`, so these commands have **not been executed here**. The included GitHub Actions workflow will run them once the project is pushed to a Rust-enabled CI runner.

## Layout

- `platforms/android/` — Android Gradle library adapter, GATT client/peripheral, BLE scanner, L2CAP CoC and RFCOMM sockets, capability probing and Kotlin framing tests
- `src/capability.rs` — capability model and negotiation
- `src/codec.rs` — lossless codecs and safe decoders
- `src/protocol.rs` — BTF2 framing, CRC and reassembly
- `src/scheduler.rs` — bounded three-lane scheduler
- `src/transport.rs` — platform transport trait and GATT chunk envelope
- `tests/end_to_end.rs` — sender-to-reassembly integration test
- `docs/` — protocol, roadmap and source-port decisions

## Current validation boundary

The pure Kotlin GATT chunking/reassembly and BTF2 stream-framing helpers were compiled and exercised with `kotlinc` in this environment. Android framework-bound sources have not yet been built against the Android SDK or tested on physical devices because this environment has no Android SDK/Gradle installation. Rust `cargo test`/Clippy have also not run here because Rust is not installed. GitHub Actions workflows are included for both Rust and Android builds.

The Android capability probe reports unknown when a new controller capability is not exposed by the running Android framework. PHY requests are preferences only; only live PHY callbacks are recorded as active. HDT remains controller/OS-dependent and cannot be software-enabled. Android's public application APIs do not expose every controller-level feature such as DLE negotiation details or link-layer retransmission policy. Do not advertise any feature as active until the platform adapter confirms it on a live connection.

## Bluetooth 7.0 capability boundary

BT-Fusion models HDT rate/packet-format intersections and the Core 7.0 EKS, TAK and
CIS parameter-update capability bits. These are capability advertisements only: a
feature is selectable only when the platform adapter reports it supported and available
and the peer agrees. The Android API 37 probe currently exposes HDT support status and
the controller PHY mask, not individual HDT rates, PF0/PF1 limits, EKS, TAK or IPU.
Those details remain unknown rather than being inferred from a Bluetooth version label. The app must send/receive the Rust BFC1 Control/Raw capability hello in both directions before it requests HDT.
The Bluetooth controller, not BT-Fusion, performs HDT modulation, FEC, packet scheduling,
per-packet rate selection and Link Layer retransmission.

