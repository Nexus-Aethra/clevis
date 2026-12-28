#[rustfmt::skip]
#[path = "generated/rpc/mod.rs"]
mod rpc;
mod package;

use clevis_manifest::{Manifest, BUNDLE_MANIFEST_FILE, PLUGIN_MANIFEST_FILE};
use clevis_plugin_sdk::{export_plugin, HostContext, Plugin};
use clevis_rpc::{RpcError, RpcRequest};
use clevis_trust::{artifact_hash_hex, hex_encode, sha256_bytes};
use rpc::imports::common_storage::Client as StorageClient;
use rpc::provides::common_plugins_repo;
use rpc::types::{StorageDeleteRequest, StorageGetRequest, StorageListRequest, StoragePutRequest};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const STORAGE_PATH: &str = "/common/plugins-repo";
const ENTRY_PREFIX: &str = "repo/v1/entry/";
const SOURCE_PREFIX: &str = "repo/v1/source/";
const FORMAT_VERSION: u32 = 1;
const MAX_ENTRIES: usize = 400;
const MAX_SCAN_DEPTH: usize = 8;
const MAX_COPY_FILES: usize = 500;
const MAX_COPY_BYTES: u64 = 256 * 1024 * 1024;
const RESERVED_IDS: &[&str] = &["host", "cli", "cli-control", "nexusdb"];
const MANAGED_DIR: &str = ".clevis-packages";
const REPO_STATE_DIR: &str = ".clevis-repo";
const ENABLE_FILE: &str = "enabled.json";

pub struct PluginsRepoPlugin {
    host: HostContext,
    root: Option<PathBuf>,
    root_error: Option<String>,
}

impl Plugin for PluginsRepoPlugin {
    const INTERFACE_HASH: u64 = rpc::INTERFACE_HASH;
    const STATE_SCHEMA: u32 = rpc::STATE_SCHEMA;
    const CAPABILITIES: u64 = clevis_plugin_sdk::clevis_abi::CAP_SYNC;

    fn new(host: HostContext, _config: &[u8]) -> Result<Self, RpcError> {
        let (root, root_error) = match resolve_repo_root() {
            Ok(root) => (Some(root), None),
            Err(error) => (None, Some(error)),
        };
        Ok(Self {
            host,
            root,
            root_error,
        })
    }

    fn invoke(&mut self, request: RpcRequest) -> Result<Vec<u8>, RpcError> {
        let service = request.service.as_str();
        if service != common_plugins_repo::PATH {
            return Err(RpcError::new(
                "NOT_FOUND",
                format!("unknown service {service}"),
            ));
        }
        let input = parse_payload(&request.payload)?;
        match request.method.as_str() {
            common_plugins_repo::STATUS => self.status(),
            common_plugins_repo::LIST => self.list(),
            common_plugins_repo::SET_ENABLED => self.set_enabled(&input),
            common_plugins_repo::INSPECT => self.inspect(&input),
            common_plugins_repo::IMPORT_PATH => self.import_path(&input),
            common_plugins_repo::IMPORT_ARCHIVE => self.import_archive(&input),
            common_plugins_repo::EXPORT_PLUGIN => self.export_plugin(&input),
            common_plugins_repo::EXPORT_BUNDLE => self.export_bundle(&input),
            common_plugins_repo::SOURCES_LIST => self.sources_list(),
            common_plugins_repo::SOURCE_ADD => self.source_add(&input),
            common_plugins_repo::SOURCE_REMOVE => self.source_remove(&input),
            common_plugins_repo::REMOTE_LIST => self.remote_list(&input),
            common_plugins_repo::REMOTE_INSTALL => self.remote_install(&input),
            other => Err(RpcError::new(
                "NOT_FOUND",
                format!("unknown plugins-repo method {other}"),
            )),
        }
    }
}

fn parse_payload(payload: &[u8]) -> Result<Value, RpcError> {
    if payload.is_empty() {
        return Ok(json!({}));
    }
    serde_json::from_slice(payload)
        .map_err(|error| RpcError::new("BAD_REQUEST", format!("invalid JSON payload: {error}")))
}

fn encode(value: Value) -> Result<Vec<u8>, RpcError> {
    serde_json::to_vec(&value).map_err(|error| RpcError::new("ENCODE", error.to_string()))
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

fn current_platform() -> String {
    format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH)
}

/// Resolves the Clevis plugin storage directory. The host exports
/// `CLEVIS_HOST_PLUGIN_DIR` for in-process plugins (mirroring
/// `CLEVIS_HOST_CONTROL_SOCKET`); `CLEVIS_PLUGIN_DIR` and the loaded module path
/// are fallbacks.
fn resolve_repo_root() -> Result<PathBuf, String> {
    for key in ["CLEVIS_HOST_PLUGIN_DIR", "CLEVIS_PLUGIN_DIR"] {
        if let Ok(raw) = std::env::var(key) {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                let path = PathBuf::from(trimmed);
                if path.is_dir() {
                    return Ok(fs::canonicalize(&path).unwrap_or(path));
                }
            }
        }
    }
    if let Some(root) = locate_from_module() {
        return Ok(root);
    }
    Err(
        "cannot resolve the plugin repository root: set CLEVIS_HOST_PLUGIN_DIR or CLEVIS_PLUGIN_DIR"
            .into(),
    )
}

#[cfg(unix)]
fn locate_from_module() -> Option<PathBuf> {
    use std::ffi::{c_char, c_void};
    #[repr(C)]
    struct DlInfo {
        dli_fname: *const c_char,
        dli_fbase: *mut c_void,
        dli_sname: *const c_char,
        dli_saddr: *mut c_void,
    }
    extern "C" {
        fn dladdr(addr: *const c_void, info: *mut DlInfo) -> i32;
    }
    let anchor = locate_from_module as *const c_void;
    let mut info = DlInfo {
        dli_fname: std::ptr::null(),
        dli_fbase: std::ptr::null_mut(),
        dli_sname: std::ptr::null(),
        dli_saddr: std::ptr::null_mut(),
    };
    let status = unsafe { dladdr(anchor, &mut info) };
    if status == 0 || info.dli_fname.is_null() {
        return None;
    }
    let raw = unsafe { std::ffi::CStr::from_ptr(info.dli_fname) };
    let library = PathBuf::from(raw.to_string_lossy().into_owned());
    // <repo>/<category>/<plugin>/libx.so -> three levels up is the repo root.
    let plugin_dir = library.parent()?;
    let category = plugin_dir.parent()?;
    let repo = category.parent()?;
    if repo.join("sys").is_dir() || repo.join("common").is_dir() {
        Some(fs::canonicalize(repo).unwrap_or_else(|_| repo.to_path_buf()))
    } else {
        None
    }
}

