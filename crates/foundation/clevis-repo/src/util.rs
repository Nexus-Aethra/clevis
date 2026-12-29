use crate::error::RepoError;
use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

pub const MAX_MANIFEST_BYTES: u64 = 256 * 1024;
pub const MAX_ARTIFACT_BYTES: u64 = 256 * 1024 * 1024;
pub const MAX_CONFIG_BYTES: u64 = 64 * 1024;
pub const MAX_REVISION_BYTES: u64 = 16 * 1024 * 1024;
pub const MAX_META_BYTES: u64 = 64 * 1024;
pub const MAX_SIGNATURE_BYTES: u64 = 1024 * 1024;
pub const HASH12_LEN: usize = 12;

static NONCE: AtomicU64 = AtomicU64::new(1);

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

pub fn host_platform() -> String {
    format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH)
}

pub fn unique_nonce() -> String {
    let counter = NONCE.fetch_add(1, Ordering::Relaxed);
    format!("{}-{}", std::process::id(), counter)
}

pub fn is_lower_hex(value: &str, len: usize) -> bool {
    value.len() == len
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

pub fn sha256_hex_bytes(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    hex_encode(&digest)
}

pub fn sha256_hex_file(path: &Path) -> Result<(String, u64), RepoError> {
    let mut file = File::open(path).map_err(|error| RepoError::io(path, error))?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    let mut size = 0u64;
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|error| RepoError::io(path, error))?;
        if read == 0 {
            break;
        }
        size = size.saturating_add(read as u64);
        hasher.update(&buffer[..read]);
    }
    Ok((hex_encode(&hasher.finalize()), size))
}

pub fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

pub fn read_limited(path: &Path, limit: u64, kind: &'static str) -> Result<Vec<u8>, RepoError> {
    let meta = fs::symlink_metadata(path).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            RepoError::corrupt(path, format!("{kind} file is missing"))
        } else {
            RepoError::io(path, error)
        }
    })?;
    if !meta.file_type().is_file() {
        return Err(RepoError::corrupt(
            path,
            format!("{kind} is not a regular file"),
        ));
    }
    let size = meta.len();
    if size > limit {
        return Err(RepoError::corrupt(
            path,
            format!("{kind} size {size} exceeds limit {limit}"),
        ));
    }
    fs::read(path).map_err(|error| RepoError::io(path, error))
}

pub fn ensure_regular_file(path: &Path, kind: &str) -> Result<fs::Metadata, RepoError> {
    let meta = fs::symlink_metadata(path).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            RepoError::corrupt(path, format!("{kind} is missing"))
        } else {
            RepoError::io(path, error)
        }
    })?;
    if meta.file_type().is_symlink() || !meta.file_type().is_file() {
        return Err(RepoError::corrupt(
            path,
            format!("{kind} must be a regular file (symlinks are rejected)"),
        ));
    }
    Ok(meta)
}

pub fn ensure_directory(path: &Path, kind: &str) -> Result<fs::Metadata, RepoError> {
    let meta = fs::symlink_metadata(path).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            RepoError::corrupt(path, format!("{kind} is missing"))
        } else {
            RepoError::io(path, error)
        }
    })?;
    if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
        return Err(RepoError::corrupt(
            path,
            format!("{kind} must be a real directory (symlinks are rejected)"),
        ));
    }
    Ok(meta)
}

pub fn validate_plugin_id_component(plugin_id: &str, original: &str) -> Result<(), RepoError> {
    if plugin_id.is_empty() || plugin_id.len() > 64 {
        return Err(RepoError::InvalidPluginId {
            plugin_id: original.to_string(),
            reason: "must be 1..=64 characters".into(),
        });
    }
    let mut chars = plugin_id.chars();
    let first = chars.next().unwrap();
    if !first.is_ascii_alphanumeric() {
        return Err(RepoError::InvalidPluginId {
            plugin_id: original.to_string(),
            reason: "must start with an ASCII letter or digit".into(),
        });
    }
    if !chars.all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-')) {
        return Err(RepoError::InvalidPluginId {
            plugin_id: original.to_string(),
            reason: "contains characters outside ASCII letters, digits, '.', '_' or '-'".into(),
        });
    }
    if plugin_id == "." || plugin_id == ".." {
        return Err(RepoError::InvalidPluginId {
            plugin_id: original.to_string(),
            reason: "cannot be a dot path component".into(),
        });
    }
    Ok(())
}

pub fn validate_version_component(version: &str) -> Result<(), RepoError> {
    if version.is_empty() || version.len() > 64 {
        return Err(RepoError::InvalidVersion {
            version: version.to_string(),
            reason: "must be 1..=64 characters".into(),
        });
    }
    if !version
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '+' | '-'))
        || version == "."
        || version == ".."
    {
        return Err(RepoError::InvalidVersion {
            version: version.to_string(),
            reason: "must be a safe single path component using ASCII letters, digits, '.', '_', '+' or '-'".into(),
        });
    }
    Ok(())
}

pub fn validate_artifact_name(artifact: &str) -> Result<(), RepoError> {
    if artifact.is_empty()
        || artifact == "."
        || artifact == ".."
        || artifact.contains('/')
        || artifact.contains('\\')
        || artifact.contains('\0')
        || artifact.chars().any(|ch| ch.is_control())
    {
        return Err(RepoError::ArtifactInvalidName {
            name: artifact.to_string(),
            reason: "artifact must be a bare filename inside the plugin directory".into(),
        });
    }
    Ok(())
}

