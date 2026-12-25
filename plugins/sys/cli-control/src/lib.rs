#[rustfmt::skip]
#[path = "generated/rpc/mod.rs"]
mod rpc;

use clevis_manifest::Manifest;
use clevis_plugin_sdk::{export_plugin, HostContext, Plugin};
use clevis_rpc::{
    ControlSnapshot, ImportInfo, ManifestMethodInfo, PluginManifestInfo, PluginSnapshot,
    ProvideInfo, ReloadRequest, RpcError, RpcRequest,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap};

#[derive(Debug, Default, Deserialize)]
struct Config {
    #[serde(default)]
    manifests: HashMap<String, String>,
}

#[derive(Debug, Deserialize)]
struct GrantRequest {
    plugin_id: String,
    service: String,
}

#[derive(Debug, Serialize)]
struct GrantResponse {
    ok: bool,
    plugin_id: String,
    service: String,
}

#[derive(Debug, Serialize)]
struct RevokeResponse {
    ok: bool,
    plugin_id: String,
    service: String,
    removed: bool,
}

#[derive(Debug, Deserialize)]
struct ReloadCliRequest {
    plugin_id: String,
    library_path: String,
    manifest_path: String,
}

struct CliControl {
    host: HostContext,
    manifests: HashMap<String, String>,
}

impl Plugin for CliControl {
    const INTERFACE_HASH: u64 = rpc::INTERFACE_HASH;
    const STATE_SCHEMA: u32 = rpc::STATE_SCHEMA;
    const CAPABILITIES: u64 = clevis_plugin_sdk::clevis_abi::CAP_SYNC;

    fn new(host: HostContext, config: &[u8]) -> Result<Self, RpcError> {
        let config: Config = if config.is_empty() {
            Config::default()
        } else {
            serde_json::from_slice(config)
                .map_err(|e| RpcError::new("CONFIG", format!("invalid cli-control config: {e}")))?
        };
        Ok(Self {
            host,
            manifests: config.manifests,
        })
    }