#[cfg(not(unix))]
fn locate_from_module() -> Option<PathBuf> {
    None
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
struct EntryMeta {
    format_version: u32,
    plugin_id: String,
    version: String,
    source: String,
    origin: String,
    imported_at_ms: u64,
    desired_enabled: Option<bool>,
    note: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
struct SourceMeta {
    format_version: u32,
    name: String,
    location: String,
    added_at_ms: u64,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
struct RemoteIndex {
    format_version: u32,
    source_id: String,
    plugins: Vec<RemotePlugin>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
struct RemotePlugin {
    id: String,
    version: String,
    mount: String,
    backend: String,
    description: String,
    artifact: String,
    artifact_sha256: String,
    package_dir: String,
    platform: String,
    files: Vec<RemoteFile>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
struct RemoteFile {
    path: String,
    sha256: String,
}

#[derive(Serialize, Clone, Debug, Default, PartialEq)]
struct RepoEntry {
    plugin_id: String,
    version: String,
    mount: String,
    declared_mount: String,
    backend: String,
    artifact: String,
    artifact_sha256: String,
    category: String,
    rel_path: String,
    trust_class: String,
    discovered: bool,
    managed: bool,
    source: String,
    origin: String,
    desired_enabled: Option<bool>,
    description: String,
    interface_hash: String,
    error: String,
}

impl PluginsRepoPlugin {
    fn root(&self) -> Result<PathBuf, RpcError> {
        self.root.clone().ok_or_else(|| {
            RpcError::new(
                "REPO_ROOT",
                self.root_error
                    .clone()
                    .unwrap_or_else(|| "plugin repository root is unavailable".into()),
            )
        })
    }

    fn storage_get(&self, key: &str) -> Result<Option<Vec<u8>>, RpcError> {
        let response = StorageClient::new(&self.host).get(&StorageGetRequest {
            path: STORAGE_PATH.into(),
            key: key.into(),
        })?;
        Ok(if response.found {
            Some(response.payload)
        } else {
            None
        })
    }

    fn storage_put(&self, key: &str, payload: Vec<u8>) -> Result<(), RpcError> {
        let ok = StorageClient::new(&self.host).put(&StoragePutRequest {
            path: STORAGE_PATH.into(),
            key: key.into(),
            payload,
        })?;
        if ok {
            Ok(())
        } else {
            Err(RpcError::new("STORAGE", "storage rejected the write"))
        }
    }

    fn storage_list(&self, prefix: &str) -> Result<Vec<String>, RpcError> {
        let response = StorageClient::new(&self.host).list(&StorageListRequest {
            path: STORAGE_PATH.into(),
            prefix: prefix.into(),
        })?;
        Ok(response.keys)
    }

    fn entry_meta(&self, plugin_id: &str) -> Result<Option<EntryMeta>, RpcError> {
        let key = format!("{ENTRY_PREFIX}{}", hex_encode(plugin_id.as_bytes()));
        let Some(raw) = self.storage_get(&key)? else {
            return Ok(None);
        };
        let meta: EntryMeta = serde_json::from_slice(&raw).map_err(|error| {
            RpcError::new(
                "STATE_CORRUPT",
                format!("entry metadata for {plugin_id} is corrupt: {error}"),
            )
        })?;
        if meta.plugin_id != plugin_id {
            return Err(RpcError::new(
                "STATE_CORRUPT",
                format!("entry metadata key mismatch for {plugin_id}"),
            ));
        }
        Ok(Some(meta))
    }

    fn all_entry_meta(&self) -> Result<Vec<EntryMeta>, RpcError> {
        let mut out = Vec::new();
        for key in self.storage_list(ENTRY_PREFIX)? {
            if let Some(raw) = self.storage_get(&key)? {
                if let Ok(meta) = serde_json::from_slice::<EntryMeta>(&raw) {
                    if !meta.plugin_id.is_empty() {
                        out.push(meta);
                    }
                }
            }
        }
        Ok(out)
    }

    fn sources(&self) -> Result<Vec<SourceMeta>, RpcError> {
        let mut out = Vec::new();
        for key in self.storage_list(SOURCE_PREFIX)? {
            if let Some(raw) = self.storage_get(&key)? {
                if let Ok(meta) = serde_json::from_slice::<SourceMeta>(&raw) {
                    if !meta.name.is_empty() {
                        out.push(meta);
                    }
                }
            }
        }
        out.sort_by(|left, right| left.name.cmp(&right.name));
        Ok(out)
    }

    fn source_by_name(&self, name: &str) -> Result<SourceMeta, RpcError> {
        let key = format!("{SOURCE_PREFIX}{}", hex_encode(name.as_bytes()));
        let Some(raw) = self.storage_get(&key)? else {
            return Err(RpcError::new(
                "NOT_FOUND",
                format!("remote source {name} is not registered"),
            ));
        };
        serde_json::from_slice(&raw).map_err(|error| {
            RpcError::new(
                "STATE_CORRUPT",
                format!("source {name} is corrupt: {error}"),
            )
        })
    }

    fn inventory(&self) -> Result<Vec<RepoEntry>, RpcError> {
        let root = self.root()?;
        let mut entries = scan_repository(&root);
        let metas = self.all_entry_meta().unwrap_or_default();
        for entry in entries.iter_mut() {
            if let Some(meta) = metas.iter().find(|meta| meta.plugin_id == entry.plugin_id) {
                entry.source = if meta.source.is_empty() {
                    "repository".into()
                } else {
                    meta.source.clone()
                };
                entry.origin = meta.origin.clone();
                entry.desired_enabled = meta.desired_enabled;
            }
        }
        entries.sort_by(|left, right| {
            left.category
                .cmp(&right.category)
                .then_with(|| left.plugin_id.cmp(&right.plugin_id))
        });
        Ok(entries)
    }

    fn status(&self) -> Result<Vec<u8>, RpcError> {
        let root = self.root();
        let (repo_root, plugin_count, counts) = match &root {
            Ok(path) => {
                let entries = scan_repository(path);
                let system = entries
                    .iter()
                    .filter(|entry| entry.trust_class == "system")
                    .count();
                (
                    path.display().to_string(),
                    entries.len(),
                    json!({"system": system, "ordinary": entries.len() - system}),
                )
            }
            Err(_) => (String::new(), 0, json!({})),
        };
        encode(json!({
            "repo_root": repo_root,
            "repo_root_error": self.root_error,
            "plugin_count": plugin_count,
            "trust_counts": counts,
            "source_count": self.sources().map(|sources| sources.len()).unwrap_or(0),
            "platform": current_platform(),
            "format_version": FORMAT_VERSION,
            "storage_path": STORAGE_PATH,
            "host_env": std::env::var("CLEVIS_HOST_PLUGIN_DIR").is_ok(),
        }))
    }

    fn list(&self) -> Result<Vec<u8>, RpcError> {
        let root = self.root();
        let entries = match &root {
            Ok(_) => self.inventory()?,
            Err(_) => Vec::new(),
        };
        encode(json!({
            "repo_root": root.map(|path| path.display().to_string()).unwrap_or_default(),
            "repo_root_error": self.root_error,
            "platform": current_platform(),
            "format_version": FORMAT_VERSION,
            "plugins": entries,
            "generated_at_ms": now_ms(),
        }))
    }

    fn set_enabled(&self, input: &Value) -> Result<Vec<u8>, RpcError> {
        let plugin_id = required_str(input, "plugin_id")?;
        let enabled = input
            .get("enabled")
            .and_then(Value::as_bool)
            .ok_or_else(|| RpcError::new("BAD_REQUEST", "set_enabled requires enabled bool"))?;
        let root = self.root()?;
        let entries = scan_repository(&root);
        let Some(entry) = entries.iter().find(|entry| entry.plugin_id == plugin_id) else {
            return Err(RpcError::new(
                "NOT_FOUND",
                format!("plugin {plugin_id} is not present in the repository"),
            ));
        };
        let mut meta = self.entry_meta(plugin_id)?.unwrap_or_else(|| EntryMeta {
            format_version: FORMAT_VERSION,
            plugin_id: plugin_id.to_string(),
            version: entry.version.clone(),
            source: "repository".into(),
            origin: entry.rel_path.clone(),
            imported_at_ms: now_ms(),
            desired_enabled: None,
            note: String::new(),
        });
        if entry.trust_class == "system" {
            return Err(RpcError::new(
                "FORBIDDEN",
                format!(
                    "system plugin {plugin_id} cannot be enabled or disabled from the repository"
                ),
            ));
        }
        meta.format_version = FORMAT_VERSION;
        meta.version = entry.version.clone();
        meta.desired_enabled = Some(enabled);
        let key = format!("{ENTRY_PREFIX}{}", hex_encode(plugin_id.as_bytes()));
        let bytes = serde_json::to_vec(&meta)
            .map_err(|error| RpcError::new("ENCODE", error.to_string()))?;
        self.storage_put(&key, bytes)?;
        write_enable_override(&root, plugin_id, enabled)?;
        encode(json!({
            "plugin_id": plugin_id,
            "enabled": enabled,
            "recorded": true,
            "applied_by_host": true,
            "enable_list": enable_list_path(&root).display().to_string(),
            "note": "the repository enable list is read by the host on its next start"
        }))
    }

    fn inspect(&self, input: &Value) -> Result<Vec<u8>, RpcError> {
        let raw_path = required_str(input, "path")?;
        let requested = PathBuf::from(raw_path.trim());
        let path = if requested.is_absolute() {
            requested
        } else {
            self.root()?.join(requested)
        };
        if !path.exists() {
            return Err(RpcError::new(
                "NOT_FOUND",
                format!("path not found: {}", path.display()),
            ));
        }
        let root = self.root()?;
        let inventory = self.inventory().unwrap_or_default();
        let (dir, kind) = if path.is_dir() {
            if path.join(BUNDLE_MANIFEST_FILE).is_file() {
                (path, "bundle")
            } else if path.join(PLUGIN_MANIFEST_FILE).is_file() {
                (path, "plugin")
            } else {
                return Err(RpcError::new(
                    "BAD_REQUEST",
                    format!(
                        "{} contains neither {PLUGIN_MANIFEST_FILE} nor {BUNDLE_MANIFEST_FILE}",
                        path.display()
                    ),
                ));
            }
        } else {
            let name = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            if name == PLUGIN_MANIFEST_FILE || name == BUNDLE_MANIFEST_FILE {
                let parent = path.parent().unwrap_or(Path::new(".")).to_path_buf();
                let kind = if name == BUNDLE_MANIFEST_FILE {
                    "bundle"
                } else {
                    "plugin"
                };
                (parent, kind)
            } else {
                return Err(RpcError::new(
                    "BAD_REQUEST",
                    "pass a plugin directory or a plugin.clevis / bundle.clevis file",
                ));
            }
        };

        if kind == "bundle" {
            let resolved = clevis_manifest::resolve_bundle(&dir.join(BUNDLE_MANIFEST_FILE))
                .map_err(|error| RpcError::new("BAD_REQUEST", error.to_string()))?;
            let mut conflicts: Vec<Value> = Vec::new();
            let mut seen_ids = std::collections::HashSet::new();
            let mut seen_mounts = std::collections::HashSet::new();
            let mut plugins: Vec<Value> = Vec::new();
            for item in &resolved.plugins {
                let plugin_id = item.manifest.plugin.id.clone();
                let mount = item.manifest.plugin.mount.clone().unwrap_or_default();
                let library = find_single_library(&item.dir).ok();
                let artifact_sha256 = library
                    .as_ref()
                    .and_then(|library| artifact_hash_hex(library).ok())
                    .unwrap_or_default();
                if !seen_ids.insert(plugin_id.clone()) {
                    conflicts.push(json!({
                        "kind": "duplicate_plugin_id",
                        "plugin_id": plugin_id,
                        "message": format!("bundle lists plugin {plugin_id} more than once")
                    }));
                }
                if !mount.is_empty() && !seen_mounts.insert(mount.clone()) {
                    conflicts.push(json!({
                        "kind": "mount_conflict",
                        "plugin_id": plugin_id,
                        "message": format!("bundle mount {mount} is declared more than once")
                    }));
                }
                if RESERVED_IDS.contains(&plugin_id.as_str()) {
                    conflicts.push(json!({
                        "kind": "reserved_id",
                        "plugin_id": plugin_id,
                        "message": "reserved internal identity cannot be imported"
                    }));
                }
                if is_system_mount(&mount) {
                    conflicts.push(json!({
                        "kind": "system_plugin",
                        "plugin_id": plugin_id,
                        "message": "plugins with /system or /common mounts need explicit admission and cannot be imported"
                    }));
                }
                if library.is_none() {
                    conflicts.push(json!({
                        "kind": "missing_artifact",
                        "plugin_id": plugin_id,
                        "message": "no single native library found in the plugin directory"
                    }));
                }
                if let Some(existing) = inventory.iter().find(|entry| entry.plugin_id == plugin_id)
                {
                    let conflict_kind = if existing.version == item.manifest.plugin.version {
                        "duplicate_same_version"
                    } else {
                        "upgrade_available"
                    };
                    conflicts.push(json!({
                        "kind": conflict_kind,
                        "plugin_id": plugin_id,
                        "message": format!(
                            "repository already has {} {} at {} (incoming {})",
                            existing.plugin_id, existing.version, existing.rel_path, item.manifest.plugin.version
                        )
                    }));
                }
                if !mount.is_empty() {
                    if let Some(owner) = inventory.iter().find(|entry| {
                        entry.plugin_id != plugin_id
                            && !entry.mount.is_empty()
                            && entry.mount == mount
                    }) {
                        conflicts.push(json!({
                            "kind": "mount_conflict",
                            "plugin_id": owner.plugin_id,
                            "message": format!("mount {mount} is already owned by {}", owner.plugin_id)
                        }));
                    }
                }
                plugins.push(json!({
                    "plugin_id": plugin_id,
                    "version": item.manifest.plugin.version,
                    "mount": mount,
                    "backend": item.manifest.plugin.backend,
                    "artifact": library
                        .as_ref()
                        .and_then(|library| library.file_name().map(|name| name.to_string_lossy().into_owned()))
                        .unwrap_or_else(|| item.manifest.plugin.artifact.clone().unwrap_or_default()),
                    "artifact_sha256": artifact_sha256,
                    "interface_hash": format!("{:016x}", item.manifest.interface_hash()),
                    "rel_path": item.path,
                    "label": item.manifest.plugin.description,
                }));
            }
            let importable = conflicts.iter().all(|conflict| {
                matches!(
                    conflict.get("kind").and_then(Value::as_str),
                    Some("upgrade_available") | Some("duplicate_same_version")
                )
            });
            return encode(json!({
                "path": dir.display().to_string(),
                "found": true,
                "kind": "bundle",
                "importable": importable,
                "bundle": resolved.manifest.bundle.id,
                "bundle_version": resolved.manifest.bundle.version,
                "plugins": plugins,
                "conflicts": conflicts,
            }));
        }
        let manifest_path = dir.join(PLUGIN_MANIFEST_FILE);
        let manifest = Manifest::load(&manifest_path).map_err(|error| {
            RpcError::new(
                "BAD_REQUEST",
                format!("load {}: {error}", manifest_path.display()),
            )
        })?;
        let plugin_id = manifest.plugin.id.clone();
        let mount = manifest.plugin.mount.clone().unwrap_or_default();
        let library = find_single_library(&dir).ok();
        let artifact_sha256 = library
            .as_ref()
            .and_then(|library| artifact_hash_hex(library).ok())
            .unwrap_or_default();
        let mut conflicts: Vec<Value> = Vec::new();
        if RESERVED_IDS.contains(&plugin_id.as_str()) {
            conflicts.push(json!({
                "kind": "reserved_id",
                "plugin_id": plugin_id,
                "message": "reserved internal identity cannot be imported"
            }));
        }
        if is_system_mount(&mount) {
            conflicts.push(json!({
                "kind": "system_plugin",
                "plugin_id": plugin_id,
                "message": "plugins with /system or /common mounts need explicit admission and cannot be imported"
            }));
        }
        if library.is_none() {
            conflicts.push(json!({
                "kind": "missing_artifact",
                "plugin_id": plugin_id,
                "message": "no single native library found in the plugin directory"
            }));
        }
        if let Some(existing) = inventory.iter().find(|entry| entry.plugin_id == plugin_id) {
            let kind = if existing.version == manifest.plugin.version {
                "duplicate_same_version"
            } else {
                "upgrade_available"
            };
            conflicts.push(json!({
                "kind": kind,
                "plugin_id": plugin_id,
                "message": format!(
                    "repository already has {} {} at {} (incoming {})",
                    existing.plugin_id, existing.version, existing.rel_path, manifest.plugin.version
                )
            }));
        }
        if !mount.is_empty() {
            if let Some(owner) = inventory.iter().find(|entry| {
                entry.plugin_id != plugin_id && !entry.mount.is_empty() && entry.mount == mount
            }) {
                conflicts.push(json!({
                    "kind": "mount_conflict",
                    "plugin_id": owner.plugin_id,
                    "message": format!("mount {mount} is already owned by {}", owner.plugin_id)
                }));
            }
        }
        let importable = conflicts.iter().all(|conflict| {
            matches!(
                conflict.get("kind").and_then(Value::as_str),
                Some("upgrade_available") | Some("duplicate_same_version")
            )
        });
        encode(json!({
            "path": dir.display().to_string(),
            "found": true,
            "kind": "plugin",
            "importable": importable,
            "in_repository": is_within(&root, &dir),
            "plugins": [{
                "plugin_id": plugin_id,
                "version": manifest.plugin.version,
                "mount": mount,
                "backend": manifest.plugin.backend,
                "artifact": library
                    .as_ref()
                    .and_then(|library| library.file_name().map(|name| name.to_string_lossy().into_owned()))
                    .unwrap_or_else(|| manifest.plugin.artifact.clone().unwrap_or_default()),
                "artifact_sha256": artifact_sha256,
                "interface_hash": format!("{:016x}", manifest.interface_hash()),
                "rel_path": relative_path(&root, &dir),
                "label": manifest.plugin.description,
            }],
            "conflicts": conflicts,
        }))
    }

    fn import_path(&self, input: &Value) -> Result<Vec<u8>, RpcError> {
        let replace = import_replace_policy(input)?;
        let raw_path = required_str(input, "path")?;
        let source = PathBuf::from(raw_path.trim());
        if source.is_file() {
            return self.import_archive_path(&source, replace);
        }
        if !source.is_dir() {
            return Err(RpcError::new(
                "BAD_REQUEST",
                format!(
                    "import requires a plugin directory or package archive: {}",
                    source.display()
                ),
            ));
        }
        self.import_directory_source(&source, replace, None, None)
    }

    fn import_archive(&self, input: &Value) -> Result<Vec<u8>, RpcError> {
        let replace = import_replace_policy(input)?;
        let raw_path = required_str(input, "path")?;
        let source = PathBuf::from(raw_path.trim());
        self.import_archive_path(&source, replace)
    }

    fn import_archive_path(&self, source: &Path, replace: bool) -> Result<Vec<u8>, RpcError> {
        if !source.is_file() {
            return Err(RpcError::new(
                "BAD_REQUEST",
                format!(
                    "import_archive requires a package archive file: {}",
                    source.display()
                ),
            ));
        }
        let archive = fs::canonicalize(source).unwrap_or_else(|_| source.to_path_buf());
        let extracted = package::extract_and_verify_archive(&archive)?;
        self.import_directory_source(
            extracted.path(),
            replace,
            Some(&archive),
            Some(extracted.kind_name()),
        )
    }

    fn import_directory_source(
        &self,
        source: &Path,
        replace: bool,
        archive: Option<&Path>,
        verified_kind: Option<&str>,
    ) -> Result<Vec<u8>, RpcError> {
        let root = self.root()?;
        let inventory = self.inventory().unwrap_or_default();
        let origin = archive
            .map(|path| path.display().to_string())
            .unwrap_or_else(|| {
                fs::canonicalize(source)
                    .map(|path| path.display().to_string())
                    .unwrap_or_else(|_| source.display().to_string())
            });
        let mut metadata =
            |plugins: &[package::ImportedPlugin]| self.persist_import_metadata(plugins, &origin);
        let report = match verified_kind {
            Some(kind) => package::import_verified_archive(
                source,
                kind,
                &root,
                replace,
                &inventory,
                &mut metadata,
            )?,
            None => package::import_directory(source, &root, replace, &inventory, &mut metadata)?,
        };
        encode(import_report_json(&report, archive))
    }

    fn persist_import_metadata(
        &self,
        plugins: &[package::ImportedPlugin],
        origin: &str,
    ) -> Result<(), RpcError> {
        let mut applied: Vec<(String, Option<Vec<u8>>)> = Vec::new();
        let apply = (|| -> Result<(), RpcError> {
            for plugin in plugins {
                if plugin.unchanged {
                    continue;
                }
                let key = format!("{ENTRY_PREFIX}{}", hex_encode(plugin.plugin_id.as_bytes()));
                let previous = self.storage_get(&key)?;
                let meta = EntryMeta {
                    format_version: FORMAT_VERSION,
                    plugin_id: plugin.plugin_id.clone(),
                    version: plugin.version.clone(),
                    source: "external".into(),
                    origin: origin.to_string(),
                    imported_at_ms: now_ms(),
                    desired_enabled: Some(true),
                    note: if plugin.replaced {
                        "replaced".into()
                    } else {
                        String::new()
                    },
                };
                let bytes = serde_json::to_vec(&meta)
                    .map_err(|error| RpcError::new("ENCODE", error.to_string()))?;
                self.storage_put(&key, bytes)?;
                applied.push((key, previous));
            }
            Ok(())
        })();
        if let Err(error) = apply {
            let mut rollback_errors = Vec::new();
            for (key, previous) in applied.into_iter().rev() {
                let outcome = match previous {
                    Some(raw) => self.storage_put(&key, raw),
                    None => StorageClient::new(&self.host)
                        .delete(&StorageDeleteRequest {
                            path: STORAGE_PATH.into(),
                            key,
                        })
                        .map(|_| ()),
                };
                if let Err(rollback_error) = outcome {
                    rollback_errors.push(rollback_error.to_string());
                }
            }
            if !rollback_errors.is_empty() {
                return Err(RpcError::new(
                    "METADATA_ROLLBACK_FAILED",
                    format!(
                        "import metadata write failed: {error}; metadata rollback failed: {}",
                        rollback_errors.join("; ")
                    ),
                ));
            }
            return Err(error);
        }
        Ok(())
    }

    fn export_plugin(&self, input: &Value) -> Result<Vec<u8>, RpcError> {
        let plugin_id = required_str(input, "plugin_id")?;
        let out_raw = required_str(input, "out")?;
        let overwrite = input
            .get("overwrite")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let root = self.root()?;
        let inventory = self.inventory()?;
        let Some(entry) = inventory.iter().find(|entry| entry.plugin_id == plugin_id) else {
            return Err(RpcError::new(
                "NOT_FOUND",
                format!("plugin {plugin_id} is not present in the repository"),
            ));
        };
        let source = resolve_repository_entry(&root, entry)?;
        let out = resolve_output_path(&root, out_raw);
        encode(package::export_plugin_archive(&source, &out, overwrite)?)
    }

    fn export_bundle(&self, input: &Value) -> Result<Vec<u8>, RpcError> {
        let raw_ids = input
            .get("plugin_ids")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                RpcError::new(
                    "BAD_REQUEST",
                    "export_bundle requires plugin_ids array of strings",
                )
            })?;
        let mut plugin_ids = Vec::new();
        for value in raw_ids {
            let Some(id) = value.as_str().map(str::trim).filter(|id| !id.is_empty()) else {
                return Err(RpcError::new(
                    "BAD_REQUEST",
                    "export_bundle plugin_ids must contain non-empty strings",
                ));
            };
            plugin_ids.push(id.to_string());
        }
        if plugin_ids.is_empty() {
            return Err(RpcError::new(
                "BAD_REQUEST",
                "export_bundle requires at least one plugin_id",
            ));
        }
        let out_raw = required_str(input, "out")?;
        let bundle_id = input
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or("clevis-bundle");
        let bundle_version = input
            .get("version")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or("1.0.0");
        let description = input
            .get("description")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or("Clevis plugin bundle");
        let overwrite = input
            .get("overwrite")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let root = self.root()?;
        let inventory = self.inventory()?;
        let mut sources = Vec::new();
        for plugin_id in &plugin_ids {
            let Some(entry) = inventory.iter().find(|entry| entry.plugin_id == *plugin_id) else {
                return Err(RpcError::new(
                    "NOT_FOUND",
                    format!("plugin {plugin_id} is not present in the repository"),
                ));
            };
            let source = resolve_repository_entry(&root, entry)?;
            sources.push((plugin_id.clone(), source));
        }
        let out = resolve_output_path(&root, out_raw);
        encode(package::export_bundle_archive(
            &sources,
            &out,
            bundle_id,
            bundle_version,
            description,
            overwrite,
        )?)
    }

    fn sources_list(&self) -> Result<Vec<u8>, RpcError> {
        let sources = self.sources()?;
        encode(json!({"sources": sources}))
    }

    fn source_add(&self, input: &Value) -> Result<Vec<u8>, RpcError> {
        let name = required_str(input, "name")?.to_string();
        let location = required_str(input, "location")?.to_string();
        if !is_safe_component(&name) {
            return Err(RpcError::new(
                "BAD_REQUEST",
                "source name must match [A-Za-z0-9._-] and not start with '.'",
            ));
        }
        let index_path = resolve_index_path(&location)?;
        if !index_path.is_file() {
            return Err(RpcError::new(
                "NOT_FOUND",
                format!("remote index not found: {}", index_path.display()),
            ));
        }
        let index = load_index(&index_path)?;
        if index.plugins.is_empty() {
            return Err(RpcError::new(
                "BAD_REQUEST",
                format!("remote index {} lists no plugins", index_path.display()),
            ));
        }
        let meta = SourceMeta {
            format_version: FORMAT_VERSION,
            name: name.clone(),
            location: index_path.display().to_string(),
            added_at_ms: now_ms(),
        };
        let key = format!("{SOURCE_PREFIX}{}", hex_encode(name.as_bytes()));
        let bytes = serde_json::to_vec(&meta)
            .map_err(|error| RpcError::new("ENCODE", error.to_string()))?;
        self.storage_put(&key, bytes)?;
        encode(json!({
            "source": name,
            "location": meta.location,
            "plugin_count": index.plugins.len()
        }))
    }

    fn source_remove(&self, input: &Value) -> Result<Vec<u8>, RpcError> {
        let name = required_str(input, "name")?.to_string();
        let key = format!("{SOURCE_PREFIX}{}", hex_encode(name.as_bytes()));
        let removed = StorageClient::new(&self.host).delete(&StorageDeleteRequest {
            path: STORAGE_PATH.into(),
            key,
        })?;
        if !removed {
            return Err(RpcError::new(
                "NOT_FOUND",
                format!("remote source {name} is not registered"),
            ));
        }
        encode(json!({"source": name, "removed": true}))
    }

    fn remote_list(&self, input: &Value) -> Result<Vec<u8>, RpcError> {
        let name = required_str(input, "name")?.to_string();
        let source = self.source_by_name(&name)?;
        let index_path = PathBuf::from(&source.location);
        let index = load_index(&index_path)?;
        let base = index_path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        let inventory = self.inventory().unwrap_or_default();
        let platform = current_platform();
        let entries: Vec<Value> = index
            .plugins
            .iter()
            .map(|plugin| {
                let compatible = plugin.platform.is_empty()
                    || plugin.platform == "any"
                    || plugin.platform == platform;
                let installed = inventory
                    .iter()
                    .any(|entry| entry.plugin_id == plugin.id && entry.version == plugin.version);
                json!({
                    "plugin_id": plugin.id,
                    "version": plugin.version,
                    "mount": plugin.mount,
                    "backend": plugin.backend,
                    "description": plugin.description,
                    "artifact": plugin.artifact,
                    "artifact_sha256": plugin.artifact_sha256,
                    "package_dir": plugin.package_dir,
                    "platform": plugin.platform,
                    "compatible": compatible,
                    "installed": installed,
                    "package_path": base.join(&plugin.package_dir).display().to_string(),
                })
            })
            .collect();
        encode(json!({
            "source": name,
            "location": source.location,
            "platform": platform,
            "format_version": index.format_version,
            "entries": entries
        }))
    }

    fn remote_install(&self, input: &Value) -> Result<Vec<u8>, RpcError> {
        let name = required_str(input, "name")?.to_string();
        let plugin_id = required_str(input, "plugin_id")?.to_string();
        let version_filter = input
            .get("version")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let overwrite = input
            .get("overwrite")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let source = self.source_by_name(&name)?;
        let index_path = PathBuf::from(&source.location);
        let index = load_index(&index_path)?;
        let base = index_path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        let plugin = index
            .plugins
            .iter()
            .find(|plugin| {
                plugin.id == plugin_id
                    && (version_filter.is_empty() || plugin.version == version_filter)
            })
            .cloned()
            .ok_or_else(|| {
                RpcError::new(
                    "NOT_FOUND",
                    format!("source {name} has no entry for {plugin_id} {version_filter}"),
                )
            })?;
        let platform = current_platform();
        if !(plugin.platform.is_empty() || plugin.platform == "any" || plugin.platform == platform)
        {
            return Err(RpcError::new(
                "INCOMPATIBLE",
                format!(
                    "{} is published for {} but this host is {}",
                    plugin.id, plugin.platform, platform
                ),
            ));
        }
        if plugin.artifact_sha256.trim().is_empty() {
            return Err(RpcError::new(
                "BAD_REQUEST",
                "remote entry has no artifact_sha256; refusing an unverifiable download",
            ));
        }
        if is_system_mount(&plugin.mount) {
            return Err(RpcError::new(
                "FORBIDDEN",
                format!(
                    "remote plugin {} targets {}; system plugins cannot be installed from a remote source",
                    plugin.id, plugin.mount
                ),
            ));
        }
        if !is_safe_component(&plugin_id) {
            return Err(RpcError::new("BAD_REQUEST", "unsafe plugin id"));
        }
        let package_root = base.join(&plugin.package_dir);
        if !is_within(&base, &package_root) || !package_root.is_dir() {
            return Err(RpcError::new(
                "BAD_REQUEST",
                format!(
                    "package directory is missing or outside the source root: {}",
                    package_root.display()
                ),
            ));
        }
        let artifact_path = package_root.join(&plugin.artifact);
        if !artifact_path.is_file() {
            return Err(RpcError::new(
                "NOT_FOUND",
                format!("artifact not found: {}", artifact_path.display()),
            ));
        }
        let actual = artifact_hash_hex(&artifact_path)
            .map_err(|error| RpcError::new("IO", format!("hash artifact: {error}")))?;
        if !actual.eq_ignore_ascii_case(plugin.artifact_sha256.trim()) {
            return Err(RpcError::new(
                "HASH_MISMATCH",
                format!(
                    "artifact hash {actual} does not match the published {}",
                    plugin.artifact_sha256.trim()
                ),
            ));
        }
        for file in &plugin.files {
            let path = package_root.join(&file.path);
            if !is_within(&package_root, &path) || !path.is_file() {
                return Err(RpcError::new(
                    "BAD_REQUEST",
                    format!("package file missing: {}", file.path),
                ));
            }
            let bytes = fs::read(&path).map_err(|error| {
                RpcError::new("IO", format!("read {}: {error}", path.display()))
            })?;
            let digest = hex_encode(&sha256_bytes(&bytes));
            if !digest.eq_ignore_ascii_case(file.sha256.trim()) {
                return Err(RpcError::new(
                    "HASH_MISMATCH",
                    format!(
                        "{} hash {digest} does not match the published {}",
                        file.path, file.sha256
                    ),
                ));
            }
        }

        let root = self.root()?;
        let inventory = self.inventory().unwrap_or_default();
        if let Some(existing) = inventory.iter().find(|entry| entry.plugin_id == plugin_id) {
            if !overwrite {
                return Err(RpcError::new(
                    "CONFLICT",
                    format!(
                        "plugin {plugin_id} {} is already installed at {}; pass overwrite=true to update",
                        existing.version, existing.rel_path
                    ),
                ));
            }
        }
        let dest = root.join("remote").join(&plugin_id);
        if dest.exists() {
            if !overwrite {
                return Err(RpcError::new(
                    "CONFLICT",
                    format!("destination {} already exists", dest.display()),
                ));
            }
            fs::remove_dir_all(&dest).map_err(|error| {
                RpcError::new("IO", format!("remove {}: {error}", dest.display()))
            })?;
        }
        fs::create_dir_all(&dest)
            .map_err(|error| RpcError::new("IO", format!("create {}: {error}", dest.display())))?;
        if let Err(error) = copy_dir(&package_root, &dest) {
            let _ = fs::remove_dir_all(&dest);
            return Err(RpcError::new("IO", error));
        }
        let copied_hash = artifact_hash_hex(&dest.join(&plugin.artifact)).map_err(|error| {
            let _ = fs::remove_dir_all(&dest);
            RpcError::new("IO", format!("hash downloaded artifact: {error}"))
        })?;
        if !copied_hash.eq_ignore_ascii_case(plugin.artifact_sha256.trim()) {
            let _ = fs::remove_dir_all(&dest);
            return Err(RpcError::new(
                "HASH_MISMATCH",
                format!("downloaded artifact hash {copied_hash} differs from the published hash"),
            ));
        }
        let manifest = Manifest::load(dest.join(PLUGIN_MANIFEST_FILE)).map_err(|error| {
            let _ = fs::remove_dir_all(&dest);
            RpcError::new(
                "BAD_REQUEST",
                format!("downloaded manifest is invalid: {error}"),
            )
        })?;
        if manifest.plugin.id != plugin_id {
            let _ = fs::remove_dir_all(&dest);
            return Err(RpcError::new(
                "BAD_REQUEST",
                format!(
                    "downloaded manifest id {} does not match {plugin_id}",
                    manifest.plugin.id
                ),
            ));
        }
        if manifest.plugin.version != plugin.version {
            let _ = fs::remove_dir_all(&dest);
            return Err(RpcError::new(
                "BAD_REQUEST",
                format!(
                    "downloaded manifest version {} does not match the index version {}",
                    manifest.plugin.version, plugin.version
                ),
            ));
        }

        let meta = EntryMeta {
            format_version: FORMAT_VERSION,
            plugin_id: plugin_id.clone(),
            version: plugin.version.clone(),
            source: "remote".into(),
            origin: format!("{}:{}", name, source.location),
            imported_at_ms: now_ms(),
            desired_enabled: Some(true),
            note: String::new(),
        };
        let key = format!("{ENTRY_PREFIX}{}", hex_encode(plugin_id.as_bytes()));
        let bytes = serde_json::to_vec(&meta)
            .map_err(|error| RpcError::new("ENCODE", error.to_string()))?;
        self.storage_put(&key, bytes)?;
        encode(json!({
            "plugin_id": plugin_id,
            "version": plugin.version,
            "dest_rel": relative_path(&root, &dest),
            "artifact_sha256": copied_hash,
            "source": "remote",
            "source_name": name,
            "verified": true,
            "loaded_on_next_start": true
        }))
    }
}

fn import_replace_policy(input: &Value) -> Result<bool, RpcError> {
    if let Some(policy) = input.get("policy") {
        let Some(policy) = policy.as_str() else {
            return Err(RpcError::new(
                "BAD_REQUEST",
                "import policy must be a string: reject or replace",
            ));
        };
        return match policy.trim().to_ascii_lowercase().as_str() {
            "reject" | "none" | "fail" => Ok(false),
            "replace" | "overwrite" => Ok(true),
            other => Err(RpcError::new(
                "BAD_REQUEST",
                format!("unsupported import policy {other:?}; expected reject or replace"),
            )),
        };
    }
    Ok(input
        .get("overwrite")
        .and_then(Value::as_bool)
        .unwrap_or(false))
}

fn resolve_repository_entry(root: &Path, entry: &RepoEntry) -> Result<PathBuf, RpcError> {
    if !entry.error.is_empty() {
        return Err(RpcError::new(
            "BAD_REQUEST",
            format!(
                "plugin {} is invalid in repository: {}",
                entry.plugin_id, entry.error
            ),
        ));
    }
    if entry.rel_path.is_empty() {
        return Err(RpcError::new(
            "STATE_CORRUPT",
            format!("plugin {} has an empty repository path", entry.plugin_id),
        ));
    }
    let source = root.join(&entry.rel_path);
    if !is_within(root, &source) || !source.is_dir() {
        return Err(RpcError::new(
            "STATE_CORRUPT",
            format!(
                "plugin {} path is missing or escapes repository root: {}",
                entry.plugin_id, entry.rel_path
            ),
        ));
    }
    Ok(source)
}

fn resolve_output_path(root: &Path, raw: &str) -> PathBuf {
    let path = PathBuf::from(raw.trim());
    if path.is_absolute() {
        path
    } else {
        root.join(path)
    }
}

fn import_report_json(report: &package::ImportReport, archive: Option<&Path>) -> Value {
    let plugins: Vec<Value> = report
        .plugins
        .iter()
        .map(|plugin| {
            json!({
                "plugin_id": plugin.plugin_id,
                "version": plugin.version,
                "mount": plugin.mount,
                "dest_rel": plugin.dest_rel,
                "dest": plugin.dest,
                "artifact_sha256": plugin.artifact_sha256,
                "trust_class": plugin.trust_class,
                "source": "external",
                "overwritten": plugin.overwritten,
                "replaced": plugin.replaced,
                "unchanged": plugin.unchanged,
                "loaded_on_next_start": !plugin.unchanged,
            })
        })
        .collect();
    let mut value = if report.kind == "plugin" && plugins.len() == 1 {
        let mut single = plugins[0].clone();
        if let Some(object) = single.as_object_mut() {
            object.insert("ok".into(), json!(true));
            object.insert("kind".into(), json!("plugin"));
        }
        single
    } else {
        json!({
            "ok": true,
            "kind": report.kind,
            "bundle_id": report.bundle_id,
            "bundle_version": report.bundle_version,
            "plugins": plugins,
            "imported_count": report.plugins.iter().filter(|plugin| !plugin.unchanged).count(),
            "unchanged_count": report.plugins.iter().filter(|plugin| plugin.unchanged).count(),
        })
    };
    if let Some(archive) = archive {
        if let Some(object) = value.as_object_mut() {
            object.insert("archive".into(), json!(archive.display().to_string()));
        }
    }
    value
}

fn required_str<'a>(input: &'a Value, key: &str) -> Result<&'a str, RpcError> {
    input
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| {
            RpcError::new(
                "BAD_REQUEST",
                format!("missing required string field {key}"),
            )
        })
}

