//! Windows notification-area host for `clevis-desktop`: keeps the launcher
//! resident so the default v-kernel window can be reopened and `clevis-host`
//! can be restarted/shut down from the tray menu.

use std::mem::size_of;
use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::atomic::Ordering;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use clevis_platform::locale::system_locale;
use windows_sys::Win32::Foundation::{
    GetLastError, SetLastError, ERROR_ALREADY_EXISTS, HWND, LPARAM, LRESULT, POINT, WPARAM,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
    NOTIFY_ICON_MESSAGE,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyMenu,
    DestroyWindow, DispatchMessageW, FindWindowW, GetCursorPos, GetMessageW, LoadCursorW,
    LoadIconW, LoadImageW, PostMessageW, PostQuitMessage, RegisterClassExW, SetForegroundWindow,
    TrackPopupMenu, TranslateMessage, HICON, IDC_ARROW, IDI_APPLICATION, IMAGE_ICON,
    LR_DEFAULTSIZE, LR_LOADFROMFILE, MF_GRAYED, MF_SEPARATOR, MF_STRING, MSG, TPM_RETURNCMD,
    TPM_RIGHTBUTTON, WM_APP, WM_CONTEXTMENU, WM_DESTROY, WM_LBUTTONDBLCLK, WM_NULL, WM_RBUTTONUP,
    WNDCLASSEXW,
};

use crate::DesktopContext;

const TRAY_WINDOW_CLASS: &str = "ClevisTrayWindow";
const TRAY_WINDOW_TITLE: &str = "Clevis";
const TRAY_MUTEX_NAME: &str = "Local\\ClevisDesktopTray";
const TRAY_ICON_UID: u32 = 1;
const WM_TRAY_ICON: u32 = WM_APP + 1;
const WM_APP_OPEN_WINDOW: u32 = WM_APP + 2;
const MENU_OPEN_STANDARD: u32 = 1;
const MENU_OPEN_COMPACT: u32 = 2;
const MENU_RESTART_HOST: u32 = 3;
const MENU_EXIT: u32 = 4;

static TRAY_CONTEXT: OnceLock<Arc<DesktopContext>> = OnceLock::new();

