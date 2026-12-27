//! Kernel profile layout: tiny config root + user-selected data_dir (v2.1).
//!
//! * Config root (default Unix `$HOME/.clevis`, Windows
//!   `%USERPROFILE%\\.clevis`) contains ONLY the small `clevis.conf`
//!   bootstrap (and an optional zero-byte `config.lock` while a write is in
//!   progress). Repository data, immutable packages, stores, blobs, snapshots,
//!   audit logs and plugin state/config never live here.
//! * `data_dir` is explicitly chosen by the user (never defaulted). All
//!   kernel/persistent data lives under it:
//!   `kernel/{format.json,kernel.json,meta/,repo/}`, `stores/<store_uid>/db`,
//!   `blobs/`, `snapshots/`, `tmp/`, `run/`.
//!
//! This module implements profile initialization, fail-closed validation and
//! the explicit copy+verify+atomic-config-switch migration flow. It does not
//! implement the kernel runtime or any physical data engine; those live in
//! `clevis-core` (or later phases for the DB engine).

#[cfg(not(unix))]
use crate::compat::OpenOptionsModeExt;
use crate::config::{
    is_absolute_data_dir_path, normalize_cli_data_dir, RepoConfigPaths, CONFIG_FILE_NAME,
};
use crate::error::RepoError;
use crate::lock::RepoLock;
use crate::util::{
    atomic_write_file, dir_size, lexical_absolute, now_ms, path_is_within, unique_nonce,
    MAX_CONFIG_BYTES,
};
use serde::{Deserialize, Serialize};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use thiserror::Error;

pub const LAYOUT_FORMAT_VERSION: u32 = 1;
pub const LAYOUT_ROOT_KIND: &str = "clevis-data";
pub const CONFIG_LOCK_FILE_NAME: &str = "config.lock";
pub const KERNEL_LOCK_FILE_NAME: &str = "kernel.lock";
pub const MAX_PROFILE_CONFIG_BYTES: u64 = MAX_CONFIG_BYTES;
pub const DEFAULT_RETIRE_DELAY_MS: u64 = 10_000;
pub const DEFAULT_DRAIN_TIMEOUT_MS: u64 = 5_000;
pub const DEFAULT_DB_SHARDS: usize = 1;
const MIGRATION_FREE_MARGIN: u64 = 1024 * 1024;
const MIGRATION_TEMP_PREFIX: &str = ".clevis-migrate-";
const DEFAULT_CONTROL_SOCKET_REL: &str = "run/clevis-host.sock";

/// Error with a stable machine-readable code prefix.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{code}: {message}")]
pub struct ProfileError {
    pub code: &'static str,
    pub message: String,
}

impl ProfileError {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    pub fn code(&self) -> &'static str {
        self.code
    }
}

fn error_from_repo(error: RepoError) -> ProfileError {
    let message = error.to_string();
    let code = if message.contains("DATA_DIR_INSIDE_CONFIG_ROOT") {
        "DATA_DIR_INSIDE_CONFIG_ROOT"
    } else if message.contains("DATA_DIR_CONTAINS_CONFIG_ROOT") {
        "DATA_DIR_CONTAINS_CONFIG_ROOT"
    } else if message.contains("DATA_DIR_NOT_ABSOLUTE") {
        "DATA_DIR_NOT_ABSOLUTE"
    } else if message.contains("HOME is not set") || message.contains("USERPROFILE") {
        "CONFIG_ROOT_UNAVAILABLE"
    } else {
        "CONFIG_FILE_INVALID"
    };
    ProfileError::new(code, message)
}

/// Resolves the platform default config root (`$HOME/.clevis` or
/// `%USERPROFILE%\\.clevis`). Never consults `%APPDATA%` and never falls
/// back to the current directory.
pub fn default_config_root() -> Result<PathBuf, ProfileError> {
    crate::config::default_config_root().map_err(error_from_repo)
}

/// Parsed small bootstrap `clevis.conf`. No plugin state/config belongs here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BootstrapConfig {
    pub config_root: PathBuf,
    pub config_file: PathBuf,
    pub config_exists: bool,
    pub data_dir: Option<PathBuf>,
    pub control_socket: Option<PathBuf>,
    pub default_kernel_services: Option<Vec<String>>,
    pub default_public_plugins: Option<Vec<String>>,
    pub trust_policy: Option<String>,
    pub trusted_keys: Option<PathBuf>,
    pub retire_delay_ms: Option<u64>,
    pub drain_timeout_ms: Option<u64>,
    pub db_shards: Option<usize>,
}

const ALLOWED_KEYS: &[&str] = &[
    "data_dir",
    "control_socket",
    "default_kernel_services",
    "default_public_plugins",
    "trust_policy",
    "trusted_keys",
    "retire_delay_ms",
    "drain_timeout_ms",
    "db_shards",
];

