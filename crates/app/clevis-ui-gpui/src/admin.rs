use crate::general;
use crate::i18n;
use crate::launch::{LaunchEntryView, LAUNCH_SETTINGS_CATEGORY};
use crate::model::{DetailPage, Notice, PendingAction};
use crate::render::AppearanceSettings;
use clevis_rpc::{
    AuditEvent, ControlSnapshot, DependencyImport, DependencyProvider, PluginSnapshot,
};
use clevis_ui::{
    UiContribution, UiGraphEdge, UiGraphNode, UiIcon, UiNode, UiSlot, UiSurface, UiTextStyle,
    UiTone, DEFAULT_SETTINGS_CATEGORY, UI_PROTOCOL_VERSION,
};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

pub struct AdminView<'a> {
    pub snapshot: Option<&'a ControlSnapshot>,
    pub audit: &'a [AuditEvent],
    pub admin_error: Option<&'a str>,
    pub remote_error: Option<&'a str>,
    pub selected: Option<&'a str>,
    pub detail_page: DetailPage,
    pub interface_path: Option<&'a str>,
    pub focused: Option<&'a str>,
    pub folder: &'a str,
    pub graph_zoom: f32,
    pub show_activity: bool,
    pub settings_open: bool,
    pub pending: Option<&'a PendingAction>,
    pub notice: Option<&'a Notice>,
    pub launch_entries: &'a [LaunchEntryView],
    pub launch_error: Option<&'a str>,
    pub launch_feedback: Option<&'a Notice>,
    pub launch_page: usize,
    pub appearance: AppearanceSettings,
    pub system_dark: bool,
    pub kernel_state: &'a crate::kernel::KernelUiState,
    pub kernel_selected_plugins: &'a BTreeSet<String>,
    pub kernel_view_instance: Option<&'a str>,
    pub kernel_tree_mode: crate::kernel::TreeViewMode,
    pub kernel_tree_folder: &'a str,
    pub kernel_repo_folder: &'a str,
    pub kernel_sidebar_collapsed: bool,
    pub kernel_create_open: bool,
    pub kernel_tree_density: crate::kernel::TreeDensity,
    pub kernel_detail_plugin: Option<&'a str>,
    pub kernel_instance_menu: Option<&'a str>,
}

fn id_part(value: &str) -> String {
    let mut output = String::new();
    for ch in value.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-') {
            output.push(ch);
        } else {
            output.push('_');
        }
    }
    if output.is_empty() {
        output.push('x');
    }
    output
}

fn clip(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let mut clipped: String = text.chars().take(max_chars.saturating_sub(3)).collect();
    clipped.push_str("...");
    clipped
}

fn text(id: &str, value: impl Into<String>, style: UiTextStyle) -> UiNode {
    UiNode::Text {
        id: id.into(),
        text: i18n::localize(&value.into()),
        style,
    }
}

/// Registry/control-plane data text: never passed through the UI dictionary.
fn raw_text(id: &str, value: impl Into<String>, style: UiTextStyle) -> UiNode {
    let value = value.into();
    UiNode::Text {
        id: id.into(),
        text: clip(&value, 2000),
        style,
    }
}

fn badge(id: &str, value: impl Into<String>, tone: UiTone) -> UiNode {
    let value = i18n::localize(&value.into());
    UiNode::Badge {
        id: id.into(),
        text: clip(&value, 110),
        tone,
    }
}

fn kv(id: &str, label: impl Into<String>, value: impl Into<String>, tone: UiTone) -> UiNode {
    let label = i18n::localize(&label.into());
    let value = value.into();
    UiNode::KeyValue {
        id: id.into(),
        label: clip(&label, 110),
        value: clip(&value, 3800),
        tone,
    }
}

fn mono_field(id: &str, label: &str, value: &str) -> UiNode {
    let label = i18n::localize(label);
    UiNode::Column {
        id: id.into(),
        gap: Some(1),
        children: vec![
            UiNode::Text {
                id: format!("{id}.label"),
                text: clip(&label, 110),
                style: UiTextStyle::Small,
            },
            UiNode::Text {
                id: format!("{id}.value"),
                text: clip(value, 500),
                style: UiTextStyle::Mono,
            },
        ],
    }
}

fn button(
    id: &str,
    label: impl Into<String>,
    action: &str,
    payload: Option<serde_json::Value>,
    tone: UiTone,
    disabled: bool,
) -> UiNode {
    let label = i18n::localize(&label.into());
    UiNode::Button {
        id: id.into(),
        label: clip(&label, 150),
        action: action.into(),
        payload,
        tone,
        selected: false,
        disabled,
        compact: false,
    }
}

fn compact_button(
    id: &str,
    label: impl Into<String>,
    action: &str,
    payload: Option<serde_json::Value>,
    tone: UiTone,
    selected: bool,
    disabled: bool,
) -> UiNode {
    let label = i18n::localize(&label.into());
    UiNode::Button {
        id: id.into(),
        label: clip(&label, 150),
        action: action.into(),
        payload,
        tone,
        selected,
        disabled,
        compact: true,
    }
}

fn list_item(
    id: &str,
    title: &str,
    subtitle: Option<&str>,
    badge_text: Option<&str>,
    badge_tone: UiTone,
    action: &str,
    payload: Option<serde_json::Value>,
    selected: bool,
    depth: Option<u8>,
    icon: Option<UiIcon>,
) -> UiNode {
    let title = i18n::localize(title);
    let badge_text = badge_text.map(i18n::localize);
    UiNode::ListItem {
        id: id.into(),
        title: clip(&title, 120),
        subtitle: subtitle.map(|value| clip(value, 150)),
        badge: badge_text.as_deref().map(|value| clip(value, 30)),
        badge_tone,
        icon,
        action: action.into(),
        payload,
        selected,
        disabled: false,
        depth,
    }
}

/// List item whose title is registry data (kept verbatim) while the badge
/// remains localized chrome.
#[allow(clippy::too_many_arguments)]
fn data_list_item(
    id: &str,
    title: &str,
    subtitle: Option<&str>,
    badge_text: Option<&str>,
    badge_tone: UiTone,
    action: &str,
    payload: Option<serde_json::Value>,
    selected: bool,
    depth: Option<u8>,
    icon: Option<UiIcon>,
) -> UiNode {
    let badge_text = badge_text.map(i18n::localize);
    UiNode::ListItem {
        id: id.into(),
        title: clip(title, 120),
        subtitle: subtitle.map(|value| clip(value, 150)),
        badge: badge_text.as_deref().map(|value| clip(value, 30)),
        badge_tone,
        icon,
        action: action.into(),
        payload,
        selected,
        disabled: false,
        depth,
    }
}

fn row(id: &str, gap: u8, children: Vec<UiNode>) -> UiNode {
    UiNode::Row {
        id: id.into(),
        gap: Some(gap),
        children,
    }
}

fn column(id: &str, gap: u8, children: Vec<UiNode>) -> UiNode {
    UiNode::Column {
        id: id.into(),
        gap: Some(gap),
        children,
    }
}

fn grid(id: &str, columns: u8, children: Vec<UiNode>) -> UiNode {
    UiNode::Grid {
        id: id.into(),
        columns,
        children,
    }
}

fn panel(id: &str, tone: Option<UiTone>, children: Vec<UiNode>) -> UiNode {
    UiNode::Panel {
        id: id.into(),
        title: None,
        tone,
        grow: false,
        padding: None,
        max_width: None,
        align: None,
        elevated: false,
        children,
    }
}

fn panel_grow(id: &str, tone: Option<UiTone>, children: Vec<UiNode>) -> UiNode {
    UiNode::Panel {
        id: id.into(),
        title: None,
        tone,
        grow: true,
        padding: None,
        max_width: None,
        align: None,
        elevated: false,
        children,
    }
}

fn divider(id: &str) -> UiNode {
    UiNode::Divider { id: id.into() }
}

fn spacer_grow(id: &str) -> UiNode {
    UiNode::Spacer {
        id: id.into(),
        size: None,
        grow: true,
    }
}

fn label(id: &str, value: &str) -> UiNode {
    text(id, value, UiTextStyle::Label)
}

fn local_surface_in_category(
    surface_id: &str,
    category: Option<&str>,
    slot: UiSlot,
    order: i32,
    root: UiNode,
) -> UiSurface {
    UiSurface {
        owner: "renderer".into(),
        seq: 0,
        contribution: UiContribution {
            protocol: UI_PROTOCOL_VERSION,
            surface_id: surface_id.into(),
            title: Some("Clevis Control".into()),
            window: if category.is_some() {
                "settings".into()
            } else {
                "main".into()
            },
            category: category.map(str::to_string),
            chrome: None,
            slot,
            order,
            root,
            components: Vec::new(),
        },
    }
}

fn local_surface(surface_id: &str, slot: UiSlot, order: i32, root: UiNode) -> UiSurface {
    local_surface_in_category(surface_id, None, slot, order, root)
}

fn sorted_plugins(snapshot: &ControlSnapshot) -> Vec<&PluginSnapshot> {
    let mut plugins: Vec<&PluginSnapshot> = snapshot.plugins.iter().collect();
    plugins.sort_by(|left, right| {
        left.path
            .cmp(&right.path)
            .then_with(|| left.plugin_id.cmp(&right.plugin_id))
    });
    plugins
}

pub(crate) fn normalize_folder(path: &str) -> String {
    let segments: Vec<&str> = path
        .split('/')
        .filter(|segment| !segment.is_empty())
        .collect();
    if segments.is_empty() {
        String::new()
    } else {
        format!("/{}", segments.join("/"))
    }
}

fn parent_folder(folder: &str) -> String {
    let folder = folder.trim_end_matches('/');
    match folder.rfind('/') {
        Some(0) | None => String::new(),
        Some(index) => folder[..index].to_string(),
    }
}

fn folder_exists(snapshot: &ControlSnapshot, folder: &str) -> bool {
    if folder.is_empty() {
        return true;
    }
    snapshot.plugins.iter().any(|plugin| {
        let path = plugin.path.trim_end_matches('/');
        path.len() > folder.len()
            && path.starts_with(folder)
            && path.as_bytes().get(folder.len()) == Some(&b'/')
    })
}

pub(crate) fn resolve_folder(snapshot: &ControlSnapshot, requested: &str) -> String {
    let mut folder = normalize_folder(requested);
    while !folder.is_empty() && !folder_exists(snapshot, &folder) {
        folder = parent_folder(&folder);
    }
    folder
}

pub fn selected_plugin<'a>(
    snapshot: &'a ControlSnapshot,
    selected: Option<&str>,
) -> Option<&'a PluginSnapshot> {
    let id = selected?;
    snapshot
        .plugins
        .iter()
        .find(|plugin| plugin.plugin_id == id)
}

fn state_tone(enabled: bool, state: &str) -> UiTone {
    if !enabled {
        return UiTone::Warning;
    }
    match state {
        "accepting" | "loaded" => UiTone::Success,
        "draining" | "preparing" => UiTone::Warning,
        "retired" | "unloaded" | "resident_retired" | "missing" | "pending" => UiTone::Danger,
        _ => UiTone::Neutral,
    }
}

fn plugin_state(plugin: &PluginSnapshot) -> &str {
    if plugin.enabled {
        plugin.state.as_str()
    } else {
        "disabled"
    }
}

#[derive(Default)]
struct TreeGroup<'a> {
    name: String,
    path: String,
    groups: BTreeMap<String, TreeGroup<'a>>,
    plugins: Vec<&'a PluginSnapshot>,
}

impl<'a> TreeGroup<'a> {
    fn plugin_count(&self) -> usize {
        self.plugins.len()
            + self
                .groups
                .values()
                .map(TreeGroup::plugin_count)
                .sum::<usize>()
    }
}

fn build_tree<'a>(plugins: &[&'a PluginSnapshot]) -> TreeGroup<'a> {
    let mut root = TreeGroup::default();
    for plugin in plugins {
        let segments: Vec<&str> = plugin
            .path
            .split('/')
            .filter(|segment| !segment.is_empty())
            .collect();
        if segments.len() <= 1 {
            root.plugins.push(plugin);
            continue;
        }
        let mut node = &mut root;
        let mut prefix = String::new();
        for segment in &segments[..segments.len() - 1] {
            prefix.push('/');
            prefix.push_str(segment);
            let prefix_clone = prefix.clone();
            node = node
                .groups
                .entry((*segment).to_string())
                .or_insert_with(|| TreeGroup {
                    name: (*segment).to_string(),
                    path: prefix_clone,
                    groups: BTreeMap::new(),
                    plugins: Vec::new(),
                });
        }
        node.plugins.push(plugin);
    }
    root
}

fn find_folder<'a, 'b>(root: &'b TreeGroup<'a>, folder: &str) -> &'b TreeGroup<'a> {
    let mut node = root;
    for segment in folder.split('/').filter(|segment| !segment.is_empty()) {
        match node.groups.get(segment) {
            Some(next) => node = next,
            None => return root,
        }
    }
    node
}

