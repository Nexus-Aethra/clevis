use std::collections::VecDeque;
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{
    AtomEnum, ConnectionExt, GetImageReply, ImageFormat, ImageOrder, MapState,
};
use x11rb::rust_connection::RustConnection;

pub struct Capture {
    pub width: u32,
    pub height: u32,
    pub png: Vec<u8>,
}

pub fn window_geometry() -> Result<(u32, u32), String> {
    let (conn, screen_num) = connect_display()?;
    let root = conn.setup().roots[screen_num].root;
    let window = find_own_window(&conn, root)?;
    let geometry = conn
        .get_geometry(window)
        .map_err(|error| format!("x11 get_geometry: {error}"))?
        .reply()
        .map_err(|error| format!("x11 get_geometry reply: {error}"))?;
    Ok((geometry.width as u32, geometry.height as u32))
}

pub fn capture_window() -> Result<Capture, String> {
    let (conn, screen_num) = connect_display()?;
    let root = conn.setup().roots[screen_num].root;
    let window = find_own_window(&conn, root)?;
    let geometry = conn
        .get_geometry(window)
        .map_err(|error| format!("x11 get_geometry: {error}"))?
        .reply()
        .map_err(|error| format!("x11 get_geometry reply: {error}"))?;
    let width = geometry.width;
    let height = geometry.height;
    if width == 0 || height == 0 {
        return Err("x11 window has zero size".into());
    }
    let reply = conn
        .get_image(ImageFormat::Z_PIXMAP, window, 0, 0, width, height, u32::MAX)
        .map_err(|error| format!("x11 get_image: {error}"))?
        .reply()
        .map_err(|error| format!("x11 get_image reply: {error}"))?;
    let rgba = convert_image(&conn, screen_num, &reply, width, height)?;
    let png = encode_png(width as u32, height as u32, &rgba)?;
    Ok(Capture {
        width: width as u32,
        height: height as u32,
        png,
    })
}

fn connect_display() -> Result<(RustConnection, usize), String> {
    if std::env::var_os("DISPLAY").is_none() {
        return Err(
            "screenshot requires an X11 DISPLAY; native Wayland windows are not supported yet"
                .into(),
        );
    }
    x11rb::connect(None).map_err(|error| {
        format!(
            "connect X11 display: {error}; screenshot requires the UI to run on X11 (unset WAYLAND_DISPLAY to force X11)"
        )
    })
}

fn find_own_window(conn: &RustConnection, root: u32) -> Result<u32, String> {
    let pid = std::process::id();
    let pid_atom = conn
        .intern_atom(false, b"_NET_WM_PID")
        .map_err(|error| format!("x11 intern_atom: {error}"))?
        .reply()
        .map_err(|error| format!("x11 intern_atom reply: {error}"))?
        .atom;
    let mut queue = VecDeque::new();
    queue.push_back((root, 0u8));
    let mut best: Option<(u32, u32)> = None;
    while let Some((window, depth)) = queue.pop_front() {
        if depth > 6 {
            continue;
        }
        if window != root && window_pid(conn, window, pid_atom) == Some(pid) {
            if let Some((width, height)) = viewable_size(conn, window) {
                let area = width as u32 * height as u32;
                if best.map(|(best_area, _)| area > best_area).unwrap_or(true) {
                    best = Some((area, window));
                }
            }
        }
        if let Ok(cookie) = conn.query_tree(window) {
            if let Ok(tree) = cookie.reply() {
                for child in tree.children {
                    queue.push_back((child, depth + 1));
                }
            }
        }
    }
    best.map(|(_, window)| window).ok_or_else(|| {
        format!(
            "no viewable X11 window found for clevis-ui pid {pid}; screenshot requires an X11 window (native Wayland is not supported yet)"
        )
    })
}

fn window_pid(conn: &RustConnection, window: u32, pid_atom: u32) -> Option<u32> {
    let reply = conn
        .get_property(false, window, pid_atom, AtomEnum::CARDINAL, 0, 1)
        .ok()?
        .reply()
        .ok()?;
    if reply.format != 32 {
        return None;
    }
    let pid = reply.value32()?.next();
    pid
}

fn viewable_size(conn: &RustConnection, window: u32) -> Option<(u16, u16)> {
    let attrs = conn.get_window_attributes(window).ok()?.reply().ok()?;
    if attrs.map_state != MapState::VIEWABLE {
        return None;
    }
    let geometry = conn.get_geometry(window).ok()?.reply().ok()?;
    if geometry.width == 0 || geometry.height == 0 {
        return None;
    }
    Some((geometry.width, geometry.height))
}

fn convert_image(
    conn: &RustConnection,
    screen_num: usize,
    reply: &GetImageReply,
    width: u16,
    height: u16,
) -> Result<Vec<u8>, String> {
    let setup = conn.setup();
    let format = setup
        .pixmap_formats
        .iter()
        .find(|format| format.depth == reply.depth)
        .ok_or_else(|| format!("unsupported X11 image depth {}", reply.depth))?;
    let masks = visual_masks(conn, screen_num, reply.visual)?;
    pixels_to_rgba(
        &reply.data,
        width as usize,
        height as usize,
        format.bits_per_pixel,
        format.scanline_pad,
        setup.image_byte_order == ImageOrder::MSB_FIRST,
        masks,
    )
}

