//! Pure mount-path grouping for the Core page plugin tree.

use clevis_rpc::VKernelPluginNode;
use std::collections::BTreeMap;

#[derive(Default)]
pub(super) struct PluginTreeGroup<'a> {
    pub(super) path: String,
    pub(super) groups: BTreeMap<String, PluginTreeGroup<'a>>,
    pub(super) plugins: Vec<&'a VKernelPluginNode>,
}

pub(super) fn build_plugin_tree<'a>(plugins: &[&'a VKernelPluginNode]) -> PluginTreeGroup<'a> {
    let mut root = PluginTreeGroup::default();
    for plugin in plugins {
        let segments: Vec<&str> = plugin
            .mount
            .trim()
            .split('/')
            .filter(|segment| !segment.is_empty())
            .collect();
        if segments.is_empty() {
            root.plugins.push(plugin);
            continue;
        }
        let mut node = &mut root;
        let mut prefix = String::new();
        for segment in segments {
            prefix.push('/');
            prefix.push_str(segment);
            let path = prefix.clone();
            node = node
                .groups
                .entry(segment.to_string())
                .or_insert_with(|| PluginTreeGroup {
                    path,
                    ..Default::default()
                });
        }
        node.plugins.push(plugin);
    }
    root
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(id: &str, mount: &str) -> VKernelPluginNode {
        VKernelPluginNode {
            id: id.into(),
            mount: mount.into(),
            layer: "v-kernel".into(),
            trust_class: "ordinary".into(),
            state: "loaded".into(),
            pinned: true,
        }
    }

    #[test]
    fn groups_nested_mounts_and_roots() {
        let empty = node("root-plugin", "");
        let storage = node("storage", "/common/storage");
        let nested = node("nested", "/common/storage/extra");
        let demo = node("vkernel", "/demo/vkernel");
        let tree = build_plugin_tree(&[&empty, &storage, &nested, &demo]);
        assert_eq!(tree.plugins.len(), 1);
        assert_eq!(tree.plugins[0].id, "root-plugin");
        let common = tree.groups.get("common").unwrap();
        assert_eq!(common.path, "/common");
        let storage_group = common.groups.get("storage").unwrap();
        assert_eq!(storage_group.path, "/common/storage");
        assert_eq!(storage_group.plugins.len(), 1);
        assert_eq!(storage_group.plugins[0].id, "storage");
        let extra = storage_group.groups.get("extra").unwrap();
        assert_eq!(extra.path, "/common/storage/extra");
        assert_eq!(extra.plugins[0].id, "nested");
        assert_eq!(
            tree.groups["demo"].groups["vkernel"].plugins[0].id,
            "vkernel"
        );
    }
}