impl BootstrapConfig {
    pub fn load(
        explicit_config_root: Option<&Path>,
        explicit_config_file: Option<&Path>,
    ) -> Result<Self, ProfileError> {
        let paths = RepoConfigPaths::resolve(explicit_config_root, explicit_config_file)
            .map_err(error_from_repo)?;
        let config_root = paths.config_root;
        let config_file = paths.config_file;
        validate_config_root_dir(&config_root, false)?;
        validate_config_root_layout_for(&config_root, &config_file)?;

        let config_exists = match fs::symlink_metadata(&config_file) {
            Ok(meta) => {
                if meta.file_type().is_symlink() || !meta.file_type().is_file() {
                    return Err(ProfileError::new(
                        "CONFIG_FILE_INVALID",
                        format!(
                            "config path {} must be a regular file (symlinks are rejected)",
                            config_file.display()
                        ),
                    ));
                }
                if meta.len() > MAX_PROFILE_CONFIG_BYTES {
                    return Err(ProfileError::new(
                        "CONFIG_FILE_INVALID",
                        format!(
                            "config file {} is too large: {} bytes (limit {} bytes)",
                            config_file.display(),
                            meta.len(),
                            MAX_PROFILE_CONFIG_BYTES
                        ),
                    ));
                }
                true
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
            Err(error) => {
                return Err(ProfileError::new(
                    "CONFIG_FILE_INVALID",
                    format!("stat config {}: {error}", config_file.display()),
                ))
            }
        };

        let mut out = Self {
            config_root: config_root.clone(),
            config_file: config_file.clone(),
            config_exists,
            data_dir: None,
            control_socket: None,
            default_kernel_services: None,
            default_public_plugins: None,
            trust_policy: None,
            trusted_keys: None,
            retire_delay_ms: None,
            drain_timeout_ms: None,
            db_shards: None,
        };
        if !config_exists {
            return Ok(out);
        }
        let text = fs::read_to_string(&config_file).map_err(|error| {
            ProfileError::new(
                "CONFIG_FILE_INVALID",
                format!("read config {}: {error}", config_file.display()),
            )
        })?;
        let mut seen: Vec<String> = Vec::new();
        for (index, raw) in text.lines().enumerate() {
            let line_no = index + 1;
            let line = raw.split('#').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            let mut parts = line.splitn(2, char::is_whitespace);
            let key = parts.next().unwrap_or("").trim();
            let value = parts.next().unwrap_or("").trim();
            if value.is_empty() {
                return Err(ProfileError::new(
                    "CONFIG_FILE_INVALID",
                    format!(
                        "config file {} line {line_no}: missing value for {key}",
                        config_file.display()
                    ),
                ));
            }
            if !ALLOWED_KEYS.contains(&key) {
                return Err(ProfileError::new(
                    "CONFIG_FILE_INVALID",
                    format!(
                        "config file {} line {line_no}: unknown key {key}; clevis.conf only accepts small bootstrap keys: {}",
                        config_file.display(),
                        ALLOWED_KEYS.join(", ")
                    ),
                ));
            }
            if seen.iter().any(|existing| existing == key) {
                return Err(ProfileError::new(
                    "CONFIG_FILE_INVALID",
                    format!(
                        "config file {} line {line_no}: duplicate key {key}",
                        config_file.display()
                    ),
                ));
            }
            seen.push(key.to_string());
            let expanded = expand_bootstrap_value(value, key, &config_file, line_no)?;
            match key {
                "data_dir" => {
                    if !is_absolute_data_dir_path(&expanded) {
                        return Err(ProfileError::new(
                            "DATA_DIR_NOT_ABSOLUTE",
                            format!(
                                "config file {} line {line_no}: data_dir must be an absolute path, got {value:?}",
                                config_file.display()
                            ),
                        ));
                    }
                    let data_dir = normalize_cli_data_dir(Path::new(&expanded));
                    validate_data_dir_location(&config_root, &data_dir)?;
                    out.data_dir = Some(data_dir);
                }
                "control_socket" => {
                    out.control_socket = Some(resolve_relative_to(&config_root, &expanded));
                }
                "trusted_keys" => {
                    out.trusted_keys = Some(resolve_relative_to(&config_root, &expanded));
                }
                "default_kernel_services" => {
                    out.default_kernel_services = Some(parse_csv(&expanded, key)?);
                }
                "default_public_plugins" => {
                    out.default_public_plugins = Some(parse_csv(&expanded, key)?);
                }
                "trust_policy" => {
                    if expanded != "permissive" && expanded != "strict" {
                        return Err(ProfileError::new(
                            "CONFIG_FILE_INVALID",
                            format!(
                                "config file {} line {line_no}: trust_policy must be permissive or strict, got {expanded:?}",
                                config_file.display()
                            ),
                        ));
                    }
                    out.trust_policy = Some(expanded);
                }
                "retire_delay_ms" => {
                    out.retire_delay_ms = Some(parse_u64(&expanded, key, &config_file, line_no)?);
                }
                "drain_timeout_ms" => {
                    out.drain_timeout_ms = Some(parse_u64(&expanded, key, &config_file, line_no)?);
                }
                "db_shards" => {
                    let value: usize = expanded.parse().map_err(|_| {
                        ProfileError::new(
                            "CONFIG_FILE_INVALID",
                            format!(
                                "config file {} line {line_no}: invalid db_shards {expanded:?}",
                                config_file.display()
                            ),
                        )
                    })?;
                    if value == 0 {
                        return Err(ProfileError::new(
                            "CONFIG_FILE_INVALID",
                            format!(
                                "config file {} line {line_no}: db_shards must be >= 1",
                                config_file.display()
                            ),
                        ));
                    }
                    out.db_shards = Some(value);
                }
                _ => unreachable!(),
            }
        }
        Ok(out)
    }
}

fn parse_u64(
    value: &str,
    key: &str,
    config_file: &Path,
    line_no: usize,
) -> Result<u64, ProfileError> {
    value.parse().map_err(|_| {
        ProfileError::new(
            "CONFIG_FILE_INVALID",
            format!(
                "config file {} line {line_no}: invalid {key} {value:?}",
                config_file.display()
            ),
        )
    })
}

fn parse_csv(value: &str, key: &str) -> Result<Vec<String>, ProfileError> {
    let mut items = Vec::new();
    for item in value.split(',') {
        let item = item.trim();
        if item.is_empty() {
            return Err(ProfileError::new(
                "CONFIG_FILE_INVALID",
                format!("{key} contains an empty entry: {value:?}"),
            ));
        }
        if !items.iter().any(|existing| existing == item) {
            items.push(item.to_string());
        }
    }
    if items.is_empty() {
        return Err(ProfileError::new(
            "CONFIG_FILE_INVALID",
            format!("{key} must not be empty"),
        ));
    }
    Ok(items)
}

fn resolve_relative_to(base: &Path, value: &str) -> PathBuf {
    let path = PathBuf::from(value);
    if path.is_absolute() {
        normalize_cli_data_dir(&path)
    } else {
        lexical_absolute(&base.join(path))
    }
}

fn strip_quotes(value: &str) -> &str {
    let trimmed = value.trim();
    if trimmed.len() >= 2 {
        let bytes = trimmed.as_bytes();
        if (bytes[0] == b'"' && bytes[bytes.len() - 1] == b'"')
            || (bytes[0] == b'\'' && bytes[bytes.len() - 1] == b'\'')
        {
            return &trimmed[1..trimmed.len() - 1];
        }
    }
    trimmed
}

fn expand_env_token(
    token: &str,
    config_file: &Path,
    line_no: usize,
) -> Result<String, ProfileError> {
    let name = if let Some(rest) = token.strip_prefix("${") {
        rest.strip_suffix('}').ok_or_else(|| {
            ProfileError::new(
                "CONFIG_FILE_INVALID",
                format!(
                    "config file {} line {line_no}: invalid environment reference {token}",
                    config_file.display()
                ),
            )
        })?
    } else {
        token.strip_prefix('$').ok_or_else(|| {
            ProfileError::new(
                "CONFIG_FILE_INVALID",
                format!(
                    "config file {} line {line_no}: invalid environment reference {token}",
                    config_file.display()
                ),
            )
        })?
    };
    if name.is_empty() || name.contains(char::is_whitespace) {
        return Err(ProfileError::new(
            "CONFIG_FILE_INVALID",
            format!(
                "config file {} line {line_no}: invalid environment variable name in {token}",
                config_file.display()
            ),
        ));
    }
    let value = std::env::var(name).map_err(|_| {
        ProfileError::new(
            "CONFIG_FILE_INVALID",
            format!(
                "config file {} line {line_no}: environment variable {name} is not set",
                config_file.display()
            ),
        )
    })?;
    if value.trim().is_empty() {
        return Err(ProfileError::new(
            "CONFIG_FILE_INVALID",
            format!(
                "config file {} line {line_no}: environment variable {name} is empty",
                config_file.display()
            ),
        ));
    }
    Ok(value)
}

fn expand_bootstrap_value(
    raw: &str,
    key: &str,
    config_file: &Path,
    line_no: usize,
) -> Result<String, ProfileError> {
    let unquoted = strip_quotes(raw);
    let mut value =
        if unquoted.starts_with("${") || (unquoted.starts_with('$') && !unquoted.contains(' ')) {
            expand_env_token(unquoted, config_file, line_no)?
        } else {
            unquoted.to_string()
        };
    if key == "data_dir" || key == "control_socket" || key == "trusted_keys" {
        value = expand_tilde(value, config_file, line_no)?;
    }
    Ok(value)
}

fn expand_tilde(value: String, config_file: &Path, line_no: usize) -> Result<String, ProfileError> {
    if value == "~" || value.starts_with("~/") || value.starts_with("~\\") {
        let home = std::env::var("HOME")
            .ok()
            .filter(|value| !value.trim().is_empty())
            .or_else(|| {
                std::env::var("USERPROFILE")
                    .ok()
                    .filter(|value| !value.trim().is_empty())
            })
            .ok_or_else(|| {
                ProfileError::new(
                    "CONFIG_FILE_INVALID",
                    format!(
                        "config file {} line {line_no}: cannot expand ~ because HOME/USERPROFILE is not set",
                        config_file.display()
                    ),
                )
            })?;
        let rest = value[1..].trim_start_matches(['/', '\\']);
        let joined = if rest.is_empty() {
            PathBuf::from(home)
        } else {
            PathBuf::from(home).join(rest)
        };
        return Ok(joined.to_string_lossy().into_owned());
    }
    Ok(value)
}

fn validate_data_dir_location(config_root: &Path, data_dir: &Path) -> Result<(), ProfileError> {
    let config_root = lexical_absolute(config_root);
    let data_dir = normalize_cli_data_dir(data_dir);
    if path_is_within(&data_dir, &config_root) {
        return Err(ProfileError::new(
            "DATA_DIR_INSIDE_CONFIG_ROOT",
            format!(
                "data_dir {} must be outside config root {}; the config root only holds the tiny clevis.conf",
                data_dir.display(),
                config_root.display()
            ),
        ));
    }
    if path_is_within(&config_root, &data_dir) {
        return Err(ProfileError::new(
            "DATA_DIR_CONTAINS_CONFIG_ROOT",
            format!(
                "config root {} must not be inside data_dir {}",
                config_root.display(),
                data_dir.display()
            ),
        ));
    }
    Ok(())
}

fn validate_config_root_dir(config_root: &Path, allow_missing: bool) -> Result<(), ProfileError> {
    let config_root = lexical_absolute(config_root);
    match fs::symlink_metadata(&config_root) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
                return Err(ProfileError::new(
                    "CONFIG_ROOT_INVALID",
                    format!("config root {} must be a directory", config_root.display()),
                ));
            }
            Ok(())
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound && allow_missing => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Err(ProfileError::new(
            "CONFIG_ROOT_INVALID",
            format!("config root {} does not exist", config_root.display()),
        )),
        Err(error) => Err(ProfileError::new(
            "CONFIG_ROOT_INVALID",
            format!("stat config root {}: {error}", config_root.display()),
        )),
    }
}

