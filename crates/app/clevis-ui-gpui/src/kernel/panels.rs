//! Kernel service and instance-creation panels.

use super::ui::*;
use super::KernelUiState;
use clevis_ui::{UiNode, UiTextStyle, UiTone};
use serde_json::json;
use std::collections::BTreeSet;

pub(super) fn services_panel(state: &KernelUiState) -> UiNode {
    let mut children = Vec::new();
    if let Some(error) = &state.services_error {
        if state.services.is_none() {
            children.push(column(
                "clevis.kernel.services.error",
                1,
                vec![
                    badge(
                        "clevis.kernel.services.error.badge",
                        "Unavailable",
                        UiTone::Warning,
                    ),
                    raw_text(
                        "clevis.kernel.services.error.text",
                        error,
                        UiTextStyle::Small,
                    ),
                ],
            ));
        }
    }
    if let Some(services) = &state.services {
        if services.services.is_empty() {
            children.push(text(
                "clevis.kernel.services.empty",
                "No kernel services are enabled in kernel.json.",
                UiTextStyle::Small,
            ));
        } else {
            for service in &services.services {
                let safe = node_id_part(&service.id);
                let (label, tone) = if service.available {
                    ("available", UiTone::Success)
                } else if service.phase == "failed" {
                    ("failed", UiTone::Danger)
                } else {
                    (service.phase.as_str(), UiTone::Warning)
                };
                let mut row_children = vec![
                    badge_raw(
                        &format!("clevis.kernel.services.{safe}.id"),
                        &service.id,
                        UiTone::Neutral,
                    ),
                    badge_raw(
                        &format!("clevis.kernel.services.{safe}.phase"),
                        if label.is_empty() {
                            "unavailable"
                        } else {
                            label
                        },
                        tone,
                    ),
                ];
                let detail = service
                    .error
                    .clone()
                    .filter(|value| !value.trim().is_empty())
                    .or_else(|| service.version.clone())
                    .unwrap_or_else(|| {
                        if service.enabled {
                            String::new()
                        } else {
                            "not enabled".into()
                        }
                    });
                if !detail.is_empty() {
                    row_children.push(raw_text(
                        &format!("clevis.kernel.services.{safe}.detail"),
                        detail,
                        UiTextStyle::Small,
                    ));
                }
                children.push(row(
                    &format!("clevis.kernel.services.{safe}.row"),
                    2,
                    row_children,
                ));
            }
        }
    } else if state.services_error.is_none() {
        children.push(text(
            "clevis.kernel.services.loading",
            "Kernel service status available when the kernel control plane responds.",
            UiTextStyle::Small,
        ));
    }
    panel(
        "clevis.kernel.services.panel",
        Some(UiTone::Info),
        Some("Services"),
        children,
    )
}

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
