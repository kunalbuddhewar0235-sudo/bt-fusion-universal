//! Bounded, lossless codecs ported conceptually from the supplied BT-Fusion C++ engine.
//! The stateful rolling LZ4 stream was intentionally replaced by independent LZ4 blocks:
//! independent blocks survive loss, reordering and reconnects without dictionary drift.

use crate::protocol::{CodecId, Lane};
use std::fmt;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CodecError { InvalidLength, Truncated, Malformed, OutputLimit, UnsupportedCodec, IntegerOverflow }
impl fmt::Display for CodecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { write!(f, "{self:?}") }
}
impl std::error::Error for CodecError {}

#[derive(Clone, Debug)]
pub struct EncodedPayload { pub codec: CodecId, pub bytes: Vec<u8> }

/// Explicit content hint. Control/media lane alone does not prove the payload is typed i32
/// telemetry or PCM audio, so those transforms require the producer to opt in.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CodecHint {
    Raw,
    General,
    I32Le,
    Pcm16Le,
}

/// Backwards-compatible lane API. Lane is a scheduling property, not a payload type;
/// this conservative entry point therefore only attempts general-purpose LZ4.
pub fn encode_for_lane(_lane: Lane, input: &[u8]) -> Result<EncodedPayload, CodecError> {
    encode_with_hint(CodecHint::General, input, u32::MAX)
}

pub fn encode_for_lane_with_mask(_lane: Lane, input: &[u8], codec_mask: u32) -> Result<EncodedPayload, CodecError> {
    encode_with_hint(CodecHint::General, input, codec_mask)
}

/// Encode only with codecs advertised by both peers. RAW is always available in v2.
pub fn encode_with_hint(hint: CodecHint, input: &[u8], codec_mask: u32) -> Result<EncodedPayload, CodecError> {
    if input.len() > crate::protocol::MAX_ORIGINAL_LEN { return Err(CodecError::OutputLimit); }
    if input.is_empty() || hint == CodecHint::Raw {
        return Ok(EncodedPayload { codec: CodecId::Raw, bytes: input.to_vec() });
    }

    let typed_candidate = match hint {
        CodecHint::I32Le if codec_mask & (1u32 << CodecId::DeltaVarint as u8) != 0 => {
            Some((CodecId::DeltaVarint, encode_delta_i32(input)?))
        }
        CodecHint::Pcm16Le if codec_mask & (1u32 << CodecId::LpcPcm16 as u8) != 0 => {
            Some((CodecId::LpcPcm16, encode_lpc_pcm16(input)?))
        }
        _ => None,
    };
    if let Some((codec, bytes)) = typed_candidate {
        if bytes.len() + 4 <= input.len() {
            return Ok(EncodedPayload { codec, bytes });
        }
    }

    if input.len() >= 32 && codec_mask & (1u32 << CodecId::Lz4Block as u8) != 0 {
        let compressed = lz4_compress_block(input);
        if compressed.len() + 8 <= input.len() {
            return Ok(EncodedPayload { codec: CodecId::Lz4Block, bytes: compressed });
        }
    }
    Ok(EncodedPayload { codec: CodecId::Raw, bytes: input.to_vec() })
}

pub fn decode(codec: CodecId, input: &[u8], original_len: usize) -> Result<Vec<u8>, CodecError> {
    if original_len > crate::protocol::MAX_ORIGINAL_LEN { return Err(CodecError::OutputLimit); }
    match codec {
        CodecId::Raw => {
            if input.len() != original_len { return Err(CodecError::InvalidLength); }
            Ok(input.to_vec())
        }
        CodecId::DeltaVarint => decode_delta_i32(input, original_len),
        CodecId::LpcPcm16 => decode_lpc_pcm16(input, original_len),
        CodecId::Lz4Block => lz4_decompress_block(input, original_len),
        CodecId::ZstdBlock => Err(CodecError::UnsupportedCodec),
    }
}

