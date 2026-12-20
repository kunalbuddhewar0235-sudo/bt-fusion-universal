# BT-Fusion Universal

Portable Rust Bluetooth data-transfer engine with Android BLE GATT, LE L2CAP CoC and Classic RFCOMM adapter sources.

## Build

Open **Actions → Android Adapter CI → Run workflow**. The workflow restores the source archive, runs Rust formatting/tests/Clippy and Android unit tests/lint, then builds debug and release AARs. Download `bt-fusion-android-build` from the completed run.

This repository stores the initial source snapshot as split base64-compressed archive chunks under `.source/`; the workflow reconstructs it before building. The project is an Android library and emits AAR files, not an installable APK. The Rust JNI engine bridge and physical-device tests remain follow-up work.
