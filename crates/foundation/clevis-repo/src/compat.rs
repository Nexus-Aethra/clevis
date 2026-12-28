//! Platform compatibility helpers for repository/profile storage.
//!
//! Unix applies POSIX mode bits (`0700`/`0600`); on Windows the data root is
//! protected by a private DACL (see `clevis-platform`) and mode changes are a
//! no-op. Cross-process locking lives in `clevis_platform::lock`.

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
