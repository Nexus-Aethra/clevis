//! Cross-process advisory whole-file locks with identical semantics on Unix and
//! Windows.
//!
//! Unix uses `flock(2)`; Windows uses `LockFileEx`/`UnlockFileEx` over the
//! whole byte range. On both platforms a contended non-blocking lock returns an
//! error whose [`std::io::ErrorKind`] is [`std::io::ErrorKind::WouldBlock`].
//! Locks belong to an open file handle: keep the [`std::fs::File`] alive (and
//! do not open a second handle in the same process) for as long as the lock
//! must be held.

use std::fs::File;
use std::io;

/// Acquire a blocking exclusive lock on `file`.
pub fn lock_exclusive(file: &File) -> io::Result<()> {
    imp::lock(file, false)
}

/// Try to acquire an exclusive lock without blocking.
///
/// Returns an error with [`io::ErrorKind::WouldBlock`] when another handle
/// (in this or another process) holds the lock.
pub fn try_lock_exclusive(file: &File) -> io::Result<()> {
    imp::lock(file, true)
}

/// Release a lock previously acquired on `file`.
pub fn unlock(file: &File) -> io::Result<()> {
    imp::unlock(file)
}

#[cfg(unix)]
mod imp {
    use super::*;
    use std::os::unix::io::AsRawFd;

    pub(super) fn lock(file: &File, non_blocking: bool) -> io::Result<()> {
        let mut flags = libc::LOCK_EX;
        if non_blocking {
            flags |= libc::LOCK_NB;
        }
        loop {
            let rc = unsafe { libc::flock(file.as_raw_fd(), flags) };
            if rc == 0 {
                return Ok(());
            }
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            if non_blocking
                && (error.kind() == io::ErrorKind::WouldBlock
                    || error.raw_os_error() == Some(libc::EWOULDBLOCK))
            {
                return Err(io::Error::new(io::ErrorKind::WouldBlock, "file is locked"));
            }
            return Err(error);
        }
    }

    pub(super) fn unlock(file: &File) -> io::Result<()> {
        loop {
            let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_UN) };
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
}

#[cfg(windows)]
mod imp {
    use super::*;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        LockFileEx, UnlockFileEx, LOCKFILE_EXCLUSIVE_LOCK, LOCKFILE_FAIL_IMMEDIATELY,
    };
    use windows_sys::Win32::System::IO::OVERLAPPED;

    // ERROR_LOCK_VIOLATION: the requested range is already locked.
    const ERROR_LOCK_VIOLATION: i32 = 33;

    fn whole_file_overlapped() -> OVERLAPPED {
        unsafe { std::mem::zeroed() }
    }

    pub(super) fn lock(file: &File, non_blocking: bool) -> io::Result<()> {
        let mut flags = LOCKFILE_EXCLUSIVE_LOCK;
        if non_blocking {
            flags |= LOCKFILE_FAIL_IMMEDIATELY;
        }
        let mut overlapped = whole_file_overlapped();
        let ok = unsafe {
            LockFileEx(
                file.as_raw_handle() as _,
                flags,
                0,
                u32::MAX,
                u32::MAX,
                &mut overlapped,
            )
        };
        if ok != 0 {
            return Ok(());
        }
        let error = io::Error::last_os_error();
        if error.raw_os_error() == Some(ERROR_LOCK_VIOLATION) {
            return Err(io::Error::new(io::ErrorKind::WouldBlock, "file is locked"));
        }
        Err(error)
    }

    pub(super) fn unlock(file: &File) -> io::Result<()> {
        let mut overlapped = whole_file_overlapped();
        let ok = unsafe {
            UnlockFileEx(
                file.as_raw_handle() as _,
                0,
                u32::MAX,
                u32::MAX,
                &mut overlapped,
            )
        };
        if ok != 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }
}

#[cfg(not(any(unix, windows)))]
mod imp {
    use super::*;

    pub(super) fn lock(_file: &File, _non_blocking: bool) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "file locks are unsupported on this target",
        ))
    }

    pub(super) fn unlock(_file: &File) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "file locks are unsupported on this target",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::OpenOptions;

    #[test]
    fn exclusive_lock_is_visible_to_a_second_handle_and_released_on_unlock() {
        let path = std::env::temp_dir().join(format!(
            "clevis-platform-lock-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let first = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .open(&path)
            .unwrap();
        let second = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .open(&path)
            .unwrap();

        try_lock_exclusive(&first).unwrap();
        let busy = try_lock_exclusive(&second).unwrap_err();
        assert_eq!(busy.kind(), io::ErrorKind::WouldBlock);

        unlock(&first).unwrap();
        try_lock_exclusive(&second).unwrap();
        unlock(&second).unwrap();
        let _ = std::fs::remove_file(&path);
    }
}
