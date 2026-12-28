//! Settings → Core: active instance overview, instance switcher and plugin tree.

use super::ui::*;
use super::vkernels::{phase_label, phase_tone};
use crate::admin::AdminView;
use clevis_rpc::{VKernelInfo, VKernelListResponse, VKernelPluginNode, VKernelPluginTreeResponse};
use clevis_ui::{UiNode, UiSurface, UiTextStyle, UiTone, DEFAULT_SETTINGS_CATEGORY};
use serde_json::json;
use std::collections::BTreeMap;

#[derive(Default)]
struct PluginTreeGroup<'a> {
    path: String,
    groups: BTreeMap<String, PluginTreeGroup<'a>>,
    plugins: Vec<&'a VKernelPluginNode>,
}

fn build_plugin_tree<'a>(plugins: &[&'a VKernelPluginNode]) -> PluginTreeGroup<'a> {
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

fn render_plugin_tree_group(group: &PluginTreeGroup<'_>, id_prefix: &str, out: &mut Vec<UiNode>) {
    for (index, plugin) in group.plugins.iter().enumerate() {
        let safe = node_id_part(&plugin.id);
        let mut children = vec![badge_raw(
            &format!("{id_prefix}.plugin.{safe}.{index}.id"),
            &plugin.id,
            if plugin.pinned {
                UiTone::Info
            } else {
                UiTone::Neutral
            },
        )];
        if !plugin.mount.trim().is_empty() {
            children.push(raw_text(
                &format!("{id_prefix}.plugin.{safe}.{index}.mount"),
                plugin.mount.trim(),
                UiTextStyle::Small,
            ));
        }
        if !plugin.layer.trim().is_empty() {
            children.push(badge_raw(
                &format!("{id_prefix}.plugin.{safe}.{index}.layer"),
                plugin.layer.trim(),
                UiTone::Neutral,
            ));
        }
        if !plugin.trust_class.trim().is_empty() {
            children.push(badge_raw(
                &format!("{id_prefix}.plugin.{safe}.{index}.trust"),
                plugin.trust_class.trim(),
                if plugin.trust_class == "system" {
                    UiTone::Warning
                } else {
                    UiTone::Neutral
                },
            ));
        }
        let (state_label, tone) = match plugin.state.as_str() {
            "loaded" => ("loaded", UiTone::Success),
            "selected" => ("selected", UiTone::Neutral),
            other => (other, UiTone::Neutral),
        };
        children.push(badge_raw(
            &format!("{id_prefix}.plugin.{safe}.{index}.state"),
            state_label,
            tone,
        ));
        if !plugin.pinned {
            children.push(badge(
                &format!("{id_prefix}.plugin.{safe}.{index}.bootstrap"),
                "bootstrap",
                UiTone::Info,
            ));
        }
        out.push(row(
            &format!("{id_prefix}.plugin.{safe}.{index}.row"),
            2,
            children,
        ));
    }
    for (name, child) in &group.groups {
        let child_id = format!("{id_prefix}.group.{}", node_id_part(name));
        let mut children = vec![raw_text(
            &format!("{child_id}.path"),
            &child.path,
            UiTextStyle::Label,
        )];
        render_plugin_tree_group(child, &child_id, &mut children);
        out.push(panel(&format!("{child_id}.panel"), None, None, children));
    }
}

fn selected_instance_id<'a>(
    list: &'a VKernelListResponse,
    requested: Option<&str>,
    tree: Option<&VKernelPluginTreeResponse>,
) -> Option<&'a str> {
    if let Some(requested) = requested {
        if let Some(info) = list.vkernels.iter().find(|info| info.id == requested) {
            return Some(info.id.as_str());
        }
    }
    if let Some(tree) = tree {
        if let Some(info) = list.vkernels.iter().find(|info| info.id == tree.id) {
            return Some(info.id.as_str());
        }
    }
    if let Some(info) = list
        .vkernels
        .iter()
        .find(|info| info.current && info.running)
    {
        return Some(info.id.as_str());
    }
    if let Some(info) = list.vkernels.iter().find(|info| info.running) {
        return Some(info.id.as_str());
    }
    if let Some(info) = list.vkernels.iter().find(|info| info.current) {
        return Some(info.id.as_str());
    }
    list.vkernels.first().map(|info| info.id.as_str())
}

