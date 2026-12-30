use clevis_manifest::{is_path_within, normalize_path};
pub use serde;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};

mod dependency;
pub use dependency::*;

pub const RPC_VERSION: u32 = 1;
pub const CONTROL_PROTOCOL_VERSION: u32 = 1;
/// Second control envelope version (single socket compatible with v1).
/// Carries an optional logical v-kernel selection; omitted/v1 requests target
/// the `default` v-kernel when a plugin route or `call` needs one.
pub const CONTROL_PROTOCOL_VERSION_V2: u32 = 2;
pub const TRUST_ORDINARY: &str = "ordinary";
pub const TRUST_SYSTEM: &str = "system";
pub const SYSTEM_ROOT: &str = "/system";
pub const COMMON_ROOT: &str = "/common";
pub const INITIAL_ROOT: &str = "/initial";
pub const CLOSE_ROOT: &str = "/close";
pub const GATEWAY_PLUGIN_ID: &str = "clevis-gateway";
pub const GATEWAY_SERVICE_PATH: &str = "/common/clevis-gateway";
pub const GATEWAY_INTERFACE_VERSION: u32 = 1;

pub type TaskHandle = u64;
pub type StreamHandle = u64;
pub type SubscriptionHandle = u64;
pub type SharedRegionHandle = u64;

/// Canonicalizes a grant path: strips an optional trailing `/**` wildcard,
/// normalizes duplicate/trailing slashes, and rejects the root path.
pub fn canonical_grant_path(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let base = trimmed.strip_suffix("/**").unwrap_or(trimmed);
    let normalized = normalize_path(base)?;
    if normalized == "/" || normalized.contains('*') {
        return None;
    }
    Some(normalized)
}

/// Returns true when `service` is the grant node itself or a descendant on a
/// segment boundary. `/team/alpha` matches `/team/alpha/a` but not
/// `/team/alpha2`.
pub fn service_matches_grant(grant: &str, service: &str) -> bool {
    let Some(grant) = canonical_grant_path(grant) else {
        return false;
    };
    let Some(service) = normalize_path(service) else {
        return false;
    };
    is_path_within(&grant, &service)
}

/// True for the protected `/system` namespace or any descendant.
pub fn is_system_path(path: &str) -> bool {
    is_path_within(SYSTEM_ROOT, path)
}

/// True for the shared `/common` service namespace or any descendant.
/// Only host-managed/trusted plugins may mount or provide services there.
pub fn is_common_path(path: &str) -> bool {
    is_path_within(COMMON_ROOT, path)
}

/// True for host-managed shared namespaces (`/system` and `/common`).
pub fn is_protected_shared_path(path: &str) -> bool {
    is_system_path(path) || is_common_path(path)
}

/// True for the reserved lifecycle namespaces (`/common/initial`,
/// `/common/close`, and legacy top-level `/initial` / `/close` roots).
pub fn is_lifecycle_namespace(path: &str) -> bool {
    is_path_within(INITIAL_ROOT, path)
        || is_path_within(CLOSE_ROOT, path)
        || is_path_within("/common/initial", path)
        || is_path_within("/common/close", path)
}

/// True when a grant would cover the protected system namespace, directly or
/// as an ancestor (including `/`).
pub fn grant_touches_system(path: &str) -> bool {
    if path.trim() == "/" {
        return true;
    }
    let Some(path) = canonical_grant_path(path) else {
        return false;
    };
    is_system_path(&path) || is_path_within(&path, SYSTEM_ROOT)
}

/// Permission grants keyed by caller/plugin id. A grant covers the node
/// itself and its descendant subtree on segment boundaries.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionStore {
    pub grants: HashMap<String, Vec<String>>,
}

impl PermissionStore {
    pub fn grant(&mut self, plugin_id: impl Into<String>, service: impl Into<String>) {
        let service = service.into();
        let Some(service) = canonical_grant_path(&service) else {
            return;
        };
        let entries = self.grants.entry(plugin_id.into()).or_default();
        if !entries.iter().any(|item| item == &service) {
            entries.push(service);
        }
    }

