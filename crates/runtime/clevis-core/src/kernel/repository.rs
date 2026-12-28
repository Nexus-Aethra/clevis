//! Kernel-global plugin repository and shared library cache status.
//!
//! The kernel owns one plugin repository (`Repo` under
//! `<data_dir>/kernel/repo`) and one shared [`LibraryCache`] for every
//! v-kernel instance. Loading a package through [`Kernel::load_plugin_package`]
//! publishes it into that global repository and refreshes the kernel catalog
//! immediately, so newly loaded artifacts are visible to every instance
//! without restarting the host.

use clevis_repo::{PublishOutcome, Repo, RepoError};
use serde::Serialize;
use std::path::Path;

use super::catalog::PluginCatalog;
use super::{Kernel, KernelCore};
use crate::CoreError;

/// Maps a repository-layer error to a stable kernel control error code while
/// keeping the original error text in the message.
pub(crate) fn repo_error_code(error: &RepoError) -> &'static str {
    match error {
        RepoError::VersionConflict { .. } => "VERSION_CONFLICT",
        RepoError::PackageConflict { .. } => "PACKAGE_CONFLICT",
        RepoError::TrustPolicy { .. } => "TRUST_DENIED",
        RepoError::LayerPolicy { .. } => "LAYER_MISMATCH",
        RepoError::ReservedPluginId { .. } => "RESERVED_PLUGIN_ID",
        RepoError::ProtectedMount { .. } => "PROTECTED_MOUNT",
        RepoError::InvalidPluginId { .. } => "INVALID_PLUGIN_ID",
        RepoError::InvalidVersion { .. } => "INVALID_VERSION",
        RepoError::Manifest { .. }
        | RepoError::ManifestTooLarge { .. }
        | RepoError::InvalidDirective { .. }
        | RepoError::RequirementInvalid { .. } => "MANIFEST_INVALID",
        RepoError::RequirementUnresolved { .. } => "KERNEL_SERVICE_UNAVAILABLE",
        RepoError::KernelServiceUnavailable { .. }
        | RepoError::KernelServiceVersionMismatch { .. }
        | RepoError::KernelServiceNotSelected { .. } => "KERNEL_SERVICE_UNAVAILABLE",
        _ => "PLUGIN_LOAD_FAILED",
    }
}

/// Result of loading one plugin package into the kernel-global repository.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct KernelPluginLoadReport {
    pub revision: u64,
    pub revision_sha256: String,
    pub unchanged: bool,
    pub plugin_id: String,
    pub version: String,
    pub layer: String,
    pub trust_class: String,
    pub artifact_sha256: String,
    pub manifest_sha256: String,
    pub interface_hash: String,
    pub state_schema: u32,
}

/// Snapshot of the kernel-shared [`crate::LibraryCache`].
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct KernelLibraryCacheStatus {
    pub opens: u64,
    pub live_entries: usize,
    pub target: String,
}

/// Kernel-global repository and cache overview exposed to control clients.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct KernelRepositoryStatus {
    pub initialized: bool,
    pub revision: Option<u64>,
    pub package_entries: usize,
    pub catalog_plugins: usize,
    pub library_cache: KernelLibraryCacheStatus,
}

impl KernelCore {
    pub(crate) fn open_kernel_repo(&self) -> Result<Repo, CoreError> {
        match Repo::open_data_dir(&self.profile.data_dir) {
            Ok(repo) => Ok(repo),
            Err(RepoError::NotInitialized { .. }) => Err(CoreError::kernel(
                "KERNEL_REPO_NOT_INITIALIZED",
                "kernel plugin repository is not initialized; run `clevis repo init`",
            )),
            Err(error) => Err(CoreError::kernel(
                "KERNEL_REPO_CORRUPT",
                format!("open kernel repository: {error}"),
            )),
        }
    }

    pub(crate) fn reload_kernel_catalog(&self) -> Result<(), CoreError> {
        let _catalog_update = self
            .catalog_update_lock
            .lock()
            .map_err(|_| CoreError::kernel("KERNEL_BUSY", "catalog update lock poisoned"))?;
        let plugin_dirs = self
            .plugin_dirs
            .lock()
            .map_err(|_| CoreError::kernel("KERNEL_BUSY", "kernel plugin dirs lock poisoned"))?
            .clone();
        let catalog = PluginCatalog::load(&self.profile, &plugin_dirs)?;
        *self
            .catalog
            .write()
            .map_err(|_| CoreError::kernel("KERNEL_BUSY", "kernel catalog lock poisoned"))? =
            catalog;
        Ok(())
    }
}

