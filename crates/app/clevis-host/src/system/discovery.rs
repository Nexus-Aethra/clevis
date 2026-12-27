use clevis_manifest::{
    normalize_path, resolve_bundle, Manifest, BUNDLE_MANIFEST_FILE, PLUGIN_MANIFEST_FILE,
};
use clevis_rpc::is_common_path;
use clevis_trust::artifact_hash_hex;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use super::DiscoveredPlugin;
use crate::adapter::{PathRecord, PluginRecord};

enum DiscoverySource {
    PluginDir(PathBuf),
    Bundle(PathBuf),
}

pub(super) fn discover_plugins(plugin_dir: &Path) -> Result<Vec<DiscoveredPlugin>, String> {
    if !plugin_dir.exists() {
        return Err(format!("plugin_dir not found: {}", plugin_dir.display()));
    }
    let mut sources = Vec::new();
    collect_discovery_sources(plugin_dir, &mut sources)?;
    if sources
        .iter()
        .all(|source| matches!(source, DiscoverySource::PluginDir(_)))
    {
        let mut dirs: Vec<PathBuf> = sources
            .into_iter()
            .filter_map(|source| match source {
                DiscoverySource::PluginDir(dir) => Some(dir),
                DiscoverySource::Bundle(_) => None,
            })
            .collect();
        dirs.sort();
        sources = dirs.into_iter().map(DiscoverySource::PluginDir).collect();
    }

    let mut discovered = Vec::new();
    let mut seen_dirs: BTreeMap<String, String> = BTreeMap::new();
    for source in sources {
        match source {
            DiscoverySource::PluginDir(dir) => {
                let manifest_path = dir.join(PLUGIN_MANIFEST_FILE);
                let manifest = Manifest::load(&manifest_path)
                    .map_err(|e| format!("load {}: {e}", manifest_path.display()))?;
                let context = format!("plugin {}", dir.display());
                push_discovered(
                    plugin_dir,
                    &dir,
                    manifest_path,
                    manifest,
                    &context,
                    &mut seen_dirs,
                    &mut discovered,
                )?;
            }
            DiscoverySource::Bundle(bundle_path) => {
                let resolved = resolve_bundle(&bundle_path).map_err(|e| e.to_string())?;
                for plugin in resolved.plugins {
                    let context =
                        format!("bundle {}: plugin {}", bundle_path.display(), plugin.path);
                    push_discovered(
                        plugin_dir,
                        &plugin.dir,
                        plugin.manifest_path,
                        plugin.manifest,
                        &context,
                        &mut seen_dirs,
                        &mut discovered,
                    )?;
                }
            }
        }
    }
    Ok(discovered)
}

fn push_discovered(
    plugin_dir: &Path,
    dir: &Path,
    manifest_path: PathBuf,
    manifest: Manifest,
    context: &str,
    seen_dirs: &mut BTreeMap<String, String>,
    discovered: &mut Vec<DiscoveredPlugin>,
) -> Result<(), String> {
    let canonical = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    let dir_key = canonical.display().to_string();
    if let Some(first) = seen_dirs.get(&dir_key) {
        return Err(format!(
            "{context}: duplicate plugin directory {} (already discovered as {first})",
            dir.display()
        ));
    }
    seen_dirs.insert(dir_key, context.to_string());

    let system_source = is_host_managed_plugin_path(plugin_dir, dir);
    let common_source = is_under_plugin_dir(plugin_dir, dir, "common");
    if matches!(manifest.plugin.id.as_str(), "host" | "cli") {
        return Err(format!(
            "{context}: reserved internal identity {} cannot be loaded as a plugin",
            manifest.plugin.id
        ));
    }
    if matches!(
        manifest.plugin.id.as_str(),
        "cli-control" | "nexusdb" | "plugin-bridge"
    ) && !system_source
    {
        return Err(format!(
            "{context}: system plugin {} must be located under the host-managed system directory",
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
                "{context}: common plugin {} must declare a mount under /common",
                manifest.plugin.id
            ));
        }
    }
    let library = find_single_library(dir).map_err(|e| format!("{context}: {e}"))?;
    let artifact_hash = artifact_hash_hex(&library)
        .map_err(|e| format!("{context}: hash {}: {e}", library.display()))?;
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
    Ok(())
}

