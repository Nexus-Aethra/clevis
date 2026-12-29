//! Verified native library loading shared by the host loader and out-of-process
//! workers.
//!
//! [`NativeLibrary::load_verified`] reads the file once, checks its SHA-256
//! digest when an expected hash is supplied, and then loads exactly the bytes
//! that were verified:
//!
//! - On Linux the file is kept open and loaded through `/proc/self/fd/<fd>`,
//!   so a path swap between verification and `dlopen` cannot change the mapped
//!   inode.
//! - On Windows the verified bytes are copied into a fresh private directory
//!   and loaded with `LoadLibraryExW` (`LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR |
//!   LOAD_LIBRARY_SEARCH_DEFAULT_DIRS`). The private copy is removed after the
//!   library is unloaded.

use std::io;
use std::path::Path;

/// Failure modes of [`NativeLibrary::load_verified`].
#[derive(Debug)]
pub enum LibraryError {
    /// The file could not be opened, read or copied.
    Io(io::Error),
    /// The file digest did not match the expected artifact hash.
    HashMismatch { actual: String },
    /// The platform loader rejected the library.
    Load(String),
}

impl std::fmt::Display for LibraryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(error) => write!(f, "{error}"),
            Self::HashMismatch { actual } => write!(f, "artifact hash mismatch (actual {actual})"),
            Self::Load(message) => write!(f, "{message}"),
        }
    }
}

impl std::error::Error for LibraryError {}

/// A loaded native plugin library.
pub struct NativeLibrary {
    library: Option<libloading::Library>,
    #[cfg(unix)]
    _file: Option<std::fs::File>,
    #[cfg(windows)]
    cleanup_dir: Option<std::path::PathBuf>,
}

impl NativeLibrary {
    /// Open `path`, verify its SHA-256 digest (unless `expected_sha256` is
    /// empty) and load the verified bytes as a native library.
    pub fn load_verified(path: &Path, expected_sha256: &str) -> Result<Self, LibraryError> {
        imp::load_verified(path, expected_sha256)
    }

    /// The underlying dynamic library handle. Valid until this value is
    /// dropped.
    pub fn library(&self) -> &libloading::Library {
        self.library.as_ref().expect("native library is loaded")
    }
}

/// Resolve the on-disk path of the native module containing `anchor` (a
/// function pointer from that module). Generic plugin infrastructure uses this
/// so a plugin can re-exec the host binary in plugin-process mode for itself.
pub fn current_module_path(anchor: *const ()) -> Option<std::path::PathBuf> {
    imp::current_module_path(anchor)
}

impl Drop for NativeLibrary {
    fn drop(&mut self) {
        // Unload the library before removing the Windows private copy.
        let library = self.library.take();
        drop(library);
        #[cfg(windows)]
        if let Some(dir) = self.cleanup_dir.take() {
            if let Err(error) = std::fs::remove_dir_all(&dir) {
                eprintln!(
                    "clevis-platform: failed to remove private library copy {}: {error}",
                    dir.display()
                );
            }
        }
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(bytes);
    crate::random::hex_lower(digest.as_slice())
}

#[cfg(unix)]
mod imp {
    use super::*;
    use std::fs::File;
    use std::io::{Read, Seek, SeekFrom};

