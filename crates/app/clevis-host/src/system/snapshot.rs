use clevis_core::Runtime;
use clevis_manifest::Manifest;
use clevis_rpc::{
    ControlSnapshot, ImportInfo, ManifestMethodInfo, PluginManifestInfo, PluginSnapshot,
    ProvideInfo,
};
use std::collections::{BTreeSet, HashMap};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::adapter::PluginRecord;

pub(super) fn build_snapshot(
    runtime: &Runtime,
    plugins: &HashMap<String, PluginRecord>,
    manifests: &HashMap<String, Manifest>,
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
        let current = status
            .current
            .iter()
            .find(|generation| generation.plugin_id == plugin_id);
        let services = current
            .map(|generation| generation.services.clone())
            .or_else(|| manifest.map(|item| item.service_paths()))
            .unwrap_or_default();
        let path = plugins
            .get(&plugin_id)
            .and_then(|record| record.mount.clone())
            .or_else(|| manifest.and_then(|item| item.plugin.mount.clone()))
            .unwrap_or_else(|| common_service_path(&services));
        let version = manifest
            .map(|item| item.plugin.version.clone())
            .or_else(|| plugins.get(&plugin_id).map(|record| record.version.clone()))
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
        snapshots.push(PluginSnapshot {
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
            manifest: manifest.map(manifest_info),
            grants,
            retired,
        });
    }
    snapshots.sort_by(|left, right| {
        left.path
            .cmp(&right.path)
            .then_with(|| left.plugin_id.cmp(&right.plugin_id))
    });
    Ok(ControlSnapshot {
        backend: "NativeBackend".into(),
        plugins: snapshots,
    })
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

pub(super) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}
