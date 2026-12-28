//! Kernel settings main page surface.

use super::panels::{create_panel, services_panel};
use super::ui::*;
use super::vkernels::vkernel_row;
use super::KERNEL_SETTINGS_CATEGORY;
use crate::admin::AdminView;
use crate::i18n;
use clevis_ui::{UiIcon, UiNode, UiSurface, UiTextStyle, UiTone};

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
