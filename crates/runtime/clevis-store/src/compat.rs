//! Platform compatibility helpers for the crash-safe store.
//!
//! Unix applies POSIX mode bits (`0600`); on Windows the store directory is
//! protected by a private DACL (see `clevis-platform`) and mode changes are a
//! no-op. Cross-process locking lives in `clevis_platform::lock`.

#[cfg(not(unix))]
use std::fs::OpenOptions;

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