    fn invoke(&mut self, request: RpcRequest) -> Result<Vec<u8>, RpcError> {
        match (request.service.as_str(), request.method.as_str()) {
            ("/system/cli/grant", "grant") => {
                let grant: GrantRequest = serde_json::from_slice(&request.payload)
                    .map_err(|e| RpcError::new("BAD_REQUEST", e.to_string()))?;
                self.host
                    .grant(&grant.plugin_id, &grant.service)
                    .map_err(|e| RpcError::new("GRANT", e.to_string()))?;
                let response = GrantResponse {
                    ok: true,
                    plugin_id: grant.plugin_id,
                    service: grant.service,
                };
                serde_json::to_vec(&response).map_err(|e| RpcError::new("ENCODE", e.to_string()))
            }
            ("/system/cli/revoke", "revoke") => {
                let grant: GrantRequest = serde_json::from_slice(&request.payload)
                    .map_err(|e| RpcError::new("BAD_REQUEST", e.to_string()))?;
                let removed = self
                    .host
                    .revoke(&grant.plugin_id, &grant.service)
                    .map_err(|e| RpcError::new("REVOKE", e.to_string()))?;
                let response = RevokeResponse {
                    ok: true,
                    plugin_id: grant.plugin_id,
                    service: grant.service,
                    removed,
                };
                serde_json::to_vec(&response).map_err(|e| RpcError::new("ENCODE", e.to_string()))
            }
            ("/system/cli/reload", "reload") => {
                let request: ReloadCliRequest = serde_json::from_slice(&request.payload)
                    .map_err(|e| RpcError::new("BAD_REQUEST", e.to_string()))?;
                let manifest = Manifest::load(&request.manifest_path)
                    .map_err(|e| RpcError::new("MANIFEST", e.to_string()))?;
                if manifest.plugin.id != request.plugin_id {
                    return Err(RpcError::new(
                        "BAD_REQUEST",
                        "plugin id does not match manifest",
                    ));
                }
                let mounts = self.host.plugin_mounts().unwrap_or_default();
                let override_mount = mounts.get(&request.plugin_id).cloned();
                let effective = manifest.effective_services(override_mount.as_deref());
                let interfaces =
                    clevis_rpc::interface_catalog(&manifest, override_mount.as_deref());
                let services: Vec<String> = effective
                    .iter()
                    .map(|item| item.effective_path.clone())
                    .collect();
                let logical_services: Vec<String> = effective
                    .iter()
                    .map(|item| item.logical_path.clone())
                    .collect();
                let mount = override_mount.or_else(|| manifest.plugin.mount.clone());
                let system = mount
                    .as_deref()
                    .map(|value| value == "/system" || value.starts_with("/system/"))
                    .unwrap_or(false);
                let report = self
                    .host
                    .reload(ReloadRequest {
                        plugin_id: manifest.plugin.id.clone(),
                        services,
                        logical_services,
                        imports: Some(
                            manifest
                                .imports
                                .iter()
                                .map(|item| item.path.clone())
                                .collect(),
                        ),
                        interfaces,
                        library_path: request.library_path,
                        config: Vec::new(),
                        version: manifest.plugin.version.clone(),
                        declared_mount: manifest.plugin.mount.clone(),
                        mount,
                        interface_hash: manifest.interface_hash(),
                        state_schema: manifest.plugin.state_schema,
                        priority: manifest.plugin.priority,
                        concurrency: manifest.plugin.concurrency,
                        system,
                        backend: manifest.plugin.backend.clone(),
                    })
                    .map_err(|e| RpcError::new("RELOAD", e.to_string()))?;
                self.manifests
                    .insert(manifest.plugin.id.clone(), request.manifest_path.clone());
                serde_json::to_vec(&report).map_err(|e| RpcError::new("ENCODE", e.to_string()))
            }
            ("/system/cli/snapshot", "snapshot") => {
                let snapshot = self.snapshot()?;
                serde_json::to_vec(&snapshot).map_err(|e| RpcError::new("ENCODE", e.to_string()))
            }
            ("/system/cli/status", "status") => {
                let status = self
                    .host
                    .status()
                    .map_err(|e| RpcError::new("STATUS", e.to_string()))?;
                serde_json::to_vec(&status).map_err(|e| RpcError::new("ENCODE", e.to_string()))
            }
            _ => Err(RpcError::new("NOT_FOUND", "unknown cli control method")),
        }
    }
}