fn write_varint(mut value: u64, out: &mut Vec<u8>) {
    while value >= 0x80 { out.push((value as u8 & 0x7f) | 0x80); value >>= 7; }
    out.push(value as u8);
}
fn read_varint(input: &[u8], pos: &mut usize) -> Result<u64, CodecError> {
    let mut result = 0u64;
    for index in 0..10 {
        let byte = *input.get(*pos).ok_or(CodecError::Truncated)?;
        *pos += 1;
        if index == 9 && (byte & 0xfe) != 0 { return Err(CodecError::Malformed); }
        result |= ((byte & 0x7f) as u64) << (index * 7);
        if byte & 0x80 == 0 {
            if index > 0 && byte == 0 { return Err(CodecError::Malformed); }
            return Ok(result);
        }
    }
    Err(CodecError::Malformed)
}
fn zigzag_encode(value: i64) -> u64 { ((value as u64) << 1) ^ ((value >> 63) as u64) }
fn zigzag_decode(value: u64) -> i64 { ((value >> 1) as i64) ^ (-((value & 1) as i64)) }

pub fn encode_delta_i32(input: &[u8]) -> Result<Vec<u8>, CodecError> {
    if input.len() % 4 != 0 { return Err(CodecError::InvalidLength); }
    let mut out = Vec::with_capacity(input.len());
    let mut previous = 0i64;
    for bytes in input.chunks_exact(4) {
        let value = i32::from_le_bytes(bytes.try_into().map_err(|_| CodecError::InvalidLength)?) as i64;
        write_varint(zigzag_encode(value - previous), &mut out);
        previous = value;
    }
    Ok(out)
}

pub fn decode_delta_i32(input: &[u8], original_len: usize) -> Result<Vec<u8>, CodecError> {
    if original_len % 4 != 0 || original_len > crate::protocol::MAX_ORIGINAL_LEN { return Err(CodecError::InvalidLength); }
    let mut out = Vec::with_capacity(original_len);
    let mut pos = 0;
    let mut previous = 0i64;
    for _ in 0..original_len / 4 {
        let delta = zigzag_decode(read_varint(input, &mut pos)?);
        let value = previous.checked_add(delta).ok_or(CodecError::IntegerOverflow)?;
        let value = i32::try_from(value).map_err(|_| CodecError::IntegerOverflow)?;
        out.extend_from_slice(&value.to_le_bytes());
        previous = value as i64;
    }
    if pos != input.len() { return Err(CodecError::Malformed); }
    Ok(out)
}

pub fn encode_lpc_pcm16(input: &[u8]) -> Result<Vec<u8>, CodecError> {
    if input.len() % 2 != 0 { return Err(CodecError::InvalidLength); }
    let mut out = Vec::with_capacity(input.len());
    let (mut previous1, mut previous2) = (0i64, 0i64);
    for (i, bytes) in input.chunks_exact(2).enumerate() {
        let sample = i16::from_le_bytes([bytes[0], bytes[1]]) as i64;
        let prediction = if i >= 2 { 2 * previous1 - previous2 } else { previous1 };
        write_varint(zigzag_encode(sample - prediction), &mut out);
        previous2 = previous1; previous1 = sample;
    }
    Ok(out)
}

pub fn decode_lpc_pcm16(input: &[u8], original_len: usize) -> Result<Vec<u8>, CodecError> {
    if original_len % 2 != 0 || original_len > crate::protocol::MAX_ORIGINAL_LEN { return Err(CodecError::InvalidLength); }
    let mut out = Vec::with_capacity(original_len);
    let mut pos = 0;
    let (mut previous1, mut previous2) = (0i64, 0i64);
    for i in 0..original_len / 2 {
        let prediction = if i >= 2 { 2 * previous1 - previous2 } else { previous1 };
        let value = prediction.checked_add(zigzag_decode(read_varint(input, &mut pos)?)).ok_or(CodecError::IntegerOverflow)?;
        let sample = i16::try_from(value).map_err(|_| CodecError::Malformed)?;
        out.extend_from_slice(&sample.to_le_bytes());
        previous2 = previous1; previous1 = value;
    }
    if pos != input.len() { return Err(CodecError::Malformed); }
    Ok(out)
}

