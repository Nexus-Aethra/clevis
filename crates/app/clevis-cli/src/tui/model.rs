use clevis_rpc::{
    ControlSnapshot, GenerationInfo, ManifestMethodInfo, PluginSnapshot, ScopePolicyInfo,
};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeKind {
    Root,
    Directory,
    Plugin,
    Interface,
    Method,
}

impl NodeKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Root => "root",
            Self::Directory => "dir",
            Self::Plugin => "plugin",
            Self::Interface => "interface",
            Self::Method => "method",
        }
    }

    fn rank(self) -> u8 {
        match self {
            Self::Root => 0,
            Self::Directory => 0,
            Self::Plugin => 1,
            Self::Interface => 2,
            Self::Method => 3,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Node {
    pub key: String,
    pub parent: Option<String>,
    pub children: Vec<String>,
    pub kind: NodeKind,
    pub path: String,
    pub label: String,
    pub plugin_id: Option<String>,
    pub service: Option<String>,
    pub method: Option<ManifestMethodInfo>,
    pub generation: Option<GenerationInfo>,
    pub grants: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct TreeRow {
    pub key: String,
    pub depth: usize,
}

#[derive(Debug, Clone, Default)]
pub struct Model {
    pub nodes: BTreeMap<String, Node>,
    pub roots: Vec<String>,
    pub plugins: Vec<PluginSnapshot>,
    pub backend: String,
    pub scope_policies: Vec<ScopePolicyInfo>,
}

impl Model {
    pub fn from_snapshot(snapshot: &ControlSnapshot) -> Self {
        let mut model = Self {
            nodes: BTreeMap::new(),
            roots: vec!["/".into()],
            plugins: snapshot.plugins.clone(),
            backend: snapshot.backend.clone(),
            scope_policies: snapshot.scope_policies.clone(),
        };
        model.nodes.insert(
            "/".into(),
            Node {
                key: "/".into(),
                parent: None,
                children: Vec::new(),
                kind: NodeKind::Root,
                path: "/".into(),
                label: "/".into(),
                plugin_id: None,
                service: None,
                method: None,
                generation: None,
                grants: Vec::new(),
            },
        );

        let mut plugins = snapshot.plugins.clone();
        plugins.sort_by(|left, right| {
            left.path
                .cmp(&right.path)
                .then_with(|| left.plugin_id.cmp(&right.plugin_id))
        });
        for plugin in plugins {
            add_plugin(&mut model, plugin);
        }
        sort_children(&mut model);
        model
    }

    pub fn node(&self, key: &str) -> Option<&Node> {
        self.nodes.get(key)
    }

    pub fn focused_tree(&self, selected: &str) -> Vec<TreeRow> {
        let Some(node) = self.node(selected) else {
            return Vec::new();
        };
        let current_layer = node
            .parent
            .as_ref()
            .and_then(|parent| self.node(parent))
            .map(|parent| parent.children.clone())
            .unwrap_or_else(|| self.roots.clone());

        if !node.children.is_empty() {
            let mut rows = Vec::new();
            self.append_focused_branch(&mut rows, &current_layer, 0, selected, &node.children);
            return rows;
        }

        if let Some(parent_key) = &node.parent {
            let parent = &self.nodes[parent_key];
            let parent_layer = parent
                .parent
                .as_ref()
                .and_then(|grandparent| self.node(grandparent))
                .map(|grandparent| grandparent.children.clone())
                .unwrap_or_else(|| self.roots.clone());
            let mut rows = Vec::new();
            self.append_focused_branch(&mut rows, &parent_layer, 0, parent_key, &current_layer);
            return rows;
        }

        Vec::new()
    }

    fn append_focused_branch(
        &self,
        rows: &mut Vec<TreeRow>,
        layer: &[String],
        depth: usize,
        open_key: &str,
        children: &[String],
    ) {
        for key in layer {
            rows.push(TreeRow {
                key: key.clone(),
                depth,
            });
            if key == open_key {
                self.append_descendants(rows, children, depth + 1, FOCUSED_CHILD_LAYERS);
            }
        }
    }

    fn append_descendants(
        &self,
        rows: &mut Vec<TreeRow>,
        keys: &[String],
        depth: usize,
        remaining_layers: usize,
    ) {
        for key in keys {
            rows.push(TreeRow {
                key: key.clone(),
                depth,
            });
            if remaining_layers > 1 {
                if let Some(node) = self.nodes.get(key) {
                    self.append_descendants(rows, &node.children, depth + 1, remaining_layers - 1);
                }
            }
        }
    }

    pub fn breadcrumb(&self, selected: &str) -> String {
        let mut parts = Vec::new();
        let mut current = Some(selected.to_string());
        while let Some(key) = current {
            let Some(node) = self.node(&key) else {
                break;
            };
            match node.kind {
                NodeKind::Root => {}
                NodeKind::Directory => parts.push(node.label.clone()),
                NodeKind::Plugin => parts.push(
                    node.path
                        .rsplit('/')
                        .next()
                        .unwrap_or(&node.label)
                        .to_string(),
                ),
                NodeKind::Interface | NodeKind::Method => parts.push(node.label.clone()),
            }
            current = node.parent.clone();
        }
        parts.reverse();
        if parts.is_empty() {
            "/".into()
        } else {
            format!("/{}", parts.join("/"))
        }
    }

    pub fn search_tree(&self, query: &str) -> Vec<TreeRow> {
        self.visible_list(query)
            .into_iter()
            .map(|key| TreeRow { key, depth: 0 })
            .collect()
    }

    pub fn visible_list(&self, query: &str) -> Vec<String> {
        let mut keys: Vec<String> = self
            .nodes
            .iter()
            .filter(|(_, node)| node.kind != NodeKind::Root)
            .filter(|(_, node)| query.trim().is_empty() || node_matches(query, node))
            .map(|(key, _)| key.clone())
            .collect();
        keys.sort_by(|left, right| {
            let left_node = &self.nodes[left];
            let right_node = &self.nodes[right];
            left_node
                .path
                .cmp(&right_node.path)
                .then_with(|| left_node.kind.rank().cmp(&right_node.kind.rank()))
                .then_with(|| left_node.label.cmp(&right_node.label))
        });
        keys
    }

    pub fn scope_policy(&self, path: &str) -> Option<&ScopePolicyInfo> {
        self.scope_policies
            .iter()
            .find(|policy| policy.scope == path)
    }

    /// Callers whose effective grants intersect the selected node subtree.
    pub fn grants_in_subtree(&self, node_path: &str) -> Vec<(String, String)> {
        let mut matches = Vec::new();
        for plugin in &self.plugins {
            for grant in &plugin.effective_grants {
                let covers_node = clevis_rpc::service_matches_grant(grant, node_path);
                let inside_node = clevis_manifest::is_path_within(node_path, grant);
                if covers_node || inside_node {
                    matches.push((plugin.plugin_id.clone(), grant.clone()));
                }
            }
        }
        matches.sort();
        matches.dedup();
        matches
    }

    pub fn plugin_for(&self, plugin_id: &str) -> Option<&PluginSnapshot> {
        self.plugins
            .iter()
            .find(|plugin| plugin.plugin_id == plugin_id)
    }
}

fn add_plugin(model: &mut Model, plugin: PluginSnapshot) {
    let parent_path = parent_path(&plugin.path);
    let parent = ensure_directory(model, &parent_path);
    let key = format!("plugin:{}", plugin.plugin_id);
    let generation = GenerationInfo {
        id: plugin.generation,
        plugin_id: plugin.plugin_id.clone(),
        version: plugin.version.clone(),
        artifact_hash: plugin.artifact_hash.clone(),
        state: plugin.state.clone(),
        active_calls: plugin.active_calls,
        services: plugin.services.clone(),
        logical_services: plugin.services.clone(),
        mount: Some(plugin.path.clone()),
        state_schema: plugin.state_schema,
        priority: plugin.priority,
        trust_class: plugin.trust_class.clone(),
    };
    model.nodes.insert(
        key.clone(),
        Node {
            key: key.clone(),
            parent: Some(parent.clone()),
            children: Vec::new(),
            kind: NodeKind::Plugin,
            path: plugin.path.clone(),
            label: plugin.plugin_id.clone(),
            plugin_id: Some(plugin.plugin_id.clone()),
            service: None,
            method: None,
            generation: Some(generation),
            grants: plugin.grants.clone(),
        },
    );
    model
        .nodes
        .get_mut(&parent)
        .unwrap()
        .children
        .push(key.clone());

    let provides = plugin
        .manifest
        .as_ref()
        .map(|manifest| manifest.provides.clone())
        .unwrap_or_default();
    if provides.len() <= 1 {
        for (index, provide) in provides.into_iter().enumerate() {
            let service = plugin
                .services
                .get(index)
                .cloned()
                .unwrap_or_else(|| provide.path.clone());
            for method in provide.methods {
                add_method(model, &key, &plugin.plugin_id, &service, method);
            }
        }
    } else {
        for (index, provide) in provides.into_iter().enumerate() {
            let effective = plugin
                .services
                .get(index)
                .cloned()
                .unwrap_or_else(|| provide.path.clone());
            let interface_key = format!("interface:{}:{}", plugin.plugin_id, effective);
            let relative = effective
                .strip_prefix(&plugin.path)
                .or_else(|| effective.rsplit('/').next())
                .unwrap_or(&effective)
                .trim_matches('/');
            let label = if relative.is_empty() {
                provide.path.clone()
            } else {
                relative.into()
            };
            model.nodes.insert(
                interface_key.clone(),
                Node {
                    key: interface_key.clone(),
                    parent: Some(key.clone()),
                    children: Vec::new(),
                    kind: NodeKind::Interface,
                    path: effective.clone(),
                    label,
                    plugin_id: Some(plugin.plugin_id.clone()),
                    service: Some(effective.clone()),
                    method: None,
                    generation: None,
                    grants: Vec::new(),
                },
            );
            model
                .nodes
                .get_mut(&key)
                .unwrap()
                .children
                .push(interface_key.clone());
            for method in provide.methods {
                add_method(model, &interface_key, &plugin.plugin_id, &effective, method);
            }
        }
    }
}

fn add_method(
    model: &mut Model,
    parent: &str,
    plugin_id: &str,
    service: &str,
    method: ManifestMethodInfo,
) {
    let key = format!("method:{plugin_id}:{service}:{}", method.name);
    model.nodes.insert(
        key.clone(),
        Node {
            key: key.clone(),
            parent: Some(parent.into()),
            children: Vec::new(),
            kind: NodeKind::Method,
            path: service.into(),
            label: method.name.clone(),
            plugin_id: Some(plugin_id.into()),
            service: Some(service.into()),
            method: Some(method),
            generation: None,
            grants: Vec::new(),
        },
    );
    model.nodes.get_mut(parent).unwrap().children.push(key);
}

fn ensure_directory(model: &mut Model, path: &str) -> String {
    if path == "/" {
        return "/".into();
    }
    if let Some(node) = model.nodes.values().find(|node| {
        node.path == path && matches!(node.kind, NodeKind::Plugin | NodeKind::Directory)
    }) {
        return node.key.clone();
    }
    let key = format!("dir:{path}");
    if model.nodes.contains_key(&key) {
        return key;
    }
    let parent = ensure_directory(model, &parent_path(path));
    model.nodes.insert(
        key.clone(),
        Node {
            key: key.clone(),
            parent: Some(parent.clone()),
            children: Vec::new(),
            kind: NodeKind::Directory,
            path: path.into(),
            label: path.rsplit('/').next().unwrap_or(path).into(),
            plugin_id: None,
            service: None,
            method: None,
            generation: None,
            grants: Vec::new(),
        },
    );
    model
        .nodes
        .get_mut(&parent)
        .unwrap()
        .children
        .push(key.clone());
    key
}

fn parent_path(path: &str) -> String {
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() {
        return "/".into();
    }
    match trimmed.rfind('/') {
        Some(0) | None => "/".into(),
        Some(index) => trimmed[..index].into(),
    }
}

fn sort_children(model: &mut Model) {
    let keys: Vec<String> = model.nodes.keys().cloned().collect();
    for key in keys {
        let mut children = model.nodes[&key].children.clone();
        children.sort_by(|left, right| {
            let left = &model.nodes[left];
            let right = &model.nodes[right];
            left.kind
                .rank()
                .cmp(&right.kind.rank())
                .then_with(|| left.label.cmp(&right.label))
                .then_with(|| left.path.cmp(&right.path))
        });
        model.nodes.get_mut(&key).unwrap().children = children;
    }
}

fn node_matches(query: &str, node: &Node) -> bool {
    let query = query.trim().to_ascii_lowercase();
    if query.is_empty() {
        return true;
    }
    [
        Some(node.path.as_str()),
        Some(node.label.as_str()),
        node.plugin_id.as_deref(),
        node.service.as_deref(),
        node.method.as_ref().map(|method| method.name.as_str()),
    ]
    .into_iter()
    .flatten()
    .any(|value| value.to_ascii_lowercase().contains(&query))
}

const FOCUSED_CHILD_LAYERS: usize = 2;

#[cfg(test)]
mod tests {
    use super::*;
    use clevis_rpc::{ImportInfo, ManifestMethodInfo, PluginManifestInfo, ProvideInfo};

    fn snapshot() -> ControlSnapshot {
        ControlSnapshot {
            backend: "NativeBackend".into(),
            scope_policies: Vec::new(),
            snapshot_seq: 7,
            plugins: vec![
                PluginSnapshot {
                    plugin_id: "plugin-a".into(),
                    version: "0.1.0".into(),
                    path: "/demo/a".into(),
                    generation: 4,
                    state: "accepting".into(),
                    active_calls: 1,
                    services: vec!["/demo/a".into()],
                    grants: vec!["/demo/b".into()],
                    inherited_grants: Vec::new(),
                    effective_grants: vec!["/demo/b".into()],
                    retired: Vec::new(),
                    trust_class: "ordinary".into(),
                    enabled: true,
                    auto_load: true,
                    artifact_hash: "a".repeat(64),
                    library_path: "plugin-a/lib.so".into(),
                    manifest_path: "plugin-a/plugin.clevis".into(),
                    state_schema: 1,
                    priority: 0,
                    declared_mount: Some("/demo/a".into()),
                    manifest: Some(PluginManifestInfo {
                        plugin_id: "plugin-a".into(),
                        version: "0.1.0".into(),
                        imports: vec![ImportInfo {
                            path: "/demo/b".into(),
                            version: 1,
                            methods: vec!["ping".into()],
                            optional: false,
                        }],
                        provides: vec![ProvideInfo {
                            path: "/demo/a".into(),
                            version: 1,
                            methods: vec![
                                ManifestMethodInfo {
                                    name: "ping".into(),
                                    input: "bytes".into(),
                                    output: "bytes".into(),
                                    kind: "rpc".into(),
                                },
                                ManifestMethodInfo {
                                    name: "call_b".into(),
                                    input: "bytes".into(),
                                    output: "bytes".into(),
                                    kind: "rpc".into(),
                                },
                            ],
                        }],
                        mount: Some("/demo/a".into()),
                        state_schema: 1,
                        priority: 0,
                        concurrency: 1,
                        backend: "native".into(),
                        interface_hash: "0000000000000000".into(),
                    }),
                },
                PluginSnapshot {
                    plugin_id: "cli-control".into(),
                    version: "0.1.0".into(),
                    path: "/system/cli-control".into(),
                    generation: 1,
                    state: "accepting".into(),
                    active_calls: 0,
                    services: vec!["/system/cli/grant".into(), "/system/cli/status".into()],
                    grants: vec!["/system/cli/status".into()],
                    inherited_grants: Vec::new(),
                    effective_grants: vec!["/system/cli/status".into()],
                    retired: Vec::new(),
                    trust_class: "system".into(),
                    enabled: true,
                    auto_load: true,
                    artifact_hash: "b".repeat(64),
                    library_path: "cli-control/lib.so".into(),
                    manifest_path: "cli-control/plugin.clevis".into(),
                    state_schema: 1,
                    priority: 0,
                    declared_mount: Some("/system/cli-control".into()),
                    manifest: Some(PluginManifestInfo {
                        plugin_id: "cli-control".into(),
                        version: "0.1.0".into(),
                        imports: Vec::new(),
                        provides: vec![
                            ProvideInfo {
                                path: "/system/cli/grant".into(),
                                version: 1,
                                methods: vec![ManifestMethodInfo {
                                    name: "grant".into(),
                                    input: "bytes".into(),
                                    output: "bytes".into(),
                                    kind: "rpc".into(),
                                }],
                            },
                            ProvideInfo {
                                path: "/system/cli/status".into(),
                                version: 1,
                                methods: vec![ManifestMethodInfo {
                                    name: "status".into(),
                                    input: "bytes".into(),
                                    output: "bytes".into(),
                                    kind: "rpc".into(),
                                }],
                            },
                        ],
                        mount: Some("/system/cli-control".into()),
                        state_schema: 1,
                        priority: 0,
                        concurrency: 1,
                        backend: "native".into(),
                        interface_hash: "0000000000000000".into(),
                    }),
                },
            ],
        }
    }

    #[test]
    fn aggregate_nodes_report_scope_policy_and_subtree_grants() {
        let mut snapshot = snapshot();
        snapshot.scope_policies.push(clevis_rpc::ScopePolicyInfo {
            scope: "/demo".into(),
            required_trust: "ordinary".into(),
            default_grants: vec!["/shared".into()],
            updated_at: 1,
        });
        if let Some(plugin) = snapshot
            .plugins
            .iter_mut()
            .find(|p| p.plugin_id == "plugin-a")
        {
            plugin.effective_grants = vec!["/demo".into()];
        }
        let model = Model::from_snapshot(&snapshot);
        assert_eq!(
            model.scope_policy("/demo").unwrap().default_grants,
            vec!["/shared".to_string()]
        );
        let grants = model.grants_in_subtree("/demo/a");
        assert!(grants.contains(&("plugin-a".into(), "/demo".into())));
        assert!(model.grants_in_subtree("/system/cli-control").is_empty());
    }

    #[test]
    fn builds_plugin_paths_and_method_children() {
        let model = Model::from_snapshot(&snapshot());
        let plugin = model.node("plugin:plugin-a").unwrap();
        assert_eq!(plugin.path, "/demo/a");
        assert_eq!(plugin.children.len(), 2);
        assert!(model.node("method:plugin-a:/demo/a:ping").is_some());

        let control = model.node("plugin:cli-control").unwrap();
        assert_eq!(control.path, "/system/cli-control");
        assert_eq!(control.children.len(), 2);
        assert!(model
            .node("interface:cli-control:/system/cli/status")
            .is_some());
    }

    #[test]
    fn focused_tree_shows_current_and_adjacent_layer() {
        let model = Model::from_snapshot(&snapshot());
        let plugin_rows = model.focused_tree("plugin:plugin-a");
        assert_eq!(
            plugin_rows
                .iter()
                .map(|row| row.key.as_str())
                .collect::<Vec<_>>(),
            vec![
                "plugin:plugin-a",
                "method:plugin-a:/demo/a:call_b",
                "method:plugin-a:/demo/a:ping",
            ]
        );

        let leaf_rows = model.focused_tree("method:plugin-a:/demo/a:ping");
        assert_eq!(leaf_rows.len(), 3);
        assert!(leaf_rows
            .iter()
            .any(|row| row.key == "method:plugin-a:/demo/a:ping"));

        let interface_rows = model.focused_tree("interface:cli-control:/system/cli/status");
        assert_eq!(interface_rows.len(), 3);
        assert!(interface_rows
            .iter()
            .any(|row| row.key == "method:cli-control:/system/cli/status:status"));

        let root_rows = model.focused_tree("/");
        assert_eq!(root_rows.len(), 5);
        assert!(root_rows.iter().any(|row| row.depth == 2));
        assert!(root_rows
            .iter()
            .any(|row| row.key == "plugin:plugin-a" && row.depth == 2));
        assert!(root_rows
            .iter()
            .any(|row| row.key == "plugin:cli-control" && row.depth == 2));
    }

    #[test]
    fn focused_tree_expands_two_descendant_layers() {
        let model = Model::from_snapshot(&snapshot());
        let rows = model.focused_tree("plugin:cli-control");
        let keys = rows.iter().map(|row| row.key.as_str()).collect::<Vec<_>>();
        assert_eq!(keys[0], "plugin:cli-control");
        assert!(keys
            .iter()
            .any(|key| key == &"interface:cli-control:/system/cli/status"));
        assert!(keys
            .iter()
            .any(|key| key == &"method:cli-control:/system/cli/status:status"));
        assert!(rows.iter().any(|row| row.depth == 2));
        let interface = rows
            .iter()
            .find(|row| row.key == "interface:cli-control:/system/cli/status")
            .unwrap();
        let method = rows
            .iter()
            .find(|row| row.key == "method:cli-control:/system/cli/status:status")
            .unwrap();
        assert_eq!(interface.depth, 1);
        assert_eq!(method.depth, 2);

        let rows = model.focused_tree("/");
        assert_eq!(rows[0].key, "/");
        assert_eq!(rows[0].depth, 0);
        assert!(rows
            .iter()
            .any(|row| row.key == "plugin:cli-control" && row.depth == 2));
    }

    #[test]
    fn focused_rows_use_indentation_without_tree_glyphs() {
        let model = Model::from_snapshot(&snapshot());
        let rows = model.focused_tree("plugin:plugin-a");
        assert!(rows.iter().all(|row| row.depth <= 2));
        let rendered = rows
            .iter()
            .map(|row| {
                format!(
                    "{}{}",
                    "  ".repeat(row.depth),
                    model.node(&row.key).unwrap().label
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(!rendered.contains('├'));
        assert!(!rendered.contains('└'));
        assert!(!rendered.contains('│'));
    }

    #[test]
    fn focused_tree_keeps_children_under_their_parent() {
        let mut snapshot = snapshot();
        snapshot.plugins.push(PluginSnapshot {
            plugin_id: "plugin-b".into(),
            version: "0.1.0".into(),
            path: "/demo/b".into(),
            generation: 7,
            state: "accepting".into(),
            active_calls: 0,
            services: vec!["/demo/b".into()],
            grants: Vec::new(),
            inherited_grants: Vec::new(),
            effective_grants: Vec::new(),
            retired: Vec::new(),
            trust_class: "ordinary".into(),
            enabled: true,
            auto_load: true,
            artifact_hash: "c".repeat(64),
            library_path: "plugin-b/lib.so".into(),
            manifest_path: "plugin-b/plugin.clevis".into(),
            state_schema: 1,
            priority: 0,
            declared_mount: Some("/demo/b".into()),
            manifest: None,
        });
        let model = Model::from_snapshot(&snapshot);

        let rows = model.focused_tree("plugin:plugin-a");
        let keys = rows.iter().map(|row| row.key.as_str()).collect::<Vec<_>>();
        assert_eq!(keys.first(), Some(&"plugin:plugin-a"));
        assert_eq!(keys.last(), Some(&"plugin:plugin-b"));
        assert!(keys[1..keys.len() - 1]
            .iter()
            .all(|key| key.starts_with("method:plugin-a:")));
        assert!(rows[1..rows.len() - 1].iter().all(|row| row.depth == 1));

        let rows = model.focused_tree("method:plugin-a:/demo/a:ping");
        let keys = rows.iter().map(|row| row.key.as_str()).collect::<Vec<_>>();
        let plugin_a = keys
            .iter()
            .position(|key| *key == "plugin:plugin-a")
            .unwrap();
        let plugin_b = keys
            .iter()
            .position(|key| *key == "plugin:plugin-b")
            .unwrap();
        let ping = keys
            .iter()
            .position(|key| *key == "method:plugin-a:/demo/a:ping")
            .unwrap();
        assert!(plugin_a < ping && ping < plugin_b);
    }

    #[test]
    fn breadcrumb_and_search_keep_stable_identity() {
        let model = Model::from_snapshot(&snapshot());
        assert_eq!(model.breadcrumb("plugin:plugin-a"), "/demo/a");
        assert_eq!(
            model.breadcrumb("method:plugin-a:/demo/a:ping"),
            "/demo/a/ping"
        );
        assert_eq!(
            model.breadcrumb("interface:cli-control:/system/cli/status"),
            "/system/cli-control/status"
        );
        let rows = model.search_tree("call_b");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].key, "method:plugin-a:/demo/a:call_b");
    }
}
