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
mod tests;
