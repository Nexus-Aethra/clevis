//! P5 settings pages: Kernel (v-kernel list control) and Data location.
//!
//! All data comes from the kernel control plane through the UI worker:
//! `vkernel.list`, `kernel.services`, `kernel.plugins`, `data_dir.show`.
//! Mutations go through `AdminAction` to `vkernel.*` / `data_dir.migrate`.

use crate::admin::AdminView;
use crate::i18n;
use clevis_rpc::{VKernelInfo, VKernelListResponse};
use clevis_ui::{
    UiContribution, UiIcon, UiNode, UiSlot, UiSurface, UiTextStyle, UiTone, UI_PROTOCOL_VERSION,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeSet;
#[cfg(test)]
use std::sync::OnceLock;

pub const KERNEL_SETTINGS_CATEGORY: &str = "kernel";
pub const DATA_SETTINGS_CATEGORY: &str = "data";

/// Complete control-plane view polled by the UI worker. Errors keep the last
/// successful payload so a transient failure never blanks the control page.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct KernelUiState {
    pub list: Option<VKernelListResponse>,
    pub list_error: Option<String>,
    pub services: Option<KernelServicesResponse>,
    pub services_error: Option<String>,
    pub plugins: Vec<KernelPluginOption>,
    pub plugins_error: Option<String>,
    pub data_dir: Option<DataDirInfo>,
    pub data_dir_error: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct KernelServicesResponse {
    #[serde(default)]
    pub format_version: u32,
    #[serde(default)]
    pub base_revision: u64,
    #[serde(default)]
    pub services: Vec<KernelServiceView>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct KernelServiceView {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub available: bool,
    #[serde(default)]
    pub phase: String,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct KernelPluginsResponse {
    #[serde(default)]
    pub format_version: u32,
    #[serde(default)]
    pub plugins: Vec<KernelPluginOption>,
}

/// Selectable v-kernel plugin entry. The kernel control plane filters this
/// list to the v-kernel layer only; kernel-public/internal entries never
/// reach the UI.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct KernelPluginOption {
    pub id: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub available: bool,
}

/// User-facing profile location view. Contains only the profile-level
/// data_dir/config paths, never store_uid or physical store paths.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct DataDirInfo {
    #[serde(default)]
    pub data_dir: String,
    #[serde(default)]
    pub config_root: String,
    #[serde(default)]
    pub config_file: String,
    #[serde(default)]
    pub format_version: u32,
    #[serde(default)]
    pub root_kind: String,
    #[serde(default)]
    pub trust_policy: String,
}

#[cfg(test)]
pub static EMPTY_KERNEL_UI: OnceLock<KernelUiState> = OnceLock::new();
#[cfg(test)]
pub static EMPTY_SELECTED_PLUGINS: OnceLock<BTreeSet<String>> = OnceLock::new();

#[cfg(test)]
pub fn empty_kernel_ui() -> &'static KernelUiState {
    EMPTY_KERNEL_UI.get_or_init(KernelUiState::default)
}

#[cfg(test)]
pub fn empty_selected_plugins() -> &'static BTreeSet<String> {
    EMPTY_SELECTED_PLUGINS.get_or_init(BTreeSet::new)
}

fn safe_display(value: &str, max_chars: usize) -> String {
    let cleaned: String = value
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect();
    if cleaned.chars().count() <= max_chars {
        return cleaned;
    }
    let mut clipped: String = cleaned.chars().take(max_chars.saturating_sub(3)).collect();
    clipped.push_str("...");
    clipped
}

fn node_id_part(value: &str) -> String {
    let mut out = String::new();
    for ch in value.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-') {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    if out.is_empty() {
        out.push('x');
    }
    out
}

fn text(id: &str, value: impl Into<String>, style: UiTextStyle) -> UiNode {
    UiNode::Text {
        id: id.into(),
        text: i18n::localize(&value.into()),
        style,
    }
}

