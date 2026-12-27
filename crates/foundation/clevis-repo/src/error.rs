use std::path::Path;
use thiserror::Error;

/// Errors returned by the public repository layer.
#[derive(Debug, Error)]
pub enum RepoError {
    #[error("repository is not initialized at {path}; run `clevis repo init` first")]
    NotInitialized { path: String },
    #[error("repository is already initialized at {path}")]
    AlreadyInitialized { path: String },
    #[error("repository format at {path} is unsupported: found format_version {found}, expected {expected}")]
    UnsupportedFormat {
        path: String,
        found: u32,
        expected: u32,
    },
    #[error("corrupt repository data at {path}: {detail}")]
    Corrupt { path: String, detail: String },
    #[error("io error at {path}: {message}")]
    Io { path: String, message: String },
    #[error("json error at {path}: {message}")]
    Json { path: String, message: String },
    #[error("manifest error at {path}: {message}")]
    Manifest { path: String, message: String },
    #[error("manifest at {path} is too large: {size} bytes (limit {limit} bytes)")]
    ManifestTooLarge { path: String, size: u64, limit: u64 },
    #[error("artifact at {path} is too large: {size} bytes (limit {limit} bytes)")]
    ArtifactTooLarge { path: String, size: u64, limit: u64 },
    #[error("artifact at {path} is empty")]
    ArtifactEmpty { path: String },
    #[error("{message}")]
    ArtifactMissing { message: String },
    #[error("{message}")]
    ArtifactAmbiguous { message: String },
    #[error("invalid artifact name {name:?}: {reason}")]
    ArtifactInvalidName { name: String, reason: String },
    #[error("invalid plugin id {plugin_id:?}: {reason}")]
    InvalidPluginId { plugin_id: String, reason: String },
    #[error("invalid plugin version {version:?}: {reason}")]
    InvalidVersion { version: String, reason: String },
    #[error("invalid platform {platform:?}: {reason}")]
    InvalidPlatform { platform: String, reason: String },
    #[error("invalid manifest directive in {path} line {line}: {message}")]
    InvalidDirective {
        path: String,
        line: usize,
        message: String,
    },
    #[error("bundle import is not supported in P1: {path}")]
    BundleImportUnsupported { path: String },
    #[error("plugin id {plugin_id:?} is reserved and cannot be imported externally")]
    ReservedPluginId { plugin_id: String },
    #[error("plugin {plugin_id:?} mount {mount:?} is protected and cannot be imported externally")]
    ProtectedMount { plugin_id: String, mount: String },
    #[error("trust policy rejected package: {message}")]
    TrustPolicy { message: String },
    #[error("layer policy rejected package: {message}")]
    LayerPolicy { message: String },
    #[error("invalid kernel requirement in {path} line {line}: {message}")]
    RequirementInvalid {
        path: String,
        line: usize,
        message: String,
    },
    #[error("plugin {plugin_id:?} requires kernel service {requirement}, but it is not present in the catalog")]
    RequirementUnresolved {
        plugin_id: String,
        requirement: String,
    },
    #[error("plugin {plugin_id:?} requires kernel service {service_id}, but it is unavailable: {reason}")]
    KernelServiceUnavailable {
        plugin_id: String,
        service_id: String,
        reason: String,
    },
    #[error("plugin {plugin_id:?} requires {requirement}, but service {service_id:?} only provides kernel API version {available}")]
    KernelServiceVersionMismatch {
        plugin_id: String,
        requirement: String,
        service_id: String,
        available: u32,
    },
    #[error("plugin {plugin_id:?} requires kernel service {service_id:?}, which is not selected in kernel_services")]
    KernelServiceNotSelected {
        plugin_id: String,
        service_id: String,
    },
    #[error("duplicate plugin id {plugin_id:?}: {first} and {second}")]
    DuplicatePluginId {
        plugin_id: String,
        first: String,
        second: String,
    },
    #[error("duplicate mount {mount:?}: plugins {first:?} and {second:?} conflict")]
    DuplicateMount {
        mount: String,
        first: String,
        second: String,
    },
    #[error("plugin {plugin_id:?} mount {mount:?} conflicts with installed plugin {existing_plugin_id:?}")]
    MountConflict {
        plugin_id: String,
        mount: String,
        existing_plugin_id: String,
    },
    #[error("version conflict for plugin {plugin_id:?} version {version:?}: {detail}")]
    VersionConflict {
        plugin_id: String,
        version: String,
        detail: String,
    },
    #[error("immutable package conflict at {path}: {detail}")]
    PackageConflict { path: String, detail: String },
    #[error("package directory is missing: {path}")]
    PackageMissing { path: String },
    #[error("package is corrupt at {path}: {detail}")]
    PackageCorrupt { path: String, detail: String },
    #[error("{kind} hash mismatch at {path}: expected {expected}, got {actual}")]
    HashMismatch {
        kind: &'static str,
        path: String,
        expected: String,
        actual: String,
    },
    #[error("{kind} length mismatch at {path}: expected {expected} bytes, got {actual} bytes")]
    LengthMismatch {
        kind: &'static str,
        path: String,
        expected: u64,
        actual: u64,
    },
    #[error("revision {revision} does not exist")]
    RevisionNotFound { revision: u64 },
    #[error("revision {revision} already exists at {path} and is immutable")]
    RevisionConflict { revision: u64, path: String },
    #[error("plugin {plugin_id:?} is not present in revision {revision}")]
    EntryNotFound { plugin_id: String, revision: u64 },
    #[error("invalid pin for plugin {plugin_id:?}: {message}")]
    PinInvalid { plugin_id: String, message: String },
    #[error(
        "pin mismatch for plugin {plugin_id:?} field {field}: expected {expected}, got {actual}"
    )]
    PinMismatch {
        plugin_id: String,
        field: &'static str,
        expected: String,
        actual: String,
    },
    #[error(
        "plugin {plugin_id:?} platform {platform:?} is not compatible with host platform {host:?}"
    )]
    PlatformMismatch {
        plugin_id: String,
        platform: String,
        host: String,
    },
    #[error("repo import-legacy requires an empty repository, but head revision is {revision} with entries")]
    RepoNotEmpty { revision: u64 },
    #[error("invalid gc request: {message}")]
    InvalidGcRequest { message: String },
    #[error("gc reference {label} revision {revision} does not exist")]
    ProtectedRevisionMissing { revision: u64, label: &'static str },
    #[error("repository write lock is busy: {path}")]
    WriteLockBusy { path: String },
    #[error("config error at {path}: {message}")]
    Config { path: String, message: String },
    #[error("invalid data_dir {path}: {message}")]
    InvalidDataDir { path: String, message: String },
    #[error("clevis repo internal fault injected: {point}")]
    InjectedFault { point: &'static str },
}

impl RepoError {
    pub fn io(path: impl AsRef<Path>, error: std::io::Error) -> Self {
        Self::Io {
            path: display_path(path.as_ref()),
            message: error.to_string(),
        }
    }

    pub fn json(path: impl AsRef<Path>, error: serde_json::Error) -> Self {
        Self::Json {
            path: display_path(path.as_ref()),
            message: error.to_string(),
        }
    }

    pub fn manifest(path: impl AsRef<Path>, error: clevis_manifest::ManifestError) -> Self {
        Self::Manifest {
            path: display_path(path.as_ref()),
            message: error.to_string(),
        }
    }

    pub fn corrupt(path: impl AsRef<Path>, detail: impl Into<String>) -> Self {
        Self::Corrupt {
            path: display_path(path.as_ref()),
            detail: detail.into(),
        }
    }

    pub fn config(path: impl AsRef<Path>, message: impl Into<String>) -> Self {
        Self::Config {
            path: display_path(path.as_ref()),
            message: message.into(),
        }
    }

    pub fn data_dir(path: impl AsRef<Path>, message: impl Into<String>) -> Self {
        Self::InvalidDataDir {
            path: display_path(path.as_ref()),
            message: message.into(),
        }
    }

    pub fn package_corrupt(path: impl AsRef<Path>, detail: impl Into<String>) -> Self {
        Self::PackageCorrupt {
            path: display_path(path.as_ref()),
            detail: detail.into(),
        }
    }

    pub fn trust(message: impl Into<String>) -> Self {
        Self::TrustPolicy {
            message: message.into(),
        }
    }

    pub fn layer(message: impl Into<String>) -> Self {
        Self::LayerPolicy {
            message: message.into(),
        }
    }
}

pub fn display_path(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}