impl Kernel {
    /// Load one plugin package directory into the kernel-global repository and
    /// refresh the shared catalog so all instances can resolve it.
    ///
    /// This is the kernel-level `load` operation: it only maintains the
    /// repository/catalog; installing a loaded plugin into an instance is a
    /// separate [`Kernel::install_plugin`] step.
    pub fn load_plugin_package(
        &self,
        source: &Path,
        message: Option<String>,
    ) -> Result<KernelPluginLoadReport, CoreError> {
        let _lifecycle = self
            .lifecycle_lock
            .lock()
            .map_err(|_| CoreError::kernel("KERNEL_BUSY", "kernel lifecycle lock poisoned"))?;
        let repo = self.core.open_kernel_repo()?;
        let outcome = repo
            .publish_external(source, message.clone())
            .map_err(|error| CoreError::kernel(repo_error_code(&error), error.to_string()))?;
        if let Err(error) = self.core.reload_kernel_catalog() {
            // The repository revision is already committed at this point; make
            // the partial outcome explicit so callers know a retry/reload is
            // required rather than treating the publish as rolled back.
            return Err(CoreError::kernel(
                "KERNEL_CATALOG_REFRESH_FAILED",
                format!(
                    "repository published revision {} but kernel catalog refresh failed: {error}",
                    outcome.revision
                ),
            ));
        }
        let report = report_from_outcome(&outcome);
        let _ = self.core.audit_event(
            "kernel",
            "kernel",
            "kernel.plugin_load",
            &report.plugin_id,
            Some(&report.artifact_sha256),
            None,
            "ok",
            &format!(
                "revision={} version={} unchanged={} message={}",
                report.revision,
                report.version,
                report.unchanged,
                message.as_deref().unwrap_or("")
            ),
        );
        Ok(report)
    }

    /// Return the kernel-global repository revision, catalog size and shared
    /// library-cache counters.
    pub fn plugin_repository_status(&self) -> Result<KernelRepositoryStatus, CoreError> {
        let mut initialized = false;
        let mut revision = None;
        let mut package_entries = 0usize;
        match Repo::open_data_dir(&self.core.profile.data_dir) {
            Ok(repo) => {
                initialized = true;
                let head = repo.head().map_err(|error| {
                    CoreError::kernel("KERNEL_REPO_CORRUPT", format!("read repo head: {error}"))
                })?;
                let entries = repo.list_entries(Some(head.revision)).map_err(|error| {
                    CoreError::kernel("KERNEL_REPO_CORRUPT", format!("list repo entries: {error}"))
                })?;
                revision = Some(head.revision);
                package_entries = entries.entries.len();
            }
            Err(RepoError::NotInitialized { .. }) => {}
            Err(error) => {
                return Err(CoreError::kernel(
                    "KERNEL_REPO_CORRUPT",
                    format!("open kernel repository: {error}"),
                ))
            }
        }
        let catalog_plugins = self
            .core
            .catalog
            .read()
            .map_err(|_| CoreError::kernel("KERNEL_BUSY", "kernel catalog lock poisoned"))?
            .entries
            .len();
        let cache = self.core.library_cache.clone();
        Ok(KernelRepositoryStatus {
            initialized,
            revision,
            package_entries,
            catalog_plugins,
            library_cache: KernelLibraryCacheStatus {
                opens: cache.open_count(),
                live_entries: cache.live_entries(),
                target: crate::LibraryCache::default_target(),
            },
        })
    }
}

fn report_from_outcome(outcome: &PublishOutcome) -> KernelPluginLoadReport {
    let entry = &outcome.entry;
    KernelPluginLoadReport {
        revision: outcome.revision,
        revision_sha256: outcome.revision_sha256.clone(),
        unchanged: outcome.unchanged,
        plugin_id: entry.plugin_id.clone(),
        version: entry.version.clone(),
        layer: entry.layer.as_str().to_string(),
        trust_class: entry.trust_class.as_str().to_string(),
        artifact_sha256: entry.artifact_sha256.clone(),
        manifest_sha256: entry.manifest_sha256.clone(),
        interface_hash: entry.interface_hash.clone(),
        state_schema: entry.state_schema,
    }
}
