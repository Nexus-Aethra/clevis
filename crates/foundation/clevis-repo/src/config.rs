//! Bootstrap configuration location and data_dir resolution.
//!
//! Layout rule for the dual-root model:
//! - The config root (default `$HOME/.clevis` on Unix and `%APPDATA%\\Clevis`
//!   on Windows, matching Clevis' existing Windows packaging convention) only
//!   holds the tiny `clevis.conf` bootstrap file (and at most equally small
//!   bootstrap files later). Repo metadata, immutable packages, revisions,
//!   stores and plugin data must never be written here.
//! - `data_dir` is chosen by the user and recorded as `data_dir <path>` in
//!   `clevis.conf` (the same line-based DSL used by the host config). All
//!   repository files live under `<data_dir>/kernel/repo/` and all physical
//!   DB/store data lives under `<data_dir>/`.
//! - Plugin and v-kernel instance business data belongs only in kernel-managed
//!   physical stores under `<data_dir>/stores/` (implemented by later phases);
//!   it is never written into this config file or JSON metadata. This crate
//!   only writes paths/hashes/package metadata, and its config file only
//!   records control paths.

use crate::error::RepoError;
use crate::util::{atomic_write_file, lexical_absolute, path_is_within, MAX_CONFIG_BYTES};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

pub const CONFIG_FILE_NAME: &str = "clevis.conf";
pub const CONFIG_FORMAT_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoConfigPaths {
    pub config_root: PathBuf,
    pub config_file: PathBuf,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RepoConfigView {
    pub format_version: u32,
    pub config_root: String,
    pub config_file: String,
    pub config_exists: bool,
    pub configured_data_dir: Option<String>,
    pub effective_data_dir: Option<String>,
    pub data_dir_source: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataDirSource {
    Flag,
    Config,
    Env,
}

impl DataDirSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Flag => "flag",
            Self::Config => "config",
            Self::Env => "env",
        }
    }
}

#[derive(Debug, Clone)]
pub struct RepoConfig {
    pub config_root: PathBuf,
    pub config_file: PathBuf,
    pub config_exists: bool,
    pub data_dir: Option<PathBuf>,
}

/// Default config root when neither CLI flags nor environment override it.
///
/// Unix follows the requested `.clevis` root under the user's home directory.
/// Windows follows Clevis' existing installer convention of `%APPDATA%\\Clevis`.
pub fn default_config_root() -> PathBuf {
    if cfg!(windows) {
        if let Some(appdata) = env_nonempty("APPDATA") {
            return PathBuf::from(appdata).join("Clevis");
        }
        if let Some(profile) = env_nonempty("USERPROFILE") {
            return PathBuf::from(profile).join(".clevis");
        }
        return PathBuf::from(".clevis");
    }
    if let Some(home) = env_nonempty("HOME") {
        return PathBuf::from(home).join(".clevis");
    }
    PathBuf::from(".clevis")
}