    pub(super) fn load_verified(
        path: &Path,
        expected_sha256: &str,
    ) -> Result<NativeLibrary, LibraryError> {
        let mut file = File::open(path).map_err(LibraryError::Io)?;
        if !expected_sha256.is_empty() {
            let mut bytes = Vec::new();
            file.read_to_end(&mut bytes).map_err(LibraryError::Io)?;
            let actual = sha256_hex(&bytes);
            if actual != expected_sha256.to_ascii_lowercase() {
                return Err(LibraryError::HashMismatch { actual });
            }
            file.seek(SeekFrom::Start(0)).map_err(LibraryError::Io)?;
        }
        #[cfg(target_os = "linux")]
        let library = unsafe {
            use libloading::os::unix::{Library as UnixLibrary, RTLD_LOCAL, RTLD_NOW};
            use std::os::unix::io::AsRawFd;
            // Resolve through the already-open file descriptor so the bytes
            // that were hashed are the exact inode that dlopen maps.
            let load_path = format!("/proc/self/fd/{}", file.as_raw_fd());
            UnixLibrary::open(Some(&load_path), RTLD_LOCAL | RTLD_NOW)
        }
        .map(libloading::Library::from)
        .map_err(|error| LibraryError::Load(error.to_string()))?;
        #[cfg(not(target_os = "linux"))]
        let library = {
            let _ = &mut file;
            unsafe { crate::fs::open_library(path) }
                .map_err(|error| LibraryError::Load(error.to_string()))?
        };
        Ok(NativeLibrary {
            library: Some(library),
            _file: Some(file),
        })
    }
    pub(super) fn current_module_path(anchor: *const ()) -> Option<std::path::PathBuf> {
        use std::ffi::{CStr, OsStr};
        use std::os::unix::ffi::OsStrExt;
        use std::path::PathBuf;
        if anchor.is_null() {
            return None;
        }
        let mut info: libc::Dl_info = unsafe { std::mem::zeroed() };
        let rc = unsafe { libc::dladdr(anchor.cast::<libc::c_void>(), &mut info) };
        if rc == 0 || info.dli_fname.is_null() {
            return None;
        }
        let bytes = unsafe { CStr::from_ptr(info.dli_fname) }.to_bytes();
        let path = PathBuf::from(OsStr::from_bytes(bytes));
        // Linux verified loading dlopens `/proc/self/fd/<fd>`; resolve that
        // descriptor link to the real artifact path for child processes.
        Some(std::fs::canonicalize(&path).unwrap_or(path))
    }
}

#[cfg(windows)]
mod imp {
    use super::*;
    use std::fs::OpenOptions;
    use std::io::Write;
    use std::path::PathBuf;

    pub(super) fn load_verified(
        path: &Path,
        expected_sha256: &str,
    ) -> Result<NativeLibrary, LibraryError> {
        let bytes = std::fs::read(path).map_err(LibraryError::Io)?;
        if !expected_sha256.is_empty() {
            let actual = sha256_hex(&bytes);
            if actual != expected_sha256.to_ascii_lowercase() {
                return Err(LibraryError::HashMismatch { actual });
            }
        }
        let copy_dir = private_copy_dir()?;
        let file_name = path
            .file_name()
            .map(|name| name.to_os_string())
            .unwrap_or_else(|| "plugin.dll".into());
        let copy_path = copy_dir.join(&file_name);
        let write_result = (|| -> io::Result<()> {
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&copy_path)?;
            file.write_all(&bytes)?;
            file.sync_all()?;
            drop(file);
            crate::fs::restrict_file(&copy_path)?;
            // The host loader searches the package directory next to the main
            // DLL; reproduce that layout so sibling dependencies of the main
            // artifact resolve identically inside the worker. Only the main
            // artifact is covered by the SHA-256 check above.
            copy_sibling_libraries(path, &copy_dir)
        })();
        if let Err(error) = write_result {
            let _ = std::fs::remove_dir_all(&copy_dir);
            return Err(LibraryError::Io(error));
        }
        let library = unsafe { crate::fs::open_library(&copy_path) };
        match library {
            Ok(library) => Ok(NativeLibrary {
                library: Some(library),
                cleanup_dir: Some(copy_dir),
            }),
            Err(error) => {
                let _ = std::fs::remove_dir_all(&copy_dir);
                Err(LibraryError::Load(error.to_string()))
            }
        }
    }

    /// Copy non-primary `.dll` files that sit next to the plugin into the
    /// private load directory, matching `LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR`
    /// dependency resolution used by the in-process host loader.
    fn copy_sibling_libraries(source: &Path, copy_dir: &Path) -> io::Result<()> {
        let Some(main_name) = source.file_name() else {
            return Ok(());
        };
        let Some(parent) = source
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        else {
            return Ok(());
        };
        let entries = match std::fs::read_dir(parent) {
            Ok(entries) => entries,
            Err(_) => return Ok(()),
        };
        for entry in entries.flatten() {
            let entry_path = entry.path();
            if !entry_path.is_file() || entry.file_name() == main_name {
                continue;
            }
            let is_dll = entry_path
                .extension()
                .and_then(|ext| ext.to_str())
                .map(|ext| ext.eq_ignore_ascii_case("dll"))
                .unwrap_or(false);
            if !is_dll {
                continue;
            }
            let destination = copy_dir.join(entry.file_name());
            std::fs::copy(&entry_path, &destination).map_err(|error| {
                io::Error::new(
                    error.kind(),
                    format!("copy sibling library {}: {error}", entry_path.display()),
                )
            })?;
            if let Err(error) = crate::fs::restrict_file(&destination) {
                eprintln!(
                    "clevis-platform: failed to restrict private library copy {}: {error}",
                    destination.display()
                );
            }
        }
        Ok(())
    }

