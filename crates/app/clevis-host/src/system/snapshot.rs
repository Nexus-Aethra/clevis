use clevis_core::Runtime;
use clevis_manifest::Manifest;
use clevis_rpc::{
    ControlSnapshot, ImportInfo, ManifestMethodInfo, PluginManifestInfo, PluginSnapshot,
    ProvideInfo, ScopePolicyInfo, TRUST_ORDINARY,
};
use std::collections::{BTreeSet, HashMap};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::adapter::PluginRecord;

pub(super) fn build_snapshot(
    runtime: &Runtime,
    plugins: &HashMap<String, PluginRecord>,
    manifests: &HashMap<String, Manifest>,
    scope_policies: &HashMap<String, ScopePolicyInfo>,
) -> Result<ControlSnapshot, String> {
    let status = runtime.status().map_err(|e| e.to_string())?;
    let permissions = runtime.permissions();
    let mut plugin_ids: BTreeSet<String> = status
        .current
        .iter()
        .map(|generation| generation.plugin_id.clone())
        .collect();
    plugin_ids.extend(plugins.keys().cloned());

    let mut snapshots = Vec::new();
    for plugin_id in plugin_ids {
        let manifest = manifests.get(&plugin_id);
        let record = plugins.get(&plugin_id);
        let current = status
            .current
            .iter()
            .find(|generation| generation.plugin_id == plugin_id);
        let declared_mount = manifest
            .and_then(|item| item.plugin.mount.clone())
            .or_else(|| record.and_then(|item| item.declared_mount.clone()));
        let mount_override = record.and_then(|item| item.mount.clone());
        let services = current
            .map(|generation| generation.services.clone())
            .or_else(|| {
                manifest.map(|item| {
                    item.effective_services(mount_override.as_deref())
                        .into_iter()
                        .map(|service| service.effective_path)
                        .collect()
                })
            })
            .unwrap_or_default();
        let path = mount_override
            .clone()
            .or_else(|| manifest.and_then(|item| item.plugin.mount.clone()))
            .unwrap_or_else(|| common_service_path(&services));
        let version = current
            .map(|generation| generation.version.clone())
            .filter(|value| !value.is_empty())
            .or_else(|| record.map(|item| item.version.clone()))
            .or_else(|| manifest.map(|item| item.plugin.version.clone()))
            .unwrap_or_else(|| "unknown".into());
        let retired = status
            .retired
            .iter()
            .filter(|generation| generation.plugin_id == plugin_id)
            .cloned()
            .collect();
        let grants = permissions.direct_grants(&plugin_id);
        let mut inherited_grants = runtime.inherited_grants(&plugin_id);
        inherited_grants.sort();
        inherited_grants.dedup();
        let mut effective_grants: Vec<String> = grants
            .iter()
            .chain(inherited_grants.iter())
            .cloned()
            .collect();
        effective_grants.sort();
        effective_grants.dedup();
        let trust_class = record
            .map(|item| item.trust_class.clone())
            .unwrap_or_else(|| TRUST_ORDINARY.into());
        snapshots.push(PluginSnapshot {
            plugin_id: plugin_id.clone(),
            version,
            path,
            generation: current.map(|generation| generation.id).unwrap_or_default(),
            state: current
                .map(|generation| generation.state.clone())
                .unwrap_or_else(|| "missing".into()),
            active_calls: current
                .map(|generation| generation.active_calls)
                .unwrap_or_default(),
            services,
            manifest: manifest.map(manifest_info),
            grants,
            inherited_grants,
            effective_grants,
            retired,
            trust_class,
            enabled: record.map(|item| item.enabled).unwrap_or(false),
            auto_load: record.map(|item| item.auto_load).unwrap_or(false),
            artifact_hash: current
                .map(|generation| generation.artifact_hash.clone())
                .or_else(|| record.map(|item| item.artifact_hash.clone()))
                .unwrap_or_default(),
            library_path: record
                .map(|item| item.library_path.clone())
                .unwrap_or_default(),
            manifest_path: record
                .map(|item| item.manifest_path.clone())
                .unwrap_or_default(),
            state_schema: current
                .map(|generation| generation.state_schema)
                .or_else(|| record.map(|item| item.state_schema))
                .or_else(|| manifest.map(|item| item.plugin.state_schema))
                .unwrap_or(1),
            priority: current
                .map(|generation| generation.priority)
                .or_else(|| record.map(|item| item.priority))
                .or_else(|| manifest.map(|item| item.plugin.priority))
                .unwrap_or(0),
            declared_mount,
        });
    }
    snapshots.sort_by(|left, right| {
        left.path
            .cmp(&right.path)
            .then_with(|| left.plugin_id.cmp(&right.plugin_id))
    });
    let mut policies: Vec<ScopePolicyInfo> = scope_policies.values().cloned().collect();
    policies.sort_by(|left, right| left.scope.cmp(&right.scope));
    Ok(ControlSnapshot {
        backend: "NativeBackend".into(),
        plugins: snapshots,
        scope_policies: policies,
        snapshot_seq: 0,
    })
}

fn manifest_info(manifest: &Manifest) -> PluginManifestInfo {
    PluginManifestInfo {
        plugin_id: manifest.plugin.id.clone(),
        version: manifest.plugin.version.clone(),
        description: manifest.plugin.description.clone(),
        imports: manifest
            .imports
            .iter()
            .map(|item| ImportInfo {
                path: item.path.clone(),
                version: item.version,
                description: item.description.clone(),
                methods: item.methods.clone(),
                optional: item.optional,
            })
            .collect(),
        provides: manifest
            .provides
            .iter()
            .map(|item| ProvideInfo {
                path: item.path.clone(),
                version: item.version,
                description: item.description.clone(),
                methods: item
                    .methods
                    .iter()
                    .map(|method| ManifestMethodInfo {
                        name: method.name.clone(),
                        input: method.input.clone(),
                        output: method.output.clone(),
                        kind: method.kind.as_str().into(),
                    })
                    .collect(),
            })
            .collect(),
        mount: manifest.plugin.mount.clone(),
        state_schema: manifest.plugin.state_schema,
        priority: manifest.plugin.priority,
        concurrency: manifest.plugin.concurrency,
        backend: manifest.plugin.backend.clone(),
        interface_hash: format!("{:016x}", manifest.interface_hash()),
    }
}

fn common_service_path(services: &[String]) -> String {
    let Some(first) = services.first() else {
        return "/".into();
    };
    let mut common: Vec<&str> = first
        .split('/')
        .filter(|segment| !segment.is_empty())
        .collect();
    for service in services.iter().skip(1) {
        let segments: Vec<&str> = service
            .split('/')
            .filter(|segment| !segment.is_empty())
            .collect();
        let mut length = 0;
        while length < common.len() && length < segments.len() && common[length] == segments[length]
        {
            length += 1;
        }
        common.truncate(length);
    }
    if common.is_empty() {
        "/".into()
    } else {
        format!("/{}", common.join("/"))
    }
}

pub(crate) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}
