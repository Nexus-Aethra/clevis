//! Compatibility snapshot used by the legacy Core UI (Library + dependency
//! graph + inspector/activity) while the data source is the kernel/v-kernel
//! control plane rather than the retired HostSystem runtime.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use super::Kernel;
use crate::CoreError;
use clevis_kernel_api::VKernelId;
use clevis_manifest::Manifest;
use clevis_rpc::{
    resolve_dependencies, ControlSnapshot, ImportInfo, ManifestMethodInfo, PluginManifestInfo,
    PluginSnapshot, ProvideInfo, VKernelPluginNode,
};

pub(crate) fn build_snapshot(
    kernel: &Kernel,
    target: Option<&VKernelId>,
) -> Result<Vec<u8>, CoreError> {
    let meta = kernel
        .core
        .meta
        .lock()
        .map_err(|_| CoreError::kernel("KERNEL_BUSY", "kernel meta lock poisoned"))?;
    let _ = meta.format_version;
    drop(meta);

    let info = target.and_then(|id| kernel.vkernel_info(id).ok());
    let tree = target.and_then(|id| kernel.plugin_tree(id).ok());
    let running = info.as_ref().map(|info| info.running).unwrap_or(false);
    let enabled_plugins: BTreeSet<String> = info
        .as_ref()
        .map(|info| info.plugins.iter().cloned().collect())
        .unwrap_or_default();

    let tree_nodes: BTreeMap<String, VKernelPluginNode> = tree
        .as_ref()
        .map(|tree| {
            tree.plugins
                .iter()
                .map(|node| (node.id.clone(), node.clone()))
                .collect()
        })
        .unwrap_or_default();

    let catalog = kernel
        .core
        .catalog
        .read()
        .map_err(|_| CoreError::kernel("KERNEL_BUSY", "kernel catalog lock poisoned"))?;

    let entries: BTreeMap<String, &super::catalog::CatalogEntry> = catalog
        .entries
        .values()
        .map(|entry| (entry.plugin_id.clone(), entry))
        .collect();

    let mut display_ids: BTreeSet<String> = catalog
        .entries
        .values()
        .filter(|entry| entry.layer == clevis_manifest::Layer::VKernel)
        .map(|entry| entry.plugin_id.clone())
        .collect();
    display_ids.extend(tree_nodes.keys().cloned());

    let manifests: HashMap<String, Manifest> = entries
        .iter()
        .map(|(id, entry)| (id.clone(), entry.manifest.clone()))
        .collect();
    let loadable: HashSet<String> = display_ids.iter().cloned().collect();

    let mut snapshots = Vec::new();
    let mut active: HashSet<String> = HashSet::new();
    for plugin_id in &display_ids {
        let tree_node = tree_nodes.get(plugin_id);
        let enabled = match tree_node {
            Some(node) => matches!(node.state.as_str(), "loaded" | "selected"),
            None => enabled_plugins.contains(plugin_id) || plugin_id == "plugin-bridge",
        };
        if enabled {
            active.insert(plugin_id.clone());
        }
        let entry = entries.get(plugin_id).copied();
        let (
            version,
            path,
            trust_class,
            library_path,
            artifact_hash,
            manifest,
            services,
            state_schema,
            priority,
        ) = match entry {
            Some(entry) => {
                let mount = tree_node
                    .map(|node| node.mount.trim().to_string())
                    .filter(|mount| !mount.is_empty())
                    .or_else(|| entry.manifest.plugin.mount.clone())
                    .unwrap_or_default();
                (
                    entry.manifest.plugin.version.clone(),
                    mount,
                    entry.trust_class.clone(),
                    entry
                        .library_path
                        .as_ref()
                        .map(|path| path.display().to_string())
                        .unwrap_or_default(),
                    entry.artifact_sha256.clone().unwrap_or_default(),
                    Some(manifest_info(&entry.manifest)),
                    entry
                        .manifest
                        .effective_services(None)
                        .into_iter()
                        .map(|service| service.effective_path)
                        .collect::<Vec<_>>(),
                    entry.manifest.plugin.state_schema,
                    entry.manifest.plugin.priority,
                )
            }
            None => {
                let node = tree_node.cloned().unwrap_or(VKernelPluginNode {
                    id: plugin_id.clone(),
                    mount: String::new(),
                    layer: "v-kernel".into(),
                    trust_class: "ordinary".into(),
                    state: "available".into(),
                    pinned: false,
                    origin: "virtual".into(),
                    backing: "kernel".into(),
                });
                (
                    "unknown".into(),
                    node.mount.clone(),
                    node.trust_class.clone(),
                    String::new(),
                    String::new(),
                    None,
                    Vec::new(),
                    1,
                    0,
                )
            }
        };
        let state = if !enabled {
            "available".to_string()
        } else if tree_node.map(|node| node.state.as_str()) == Some("selected") && !running {
            "installed".to_string()
        } else if running {
            "loaded".to_string()
        } else {
            "installed".to_string()
        };
        let declared_mount = if path.trim().is_empty() {
            None
        } else {
            Some(path.clone())
        };
        snapshots.push(PluginSnapshot {
            plugin_id: plugin_id.clone(),
            version,
            path,
            generation: 1,
            state,
            active_calls: 0,
            services,
            manifest,
            grants: Vec::new(),
            inherited_grants: Vec::new(),
            effective_grants: Vec::new(),
            retired: Vec::new(),
            trust_class,
            enabled,
            auto_load: false,
            artifact_hash,
            library_path,
            manifest_path: String::new(),
            state_schema,
            priority,
            declared_mount,
            dependencies: Default::default(),
        });
    }

    let resolution = resolve_dependencies(&manifests, &loadable, &active);
    for snapshot in &mut snapshots {
        if let Some(dependencies) = resolution.plugins.get(&snapshot.plugin_id) {
            snapshot.dependencies = dependencies.clone();
        }
    }
    snapshots.sort_by(|left, right| {
        left.path
            .cmp(&right.path)
            .then_with(|| left.plugin_id.cmp(&right.plugin_id))
    });
    serde_json::to_vec(&ControlSnapshot {
        backend: "kernel".into(),
        plugins: snapshots,
        scope_policies: Vec::new(),
        snapshot_seq: 0,
    })
    .map_err(|error| CoreError::kernel("ENCODE", error.to_string()))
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