fn env_nonempty(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

impl RepoConfigPaths {
    pub fn resolve(
        explicit_config_root: Option<&Path>,
        explicit_config_file: Option<&Path>,
    ) -> Result<Self, RepoError> {
        if explicit_config_root.is_some() && explicit_config_file.is_some() {
            return Err(RepoError::config(
                "clevis repo",
                "specify either --config-root DIR or --config FILE, not both",
            ));
        }
        let config_file = if let Some(file) = explicit_config_file {
            lexical_absolute(file)
        } else if let Some(root) = explicit_config_root {
            lexical_absolute(root).join(CONFIG_FILE_NAME)
        } else if let Some(file) = env_nonempty("CLEVIS_CONFIG") {
            lexical_absolute(Path::new(&file))
        } else if let Some(root) = env_nonempty("CLEVIS_CONFIG_ROOT") {
            lexical_absolute(Path::new(&root)).join(CONFIG_FILE_NAME)
        } else {
            lexical_absolute(&default_config_root()).join(CONFIG_FILE_NAME)
        };
        let config_root = config_file
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .map(Path::to_path_buf)
            .unwrap_or_else(|| lexical_absolute(Path::new(".")));
        let config_file = if explicit_config_file.is_some() {
            lexical_absolute(&config_file)
        } else {
            config_root.join(CONFIG_FILE_NAME)
        };
        Ok(Self {
            config_root,
            config_file,
        })
    }
}

impl RepoConfig {
    pub fn load(
        explicit_config_root: Option<&Path>,
        explicit_config_file: Option<&Path>,
    ) -> Result<Self, RepoError> {
        let paths = RepoConfigPaths::resolve(explicit_config_root, explicit_config_file)?;
        if let Ok(meta) = fs::symlink_metadata(&paths.config_root) {
            if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
                return Err(RepoError::config(
                    &paths.config_root,
                    "config root must be a directory",
                ));
            }
        }
        let (config_exists, data_dir) = load_config_file(&paths.config_file, &paths.config_root)?;
        Ok(Self {
            config_root: paths.config_root,
            config_file: paths.config_file,
            config_exists,
            data_dir,
        })
    }

    pub fn resolve_data_dir(
        &self,
        explicit_data_dir: Option<&Path>,
    ) -> Result<(PathBuf, DataDirSource), RepoError> {
        let (data_dir, source) = if let Some(dir) = explicit_data_dir {
            (dir.to_path_buf(), DataDirSource::Flag)
        } else if let Some(dir) = &self.data_dir {
            (dir.clone(), DataDirSource::Config)
        } else if let Some(env_dir) = env_nonempty("CLEVIS_DATA_DIR") {
            (PathBuf::from(env_dir), DataDirSource::Env)
        } else {
            return Err(RepoError::config(
                &self.config_file,
                "data_dir is not configured; set `data_dir <path>` in this file, pass --data-dir DIR, or run `clevis repo config set-data-dir DIR`",
            ));
        };
        validate_data_dir_location(&self.config_root, &data_dir)?;
        Ok((data_dir, source))
    }

    pub fn view(&self, explicit_data_dir: Option<&Path>) -> RepoConfigView {
        let (effective, source) = if let Some(dir) = explicit_data_dir {
            (Some(dir.to_path_buf()), Some(DataDirSource::Flag))
        } else if let Some(dir) = &self.data_dir {
            (Some(dir.clone()), Some(DataDirSource::Config))
        } else if let Some(env_dir) = env_nonempty("CLEVIS_DATA_DIR") {
            (Some(PathBuf::from(env_dir)), Some(DataDirSource::Env))
        } else {
            (None, None)
        };
        RepoConfigView {
            format_version: CONFIG_FORMAT_VERSION,
            config_root: self.config_root.to_string_lossy().into_owned(),
            config_file: self.config_file.to_string_lossy().into_owned(),
            config_exists: self.config_exists,
            configured_data_dir: self
                .data_dir
                .as_ref()
                .map(|path| path.to_string_lossy().into_owned()),
            effective_data_dir: effective.map(|path| path.to_string_lossy().into_owned()),
            data_dir_source: source.map(|source| source.as_str().to_string()),
        }
    }
}

pub fn validate_data_dir_location(config_root: &Path, data_dir: &Path) -> Result<(), RepoError> {
    if path_is_within(data_dir, config_root) {
        return Err(RepoError::data_dir(
            data_dir,
            format!(
                "data_dir must be outside the config root {}; the config root only holds the small bootstrap config",
                config_root.display()
            ),
        ));
    }
    Ok(())
}

/// Persists `data_dir` into `<config_root>/clevis.conf` using the existing
/// line-based `clevis.conf` convention. Only this small config file is written;
/// repository/package data is never created inside the config root.
pub fn set_data_dir(config_root: &Path, data_dir: &Path) -> Result<PathBuf, RepoError> {
    let config_root = lexical_absolute(config_root);
    set_data_dir_file(&config_root.join(CONFIG_FILE_NAME), &config_root, data_dir)
}

