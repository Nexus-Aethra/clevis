//! Data location settings surface and migration confirmation panel.

use super::ui::*;
use super::DATA_SETTINGS_CATEGORY;
use crate::admin::AdminView;
use clevis_ui::{UiNode, UiSurface, UiTextStyle, UiTone};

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
    if let Some(notice) = notice_row(view) {
        children.push(notice);
    }

    match (&state.data_dir, &state.data_dir_error) {
        (None, Some(error)) => {
            children.push(panel(
                "clevis.data.unavailable.panel",
                Some(UiTone::Danger),
                Some("Data location unavailable"),
                vec![raw_text(
                    "clevis.data.unavailable.error",
                    error,
                    UiTextStyle::Small,
                )],
            ));
        }
        (Some(info), error) => {
            let mut row_children = vec![
                column(
                    "clevis.data.current.path",
                    1,
                    vec![
                        text(
                            "clevis.data.current.label",
                            "Storage location",
                            UiTextStyle::Small,
                        ),
                        raw_text("clevis.data.current", &info.data_dir, UiTextStyle::Mono),
                    ],
                ),
                UiNode::Spacer {
                    id: "clevis.data.current.spacer".into(),
                    size: None,
                    grow: true,
                },
                button(
                    "clevis.data.pick",
                    "Change location",
                    "data_dir.pick",
                    None,
                    UiTone::Info,
                    false,
                    false,
                    false,
                ),
            ];
            if error.is_some() {
                row_children.push(badge("clevis.data.stale.badge", "Stale", UiTone::Warning));
            }
            children.push(panel(
                "clevis.data.current.panel",
                None,
                None,
                vec![row("clevis.data.current.row", 2, row_children)],
            ));
            if let Some(error) = error {
                children.push(raw_text(
                    "clevis.data.stale.text",
                    error,
                    UiTextStyle::Small,
                ));
            }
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
