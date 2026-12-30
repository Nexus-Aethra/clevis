//! Collapsible instance sidebar, instance plugin tree body, create page and plugin repo page.

use super::panels::create_panel;
use super::tree::{build_mount_tree, parent_folder_path, MountFolder, TreePlugin};
use super::ui::*;
use super::vkernels::{phase_label, phase_tone};
use super::{choose_instance_id, TreeDensity, TreeViewMode, REPO_SETTINGS_CATEGORY};
use crate::admin::AdminView;
use clevis_rpc::{VKernelInfo, VKernelPluginNode};
use clevis_ui::{
    UiIcon, UiNode, UiScrollAxis, UiSlot, UiSurface, UiTab, UiTextStyle, UiTone,
    DEFAULT_SETTINGS_CATEGORY,
};
use serde_json::json;

const MAX_TREE_ROWS: usize = 240;
const MAX_FOLDER_ITEMS: usize = 300;
const MAX_DETAILED_FOLDER_ITEMS: usize = 120;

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

fn cap_folder_items(items: &mut Vec<UiNode>, total: usize, limit: usize) {
    if total > limit {
        items.truncate(limit);
        items.push(raw_text(
            "clevis.folder.items.capped",
            format!("Folder has {total} items; showing first {limit}"),
            UiTextStyle::Small,
        ));
    }
}

fn toolbar(id: &str, gap: u8, children: Vec<UiNode>) -> UiNode {
    UiNode::Toolbar {
        id: id.into(),
        gap: Some(gap),
        children,
    }
}

fn instance_menu_list(info: &VKernelInfo) -> UiNode {
    let safe_id = node_id_part(&info.id);
    let mk = |id: &str, label: &str, action: &str, disabled: bool, tone: UiTone| {
        let _ = tone;
        list_item(
            &format!("clevis.kernel.row.{safe_id}.{id}"),
            &crate::i18n::localize(label),
            None,
            None,
            UiTone::Neutral,
            None,
            action,
            Some(json!({"id": info.id})),
            false,
            disabled,
            None,
        )
    };
    let toggle_item = if info.enabled {
        mk(
            "disable",
            "Disable",
            "vkernel.disable",
            false,
            UiTone::Neutral,
        )
    } else {
        mk("enable", "Enable", "vkernel.enable", false, UiTone::Neutral)
    };
    UiNode::Panel {
        id: format!("clevis.instances.menu.{safe_id}.panel"),
        title: None,
        tone: Some(UiTone::Info),
        grow: false,
        padding: Some(8),
        max_width: None,
        align: None,
        elevated: true,
        children: vec![column(
            &format!("clevis.instances.menu.{safe_id}.items"),
            1,
            vec![
                mk(
                    "start",
                    "Start",
                    "vkernel.start",
                    info.running || !info.enabled,
                    UiTone::Neutral,
                ),
                mk(
                    "stop",
                    "Stop",
                    "vkernel.stop",
                    !info.running,
                    UiTone::Neutral,
                ),
                toggle_item,
                mk(
                    "switch",
                    "Switch",
                    "vkernel.switch",
                    info.current || !info.enabled,
                    UiTone::Neutral,
                ),
                list_item(
                    &format!("clevis.instances.menu.{safe_id}.close"),
                    &crate::i18n::localize("Close"),
                    None,
                    None,
                    UiTone::Neutral,
                    None,
                    "kernel.instance.menu.close",
                    Some(json!({"id": info.id})),
                    false,
                    false,
                    None,
                ),
            ],
        )],
    }
}

