use thiserror::Error;

#[derive(Debug, Error)]
pub enum StoreError {
    #[error("data store is locked: {0}")]
    Locked(String),
    #[error("data store is corrupt: {0}")]
    Corrupt(String),
    #[error("data store object not found: {0}")]
    NotFound(String),
    #[error("data store is busy: {0}")]
    Busy(String),
    #[error("data store validation failed: {0}")]
    Invalid(String),
    #[error("data store transaction conflict: {0}")]
    TxConflict(String),
    #[error("data store is out of disk space: {0}")]
    StorageFull(String),
    #[error("data store I/O failed: {0}")]
    Io(String),
    #[error("data store is read-only: {0}")]
    ReadOnly(String),
    #[error("data store migration failed: {0}")]
    Migration(String),
}

impl StoreError {
    pub fn public_code(&self) -> &'static str {
        match self {
            Self::Locked(_) => "DATA_STORE_LOCKED",
            Self::Corrupt(_) => "DATA_STORE_CORRUPT",
            Self::NotFound(_) => "DATA_NOT_FOUND",
            Self::Busy(_) => "DATA_STORE_BUSY",
            Self::Invalid(_) => "DATA_VALIDATION",
            Self::TxConflict(_) => "DATA_TX_CONFLICT",
            Self::StorageFull(_) => "DATA_STORE_FULL",
            Self::Io(_) => "DATA_STORE_IO",
            Self::ReadOnly(_) => "DATA_STORE_READ_ONLY",
            Self::Migration(_) => "DATA_ENGINE",
        }
    }

    pub fn public_message(&self) -> String {
        match self {
            Self::Locked(_) => "data store is locked".into(),
            Self::Corrupt(_) => "data store is corrupt".into(),
            Self::NotFound(_) => "data object not found".into(),
            Self::Busy(_) => "data store is busy".into(),
            Self::Invalid(message) => message.clone(),
            Self::TxConflict(_) => "another transaction is active on this data store".into(),
            Self::StorageFull(_) => "data store is out of disk space".into(),
            Self::Io(_) => "data store write failed".into(),
            Self::ReadOnly(_) => "data store is read-only".into(),
            Self::Migration(_) => "schema migration failed".into(),
        }
    }
}

/// Maps an I/O failure to a clear store error. ENOSPC/EDQUOT (Unix) or the
/// Windows disk-full codes become `StorageFull` so callers can distinguish
/// disk exhaustion from generic I/O failures without exposing host paths in
/// plugin-facing messages. The portable `ErrorKind::StorageFull` is checked
/// first so the mapping also works on non-Unix targets.
pub fn map_io(context: &str, error: std::io::Error) -> StoreError {
    let detail = format!("{context}: {error}");
    if is_storage_full(&error) {
        StoreError::StorageFull(detail)
    } else if error.kind() == std::io::ErrorKind::ReadOnlyFilesystem {
        StoreError::ReadOnly(detail)
    } else {
        StoreError::Io(detail)
    }
}

fn is_storage_full(error: &std::io::Error) -> bool {
    if error.kind() == std::io::ErrorKind::StorageFull {
        return true;
    }
    let raw = error.raw_os_error();
    #[cfg(unix)]
    {
        matches!(raw, Some(libc::ENOSPC) | Some(libc::EDQUOT))
    }
    #[cfg(windows)]
    {
        // ERROR_DISK_FULL (112) and ERROR_HANDLE_DISK_FULL (39).
        matches!(raw, Some(112) | Some(39))
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = raw;
        false
    }
}
