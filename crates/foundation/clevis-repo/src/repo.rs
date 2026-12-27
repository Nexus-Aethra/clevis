use crate::error::RepoError;
use crate::lock::RepoLock;
use crate::model::{
    CatalogView, ChangedEntry, Entry, EntryDetail, EntrySource, Head, ImportLegacyOutcome,
    PublishOutcome, RepoStatus, Revision, RevisionDiff, RollbackOutcome, TrustClass,
    FORMAT_VERSION,
};
use crate::revision::{
    ensure_repo_dirs, init_at_root, list_stored_revisions, load_head_and_revision,
    load_revision_with_sha, pretty_json_bytes, write_head_file, write_revision_file, RepoPaths,
};
use crate::store::{
    package_index_on_disk, prepare_package, verify_package, write_package, PreparedPackage,
    VerifiedPackage,
};
use crate::util::{fsync_dir, now_ms, remove_file_if_exists};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Component, Path, PathBuf};

/// Request describing how a package directory is published into the repo.
#[derive(Debug, Clone)]
pub struct PublishRequest {
    pub trust_class: TrustClass,
    pub source: EntrySource,
    pub message: Option<String>,
}

impl PublishRequest {
    pub fn publish_external() -> Self {
        Self {
            trust_class: TrustClass::Ordinary,
            source: EntrySource::Publish,
            message: None,
        }
    }

    pub fn import_path() -> Self {
        Self {
            trust_class: TrustClass::Ordinary,
            source: EntrySource::ImportPath,
            message: None,
        }
    }

    pub fn builtin_system() -> Self {
        Self {
            trust_class: TrustClass::System,
            source: EntrySource::Builtin,
            message: None,
        }
    }

    pub fn builtin_ordinary() -> Self {
        Self {
            trust_class: TrustClass::Ordinary,
            source: EntrySource::Builtin,
            message: None,
        }
    }