fn visual_masks(
    conn: &RustConnection,
    screen_num: usize,
    visual_id: u32,
) -> Result<(u32, u32, u32), String> {
    let root = &conn.setup().roots[screen_num];
    for depth in &root.allowed_depths {
        for visual in &depth.visuals {
            if visual.visual_id == visual_id {
                return Ok((visual.red_mask, visual.green_mask, visual.blue_mask));
            }
        }
    }
    Err(format!("X11 visual {visual_id} not found in screen setup"))
}

fn pixels_to_rgba(
    data: &[u8],
    width: usize,
    height: usize,
    bits_per_pixel: u8,
    scanline_pad: u8,
    msb_first: bool,
    (red_mask, green_mask, blue_mask): (u32, u32, u32),
) -> Result<Vec<u8>, String> {
    let bpp = bits_per_pixel as usize;
    let pad = scanline_pad as usize;
    if bpp == 0 || pad == 0 {
        return Err("invalid X11 pixmap format".into());
    }
    let stride = ((width * bpp + pad - 1) / pad) * pad / 8;
    if data.len() < stride * height {
        return Err(format!(
            "X11 image data too short: expected at least {} bytes, got {}",
            stride * height,
            data.len()
        ));
    }
    let bytes_per_pixel = bpp / 8;
    let mut rgba = Vec::with_capacity(width * height * 4);
    for y in 0..height {
        let row = y * stride;
        for x in 0..width {
            let offset = row + x * bytes_per_pixel;
            let pixel = match bpp {
                32 => {
                    let bytes = [
                        data[offset],
                        data[offset + 1],
                        data[offset + 2],
                        data[offset + 3],
                    ];
                    if msb_first {
                        u32::from_be_bytes(bytes)
                    } else {
                        u32::from_le_bytes(bytes)
                    }
                }
                24 => {
                    let (b0, b1, b2) = (
                        data[offset] as u32,
                        data[offset + 1] as u32,
                        data[offset + 2] as u32,
                    );
                    if msb_first {
                        (b0 << 16) | (b1 << 8) | b2
                    } else {
                        b0 | (b1 << 8) | (b2 << 16)
                    }
                }
                16 => {
                    let bytes = [data[offset], data[offset + 1]];
                    if msb_first {
                        u16::from_be_bytes(bytes) as u32
                    } else {
                        u16::from_le_bytes(bytes) as u32
                    }
                }
                other => return Err(format!("unsupported X11 bits_per_pixel {other}")),
            };
            rgba.push(channel(pixel, red_mask));
            rgba.push(channel(pixel, green_mask));
            rgba.push(channel(pixel, blue_mask));
            rgba.push(255);
        }
    }
    Ok(rgba)
}

fn channel(pixel: u32, mask: u32) -> u8 {
    if mask == 0 {
        return 0;
    }
    let shift = mask.trailing_zeros();
    let width = mask.count_ones();
    let value = (pixel & mask) >> shift;
    if width >= 8 {
        (value >> (width - 8)) as u8
    } else {
        let max = (1u32 << width) - 1;
        ((value * 255 + max / 2) / max) as u8
    }
}

fn encode_png(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>, String> {
    let mut output = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut output, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder
            .write_header()
            .map_err(|error| format!("encode png header: {error}"))?;
        writer
            .write_image_data(rgba)
            .map_err(|error| format!("encode png data: {error}"))?;
        writer
            .finish()
            .map_err(|error| format!("finish png: {error}"))?;
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_lsb_bgrx_pixels() {
        let data = [0x00, 0x00, 0xff, 0x00, 0x10, 0x20, 0x30, 0x00];
        let rgba =
            pixels_to_rgba(&data, 2, 1, 32, 32, false, (0xff0000, 0x00ff00, 0x0000ff)).unwrap();
        assert_eq!(rgba, vec![255, 0, 0, 255, 0x30, 0x20, 0x10, 255]);
    }

    #[test]
    fn converts_msb_rgbx_pixels() {
        let data = [0x00, 0x00, 0x00, 0xff];
        let rgba =
            pixels_to_rgba(&data, 1, 1, 32, 32, true, (0xff0000, 0x00ff00, 0x0000ff)).unwrap();
        assert_eq!(rgba, vec![0, 0, 255, 255]);
    }

    #[test]
    fn handles_row_padding() {
        let data = [0x00, 0xf8, 0x00, 0x00, 0x1f, 0x00, 0x00, 0x00];
        let rgba = pixels_to_rgba(&data, 1, 2, 16, 32, false, (0xf800, 0x07e0, 0x001f)).unwrap();
        assert_eq!(rgba, vec![255, 0, 0, 255, 0, 0, 255, 255]);
    }
}