fn collect_discovery_sources(dir: &Path, out: &mut Vec<DiscoverySource>) -> Result<(), String> {
    let bundle_path = dir.join(BUNDLE_MANIFEST_FILE);
    if bundle_path.is_file() {
        out.push(DiscoverySource::Bundle(bundle_path));
        return Ok(());
    }
    if dir.join(PLUGIN_MANIFEST_FILE).is_file() {
        out.push(DiscoverySource::PluginDir(dir.to_path_buf()));
        return Ok(());
    }
    let entries =
        std::fs::read_dir(dir).map_err(|e| format!("read plugin dir {}: {e}", dir.display()))?;
    let mut child_dirs = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| format!("read plugin dir entry: {e}"))?;
        let path = entry.path();
        if path.is_dir() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with('.') {
                continue;
            }
            child_dirs.push(path);
        }
    }
    child_dirs.sort();
    for child in child_dirs {
        collect_discovery_sources(&child, out)?;
    }
    Ok(())
}

fn canonical_plugin_relative(plugin_dir: &Path, path: &Path) -> PathBuf {
    let base = std::fs::canonicalize(plugin_dir)
        .map(|path| clevis_platform::fs::strip_verbatim_prefix(&path))
        .unwrap_or_else(|_| plugin_dir.to_path_buf());
    let target = std::fs::canonicalize(path)
        .map(|path| clevis_platform::fs::strip_verbatim_prefix(&path))
        .unwrap_or_else(|_| path.to_path_buf());
    target.strip_prefix(&base).unwrap_or(&target).to_path_buf()
}

fn is_under_plugin_dir(plugin_dir: &Path, path: &Path, top: &str) -> bool {
    let relative = canonical_plugin_relative(plugin_dir, path);
    relative
        .components()
        .next()
        .map(|component| {
            let value = component.as_os_str().to_string_lossy();
            if cfg!(windows) {
                value.eq_ignore_ascii_case(top)
            } else {
                value == top
            }
        })
        .unwrap_or(false)
}

/// Plugins under the host-managed `sys` and `common` directories form the
/// trusted system class; their artifacts do not require a separate signature.
pub(crate) fn is_host_managed_plugin_path(plugin_dir: &Path, path: &Path) -> bool {
    is_under_plugin_dir(plugin_dir, path, "sys") || is_under_plugin_dir(plugin_dir, path, "common")
}

