//! Platform compatibility helpers for repository/profile storage.
//!
//! Unix uses `flock` advisory locks and `0700`/`0600` POSIX mode bits. The
//! Windows compatibility build keeps the same layout and relies on ACLs for
//! private directories; cross-process `flock` exclusion and POSIX mode bits are
//! not enforced there (the lock-contention tests are `#[cfg(unix)]`-only).

use std::fs::File;
#[cfg(not(unix))]
use std::fs::OpenOptions;
use std::io;
use std::path::Path;

/// Lets call sites keep the POSIX `OpenOptionsExt::mode` builder call on all
/// targets; it is a no-op on Windows where ACLs govern access.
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

/// Restricts a newly created directory to owner-only access (`0700`).
/// No-op on Windows, where the data root is ACL-private.
pub(crate) fn make_dir_private(path: &Path) -> io::Result<()> {
    set_permissions_mode(path, 0o700)
}

/// Sets a POSIX permission mode (`0600`/`0700`/...) on a file or directory.
/// No-op on Windows, where ACLs govern access.
pub(crate) fn set_permissions_mode(path: &Path, mode: u32) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
    }
    #[cfg(not(unix))]
    {
        let _ = (path, mode);
        Ok(())
    }
}

/// Blocking exclusive advisory lock; retries on `EINTR` (Unix).
pub(crate) fn lock_exclusive(file: &File) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::io::AsRawFd;
        loop {
            let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) };
            if rc == 0 {
                return Ok(());
            }
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(error);
        }
    }
    #[cfg(not(unix))]
    {
        let _ = file;
        Ok(())
    }
}

/// Non-blocking exclusive lock. A contended lock yields `WouldBlock` on Unix.
pub(crate) fn try_lock_exclusive_nb(file: &File) -> io::Result<()> {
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

/// Releases an advisory lock.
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
