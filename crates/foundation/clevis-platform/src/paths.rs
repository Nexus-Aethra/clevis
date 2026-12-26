//! Platform-specific default paths and environment discovery.

use std::path::{Path, PathBuf};

/// Default base directory for host-managed state.
///
/// On Unix this remains the current directory for backward compatibility. On
/// Windows it is `%LOCALAPPDATA%\Clevis` so shortcuts and startup entries never
/// depend on an arbitrary working directory.
pub fn default_base_dir() -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(local) = std::env::var_os("LOCALAPPDATA").filter(|value| !value.is_empty()) {
            return PathBuf::from(local).join("Clevis");
        }
    }
    PathBuf::from(".")
}

/// Auto-discovered default config file. Unix keeps looking for `clevis.conf`
/// in the current directory; Windows uses `%APPDATA%\Clevis\clevis.conf`.
pub fn default_config_file() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        let appdata = std::env::var_os("APPDATA").filter(|value| !value.is_empty())?;
        Some(PathBuf::from(appdata).join("Clevis").join("clevis.conf"))
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// Default data directory under the host base directory.
pub fn default_data_dir(base_dir: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        base_dir.join("data")
    }
    #[cfg(not(windows))]
    {
        base_dir.join(".clevis-data")
    }
}

/// Default autostart record directory.
///
/// Windows matches the NSIS installer (`%APPDATA%\Clevis\autostart`). Unix
/// keeps `<data_dir>/autostart`.
pub fn default_autostart_dir(data_dir: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(appdata) = std::env::var_os("APPDATA").filter(|value| !value.is_empty()) {
            return PathBuf::from(appdata).join("Clevis").join("autostart");
        }
    }
    data_dir.join("autostart")
}

/// Default control endpoint owned by a host with the given base directory.
pub fn default_control_socket(base_dir: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        base_dir.join("run").join("control.sock")
    }
    #[cfg(not(windows))]
    {
        base_dir.join(".clevis-control.sock")
    }
}

/// Default control endpoint used by CLI/UI clients when `--socket` is omitted.
pub fn default_cli_control_socket() -> PathBuf {
    #[cfg(windows)]
    {
        default_control_socket(&default_base_dir())
    }
    #[cfg(not(windows))]
    {
        PathBuf::from(".clevis-control.sock")
    }
}

/// Platform-native per-user autostart directory when one has a conventional
/// location. Unix packaging keeps its XDG fallback logic.
pub fn user_autostart_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        let appdata = std::env::var_os("APPDATA").filter(|value| !value.is_empty())?;
        Some(PathBuf::from(appdata).join("Clevis").join("autostart"))
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// File name for a CLI/helper binary (adds `.exe` on Windows).
pub fn executable_file_name(stem: &str) -> String {
    format!("{stem}{}", std::env::consts::EXE_SUFFIX)
}

/// File name of the Clevis CLI binary next to the host executable.
pub fn clevis_binary_name() -> String {
    executable_file_name("clevis")
}

/// True when the current process can show a desktop window.
///
/// Unix checks `DISPLAY`/`WAYLAND_DISPLAY`. Windows checks that the process is
/// attached to a visible window station (services in session 0 are not).
pub fn desktop_session_available() -> bool {
    #[cfg(any(unix, target_os = "macos"))]
    {
        std::env::var_os("DISPLAY")
            .map(|value| !value.is_empty())
            .unwrap_or(false)
            || std::env::var_os("WAYLAND_DISPLAY")
                .map(|value| !value.is_empty())
                .unwrap_or(false)
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::StationsAndDesktops::{
            GetProcessWindowStation, GetUserObjectInformationW, UOI_FLAGS, USEROBJECTFLAGS,
        };
        use windows_sys::Win32::UI::WindowsAndMessaging::WSF_VISIBLE;
        unsafe {
            let station = GetProcessWindowStation();
            if station.is_null() {
                return false;
            }
            let mut flags: USEROBJECTFLAGS = std::mem::zeroed();
            let mut needed = 0u32;
            if GetUserObjectInformationW(
                station,
                UOI_FLAGS,
                (&mut flags as *mut USEROBJECTFLAGS).cast(),
                std::mem::size_of::<USEROBJECTFLAGS>() as u32,
                &mut needed,
            ) == 0
            {
                return false;
            }
            (flags.dwFlags & WSF_VISIBLE as u32) != 0
        }
    }
    #[cfg(not(any(unix, target_os = "macos", windows)))]
    {
        false
    }
}

/// Rust target triple for the running binary, used in artifact provenance.
#[allow(unreachable_code)]
pub fn host_target_triple() -> String {
    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
    {
        return "x86_64-pc-windows-msvc".into();
    }
    #[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "gnu"))]
    {
        return "x86_64-pc-windows-gnu".into();
    }
    #[cfg(all(target_os = "windows", target_arch = "aarch64", target_env = "msvc"))]
    {
        return "aarch64-pc-windows-msvc".into();
    }
    #[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
    {
        return "x86_64-unknown-linux-gnu".into();
    }
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        return "aarch64-apple-darwin".into();
    }
    #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
    {
        return "x86_64-apple-darwin".into();
    }
    format!("{}-{}", std::env::consts::ARCH, std::env::consts::OS)
}

/// Locate an executable on `PATH` without invoking a shell.
///
/// On Windows `PATHEXT` is honored so `npm` resolves to `npm.cmd` when only
/// the batch shim is installed.
pub fn find_program(name: &str) -> Option<PathBuf> {
    if name.trim().is_empty() {
        return None;
    }
    let has_separator = name.contains('/') || (cfg!(windows) && name.contains('\\'));
    if has_separator || Path::new(name).is_absolute() {
        let candidate = PathBuf::from(name);
        return candidate.is_file().then_some(candidate);
    }
    let path = std::env::var_os("PATH")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for dir in std::env::split_paths(&path) {
            let candidate = dir.join(name);
            if let Ok(metadata) = std::fs::metadata(&candidate) {
                if metadata.is_file() && metadata.permissions().mode() & 0o111 != 0 {
                    return Some(candidate);
                }
            }
        }
        None
    }
    #[cfg(windows)]
    {
        let extensions: Vec<String> = if Path::new(name).extension().is_some() {
            vec![String::new()]
        } else {
            let pathext = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into());
            let mut values = vec![String::new()];
            values.extend(
                pathext
                    .split(';')
                    .map(|ext| ext.trim().to_string())
                    .filter(|ext| !ext.is_empty()),
            );
            values
        };
        for dir in std::env::split_paths(&path) {
            for extension in &extensions {
                let file_name = if extension.is_empty() {
                    name.to_string()
                } else if name
                    .to_ascii_lowercase()
                    .ends_with(&extension.to_ascii_lowercase())
                {
                    name.to_string()
                } else {
                    format!("{name}{extension}")
                };
                let candidate = dir.join(&file_name);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
        None
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = path;
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn executable_names_use_platform_suffix() {
        #[cfg(windows)]
        assert_eq!(clevis_binary_name(), "clevis.exe");
        #[cfg(not(windows))]
        assert_eq!(clevis_binary_name(), "clevis");
    }

    #[test]
    fn target_triple_is_non_empty() {
        assert!(host_target_triple().contains('-'));
    }

    #[test]
    fn find_program_locates_shell_or_cmd() {
        #[cfg(unix)]
        assert!(find_program("sh").is_some());
        #[cfg(windows)]
        assert!(find_program("cmd").is_some());
        assert!(find_program("clevis-definitely-missing-binary").is_none());
    }
}