/// Ensures the config root holds only the tiny bootstrap config (and optional
/// lock). Large/legacy data directories in the config root are rejected so the
/// user migrates explicitly instead of the kernel silently using them.
pub fn validate_config_root_layout(config_root: &Path) -> Result<(), ProfileError> {
    validate_config_root_layout_for(config_root, &config_root.join(CONFIG_FILE_NAME))
}

fn validate_config_root_layout_for(
    config_root: &Path,
    config_file: &Path,
) -> Result<(), ProfileError> {
    let config_root = lexical_absolute(config_root);
    validate_config_root_dir(&config_root, false)?;
    let config_name = config_file
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| CONFIG_FILE_NAME.to_string());
    let entries = fs::read_dir(&config_root).map_err(|error| {
        ProfileError::new(
            "CONFIG_ROOT_INVALID",
            format!("read config root {}: {error}", config_root.display()),
        )
    })?;
    let mut unexpected = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name != CONFIG_FILE_NAME && name != CONFIG_LOCK_FILE_NAME && name != config_name {
            unexpected.push(name);
        }
    }
    unexpected.sort();
    if !unexpected.is_empty() {
        return Err(ProfileError::new(
            "CONFIG_ROOT_INVALID",
            format!(
                "config root {} must only contain clevis.conf (+ optional config.lock); found unexpected entries: {}; move legacy data into the configured data_dir",
                config_root.display(),
                unexpected.join(", ")
            ),
        ));
    }
    Ok(())
}

/// Layout marker written once at the data_dir root (`kernel/format.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LayoutFormat {
    pub format_version: u32,
    pub root_kind: String,
    pub created_at_ms: u64,
}

impl LayoutFormat {
    pub fn new_now() -> Self {
        Self {
            format_version: LAYOUT_FORMAT_VERSION,
            root_kind: LAYOUT_ROOT_KIND.to_string(),
            created_at_ms: now_ms(),
        }
    }
}

pub fn layout_format_path(data_dir: &Path) -> PathBuf {
    data_dir.join("kernel").join("format.json")
}

pub fn read_layout_format(data_dir: &Path) -> Result<LayoutFormat, ProfileError> {
    let path = layout_format_path(data_dir);
    let meta = fs::symlink_metadata(&path).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            ProfileError::new(
                "DATA_DIR_NOT_INITIALIZED",
                format!(
                    "data_dir {} is not initialized (missing kernel/format.json); run `clevis init --data-dir {}` first",
                    data_dir.display(),
                    data_dir.display()
                ),
            )
        } else {
            ProfileError::new(
                "DATA_DIR_CORRUPT",
                format!("stat data_dir format marker {}: {error}", path.display()),
            )
        }
    })?;
    if meta.file_type().is_symlink() || !meta.file_type().is_file() {
        return Err(ProfileError::new(
            "DATA_DIR_CORRUPT",
            format!(
                "data_dir format marker {} must be a regular file",
                path.display()
            ),
        ));
    }
    if meta.len() > 64 * 1024 {
        return Err(ProfileError::new(
            "DATA_DIR_CORRUPT",
            format!("data_dir format marker {} is too large", path.display()),
        ));
    }
    let bytes = fs::read(&path).map_err(|error| {
        ProfileError::new(
            "DATA_DIR_CORRUPT",
            format!("read data_dir format marker {}: {error}", path.display()),
        )
    })?;
    let format: LayoutFormat = serde_json::from_slice(&bytes).map_err(|error| {
        ProfileError::new(
            "DATA_DIR_CORRUPT",
            format!("parse data_dir format marker {}: {error}", path.display()),
        )
    })?;
    if format.format_version != LAYOUT_FORMAT_VERSION {
        return Err(ProfileError::new(
            "DATA_DIR_FORMAT_UNSUPPORTED",
            format!(
                "data_dir {} format_version {} is unsupported (expected {})",
                data_dir.display(),
                format.format_version,
                LAYOUT_FORMAT_VERSION
            ),
        ));
    }
    if format.root_kind != LAYOUT_ROOT_KIND {
        return Err(ProfileError::new(
            "DATA_DIR_FORMAT_UNSUPPORTED",
            format!(
                "data_dir {} root_kind {:?} is unsupported (expected {:?})",
                data_dir.display(),
                format.root_kind,
                LAYOUT_ROOT_KIND
            ),
        ));
    }
    Ok(format)
}

fn write_layout_format(data_dir: &Path, format: &LayoutFormat) -> Result<(), ProfileError> {
    let path = layout_format_path(data_dir);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|error| {
            ProfileError::new(
                "DATA_DIR_NOT_WRITABLE",
                format!("create {}: {error}", parent.display()),
            )
        })?;
    }
    let bytes = serde_json::to_vec_pretty(format).map_err(|error| {
        ProfileError::new("DATA_DIR_CORRUPT", format!("encode layout format: {error}"))
    })?;
    atomic_write_file(&path, &bytes, false).map_err(|error| {
        ProfileError::new(
            "DATA_DIR_NOT_WRITABLE",
            format!("write layout format {}: {error}", path.display()),
        )
    })
}

fn probe_writable(dir: &Path, code: &'static str) -> Result<(), ProfileError> {
    let probe = dir.join(format!(".clevis-write-probe-{}", unique_nonce()));
    let result = OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&probe)
        .and_then(|mut file| file.write_all(b"probe").and_then(|_| file.sync_all()));
    match result {
        Ok(()) => {
            let _ = fs::remove_file(&probe);
            Ok(())
        }
        Err(error) => Err(ProfileError::new(
            code,
            format!("directory {} is not writable: {error}", dir.display()),
        )),
    }
}

const STANDARD_DIRS: &[&str] = &[
    "kernel",
    "kernel/meta",
    "kernel/meta/vkernels",
    "kernel/meta/audit",
    "kernel/meta/locks",
    "kernel/repo",
    "stores",
    "blobs",
    "snapshots",
    "tmp",
    "run",
];

fn ensure_data_layout(data_dir: &Path, set_mode: bool) -> Result<(), ProfileError> {
    for rel in STANDARD_DIRS {
        let path = data_dir.join(rel);
        if path.exists() {
            let meta = fs::symlink_metadata(&path).map_err(|error| {
                ProfileError::new(
                    "DATA_DIR_CORRUPT",
                    format!("stat {}: {error}", path.display()),
                )
            })?;
            if !meta.file_type().is_dir() || meta.file_type().is_symlink() {
                return Err(ProfileError::new(
                    "DATA_DIR_CORRUPT",
                    format!("expected directory at {}", path.display()),
                ));
            }
        } else {
            fs::create_dir_all(&path).map_err(|error| {
                ProfileError::new(
                    "DATA_DIR_NOT_WRITABLE",
                    format!("create {}: {error}", path.display()),
                )
            })?;
            if set_mode {
                let _ = crate::compat::make_dir_private(&path);
            }
        }
    }
    Ok(())
}

struct ConfigLockGuard {
    lock: Option<RepoLock>,
    lock_path: PathBuf,
    created: bool,
}