    pub fn revoke(&mut self, plugin_id: &str, service: &str) -> bool {
        let Some(canonical) = canonical_grant_path(service) else {
            return false;
        };
        let Some(entries) = self.grants.get_mut(plugin_id) else {
            return false;
        };
        let before = entries.len();
        entries.retain(|item| {
            canonical_grant_path(item)
                .map(|value| value != canonical)
                .unwrap_or(true)
        });
        let removed = entries.len() != before;
        if entries.is_empty() {
            self.grants.remove(plugin_id);
        }
        removed
    }

    pub fn allows(&self, plugin_id: &str, service: &str) -> bool {
        self.grants
            .get(plugin_id)
            .map(|items| {
                items
                    .iter()
                    .any(|item| service_matches_grant(item, service))
            })
            .unwrap_or(false)
    }

    /// Canonical grant paths that cover `service`, including ancestors.
    pub fn matching_grants(&self, plugin_id: &str, service: &str) -> Vec<String> {
        let Some(entries) = self.grants.get(plugin_id) else {
            return Vec::new();
        };
        let mut matched: Vec<String> = entries
            .iter()
            .filter(|item| service_matches_grant(item, service))
            .filter_map(|item| canonical_grant_path(item))
            .collect();
        matched.sort();
        matched.dedup();
        matched
    }

    pub fn direct_grants(&self, plugin_id: &str) -> Vec<String> {
        let mut grants: Vec<String> = self
            .grants
            .get(plugin_id)
            .into_iter()
            .flatten()
            .filter_map(|item| canonical_grant_path(item))
            .collect();
        grants.sort();
        grants.dedup();
        grants
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PermissionRequest {
    pub plugin_id: String,
    pub service: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RpcRequest {
    pub version: u32,
    pub id: u64,
    pub service: String,
    pub method: String,
    pub payload: Vec<u8>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RpcResponse {
    pub version: u32,
    pub id: u64,
    pub ok: bool,
    pub payload: Vec<u8>,
    pub error: Option<RpcError>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RpcError {
    pub code: String,
    pub message: String,
}

impl RpcError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }
}

impl std::fmt::Display for RpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

/// Authenticated control-socket envelope. The host and CLIs speak this over
/// Unix domain sockets; peer UID and socket/token file permissions provide
/// the OS-level boundary.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ControlEnvelope {
    pub protocol: u32,
    pub token: String,
    pub request: RpcRequest,
}

pub fn encode_control(envelope: &ControlEnvelope) -> Result<Vec<u8>, bincode::Error> {
    bincode::serialize(envelope)
}

pub fn decode_control(bytes: &[u8]) -> Result<ControlEnvelope, bincode::Error> {
    bincode::deserialize(bytes)
}

/// Control envelope v2: same `protocol`/`token`/`request` shape as v1 plus
/// the logical v-kernel selection. The kernel target is a control routing
/// choice only; data identity still comes from the kernel call context.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ControlEnvelopeV2 {
    pub protocol: u32,
    pub token: String,
    pub vkernel: Option<String>,
    pub request: RpcRequest,
}

pub fn encode_control_v2(envelope: &ControlEnvelopeV2) -> Result<Vec<u8>, bincode::Error> {
    bincode::serialize(envelope)
}

pub fn decode_control_v2(bytes: &[u8]) -> Result<ControlEnvelopeV2, bincode::Error> {
    bincode::deserialize(bytes)
}

/// Decoded control frame, either legacy v1 or v2. Used by the single control
/// socket to accept both envelope versions transparently.
#[derive(Debug, Clone, PartialEq)]
pub enum ControlFrame {
    V1(ControlEnvelope),
    V2(ControlEnvelopeV2),
}

impl ControlFrame {
    pub fn protocol(&self) -> u32 {
        match self {
            Self::V1(envelope) => envelope.protocol,
            Self::V2(envelope) => envelope.protocol,
        }
    }

    pub fn token(&self) -> &str {
        match self {
            Self::V1(envelope) => &envelope.token,
            Self::V2(envelope) => &envelope.token,
        }
    }

    pub fn vkernel(&self) -> Option<&str> {
        match self {
            Self::V1(_) => None,
            Self::V2(envelope) => envelope.vkernel.as_deref(),
        }
    }

