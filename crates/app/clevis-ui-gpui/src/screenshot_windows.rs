use std::cell::RefCell;
use std::mem::size_of;
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::{HWND, LPARAM, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, GetDIBits,
    ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HDC, HGDIOBJ,
};
use windows_sys::Win32::Storage::Xps::PrintWindow;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindowRect, GetWindowThreadProcessId, IsWindowVisible,
};

pub struct Capture {
    pub width: u32,
    pub height: u32,
    pub png: Vec<u8>,
}

thread_local! {
    static CANDIDATES: RefCell<Vec<(isize, i64)>> = const { RefCell::new(Vec::new()) };
}

unsafe extern "system" fn enum_window(hwnd: HWND, lparam: LPARAM) -> i32 {
    let pid = lparam as u32;
    let mut window_pid = 0u32;
    GetWindowThreadProcessId(hwnd, &mut window_pid);
    if window_pid != pid || IsWindowVisible(hwnd) == 0 {
        return 1;
    }
    let mut rect: RECT = std::mem::zeroed();
    if GetWindowRect(hwnd, &mut rect) != 0 {
        let width = (rect.right - rect.left).max(0) as i64;
        let height = (rect.bottom - rect.top).max(0) as i64;
        if width > 0 && height > 0 {
            CANDIDATES.with(|list| list.borrow_mut().push((hwnd as isize, width * height)));
        }
    }
    1
}

pub(crate) fn find_own_window() -> Result<HWND, String> {
    CANDIDATES.with(|list| list.borrow_mut().clear());
    let pid = std::process::id();
    unsafe {
        EnumWindows(Some(enum_window), pid as LPARAM);
    }
    let best = CANDIDATES.with(|list| {
        list.borrow()
            .iter()
            .copied()
            .max_by_key(|(_, area)| *area)
            .map(|(hwnd, _)| hwnd as HWND)
    });
    best.ok_or_else(|| {
        format!("no visible Clevis window found for process {pid}; cannot capture the UI window")
    })
}

fn window_rect(hwnd: HWND) -> Result<(i32, i32), String> {
    let mut rect: RECT = unsafe { std::mem::zeroed() };
    if unsafe { GetWindowRect(hwnd, &mut rect) } == 0 {
        return Err("GetWindowRect failed for Clevis window".into());
    }
    let width = rect.right - rect.left;
    let height = rect.bottom - rect.top;
    if width <= 0 || height <= 0 {
        return Err(format!("Clevis window has invalid size {width}x{height}"));
    }
    Ok((width, height))
}

pub fn window_geometry() -> Result<(u32, u32), String> {
    let hwnd = find_own_window()?;
    let (width, height) = window_rect(hwnd)?;
    Ok((width as u32, height as u32))
}

pub fn capture_window() -> Result<Capture, String> {
    let hwnd = find_own_window()?;
    let (width, height) = window_rect(hwnd)?;
    let screen_dc: HDC = unsafe { GetDC(null_mut()) };
    if screen_dc.is_null() {
        return Err("GetDC(null) failed".into());
    }
    let memory_dc = unsafe { CreateCompatibleDC(screen_dc) };
    if memory_dc.is_null() {
        unsafe {
            ReleaseDC(null_mut(), screen_dc);
        }
        return Err("CreateCompatibleDC failed".into());
    }
    let bitmap = unsafe { CreateCompatibleBitmap(screen_dc, width, height) };
    if bitmap.is_null() {
        unsafe {
            DeleteDC(memory_dc);
            ReleaseDC(null_mut(), screen_dc);
        }
        return Err("CreateCompatibleBitmap failed".into());
    }
    let previous = unsafe { SelectObject(memory_dc, bitmap as HGDIOBJ) };
    // PW_RENDERFULLCONTENT captures GPU/DirectComposition-presented windows.
    let rendered = unsafe { PrintWindow(hwnd, memory_dc, 2) };
    if rendered == 0 {
        unsafe {
            SelectObject(memory_dc, previous);
            DeleteObject(bitmap as HGDIOBJ);
            DeleteDC(memory_dc);
            ReleaseDC(null_mut(), screen_dc);
        }
        return Err("PrintWindow failed for Clevis window".into());
    }
    let mut info: BITMAPINFO = unsafe { std::mem::zeroed() };
    info.bmiHeader = BITMAPINFOHEADER {
        biSize: size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: width,
        biHeight: -height,
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB,
        biSizeImage: 0,
        biXPelsPerMeter: 0,
        biYPelsPerMeter: 0,
        biClrUsed: 0,
        biClrImportant: 0,
    };
    let mut bgra = vec![0u8; (width as usize) * (height as usize) * 4];
    let lines = unsafe {
        GetDIBits(
            memory_dc,
            bitmap,
            0,
            height as u32,
            bgra.as_mut_ptr() as *mut std::ffi::c_void,
            &mut info,
            DIB_RGB_COLORS,
        )
    };
    unsafe {
        SelectObject(memory_dc, previous);
        DeleteObject(bitmap as HGDIOBJ);
        DeleteDC(memory_dc);
        ReleaseDC(null_mut(), screen_dc);
    }
    if lines == 0 {
        return Err("GetDIBits failed for Clevis window".into());
    }
    let mut rgba = Vec::with_capacity(bgra.len());
    for pixel in bgra.chunks_exact(4) {
        rgba.push(pixel[2]);
        rgba.push(pixel[1]);
        rgba.push(pixel[0]);
        rgba.push(255);
    }
    let png = encode_png(width as u32, height as u32, &rgba)?;
    Ok(Capture {
        width: width as u32,
        height: height as u32,
        png,
    })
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