impl ConfigLockGuard {
    fn acquire(config_root: &Path) -> Result<Self, ProfileError> {
        let lock_path = config_root.join(CONFIG_LOCK_FILE_NAME);
        let created = !lock_path.exists();
        let lock = RepoLock::acquire(&lock_path).map_err(|error| {
            ProfileError::new(
                "CONFIG_ROOT_INVALID",
                format!("lock config root {}: {error}", config_root.display()),
            )
        })?;
        Ok(Self {
            lock: Some(lock),
            lock_path,
            created,
        })
    }
}

impl Drop for ConfigLockGuard {
    fn drop(&mut self) {
        self.lock.take();
        if self.created {
            let _ = fs::remove_file(&self.lock_path);
        }
    }
}

/// Exclusive advisory lock held by a running kernel on `<data_dir>/run/kernel.lock`.
pub struct DataDirLock {
    #[allow(dead_code)]
    file: File,
    path: PathBuf,
}

impl DataDirLock {
    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// Attempts to lock a data directory for exclusive kernel use.
/// Returns `Ok(None)` when another kernel/migration already holds the lock.
pub fn try_lock_data_dir(data_dir: &Path) -> Result<Option<DataDirLock>, ProfileError> {
    let run = data_dir.join("run");
    fs::create_dir_all(&run).map_err(|error| {
        ProfileError::new(
            "DATA_DIR_NOT_WRITABLE",
            format!("create {}: {error}", run.display()),
        )
    })?;
    let path = run.join(KERNEL_LOCK_FILE_NAME);
    let file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .mode(0o600)
        .open(&path)
        .map_err(|error| {
            ProfileError::new(
                "DATA_DIR_NOT_WRITABLE",
                format!("open kernel lock {}: {error}", path.display()),
            )
        })?;
    match crate::compat::try_lock_exclusive_nb(&file) {
        Ok(()) => Ok(Some(DataDirLock { file, path })),
        Err(error)
            if error.kind() == std::io::ErrorKind::WouldBlock
                || error.raw_os_error() == Some(libc::EWOULDBLOCK) =>
        {
            Ok(None)
        }
        Err(error) => Err(ProfileError::new(
            "DATA_DIR_CORRUPT",
            format!("flock kernel lock {}: {error}", path.display()),
        )),
    }
}

/// Resolved profile: tiny config root + validated data_dir layout.
#[derive(Debug, Clone)]
pub struct Profile {
    pub config_root: PathBuf,
    pub config_file: PathBuf,
    pub data_dir: PathBuf,
    pub control_socket: PathBuf,
    pub trust_policy: String,
    pub trusted_keys: Option<PathBuf>,
    pub default_kernel_services: Option<Vec<String>>,
    pub default_public_plugins: Option<Vec<String>>,
    pub retire_delay_ms: u64,
    pub drain_timeout_ms: u64,
    pub db_shards: usize,
}

impl Profile {
    pub fn kernel_dir(&self) -> PathBuf {
        self.data_dir.join("kernel")
    }
    pub fn format_file(&self) -> PathBuf {
        layout_format_path(&self.data_dir)
    }
    pub fn kernel_json_file(&self) -> PathBuf {
        self.data_dir.join("kernel").join("kernel.json")
    }
    pub fn meta_dir(&self) -> PathBuf {
        self.data_dir.join("kernel").join("meta")
    }
    pub fn vkernels_dir(&self) -> PathBuf {
        self.meta_dir().join("vkernels")
    }
    pub fn vkernel_file(&self, vk_id: &str) -> PathBuf {
        self.vkernels_dir().join(format!("{vk_id}.json"))
    }
    pub fn mapping_file(&self) -> PathBuf {
        self.meta_dir().join("mapping.json")
    }
    pub fn current_file(&self) -> PathBuf {
        self.meta_dir().join("current.json")
    }
    pub fn grants_file(&self) -> PathBuf {
        self.meta_dir().join("grants.json")
    }
    pub fn audit_dir(&self) -> PathBuf {
        self.meta_dir().join("audit")
    }
    pub fn audit_file(&self) -> PathBuf {
        self.audit_dir().join("kernel.jsonl")
    }
    pub fn stores_dir(&self) -> PathBuf {
        self.data_dir.join("stores")
    }
    pub fn store_dir(&self, store_uid: &str) -> PathBuf {
        self.stores_dir().join(store_uid)
    }
    pub fn store_db_dir(&self, store_uid: &str) -> PathBuf {
        self.store_dir(store_uid).join("db")
    }
    pub fn blobs_dir(&self) -> PathBuf {
        self.data_dir.join("blobs")
    }
    pub fn snapshots_dir(&self) -> PathBuf {
        self.data_dir.join("snapshots")
    }
    pub fn tmp_dir(&self) -> PathBuf {
        self.data_dir.join("tmp")
    }
    pub fn run_dir(&self) -> PathBuf {
        self.data_dir.join("run")
    }
    pub fn run_lock_file(&self) -> PathBuf {
        self.run_dir().join(KERNEL_LOCK_FILE_NAME)
    }
    pub fn repo_root(&self) -> PathBuf {
        self.data_dir.join("kernel").join("repo")
    }
    /// Control metadata JSON files (must never contain plugin state/config).
    /// Mapping is kept as a separate control file because schema/mapping
    /// declarations may legitimately update its structure; it is still
    /// validated to contain no plugin values.
    pub fn meta_json_paths(&self, vk_id: &str) -> Vec<PathBuf> {
        vec![self.kernel_json_file(), self.vkernel_file(vk_id)]
    }
}

/// Opens and validates an initialized profile. Missing/uninitialized/unwritable
/// data_dir fails closed with a clear code; it never falls back to a default.
pub fn open_profile(
    explicit_config_root: Option<&Path>,
    explicit_config_file: Option<&Path>,
) -> Result<Profile, ProfileError> {
    let bootstrap = BootstrapConfig::load(explicit_config_root, explicit_config_file)?;
    validate_config_root_layout_for(&bootstrap.config_root, &bootstrap.config_file)?;
    let Some(data_dir) = bootstrap.data_dir.clone() else {
        return Err(ProfileError::new(
            "DATA_DIR_REQUIRED",
            format!(
                "data_dir is not configured in {}; run `clevis init --data-dir <PATH>` (no default data directory is chosen automatically)",
                bootstrap.config_file.display()
            ),
        ));
    };
    validate_data_dir_location(&bootstrap.config_root, &data_dir)?;
    match fs::symlink_metadata(&data_dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
                return Err(ProfileError::new(
                    "DATA_DIR_CORRUPT",
                    format!("data_dir {} must be a directory", data_dir.display()),
                ));
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(ProfileError::new(
                "DATA_DIR_NOT_FOUND",
                format!(
                    "data_dir {} does not exist; select or create it with `clevis init --data-dir <PATH>`",
                    data_dir.display()
                ),
            ))
        }
        Err(error) => {
            return Err(ProfileError::new(
                "DATA_DIR_CORRUPT",
                format!("stat data_dir {}: {error}", data_dir.display()),
            ))
        }
    }
    probe_writable(&data_dir, "DATA_DIR_NOT_WRITABLE")?;
    read_layout_format(&data_dir)?;
    ensure_data_layout(&data_dir, false)?;
    let control_socket = bootstrap
        .control_socket
        .clone()
        .unwrap_or_else(|| data_dir.join(DEFAULT_CONTROL_SOCKET_REL));
    Ok(Profile {
        config_root: bootstrap.config_root,
        config_file: bootstrap.config_file,
        data_dir,
        control_socket,
        trust_policy: bootstrap
            .trust_policy
            .unwrap_or_else(|| "permissive".to_string()),
        trusted_keys: bootstrap.trusted_keys,
        default_kernel_services: bootstrap.default_kernel_services,
        default_public_plugins: bootstrap.default_public_plugins,
        retire_delay_ms: bootstrap.retire_delay_ms.unwrap_or(DEFAULT_RETIRE_DELAY_MS),
        drain_timeout_ms: bootstrap
            .drain_timeout_ms
            .unwrap_or(DEFAULT_DRAIN_TIMEOUT_MS),
        db_shards: bootstrap.db_shards.unwrap_or(DEFAULT_DB_SHARDS),
    })
}

