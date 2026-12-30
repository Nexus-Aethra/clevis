use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use clevis_bridge_protocol::BRIDGE_PLUGIN_ID;
use clevis_kernel_api::{KernelDataOp, KernelDataRequest, VKernelId};
use clevis_manifest::{is_path_within, normalize_path, Layer};
use clevis_rpc::{
    decode_typed, encode_typed, interface_catalog, InterfaceCatalogEntry, InterfaceMethodSpec,
    PermissionStore, RpcError, RpcRequest,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::super::kernel::catalog::CatalogEntry;
use super::super::kernel::meta::VKernelRecord;
use super::super::kernel::{CallOrigin, KernelCallContext, KernelCore};
use super::super::runtime::VirtualPluginHandler;
use super::super::{CoreError, PluginSpec};
use super::lifecycle::{build_plugin_spec, validate_requirements};

pub(crate) const ORIGIN_SELECTED: &str = "selected";
pub(crate) const ORIGIN_BOOTSTRAP: &str = "bootstrap";
pub(crate) const ORIGIN_VIRTUAL: &str = "virtual";
pub(crate) const BACKING_ARTIFACT: &str = "artifact";
pub(crate) const BACKING_KERNEL: &str = "kernel";

pub(crate) const NEXUSDB_SERVICE_PATH: &str = "/system/nexusdb/service";
pub(crate) const NEXUSDB_RECORD_PATH: &str = "/system/nexusdb/record";
pub(crate) const NEXUSDB_KV_PATH: &str = "/system/nexusdb/kv";
pub(crate) const NEXUSDB_DISPLAY_MOUNT: &str = "/system/nexusdb";

pub(crate) const PLUGINS_REPO_READ_PATH: &str = "/common/plugins-repo";
pub(crate) const PLUGINS_REPO_ADMIN_PATH: &str = "/common/plugins-repo-admin";
pub(crate) const PLUGINS_REPO_DISPLAY_MOUNT: &str = "/common/plugins-repo";

const STORAGE_ID: &str = "storage";
const REGISTRY_ID: &str = "registry";
const GATEWAY_ID: &str = "clevis-gateway";
const NEXUSDB_ID: &str = "nexusdb";
const PLUGINS_REPO_ID: &str = "plugins-repo";

const NEXUSDB_SERVICE_METHODS: &[&str] = &[
    "ping",
    "record_put",
    "record_get",
    "record_delete",
    "record_list",
    "kv_get",
    "kv_set",
    "kv_delete",
    "kv_list",
    "stats",
    "schema_status",
];
const NEXUSDB_RECORD_METHODS: &[&str] = &["put", "get", "delete", "list"];
const NEXUSDB_KV_METHODS: &[&str] = &["get", "set", "delete", "list"];
const PLUGINS_REPO_READ_METHODS: &[&str] =
    &["status", "list", "inspect", "sources_list", "remote_list"];
const PLUGINS_REPO_ADMIN_METHODS: &[&str] = &[
    "set_enabled",
    "import_path",
    "import_archive",
    "export_plugin",
    "export_bundle",
    "source_add",
    "source_remove",
    "remote_install",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct VirtualPluginMeta {
    pub id: String,
    pub mount: String,
    pub layer: String,
    pub trust_class: String,
    pub origin: String,
    pub backing: String,
}

pub(crate) struct VirtualArtifactPlugin {
    pub plugin_id: String,
    pub entry: CatalogEntry,
    pub meta: VirtualPluginMeta,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum VirtualHandlerKind {
    NexusDb,
    PluginsRepo,
}

pub(crate) struct VirtualHandlerPlugin {
    pub plugin_id: String,
    pub spec: PluginSpec,
    pub display_mount: String,
    pub kind: VirtualHandlerKind,
    pub meta: VirtualPluginMeta,
}

pub(crate) struct VirtualPluginPlan {
    pub bridge: Option<VirtualPluginMeta>,
    pub artifacts: Vec<VirtualArtifactPlugin>,
    pub handlers: Vec<VirtualHandlerPlugin>,
}

impl VirtualPluginPlan {
    pub(crate) fn meta_for(&self, plugin_id: &str) -> Option<&VirtualPluginMeta> {
        if let Some(bridge) = &self.bridge {
            if bridge.id == plugin_id {
                return Some(bridge);
            }
        }
        if let Some(artifact) = self
            .artifacts
            .iter()
            .find(|item| item.plugin_id == plugin_id)
        {
            return Some(&artifact.meta);
        }
        self.handlers
            .iter()
            .find(|item| item.plugin_id == plugin_id)
            .map(|item| &item.meta)
    }

    pub(crate) fn all_metas(&self) -> Vec<VirtualPluginMeta> {
        let mut metas = Vec::new();
        if let Some(bridge) = &self.bridge {
            metas.push(bridge.clone());
        }
        metas.extend(self.artifacts.iter().map(|item| item.meta.clone()));
        metas.extend(self.handlers.iter().map(|item| item.meta.clone()));
        metas
    }

    /// Default inherited grants for virtual plugins. They cover only imports
    /// that resolve to another virtual plugin provisioned in this v-kernel and
    /// only for system-trust virtual callers; ordinary plugins still require
    /// an explicit v-kernel grant.
    pub(crate) fn inherited_permissions(&self) -> PermissionStore {
        let mut provided: Vec<String> = Vec::new();
        let mut imports: Vec<(String, Vec<String>, bool)> = Vec::new();
        for artifact in &self.artifacts {
            let system = artifact.entry.trust_class == "system";
            imports.push((
                artifact.plugin_id.clone(),
                artifact
                    .entry
                    .manifest
                    .imports
                    .iter()
                    .map(|import| import.path.clone())
                    .collect(),
                system,
            ));
            for service in artifact.entry.manifest.effective_services(None) {
                provided.push(service.effective_path);
                provided.push(service.logical_path);
            }
        }
        for handler in &self.handlers {
            imports.push((
                handler.plugin_id.clone(),
                handler.spec.imports.clone(),
                handler.spec.system,
            ));
            provided.extend(handler.spec.services.iter().cloned());
            provided.extend(handler.spec.logical_services.iter().cloned());
        }
        let provided: Vec<String> = provided
            .into_iter()
            .filter_map(|path| normalize_path(&path))
            .collect();
        let mut permissions = PermissionStore::default();
        for (plugin_id, declared, system) in imports {
            if !system {
                continue;
            }
            for import in declared {
                let Some(import_norm) = normalize_path(&import) else {
                    continue;
                };
                if provided
                    .iter()
                    .any(|path| is_path_within(&import_norm, path))
                {
                    permissions.grant(plugin_id.clone(), import_norm);
                }
            }
        }
        permissions
    }
}

fn lock_error<T>(_: T) -> CoreError {
    CoreError::kernel("KERNEL_BUSY", "kernel lock poisoned")
}

fn entry_mount(entry: &CatalogEntry) -> String {
    entry
        .manifest
        .plugin
        .mount
        .as_deref()
        .and_then(normalize_path)
        .unwrap_or_default()
}

fn meta_from_entry(entry: &CatalogEntry, origin: &str, backing: &str) -> VirtualPluginMeta {
    let mount = entry_mount(entry);
    VirtualPluginMeta {
        id: entry.plugin_id.clone(),
        mount: if mount.is_empty() {
            entry.manifest.plugin.mount.clone().unwrap_or_default()
        } else {
            mount
        },
        layer: entry.layer.as_str().to_string(),
        trust_class: entry.trust_class.clone(),
        origin: origin.to_string(),
        backing: backing.to_string(),
    }
}

fn artifact_eligible(
    entry: &CatalogEntry,
    record: &VKernelRecord,
    enabled_services: &[String],
    available_services: &BTreeMap<String, u32>,
) -> bool {
    entry.layer == Layer::VKernel
        && validate_requirements(
            entry,
            &record.kernel_services,
            enabled_services,
            available_services,
        )
        .is_ok()
}

fn service_enabled_and_available(
    service: &str,
    record: &VKernelRecord,
    enabled_services: &[String],
    available_services: &BTreeMap<String, u32>,
) -> bool {
    record
        .kernel_services
        .iter()
        .any(|selected| selected == service)
        && enabled_services.iter().any(|enabled| enabled == service)
        && available_services
            .get(service)
            .map(|version| *version >= 1)
            .unwrap_or(false)
}

pub(crate) fn plan_virtual_plugins(
    core: &KernelCore,
    record: &VKernelRecord,
) -> Result<VirtualPluginPlan, CoreError> {
    let enabled_services = core
        .meta
        .lock()
        .map_err(lock_error)?
        .kernel_services
        .clone();
    let available_services = core.available_kernel_service_versions();

    let bridge = core.catalog_entry(BRIDGE_PLUGIN_ID).map(|entry| {
        let mut meta = meta_from_entry(&entry, ORIGIN_BOOTSTRAP, BACKING_ARTIFACT);
        if meta.mount.is_empty() {
            meta.mount = "/system/plugin-bridge".into();
        }
        meta
    });

    let mut handlers = Vec::new();
    if service_enabled_and_available(NEXUSDB_ID, record, &enabled_services, &available_services) {
        let entry = core.catalog_entry(NEXUSDB_ID);
        handlers.push(build_nexusdb_plan(entry));
    }
    if let Some(entry) = core.catalog_entry(PLUGINS_REPO_ID) {
        if entry.layer == Layer::KernelInternal {
            handlers.push(build_plugins_repo_plan(&entry));
        }
    }

    let mut artifacts = Vec::new();
    let mut selected: HashSet<&'static str> = HashSet::new();
    for plugin_id in [STORAGE_ID, REGISTRY_ID, GATEWAY_ID] {
        if plugin_id == REGISTRY_ID && !selected.contains(STORAGE_ID) {
            continue;
        }
        let Some(entry) = core.catalog_entry(plugin_id) else {
            continue;
        };
        if !artifact_eligible(&entry, record, &enabled_services, &available_services) {
            continue;
        }
        let mount = entry_mount(&entry);
        let meta = VirtualPluginMeta {
            id: plugin_id.to_string(),
            mount: if mount.is_empty() {
                entry.manifest.plugin.mount.clone().unwrap_or_default()
            } else {
                mount.clone()
            },
            layer: entry.layer.as_str().to_string(),
            trust_class: entry.trust_class.clone(),
            origin: ORIGIN_VIRTUAL.into(),
            backing: BACKING_ARTIFACT.into(),
        };
        artifacts.push(VirtualArtifactPlugin {
            plugin_id: plugin_id.to_string(),
            entry,
            meta,
        });
        selected.insert(plugin_id);
    }

    Ok(VirtualPluginPlan {
        bridge,
        artifacts,
        handlers,
    })
}

fn fallback_interface(
    path: &str,
    provider: &str,
    methods: &[&str],
    description: &str,
) -> InterfaceCatalogEntry {
    InterfaceCatalogEntry {
        path: path.to_string(),
        logical_path: path.to_string(),
        version: 1,
        description: description.to_string(),
        provider: provider.to_string(),
        methods: methods
            .iter()
            .map(|name| InterfaceMethodSpec {
                name: (*name).to_string(),
                kind: "rpc".into(),
                input: "bytes".into(),
                output: "bytes".into(),
            })
            .collect(),
        types: Vec::new(),
    }
}

fn select_interface(
    catalog: &[InterfaceCatalogEntry],
    path: &str,
    provider: &str,
    fallback_methods: &[&str],
    description: &str,
) -> InterfaceCatalogEntry {
    if let Some(entry) = catalog.iter().find(|entry| {
        entry.logical_path == path || (entry.logical_path.is_empty() && entry.path == path)
    }) {
        let mut entry = entry.clone();
        entry.path = path.to_string();
        entry.logical_path = path.to_string();
        entry.provider = provider.to_string();
        return entry;
    }
    fallback_interface(path, provider, fallback_methods, description)
}

fn build_nexusdb_plan(entry: Option<CatalogEntry>) -> VirtualHandlerPlugin {
    let (version, layer, trust_class, catalog_ifaces) = match &entry {
        Some(entry) => (
            entry.manifest.plugin.version.clone(),
            entry.layer,
            entry.trust_class.clone(),
            interface_catalog(&entry.manifest, None),
        ),
        None => (
            "0.1.0".to_string(),
            Layer::KernelPublic,
            "system".to_string(),
            Vec::new(),
        ),
    };
    let service = select_interface(
        &catalog_ifaces,
        NEXUSDB_SERVICE_PATH,
        NEXUSDB_ID,
        NEXUSDB_SERVICE_METHODS,
        "Per-v-kernel NexusDB service facade over the kernel data plane",
    );
    let record_iface = select_interface(
        &catalog_ifaces,
        NEXUSDB_RECORD_PATH,
        NEXUSDB_ID,
        NEXUSDB_RECORD_METHODS,
        "Per-v-kernel structured record interface",
    );
    let kv_iface = select_interface(
        &catalog_ifaces,
        NEXUSDB_KV_PATH,
        NEXUSDB_ID,
        NEXUSDB_KV_METHODS,
        "Per-v-kernel raw key-value interface",
    );
    let interfaces = vec![service, record_iface, kv_iface];
    let services = vec![
        NEXUSDB_SERVICE_PATH.to_string(),
        NEXUSDB_RECORD_PATH.to_string(),
        NEXUSDB_KV_PATH.to_string(),
    ];
    let spec = PluginSpec {
        id: NEXUSDB_ID.to_string(),
        version,
        services: services.clone(),
        logical_services: services,
        imports: Vec::new(),
        interfaces,
        declared_mount: Some(NEXUSDB_DISPLAY_MOUNT.to_string()),
        mount: Some(NEXUSDB_DISPLAY_MOUNT.to_string()),
        interface_hash: entry
            .as_ref()
            .map(|entry| entry.manifest.interface_hash())
            .unwrap_or(0),
        state_schema: 1,
        priority: 0,
        concurrency: 4,
        system: true,
        layer: entry.as_ref().map(|entry| entry.layer).unwrap_or(layer),
        backend: "native".into(),
        reloadable: false,
        persist_config: false,
        migrate_from_schema: None,
    };
    let meta = VirtualPluginMeta {
        id: NEXUSDB_ID.to_string(),
        mount: NEXUSDB_DISPLAY_MOUNT.to_string(),
        layer: entry
            .as_ref()
            .map(|entry| entry.layer.as_str().to_string())
            .unwrap_or_else(|| Layer::KernelPublic.as_str().to_string()),
        trust_class: entry
            .as_ref()
            .map(|entry| entry.trust_class.clone())
            .unwrap_or(trust_class),
        origin: ORIGIN_VIRTUAL.into(),
        backing: BACKING_KERNEL.into(),
    };
    VirtualHandlerPlugin {
        plugin_id: NEXUSDB_ID.to_string(),
        spec,
        display_mount: NEXUSDB_DISPLAY_MOUNT.to_string(),
        kind: VirtualHandlerKind::NexusDb,
        meta,
    }
}

fn split_interface(
    source: Option<&InterfaceCatalogEntry>,
    path: &str,
    provider: &str,
    methods: &[&str],
    description: &str,
) -> InterfaceCatalogEntry {
    let wanted: HashSet<&str> = methods.iter().copied().collect();
    match source {
        Some(source) => {
            let filtered: Vec<InterfaceMethodSpec> = source
                .methods
                .iter()
                .filter(|method| wanted.contains(method.name.as_str()))
                .cloned()
                .collect();
            let methods = if filtered.is_empty() {
                methods
                    .iter()
                    .map(|name| InterfaceMethodSpec {
                        name: (*name).to_string(),
                        kind: "rpc".into(),
                        input: "bytes".into(),
                        output: "bytes".into(),
                    })
                    .collect()
            } else {
                filtered
            };
            InterfaceCatalogEntry {
                path: path.to_string(),
                logical_path: path.to_string(),
                version: source.version,
                description: description.to_string(),
                provider: provider.to_string(),
                methods,
                types: source.types.clone(),
            }
        }
        None => fallback_interface(path, provider, methods, description),
    }
}

fn build_plugins_repo_plan(entry: &CatalogEntry) -> VirtualHandlerPlugin {
    let catalog_ifaces = interface_catalog(&entry.manifest, None);
    let source = catalog_ifaces.iter().find(|entry| {
        entry.logical_path == PLUGINS_REPO_READ_PATH
            || (entry.logical_path.is_empty() && entry.path == PLUGINS_REPO_READ_PATH)
    });
    let read = split_interface(
        source,
        PLUGINS_REPO_READ_PATH,
        PLUGINS_REPO_ID,
        PLUGINS_REPO_READ_METHODS,
        "Read-only host plugin repository view inside a v-kernel",
    );
    let admin = split_interface(
        source,
        PLUGINS_REPO_ADMIN_PATH,
        PLUGINS_REPO_ID,
        PLUGINS_REPO_ADMIN_METHODS,
        "Host-only plugin repository administration interface",
    );
    let services = vec![
        PLUGINS_REPO_READ_PATH.to_string(),
        PLUGINS_REPO_ADMIN_PATH.to_string(),
    ];
    let spec = PluginSpec {
        id: PLUGINS_REPO_ID.to_string(),
        version: entry.manifest.plugin.version.clone(),
        services: services.clone(),
        logical_services: services,
        imports: Vec::new(),
        interfaces: vec![read, admin],
        declared_mount: Some(PLUGINS_REPO_DISPLAY_MOUNT.to_string()),
        // The admin path is a sibling of the read path; leaving the effective
        // mount unset avoids reserving the subtree for permission grants.
        mount: None,
        interface_hash: entry.manifest.interface_hash(),
        state_schema: 1,
        priority: 0,
        concurrency: 2,
        system: true,
        layer: entry.layer,
        backend: "native".into(),
        reloadable: false,
        persist_config: false,
        migrate_from_schema: None,
    };
    let meta = VirtualPluginMeta {
        id: PLUGINS_REPO_ID.to_string(),
        mount: PLUGINS_REPO_DISPLAY_MOUNT.to_string(),
        layer: entry.layer.as_str().to_string(),
        trust_class: entry.trust_class.clone(),
        origin: ORIGIN_VIRTUAL.into(),
        backing: BACKING_KERNEL.into(),
    };
    VirtualHandlerPlugin {
        plugin_id: PLUGINS_REPO_ID.to_string(),
        spec,
        display_mount: PLUGINS_REPO_DISPLAY_MOUNT.to_string(),
        kind: VirtualHandlerKind::PluginsRepo,
        meta,
    }
}

pub(crate) fn instantiate_virtual_handler(
    kind: VirtualHandlerKind,
    core: Arc<KernelCore>,
    vk_id: VKernelId,
) -> Arc<dyn VirtualPluginHandler> {
    match kind {
        VirtualHandlerKind::NexusDb => Arc::new(NexusDbVirtualHandler { core, vk_id }),
        VirtualHandlerKind::PluginsRepo => Arc::new(PluginsRepoVirtualHandler { core, vk_id }),
    }
}

pub(crate) fn build_virtual_artifact_spec(entry: &CatalogEntry) -> PluginSpec {
    let system = entry.trust_class == "system";
    let mut spec = build_plugin_spec(entry, system);
    spec.reloadable = false;
    spec
}

pub(crate) fn virtual_asset_meta_from_entry(
    entry: &CatalogEntry,
    origin: &str,
    backing: &str,
) -> VirtualPluginMeta {
    meta_from_entry(entry, origin, backing)
}

pub(crate) fn is_virtual_plugin_id(core: &KernelCore, plugin_id: &str) -> bool {
    match plugin_id {
        STORAGE_ID | REGISTRY_ID | GATEWAY_ID => core
            .catalog_entry(plugin_id)
            .map(|entry| entry.layer == Layer::VKernel)
            .unwrap_or(false),
        NEXUSDB_ID | PLUGINS_REPO_ID => core.catalog_entry(plugin_id).is_some(),
        _ => false,
    }
}

pub(crate) fn is_virtual_plugin_member(
    core: &KernelCore,
    record: &VKernelRecord,
    plugin_id: &str,
) -> bool {
    match plugin_id {
        BRIDGE_PLUGIN_ID => core.catalog_entry(BRIDGE_PLUGIN_ID).is_some(),
        STORAGE_ID | REGISTRY_ID | GATEWAY_ID => {
            let Ok(enabled) = core
                .meta
                .lock()
                .map(|meta| meta.kernel_services.clone())
                .map_err(|_| ())
            else {
                return false;
            };
            let available = core.available_kernel_service_versions();
            let eligible = |id: &str| {
                core.catalog_entry(id)
                    .map(|entry| artifact_eligible(&entry, record, &enabled, &available))
                    .unwrap_or(false)
            };
            match plugin_id {
                STORAGE_ID => eligible(STORAGE_ID),
                REGISTRY_ID => eligible(REGISTRY_ID) && eligible(STORAGE_ID),
                GATEWAY_ID => eligible(GATEWAY_ID),
                _ => false,
            }
        }
        NEXUSDB_ID => {
            let Ok(enabled) = core
                .meta
                .lock()
                .map(|meta| meta.kernel_services.clone())
                .map_err(|_| ())
            else {
                return false;
            };
            let available = core.available_kernel_service_versions();
            service_enabled_and_available(NEXUSDB_ID, record, &enabled, &available)
        }
        PLUGINS_REPO_ID => core
            .catalog_entry(PLUGINS_REPO_ID)
            .map(|entry| entry.layer == Layer::KernelInternal)
            .unwrap_or(false),
        _ => false,
    }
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

fn encode_json(value: Value) -> Result<Vec<u8>, RpcError> {
    serde_json::to_vec(&value).map_err(|error| RpcError::new("ENCODE", error.to_string()))
}

fn parse_json_payload(payload: &[u8]) -> Result<Value, RpcError> {
    if payload.is_empty() {
        return Ok(json!({}));
    }
    serde_json::from_slice(payload)
        .map_err(|error| RpcError::new("BAD_REQUEST", format!("invalid JSON payload: {error}")))
}

struct NexusDbVirtualHandler {
    core: Arc<KernelCore>,
    vk_id: VKernelId,
}

impl NexusDbVirtualHandler {
    fn data_call(&self, op: KernelDataOp) -> Result<Option<Vec<u8>>, RpcError> {
        let request = KernelDataRequest::new(self.core.next_request_id(), op);
        let ctx = KernelCallContext {
            vk_id: self.vk_id.clone(),
            caller_plugin_id: NEXUSDB_ID.to_string(),
            mount: None,
            origin: CallOrigin::Control,
        };
        let response = self.core.execute_data_request_inner(&ctx, request, None);
        if response.ok {
            Ok(response.payload)
        } else {
            let error = response.error.unwrap_or_else(|| {
                clevis_kernel_api::DataError::new(
                    clevis_kernel_api::DataErrorCode::Engine,
                    "kernel data operation failed",
                )
            });
            Err(RpcError::new(error.code.as_str(), error.message))
        }
    }

    fn record_get(&self, key: Vec<u8>) -> Result<Option<Vec<u8>>, RpcError> {
        match self.data_call(KernelDataOp::StateGet { key: key.clone() }) {
            Ok(value) => Ok(value),
            Err(error) if error.code == "DATA_NOT_FOUND" => Ok(None),
            Err(error) => Err(error),
        }
    }

    fn record_set(&self, key: Vec<u8>, value: Vec<u8>) -> Result<(), RpcError> {
        self.data_call(KernelDataOp::StateSet { key, value })?;
        Ok(())
    }

    fn record_delete(&self, key: Vec<u8>) -> Result<bool, RpcError> {
        let payload = self.data_call(KernelDataOp::StateDelete { key })?;
        Ok(payload
            .and_then(|bytes| bincode::deserialize::<bool>(&bytes).ok())
            .unwrap_or(false))
    }

    fn record_list(&self, prefix: Vec<u8>) -> Result<Vec<Vec<u8>>, RpcError> {
        let payload = self.data_call(KernelDataOp::StateList { prefix })?;
        Ok(payload
            .and_then(|bytes| bincode::deserialize::<Vec<Vec<u8>>>(&bytes).ok())
            .unwrap_or_default())
    }

    fn handle_record(&self, method: &str, payload: &[u8]) -> Result<Vec<u8>, RpcError> {
        match method {
            "put" => {
                let request: RecordPutRequest = decode_typed(payload)?;
                validate_namespace_and_key(&request.namespace, request.key.as_bytes())?;
                let stored = StoredRecord {
                    schema_version: request.schema_version,
                    payload: request.payload,
                };
                let value = bincode::serialize(&stored)
                    .map_err(|error| RpcError::new("ENCODE", error.to_string()))?;
                self.record_set(
                    scoped_key(b"record\0", &request.namespace, request.key.as_bytes()),
                    value,
                )?;
                encode_typed(&true)
            }
            "get" => {
                let request: RecordGetRequest = decode_typed(payload)?;
                validate_namespace_and_key(&request.namespace, request.key.as_bytes())?;
                let stored = self.record_get(scoped_key(
                    b"record\0",
                    &request.namespace,
                    request.key.as_bytes(),
                ))?;
                match stored {
                    Some(bytes) => {
                        let stored: StoredRecord = bincode::deserialize(&bytes).map_err(|_| {
                            RpcError::new("DATA_CORRUPT", "stored record is corrupt")
                        })?;
                        encode_typed(&RecordGetResponse {
                            found: true,
                            schema_version: stored.schema_version,
                            payload: stored.payload,
                        })
                    }
                    None => encode_typed(&RecordGetResponse {
                        found: false,
                        schema_version: 0,
                        payload: Vec::new(),
                    }),
                }
            }
            "delete" => {
                let request: RecordDeleteRequest = decode_typed(payload)?;
                validate_namespace_and_key(&request.namespace, request.key.as_bytes())?;
                let removed = self.record_delete(scoped_key(
                    b"record\0",
                    &request.namespace,
                    request.key.as_bytes(),
                ))?;
                encode_typed(&removed)
            }
            "list" => {
                let request: RecordListRequest = decode_typed(payload)?;
                validate_namespace(&request.namespace)?;
                let base = scoped_prefix(b"record\0", &request.namespace);
                let mut prefix = base.clone();
                prefix.extend_from_slice(request.prefix.as_bytes());
                let keys = self
                    .record_list(prefix)?
                    .into_iter()
                    .map(|key| {
                        let suffix = key.get(base.len()..).unwrap_or(&key);
                        String::from_utf8_lossy(suffix).into_owned()
                    })
                    .collect::<Vec<String>>();
                encode_typed(&RecordListResponse { keys })
            }
            other => Err(RpcError::new(
                "NOT_FOUND",
                format!("unknown nexusdb record method {other}"),
            )),
        }
    }

    fn handle_kv(&self, method: &str, payload: &[u8]) -> Result<Vec<u8>, RpcError> {
        match method {
            "get" => {
                let request: KvGetRequest = decode_typed(payload)?;
                validate_namespace_and_key(&request.namespace, &request.key)?;
                let value =
                    self.record_get(scoped_key(b"kv\0", &request.namespace, &request.key))?;
                match value {
                    Some(value) => encode_typed(&KvGetResponse { found: true, value }),
                    None => encode_typed(&KvGetResponse {
                        found: false,
                        value: Vec::new(),
                    }),
                }
            }
            "set" => {
                let request: KvSetRequest = decode_typed(payload)?;
                validate_namespace_and_key(&request.namespace, &request.key)?;
                self.record_set(
                    scoped_key(b"kv\0", &request.namespace, &request.key),
                    request.value,
                )?;
                encode_typed(&true)
            }
            "delete" => {
                let request: KvDeleteRequest = decode_typed(payload)?;
                validate_namespace_and_key(&request.namespace, &request.key)?;
                let removed =
                    self.record_delete(scoped_key(b"kv\0", &request.namespace, &request.key))?;
                encode_typed(&removed)
            }
            "list" => {
                let request: KvListRequest = decode_typed(payload)?;
                validate_namespace(&request.namespace)?;
                let base = scoped_prefix(b"kv\0", &request.namespace);
                let mut prefix = base.clone();
                prefix.extend_from_slice(&request.prefix);
                let keys = self
                    .record_list(prefix)?
                    .into_iter()
                    .map(|key| key.get(base.len()..).unwrap_or(&key).to_vec())
                    .collect::<Vec<Vec<u8>>>();
                encode_typed(&KvListResponse { keys })
            }
            other => Err(RpcError::new(
                "NOT_FOUND",
                format!("unknown nexusdb kv method {other}"),
            )),
        }
    }
}

impl VirtualPluginHandler for NexusDbVirtualHandler {
    fn invoke(
        &self,
        _plugin_id: &str,
        caller_id: &str,
        request: RpcRequest,
    ) -> Result<Vec<u8>, RpcError> {
        let service = request.service.as_str();
        match service {
            NEXUSDB_SERVICE_PATH => self
                .core
                .kernel_service_call(
                    &self.vk_id,
                    caller_id,
                    caller_id,
                    None,
                    NEXUSDB_ID,
                    &request.method,
                    &request.payload,
                )
                .map_err(|error| crate::rpc_error_from_core(&error)),
            NEXUSDB_RECORD_PATH => self.handle_record(&request.method, &request.payload),
            NEXUSDB_KV_PATH => self.handle_kv(&request.method, &request.payload),
            other => Err(RpcError::new(
                "NOT_FOUND",
                format!("unknown virtual nexusdb service {other}"),
            )),
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct StoredRecord {
    schema_version: u32,
    payload: Vec<u8>,
}

#[derive(Debug, Serialize, Deserialize)]
struct RecordPutRequest {
    namespace: String,
    key: String,
    schema_version: u32,
    payload: Vec<u8>,
}

#[derive(Debug, Serialize, Deserialize)]
struct RecordGetRequest {
    namespace: String,
    key: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct RecordGetResponse {
    found: bool,
    schema_version: u32,
    payload: Vec<u8>,
}

#[derive(Debug, Serialize, Deserialize)]
struct RecordDeleteRequest {
    namespace: String,
    key: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct RecordListRequest {
    namespace: String,
    prefix: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct RecordListResponse {
    keys: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize)]
struct KvGetRequest {
    namespace: String,
    key: Vec<u8>,
}

#[derive(Debug, Serialize, Deserialize)]
struct KvGetResponse {
    found: bool,
    value: Vec<u8>,
}

#[derive(Debug, Serialize, Deserialize)]
struct KvSetRequest {
    namespace: String,
    key: Vec<u8>,
    value: Vec<u8>,
}

#[derive(Debug, Serialize, Deserialize)]
struct KvDeleteRequest {
    namespace: String,
    key: Vec<u8>,
}

#[derive(Debug, Serialize, Deserialize)]
struct KvListRequest {
    namespace: String,
    prefix: Vec<u8>,
}

#[derive(Debug, Serialize, Deserialize)]
struct KvListResponse {
    keys: Vec<Vec<u8>>,
}

fn validate_namespace(namespace: &str) -> Result<(), RpcError> {
    if namespace.contains('\0') {
        return Err(RpcError::new(
            "BAD_REQUEST",
            "namespace must not contain NUL bytes",
        ));
    }
    Ok(())
}

fn validate_namespace_and_key(namespace: &str, key: &[u8]) -> Result<(), RpcError> {
    validate_namespace(namespace)?;
    if key.is_empty() {
        return Err(RpcError::new("BAD_REQUEST", "key must not be empty"));
    }
    if key.contains(&0) {
        return Err(RpcError::new(
            "BAD_REQUEST",
            "key must not contain NUL bytes",
        ));
    }
    Ok(())
}

fn scoped_prefix(kind: &[u8], namespace: &str) -> Vec<u8> {
    let mut prefix = Vec::with_capacity(kind.len() + namespace.len() + 1);
    prefix.extend_from_slice(kind);
    prefix.extend_from_slice(namespace.as_bytes());
    prefix.push(0);
    prefix
}

fn scoped_key(kind: &[u8], namespace: &str, key: &[u8]) -> Vec<u8> {
    let mut full = scoped_prefix(kind, namespace);
    full.extend_from_slice(key);
    full
}

struct PluginsRepoVirtualHandler {
    core: Arc<KernelCore>,
    vk_id: VKernelId,
}

impl PluginsRepoVirtualHandler {
    fn repository_status(&self) -> Result<Value, RpcError> {
        let (initialized, revision, package_entries) =
            match clevis_repo::Repo::open_data_dir(&self.core.profile.data_dir) {
                Ok(repo) => {
                    let head = repo.head().map_err(|error| {
                        RpcError::new("KERNEL_REPO_CORRUPT", format!("read repo head: {error}"))
                    })?;
                    let entries = repo.list_entries(Some(head.revision)).map_err(|error| {
                        RpcError::new("KERNEL_REPO_CORRUPT", format!("list repo entries: {error}"))
                    })?;
                    (true, Some(head.revision), entries.entries.len())
                }
                Err(clevis_repo::RepoError::NotInitialized { .. }) => (false, None, 0),
                Err(error) => {
                    return Err(RpcError::new(
                        "KERNEL_REPO_CORRUPT",
                        format!("open kernel repository: {error}"),
                    ))
                }
            };
        let cache = self.core.library_cache.clone();
        Ok(json!({
            "initialized": initialized,
            "revision": revision,
            "package_entries": package_entries,
            "library_cache": {
                "opens": cache.open_count(),
                "live_entries": cache.live_entries(),
                "target": crate::LibraryCache::default_target(),
            },
        }))
    }

    fn status(&self) -> Result<Vec<u8>, RpcError> {
        let repository = self.repository_status()?;
        let catalog = self
            .core
            .catalog
            .read()
            .map_err(|_| RpcError::new("KERNEL_BUSY", "kernel catalog lock poisoned"))?;
        let mut system = 0usize;
        let mut ordinary = 0usize;
        for entry in catalog.entries.values() {
            if entry.trust_class == "system" {
                system += 1;
            } else {
                ordinary += 1;
            }
        }
        encode_json(json!({
            "repo_root": "",
            "repo_root_error": Value::Null,
            "plugin_count": catalog.entries.len(),
            "trust_counts": {"system": system, "ordinary": ordinary},
            "source_count": 0,
            "platform": current_platform(),
            "format_version": 1,
            "storage_path": PLUGINS_REPO_READ_PATH,
            "host_env": false,
            "kernel_repository": repository,
        }))
    }

    fn list(&self) -> Result<Vec<u8>, RpcError> {
        let record = self
            .core
            .vk_record(&self.vk_id)
            .ok_or_else(|| RpcError::new("VKERNEL_NOT_FOUND", "v-kernel does not exist"))?;
        let catalog = self
            .core
            .catalog
            .read()
            .map_err(|_| RpcError::new("KERNEL_BUSY", "kernel catalog lock poisoned"))?;
        let mut entries: Vec<&CatalogEntry> = catalog.entries.values().collect();
        entries.sort_by(|left, right| left.plugin_id.cmp(&right.plugin_id));
        let plugins: Vec<Value> = entries
            .into_iter()
            .map(|entry| {
                let mount = entry
                    .manifest
                    .plugin
                    .mount
                    .as_deref()
                    .and_then(normalize_path)
                    .unwrap_or_default();
                json!({
                    "plugin_id": entry.plugin_id,
                    "id": entry.plugin_id,
                    "version": entry.manifest.plugin.version,
                    "description": entry.manifest.plugin.description,
                    "mount": mount,
                    "declared_mount": entry.manifest.plugin.mount,
                    "backend": entry.manifest.plugin.backend,
                    "layer": entry.layer.as_str(),
                    "trust_class": entry.trust_class,
                    "artifact_sha256": entry.artifact_sha256,
                    "available": entry.artifact_sha256.is_some(),
                    "installed": record.plugins.iter().any(|id| id == &entry.plugin_id),
                })
            })
            .collect();
        encode_json(json!({
            "repo_root": "",
            "repo_root_error": Value::Null,
            "platform": current_platform(),
            "format_version": 1,
            "plugins": plugins,
            "generated_at_ms": now_ms(),
        }))
    }

    fn inspect(&self, input: &Value) -> Result<Vec<u8>, RpcError> {
        let requested = input
            .get("path")
            .and_then(Value::as_str)
            .or_else(|| input.get("plugin_id").and_then(Value::as_str))
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| RpcError::new("BAD_REQUEST", "inspect requires path"))?
            .to_string();
        let catalog = self
            .core
            .catalog
            .read()
            .map_err(|_| RpcError::new("KERNEL_BUSY", "kernel catalog lock poisoned"))?;
        let entry = catalog
            .entries
            .values()
            .find(|entry| {
                if entry.plugin_id == requested {
                    return true;
                }
                let mount = entry
                    .manifest
                    .plugin
                    .mount
                    .as_deref()
                    .and_then(normalize_path)
                    .unwrap_or_default();
                mount == requested || entry.plugin_id.eq_ignore_ascii_case(&requested)
            })
            .cloned()
            .ok_or_else(|| {
                RpcError::new(
                    "NOT_FOUND",
                    format!("plugin repository entry not found: {requested}"),
                )
            })?;
        encode_json(json!({
            "kind": "plugin",
            "path": requested,
            "plugin": {
                "plugin_id": entry.plugin_id,
                "id": entry.plugin_id,
                "version": entry.manifest.plugin.version,
                "description": entry.manifest.plugin.description,
                "mount": entry.manifest.plugin.mount,
                "layer": entry.layer.as_str(),
                "trust_class": entry.trust_class,
                "backend": entry.manifest.plugin.backend,
                "artifact_sha256": entry.artifact_sha256,
                "available": entry.artifact_sha256.is_some(),
            }
        }))
    }

    fn read_method(&self, method: &str, input: &Value) -> Result<Vec<u8>, RpcError> {
        match method {
            "status" => self.status(),
            "list" => self.list(),
            "inspect" => self.inspect(input),
            "sources_list" => encode_json(json!({"sources": []})),
            "remote_list" => {
                let name = input
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                encode_json(json!({
                    "source": name,
                    "location": "",
                    "platform": current_platform(),
                    "format_version": 1,
                    "entries": [],
                }))
            }
            other => Err(RpcError::new(
                "NOT_FOUND",
                format!("unknown plugins-repo method {other}"),
            )),
        }
    }
}

impl VirtualPluginHandler for PluginsRepoVirtualHandler {
    fn invoke(
        &self,
        _plugin_id: &str,
        _caller_id: &str,
        request: RpcRequest,
    ) -> Result<Vec<u8>, RpcError> {
        let input = parse_json_payload(&request.payload)?;
        match request.service.as_str() {
            PLUGINS_REPO_READ_PATH => {
                if PLUGINS_REPO_ADMIN_METHODS.contains(&request.method.as_str()) {
                    return Err(RpcError::new(
                        "NOT_SUPPORTED",
                        "plugins-repo write operations are host-only and unavailable inside a v-kernel",
                    ));
                }
                self.read_method(&request.method, &input)
            }
            PLUGINS_REPO_ADMIN_PATH => {
                if PLUGINS_REPO_ADMIN_METHODS.contains(&request.method.as_str()) {
                    Err(RpcError::new(
                        "NOT_SUPPORTED",
                        "plugins-repo write operations are host-only and unavailable inside a v-kernel",
                    ))
                } else {
                    Err(RpcError::new(
                        "NOT_FOUND",
                        format!("unknown plugins-repo admin method {}", request.method),
                    ))
                }
            }
            other => Err(RpcError::new(
                "NOT_FOUND",
                format!("unknown virtual plugins-repo service {other}"),
            )),
        }
    }
}
