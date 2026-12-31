//! Declarative apply pipeline (`clevis/v1` YAML manifests).
//!
//! Restores the hierarchical node-attribute workflow on the kernel control
//! store: YAML documents declare scope policies (path node attributes incl.
//! the `execution` target for plugin-bridge worker groups), explicit grants
//! and deletions. Every document targets one v-kernel (`metadata.vkernel`,
//! then the envelope `vkernel`, then the request target hint, then the
//! namespace when it is not `default`, finally the kernel's current
//! v-kernel). The pipeline is `parse -> plan (validation + spec hashes) ->
//! commit (one control-store transaction) -> reconcile -> audit`; `dryRun`
//! stops before the commit and `prune` removes applied scope policies that
//! disappeared from the manifest in the document namespaces it covers.

use std::collections::BTreeSet;

use serde::Deserialize;

use clevis_manifest::Layer;

use super::super::CoreError;
use super::control_store::{ControlMutation, ControlStore};
use super::scope::{AppliedRecord, ScopePolicy};
use super::Kernel;

const API_VERSION: &str = "clevis/v1";

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ApplyEnvelope {
    yaml: String,
    #[serde(default)]
    namespace: Option<String>,
    /// Default target v-kernel for documents without `metadata.vkernel`.
    #[serde(default)]
    vkernel: Option<String>,
    #[serde(default, rename = "dryRun")]
    dry_run: bool,
    #[serde(default)]
    prune: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ResourceDoc {
    api_version: String,
    kind: String,
    metadata: ResourceMetadata,
    spec: serde_yaml::Value,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ResourceMetadata {
    name: String,
    #[serde(default)]
    namespace: Option<String>,
    #[serde(default)]
    vkernel: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ScopeSpec {
    scope: String,
    #[serde(default)]
    required_trust: Option<String>,
    #[serde(default)]
    default_grants: Vec<String>,
    #[serde(default)]
    execution: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct GrantSpec {
    plugin_id: String,
    service: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct DeleteSpec {
    target_kind: String,
    #[serde(default)]
    scope: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct PluginSpecDoc {
    plugin_id: String,
    #[serde(default)]
    action: Option<String>,
}

enum PlannedResource {
    ScopePolicy {
        vk_id: String,
        name: String,
        namespace: String,
        policy: ScopePolicy,
        spec_hash: String,
    },
    Grant {
        vk_id: String,
        name: String,
        namespace: String,
        plugin_id: String,
        service: String,
        spec_hash: String,
    },
    Delete {
        vk_id: String,
        name: String,
        namespace: String,
        target_kind: String,
        scope: Option<String>,
    },
    Plugin {
        vk_id: String,
        name: String,
        namespace: String,
        plugin_id: String,
        action: String,
        spec_hash: String,
    },
}

impl PlannedResource {
    fn identity(&self) -> (&str, &str, &str, &str) {
        match self {
            PlannedResource::ScopePolicy {
                vk_id,
                name,
                namespace,
                ..
            } => (vk_id, "ScopePolicy", namespace, name),
            PlannedResource::Grant {
                vk_id,
                name,
                namespace,
                ..
            } => (vk_id, "Grant", namespace, name),
            PlannedResource::Delete {
                vk_id,
                name,
                namespace,
                target_kind,
                ..
            } => (vk_id, target_kind.as_str(), namespace, name),
            PlannedResource::Plugin {
                vk_id,
                name,
                namespace,
                ..
            } => (vk_id, "Plugin", namespace, name),
        }
    }

    fn spec_hash(&self) -> Option<&str> {
        match self {
            PlannedResource::ScopePolicy { spec_hash, .. } => Some(spec_hash),
            PlannedResource::Grant { spec_hash, .. } => Some(spec_hash),
            PlannedResource::Plugin { spec_hash, .. } => Some(spec_hash),
            PlannedResource::Delete { .. } => None,
        }
    }
}

/// Result reported to the control caller (and rendered by the CLI).
#[derive(serde::Serialize)]
pub(crate) struct ApplyOutcome {
    pub(crate) dry_run: bool,
    pub(crate) applied: Vec<AppliedItem>,
    pub(crate) pruned: Vec<AppliedItem>,
    pub(crate) unchanged: usize,
}

#[derive(serde::Serialize)]
pub(crate) struct AppliedItem {
    pub(crate) kind: String,
    pub(crate) name: String,
    pub(crate) namespace: String,
    pub(crate) vkernel: String,
    pub(crate) action: String,
}

fn hash_spec(kind: &str, name: &str, spec_json: &serde_json::Value) -> String {
    let canonical = serde_json::json!({ "kind": kind, "name": name, "spec": spec_json });
    let bytes = serde_json::to_vec(&canonical).unwrap_or_default();
    clevis_trust::hex_encode(&clevis_trust::sha256_bytes(&bytes))
}

fn canonical_vkernel(
    kernel: &Kernel,
    doc_vkernel: Option<&str>,
    envelope_vkernel: Option<&str>,
    target_hint: Option<&clevis_kernel_api::VKernelId>,
    namespace: &str,
) -> Result<String, CoreError> {
    let candidate = doc_vkernel
        .map(str::to_string)
        .or_else(|| envelope_vkernel.map(str::to_string))
        .or_else(|| target_hint.map(|id| id.as_str().to_string()))
        .or_else(|| {
            if namespace != "default" {
                Some(namespace.to_string())
            } else {
                None
            }
        });
    match candidate {
        Some(id) => {
            let core = &kernel.core;
            let id = clevis_kernel_api::VKernelId::parse(&id).map_err(|error| {
                CoreError::kernel("DATA_VALIDATION", format!("invalid vkernel id: {error}"))
            })?;
            if core.vk_record(&id).is_none() {
                return Err(CoreError::kernel(
                    "VKERNEL_NOT_FOUND",
                    format!("apply targets unknown v-kernel {id}"),
                ));
            }
            Ok(id.as_str().to_string())
        }
        None => Ok(kernel.current_vkernel()),
    }
}

fn parse_scope_spec(name: &str, spec: &serde_yaml::Value) -> Result<ScopePolicy, CoreError> {
    let parsed: ScopeSpec = serde_yaml::from_value(spec.clone()).map_err(|error| {
        CoreError::kernel(
            "BAD_REQUEST",
            format!("scope policy {name}: invalid spec: {error}"),
        )
    })?;
    let scope = clevis_rpc::canonical_grant_path(&parsed.scope).ok_or_else(|| {
        CoreError::kernel(
            "DATA_VALIDATION",
            format!("scope policy {name}: invalid scope path {}", parsed.scope),
        )
    })?;
    let policy = ScopePolicy {
        scope,
        required_trust: parsed.required_trust,
        default_grants: parsed.default_grants,
        execution: parsed.execution,
    };
    policy.validate().map_err(|message| {
        CoreError::kernel("DATA_VALIDATION", format!("scope policy {name}: {message}"))
    })?;
    Ok(policy)
}

fn parse_documents(
    yaml: &str,
    default_namespace: &str,
    default_vkernel: Option<&str>,
    target_hint: Option<&clevis_kernel_api::VKernelId>,
    kernel: &Kernel,
) -> Result<Vec<PlannedResource>, CoreError> {
    let mut resources = Vec::new();
    for document in serde_yaml::Deserializer::from_str(yaml) {
        let value = serde_yaml::Value::deserialize(document).map_err(|error| {
            CoreError::kernel("BAD_REQUEST", format!("parse yaml document: {error}"))
        })?;
        if value.is_null() {
            continue;
        }
        let doc: ResourceDoc = serde_yaml::from_value(value).map_err(|error| {
            CoreError::kernel("BAD_REQUEST", format!("parse resource document: {error}"))
        })?;
        if doc.api_version != API_VERSION {
            return Err(CoreError::kernel(
                "BAD_REQUEST",
                format!(
                    "unsupported apiVersion: {} (expected {API_VERSION})",
                    doc.api_version
                ),
            ));
        }
        let name = doc.metadata.name.trim().to_string();
        if name.is_empty() {
            return Err(CoreError::kernel("BAD_REQUEST", "metadata.name is empty"));
        }
        let namespace = doc
            .metadata
            .namespace
            .clone()
            .unwrap_or_else(|| default_namespace.to_string());
        let vk_id = canonical_vkernel(
            kernel,
            doc.metadata.vkernel.as_deref(),
            default_vkernel,
            target_hint,
            &namespace,
        )?;
        match doc.kind.as_str() {
            "ScopePolicy" => {
                let policy = parse_scope_spec(&name, &doc.spec)?;
                let policy_json = serde_json::to_value(&policy).map_err(|error| {
                    CoreError::kernel(
                        "BAD_REQUEST",
                        format!("scope policy {name}: encode spec: {error}"),
                    )
                })?;
                resources.push(PlannedResource::ScopePolicy {
                    vk_id,
                    name: name.clone(),
                    namespace,
                    policy,
                    spec_hash: hash_spec("ScopePolicy", &name, &policy_json),
                });
            }
            "Grant" => {
                let grant: GrantSpec =
                    serde_yaml::from_value(doc.spec.clone()).map_err(|error| {
                        CoreError::kernel(
                            "BAD_REQUEST",
                            format!("grant {name}: invalid spec: {error}"),
                        )
                    })?;
                let service =
                    clevis_rpc::canonical_grant_path(&grant.service).ok_or_else(|| {
                        CoreError::kernel(
                            "DATA_VALIDATION",
                            format!("grant {name}: invalid service path {}", grant.service),
                        )
                    })?;
                let grant_json = serde_json::json!({
                    "plugin_id": grant.plugin_id,
                    "service": service,
                });
                resources.push(PlannedResource::Grant {
                    vk_id,
                    name: name.clone(),
                    namespace,
                    plugin_id: grant.plugin_id,
                    service,
                    spec_hash: hash_spec("Grant", &name, &grant_json),
                });
            }
            "Delete" => {
                let delete: DeleteSpec =
                    serde_yaml::from_value(doc.spec.clone()).map_err(|error| {
                        CoreError::kernel(
                            "BAD_REQUEST",
                            format!("delete {name}: invalid spec: {error}"),
                        )
                    })?;
                match delete.target_kind.as_str() {
                    "ScopePolicy" => {}
                    other => {
                        return Err(CoreError::kernel(
                            "BAD_REQUEST",
                            format!("delete {name}: unsupported target kind {other} (use vkernel.revoke for grants)"),
                        ))
                    }
                }
                let scope = match delete
                    .scope
                    .as_deref()
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                {
                    Some(raw) => Some(clevis_rpc::canonical_grant_path(raw).ok_or_else(|| {
                        CoreError::kernel(
                            "DATA_VALIDATION",
                            format!("delete {name}: invalid scope path {raw}"),
                        )
                    })?),
                    None => None,
                };
                resources.push(PlannedResource::Delete {
                    vk_id,
                    name,
                    namespace,
                    target_kind: delete.target_kind,
                    scope,
                });
            }
            "Plugin" => {
                let spec: PluginSpecDoc =
                    serde_yaml::from_value(doc.spec.clone()).map_err(|error| {
                        CoreError::kernel(
                            "BAD_REQUEST",
                            format!("plugin {name}: invalid spec: {error}"),
                        )
                    })?;
                let plugin_id = spec.plugin_id.trim().to_string();
                if plugin_id.is_empty() {
                    return Err(CoreError::kernel(
                        "BAD_REQUEST",
                        format!("plugin {name}: plugin_id is empty"),
                    ));
                }
                let action = spec
                    .action
                    .as_deref()
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .unwrap_or("install")
                    .to_ascii_lowercase();
                if action != "install" && action != "uninstall" {
                    return Err(CoreError::kernel(
                        "BAD_REQUEST",
                        format!("plugin {name}: unsupported action {action} (install|uninstall)"),
                    ));
                }
                let plugin_json = serde_json::json!({
                    "plugin_id": plugin_id,
                    "action": action,
                });
                resources.push(PlannedResource::Plugin {
                    vk_id,
                    name: name.clone(),
                    namespace,
                    plugin_id,
                    action,
                    spec_hash: hash_spec("Plugin", &name, &plugin_json),
                });
            }
            other => {
                return Err(CoreError::kernel(
                    "BAD_REQUEST",
                    format!("unsupported kind: {other}"),
                ))
            }
        }
    }
    if resources.is_empty() {
        return Err(CoreError::kernel(
            "BAD_REQUEST",
            "no resources found in yaml",
        ));
    }
    Ok(resources)
}

pub(crate) fn apply_manifest(
    kernel: &Kernel,
    payload: &[u8],
    _actor: &str,
    target_hint: Option<&clevis_kernel_api::VKernelId>,
) -> Result<Vec<u8>, CoreError> {
    let envelope: ApplyEnvelope = serde_json::from_slice(payload).map_err(|error| {
        CoreError::kernel("BAD_REQUEST", format!("parse apply envelope: {error}"))
    })?;
    let namespace = envelope.namespace.unwrap_or_else(|| "default".into());
    let mut resources = parse_documents(
        &envelope.yaml,
        &namespace,
        envelope.vkernel.as_deref(),
        target_hint,
        kernel,
    )?;
    let control = &kernel.core.control;

    // Resolve every Delete target before any mutation happens too.
    for resource in &mut resources {
        if let PlannedResource::Delete {
            vk_id,
            name,
            namespace,
            scope,
            ..
        } = resource
        {
            if scope.is_none() {
                let target = control
                    .load_applied(vk_id, "ScopePolicy", namespace, name)?
                    .map(|record| record.target)
                    .filter(|target| !target.is_empty())
                    .ok_or_else(|| {
                        CoreError::kernel(
                            "BAD_REQUEST",
                            format!("delete {name}: scope path required (no applied record found)"),
                        )
                    })?;
                *scope = Some(target);
            }
        }
    }

    // Plan phase: every Plugin declaration must pass the same gates
    // install_plugin / uninstall_plugin enforce (resolve, layer, bridge and
    // virtual protection, requirements, and trust against the scopes this
    // manifest leaves in effect) before any mutation is committed.
    for resource in &resources {
        let PlannedResource::Plugin {
            vk_id,
            plugin_id,
            action,
            ..
        } = resource
        else {
            continue;
        };
        let id = clevis_kernel_api::VKernelId::parse(vk_id).map_err(|error| {
            CoreError::kernel("DATA_VALIDATION", format!("invalid vkernel id: {error}"))
        })?;
        if plugin_id == clevis_bridge_protocol::BRIDGE_PLUGIN_ID {
            return Err(CoreError::kernel(
                "PLUGIN_BOOTSTRAPPED",
                "plugin-bridge is kernel-bootstrapped for every v-kernel and cannot be installed or uninstalled",
            ));
        }
        if crate::vkernel::virtual_plugins::is_virtual_plugin_id(&kernel.core, plugin_id) {
            return Err(CoreError::kernel(
                "PLUGIN_VIRTUAL_PROTECTED",
                format!(
                    "plugin {plugin_id} is provisioned automatically by the v-kernel and cannot be installed or uninstalled manually"
                ),
            ));
        }
        if action == "install" {
            let controller = crate::instance::InstanceController::new(kernel);
            let (entry, _revision) = controller.resolve_install_entry(plugin_id)?;
            if entry.layer != Layer::VKernel {
                return Err(CoreError::kernel(
                    "LAYER_MISMATCH",
                    format!(
                        "plugin {plugin_id} declares layer {} and cannot be installed as a v-kernel plugin",
                        entry.layer
                    ),
                ));
            }
            let record = kernel.core.vk_record(&id).ok_or_else(|| {
                CoreError::kernel("VKERNEL_NOT_FOUND", format!("v-kernel {id} does not exist"))
            })?;
            let meta = kernel
                .core
                .meta
                .lock()
                .map_err(|_| CoreError::kernel("KERNEL_BUSY", "kernel meta lock poisoned"))?
                .clone();
            let available = kernel.core.available_kernel_service_versions();
            crate::instance::validate_requirements(
                &entry,
                &record.kernel_services,
                &meta.kernel_services,
                &available,
            )?;
            let pending = pending_scopes_for(&resources, vk_id, control)?;
            check_pending_scope_trust(&entry, &pending)?;
        }
    }

    let manifest_namespaces: BTreeSet<String> = resources
        .iter()
        .map(|resource| resource.identity().2.to_string())
        .collect();
    let mut mutations: Vec<ControlMutation> = Vec::new();
    let mut applied = Vec::new();
    let mut unchanged = 0usize;
    let mut touched: BTreeSet<String> = BTreeSet::new();
    for resource in &resources {
        let (vk_id, kind, ns, name) = resource.identity();
        if matches!(resource, PlannedResource::Plugin { .. }) {
            continue;
        }
        // Idempotence: same spec hash AND the live row still matches.
        if let Some(hash) = resource.spec_hash() {
            if let Some(record) = control.load_applied(vk_id, kind, ns, name)? {
                if record.spec_hash == hash {
                    let live_matches = match resource {
                        PlannedResource::ScopePolicy { policy, .. } => {
                            control.load_scope(vk_id, &policy.scope)?.as_ref() == Some(policy)
                        }
                        _ => true,
                    };
                    if live_matches {
                        unchanged += 1;
                        continue;
                    }
                }
            }
        }
        match resource {
            PlannedResource::ScopePolicy {
                vk_id,
                name,
                namespace,
                policy,
                spec_hash,
            } => {
                mutations.push(ControlMutation::PutScope {
                    vk_id: vk_id.clone(),
                    policy: policy.clone(),
                });
                mutations.push(ControlMutation::PutApplied {
                    vk_id: vk_id.clone(),
                    kind: "ScopePolicy".into(),
                    namespace: namespace.clone(),
                    name: name.clone(),
                    record: AppliedRecord {
                        spec_hash: spec_hash.clone(),
                        applied_at_ms: now_ms(),
                        target: policy.scope.clone(),
                    },
                });
                applied.push(AppliedItem {
                    kind: "ScopePolicy".into(),
                    name: name.clone(),
                    namespace: namespace.clone(),
                    vkernel: vk_id.clone(),
                    action: "applied".into(),
                });
                touched.insert(vk_id.clone());
            }
            PlannedResource::Grant {
                vk_id,
                name,
                namespace,
                plugin_id,
                service,
                spec_hash,
            } => {
                mutations.push(ControlMutation::PutGrant {
                    vk_id: vk_id.clone(),
                    caller: plugin_id.clone(),
                    path: service.clone(),
                });
                mutations.push(ControlMutation::PutApplied {
                    vk_id: vk_id.clone(),
                    kind: "Grant".into(),
                    namespace: namespace.clone(),
                    name: name.clone(),
                    record: AppliedRecord {
                        spec_hash: spec_hash.clone(),
                        applied_at_ms: now_ms(),
                        target: format!("{plugin_id}:{service}"),
                    },
                });
                applied.push(AppliedItem {
                    kind: "Grant".into(),
                    name: name.clone(),
                    namespace: namespace.clone(),
                    vkernel: vk_id.clone(),
                    action: "applied".into(),
                });
            }
            PlannedResource::Delete {
                vk_id,
                name,
                namespace,
                target_kind,
                scope,
            } => {
                let scope = scope.clone().unwrap_or_default();
                mutations.push(ControlMutation::DeleteScope {
                    vk_id: vk_id.clone(),
                    scope: scope.clone(),
                });
                mutations.push(ControlMutation::DeleteApplied {
                    vk_id: vk_id.clone(),
                    kind: "ScopePolicy".into(),
                    namespace: namespace.clone(),
                    name: name.clone(),
                });
                applied.push(AppliedItem {
                    kind: target_kind.clone(),
                    name: name.clone(),
                    namespace: namespace.clone(),
                    vkernel: vk_id.clone(),
                    action: "deleted".into(),
                });
                touched.insert(vk_id.clone());
            }
            PlannedResource::Plugin { .. } => {}
        }
    }
    // Prune: only applied ScopePolicy records of the namespaces that the
    // manifest actually mentions are eligible; declarations in other
    // namespaces are left untouched.
    let mut pruned = Vec::new();
    if envelope.prune {
        let mut targets: BTreeSet<String> = resources
            .iter()
            .map(|resource| resource.identity().0.to_string())
            .collect();
        targets.extend(touched.iter().cloned());
        for vk_id in targets {
            for (kind, ns, name, record) in control.load_applied_for(&vk_id)? {
                if kind != "ScopePolicy" || !manifest_namespaces.contains(&ns) {
                    continue;
                }
                let still_declared = resources.iter().any(|resource| {
                    let (r_vk, r_kind, r_ns, r_name) = resource.identity();
                    r_vk == vk_id && r_kind == "ScopePolicy" && r_ns == ns && r_name == name
                });
                if !still_declared {
                    if !record.target.is_empty() {
                        mutations.push(ControlMutation::DeleteScope {
                            vk_id: vk_id.clone(),
                            scope: record.target.clone(),
                        });
                    }
                    mutations.push(ControlMutation::DeleteApplied {
                        vk_id: vk_id.clone(),
                        kind: "ScopePolicy".into(),
                        namespace: ns.clone(),
                        name: name.clone(),
                    });
                    pruned.push(AppliedItem {
                        kind: "ScopePolicy".into(),
                        name,
                        namespace: ns,
                        vkernel: vk_id.clone(),
                        action: "pruned".into(),
                    });
                    touched.insert(vk_id.clone());
                }
            }
        }
    }
    if !envelope.dry_run {
        // Single transaction: either every mutation lands or none does.
        control.commit_mutations(mutations)?;
        for vk_id in &touched {
            let warnings = kernel.trigger_scope_reconcile(vk_id);
            for warning in warnings {
                eprintln!("{warning}");
            }
        }
    }
    // Plugin kind: declarative install/uninstall through the same
    // InstanceController pipeline as vkernel.install / vkernel.uninstall.
    // Attribute mutations above are already committed and reconciled, so a
    // worker-group scope declared in the same manifest is in effect before
    // the plugin loads.
    let mut plugin_applied: Vec<ControlMutation> = Vec::new();
    for resource in &resources {
        let PlannedResource::Plugin {
            vk_id,
            name,
            namespace,
            plugin_id,
            action,
            spec_hash,
        } = resource
        else {
            continue;
        };
        let id = clevis_kernel_api::VKernelId::parse(vk_id).map_err(|error| {
            CoreError::kernel("DATA_VALIDATION", format!("invalid vkernel id: {error}"))
        })?;
        let installed = kernel
            .core
            .vk_record(&id)
            .map(|record| record.plugins.iter().any(|item| item == plugin_id))
            .unwrap_or(false);
        if action == "uninstall"
            && !installed
            && control
                .load_applied(vk_id, "Plugin", namespace, name)?
                .is_none()
        {
            unchanged += 1;
            continue;
        }
        let satisfied = if action == "install" {
            installed
        } else {
            !installed
        };
        if satisfied {
            if let Some(record) = control.load_applied(vk_id, "Plugin", namespace, name)? {
                if record.spec_hash == *spec_hash {
                    unchanged += 1;
                    continue;
                }
            }
        }
        if !envelope.dry_run {
            if action == "install" {
                kernel.install_plugin(&id, plugin_id)?;
            } else {
                kernel.uninstall_plugin(&id, plugin_id)?;
            }
            plugin_applied.push(ControlMutation::PutApplied {
                vk_id: vk_id.clone(),
                kind: "Plugin".into(),
                namespace: namespace.clone(),
                name: name.clone(),
                record: AppliedRecord {
                    spec_hash: spec_hash.clone(),
                    applied_at_ms: now_ms(),
                    target: plugin_id.clone(),
                },
            });
        }
        applied.push(AppliedItem {
            kind: "Plugin".into(),
            name: name.clone(),
            namespace: namespace.clone(),
            vkernel: vk_id.clone(),
            action: if action == "install" {
                "installed".into()
            } else {
                "uninstalled".into()
            },
        });
    }
    if !envelope.dry_run && !plugin_applied.is_empty() {
        control.commit_mutations(plugin_applied)?;
    }
    let outcome = ApplyOutcome {
        dry_run: envelope.dry_run,
        applied,
        pruned,
        unchanged,
    };
    serde_json::to_vec(&outcome).map_err(|error| CoreError::kernel("ENCODE", error.to_string()))
}

fn pending_scopes_for(
    resources: &[PlannedResource],
    vk_id: &str,
    control: &ControlStore,
) -> Result<std::collections::BTreeMap<String, ScopePolicy>, CoreError> {
    let mut scopes: std::collections::BTreeMap<String, ScopePolicy> = control
        .load_scopes_for(vk_id)?
        .into_iter()
        .map(|policy| (policy.scope.clone(), policy))
        .collect();
    for resource in resources {
        match resource {
            PlannedResource::ScopePolicy {
                vk_id: r_vk,
                policy,
                ..
            } if r_vk == vk_id => {
                scopes.insert(policy.scope.clone(), policy.clone());
            }
            PlannedResource::Delete {
                vk_id: r_vk,
                scope: Some(scope),
                ..
            } if r_vk == vk_id => {
                scopes.remove(scope);
            }
            _ => {}
        }
    }
    Ok(scopes)
}

fn check_pending_scope_trust(
    entry: &super::catalog::CatalogEntry,
    scopes: &std::collections::BTreeMap<String, ScopePolicy>,
) -> Result<(), CoreError> {
    let services: Vec<String> = entry
        .manifest
        .effective_services(None)
        .into_iter()
        .map(|service| service.effective_path)
        .collect();
    for policy in scopes.values() {
        if !services
            .iter()
            .any(|service| clevis_manifest::is_path_within(&policy.scope, service))
        {
            continue;
        }
        let Some(required) = policy.required_trust.as_deref() else {
            continue;
        };
        let allowed = match required {
            "system" => entry.trust_class == "system",
            "trusted" | "untrusted" => true,
            _ => false,
        };
        if !allowed {
            return Err(CoreError::kernel(
                "SCOPE_TRUST_DENIED",
                format!(
                    "plugin {} is covered by scope {} requiring trust {} but its trust class is {}",
                    entry.plugin_id, policy.scope, required, entry.trust_class
                ),
            ));
        }
    }
    Ok(())
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}
