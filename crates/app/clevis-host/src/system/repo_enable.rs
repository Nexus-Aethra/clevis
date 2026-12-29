use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// Repository-level enable list written by the plugins-repo manager (and kept in
/// sync by the host control plane). It stores only plugin ids and a boolean.
pub(crate) const REPO_STATE_DIR: &str = ".clevis-repo";
const ENABLE_FILE: &str = "enabled.json";
const FORMAT_VERSION: u32 = 1;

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
