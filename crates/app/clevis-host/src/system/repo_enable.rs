use crate::adapter::PluginRecord;
use clevis_rpc::TRUST_SYSTEM;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};

/// Repository-level enable list written by the plugins-repo manager (and kept in
/// sync by the host control plane). It stores only plugin ids and a boolean.
pub(crate) const REPO_STATE_DIR: &str = ".clevis-repo";
const ENABLE_FILE: &str = "enabled.json";
const FORMAT_VERSION: u32 = 1;
/// Reserved identities that can never be controlled by the repository enable
/// list. Keep in sync with the control-plane `RESERVED_IDS`.
const RESERVED_ENABLE_IDS: &[&str] = &["host", "cli", "cli-control", "nexusdb", "plugin-bridge"];

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct EnableList {
    format_version: u32,
    entries: BTreeMap<String, bool>,
}

fn enable_path(plugin_dir: &Path) -> PathBuf {
    plugin_dir.join(REPO_STATE_DIR).join(ENABLE_FILE)
}

/// Loads persisted enable overrides. A missing, corrupt or newer-format file is
/// reported on stderr and ignored so host startup is never blocked by it.
pub(crate) fn load_enabled_overrides(plugin_dir: &Path) -> BTreeMap<String, bool> {
    let path = enable_path(plugin_dir);
    let Ok(bytes) = fs::read(&path) else {
        return BTreeMap::new();
    };
    match serde_json::from_slice::<EnableList>(&bytes) {
        Ok(list) if list.format_version == FORMAT_VERSION => list.entries,
        Ok(list) => {
            eprintln!(
                "repository enable list {} has unsupported format_version {}; ignoring it",
                path.display(),
                list.format_version
            );
            BTreeMap::new()
        }
        Err(error) => {
            eprintln!(
                "repository enable list {} is corrupt ({error}); ignoring it",
                path.display()
            );
            BTreeMap::new()
        }
    }
}

/// Records one enable override with an atomic temp-file + rename write.
pub(crate) fn record_enabled_override(
    plugin_dir: &Path,
    plugin_id: &str,
    enabled: bool,
) -> Result<(), String> {
    let path = enable_path(plugin_dir);
    let dir = path
        .parent()
        .ok_or_else(|| format!("invalid enable list path: {}", path.display()))?;
    fs::create_dir_all(dir).map_err(|e| format!("create {}: {e}", dir.display()))?;
    let mut list = EnableList {
        format_version: FORMAT_VERSION,
        entries: load_enabled_overrides(plugin_dir),
    };
    list.entries.insert(plugin_id.to_string(), enabled);
    let bytes = serde_json::to_vec_pretty(&list)
        .map_err(|e| format!("encode repository enable list: {e}"))?;
    let temp = dir.join(format!(
        ".enabled-{}-{}.tmp",
        std::process::id(),
        now_nanos()
    ));
    fs::write(&temp, &bytes).map_err(|e| format!("write {}: {e}", temp.display()))?;
    fs::rename(&temp, &path).map_err(|e| {
        let _ = fs::remove_file(&temp);
        format!("rename {}: {e}", path.display())
    })
}

/// Applies repository enable overrides to discovered plugins. System trust and
/// reserved identities are never overridden; ordinary plugins use the persisted
/// boolean as the authoritative `enabled` value.
pub(crate) fn apply_enabled_overrides(
    plugins: &mut HashMap<String, PluginRecord>,
    overrides: &BTreeMap<String, bool>,
) {
    for (plugin_id, enabled) in overrides {
        if RESERVED_ENABLE_IDS.contains(&plugin_id.as_str()) {
            continue;
        }
        let Some(record) = plugins.get_mut(plugin_id) else {
            continue;
        };
        if record.trust_class == TRUST_SYSTEM {
            continue;
        }
        record.enabled = *enabled;
    }
}

fn now_nanos() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "clevis-repo-enable-{tag}-{}-{}",
            std::process::id(),
            now_nanos()
        ))
    }

    #[test]
    fn records_and_loads_enable_overrides() {
        let dir = temp_dir("roundtrip");
        fs::create_dir_all(&dir).unwrap();
        assert!(load_enabled_overrides(&dir).is_empty());

        record_enabled_override(&dir, "demo", false).unwrap();
        record_enabled_override(&dir, "other", true).unwrap();

        let overrides = load_enabled_overrides(&dir);
        assert_eq!(overrides.get("demo"), Some(&false));
        assert_eq!(overrides.get("other"), Some(&true));
        let raw = fs::read_to_string(enable_path(&dir)).unwrap();
        assert!(raw.contains("\"format_version\": 1"));
        let _ = fs::remove_dir_all(&dir);
    }

    fn plugin_record(id: &str, enabled: bool, trust_class: &str) -> PluginRecord {
        PluginRecord {
            plugin_id: id.to_string(),
            version: "0.1.0".into(),
            mount: Some(format!("/{id}")),
            manifest_path: format!("{id}/plugin.clevis"),
            library_path: format!("{id}/lib{id}.so"),
            enabled,
            auto_load: true,
            artifact_hash: String::new(),
            state_schema: 1,
            priority: 0,
            concurrency: 1,
            declared_mount: Some(format!("/{id}")),
            trust_class: trust_class.to_string(),
        }
    }

    #[test]
    fn applies_overrides_only_to_ordinary_plugins() {
        let mut plugins = HashMap::from([
            ("demo".to_string(), plugin_record("demo", true, "ordinary")),
            (
                "other".to_string(),
                plugin_record("other", false, "ordinary"),
            ),
            (
                "storage".to_string(),
                plugin_record("storage", true, "system"),
            ),
            (
                "nexusdb".to_string(),
                plugin_record("nexusdb", true, "system"),
            ),
            (
                "plugin-bridge".to_string(),
                plugin_record("plugin-bridge", true, "system"),
            ),
        ]);
        let overrides = BTreeMap::from([
            ("demo".to_string(), false),
            ("other".to_string(), true),
            ("storage".to_string(), false),
            ("plugin-bridge".to_string(), false),
            ("unknown".to_string(), false),
        ]);
        apply_enabled_overrides(&mut plugins, &overrides);
        assert!(!plugins["demo"].enabled);
        assert!(plugins["other"].enabled);
        assert!(plugins["storage"].enabled);
        assert!(plugins["nexusdb"].enabled);
        assert!(plugins["plugin-bridge"].enabled);
        assert!(!plugins.contains_key("unknown"));
    }

    #[test]
    fn corrupt_or_newer_enable_lists_are_ignored() {
        let dir = temp_dir("corrupt");
        let state_dir = dir.join(REPO_STATE_DIR);
        fs::create_dir_all(&state_dir).unwrap();
        fs::write(enable_path(&dir), b"not json").unwrap();
        assert!(load_enabled_overrides(&dir).is_empty());

        fs::write(
            enable_path(&dir),
            br#"{"format_version":2,"entries":{"x":false}}"#,
        )
        .unwrap();
        assert!(load_enabled_overrides(&dir).is_empty());
        let _ = fs::remove_dir_all(&dir);
    }
}
