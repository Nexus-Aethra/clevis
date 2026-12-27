use crate::error::RepoError;
use crate::model::{Head, RepoFormat, Revision, FORMAT_VERSION};
use crate::util::{atomic_write_file, now_ms, read_limited, sha256_hex_bytes, MAX_REVISION_BYTES};
use std::fs;
use std::path::{Path, PathBuf};

pub const REPO_META_DIR: &str = ".clevis-repo";
pub const REPO_PACKAGES_DIR: &str = ".clevis-packages";
pub const FORMAT_FILE: &str = "format.json";
pub const HEAD_FILE: &str = "head.json";
pub const REVISIONS_DIR: &str = "revisions";
pub const WRITE_LOCK_FILE: &str = "write.lock";

#[derive(Debug, Clone)]
pub struct RepoPaths {
    pub root: PathBuf,
}

impl RepoPaths {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn meta_dir(&self) -> PathBuf {
        self.root.join(REPO_META_DIR)
    }

    pub fn format_file(&self) -> PathBuf {
        self.meta_dir().join(FORMAT_FILE)
    }

    pub fn head_file(&self) -> PathBuf {
        self.meta_dir().join(HEAD_FILE)
    }

    pub fn revisions_dir(&self) -> PathBuf {
        self.meta_dir().join(REVISIONS_DIR)
    }

    pub fn lock_file(&self) -> PathBuf {
        self.meta_dir().join(WRITE_LOCK_FILE)
    }

    pub fn packages_dir(&self) -> PathBuf {
        self.root.join(REPO_PACKAGES_DIR)
    }

    pub fn revision_file(&self, revision: u64) -> PathBuf {
        self.revisions_dir().join(format!("{revision:06}.json"))
    }
}

pub fn pretty_json_bytes<T: serde::Serialize>(value: &T) -> Result<Vec<u8>, RepoError> {
    let mut bytes = serde_json::to_vec_pretty(value)
        .map_err(|error| RepoError::json("repository json", error))?;
    bytes.push(b'\n');
    Ok(bytes)
}

pub fn ensure_repo_dirs(root: &Path) -> Result<(), RepoError> {
    let paths = RepoPaths::new(root);
    for (path, kind) in [
        (paths.meta_dir(), "repo metadata directory"),
        (paths.revisions_dir(), "repo revisions directory"),
        (paths.packages_dir(), "package store directory"),
    ] {
        match fs::symlink_metadata(&path) {
            Ok(meta) => {
                if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
                    return Err(RepoError::corrupt(
                        &path,
                        format!("{kind} must be a real directory"),
                    ));
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                fs::create_dir_all(&path).map_err(|error| RepoError::io(&path, error))?;
                let meta =
                    fs::symlink_metadata(&path).map_err(|error| RepoError::io(&path, error))?;
                if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
                    return Err(RepoError::corrupt(
                        &path,
                        format!("{kind} must be a real directory"),
                    ));
                }
            }
            Err(error) => return Err(RepoError::io(&path, error)),
        }
    }
    Ok(())
}

pub fn read_format(root: &Path) -> Result<RepoFormat, RepoError> {
    let meta_dir = RepoPaths::new(root).meta_dir();
    let meta = fs::symlink_metadata(&meta_dir).map_err(|_| RepoError::NotInitialized {
        path: root.display().to_string(),
    })?;
    if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
        return Err(RepoError::corrupt(
            &meta_dir,
            "repo metadata directory must be a real directory (symlinks are rejected)",
        ));
    }
    let path = RepoPaths::new(root).format_file();
    let bytes = read_limited(&path, 64 * 1024, "repo format").map_err(|error| match error {
        RepoError::Corrupt { .. } => RepoError::NotInitialized {
            path: root.display().to_string(),
        },
        other => other,
    })?;
    let format: RepoFormat =
        serde_json::from_slice(&bytes).map_err(|error| RepoError::json(&path, error))?;
    format.validate(&path)?;
    Ok(format)
}

pub fn read_head(root: &Path) -> Result<Head, RepoError> {
    let path = RepoPaths::new(root).head_file();
    let bytes = read_limited(&path, 64 * 1024, "repo head")?;
    let head: Head =
        serde_json::from_slice(&bytes).map_err(|error| RepoError::json(&path, error))?;
    head.validate(&path)?;
    Ok(head)
}

pub fn load_revision_with_sha(root: &Path, revision: u64) -> Result<(Revision, String), RepoError> {
    let path = RepoPaths::new(root).revision_file(revision);
    let bytes =
        read_limited(&path, MAX_REVISION_BYTES, "revision").map_err(|error| match error {
            RepoError::Corrupt { detail, .. } if detail.contains("missing") => {
                RepoError::RevisionNotFound { revision }
            }
            other => other,
        })?;
    let parsed: Revision =
        serde_json::from_slice(&bytes).map_err(|error| RepoError::json(&path, error))?;
    parsed.validate(&path)?;
    if parsed.revision != revision {
        return Err(RepoError::corrupt(
            &path,
            format!(
                "revision file {revision} contains mismatching revision {}",
                parsed.revision
            ),
        ));
    }
    let sha = sha256_hex_bytes(&bytes);
    Ok((parsed, sha))
}

