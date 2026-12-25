use crate::PckError;

const GST2_MAGIC: &[u8; 4] = b"GST2";
const GST2_COMMON_HEADER_LEN: usize = 40;
const GST2_COMPRESSED_HEADER_LEN: usize = 56;
const GST2_VERSION_1: u32 = 1;
const DATA_FORMAT_PNG: u32 = 1;
const DATA_FORMAT_WEBP: u32 = 2;
const PNG_MAGIC: &[u8; 8] = b"\x89PNG\r\n\x1a\n";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedIcon {
    pub ext: &'static str,
    pub bytes: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

/// Decodes a Godot 4 `GST2` v1 `.ctex` texture payload directly into its embedded lossless
/// WebP (`data_fmt == 2`) or PNG (`data_fmt == 1`) image bytes without re-encoding.
///
/// Common header layout (40 bytes, little-endian):
/// - `0..4`:   magic `b"GST2"`
/// - `4..8`:   format version (`1`)
/// - `8..12`:  width (`u32`)
/// - `12..16`: height (`u32`)
/// - `16..20`: data flags (`u32`)
/// - `20..24`: mipmap limit (`u32`)
/// - `24..36`: reserved (`[u32; 3]`)
/// - `36..40`: data format (`0` = raw Image, `1` = PNG, `2` = WebP, `3` = Basis Universal)
///
/// For PNG (`1`) and WebP (`2`), bytes `40..56` continue with:
/// - `40..44`: packed `(height << 16) | width`
/// - `44..48`: mipmap count (`u32`)
/// - `48..52`: Godot `Image::Format` (`u32`)
/// - `52..56`: embedded payload byte length (`u32`)
/// - `56..56+len`: raw WebP or PNG bytes
pub fn decode_ctex_payload(bytes: &[u8]) -> Result<DecodedIcon, PckError> {
    if bytes.len() < GST2_COMMON_HEADER_LEN {
        return Err(PckError::InvalidCtex(format!(
            "truncated GST2 header: expected at least {GST2_COMMON_HEADER_LEN} bytes, got {}",
            bytes.len()
        )));
    }

    if &bytes[0..4] != GST2_MAGIC {
        return Err(PckError::InvalidCtex("missing GST2 magic header".into()));
    }

    let version = read_u32_le(bytes, 4)?;
    if version != GST2_VERSION_1 {
        return Err(PckError::InvalidCtex(format!(
            "unsupported GST2 version: {version}"
        )));
    }

    let width = read_u32_le(bytes, 8)?;
    let height = read_u32_le(bytes, 12)?;
    let data_fmt = read_u32_le(bytes, 36)?;

    // Check data_fmt before reading offset 52..56: raw textures (`data_fmt == 0`) do not store a
    // compressed payload length at offset 52 and must return UnsupportedCtexFormat rather than InvalidCtex.
    if data_fmt != DATA_FORMAT_WEBP && data_fmt != DATA_FORMAT_PNG {
        return Err(PckError::UnsupportedCtexFormat(data_fmt));
    }

    if bytes.len() < GST2_COMPRESSED_HEADER_LEN {
        return Err(PckError::InvalidCtex(format!(
            "truncated GST2 compressed header: expected at least {GST2_COMPRESSED_HEADER_LEN} bytes, got {}",
            bytes.len()
        )));
    }

    let payload_len = read_u32_le(bytes, 52)? as usize;
    let payload_end = GST2_COMPRESSED_HEADER_LEN
        .checked_add(payload_len)
        .ok_or_else(|| PckError::InvalidCtex("payload length overflow".into()))?;
    if payload_end > bytes.len() {
        return Err(PckError::InvalidCtex(format!(
            "truncated GST2 payload: header declares {payload_len} bytes, only {} available",
            bytes.len() - GST2_COMPRESSED_HEADER_LEN
        )));
    }

    let payload = &bytes[GST2_COMPRESSED_HEADER_LEN..payload_end];

    match data_fmt {
        DATA_FORMAT_WEBP => {
            if payload.len() < 12 || &payload[0..4] != b"RIFF" || &payload[8..12] != b"WEBP" {
                return Err(PckError::InvalidCtex(
                    "data_fmt=2 payload missing RIFF....WEBP header".into(),
                ));
            }
            Ok(DecodedIcon {
                ext: "webp",
                bytes: payload.to_vec(),
                width,
                height,
            })
        }
        DATA_FORMAT_PNG => {
            if payload.len() < 8 || &payload[0..8] != PNG_MAGIC {
                return Err(PckError::InvalidCtex(
                    "data_fmt=1 payload missing PNG signature".into(),
                ));
            }
            Ok(DecodedIcon {
                ext: "png",
                bytes: payload.to_vec(),
                width,
                height,
            })
        }
        other => Err(PckError::UnsupportedCtexFormat(other)),
    }
}

fn read_u32_le(buf: &[u8], offset: usize) -> Result<u32, PckError> {
    let end = offset
        .checked_add(4)
        .ok_or_else(|| PckError::InvalidCtex("header offset overflow".into()))?;
    let bytes: [u8; 4] = buf
        .get(offset..end)
        .ok_or_else(|| PckError::InvalidCtex("truncated GST2 header".into()))?
        .try_into()
        .map_err(|_| PckError::InvalidCtex("truncated GST2 header".into()))?;
    Ok(u32::from_le_bytes(bytes))
}