/// Initializes a data_dir (format marker + standard kernel layout) and records
/// its absolute path as the tiny `data_dir` entry in `<config_root>/clevis.conf`.
pub fn init_profile(
    explicit_config_root: Option<&Path>,
    explicit_config_file: Option<&Path>,
    data_dir: &Path,
) -> Result<Profile, ProfileError> {
    let paths = RepoConfigPaths::resolve(explicit_config_root, explicit_config_file)
        .map_err(error_from_repo)?;
    let config_root = paths.config_root;
    let config_file = paths.config_file;
    match fs::symlink_metadata(&config_root) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
                return Err(ProfileError::new(
                    "CONFIG_ROOT_INVALID",
                    format!("config root {} must be a directory", config_root.display()),
                ));
            }
            validate_config_root_layout_for(&config_root, &config_file)?;
            let _ = crate::compat::set_permissions_mode(&config_root, 0o700);
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            fs::create_dir_all(&config_root).map_err(|error| {
                ProfileError::new(
                    "CONFIG_ROOT_INVALID",
                    format!("create config root {}: {error}", config_root.display()),
                )
            })?;
            let _ = crate::compat::set_permissions_mode(&config_root, 0o700);
        }
        Err(error) => {
            return Err(ProfileError::new(
                "CONFIG_ROOT_INVALID",
                format!("stat config root {}: {error}", config_root.display()),
            ))
        }
    }
    // Validate any existing bootstrap so init never silently rewrites an
    // invalid/legacy config file.
    let _existing = BootstrapConfig::load(Some(&config_root), None)?;

    let data_dir_abs = normalize_cli_data_dir(data_dir);
    validate_data_dir_location(&config_root, &data_dir_abs)?;
    let mut created_data_dir = false;
    let mut created_format = false;
    match fs::symlink_metadata(&data_dir_abs) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
                return Err(ProfileError::new(
                    "DATA_DIR_CORRUPT",
                    format!(
                        "data_dir {} must be a directory (symlinks are rejected)",
                        data_dir_abs.display()
                    ),
                ));
            }
            let has_format = layout_format_path(&data_dir_abs).exists();
            if has_format {
                read_layout_format(&data_dir_abs)?;
            } else {
                let mut has_entries = false;
                if let Ok(entries) = fs::read_dir(&data_dir_abs) {
                    for entry in entries.flatten() {
                        if entry.file_name() != std::ffi::OsStr::new("run") {
                            has_entries = true;
                            break;
                        }
                    }
                }
                if has_entries {
                    return Err(ProfileError::new(
                        "DATA_DIR_NOT_INITIALIZED",
                        format!(
                            "data_dir {} is not empty and has no kernel/format.json marker; refusing to initialize over existing data",
                            data_dir_abs.display()
                        ),
                    ));
                }
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            fs::create_dir_all(&data_dir_abs).map_err(|error| {
                ProfileError::new(
                    "DATA_DIR_NOT_WRITABLE",
                    format!("create data_dir {}: {error}", data_dir_abs.display()),
                )
            })?;
            let _ = crate::compat::set_permissions_mode(&data_dir_abs, 0o700);
            created_data_dir = true;
        }
        Err(error) => {
            return Err(ProfileError::new(
                "DATA_DIR_CORRUPT",
                format!("stat data_dir {}: {error}", data_dir_abs.display()),
            ))
        }
    }
    let init_result = (|| -> Result<(), ProfileError> {
        probe_writable(&data_dir_abs, "DATA_DIR_NOT_WRITABLE")?;
        ensure_data_layout(&data_dir_abs, created_data_dir)?;
        if !layout_format_path(&data_dir_abs).exists() {
            write_layout_format(&data_dir_abs, &LayoutFormat::new_now())?;
            created_format = true;
        }
        let _lock = ConfigLockGuard::acquire(&config_root)?;
        if let Some(parent) = config_file.parent() {
            if !parent.exists() {
                fs::create_dir_all(parent).map_err(|error| {
                    ProfileError::new(
                        "CONFIG_FILE_INVALID",
                        format!("create config dir {}: {error}", parent.display()),
                    )
                })?;
            }
        }
        crate::config::set_data_dir_file(&config_file, &config_root, &data_dir_abs)
            .map_err(error_from_repo)?;
        let _ = crate::compat::set_permissions_mode(&config_file, 0o600);
        let _ = crate::compat::set_permissions_mode(&config_root, 0o700);
        Ok(())
    })();
    if let Err(error) = init_result {
        if created_format {
            let _ = fs::remove_file(layout_format_path(&data_dir_abs));
        }
        if created_data_dir {
            let _ = fs::remove_dir_all(&data_dir_abs);
        }
        return Err(error);
    }
    reopen_profile_paths(&config_root, &config_file)
}