/// Writes `data_dir` into an explicit config file (used by `--config FILE`).
pub fn set_data_dir_file(
    config_file: &Path,
    config_root: &Path,
    data_dir: &Path,
) -> Result<PathBuf, RepoError> {
    let config_root = lexical_absolute(config_root);
    let config_file = lexical_absolute(config_file);
    let data_dir_abs = lexical_absolute(data_dir);
    validate_data_dir_location(&config_root, &data_dir_abs)?;
    let data_dir_text = data_dir_abs.to_string_lossy().into_owned();
    if data_dir_text.contains('\n') || data_dir_text.contains('\r') {
        return Err(RepoError::data_dir(
            &data_dir_abs,
            "data_dir path must not contain newline characters",
        ));
    }
    if let Ok(meta) = fs::symlink_metadata(&config_root) {
        if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
            return Err(RepoError::config(
                &config_root,
                "config root must be a directory",
            ));
        }
    } else {
        fs::create_dir_all(&config_root).map_err(|error| {
            RepoError::config(&config_root, format!("create config root failed: {error}"))
        })?;
    }
    let mut kept_lines = Vec::new();
    if config_file.exists() {
        let meta = fs::symlink_metadata(&config_file)
            .map_err(|error| RepoError::config(&config_file, format!("stat config: {error}")))?;
        if meta.file_type().is_symlink() || !meta.file_type().is_file() {
            return Err(RepoError::config(
                &config_file,
                "config path must be a regular file",
            ));
        }
        if meta.len() > MAX_CONFIG_BYTES {
            return Err(RepoError::config(
                &config_file,
                format!(
                    "config file size {} exceeds limit {} bytes",
                    meta.len(),
                    MAX_CONFIG_BYTES
                ),
            ));
        }
        let text = fs::read_to_string(&config_file)
            .map_err(|error| RepoError::config(&config_file, format!("read config: {error}")))?;
        for line in text.lines() {
            let trimmed = line.split('#').next().unwrap_or("").trim();
            if trimmed.is_empty() {
                kept_lines.push(line.to_string());
                continue;
            }
            let key = trimmed.split_whitespace().next().unwrap_or("");
            if key == "data_dir" {
                continue;
            }
            kept_lines.push(line.to_string());
        }
    }
    let mut content = String::new();
    for line in kept_lines {
        content.push_str(&line);
        content.push('\n');
    }
    content.push_str("data_dir ");
    content.push_str(&data_dir_text);
    content.push('\n');
    if content.len() as u64 > MAX_CONFIG_BYTES {
        return Err(RepoError::config(
            &config_file,
            format!(
                "config content {} bytes exceeds limit {} bytes",
                content.len(),
                MAX_CONFIG_BYTES
            ),
        ));
    }
    atomic_write_file(&config_file, content.as_bytes(), false)?;
    Ok(config_file)
}

fn load_config_file(
    config_file: &Path,
    config_root: &Path,
) -> Result<(bool, Option<PathBuf>), RepoError> {
    let meta = match fs::symlink_metadata(config_file) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok((false, None)),
        Err(error) => {
            return Err(RepoError::config(
                config_file,
                format!("stat config: {error}"),
            ))
        }
    };
    if meta.file_type().is_symlink() || !meta.file_type().is_file() {
        return Err(RepoError::config(
            config_file,
            "config path must be a regular file",
        ));
    }
    if meta.len() > MAX_CONFIG_BYTES {
        return Err(RepoError::config(
            config_file,
            format!(
                "config file size {} exceeds limit {} bytes",
                meta.len(),
                MAX_CONFIG_BYTES
            ),
        ));
    }
    let text = fs::read_to_string(config_file)
        .map_err(|error| RepoError::config(config_file, format!("read config: {error}")))?;
    let mut data_dir: Option<PathBuf> = None;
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
            return Err(RepoError::config(
                config_file,
                format!("config line {line_no}: missing value for {key}"),
            ));
        }
        if key != "data_dir" {
            continue;
        }
        if data_dir.is_some() {
            return Err(RepoError::config(
                config_file,
                format!("config line {line_no}: duplicate data_dir"),
            ));
        }
        let unquoted = strip_quotes(value);
        let (expanded, from_env) = expand_config_value(unquoted, config_file, line_no)?;
        let path = PathBuf::from(expanded);
        let resolved = if from_env || path.is_absolute() {
            lexical_absolute(&path)
        } else {
            lexical_absolute(&config_root.join(path))
        };
        data_dir = Some(resolved);
    }
    Ok((true, data_dir))
}

fn strip_quotes(value: &str) -> &str {
    let trimmed = value.trim();
    if trimmed.len() >= 2 {
        let bytes = trimmed.as_bytes();
        let first = bytes[0];
        let last = bytes[bytes.len() - 1];
        if (first == b'"' && last == b'"') || (first == b'\'' && last == b'\'') {
            return &trimmed[1..trimmed.len() - 1];
        }
    }
    trimmed
}

