//! Filesystem and dynamic-library helpers with identical semantics on Unix and Windows.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
#[cfg(windows)]
use std::time::Duration;

/// Prefix used by the platform for shared libraries (`lib` on Unix, empty on Windows).
pub fn dynamic_library_prefix() -> &'static str {
    std::env::consts::DLL_PREFIX
}

/// Suffix used by the platform for shared libraries (`.so`, `.dylib`, `.dll`).
pub fn dynamic_library_suffix() -> &'static str {
    std::env::consts::DLL_SUFFIX
}

/// File name for a cdylib crate stem, e.g. `clevis_plugin_a` ->
/// `libclevis_plugin_a.so` on Linux and `clevis_plugin_a.dll` on Windows.
pub fn dynamic_library_filename(stem: &str) -> String {
    format!(
        "{}{}{}",
        dynamic_library_prefix(),
        stem,
        dynamic_library_suffix()
    )
}

/// Returns true when `path` has the platform's dynamic-library extension.
/// Extension matching is ASCII case-insensitive on every platform because
/// Windows package files commonly use `.DLL`.
pub fn is_dynamic_library(path: &Path) -> bool {
    let suffix = dynamic_library_suffix()
        .trim_start_matches('.')
        .to_ascii_lowercase();
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_ascii_lowercase() == suffix)
        .unwrap_or(false)
}

/// Fill `buf` with cryptographically secure random bytes from the OS CSPRNG.
pub fn fill_random(buf: &mut [u8]) -> io::Result<()> {
    crate::random::fill(buf)
}

/// Load a plugin shared library with the platform's secure loading flags.
///
/// On Unix this uses `RTLD_LOCAL | RTLD_NOW`. On Windows the path is made
/// absolute and loaded through `LoadLibraryExW` with
/// `LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS`, so
/// dependencies next to the plugin are found without consulting the current
/// working directory or `PATH`.
pub unsafe fn open_library(path: &Path) -> Result<libloading::Library, libloading::Error> {
    #[cfg(unix)]
    {
        use libloading::os::unix::{Library, RTLD_LOCAL, RTLD_NOW};
        Library::open(Some(path), RTLD_LOCAL | RTLD_NOW).map(Into::into)
    }
    #[cfg(windows)]
    {
        use libloading::os::windows::{
            Library, LOAD_LIBRARY_SEARCH_DEFAULT_DIRS, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR,
        };
        // Keep bare file names (e.g. `kernel32.dll`) unqualified so the
        // loader's default search order resolves system libraries; only
        // paths carrying a directory component are absolutized, which is what
        // makes `LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR` anchor next to the plugin.
        let has_directory = path
            .parent()
            .map(|parent| !parent.as_os_str().is_empty())
            .unwrap_or(false);
        let absolute = if has_directory {
            std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
        } else {
            path.to_path_buf()
        };
        let load_path = strip_verbatim_prefix(&absolute);
        Library::load_with_flags(
            &load_path,
            LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS,
        )
        .map(Into::into)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = path;
        Err(libloading::Error::DlOpenUnknown)
    }
}

/// Remove a Windows `\\?\` verbatim prefix when the path is a normal drive path,
/// converting `\\?\UNC\server\share` back to `\\server\share`. On non-Windows
/// platforms this is a no-op.
pub fn strip_verbatim_prefix(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        use std::ffi::OsString;
        use std::os::windows::ffi::{OsStrExt, OsStringExt};
        let wide: Vec<u16> = path.as_os_str().encode_wide().collect();
        let prefix = ['\\' as u16, '\\' as u16, '?' as u16, '\\' as u16];
        if wide.len() >= 4 && wide[..4] == prefix {
            let unc = ['u' as u16, 'n' as u16, 'c' as u16, '\\' as u16];
            if wide.len() >= 8
                && wide[4..8]
                    .iter()
                    .zip(unc)
                    .all(|(actual, expected)| (*actual | 0x20) == expected)
            {
                let mut out = vec!['\\' as u16, '\\' as u16];
                out.extend_from_slice(&wide[8..]);
                return PathBuf::from(OsString::from_wide(&out));
            }
            if wide.len() >= 7 && wide[5] == ':' as u16 && wide[6] == '\\' as u16 {
                return PathBuf::from(OsString::from_wide(&wide[4..]));
            }
        }
        path.to_path_buf()
    }
    #[cfg(not(windows))]
    {
        path.to_path_buf()
    }
}

