pub struct Capture {
    pub width: u32,
    pub height: u32,
    pub png: Vec<u8>,
}

pub fn window_geometry() -> Result<(u32, u32), String> {
    Err("window geometry capture is not implemented on this platform yet".into())
}

pub fn capture_window() -> Result<Capture, String> {
    Err("window screenshot capture is not implemented on this platform yet".into())
}
