//! Unified instance selector, per-instance plugin tree explorer, and plugin repo browser.

use super::panels::{create_panel, services_panel};
use super::tree::{build_mount_tree, parent_folder_path, MountFolder, TreePlugin};
use super::ui::*;
use super::vkernels::{join_list, phase_label, phase_tone};
use super::{choose_instance_id, TreeViewMode};
use crate::admin::AdminView;
use clevis_rpc::VKernelInfo;
use clevis_ui::{
    UiGraphEdge, UiGraphNode, UiIcon, UiNode, UiSlot, UiSurface, UiTextStyle, UiTone,
    DEFAULT_SETTINGS_CATEGORY,
};
use serde_json::json;

const MAX_TREE_ROWS: usize = 200;
const MAX_FOLDER_ITEMS: usize = 300;

fn node_tag(raw: &str) -> String {
    // FNV-1a 64-bit suffix keeps sanitized node ids unique for non-ASCII or
    // punctuation-differing sibling names.
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in raw.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{}_{hash:x}", node_id_part(raw))
}

fn cap_folder_items(items: &mut Vec<UiNode>, total: usize) {
    if total > MAX_FOLDER_ITEMS {
        items.truncate(MAX_FOLDER_ITEMS);
        items.push(raw_text(
            "clevis.folder.items.capped",
            format!("Folder has {total} items; showing first {MAX_FOLDER_ITEMS}"),
            UiTextStyle::Small,
        ));
    }
}

fn instance_lifecycle_buttons(info: &VKernelInfo) -> UiNode {
    let safe_id = node_id_part(&info.id);
    let start_disabled = info.running || !info.enabled;
    let stop_disabled = !info.running;
    let switch_disabled = info.current || !info.enabled;
    let enable_or_disable = if info.enabled {
        button(
            &format!("clevis.kernel.row.{safe_id}.disable"),
            "Disable",
            "vkernel.disable",
            Some(json!({"id": info.id})),
            UiTone::Warning,
            false,
            false,
            true,
        )
    } else {
        button(
            &format!("clevis.kernel.row.{safe_id}.enable"),
            "Enable",
            "vkernel.enable",
            Some(json!({"id": info.id})),
            UiTone::Success,
            false,
            false,
            true,
        )
    };
    row(
        &format!("clevis.kernel.row.{safe_id}.actions"),
        2,
        vec![
            button(
                &format!("clevis.kernel.row.{safe_id}.start"),
                "Start",
                "vkernel.start",
                Some(json!({"id": info.id})),
                UiTone::Success,
                false,
                start_disabled,
                true,
            ),
            button(
                &format!("clevis.kernel.row.{safe_id}.stop"),
                "Stop",
                "vkernel.stop",
                Some(json!({"id": info.id})),
                UiTone::Warning,
                false,
                stop_disabled,
                true,
            ),
            enable_or_disable,
            button(
                &format!("clevis.kernel.row.{safe_id}.switch"),
                "Switch",
                "vkernel.switch",
                Some(json!({"id": info.id})),
                UiTone::Info,
                false,
                switch_disabled,
                true,
            ),
        ],
    )
}

fn breadcrumb_row(id_prefix: &str, action: &str, current_folder: &str) -> UiNode {
    let mut children = Vec::new();
    let parent = parent_folder_path(current_folder);
    children.push(button(
        &format!("{id_prefix}.up"),
        "Up",
        action,
        Some(json!({"path": parent})),
        UiTone::Neutral,
        false,
        current_folder.is_empty(),
        true,
    ));
    children.push(button_raw(
        &format!("{id_prefix}.root"),
        "/",
        action,
        Some(json!({"path": ""})),
        UiTone::Neutral,
        current_folder.is_empty(),
        false,
        true,
    ));
    let mut prefix = String::new();
    for (index, segment) in current_folder
        .split('/')
        .filter(|segment| !segment.is_empty())
        .enumerate()
    {
        children.push(raw_text(
            &format!("{id_prefix}.sep.{index}"),
            "›",
            UiTextStyle::Small,
        ));
        prefix.push('/');
        prefix.push_str(segment);
        children.push(button_raw(
            &format!("{id_prefix}.crumb.{}", node_id_part(&prefix)),
            segment,
            action,
            Some(json!({"path": prefix.clone()})),
            UiTone::Neutral,
            prefix == current_folder,
            false,
            true,
        ));
    }
    row(&format!("{id_prefix}.row"), 2, children)
}