/// Absolute, display-friendly path with any Windows verbatim prefix removed.
pub fn absolute_display(path: &Path) -> String {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    };
    let canonical = fs::canonicalize(&absolute).unwrap_or(absolute);
    strip_verbatim_prefix(&canonical)
        .to_string_lossy()
        .into_owned()
}

/// Restrict an existing file to the current user on Windows (explicit protected
/// DACL granting the current user and SYSTEM only) and `0600` on Unix.
pub fn restrict_file(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))
    }
    #[cfg(windows)]
    {
        apply_private_dacl(path, false)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = path;
        Ok(())
    }
}

/// Restrict an existing directory to the current user on Windows (explicit
/// protected DACL) and `0700` on Unix.
pub fn restrict_dir(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))
    }
    #[cfg(windows)]
    {
        apply_private_dacl(path, true)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = path;
        Ok(())
    }
}

/// Ensure `dir` exists and is private to the current user.
pub fn ensure_private_dir(dir: &Path) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    restrict_dir(dir)
}

/// Open a private file for writing. With `create_new` the call fails if the
/// file already exists (useful for temporary files); otherwise it truncates.
pub fn open_private_file(path: &Path, create_new: bool) -> io::Result<File> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            ensure_private_dir(parent)?;
        }
    }
    let mut options = OpenOptions::new();
    options.write(true).create(true);
    if create_new {
        options.create_new(true);
    } else {
        options.truncate(true);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options.open(path)?;
    restrict_file(path)?;
    Ok(file)
}

