use crate::i18n;
use crate::render::{AccentColor, AppearanceSettings, ThemeMode};
use clevis_ui::{
    UiContribution, UiNode, UiSlot, UiSurface, UiTextStyle, UiTone, UI_PROTOCOL_VERSION,
};
use serde_json::json;

/// Local built-in settings category for appearance and general preferences.
pub const GENERAL_SETTINGS_CATEGORY: &str = "general";

fn text(id: &str, value: impl Into<String>, style: UiTextStyle) -> UiNode {
    UiNode::Text {
        id: id.into(),
        text: i18n::localize(&value.into()),
        style,
    }
}

fn badge(id: &str, value: impl Into<String>, tone: UiTone) -> UiNode {
    UiNode::Badge {
        id: id.into(),
        text: i18n::localize(&value.into()),
        tone,
    }
}

fn divider(id: &str) -> UiNode {
    UiNode::Divider { id: id.into() }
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

fn spacer(id: &str) -> UiNode {
    UiNode::Spacer {
        id: id.into(),
        size: None,
        grow: true,
    }
}

fn option_button(
    id: &str,
    label: &str,
    action: &str,
    payload: serde_json::Value,
    selected: bool,
    tone: UiTone,
) -> UiNode {
    UiNode::Button {
        id: id.into(),
        label: i18n::localize(label),
        action: action.into(),
        payload: Some(payload),
        tone,
        selected,
        disabled: false,
        compact: false,
    }
}

pub fn general_surface(appearance: AppearanceSettings, system_dark: bool) -> UiSurface {
    let effective_label = if system_dark { "Dark" } else { "Light" };
    let system_hint = if appearance.mode == ThemeMode::System {
        format!(
            "{} ({}, {})",
            i18n::localize("System follows the desktop appearance; currently"),
            i18n::localize(effective_label),
            i18n::localize("system"),
        )
    } else {
        format!(
            "{} {}",
            i18n::localize("Active theme:"),
            i18n::localize(appearance.mode.label())
        )
    };
    let theme_buttons = vec![
        option_button(
            "clevis.general.theme.dark",
            "Dark",
            "appearance.mode",
            json!({"mode": "dark"}),
            appearance.mode == ThemeMode::Dark,
            UiTone::Neutral,
        ),
        option_button(
            "clevis.general.theme.light",
            "Light",
            "appearance.mode",
            json!({"mode": "light"}),
            appearance.mode == ThemeMode::Light,
            UiTone::Neutral,
        ),
        option_button(
            "clevis.general.theme.system",
            "System",
            "appearance.mode",
            json!({"mode": "system"}),
            appearance.mode == ThemeMode::System,
            UiTone::Neutral,
        ),
    ];
    let accents = AccentColor::ALL
        .iter()
        .map(|accent| {
            option_button(
                &format!("clevis.general.accent.{}", accent.name()),
                accent.label(),
                "appearance.accent",
                json!({"accent": accent.name()}),
                appearance.accent == *accent,
                UiTone::Neutral,
            )
        })
        .collect();
    let root = column(
        "clevis.general.page",
        3,
        vec![
            row(
                "clevis.general.header",
                2,
                vec![
                    text("clevis.general.title", "General", UiTextStyle::Heading),
                    spacer("clevis.general.header.spacer"),
                    badge("clevis.general.badge", "Appearance", UiTone::Info),
                ],
            ),
            text(
                "clevis.general.description",
                "Appearance preferences apply immediately to the Clevis shell and connected UI surfaces, and are saved across host restarts.",
                UiTextStyle::Muted,
            ),
            divider("clevis.general.divider.top"),
            text("clevis.general.theme.label", "Theme", UiTextStyle::Label),
            row("clevis.general.theme.row", 2, theme_buttons),
            text("clevis.general.theme.hint", system_hint, UiTextStyle::Small),
            divider("clevis.general.divider.mid"),
            text(
                "clevis.general.accent.label",
                "Accent color",
                UiTextStyle::Label,
            ),
            row("clevis.general.accent.row", 2, accents),
            text(
                "clevis.general.accent.hint",
                "Accent color drives primary buttons, focus rings, selections and highlighted surfaces across Clevis and Banana.",
                UiTextStyle::Small,
            ),
            divider("clevis.general.divider.bottom"),
            text("clevis.general.preview.label", "Preview", UiTextStyle::Label),
            UiNode::Panel {
                id: "clevis.general.preview".into(),
                title: None,
                tone: Some(UiTone::Info),
                grow: false,
                padding: Some(12),
                max_width: None,
                align: None,
                elevated: false,
                children: vec![row(
                    "clevis.general.preview.row",
                    2,
                    vec![
                        badge("clevis.general.preview.badge", "Accent", UiTone::Info),
                        text(
                            "clevis.general.preview.text",
                            "Primary buttons, active selections and focus rings update instantly.",
                            UiTextStyle::Body,
                        ),
                        spacer("clevis.general.preview.spacer"),
                        option_button(
                            "clevis.general.preview.button",
                            "Primary",
                            "appearance.preview",
                            json!({}),
                            false,
                            UiTone::Info,
                        ),
                    ],
                )],
            },
            text(
                "clevis.general.footer",
                "Saved to the ui-renderer plugin configuration and restored on the next host start.",
                UiTextStyle::Small,
            ),
        ],
    );
    UiSurface {
        owner: "renderer".into(),
        seq: 0,
        contribution: UiContribution {
            protocol: UI_PROTOCOL_VERSION,
            surface_id: "clevis.general".into(),
            title: Some("Clevis General".into()),
            window: "settings".into(),
            category: Some(GENERAL_SETTINGS_CATEGORY.into()),
            chrome: None,
            slot: UiSlot::Center,
            order: 0,
            root,
            components: Vec::new(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clevis_ui::validate_contribution;

    #[test]
    fn general_surface_exposes_theme_and_accent_options() {
        let surface = general_surface(
            AppearanceSettings {
                mode: ThemeMode::System,
                accent: AccentColor::Violet,
            },
            true,
        );
        validate_contribution(&surface.contribution).unwrap();
        assert_eq!(surface.contribution.category.as_deref(), Some("general"));
        assert_eq!(surface.contribution.window, "settings");
        let json = serde_json::to_string(&surface.contribution).unwrap();
        for needle in [
            "clevis.general.theme.dark",
            "clevis.general.theme.light",
            "clevis.general.theme.system",
            "clevis.general.accent.violet",
            "clevis.general.accent.rose",
            &i18n::localize("System follows the desktop appearance; currently"),
        ] {
            assert!(json.contains(needle), "missing {needle}");
        }
        fn selected(node: &UiNode) -> Vec<(String, bool)> {
            let mut out = Vec::new();
            if let UiNode::Button { id, selected, .. } = node {
                out.push((id.clone(), *selected));
            }
            for child in node.children() {
                out.extend(selected(child));
            }
            out
        }
        let selected_flags = selected(&surface.contribution.root);
        assert!(selected_flags
            .iter()
            .any(|(id, value)| id == "clevis.general.theme.system" && *value));
        assert!(selected_flags
            .iter()
            .any(|(id, value)| id == "clevis.general.accent.violet" && *value));
    }
}