fn render_folder_items<'a>(node: &TreeGroup<'a>, view: &AdminView, items: &mut Vec<UiNode>) {
    for group in node.groups.values() {
        let count = group.plugin_count().to_string();
        items.push(list_item(
            &format!("admin.folder.item.{}", id_part(&group.path)),
            &group.name,
            None,
            Some(&count),
            UiTone::Neutral,
            "admin.folder.open",
            Some(json!({"path": group.path})),
            false,
            None,
            Some(UiIcon::Folder),
        ));
    }
    for plugin in &node.plugins {
        let is_selected = view.selected == Some(plugin.plugin_id.as_str())
            || view.focused == Some(plugin.plugin_id.as_str());
        let state = plugin_state(plugin);
        items.push(list_item(
            &format!("admin.tree.plugin.{}", id_part(&plugin.plugin_id)),
            &plugin.plugin_id,
            Some(&plugin.path),
            Some(state),
            state_tone(plugin.enabled, state),
            "admin.focus",
            Some(json!({"plugin_id": plugin.plugin_id})),
            is_selected,
            None,
            None,
        ));
    }
}

fn plugins_panel_node(view: &AdminView, grow: bool) -> UiNode {
    let count = view
        .snapshot
        .map(|snapshot| snapshot.plugins.len())
        .unwrap_or(0);
    let mut header = vec![
        label("admin.left.title", "LIBRARY"),
        spacer_grow("admin.left.header.spacer"),
    ];
    header.push(badge(
        "admin.left.count",
        count.to_string(),
        UiTone::Neutral,
    ));
    let mut children = vec![row("admin.left.header", 2, header)];
    if let Some(snapshot) = view.snapshot {
        let plugins = sorted_plugins(snapshot);
        if plugins.is_empty() {
            children.push(text(
                "admin.plugins.empty",
                "No plugins discovered.",
                UiTextStyle::Muted,
            ));
        } else {
            let total = plugins.len();
            let visible: Vec<&PluginSnapshot> = plugins.into_iter().take(64).collect();
            let tree = build_tree(&visible);
            let folder_path = resolve_folder(snapshot, view.folder);
            let folder = find_folder(&tree, &folder_path);
            if !folder_path.is_empty() {
                let parent = parent_folder(&folder_path);
                let mut crumbs = vec![compact_button(
                    "admin.folder.up",
                    "Up",
                    "admin.folder.open",
                    Some(json!({"path": parent})),
                    UiTone::Neutral,
                    false,
                    false,
                )];
                crumbs.push(compact_button(
                    "admin.folder.crumb.root",
                    "root",
                    "admin.folder.open",
                    Some(json!({"path": ""})),
                    UiTone::Neutral,
                    false,
                    false,
                ));
                let mut prefix = String::new();
                for (index, segment) in folder_path
                    .split('/')
                    .filter(|segment| !segment.is_empty())
                    .enumerate()
                {
                    crumbs.push(text(
                        &format!("admin.folder.crumb.sep.{index}"),
                        "›",
                        UiTextStyle::Small,
                    ));
                    prefix.push('/');
                    prefix.push_str(segment);
                    crumbs.push(compact_button(
                        &format!("admin.folder.crumb.{}", id_part(&prefix)),
                        segment,
                        "admin.folder.open",
                        Some(json!({"path": prefix.clone()})),
                        UiTone::Neutral,
                        prefix == folder_path,
                        false,
                    ));
                }
                children.push(row("admin.left.crumbs", 1, crumbs));
            }
            let mut items = Vec::new();
            render_folder_items(folder, view, &mut items);
            if items.is_empty() {
                children.push(text(
                    "admin.folder.empty",
                    "This folder has no plugins.",
                    UiTextStyle::Muted,
                ));
            } else {
                children.push(column("admin.plugins.list", 1, items));
            }
            if total > 64 {
                children.push(text(
                    "admin.plugins.more",
                    format!("+{} more plugins", total - 64),
                    UiTextStyle::Small,
                ));
            }
        }
    } else if let Some(error) = view.admin_error {
        children.push(text(
            "admin.plugins.offline",
            format!("Control plane unavailable: {error}"),
            UiTextStyle::Muted,
        ));
    } else {
        children.push(text(
            "admin.plugins.connecting",
            "Connecting to the control socket...",
            UiTextStyle::Muted,
        ));
    }
    let backend = view
        .snapshot
        .map(|snapshot| snapshot.backend.as_str())
        .unwrap_or("NativeBackend");
    children.push(spacer_grow("admin.left.footer.spacer"));
    children.push(divider("admin.left.footer.divider"));
    children.push(text(
        "admin.left.footer",
        format!("{backend} · {count} plugins"),
        UiTextStyle::Small,
    ));
    if grow {
        panel_grow("admin.left.panel", None, children)
    } else {
        panel("admin.left.panel", None, children)
    }
}

fn top_surface(view: &AdminView) -> UiSurface {
    let (link_label, link_tone) = if view.admin_error.is_some() {
        ("Offline", UiTone::Danger)
    } else if view.snapshot.is_some() {
        ("Connected", UiTone::Success)
    } else {
        ("Connecting", UiTone::Warning)
    };
    let toggle_id = if view.kernel_sidebar_collapsed {
        "clevis.instances.open"
    } else {
        "clevis.instances.toggle"
    };
    let toggle_label = if view.kernel_sidebar_collapsed {
        "Open"
    } else {
        "Collapse"
    };
    let mut top_controls = vec![
        text("admin.top.brand", "Clevis", UiTextStyle::Heading),
        label("admin.top.sub", "CONTROL PLANE"),
        compact_button(
            toggle_id,
            toggle_label,
            "kernel.sidebar.toggle",
            None,
            UiTone::Neutral,
            false,
            false,
        ),
        spacer_grow("admin.top.spacer"),
        badge("admin.top.link", link_label, link_tone),
    ];
    if view.remote_error.is_some() {
        top_controls.push(badge(
            "admin.top.bridge",
            "UI bridge unavailable",
            UiTone::Danger,
        ));
    }
    if !view.show_activity {
        top_controls.push(button(
            "admin.top.activity",
            "Show activity",
            "admin.activity.toggle",
            None,
            UiTone::Neutral,
            false,
        ));
    }
    top_controls.push(button(
        "admin.top.refresh",
        "Refresh",
        "admin.refresh",
        None,
        UiTone::Neutral,
        false,
    ));
    let mut children = vec![row("admin.top.row", 3, top_controls)];
    if let Some(notice) = view.notice {
        let (label_text, tone) = match notice.tone {
            UiTone::Danger => ("ERROR", UiTone::Danger),
            UiTone::Warning => ("NOTICE", UiTone::Warning),
            UiTone::Success => ("OK", UiTone::Success),
            UiTone::Info => ("INFO", UiTone::Info),
            UiTone::Neutral => ("INFO", UiTone::Neutral),
        };
        children.push(row(
            "admin.top.notice.row",
            2,
            vec![
                badge("admin.top.notice.badge", label_text, tone),
                text(
                    "admin.top.notice.text",
                    clip(&notice.text, 700),
                    UiTextStyle::Small,
                ),
            ],
        ));
    }
    if let Some(error) = view.admin_error {
        children.push(row(
            "admin.top.admin_error.row",
            2,
            vec![
                badge("admin.top.admin_error.badge", "CONTROL", UiTone::Danger),
                text(
                    "admin.top.admin_error.text",
                    clip(error, 700),
                    UiTextStyle::Small,
                ),
            ],
        ));
    }
    local_surface_in_category(
        "clevis.status",
        Some(DEFAULT_SETTINGS_CATEGORY),
        UiSlot::Top,
        0,
        column("admin.top", 3, children),
    )
}

fn grant_cell(id: &str, label_text: &str, grants: &[String], tone: UiTone) -> UiNode {
    let mut badges = Vec::new();
    for (index, grant) in grants.iter().take(24).enumerate() {
        badges.push(badge(&format!("{id}.badge.{index}"), clip(grant, 90), tone));
    }
    let content = if badges.is_empty() {
        text(&format!("{id}.empty"), "None", UiTextStyle::Small)
    } else {
        row(&format!("{id}.badges"), 1, badges)
    };
    column(
        id,
        1,
        vec![
            text(&format!("{id}.label"), label_text, UiTextStyle::Small),
            content,
        ],
    )
}

fn interface_detail_page(
    prefix: &str,
    kind: &str,
    kind_tone: UiTone,
    path: &str,
    version: u32,
    description: &str,
    optional: bool,
    methods: Vec<String>,
    dependency: Option<&DependencyImport>,
) -> UiNode {
    let mut header_children = vec![
        badge(&format!("{prefix}.kind"), kind, kind_tone),
        text(
            &format!("{prefix}.path"),
            clip(path, 120),
            UiTextStyle::Strong,
        ),
        badge(
            &format!("{prefix}.version"),
            format!("v{version}"),
            UiTone::Neutral,
        ),
    ];
    if optional {
        header_children.push(badge(
            &format!("{prefix}.optional"),
            "optional",
            UiTone::Warning,
        ));
    }
    if let Some(dependency) = dependency {
        header_children.push(badge(
            &format!("{prefix}.status"),
            dependency_status_label(&dependency.status),
            dependency_status_tone(&dependency.status, dependency.optional),
        ));
    }
    let description = if description.is_empty() {
        "No description"
    } else {
        description
    };
    let mut children = vec![
        row(
            &format!("{prefix}.actions"),
            2,
            vec![button(
                &format!("{prefix}.back"),
                "Back to interfaces",
                "admin.interface.back",
                None,
                UiTone::Neutral,
                false,
            )],
        ),
        row(&format!("{prefix}.header"), 2, header_children),
        text(
            &format!("{prefix}.desc"),
            clip(description, 500),
            UiTextStyle::Small,
        ),
    ];
    if let Some(dependency) = dependency {
        let provider = match &dependency.provider {
            Some(provider) => format!(
                "provider {} v{} · priority {} · {}",
                provider.plugin_id, provider.version, provider.priority, provider.state
            ),
            None => "provider none".to_string(),
        };
        children.push(raw_text(
            &format!("{prefix}.provider"),
            clip(&provider, 240),
            UiTextStyle::Small,
        ));
        if !dependency.reason.is_empty() {
            children.push(raw_text(
                &format!("{prefix}.reason"),
                clip(&dependency.reason, 400),
                UiTextStyle::Small,
            ));
        }
        if dependency.provider.is_none() && !dependency.candidates.is_empty() {
            children.push(raw_text(
                &format!("{prefix}.candidates"),
                clip(
                    &format!(
                        "candidates: {}",
                        provider_candidates_summary(&dependency.candidates)
                    ),
                    400,
                ),
                UiTextStyle::Small,
            ));
        }
    }
    children.push(label(&format!("{prefix}.methods.title"), "METHODS"));
    if methods.is_empty() {
        children.push(text(
            &format!("{prefix}.methods.empty"),
            "No methods declared",
            UiTextStyle::Small,
        ));
    } else {
        let mut method_nodes = Vec::new();
        for (index, method) in methods.iter().take(64).enumerate() {
            method_nodes.push(text(
                &format!("{prefix}.method.{index}"),
                clip(method, 400),
                UiTextStyle::Mono,
            ));
        }
        children.push(column(&format!("{prefix}.methods"), 1, method_nodes));
    }
    column(&format!("{prefix}.page"), 2, children)
}

fn interface_detail(plugin: &PluginSnapshot, path: &str) -> Option<UiNode> {
    let manifest = plugin.manifest.as_ref()?;
    if let Some(provide) = manifest
        .provides
        .iter()
        .find(|provide| provide.path == path)
    {
        let methods = provide
            .methods
            .iter()
            .map(|method| format!("{}({}) -> {}", method.name, method.input, method.output))
            .collect();
        return Some(interface_detail_page(
            "admin.detail.interface.provide",
            "PROVIDE",
            UiTone::Info,
            &provide.path,
            provide.version,
            &provide.description,
            false,
            methods,
            None,
        ));
    }
    if let Some(import) = manifest.imports.iter().find(|import| import.path == path) {
        let methods = import
            .methods
            .iter()
            .map(|method| format!("rpc {method}"))
            .collect();
        let dependency = plugin
            .dependencies
            .imports
            .iter()
            .find(|dependency| dependency.path == import.path);
        return Some(interface_detail_page(
            "admin.detail.interface.import",
            "IMPORT",
            UiTone::Neutral,
            &import.path,
            import.version,
            &import.description,
            import.optional,
            methods,
            dependency,
        ));
    }
    None
}