fn reopen_profile_paths(config_root: &Path, config_file: &Path) -> Result<Profile, ProfileError> {
    if config_file == config_root.join(CONFIG_FILE_NAME) {
        open_profile(Some(config_root), None)
    } else {
        open_profile(None, Some(config_file))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MigrationOutcome {
    pub old_data_dir: String,
    pub new_data_dir: String,
    pub files_copied: u64,
    pub bytes_copied: u64,
    pub old_data_dir_retained: bool,
    pub config_file: String,
}

/// Explicit data_dir migration: stop check -> copy+verify -> atomic config
/// switch. The old directory is never removed; failures roll back the config
/// and clean only the freshly copied target content.
pub fn migrate_profile(
    explicit_config_root: Option<&Path>,
    explicit_config_file: Option<&Path>,
    new_data_dir: &Path,
) -> Result<MigrationOutcome, ProfileError> {
    let current = open_profile(explicit_config_root, explicit_config_file)?;
    let old_data_dir = current.data_dir.clone();
    let new_abs = normalize_cli_data_dir(new_data_dir);
    validate_data_dir_location(&current.config_root, &new_abs)?;
    if new_abs == old_data_dir {
        return Err(ProfileError::new(
            "DATA_DIR_SAME_AS_CURRENT",
            format!(
                "new data_dir {} is already the current data_dir",
                new_abs.display()
            ),
        ));
    }
    if path_is_within(&new_abs, &old_data_dir) || path_is_within(&old_data_dir, &new_abs) {
        return Err(ProfileError::new(
            "DATA_DIR_OVERLAPS_CURRENT",
            format!(
                "new data_dir {} overlaps current data_dir {}",
                new_abs.display(),
                old_data_dir.display()
            ),
        ));
    }
    // Running kernel holds an exclusive lock on <old>/run/kernel.lock.
    let Some(_old_lock) = try_lock_data_dir(&old_data_dir)? else {
        return Err(ProfileError::new(
            "DATA_DIR_CHANGE_REQUIRES_STOP",
            format!(
                "data_dir {} is in use by a running kernel; stop all v-kernels and the host before migrating",
                old_data_dir.display()
            ),
        ));
    };

    let mut new_created = false;
    match fs::symlink_metadata(&new_abs) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
                return Err(ProfileError::new(
                    "DATA_DIR_CORRUPT",
                    format!("new data_dir {} must be a directory", new_abs.display()),
                ));
            }
            let mut empty = true;
            if let Ok(entries) = fs::read_dir(&new_abs) {
                if entries.flatten().next().is_some() {
                    empty = false;
                }
            }
            if !empty {
                return Err(ProfileError::new(
                    "DATA_DIR_NOT_EMPTY",
                    format!(
                        "new data_dir {} must be empty before migration",
                        new_abs.display()
                    ),
                ));
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            fs::create_dir_all(&new_abs).map_err(|error| {
                ProfileError::new(
                    "DATA_DIR_NOT_WRITABLE",
                    format!("create new data_dir {}: {error}", new_abs.display()),
                )
            })?;
            let _ = crate::compat::set_permissions_mode(&new_abs, 0o700);
            new_created = true;
        }
        Err(error) => {
            return Err(ProfileError::new(
                "DATA_DIR_CORRUPT",
                format!("stat new data_dir {}: {error}", new_abs.display()),
            ))
        }
    }
    probe_writable(&new_abs, "DATA_DIR_NOT_WRITABLE")?;

    let source_size = dir_size(&old_data_dir);
    if let Some(available) = available_free_bytes(&new_abs) {
        if available < source_size.saturating_add(MIGRATION_FREE_MARGIN) {
            cleanup_new_dir(&new_abs, new_created, &[]);
            return Err(ProfileError::new(
                "DATA_DIR_FULL",
                format!(
                    "new data_dir {} has {} bytes available but {} bytes + {} byte margin are required",
                    new_abs.display(),
                    available,
                    source_size,
                    MIGRATION_FREE_MARGIN
                ),
            ));
        }
    }

    let staging = new_abs.join(format!("{MIGRATION_TEMP_PREFIX}{}", unique_nonce()));
    let mut moved: Vec<PathBuf> = Vec::new();
    let copy_result = (|| -> Result<(u64, u64), ProfileError> {
        fs::create_dir(&staging).map_err(|error| {
            ProfileError::new(
                "DATA_DIR_MIGRATION_FAILED",
                format!("create staging {}: {error}", staging.display()),
            )
        })?;
        let mut totals = (0u64, 0u64);
        for entry in fs::read_dir(&old_data_dir).map_err(|error| {
            ProfileError::new(
                "DATA_DIR_MIGRATION_FAILED",
                format!("read old data_dir {}: {error}", old_data_dir.display()),
            )
        })? {
            let entry = entry.map_err(|error| {
                ProfileError::new(
                    "DATA_DIR_MIGRATION_FAILED",
                    format!("read old data_dir entry: {error}"),
                )
            })?;
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            if name_str == "run" || name_str == "tmp" || name_str.starts_with(MIGRATION_TEMP_PREFIX)
            {
                continue;
            }
            let src = entry.path();
            let dst = staging.join(&name);
            copy_tree_verified(&src, &dst, &mut totals)?;
        }
        // Write a fresh format marker into the staged kernel layout.
        let staged_format = staging.join("kernel").join("format.json");
        let format_bytes =
            serde_json::to_vec_pretty(&LayoutFormat::new_now()).map_err(|error| {
                ProfileError::new(
                    "DATA_DIR_MIGRATION_FAILED",
                    format!("encode layout format: {error}"),
                )
            })?;
        atomic_write_file(&staged_format, &format_bytes, false).map_err(|error| {
            ProfileError::new(
                "DATA_DIR_MIGRATION_FAILED",
                format!("write staged format marker: {error}"),
            )
        })?;
        verify_tree_matches(&old_data_dir, &staging, &["run", "tmp"])?;
        Ok(totals)
    })();
    let (files_copied, bytes_copied) = match copy_result {
        Ok(totals) => totals,
        Err(error) => {
            let _ = fs::remove_dir_all(&staging);
            cleanup_new_dir(&new_abs, new_created, &moved);
            return Err(prepend_code("DATA_DIR_MIGRATION_FAILED", error));
        }
    };

    // Move staged entries into the final new root.
    let move_result = (|| -> Result<(), ProfileError> {
        let mut entries: Vec<_> = fs::read_dir(&staging)
            .map_err(|error| {
                ProfileError::new(
                    "DATA_DIR_MIGRATION_FAILED",
                    format!("read staging {}: {error}", staging.display()),
                )
            })?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| {
                ProfileError::new(
                    "DATA_DIR_MIGRATION_FAILED",
                    format!("read staging entry: {error}"),
                )
            })?;
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            let name = entry.file_name();
            let dest = new_abs.join(&name);
            if dest.exists() {
                return Err(ProfileError::new(
                    "DATA_DIR_MIGRATION_FAILED",
                    format!("target {} already exists", dest.display()),
                ));
            }
            fs::rename(entry.path(), &dest).map_err(|error| {
                ProfileError::new(
                    "DATA_DIR_MIGRATION_FAILED",
                    format!(
                        "move staged {} to {}: {error}",
                        name.to_string_lossy(),
                        dest.display()
                    ),
                )
            })?;
            moved.push(dest);
        }
        fs::remove_dir(&staging).map_err(|error| {
            ProfileError::new(
                "DATA_DIR_MIGRATION_FAILED",
                format!("remove staging {}: {error}", staging.display()),
            )
        })?;
        read_layout_format(&new_abs)?;
        ensure_data_layout(&new_abs, false)?;
        probe_writable(&new_abs, "DATA_DIR_NOT_WRITABLE")?;
        Ok(())
    })();
    if let Err(error) = move_result {
        let _ = fs::remove_dir_all(&staging);
        cleanup_new_dir(&new_abs, new_created, &moved);
        return Err(prepend_code("DATA_DIR_MIGRATION_FAILED", error));
    }

    // Atomic config switch under the config lock.
    let switch_result = (|| -> Result<(), ProfileError> {
        let _lock = ConfigLockGuard::acquire(&current.config_root)?;
        crate::config::set_data_dir_file(&current.config_file, &current.config_root, &new_abs)
            .map_err(error_from_repo)?;
        let _ = crate::compat::set_permissions_mode(&current.config_file, 0o600);
        match reopen_profile_paths(&current.config_root, &current.config_file) {
            Ok(profile) if profile.data_dir == new_abs => Ok(()),
            Ok(profile) => Err(ProfileError::new(
                "DATA_DIR_MIGRATION_FAILED",
                format!(
                    "config verification resolved data_dir {} instead of {}",
                    profile.data_dir.display(),
                    new_abs.display()
                ),
            )),
            Err(error) => Err(ProfileError::new(
                "DATA_DIR_MIGRATION_FAILED",
                format!("verify migrated profile: {}", error.message),
            )),
        }
    })();
    if let Err(error) = switch_result {
        // Restore old config pointer and remove the fresh copy.
        let _ = crate::config::set_data_dir_file(
            &current.config_file,
            &current.config_root,
            &old_data_dir,
        );
        cleanup_new_dir(&new_abs, new_created, &moved);
        return Err(prepend_code("DATA_DIR_MIGRATION_FAILED", error));
    }

    Ok(MigrationOutcome {
        old_data_dir: old_data_dir.to_string_lossy().into_owned(),
        new_data_dir: new_abs.to_string_lossy().into_owned(),
        files_copied,
        bytes_copied,
        old_data_dir_retained: true,
        config_file: current.config_file.to_string_lossy().into_owned(),
    })
}

fn prepend_code(code: &'static str, error: ProfileError) -> ProfileError {
    if error.code == "DATA_DIR_MIGRATION_FAILED" {
        error
    } else {
        ProfileError::new(code, format!("{}: {}", error.code, error.message))
    }
}

fn cleanup_new_dir(new_abs: &Path, new_created: bool, moved: &[PathBuf]) {
    for path in moved {
        if path.is_dir() {
            let _ = fs::remove_dir_all(path);
        } else {
            let _ = fs::remove_file(path);
        }
    }
    if new_created {
        let _ = fs::remove_dir_all(new_abs);
    }
}

