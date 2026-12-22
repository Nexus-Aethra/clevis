use clevis_manifest::{normalize_path, Manifest};
use clevis_rpc::is_common_path;
use clevis_trust::artifact_hash_hex;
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
        let system_source = is_host_managed_plugin_path(plugin_dir, &dir);
        let common_source = dir.starts_with(plugin_dir.join("common"));
        if matches!(manifest.plugin.id.as_str(), "host" | "cli") {
            return Err(format!(
                "reserved internal identity {} cannot be loaded as a plugin",
                manifest.plugin.id
            ));
        }
        if matches!(manifest.plugin.id.as_str(), "cli-control" | "nexusdb") && !system_source {
            return Err(format!(
                "system plugin {} must be located under the host-managed system directory",
                manifest.plugin.id
            ));
        }
        if common_source {
            let mount_ok = manifest
                .plugin
                .mount
                .as_deref()
                .and_then(normalize_path)
                .map(|mount| is_common_path(&mount))
                .unwrap_or(false);
            if !mount_ok {
                return Err(format!(
                    "common plugin {} must declare a mount under /common",
                    manifest.plugin.id
                ));
            }
        }
        let library = find_single_library(&dir)?;
        let artifact_hash =
            artifact_hash_hex(&library).map_err(|e| format!("hash {}: {e}", library.display()))?;
        let trust_class = if system_source { "system" } else { "ordinary" };
        discovered.push(DiscoveredPlugin {
            record: PluginRecord {
                plugin_id: manifest.plugin.id.clone(),
                version: manifest.plugin.version.clone(),
                mount: manifest.plugin.mount.clone(),
                manifest_path: relative_to(plugin_dir, &manifest_path),
                library_path: relative_to(plugin_dir, &library),
                enabled: true,
                auto_load: true,
                artifact_hash,
                state_schema: manifest.plugin.state_schema,
                priority: manifest.plugin.priority,
                concurrency: manifest.plugin.concurrency as u32,
                declared_mount: manifest.plugin.mount.clone(),
                trust_class: trust_class.to_string(),
            },
            manifest,
            library_abs: library,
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
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with('.') {
                continue;
            }
            collect_plugin_dirs(&path, out)?;
        }
    }
    Ok(())
}

/// Plugins under the host-managed `sys` and `common` directories form the
/// trusted system class; their artifacts do not require a separate signature.
pub(crate) fn is_host_managed_plugin_path(plugin_dir: &Path, path: &Path) -> bool {
    path.starts_with(plugin_dir.join("sys")) || path.starts_with(plugin_dir.join("common"))
}

pub(crate) fn find_single_library(dir: &Path) -> Result<PathBuf, String> {
    let mut libraries = Vec::new();
    let entries = std::fs::read_dir(dir)
        .map_err(|e| format!("read plugin package {}: {e}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("read plugin package entry: {e}"))?;
        let path = entry.path();
        if path.is_file() && path.extension().and_then(|ext| ext.to_str()) == Some("so") {
            libraries.push(path);
        }
    }
    let lib_dir = dir.join("lib");
    if libraries.is_empty() && lib_dir.is_dir() {
        let entries = std::fs::read_dir(&lib_dir)
            .map_err(|e| format!("read plugin lib dir {}: {e}", lib_dir.display()))?;
        for entry in entries {
            let entry = entry.map_err(|e| format!("read plugin lib entry: {e}"))?;
            let path = entry.path();
            if path.is_file() && path.extension().and_then(|ext| ext.to_str()) == Some("so") {
                libraries.push(path);
            }
        }
    }
    libraries.sort();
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
    mount_override: Option<&str>,
    manifest: &Manifest,
) -> Vec<PathRecord> {
    let mut paths: BTreeMap<String, (String, u32)> = BTreeMap::new();
    let effective_mount = mount_override
        .map(str::to_string)
        .or_else(|| manifest.plugin.mount.clone());
    if let Some(mount) = &effective_mount {
        paths.insert(mount.clone(), ("mount".into(), 0));
    }
    for service in manifest.effective_services(effective_mount.as_deref()) {
        match paths.get_mut(&service.effective_path) {
            Some((kind, version)) => {
                *kind = "mount+service".into();
                *version = service.version;
            }
            None => {
                paths.insert(
                    service.effective_path.clone(),
                    ("service".into(), service.version),
                );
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