fn interfaces_page(plugin: &PluginSnapshot) -> Vec<UiNode> {
    let Some(manifest) = &plugin.manifest else {
        return vec![text(
            "admin.detail.interfaces.empty",
            "No interfaces declared",
            UiTextStyle::Small,
        )];
    };
    if manifest.provides.is_empty() && manifest.imports.is_empty() {
        return vec![text(
            "admin.detail.interfaces.empty",
            "No interfaces declared",
            UiTextStyle::Small,
        )];
    }
    let mut nodes = Vec::new();
    if !manifest.provides.is_empty() {
        nodes.push(label("admin.detail.interfaces.provides.title", "PROVIDES"));
        let mut items = Vec::new();
        for provide in &manifest.provides {
            let subtitle = if provide.description.is_empty() {
                None
            } else {
                Some(provide.description.as_str())
            };
            let badge_text = format!("PROVIDE · {} methods", provide.methods.len());
            items.push(list_item(
                &format!("admin.detail.interface.provide.{}", id_part(&provide.path)),
                &provide.path,
                subtitle,
                Some(&badge_text),
                UiTone::Info,
                "admin.interface.open",
                Some(json!({"path": provide.path})),
                false,
                None,
                None,
            ));
        }
        nodes.push(column("admin.detail.interfaces.provides", 1, items));
    }
    if !manifest.imports.is_empty() {
        nodes.push(label("admin.detail.interfaces.imports.title", "IMPORTS"));
        let mut items = Vec::new();
        for import in &manifest.imports {
            let dependency = plugin
                .dependencies
                .imports
                .iter()
                .find(|dependency| dependency.path == import.path);
            let mut subtitle_parts = Vec::new();
            if !import.description.is_empty() {
                subtitle_parts.push(import.description.clone());
            }
            if let Some(dependency) = dependency {
                if !dependency.reason.is_empty() {
                    subtitle_parts.push(dependency.reason.clone());
                }
            }
            let subtitle = if subtitle_parts.is_empty() {
                None
            } else {
                Some(subtitle_parts.join(" · "))
            };
            let badge_text = match dependency {
                Some(dependency) if dependency.status != "active" => format!(
                    "IMPORT · {} · {}",
                    if import.optional {
                        "optional"
                    } else {
                        "required"
                    },
                    dependency_status_label(&dependency.status)
                ),
                _ => {
                    if import.optional {
                        format!("IMPORT · {} methods · optional", import.methods.len())
                    } else {
                        format!("IMPORT · {} methods", import.methods.len())
                    }
                }
            };
            let badge_tone = dependency
                .map(|dependency| dependency_status_tone(&dependency.status, dependency.optional))
                .filter(|tone| *tone != UiTone::Success)
                .unwrap_or(UiTone::Neutral);
            items.push(list_item(
                &format!("admin.detail.interface.import.{}", id_part(&import.path)),
                &import.path,
                subtitle.as_deref(),
                Some(&badge_text),
                badge_tone,
                "admin.interface.open",
                Some(json!({"path": import.path})),
                false,
                None,
                None,
            ));
        }
        nodes.push(column("admin.detail.interfaces.imports", 1, items));
    }
    nodes
}

fn interface_missing_page() -> UiNode {
    column(
        "admin.detail.interface.missing",
        2,
        vec![
            row(
                "admin.detail.interface.missing.actions",
                2,
                vec![button(
                    "admin.detail.interface.missing.back",
                    "Back to interfaces",
                    "admin.interface.back",
                    None,
                    UiTone::Neutral,
                    false,
                )],
            ),
            text(
                "admin.detail.interface.missing.text",
                "Interface not found in the current manifest.",
                UiTextStyle::Muted,
            ),
        ],
    )
}

fn dependencies_section(plugin: &PluginSnapshot) -> Option<UiNode> {
    let imports = &plugin.dependencies.imports;
    let manifest_import_count = plugin
        .manifest
        .as_ref()
        .map(|manifest| manifest.imports.len())
        .unwrap_or(0);
    if imports.is_empty() && manifest_import_count == 0 {
        return None;
    }
    let mut children = vec![label("admin.detail.dependencies.title", "DEPENDENCIES")];
    if !plugin.dependencies.status.is_empty() && plugin.dependencies.status != "active" {
        if let Some(tone) = plugin_dependency_issue_tone(plugin) {
            children.push(row(
                "admin.detail.dependencies.status",
                2,
                vec![
                    badge(
                        "admin.detail.dependencies.status.badge",
                        dependency_status_label(&plugin.dependencies.status),
                        tone,
                    ),
                    raw_text(
                        "admin.detail.dependencies.status.reason",
                        clip(&plugin.dependencies.reason, 400),
                        UiTextStyle::Small,
                    ),
                ],
            ));
        }
    }
    let mut items = Vec::new();
    for (index, dependency) in imports.iter().enumerate() {
        let tone = dependency_status_tone(&dependency.status, dependency.optional);
        let badge_text = format!(
            "{} · {}",
            if dependency.optional {
                "optional"
            } else {
                "required"
            },
            dependency_status_label(&dependency.status)
        );
        let mut item_children = vec![row(
            &format!("admin.detail.dependency.{index}.header"),
            2,
            vec![
                raw_text(
                    &format!("admin.detail.dependency.{index}.path"),
                    clip(&dependency.path, 140),
                    UiTextStyle::Mono,
                ),
                badge(
                    &format!("admin.detail.dependency.{index}.version"),
                    format!("expected v{}", dependency.version),
                    UiTone::Neutral,
                ),
                badge(
                    &format!("admin.detail.dependency.{index}.status"),
                    badge_text,
                    tone,
                ),
            ],
        )];
        let provider_text = match &dependency.provider {
            Some(provider) => format!(
                "provider {} v{} · priority {} · {}",
                provider.plugin_id,
                provider.version,
                provider.priority,
                if provider.state.is_empty() {
                    "unknown"
                } else {
                    provider.state.as_str()
                }
            ),
            None => "provider none".to_string(),
        };
        item_children.push(raw_text(
            &format!("admin.detail.dependency.{index}.provider"),
            clip(&provider_text, 240),
            UiTextStyle::Small,
        ));
        if !dependency.reason.is_empty() {
            item_children.push(raw_text(
                &format!("admin.detail.dependency.{index}.reason"),
                clip(&dependency.reason, 400),
                UiTextStyle::Small,
            ));
        }
        if dependency.provider.is_none() && !dependency.candidates.is_empty() {
            item_children.push(raw_text(
                &format!("admin.detail.dependency.{index}.candidates"),
                clip(
                    &format!(
                        "candidates: {}",
                        provider_candidates_summary(&dependency.candidates)
                    ),
                    400,
                ),
                UiTextStyle::Small,
            ));
        }
        items.push(column(
            &format!("admin.detail.dependency.{index}"),
            1,
            item_children,
        ));
    }
    if items.is_empty() {
        items.push(raw_text(
            "admin.detail.dependencies.empty",
            "No dependency status reported",
            UiTextStyle::Small,
        ));
    }
    children.push(column("admin.detail.dependencies.list", 2, items));
    Some(column("admin.detail.dependencies", 2, children))
}

fn overview_page(plugin: &PluginSnapshot) -> UiNode {
    let mut children = vec![
        label("admin.detail.overview.title", "OVERVIEW"),
        grid(
            "admin.detail.overview.grid",
            2,
            vec![
                mono_field("admin.detail.fact.path", "Path", &plugin.path),
                mono_field(
                    "admin.detail.fact.mount",
                    "Declared mount",
                    plugin
                        .declared_mount
                        .as_deref()
                        .or_else(|| {
                            plugin
                                .manifest
                                .as_ref()
                                .and_then(|manifest| manifest.mount.as_deref())
                        })
                        .unwrap_or("-"),
                ),
                mono_field(
                    "admin.detail.fact.manifest_path",
                    "Manifest path",
                    &plugin.manifest_path,
                ),
                mono_field(
                    "admin.detail.fact.artifact",
                    "Artifact",
                    &clip(&plugin.artifact_hash, 36),
                ),
                kv(
                    "admin.detail.fact.schema",
                    "State schema",
                    plugin.state_schema.to_string(),
                    UiTone::Neutral,
                ),
                kv(
                    "admin.detail.fact.priority",
                    "Priority",
                    plugin.priority.to_string(),
                    UiTone::Neutral,
                ),
                kv(
                    "admin.detail.fact.generation",
                    "Generation",
                    plugin.generation.to_string(),
                    UiTone::Neutral,
                ),
                kv(
                    "admin.detail.fact.active_calls",
                    "Active calls",
                    plugin.active_calls.to_string(),
                    UiTone::Neutral,
                ),
            ],
        ),
    ];
    if let Some(dependencies) = dependencies_section(plugin) {
        children.push(dependencies);
    }
    column("admin.detail.overview", 2, children)
}

fn services_page(plugin: &PluginSnapshot) -> UiNode {
    let service_nodes = if plugin.services.is_empty() {
        vec![text(
            "admin.detail.services.empty",
            "No services registered",
            UiTextStyle::Small,
        )]
    } else {
        vec![row(
            "admin.detail.services.badges",
            1,
            plugin
                .services
                .iter()
                .enumerate()
                .map(|(index, service)| {
                    badge(
                        &format!("admin.detail.service.{index}"),
                        clip(service, 90),
                        UiTone::Neutral,
                    )
                })
                .collect(),
        )]
    };
    let mut children = vec![label("admin.detail.services.title", "SERVICES")];
    children.extend(service_nodes);
    column("admin.detail.services", 2, children)
}

fn access_page(plugin: &PluginSnapshot) -> UiNode {
    column(
        "admin.detail.access",
        2,
        vec![
            label("admin.detail.access.title", "ACCESS"),
            grid(
                "admin.detail.access.grid",
                3,
                vec![
                    grant_cell(
                        "admin.detail.grants.direct",
                        "Direct",
                        &plugin.grants,
                        UiTone::Neutral,
                    ),
                    grant_cell(
                        "admin.detail.grants.inherited",
                        "Inherited",
                        &plugin.inherited_grants,
                        UiTone::Neutral,
                    ),
                    grant_cell(
                        "admin.detail.grants.effective",
                        "Effective",
                        &plugin.effective_grants,
                        UiTone::Info,
                    ),
                ],
            ),
        ],
    )
}

fn history_page(plugin: &PluginSnapshot) -> UiNode {
    if plugin.retired.is_empty() {
        return column(
            "admin.detail.history",
            2,
            vec![
                label("admin.detail.retired.title", "RETIRED GENERATIONS"),
                text(
                    "admin.detail.retired.empty",
                    "No retired generations",
                    UiTextStyle::Small,
                ),
            ],
        );
    }
    let retired_nodes = plugin
        .retired
        .iter()
        .enumerate()
        .map(|(index, generation)| {
            row(
                &format!("admin.detail.retired.{index}"),
                2,
                vec![
                    badge(
                        &format!("admin.detail.retired.{index}.id"),
                        format!("#{}", generation.id),
                        UiTone::Neutral,
                    ),
                    text(
                        &format!("admin.detail.retired.{index}.version"),
                        generation.version.clone(),
                        UiTextStyle::Mono,
                    ),
                    badge(
                        &format!("admin.detail.retired.{index}.state"),
                        generation.state.clone(),
                        UiTone::Warning,
                    ),
                ],
            )
        })
        .collect();
    column(
        "admin.detail.history",
        2,
        vec![
            label("admin.detail.retired.title", "RETIRED GENERATIONS"),
            column("admin.detail.retired.list", 1, retired_nodes),
        ],
    )
}

fn tabs_row(current: DetailPage) -> UiNode {
    let mut buttons = Vec::new();
    for page in DetailPage::ALL {
        let mut node = button(
            &format!("admin.detail.tab.{}", page.key()),
            page.label(),
            "admin.page",
            Some(json!({"page": page.key()})),
            UiTone::Neutral,
            false,
        );
        if let UiNode::Button { selected, .. } = &mut node {
            *selected = current == page;
        }
        buttons.push(node);
    }
    row("admin.detail.tabs", 1, buttons)
}

fn path_within(import_path: &str, provided_path: &str) -> bool {
    let import = import_path.trim_end_matches('/');
    let provided = provided_path.trim_end_matches('/');
    if import.is_empty() {
        return true;
    }
    provided == import
        || provided
            .strip_prefix(import)
            .map(|rest| rest.starts_with('/'))
            .unwrap_or(false)
}

fn dependency_status_label(status: &str) -> &str {
    match status {
        "active" => "active",
        "pending_missing" => "pending missing",
        "version_mismatch" => "version mismatch",
        "optional_missing" => "optional missing",
        "conflict" => "conflict",
        "provider_pending" => "provider pending",
        "" => "unknown",
        other => other,
    }
}

fn dependency_status_tone(status: &str, optional: bool) -> UiTone {
    match status {
        "active" => UiTone::Success,
        "pending_missing" | "version_mismatch" | "conflict" | "provider_pending" => {
            if optional {
                UiTone::Warning
            } else {
                UiTone::Danger
            }
        }
        "optional_missing" => UiTone::Warning,
        _ => UiTone::Neutral,
    }
}

