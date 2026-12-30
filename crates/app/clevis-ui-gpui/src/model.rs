use clevis_ui::{validate_identifier, UiSurface, UiTone, DEFAULT_SETTINGS_CATEGORY};
use serde_json::Value;
use std::collections::BTreeSet;

/// Unified settings shell transition duration (fade + subtle inset/sidebar slide).
pub const SETTINGS_SHELL_ANIMATION_MS: u64 = 220;

#[derive(Clone, Debug)]
pub struct PendingAction {
    pub label: String,
    pub method: String,
    pub payload: Value,
}

#[derive(Clone, Debug)]
pub struct Notice {
    pub text: String,
    pub tone: UiTone,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DetailPage {
    #[default]
    Overview,
    Services,
    Access,
    Interfaces,
    History,
}

impl DetailPage {
    pub const ALL: [Self; 5] = [
        Self::Overview,
        Self::Services,
        Self::Access,
        Self::Interfaces,
        Self::History,
    ];

    pub fn key(self) -> &'static str {
        match self {
            Self::Overview => "overview",
            Self::Services => "services",
            Self::Access => "access",
            Self::Interfaces => "interfaces",
            Self::History => "history",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Overview => "Overview",
            Self::Services => "Services",
            Self::Access => "Access",
            Self::Interfaces => "Interfaces",
            Self::History => "History",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "overview" => Some(Self::Overview),
            "services" => Some(Self::Services),
            "access" => Some(Self::Access),
            "interfaces" => Some(Self::Interfaces),
            "history" => Some(Self::History),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ActionOrigin {
    Local,
    Remote {
        owner: String,
        surface_id: String,
        seq: u64,
    },
}

/// State machine for the settings center shell.
///
/// `generation` changes only when a transition actually starts, so repeated
/// renders or redundant open calls never restart the shell animation.
#[derive(Clone, Debug)]
pub struct SettingsState {
    open: bool,
    closing: bool,
    category: String,
    generation: u64,
}

impl Default for SettingsState {
    fn default() -> Self {
        Self {
            open: false,
            closing: false,
            category: DEFAULT_SETTINGS_CATEGORY.to_string(),
            generation: 0,
        }
    }
}

impl SettingsState {
    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn is_closing(&self) -> bool {
        self.closing
    }

    /// True while the shell should render: either open or playing its close
    /// animation.
    pub fn is_visible(&self) -> bool {
        self.open || self.closing
    }

    pub fn category(&self) -> &str {
        &self.category
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn select_category(&mut self, category: &str) -> bool {
        if validate_identifier(category, "category", 64).is_err() {
            return false;
        }
        self.category = category.to_string();
        true
    }

    /// Starts an open transition. Returns true only when a transition actually
    /// began; calling it while already open leaves the generation untouched.
    pub fn open(&mut self) -> bool {
        if self.open {
            return false;
        }
        let reopening = self.closing;
        self.open = true;
        self.closing = false;
        self.generation = self.generation.wrapping_add(1);
        if !reopening {
            self.category = DEFAULT_SETTINGS_CATEGORY.to_string();
        }
        true
    }

    /// Starts closing. Returns the transition generation when the close
    /// animation should play, or `None` when closed immediately.
    pub fn start_close(&mut self, animate: bool) -> Option<u64> {
        if !self.open && !self.closing {
            return None;
        }
        if self.closing && !self.open {
            return None;
        }
        self.open = false;
        if !animate {
            self.closing = false;
            self.category = DEFAULT_SETTINGS_CATEGORY.to_string();
            return None;
        }
        self.closing = true;
        self.generation = self.generation.wrapping_add(1);
        Some(self.generation)
    }

    /// Completes a close animation if it is still the current transition.
    pub fn finish_close(&mut self, generation: u64) -> bool {
        if self.closing && self.generation == generation {
            self.closing = false;
            self.category = DEFAULT_SETTINGS_CATEGORY.to_string();
            true
        } else {
            false
        }
    }
}

/// Data-driven settings category list: `core` is always present and first,
/// other categories are discovered from the surfaces and sorted stably.
pub fn settings_categories<'a>(surfaces: impl IntoIterator<Item = &'a UiSurface>) -> Vec<String> {
    let mut additional = BTreeSet::new();
    for surface in surfaces {
        let category = surface.contribution.category_or_default();
        if category != DEFAULT_SETTINGS_CATEGORY {
            additional.insert(category.to_string());
        }
    }
    let mut categories = Vec::with_capacity(additional.len() + 1);
    categories.push(DEFAULT_SETTINGS_CATEGORY.to_string());
    categories.extend(additional);
    categories
}

pub fn effective_settings_category<'a>(selected: &str, categories: &'a [String]) -> &'a str {
    categories
        .iter()
        .find(|category| category.as_str() == selected)
        .map(String::as_str)
        .unwrap_or(DEFAULT_SETTINGS_CATEGORY)
}

pub fn category_label(category: &str) -> String {
    match category {
        DEFAULT_SETTINGS_CATEGORY => crate::i18n::localize("Core"),
        crate::general::GENERAL_SETTINGS_CATEGORY => crate::i18n::localize("General"),
        crate::launch::LAUNCH_SETTINGS_CATEGORY => crate::i18n::localize("Launch Guides"),
        crate::kernel::DATA_SETTINGS_CATEGORY => crate::i18n::localize("Data location"),
        crate::kernel::REPO_SETTINGS_CATEGORY => crate::i18n::localize("Plugin repository"),
        "models" => crate::i18n::localize("Models"),
        other => crate::i18n::localize(other),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clevis_ui::{UiContribution, UiNode, UiSlot, UiTextStyle, UI_PROTOCOL_VERSION};

    fn surface(owner: &str, window: &str, category: Option<&str>) -> UiSurface {
        UiSurface {
            owner: owner.into(),
            seq: 1,
            contribution: UiContribution {
                protocol: UI_PROTOCOL_VERSION,
                surface_id: "panel".into(),
                title: None,
                window: window.into(),
                category: category.map(str::to_string),
                chrome: None,
                slot: UiSlot::Center,
                order: 0,
                root: UiNode::Text {
                    id: "text".into(),
                    text: owner.into(),
                    style: UiTextStyle::Body,
                },
                components: Vec::new(),
            },
        }
    }

    #[test]
    fn settings_state_does_not_retrigger_open_animation() {
        let mut state = SettingsState::default();
        assert!(!state.is_visible());
        assert_eq!(state.category(), "core");
        assert!(state.open());
        let generation = state.generation();
        assert!(state.is_visible());
        assert!(!state.open());
        assert_eq!(state.generation(), generation);
    }

    #[test]
    fn settings_state_close_animation_and_reopen_are_generation_safe() {
        let mut state = SettingsState::default();
        assert!(state.open());
        assert!(state.select_category("tools"));
        let closing_generation = state.start_close(true).unwrap();
        assert!(!state.is_open());
        assert!(state.is_closing());
        assert!(state.is_visible());
        assert_eq!(state.generation(), closing_generation);

        // Reopening during the close animation cancels the old transition.
        assert!(state.open());
        assert!(state.is_visible());
        assert!(!state.is_closing());
        assert!(state.generation() != closing_generation);
        assert!(!state.finish_close(closing_generation));
        assert_eq!(state.category(), "tools");

        let next_generation = state.start_close(true).unwrap();
        assert!(state.finish_close(next_generation));
        assert!(!state.is_visible());
        assert_eq!(state.category(), "core");
    }

    #[test]
    fn settings_state_reduced_motion_close_is_immediate() {
        let mut state = SettingsState::default();
        assert!(state.open());
        assert!(state.select_category("plugins"));
        assert_eq!(state.start_close(false), None);
        assert!(!state.is_visible());
        assert_eq!(state.category(), "core");
        assert!(!state.select_category("bad category"));
    }

    #[test]
    fn settings_categories_are_core_first_and_surface_driven() {
        let surfaces = vec![
            surface("legacy", "settings", None),
            surface("tools", "settings", Some("tools")),
            surface("alpha", "settings", Some("alpha")),
            surface("launch", "settings", Some("launch")),
            surface("explicit-core", "settings", Some("core")),
            surface("home-only", "home", Some("ignored")),
        ];
        let categories = settings_categories(
            surfaces
                .iter()
                .filter(|surface| surface.contribution.window == "settings"),
        );
        assert_eq!(categories, vec!["core", "alpha", "launch", "tools"]);
        assert_eq!(effective_settings_category("tools", &categories), "tools");
        assert_eq!(effective_settings_category("missing", &categories), "core");
        assert_eq!(
            effective_settings_category("core", &["core".to_string()]),
            "core"
        );
    }

    #[test]
    fn launch_category_label_maps_to_builtin_chrome_label() {
        assert_eq!(
            category_label(crate::launch::LAUNCH_SETTINGS_CATEGORY),
            crate::i18n::localize("Launch Guides")
        );
        assert_ne!(
            category_label(crate::launch::LAUNCH_SETTINGS_CATEGORY),
            category_label("custom-category")
        );
        assert_eq!(
            category_label("custom-category"),
            crate::i18n::localize("custom-category")
        );
    }
}