    pub fn with_message(mut self, message: Option<String>) -> Self {
        self.message = message;
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FaultPoint {
    None,
    AfterPackage,
    AfterRevisionWrite,
    BeforeHeadRename,
}

/// Repository at `<data_dir>/kernel/repo`. All files, revisions and immutable
/// packages live under this root (never under the config root).
#[derive(Debug, Clone)]
pub struct Repo {
    pub(crate) root: PathBuf,
}

impl Repo {
    pub fn repo_root_for_data_dir(data_dir: &Path) -> PathBuf {
        data_dir.join("kernel").join("repo")
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn paths(&self) -> RepoPaths {
        RepoPaths::new(&self.root)
    }

    /// Initializes the repository under `<data_dir>/kernel/repo`.
    ///
    /// The data directory is created if missing (with a clear error if it
    /// cannot be created or is not a directory). Nothing is written into the
    /// config root.
    pub fn init_data_dir(data_dir: &Path) -> Result<Self, RepoError> {
        if data_dir.as_os_str().is_empty() {
            return Err(RepoError::data_dir(data_dir, "data_dir must not be empty"));
        }
        match fs::symlink_metadata(data_dir) {
            Ok(meta) => {
                if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
                    return Err(RepoError::data_dir(
                        data_dir,
                        "data_dir exists but is not a directory",
                    ));
                }
            }
            Err(error)
                if error.kind() == std::io::ErrorKind::NotFound
                    || error.raw_os_error() == Some(libc::ENOTDIR) =>
            {
                fs::create_dir_all(data_dir).map_err(|error| {
                    RepoError::data_dir(data_dir, format!("create data_dir failed: {error}"))
                })?;
            }
            Err(error) => {
                return Err(RepoError::data_dir(
                    data_dir,
                    format!("stat data_dir failed: {error}"),
                ))
            }
        }
        let root = Self::repo_root_for_data_dir(data_dir);
        ensure_repo_dirs(&root).map_err(|error| match error {
            RepoError::Io { message, .. }
            | RepoError::Corrupt {
                detail: message, ..
            } => RepoError::data_dir(
                data_dir,
                format!(
                    "initialize repository at {} failed: {message}",
                    root.display()
                ),
            ),
            other => other,
        })?;
        init_at_root(&root).map_err(|error| match error {
            RepoError::Io { message, .. }
            | RepoError::Corrupt {
                detail: message, ..
            } => RepoError::data_dir(
                data_dir,
                format!(
                    "initialize repository at {} failed: {message}",
                    root.display()
                ),
            ),
            other => other,
        })?;
        Ok(Self { root })
    }

    pub fn init_at_root(root: &Path) -> Result<Self, RepoError> {
        init_at_root(root)?;
        Ok(Self {
            root: root.to_path_buf(),
        })
    }

    pub fn open_data_dir(data_dir: &Path) -> Result<Self, RepoError> {
        match fs::symlink_metadata(data_dir) {
            Ok(meta) => {
                if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
                    return Err(RepoError::data_dir(
                        data_dir,
                        "data_dir exists but is not a directory",
                    ));
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Err(RepoError::data_dir(
                    data_dir,
                    "data directory does not exist; run `clevis repo init` first",
                ));
            }
            Err(error) => {
                return Err(RepoError::data_dir(
                    data_dir,
                    format!("stat data_dir failed: {error}"),
                ))
            }
        }
        let root = Self::repo_root_for_data_dir(data_dir);
        if !root.is_dir() {
            return Err(RepoError::NotInitialized {
                path: root.display().to_string(),
            });
        }
        Self::open_at_root(&root)
    }

    pub fn open_at_root(root: &Path) -> Result<Self, RepoError> {
        if !root.is_dir() {
            return Err(RepoError::NotInitialized {
                path: root.display().to_string(),
            });
        }
        let repo = Self {
            root: root.to_path_buf(),
        };
        // Fail closed at open time: format, head, revision hash and revision
        // structure must all be valid.
        load_head_and_revision(&repo.root)?;
        Ok(repo)
    }

    pub fn write_lock(&self) -> Result<RepoLock, RepoError> {
        RepoLock::acquire(&self.paths().lock_file())
    }

    pub fn head(&self) -> Result<Head, RepoError> {
        let (head, _, _) = load_head_and_revision(&self.root)?;
        Ok(head)
    }

    pub fn current(&self) -> Result<(Head, Revision, String), RepoError> {
        load_head_and_revision(&self.root)
    }

    pub fn load_revision(&self, revision: u64) -> Result<Revision, RepoError> {
        let (parsed, _) = load_revision_with_sha(&self.root, revision)?;
        Ok(parsed)
    }

    pub fn list_revisions(&self) -> Result<Vec<u64>, RepoError> {
        list_stored_revisions(&self.root)
    }

    pub fn list_entries(&self, revision: Option<u64>) -> Result<CatalogView, RepoError> {
        let (revision_number, revision_sha, entries) = match revision {
            None => {
                let (head, rev, sha) = load_head_and_revision(&self.root)?;
                (head.revision, sha, rev.entries)
            }
            Some(rev_number) => {
                let head = self.head()?;
                if rev_number == head.revision {
                    let (head, rev, sha) = load_head_and_revision(&self.root)?;
                    (head.revision, sha, rev.entries)
                } else {
                    let (rev, sha) = load_revision_with_sha(&self.root, rev_number)?;
                    (rev_number, sha, rev.entries)
                }
            }
        };
        Ok(CatalogView {
            format_version: FORMAT_VERSION,
            revision: revision_number,
            revision_sha256: revision_sha,
            entries,
        })
    }

    pub fn show_entry(
        &self,
        plugin_id: &str,
        revision: Option<u64>,
    ) -> Result<EntryDetail, RepoError> {
        let catalog = self.list_entries(revision)?;
        let entry = catalog
            .entries
            .into_iter()
            .find(|entry| entry.plugin_id == plugin_id)
            .ok_or_else(|| RepoError::EntryNotFound {
                plugin_id: plugin_id.to_string(),
                revision: catalog.revision,
            })?;
        let package_path = self.root.join(&entry.package);
        let manifest_present = package_path.join("plugin.clevis").is_file();
        let artifact_present = package_path.join(&entry.artifact).is_file();
        Ok(EntryDetail {
            format_version: FORMAT_VERSION,
            revision: catalog.revision,
            revision_sha256: catalog.revision_sha256,
            entry,
            package_path: package_path.to_string_lossy().into_owned(),
            manifest_present,
            artifact_present,
        })
    }

    pub fn status(&self) -> Result<RepoStatus, RepoError> {
        let (head, revision, sha) = load_head_and_revision(&self.root)?;
        let revisions_stored = list_stored_revisions(&self.root)?;
        let package_index = package_index_on_disk(&self.root);
        let mut missing_head_packages = Vec::new();
        for entry in &revision.entries {
            let path = self.root.join(&entry.package);
            if !path.is_dir() {
                missing_head_packages.push(entry.package.clone());
            }
        }
        Ok(RepoStatus {
            format_version: FORMAT_VERSION,
            head_revision: head.revision,
            head_revision_sha256: sha,
            current_entries: revision.entries.len(),
            revisions_stored,
            packages_on_disk: package_index.len(),
            packages_referenced_by_head: revision.entries.len(),
            missing_head_packages,
        })
    }

    pub fn diff(
        &self,
        from_revision: u64,
        to_revision: Option<u64>,
    ) -> Result<RevisionDiff, RepoError> {
        let to_number = match to_revision {
            Some(value) => value,
            None => self.head()?.revision,
        };
        let from = self.load_revision(from_revision)?;
        let to = self.load_revision(to_number)?;
        let from_map: BTreeMap<String, Entry> = from
            .entries
            .into_iter()
            .map(|entry| (entry.plugin_id.clone(), entry))
            .collect();
        let to_map: BTreeMap<String, Entry> = to
            .entries
            .into_iter()
            .map(|entry| (entry.plugin_id.clone(), entry))
            .collect();
        let mut added = Vec::new();
        let mut removed = Vec::new();
        let mut changed = Vec::new();
        for (plugin_id, entry) in &to_map {
            match from_map.get(plugin_id) {
                None => added.push(entry.clone()),
                Some(old) if old != entry => changed.push(ChangedEntry {
                    plugin_id: plugin_id.clone(),
                    from: old.clone(),
                    to: entry.clone(),
                }),
                Some(_) => {}
            }
        }
        for (plugin_id, entry) in &from_map {
            if !to_map.contains_key(plugin_id) {
                removed.push(entry.clone());
            }
        }
        Ok(RevisionDiff {
            format_version: FORMAT_VERSION,
            from_revision,
            to_revision: to_number,
            added,
            removed,
            changed,
        })
    }

    pub fn verify_package(&self, entry: &Entry) -> Result<VerifiedPackage, RepoError> {
        verify_package(&self.root, entry)
    }

    pub fn publish_external(
        &self,
        source_dir: &Path,
        message: Option<String>,
    ) -> Result<PublishOutcome, RepoError> {
        self.publish_package(
            source_dir,
            PublishRequest::publish_external().with_message(message),
        )
    }

    pub fn import_path(
        &self,
        source_dir: &Path,
        message: Option<String>,
    ) -> Result<PublishOutcome, RepoError> {
        self.publish_package(
            source_dir,
            PublishRequest::import_path().with_message(message),
        )
    }

    pub fn publish_package(
        &self,
        source_dir: &Path,
        request: PublishRequest,
    ) -> Result<PublishOutcome, RepoError> {
        self.publish_internal(source_dir, request, FaultPoint::None)
    }

    fn publish_internal(
        &self,
        source_dir: &Path,
        request: PublishRequest,
        fault: FaultPoint,
    ) -> Result<PublishOutcome, RepoError> {
        if request.source != EntrySource::Builtin && request.trust_class != TrustClass::Ordinary {
            return Err(RepoError::trust(
                "external publish/import-path sources must use trust_class=ordinary",
            ));
        }
        if request.source == EntrySource::Remote {
            return Err(RepoError::trust(
                "remote sources are deferred in P1; use publish/import-path with a local package directory",
            ));
        }
        let external = request.source != EntrySource::Builtin;
        let _lock = self.write_lock()?;
        let (head, head_revision, head_sha) = load_head_and_revision(&self.root)?;
        let mut prepared =
            prepare_package(source_dir, request.trust_class, request.source, external)?;

        // Scan all stored history for the same id/version: identity must be
        // stable, and the historical provenance source is preserved.
        let mut historical_source: Option<EntrySource> = None;
        for stored_revision in list_stored_revisions(&self.root)? {
            if stored_revision > head.revision {
                continue;
            }
            let (history, _) = load_revision_with_sha(&self.root, stored_revision)?;
            for existing in &history.entries {
                if existing.plugin_id == prepared.entry.plugin_id
                    && existing.version == prepared.entry.version
                {
                    if !existing.same_package_identity(&prepared.entry) {
                        return Err(RepoError::VersionConflict {
                            plugin_id: prepared.entry.plugin_id.clone(),
                            version: prepared.entry.version.clone(),
                            detail: format!(
                                "existing revision {} has a different package identity (artifact_sha256 {}, manifest_sha256 {}); same id/version with different hash is rejected — publish a new version",
                                stored_revision,
                                existing.artifact_sha256,
                                existing.manifest_sha256
                            ),
                        });
                    }
                    historical_source = Some(existing.source);
                }
            }
        }
        if let Some(source) = historical_source {
            prepared = prepared.with_source(source);
        }

        if let Some(head_entry) = head_revision.entry(&prepared.entry.plugin_id) {
            if head_entry.version == prepared.entry.version
                && head_entry.same_package_identity(&prepared.entry)
                && head_entry.source == prepared.entry.source
            {
                verify_package(&self.root, head_entry)?;
                return Ok(PublishOutcome {
                    format_version: FORMAT_VERSION,
                    revision: head.revision,
                    revision_sha256: head_sha,
                    head_changed: false,
                    unchanged: true,
                    entry: head_entry.clone(),
                });
            }
        }

        // Mount conflicts are checked against the current catalog.
        if let Some(candidate_mount) = &prepared.mount {
            for existing in &head_revision.entries {
                if existing.plugin_id == prepared.entry.plugin_id {
                    continue;
                }
                let existing_manifest = load_verified_manifest(&self.root, existing)?;
                if let Some(existing_mount) = &existing_manifest.mount {
                    if existing_mount == candidate_mount {
                        return Err(RepoError::MountConflict {
                            plugin_id: prepared.entry.plugin_id.clone(),
                            mount: candidate_mount.clone(),
                            existing_plugin_id: existing.plugin_id.clone(),
                        });
                    }
                }
            }
        }

        let mut result_map: BTreeMap<String, Entry> = head_revision
            .entries
            .into_iter()
            .map(|entry| (entry.plugin_id.clone(), entry))
            .collect();
        result_map.insert(prepared.entry.plugin_id.clone(), prepared.entry.clone());
        let mut candidate_services = BTreeMap::new();
        if prepared.entry.layer == crate::model::Layer::KernelPublic {
            candidate_services.insert(
                prepared.entry.plugin_id.clone(),
                prepared.repo_manifest.kernel_api_version(),
            );
        }
        self.validate_catalog_requirements(&result_map, &candidate_services)?;

        // Sequence: immutable package -> revision file -> atomic head switch.
        write_package(&self.root, &prepared)?;
        if fault == FaultPoint::AfterPackage {
            return Err(RepoError::InjectedFault {
                point: "after package write",
            });
        }
        let next_revision = head.revision.checked_add(1).ok_or_else(|| {
            RepoError::corrupt(self.paths().meta_dir(), "revision counter overflow")
        })?;
        let entries: Vec<Entry> = result_map.into_values().collect();
        let revision = Revision {
            format_version: FORMAT_VERSION,
            revision: next_revision,
            parent: Some(head.revision),
            created_at_ms: now_ms(),
            message: request.message.unwrap_or_else(|| {
                format!(
                    "publish {} {}",
                    prepared.entry.plugin_id, prepared.entry.version
                )
            }),
            entries,
        };
        revision.validate(&self.paths().revision_file(next_revision))?;
        let (revision_path, revision_sha) =
            write_revision_file(&self.root, &revision, head.revision, false)?;
        if fault == FaultPoint::AfterRevisionWrite {
            return Err(RepoError::InjectedFault {
                point: "after revision write",
            });
        }
        let new_head = Head {
            format_version: FORMAT_VERSION,
            revision: next_revision,
            revision_sha256: revision_sha.clone(),
            updated_at_ms: now_ms(),
        };
        new_head.validate(&self.paths().head_file())?;
        if let Err(error) =
            write_head_file(&self.root, &new_head, fault == FaultPoint::BeforeHeadRename)
        {
            if fault != FaultPoint::AfterRevisionWrite {
                let _ = remove_file_if_exists(&revision_path);
            }
            return Err(error);
        }
        fsync_dir(&self.root)?;
        Ok(PublishOutcome {
            format_version: FORMAT_VERSION,
            revision: next_revision,
            revision_sha256: revision_sha,
            head_changed: true,
            unchanged: false,
            entry: prepared.entry,
        })
    }

    pub fn import_legacy(
        &self,
        plugin_dir: &Path,
        message: Option<String>,
    ) -> Result<ImportLegacyOutcome, RepoError> {
        let _lock = self.write_lock()?;
        let (head, head_revision, _) = load_head_and_revision(&self.root)?;
        if head.revision != 0 || !head_revision.entries.is_empty() {
            return Err(RepoError::RepoNotEmpty {
                revision: head.revision,
            });
        }
        if plugin_dir.join("bundle.clevis").exists() {
            return Err(RepoError::BundleImportUnsupported {
                path: plugin_dir.display().to_string(),
            });
        }
        let mut plugin_dirs = Vec::new();
        collect_legacy_dirs(plugin_dir, plugin_dir, &mut plugin_dirs)?;
        plugin_dirs.sort();
        if plugin_dirs.is_empty() {
            return Err(RepoError::corrupt(
                plugin_dir,
                "no plugin.clevis directories found in legacy plugin tree",
            ));
        }
        let mut prepared: Vec<(String, PreparedPackage)> = Vec::new();
        for dir in plugin_dirs {
            let rel = dir.strip_prefix(plugin_dir).unwrap_or(&dir).to_path_buf();
            let first_component = rel.components().next();
            let system_source = matches!(
                first_component,
                Some(Component::Normal(name))
                    if name == std::ffi::OsStr::new("sys") || name == std::ffi::OsStr::new("common")
            );
            let trust_class = if system_source {
                TrustClass::System
            } else {
                TrustClass::Ordinary
            };
            let package = prepare_package(&dir, trust_class, EntrySource::Builtin, false)?;
            if matches!(package.entry.plugin_id.as_str(), "host" | "cli") {
                return Err(RepoError::ReservedPluginId {
                    plugin_id: package.entry.plugin_id.clone(),
                });
            }
            if matches!(package.entry.plugin_id.as_str(), "cli-control" | "nexusdb")
                && trust_class != TrustClass::System
            {
                return Err(RepoError::corrupt(
                    &dir,
                    format!(
                        "system plugin {} must be located under sys/** or common/**",
                        package.entry.plugin_id
                    ),
                ));
            }
            prepared.push((rel.to_string_lossy().into_owned(), package));
        }
        let mut id_sources: BTreeMap<String, String> = BTreeMap::new();
        let mut mount_sources: BTreeMap<String, String> = BTreeMap::new();
        let mut entry_map: BTreeMap<String, Entry> = BTreeMap::new();
        let mut candidate_services: BTreeMap<String, u32> = BTreeMap::new();
        for (rel, package) in &prepared {
            if let Some(first) = id_sources.insert(package.entry.plugin_id.clone(), rel.clone()) {
                return Err(RepoError::DuplicatePluginId {
                    plugin_id: package.entry.plugin_id.clone(),
                    first,
                    second: rel.clone(),
                });
            }
            if let Some(mount) = &package.mount {
                if let Some(first) = mount_sources.insert(mount.clone(), rel.clone()) {
                    return Err(RepoError::DuplicateMount {
                        mount: mount.clone(),
                        first,
                        second: rel.clone(),
                    });
                }
            }
            entry_map.insert(package.entry.plugin_id.clone(), package.entry.clone());
            if package.entry.layer == crate::model::Layer::KernelPublic {
                candidate_services.insert(
                    package.entry.plugin_id.clone(),
                    package.repo_manifest.kernel_api_version(),
                );
            }
        }
        self.validate_catalog_requirements(&entry_map, &candidate_services)?;
        let mut entries: Vec<Entry> = Vec::new();
        for (_, package) in &prepared {
            write_package(&self.root, package)?;
            entries.push(package.entry.clone());
        }
        entries.sort_by(|left, right| left.plugin_id.cmp(&right.plugin_id));
        let revision = Revision {
            format_version: FORMAT_VERSION,
            revision: 1,
            parent: Some(0),
            created_at_ms: now_ms(),
            message: message
                .unwrap_or_else(|| format!("import legacy plugins from {}", plugin_dir.display())),
            entries: entries.clone(),
        };
        revision.validate(&self.paths().revision_file(1))?;
        let (revision_path, revision_sha) =
            write_revision_file(&self.root, &revision, head.revision, false)?;
        let new_head = Head {
            format_version: FORMAT_VERSION,
            revision: 1,
            revision_sha256: revision_sha.clone(),
            updated_at_ms: now_ms(),
        };
        if let Err(error) = write_head_file(&self.root, &new_head, false) {
            let _ = remove_file_if_exists(&revision_path);
            return Err(error);
        }
        Ok(ImportLegacyOutcome {
            format_version: FORMAT_VERSION,
            revision: 1,
            revision_sha256: revision_sha,
            entries,
        })
    }

    pub fn rollback(
        &self,
        target_revision: u64,
        message: Option<String>,
    ) -> Result<RollbackOutcome, RepoError> {
        let _lock = self.write_lock()?;
        let (head, _, _) = load_head_and_revision(&self.root)?;
        let target = self.load_revision(target_revision)?;
        let next_revision = head.revision.checked_add(1).ok_or_else(|| {
            RepoError::corrupt(self.paths().meta_dir(), "revision counter overflow")
        })?;
        let mut entries = target.entries;
        entries.sort_by(|left, right| left.plugin_id.cmp(&right.plugin_id));
        let revision = Revision {
            format_version: FORMAT_VERSION,
            revision: next_revision,
            parent: Some(head.revision),
            created_at_ms: now_ms(),
            message: message.unwrap_or_else(|| format!("rollback to revision {target_revision}")),
            entries: entries.clone(),
        };
        revision.validate(&self.paths().revision_file(next_revision))?;
        let (revision_path, revision_sha) =
            write_revision_file(&self.root, &revision, head.revision, false)?;
        let new_head = Head {
            format_version: FORMAT_VERSION,
            revision: next_revision,
            revision_sha256: revision_sha.clone(),
            updated_at_ms: now_ms(),
        };
        if let Err(error) = write_head_file(&self.root, &new_head, false) {
            let _ = remove_file_if_exists(&revision_path);
            return Err(error);
        }
        Ok(RollbackOutcome {
            format_version: FORMAT_VERSION,
            revision: next_revision,
            revision_sha256: revision_sha,
            parent: head.revision,
            target_revision,
            entries: entries.len(),
        })
    }

    pub(crate) fn validate_catalog_requirements(
        &self,
        entries: &BTreeMap<String, Entry>,
        candidate_services: &BTreeMap<String, u32>,
    ) -> Result<(), RepoError> {
        for (plugin_id, entry) in entries {
            for requirement in &entry.requires {
                let Some(service) = entries.get(&requirement.service_id) else {
                    return Err(RepoError::RequirementUnresolved {
                        plugin_id: plugin_id.clone(),
                        requirement: requirement.to_string(),
                    });
                };
                if service.layer != crate::model::Layer::KernelPublic {
                    return Err(RepoError::KernelServiceUnavailable {
                        plugin_id: plugin_id.clone(),
                        service_id: requirement.service_id.clone(),
                        reason: format!(
                            "catalog entry has layer {}, expected kernel-public",
                            service.layer
                        ),
                    });
                }
                if service.trust_class != TrustClass::System {
                    return Err(RepoError::KernelServiceUnavailable {
                        plugin_id: plugin_id.clone(),
                        service_id: requirement.service_id.clone(),
                        reason: "kernel-public service is not system-trusted".into(),
                    });
                }
                let available = match candidate_services.get(&requirement.service_id) {
                    Some(version) => *version,
                    None => load_verified_manifest(&self.root, service)?.kernel_api_version(),
                };
                if available < requirement.api_version {
                    return Err(RepoError::KernelServiceVersionMismatch {
                        plugin_id: plugin_id.clone(),
                        requirement: requirement.to_string(),
                        service_id: requirement.service_id.clone(),
                        available,
                    });
                }
            }
        }
        Ok(())
    }

    pub fn load_entry_manifest(
        &self,
        entry: &Entry,
    ) -> Result<crate::manifest::RepoManifest, RepoError> {
        load_verified_manifest(&self.root, entry)
    }

    pub fn package_rel_for_pin(plugin_id: &str, pin: &crate::model::PluginPin) -> String {
        let version = pin.version.as_deref().unwrap_or("");
        crate::util::package_rel_path(plugin_id, version, &pin.artifact_sha256)
    }

    pub fn revisions_dir_listing(&self) -> Result<Vec<u64>, RepoError> {
        list_stored_revisions(&self.root)
    }

    pub fn ensure_clean_staging(&self) -> Result<(), RepoError> {
        ensure_repo_dirs(&self.root)
    }

    pub fn format_json_preview(&self) -> Result<String, RepoError> {
        let (head, revision, _) = load_head_and_revision(&self.root)?;
        let bytes = pretty_json_bytes(&(&head, &revision))?;
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }
}

fn load_verified_manifest(
    root: &Path,
    entry: &Entry,
) -> Result<crate::manifest::RepoManifest, RepoError> {
    let verified = verify_package(root, entry)?;
    let bytes = crate::util::read_limited(
        &verified.manifest_path,
        crate::util::MAX_MANIFEST_BYTES,
        "manifest",
    )?;
    crate::manifest::RepoManifest::parse_bytes(&verified.manifest_path, &bytes)
}

fn collect_legacy_dirs(
    root: &Path,
    current: &Path,
    out: &mut Vec<PathBuf>,
) -> Result<(), RepoError> {
    if current.join("bundle.clevis").exists() {
        return Err(RepoError::BundleImportUnsupported {
            path: current.display().to_string(),
        });
    }
    let manifest = current.join("plugin.clevis");
    if manifest.is_file() {
        out.push(current.to_path_buf());
        return Ok(());
    }
    let entries = fs::read_dir(current).map_err(|error| RepoError::io(current, error))?;
    let mut children = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|error| RepoError::io(current, error))?;
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if name_str.starts_with('.') {
            continue;
        }
        let meta = fs::symlink_metadata(entry.path())
            .map_err(|error| RepoError::io(entry.path(), error))?;
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.file_type().is_dir() {
            children.push(entry.path());
        }
    }
    children.sort();
    for child in children {
        collect_legacy_dirs(root, &child, out)?;
    }
    let _ = root;
    Ok(())
}

// Keep a few helpers available for tests and future P2 consumers without
// exposing internal fault points in the public API.
#[cfg(test)]
mod fault_tests;