fn expand_config_value(
    raw: &str,
    config_file: &Path,
    line_no: usize,
) -> Result<(String, bool), RepoError> {
    if let Some(rest) = raw.strip_prefix("${") {
        let name = rest.strip_suffix('}').ok_or_else(|| {
            RepoError::config(
                config_file,
                format!("config line {line_no}: invalid environment reference: {raw}"),
            )
        })?;
        if name.is_empty() || name.contains(char::is_whitespace) {
            return Err(RepoError::config(
                config_file,
                format!("config line {line_no}: invalid environment reference: {raw}"),
            ));
        }
        let value = std::env::var(name).map_err(|_| {
            RepoError::config(
                config_file,
                format!("config line {line_no}: environment variable {name} is not set"),
            )
        })?;
        if value.trim().is_empty() {
            return Err(RepoError::config(
                config_file,
                format!("config line {line_no}: environment variable {name} is empty"),
            ));
        }
        return Ok((value, true));
    }
    if let Some(name) = raw.strip_prefix('$') {
        if name.is_empty() || name.contains(char::is_whitespace) {
            return Err(RepoError::config(
                config_file,
                format!("config line {line_no}: invalid environment reference: {raw}"),
            ));
        }
        let value = std::env::var(name).map_err(|_| {
            RepoError::config(
                config_file,
                format!("config line {line_no}: environment variable {name} is not set"),
            )
        })?;
        if value.trim().is_empty() {
            return Err(RepoError::config(
                config_file,
                format!("config line {line_no}: environment variable {name} is empty"),
            ));
        }
        return Ok((value, true));
    }
    Ok((raw.to_string(), false))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    struct TempDir(PathBuf);
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    fn temp_dir(name: &str) -> TempDir {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "clevis-repo-config-{name}-{}-{nonce}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        TempDir(path)
    }

    #[test]
    fn config_root_only_holds_small_config_and_data_dir_is_resolved() {
        let temp = temp_dir("basic");
        let config_root = temp.0.join("config-root");
        let data_root = temp.0.join("user-data");
        let config_file = set_data_dir(&config_root, &data_root).unwrap();
        assert_eq!(config_file, config_root.join(CONFIG_FILE_NAME));
        let entries: Vec<_> = fs::read_dir(&config_root)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(entries, vec![CONFIG_FILE_NAME.to_string()]);
        assert!(data_root.exists() == false);
        let config = RepoConfig::load(Some(&config_root), None).unwrap();
        let (resolved, source) = config.resolve_data_dir(None).unwrap();
        assert_eq!(source, DataDirSource::Config);
        assert_eq!(resolved, lexical_absolute(&data_root));
        let view = config.view(None);
        assert_eq!(view.data_dir_source.as_deref(), Some("config"));
    }

    #[test]
    fn rejects_data_dir_inside_config_root() {
        let temp = temp_dir("inside");
        let config_root = temp.0.join("config");
        let inside = config_root.join("data");
        let error = set_data_dir(&config_root, &inside).unwrap_err();
        assert!(
            error.to_string().contains("outside the config root"),
            "{error}"
        );
    }

    #[test]
    fn missing_data_dir_is_a_clear_error() {
        let temp = temp_dir("missing");
        let config_root = temp.0.join("config");
        let config = RepoConfig::load(Some(&config_root), None).unwrap();
        let error = config.resolve_data_dir(None).unwrap_err();
        assert!(
            error.to_string().contains("data_dir is not configured"),
            "{error}"
        );
    }

    #[test]
    fn relative_data_dir_resolves_against_config_root() {
        let temp = temp_dir("relative");
        let config_root = temp.0.join("cfg");
        fs::create_dir_all(&config_root).unwrap();
        fs::write(
            config_root.join(CONFIG_FILE_NAME),
            "data_dir ../data-store\n",
        )
        .unwrap();
        let config = RepoConfig::load(Some(&config_root), None).unwrap();
        let (resolved, source) = config.resolve_data_dir(None).unwrap();
        assert_eq!(source, DataDirSource::Config);
        assert_eq!(resolved, lexical_absolute(&temp.0.join("data-store")));
    }

    #[test]
    fn explicit_config_file_and_duplicate_data_dir() {
        let temp = temp_dir("file");
        let file = temp.0.join("custom.conf");
        fs::write(&file, "data_dir /tmp/one\ndata_dir /tmp/two\n").unwrap();
        let error = RepoConfig::load(None, Some(&file)).unwrap_err();
        assert!(error.to_string().contains("duplicate data_dir"), "{error}");
    }
}
