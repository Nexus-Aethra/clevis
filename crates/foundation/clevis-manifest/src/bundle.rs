use super::path::normalize_path;
use super::syntax::*;
use super::*;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

pub const BUNDLE_MANIFEST_FILE: &str = "bundle.clevis";
pub const PLUGIN_MANIFEST_FILE: &str = "plugin.clevis";

/// Repository-level manifest that explicitly lists the plugins in a bundle.
#[derive(Debug, Clone)]
pub struct BundleManifest {
    pub bundle: BundleMeta,
    pub plugins: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct BundleMeta {
    pub id: String,
    pub version: String,
    pub description: String,
}

/// A bundle plugin entry resolved against the bundle root, including its
/// loaded plugin manifest.
#[derive(Debug, Clone)]
pub struct BundlePlugin {
    /// Normalized path listed in `bundle.clevis`, relative to the bundle root.
    pub path: String,
    pub dir: PathBuf,
    pub manifest_path: PathBuf,
    pub manifest: Manifest,
}

#[derive(Debug, Clone)]
pub struct ResolvedBundle {
    pub root: PathBuf,
    pub bundle_path: PathBuf,
    pub manifest: BundleManifest,
    pub plugins: Vec<BundlePlugin>,
}

/// Errors discovered while loading a bundle and resolving its plugin entries.
/// The message always identifies the bundle file and the offending plugin path.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("bundle {bundle}: {message}")]
pub struct BundleError {
    pub bundle: String,
    pub message: String,
}

impl BundleError {
    pub fn new(bundle: impl AsRef<Path>, message: impl Into<String>) -> Self {
        Self {
            bundle: bundle.as_ref().display().to_string(),
            message: message.into(),
        }
    }
}

impl BundleManifest {
    pub fn load(path: impl AsRef<Path>) -> Result<Self, ManifestError> {
        let bytes = std::fs::read(path)?;
        let text = std::str::from_utf8(&bytes).map_err(|error| ManifestError::Invalid {
            line: 1,
            message: format!("bundle manifest is not UTF-8: {error}"),
        })?;
        Self::parse(text)
    }

    pub fn load_dir(dir: impl AsRef<Path>) -> Result<Self, ManifestError> {
        Self::load(dir.as_ref().join(BUNDLE_MANIFEST_FILE))
    }

    pub fn parse(text: &str) -> Result<Self, ManifestError> {
        let mut manifest = BundleManifest {
            bundle: BundleMeta {
                id: String::new(),
                version: String::new(),
                description: String::new(),
            },
            plugins: Vec::new(),
        };
        let mut bundle_declared = false;
        let mut plugins_declared = false;
        let mut in_plugins = false;
        let mut listed = HashSet::new();

        for (index, raw) in text.lines().enumerate() {
            let line_no = index + 1;
            let line = raw.split('#').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }

            if in_plugins {
                if line == "}" {
                    in_plugins = false;
                    continue;
                }
                if line.contains('{') || line.contains('}') {
                    return Err(ManifestError::Invalid {
                        line: line_no,
                        message: format!("unexpected declaration inside plugins block: {line}"),
                    });
                }
                if description_rest(line).is_some() {
                    return Err(ManifestError::Invalid {
                        line: line_no,
                        message: "description is not allowed inside plugins block".into(),
                    });
                }
                let path = normalize_bundle_plugin_path(line).map_err(|message| {
                    ManifestError::Invalid {
                        line: line_no,
                        message,
                    }
                })?;
                if !listed.insert(path.clone()) {
                    return Err(ManifestError::Invalid {
                        line: line_no,
                        message: format!("duplicate plugin directory in bundle: {path}"),
                    });
                }
                manifest.plugins.push(path);
                continue;
            }

            if line == "}" {
                return Err(ManifestError::Invalid {
                    line: line_no,
                    message: "unexpected }".into(),
                });
            }

            if let Some(rest) = description_rest(line) {
                if !manifest.bundle.description.is_empty() {
                    return Err(ManifestError::Invalid {
                        line: line_no,
                        message: "duplicate bundle description".into(),
                    });
                }
                manifest.bundle.description = parse_description_value(rest, line_no)?;
                continue;
            }

            let parts: Vec<&str> = line.split_whitespace().collect();
            match parts.as_slice() {
                [keyword, id, version] if *keyword == "bundle" => {
                    if bundle_declared {
                        return Err(ManifestError::Invalid {
                            line: line_no,
                            message: "duplicate bundle declaration".into(),
                        });
                    }
                    validate_plugin_id(id, line_no).map_err(|_| ManifestError::Invalid {
                        line: line_no,
                        message: format!("invalid bundle id: {id}"),
                    })?;
                    if version.trim().is_empty() {
                        return Err(ManifestError::Invalid {
                            line: line_no,
                            message: "bundle version is empty".into(),
                        });
                    }
                    manifest.bundle.id = (*id).into();
                    manifest.bundle.version = (*version).into();
                    bundle_declared = true;
                }
                [keyword, "{"] if *keyword == "plugins" => {
                    if plugins_declared {
                        return Err(ManifestError::Invalid {
                            line: line_no,
                            message: "duplicate plugins block".into(),
                        });
                    }
                    plugins_declared = true;
                    in_plugins = true;
                }
                _ => {
                    return Err(ManifestError::Invalid {
                        line: line_no,
                        message: format!("unexpected declaration: {line}"),
                    });
                }
            }
        }

