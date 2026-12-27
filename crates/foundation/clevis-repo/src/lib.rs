//! Clevis public plugin repository (P1 foundation layer).
//!
//! # On-disk layout
//!
//! Repository data lives ONLY under the user-selected data directory:
//!
//! ```text
//! <data_dir>/
//!   kernel/
//!     repo/
//!       .clevis-repo/{format.json, head.json, revisions/NNNNNN.json, write.lock}
//!       .clevis-packages/<plugin_id>/<version>-<artifact_hash12>/
//!         plugin.clevis
//!         <artifact>
//!         <artifact>.sig            (optional)
//!         meta.json
//! ```
//!
//! The config root (Unix: `$HOME/.clevis`; Windows: `%USERPROFILE%\.clevis`,
//! per v2.1) holds only the tiny `clevis.conf` bootstrap file that records an
//! absolute `data_dir <path>`. Relative config values fail closed with
//! `DATA_DIR_NOT_ABSOLUTE` (`%APPDATA%\Clevis` is not a default config root).
//! No packages, revisions, head/format snapshots, stores or plugin instance
//! data are ever written into the config root. Plugin/v-kernel business data
//! belongs in kernel-managed physical DB stores under `<data_dir>/stores/`
//! (later phases); it is never stored in JSON metadata or the config file.
//!
//! # Atomicity and history
//!
//! Every mutation takes a single exclusive `flock` writer lock. Publishing
//! writes immutable package files first, then a new linear revision file
//! (`revisions/NNNNNN.json`), then atomically switches `head.json` via
//! temporary file + fsync + rename. Failures never modify head. Revision 0 is
//! the empty genesis created by `init`; `import-legacy` on a fresh repository
//! writes revision 1; rollback always creates a new revision rather than
//! rewriting history.

mod compat;
mod config;
mod error;
mod gc;
mod lock;
mod manifest;
mod model;
pub mod profile;
mod repo;
mod resolve;
mod revision;
mod store;
mod util;

pub use config::{
    default_config_root, is_absolute_data_dir_path, is_windows_absolute_path,
    resolve_platform_config_root, set_data_dir, set_data_dir_file, validate_data_dir_location,
    ConfigPlatform, DataDirSource, RepoConfig, RepoConfigPaths, RepoConfigView, CONFIG_FILE_NAME,
    CONFIG_FORMAT_VERSION,
};
pub use error::RepoError;
pub use gc::{GcPlan, GcRefs, GcRefsDocument, GcRequest, LoadedPackage};
pub use lock::RepoLock;
pub use manifest::RepoManifest;
pub use model::{
    CatalogView, ChangedEntry, Entry, EntryDetail, EntrySource, Head, ImportLegacyOutcome, Layer,
    PackageMeta, PinsDocument, PluginPin, PublishOutcome, RepoFormat, RepoStatus, Requirement,
    Revision, RevisionDiff, RollbackOutcome, TrustClass, CAP_KERNEL_SERVICE, CAP_SYNC,
    DEFAULT_GC_GRACE_MS, DEFAULT_RETAIN_REVISIONS, FORMAT_VERSION, KERNEL_API_V11,
    PACKAGE_FORMAT_VERSION,
};
pub use repo::{PublishRequest, Repo};
pub use resolve::{ResolvedPackage, ResolvedSet};
pub use revision::RepoPaths;
pub use store::{verify_package, PreparedPackage, VerifiedPackage};