/// Clickable path bar: Up button (when below root), root "/" and segment crumbs.
fn crumb_bar(id_prefix: &str, action: &str, current_folder: &str) -> UiNode {
    let mut children = Vec::new();
    if !current_folder.is_empty() {
        children.push(button(
            &format!("{id_prefix}.up"),
            "Up",
            action,
            Some(json!({"path": parent_folder_path(current_folder)})),
            UiTone::Neutral,
            false,
            false,
            true,
        ));
    }
    children.push(button(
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
    let segments: Vec<&str> = current_folder
        .split('/')
        .filter(|segment| !segment.is_empty())
        .collect();
    for (index, segment) in segments.iter().enumerate() {
        prefix.push('/');
        prefix.push_str(segment);
        children.push(raw_text(
            &format!("{id_prefix}.sep.{index}"),
            "›",
            UiTextStyle::Small,
        ));
        let last = index + 1 == segments.len();
        children.push(button(
            &format!("{id_prefix}.seg.{}", node_tag(prefix.as_str())),
            segment.to_string(),
            action,
            Some(json!({"path": prefix})),
            UiTone::Info,
            last,
            false,
            true,
        ));
    }
    toolbar(id_prefix, 1, children)
}

/// Left slot on Core (expanded): instance list rows with per-row `...` menus.
pub fn instance_selector_surface(view: &AdminView<'_>) -> UiSurface {
    let state = view.kernel_state;
    let mut children = Vec::new();
    children.push(toolbar(
        "clevis.instances.header",
        2,
        vec![
            text("clevis.instances.title", "Instances", UiTextStyle::Heading),
            UiNode::Spacer {
                id: "clevis.instances.spacer".into(),
                size: None,
                grow: true,
            },
            UiNode::IconButton {
                id: "clevis.instances.create".into(),
                icon: UiIcon::Plus,
                label: crate::i18n::localize("New v-kernel"),
                action: "kernel.create.open".into(),
                payload: None,
                tone: UiTone::Info,
                size: Some(28),
                shape: Default::default(),
                selected: view.kernel_create_open,
                disabled: false,
            },
            button(
                "clevis.instances.toggle",
                "Collapse",
                "kernel.sidebar.toggle",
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
            if list.vkernels.is_empty() {
                children.push(raw_text(
                    "clevis.instances.empty",
                    "No v-kernel instances yet. Use + to create one.",
                    UiTextStyle::Small,
                ));
            } else {
                for info in &list.vkernels {
                    let tag = node_tag(&info.id);
                    let selected = chosen.as_deref() == Some(info.id.as_str());
                    let menu_open = view.kernel_instance_menu == Some(info.id.as_str());
                    let title = if info.display_name.trim().is_empty() {
                        info.id.clone()
                    } else {
                        info.display_name.trim().to_string()
                    };
                    children.push(toolbar(
                        &format!("clevis.instances.row.{tag}"),
                        1,
                        vec![
                            UiNode::ListRow {
                                id: format!("clevis.instances.item.{tag}"),
                                title,
                                subtitle: Some(format!(
                                    "id {} · {} plugins",
                                    info.id,
                                    info.plugins.len()
                                )),
                                icon: None,
                                trailing: None,
                                trailing_tone: UiTone::Neutral,
                                status: Some(if info.running {
                                    UiTone::Success
                                } else {
                                    UiTone::Neutral
                                }),
                                action: "kernel.view_instance".into(),
                                payload: Some(json!({"id": info.id})),
                                selected,
                                disabled: false,
                                depth: None,
                            },
                            UiNode::IconButton {
                                id: format!("clevis.instances.menu.{tag}"),
                                icon: UiIcon::More,
                                label: crate::i18n::localize("Instance actions"),
                                action: "kernel.instance.menu.toggle".into(),
                                payload: Some(json!({"id": info.id})),
                                tone: if menu_open {
                                    UiTone::Info
                                } else {
                                    UiTone::Neutral
                                },
                                size: Some(28),
                                shape: Default::default(),
                                selected: menu_open,
                                disabled: false,
                            },
                        ],
                    ));
                    if menu_open {
                        children.push(instance_menu_list(info));
                    }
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

    surface_in_slot(
        DEFAULT_SETTINGS_CATEGORY,
        UiSlot::Left,
        0,
        "clevis.instances.selector",
        column("clevis.instances.column", 2, children),
    )
}

fn folder_list_items(
    folder: &MountFolder,
    prefix: &str,
    action: &str,
    detailed: bool,
    out: &mut Vec<UiNode>,
) {
    for (name, child) in &folder.folders {
        let count = child.descendant_count();
        out.push(list_item(
            &format!("{prefix}.folder.{}", node_tag(name)),
            name,
            if detailed {
                Some(child.path.clone())
            } else {
                None
            },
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

fn brief_plugin_item(id: &str, plugin: &TreePlugin, depth: Option<u8>, selected: bool) -> UiNode {
    list_item(
        id,
        &plugin.id,
        None,
        Some(plugin.badge.clone()),
        plugin.badge_tone,
        Some(UiIcon::File),
        "kernel.tree.plugin",
        Some(json!({"plugin_id": plugin.id})),
        selected,
        false,
        depth,
    )
}

fn detailed_plugin_item(id: &str, prefix: &str, plugin: &TreePlugin, selected: bool) -> UiNode {
    let mut children = vec![button(
        &format!("{id}.open"),
        &plugin.id,
        "kernel.tree.plugin",
        Some(json!({"plugin_id": plugin.id})),
        UiTone::Info,
        selected,
        false,
        true,
    )];
    if !plugin.mount.trim().is_empty() {
        children.push(raw_text(
            &format!("{prefix}.mount"),
            plugin.mount.trim(),
            UiTextStyle::Small,
        ));
    }
    if !plugin.layer.trim().is_empty() {
        children.push(badge_raw(
            &format!("{prefix}.layer"),
            plugin.layer.trim(),
            UiTone::Neutral,
        ));
    }
    if !plugin.trust_class.trim().is_empty() {
        children.push(badge_raw(
            &format!("{prefix}.trust"),
            plugin.trust_class.trim(),
            if plugin.trust_class == "system" || plugin.trust_class == "unknown" {
                UiTone::Warning
            } else {
                UiTone::Neutral
            },
        ));
    }
    children.push(badge_raw(
        &format!("{prefix}.state"),
        plugin.badge.clone(),
        plugin.badge_tone,
    ));
    if !plugin.pinned {
        children.push(badge_raw(
            &format!("{prefix}.bootstrap"),
            "bootstrap",
            UiTone::Info,
        ));
    }
    row(id, 2, children)
}

#[allow(clippy::too_many_arguments)]
fn render_tree_rows(
    folder: &MountFolder,
    depth: u8,
    id_prefix: &str,
    budget: &mut usize,
    detailed: bool,
    selected_plugin: Option<&str>,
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
            if detailed {
                Some(child.path.clone())
            } else {
                None
            },
            Some(child.descendant_count().to_string()),
            UiTone::Info,
            Some(UiIcon::FolderOpen),
            "kernel.tree.folder",
            Some(json!({"path": child.path, "mode": "tree"})),
            false,
            false,
            Some(d),
        ));
        render_tree_rows(
            child,
            depth + 1,
            &child_prefix,
            budget,
            detailed,
            selected_plugin,
            out,
        );
    }
    for plugin in &folder.plugins {
        if *budget == 0 {
            return;
        }
        *budget -= 1;
        if detailed {
            // Keep indented list semantics in detailed tree mode via subtitle detail.
            let mut subtitle = plugin.mount.clone();
            if !plugin.layer.is_empty() {
                subtitle.push_str(&format!(" · {}", plugin.layer));
            }
            if !plugin.trust_class.is_empty() {
                subtitle.push_str(&format!(" · {}", plugin.trust_class));
            }
            out.push(list_item(
                &format!("{id_prefix}.p.{}", node_tag(&plugin.id)),
                &plugin.id,
                Some(subtitle),
                Some(plugin.badge.clone()),
                plugin.badge_tone,
                Some(UiIcon::File),
                "kernel.tree.plugin",
                Some(json!({"plugin_id": plugin.id})),
                selected_plugin == Some(plugin.id.as_str()),
                false,
                Some(d),
            ));
        } else {
            out.push(brief_plugin_item(
                &format!("{id_prefix}.p.{}", node_tag(&plugin.id)),
                plugin,
                Some(d),
                selected_plugin == Some(plugin.id.as_str()),
            ));
        }
    }
}

fn plugin_detail_card(id: &str, plugins: &[VKernelPluginNode]) -> Option<UiNode> {
    let node = plugins.iter().find(|node| node.id == id)?;
    let mount = if node.mount.trim().is_empty() {
        "/".to_string()
    } else {
        node.mount.trim().to_string()
    };
    Some(panel(
        "clevis.instance.tree.detail.panel",
        Some(UiTone::Info),
        Some(&node.id),
        vec![
            key_value(
                "clevis.instance.tree.detail.mount",
                "Mount",
                mount,
                UiTone::Info,
            ),
            key_value(
                "clevis.instance.tree.detail.layer",
                "Layer",
                if node.layer.trim().is_empty() {
                    "v-kernel".to_string()
                } else {
                    node.layer.trim().to_string()
                },
                UiTone::Neutral,
            ),
            key_value(
                "clevis.instance.tree.detail.trust",
                "Trust class",
                if node.trust_class.trim().is_empty() {
                    "unknown".to_string()
                } else {
                    node.trust_class.trim().to_string()
                },
                UiTone::Neutral,
            ),
            key_value(
                "clevis.instance.tree.detail.pinned",
                "Pinned",
                if node.pinned { "yes" } else { "no" }.to_string(),
                UiTone::Neutral,
            ),
            key_value(
                "clevis.instance.tree.detail.origin",
                "Origin",
                if node.origin.trim().is_empty() {
                    "selected".to_string()
                } else {
                    node.origin.trim().to_string()
                },
                UiTone::Neutral,
            ),
            key_value(
                "clevis.instance.tree.detail.backing",
                "Backing",
                if node.backing.trim().is_empty() {
                    "artifact".to_string()
                } else {
                    node.backing.trim().to_string()
                },
                UiTone::Neutral,
            ),
            row(
                "clevis.instance.tree.detail.actions",
                2,
                vec![button(
                    "clevis.instance.tree.detail.close",
                    "Back",
                    "kernel.tree.plugin",
                    Some(json!({"plugin_id": ""})),
                    UiTone::Neutral,
                    false,
                    false,
                    true,
                )],
            ),
        ],
    ))
}

/// Center slot on Core: folder path + tree structure with Brief/Detailed modes.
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

    if let (Some(id), Some(info)) = (chosen.as_deref(), info) {
        let display_name = if info.display_name.trim().is_empty() {
            info.id.as_str()
        } else {
            info.display_name.trim()
        };
        let mut header = Vec::new();
        if view.kernel_sidebar_collapsed {
            header.push(button(
                "clevis.instances.open",
                "Open",
                "kernel.sidebar.toggle",
                None,
                UiTone::Info,
                false,
                false,
                true,
            ));
        }
        header.push(text(
            "clevis.instance.tree.name",
            display_name,
            UiTextStyle::Heading,
        ));
        header.push(badge_raw(
            "clevis.instance.tree.phase",
            phase_label(info),
            phase_tone(info),
        ));
        if info.current {
            header.push(badge(
                "clevis.instance.tree.current",
                "Current",
                UiTone::Info,
            ));
        }
        header.push(UiNode::Spacer {
            id: "clevis.instance.tree.header.spacer".into(),
            size: None,
            grow: true,
        });
        header.push(button(
            "clevis.instance.tree.refresh",
            "Refresh",
            "admin.refresh",
            None,
            UiTone::Neutral,
            false,
            false,
            true,
        ));
        children.push(toolbar("clevis.instance.tree.header", 2, header));

        let mode_tabs = vec![
            UiTab {
                id: "clevis.instance.tree.mode.folders".into(),
                label: crate::i18n::localize("Folders"),
                icon: None,
                action: "kernel.tree.mode".into(),
                payload: Some(json!({"mode": "folders"})),
                selected: view.kernel_tree_mode == TreeViewMode::Folders,
                badge: None,
                badge_tone: UiTone::Neutral,
            },
            UiTab {
                id: "clevis.instance.tree.mode.tree".into(),
                label: crate::i18n::localize("Tree view"),
                icon: None,
                action: "kernel.tree.mode".into(),
                payload: Some(json!({"mode": "tree"})),
                selected: view.kernel_tree_mode == TreeViewMode::Tree,
                badge: None,
                badge_tone: UiTone::Neutral,
            },
        ];
        let density_tabs = vec![
            UiTab {
                id: "clevis.instance.tree.density.brief".into(),
                label: crate::i18n::localize("Brief"),
                icon: None,
                action: "kernel.tree.density".into(),
                payload: Some(json!({"density": "brief"})),
                selected: view.kernel_tree_density == TreeDensity::Brief,
                badge: None,
                badge_tone: UiTone::Neutral,
            },
            UiTab {
                id: "clevis.instance.tree.density.detailed".into(),
                label: crate::i18n::localize("Detailed"),
                icon: None,
                action: "kernel.tree.density".into(),
                payload: Some(json!({"density": "detailed"})),
                selected: view.kernel_tree_density == TreeDensity::Detailed,
                badge: None,
                badge_tone: UiTone::Neutral,
            },
        ];
        children.push(toolbar(
            "clevis.instance.tree.modes",
            2,
            vec![
                UiNode::Tabs {
                    id: "clevis.instance.tree.mode.tabs".into(),
                    tabs: mode_tabs,
                },
                UiNode::Tabs {
                    id: "clevis.instance.tree.density.tabs".into(),
                    tabs: density_tabs,
                },
            ],
        ));

        match state.plugin_tree.as_ref().filter(|tree| tree.id == id) {
            Some(tree) => {
                let detailed = view.kernel_tree_density == TreeDensity::Detailed;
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
                                trust_class: node.trust_class.clone(),
                                pinned: node.pinned,
                                badge: label.into(),
                                badge_tone: tone,
                                available: true,
                            }
                        })
                        .collect(),
                );
                let folder = mount_tree
                    .find(view.kernel_tree_folder)
                    .unwrap_or(&mount_tree);
                children.push(crumb_bar(
                    "clevis.instance.tree.breadcrumb",
                    "kernel.tree.folder",
                    folder.path.as_str(),
                ));

                let mut items = Vec::new();
                match view.kernel_tree_mode {
                    TreeViewMode::Folders => {
                        folder_list_items(
                            folder,
                            "clevis.instance.tree",
                            "kernel.tree.folder",
                            detailed,
                            &mut items,
                        );
                        for plugin in &folder.plugins {
                            if detailed {
                                items.push(detailed_plugin_item(
                                    &format!(
                                        "clevis.instance.tree.plugin.{}",
                                        node_tag(&plugin.id)
                                    ),
                                    &format!(
                                        "clevis.instance.tree.pluginmeta.{}",
                                        node_tag(&plugin.id)
                                    ),
                                    plugin,
                                    view.kernel_detail_plugin == Some(plugin.id.as_str()),
                                ));
                            } else {
                                items.push(brief_plugin_item(
                                    &format!(
                                        "clevis.instance.tree.plugin.{}",
                                        node_tag(&plugin.id)
                                    ),
                                    plugin,
                                    None,
                                    view.kernel_detail_plugin == Some(plugin.id.as_str()),
                                ));
                            }
                        }
                        let limit = if detailed {
                            MAX_DETAILED_FOLDER_ITEMS
                        } else {
                            MAX_FOLDER_ITEMS
                        };
                        cap_folder_items(
                            &mut items,
                            folder.folders.len() + folder.plugins.len(),
                            limit,
                        );
                    }
                    TreeViewMode::Tree => {
                        let total_nodes = count_tree_items(folder);
                        let mut budget = MAX_TREE_ROWS;
                        render_tree_rows(
                            folder,
                            0,
                            "clevis.instance.tree.full",
                            &mut budget,
                            detailed,
                            view.kernel_detail_plugin,
                            &mut items,
                        );
                        if total_nodes > MAX_TREE_ROWS {
                            items.push(raw_text(
                                "clevis.instance.tree.truncated",
                                format!("Showing {} of {total_nodes} items", MAX_TREE_ROWS),
                                UiTextStyle::Small,
                            ));
                        }
                    }
                }
                if items.is_empty() {
                    items.push(text(
                        "clevis.instance.tree.folder.empty",
                        "No plugins in this folder",
                        UiTextStyle::Muted,
                    ));
                }
                children.push(UiNode::Scroll {
                    id: "clevis.instance.tree.scroll".into(),
                    axis: UiScrollAxis::Vertical,
                    grow: true,
                    children: vec![column("clevis.instance.tree.items", 1, items)],
                });
                if let Some(sel) = view.kernel_detail_plugin {
                    if let Some(card) = plugin_detail_card(sel, &tree.plugins) {
                        children.push(card);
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
    } else {
        children.push(text(
            "clevis.instance.tree.empty",
            "Select an instance in the sidebar or use + to create one.",
            UiTextStyle::Muted,
        ));
    }

    surface_in_slot(
        DEFAULT_SETTINGS_CATEGORY,
        UiSlot::Center,
        0,
        "clevis.instance.tree",
        panel_grow("clevis.instance.tree.panel", None, None, children),
    )
}

fn count_tree_items(folder: &MountFolder) -> usize {
    folder.folders.len()
        + folder.plugins.len()
        + folder.folders.values().map(count_tree_items).sum::<usize>()
}

/// Standalone create page inside the Core category, entered via the sidebar `+`.
pub fn create_vkernel_surface(view: &AdminView<'_>) -> UiSurface {
    surface_in_slot(
        DEFAULT_SETTINGS_CATEGORY,
        UiSlot::Center,
        0,
        "clevis.kernel.create.surface",
        panel_grow(
            "clevis.kernel.create.page",
            None,
            None,
            vec![
                row(
                    "clevis.kernel.create.topbar",
                    2,
                    vec![
                        button(
                            "clevis.kernel.create.back",
                            "Back",
                            "kernel.create.close",
                            None,
                            UiTone::Neutral,
                            false,
                            false,
                            true,
                        ),
                        UiNode::Spacer {
                            id: "clevis.kernel.create.topbar.spacer".into(),
                            size: None,
                            grow: true,
                        },
                    ],
                ),
                create_panel(view.kernel_state, view.kernel_selected_plugins),
            ],
        ),
    )
}

/// Standalone Plugin repository settings page (category `repo`).
pub fn repo_browser_surface(view: &AdminView<'_>) -> UiSurface {
    let state = view.kernel_state;
    let mut children = Vec::new();

    let mut header = vec![text(
        "clevis.repo.title",
        "Plugin repository",
        UiTextStyle::Heading,
    )];
    header.push(UiNode::Spacer {
        id: "clevis.repo.spacer".into(),
        size: None,
        grow: true,
    });
    header.push(button(
        "clevis.repo.refresh",
        "Refresh",
        "admin.refresh",
        None,
        UiTone::Neutral,
        false,
        false,
        true,
    ));
    children.push(row("clevis.repo.header", 2, header));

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
                        trust_class: plugin.trust_class.clone(),
                        pinned: true,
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
        children.push(crumb_bar(
            "clevis.repo.breadcrumb",
            "kernel.repo.folder",
            folder.path.as_str(),
        ));
        let mut items = Vec::new();
        folder_list_items(
            folder,
            "clevis.repo",
            "kernel.repo.folder",
            true,
            &mut items,
        );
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
        cap_folder_items(
            &mut items,
            folder.folders.len() + folder.plugins.len(),
            MAX_FOLDER_ITEMS,
        );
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
        REPO_SETTINGS_CATEGORY,
        UiSlot::Center,
        0,
        "clevis.kernel.repo",
        panel_grow("clevis.repo.panel", None, None, children),
    )
}
