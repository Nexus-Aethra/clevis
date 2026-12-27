use clevis_repo::{GcRefs, GcRequest, Layer, LoadedPackage, PluginPin, Repo, TrustClass};
use clevis_trust::{hex_encode, sha256_bytes};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use super::mapping::{BlobBinding, PathBinding, StoreInfo, TableBinding};
use super::meta::{
    read_json_file, write_json_file, VKernelPin, VKernelRecord, VKernelRollback,
    VKERNEL_RECORD_FORMAT_VERSION,
};
use super::{normalize_plugins, Kernel};
use crate::CoreError;
use clevis_kernel_api::VKernelId;

const BACKUP_FORMAT_VERSION: u32 = 1;

#[derive(Debug, Clone)]
pub struct VKernelBackup {
    pub vkernel: String,
    pub backup_path: PathBuf,
    pub files: Vec<clevis_store::BackupFile>,
    pub bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct BackupBlobFile {
    pub blob_uid: String,
    pub size: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct VKernelBackupManifest {
    format_version: u32,
    vk_id: String,
    created_at_ms: u64,
    record: VKernelRecord,
    store_info: StoreInfo,
    tables: Vec<TableBinding>,
    paths: Vec<PathBinding>,
    blobs: Vec<BlobBinding>,
    blob_files: Vec<BackupBlobFile>,
    store_uid: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DataGcPlan {
    pub dry_run: bool,
    pub grace_ms: u64,
    pub removed_stores: Vec<String>,
    pub removed_blobs: Vec<String>,
    pub skipped_grace_stores: Vec<String>,
    pub skipped_referenced_stores: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct DataGcSummary {
    pub dry_run: bool,
    pub grace_ms: u64,
    pub removed_stores: usize,
    pub removed_blobs: usize,
    pub skipped_grace_stores: usize,
    pub referenced_stores: usize,
}

impl From<&DataGcPlan> for DataGcSummary {
    fn from(plan: &DataGcPlan) -> Self {
        Self {
            dry_run: plan.dry_run,
            grace_ms: plan.grace_ms,
            removed_stores: plan.removed_stores.len(),
            removed_blobs: plan.removed_blobs.len(),
            skipped_grace_stores: plan.skipped_grace_stores.len(),
            referenced_stores: plan.skipped_referenced_stores.len(),
        }
    }
}

fn path_is_safe(name: &str) -> bool {
    !name.is_empty() && !name.contains('/') && !name.contains('\\') && name != "." && name != ".."
}

fn store_uid_for(record: &VKernelRecord) -> String {
    record.store_binding.store_uid.clone()
}

fn write_blob_file(
    dest_dir: &Path,
    blob_uid: &str,
    bytes: &[u8],
) -> Result<BackupBlobFile, CoreError> {
    let blobs_dir = dest_dir.join("blobs");
    fs::create_dir_all(&blobs_dir).map_err(|error| {
        CoreError::kernel(
            "BACKUP_WRITE_FAILED",
            format!("create blob backup dir: {error}"),
        )
    })?;
    let path = blobs_dir.join(blob_uid);
    super::fsutil::atomic_write(&path, bytes)
        .map_err(|error| CoreError::kernel("BACKUP_WRITE_FAILED", error))?;
    Ok(BackupBlobFile {
        blob_uid: blob_uid.to_string(),
        size: bytes.len() as u64,
        sha256: hex_encode(&sha256_bytes(bytes)),
    })
}

impl Kernel {
    /// Backs up one stopped v-kernel: physical store copy (with verified
    /// checksum manifest), logical mapping subset, blobs, and control record.
    /// Backup lives under `<data_dir>/snapshots/<vk_id>/...`.
    pub fn backup_vkernel(&self, vk_id: &VKernelId) -> Result<VKernelBackup, CoreError> {
        let record = self.core.vk_record(vk_id).ok_or_else(|| {
            CoreError::kernel(
                "VKERNEL_NOT_FOUND",
                format!("v-kernel {vk_id} does not exist"),
            )
        })?;
        if self.runtime_for(vk_id).is_some() {
            return Err(CoreError::kernel(
                "VKERNEL_RUNNING",
                format!("v-kernel {vk_id} is running; stop it before backup"),
            ));
        }
        let store_uid = store_uid_for(&record);
        let mapping = self
            .core
            .mapping
            .lock()
            .map_err(|_| CoreError::kernel("KERNEL_BUSY", "mapping lock poisoned"))?
            .clone();
        let store_info = mapping.stores.get(&store_uid).cloned().ok_or_else(|| {
            CoreError::kernel("DATA_STORE_CORRUPT", "v-kernel store is not mapped")
        })?;
        let tables: Vec<TableBinding> = mapping
            .logical_table_bindings
            .iter()
            .filter(|binding| binding.vk_id == vk_id.as_str())
            .cloned()
            .collect();
        let paths: Vec<PathBinding> = mapping
            .path_namespaces
            .iter()
            .filter(|binding| binding.vk_id == vk_id.as_str())
            .cloned()
            .collect();
        let blobs: Vec<BlobBinding> = mapping
            .blob_bindings
            .iter()
            .filter(|binding| binding.vk_id == vk_id.as_str())
            .cloned()
            .collect();
        let snapshots_dir = self.core.profile.snapshots_dir();
        let backup_dir = snapshots_dir.join(vk_id.as_str()).join(format!(
            "backup-{}-{}",
            super::fsutil::now_ms(),
            super::fsutil::unique_nonce()
        ));
        let db_backup = backup_dir.join("db");
        let info = self
            .core
            .stores
            .backup_store(&store_uid, &db_backup)
            .map_err(|error| CoreError::kernel(error.public_code(), error.public_message()))?;
        let mut blob_files = Vec::new();
        let mut blob_bytes = 0u64;
        for binding in &blobs {
            let bytes = self
                .core
                .stores
                .blob_get(&binding.blob_uid)
                .map_err(|error| CoreError::kernel(error.public_code(), error.public_message()))?
                .ok_or_else(|| {
                    CoreError::kernel(
                        "BACKUP_MISSING_BLOB",
                        "mapped blob is missing from blob storage",
                    )
                })?;
            blob_bytes += bytes.len() as u64;
            blob_files.push(write_blob_file(&backup_dir, &binding.blob_uid, &bytes)?);
        }
        let manifest = VKernelBackupManifest {
            format_version: BACKUP_FORMAT_VERSION,
            vk_id: vk_id.as_str().to_string(),
            created_at_ms: super::fsutil::now_ms(),
            record: record.clone(),
            store_info,
            tables,
            paths,
            blobs,
            blob_files,
            store_uid: store_uid.clone(),
        };
        write_json_file(
            &backup_dir.join("backup.json"),
            &manifest,
            "BACKUP_WRITE_FAILED",
        )?;
        let _ = self.core.audit_event(
            vk_id.as_str(),
            "kernel",
            "vkernel.backup",
            vk_id.as_str(),
            Some(&store_uid),
            None,
            "ok",
            "",
        );
        Ok(VKernelBackup {
            vkernel: vk_id.as_str().to_string(),
            backup_path: backup_dir,
            files: info.files,
            bytes: info.total_bytes + blob_bytes,
        })
    }

    /// Restores a stopped v-kernel from a verified backup. Backup checksums,
    /// store integrity and blob checksums are validated before the existing
    /// store is atomically swapped; failures leave the current data intact.
    pub fn restore_vkernel(&self, vk_id: &VKernelId, backup_dir: &Path) -> Result<(), CoreError> {
        let record = self.core.vk_record(vk_id).ok_or_else(|| {
            CoreError::kernel(
                "VKERNEL_NOT_FOUND",
                format!("v-kernel {vk_id} does not exist"),
            )
        })?;
        if self.runtime_for(vk_id).is_some() {
            return Err(CoreError::kernel(
                "VKERNEL_RUNNING",
                format!("v-kernel {vk_id} is running; stop it before restore"),
            ));
        }
        let manifest: VKernelBackupManifest = read_json_file(
            &backup_dir.join("backup.json"),
            "BACKUP_CORRUPT",
            4 * 1024 * 1024,
        )?
        .ok_or_else(|| CoreError::kernel("BACKUP_CORRUPT", "backup manifest is missing"))?;
        if manifest.format_version != BACKUP_FORMAT_VERSION {
            return Err(CoreError::kernel(
                "BACKUP_CORRUPT",
                "backup format version is unsupported",
            ));
        }
        if manifest.store_uid != record.store_binding.store_uid || manifest.vk_id != vk_id.as_str()
        {
            return Err(CoreError::kernel(
                "BACKUP_MISMATCH",
                "backup belongs to a different v-kernel or store",
            ));
        }
        let store_uid = manifest.store_uid.clone();
        let db_backup = backup_dir.join("db");
        self.core
            .stores
            .verify_backup(&db_backup)
            .map_err(|error| CoreError::kernel(error.public_code(), error.public_message()))?;
        let mut blob_payloads: Vec<(String, Vec<u8>)> = Vec::new();
        for file in &manifest.blob_files {
            if !path_is_safe(&file.blob_uid) {
                return Err(CoreError::kernel(
                    "BACKUP_CORRUPT",
                    "backup blob name is invalid",
                ));
            }
            let path = backup_dir.join("blobs").join(&file.blob_uid);
            let meta = fs::symlink_metadata(&path)
                .map_err(|_| CoreError::kernel("BACKUP_CORRUPT", "backup blob file is missing"))?;
            if !meta.file_type().is_file() || meta.len() != file.size {
                return Err(CoreError::kernel(
                    "BACKUP_CORRUPT",
                    "backup blob size does not match manifest",
                ));
            }
            let bytes = fs::read(&path).map_err(|error| {
                CoreError::kernel("BACKUP_CORRUPT", format!("read backup blob: {error}"))
            })?;
            if hex_encode(&sha256_bytes(&bytes)) != file.sha256 {
                return Err(CoreError::kernel(
                    "BACKUP_CORRUPT",
                    "backup blob checksum mismatch",
                ));
            }
            blob_payloads.push((file.blob_uid.clone(), bytes));
        }
        // Validate the mapping subset before touching the live store.
        let next = {
            let mapping = self
                .core
                .mapping
                .lock()
                .map_err(|_| CoreError::kernel("KERNEL_BUSY", "mapping lock poisoned"))?
                .clone();
            let mut next = mapping;
            next.logical_table_bindings
                .retain(|binding| binding.vk_id != vk_id.as_str());
            next.path_namespaces
                .retain(|binding| binding.vk_id != vk_id.as_str());
            next.blob_bindings
                .retain(|binding| binding.vk_id != vk_id.as_str());
            for mut table in manifest.tables.clone() {
                table.vk_id = vk_id.as_str().to_string();
                table.store_uid = store_uid.clone();
                next.logical_table_bindings.push(table);
            }
            for mut path in manifest.paths.clone() {
                path.vk_id = vk_id.as_str().to_string();
                path.store_uid = store_uid.clone();
                next.path_namespaces.push(path);
            }
            for mut blob in manifest.blobs.clone() {
                blob.vk_id = vk_id.as_str().to_string();
                next.blob_bindings.push(blob);
            }
            if let Some(info) = next.stores.get_mut(&store_uid) {
                info.state = "active".to_string();
                info.tombstoned_at_ms = None;
            }
            next.validate()?;
            next
        };
        self.core
            .stores
            .restore_store(&store_uid, &db_backup)
            .map_err(|error| CoreError::kernel(error.public_code(), error.public_message()))?;
        for (blob_uid, bytes) in &blob_payloads {
            self.core
                .stores
                .blob_put(blob_uid, bytes)
                .map_err(|error| CoreError::kernel(error.public_code(), error.public_message()))?;
        }
        next.save(&self.core.profile.mapping_file())?;
        if let Ok(mut txs) = self.core.active_txs.lock() {
            txs.retain(|(vk, _), _| vk != vk_id.as_str());
        }
        if let Ok(mut degraded) = self.core.degraded.lock() {
            degraded.remove(vk_id.as_str());
        }
        let _ = self.core.audit_event(
            vk_id.as_str(),
            "kernel",
            "vkernel.restore",
            vk_id.as_str(),
            Some(&store_uid),
            None,
            "ok",
            "",
        );
        Ok(())
    }

    /// Dry-run/execute data GC for tombstoned stores and their blobs. Active
    /// v-kernel stores, pinned packages and stores within the grace window are
    /// kept. Store/blob uids remain kernel-internal (control exposes counts).
    pub fn gc_data(&self, dry_run: bool, grace_ms: u64) -> Result<DataGcPlan, CoreError> {
        let now = super::fsutil::now_ms();
        let mapping = self
            .core
            .mapping
            .lock()
            .map_err(|_| CoreError::kernel("KERNEL_BUSY", "mapping lock poisoned"))?
            .clone();
        let referenced: BTreeSet<String> = mapping
            .vkernel_store_bindings
            .values()
            .map(|binding| binding.store_uid.clone())
            .collect();
        let mut plan = DataGcPlan {
            dry_run,
            grace_ms,
            ..Default::default()
        };
        let mut candidate_stores = BTreeSet::new();
        for (uid, info) in &mapping.stores {
            if referenced.contains(uid) {
                plan.skipped_referenced_stores.push(uid.clone());
                continue;
            }
            if info.state != "tombstoned" {
                plan.skipped_referenced_stores.push(uid.clone());
                continue;
            }
            let tombstoned_at = info.tombstoned_at_ms.unwrap_or(info.created_at_ms);
            if grace_ms > 0 && now.saturating_sub(tombstoned_at) < grace_ms {
                plan.skipped_grace_stores.push(uid.clone());
                continue;
            }
            candidate_stores.insert(uid.clone());
        }
        let mut candidate_blobs = BTreeSet::new();
        for blob in &mapping.tombstoned_blobs {
            let store_candidate = candidate_stores.contains(&blob.store_uid)
                || !mapping.stores.contains_key(&blob.store_uid);
            let grace_ok = grace_ms == 0 || now.saturating_sub(blob.tombstoned_at_ms) >= grace_ms;
            if store_candidate && grace_ok {
                candidate_blobs.insert(blob.blob_uid.clone());
            }
        }
        plan.removed_stores = candidate_stores.iter().cloned().collect();
        plan.removed_blobs = candidate_blobs.iter().cloned().collect();
        if dry_run {
            return Ok(plan);
        }
        for uid in &plan.removed_stores {
            self.core
                .stores
                .close_store(uid)
                .map_err(|error| CoreError::kernel(error.public_code(), error.public_message()))?;
            self.core
                .stores
                .remove_store(uid)
                .map_err(|error| CoreError::kernel(error.public_code(), error.public_message()))?;
        }
        for blob_uid in &plan.removed_blobs {
            let _ = self.core.stores.blob_delete(blob_uid);
        }
        let mut mapping = self
            .core
            .mapping
            .lock()
            .map_err(|_| CoreError::kernel("KERNEL_BUSY", "mapping lock poisoned"))?;
        let mut next = mapping.clone();
        for uid in &plan.removed_stores {
            next.stores.remove(uid);
        }
        next.tombstoned_blobs.retain(|blob| {
            !plan.removed_blobs.contains(&blob.blob_uid)
                && !plan.removed_stores.contains(&blob.store_uid)
        });
        next.save(&self.core.profile.mapping_file())?;
        *mapping = next;
        Ok(plan)
    }

    /// Repository GC marking every v-kernel pin/rollback pin, kernel-service
    /// pin and loaded package so other v-kernels' packages are never removed.
    pub fn gc_repo(
        &self,
        dry_run: bool,
        retain_revisions: u64,
        grace_ms: u64,
    ) -> Result<clevis_repo::GcPlan, CoreError> {
        let repo = match Repo::open_data_dir(&self.core.profile.data_dir) {
            Ok(repo) => repo,
            Err(clevis_repo::RepoError::NotInitialized { .. }) => {
                return Err(CoreError::kernel(
                    "KERNEL_REPO_NOT_INITIALIZED",
                    "kernel repository is not initialized",
                ))
            }
            Err(error) => {
                return Err(CoreError::kernel(
                    "KERNEL_REPO_CORRUPT",
                    format!("open kernel repository: {error}"),
                ))
            }
        };
        let mut refs = GcRefs::default();
        if let Ok(meta) = self.core.meta.lock() {
            if meta.base_revision > 0 {
                refs.pinned_revisions.insert(meta.base_revision);
            }
            for (service_id, pin) in &meta.service_pins {
                let plugin_pin = model_pin(
                    &pin.layer,
                    &pin.trust_class,
                    &pin.artifact_sha256,
                    &pin.manifest_sha256,
                    &pin.interface_hash,
                    pin.state_schema,
                );
                refs.pinned_packages.insert(service_id.clone(), plugin_pin);
                refs.loaded_packages.push(LoadedPackage {
                    plugin_id: service_id.clone(),
                    version: Some(pin.version.clone()),
                    artifact_sha256: pin.artifact_sha256.clone(),
                });
            }
        }
        let records: Vec<VKernelRecord> = self
            .core
            .vkernels
            .lock()
            .map_err(|_| CoreError::kernel("KERNEL_BUSY", "v-kernel meta lock poisoned"))?
            .values()
            .cloned()
            .collect();
        for record in &records {
            if let Some(revision) = record.repo_revision {
                refs.pinned_revisions.insert(revision);
            }
            for (plugin_id, pin) in &record.pins {
                let plugin_pin = model_pin(
                    &pin.layer,
                    &pin.trust_class,
                    &pin.artifact_sha256,
                    &pin.manifest_sha256,
                    &pin.interface_hash,
                    pin.state_schema,
                );
                refs.pinned_packages
                    .entry(plugin_id.clone())
                    .or_insert(plugin_pin.clone());
                refs.loaded_packages.push(LoadedPackage {
                    plugin_id: plugin_id.clone(),
                    version: None,
                    artifact_sha256: pin.artifact_sha256.clone(),
                });
            }
            if let Some(rollback) = &record.rollback {
                if let Some(revision) = rollback.repo_revision {
                    refs.rollback_revisions.insert(revision);
                }
                for (plugin_id, pin) in &rollback.pins {
                    refs.loaded_packages.push(LoadedPackage {
                        plugin_id: plugin_id.clone(),
                        version: None,
                        artifact_sha256: pin.artifact_sha256.clone(),
                    });
                }
            }
        }
        repo.gc(GcRequest {
            dry_run,
            retain_revisions,
            grace_ms,
            refs,
        })
        .map_err(|error| CoreError::kernel("REPO_GC_FAILED", error.to_string()))
    }

    /// Upgrades one v-kernel's plugin pins/selection to a repository revision
    /// (default head). Other v-kernels are untouched; the previous pins are
    /// kept for rollback.
    pub fn upgrade_vkernel(
        &self,
        vk_id: &VKernelId,
        revision: Option<u64>,
        plugins: Option<Vec<String>>,
    ) -> Result<clevis_rpc::VKernelInfo, CoreError> {
        let _lifecycle = self
            .lifecycle_lock
            .lock()
            .map_err(|_| CoreError::kernel("KERNEL_BUSY", "kernel lock poisoned"))?;
        let record = self.core.vk_record(vk_id).ok_or_else(|| {
            CoreError::kernel(
                "VKERNEL_NOT_FOUND",
                format!("v-kernel {vk_id} does not exist"),
            )
        })?;
        if self.runtime_for(vk_id).is_some() {
            return Err(CoreError::kernel(
                "VKERNEL_RUNNING",
                format!("v-kernel {vk_id} is running; stop it before upgrade"),
            ));
        }
        let repo = match Repo::open_data_dir(&self.core.profile.data_dir) {
            Ok(repo) => repo,
            Err(clevis_repo::RepoError::NotInitialized { .. }) => {
                return Err(CoreError::kernel(
                    "KERNEL_REPO_NOT_INITIALIZED",
                    "kernel repository is not initialized",
                ))
            }
            Err(error) => {
                return Err(CoreError::kernel(
                    "KERNEL_REPO_CORRUPT",
                    format!("open kernel repository: {error}"),
                ))
            }
        };
        let target_revision = match revision {
            Some(revision) => revision,
            None => {
                repo.head()
                    .map_err(|error| CoreError::kernel("KERNEL_REPO_CORRUPT", error.to_string()))?
                    .revision
            }
        };
        let catalog = repo.list_entries(Some(target_revision)).map_err(|error| {
            CoreError::kernel("PIN_MISMATCH", format!("load repository revision: {error}"))
        })?;
        let entries: BTreeMap<String, clevis_repo::Entry> = catalog
            .entries
            .into_iter()
            .map(|entry| (entry.plugin_id.clone(), entry))
            .collect();
        let plugins = normalize_plugins(&plugins.unwrap_or_else(|| record.plugins.clone()))?;
        let meta = self
            .core
            .meta
            .lock()
            .map_err(|_| CoreError::kernel("KERNEL_BUSY", "kernel meta lock poisoned"))?
            .clone();
        let available = self.core.available_kernel_service_versions();
        let mut pins = BTreeMap::new();
        for plugin_id in &plugins {
            let entry = entries.get(plugin_id).ok_or_else(|| {
                CoreError::kernel(
                    "PLUGIN_NOT_FOUND",
                    format!("plugin {plugin_id} is not present in repository revision {target_revision}"),
                )
            })?;
            if entry.layer != Layer::VKernel {
                return Err(CoreError::kernel(
                    "LAYER_MISMATCH",
                    format!(
                        "plugin {plugin_id} declares layer {} in revision {target_revision}",
                        entry.layer
                    ),
                ));
            }
            let verified = repo.verify_package(entry).map_err(|error| {
                CoreError::kernel(
                    "PIN_MISMATCH",
                    format!("verify package for {plugin_id}: {error}"),
                )
            })?;
            let manifest =
                clevis_manifest::Manifest::load(&verified.manifest_path).map_err(|error| {
                    CoreError::kernel(
                        "MANIFEST_INVALID",
                        format!("load manifest for {plugin_id}: {error}"),
                    )
                })?;
            if manifest.plugin.id != *plugin_id
                || manifest.plugin.layer != entry.layer
                || format!("{:016x}", manifest.interface_hash()) != entry.interface_hash
                || manifest.plugin.state_schema != entry.state_schema
            {
                return Err(CoreError::kernel(
                    "PIN_MISMATCH",
                    format!("package manifest for {plugin_id} disagrees with repository entry"),
                ));
            }
            for requirement in &manifest.plugin.requires {
                if !record
                    .kernel_services
                    .iter()
                    .any(|service| service == &requirement.service_id)
                {
                    return Err(CoreError::kernel(
                        "KERNEL_SERVICE_UNAVAILABLE",
                        format!(
                            "plugin {plugin_id} requires kernel service {} which is not selected",
                            requirement.service_id
                        ),
                    ));
                }
                if let Some(version) = available.get(&requirement.service_id) {
                    if *version < requirement.api_version {
                        return Err(CoreError::kernel(
                            "KERNEL_SERVICE_UNAVAILABLE",
                            format!(
                                "plugin {plugin_id} requires kernel service {} API {}, available {}",
                                requirement.service_id, requirement.api_version, version
                            ),
                        ));
                    }
                } else if meta.kernel_services.contains(&requirement.service_id) {
                    return Err(CoreError::kernel(
                        "KERNEL_SERVICE_UNAVAILABLE",
                        format!(
                            "plugin {plugin_id} requires kernel service {} which is not available",
                            requirement.service_id
                        ),
                    ));
                }
            }
            pins.insert(
                plugin_id.clone(),
                VKernelPin {
                    layer: entry.layer.as_str().to_string(),
                    artifact_sha256: entry.artifact_sha256.clone(),
                    manifest_sha256: entry.manifest_sha256.clone(),
                    interface_hash: entry.interface_hash.clone(),
                    state_schema: entry.state_schema,
                    trust_class: entry.trust_class.as_str().to_string(),
                },
            );
        }
        let updated = VKernelRecord {
            format_version: VKERNEL_RECORD_FORMAT_VERSION,
            id: record.id.clone(),
            display_name: record.display_name.clone(),
            enabled: record.enabled,
            kernel_base_revision: meta.base_revision,
            kernel_services: record.kernel_services.clone(),
            plugins,
            pins,
            store_binding: record.store_binding.clone(),
            repo_revision: Some(target_revision),
            rollback: Some(VKernelRollback {
                pins: record.pins.clone(),
                plugins: record.plugins.clone(),
                repo_revision: record.repo_revision,
            }),
        };
        write_json_file(
            &self.core.profile.vkernel_file(vk_id.as_str()),
            &updated,
            "KERNEL_META_WRITE_FAILED",
        )?;
        self.core
            .vkernels
            .lock()
            .map_err(|_| CoreError::kernel("KERNEL_BUSY", "v-kernel meta lock poisoned"))?
            .insert(vk_id.as_str().to_string(), updated.clone());
        let _ = self.core.audit_event(
            vk_id.as_str(),
            "kernel",
            "vkernel.upgrade",
            vk_id.as_str(),
            None,
            None,
            "ok",
            &format!("revision={target_revision}"),
        );
        Ok(self.vkernel_info(vk_id)?)
    }

    /// Restores the previous pinned selection saved by `upgrade_vkernel`.
    pub fn rollback_vkernel(
        &self,
        vk_id: &VKernelId,
    ) -> Result<clevis_rpc::VKernelInfo, CoreError> {
        let _lifecycle = self
            .lifecycle_lock
            .lock()
            .map_err(|_| CoreError::kernel("KERNEL_BUSY", "kernel lock poisoned"))?;
        let record = self.core.vk_record(vk_id).ok_or_else(|| {
            CoreError::kernel(
                "VKERNEL_NOT_FOUND",
                format!("v-kernel {vk_id} does not exist"),
            )
        })?;
        if self.runtime_for(vk_id).is_some() {
            return Err(CoreError::kernel(
                "VKERNEL_RUNNING",
                format!("v-kernel {vk_id} is running; stop it before rollback"),
            ));
        }
        let rollback = record.rollback.clone().ok_or_else(|| {
            CoreError::kernel(
                "NO_ROLLBACK_POINT",
                format!("v-kernel {vk_id} has no previous pin generation to roll back to"),
            )
        })?;
        let updated = VKernelRecord {
            format_version: VKERNEL_RECORD_FORMAT_VERSION,
            id: record.id.clone(),
            display_name: record.display_name.clone(),
            enabled: record.enabled,
            kernel_base_revision: record.kernel_base_revision,
            kernel_services: record.kernel_services.clone(),
            plugins: rollback.plugins.clone(),
            pins: rollback.pins.clone(),
            store_binding: record.store_binding.clone(),
            repo_revision: rollback.repo_revision,
            rollback: None,
        };
        write_json_file(
            &self.core.profile.vkernel_file(vk_id.as_str()),
            &updated,
            "KERNEL_META_WRITE_FAILED",
        )?;
        self.core
            .vkernels
            .lock()
            .map_err(|_| CoreError::kernel("KERNEL_BUSY", "v-kernel meta lock poisoned"))?
            .insert(vk_id.as_str().to_string(), updated);
        let _ = self.core.audit_event(
            vk_id.as_str(),
            "kernel",
            "vkernel.rollback",
            vk_id.as_str(),
            None,
            None,
            "ok",
            "",
        );
        Ok(self.vkernel_info(vk_id)?)
    }
}

fn model_pin(
    layer: &str,
    trust_class: &str,
    artifact_sha256: &str,
    manifest_sha256: &str,
    interface_hash: &str,
    state_schema: u32,
) -> PluginPin {
    let layer = Layer::parse(layer).unwrap_or(Layer::VKernel);
    let trust = TrustClass::parse(trust_class).unwrap_or(TrustClass::Ordinary);
    PluginPin::new(
        layer,
        trust,
        artifact_sha256,
        manifest_sha256,
        interface_hash,
        state_schema,
    )
}
