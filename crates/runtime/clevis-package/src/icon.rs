use flate2::{write::ZlibEncoder, Compression};
use std::io::Write;

pub fn validate_png(bytes: &[u8]) -> Result<(), String> {
    let signature: [u8; 8] = [137, 80, 78, 71, 13, 10, 26, 10];
    if bytes.len() < 33 || !bytes.starts_with(&signature) || &bytes[12..16] != b"IHDR" {
        return Err("icon must be a valid PNG".to_string());
    }
    if bytes.len() > 512 * 1024 {
        return Err("icon PNG exceeds 512 KiB".to_string());
    }
    Ok(())
}

pub fn default_icon_png() -> Vec<u8> {
    let width = 64usize;
    let height = 64usize;
    let mut raw = Vec::with_capacity((width * 4 + 1) * height);
    for y in 0..height {
        raw.push(0);
        for x in 0..width {
            raw.extend_from_slice(&pixel(x, y));
        }
    }
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(&raw).expect("zlib icon encode");
    let compressed = encoder.finish().expect("zlib icon finish");
    let mut out = Vec::new();
    out.extend_from_slice(&[137, 80, 78, 71, 13, 10, 26, 10]);
    chunk(&mut out, b"IHDR", &ihdr(width, height));
    chunk(&mut out, b"IDAT", &compressed);
    chunk(&mut out, b"IEND", &[]);
    out
}

fn ihdr(width: usize, height: usize) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&(width as u32).to_be_bytes());
    out.extend_from_slice(&(height as u32).to_be_bytes());
    out.extend_from_slice(&[8, 6, 0, 0, 0]);
    out
}

fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    out.extend_from_slice(&crc32(kind, data).to_be_bytes());
}

fn crc32(kind: &[u8; 4], data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for byte in kind.iter().chain(data.iter()) {
        crc ^= *byte as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    !crc
}

fn pixel(x: usize, y: usize) -> [u8; 4] {
    let dx = x as f32 - 31.5;
    let dy = y as f32 - 31.5;
    if dx.abs() > 29.5 || dy.abs() > 29.5 || (dx.abs() - 25.0).max(dy.abs() - 25.0) > 5.0 {
        return [0, 0, 0, 0];
    }
    let border = (dx.abs() - 25.0).max(dy.abs() - 25.0) > 2.0;
    if border {
        return [34, 211, 238, 255];
    }
    let glyph = [
        "01110", "10001", "10000", "10000", "10000", "10001", "01110",
    ];
    let gx = x as isize - 22;
    let gy = y as isize - 18;
    if gx >= 0 && gy >= 0 && gx < 20 && gy < 28 {
        let col = (gx / 4) as usize;
        let row = (gy / 4) as usize;
        if glyph[row].as_bytes()[col] == b'1' {
            return [255, 255, 255, 255];
        }
    }
    [17, 24, 39, 255]
}

pub fn png_to_ico(png: &[u8]) -> Result<Vec<u8>, String> {
    validate_png(png)?;
    if png.len() > u32::MAX as usize {
        return Err("icon PNG is too large".to_string());
    }
    let width = u32::from_be_bytes([png[16], png[17], png[18], png[19]]);
    let height = u32::from_be_bytes([png[20], png[21], png[22], png[23]]);
    if width == 0 || height == 0 || width > 256 || height > 256 {
        return Err("ICO source PNG must be between 1 and 256 pixels".to_string());
    }
    let mut out = Vec::with_capacity(22 + png.len());
    out.extend_from_slice(&[0, 0]);
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.push(if width >= 256 { 0 } else { width as u8 });
    out.push(if height >= 256 { 0 } else { height as u8 });
    out.extend_from_slice(&[0, 0]);
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&32u16.to_le_bytes());
    out.extend_from_slice(&(png.len() as u32).to_le_bytes());
    out.extend_from_slice(&22u32.to_le_bytes());
    out.extend_from_slice(png);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_png_and_ico_have_valid_containers() {
        let png = default_icon_png();
        validate_png(&png).unwrap();
        let ico = png_to_ico(&png).unwrap();
        assert_eq!(&ico[..4], &[0, 0, 1, 0]);
        assert_eq!(&ico[22..30], &[137, 80, 78, 71, 13, 10, 26, 10]);
    }
}
