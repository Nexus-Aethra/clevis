//! Native folder picker used by the Data location settings page.

#[cfg(windows)]
pub(crate) fn pick_folder(title: &str) -> Result<Option<String>, String> {
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, CoUninitialize};
    use windows_sys::Win32::UI::Shell::{
        SHBrowseForFolderW, SHGetPathFromIDListW, BIF_NEWDIALOGSTYLE, BIF_RETURNONLYFSDIRS,
        BROWSEINFOW,
    };

    let initialized = unsafe { CoInitializeEx(null(), 0x2) };
    let title_wide: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
    let mut display_name = [0u16; 260];
    let owner = crate::screenshot_windows::find_own_window().unwrap_or_else(|_| null_mut());
    let browse = BROWSEINFOW {
        hwndOwner: owner,
        pidlRoot: null_mut(),
        pszDisplayName: display_name.as_mut_ptr(),
        lpszTitle: title_wide.as_ptr(),
        ulFlags: BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE,
        lpfn: None,
        lParam: 0,
        iImage: 0,
    };
    let pidl = unsafe { SHBrowseForFolderW(&browse) };
    let result = if pidl.is_null() {
        Ok(None)
    } else {
        let mut path_buffer = [0u16; 260];
        let ok = unsafe { SHGetPathFromIDListW(pidl, path_buffer.as_mut_ptr()) };
        unsafe {
            CoTaskMemFree(pidl.cast());
        }
        if ok == 0 {
            Err("folder picker returned no filesystem path".to_string())
        } else {
            let end = path_buffer
                .iter()
                .position(|&unit| unit == 0)
                .unwrap_or(path_buffer.len());
            Ok(Some(String::from_utf16_lossy(&path_buffer[..end])))
        }
    };
    if initialized >= 0 {
        unsafe {
            CoUninitialize();
        }
    }
    result
}

#[cfg(not(windows))]
pub(crate) fn pick_folder(_title: &str) -> Result<Option<String>, String> {
    Err("native folder picker is not available on this platform".into())
}