        if in_plugins {
            return Err(ManifestError::Invalid {
                line: text.lines().count().max(1),
                message: "unclosed plugins block".into(),
            });
        }
        manifest.validate()?;
        Ok(manifest)
    }

    pub fn validate(&self) -> Result<(), ManifestError> {
        let line = 1;
        if self.bundle.id.trim().is_empty() {
            return Err(ManifestError::Invalid {
                line,
                message: "bundle declaration is required".into(),
            });
        }
        validate_plugin_id(&self.bundle.id, line).map_err(|_| ManifestError::Invalid {
            line,
            message: format!("invalid bundle id: {}", self.bundle.id),
        })?;
        if self.bundle.version.trim().is_empty() {
            return Err(ManifestError::Invalid {
                line,
                message: "bundle version is empty".into(),
            });
        }
        if self.bundle.description.trim().is_empty() {
            return Err(ManifestError::Invalid {
                line,
                message: "bundle description is required".into(),
            });
        }
        super::validate::reject_control_characters("bundle", &self.bundle.description, line)?;
        if self.plugins.is_empty() {
            return Err(ManifestError::Invalid {
                line,
                message: "bundle must list at least one plugin".into(),
            });
        }
        let mut listed = HashSet::new();
        for path in &self.plugins {
            let normalized = normalize_bundle_plugin_path(path)
                .map_err(|message| ManifestError::Invalid { line, message })?;
            if !listed.insert(normalized) {
                return Err(ManifestError::Invalid {
                    line,
                    message: format!("duplicate plugin directory in bundle: {path}"),
                });
            }
        }
        Ok(())
    }
}

/// Normalizes a relative plugin directory listed in `bundle.clevis`.
/// Absolute paths, parent traversal, backslashes and whitespace are rejected.
pub fn normalize_bundle_plugin_path(path: &str) -> Result<String, String> {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return Err("plugin path is empty".into());
    }
    if trimmed.starts_with('/') || trimmed.starts_with('\\') || Path::new(trimmed).is_absolute() {
        return Err(format!("plugin path must be relative: {trimmed}"));
    }
    if trimmed.contains('\\') {
        return Err(format!("plugin path must use '/' separators: {trimmed}"));
    }
    if trimmed.chars().any(char::is_control) {
        return Err(format!(
            "plugin path contains control characters: {trimmed}"
        ));
    }
    if trimmed.chars().any(char::is_whitespace) {
        return Err(format!(
            "plugin path must not contain whitespace: {trimmed}"
        ));
    }
    if trimmed.contains('{') || trimmed.contains('}') {
        return Err(format!("invalid plugin path: {trimmed}"));
    }
    let mut components = Vec::new();
    for component in trimmed.split('/') {
        match component {
            "" | "." => continue,
            ".." => return Err(format!("plugin path escapes bundle root: {trimmed}")),
            other => {
                if components.is_empty() && other.contains(':') {
                    return Err(format!("plugin path must be relative: {trimmed}"));
                }
                components.push(other);
            }
        }
    }
    if components.is_empty() {
        return Err(format!(
            "plugin path must name a plugin directory: {trimmed}"
        ));
    }
    Ok(components.join("/"))
}