pub(crate) fn find_single_library(dir: &Path) -> Result<PathBuf, String> {
    let mut libraries = Vec::new();
    let entries = std::fs::read_dir(dir)
        .map_err(|e| format!("read plugin package {}: {e}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("read plugin package entry: {e}"))?;
        let path = entry.path();
        if path.is_file() && clevis_platform::fs::is_dynamic_library(&path) {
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
            if path.is_file() && clevis_platform::fs::is_dynamic_library(&path) {
                libraries.push(path);
            }
        }
    }
    libraries.sort();
    if libraries.len() == 1 {
        Ok(libraries.remove(0))
    } else {
        Err(format!(
            "expected exactly one {} in {}, found {}",
            clevis_platform::fs::dynamic_library_suffix(),
            dir.display(),
            libraries.len()
        ))
    }
}

fn relative_to(base: &Path, path: &Path) -> String {
    path.strip_prefix(base)
        .map(clevis_platform::fs::portable_path_string)
        .unwrap_or_else(|_| {
            clevis_platform::fs::strip_verbatim_prefix(path)
                .to_string_lossy()
                .into_owned()
        })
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
        .map(clevis_platform::fs::portable_path_string)
        .unwrap_or_else(|_| {
            clevis_platform::fs::strip_verbatim_prefix(path)
                .to_string_lossy()
                .into_owned()
        })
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_ID: AtomicU64 = AtomicU64::new(1);

    struct TempDir(PathBuf);

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn temp_dir(name: &str) -> TempDir {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "clevis-discovery-{name}-{}-{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        TempDir(path)
    }

    fn write_plugin(root: &Path, rel: &str, id: &str, mount: Option<&str>, provides: &[&str]) {
        let dir = root.join(rel);
        fs::create_dir_all(&dir).unwrap();
        let mut text = format!("plugin {id} 0.2.0\ndescription Test plugin {id}\n");
        if let Some(mount) = mount {
            text.push_str(&format!("mount {mount}\n"));
        }
        for path in provides {
            text.push_str(&format!(
                "provide {path} 1 {{\n  description Test service {path}\n  rpc ping(bytes) -> bytes\n}}\n"
            ));
        }
        fs::write(dir.join("plugin.clevis"), text).unwrap();
        fs::write(
            dir.join(clevis_platform::fs::dynamic_library_filename("fixture")),
            b"fixture",
        )
        .unwrap();
    }

    fn write_bundle(root: &Path, entries: &[&str]) {
        let mut text =
            String::from("bundle test-bundle 0.1.0\ndescription Test bundle\nplugins {\n");
        for entry in entries {
            text.push_str(&format!("  {entry}\n"));
        }
        text.push_str("}\n");
        fs::write(root.join("bundle.clevis"), text).unwrap();
    }

    fn copy_dir(src: &Path, dst: &Path) {
        fs::create_dir_all(dst).unwrap();
        for entry in fs::read_dir(src).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            let target = dst.join(entry.file_name());
            if path.is_dir() {
                copy_dir(&path, &target);
            } else {
                fs::copy(&path, &target).unwrap();
            }
        }
    }

    #[test]
    fn loads_top_level_bundle_in_manifest_order_without_recursive_scan() {
        let temp = temp_dir("order");
        let root = &temp.0;
        write_plugin(
            root,
            "plugins/zeta",
            "zeta-id",
            Some("/demo/zeta"),
            &["/demo/zeta"],
        );
        write_plugin(
            root,
            "plugins/alpha",
            "alpha-id",
            Some("/demo/alpha"),
            &["/demo/alpha"],
        );
        write_plugin(
            root,
            "plugins/unlisted",
            "unlisted-id",
            Some("/demo/unlisted"),
            &["/demo/unlisted"],
        );
        write_bundle(root, &["plugins/zeta", "plugins/alpha"]);

        let discovered = discover_plugins(root).unwrap();
        let ids: Vec<&str> = discovered
            .iter()
            .map(|plugin| plugin.record.plugin_id.as_str())
            .collect();
        assert_eq!(ids, vec!["zeta-id", "alpha-id"]);
        assert_eq!(
            discovered[0].record.manifest_path,
            "plugins/zeta/plugin.clevis"
        );
        assert!(discovered
            .iter()
            .all(|plugin| plugin.record.trust_class == "ordinary"));
    }

    #[test]
    fn nested_bundle_is_not_recursively_discovered_as_plugins() {
        let temp = temp_dir("nested");
        let root = &temp.0;
        write_plugin(
            root,
            "legacy",
            "legacy-id",
            Some("/demo/legacy"),
            &["/demo/legacy"],
        );
        // The bundle directory itself has a plugin.clevis; bundle discovery must
        // win and neither load it nor recurse into its listed plugin dirs twice.
        write_plugin(
            root,
            "repo",
            "bundle-self",
            Some("/demo/self"),
            &["/demo/self"],
        );
        write_bundle(&root.join("repo"), &["plugins/context", "plugins/tools"]);
        write_plugin(
            root,
            "repo/plugins/context",
            "context-id",
            Some("/banana/context"),
            &["/banana/context"],
        );
        write_plugin(
            root,
            "repo/plugins/tools",
            "tools-id",
            Some("/banana/tools"),
            &["/banana/tools"],
        );

        let discovered = discover_plugins(root).unwrap();
        let ids: Vec<&str> = discovered
            .iter()
            .map(|plugin| plugin.record.plugin_id.as_str())
            .collect();
        assert_eq!(ids, vec!["legacy-id", "context-id", "tools-id"]);
        assert_eq!(
            discovered[1].record.manifest_path,
            "repo/plugins/context/plugin.clevis"
        );
    }

    #[test]
    fn legacy_directory_without_bundle_keeps_recursive_discovery() {
        let temp = temp_dir("legacy");
        let root = &temp.0;
        write_plugin(
            root,
            "group/zeta",
            "zeta-id",
            Some("/demo/zeta"),
            &["/demo/zeta"],
        );
        write_plugin(
            root,
            "group/alpha",
            "alpha-id",
            Some("/demo/alpha"),
            &["/demo/alpha"],
        );
        write_plugin(
            root,
            ".hidden",
            "hidden-id",
            Some("/demo/hidden"),
            &["/demo/hidden"],
        );

        let discovered = discover_plugins(root).unwrap();
        let ids: Vec<&str> = discovered
            .iter()
            .map(|plugin| plugin.record.plugin_id.as_str())
            .collect();
        assert_eq!(ids, vec!["alpha-id", "zeta-id"]);
    }

    #[test]
    fn bundle_errors_name_bundle_file_and_plugin_path() {
        let temp = temp_dir("missing");
        let root = &temp.0;
        fs::create_dir_all(root.join("plugins/missing")).unwrap();
        write_bundle(root, &["plugins/missing"]);
        let bundle_display = root.join("bundle.clevis").display().to_string();

        let error = discover_plugins(root).unwrap_err();
        assert!(error.contains(&bundle_display), "{error}");
        assert!(error.contains("plugins/missing"), "{error}");
        assert!(error.contains("missing plugin.clevis"), "{error}");

        let temp = temp_dir("missing-dir");
        let root = &temp.0;
        write_bundle(root, &["plugins/absent"]);
        let error = discover_plugins(root).unwrap_err();
        assert!(error.contains("bundle.clevis"), "{error}");
        assert!(error.contains("plugins/absent"), "{error}");
        assert!(error.contains("directory not found"), "{error}");

        let temp = temp_dir("malformed");
        let root = &temp.0;
        fs::write(
            root.join("bundle.clevis"),
            "bundle test-bundle 0.1.0\nplugins {\n  plugins/a\n}\n",
        )
        .unwrap();
        let error = discover_plugins(root).unwrap_err();
        assert!(error.contains("bundle.clevis"), "{error}");
        assert!(error.contains("bundle description is required"), "{error}");
    }

    #[test]
    fn bundle_rejects_duplicate_plugin_ids() {
        let temp = temp_dir("duplicate-id");
        let root = &temp.0;
        write_plugin(
            root,
            "plugins/one",
            "duplicate-id",
            Some("/demo/one"),
            &["/demo/one"],
        );
        write_plugin(
            root,
            "plugins/two",
            "duplicate-id",
            Some("/demo/two"),
            &["/demo/two"],
        );
        write_bundle(root, &["plugins/one", "plugins/two"]);

        let error = discover_plugins(root).unwrap_err();
        assert!(error.contains("bundle.clevis"), "{error}");
        assert!(
            error.contains("duplicate plugin id duplicate-id"),
            "{error}"
        );
        assert!(error.contains("plugins/one"), "{error}");
        assert!(error.contains("plugins/two"), "{error}");
    }

    #[test]
    fn bundle_rejects_duplicate_mount_and_service_paths() {
        let temp = temp_dir("duplicate-mount");
        let root = &temp.0;
        write_plugin(
            root,
            "plugins/one",
            "plugin-one",
            Some("/demo/shared"),
            &["/demo/shared/one"],
        );
        write_plugin(
            root,
            "plugins/two",
            "plugin-two",
            Some("/demo/shared"),
            &["/demo/shared/two"],
        );
        write_bundle(root, &["plugins/one", "plugins/two"]);
        let error = discover_plugins(root).unwrap_err();
        assert!(error.contains("bundle.clevis"), "{error}");
        assert!(
            error.contains("duplicate mount/service path /demo/shared"),
            "{error}"
        );
        assert!(error.contains("plugins/one"), "{error}");
        assert!(error.contains("plugins/two"), "{error}");

        let temp = temp_dir("duplicate-service");
        let root = &temp.0;
        write_plugin(
            root,
            "plugins/one",
            "plugin-one",
            Some("/demo/one"),
            &["/demo/shared"],
        );
        write_plugin(
            root,
            "plugins/two",
            "plugin-two",
            Some("/demo/two"),
            &["/demo/shared"],
        );
        write_bundle(root, &["plugins/one", "plugins/two"]);
        let error = discover_plugins(root).unwrap_err();
        assert!(error.contains("bundle.clevis"), "{error}");
        assert!(
            error.contains("duplicate mount/service path /demo/shared"),
            "{error}"
        );
    }

    #[test]
    fn bundle_rejects_duplicate_directories_and_path_escapes() {
        let temp = temp_dir("duplicate-dir");
        let root = &temp.0;
        write_bundle(root, &["plugins/a", "./plugins/a/"]);
        let error = discover_plugins(root).unwrap_err();
        assert!(error.contains("bundle.clevis"), "{error}");
        assert!(error.contains("duplicate plugin directory"), "{error}");
        assert!(error.contains("plugins/a"), "{error}");

        let temp = temp_dir("escape");
        let root = &temp.0;
        write_bundle(root, &["../outside"]);
        let error = discover_plugins(root).unwrap_err();
        assert!(error.contains("bundle.clevis"), "{error}");
        assert!(error.contains("../outside"), "{error}");
        assert!(error.contains("escapes bundle root"), "{error}");

        let temp = temp_dir("absolute");
        let root = &temp.0;
        write_bundle(root, &["/tmp/outside"]);
        let error = discover_plugins(root).unwrap_err();
        assert!(error.contains("bundle.clevis"), "{error}");
        assert!(error.contains("/tmp/outside"), "{error}");
        assert!(error.contains("plugin path must be relative"), "{error}");
    }

    #[cfg(unix)]
    #[test]
    fn bundle_rejects_symlink_escape() {
        let temp = temp_dir("symlink");
        let outside = temp_dir("symlink-outside");
        let root = &temp.0;
        write_plugin(
            &outside.0,
            ".",
            "outside-id",
            Some("/demo/outside"),
            &["/demo/outside"],
        );
        fs::create_dir_all(root.join("plugins")).unwrap();
        std::os::unix::fs::symlink(&outside.0, root.join("plugins/link")).unwrap();
        write_bundle(root, &["plugins/link"]);

        let error = discover_plugins(root).unwrap_err();
        assert!(error.contains("bundle.clevis"), "{error}");
        assert!(error.contains("plugins/link"), "{error}");
        assert!(error.contains("escapes bundle root"), "{error}");
    }

    #[test]
    fn loads_checked_in_bundle_repository_fixture() {
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/bundle-repo");
        let temp = temp_dir("fixture");
        copy_dir(&fixture, &temp.0);
        for rel in ["plugins/agent/tools", "plugins/agent/context"] {
            fs::write(
                temp.0
                    .join(rel)
                    .join(clevis_platform::fs::dynamic_library_filename("fixture")),
                b"fixture",
            )
            .unwrap();
        }

        let discovered = discover_plugins(&temp.0).unwrap();
        let ids: Vec<&str> = discovered
            .iter()
            .map(|plugin| plugin.record.plugin_id.as_str())
            .collect();
        assert_eq!(ids, vec!["banana-tools", "banana-context"]);
        assert_eq!(
            discovered[0].record.manifest_path,
            "plugins/agent/tools/plugin.clevis"
        );
        assert_eq!(
            discovered[1].record.manifest_path,
            "plugins/agent/context/plugin.clevis"
        );
    }
}