pub fn validate_platform_value(platform: &str) -> Result<(), RepoError> {
    if platform.is_empty()
        || platform.len() > 64
        || !platform
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-'))
    {
        return Err(RepoError::InvalidPlatform {
            platform: platform.to_string(),
            reason: "must be 1..=64 characters from ASCII letters, digits, '.', '_' or '-'".into(),
        });
    }
    Ok(())
}

pub fn validate_sha256_hex(field: &str, value: &str) -> Result<(), RepoError> {
    if !is_lower_hex(value, 64) {
        return Err(RepoError::PinInvalid {
            plugin_id: field.to_string(),
            message: format!("{field} must be 64 lowercase hex characters"),
        });
    }
    Ok(())
}

pub fn validate_interface_hash_hex(field: &str, value: &str) -> Result<(), RepoError> {
    if !is_lower_hex(value, 16) {
        return Err(RepoError::PinInvalid {
            plugin_id: field.to_string(),
            message: format!("{field} must be 16 lowercase hex characters"),
        });
    }
    Ok(())
}

pub fn package_rel_path(plugin_id: &str, version: &str, artifact_sha256: &str) -> String {
    let hash12 = &artifact_sha256[..artifact_sha256.len().min(HASH12_LEN)];
    format!(".clevis-packages/{plugin_id}/{version}-{hash12}")
}

pub fn is_protected_mount(mount: &str) -> bool {
    mount == "/system"
        || mount.starts_with("/system/")
        || mount == "/common"
        || mount.starts_with("/common/")
}

pub fn is_reserved_external_id(plugin_id: &str) -> bool {
    matches!(
        plugin_id,
        "host" | "cli" | "cli-control" | "nexusdb" | "storage-data"
    )
}

pub fn fsync_dir(path: &Path) -> Result<(), RepoError> {
    // Directory fsync is a Unix durability primitive. On Windows
    // `FlushFileBuffers` on a directory handle fails with ERROR_ACCESS_DENIED
    // (os error 5); the file itself was already flushed and the rename is
    // atomic, so there is no directory-entry flush step to perform.
    #[cfg(unix)]
    {
        let file = File::open(path).map_err(|error| RepoError::io(path, error))?;
        match file.sync_all() {
            Ok(()) => Ok(()),
            Err(error) if error.raw_os_error() == Some(libc::EINVAL) => Ok(()),
            Err(error) => Err(RepoError::io(path, error)),
        }
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        Ok(())
    }
}

pub fn atomic_write_file(
    path: &Path,
    bytes: &[u8],
    fail_before_rename: bool,
) -> Result<(), RepoError> {
    let parent = path
        .parent()
        .ok_or_else(|| RepoError::corrupt(path, "target has no parent directory"))?;
    let name = path
        .file_name()
        .and_then(|value| value.to_str())
        .ok_or_else(|| RepoError::corrupt(path, "target has an invalid file name"))?;
    let temp = parent.join(format!(
        ".{name}.tmp-{}-{}",
        std::process::id(),
        NONCE.fetch_add(1, Ordering::Relaxed)
    ));
    let outcome = (|| -> Result<(), RepoError> {
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&temp)
            .map_err(|error| RepoError::io(&temp, error))?;
        file.write_all(bytes)
            .map_err(|error| RepoError::io(&temp, error))?;
        file.sync_all()
            .map_err(|error| RepoError::io(&temp, error))?;
        drop(file);
        if fail_before_rename {
            return Err(RepoError::InjectedFault {
                point: "before rename",
            });
        }
        fs::rename(&temp, path).map_err(|error| RepoError::io(path, error))?;
        fsync_dir(parent)?;
        Ok(())
    })();
    if outcome.is_err() {
        let _ = fs::remove_file(&temp);
    }
    outcome
}

pub fn remove_file_if_exists(path: &Path) -> Result<(), RepoError> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(RepoError::io(path, error)),
    }
}

pub fn remove_dir_all_if_exists(path: &Path) -> Result<(), RepoError> {
    match fs::remove_dir_all(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(RepoError::io(path, error)),
    }
}

/// Lexically normalizes a path into an absolute form without touching the
/// filesystem. Used only for safety checks such as keeping data_dir outside
/// the config root.
pub fn lexical_absolute(path: &Path) -> PathBuf {
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    };
    let mut out = PathBuf::new();
    for component in joined.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push("..");
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

pub fn path_is_within(child: &Path, parent: &Path) -> bool {
    let child = lexical_absolute(child);
    let parent = lexical_absolute(parent);
    child.starts_with(&parent)
}

pub fn dir_size(path: &Path) -> u64 {
    fn visit(path: &Path, total: &mut u64) {
        let Ok(entries) = fs::read_dir(path) else {
            return;
        };
        for entry in entries.flatten() {
            let meta = entry.metadata();
            match meta {
                Ok(meta) if meta.is_dir() => visit(&entry.path(), total),
                Ok(meta) => *total = total.saturating_add(meta.len()),
                Err(_) => {}
            }
        }
    }
    let mut total = 0;
    visit(path, &mut total);
    total
}