fn folder_list_items(folder: &MountFolder, prefix: &str, action: &str, out: &mut Vec<UiNode>) {
    for (name, child) in &folder.folders {
        let count = child.descendant_count();
        out.push(list_item(
            &format!("{prefix}.folder.{}", node_tag(name)),
            name,
            Some(child.path.clone()),
            Some(count.to_string()),
            UiTone::Info,
            Some(UiIcon::Folder),
            action,
            Some(json!({"path": child.path})),
            false,
            false,
            None,
        ));
    }
}

/// Left slot: choose which v-kernel instance to inspect, plus kernel services.
pub fn instance_selector_surface(view: &AdminView<'_>) -> UiSurface {
    let state = view.kernel_state;
    let mut children = Vec::new();
    children.push(row(
        "clevis.instances.header",
        2,
        vec![
            text("clevis.instances.title", "Instances", UiTextStyle::Heading),
            UiNode::Spacer {
                id: "clevis.instances.spacer".into(),
                size: None,
                grow: true,
            },
            button(
                "clevis.instances.refresh",
                "Refresh",
                "admin.refresh",
                None,
                UiTone::Neutral,
                false,
                false,
                true,
            ),
        ],
    ));

    match (&state.list, &state.list_error) {
        (None, Some(error)) => {
            children.push(panel(
                "clevis.kernel.unavailable.panel",
                Some(UiTone::Danger),
                Some("Kernel control unavailable"),
                vec![raw_text(
                    "clevis.kernel.unavailable.error",
                    error,
                    UiTextStyle::Small,
                )],
            ));
        }
        (Some(list), error) => {
            if let Some(error) = error {
                children.push(raw_text(
                    "clevis.instances.stale",
                    error,
                    UiTextStyle::Small,
                ));
            }
            let chosen = choose_instance_id(
                list,
                view.kernel_view_instance,
                state.plugin_tree.as_ref().map(|tree| tree.id.as_str()),
            );
            let running_count = list.vkernels.iter().filter(|v| v.running).count();
            children.push(row(
                "clevis.instances.summary",
                2,
                vec![
                    key_value(
                        "clevis.instances.running_count",
                        "Running",
                        running_count.to_string(),
                        UiTone::Success,
                    ),
                    key_value(
                        "clevis.instances.total_count",
                        "Total",
                        list.vkernels.len().to_string(),
                        UiTone::Neutral,
                    ),
                ],
            ));
            if list.vkernels.is_empty() {
                children.push(raw_text(
                    "clevis.instances.empty",
                    "No v-kernel instances yet. Create one below.",
                    UiTextStyle::Small,
                ));
            } else {
                for info in &list.vkernels {
                    let selected = chosen.as_deref() == Some(info.id.as_str());
                    children.push(list_item(
                        &format!("clevis.instances.item.{}", node_tag(&info.id)),
                        if info.display_name.trim().is_empty() {
                            info.id.as_str()
                        } else {
                            info.display_name.trim()
                        },
                        Some(format!(
                            "id {} · {} plugins · {}",
                            info.id,
                            info.plugins.len(),
                            if info.enabled { "enabled" } else { "disabled" }
                        )),
                        Some(phase_label(info)),
                        phase_tone(info),
                        None,
                        "kernel.view_instance",
                        Some(json!({"id": info.id})),
                        selected,
                        false,
                        None,
                    ));
                }
            }
        }
        (None, None) => {
            children.push(text(
                "clevis.instances.loading",
                "Loading instances…",
                UiTextStyle::Muted,
            ));
        }
    }
    children.push(services_panel(state));

    surface_in_slot(
        DEFAULT_SETTINGS_CATEGORY,
        UiSlot::Left,
        0,
        "clevis.instances.selector",
        column("clevis.instances.column", 3, children),
    )
}