/// Atomically write `bytes` to `path` through a private temporary file in the
/// same directory. The temporary file is synced and renamed over `path`.
pub fn write_private_file(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let explicit_parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty());
    if let Some(parent) = explicit_parent {
        ensure_private_dir(parent)?;
    }
    let parent = explicit_parent.unwrap_or_else(|| Path::new("."));
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "path has no UTF-8 file name")
        })?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let temp = parent.join(format!(".{file_name}.tmp-{}-{stamp}", std::process::id()));
    let result = (|| -> io::Result<()> {
        let mut file = open_private_file(&temp, true)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        replace_file(&temp, path)?;
        restrict_file(path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

/// Atomic rename that replaces an existing file on all platforms. On Windows
/// transient sharing violations (antivirus/indexer/external readers) are
/// retried briefly before giving up.
pub fn replace_file(temp: &Path, target: &Path) -> io::Result<()> {
    #[cfg(not(windows))]
    {
        fs::rename(temp, target)
    }
    #[cfg(windows)]
    {
        let mut attempts = 0;
        loop {
            match fs::rename(temp, target) {
                Ok(()) => return Ok(()),
                Err(error) => {
                    let retryable = matches!(error.raw_os_error(), Some(5) | Some(32) | Some(33));
                    if retryable && attempts < 10 {
                        attempts += 1;
                        std::thread::sleep(Duration::from_millis(20 * attempts));
                        continue;
                    }
                    return Err(error);
                }
            }
        }
    }
}

/// Returns true when a stored, relative path string lives under the
/// host-managed `.clevis-packages` directory. Both `/` and `\` separators are
/// accepted so records written on another platform remain usable.
pub fn is_managed_package_path(stored: &str) -> bool {
    let normalized = stored.replace('\\', "/");
    let normalized = normalized.strip_prefix("./").unwrap_or(&normalized);
    normalized == ".clevis-packages" || normalized.starts_with(".clevis-packages/")
}

/// Store a relative path with forward slashes so records are portable between
/// Unix and Windows.
pub fn portable_path_string(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// String SID (`S-1-5-...`) of the user running the current process.
#[cfg(windows)]
pub(crate) fn current_user_sid_string() -> io::Result<String> {
    use windows_sys::core::PWSTR;
    use windows_sys::Win32::Foundation::{CloseHandle, LocalFree};
    use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows_sys::Win32::Security::{GetTokenInformation, TokenUser, TOKEN_QUERY, TOKEN_USER};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    unsafe {
        let mut token = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut needed = 0u32;
        let _ = GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut needed);
        if needed == 0 {
            CloseHandle(token);
            return Err(io::Error::other(
                "GetTokenInformation returned no token user data",
            ));
        }
        let words = (needed as usize).div_ceil(std::mem::size_of::<usize>());
        let mut buffer: Vec<usize> = vec![0; words.max(1)];
        let ok = GetTokenInformation(
            token,
            TokenUser,
            buffer.as_mut_ptr().cast(),
            needed,
            &mut needed,
        );
        if ok == 0 {
            let error = io::Error::last_os_error();
            CloseHandle(token);
            return Err(error);
        }
        let token_user = &*(buffer.as_ptr() as *const TOKEN_USER);
        let mut sid_text: PWSTR = std::ptr::null_mut();
        if ConvertSidToStringSidW(token_user.User.Sid, &mut sid_text) == 0 {
            let error = io::Error::last_os_error();
            CloseHandle(token);
            return Err(error);
        }
        let mut length = 0usize;
        while *sid_text.add(length) != 0 {
            length += 1;
        }
        let sid = String::from_utf16_lossy(std::slice::from_raw_parts(sid_text, length));
        LocalFree(sid_text.cast());
        CloseHandle(token);
        Ok(sid)
    }
}

#[cfg(windows)]
fn apply_private_dacl(path: &Path, inherit_to_children: bool) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Authorization::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, SetNamedSecurityInfoW,
        SDDL_REVISION_1, SE_FILE_OBJECT,
    };
    use windows_sys::Win32::Security::{
        GetSecurityDescriptorDacl, ACL, DACL_SECURITY_INFORMATION,
        PROTECTED_DACL_SECURITY_INFORMATION,
    };

    let sid = current_user_sid_string()?;

    // Directory ACEs must be inheritable (OI/CI); otherwise changing the
    // directory DACL strips inherited access from existing children and new
    // files cannot be opened by the current user.
    let flags = if inherit_to_children { "OICI" } else { "" };
    let sddl = format!("D:P(A;{flags};FA;;;{sid})(A;{flags};FA;;;SY)");
    let sddl_wide: Vec<u16> = sddl.encode_utf16().chain(Some(0)).collect();
    let mut security_descriptor = std::ptr::null_mut();
    unsafe {
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl_wide.as_ptr(),
            SDDL_REVISION_1,
            &mut security_descriptor,
            std::ptr::null_mut(),
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        let result = (|| -> io::Result<()> {
            let mut present = 0;
            let mut dacl: *mut ACL = std::ptr::null_mut();
            let mut defaulted = 0;
            if GetSecurityDescriptorDacl(
                security_descriptor,
                &mut present,
                &mut dacl,
                &mut defaulted,
            ) == 0
            {
                return Err(io::Error::last_os_error());
            }
            if present == 0 || dacl.is_null() {
                return Err(io::Error::other("private DACL conversion returned no DACL"));
            }
            let path_wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
            let status = SetNamedSecurityInfoW(
                path_wide.as_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                dacl,
                std::ptr::null_mut(),
            );
            if status != 0 {
                return Err(io::Error::from_raw_os_error(status as i32));
            }
            Ok(())
        })();
        LocalFree(security_descriptor.cast());
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dynamic_library_names_match_platform() {
        let name = dynamic_library_filename("clevis_plugin_a");
        #[cfg(target_os = "windows")]
        assert_eq!(name, "clevis_plugin_a.dll");
        #[cfg(target_os = "macos")]
        assert_eq!(name, "libclevis_plugin_a.dylib");
        #[cfg(all(unix, not(target_os = "macos")))]
        assert_eq!(name, "libclevis_plugin_a.so");
        assert!(is_dynamic_library(Path::new(&name)));
        assert!(is_dynamic_library(Path::new(&name.to_ascii_uppercase())));
        assert!(!is_dynamic_library(Path::new("plugin.txt")));
    }

    #[test]
    fn managed_package_path_accepts_both_separators() {
        assert!(is_managed_package_path(
            ".clevis-packages/sys/a/plugin.clevis"
        ));
        assert!(is_managed_package_path(
            ".clevis-packages\\sys\\a\\plugin.dll"
        ));
        assert!(is_managed_package_path("./.clevis-packages/a"));
        assert!(!is_managed_package_path("plugins/sys/a"));
        assert!(!is_managed_package_path(".clevis-packages-evil/a"));
    }

    #[test]
    fn private_file_write_and_replace_works() {
        let dir = std::env::temp_dir().join(format!(
            "clevis-platform-fs-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let existing = dir.join("existing.txt");
        fs::write(&existing, b"existing").unwrap();
        ensure_private_dir(&dir).unwrap();
        assert_eq!(fs::read(&existing).unwrap(), b"existing");
        let path = dir.join("secret.txt");
        write_private_file(&path, b"first").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"first");
        write_private_file(&path, b"second").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"second");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
            assert_eq!(
                fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
                0o700
            );
        }
        let _ = fs::remove_dir_all(&dir);
    }
}
