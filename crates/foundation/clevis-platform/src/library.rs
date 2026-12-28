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

impl Drop for NativeLibrary {
    fn drop(&mut self) {
        // Unload the library before removing the Windows private copy.
        let library = self.library.take();
        drop(library);
        #[cfg(windows)]
        if let Some(dir) = self.cleanup_dir.take() {
            let _ = std::fs::remove_dir_all(dir);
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
}

#[cfg(windows)]
mod imp {
    use super::*;
    use std::fs::OpenOptions;
    use std::io::Write;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_COPY: AtomicU64 = AtomicU64::new(1);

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
            crate::fs::restrict_file(&copy_path)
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

    fn private_copy_dir() -> Result<PathBuf, LibraryError> {
        let nonce = NEXT_COPY.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join("clevis-worker-libs");
        crate::fs::ensure_private_dir(&root).map_err(LibraryError::Io)?;
        let dir = root.join(format!("{}-{nonce}", std::process::id()));
        crate::fs::ensure_private_dir(&dir).map_err(LibraryError::Io)?;
        Ok(dir)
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
}