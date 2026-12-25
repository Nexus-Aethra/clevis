use crate::error::{display_path, RepoError};
use std::fs::{File, OpenOptions};
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};

/// Exclusive advisory writer lock backed by `flock` on `.clevis-repo/write.lock`.
///
/// The lock is process-wide and released when the guard is dropped (or the
/// process exits). Every mutating repository operation takes this lock first,
/// so package writes, revision files and the head switch are serialized.
pub struct RepoLock {
    file: File,
    path: PathBuf,
}

impl RepoLock {
    pub fn acquire(lock_path: &Path) -> Result<Self, RepoError> {
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .open(lock_path)
            .map_err(|error| RepoError::io(lock_path, error))?;
        loop {
            let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) };
            if rc == 0 {
                return Ok(Self {
                    file,
                    path: lock_path.to_path_buf(),
                });
            }
            let error = std::io::Error::last_os_error();
            if error.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return Err(RepoError::io(lock_path, error));
        }
    }

    pub fn try_acquire(lock_path: &Path) -> Result<Option<Self>, RepoError> {
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .open(lock_path)
            .map_err(|error| RepoError::io(lock_path, error))?;
        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if rc == 0 {
            return Ok(Some(Self {
                file,
                path: lock_path.to_path_buf(),
            }));
        }
        let error = std::io::Error::last_os_error();
        if error.kind() == std::io::ErrorKind::WouldBlock
            || error.raw_os_error() == Some(libc::EWOULDBLOCK)
        {
            Ok(None)
        } else {
            Err(RepoError::io(lock_path, error))
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn path_string(&self) -> String {
        display_path(&self.path)
    }
}

impl Drop for RepoLock {
    fn drop(&mut self) {
        unsafe {
            libc::flock(self.file.as_raw_fd(), libc::LOCK_UN);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    struct TempDir(PathBuf);
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn try_acquire_reports_busy_until_first_guard_drops() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("clevis-repo-lock-{}-{nanos}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let temp = TempDir(dir);
        let lock_path = temp.0.join("write.lock");
        let first = RepoLock::try_acquire(&lock_path)
            .unwrap()
            .expect("first lock");
        let second = RepoLock::try_acquire(&lock_path).unwrap();
        assert!(second.is_none(), "second lock must be refused while held");
        drop(first);
        let second = RepoLock::try_acquire(&lock_path).unwrap();
        assert!(second.is_some(), "lock must be acquirable after drop");
    }
}
