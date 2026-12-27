use crate::error::RepoError;
use crate::model::{
    Entry, Layer, PluginPin, TrustClass, DEFAULT_GC_GRACE_MS, DEFAULT_RETAIN_REVISIONS,
    FORMAT_VERSION,
};
use crate::repo::Repo;
use crate::revision::{
    list_stored_revisions, load_head_and_revision, load_revision_with_sha, RepoPaths,
};
use crate::store::{package_dir_age_ms, package_index_on_disk, remove_package_dir};
use crate::util::{
    dir_size, is_lower_hex, validate_plugin_id_component, validate_version_component,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(default, deny_unknown_fields)]
pub struct GcRefs {
    pub pinned_revisions: BTreeSet<u64>,
    pub rollback_revisions: BTreeSet<u64>,
    pub snapshot_revisions: BTreeSet<u64>,
    pub loaded_revisions: BTreeSet<u64>,
    pub pinned_packages: BTreeMap<String, PluginPin>,
    pub loaded_packages: Vec<LoadedPackage>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct LoadedPackage {
    pub plugin_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    pub artifact_sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GcRefsDocument {
    pub format_version: u32,
    #[serde(default)]
    pub pinned_revisions: BTreeSet<u64>,
    #[serde(default)]
    pub rollback_revisions: BTreeSet<u64>,
    #[serde(default)]
    pub snapshot_revisions: BTreeSet<u64>,
    #[serde(default)]
    pub loaded_revisions: BTreeSet<u64>,
    #[serde(default)]
    pub pinned_packages: BTreeMap<String, PluginPin>,
    #[serde(default)]
    pub loaded_packages: Vec<LoadedPackage>,
}

impl GcRefsDocument {
    pub fn read_file(path: &Path) -> Result<Self, RepoError> {
        let bytes = crate::util::read_limited(path, 2 * 1024 * 1024, "gc refs document")
            .map_err(|error| RepoError::config(path, error.to_string()))?;
        let document: Self = serde_json::from_slice(&bytes)
            .map_err(|error| RepoError::config(path, format!("parse gc refs document: {error}")))?;
        if document.format_version != FORMAT_VERSION {
            return Err(RepoError::UnsupportedFormat {
                path: path.display().to_string(),
                found: document.format_version,
                expected: FORMAT_VERSION,
            });
        }
        Ok(document)
    }

    pub fn into_refs(self) -> GcRefs {
        GcRefs {
            pinned_revisions: self.pinned_revisions,
            rollback_revisions: self.rollback_revisions,
            snapshot_revisions: self.snapshot_revisions,
            loaded_revisions: self.loaded_revisions,
            pinned_packages: self.pinned_packages,
            loaded_packages: self.loaded_packages,
        }
    }
}

#[derive(Debug, Clone)]
pub struct GcRequest {
    pub dry_run: bool,
    pub retain_revisions: u64,
    pub grace_ms: u64,
    pub refs: GcRefs,
}

impl Default for GcRequest {
    fn default() -> Self {
        Self {
            dry_run: true,
            retain_revisions: DEFAULT_RETAIN_REVISIONS,
            grace_ms: DEFAULT_GC_GRACE_MS,
            refs: GcRefs::default(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct GcPlan {
    pub format_version: u32,
    pub dry_run: bool,
    pub executed: bool,
    pub head_revision: u64,
    pub retain_revisions: u64,
    pub grace_ms: u64,
    pub protected_revisions: Vec<u64>,
    pub referenced_revisions: Vec<u64>,
    pub skipped_grace_revisions: Vec<u64>,
    pub retire_revisions: Vec<u64>,
    pub removed_revisions: Vec<u64>,
    pub kept_packages: Vec<String>,
    pub protected_packages: Vec<String>,
    pub skipped_grace_packages: Vec<String>,
    pub retire_packages: Vec<String>,
    pub removed_packages: Vec<String>,
    pub reclaimable_bytes: u64,
    pub reclaimed_bytes: u64,
}

impl Repo {
    /// Plans and optionally executes garbage collection. Mark phase protects:
    /// - the current head revision,
    /// - the most recent `retain_revisions` revisions (default 32),
    /// - externally supplied pin/rollback/snapshot/loaded revision references,
    /// - packages referenced by kept revisions,
    /// - externally supplied pinned/loaded package references.
    /// Unreferenced packages/revisions within the grace window are skipped.
    /// Pinned or loaded packages are never deleted.
    pub fn gc(&self, request: GcRequest) -> Result<GcPlan, RepoError> {
        if request.retain_revisions == 0 {
            return Err(RepoError::InvalidGcRequest {
                message: "retain_revisions must be >= 1".into(),
            });
        }
        let _lock = self.write_lock()?;
        let paths = RepoPaths::new(&self.root);
        let (head, head_revision, _) = load_head_and_revision(&self.root)?;
        let stored_revisions = list_stored_revisions(&self.root)?;
        if !stored_revisions.contains(&head.revision) {
            return Err(RepoError::corrupt(
                paths.revisions_dir(),
                "head revision is missing from revisions directory",
            ));
        }
        let stored_set: BTreeSet<u64> = stored_revisions.iter().copied().collect();
        let refs = request.refs;
        for (label, revisions) in [
            ("pinned_revisions", &refs.pinned_revisions),
            ("rollback_revisions", &refs.rollback_revisions),
            ("snapshot_revisions", &refs.snapshot_revisions),
            ("loaded_revisions", &refs.loaded_revisions),
        ] {
            for revision in revisions {
                if !stored_set.contains(revision) {
                    return Err(RepoError::ProtectedRevisionMissing {
                        revision: *revision,
                        label,
                    });
                }
            }
        }
        let referenced_revisions: BTreeSet<u64> = refs
            .pinned_revisions
            .iter()
            .chain(refs.rollback_revisions.iter())
            .chain(refs.snapshot_revisions.iter())
            .chain(refs.loaded_revisions.iter())
            .copied()
            .collect();

        let retain = request.retain_revisions;
        let recent_cutoff = if head.revision < retain {
            None
        } else {
            Some(head.revision - retain + 1)
        };
        let mut protected_revisions: BTreeSet<u64> = BTreeSet::new();
        protected_revisions.insert(head.revision);
        protected_revisions.extend(referenced_revisions.iter().copied());
        for revision in &stored_revisions {
            let keep_recent = recent_cutoff
                .map(|cutoff| *revision >= cutoff)
                .unwrap_or(true);
            if keep_recent {
                protected_revisions.insert(*revision);
            }
        }

        // Mark packages referenced by kept revisions. Kept revision files are
        // loaded and validated fail-closed.
        let mut kept_packages: BTreeSet<String> = BTreeSet::new();
        for revision in &protected_revisions {
            let entries: Vec<Entry> = if *revision == head.revision {
                let _ = &head_revision;
                head_revision.entries.clone()
            } else {
                let (rev, _) = load_revision_with_sha(&self.root, *revision)?;
                rev.entries
            };
            for entry in entries {
                kept_packages.insert(entry.package);
            }
        }

        // External package references (v-kernel pins / loaded library refs).
        let package_index = package_index_on_disk(&self.root);
        let mut protected_external: BTreeSet<String> = BTreeSet::new();
        for (plugin_id, pin) in &refs.pinned_packages {
            validate_plugin_id_component(plugin_id, plugin_id)?;
            pin.validate(plugin_id)?;
            mark_pinned_package(&package_index, plugin_id, pin, &mut protected_external)?;
        }
        for loaded in &refs.loaded_packages {
            validate_plugin_id_component(&loaded.plugin_id, &loaded.plugin_id)?;
            if !is_lower_hex(&loaded.artifact_sha256, 64) {
                return Err(RepoError::PinInvalid {
                    plugin_id: loaded.plugin_id.clone(),
                    message: "loaded package artifact_sha256 must be 64 lowercase hex".into(),
                });
            }
            if let Some(version) = &loaded.version {
                validate_version_component(version)?;
            }
            let pin = PluginPin {
                layer: Layer::VKernel,
                version: loaded.version.clone(),
                platform: None,
                artifact_sha256: loaded.artifact_sha256.clone(),
                manifest_sha256: "0".repeat(64),
                interface_hash: "0".repeat(16),
                state_schema: 1,
                trust_class: TrustClass::Ordinary,
                requires: Vec::new(),
            };
            mark_pinned_package(
                &package_index,
                &loaded.plugin_id,
                &pin,
                &mut protected_external,
            )?;
        }

        let now = crate::util::now_ms();
        let mut kept_package_list = Vec::new();
        let mut protected_package_list = Vec::new();
        let mut skipped_grace_packages = Vec::new();
        let mut retire_packages = Vec::new();
        let mut reclaimable_bytes = 0u64;
        for (rel, _meta) in &package_index {
            let from_revision = kept_packages.contains(rel);
            let from_external = protected_external.contains(rel);
            if from_revision {
                kept_package_list.push(rel.clone());
            }
            if from_external {
                protected_package_list.push(rel.clone());
            }
            if from_revision || from_external {
                continue;
            }
            let package_dir = self.root.join(rel);
            let age = package_dir_age_ms(&package_dir, now);
            if age < request.grace_ms {
                skipped_grace_packages.push(rel.clone());
            } else {
                let bytes = dir_size(&package_dir);
                reclaimable_bytes = reclaimable_bytes.saturating_add(bytes);
                retire_packages.push(rel.clone());
            }
        }

        let mut skipped_grace_revisions = Vec::new();
        let mut retire_revisions = Vec::new();
        for revision in &stored_revisions {
            if protected_revisions.contains(revision) {
                continue;
            }
            let path = paths.revision_file(*revision);
            let age = revision_age_ms(&path, now);
            if age < request.grace_ms {
                skipped_grace_revisions.push(*revision);
            } else {
                if let Ok(meta) = fs::metadata(&path) {
                    reclaimable_bytes = reclaimable_bytes.saturating_add(meta.len());
                }
                retire_revisions.push(*revision);
            }
        }

        let mut removed_packages = Vec::new();
        let mut removed_revisions = Vec::new();
        let mut reclaimed_bytes = 0u64;
        if !request.dry_run {
            for rel in &retire_packages {
                let package_dir = self.root.join(rel);
                let bytes = dir_size(&package_dir);
                remove_package_dir(&package_dir)?;
                if let Some(plugin_id) = rel
                    .strip_prefix(".clevis-packages/")
                    .and_then(|rest| rest.split('/').next())
                {
                    crate::store::cleanup_empty_plugin_dir(&self.root, plugin_id);
                }
                reclaimed_bytes = reclaimed_bytes.saturating_add(bytes);
                removed_packages.push(rel.clone());
            }
            for revision in &retire_revisions {
                let path = paths.revision_file(*revision);
                let size = fs::metadata(&path).map(|meta| meta.len()).unwrap_or(0);
                crate::util::remove_file_if_exists(&path)?;
                reclaimed_bytes = reclaimed_bytes.saturating_add(size);
                removed_revisions.push(*revision);
            }
            if !removed_packages.is_empty() {
                let _ = crate::util::fsync_dir(&paths.packages_dir());
            }
            if !removed_revisions.is_empty() {
                let _ = crate::util::fsync_dir(&paths.revisions_dir());
            }
        }
        kept_package_list.sort();
        protected_package_list.sort();
        skipped_grace_packages.sort();
        retire_packages.sort();
        removed_packages.sort();
        skipped_grace_revisions.sort();
        retire_revisions.sort();
        removed_revisions.sort();
        Ok(GcPlan {
            format_version: FORMAT_VERSION,
            dry_run: request.dry_run,
            executed: !request.dry_run,
            head_revision: head.revision,
            retain_revisions: retain,
            grace_ms: request.grace_ms,
            protected_revisions: protected_revisions.into_iter().collect(),
            referenced_revisions: referenced_revisions.into_iter().collect(),
            skipped_grace_revisions,
            retire_revisions,
            removed_revisions,
            kept_packages: kept_package_list,
            protected_packages: protected_package_list,
            skipped_grace_packages,
            retire_packages,
            removed_packages,
            reclaimable_bytes,
            reclaimed_bytes,
        })
    }
}

fn mark_pinned_package(
    package_index: &BTreeMap<String, crate::model::PackageMeta>,
    plugin_id: &str,
    pin: &PluginPin,
    out: &mut BTreeSet<String>,
) -> Result<(), RepoError> {
    let hash12 = &pin.artifact_sha256[..12];
    let expected_rel = match &pin.version {
        Some(version) => {
            validate_version_component(version)?;
            Some(format!(".clevis-packages/{plugin_id}/{version}-{hash12}"))
        }
        None => None,
    };
    if let Some(rel) = expected_rel {
        out.insert(rel);
    }
    let prefix = format!(".clevis-packages/{plugin_id}/");
    let hash_suffix = format!("-{hash12}");
    // Protect any on-disk package whose metadata or content-addressed directory
    // suffix matches the pinned artifact (covers pins without an explicit
    // version and corrupt/missing meta.json on a pinned package directory).
    for (rel, meta) in package_index {
        let Some(dir_name) = rel.strip_prefix(&prefix) else {
            continue;
        };
        let dir_matches = if let Some(version) = &pin.version {
            dir_name == format!("{version}{hash_suffix}")
                || (dir_name.starts_with(&format!("{version}-"))
                    && dir_name.ends_with(&hash_suffix))
        } else {
            dir_name.ends_with(&hash_suffix)
        };
        let meta_matches = meta.plugin_id == plugin_id
            && !meta.artifact_sha256.is_empty()
            && meta.artifact_sha256 == pin.artifact_sha256
            && pin
                .version
                .as_ref()
                .map(|version| meta.version.is_empty() || meta.version == *version)
                .unwrap_or(true);
        if dir_matches || meta_matches {
            out.insert(rel.clone());
        }
    }
    Ok(())
}

fn revision_age_ms(path: &Path, now: u64) -> u64 {
    let mtime = fs::metadata(path)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0);
    now.saturating_sub(mtime)
}