/// Center slot order 0: selected instance header + plugin tree explorer.
pub fn instance_tree_surface(view: &AdminView<'_>) -> UiSurface {
    let state = view.kernel_state;
    let mut children = Vec::new();
    if let Some(notice) = notice_row(view) {
        children.push(notice);
    }

    let chosen = state.list.as_ref().and_then(|list| {
        choose_instance_id(
            list,
            view.kernel_view_instance,
            state.plugin_tree.as_ref().map(|t| t.id.as_str()),
        )
    });
    let info = chosen.as_deref().and_then(|id| {
        state
            .list
            .as_ref()
            .and_then(|list| list.vkernels.iter().find(|item| item.id == id))
    });

    match (chosen.as_deref(), info) {
        (Some(id), Some(info)) => {
            let mut badges = vec![
                badge_raw(
                    "clevis.instance.tree.phase",
                    phase_label(info),
                    phase_tone(info),
                ),
                badge(
                    "clevis.instance.tree.enabled",
                    if info.enabled { "Enabled" } else { "Disabled" },
                    if info.enabled {
                        UiTone::Success
                    } else {
                        UiTone::Neutral
                    },
                ),
            ];
            if info.current {
                badges.push(badge(
                    "clevis.instance.tree.current",
                    "Current",
                    UiTone::Info,
                ));
            }
            children.push(row("clevis.instance.tree.badges", 2, badges));
            children.push(raw_text(
                "clevis.instance.tree.meta",
                format!(
                    "id {} · base revision {} · services: {}",
                    info.id,
                    info.kernel_base_revision,
                    join_list(&info.kernel_services)
                ),
                UiTextStyle::Small,
            ));
            children.push(instance_lifecycle_buttons(info));
            children.push(row(
                "clevis.instance.tree.modes",
                2,
                vec![
                    mode_button(
                        "clevis.instance.tree.mode.folders",
                        "Folders",
                        "folders",
                        TreeViewMode::Folders,
                        view.kernel_tree_mode,
                    ),
                    mode_button(
                        "clevis.instance.tree.mode.tree",
                        "Tree view",
                        "tree",
                        TreeViewMode::Tree,
                        view.kernel_tree_mode,
                    ),
                    mode_button(
                        "clevis.instance.tree.mode.graph",
                        "Graph",
                        "graph",
                        TreeViewMode::Graph,
                        view.kernel_tree_mode,
                    ),
                ],
            ));

            match state.plugin_tree.as_ref().filter(|tree| tree.id == id) {
                Some(tree) => {
                    let mount_tree = build_mount_tree(
                        tree.plugins
                            .iter()
                            .map(|node| {
                                let (label, tone) = match node.state.as_str() {
                                    "loaded" => ("loaded", UiTone::Success),
                                    "selected" => ("selected", UiTone::Neutral),
                                    other => (other, UiTone::Neutral),
                                };
                                TreePlugin {
                                    id: node.id.clone(),
                                    mount: node.mount.clone(),
                                    layer: node.layer.clone(),
                                    version: String::new(),
                                    badge: label.into(),
                                    badge_tone: tone,
                                    available: true,
                                }
                            })
                            .collect(),
                    );
                    match view.kernel_tree_mode {
                        TreeViewMode::Folders => {
                            let folder = mount_tree
                                .find(view.kernel_tree_folder)
                                .unwrap_or(&mount_tree);
                            let active_path = folder.path.clone();
                            children.push(breadcrumb_row(
                                "clevis.instance.tree.breadcrumb",
                                "kernel.tree.folder",
                                &active_path,
                            ));
                            let mut items = Vec::new();
                            folder_list_items(
                                folder,
                                "clevis.instance.tree",
                                "kernel.tree.folder",
                                &mut items,
                            );
                            for plugin in &folder.plugins {
                                let subtitle = if plugin.layer.is_empty() {
                                    plugin.mount.clone()
                                } else {
                                    format!("{} · {}", plugin.mount, plugin.layer)
                                };
                                items.push(list_item(
                                    &format!(
                                        "clevis.instance.tree.plugin.{}",
                                        node_tag(&plugin.id)
                                    ),
                                    &plugin.id,
                                    Some(subtitle),
                                    Some(plugin.badge.clone()),
                                    plugin.badge_tone,
                                    Some(UiIcon::File),
                                    "admin.inspect",
                                    Some(json!({"plugin_id": plugin.id})),
                                    false,
                                    false,
                                    None,
                                ));
                            }
                            cap_folder_items(
                                &mut items,
                                folder.folders.len() + folder.plugins.len(),
                            );
                            if items.is_empty() {
                                items.push(text(
                                    "clevis.instance.tree.folder.empty",
                                    "No plugins in this folder",
                                    UiTextStyle::Muted,
                                ));
                            }
                            children.push(column("clevis.instance.tree.items", 1, items));
                        }
                        TreeViewMode::Tree => {
                            let total_nodes = count_tree_items(&mount_tree);
                            let mut items = Vec::new();
                            let mut budget = MAX_TREE_ROWS;
                            render_tree_rows(&mount_tree, 0, "root", &mut budget, &mut items);
                            if total_nodes > MAX_TREE_ROWS {
                                items.push(raw_text(
                                    "clevis.instance.tree.truncated",
                                    format!("Showing {} of {total_nodes} items", MAX_TREE_ROWS),
                                    UiTextStyle::Small,
                                ));
                            }
                            children.push(column("clevis.instance.tree.full", 1, items));
                        }
                        TreeViewMode::Graph => {
                            let (nodes, edges) = build_mount_graph(id, &mount_tree);
                            children.push(UiNode::Graph {
                                id: "clevis.instance.tree.graph".into(),
                                nodes,
                                edges,
                            });
                        }
                    }
                }
                None => {
                    if let Some(error) = &state.plugin_tree_error {
                        children.push(raw_text(
                            "clevis.instance.tree.error",
                            error,
                            UiTextStyle::Small,
                        ));
                    } else {
                        children.push(text(
                            "clevis.instance.tree.loading",
                            "Loading plugin tree…",
                            UiTextStyle::Muted,
                        ));
                    }
                }
            }
        }
        _ => {
            children.push(text(
                "clevis.instance.tree.empty",
                "No v-kernel selected. Select an instance on the left or create one below.",
                UiTextStyle::Muted,
            ));
        }
    }

    let title = info
        .map(|info| {
            if info.display_name.trim().is_empty() {
                info.id.clone()
            } else {
                info.display_name.clone()
            }
        })
        .unwrap_or_else(|| "Plugin tree".to_string());

    surface_in_slot(
        DEFAULT_SETTINGS_CATEGORY,
        UiSlot::Center,
        0,
        "clevis.instance.tree",
        panel(
            "clevis.instance.tree.panel",
            Some(UiTone::Info),
            Some(&title),
            children,
        ),
    )
}

