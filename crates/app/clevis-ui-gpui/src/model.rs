use clevis_ui::UiTone;
use serde_json::Value;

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