pub fn load_head_and_revision(root: &Path) -> Result<(Head, Revision, String), RepoError> {
    let paths = RepoPaths::new(root);
    if !paths.meta_dir().is_dir() {
        return Err(RepoError::NotInitialized {
            path: root.display().to_string(),
        });
    }
    read_format(root)?;
    let head = read_head(root)?;
    let revision_path = paths.revision_file(head.revision);
    let bytes =
        read_limited(&revision_path, MAX_REVISION_BYTES, "revision").map_err(
            |error| match error {
                RepoError::Corrupt { .. } => RepoError::corrupt(
                    &revision_path,
                    format!("head revision {} file is missing or invalid", head.revision),
                ),
                other => other,
            },
        )?;
    let sha = sha256_hex_bytes(&bytes);
    if sha != head.revision_sha256 {
        return Err(RepoError::HashMismatch {
            kind: "revision",
            path: revision_path.display().to_string(),
            expected: head.revision_sha256,
            actual: sha,
        });
    }
    let revision: Revision =
        serde_json::from_slice(&bytes).map_err(|error| RepoError::json(&revision_path, error))?;
    revision.validate(&revision_path)?;
    if revision.revision != head.revision {
        return Err(RepoError::corrupt(
            &revision_path,
            format!(
                "head points to revision {} but file contains revision {}",
                head.revision, revision.revision
            ),
        ));
    }
    Ok((head, revision, sha))
}

pub fn write_revision_file(
    root: &Path,
    revision: &Revision,
    current_head_revision: u64,
    fail_before_rename: bool,
) -> Result<(PathBuf, String), RepoError> {
    let path = RepoPaths::new(root).revision_file(revision.revision);
    let bytes = pretty_json_bytes(revision)?;
    let sha = sha256_hex_bytes(&bytes);
    if let Ok(meta) = fs::symlink_metadata(&path) {
        if meta.file_type().is_symlink() || !meta.file_type().is_file() {
            return Err(RepoError::corrupt(
                &path,
                "revision path is not a regular file",
            ));
        }
        let existing = fs::read(&path).map_err(|error| RepoError::io(&path, error))?;
        let same = existing == bytes;
        if revision.revision <= current_head_revision {
            if same {
                return Ok((path, sha));
            }
            return Err(RepoError::RevisionConflict {
                revision: revision.revision,
                path: path.display().to_string(),
            });
        }
        if same {
            return Ok((path, sha));
        }
        // Uncommitted revision file left over from an interrupted publication
        // (number greater than head) may be replaced atomically.
    }
    atomic_write_file(&path, &bytes, fail_before_rename)?;
    Ok((path, sha))
}

pub fn write_head_file(
    root: &Path,
    head: &Head,
    fail_before_rename: bool,
) -> Result<(), RepoError> {
    let path = RepoPaths::new(root).head_file();
    let bytes = pretty_json_bytes(head)?;
    atomic_write_file(&path, &bytes, fail_before_rename)
}

pub fn list_stored_revisions(root: &Path) -> Result<Vec<u64>, RepoError> {
    let revisions_dir = RepoPaths::new(root).revisions_dir();
    if !revisions_dir.exists() {
        return Ok(Vec::new());
    }
    let mut revisions = Vec::new();
    let entries =
        fs::read_dir(&revisions_dir).map_err(|error| RepoError::io(&revisions_dir, error))?;
    for entry in entries {
        let entry = entry.map_err(|error| RepoError::io(&revisions_dir, error))?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if name.starts_with('.') {
            continue;
        }
        let Some(stem) = name.strip_suffix(".json") else {
            continue;
        };
        if stem.len() < 6 || !stem.chars().all(|ch| ch.is_ascii_digit()) {
            continue;
        }
        let Ok(number) = stem.parse::<u64>() else {
            continue;
        };
        revisions.push(number);
    }
    revisions.sort_unstable();
    revisions.dedup();
    Ok(revisions)
}

/// Initializes the repository metadata at root: format.json, an empty genesis
/// revision 0, and head.json. `import-legacy` on this fresh repository then
/// writes revision 1, preserving monotonic immutable history.
pub fn init_at_root(root: &Path) -> Result<(), RepoError> {
    ensure_repo_dirs(root)?;
    let paths = RepoPaths::new(root);
    let _lock = crate::lock::RepoLock::acquire(&paths.lock_file())?;
    if paths.format_file().exists() {
        return Err(RepoError::AlreadyInitialized {
            path: root.display().to_string(),
        });
    }
    let created_at_ms = now_ms();
    let revision = Revision {
        format_version: FORMAT_VERSION,
        revision: 0,
        parent: None,
        created_at_ms,
        message: "init".into(),
        entries: Vec::new(),
    };
    revision.validate(&paths.revision_file(0))?;
    let revision_bytes = pretty_json_bytes(&revision)?;
    let revision_sha = sha256_hex_bytes(&revision_bytes);
    atomic_write_file(&paths.revision_file(0), &revision_bytes, false)?;
    let head = Head {
        format_version: FORMAT_VERSION,
        revision: 0,
        revision_sha256: revision_sha,
        updated_at_ms: created_at_ms,
    };
    head.validate(&paths.head_file())?;
    write_head_file(root, &head, false)?;
    let format = RepoFormat {
        format_version: FORMAT_VERSION,
        hash_algorithm: "sha256".into(),
        created_at_ms,
    };
    format.validate(&paths.format_file())?;
    let format_bytes = pretty_json_bytes(&format)?;
    atomic_write_file(&paths.format_file(), &format_bytes, false)?;
    crate::util::fsync_dir(&paths.meta_dir())?;
    Ok(())
}