fn copy_tree_verified(src: &Path, dst: &Path, totals: &mut (u64, u64)) -> Result<(), ProfileError> {
    let meta = fs::symlink_metadata(src).map_err(|error| {
        ProfileError::new(
            "DATA_DIR_MIGRATION_FAILED",
            format!("stat {}: {error}", src.display()),
        )
    })?;
    if meta.file_type().is_symlink() {
        return Err(ProfileError::new(
            "DATA_DIR_MIGRATION_FAILED",
            format!("refusing to migrate symlink {}", src.display()),
        ));
    }
    if meta.file_type().is_dir() {
        fs::create_dir_all(dst).map_err(|error| {
            ProfileError::new(
                "DATA_DIR_MIGRATION_FAILED",
                format!("create {}: {error}", dst.display()),
            )
        })?;
        let _ = crate::compat::set_permissions_mode(dst, 0o700);
        let mut entries: Vec<_> = fs::read_dir(src)
            .map_err(|error| {
                ProfileError::new(
                    "DATA_DIR_MIGRATION_FAILED",
                    format!("read {}: {error}", src.display()),
                )
            })?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| {
                ProfileError::new(
                    "DATA_DIR_MIGRATION_FAILED",
                    format!("read entry in {}: {error}", src.display()),
                )
            })?;
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            copy_tree_verified(&entry.path(), &dst.join(entry.file_name()), totals)?;
        }
    } else if meta.file_type().is_file() {
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent).map_err(|error| {
                ProfileError::new(
                    "DATA_DIR_MIGRATION_FAILED",
                    format!("create {}: {error}", parent.display()),
                )
            })?;
        }
        let source_hash = hash_file(src)?;
        let mut input = File::open(src).map_err(|error| {
            ProfileError::new(
                "DATA_DIR_MIGRATION_FAILED",
                format!("open {}: {error}", src.display()),
            )
        })?;
        let mut output = OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(dst)
            .map_err(|error| {
                ProfileError::new(
                    "DATA_DIR_MIGRATION_FAILED",
                    format!("create {}: {error}", dst.display()),
                )
            })?;
        let mut buffer = [0u8; 64 * 1024];
        loop {
            let read = input.read(&mut buffer).map_err(|error| {
                ProfileError::new(
                    "DATA_DIR_MIGRATION_FAILED",
                    format!("read {}: {error}", src.display()),
                )
            })?;
            if read == 0 {
                break;
            }
            output.write_all(&buffer[..read]).map_err(|error| {
                ProfileError::new(
                    "DATA_DIR_MIGRATION_FAILED",
                    format!("write {}: {error}", dst.display()),
                )
            })?;
        }
        output.sync_all().map_err(|error| {
            ProfileError::new(
                "DATA_DIR_MIGRATION_FAILED",
                format!("fsync {}: {error}", dst.display()),
            )
        })?;
        drop(output);
        let copied_hash = hash_file(dst)?;
        if copied_hash != source_hash {
            return Err(ProfileError::new(
                "DATA_DIR_MIGRATION_FAILED",
                format!(
                    "hash mismatch after copying {}: expected {}, got {}",
                    src.display(),
                    source_hash,
                    copied_hash
                ),
            ));
        }
        if let Ok(perms) = fs::metadata(src).map(|m| m.permissions()) {
            let _ = fs::set_permissions(dst, perms);
        }
        totals.0 += 1;
        totals.1 = totals.1.saturating_add(meta.len());
    } else {
        return Err(ProfileError::new(
            "DATA_DIR_MIGRATION_FAILED",
            format!("unsupported file type at {}", src.display()),
        ));
    }
    Ok(())
}

fn hash_file(path: &Path) -> Result<String, ProfileError> {
    let mut file = File::open(path).map_err(|error| {
        ProfileError::new(
            "DATA_DIR_MIGRATION_FAILED",
            format!("open {}: {error}", path.display()),
        )
    })?;
    let mut hasher = sha2::Sha256::new();
    use sha2::Digest;
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer).map_err(|error| {
            ProfileError::new(
                "DATA_DIR_MIGRATION_FAILED",
                format!("read {}: {error}", path.display()),
            )
        })?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(crate::util::hex_encode(&hasher.finalize()))
}

/// Verifies that every regular file under `source` (except skipped top-level
/// names) exists under `dest` with matching content (the staged format marker
/// is updated intentionally, so verify `kernel/format.json` separately).
fn verify_tree_matches(source: &Path, dest: &Path, skip_top: &[&str]) -> Result<(), ProfileError> {
    fn visit(
        source: &Path,
        dest: &Path,
        current_src: &Path,
        is_top: bool,
        skip_top: &[&str],
    ) -> Result<(), ProfileError> {
        let mut entries: Vec<_> = fs::read_dir(current_src)
            .map_err(|error| {
                ProfileError::new(
                    "DATA_DIR_MIGRATION_FAILED",
                    format!("read {}: {error}", current_src.display()),
                )
            })?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| {
                ProfileError::new(
                    "DATA_DIR_MIGRATION_FAILED",
                    format!("read entry in {}: {error}", current_src.display()),
                )
            })?;
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            if is_top && skip_top.contains(&name_str.as_ref()) {
                continue;
            }
            let src_path = entry.path();
            let rel = src_path.strip_prefix(source).unwrap_or(&src_path);
            let dst_path = dest.join(rel);
            let meta = fs::symlink_metadata(&src_path).map_err(|error| {
                ProfileError::new(
                    "DATA_DIR_MIGRATION_FAILED",
                    format!("stat {}: {error}", src_path.display()),
                )
            })?;
            if meta.file_type().is_dir() {
                visit(source, dest, &src_path, false, skip_top)?;
            } else if meta.file_type().is_file() {
                if rel == Path::new("kernel").join("format.json") {
                    continue;
                }
                if !dst_path.is_file() {
                    return Err(ProfileError::new(
                        "DATA_DIR_MIGRATION_FAILED",
                        format!("migrated copy missing file {}", dst_path.display()),
                    ));
                }
                if hash_file(&src_path)? != hash_file(&dst_path)? {
                    return Err(ProfileError::new(
                        "DATA_DIR_MIGRATION_FAILED",
                        format!("migrated copy hash mismatch at {}", dst_path.display()),
                    ));
                }
            }
        }
        Ok(())
    }
    visit(source, dest, source, true, skip_top)
}

#[cfg(unix)]
fn available_free_bytes(path: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let c_path = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::statvfs(c_path.as_ptr(), &mut stat) };
    if rc != 0 {
        return None;
    }
    let frsize = if stat.f_frsize > 0 {
        stat.f_frsize as u64
    } else {
        stat.f_bsize as u64
    };
    Some((stat.f_bavail as u64).saturating_mul(frsize))
}