fn dependency_issue_badge(status: &str, optional: bool) -> String {
    match status {
        "pending_missing" => "MISSING".into(),
        "version_mismatch" => "VERSION MISMATCH".into(),
        "conflict" => "CONFLICT".into(),
        "provider_pending" => "PROVIDER PENDING".into(),
        "optional_missing" => "OPTIONAL MISSING".into(),
        other => {
            if optional {
                format!("OPTIONAL {}", other.to_uppercase())
            } else {
                other.to_uppercase()
            }
        }
    }
}

fn plugin_dependency_issue_tone(plugin: &PluginSnapshot) -> Option<UiTone> {
    let imports = &plugin.dependencies.imports;
    if imports
        .iter()
        .any(|import| !import.optional && import.status != "active")
    {
        Some(UiTone::Danger)
    } else if imports
        .iter()
        .any(|import| import.optional && import.status != "active")
    {
        Some(UiTone::Warning)
    } else {
        None
    }
}

fn provider_candidates_summary(candidates: &[DependencyProvider]) -> String {
    candidates
        .iter()
        .map(|candidate| {
            format!(
                "{} v{} priority {} ({})",
                candidate.plugin_id, candidate.version, candidate.priority, candidate.state
            )
        })
        .collect::<Vec<_>>()
        .join("; ")
}

fn push_graph_edge(
    edges: &mut Vec<UiGraphEdge>,
    seen: &mut BTreeSet<(String, String, Option<String>)>,
    from: &str,
    to: &str,
    label: Option<String>,
    tone: UiTone,
) {
    let key = (from.to_string(), to.to_string(), label.clone());
    if seen.insert(key) {
        edges.push(UiGraphEdge {
            from: from.to_string(),
            to: to.to_string(),
            label,
            tone,
        });
    }
}

fn mark_reachable(
    start: &str,
    adjacency: &BTreeMap<String, Vec<String>>,
    reachable: &mut BTreeSet<String>,
) {
    let mut stack = vec![start.to_string()];
    while let Some(current) = stack.pop() {
        if !reachable.insert(current.clone()) {
            continue;
        }
        if let Some(next) = adjacency.get(&current) {
            for target in next {
                if !reachable.contains(target) {
                    stack.push(target.clone());
                }
            }
        }
    }
}

fn build_dependency_graph(
    plugins: &[&PluginSnapshot],
    focused: Option<&str>,
) -> (Vec<UiGraphNode>, Vec<UiGraphEdge>) {
    let host_id = "admin.map.host".to_string();
    let mut nodes = vec![UiGraphNode {
        id: host_id.clone(),
        label: i18n::localize("Clevis Host"),
        subtitle: Some(i18n::localize("control plane")),
        badge: Some(i18n::localize("root")),
        badge_tone: UiTone::Info,
        action: "admin.refresh".into(),
        payload: None,
        selected: false,
        disabled: false,
    }];
    let mut node_ids: BTreeMap<&str, String> = BTreeMap::new();
    for plugin in plugins {
        let node_id = format!("admin.map.node.{}", id_part(&plugin.plugin_id));
        node_ids.insert(plugin.plugin_id.as_str(), node_id.clone());
        let state = plugin_state(plugin);
        nodes.push(UiGraphNode {
            id: node_id,
            label: clip(&plugin.plugin_id, 90),
            subtitle: Some(clip(&plugin.path, 140)),
            badge: Some(clip(state, 24)),
            badge_tone: state_tone(plugin.enabled, state),
            action: "admin.inspect".into(),
            payload: Some(json!({"plugin_id": plugin.plugin_id})),
            selected: focused == Some(plugin.plugin_id.as_str()),
            disabled: false,
        });
    }
    let mut edges = Vec::new();
    let mut seen = BTreeSet::new();
    let mut synthetic_nodes: Vec<UiGraphNode> = Vec::new();
    for plugin in plugins {
        let Some(from) = node_ids.get(plugin.plugin_id.as_str()).cloned() else {
            continue;
        };
        let Some(manifest) = &plugin.manifest else {
            continue;
        };
        for (import_index, import) in manifest.imports.iter().enumerate() {
            let dependency = plugin
                .dependencies
                .imports
                .iter()
                .find(|item| item.path == import.path);
            let Some(dependency) = dependency else {
                // Fallback for snapshots that predate dependency resolution:
                // match manifests directly and keep edges neutral.
                for provider in plugins {
                    if provider.plugin_id == plugin.plugin_id {
                        continue;
                    }
                    let provides = provider
                        .manifest
                        .as_ref()
                        .map(|provider_manifest| {
                            provider_manifest
                                .provides
                                .iter()
                                .any(|provide| path_within(&import.path, &provide.path))
                        })
                        .unwrap_or(false);
                    if !provides {
                        continue;
                    }
                    let Some(to) = node_ids.get(provider.plugin_id.as_str()) else {
                        continue;
                    };
                    push_graph_edge(
                        &mut edges,
                        &mut seen,
                        &from,
                        to,
                        Some(clip(&import.path, 60)),
                        UiTone::Neutral,
                    );
                }
                continue;
            };
            let status = dependency.status.as_str();
            let optional = dependency.optional || import.optional;
            let label = Some(clip(&import.path, 60));
            if status == "active" {
                if let Some(provider) = &dependency.provider {
                    if let Some(to) = node_ids.get(provider.plugin_id.as_str()).cloned() {
                        push_graph_edge(&mut edges, &mut seen, &from, &to, label, UiTone::Neutral);
                        continue;
                    }
                }
                continue;
            }
            let tone = if optional {
                UiTone::Warning
            } else {
                UiTone::Danger
            };
            if matches!(status, "version_mismatch" | "provider_pending") {
                if let Some(provider) = &dependency.provider {
                    if let Some(to) = node_ids.get(provider.plugin_id.as_str()).cloned() {
                        push_graph_edge(&mut edges, &mut seen, &from, &to, label, tone);
                        continue;
                    }
                }
            }
            let node_id = format!(
                "admin.map.missing.{}.{}",
                id_part(&plugin.plugin_id),
                import_index
            );
            let reason = if dependency.reason.is_empty() {
                format!("no provider provides {} v{}", import.path, import.version)
            } else {
                dependency.reason.clone()
            };
            let subtitle = format!(
                "{} v{} · {}",
                if optional { "optional" } else { "required" },
                import.version,
                reason
            );
            synthetic_nodes.push(UiGraphNode {
                id: node_id.clone(),
                label: clip(&import.path, 70),
                subtitle: Some(clip(&subtitle, 150)),
                badge: Some(clip(&dependency_issue_badge(status, optional), 28)),
                badge_tone: tone,
                action: "admin.inspect".into(),
                payload: Some(json!({"plugin_id": plugin.plugin_id})),
                selected: false,
                disabled: false,
            });
            push_graph_edge(&mut edges, &mut seen, &from, &node_id, label, tone);
        }
    }
    nodes.extend(synthetic_nodes.iter().cloned());
    // Give the graph one root (Clevis Host) and connect every node (plugins
    // and missing-dependency placeholders) so all are reachable.
    let mut adjacency: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for edge in &edges {
        adjacency
            .entry(edge.from.clone())
            .or_default()
            .push(edge.to.clone());
    }
    let mut reachable: BTreeSet<String> = BTreeSet::new();
    for plugin in plugins {
        let Some(entry) = node_ids.get(plugin.plugin_id.as_str()).cloned() else {
            continue;
        };
        if reachable.contains(&entry) {
            continue;
        }
        push_graph_edge(
            &mut edges,
            &mut seen,
            &host_id,
            &entry,
            None,
            UiTone::Neutral,
        );
        mark_reachable(&entry, &adjacency, &mut reachable);
    }
    for synthetic in &synthetic_nodes {
        if reachable.contains(&synthetic.id) {
            continue;
        }
        push_graph_edge(
            &mut edges,
            &mut seen,
            &host_id,
            &synthetic.id,
            None,
            UiTone::Neutral,
        );
        mark_reachable(&synthetic.id, &adjacency, &mut reachable);
    }
    edges.sort_by(|left, right| {
        left.from
            .cmp(&right.from)
            .then_with(|| left.to.cmp(&right.to))
            .then_with(|| left.label.cmp(&right.label))
    });
    (nodes, edges)
}

fn dependency_map_panel_node(view: &AdminView, snapshot: &ControlSnapshot) -> UiNode {
    let plugins = sorted_plugins(snapshot);
    let (nodes, edges) = build_dependency_graph(&plugins, view.focused);
    let import_count = edges.iter().filter(|edge| edge.label.is_some()).count();
    let pending_plugins = plugins
        .iter()
        .filter(|plugin| plugin.enabled && plugin_state(plugin) == "pending")
        .count();
    let mut required_issues = 0usize;
    let mut optional_issues = 0usize;
    for plugin in &plugins {
        for import in &plugin.dependencies.imports {
            if import.status == "active" {
                continue;
            }
            if import.optional {
                optional_issues += 1;
            } else {
                required_issues += 1;
            }
        }
    }
    let zoom_percent = (view.graph_zoom * 100.0).round() as i32;
    let zoom_out_disabled = view.graph_zoom <= crate::graph::MIN_ZOOM + 0.001;
    let zoom_in_disabled = view.graph_zoom >= crate::graph::MAX_ZOOM - 0.001;
    let mut header = vec![
        label("admin.map.title", "DEPENDENCY GRAPH"),
        spacer_grow("admin.map.header.spacer"),
        badge(
            "admin.map.plugins",
            format!("{} plugins", plugins.len()),
            UiTone::Neutral,
        ),
        badge(
            "admin.map.links",
            format!("{import_count} imports"),
            UiTone::Info,
        ),
    ];
    if pending_plugins > 0 {
        header.push(badge(
            "admin.map.pending",
            format!("{pending_plugins} pending"),
            UiTone::Danger,
        ));
    }
    if required_issues > 0 {
        header.push(badge(
            "admin.map.missing.required",
            format!("{required_issues} missing"),
            UiTone::Danger,
        ));
    }
    if optional_issues > 0 {
        header.push(badge(
            "admin.map.missing.optional",
            format!("{optional_issues} optional missing"),
            UiTone::Warning,
        ));
    }
    header.extend([
        badge(
            "admin.map.zoom",
            format!("{zoom_percent}%"),
            UiTone::Neutral,
        ),
        compact_button(
            "admin.map.zoom_out",
            "−",
            "admin.graph.zoom_out",
            None,
            UiTone::Neutral,
            false,
            zoom_out_disabled,
        ),
        compact_button(
            "admin.map.zoom_in",
            "+",
            "admin.graph.zoom_in",
            None,
            UiTone::Neutral,
            false,
            zoom_in_disabled,
        ),
        compact_button(
            "admin.map.zoom_reset",
            "Reset",
            "admin.graph.zoom_reset",
            None,
            UiTone::Neutral,
            false,
            false,
        ),
    ]);
    let mut children = vec![
        row("admin.map.header", 2, std::mem::take(&mut header)),
        text(
            "admin.map.hint",
            "Rooted live dependency graph. Click a plugin node to open its full page; drag to pan, scroll to zoom.",
            UiTextStyle::Muted,
        ),
    ];
    if plugins.is_empty() {
        children.push(text(
            "admin.map.empty",
            "No plugins discovered.",
            UiTextStyle::Muted,
        ));
    } else {
        children.push(UiNode::Graph {
            id: "admin.map.graph".into(),
            nodes,
            edges,
        });
        let legend = match view.focused {
            Some(focused) => format!(
                "Focused on {focused}: highlighted arrows label its direct imports and dependers."
            ),
            None => "Clevis Host is the root; arrows point from each depender to its provider or missing dependency. Red = required missing/pending, yellow = optional missing.".into(),
        };
        children.push(text(
            "admin.map.legend",
            clip(&legend, 400),
            UiTextStyle::Small,
        ));
    }
    panel_grow(
        "admin.map.panel",
        None,
        vec![column("admin.map", 3, children)],
    )
}

/// Fits the dependency graph inside its fixed viewport so large v-kernel
/// plugin sets (including virtual plugins) are never clipped at 100%.
pub(crate) fn graph_fit_view(snapshot: &ControlSnapshot) -> (f32, f32, f32) {
    let plugins = sorted_plugins(snapshot);
    let (nodes, edges) = build_dependency_graph(&plugins, None);
    let layout = crate::graph::layout_graph(&nodes, &edges);
    if layout.width <= 0.0 || layout.height <= 0.0 {
        return (
            1.0,
            crate::graph::DEFAULT_PAN_X,
            crate::graph::DEFAULT_PAN_Y,
        );
    }
    let zoom = (crate::graph::VIEWPORT_WIDTH / layout.width)
        .min(crate::graph::VIEWPORT_HEIGHT / layout.height)
        .min(1.0)
        .max(crate::graph::MIN_ZOOM);
    let pan_x = (crate::graph::VIEWPORT_WIDTH - layout.width * zoom) / 2.0;
    let pan_y = (crate::graph::VIEWPORT_HEIGHT - layout.height * zoom) / 2.0;
    (zoom, pan_x, pan_y)
}

