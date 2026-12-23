//! Strict base64 and media payload validation for declarative UI media nodes.
//!
//! Media sources are always inline `data:` URIs: no network, file or relative
//! references are accepted. PNG payloads are structurally checked (signature,
//! chunk bounds, CRC32, IHDR limits and required IDAT/IEND chunks); SVG
//! payloads are screened for scripts, event handlers and external references.

use crate::protocol::{
    MAX_MEDIA_BYTES, MAX_MEDIA_DATA_URI_BYTES, MAX_MEDIA_DIMENSION, MAX_MEDIA_PIXELS,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiMediaKind {
    Png,
    Svg,
}

const BASE64_ALPHABET: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Encodes bytes using the standard base64 alphabet with `=` padding and no
/// line breaks.
pub fn encode_base64(bytes: &[u8]) -> String {
    let mut out = String::with_capacity((bytes.len() + 2) / 3 * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let packed = (b0 << 16) | (b1 << 8) | b2;
        out.push(BASE64_ALPHABET[((packed >> 18) & 0x3f) as usize] as char);
        out.push(BASE64_ALPHABET[((packed >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(BASE64_ALPHABET[((packed >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(BASE64_ALPHABET[(packed & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

fn base64_value(byte: u8) -> Option<u8> {
    match byte {
        b'A'..=b'Z' => Some(byte - b'A'),
        b'a'..=b'z' => Some(byte - b'a' + 26),
        b'0'..=b'9' => Some(byte - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

/// Strictly decodes standard base64. Rejects non-ASCII input, whitespace and
/// control characters, characters outside the standard alphabet, malformed
/// padding and lengths that are not a multiple of four.
pub fn decode_base64(input: &str) -> Result<Vec<u8>, String> {
    let bytes = input.as_bytes();
    if !bytes.is_ascii() {
        return Err("base64 input contains non-ASCII characters".into());
    }
    if bytes.len() % 4 != 0 {
        return Err(format!(
            "base64 input length {} is not a multiple of 4",
            bytes.len()
        ));
    }
    let chunk_count = bytes.len() / 4;
    let mut out = Vec::with_capacity(chunk_count * 3);
    for (index, chunk) in bytes.chunks(4).enumerate() {
        let last = index + 1 == chunk_count;
        let mut values = [0u8; 4];
        let mut padding = 0usize;
        for (position, &byte) in chunk.iter().enumerate() {
            if byte == b'=' {
                if !last || position < 2 {
                    return Err("base64 contains misplaced '=' padding".into());
                }
                padding += 1;
            } else {
                if padding > 0 {
                    return Err("base64 padding must appear only at the end".into());
                }
                values[position] = base64_value(byte).ok_or_else(|| {
                    "base64 contains a character outside the standard alphabet".to_string()
                })?;
            }
        }
        match padding {
            0 => {
                out.push((values[0] << 2) | (values[1] >> 4));
                out.push((values[1] << 4) | (values[2] >> 2));
                out.push((values[2] << 6) | values[3]);
            }
            1 => {
                out.push((values[0] << 2) | (values[1] >> 4));
                out.push((values[1] << 4) | (values[2] >> 2));
            }
            2 => {
                out.push((values[0] << 2) | (values[1] >> 4));
            }
            _ => unreachable!("at most two padding bytes are permitted per chunk"),
        }
    }
    Ok(out)
}

pub fn png_data_uri(bytes: &[u8]) -> String {
    format!("data:image/png;base64,{}", encode_base64(bytes))
}

pub fn svg_data_uri(bytes: &[u8]) -> String {
    format!("data:image/svg+xml;base64,{}", encode_base64(bytes))
}

/// Decodes and validates an inline media data URI of the expected kind.
pub fn decode_media_data_uri(src: &str, expected: UiMediaKind) -> Result<Vec<u8>, String> {
    let prefix = match expected {
        UiMediaKind::Png => "data:image/png;base64,",
        UiMediaKind::Svg => "data:image/svg+xml;base64,",
    };
    if src.len() > MAX_MEDIA_DATA_URI_BYTES {
        return Err(format!(
            "media data URI exceeds {MAX_MEDIA_DATA_URI_BYTES} bytes ({} bytes)",
            src.len()
        ));
    }
    let encoded = src.strip_prefix(prefix).ok_or_else(|| match expected {
        UiMediaKind::Png => "image src must be a data:image/png;base64, URI".to_string(),
        UiMediaKind::Svg => "svg src must be a data:image/svg+xml;base64, URI".to_string(),
    })?;
    let bytes = decode_base64(encoded).map_err(|err| format!("invalid media base64: {err}"))?;
    if bytes.len() > MAX_MEDIA_BYTES {
        return Err(format!(
            "media payload exceeds {MAX_MEDIA_BYTES} bytes ({} bytes)",
            bytes.len()
        ));
    }
    match expected {
        UiMediaKind::Png => validate_png_bytes(&bytes)?,
        UiMediaKind::Svg => validate_svg_bytes(&bytes)?,
    }
    Ok(bytes)
}

const PNG_SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];

fn crc32_update(mut crc: u32, bytes: &[u8]) -> u32 {
    for &byte in bytes {
        crc ^= byte as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    crc
}

fn png_crc32(chunk_type: &[u8], data: &[u8]) -> u32 {
    let crc = crc32_update(0xFFFF_FFFF, chunk_type);
    let crc = crc32_update(crc, data);
    !crc
}

/// Validates a PNG payload without decoding image pixels.
pub fn validate_png_bytes(bytes: &[u8]) -> Result<(), String> {
    if bytes.len() > MAX_MEDIA_BYTES {
        return Err(format!(
            "PNG payload exceeds {MAX_MEDIA_BYTES} bytes ({} bytes)",
            bytes.len()
        ));
    }
    if bytes.len() < PNG_SIGNATURE.len() || bytes[..8] != PNG_SIGNATURE {
        return Err("invalid PNG signature".into());
    }
    let mut pos = 8usize;
    let mut seen_ihdr = false;
    let mut seen_idat = false;
    while pos < bytes.len() {
        if bytes.len() - pos < 12 {
            return Err("truncated PNG chunk header".into());
        }
        let length = u32::from_be_bytes(bytes[pos..pos + 4].try_into().unwrap()) as usize;
        let chunk_type = &bytes[pos + 4..pos + 8];
        if !chunk_type.iter().all(|byte| byte.is_ascii_alphabetic()) {
            return Err("invalid PNG chunk type".into());
        }
        let data_start = pos + 8;
        let remaining = bytes.len() - data_start;
        if remaining < 4 || length > remaining - 4 {
            return Err("PNG chunk exceeds payload bounds".into());
        }
        let data = &bytes[data_start..data_start + length];
        let crc_start = data_start + length;
        let expected_crc = u32::from_be_bytes(bytes[crc_start..crc_start + 4].try_into().unwrap());
        let actual_crc = png_crc32(chunk_type, data);
        if actual_crc != expected_crc {
            return Err(format!(
                "PNG chunk {} has invalid CRC32",
                String::from_utf8_lossy(chunk_type)
            ));
        }
        let next = crc_start + 4;
        if !seen_ihdr {
            if chunk_type != b"IHDR" {
                return Err("PNG must start with an IHDR chunk".into());
            }
            if length != 13 {
                return Err("PNG IHDR chunk must be 13 bytes".into());
            }
            let width = u32::from_be_bytes(data[0..4].try_into().unwrap());
            let height = u32::from_be_bytes(data[4..8].try_into().unwrap());
            let bit_depth = data[8];
            let color_type = data[9];
            let compression = data[10];
            let filter = data[11];
            let interlace = data[12];
            if !(1..=MAX_MEDIA_DIMENSION).contains(&width)
                || !(1..=MAX_MEDIA_DIMENSION).contains(&height)
            {
                return Err(format!(
                    "PNG dimensions {width}x{height} must be 1..={MAX_MEDIA_DIMENSION}"
                ));
            }
            let pixels = width as u64 * height as u64;
            if pixels > MAX_MEDIA_PIXELS {
                return Err(format!(
                    "PNG pixel count {pixels} exceeds {MAX_MEDIA_PIXELS}"
                ));
            }
            let valid_depth = match color_type {
                0 => matches!(bit_depth, 1 | 2 | 4 | 8 | 16),
                2 | 4 | 6 => matches!(bit_depth, 8 | 16),
                3 => matches!(bit_depth, 1 | 2 | 4 | 8),
                _ => false,
            };
            if !valid_depth {
                return Err(format!(
                    "invalid PNG bit depth {bit_depth} for color type {color_type}"
                ));
            }
            if compression != 0 || filter != 0 || interlace > 1 {
                return Err("invalid PNG compression, filter or interlace method".into());
            }
            seen_ihdr = true;
        } else if chunk_type == b"IHDR" {
            return Err("duplicate PNG IHDR chunk".into());
        }
        if chunk_type == b"IDAT" {
            seen_idat = true;
        }
        if chunk_type == b"IEND" {
            if length != 0 {
                return Err("PNG IEND chunk must be empty".into());
            }
            if !seen_idat {
                return Err("PNG is missing an IDAT chunk".into());
            }
            if next != bytes.len() {
                return Err("PNG has trailing data after IEND".into());
            }
            return Ok(());
        }
        pos = next;
    }
    Err("PNG is missing an IEND chunk".into())
}

fn contains_svg_root(lower: &str) -> bool {
    let bytes = lower.as_bytes();
    let mut start = 0;
    while let Some(offset) = lower[start..].find("<svg") {
        let index = start + offset;
        let after = index + 4;
        if after >= bytes.len()
            || matches!(bytes[after], b' ' | b'\t' | b'\n' | b'\r' | b'>' | b'/')
        {
            return true;
        }
        start = after;
    }
    false
}

const SVG_FORBIDDEN: [&str; 14] = [
    "<script",
    "</script",
    "javascript:",
    "vbscript:",
    "<!doctype",
    "<!entity",
    "<foreignobject",
    "<iframe",
    "<object",
    "<embed",
    "<image",
    "@import",
    "expression(",
    "data:",
];

fn check_svg_urls(lower: &str) -> Result<(), String> {
    let bytes = lower.as_bytes();
    let mut start = 0;
    while let Some(offset) = lower[start..].find("url(") {
        let index = start + offset;
        let mut cursor = index + 4;
        while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
            cursor += 1;
        }
        if cursor >= bytes.len() || bytes[cursor] != b'#' {
            return Err("SVG url() references must be local #fragment references".into());
        }
        let close = lower[cursor..]
            .find(')')
            .ok_or_else(|| "SVG url() reference is not terminated".to_string())?;
        let target_end = cursor + close;
        let target = &lower[cursor + 1..target_end];
        if target.is_empty()
            || target.bytes().any(|byte| {
                byte.is_ascii_whitespace() || matches!(byte, b'<' | b'>' | b'"' | b'\'')
            })
        {
            return Err("SVG url() must reference a local #fragment".into());
        }
        start = target_end + 1;
    }
    Ok(())
}

fn check_svg_hrefs(lower: &str) -> Result<(), String> {
    let bytes = lower.as_bytes();
    let mut start = 0;
    while let Some(offset) = lower[start..].find("href") {
        let index = start + offset;
        let boundary = index == 0 || {
            let prev = bytes[index - 1];
            !(prev.is_ascii_alphanumeric() || prev == b'_' || prev == b'-')
        };
        if !boundary {
            start = index + 4;
            continue;
        }
        let mut cursor = index + 4;
        while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
            cursor += 1;
        }
        if cursor >= bytes.len() || bytes[cursor] != b'=' {
            start = index + 4;
            continue;
        }
        cursor += 1;
        while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
            cursor += 1;
        }
        if cursor >= bytes.len() {
            return Err("SVG href attribute is missing a value".into());
        }
        let value_start;
        let value_end;
        let quote = bytes[cursor];
        if quote == b'"' || quote == b'\'' {
            value_start = cursor + 1;
            let close = lower[value_start..]
                .find(quote as char)
                .ok_or_else(|| "SVG href attribute has an unterminated quote".to_string())?;
            value_end = value_start + close;
            cursor = value_end + 1;
        } else {
            value_start = cursor;
            while cursor < bytes.len()
                && !bytes[cursor].is_ascii_whitespace()
                && bytes[cursor] != b'>'
            {
                cursor += 1;
            }
            value_end = cursor;
        }
        let value = lower[value_start..value_end].trim();
        if !value.starts_with('#') || value.len() < 2 {
            return Err("SVG href must reference a local #fragment".into());
        }
        start = cursor;
    }
    Ok(())
}

fn check_svg_event_handlers(lower: &str) -> Result<(), String> {
    let bytes = lower.as_bytes();
    let mut index = 0;
    while index + 2 < bytes.len() {
        if bytes[index] == b'o' && bytes[index + 1] == b'n' {
            let boundary = index == 0 || {
                let prev = bytes[index - 1];
                prev.is_ascii_whitespace() || matches!(prev, b'<' | b'/' | b'"' | b'\'' | b':')
            };
            if boundary {
                let mut cursor = index + 2;
                let letters_start = cursor;
                while cursor < bytes.len() && bytes[cursor].is_ascii_alphabetic() {
                    cursor += 1;
                }
                if cursor > letters_start {
                    let mut after_ws = cursor;
                    while after_ws < bytes.len() && bytes[after_ws].is_ascii_whitespace() {
                        after_ws += 1;
                    }
                    if after_ws < bytes.len() && bytes[after_ws] == b'=' {
                        let name = &lower[index..cursor];
                        return Err(format!(
                            "SVG contains forbidden event handler attribute: {name}"
                        ));
                    }
                }
            }
        }
        index += 1;
    }
    Ok(())
}

/// Validates an SVG payload for safe inline rendering.
pub fn validate_svg_bytes(bytes: &[u8]) -> Result<(), String> {
    if bytes.len() > MAX_MEDIA_BYTES {
        return Err(format!(
            "SVG payload exceeds {MAX_MEDIA_BYTES} bytes ({} bytes)",
            bytes.len()
        ));
    }
    let text =
        std::str::from_utf8(bytes).map_err(|_| "SVG payload is not valid UTF-8".to_string())?;
    for ch in text.chars() {
        if ch.is_control() && !matches!(ch, '\n' | '\r' | '\t') {
            return Err("SVG contains a control character".into());
        }
    }
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err("SVG payload is empty".into());
    }
    if !(trimmed.starts_with("<svg") || trimmed.starts_with("<?xml")) {
        return Err("SVG must start with <svg or <?xml".into());
    }
    let lower = trimmed.to_ascii_lowercase();
    if !contains_svg_root(&lower) {
        return Err("SVG is missing an <svg root element".into());
    }
    for forbidden in SVG_FORBIDDEN {
        if lower.contains(forbidden) {
            return Err(format!("SVG contains forbidden content: {forbidden}"));
        }
    }
    check_svg_urls(&lower)?;
    check_svg_hrefs(&lower)?;
    check_svg_event_handlers(&lower)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_png(width: u32, height: u32) -> Vec<u8> {
        fn push_chunk(out: &mut Vec<u8>, chunk_type: &[u8; 4], data: &[u8]) {
            out.extend_from_slice(&(data.len() as u32).to_be_bytes());
            out.extend_from_slice(chunk_type);
            out.extend_from_slice(data);
            out.extend_from_slice(&png_crc32(chunk_type, data).to_be_bytes());
        }
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(&width.to_be_bytes());
        ihdr.extend_from_slice(&height.to_be_bytes());
        ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
        let mut png = Vec::new();
        png.extend_from_slice(&PNG_SIGNATURE);
        push_chunk(&mut png, b"IHDR", &ihdr);
        push_chunk(&mut png, b"IDAT", &[0x78, 0x9c, 0x00]);
        push_chunk(&mut png, b"IEND", &[]);
        png
    }

    #[test]
    fn base64_round_trips_and_rejects_invalid_input() {
        for sample in [
            &b""[..],
            b"f",
            b"fo",
            b"foo",
            b"foob",
            b"fooba",
            b"foobar",
            &[0x00, 0xff, 0x89, 0x50, 0x4e],
        ] {
            let encoded = encode_base64(sample);
            assert_eq!(decode_base64(&encoded).unwrap(), sample);
        }
        assert_eq!(encode_base64(b"foobar"), "Zm9vYmFy");
        assert_eq!(encode_base64(b"foo"), "Zm9v");
        assert_eq!(encode_base64(b"fo"), "Zm8=");
        assert_eq!(encode_base64(b"f"), "Zg==");

        for invalid in [
            "Zg=",
            "Zg",
            "Zg===",
            "=Zg=",
            "Z=g=",
            "Z g==",
            "Zg==\n",
            "\tZg==",
            "Zg==\u{0007}",
            "Zm9v!A==",
            "Zm9v-_==",
            "Zm9vYmFy=",
            "Zg==Zg==",
            "é===",
        ] {
            assert!(
                decode_base64(invalid).is_err(),
                "expected decode_base64 to reject {invalid:?}"
            );
        }
    }

    #[test]
    fn png_data_uri_round_trips_and_validates() {
        let png = sample_png(32, 32);
        let uri = png_data_uri(&png);
        assert!(uri.starts_with("data:image/png;base64,"));
        assert_eq!(decode_media_data_uri(&uri, UiMediaKind::Png).unwrap(), png);

        // Wrong kind / external references are rejected.
        assert!(decode_media_data_uri(&uri, UiMediaKind::Svg).is_err());
        for bad in [
            "http://example.com/a.png",
            "https://example.com/a.png",
            "file:///tmp/a.png",
            "./a.png",
            "/tmp/a.png",
            "data:image/jpeg;base64,AAAA",
            "data:image/png;base64",
            "data:image/png;charset=utf-8;base64,AAAA",
            "data:image/png;base64,!!!!",
            "data:image/png;base64, Zg==",
        ] {
            assert!(
                decode_media_data_uri(bad, UiMediaKind::Png).is_err(),
                "expected data URI rejection for {bad:?}"
            );
        }

        // Oversized data URI is rejected before decoding.
        let huge = format!(
            "data:image/png;base64,{}",
            "A".repeat(MAX_MEDIA_DATA_URI_BYTES)
        );
        assert!(decode_media_data_uri(&huge, UiMediaKind::Png).is_err());
    }

    #[test]
    fn png_validation_rejects_corruption_and_oversize() {
        let good = sample_png(4, 4);
        validate_png_bytes(&good).unwrap();

        // Bad signature.
        let mut bad_sig = good.clone();
        bad_sig[1] = b'X';
        assert!(validate_png_bytes(&bad_sig)
            .unwrap_err()
            .contains("signature"));

        // Corrupted CRC.
        let mut bad_crc = good.clone();
        let last = bad_crc.len();
        bad_crc[last - 5] ^= 0xFF;
        assert!(validate_png_bytes(&bad_crc).is_err());

        // Missing IEND.
        let without_iend = &good[..good.len() - 12];
        assert!(validate_png_bytes(without_iend)
            .unwrap_err()
            .contains("IEND"));

        // Trailing garbage after IEND.
        let mut trailing = good.clone();
        trailing.push(0);
        assert!(validate_png_bytes(&trailing)
            .unwrap_err()
            .contains("trailing"));

        // Truncated chunk.
        assert!(validate_png_bytes(&good[..good.len() - 3]).is_err());

        // Oversize dimensions.
        let wide = sample_png(MAX_MEDIA_DIMENSION + 1, 1);
        assert!(validate_png_bytes(&wide).is_err());
        let tall = sample_png(1, MAX_MEDIA_DIMENSION + 1);
        assert!(validate_png_bytes(&tall).is_err());
        // The largest permitted dimensions sit exactly at MAX_MEDIA_PIXELS.
        validate_png_bytes(&sample_png(4096, 4096)).unwrap();

        // Zero dimensions.
        assert!(validate_png_bytes(&sample_png(0, 1)).is_err());
    }

    #[test]
    fn svg_validation_accepts_simple_svg_and_rejects_unsafe_content() {
        let good = br##"<?xml version="1.0" encoding="UTF-8"?>
<svg xmlns="http://www.w3.org/2000/svg" width="64" height="64" viewBox="0 0 64 64">
  <defs><linearGradient id="g"><stop offset="0" stop-color="#fff"/></linearGradient></defs>
  <rect width="64" height="64" fill="url(#g)" href="#g"/>
  <text x="4" y="20">ok</text>
</svg>"##;
        validate_svg_bytes(good).unwrap();
        let uri = svg_data_uri(good);
        assert_eq!(decode_media_data_uri(&uri, UiMediaKind::Svg).unwrap(), good);
        assert!(decode_media_data_uri(&uri, UiMediaKind::Png).is_err());
        validate_svg_bytes(br#"<svg><rect style="fill:url(#g)"/></svg>"#).unwrap();

        let bad_svgs: &[&str] = &[
            r#"<svg><script>alert(1)</script></svg>"#,
            r#"<svg onload="alert(1)"></svg>"#,
            r#"<svg ONCLICK = "x"></svg>"#,
            r#"<svg><a href="javascript:alert(1)">x</a></svg>"#,
            r#"<svg><a href="https://example.com/x">x</a></svg>"#,
            r#"<svg><use xlink:href="https://example.com/x.svg#a"/></svg>"#,
            r#"<svg><use href="/etc/passwd"/></svg>"#,
            r#"<!DOCTYPE svg><svg></svg>"#,
            r#"<svg><!ENTITY x "y"></svg>"#,
            r##"<svg><image href="#a"/></svg>"##,
            r#"<svg><style>@import url(http://evil);</style></svg>"#,
            r#"<svg style="fill:url(http://evil/x)"></svg>"#,
            r#"<svg><rect style="width:expression(alert(1))"/></svg>"#,
            r#"<svg><rect fill="url( #g )"/></svg>"#,
            r#"<svg><rect style="background:data:image/png;base64,AAAA"/></svg>"#,
            r#"<svg><foreignObject><div/></foreignObject></svg>"#,
            r#"<svg><iframe src="x"/></svg>"#,
            r#"<svg><object data="x"/></svg>"#,
            r#"<svg><embed src="x"/></svg>"#,
            r#"<svg><a href="vbscript:msgbox(1)">x</a></svg>"#,
        ];
        for svg in bad_svgs {
            assert!(
                validate_svg_bytes(svg.as_bytes()).is_err(),
                "expected SVG rejection for {svg}"
            );
        }

        // Not an svg document.
        assert!(validate_svg_bytes(b"<html><body/></html>").is_err());
        assert!(validate_svg_bytes(b"<div><svg></svg></div>").is_err());
        // Invalid UTF-8 and control characters.
        assert!(validate_svg_bytes(&[0xff, 0xfe, b'<']).is_err());
        assert!(validate_svg_bytes(b"<svg>\x07</svg>").is_err());
        // Oversized payload.
        let mut oversized = b"<svg>".to_vec();
        oversized.resize(MAX_MEDIA_BYTES + 1, b' ');
        oversized.extend_from_slice(b"</svg>");
        assert!(validate_svg_bytes(&oversized).is_err());
    }
}
