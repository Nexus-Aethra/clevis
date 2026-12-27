use crate::error::{display_path, RepoError};
use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};

/// Exclusive advisory writer lock backed by `flock` on `.clevis-repo/write.lock`.
///
/// The lock is process-wide and released when the guard is dropped (or the
/// process exits). Every mutating repository operation takes this lock first,
/// so package writes, revision files and the head switch are serialized.
///
/// On Windows the compatibility build keeps the lock file and guard shape but
/// relies on in-process serialization; cross-process `flock` is Unix-only.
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
        crate::compat::lock_exclusive(&file).map_err(|error| RepoError::io(lock_path, error))?;
        Ok(Self {
            file,
            path: lock_path.to_path_buf(),
        })
    }

    pub fn try_acquire(lock_path: &Path) -> Result<Option<Self>, RepoError> {
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .open(lock_path)
            .map_err(|error| RepoError::io(lock_path, error))?;
        match crate::compat::try_lock_exclusive_nb(&file) {
            Ok(()) => Ok(Some(Self {
                file,
                path: lock_path.to_path_buf(),
            })),
            Err(error)
                if error.kind() == std::io::ErrorKind::WouldBlock
                    || error.raw_os_error() == Some(libc::EWOULDBLOCK) =>
            {
                Ok(None)
            }
            Err(error) => Err(RepoError::io(lock_path, error)),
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
        let _ = crate::compat::unlock(&self.file);
    }
}

#[cfg(all(test, unix))]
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