pub(crate) fn graph_focus_pan(
    snapshot: &ControlSnapshot,
    plugin_id: &str,
    zoom: f32,
) -> Option<(f32, f32)> {
    let plugins = sorted_plugins(snapshot);
    let (nodes, edges) = build_dependency_graph(&plugins, Some(plugin_id));
    let layout = crate::graph::layout_graph(&nodes, &edges);
    let target_id = format!("admin.map.node.{}", id_part(plugin_id));
    let index = nodes.iter().position(|node| node.id == target_id)?;
    let position = layout.nodes.get(index)?;
    let center_x = (position.x + crate::graph::NODE_WIDTH / 2.0) * zoom;
    let center_y = (position.y + crate::graph::NODE_HEIGHT / 2.0) * zoom;
    Some((
        crate::graph::VIEWPORT_WIDTH / 2.0 - center_x,
        crate::graph::VIEWPORT_HEIGHT / 2.0 - center_y,
    ))
}

fn core_center_surface(view: &AdminView) -> UiSurface {
    let content = match view.snapshot {
        Some(snapshot) => {
            if let Some(plugin) = selected_plugin(snapshot, view.selected) {
                detail_panel_node(plugin, view)
            } else {
                dependency_map_panel_node(view, snapshot)
            }
        }
        None => panel_grow(
            "admin.map.panel",
            None,
            vec![column(
                "admin.map",
                2,
                vec![text(
                    "admin.map.loading",
                    "Connecting to the control socket...",
                    UiTextStyle::Muted,
                )],
            )],
        ),
    };
    let root = if view.kernel_sidebar_collapsed || !view.show_activity {
        row(
            "admin.core.split",
            2,
            vec![plugins_panel_node(view, true), content],
        )
    } else {
        column(
            "admin.core.stack",
            2,
            vec![plugins_panel_node(view, false), content],
        )
    };
    local_surface_in_category(
        "clevis.core",
        Some(DEFAULT_SETTINGS_CATEGORY),
        UiSlot::Center,
        0,
        root,
    )
}

fn detail_panel_node(plugin: &PluginSnapshot, view: &AdminView) -> UiNode {
    let description = plugin
        .manifest
        .as_ref()
        .map(|manifest| manifest.description.clone())
        .unwrap_or_else(|| "No manifest description".into());
    let state = plugin_state(plugin);
    let mut header_children = vec![
        text(
            "admin.detail.plugin_id",
            plugin.plugin_id.clone(),
            UiTextStyle::Heading,
        ),
        badge(
            "admin.detail.badge.version",
            format!("v{}", plugin.version),
            UiTone::Neutral,
        ),
        badge(
            "admin.detail.badge.state",
            state,
            state_tone(plugin.enabled, state),
        ),
        badge(
            "admin.detail.badge.trust",
            plugin.trust_class.clone(),
            if plugin.trust_class == "system" {
                UiTone::Warning
            } else {
                UiTone::Neutral
            },
        ),
        badge(
            "admin.detail.badge.generation",
            format!("gen {}", plugin.generation),
            UiTone::Neutral,
        ),
    ];
    if !plugin.retired.is_empty() {
        header_children.push(badge(
            "admin.detail.badge.retired",
            format!("{} retired", plugin.retired.len()),
            UiTone::Warning,
        ));
    }
    let header = row("admin.detail.header", 2, header_children);

    // Instance lifecycle operations restart the target v-kernel and can stop
    // this very UI plugin from inside its own worker. Keep detail view
    // read-only; lifecycle changes go through `clevis vkernel` from the CLI.
    let action_buttons: Vec<UiNode> = Vec::new();
    let mut body: Vec<UiNode> = vec![
        row(
            "admin.detail.back.row",
            2,
            vec![button(
                "admin.detail.back_map",
                "Back to map",
                "admin.deselect",
                None,
                UiTone::Neutral,
                false,
            )],
        ),
        header,
        text("admin.detail.description", description, UiTextStyle::Muted),
    ];
    if !plugin.dependencies.status.is_empty()
        && plugin.dependencies.status != "active"
        && !plugin.dependencies.reason.is_empty()
    {
        let tone = plugin_dependency_issue_tone(plugin).unwrap_or(UiTone::Warning);
        body.push(row(
            "admin.detail.dependency_banner",
            2,
            vec![
                badge(
                    "admin.detail.dependency_banner.badge",
                    dependency_status_label(&plugin.dependencies.status),
                    tone,
                ),
                raw_text(
                    "admin.detail.dependency_banner.reason",
                    clip(&plugin.dependencies.reason, 500),
                    UiTextStyle::Small,
                ),
            ],
        ));
    }
    if !action_buttons.is_empty() {
        body.push(row("admin.detail.actions", 2, action_buttons));
    }
    if let Some(pending) = view.pending {
        let message = format!("{}? This changes the live control plane.", pending.label);
        body.push(panel(
            "admin.confirm.panel",
            Some(UiTone::Warning),
            vec![
                text("admin.confirm.label", "CONFIRM ACTION", UiTextStyle::Label),
                text(
                    "admin.confirm.message",
                    clip(&message, 700),
                    UiTextStyle::Body,
                ),
                row(
                    "admin.confirm.buttons",
                    2,
                    vec![
                        button(
                            "admin.confirm.ok",
                            "Confirm",
                            "admin.confirm",
                            None,
                            UiTone::Danger,
                            false,
                        ),
                        button(
                            "admin.confirm.cancel",
                            "Cancel",
                            "admin.cancel",
                            None,
                            UiTone::Neutral,
                            false,
                        ),
                    ],
                ),
            ],
        ));
    }
    body.push(tabs_row(view.detail_page));
    body.push(divider("admin.detail.tabs.divider"));
    let page_content = match view.detail_page {
        DetailPage::Overview => overview_page(plugin),
        DetailPage::Services => services_page(plugin),
        DetailPage::Access => access_page(plugin),
        DetailPage::Interfaces => match view.interface_path {
            Some(path) => interface_detail(plugin, path).unwrap_or_else(interface_missing_page),
            None => column("admin.detail.interfaces", 2, interfaces_page(plugin)),
        },
        DetailPage::History => history_page(plugin),
    };
    body.push(page_content);

    panel_grow(
        "admin.detail.panel",
        None,
        vec![column("admin.detail.body", 3, body)],
    )
}

fn audit_surface(view: &AdminView) -> UiSurface {
    let mut children = vec![row(
        "admin.audit.header",
        2,
        vec![
            label("admin.audit.title", "ACTIVITY"),
            spacer_grow("admin.audit.header.spacer"),
            badge(
                "admin.audit.count",
                format!("{} events", view.audit.len()),
                UiTone::Neutral,
            ),
            button(
                "admin.audit.hide",
                "Hide",
                "admin.activity.toggle",
                None,
                UiTone::Neutral,
                false,
            ),
        ],
    )];
    if let Some(error) = view.remote_error {
        children.push(row(
            "admin.audit.remote_error.row",
            2,
            vec![
                badge(
                    "admin.audit.remote_error.badge",
                    "UI BRIDGE",
                    UiTone::Danger,
                ),
                text(
                    "admin.audit.remote_error.text",
                    clip(error, 400),
                    UiTextStyle::Small,
                ),
            ],
        ));
    }
    if view.audit.is_empty() {
        children.push(text(
            "admin.audit.empty",
            "No audit events yet.",
            UiTextStyle::Muted,
        ));
    } else {
        let mut entries = Vec::new();
        for event in view.audit.iter().take(12) {
            let outcome_tone = match event.outcome.as_str() {
                "ok" | "allowed" => UiTone::Success,
                "denied" | "error" | "failed" => UiTone::Danger,
                _ => UiTone::Neutral,
            };
            let mut entry = vec![row(
                &format!("admin.audit.event.{}.header", event.seq),
                2,
                vec![
                    text(
                        &format!("admin.audit.event.{}.seq", event.seq),
                        format!("#{}", event.seq),
                        UiTextStyle::Mono,
                    ),
                    text(
                        &format!("admin.audit.event.{}.action", event.seq),
                        event.action.clone(),
                        UiTextStyle::Strong,
                    ),
                    spacer_grow(&format!("admin.audit.event.{}.spacer", event.seq)),
                    badge(
                        &format!("admin.audit.event.{}.outcome", event.seq),
                        event.outcome.clone(),
                        outcome_tone,
                    ),
                ],
            )];
            let target = if event.target.is_empty() {
                event.actor.clone()
            } else {
                format!("{} · {}", event.actor, event.target)
            };
            entry.push(text(
                &format!("admin.audit.event.{}.target", event.seq),
                clip(&target, 160),
                UiTextStyle::Small,
            ));
            if !event.detail.is_empty() {
                entry.push(text(
                    &format!("admin.audit.event.{}.detail", event.seq),
                    clip(&event.detail, 160),
                    UiTextStyle::Small,
                ));
            }
            entries.push(column(
                &format!("admin.audit.event.{}", event.seq),
                1,
                entry,
            ));
        }
        children.push(column("admin.audit.list", 2, entries));
    }
    local_surface_in_category(
        "clevis.audit",
        Some(DEFAULT_SETTINGS_CATEGORY),
        UiSlot::Right,
        100,
        panel_grow("admin.audit.panel", None, children),
    )
}

pub(crate) const LAUNCH_PAGE_SIZE: usize = 48;

fn launch_locale() -> &'static str {
    match i18n::current() {
        i18n::Language::Zh => "zh-CN",
        i18n::Language::En => "en-US",
    }
}

fn launch_entry_panel(entry: &LaunchEntryView, locale: &str) -> UiNode {
    let slug = clip(&id_part(&entry.id), 64);
    let prefix = format!("launch.entry.{slug}");
    let (display_title, display_description) = entry.display_text(locale);
    let title = if !display_title.trim().is_empty() {
        display_title
    } else if !entry.id.trim().is_empty() {
        entry.id.clone()
    } else if !entry.owner_id().is_empty() {
        entry.owner_id()
    } else {
        "Launch entry".to_string()
    };
    let enabled_label = entry.enabled_label();
    let subtitle = format!(
        "{} · {} · {} · {} · {}",
        entry.owner_id(),
        entry.target(),
        entry.package_label(),
        i18n::localize(enabled_label),
        i18n::localize(entry.autostart_summary()),
    );
    let summary = data_list_item(
        &format!("{prefix}.summary"),
        &title,
        Some(&subtitle),
        Some(enabled_label),
        if entry.enabled {
            UiTone::Success
        } else {
            UiTone::Neutral
        },
        "admin.refresh",
        None,
        false,
        None,
        None,
    );
    let mut children = vec![summary];
    if !display_description.trim().is_empty() {
        children.push(raw_text(
            &format!("{prefix}.description"),
            clip(&display_description, 500),
            UiTextStyle::Small,
        ));
    }
    let enabled_value = if entry.enabled { "enabled" } else { "disabled" };
    children.push(grid(
        &format!("{prefix}.meta"),
        2,
        vec![
            kv(
                &format!("{prefix}.kv.owner"),
                "Owner/id",
                entry.owner_id(),
                UiTone::Neutral,
            ),
            kv(
                &format!("{prefix}.kv.target"),
                "Target",
                entry.target(),
                UiTone::Neutral,
            ),
            kv(
                &format!("{prefix}.kv.package"),
                "Package",
                entry.package_label(),
                UiTone::Neutral,
            ),
            kv(
                &format!("{prefix}.kv.enabled"),
                "Enabled",
                enabled_value,
                if entry.enabled {
                    UiTone::Success
                } else {
                    UiTone::Neutral
                },
            ),
            kv(
                &format!("{prefix}.kv.autostart"),
                "Autostart",
                entry.autostart_value(),
                if entry.autostart.registered {
                    UiTone::Success
                } else {
                    UiTone::Neutral
                },
            ),
        ],
    ));
    let autostart_button = if entry.autostart.registered {
        compact_button(
            &format!("{prefix}.autostart.disable"),
            "Disable autostart",
            "launch.autostart.disable",
            Some(json!({"id": entry.id})),
            UiTone::Warning,
            false,
            false,
        )
    } else {
        compact_button(
            &format!("{prefix}.autostart.enable"),
            "Enable autostart",
            "launch.autostart.enable",
            Some(json!({"id": entry.id})),
            UiTone::Info,
            false,
            false,
        )
    };
    let mut action_children = vec![autostart_button];
    if entry.autostart.registered && !entry.autostart.active {
        action_children.push(badge(
            &format!("{prefix}.autostart.inactive"),
            "inactive",
            UiTone::Warning,
        ));
    }
    children.push(row(&format!("{prefix}.actions"), 2, action_children));
    let package_button = |format: &str, label: &str| {
        compact_button(
            &format!("{prefix}.package.{format}"),
            label,
            "launch.package",
            Some(json!({"id": entry.id, "format": format})),
            UiTone::Info,
            false,
            false,
        )
    };
    children.push(row(
        &format!("{prefix}.package"),
        2,
        vec![
            package_button("portable", "Package portable"),
            package_button("deb", "Package DEB"),
            package_button("rpm", "Package RPM"),
            package_button("windows", "Package Windows"),
        ],
    ));
    panel(
        &prefix,
        None,
        vec![column(&format!("{prefix}.body"), 2, children)],
    )
}