fn mode_button(
    id: &str,
    label: &str,
    mode_payload: &str,
    mode: TreeViewMode,
    current: TreeViewMode,
) -> UiNode {
    button(
        id,
        label,
        "kernel.tree.mode",
        Some(json!({"mode": mode_payload})),
        if mode == current {
            UiTone::Info
        } else {
            UiTone::Neutral
        },
        mode == current,
        false,
        true,
    )
}

fn count_tree_items(folder: &MountFolder) -> usize {
    folder.folders.len()
        + folder.plugins.len()
        + folder.folders.values().map(count_tree_items).sum::<usize>()
}

#[allow(clippy::too_many_arguments)]
fn render_tree_rows(
    folder: &MountFolder,
    depth: u8,
    id_prefix: &str,
    budget: &mut usize,
    out: &mut Vec<UiNode>,
) {
    if *budget == 0 {
        return;
    }
    let d = depth.min(8);
    for (name, child) in &folder.folders {
        if *budget == 0 {
            return;
        }
        *budget -= 1;
        let child_prefix = format!("{id_prefix}.g.{}", node_tag(name));
        out.push(list_item(
            &format!("{child_prefix}.row"),
            name,
            Some(child.path.clone()),
            Some(child.descendant_count().to_string()),
            UiTone::Info,
            Some(UiIcon::FolderOpen),
            "kernel.tree.folder",
            Some(json!({"path": child.path, "mode": "folders"})),
            false,
            false,
            Some(d),
        ));
        render_tree_rows(child, depth + 1, &child_prefix, budget, out);
    }
    for plugin in &folder.plugins {
        if *budget == 0 {
            return;
        }
        *budget -= 1;
        out.push(list_item(
            &format!("{id_prefix}.p.{}", node_tag(&plugin.id)),
            &plugin.id,
            Some(plugin.mount.clone()),
            Some(plugin.badge.clone()),
            plugin.badge_tone,
            Some(UiIcon::File),
            "admin.inspect",
            Some(json!({"plugin_id": plugin.id})),
            false,
            false,
            Some(d),
        ));
    }
}