pub(crate) fn run(ctx: Arc<DesktopContext>, initial_compact: bool) -> Result<(), String> {
    // One resident tray per session. A second launch (e.g. the "Clevis
    // Compact" shortcut) asks the running tray to reopen the window instead of
    // starting a duplicate icon.
    let mutex_name = wide(TRAY_MUTEX_NAME);
    unsafe {
        SetLastError(0);
    }
    let _mutex = unsafe { CreateMutexW(null(), 0, mutex_name.as_ptr()) };
    if _mutex.is_null() {
        return Err(format!("create tray mutex failed: {}", unsafe {
            GetLastError()
        }));
    }
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        let class = wide(TRAY_WINDOW_CLASS);
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let hwnd = unsafe { FindWindowW(class.as_ptr(), null()) };
            if !hwnd.is_null() {
                unsafe {
                    PostMessageW(hwnd, WM_APP_OPEN_WINDOW, usize::from(initial_compact), 0);
                }
                return Ok(());
            }
            if Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        return Ok(());
    }

    let _ = TRAY_CONTEXT.set(Arc::clone(&ctx));
    let (icon, owns_icon) = load_tray_icon(&ctx.install_root);
    let hinstance = unsafe { GetModuleHandleW(null()) };
    let class = wide(TRAY_WINDOW_CLASS);
    let title = wide(TRAY_WINDOW_TITLE);
    let window_class = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        style: 0,
        lpfnWndProc: Some(wnd_proc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: hinstance,
        hIcon: icon,
        hCursor: unsafe { LoadCursorW(null_mut(), IDC_ARROW) },
        hbrBackground: null_mut(),
        lpszMenuName: null(),
        lpszClassName: class.as_ptr(),
        hIconSm: icon,
    };
    if unsafe { RegisterClassExW(&window_class) } == 0 {
        if owns_icon {
            unsafe {
                DestroyIcon(icon);
            }
        }
        return Err(format!("register tray window class failed: {}", unsafe {
            GetLastError()
        }));
    }
    let hwnd = unsafe {
        CreateWindowExW(
            0,
            class.as_ptr(),
            title.as_ptr(),
            0,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            hinstance,
            null(),
        )
    };
    if hwnd.is_null() {
        if owns_icon {
            unsafe {
                DestroyIcon(icon);
            }
        }
        return Err(format!("create tray window failed: {}", unsafe {
            GetLastError()
        }));
    }
    if !shell_notify(hwnd, NIM_ADD, icon) {
        unsafe {
            DestroyWindow(hwnd);
            if owns_icon {
                DestroyIcon(icon);
            }
        }
        return Err(format!("add notification-area icon failed: {}", unsafe {
            GetLastError()
        }));
    }

    ctx.last_compact.store(initial_compact, Ordering::SeqCst);
    if let Err(error) =
        crate::open_window_action(&ctx.host, &ctx.plugin_dir, &ctx.profile, initial_compact)
    {
        remove_tray_icon(hwnd);
        unsafe {
            DestroyWindow(hwnd);
            if owns_icon {
                DestroyIcon(icon);
            }
        }
        return Err(error);
    }

    let mut message: MSG = unsafe { std::mem::zeroed() };
    loop {
        let result = unsafe { GetMessageW(&mut message, null_mut(), 0, 0) };
        if result <= 0 {
            break;
        }
        unsafe {
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
    unsafe {
        DestroyWindow(hwnd);
        if owns_icon {
            DestroyIcon(icon);
        }
    }
    Ok(())
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn load_tray_icon(install_root: &Path) -> (HICON, bool) {
    for relative in ["share/icons/clevis.ico", "share/icons/icons/clevis.ico"] {
        let path = install_root.join(relative);
        if !path.is_file() {
            continue;
        }
        let wide_path = wide(&path.to_string_lossy());
        let handle = unsafe {
            LoadImageW(
                null_mut(),
                wide_path.as_ptr(),
                IMAGE_ICON,
                0,
                0,
                LR_LOADFROMFILE | LR_DEFAULTSIZE,
            )
        };
        if !handle.is_null() {
            return (handle as HICON, true);
        }
    }
    let fallback = unsafe { LoadIconW(null_mut(), IDI_APPLICATION) };
    (fallback, false)
}

fn shell_notify(hwnd: HWND, message: NOTIFY_ICON_MESSAGE, icon: HICON) -> bool {
    let mut data: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
    data.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    data.hWnd = hwnd;
    data.uID = TRAY_ICON_UID;
    if message == NIM_ADD {
        data.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
        data.uCallbackMessage = WM_TRAY_ICON;
        data.hIcon = icon;
        let tooltip = wide(TRAY_WINDOW_TITLE);
        let copy = tooltip.len().min(data.szTip.len());
        data.szTip[..copy].copy_from_slice(&tooltip[..copy]);
    }
    unsafe { Shell_NotifyIconW(message, &data) != 0 }
}

fn remove_tray_icon(hwnd: HWND) {
    shell_notify(hwnd, NIM_DELETE, null_mut());
}

fn use_chinese() -> bool {
    if let Ok(value) = std::env::var("CLEVIS_UI_LANG") {
        let trimmed = value.trim();
        if !trimmed.is_empty() {
            return trimmed.to_ascii_lowercase().starts_with("zh");
        }
    }
    system_locale()
        .map(|locale| locale.to_ascii_lowercase().starts_with("zh"))
        .unwrap_or(false)
}

fn append_menu_item(menu: *mut std::ffi::c_void, flags: u32, id: usize, label: &str) {
    let wide_label = wide(label);
    unsafe {
        AppendMenuW(menu, flags, id, wide_label.as_ptr());
    }
}

fn with_context<F: FnOnce(&DesktopContext) -> Result<(), String>>(action: F) {
    let Some(ctx) = TRAY_CONTEXT.get() else {
        return;
    };
    if let Err(error) = action(ctx) {
        crate::report_action_error("Clevis", &error);
    }
}

fn open_window_from_tray(compact: bool) {
    with_context(|ctx| {
        ctx.last_compact.store(compact, Ordering::SeqCst);
        crate::open_window_action(&ctx.host, &ctx.plugin_dir, &ctx.profile, compact)
    });
}

fn show_context_menu(hwnd: HWND) {
    let Some(ctx) = TRAY_CONTEXT.get() else {
        return;
    };
    let chinese = use_chinese();
    let running = crate::host_running(&ctx.profile);
    let status = if chinese {
        format!("Clevis Host: {}", if running { "运行中" } else { "未运行" })
    } else {
        format!(
            "Clevis Host: {}",
            if running { "running" } else { "stopped" }
        )
    };
    let labels = if chinese {
        [
            "打开主窗口",
            "打开小窗 (900×640)",
            "重启 Clevis Host",
            "退出 Clevis",
        ]
    } else {
        [
            "Open Window",
            "Open Compact Window",
            "Restart Clevis Host",
            "Exit Clevis",
        ]
    };
    let menu = unsafe { CreatePopupMenu() };
    if menu.is_null() {
        return;
    }
    append_menu_item(menu, MF_STRING | MF_GRAYED, 0, &status);
    append_menu_item(menu, MF_SEPARATOR, 0, "");
    append_menu_item(menu, MF_STRING, MENU_OPEN_STANDARD as usize, labels[0]);
    append_menu_item(menu, MF_STRING, MENU_OPEN_COMPACT as usize, labels[1]);
    append_menu_item(menu, MF_SEPARATOR, 0, "");
    append_menu_item(menu, MF_STRING, MENU_RESTART_HOST as usize, labels[2]);
    append_menu_item(menu, MF_STRING, MENU_EXIT as usize, labels[3]);
    let mut point = POINT { x: 0, y: 0 };
    unsafe {
        GetCursorPos(&mut point);
        SetForegroundWindow(hwnd);
        let command = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_RIGHTBUTTON,
            point.x,
            point.y,
            0,
            hwnd,
            null(),
        );
        PostMessageW(hwnd, WM_NULL, 0, 0);
        DestroyMenu(menu);
        match command as u32 {
            MENU_OPEN_STANDARD => open_window_from_tray(false),
            MENU_OPEN_COMPACT => open_window_from_tray(true),
            MENU_RESTART_HOST => with_context(crate::restart_host_action),
            MENU_EXIT => {
                with_context(|ctx| {
                    crate::shutdown_host_action(ctx);
                    Ok(())
                });
                PostQuitMessage(0);
            }
            _ => {}
        }
    }
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_TRAY_ICON => {
            let event = (lparam as u32) & 0xffff;
            match event {
                WM_RBUTTONUP | WM_CONTEXTMENU => show_context_menu(hwnd),
                WM_LBUTTONDBLCLK => open_window_from_tray(false),
                _ => {}
            }
            0
        }
        WM_APP_OPEN_WINDOW => {
            open_window_from_tray(wparam != 0);
            0
        }
        WM_DESTROY => {
            remove_tray_icon(hwnd);
            unsafe {
                PostQuitMessage(0);
            }
            0
        }
        _ => unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
    }
}