fn desktop_launcher_path() -> Option<std::path::PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    let root = if dir.file_name().and_then(|name| name.to_str()) == Some("bin") {
        dir.parent()?
    } else {
        dir
    };
    let candidates = [
        root.join("bin").join("clevis-desktop.exe"),
        root.join("bin").join("clevis-desktop"),
        root.join("clevis-desktop.exe"),
        root.join("clevis-desktop"),
    ];
    candidates.into_iter().find(|path| path.is_file())
}

fn launch_surface(view: &AdminView) -> UiSurface {
    let locale = launch_locale();
    let total = view.launch_entries.len();
    let total_pages = if total == 0 {
        1
    } else {
        total.div_ceil(LAUNCH_PAGE_SIZE)
    };
    let page = view.launch_page.min(total_pages - 1);
    let mut header = vec![
        text("launch.title", "Launch Guides", UiTextStyle::Heading),
        spacer_grow("launch.header.spacer"),
    ];
    if total_pages > 1 {
        header.push(compact_button(
            "launch.page.prev",
            "Previous",
            "launch.page.prev",
            None,
            UiTone::Neutral,
            false,
            page == 0,
        ));
        header.push(text(
            "launch.page.label",
            format!("Page {}/{}", page + 1, total_pages),
            UiTextStyle::Small,
        ));
        header.push(compact_button(
            "launch.page.next",
            "Next",
            "launch.page.next",
            None,
            UiTone::Neutral,
            false,
            page + 1 >= total_pages,
        ));
    }
    header.push(compact_button(
        "launch.refresh",
        "Refresh",
        "admin.refresh",
        None,
        UiTone::Neutral,
        false,
        false,
    ));
    let mut children = vec![
        row("launch.header", 2, header),
        text(
            "launch.description",
            "Desktop entry and optional /common/registry startup entries.",
            UiTextStyle::Muted,
        ),
    ];
    if let Some(error) = view.launch_error {
        children.push(row(
            "launch.error.row",
            2,
            vec![
                badge("launch.error.badge", "ERROR", UiTone::Danger),
                raw_text("launch.error.text", clip(error, 700), UiTextStyle::Small),
            ],
        ));
    }
    if let Some(feedback) = view.launch_feedback {
        let (badge_label, tone) = match feedback.tone {
            UiTone::Danger => ("ERROR", UiTone::Danger),
            UiTone::Warning => ("NOTICE", UiTone::Warning),
            UiTone::Success => ("OK", UiTone::Success),
            UiTone::Info => ("INFO", UiTone::Info),
            UiTone::Neutral => ("INFO", UiTone::Neutral),
        };
        let summary = clip(&feedback.text, 150);
        children.push(list_item(
            "launch.feedback",
            "Last package result",
            Some(&summary),
            Some(badge_label),
            tone,
            "admin.refresh",
            None,
            false,
            None,
            None,
        ));
        children.push(raw_text(
            "launch.feedback.detail",
            clip(&feedback.text, 1000),
            UiTextStyle::Small,
        ));
    }
    if view.launch_entries.is_empty() {
        let desktop = desktop_launcher_path()
            .map(|path| path.display().to_string())
            .unwrap_or_else(|| "clevis-desktop launcher not found next to clevis-host".into());
        children.push(panel(
            "launch.desktop.panel",
            Some(UiTone::Info),
            vec![
                label("launch.desktop.heading", "Desktop entry"),
                text("launch.desktop.title", "Clevis Desktop", UiTextStyle::Strong),
                raw_text("launch.desktop.path", desktop, UiTextStyle::Small),
                text(
                    "launch.desktop.note",
                    "The Clevis / Clevis Compact shortcuts start the installer-provided clevis-desktop launcher, which spawns clevis-host directly. It is not registered as a /common/registry kind=launch entry, and Kernel mode does not manage legacy launch entries or autostart.",
                    UiTextStyle::Muted,
                ),
            ],
        ));
        children.push(text(
            "launch.empty.title",
            "No Kernel-managed launch entries.",
            UiTextStyle::Muted,
        ));
    } else {
        let start = page * LAUNCH_PAGE_SIZE;
        let end = (start + LAUNCH_PAGE_SIZE).min(total);
        for entry in view.launch_entries.iter().take(end).skip(start) {
            children.push(launch_entry_panel(entry, locale));
        }
    }
    local_surface_in_category(
        "clevis.launch",
        Some(LAUNCH_SETTINGS_CATEGORY),
        UiSlot::Center,
        0,
        column("launch.page", 3, children),
    )
}

fn inspector_surface(view: &AdminView, plugin: &PluginSnapshot) -> UiSurface {
    let description = plugin
        .manifest
        .as_ref()
        .map(|manifest| manifest.description.clone())
        .filter(|description| !description.is_empty())
        .unwrap_or_else(|| "No manifest description".into());
    let state = plugin_state(plugin);
    let viewing_details = view.selected == Some(plugin.plugin_id.as_str());
    let (action_label, action, payload, tone) = if viewing_details {
        ("Back to graph", "admin.deselect", None, UiTone::Neutral)
    } else {
        (
            "Open details",
            "admin.open_detail",
            Some(json!({"plugin_id": plugin.plugin_id})),
            UiTone::Info,
        )
    };
    let children = vec![
        row(
            "admin.inspector.header",
            2,
            vec![
                label("admin.inspector.title", "INSPECTOR"),
                spacer_grow("admin.inspector.header.spacer"),
                badge(
                    "admin.inspector.badge.version",
                    format!("v{}", plugin.version),
                    UiTone::Neutral,
                ),
            ],
        ),
        row(
            "admin.inspector.identity",
            2,
            vec![
                text(
                    "admin.inspector.name",
                    clip(&plugin.plugin_id, 60),
                    UiTextStyle::Heading,
                ),
                badge(
                    "admin.inspector.badge.state",
                    state,
                    state_tone(plugin.enabled, state),
                ),
            ],
        ),
        text(
            "admin.inspector.description",
            clip(&description, 180),
            UiTextStyle::Small,
        ),
        grid(
            "admin.inspector.facts",
            2,
            vec![
                mono_field("admin.inspector.fact.path", "Path", &plugin.path),
                kv(
                    "admin.inspector.fact.generation",
                    "Generation",
                    plugin.generation.to_string(),
                    UiTone::Neutral,
                ),
            ],
        ),
        button(
            "admin.inspector.action",
            action_label,
            action,
            payload,
            tone,
            false,
        ),
    ];
    local_surface_in_category(
        "clevis.inspector",
        Some(DEFAULT_SETTINGS_CATEGORY),
        UiSlot::Right,
        0,
        panel("admin.inspector.panel", None, children),
    )
}

pub fn local_surfaces(view: &AdminView) -> Vec<UiSurface> {
    if !view.settings_open {
        return Vec::new();
    }
    let mut surfaces = vec![top_surface(view)];
    if !view.kernel_sidebar_collapsed {
        surfaces.push(crate::kernel::instance_selector_surface(view));
    }
    if view.kernel_create_open {
        surfaces.push(crate::kernel::create_vkernel_surface(view));
    } else {
        surfaces.push(core_center_surface(view));
    }
    if let Some(snapshot) = view.snapshot {
        let target = view.focused.or(view.selected);
        if let Some(plugin) = selected_plugin(snapshot, target) {
            surfaces.push(inspector_surface(view, plugin));
        }
    }
    if view.show_activity {
        surfaces.push(audit_surface(view));
    }
    surfaces.push(launch_surface(view));
    surfaces.push(general::general_surface(view.appearance, view.system_dark));
    surfaces.push(crate::kernel::repo_browser_surface(view));
    surfaces.push(crate::kernel::data_location_surface(view));
    surfaces
}

#[cfg(test)]
mod tests {
    use super::{
        normalize_folder, parent_folder, path_within, resolve_folder, ControlSnapshot,
        PluginSnapshot,
    };

    fn plugin_at(path: &str) -> PluginSnapshot {
        PluginSnapshot {
            plugin_id: "deep".into(),
            version: "0.1.0".into(),
            path: path.into(),
            generation: 1,
            state: "accepting".into(),
            active_calls: 0,
            services: Vec::new(),
            manifest: None,
            grants: Vec::new(),
            inherited_grants: Vec::new(),
            effective_grants: Vec::new(),
            retired: Vec::new(),
            trust_class: "ordinary".into(),
            enabled: true,
            auto_load: false,
            artifact_hash: String::new(),
            library_path: String::new(),
            manifest_path: String::new(),
            state_schema: 0,
            priority: 0,
            declared_mount: None,
            dependencies: Default::default(),
        }
    }

    #[test]
    fn import_paths_match_on_segment_boundaries() {
        assert!(path_within("/ui", "/ui/ui-demo"));
        assert!(path_within("/ui/bridge", "/ui/bridge"));
        assert!(path_within("/ui/", "/ui/bridge"));
        assert!(!path_within("/ui/bridge", "/ui/bridge2"));
        assert!(!path_within("/ui", "/uix"));
        assert!(!path_within("/demo/a", "/demo/b"));
    }

    #[test]
    fn folder_navigation_supports_deep_paths() {
        let snapshot = ControlSnapshot {
            backend: "NativeBackend".into(),
            plugins: vec![plugin_at("/a/b/c/deep")],
            scope_policies: Vec::new(),
            snapshot_seq: 0,
        };
        assert_eq!(normalize_folder("a//b/c/"), "/a/b/c");
        assert_eq!(parent_folder("/a/b/c"), "/a/b");
        assert_eq!(parent_folder("/a"), "");
        assert_eq!(resolve_folder(&snapshot, "/a/b/c"), "/a/b/c");
        assert_eq!(resolve_folder(&snapshot, "/a/b/c/deep"), "/a/b/c");
        assert_eq!(resolve_folder(&snapshot, "/a/b/c/missing"), "/a/b/c");
        assert_eq!(resolve_folder(&snapshot, "/missing/x"), "");
    }
}

#[cfg(test)]
mod launch_tests {
    use super::{
        launch_locale, local_surfaces, AdminView, DetailPage, LaunchEntryView, Notice, UiNode,
        UiSlot, UiTextStyle, UiTone,
    };
    use crate::launch::{
        AutostartRecordView, LaunchAutostartStatus, LaunchLocalizedText, LaunchPackageMetadata,
    };
    use crate::AppearanceSettings;
    use serde_json::json;

    fn sample_entry() -> LaunchEntryView {
        LaunchEntryView {
            owner: "cli".into(),
            id: "package.demo".into(),
            kind: "launch".into(),
            title: "Package Demo".into(),
            description: "Launch the storage demo keys view".into(),
            localized: vec![
                LaunchLocalizedText {
                    locale: "zh-CN".into(),
                    title: "打包演示".into(),
                    description: "打开存储演示键列表".into(),
                },
                LaunchLocalizedText {
                    locale: "en-US".into(),
                    title: "Package Demo".into(),
                    description: "Launch the storage demo keys view".into(),
                },
            ],
            enabled: true,
            target_service: "/demo/storage-demo".into(),
            target_method: "keys".into(),
            order: 10,
            package: LaunchPackageMetadata {
                name: "clevis-entry-package-demo".into(),
                version: "0.1.0".into(),
                vendor: "Clevis".into(),
                homepage: String::new(),
                license: "LicenseRef-Proprietary".into(),
                categories: "Utility;".into(),
            },
            socket: String::new(),
            autostart: LaunchAutostartStatus {
                registered: true,
                active: true,
                record: Some(AutostartRecordView {
                    version: 1,
                    entry_id: "package.demo".into(),
                    owner: "cli".into(),
                    title: "Package Demo".into(),
                    package: "clevis-entry-package-demo".into(),
                    package_version: "0.1.0".into(),
                    source: "portable-installer".into(),
                    registered_at_ms: 0,
                }),
            },
        }
    }

    fn disabled_entry() -> LaunchEntryView {
        LaunchEntryView {
            owner: "storage-demo".into(),
            id: "storage.demo".into(),
            kind: "launch".into(),
            title: "Storage Demo".into(),
            description: "Open storage demo".into(),
            localized: Vec::new(),
            enabled: false,
            target_service: "/demo/storage-demo".into(),
            target_method: "load".into(),
            order: 20,
            package: LaunchPackageMetadata {
                name: "clevis-entry-storage-demo".into(),
                version: "0.2.0".into(),
                ..Default::default()
            },
            socket: String::new(),
            autostart: LaunchAutostartStatus::default(),
        }
    }