impl CliControl {
    fn snapshot(&self) -> Result<ControlSnapshot, RpcError> {
        let status = self
            .host
            .status()
            .map_err(|e| RpcError::new("STATUS", e.to_string()))?;
        let permissions = self
            .host
            .permissions()
            .map_err(|e| RpcError::new("PERMISSIONS", e.to_string()))?;
        let mount_overrides = self
            .host
            .plugin_mounts()
            .map_err(|e| RpcError::new("MOUNTS", e.to_string()))?;
        let mut plugin_ids: BTreeSet<String> = status
            .current
            .iter()
            .map(|generation| generation.plugin_id.clone())
            .collect();
        plugin_ids.extend(self.manifests.keys().cloned());
        let mut manifests: HashMap<String, Manifest> = HashMap::new();
        for plugin_id in &plugin_ids {
            if let Some(path) = self.manifests.get(plugin_id) {
                let manifest = Manifest::load(path)
                    .map_err(|e| RpcError::new("MANIFEST", format!("{plugin_id}: {e}")))?;
                manifests.insert(plugin_id.clone(), manifest);
            }
        }
        let active_ids: std::collections::HashSet<String> = status
            .current
            .iter()
            .map(|generation| generation.plugin_id.clone())
            .collect();
        let loadable_ids: std::collections::HashSet<String> = manifests.keys().cloned().collect();
        let resolution = clevis_rpc::resolve_dependencies(&manifests, &loadable_ids, &active_ids);

        let mut plugins = Vec::new();
        for plugin_id in plugin_ids {
            let manifest = manifests.get(&plugin_id).cloned();
            let current = status
                .current
                .iter()
                .find(|generation| generation.plugin_id == plugin_id);
            let override_mount = mount_overrides.get(&plugin_id).cloned();
            let services = current
                .map(|generation| generation.services.clone())
                .or_else(|| {
                    manifest.as_ref().map(|item| {
                        item.effective_services(override_mount.as_deref())
                            .into_iter()
                            .map(|service| service.effective_path)
                            .collect()
                    })
                })
                .unwrap_or_default();
            let declared_mount = manifest.as_ref().and_then(|item| item.plugin.mount.clone());
            let path = override_mount
                .clone()
                .or_else(|| declared_mount.clone())
                .unwrap_or_else(|| common_service_path(&services));
            let version = current
                .map(|generation| generation.version.clone())
                .filter(|value| !value.is_empty())
                .or_else(|| manifest.as_ref().map(|item| item.plugin.version.clone()))
                .unwrap_or_else(|| "unknown".into());
            let retired = status
                .retired
                .iter()
                .filter(|generation| generation.plugin_id == plugin_id)
                .cloned()
                .collect();
            let mut grants = permissions
                .grants
                .get(&plugin_id)
                .cloned()
                .unwrap_or_default();
            grants.sort();
            plugins.push(PluginSnapshot {
                plugin_id: plugin_id.clone(),
                version,
                path,
                generation: current.map(|generation| generation.id).unwrap_or_default(),
                state: current
                    .map(|generation| generation.state.clone())
                    .unwrap_or_else(|| {
                        if resolution.pending.contains(&plugin_id) {
                            "pending".into()
                        } else {
                            "missing".into()
                        }
                    }),
                active_calls: current
                    .map(|generation| generation.active_calls)
                    .unwrap_or_default(),
                services,
                manifest: manifest.as_ref().map(manifest_info),
                effective_grants: grants.clone(),
                grants,
                inherited_grants: Vec::new(),
                retired,
                trust_class: current
                    .map(|generation| generation.trust_class.clone())
                    .unwrap_or_else(|| "ordinary".into()),
                enabled: true,
                auto_load: true,
                artifact_hash: current
                    .map(|generation| generation.artifact_hash.clone())
                    .unwrap_or_default(),
                library_path: String::new(),
                manifest_path: self.manifests.get(&plugin_id).cloned().unwrap_or_default(),
                state_schema: current
                    .map(|generation| generation.state_schema)
                    .or_else(|| manifest.as_ref().map(|item| item.plugin.state_schema))
                    .unwrap_or(1),
                priority: current
                    .map(|generation| generation.priority)
                    .or_else(|| manifest.as_ref().map(|item| item.plugin.priority))
                    .unwrap_or(0),
                declared_mount,
                dependencies: resolution
                    .plugins
                    .get(&plugin_id)
                    .cloned()
                    .unwrap_or_default(),
            });
        }
        plugins.sort_by(|left, right| {
            left.path
                .cmp(&right.path)
                .then_with(|| left.plugin_id.cmp(&right.plugin_id))
        });
        Ok(ControlSnapshot {
            backend: "NativeBackend".into(),
            plugins,
            scope_policies: Vec::new(),
            snapshot_seq: 0,
        })
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merges_service_paths_into_plugin_path() {
        assert_eq!(common_service_path(&["/demo/a".into()]), "/demo/a");
        assert_eq!(
            common_service_path(&[
                "/system/cli/grant".into(),
                "/system/cli/revoke".into(),
                "/system/cli/reload".into(),
                "/system/cli/status".into(),
                "/system/cli/snapshot".into(),
            ]),
            "/system/cli"
        );
        assert_eq!(
            common_service_path(&["/demo/a".into(), "/system/status".into()]),
            "/"
        );
    }
}

export_plugin!(CliControl, "cli-control", "0.1.0");