fn is_safe_component(value: &str) -> bool {
    !value.is_empty()
        && !value.starts_with('.')
        && value
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-'))
}

fn is_system_mount(mount: &str) -> bool {
    let normalized = clevis_manifest::normalize_path(mount).unwrap_or_else(|| mount.to_string());
    normalized == "/system"
        || normalized.starts_with("/system/")
        || normalized == "/common"
        || normalized.starts_with("/common/")
}

/// Repository enable list: `<root>/.clevis-repo/enabled.json`, the same file the
/// host reads on startup. Only plugin ids and a boolean are stored.
fn enable_list_path(root: &Path) -> PathBuf {
    root.join(REPO_STATE_DIR).join(ENABLE_FILE)
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct RepoEnableList {
    format_version: u32,
    entries: std::collections::BTreeMap<String, bool>,
}

/// Writes one enable override with an atomic temp-file + rename, keeping the
/// same schema the host reads (`{format_version, entries}`).
fn write_enable_override(root: &Path, plugin_id: &str, enabled: bool) -> Result<(), RpcError> {
    let path = enable_list_path(root);
    let dir = path
        .parent()
        .ok_or_else(|| RpcError::new("IO", "invalid enable list path"))?;
    fs::create_dir_all(dir)
        .map_err(|error| RpcError::new("IO", format!("create {}: {error}", dir.display())))?;
    let mut list = fs::read(&path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<RepoEnableList>(&bytes).ok())
        .filter(|list| list.format_version == FORMAT_VERSION)
        .unwrap_or_else(|| RepoEnableList {
            format_version: FORMAT_VERSION,
            entries: Default::default(),
        });
    list.entries.insert(plugin_id.to_string(), enabled);
    let bytes = serde_json::to_vec_pretty(&list)
        .map_err(|error| RpcError::new("ENCODE", error.to_string()))?;
    let temp = dir.join(format!(".enabled-{}.tmp", std::process::id()));
    fs::write(&temp, &bytes)
        .map_err(|error| RpcError::new("IO", format!("write {}: {error}", temp.display())))?;
    fs::rename(&temp, &path).map_err(|error| {
        let _ = fs::remove_file(&temp);
        RpcError::new("IO", format!("rename {}: {error}", path.display()))
    })
}

fn is_within(base: &Path, candidate: &Path) -> bool {
    let base = fs::canonicalize(base).unwrap_or_else(|_| base.to_path_buf());
    let candidate = fs::canonicalize(candidate).unwrap_or_else(|_| candidate.to_path_buf());
    candidate.starts_with(&base)
}

fn relative_path(base: &Path, path: &Path) -> String {
    path.strip_prefix(base)
        .map(|relative| {
            relative
                .components()
                .filter(|component| !matches!(component, std::path::Component::CurDir))
                .map(|component| component.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/")
        })
        .unwrap_or_else(|_| path.display().to_string())
}

fn find_single_library(dir: &Path) -> Result<PathBuf, String> {
    let mut libraries = Vec::new();
    let entries = fs::read_dir(dir).map_err(|error| format!("read {}: {error}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|error| format!("read entry in {}: {error}", dir.display()))?;
        let path = entry.path();
        let matches = path.is_file()
            && path
                .extension()
                .and_then(|ext| ext.to_str())
                .map(|ext| matches!(ext, "so" | "dylib" | "dll"))
                .unwrap_or(false);
        if matches {
            libraries.push(path);
        }
    }
    libraries.sort();
    if libraries.len() == 1 {
        return Ok(libraries.remove(0));
    }
    Err(format!(
        "expected exactly one native library in {}, found {}",
        dir.display(),
        libraries.len()
    ))
}

fn scan_repository(root: &Path) -> Vec<RepoEntry> {
    let bundle_path = root.join(BUNDLE_MANIFEST_FILE);
    if bundle_path.is_file() {
        return scan_bundle(root, &bundle_path);
    }
    let mut entries = Vec::new();
    scan_dir(root, root, 0, &mut entries);
    entries
}

fn scan_bundle(root: &Path, bundle_path: &Path) -> Vec<RepoEntry> {
    let Ok(resolved) = clevis_manifest::resolve_bundle(bundle_path) else {
        return Vec::new();
    };
    resolved
        .plugins
        .iter()
        .map(|plugin| build_entry(root, &plugin.dir, &plugin.path, true, false))
        .collect()
}

fn scan_dir(root: &Path, dir: &Path, depth: usize, out: &mut Vec<RepoEntry>) {
    if depth > MAX_SCAN_DEPTH || out.len() >= MAX_ENTRIES {
        return;
    }
    if dir.join(PLUGIN_MANIFEST_FILE).is_file() {
        let rel = relative_path(root, dir);
        let managed = rel.starts_with(MANAGED_DIR);
        out.push(build_entry(root, dir, &rel, !managed, managed));
        return;
    }
    let Ok(read) = fs::read_dir(dir) else {
        return;
    };
    let mut children: Vec<PathBuf> = Vec::new();
    for entry in read.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') && !(depth == 0 && name == MANAGED_DIR) {
            continue;
        }
        children.push(path);
    }
    children.sort();
    for child in children {
        scan_dir(root, &child, depth + 1, out);
    }
}

fn build_entry(root: &Path, dir: &Path, rel: &str, discovered: bool, managed: bool) -> RepoEntry {
    let rel_path = if rel.is_empty() {
        relative_path(root, dir)
    } else {
        rel.to_string()
    };
    let top = rel_path.split('/').next().unwrap_or_default().to_string();
    let mut entry = RepoEntry {
        category: top.clone(),
        rel_path: rel_path.clone(),
        discovered,
        managed,
        source: "repository".into(),
        trust_class: "ordinary".into(),
        ..Default::default()
    };
    let manifest_path = dir.join(PLUGIN_MANIFEST_FILE);
    let manifest = match Manifest::load(&manifest_path) {
        Ok(manifest) => manifest,
        Err(error) => {
            entry.plugin_id = rel_path;
            entry.error = format!("load {}: {error}", manifest_path.display());
            return entry;
        }
    };
    entry.plugin_id = manifest.plugin.id.clone();
    entry.version = manifest.plugin.version.clone();
    entry.mount = manifest.plugin.mount.clone().unwrap_or_default();
    entry.declared_mount = entry.mount.clone();
    entry.backend = manifest.plugin.backend.clone();
    entry.description = manifest.plugin.description.clone();
    entry.interface_hash = format!("{:016x}", manifest.interface_hash());
    if top == "sys" || top == "common" {
        entry.trust_class = "system".into();
    }
    match find_single_library(dir) {
        Ok(library) => {
            entry.artifact = library
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            entry.artifact_sha256 = artifact_hash_hex(&library).unwrap_or_default();
        }
        Err(error) => {
            entry.artifact = manifest.plugin.artifact.clone().unwrap_or_default();
            entry.error = error;
        }
    }
    entry
}

fn resolve_index_path(location: &str) -> Result<PathBuf, RpcError> {
    let trimmed = location.trim();
    let raw = if let Some(rest) = trimmed.strip_prefix("file://") {
        rest
    } else if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        return Err(RpcError::new(
            "UNSUPPORTED",
            "only file:// or absolute filesystem paths are supported in this version; network sources are not implemented yet",
        ));
    } else {
        trimmed
    };
    if raw.is_empty() {
        return Err(RpcError::new("BAD_REQUEST", "empty source location"));
    }
    let path = PathBuf::from(raw);
    if !path.is_absolute() {
        return Err(RpcError::new(
            "BAD_REQUEST",
            format!("source location must be absolute: {trimmed}"),
        ));
    }
    let index = if path.is_dir() {
        path.join("index.json")
    } else {
        path
    };
    Ok(fs::canonicalize(&index).unwrap_or(index))
}