    fn admin_view<'a>(
        entries: &'a [LaunchEntryView],
        error: Option<&'a str>,
        feedback: Option<&'a Notice>,
    ) -> AdminView<'a> {
        AdminView {
            snapshot: None,
            audit: &[],
            admin_error: None,
            remote_error: None,
            selected: None,
            detail_page: DetailPage::default(),
            interface_path: None,
            focused: None,
            folder: "",
            graph_zoom: 1.0,
            show_activity: false,
            settings_open: true,
            pending: None,
            notice: None,
            launch_entries: entries,
            launch_error: error,
            launch_feedback: feedback,
            launch_page: 0,
            appearance: AppearanceSettings::default(),
            system_dark: false,
            kernel_state: crate::kernel::empty_kernel_ui(),
            kernel_selected_plugins: crate::kernel::empty_selected_plugins(),
            kernel_view_instance: None,
            kernel_tree_mode: crate::kernel::TreeViewMode::default(),
            kernel_tree_folder: "",
            kernel_repo_folder: "",
            kernel_sidebar_collapsed: false,
            kernel_create_open: false,
            kernel_tree_density: crate::kernel::TreeDensity::default(),
            kernel_detail_plugin: None,
            kernel_instance_menu: None,
        }
    }

    fn find_node<'a>(node: &'a UiNode, id: &str) -> Option<&'a UiNode> {
        if node.id() == id {
            return Some(node);
        }
        for child in node.children() {
            if let Some(found) = find_node(child, id) {
                return Some(found);
            }
        }
        None
    }

    fn node_count(node: &UiNode) -> usize {
        1 + node.children().iter().map(node_count).sum::<usize>()
    }

    #[test]
    fn launch_surface_lists_entries_and_controls() {
        let entries = vec![sample_entry(), disabled_entry()];
        let view = admin_view(&entries, None, None);
        let surfaces = local_surfaces(&view);

        let launch = surfaces
            .iter()
            .find(|surface| surface.contribution.surface_id == "clevis.launch")
            .expect("launch surface");
        assert_eq!(launch.contribution.category.as_deref(), Some("launch"));
        assert_eq!(launch.contribution.category_or_default(), "launch");
        assert_eq!(launch.contribution.window, "settings");
        assert_eq!(launch.contribution.slot, UiSlot::Center);
        assert_eq!(launch.contribution.order, 0);
        assert_eq!(
            clevis_ui::validate_contribution(&launch.contribution),
            Ok(())
        );

        let general = surfaces
            .iter()
            .find(|surface| surface.contribution.surface_id == "clevis.general")
            .expect("general surface");
        assert_eq!(general.contribution.category.as_deref(), Some("general"));
        assert_eq!(general.contribution.window, "settings");
        assert_eq!(
            clevis_ui::validate_contribution(&general.contribution),
            Ok(())
        );

        // Existing Core surfaces keep their category and are unaffected.
        let core: Vec<_> = surfaces
            .iter()
            .filter(|surface| {
                !matches!(
                    surface.contribution.surface_id.as_str(),
                    "clevis.launch"
                        | "clevis.general"
                        | "clevis.kernel"
                        | "clevis.kernel.repo"
                        | "clevis.data"
                )
            })
            .collect();
        assert!(!core.is_empty());
        assert!(core
            .iter()
            .all(|surface| surface.contribution.category_or_default() == "core"));
        assert!(core
            .iter()
            .any(|surface| surface.contribution.surface_id == "clevis.status"));

        let root = &launch.contribution.root;
        let entry = &entries[0];
        let (expected_title, expected_description) = entry.display_text(launch_locale());

        let summary = find_node(root, "launch.entry.package.demo.summary").expect("summary");
        match summary {
            UiNode::ListItem {
                title,
                subtitle,
                badge,
                badge_tone,
                action,
                payload,
                selected,
                disabled,
                ..
            } => {
                assert_eq!(title, &expected_title);
                let subtitle = subtitle.as_deref().expect("subtitle");
                assert!(subtitle.contains("cli/package.demo"), "{subtitle}");
                assert!(subtitle.contains("/demo/storage-demo keys"), "{subtitle}");
                assert!(
                    subtitle.contains("clevis-entry-package-demo 0.1.0"),
                    "{subtitle}"
                );
                assert!(
                    subtitle.contains(&crate::i18n::localize("Enabled")),
                    "{subtitle}"
                );
                assert!(
                    subtitle.contains(&crate::i18n::localize("Autostart on")),
                    "{subtitle}"
                );
                assert_eq!(
                    badge.as_deref(),
                    Some(crate::i18n::localize("Enabled").as_str())
                );
                assert_eq!(*badge_tone, UiTone::Success);
                assert_eq!(action, "admin.refresh");
                assert!(payload.is_none());
                assert!(!*selected);
                assert!(!*disabled);
            }
            other => panic!("unexpected summary node: {other:?}"),
        }

        let description = find_node(root, "launch.entry.package.demo.description").expect("desc");
        match description {
            UiNode::Text { text, .. } => assert_eq!(text, &expected_description),
            other => panic!("unexpected description node: {other:?}"),
        }

        match find_node(root, "launch.entry.package.demo.kv.owner").expect("owner kv") {
            UiNode::KeyValue { value, .. } => assert_eq!(value, "cli/package.demo"),
            other => panic!("unexpected owner kv: {other:?}"),
        }
        match find_node(root, "launch.entry.package.demo.kv.target").expect("target kv") {
            UiNode::KeyValue { value, .. } => assert_eq!(value, "/demo/storage-demo keys"),
            other => panic!("unexpected target kv: {other:?}"),
        }
        match find_node(root, "launch.entry.package.demo.kv.package").expect("package kv") {
            UiNode::KeyValue { value, .. } => {
                assert_eq!(value, "clevis-entry-package-demo 0.1.0")
            }
            other => panic!("unexpected package kv: {other:?}"),
        }
        match find_node(root, "launch.entry.package.demo.kv.enabled").expect("enabled kv") {
            UiNode::KeyValue { value, .. } => assert_eq!(value, "enabled"),
            other => panic!("unexpected enabled kv: {other:?}"),
        }
        match find_node(root, "launch.entry.package.demo.kv.autostart").expect("autostart kv") {
            UiNode::KeyValue { value, .. } => assert_eq!(value, "on (portable-installer)"),
            other => panic!("unexpected autostart kv: {other:?}"),
        }

        let disable = find_node(root, "launch.entry.package.demo.autostart.disable")
            .expect("disable autostart button");
        match disable {
            UiNode::Button {
                label,
                action,
                payload,
                disabled,
                compact,
                ..
            } => {
                assert_eq!(label, &crate::i18n::localize("Disable autostart"));
                assert_eq!(action, "launch.autostart.disable");
                assert_eq!(payload.as_ref(), Some(&json!({"id": "package.demo"})));
                assert!(!*disabled);
                assert!(*compact);
            }
            other => panic!("unexpected autostart button: {other:?}"),
        }
        assert!(find_node(root, "launch.entry.package.demo.autostart.enable").is_none());

        for (format, label) in [
            ("portable", "Package portable"),
            ("deb", "Package DEB"),
            ("rpm", "Package RPM"),
            ("windows", "Package Windows"),
        ] {
            let id = format!("launch.entry.package.demo.package.{format}");
            let node = find_node(root, &id).unwrap_or_else(|| panic!("missing {id}"));
            match node {
                UiNode::Button {
                    label: actual_label,
                    action,
                    payload,
                    disabled,
                    compact,
                    ..
                } => {
                    assert_eq!(actual_label, &crate::i18n::localize(label));
                    assert_eq!(action, "launch.package");
                    assert_eq!(
                        payload.as_ref(),
                        Some(&json!({"id": "package.demo", "format": format}))
                    );
                    assert!(!*disabled);
                    assert!(*compact);
                }
                other => panic!("unexpected package button: {other:?}"),
            }
        }

        // Disabled entry without autostart registration.
        let disabled_summary =
            find_node(root, "launch.entry.storage.demo.summary").expect("disabled summary");
        match disabled_summary {
            UiNode::ListItem {
                title,
                subtitle,
                badge,
                badge_tone,
                ..
            } => {
                assert_eq!(title, "Storage Demo");
                let subtitle = subtitle.as_deref().expect("subtitle");
                assert!(subtitle.contains("storage-demo/storage.demo"), "{subtitle}");
                assert!(
                    subtitle.contains(&crate::i18n::localize("Disabled")),
                    "{subtitle}"
                );
                assert!(
                    subtitle.contains(&crate::i18n::localize("Autostart off")),
                    "{subtitle}"
                );
                assert_eq!(
                    badge.as_deref(),
                    Some(crate::i18n::localize("Disabled").as_str())
                );
                assert_eq!(*badge_tone, UiTone::Neutral);
            }
            other => panic!("unexpected disabled summary: {other:?}"),
        }
        match find_node(root, "launch.entry.storage.demo.kv.autostart").expect("autostart kv") {
            UiNode::KeyValue { value, .. } => assert_eq!(value, "off"),
            other => panic!("unexpected autostart kv: {other:?}"),
        }
        let enable = find_node(root, "launch.entry.storage.demo.autostart.enable")
            .expect("enable autostart button");
        match enable {
            UiNode::Button {
                label,
                action,
                payload,
                disabled,
                ..
            } => {
                assert_eq!(label, &crate::i18n::localize("Enable autostart"));
                assert_eq!(action, "launch.autostart.enable");
                assert_eq!(payload.as_ref(), Some(&json!({"id": "storage.demo"})));
                assert!(!*disabled);
            }
            other => panic!("unexpected autostart button: {other:?}"),
        }
        assert!(find_node(root, "launch.entry.storage.demo.package.portable").is_some());
        let disabled_portable =
            find_node(root, "launch.entry.storage.demo.package.portable").unwrap();
        match disabled_portable {
            UiNode::Button { disabled, .. } => assert!(!*disabled),
            other => panic!("unexpected package button: {other:?}"),
        }
    }

    #[test]
    fn launch_surface_shows_empty_state_error_and_feedback() {
        let long_message = format!(
            "Built portable: /tmp/clevis/out/{}",
            "very-long-directory-name/".repeat(12)
        );
        let feedback = Notice {
            text: long_message.clone(),
            tone: UiTone::Success,
        };
        let view = admin_view(&[], Some("launch.entries unavailable"), Some(&feedback));
        let surfaces = local_surfaces(&view);
        let launch = surfaces
            .iter()
            .find(|surface| surface.contribution.surface_id == "clevis.launch")
            .expect("launch surface");
        let root = &launch.contribution.root;

        match find_node(root, "launch.empty.title").expect("empty title") {
            UiNode::Text { text, .. } => {
                assert_eq!(
                    text,
                    &crate::i18n::localize("No Kernel-managed launch entries.")
                );
            }
            other => panic!("unexpected empty node: {other:?}"),
        }
        assert!(find_node(root, "launch.desktop.panel").is_some());
        assert!(find_node(root, "launch.desktop.note").is_some());
        match find_node(root, "launch.error.badge").expect("error badge") {
            UiNode::Badge { text, tone, .. } => {
                assert_eq!(text, &crate::i18n::localize("ERROR"));
                assert_eq!(*tone, UiTone::Danger);
            }
            other => panic!("unexpected error badge: {other:?}"),
        }
        match find_node(root, "launch.error.text").expect("error text") {
            UiNode::Text { text, .. } => assert!(text.contains("launch.entries unavailable")),
            other => panic!("unexpected error text: {other:?}"),
        }
        match find_node(root, "launch.feedback").expect("feedback item") {
            UiNode::ListItem {
                title,
                subtitle,
                badge,
                action,
                payload,
                selected,
                ..
            } => {
                assert_eq!(title, &crate::i18n::localize("Last package result"));
                let subtitle = subtitle.as_deref().expect("feedback subtitle");
                assert!(subtitle.ends_with("..."));
                assert!(subtitle.chars().count() <= 150);
                assert_eq!(badge.as_deref(), Some(crate::i18n::localize("OK").as_str()));
                assert_eq!(action, "admin.refresh");
                assert!(payload.is_none());
                assert!(!*selected);
            }
            other => panic!("unexpected feedback item: {other:?}"),
        }
        match find_node(root, "launch.feedback.detail").expect("feedback detail") {
            UiNode::Text { text, style, .. } => {
                assert_eq!(text, &long_message);
                assert_eq!(*style, UiTextStyle::Small);
            }
            other => panic!("unexpected feedback detail: {other:?}"),
        }

        // Without error/feedback the nodes are omitted.
        let plain_view = admin_view(&[], None, None);
        let plain = local_surfaces(&plain_view);
        let plain_launch = plain
            .iter()
            .find(|surface| surface.contribution.surface_id == "clevis.launch")
            .expect("launch surface");
        assert!(find_node(&plain_launch.contribution.root, "launch.error.badge").is_none());
        assert!(find_node(&plain_launch.contribution.root, "launch.feedback").is_none());

        // Settings-closed produces no local surfaces at all.
        let mut closed = admin_view(&[], None, None);
        closed.settings_open = false;
        assert!(local_surfaces(&closed).is_empty());
    }

    #[test]
    fn launch_surface_keeps_registry_title_verbatim() {
        let mut entry = sample_entry();
        entry.title = "Settings".into();
        entry.localized.clear();
        let entries = vec![entry];
        let view = admin_view(&entries, None, None);
        let surfaces = local_surfaces(&view);
        let launch = surfaces
            .iter()
            .find(|surface| surface.contribution.surface_id == "clevis.launch")
            .expect("launch surface");
        match find_node(
            &launch.contribution.root,
            "launch.entry.package.demo.summary",
        )
        .expect("summary")
        {
            UiNode::ListItem { title, .. } => assert_eq!(title, "Settings"),
            other => panic!("unexpected summary: {other:?}"),
        }
    }

    #[test]
    fn launch_surface_stays_within_node_budget_for_many_entries() {
        let entries: Vec<LaunchEntryView> = (0..super::LAUNCH_PAGE_SIZE)
            .map(|index| {
                let mut entry = sample_entry();
                entry.id = format!("package.demo{index}");
                entry
            })
            .collect();
        let view = admin_view(&entries, None, None);
        let surfaces = local_surfaces(&view);
        let launch = surfaces
            .iter()
            .find(|surface| surface.contribution.surface_id == "clevis.launch")
            .expect("launch surface");
        assert!(node_count(&launch.contribution.root) <= 1024);
        assert_eq!(
            clevis_ui::validate_contribution(&launch.contribution),
            Ok(())
        );
    }

    #[test]
    fn launch_surface_paginates_so_all_entries_are_reachable() {
        let entries: Vec<LaunchEntryView> = (0..super::LAUNCH_PAGE_SIZE + 5)
            .map(|index| {
                let mut entry = sample_entry();
                entry.id = format!("package.demo{index}");
                entry
            })
            .collect();
        let mut view = admin_view(&entries, None, None);
        view.launch_page = 1;
        let surfaces = local_surfaces(&view);
        let launch = surfaces
            .iter()
            .find(|surface| surface.contribution.surface_id == "clevis.launch")
            .expect("launch surface");
        let root = &launch.contribution.root;
        assert!(find_node(root, "launch.entry.package.demo0.summary").is_none());
        let first_on_page = format!(
            "launch.entry.package.demo{}.summary",
            super::LAUNCH_PAGE_SIZE
        );
        assert!(find_node(root, &first_on_page).is_some());
        let last_id = format!(
            "launch.entry.package.demo{}.summary",
            super::LAUNCH_PAGE_SIZE + 4
        );
        assert!(find_node(root, &last_id).is_some());
        match find_node(root, "launch.page.prev").expect("prev button") {
            UiNode::Button {
                action, disabled, ..
            } => {
                assert_eq!(action, "launch.page.prev");
                assert!(!*disabled);
            }
            other => panic!("unexpected prev button: {other:?}"),
        }
        match find_node(root, "launch.page.next").expect("next button") {
            UiNode::Button {
                action, disabled, ..
            } => {
                assert_eq!(action, "launch.page.next");
                assert!(*disabled);
            }
            other => panic!("unexpected next button: {other:?}"),
        }
        match find_node(root, "launch.page.label").expect("page label") {
            UiNode::Text { text, .. } => assert_eq!(text, &crate::i18n::localize("Page 2/2")),
            other => panic!("unexpected page label: {other:?}"),
        }
        assert_eq!(
            clevis_ui::validate_contribution(&launch.contribution),
            Ok(())
        );
    }
}

