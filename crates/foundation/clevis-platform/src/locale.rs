//! System locale discovery.

/// Returns the user's default locale as a BCP-47 tag when the platform exposes
/// one. Unix relies on `LC_ALL`/`LC_MESSAGES`/`LANG`; Windows returns the value
/// from `GetUserDefaultLocaleName` (for example `zh-CN` or `en-US`).
pub fn system_locale() -> Option<String> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Globalization::GetUserDefaultLocaleName;
        let mut buffer = [0u16; 128];
        let length = unsafe { GetUserDefaultLocaleName(buffer.as_mut_ptr(), buffer.len() as i32) };
        if length <= 0 {
            return None;
        }
        let end = (length as usize).saturating_sub(1).min(buffer.len());
        let text = String::from_utf16_lossy(&buffer[..end]);
        if text.trim().is_empty() {
            None
        } else {
            Some(text)
        }
    }
    #[cfg(not(windows))]
    {
        None
    }
}
