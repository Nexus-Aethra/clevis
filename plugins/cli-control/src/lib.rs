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
                let report = self
                    .host
                    .reload(ReloadRequest {
                        services: manifest.service_paths(),
                        plugin_id: manifest.plugin.id.clone(),
                        library_path: request.library_path,
                        config: Vec::new(),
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

        let mut plugins = Vec::new();
        for plugin_id in plugin_ids {
            let manifest = self
                .manifests
                .get(&plugin_id)
                .map(|path| {
                    Manifest::load(path)
                        .map_err(|e| RpcError::new("MANIFEST", format!("{plugin_id}: {e}")))
                })
                .transpose()?;
            let current = status
                .current
                .iter()
                .find(|generation| generation.plugin_id == plugin_id);
            let services = current
                .map(|generation| generation.services.clone())
                .or_else(|| manifest.as_ref().map(|item| item.service_paths()))
                .unwrap_or_default();
            let path = mount_overrides
                .get(&plugin_id)
                .cloned()
                .or_else(|| {
                    manifest
                        .as_ref()
                        .and_then(|manifest| manifest.plugin.mount.clone())
                })
                .unwrap_or_else(|| common_service_path(&services));
            let version = manifest
                .as_ref()
                .map(|item| item.plugin.version.clone())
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
                plugin_id,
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
                manifest: manifest.as_ref().map(manifest_info),
                grants,
                retired,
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
        })
    }
}

fn manifest_info(manifest: &Manifest) -> PluginManifestInfo {
    PluginManifestInfo {
        plugin_id: manifest.plugin.id.clone(),
        version: manifest.plugin.version.clone(),
        imports: manifest
            .imports
            .iter()
            .map(|item| ImportInfo {
                path: item.path.clone(),
                version: item.version,
                methods: item.methods.clone(),
            })
            .collect(),
        provides: manifest
            .provides
            .iter()
            .map(|item| ProvideInfo {
                path: item.path.clone(),
                version: item.version,
                methods: item
                    .methods
                    .iter()
                    .map(|method| ManifestMethodInfo {
                        name: method.name.clone(),
                        input: method.input.clone(),
                        output: method.output.clone(),
                    })
                    .collect(),
            })
            .collect(),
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

export_plugin!(CliControl);
