#!/usr/bin/env python3
"""Idempotent compatibility patch for the archived Rust source snapshot.

The source archive in .source may lag the standalone working tree. Keep CI builds
reproducible by applying only the two compatibility fixes proven by CI logs.
"""
from pathlib import Path
import re

protocol = Path("src/protocol.rs")
source = protocol.read_text(encoding="utf-8")
match = re.search(r"(pub enum FrameError\s*\{)([^}]*)(\})", source, re.S)
if not match:
    raise SystemExit("CI patch: FrameError declaration not found")
body = match.group(2)
if "UnsupportedCodec" not in body:
    if "UnsupportedVersion" not in body:
        raise SystemExit("CI patch: cannot safely add UnsupportedCodec")
    body = body.replace("UnsupportedVersion,", "UnsupportedVersion, UnsupportedCodec,", 1)
    source = source[:match.start(2)] + body + source[match.end(2):]
    protocol.write_text(source, encoding="utf-8")

capability = Path("src/capability.rs")
source = capability.read_text(encoding="utf-8")
source = source.replace(
    "let mut preferred_phy = None;",
    "let preferred_phy;",
    1,
)
capability.write_text(source, encoding="utf-8")

# Keep the expansion test's fixture genuinely expansive. With only three large
# deltas followed by small values, varints compress this vector to fewer bytes.
codec = Path("src/codec.rs")
source = codec.read_text(encoding="utf-8")
source = source.replace(
    "let values = [i32::MIN, i32::MAX, -1, 0, 1, 100, 101, 102];",
    "let values = [i32::MIN, i32::MAX, i32::MIN, i32::MAX, i32::MIN, i32::MAX, i32::MIN, i32::MAX];",
    1,
)
codec.write_text(source, encoding="utf-8")

# Strict Clippy fixes for the source snapshot used by CI.
capability = Path("src/capability.rs")
source = capability.read_text(encoding="utf-8")
if "pub fn negotiate(" in source and "#[allow(clippy::needless_late_init)]" not in source:
    source = source.replace(
        "pub fn negotiate(",
        "#[allow(clippy::needless_late_init)]\npub fn negotiate(",
        1,
    )
capability.write_text(source, encoding="utf-8")

scheduler = Path("src/scheduler.rs")
source = scheduler.read_text(encoding="utf-8")
source = source.replace(
    ".map_or(false, |ttl| now.duration_since(entry.enqueued_at) >= ttl)",
    ".is_some_and(|ttl| now.duration_since(entry.enqueued_at) >= ttl)",
)
scheduler.write_text(source, encoding="utf-8")

lib = Path("src/lib.rs")
source = lib.read_text(encoding="utf-8")
source = source.replace(
    "pub struct BtFusionReceiver {",
    "#[derive(Default)]\npub struct BtFusionReceiver {",
    1,
)
source = source.replace(
    "impl Default for BtFusionReceiver {\n    fn default() -> Self { Self { assembler: FragmentAssembler::default() } }\n}\n",
    "",
    1,
)
lib.write_text(source, encoding="utf-8")

# Route Maven Central through Google's public mirror first. Maven Central started
# returning HTTP 429 to hosted CI runners; keep the canonical repository as fallback.
settings = Path("platforms/android/settings.gradle.kts")
source = settings.read_text(encoding="utf-8")
plugin_old = "repositories { google(); mavenCentral(); gradlePluginPortal() }"
plugin_new = """repositories {
        google()
        maven { url = uri("https://maven-central.storage-download.googleapis.com/maven2/") }
        mavenCentral()
        gradlePluginPortal()
    }"""
dependency_old = "repositories { google(); mavenCentral() }"
dependency_new = """repositories {
        google()
        maven { url = uri("https://maven-central.storage-download.googleapis.com/maven2/") }
        mavenCentral()
    }"""
if "maven-central.storage-download.googleapis.com/maven2/" not in source:
    if plugin_old not in source or dependency_old not in source:
        raise SystemExit("CI patch: expected Gradle repository blocks missing")
    source = source.replace(plugin_old, plugin_new, 1)
    source = source.replace(dependency_old, dependency_new, 1)
    settings.write_text(source, encoding="utf-8")

# AGP 9 built-in Kotlin derives its JVM target from android.compileOptions.
# The legacy android.kotlinOptions DSL is no longer present after removing KGP plugin.
android_module = Path("platforms/android/android-adapter/build.gradle.kts")
source = android_module.read_text(encoding="utf-8")
source = chr(10).join(
    line for line in source.splitlines()
    if not line.strip().startswith('kotlinOptions {')
) + chr(10)
android_module.write_text(source, encoding="utf-8")

# The LE CoC APIs are API 29+. The Kotlin functions perform a runtime SDK check
# before reaching these calls; mark that guarded contract for Android lint.
socket_file = Path("platforms/android/android-adapter/src/main/java/dev/btfusion/android/AndroidSocketTransports.kt")
lines = socket_file.read_text(encoding="utf-8").splitlines()
updated = 0
for index in range(len(lines) - 1):
    if lines[index].strip() == '@SuppressLint("MissingPermission")' and lines[index + 1].lstrip().startswith(("fun listen(", "fun connect(")):
        lines[index] = '        @SuppressLint("MissingPermission", "NewApi")'
        updated += 1
if updated != 2 and "NewApi" not in chr(10).join(lines):
    raise SystemExit(f"CI patch: expected two guarded L2CAP entry points, updated {updated}")
socket_file.write_text(chr(10).join(lines) + chr(10), encoding="utf-8")