/// Loads `bundle.clevis` and resolves its plugins in manifest order. Rejects
/// missing directories/manifests, path escapes (including symlinks), duplicate
/// listed directories, duplicate plugin ids, and duplicate mount/service paths.
pub fn resolve_bundle(bundle_path: &Path) -> Result<ResolvedBundle, BundleError> {
    let manifest = BundleManifest::load(bundle_path)
        .map_err(|error| BundleError::new(bundle_path, error.to_string()))?;
    let root = bundle_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let canonical_root = std::fs::canonicalize(root).map_err(|error| {
        BundleError::new(
            bundle_path,
            format!("resolve bundle root {}: {error}", root.display()),
        )
    })?;

    let mut seen_dirs: HashMap<PathBuf, String> = HashMap::new();
    let mut seen_ids: HashMap<String, String> = HashMap::new();
    let mut path_owners: HashMap<String, (String, String)> = HashMap::new();
    let mut plugins = Vec::with_capacity(manifest.plugins.len());

    for entry in &manifest.plugins {
        let plugin_dir = root.join(entry);
        if !plugin_dir.is_dir() {
            return Err(BundleError::new(
                bundle_path,
                format!(
                    "plugin {entry}: directory not found: {}",
                    plugin_dir.display()
                ),
            ));
        }
        let canonical_dir = std::fs::canonicalize(&plugin_dir).map_err(|error| {
            BundleError::new(
                bundle_path,
                format!("plugin {entry}: resolve {}: {error}", plugin_dir.display()),
            )
        })?;
        if canonical_dir == canonical_root || !canonical_dir.starts_with(&canonical_root) {
            return Err(BundleError::new(
                bundle_path,
                format!(
                    "plugin {entry}: path escapes bundle root: {}",
                    canonical_dir.display()
                ),
            ));
        }
        if let Some(first) = seen_dirs.insert(canonical_dir, entry.clone()) {
            return Err(BundleError::new(
                bundle_path,
                format!("duplicate plugin directory {entry} (already listed as {first})"),
            ));
        }

        let manifest_path = plugin_dir.join(PLUGIN_MANIFEST_FILE);
        if !manifest_path.is_file() {
            return Err(BundleError::new(
                bundle_path,
                format!(
                    "plugin {entry}: missing {PLUGIN_MANIFEST_FILE} at {}",
                    manifest_path.display()
                ),
            ));
        }
        let canonical_manifest = std::fs::canonicalize(&manifest_path).map_err(|error| {
            BundleError::new(
                bundle_path,
                format!(
                    "plugin {entry}: resolve {}: {error}",
                    manifest_path.display()
                ),
            )
        })?;
        if !canonical_manifest.starts_with(&canonical_root) {
            return Err(BundleError::new(
                bundle_path,
                format!(
                    "plugin {entry}: manifest path escapes bundle root: {}",
                    canonical_manifest.display()
                ),
            ));
        }
        let plugin_manifest = Manifest::load(&manifest_path).map_err(|error| {
            BundleError::new(
                bundle_path,
                format!("plugin {entry}: load {}: {error}", manifest_path.display()),
            )
        })?;
        let plugin_id = plugin_manifest.plugin.id.clone();
        if let Some(first) = seen_ids.insert(plugin_id.clone(), entry.clone()) {
            return Err(BundleError::new(
                bundle_path,
                format!(
                    "plugin {entry}: duplicate plugin id {plugin_id} (already declared by {first})"
                ),
            ));
        }

        let mut declared_paths = Vec::new();
        if let Some(mount) = &plugin_manifest.plugin.mount {
            declared_paths.push((
                "mount",
                normalize_path(mount).unwrap_or_else(|| mount.clone()),
            ));
        }
        for provide in &plugin_manifest.provides {
            declared_paths.push((
                "service",
                normalize_path(&provide.path).unwrap_or_else(|| provide.path.clone()),
            ));
        }
        for (kind, path) in declared_paths {
            if let Some((first_entry, first_id)) = path_owners.get(&path) {
                if first_entry != entry {
                    return Err(BundleError::new(
                        bundle_path,
                        format!(
                            "plugin {entry} (plugin id {plugin_id}): duplicate mount/service path {path} ({kind}) already used by plugin {first_id} in {first_entry}"
                        ),
                    ));
                }
                continue;
            }
            path_owners.insert(path, (entry.clone(), plugin_id.clone()));
        }

        plugins.push(BundlePlugin {
            path: entry.clone(),
            dir: plugin_dir,
            manifest_path,
            manifest: plugin_manifest,
        });
    }

    Ok(ResolvedBundle {
        root: root.to_path_buf(),
        bundle_path: bundle_path.to_path_buf(),
        manifest,
        plugins,
    })
}