fn load_index(path: &Path) -> Result<RemoteIndex, RpcError> {
    let bytes = fs::read(path)
        .map_err(|error| RpcError::new("IO", format!("read {}: {error}", path.display())))?;
    let index: RemoteIndex = serde_json::from_slice(&bytes).map_err(|error| {
        RpcError::new(
            "BAD_REQUEST",
            format!("parse remote index {}: {error}", path.display()),
        )
    })?;
    if index.format_version != FORMAT_VERSION {
        return Err(RpcError::new(
            "UNSUPPORTED",
            format!(
                "remote index format_version {} is not supported (expected {FORMAT_VERSION})",
                index.format_version
            ),
        ));
    }
    Ok(index)
}

fn copy_dir(source: &Path, dest: &Path) -> Result<(), String> {
    let mut files = 0usize;
    let mut bytes = 0u64;
    copy_dir_inner(source, dest, &mut files, &mut bytes)
}

fn copy_dir_inner(
    source: &Path,
    dest: &Path,
    files: &mut usize,
    bytes: &mut u64,
) -> Result<(), String> {
    let read =
        fs::read_dir(source).map_err(|error| format!("read {}: {error}", source.display()))?;
    for entry in read.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        if name.to_string_lossy().starts_with('.') {
            continue;
        }
        let target = dest.join(&name);
        if path.is_dir() {
            fs::create_dir_all(&target)
                .map_err(|error| format!("create {}: {error}", target.display()))?;
            copy_dir_inner(&path, &target, files, bytes)?;
            continue;
        }
        let size = fs::metadata(&path)
            .map_err(|error| format!("stat {}: {error}", path.display()))?
            .len();
        *files += 1;
        *bytes += size;
        if *files > MAX_COPY_FILES {
            return Err(format!("package exceeds {MAX_COPY_FILES} files"));
        }
        if *bytes > MAX_COPY_BYTES {
            return Err(format!("package exceeds {MAX_COPY_BYTES} bytes"));
        }
        fs::copy(&path, &target).map_err(|error| format!("copy {}: {error}", path.display()))?;
    }
    Ok(())
}