    pub fn request(&self) -> &RpcRequest {
        match self {
            Self::V1(envelope) => &envelope.request,
            Self::V2(envelope) => &envelope.request,
        }
    }

    pub fn request_id(&self) -> u64 {
        self.request().id
    }

    pub fn into_request(self) -> RpcRequest {
        match self {
            Self::V1(envelope) => envelope.request,
            Self::V2(envelope) => envelope.request,
        }
    }
}

/// Decodes both v1 and v2 control envelopes from the same socket frame.
/// The wire `protocol` field selects the version; v2 is attempted first so
/// v1 frames can never be misread as v2.
pub fn decode_control_frame(bytes: &[u8]) -> Result<ControlFrame, bincode::Error> {
    if let Ok(envelope) = decode_control_v2(bytes) {
        if envelope.protocol == CONTROL_PROTOCOL_VERSION_V2 {
            return Ok(ControlFrame::V2(envelope));
        }
    }
    decode_control(bytes).map(ControlFrame::V1)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InterfaceDescriptor {
    pub path: String,
    pub version: u32,
    pub methods: BTreeMap<String, u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InterfaceTypeField {
    pub name: String,
    pub ty: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InterfaceTypeDef {
    pub name: String,
    pub fields: Vec<InterfaceTypeField>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InterfaceMethodSpec {
    pub name: String,
    pub kind: String,
    pub input: String,
    pub output: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InterfaceCatalogEntry {
    pub path: String,
    #[serde(default)]
    pub logical_path: String,
    pub version: u32,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub provider: String,
    pub methods: Vec<InterfaceMethodSpec>,
    #[serde(default)]
    pub types: Vec<InterfaceTypeDef>,
}

/// Builds the interface catalog for a plugin manifest using its effective
/// mount mapping. Entries stay in the same order as `effective_services`.
pub fn interface_catalog(
    manifest: &clevis_manifest::Manifest,
    mount_override: Option<&str>,
) -> Vec<InterfaceCatalogEntry> {
    manifest
        .effective_services(mount_override)
        .into_iter()
        .map(|service| {
            let description = manifest
                .provides
                .iter()
                .find(|provide| provide.path == service.logical_path)
                .map(|provide| provide.description.clone())
                .unwrap_or_default();
            InterfaceCatalogEntry {
                path: service.effective_path,
                logical_path: service.logical_path,
                version: service.version,
                description,
                provider: manifest.plugin.id.clone(),
                methods: service
                    .methods
                    .iter()
                    .map(|method| InterfaceMethodSpec {
                        name: method.name.clone(),
                        kind: method.kind.as_str().to_string(),
                        input: method.input.clone(),
                        output: method.output.clone(),
                    })
                    .collect(),
                types: manifest
                    .types
                    .iter()
                    .map(|ty| InterfaceTypeDef {
                        name: ty.name.clone(),
                        fields: ty
                            .fields
                            .iter()
                            .map(|field| InterfaceTypeField {
                                name: field.name.clone(),
                                ty: field.ty.clone(),
                            })
                            .collect(),
                    })
                    .collect(),
            }
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GatewayInvokeRequest {
    pub service: String,
    pub method: String,
    pub payload: Vec<u8>,
    pub timeout_ms: u64,
    pub version: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GatewayAuditRequest {
    pub action: String,
    pub target: String,
    pub outcome: String,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReloadRequest {
    pub plugin_id: String,
    pub services: Vec<String>,
    #[serde(default)]
    pub logical_services: Vec<String>,
    /// Interface paths declared in the plugin manifest's `import` blocks.
    /// `None` means the request predates the field and the previous generation
    /// keeps its imports; `Some(vec![])` explicitly clears them.
    #[serde(default)]
    pub imports: Option<Vec<String>>,
    pub library_path: String,
    pub config: Vec<u8>,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub declared_mount: Option<String>,
    #[serde(default)]
    pub mount: Option<String>,
    #[serde(default)]
    pub interface_hash: u64,
    #[serde(default)]
    pub state_schema: u32,
    #[serde(default)]
    pub priority: u32,
    #[serde(default)]
    pub concurrency: usize,
    #[serde(default)]
    pub system: bool,
    #[serde(default)]
    pub backend: String,
    #[serde(default)]
    pub interfaces: Vec<InterfaceCatalogEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReloadReport {
    pub plugin_id: String,
    pub old_generation: u64,
    pub new_generation: u64,
    pub status: String,
    #[serde(default)]
    pub services: Vec<String>,
    #[serde(default)]
    pub version: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UnloadRequest {
    pub plugin_id: String,
    #[serde(default)]
    pub force: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UnloadReport {
    pub plugin_id: String,
    pub generation: Option<u64>,
    pub status: String,
    pub active_calls: usize,
    pub remaining_generations: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct GenerationInfo {
    pub id: u64,
    pub plugin_id: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub artifact_hash: String,
    pub state: String,
    pub active_calls: usize,
    pub services: Vec<String>,
    #[serde(default)]
    pub logical_services: Vec<String>,
    #[serde(default)]
    pub mount: Option<String>,
    #[serde(default)]
    pub state_schema: u32,
    #[serde(default)]
    pub priority: u32,
    #[serde(default = "default_trust_class")]
    pub trust_class: String,
}

pub fn default_trust_class() -> String {
    TRUST_ORDINARY.to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TaskInfo {
    pub id: u64,
    pub caller_id: String,
    pub service: String,
    pub method: String,
    pub state: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StreamInfo {
    pub id: u64,
    pub caller_id: String,
    pub service: String,
    pub method: String,
    pub remaining_chunks: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RuntimeStatus {
    pub current: Vec<GenerationInfo>,
    pub retired: Vec<GenerationInfo>,
    #[serde(default)]
    pub tasks: Vec<TaskInfo>,
    #[serde(default)]
    pub streams: Vec<StreamInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ManifestMethodInfo {
    pub name: String,
    pub input: String,
    pub output: String,
    #[serde(default)]
    pub kind: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ImportInfo {
    pub path: String,
    pub version: u32,
    #[serde(default)]
    pub description: String,
    pub methods: Vec<String>,
    #[serde(default)]
    pub optional: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProvideInfo {
    pub path: String,
    pub version: u32,
    #[serde(default)]
    pub description: String,
    pub methods: Vec<ManifestMethodInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PluginManifestInfo {
    pub plugin_id: String,
    pub version: String,
    #[serde(default)]
    pub description: String,
    pub imports: Vec<ImportInfo>,
    pub provides: Vec<ProvideInfo>,
    #[serde(default)]
    pub mount: Option<String>,
    #[serde(default)]
    pub state_schema: u32,
    #[serde(default)]
    pub priority: u32,
    #[serde(default)]
    pub concurrency: usize,
    #[serde(default)]
    pub backend: String,
    #[serde(default)]
    pub interface_hash: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PluginSnapshot {
    pub plugin_id: String,
    pub version: String,
    pub path: String,
    pub generation: u64,
    pub state: String,
    pub active_calls: usize,
    pub services: Vec<String>,
    pub manifest: Option<PluginManifestInfo>,
    pub grants: Vec<String>,
    #[serde(default)]
    pub inherited_grants: Vec<String>,
    #[serde(default)]
    pub effective_grants: Vec<String>,
    pub retired: Vec<GenerationInfo>,
    #[serde(default = "default_trust_class")]
    pub trust_class: String,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub auto_load: bool,
    #[serde(default)]
    pub artifact_hash: String,
    #[serde(default)]
    pub library_path: String,
    #[serde(default)]
    pub manifest_path: String,
    #[serde(default)]
    pub state_schema: u32,
    #[serde(default)]
    pub priority: u32,
    #[serde(default)]
    pub declared_mount: Option<String>,
    #[serde(default)]
    pub dependencies: PluginDependencies,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ScopePolicyInfo {
    pub scope: String,
    #[serde(default = "default_trust_class")]
    pub required_trust: String,
    #[serde(default)]
    pub default_grants: Vec<String>,
    #[serde(default)]
    pub updated_at: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ControlSnapshot {
    pub backend: String,
    pub plugins: Vec<PluginSnapshot>,
    #[serde(default)]
    pub scope_policies: Vec<ScopePolicyInfo>,
    #[serde(default)]
    pub snapshot_seq: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AuditEvent {
    pub seq: u64,
    pub timestamp_ms: u64,
    pub actor: String,
    pub action: String,
    pub target: String,
    pub outcome: String,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AuditAppendRequest {
    pub timestamp_ms: u64,
    pub actor: String,
    pub action: String,
    pub target: String,
    pub outcome: String,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AuditListRequest {
    pub limit: u32,
    pub plugin_id: Option<String>,
    pub action: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AuditListResponse {
    pub events: Vec<AuditEvent>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AuditAppendResponse {
    pub seq: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SnapshotSeqRequest {
    pub seq: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AppliedResourceRecord {
    pub namespace: String,
    pub kind: String,
    pub name: String,
    pub spec_hash: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AppliedLoadRequest {}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AppliedLoadResponse {
    pub resources: Vec<AppliedResourceRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AppliedReplaceRequest {
    pub namespace: String,
    pub resources: Vec<AppliedResourceRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SchemaStatusRequest {}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SchemaStatusResponse {
    pub current_version: u32,
    pub latest_version: u32,
    pub pending: Vec<u32>,
}

/// Kernel/v-kernel control plane v2 types (design §2.4, §8.1).
pub const KERNEL_CONTROL_FORMAT_VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct VKernelCreateRequest {
    pub id: String,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub kernel_services: Option<Vec<String>>,
    #[serde(default)]
    pub plugins: Option<Vec<String>>,
    #[serde(default)]
    pub enabled: Option<bool>,
}

/// Target request for status/start/stop/delete/enable/disable/config/grant.
/// The target may be given here or carried by `ControlEnvelopeV2::vkernel`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct VKernelTargetRequest {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub purge_data: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct VKernelSwitchRequest {
    pub id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct VKernelCurrentResponse {
    pub current: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct VKernelPinSummary {
    pub layer: String,
    pub artifact_sha256: String,
    pub manifest_sha256: String,
    pub interface_hash: String,
    pub state_schema: u32,
    pub trust_class: String,
}

/// Public control view of a v-kernel. It never contains store_uid, physical
/// store/table/path or any plugin state/config data.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct VKernelInfo {
    pub id: String,
    pub display_name: String,
    pub enabled: bool,
    pub running: bool,
    pub phase: String,
    pub current: bool,
    pub kernel_base_revision: u64,
    pub kernel_services: Vec<String>,
    pub plugins: Vec<String>,
    pub pins: BTreeMap<String, VKernelPinSummary>,
    #[serde(default)]
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct VKernelListResponse {
    pub format_version: u32,
    pub current: String,
    pub vkernels: Vec<VKernelInfo>,
}

/// One plugin mounted inside a v-kernel instance, used by the kernel-level
/// plugin tree view (UI Core page). `mount` is empty when an instance is
/// stopped and no catalog entry can supply a mount path.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct VKernelPluginNode {
    pub id: String,
    #[serde(default)]
    pub mount: String,
    #[serde(default)]
    pub layer: String,
    #[serde(default)]
    pub trust_class: String,
    /// `loaded` for a running instance runtime, `selected` for a stopped
    /// instance record.
    #[serde(default)]
    pub state: String,
    /// False for kernel bootstrap plugins (for example plugin-bridge) that
    /// are auto-loaded for the instance rather than pinned in its record.
    #[serde(default)]
    pub pinned: bool,
    /// How this plugin became part of the instance: `selected` (explicit
    /// record selection), `bootstrap` (kernel-bootstrapped plugin-bridge) or
    /// `virtual` (auto-assembled virtual plugin).
    #[serde(default)]
    pub origin: String,
    /// Execution backing for the node: `artifact` (native plugin artifact) or
    /// `kernel` (in-process kernel handler).
    #[serde(default)]
    pub backing: String,
}

/// Control view of one v-kernel instance's plugin tree. Safe for UI display:
/// contains no store_uid, physical store paths or plugin state/config data.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct VKernelPluginTreeResponse {
    pub format_version: u32,
    pub id: String,
    pub display_name: String,
    pub enabled: bool,
    pub running: bool,
    pub phase: String,
    pub plugins: Vec<VKernelPluginNode>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct VKernelConfigRequest {
    #[serde(default)]
    pub vkernel: Option<String>,
    pub plugin_id: String,
    #[serde(default)]
    pub value: Option<String>,
    #[serde(default)]
    pub value_hex: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct VKernelConfigResponse {
    pub plugin_id: String,
    pub found: bool,
    pub value: String,
    pub value_hex: String,
    pub bytes: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct VKernelGrantRequest {
    #[serde(default)]
    pub vkernel: Option<String>,
    pub plugin_id: String,
    pub service: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct VKernelGrantResponse {
    pub ok: bool,
    pub plugin_id: String,
    pub service: String,
    pub effective: bool,
    #[serde(default)]
    pub removed: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct VKernelOkResponse {
    pub ok: bool,
    #[serde(default)]
    pub vkernel: Option<String>,
    #[serde(default)]
    pub phase: Option<String>,
    #[serde(default)]
    pub purged_data: Option<bool>,
}

/// Encodes a structured RPC request/response payload.
pub fn encode_typed<T: Serialize>(value: &T) -> Result<Vec<u8>, RpcError> {
    bincode::serialize(value).map_err(|error| RpcError::new("ENCODE", error.to_string()))
}

/// Decodes a structured RPC request/response payload.
pub fn decode_typed<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<T, RpcError> {
    bincode::deserialize(bytes).map_err(|error| RpcError::new("DECODE", error.to_string()))
}

pub fn encode_request(request: &RpcRequest) -> Result<Vec<u8>, bincode::Error> {
    bincode::serialize(request)
}

pub fn decode_request(bytes: &[u8]) -> Result<RpcRequest, bincode::Error> {
    bincode::deserialize(bytes)
}

pub fn encode_response(response: &RpcResponse) -> Result<Vec<u8>, bincode::Error> {
    bincode::serialize(response)
}

pub fn decode_response(bytes: &[u8]) -> Result<RpcResponse, bincode::Error> {
    bincode::deserialize(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, PartialEq, Serialize, Deserialize)]
    struct Echo {
        message: String,
        count: u32,
        tags: Vec<String>,
    }

    #[test]
    fn typed_payload_roundtrip() {
        let value = Echo {
            message: "hello".into(),
            count: 7,
            tags: vec!["a".into(), "b".into()],
        };
        let bytes = encode_typed(&value).unwrap();
        let decoded: Echo = decode_typed(&bytes).unwrap();
        assert_eq!(decoded, value);
    }

    #[test]
    fn rpc_roundtrip() {
        let request = RpcRequest {
            version: RPC_VERSION,
            id: 7,
            service: "/demo/a".into(),
            method: "ping".into(),
            payload: b"hello".to_vec(),
        };
        let bytes = encode_request(&request).unwrap();
        let decoded = decode_request(&bytes).unwrap();
        assert_eq!(decoded.id, 7);
        assert_eq!(decoded.service, "/demo/a");
        assert_eq!(decoded.payload, b"hello");
    }

    #[test]
    fn permission_store_matches_subtree_on_segment_boundary() {
        let mut store = PermissionStore::default();
        store.grant("plugin-b", "/team/alpha/");
        store.grant("plugin-b", "/shared/**");
        assert!(store.allows("plugin-b", "/team/alpha"));
        assert!(store.allows("plugin-b", "/team/alpha/a"));
        assert!(store.allows("plugin-b", "/team/alpha/a/deep"));
        assert!(!store.allows("plugin-b", "/team/alpha2/a"));
        assert!(store.allows("plugin-b", "/shared/x"));
        assert!(store.allows("plugin-b", "/shared"));
        assert_eq!(
            store.matching_grants("plugin-b", "/team/alpha/a"),
            vec!["/team/alpha".to_string()]
        );
        assert!(store.revoke("plugin-b", "/team/alpha/**"));
        assert!(!store.allows("plugin-b", "/team/alpha/a"));
        assert_eq!(store.direct_grants("plugin-b"), vec!["/shared".to_string()]);
    }

    #[test]
    fn canonical_grant_rejects_root_and_unknown_wildcards() {
        assert!(canonical_grant_path("/").is_none());
        assert!(canonical_grant_path("/team/*").is_none());
        assert_eq!(
            canonical_grant_path("/team/alpha/**").as_deref(),
            Some("/team/alpha")
        );
        assert!(grant_touches_system("/"));
        assert!(grant_touches_system("/system"));
        assert!(grant_touches_system("/system/nexusdb"));
        assert!(!grant_touches_system("/system2"));
        assert!(!grant_touches_system("/team/alpha"));
        assert!(is_system_path("/system/cli/status"));
        assert!(!is_system_path("/systematic"));
        assert!(is_common_path("/common"));
        assert!(is_common_path("/common/storage"));
        assert!(!is_common_path("/commonx"));
        assert!(is_protected_shared_path("/system/x"));
        assert!(is_protected_shared_path("/common/storage"));
        assert!(!is_protected_shared_path("/demo/a"));
        assert!(is_lifecycle_namespace("/initial/plugin-a"));
        assert!(is_lifecycle_namespace("/close/plugin-a"));
        assert!(is_lifecycle_namespace("/common/initial/plugin-a"));
        assert!(is_lifecycle_namespace("/common/close/plugin-a"));
        assert!(!is_lifecycle_namespace("/initialized"));
        assert!(!is_lifecycle_namespace("/common/storage"));
    }

    #[test]
    fn interface_catalog_maps_effective_paths_and_metadata() {
        let manifest = clevis_manifest::Manifest::parse(
            "plugin demo 0.2.0\ndescription Demo plugin\nmount /demo\n\nstruct Echo {\n  message: string\n  count: u32\n}\n\nprovide /demo/echo 1 {\n  description Echo interface\n  rpc ping(Echo) -> Echo\n  stream watch(bytes) -> bytes\n}\n",
        )
        .unwrap();
        let catalog = interface_catalog(&manifest, None);
        assert_eq!(catalog.len(), 1);
        let entry = &catalog[0];
        assert_eq!(entry.path, "/demo/echo");
        assert_eq!(entry.logical_path, "/demo/echo");
        assert_eq!(entry.version, 1);
        assert_eq!(entry.description, "Echo interface");
        assert_eq!(entry.provider, "demo");
        assert_eq!(entry.methods.len(), 2);
        assert_eq!(entry.methods[0].name, "ping");
        assert_eq!(entry.methods[0].kind, "rpc");
        assert_eq!(entry.methods[0].input, "Echo");
        assert_eq!(entry.methods[0].output, "Echo");
        assert_eq!(entry.methods[1].kind, "stream");
        assert_eq!(entry.types.len(), 1);
        assert_eq!(entry.types[0].name, "Echo");
        assert_eq!(entry.types[0].fields.len(), 2);
        assert_eq!(entry.types[0].fields[0].name, "message");
        assert_eq!(entry.types[0].fields[0].ty, "string");
        assert_eq!(entry.types[0].fields[1].name, "count");
        assert_eq!(entry.types[0].fields[1].ty, "u32");

        let remounted = interface_catalog(&manifest, Some("/mnt/demo"));
        assert_eq!(remounted[0].path, "/mnt/demo/echo");
        assert_eq!(remounted[0].logical_path, "/demo/echo");
        assert_eq!(remounted[0].provider, "demo");
    }

    #[test]
    fn reload_request_defaults_interfaces_to_empty() {
        let legacy = r#"{"plugin_id":"demo","services":["/demo"],"library_path":"/tmp/libdemo.so","config":[]}"#;
        let request: ReloadRequest = serde_json::from_str(legacy).unwrap();
        assert!(request.interfaces.is_empty());
        assert_eq!(request.plugin_id, "demo");
        assert_eq!(request.services, vec!["/demo"]);
    }

    #[test]
    fn control_v2_frame_decodes_v1_and_v2_unambiguously() {
        let request = RpcRequest {
            version: RPC_VERSION,
            id: 11,
            service: "/demo/a".into(),
            method: "ping".into(),
            payload: b"hello".to_vec(),
        };
        let v1 = ControlEnvelope {
            protocol: CONTROL_PROTOCOL_VERSION,
            token: "tok".into(),
            request: request.clone(),
        };
        let v2 = ControlEnvelopeV2 {
            protocol: CONTROL_PROTOCOL_VERSION_V2,
            token: "tok2".into(),
            vkernel: Some("alpha".into()),
            request: request.clone(),
        };
        let v2_default = ControlEnvelopeV2 {
            protocol: CONTROL_PROTOCOL_VERSION_V2,
            token: "tok3".into(),
            vkernel: None,
            request: request.clone(),
        };
        match decode_control_frame(&encode_control(&v1).unwrap()).unwrap() {
            ControlFrame::V1(decoded) => {
                assert_eq!(decoded.token, "tok");
                assert_eq!(decoded.request, request);
            }
            other => panic!("expected v1, got {other:?}"),
        }
        match decode_control_frame(&encode_control_v2(&v2).unwrap()).unwrap() {
            ControlFrame::V2(decoded) => {
                assert_eq!(decoded.token, "tok2");
                assert_eq!(decoded.vkernel.as_deref(), Some("alpha"));
                assert_eq!(decoded.request, request);
            }
            other => panic!("expected v2, got {other:?}"),
        }
        match decode_control_frame(&encode_control_v2(&v2_default).unwrap()).unwrap() {
            ControlFrame::V2(decoded) => {
                assert_eq!(decoded.vkernel, None);
                assert_eq!(decoded.request, request);
            }
            other => panic!("expected v2 default, got {other:?}"),
        }
        assert!(decode_control_frame(b"not-an-envelope").is_err());
    }

    #[test]
    fn vkernel_control_types_roundtrip_and_reject_unknown_fields() {
        let create = VKernelCreateRequest {
            id: "alpha".into(),
            display_name: Some("Alpha".into()),
            kernel_services: Some(vec!["nexusdb".into()]),
            plugins: Some(vec!["plugin-a".into()]),
            enabled: Some(true),
        };
        let encoded = serde_json::to_string(&create).unwrap();
        assert_eq!(
            serde_json::from_str::<VKernelCreateRequest>(&encoded).unwrap(),
            create
        );
        let mut value: serde_json::Value = serde_json::from_str(&encoded).unwrap();
        value["store_uid"] = serde_json::json!("store-0001");
        assert!(serde_json::from_value::<VKernelCreateRequest>(value).is_err());

        let info = VKernelInfo {
            id: "alpha".into(),
            display_name: "Alpha".into(),
            enabled: true,
            running: false,
            phase: "stopped".into(),
            current: false,
            kernel_base_revision: 0,
            kernel_services: vec!["nexusdb".into()],
            plugins: vec!["plugin-a".into()],
            pins: BTreeMap::new(),
            last_error: None,
        };
        let json = serde_json::to_value(&info).unwrap();
        assert!(json.get("store_uid").is_none());
        assert!(json.get("store_binding").is_none());
        assert!(json.get("config").is_none());
        assert!(json.get("state").is_none());
        assert!(serde_json::from_value::<VKernelInfo>(json.clone()).is_ok());
        let mut bad = json;
        bad["store_uid"] = serde_json::json!("store-0001");
        assert!(serde_json::from_value::<VKernelInfo>(bad).is_err());
    }

    #[test]
    fn control_envelope_roundtrip() {
        let envelope = ControlEnvelope {
            protocol: CONTROL_PROTOCOL_VERSION,
            token: "secret".into(),
            request: RpcRequest {
                version: RPC_VERSION,
                id: 9,
                service: "/system/cli/status".into(),
                method: "status".into(),
                payload: Vec::new(),
            },
        };
        let bytes = encode_control(&envelope).unwrap();
        let decoded = decode_control(&bytes).unwrap();
        assert_eq!(decoded.token, "secret");
        assert_eq!(decoded.request.id, 9);
        assert_eq!(decoded.protocol, CONTROL_PROTOCOL_VERSION);
    }
}