#[cfg(not(unix))]
fn available_free_bytes(_path: &Path) -> Option<u64> {
    // Free-space preflight is best-effort; Windows reports via its own API in
    // a future port. Callers already tolerate `None`.
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT: AtomicU64 = AtomicU64::new(1);

    struct TempTree(PathBuf);
    impl Drop for TempTree {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn temp_tree(name: &str) -> TempTree {
        let nonce = unique_nonce();
        let dir = std::env::temp_dir().join(format!(
            "clevis-profile-{name}-{}-{nonce}",
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        TempTree(dir)
    }

    fn init(dir: &Path) -> Profile {
        let config_root = dir.join("config-root");
        let data_dir = dir.join("user-data");
        init_profile(Some(&config_root), None, &data_dir).unwrap()
    }

    #[test]
    fn init_creates_tiny_config_root_and_layout_marker() {
        let temp = temp_tree("init");
        let profile = init(&temp.0);
        let entries: Vec<String> = fs::read_dir(&profile.config_root)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(entries, vec![CONFIG_FILE_NAME.to_string()]);
        let text = fs::read_to_string(&profile.config_file).unwrap();
        assert!(text.contains(&format!("data_dir {}", profile.data_dir.display())));
        assert!(profile.format_file().is_file());
        assert!(profile.vkernels_dir().is_dir());
        assert!(profile.audit_dir().is_dir());
        assert!(profile.repo_root().is_dir());
        assert_eq!(
            profile.control_socket,
            profile.data_dir.join(DEFAULT_CONTROL_SOCKET_REL)
        );
        assert!(!profile.config_root.join("plugins").exists());
    }

    #[test]
    fn init_fails_closed_for_relative_config_and_overlap() {
        let temp = temp_tree("overlap");
        let config_root = temp.0.join("config");
        fs::create_dir_all(&config_root).unwrap();
        fs::write(
            config_root.join(CONFIG_FILE_NAME),
            "data_dir relative/path\n",
        )
        .unwrap();
        let error = open_profile(Some(&config_root), None).unwrap_err();
        assert_eq!(error.code(), "DATA_DIR_NOT_ABSOLUTE");
        let error = init_profile(Some(&config_root), None, &temp.0.join("data")).unwrap_err();
        assert!(error.code() == "CONFIG_FILE_INVALID" || error.code() == "DATA_DIR_NOT_ABSOLUTE");

        let temp2 = temp_tree("overlap2");
        let config_root = temp2.0.join("config");
        let inside = config_root.join("data");
        let error = init_profile(Some(&config_root), None, &inside).unwrap_err();
        assert_eq!(error.code(), "DATA_DIR_INSIDE_CONFIG_ROOT");
        assert!(!inside.exists());
    }

    #[test]
    fn open_fails_closed_for_missing_uninitialized_and_unwritable_data_dir() {
        let temp = temp_tree("missing");
        let config_root = temp.0.join("config");
        fs::create_dir_all(&config_root).unwrap();
        let error = open_profile(Some(&config_root), None).unwrap_err();
        assert_eq!(error.code(), "DATA_DIR_REQUIRED");

        let data_dir = temp.0.join("data");
        fs::write(
            config_root.join(CONFIG_FILE_NAME),
            format!("data_dir {}\n", data_dir.display()),
        )
        .unwrap();
        let error = open_profile(Some(&config_root), None).unwrap_err();
        assert_eq!(error.code(), "DATA_DIR_NOT_FOUND");

        fs::create_dir_all(&data_dir).unwrap();
        let error = open_profile(Some(&config_root), None).unwrap_err();
        assert_eq!(error.code(), "DATA_DIR_NOT_INITIALIZED");

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let temp2 = temp_tree("readonly");
            let profile = init(&temp2.0);
            let mut perms = fs::metadata(&profile.data_dir).unwrap().permissions();
            perms.set_mode(0o500);
            fs::set_permissions(&profile.data_dir, perms).unwrap();
            let error = open_profile(Some(&profile.config_root), None).unwrap_err();
            // Running as root could bypass permissions; otherwise this is fail-closed.
            if unsafe { libc::geteuid() } != 0 {
                assert_eq!(error.code(), "DATA_DIR_NOT_WRITABLE");
            }
            let mut perms = fs::metadata(&profile.data_dir).unwrap().permissions();
            perms.set_mode(0o700);
            fs::set_permissions(&profile.data_dir, perms).unwrap();
        }
    }

    #[test]
    fn config_root_rejects_legacy_data_entries() {
        let temp = temp_tree("legacy");
        let profile = init(&temp.0);
        fs::create_dir_all(profile.config_root.join("plugins")).unwrap();
        let error = open_profile(Some(&profile.config_root), None).unwrap_err();
        assert_eq!(error.code(), "CONFIG_ROOT_INVALID");
        assert!(error.to_string().contains("legacy data"));
    }

    #[test]
    fn migrate_copies_verifies_switches_config_and_retains_old_dir() {
        let temp = temp_tree("migrate");
        let profile = init(&temp.0);
        fs::write(profile.data_dir.join("kernel").join("kernel.json"), "{}\n").unwrap();
        fs::create_dir_all(profile.store_db_dir("store-00000001")).unwrap();
        fs::write(
            profile.store_db_dir("store-00000001").join("store.db"),
            b"alpha-row",
        )
        .unwrap();
        let new_dir = temp.0.join("new-data");
        let outcome = migrate_profile(Some(&profile.config_root), None, &new_dir).unwrap();
        assert_eq!(outcome.old_data_dir, profile.data_dir.to_string_lossy());
        assert!(outcome.old_data_dir_retained);
        assert!(outcome.files_copied >= 2);
        assert!(profile.data_dir.join("kernel/kernel.json").is_file());
        assert_eq!(
            fs::read(new_dir.join("stores/store-00000001/db/store.db")).unwrap(),
            b"alpha-row"
        );
        assert!(new_dir.join("kernel/format.json").is_file());
        let reopened = open_profile(Some(&profile.config_root), None).unwrap();
        assert_eq!(reopened.data_dir, lexical_absolute(&new_dir));
        assert!(profile.config_file.is_file());
        let entries: Vec<String> = fs::read_dir(&profile.config_root)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(entries, vec![CONFIG_FILE_NAME.to_string()]);
        // Old directory is untouched as a backup.
        assert!(profile.data_dir.join("kernel/kernel.json").is_file());
    }

    #[test]
    fn migrate_rejects_non_empty_target_and_same_dir() {
        let temp = temp_tree("migrate-reject");
        let profile = init(&temp.0);

        let non_empty = temp.0.join("non-empty");
        fs::create_dir_all(&non_empty).unwrap();
        fs::write(non_empty.join("junk"), b"x").unwrap();
        let error = migrate_profile(Some(&profile.config_root), None, &non_empty).unwrap_err();
        assert_eq!(error.code(), "DATA_DIR_NOT_EMPTY");

        let error =
            migrate_profile(Some(&profile.config_root), None, &profile.data_dir).unwrap_err();
        assert_eq!(error.code(), "DATA_DIR_SAME_AS_CURRENT");
        assert_eq!(
            open_profile(Some(&profile.config_root), None)
                .unwrap()
                .data_dir,
            profile.data_dir
        );
    }

    // The busy-target rejection relies on advisory `flock` exclusion, which the
    // Windows compatibility build does not enforce (see crate::compat).
    #[cfg(unix)]
    #[test]
    fn migrate_rejects_busy_target_when_kernel_lock_held() {
        let temp = temp_tree("migrate-busy");
        let profile = init(&temp.0);
        let lock = try_lock_data_dir(&profile.data_dir).unwrap().unwrap();
        let error =
            migrate_profile(Some(&profile.config_root), None, &temp.0.join("new-a")).unwrap_err();
        assert_eq!(error.code(), "DATA_DIR_CHANGE_REQUIRES_STOP");
        drop(lock);
    }

    #[cfg(unix)]
    #[test]
    fn migrate_copy_failure_rolls_back_config_and_cleans_new_dir() {
        let temp = temp_tree("migrate-rollback");
        let profile = init(&temp.0);
        // A symlink inside data_dir makes the copy fail after staging starts.
        std::os::unix::fs::symlink(
            profile.data_dir.join("kernel"),
            profile.data_dir.join("kernel").join("bad-link"),
        )
        .unwrap();
        let new_dir = temp.0.join("new-data");
        let error = migrate_profile(Some(&profile.config_root), None, &new_dir).unwrap_err();
        assert_eq!(error.code(), "DATA_DIR_MIGRATION_FAILED");
        let reopened = open_profile(Some(&profile.config_root), None).unwrap();
        assert_eq!(reopened.data_dir, profile.data_dir);
        assert!(!new_dir.exists(), "fresh target dir cleaned on rollback");
        let entries: Vec<String> = fs::read_dir(&profile.config_root)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(entries, vec![CONFIG_FILE_NAME.to_string()]);
    }

    #[test]
    fn bootstrap_parses_small_defaults_and_rejects_unknown_keys_and_bad_format() {
        let temp = temp_tree("bootstrap");
        let config_root = temp.0.join("config");
        let data_dir = temp.0.join("data");
        fs::create_dir_all(&config_root).unwrap();
        fs::write(
            config_root.join(CONFIG_FILE_NAME),
            format!(
                "data_dir {}\ndefault_kernel_services nexusdb,storage-data\nretire_delay_ms 2500\n",
                data_dir.display()
            ),
        )
        .unwrap();
        let bootstrap = BootstrapConfig::load(Some(&config_root), None).unwrap();
        assert_eq!(
            bootstrap.default_kernel_services.unwrap(),
            vec!["nexusdb", "storage-data"]
        );
        assert_eq!(bootstrap.retire_delay_ms, Some(2500));

        fs::write(
            config_root.join(CONFIG_FILE_NAME),
            format!("data_dir {}\nsecret plugin_state x\n", data_dir.display()),
        )
        .unwrap();
        let error = BootstrapConfig::load(Some(&config_root), None).unwrap_err();
        assert_eq!(error.code(), "CONFIG_FILE_INVALID");

        fs::write(
            config_root.join(CONFIG_FILE_NAME),
            format!("data_dir {}\n", data_dir.display()),
        )
        .unwrap();
        fs::create_dir_all(data_dir.join("kernel")).unwrap();
        fs::write(
            layout_format_path(&data_dir),
            "{\"format_version\":9,\"root_kind\":\"clevis-data\",\"created_at_ms\":1}",
        )
        .unwrap();
        let error = open_profile(Some(&config_root), None).unwrap_err();
        assert_eq!(error.code(), "DATA_DIR_FORMAT_UNSUPPORTED");
    }
}
