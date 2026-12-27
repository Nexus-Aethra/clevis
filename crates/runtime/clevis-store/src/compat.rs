//! Platform compatibility helpers for the crash-safe store.
//!
//! On Unix the store uses `flock` advisory locks and the POSIX `0600` file
//! mode. The Windows compatibility build keeps the same on-disk layout and
//! relies on the in-process `Mutex` plus ACL-private data directories
//! (see `clevis-platform`), but does not enforce cross-process `flock`
//! exclusion or the POSIX mode bits. The lock-contention unit tests are
//! therefore `#[cfg(unix)]`-only.

use std::fs::File;
#[cfg(not(unix))]
use std::fs::OpenOptions;
use std::io;

/// Allows call sites to keep the POSIX `OpenOptionsExt::mode` builder call on
/// every target. On Windows the mode bits are managed by the security
/// descriptor / ACL and this is a no-op.
#[cfg(not(unix))]
pub(crate) trait OpenOptionsModeExt {
    fn mode(&mut self, mode: u32) -> &mut OpenOptions;
}

#[cfg(not(unix))]
impl OpenOptionsModeExt for OpenOptions {
    fn mode(&mut self, _mode: u32) -> &mut OpenOptions {
        self
    }
}

/// Acquires an exclusive, non-blocking advisory lock on `file`.
///
/// On Unix this is `flock(LOCK_EX | LOCK_NB)` and a contended lock yields an
/// `io::Error` with [`io::ErrorKind::WouldBlock`]. On Windows the store is
/// single-process in the compatibility build, so this always succeeds.
pub(crate) fn try_lock_exclusive(file: &File) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::io::AsRawFd;
        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if rc == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }
    #[cfg(not(unix))]
    {
        let _ = file;
        Ok(())
    }
}

/// Releases an advisory lock previously taken with [`try_lock_exclusive`].
pub(crate) fn unlock(file: &File) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::io::AsRawFd;
        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_UN) };
        if rc == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }
    #[cfg(not(unix))]
    {
        let _ = file;
        Ok(())
    }
}
