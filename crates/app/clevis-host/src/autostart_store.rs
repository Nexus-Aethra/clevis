use clevis_registry::{autostart_file_name, AutostartRecord};
use std::fs;
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub(crate) enum RecordLookup {
    Missing,
    Valid(AutostartRecord),
    Invalid(String),
}

pub(crate) fn absolute_display(path: &Path) -> String {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    };
    fs::canonicalize(&absolute)
        .unwrap_or(absolute)
        .to_string_lossy()
        .into_owned()
}

pub(crate) fn record_file_path(dir: &Path, entry_id: &str) -> Result<PathBuf, String> {
    Ok(dir.join(autostart_file_name(entry_id)?))
}

pub(crate) fn read_record_file(path: &Path) -> Result<AutostartRecord, String> {
    let text =
        fs::read_to_string(path).map_err(|error| format!("read {}: {error}", path.display()))?;
    let record: AutostartRecord = serde_json::from_str(&text)
        .map_err(|error| format!("parse {}: {error}", path.display()))?;
    record
        .validate()
        .map_err(|error| format!("validate {}: {error}", path.display()))?;
    Ok(record)
}

pub(crate) fn lookup_record(dir: &Path, entry_id: &str) -> RecordLookup {
    let path = match record_file_path(dir, entry_id) {
        Ok(path) => path,
        Err(error) => return RecordLookup::Invalid(error),
    };
    if !path.is_file() {
        return RecordLookup::Missing;
    }
    match read_record_file(&path) {
        Ok(record) => {
            if record.entry_id != entry_id {
                RecordLookup::Invalid(format!(
                    "{}: record entry_id {} does not match {}",
                    path.display(),
                    record.entry_id,
                    entry_id
                ))
            } else {
                RecordLookup::Valid(record)
            }
        }
        Err(error) => RecordLookup::Invalid(error),
    }
}

pub(crate) fn ensure_dir(dir: &Path) -> Result<(), String> {
    if dir.is_dir() {
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
            .map_err(|error| format!("chmod {}: {error}", dir.display()))?;
        return Ok(());
    }
    if let Some(parent) = dir.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|error| format!("create {}: {error}", parent.display()))?;
        }
    }
    let mut builder = fs::DirBuilder::new();
    builder.mode(0o700);
    match builder.create(dir) {
        Ok(()) => {
            let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
            Ok(())
        }
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(format!("create {}: {error}", dir.display())),
    }
}

pub(crate) fn write_record(dir: &Path, record: &AutostartRecord) -> Result<PathBuf, String> {
    record.validate()?;
    let file_name = autostart_file_name(&record.entry_id)?;
    ensure_dir(dir)?;
    let target = dir.join(file_name);
    let mut bytes =
        serde_json::to_vec_pretty(record).map_err(|error| format!("encode autostart: {error}"))?;
    bytes.push(b'\n');
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let temp = dir.join(format!(
        ".{}.tmp-{}-{stamp}",
        record.entry_id,
        std::process::id()
    ));
    let result = (|| -> Result<(), String> {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temp)
            .map_err(|error| format!("create {}: {error}", temp.display()))?;
        file.write_all(&bytes)
            .map_err(|error| format!("write {}: {error}", temp.display()))?;
        let _ = file.sync_all();
        fs::set_permissions(&temp, fs::Permissions::from_mode(0o600))
            .map_err(|error| format!("chmod {}: {error}", temp.display()))?;
        fs::rename(&temp, &target)
            .map_err(|error| format!("rename {}: {error}", target.display()))?;
        Ok(())
    })();
    if let Err(error) = result {
        let _ = fs::remove_file(&temp);
        return Err(error);
    }
    let _ = fs::set_permissions(&target, fs::Permissions::from_mode(0o600));
    Ok(target)
}

pub(crate) fn remove_record(dir: &Path, entry_id: &str) -> Result<bool, String> {
    let path = record_file_path(dir, entry_id)?;
    let removed = match fs::remove_file(&path) {
        Ok(()) => true,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(error) => return Err(format!("remove {}: {error}", path.display())),
    };
    let _ = fs::remove_dir(dir);
    Ok(removed)
}

pub(crate) fn scan_record_files(
    dir: &Path,
) -> Result<Vec<(String, Result<AutostartRecord, String>)>, String> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(format!("read {}: {error}", dir.display())),
    };
    let mut files: Vec<(String, PathBuf)> = Vec::new();
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                eprintln!(
                    "autostart: read directory entry in {} failed: {error}",
                    dir.display()
                );
                continue;
            }
        };
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.ends_with(".json") {
            continue;
        }
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        files.push((name, path));
    }
    files.sort_by(|left, right| left.0.cmp(&right.0));
    Ok(files
        .into_iter()
        .map(|(name, path)| (name, read_record_file(&path)))
        .collect())
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_ID: AtomicU64 = AtomicU64::new(1);

    fn temp_dir() -> PathBuf {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "clevis-autostart-store-test-{}-{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        path
    }

    fn record(entry_id: &str) -> AutostartRecord {
        AutostartRecord {
            version: 1,
            entry_id: entry_id.into(),
            owner: "cli".into(),
            title: "Entry".into(),
            package: "pkg".into(),
            package_version: "0.1.0".into(),
            source: "control".into(),
            registered_at_ms: 10,
        }
    }

    #[test]
    fn writes_reads_lists_and_removes_records() {
        let dir = temp_dir().join("autostart");
        let written = write_record(&dir, &record("system.status")).unwrap();
        assert_eq!(written, dir.join("system.status.json"));
        let dir_mode = fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
        let file_mode = fs::metadata(&written).unwrap().permissions().mode() & 0o777;
        assert_eq!(dir_mode, 0o700);
        assert_eq!(file_mode, 0o600);
        match lookup_record(&dir, "system.status") {
            RecordLookup::Valid(found) => assert_eq!(found, record("system.status")),
            _ => panic!("expected valid record"),
        }
        assert!(matches!(
            lookup_record(&dir, "missing"),
            RecordLookup::Missing
        ));

        fs::write(dir.join("broken.json"), b"{not json").unwrap();
        let scanned = scan_record_files(&dir).unwrap();
        assert_eq!(scanned.len(), 2);
        assert_eq!(scanned[0].0, "broken.json");
        assert!(scanned[0].1.is_err());
        assert_eq!(scanned[1].0, "system.status.json");
        assert!(scanned[1].1.is_ok());

        write_record(&dir, &record("system.other")).unwrap();
        assert!(remove_record(&dir, "system.status").unwrap());
        assert!(!remove_record(&dir, "system.status").unwrap());
        assert!(dir.exists());
        assert!(remove_record(&dir, "system.other").unwrap());
        assert!(dir.exists());
        fs::remove_file(dir.join("broken.json")).unwrap();
        assert!(!remove_record(&dir, "system.other").unwrap());
        assert!(!dir.exists());
    }

    #[test]
    fn lookup_rejects_mismatched_entry_id() {
        let dir = temp_dir().join("autostart");
        ensure_dir(&dir).unwrap();
        fs::write(
            dir.join("system.status.json"),
            serde_json::to_vec(&record("other.entry")).unwrap(),
        )
        .unwrap();
        match lookup_record(&dir, "system.status") {
            RecordLookup::Invalid(error) => assert!(error.contains("does not match")),
            _ => panic!("expected invalid record"),
        }
    }
}