/// Minimal LZ4 block encoder. Each output is self-contained; it has no rolling dictionary.
pub fn lz4_compress_block(input: &[u8]) -> Vec<u8> {
    const HASH_BITS: usize = 12;
    const HASH_SIZE: usize = 1 << HASH_BITS;
    // A compact 16 KiB table (rather than a 512 KiB usize table) keeps the encoder
    // practical for mobile devices and short-lived messages. The input is bounded to 4 MiB.
    let mut table = vec![u32::MAX; HASH_SIZE];
    let mut out = Vec::with_capacity(input.len());
    let mut anchor = 0usize;
    let mut cursor = 0usize;
    // LZ4 block-format tail rules: leave at least five final literals and never start
    // a match within the final twelve input bytes.
    while cursor + 12 <= input.len() {
        let word = u32::from_le_bytes([input[cursor], input[cursor+1], input[cursor+2], input[cursor+3]]);
        let hash = ((word.wrapping_mul(2_654_435_761) >> (32 - HASH_BITS)) as usize) & (HASH_SIZE - 1);
        let stored_reference = table[hash];
        let reference = stored_reference as usize;
        table[hash] = cursor as u32;
        if stored_reference != u32::MAX && cursor > reference && cursor - reference <= u16::MAX as usize
            && input[reference..reference+4] == input[cursor..cursor+4] {
            let mut match_len = 4usize;
            while cursor + match_len < input.len() - 5 && input[reference + match_len] == input[cursor + match_len] { match_len += 1; }
            let literal_len = cursor - anchor;
            let token_pos = out.len(); out.push(0);
            out[token_pos] = ((literal_len.min(15) as u8) << 4) | ((match_len - 4).min(15) as u8);
            if literal_len >= 15 { write_lz4_length(literal_len - 15, &mut out); }
            out.extend_from_slice(&input[anchor..cursor]);
            let offset = (cursor - reference) as u16;
            out.extend_from_slice(&offset.to_le_bytes());
            if match_len - 4 >= 15 { write_lz4_length(match_len - 4 - 15, &mut out); }
            cursor += match_len;
            anchor = cursor;
            // Seed nearby positions so repeating runs are found efficiently.
            if cursor >= 2 && cursor + 4 <= input.len() {
                let p = cursor - 2;
                let w = u32::from_le_bytes([input[p], input[p+1], input[p+2], input[p+3]]);
                let h = ((w.wrapping_mul(2_654_435_761) >> (32 - HASH_BITS)) as usize) & (HASH_SIZE - 1);
                table[h] = p as u32;
            }
        } else { cursor += 1; }
    }
    let literal_len = input.len() - anchor;
    out.push((literal_len.min(15) as u8) << 4);
    if literal_len >= 15 { write_lz4_length(literal_len - 15, &mut out); }
    out.extend_from_slice(&input[anchor..]);
    out
}

fn write_lz4_length(mut length: usize, out: &mut Vec<u8>) {
    while length >= 255 { out.push(255); length -= 255; }
    out.push(length as u8);
}