/// Settings → Core: shows which v-kernel instances are currently active and
/// lets the user switch the inspected instance to render its plugin tree.
pub fn core_instances_surface(view: &AdminView<'_>) -> UiSurface {
    let state = view.kernel_state;
    let mut children = vec![row(
        "clevis.core.instances.header",
        2,
        vec![
            text(
                "clevis.core.instances.title",
                "Instances",
                UiTextStyle::Heading,
            ),
            UiNode::Spacer {
                id: "clevis.core.instances.header.spacer".into(),
                size: None,
                grow: true,
            },
            button(
                "clevis.core.instances.refresh",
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
    children.push(text(
        "clevis.core.instances.description",
        "Active v-kernel instances and their plugin trees. Select an instance to inspect the plugins mounted in it.",
        UiTextStyle::Muted,
    ));

    match (&state.list, &state.list_error) {
        (None, Some(error)) => {
            children.push(panel(
                "clevis.core.instances.unavailable.panel",
                Some(UiTone::Danger),
                Some("Kernel control unavailable"),
                vec![
                    raw_text(
                        "clevis.core.instances.unavailable.error",
                        error,
                        UiTextStyle::Small,
                    ),
                    text(
                        "clevis.core.instances.unavailable.hint",
                        "Connect this UI to a kernel host (headless socket) to manage v-kernels.",
                        UiTextStyle::Small,
                    ),
                ],
            ));
        }
        (Some(list), error) => {
            let active: Vec<&VKernelInfo> = list
                .vkernels
                .iter()
                .filter(|info| info.running || info.phase.eq_ignore_ascii_case("running"))
                .collect();
            children.push(row(
                "clevis.core.instances.summary",
                2,
                vec![
                    key_value(
                        "clevis.core.instances.active_count",
                        "Active instances",
                        active.len().to_string(),
                        if active.is_empty() {
                            UiTone::Neutral
                        } else {
                            UiTone::Success
                        },
                    ),
                    key_value(
                        "clevis.core.instances.total_count",
                        "Instances",
                        list.vkernels.len().to_string(),
                        UiTone::Neutral,
                    ),
                ],
            ));
            if let Some(error) = error {
                children.push(panel(
                    "clevis.core.instances.stale.panel",
                    Some(UiTone::Warning),
                    None,
                    vec![row(
                        "clevis.core.instances.stale.row",
                        2,
                        vec![
                            badge(
                                "clevis.core.instances.stale.badge",
                                "Stale",
                                UiTone::Warning,
                            ),
                            raw_text(
                                "clevis.core.instances.stale.text",
                                error,
                                UiTextStyle::Small,
                            ),
                        ],
                    )],
                ));
            }
            if active.is_empty() {
                children.push(text(
                    "clevis.core.instances.active.empty",
                    "No active v-kernel instances.",
                    UiTextStyle::Small,
                ));
            } else {
                let mut active_children = vec![badge(
                    "clevis.core.instances.active.label",
                    "Active",
                    UiTone::Info,
                )];
                for (index, info) in active.iter().enumerate() {
                    active_children.push(badge_raw(
                        &format!(
                            "clevis.core.instances.active.{}.{index}",
                            node_id_part(&info.id)
                        ),
                        &info.id,
                        UiTone::Success,
                    ));
                }
                children.push(row("clevis.core.instances.active.row", 2, active_children));
            }

            if list.vkernels.is_empty() {
                children.push(text(
                    "clevis.core.instances.empty",
                    "No v-kernel instances yet.",
                    UiTextStyle::Small,
                ));
            } else {
                let selected_id = selected_instance_id(
                    list,
                    view.kernel_view_instance,
                    state.plugin_tree.as_ref(),
                );
                let mut switcher = Vec::new();
                for info in &list.vkernels {
                    let safe = node_id_part(&info.id);
                    let display_name = if info.display_name.trim().is_empty() {
                        info.id.as_str()
                    } else {
                        info.display_name.trim()
                    };
                    let phase = phase_label(info);
                    let label = if display_name == info.id {
                        format!("{} · {}", info.id, phase)
                    } else {
                        format!("{} ({}) · {}", display_name, info.id, phase)
                    };
                    let selected = selected_id == Some(info.id.as_str());
                    switcher.push(button_raw(
                        &format!("clevis.core.instances.switch.{safe}"),
                        label,
                        "kernel.view_instance",
                        Some(json!({"id": info.id})),
                        if selected {
                            UiTone::Info
                        } else if info.running {
                            UiTone::Success
                        } else {
                            UiTone::Neutral
                        },
                        selected,
                        false,
                        true,
                    ));
                }
                children.push(row("clevis.core.instances.switcher", 2, switcher));

                if let Some(target_id) = selected_id {
                    let info = list.vkernels.iter().find(|info| info.id == target_id);
                    let mut tree_children = Vec::new();
                    if let Some(info) = info {
                        let display_name = if info.display_name.trim().is_empty() {
                            info.id.as_str()
                        } else {
                            info.display_name.trim()
                        };
                        tree_children.push(row(
                            "clevis.core.instances.tree.instance",
                            2,
                            vec![
                                raw_text(
                                    "clevis.core.instances.tree.instance.name",
                                    display_name,
                                    UiTextStyle::Strong,
                                ),
                                badge_raw(
                                    "clevis.core.instances.tree.instance.id",
                                    format!("id: {}", info.id),
                                    UiTone::Neutral,
                                ),
                                badge_raw(
                                    "clevis.core.instances.tree.instance.phase",
                                    phase_label(info),
                                    phase_tone(info),
                                ),
                                badge(
                                    "clevis.core.instances.tree.instance.enabled",
                                    if info.enabled { "Enabled" } else { "Disabled" },
                                    if info.enabled {
                                        UiTone::Success
                                    } else {
                                        UiTone::Neutral
                                    },
                                ),
                            ],
                        ));
                    }
                    let matching_tree = state
                        .plugin_tree
                        .as_ref()
                        .filter(|tree| tree.id == target_id);
                    if let Some(tree) = matching_tree {
                        if let Some(error) = &state.plugin_tree_error {
                            tree_children.push(row(
                                "clevis.core.instances.tree.stale.row",
                                2,
                                vec![
                                    badge(
                                        "clevis.core.instances.tree.stale.badge",
                                        "Stale",
                                        UiTone::Warning,
                                    ),
                                    raw_text(
                                        "clevis.core.instances.tree.stale.text",
                                        error,
                                        UiTextStyle::Small,
                                    ),
                                ],
                            ));
                        }
                        if tree.plugins.is_empty() {
                            tree_children.push(text(
                                "clevis.core.instances.tree.empty",
                                "No plugins are installed in this instance.",
                                UiTextStyle::Small,
                            ));
                        } else {
                            tree_children.push(raw_text(
                                "clevis.core.instances.tree.count",
                                format!("{} plugins", tree.plugins.len()),
                                UiTextStyle::Small,
                            ));
                            let refs: Vec<&VKernelPluginNode> = tree.plugins.iter().collect();
                            let root = build_plugin_tree(&refs);
                            let mut nodes = Vec::new();
                            render_plugin_tree_group(
                                &root,
                                "clevis.core.instances.tree",
                                &mut nodes,
                            );
                            tree_children.push(column(
                                "clevis.core.instances.tree.nodes",
                                2,
                                nodes,
                            ));
                        }
                    } else if let Some(error) = &state.plugin_tree_error {
                        tree_children.push(row(
                            "clevis.core.instances.tree.error.row",
                            2,
                            vec![
                                badge(
                                    "clevis.core.instances.tree.error.badge",
                                    "Unavailable",
                                    UiTone::Warning,
                                ),
                                raw_text(
                                    "clevis.core.instances.tree.error.text",
                                    error,
                                    UiTextStyle::Small,
                                ),
                            ],
                        ));
                    } else {
                        tree_children.push(text(
                            "clevis.core.instances.tree.loading",
                            "Loading plugin tree…",
                            UiTextStyle::Small,
                        ));
                    }
                    children.push(panel(
                        "clevis.core.instances.tree.panel",
                        info.filter(|info| info.running).map(|_| UiTone::Success),
                        Some("Plugin tree"),
                        tree_children,
                    ));
                }
            }
        }
        (None, None) => {
            children.push(text(
                "clevis.core.instances.loading",
                "Loading instances…",
                UiTextStyle::Muted,
            ));
        }
    }

    surface(
        DEFAULT_SETTINGS_CATEGORY,
        "clevis.core.instances",
        column("clevis.core.instances.page", 3, children),
    )
}