#[cfg(test)]
mod dependency_tests {
    use super::{build_dependency_graph, dependencies_section, plugin_state, state_tone};
    use clevis_rpc::{
        DependencyImport, DependencyProvider, ImportInfo, PluginDependencies, PluginManifestInfo,
        PluginSnapshot, ProvideInfo,
    };
    use clevis_ui::{UiNode, UiTextStyle, UiTone};

    fn import(path: &str, version: u32, optional: bool) -> ImportInfo {
        ImportInfo {
            path: path.into(),
            version,
            description: String::new(),
            methods: Vec::new(),
            optional,
        }
    }

    fn manifest(
        id: &str,
        mount: &str,
        imports: Vec<ImportInfo>,
        provides: Vec<ProvideInfo>,
    ) -> PluginManifestInfo {
        PluginManifestInfo {
            plugin_id: id.into(),
            version: "0.1.0".into(),
            description: id.into(),
            imports,
            provides,
            mount: Some(mount.into()),
            state_schema: 1,
            priority: 0,
            concurrency: 1,
            backend: "native".into(),
            interface_hash: String::new(),
        }
    }

    fn plugin(
        id: &str,
        path: &str,
        state: &str,
        manifest: PluginManifestInfo,
        dependencies: PluginDependencies,
    ) -> PluginSnapshot {
        PluginSnapshot {
            plugin_id: id.into(),
            version: "0.1.0".into(),
            path: path.into(),
            generation: if state == "pending" { 0 } else { 1 },
            state: state.into(),
            active_calls: 0,
            services: Vec::new(),
            manifest: Some(manifest),
            grants: Vec::new(),
            inherited_grants: Vec::new(),
            effective_grants: Vec::new(),
            retired: Vec::new(),
            trust_class: "ordinary".into(),
            enabled: true,
            auto_load: true,
            artifact_hash: String::new(),
            library_path: format!("{id}/lib{id}.so"),
            manifest_path: format!("{id}/plugin.clevis"),
            state_schema: 1,
            priority: 0,
            declared_mount: Some(path.into()),
            dependencies,
        }
    }

    fn collect_text(node: &UiNode, out: &mut Vec<String>) {
        match node {
            UiNode::Column { children, .. }
            | UiNode::Row { children, .. }
            | UiNode::Grid { children, .. } => {
                for child in children {
                    collect_text(child, out);
                }
            }
            UiNode::Text { text, .. } => out.push(text.clone()),
            UiNode::Badge { text, .. } => out.push(text.clone()),
            UiNode::KeyValue { label, value, .. } => {
                out.push(label.clone());
                out.push(value.clone());
            }
            _ => {}
        }
    }

    #[test]
    fn graph_marks_required_missing_red_and_optional_missing_yellow() {
        let pending = plugin(
            "pending-demo",
            "/pending-demo",
            "pending",
            manifest(
                "pending-demo",
                "/pending-demo",
                vec![import("/missing/required", 1, false)],
                Vec::new(),
            ),
            PluginDependencies {
                status: "pending_missing".into(),
                reason: "no provider provides /missing/required v1".into(),
                imports: vec![DependencyImport {
                    path: "/missing/required".into(),
                    version: 1,
                    optional: false,
                    status: "pending_missing".into(),
                    reason: "no provider provides /missing/required v1".into(),
                    provider: None,
                    candidates: Vec::new(),
                }],
            },
        );
        let agent_tools = plugin(
            "agent-tools",
            "/agent/tools",
            "accepting",
            manifest(
                "agent-tools",
                "/agent/tools",
                vec![import("/common/clevis-gateway", 1, true)],
                Vec::new(),
            ),
            PluginDependencies {
                status: "optional_missing".into(),
                reason: "no provider provides /common/clevis-gateway v1".into(),
                imports: vec![DependencyImport {
                    path: "/common/clevis-gateway".into(),
                    version: 1,
                    optional: true,
                    status: "optional_missing".into(),
                    reason: "no provider provides /common/clevis-gateway v1".into(),
                    provider: None,
                    candidates: Vec::new(),
                }],
            },
        );
        let provider = plugin(
            "provider",
            "/provider",
            "accepting",
            manifest("provider", "/provider", Vec::new(), Vec::new()),
            PluginDependencies {
                status: "active".into(),
                reason: String::new(),
                imports: Vec::new(),
            },
        );
        let consumer = plugin(
            "consumer",
            "/consumer",
            "accepting",
            manifest(
                "consumer",
                "/consumer",
                vec![import("/svc", 1, false)],
                Vec::new(),
            ),
            PluginDependencies {
                status: "active".into(),
                reason: String::new(),
                imports: vec![DependencyImport {
                    path: "/svc".into(),
                    version: 1,
                    optional: false,
                    status: "active".into(),
                    reason: String::new(),
                    provider: Some(DependencyProvider {
                        plugin_id: "provider".into(),
                        version: 1,
                        priority: 0,
                        state: "active".into(),
                    }),
                    candidates: Vec::new(),
                }],
            },
        );
        let plugins = vec![&pending, &agent_tools, &provider, &consumer];
        assert_eq!(plugin_state(&pending), "pending");
        assert_eq!(state_tone(true, "pending"), UiTone::Danger);
        let (nodes, edges) = build_dependency_graph(&plugins, None);

        let node = |id: &str| {
            nodes
                .iter()
                .find(|node| node.id == id)
                .unwrap_or_else(|| panic!("missing node {id}"))
        };
        let pending_node = node("admin.map.node.pending-demo");
        assert_eq!(pending_node.badge_tone, UiTone::Danger);
        assert_eq!(pending_node.badge.as_deref(), Some("pending"));
        let required_missing = node("admin.map.missing.pending-demo.0");
        assert_eq!(required_missing.badge_tone, UiTone::Danger);
        assert_eq!(required_missing.badge.as_deref(), Some("MISSING"));
        assert_eq!(required_missing.label, "/missing/required");

        let loaded_node = node("admin.map.node.agent-tools");
        assert_eq!(loaded_node.badge_tone, UiTone::Success);
        assert_eq!(loaded_node.badge.as_deref(), Some("accepting"));
        let optional_missing = node("admin.map.missing.agent-tools.0");
        assert_eq!(optional_missing.badge_tone, UiTone::Warning);
        assert_eq!(optional_missing.badge.as_deref(), Some("OPTIONAL MISSING"));

        let pending_edge = edges
            .iter()
            .find(|edge| {
                edge.from == "admin.map.node.pending-demo"
                    && edge.to == "admin.map.missing.pending-demo.0"
            })
            .expect("pending edge");
        assert_eq!(pending_edge.tone, UiTone::Danger);
        assert_eq!(pending_edge.label.as_deref(), Some("/missing/required"));
        let optional_edge = edges
            .iter()
            .find(|edge| {
                edge.from == "admin.map.node.agent-tools"
                    && edge.to == "admin.map.missing.agent-tools.0"
            })
            .expect("optional edge");
        assert_eq!(optional_edge.tone, UiTone::Warning);
        let active_edge = edges
            .iter()
            .find(|edge| edge.from == "admin.map.node.consumer")
            .expect("consumer edge");
        assert_eq!(active_edge.to, "admin.map.node.provider");
        assert_eq!(active_edge.tone, UiTone::Neutral);
        assert!(
            edges
                .iter()
                .filter(|edge| edge.from == "admin.map.host")
                .count()
                >= 3
        );
    }

    #[test]
    fn dependency_section_reports_expected_version_and_provider_state() {
        let mismatch = plugin(
            "mismatch",
            "/mismatch",
            "pending",
            manifest(
                "mismatch",
                "/mismatch",
                vec![import("/svc", 1, false)],
                Vec::new(),
            ),
            PluginDependencies {
                status: "version_mismatch".into(),
                reason: "imports /svc v1 but provider provider provides v2".into(),
                imports: vec![DependencyImport {
                    path: "/svc".into(),
                    version: 1,
                    optional: false,
                    status: "version_mismatch".into(),
                    reason: "imports /svc v1 but provider provider provides v2".into(),
                    provider: Some(DependencyProvider {
                        plugin_id: "provider".into(),
                        version: 2,
                        priority: 5,
                        state: "active".into(),
                    }),
                    candidates: vec![DependencyProvider {
                        plugin_id: "provider".into(),
                        version: 2,
                        priority: 5,
                        state: "active".into(),
                    }],
                }],
            },
        );
        let section = dependencies_section(&mismatch).expect("dependency section");
        let mut texts = Vec::new();
        collect_text(&section, &mut texts);
        let joined = texts.join(" | ");
        assert!(joined.contains("/svc"), "{joined}");
        assert!(joined.contains("expected v1"), "{joined}");
        assert!(joined.contains("version mismatch"), "{joined}");
        assert!(joined.contains("provider provider v2"), "{joined}");
        assert!(joined.contains("priority 5"), "{joined}");
        assert!(joined.contains("active"), "{joined}");
        assert!(
            joined.contains("imports /svc v1 but provider provider provides v2"),
            "{joined}"
        );
        let _ = UiTextStyle::Small;
    }
}
