//! Console encoding helpers.

/// Switch the Windows console to UTF-8 (code page 65001), returning the
/// previous `(output, input)` code pages so the caller can restore them.
/// On non-Windows targets this is a no-op returning `None`.
pub fn enable_utf8_console() -> Option<(u32, u32)> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Console::{
            GetConsoleCP, GetConsoleOutputCP, SetConsoleCP, SetConsoleOutputCP,
        };
        unsafe {
            let old_output = GetConsoleOutputCP();
            let old_input = GetConsoleCP();
            if old_output == 0 && old_input == 0 {
                // No console attached (GUI subsystem / redirected stdio).
                return None;
            }
            if old_output != 65001 {
                let _ = SetConsoleOutputCP(65001);
            }
            if old_input != 65001 && old_input != 0 {
                let _ = SetConsoleCP(65001);
            }
            Some((old_output, old_input))
        }
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// Restore console code pages previously returned by [`enable_utf8_console`].
pub fn restore_console_codepages(previous: Option<(u32, u32)>) {
    #[cfg(windows)]
    if let Some((old_output, old_input)) = previous {
        use windows_sys::Win32::System::Console::{SetConsoleCP, SetConsoleOutputCP};
        unsafe {
            if old_output != 0 {
                let _ = SetConsoleOutputCP(old_output);
            }
            if old_input != 0 {
                let _ = SetConsoleCP(old_input);
            }
        }
    }
    #[cfg(not(windows))]
    {
        let _ = previous;
    }
}