fn build_mount_graph(
    root_label: &str,
    folder: &MountFolder,
) -> (Vec<UiGraphNode>, Vec<UiGraphEdge>) {
    let mut nodes = vec![UiGraphNode {
        id: "vk-graph-root".into(),
        label: root_label.to_string(),
        subtitle: Some("instance".into()),
        badge: Some(format!("{} plugins", folder.descendant_count())),
        badge_tone: UiTone::Info,
        action: "admin.refresh".into(),
        payload: None,
        selected: false,
        disabled: false,
    }];
    let mut edges = Vec::new();
    let mut counter = 0usize;
    append_folder_graph(
        folder,
        "vk-graph-root",
        &mut counter,
        &mut nodes,
        &mut edges,
    );
    (nodes, edges)
}

fn append_folder_graph(
    folder: &MountFolder,
    parent_id: &str,
    counter: &mut usize,
    nodes: &mut Vec<UiGraphNode>,
    edges: &mut Vec<UiGraphEdge>,
) {
    for (name, child) in &folder.folders {
        if nodes.len() >= 60 {
            return;
        }
        *counter += 1;
        let node_id = format!("vk-graph-f-{}", *counter);
        nodes.push(UiGraphNode {
            id: node_id.clone(),
            label: name.clone(),
            subtitle: Some(child.path.clone()),
            badge: Some(format!("{}", child.descendant_count())),
            badge_tone: UiTone::Info,
            action: "kernel.tree.folder".into(),
            payload: Some(json!({"path": child.path, "mode": "folders"})),
            selected: false,
            disabled: false,
        });
        edges.push(UiGraphEdge {
            from: parent_id.into(),
            to: node_id.clone(),
            label: None,
            tone: UiTone::Neutral,
        });
        append_folder_graph(child, &node_id, counter, nodes, edges);
    }
    for plugin in &folder.plugins {
        if nodes.len() >= 60 {
            return;
        }
        *counter += 1;
        let node_id = format!("vk-graph-p-{}", *counter);
        nodes.push(UiGraphNode {
            id: node_id.clone(),
            label: plugin.id.clone(),
            subtitle: Some(plugin.mount.clone()),
            badge: Some(plugin.badge.clone()),
            badge_tone: plugin.badge_tone,
            action: "admin.inspect".into(),
            payload: Some(json!({"plugin_id": plugin.id})),
            selected: false,
            disabled: false,
        });
        edges.push(UiGraphEdge {
            from: parent_id.into(),
            to: node_id,
            label: None,
            tone: UiTone::Neutral,
        });
    }
}

/// Center slot order 1: New v-kernel creation panel.
pub fn create_vkernel_surface(view: &AdminView<'_>) -> UiSurface {
    surface_in_slot(
        DEFAULT_SETTINGS_CATEGORY,
        UiSlot::Center,
        1,
        "clevis.kernel.create.surface",
        create_panel(view.kernel_state, view.kernel_selected_plugins),
    )
}

