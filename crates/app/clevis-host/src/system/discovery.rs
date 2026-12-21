use clevis_manifest::Manifest;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use super::DiscoveredPlugin;
use crate::adapter::{PathRecord, PluginRecord};

pub(super) fn discover_plugins(plugin_dir: &Path) -> Result<Vec<DiscoveredPlugin>, String> {
    if !plugin_dir.exists() {
        return Err(format!("plugin_dir not found: {}", plugin_dir.display()));
    }
    let mut dirs = Vec::new();
    collect_plugin_dirs(plugin_dir, &mut dirs)?;
    dirs.sort();
    let mut discovered = Vec::new();
    for dir in dirs {
        let manifest_path = dir.join("plugin.clevis");
        let manifest = Manifest::load(&manifest_path)
            .map_err(|e| format!("load {}: {e}", manifest_path.display()))?;
        let library = find_single_library(&dir)?;
        discovered.push(DiscoveredPlugin {
            record: PluginRecord {
                plugin_id: manifest.plugin.id.clone(),
                version: manifest.plugin.version.clone(),
                mount: manifest.plugin.mount.clone(),
                manifest_path: relative_to(plugin_dir, &manifest_path),
                library_path: relative_to(plugin_dir, &library),
                enabled: true,
                auto_load: true,
            },
            manifest,
        });
    }
    Ok(discovered)
}

fn collect_plugin_dirs(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    if dir.join("plugin.clevis").is_file() {
        out.push(dir.to_path_buf());
        return Ok(());
    }
    let entries =
        std::fs::read_dir(dir).map_err(|e| format!("read plugin dir {}: {e}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("read plugin dir entry: {e}"))?;
        let path = entry.path();
        if path.is_dir() {
            collect_plugin_dirs(&path, out)?;
        }
    }
    Ok(())
}

pub(crate) fn find_single_library(dir: &Path) -> Result<PathBuf, String> {
    let entries = std::fs::read_dir(dir)
        .map_err(|e| format!("read plugin package {}: {e}", dir.display()))?;
    let mut libraries = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| format!("read plugin package entry: {e}"))?;
        let path = entry.path();
        if path.is_file() && path.extension().and_then(|ext| ext.to_str()) == Some("so") {
            libraries.push(path);
        }
    }
    if libraries.len() == 1 {
        Ok(libraries.remove(0))
    } else {
        Err(format!(
            "expected exactly one .so in {}, found {}",
            dir.display(),
            libraries.len()
        ))
    }
}

fn relative_to(base: &Path, path: &Path) -> String {
    path.strip_prefix(base)
        .unwrap_or(path)
        .to_string_lossy()
        .into_owned()
}

pub(crate) fn resolve_plugin_path(plugin_dir: &Path, stored: &str) -> PathBuf {
    let path = PathBuf::from(stored);
    if path.is_absolute() {
        path
    } else {
        plugin_dir.join(path)
    }
}

pub(super) fn resolve_cli_path(plugin_dir: &Path, raw: &str) -> PathBuf {
    let path = PathBuf::from(raw);
    if path.is_absolute() || path.exists() {
        path
    } else {
        plugin_dir.join(path)
    }
}

pub(crate) fn path_for_record(plugin_dir: &Path, path: &Path) -> String {
    path.strip_prefix(plugin_dir)
        .map(|relative| relative.to_string_lossy().into_owned())
        .unwrap_or_else(|_| path.to_string_lossy().into_owned())
}

pub(crate) fn path_records(
    plugin_id: &str,
    mount: Option<&str>,
    manifest: &Manifest,
) -> Vec<PathRecord> {
    let mut paths: BTreeMap<String, (String, u32)> = BTreeMap::new();
    if let Some(mount) = mount {
        paths.insert(mount.to_string(), ("mount".into(), 0));
    }
    for provide in &manifest.provides {
        match paths.get_mut(&provide.path) {
            Some((kind, version)) => {
                *kind = "mount+service".into();
                *version = provide.version;
            }
            None => {
                paths.insert(provide.path.clone(), ("service".into(), provide.version));
            }
        }
    }
    paths
        .into_iter()
        .map(|(path, (kind, version))| PathRecord {
            path,
            plugin_id: plugin_id.to_string(),
            kind,
            version,
        })
        .collect()
}