export_plugin!(PluginsRepoPlugin, "plugins-repo", "0.1.0");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn storage_keys_are_hex_encoded_and_collision_free() {
        let a = format!("{ENTRY_PREFIX}{}", hex_encode(b"plugin-a"));
        let b = format!("{ENTRY_PREFIX}{}", hex_encode(b"plugin_b"));
        assert_ne!(a, b);
        assert!(a.starts_with("repo/v1/entry/"));
    }

    #[test]
    fn system_mounts_are_detected() {
        assert!(is_system_mount("/system/x"));
        assert!(is_system_mount("/common/storage"));
        assert!(is_system_mount("/system"));
        assert!(!is_system_mount("/demo/x"));
        assert!(!is_system_mount(""));
    }

    #[test]
    fn safe_components_reject_escapes() {
        assert!(is_safe_component("plugin-a"));
        assert!(is_safe_component("a.b_c-1"));
        assert!(!is_safe_component("../escape"));
        assert!(!is_safe_component(".hidden"));
        assert!(!is_safe_component("a/b"));
        assert!(!is_safe_component(""));
    }

    #[test]
    fn relative_path_uses_forward_slashes_for_repo_layout() {
        let root = Path::new("/repo");
        assert_eq!(
            relative_path(root, &root.join("external").join("demo")),
            "external/demo"
        );
        assert_eq!(relative_path(root, Path::new("/other/demo")), "/other/demo");
    }

    #[test]
    fn remote_index_rejects_unknown_format_version() {
        let dir = std::env::temp_dir().join(format!("clevis-repo-index-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("index.json");
        fs::write(&path, br#"{"format_version":9,"plugins":[]}"#).unwrap();
        assert!(load_index(&path).is_err());
        fs::write(
            &path,
            br#"{"format_version":1,"source_id":"t","plugins":[]}"#,
        )
        .unwrap();
        let index = load_index(&path).unwrap();
        assert!(index.plugins.is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn index_path_requires_absolute_locations() {
        assert!(resolve_index_path("relative/index.json").is_err());
        assert!(resolve_index_path("https://example.com/index.json").is_err());
    }
}

#[cfg(test)]
mod policy_tests {
    use super::*;

    #[test]
    fn import_policy_defaults_to_reject_and_accepts_replace_aliases() {
        assert!(!import_replace_policy(&json!({})).unwrap());
        assert!(!import_replace_policy(&json!({"overwrite": false})).unwrap());
        assert!(import_replace_policy(&json!({"overwrite": true})).unwrap());
        assert!(!import_replace_policy(&json!({"policy": "reject"})).unwrap());
        assert!(!import_replace_policy(&json!({"policy": "none"})).unwrap());
        assert!(import_replace_policy(&json!({"policy": "replace"})).unwrap());
        assert!(import_replace_policy(&json!({"policy": "overwrite"})).unwrap());
        assert!(import_replace_policy(&json!({"policy": "REPLACE", "overwrite": false})).unwrap());
        assert_eq!(
            import_replace_policy(&json!({"policy": "unknown"}))
                .unwrap_err()
                .code,
            "BAD_REQUEST"
        );
        assert_eq!(
            import_replace_policy(&json!({"policy": 1}))
                .unwrap_err()
                .code,
            "BAD_REQUEST"
        );
    }
}