fn raw_text(id: &str, value: impl Into<String>, style: UiTextStyle) -> UiNode {
    UiNode::Text {
        id: id.into(),
        text: safe_display(&value.into(), 900),
        style,
    }
}

fn badge(id: &str, value: impl Into<String>, tone: UiTone) -> UiNode {
    UiNode::Badge {
        id: id.into(),
        text: safe_display(&i18n::localize(&value.into()), 110),
        tone,
    }
}

fn badge_raw(id: &str, value: impl Into<String>, tone: UiTone) -> UiNode {
    UiNode::Badge {
        id: id.into(),
        text: safe_display(&value.into(), 110),
        tone,
    }
}

fn key_value(id: &str, label: impl Into<String>, value: impl Into<String>, tone: UiTone) -> UiNode {
    UiNode::KeyValue {
        id: id.into(),
        label: safe_display(&i18n::localize(&label.into()), 110),
        value: safe_display(&value.into(), 900),
        tone,
    }
}

fn mono_field(id: &str, label: &str, value: &str) -> UiNode {
    UiNode::Column {
        id: id.into(),
        gap: Some(1),
        children: vec![
            UiNode::Text {
                id: format!("{id}.label"),
                text: i18n::localize(label),
                style: UiTextStyle::Small,
            },
            UiNode::Text {
                id: format!("{id}.value"),
                text: safe_display(value, 500),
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
    selected: bool,
    disabled: bool,
    compact: bool,
) -> UiNode {
    UiNode::Button {
        id: id.into(),
        label: safe_display(&i18n::localize(&label.into()), 150),
        action: action.into(),
        payload,
        tone,
        selected,
        disabled,
        compact,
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

fn panel(id: &str, tone: Option<UiTone>, title: Option<&str>, children: Vec<UiNode>) -> UiNode {
    UiNode::Panel {
        id: id.into(),
        title: title.map(i18n::localize),
        tone,
        grow: false,
        padding: None,
        max_width: None,
        align: None,
        elevated: false,
        children,
    }
}

fn text_input(id: &str, label: &str, placeholder: &str, action: &str, autofocus: bool) -> UiNode {
    UiNode::TextInput {
        id: id.into(),
        label: Some(i18n::localize(label)),
        placeholder: Some(i18n::localize(placeholder)),
        value: None,
        action: action.into(),
        change_action: None,
        payload: None,
        disabled: false,
        autofocus,
        escape_action: None,
        image_paste_action: None,
        live_change: false,
    }
}

fn surface(category: &str, surface_id: &str, root: UiNode) -> UiSurface {
    UiSurface {
        owner: "renderer".into(),
        seq: 0,
        contribution: UiContribution {
            protocol: UI_PROTOCOL_VERSION,
            surface_id: surface_id.into(),
            title: Some("Clevis Control".into()),
            window: "settings".into(),
            category: Some(category.into()),
            chrome: None,
            slot: UiSlot::Center,
            order: 0,
            root,
        },
    }
}

fn notice_row(view: &AdminView<'_>) -> Option<UiNode> {
    let notice = view.notice?;
    let (badge_label, tone) = match notice.tone {
        UiTone::Danger => ("ERROR", UiTone::Danger),
        UiTone::Warning => ("NOTICE", UiTone::Warning),
        UiTone::Success => ("OK", UiTone::Success),
        UiTone::Info => ("INFO", UiTone::Info),
        UiTone::Neutral => ("INFO", UiTone::Neutral),
    };
    Some(panel(
        "clevis.kernel.notice",
        Some(tone),
        None,
        vec![
            row(
                "clevis.kernel.notice.row",
                2,
                vec![badge("clevis.kernel.notice.badge", badge_label, tone)],
            ),
            raw_text(
                "clevis.kernel.notice.text",
                &notice.text,
                UiTextStyle::Small,
            ),
        ],
    ))
}

fn phase_tone(info: &VKernelInfo) -> UiTone {
    match info.phase.as_str() {
        "running" => UiTone::Success,
        "degraded" => UiTone::Warning,
        "failed" | "error" => UiTone::Danger,
        _ => UiTone::Neutral,
    }
}

fn phase_label(info: &VKernelInfo) -> String {
    if info.phase.trim().is_empty() {
        if info.running {
            "running".into()
        } else {
            "stopped".into()
        }
    } else {
        info.phase.trim().to_string()
    }
}

fn join_list(items: &[String]) -> String {
    if items.is_empty() {
        "none".to_string()
    } else {
        items.join(", ")
    }
}

fn vkernel_row(index: usize, info: &VKernelInfo) -> UiNode {
    let safe_id = node_id_part(&info.id);
    let display_name = if info.display_name.trim().is_empty() {
        info.id.as_str()
    } else {
        info.display_name.trim()
    };
    let phase = phase_label(info);
    let mut badges = vec![
        badge_raw(
            &format!("clevis.kernel.row.{safe_id}.badge.phase"),
            phase.clone(),
            phase_tone(info),
        ),
        badge(
            &format!("clevis.kernel.row.{safe_id}.badge.enabled"),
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
            &format!("clevis.kernel.row.{safe_id}.badge.current"),
            "Current",
            UiTone::Info,
        ));
    }
    if phase.eq_ignore_ascii_case("degraded") {
        badges.push(badge(
            &format!("clevis.kernel.row.{safe_id}.badge.degraded"),
            "Degraded",
            UiTone::Warning,
        ));
    }
    let mut header = vec![
        raw_text(
            &format!("clevis.kernel.row.{safe_id}.name"),
            display_name,
            UiTextStyle::Strong,
        ),
        badge_raw(
            &format!("clevis.kernel.row.{safe_id}.id"),
            format!("id: {}", info.id),
            UiTone::Neutral,
        ),
    ];
    header.extend(badges);

    let meta = format!(
        "id {} · base revision {} · services: {} · plugins: {}",
        info.id,
        info.kernel_base_revision,
        join_list(&info.kernel_services),
        join_list(&info.plugins)
    );

    let mut children = vec![
        row(&format!("clevis.kernel.row.{safe_id}.header"), 2, header),
        raw_text(
            &format!("clevis.kernel.row.{safe_id}.meta"),
            meta,
            UiTextStyle::Small,
        ),
    ];
    if let Some(error) = &info.last_error {
        if !error.trim().is_empty() {
            children.push(column(
                &format!("clevis.kernel.row.{safe_id}.error"),
                1,
                vec![
                    badge(
                        &format!("clevis.kernel.row.{safe_id}.error.badge"),
                        "Last error",
                        UiTone::Danger,
                    ),
                    raw_text(
                        &format!("clevis.kernel.row.{safe_id}.error.text"),
                        error.trim(),
                        UiTextStyle::Small,
                    ),
                ],
            ));
        }
    }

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
    children.push(row(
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
    ));

    panel(
        &format!("clevis.kernel.row.{safe_id}.panel"),
        if info.current {
            Some(UiTone::Info)
        } else if phase.eq_ignore_ascii_case("degraded") {
            Some(UiTone::Warning)
        } else if phase.eq_ignore_ascii_case("failed") {
            Some(UiTone::Danger)
        } else {
            None
        },
        Some(&format!("V-kernel {}", index + 1)),
        children,
    )
}

fn services_panel(state: &KernelUiState) -> UiNode {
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

fn create_panel(state: &KernelUiState, selected_plugins: &BTreeSet<String>) -> UiNode {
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

pub fn kernel_surface(view: &AdminView<'_>) -> UiSurface {
    let state = view.kernel_state;
    let mut children = vec![row(
        "clevis.kernel.header",
        2,
        vec![
            text("clevis.kernel.title", "Kernel", UiTextStyle::Heading),
            badge_raw(
                "clevis.kernel.header.scope",
                view.window_scope
                    .map(|scope| format!("window: {scope}"))
                    .unwrap_or_else(|| "window: global".into()),
                UiTone::Neutral,
            ),
            UiNode::Spacer {
                id: "clevis.kernel.header.spacer".into(),
                size: None,
                grow: true,
            },
            button(
                "clevis.kernel.refresh",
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
        "clevis.kernel.description",
        "Start, stop, enable, disable and switch v-kernels. Each v-kernel owns isolated plugin state/config in the kernel data store.",
        UiTextStyle::Muted,
    ));
    if let Some(notice) = notice_row(view) {
        children.push(notice);
    }

    match (&state.list, &state.list_error) {
        (None, Some(error)) => {
            children.push(panel(
                "clevis.kernel.unavailable.panel",
                Some(UiTone::Danger),
                Some("Kernel control unavailable"),
                vec![
                    raw_text("clevis.kernel.unavailable.error", error, UiTextStyle::Small),
                    text(
                        "clevis.kernel.unavailable.hint",
                        "Connect this UI to a kernel host (headless socket) to manage v-kernels.",
                        UiTextStyle::Small,
                    ),
                ],
            ));
        }
        (Some(list), error) => {
            if let Some(error) = error {
                children.push(panel(
                    "clevis.kernel.stale.panel",
                    Some(UiTone::Warning),
                    None,
                    vec![row(
                        "clevis.kernel.stale.row",
                        2,
                        vec![
                            badge("clevis.kernel.stale.badge", "Stale", UiTone::Warning),
                            raw_text("clevis.kernel.stale.text", error, UiTextStyle::Small),
                        ],
                    )],
                ));
            }
            children.push(row(
                "clevis.kernel.summary",
                2,
                vec![
                    key_value(
                        "clevis.kernel.summary.current",
                        "Current v-kernel",
                        list.current.as_str(),
                        UiTone::Info,
                    ),
                    key_value(
                        "clevis.kernel.summary.count",
                        "V-kernels",
                        list.vkernels.len().to_string(),
                        UiTone::Neutral,
                    ),
                    key_value(
                        "clevis.kernel.summary.format",
                        "Format",
                        list.format_version.to_string(),
                        UiTone::Neutral,
                    ),
                ],
            ));
            if list.vkernels.is_empty() {
                children.push(UiNode::EmptyState {
                    id: "clevis.kernel.empty".into(),
                    icon: Some(UiIcon::Info),
                    title: i18n::localize("No v-kernels yet"),
                    description: Some(i18n::localize(
                        "Create the first v-kernel below to start using isolated plugin sets.",
                    )),
                    action_label: None,
                    action: None,
                    payload: None,
                });
            } else {
                children.push(column(
                    "clevis.kernel.list",
                    3,
                    list.vkernels
                        .iter()
                        .enumerate()
                        .map(|(index, info)| vkernel_row(index, info))
                        .collect(),
                ));
            }
        }
        (None, None) => {
            children.push(text(
                "clevis.kernel.loading",
                "Loading v-kernels…",
                UiTextStyle::Muted,
            ));
        }
    }

    children.push(services_panel(state));
    children.push(create_panel(state, view.kernel_selected_plugins));

    surface(
        KERNEL_SETTINGS_CATEGORY,
        "clevis.kernel",
        column("clevis.kernel.page", 3, children),
    )
}

pub fn pending_migration_panel(view: &AdminView<'_>) -> Option<UiNode> {
    let pending = view.pending?;
    if pending.method != "data_dir.migrate" {
        return None;
    }
    Some(panel(
        "clevis.data.confirm.panel",
        Some(UiTone::Warning),
        Some("Confirm migration"),
        vec![
            raw_text(
                "clevis.data.confirm.message",
                format!(
                    "{}? Stop the host and all v-kernels before migrating. Clevis copies and verifies every file, atomically updates clevis.conf, and keeps the old data directory as a backup.",
                    pending.label
                ),
                UiTextStyle::Body,
            ),
            row(
                "clevis.data.confirm.actions",
                2,
                vec![
                    button(
                        "clevis.data.confirm.ok",
                        "Confirm migration",
                        "admin.confirm",
                        None,
                        UiTone::Danger,
                        false,
                        false,
                        false,
                    ),
                    button(
                        "clevis.data.confirm.cancel",
                        "Cancel",
                        "admin.cancel",
                        None,
                        UiTone::Neutral,
                        false,
                        false,
                        false,
                    ),
                ],
            ),
        ],
    ))
}

pub fn data_location_surface(view: &AdminView<'_>) -> UiSurface {
    let state = view.kernel_state;
    let mut children = vec![row(
        "clevis.data.header",
        2,
        vec![
            text("clevis.data.title", "Data location", UiTextStyle::Heading),
            badge("clevis.data.header.badge", "Data directory", UiTone::Info),
            UiNode::Spacer {
                id: "clevis.data.header.spacer".into(),
                size: None,
                grow: true,
            },
            button(
                "clevis.data.refresh",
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
        "clevis.data.description",
        "The tiny config root stores only clevis.conf with the user-selected data_dir; repositories, stores, blobs and snapshots live under data_dir.",
        UiTextStyle::Muted,
    ));
    if let Some(notice) = notice_row(view) {
        children.push(notice);
    }

    match (&state.data_dir, &state.data_dir_error) {
        (None, Some(error)) => {
            children.push(panel(
                "clevis.data.unavailable.panel",
                Some(UiTone::Danger),
                Some("Data location unavailable"),
                vec![
                    raw_text("clevis.data.unavailable.error", error, UiTextStyle::Small),
                    text(
                        "clevis.data.unavailable.hint",
                        "Connect to an initialized kernel profile to inspect and migrate data_dir.",
                        UiTextStyle::Small,
                    ),
                ],
            ));
        }
        (Some(info), error) => {
            let mut current_children = vec![
                mono_field(
                    "clevis.data.current",
                    "Current data directory",
                    &info.data_dir,
                ),
                key_value(
                    "clevis.data.current.layout",
                    "Layout",
                    format!("{} v{}", info.root_kind, info.format_version),
                    UiTone::Neutral,
                ),
            ];
            if !info.config_root.trim().is_empty() {
                current_children.push(key_value(
                    "clevis.data.current.config_root",
                    "Config root",
                    info.config_root.as_str(),
                    UiTone::Neutral,
                ));
            }
            if let Some(error) = error {
                current_children.push(row(
                    "clevis.data.stale.row",
                    2,
                    vec![
                        badge("clevis.data.stale.badge", "Stale", UiTone::Warning),
                        raw_text("clevis.data.stale.text", error, UiTextStyle::Small),
                    ],
                ));
            }
            children.push(panel(
                "clevis.data.current.panel",
                Some(UiTone::Info),
                Some("Current location"),
                current_children,
            ));
            children.push(panel(
                "clevis.data.migrate.guide",
                Some(UiTone::Warning),
                Some("Move data directory"),
                vec![
                    text(
                        "clevis.data.migrate.guide.stop",
                        "Changing data_dir requires stopping all v-kernels and the host first. While the host is running the kernel lock rejects the migration with DATA_DIR_CHANGE_REQUIRES_STOP.",
                        UiTextStyle::Small,
                    ),
                    text(
                        "clevis.data.migrate.guide.rules",
                        "Choose an empty directory outside the config root (absolute paths are recommended; relative input is normalized). Clevis copies and verifies every file, atomically switches clevis.conf, and keeps the old data directory as a backup.",
                        UiTextStyle::Small,
                    ),
                ],
            ));
            children.push(text_input(
                "clevis.data.target",
                "New data directory",
                "/absolute/path/to/new-data-dir",
                "data_dir.migrate.request",
                false,
            ));
            children.push(row(
                "clevis.data.actions",
                2,
                vec![button(
                    "clevis.data.request",
                    "Review migration",
                    "data_dir.migrate.request",
                    None,
                    UiTone::Warning,
                    false,
                    false,
                    false,
                )],
            ));
            if let Some(confirm) = pending_migration_panel(view) {
                children.push(confirm);
            }
        }
        (None, None) => {
            children.push(text(
                "clevis.data.loading",
                "Loading data location…",
                UiTextStyle::Muted,
            ));
        }
    }

    surface(
        DATA_SETTINGS_CATEGORY,
        "clevis.data",
        column("clevis.data.page", 3, children),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::admin::AdminView;
    use crate::model::DetailPage;
    use crate::render::AppearanceSettings;
    use std::collections::BTreeSet;

    fn sample_list() -> VKernelListResponse {
        VKernelListResponse {
            format_version: 1,
            current: "alpha".into(),
            vkernels: vec![
                VKernelInfo {
                    id: "alpha".into(),
                    display_name: "Alpha Work".into(),
                    enabled: true,
                    running: true,
                    phase: "running".into(),
                    current: true,
                    kernel_base_revision: 1,
                    kernel_services: vec!["nexusdb".into()],
                    plugins: vec!["storage".into(), "vkernel-fixture".into()],
                    pins: Default::default(),
                    last_error: None,
                },
                VKernelInfo {
                    id: "beta".into(),
                    display_name: "Beta".into(),
                    enabled: false,
                    running: false,
                    phase: "degraded".into(),
                    current: false,
                    kernel_base_revision: 1,
                    kernel_services: vec![],
                    plugins: vec![],
                    pins: Default::default(),
                    last_error: Some("DATA_STORE_CORRUPT: store checksum mismatch".into()),
                },
            ],
        }
    }

    fn view_with<'a>(
        state: &'a KernelUiState,
        selected: &'a BTreeSet<String>,
        pending: Option<&'a crate::model::PendingAction>,
        notice: Option<&'a crate::model::Notice>,
    ) -> AdminView<'a> {
        AdminView {
            snapshot: None,
            audit: &[],
            admin_error: None,
            remote_error: None,
            selected: None,
            detail_page: DetailPage::default(),
            interface_path: None,
            folder: "",
            focused: None,
            graph_zoom: 1.0,
            show_activity: false,
            settings_open: true,
            pending,
            notice,
            launch_entries: &[],
            launch_error: None,
            launch_feedback: None,
            launch_page: 0,
            appearance: AppearanceSettings::default(),
            system_dark: true,
            kernel_state: state,
            kernel_selected_plugins: selected,
            window_scope: None,
        }
    }

    fn nodes(node: &UiNode) -> Vec<&UiNode> {
        let mut out = vec![node];
        for child in node.children() {
            out.extend(nodes(child));
        }
        out
    }

    #[test]
    fn kernel_surface_lists_status_controls_and_filters_plugin_catalog() {
        let mut state = KernelUiState {
            list: Some(sample_list()),
            services: Some(KernelServicesResponse {
                format_version: 1,
                base_revision: 1,
                services: vec![KernelServiceView {
                    id: "nexusdb".into(),
                    enabled: true,
                    available: true,
                    phase: "available".into(),
                    version: Some("0.1.0".into()),
                    error: None,
                }],
            }),
            plugins: vec![
                KernelPluginOption {
                    id: "storage".into(),
                    version: "0.1.0".into(),
                    description: "facade".into(),
                    available: true,
                },
                KernelPluginOption {
                    id: "vkernel-fixture".into(),
                    version: "0.1.0".into(),
                    description: "fixture".into(),
                    available: true,
                },
            ],
            ..Default::default()
        };
        state.plugins_error = None;
        let mut selected = BTreeSet::new();
        selected.insert("vkernel-fixture".to_string());
        let view = view_with(&state, &selected, None, None);
        let surface = kernel_surface(&view);
        clevis_ui::validate_contribution(&surface.contribution).unwrap();
        let serialized = serde_json::to_string(&surface.contribution).unwrap();
        assert!(serialized.contains("Alpha Work"));
        assert!(serialized.contains("running"));
        assert!(serialized.contains("degraded"));
        assert!(serialized.contains("DATA_STORE_CORRUPT"));
        assert!(serialized.contains("clevis.kernel.row.alpha.start"));
        assert!(serialized.contains("clevis.kernel.row.beta.switch"));
        assert!(serialized.contains("clevis.kernel.plugin.vkernel-fixture"));
        // Only the v-kernel layer catalog entries returned by kernel.plugins
        // are ever rendered as selectable buttons.
        let buttons: Vec<&UiNode> = nodes(&surface.contribution.root)
            .into_iter()
            .filter(|node| {
                matches!(
                    node,
                    UiNode::Button {
                        action,
                        ..
                    } if action == "kernel.plugin.toggle"
                )
            })
            .collect();
        assert_eq!(buttons.len(), 2);
        let catalog_text = serde_json::to_string(&buttons).unwrap();
        assert!(!catalog_text.contains("cli-control"));
        assert!(!catalog_text.contains("plugins-repo"));
        assert!(!catalog_text.contains("store_uid"));
        assert!(!serialized.contains("store_uid"));
    }

    #[test]
    fn kernel_surface_handles_empty_and_unavailable_states() {
        let empty = KernelUiState {
            list: Some(VKernelListResponse {
                format_version: 1,
                current: "".into(),
                vkernels: vec![],
            }),
            ..Default::default()
        };
        let selected = BTreeSet::new();
        let view = view_with(&empty, &selected, None, None);
        let surface = kernel_surface(&view);
        clevis_ui::validate_contribution(&surface.contribution).unwrap();
        let text = serde_json::to_string(&surface.contribution).unwrap();
        assert!(text.contains("clevis.kernel.empty"));
        assert!(text.contains("clevis.kernel.create.submit"));

        let unavailable = KernelUiState {
            list_error: Some(
                "UNKNOWN_CONTROL_METHOD: unknown kernel control method: vkernel.list".into(),
            ),
            ..Default::default()
        };
        let view = view_with(&unavailable, &selected, None, None);
        let surface = kernel_surface(&view);
        let text = serde_json::to_string(&surface.contribution).unwrap();
        assert!(text.contains("clevis.kernel.unavailable.panel"));
        assert!(text.contains("UNKNOWN_CONTROL_METHOD"));
    }

    #[test]
    fn data_location_surface_shows_profile_paths_and_safe_migration_confirmation() {
        let state = KernelUiState {
            data_dir: Some(DataDirInfo {
                data_dir: "/srv/clevis/data".into(),
                config_root: "/home/u/.clevis".into(),
                config_file: "/home/u/.clevis/clevis.conf".into(),
                format_version: 1,
                root_kind: "clevis-data".into(),
                trust_policy: "permissive".into(),
            }),
            ..Default::default()
        };
        let selected = BTreeSet::new();
        let pending = crate::model::PendingAction {
            label: "Migrate data_dir to /srv/clevis/new-data".into(),
            method: "data_dir.migrate".into(),
            payload: json!({"new_data_dir": "/srv/clevis/new-data"}),
        };
        let notice = crate::model::Notice {
            text: "DATA_DIR_CHANGE_REQUIRES_STOP: stop the host first".into(),
            tone: UiTone::Danger,
        };
        let view = view_with(&state, &selected, Some(&pending), Some(&notice));
        let surface = data_location_surface(&view);
        clevis_ui::validate_contribution(&surface.contribution).unwrap();
        let text = serde_json::to_string(&surface.contribution).unwrap();
        assert!(text.contains("/srv/clevis/data"));
        assert!(text.contains("clevis-data v1"));
        assert!(text.contains("DATA_DIR_CHANGE_REQUIRES_STOP"));
        assert!(text.contains("clevis.data.confirm.ok"));
        assert!(text.contains("clevis.data.target"));
        assert!(!text.contains("store_uid"));
        assert!(!text.contains("stores/"));
        assert!(!text.contains("db/store.db"));
    }
}
