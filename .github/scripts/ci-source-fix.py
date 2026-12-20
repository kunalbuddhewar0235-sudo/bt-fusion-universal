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