/// Right slot order 0: Plugin repository folder browser.
pub fn repo_browser_surface(view: &AdminView<'_>) -> UiSurface {
    let state = view.kernel_state;
    let mut children = vec![row(
        "clevis.repo.header",
        2,
        vec![
            text(
                "clevis.repo.title",
                "Plugin repository",
                UiTextStyle::Heading,
            ),
            UiNode::Spacer {
                id: "clevis.repo.spacer".into(),
                size: None,
                grow: true,
            },
            button(
                "clevis.repo.refresh",
                "Refresh",
                "admin.refresh",
                None,
                UiTone::Neutral,
                false,
                false,
                true,
            ),
        ],
    )];

    if let Some(repo) = &state.repo {
        children.push(row(
            "clevis.repo.stats",
            2,
            vec![
                badge_raw(
                    "clevis.repo.revision",
                    match repo.revision {
                        Some(rev) if repo.initialized => format!("rev {rev}"),
                        _ => "catalog only".to_string(),
                    },
                    UiTone::Info,
                ),
                badge_raw(
                    "clevis.repo.packages",
                    format!("{} packages", repo.package_entries),
                    UiTone::Neutral,
                ),
                badge_raw(
                    "clevis.repo.catalog_count",
                    format!("{} plugins", repo.plugins.len()),
                    UiTone::Neutral,
                ),
            ],
        ));
        let mount_tree = build_mount_tree(
            repo.plugins
                .iter()
                .map(|plugin| {
                    let is_vkernel = plugin.layer == "v-kernel";
                    let picked = view.kernel_selected_plugins.contains(&plugin.id);
                    let (label, tone) = if !plugin.available {
                        ("unavailable", UiTone::Warning)
                    } else if is_vkernel && picked {
                        ("selected", UiTone::Success)
                    } else if plugin.layer.is_empty() {
                        ("plugin", UiTone::Neutral)
                    } else {
                        (plugin.layer.as_str(), UiTone::Neutral)
                    };
                    TreePlugin {
                        id: plugin.id.clone(),
                        mount: plugin.mount.clone(),
                        layer: plugin.layer.clone(),
                        version: plugin.version.clone(),
                        badge: label.into(),
                        badge_tone: tone,
                        available: plugin.available,
                    }
                })
                .collect(),
        );
        let folder = mount_tree
            .find(view.kernel_repo_folder)
            .unwrap_or(&mount_tree);
        let active_path = folder.path.clone();
        children.push(breadcrumb_row(
            "clevis.repo.breadcrumb",
            "kernel.repo.folder",
            &active_path,
        ));
        let mut items = Vec::new();
        folder_list_items(folder, "clevis.repo", "kernel.repo.folder", &mut items);
        for plugin in &folder.plugins {
            let selectable = plugin.layer == "v-kernel";
            let subtitle = if plugin.version.trim().is_empty() {
                format!("{} · {}", plugin.mount, plugin.layer)
            } else {
                format!(
                    "{} · v{} · {}",
                    plugin.mount,
                    plugin.version.trim(),
                    plugin.layer
                )
            };
            let (action, payload) = if selectable {
                ("kernel.plugin.toggle", Some(json!({"plugin": plugin.id})))
            } else {
                ("admin.inspect", Some(json!({"plugin_id": plugin.id})))
            };
            items.push(list_item(
                &format!("clevis.repo.plugin.{}", node_tag(&plugin.id)),
                &plugin.id,
                Some(subtitle),
                Some(plugin.badge.clone()),
                plugin.badge_tone,
                Some(UiIcon::File),
                action,
                payload,
                selectable && view.kernel_selected_plugins.contains(&plugin.id),
                selectable && !plugin.available,
                None,
            ));
        }
        cap_folder_items(&mut items, folder.folders.len() + folder.plugins.len());
        if items.is_empty() {
            items.push(text(
                "clevis.repo.folder.empty",
                "No plugins in this folder",
                UiTextStyle::Muted,
            ));
        }
        children.push(column("clevis.repo.items", 1, items));
        children.push(text(
            "clevis.repo.hint",
            "Click a v-kernel plugin to toggle it for new instance creation",
            UiTextStyle::Muted,
        ));
    } else if let Some(error) = &state.repo_error {
        children.push(raw_text("clevis.repo.error", error, UiTextStyle::Small));
    } else {
        children.push(text(
            "clevis.repo.loading",
            "Loading plugin repository…",
            UiTextStyle::Muted,
        ));
    }

    surface_in_slot(
        DEFAULT_SETTINGS_CATEGORY,
        UiSlot::Right,
        0,
        "clevis.kernel.repo",
        panel("clevis.repo.panel", None, None, children),
    )
}
