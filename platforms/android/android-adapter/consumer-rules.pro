# Preserve the JNI method names used by the Rust-exported symbol names.
-keepclasseswithmembernames class dev.btfusion.android.JniRustCoreFrameBridge {
    native <methods>;
}
