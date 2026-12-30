//! Instance-creation panel (rendered on the standalone create page).

use super::ui::*;
use super::KernelUiState;
use clevis_ui::{UiNode, UiTextStyle, UiTone};
use serde_json::json;
use std::collections::BTreeSet;

pub(super) fn create_panel(state: &KernelUiState, selected_plugins: &BTreeSet<String>) -> UiNode {
    let mut children = vec![
        text(
            "clevis.kernel.create.title",
            "New v-kernel",
            UiTextStyle::Heading,
        ),
        text(
            "clevis.kernel.create.hint",
            "Choose a unique id and the v-kernel plugins to run in it. Only v-kernel layer plugins are offered.",
            UiTextStyle::Small,
        ),
        text_input(
            "clevis.kernel.create.id",
            "V-kernel name",
            "e.g. work",
            "kernel.create",
            true,
        ),
        text_input(
            "clevis.kernel.create.name",
            "Display name (optional)",
            "Shown in the window title",
            "kernel.create",
            false,
        ),
        badge(
            "clevis.kernel.create.plugins.label",
            "Selectable v-kernel plugins",
            UiTone::Neutral,
        ),
    ];
    if let Some(error) = &state.plugins_error {
        children.push(row(
            "clevis.kernel.create.plugins_error.row",
            2,
            vec![
                badge(
                    "clevis.kernel.create.plugins_error.badge",
                    "Plugin catalog",
                    UiTone::Warning,
                ),
                raw_text(
                    "clevis.kernel.create.plugins_error.text",
                    error,
                    UiTextStyle::Small,
                ),
            ],
        ));
    }
    if state.plugins.is_empty() {
        children.push(text(
            "clevis.kernel.create.plugins_empty",
            "No v-kernel plugins are available in the kernel catalog.",
            UiTextStyle::Small,
        ));
    } else {
        let mut plugin_buttons = Vec::new();
        for plugin in &state.plugins {
            let safe = node_id_part(&plugin.id);
            let selected = selected_plugins.contains(&plugin.id);
            let mut label = if plugin.version.trim().is_empty() {
                plugin.id.clone()
            } else {
                format!("{} v{}", plugin.id, plugin.version.trim())
            };
            if !plugin.available {
                label.push_str(" (unavailable)");
            }
            plugin_buttons.push(button(
                &format!("clevis.kernel.plugin.{safe}"),
                label,
                "kernel.plugin.toggle",
                Some(json!({"plugin": plugin.id})),
                if selected {
                    UiTone::Info
                } else {
                    UiTone::Neutral
                },
                selected,
                !plugin.available,
                true,
            ));
        }
        children.push(row("clevis.kernel.create.plugins", 2, plugin_buttons));
    }
    children.push(row(
        "clevis.kernel.create.actions",
        2,
        vec![button(
            "clevis.kernel.create.submit",
            "Create v-kernel",
            "kernel.create",
            None,
            UiTone::Info,
            false,
            false,
            false,
        )],
    ));
    panel("clevis.kernel.create.panel", None, None, children)
}
