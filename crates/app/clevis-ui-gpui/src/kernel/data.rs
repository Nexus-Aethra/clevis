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