pub fn lz4_decompress_block(input: &[u8], expected_len: usize) -> Result<Vec<u8>, CodecError> {
    if expected_len > crate::protocol::MAX_ORIGINAL_LEN { return Err(CodecError::OutputLimit); }
    let mut out = Vec::with_capacity(expected_len);
    let mut pos = 0usize;
    while pos < input.len() {
        let token = input[pos]; pos += 1;
        let mut literal_len = (token >> 4) as usize;
        if literal_len == 15 { literal_len = literal_len.checked_add(read_lz4_length(input, &mut pos)?).ok_or(CodecError::OutputLimit)?; }
        let lit_end = pos.checked_add(literal_len).ok_or(CodecError::OutputLimit)?;
        if lit_end > input.len() || out.len().saturating_add(literal_len) > expected_len { return Err(CodecError::Truncated); }
        out.extend_from_slice(&input[pos..lit_end]); pos = lit_end;
        if pos == input.len() { break; }
        if pos + 2 > input.len() { return Err(CodecError::Truncated); }
        let offset = u16::from_le_bytes([input[pos], input[pos+1]]) as usize; pos += 2;
        if offset == 0 || offset > out.len() { return Err(CodecError::Malformed); }
        let mut match_len = (token & 0x0f) as usize + 4;
        if token & 0x0f == 15 { match_len = match_len.checked_add(read_lz4_length(input, &mut pos)?).ok_or(CodecError::OutputLimit)?; }
        if out.len().saturating_add(match_len) > expected_len { return Err(CodecError::OutputLimit); }
        for _ in 0..match_len { let byte = out[out.len() - offset]; out.push(byte); }
    }
    if out.len() != expected_len { return Err(CodecError::InvalidLength); }
    Ok(out)
}
fn read_lz4_length(input: &[u8], pos: &mut usize) -> Result<usize, CodecError> {
    let mut total = 0usize;
    loop {
        let byte = *input.get(*pos).ok_or(CodecError::Truncated)? as usize; *pos += 1;
        total = total.checked_add(byte).ok_or(CodecError::OutputLimit)?;
        if byte != 255 { return Ok(total); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn delta_round_trip_extreme_values_even_when_expansion_occurs() {
        let values = [i32::MIN, i32::MAX, i32::MIN, i32::MAX, i32::MIN, i32::MAX, i32::MIN, i32::MAX];
        let mut bytes = Vec::new(); for v in values { bytes.extend_from_slice(&v.to_le_bytes()); }
        let encoded = encode_delta_i32(&bytes).unwrap();
        assert!(encoded.len() >= bytes.len());
        assert_eq!(decode_delta_i32(&encoded, bytes.len()).unwrap(), bytes);
    }
    #[test]
    fn lpc_round_trip() {
        let samples: Vec<i16> = (0..512).map(|i| ((i * 11) % 300 - 150) as i16).collect();
        let mut bytes = Vec::new(); for s in samples { bytes.extend_from_slice(&s.to_le_bytes()); }
        let encoded = encode_lpc_pcm16(&bytes).unwrap();
        assert_eq!(decode_lpc_pcm16(&encoded, bytes.len()).unwrap(), bytes);
    }
    #[test]
    fn lz4_round_trip_repetitive_and_randomish() {
        let mut data = Vec::new(); for i in 0..8000 { data.push((i % 29) as u8); }
        let compressed = lz4_compress_block(&data);
        assert!(compressed.len() < data.len());
        assert_eq!(lz4_decompress_block(&compressed, data.len()).unwrap(), data);
        let pseudo: Vec<u8> = (0..997).map(|i| ((i * 73 + i / 7) & 0xff) as u8).collect();
        let packed = lz4_compress_block(&pseudo);
        assert_eq!(lz4_decompress_block(&packed, pseudo.len()).unwrap(), pseudo);
    }
    #[test]
    fn lz4_decoder_accepts_standard_block_sequences() {
        // One literal ('a'), offset 1, then a 4-byte overlapping match => "aaaaa".
        assert_eq!(lz4_decompress_block(&[0x10, b'a', 0x01, 0x00], 5).unwrap(), b"aaaaa");
        // Five trailing literals and no match.
        assert_eq!(lz4_decompress_block(&[0x50, b'h', b'e', b'l', b'l', b'o'], 5).unwrap(), b"hello");
    }
    #[test]
    fn media_lane_does_not_implicitly_claim_pcm16_semantics() {
        let data = vec![0u8; 512];
        let encoded = encode_for_lane(Lane::Media, &data).unwrap();
        assert_ne!(encoded.codec, CodecId::LpcPcm16);
        assert_eq!(decode(encoded.codec, &encoded.bytes, data.len()).unwrap(), data);
    }

    #[test]
    fn raw_hint_bypasses_all_compression() {
        let data = vec![0x33; 1024];
        let encoded = encode_with_hint(CodecHint::Raw, &data, u32::MAX).unwrap();
        assert_eq!(encoded.codec, CodecId::Raw);
        assert_eq!(encoded.bytes, data);
    }

    #[test]
    fn codec_mask_forces_raw_when_compression_is_not_common() {
        let data = vec![0x44; 1024];
        let encoded = encode_for_lane_with_mask(Lane::Bulk, &data, 1).unwrap();
        assert_eq!(encoded.codec, CodecId::Raw);
        assert_eq!(encoded.bytes, data);
    }
    #[test]
    fn malformed_varint_is_rejected() {
        assert!(decode_delta_i32(&[0x80; 11], 4).is_err());
    }
}