    fn private_copy_dir() -> Result<PathBuf, LibraryError> {
        let root = std::env::temp_dir().join("clevis-plugin-libs");
        crate::fs::ensure_private_dir(&root).map_err(LibraryError::Io)?;
        // Random suffix avoids collisions with crash leftovers after PID reuse.
        let nonce = crate::random::token_hex(8).map_err(LibraryError::Io)?;
        let dir = root.join(format!("{}-{nonce}", std::process::id()));
        crate::fs::ensure_private_dir(&dir).map_err(LibraryError::Io)?;
        Ok(dir)
    }
    pub(super) fn current_module_path(anchor: *const ()) -> Option<std::path::PathBuf> {
        use windows_sys::Win32::System::LibraryLoader::{
            GetModuleFileNameW, GetModuleHandleExW, GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS,
            GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
        };
        if anchor.is_null() {
            return None;
        }
        let mut module = std::ptr::null_mut();
        let flags =
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT;
        let ok = unsafe { GetModuleHandleExW(flags, anchor as *const u16, &mut module) };
        if ok == 0 || module.is_null() {
            return None;
        }
        let mut buf = vec![0u16; 32768];
        let len =
            unsafe { GetModuleFileNameW(module, buf.as_mut_ptr(), buf.len() as u32) } as usize;
        if len == 0 || len >= buf.len() {
            return None;
        }
        Some(PathBuf::from(String::from_utf16_lossy(&buf[..len])))
    }
}

#[cfg(not(any(unix, windows)))]
mod imp {
    use super::*;

    pub(super) fn load_verified(
        _path: &Path,
        _expected_sha256: &str,
    ) -> Result<NativeLibrary, LibraryError> {
        Err(LibraryError::Load(
            "native plugin loading is unsupported on this target".into(),
        ))
    }
    pub(super) fn current_module_path(_anchor: *const ()) -> Option<std::path::PathBuf> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn temp_path(tag: &str) -> PathBuf {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let unique = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "clevis-platform-library-{tag}-{}-{unique}.bin",
            std::process::id()
        ))
    }

    #[test]
    fn current_module_path_resolves_the_current_test_binary() {
        fn anchor() {}
        let path = current_module_path(anchor as *const ())
            .expect("current module path should resolve for the test binary");
        assert!(path.exists(), "resolved module path should exist: {path:?}");
        assert!(path.file_name().is_some());
    }

    #[test]
    fn missing_library_is_an_io_error() {
        let path = temp_path("missing");
        let error = NativeLibrary::load_verified(&path, "")
            .err()
            .expect("missing library must fail");
        assert!(matches!(error, LibraryError::Io(_)));
    }

    #[test]
    fn hash_mismatch_is_reported_before_loading() {
        let path = temp_path("hash");
        std::fs::write(&path, b"not a real library").unwrap();
        let error = NativeLibrary::load_verified(&path, &"0".repeat(64))
            .err()
            .expect("hash mismatch must fail");
        assert!(matches!(error, LibraryError::HashMismatch { .. }));
        let _ = std::fs::remove_file(&path);
    }

    #[cfg(windows)]
    fn private_copy_entries() -> Vec<String> {
        let root = std::env::temp_dir().join("clevis-plugin-libs");
        let mut names: Vec<String> = std::fs::read_dir(&root)
            .map(|entries| {
                entries
                    .flatten()
                    .map(|entry| entry.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        names.sort();
        names
    }

    #[test]
    fn invalid_library_cleans_up_private_copy() {
        let path = temp_path("invalid");
        std::fs::write(&path, b"not a real library").unwrap();
        #[cfg(windows)]
        let before = private_copy_entries();
        let error = NativeLibrary::load_verified(&path, "")
            .err()
            .expect("invalid library must fail");
        assert!(matches!(error, LibraryError::Load(_)));
        let _ = std::fs::remove_file(&path);
        #[cfg(windows)]
        assert_eq!(
            private_copy_entries(),
            before,
            "failed load must not leave a private copy behind"
        );
    }
}
