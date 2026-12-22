use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const UI_PROTOCOL_VERSION: u32 = 1;
pub const DEFAULT_WINDOW: &str = "main";
/// Settings surfaces without an explicit category belong to `core`.
pub const DEFAULT_SETTINGS_CATEGORY: &str = "core";
pub const MAX_SURFACES: usize = 128;
pub const MAX_NODES: usize = 1024;
pub const MAX_NODE_DEPTH: usize = 24;
pub const MAX_CONTRIBUTION_BYTES: usize = 256 * 1024;
pub const MAX_TEXT_BYTES: usize = 64 * 1024;
pub const MAX_NODE_TEXT_BYTES: usize = 8 * 1024;
pub const MAX_ACTION_PAYLOAD_BYTES: usize = 16 * 1024;
pub const MAX_RENDERER_REQUEST_BYTES: usize = 384 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum UiSlot {
    Top,
    Left,
    #[default]
    Center,
    Right,
    Bottom,
}

impl UiSlot {
    pub fn rank(self) -> u8 {
        match self {
            Self::Top => 0,
            Self::Left => 1,
            Self::Center => 2,
            Self::Right => 3,
            Self::Bottom => 4,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Top => "top",
            Self::Left => "left",
            Self::Center => "center",
            Self::Right => "right",
            Self::Bottom => "bottom",
        }
    }

    pub const ALL: [UiSlot; 5] = [
        UiSlot::Top,
        UiSlot::Left,
        UiSlot::Center,
        UiSlot::Right,
        UiSlot::Bottom,
    ];
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiIcon {
    Folder,
    FolderOpen,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum UiTone {
    #[default]
    Neutral,
    Info,
    Success,
    Warning,
    Danger,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum UiTextStyle {
    #[default]
    Body,
    Muted,
    Strong,
    Small,
    Mono,
    Heading,
    /// Small uppercase section label.
    Label,
}

fn default_grid_columns() -> u8 {
    2
}

/// A renderer-independent UI node. Nodes never carry HTML, CSS or executable
/// code; interactions refer to named actions by id.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum UiNode {
    Panel {
        id: String,
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        tone: Option<UiTone>,
        /// Flexes to fill remaining vertical space in its slot/section.
        #[serde(default)]
        grow: bool,
        #[serde(default)]
        children: Vec<UiNode>,
    },
    Row {
        id: String,
        #[serde(default)]
        gap: Option<u8>,
        #[serde(default)]
        children: Vec<UiNode>,
    },
    Column {
        id: String,
        #[serde(default)]
        gap: Option<u8>,
        #[serde(default)]
        children: Vec<UiNode>,
    },
    /// Responsive grid with 1..=4 equal columns.
    Grid {
        id: String,
        #[serde(default = "default_grid_columns")]
        columns: u8,
        #[serde(default)]
        children: Vec<UiNode>,
    },
    Text {
        id: String,
        text: String,
        #[serde(default)]
        style: UiTextStyle,
    },
    Badge {
        id: String,
        text: String,
        #[serde(default)]
        tone: UiTone,
    },
    KeyValue {
        id: String,
        label: String,
        value: String,
        #[serde(default)]
        tone: UiTone,
    },
    Button {
        id: String,
        label: String,
        action: String,
        #[serde(default)]
        payload: Option<Value>,
        #[serde(default)]
        tone: UiTone,
        #[serde(default)]
        selected: bool,
        #[serde(default)]
        disabled: bool,
        /// Compact button treatment for toolbars, breadcrumbs and inline controls.
        #[serde(default)]
        compact: bool,
    },
    /// Navigation/list row: title, optional subtitle, trailing badge and action.
    ListItem {
        id: String,
        title: String,
        #[serde(default)]
        subtitle: Option<String>,
        #[serde(default)]
        badge: Option<String>,
        #[serde(default)]
        badge_tone: UiTone,
        /// Optional semantic leading icon (e.g. folder/folder_open for tree rows).
        #[serde(default)]
        icon: Option<UiIcon>,
        action: String,
        #[serde(default)]
        payload: Option<Value>,
        #[serde(default)]
        selected: bool,
        #[serde(default)]
        disabled: bool,
        /// Optional tree/list nesting depth (0..=8); renderers may indent the row.
        #[serde(default)]
        depth: Option<u8>,
    },
    /// Renderer-laid-out dependency graph. An edge `from -> to` means `from`
    /// depends on (imports from) `to`; renderers choose positions and styling.
    Graph {
        id: String,
        #[serde(default)]
        nodes: Vec<UiGraphNode>,
        #[serde(default)]
        edges: Vec<UiGraphEdge>,
    },
    Divider {
        id: String,
    },
    Spacer {
        id: String,
        #[serde(default)]
        size: Option<u16>,
        /// Flexes to fill remaining space in a Row/Column instead of a fixed gap.
        #[serde(default)]
        grow: bool,
    },
}

impl UiNode {
    pub fn id(&self) -> &str {
        match self {
            Self::Panel { id, .. }
            | Self::Row { id, .. }
            | Self::Column { id, .. }
            | Self::Grid { id, .. }
            | Self::Text { id, .. }
            | Self::Badge { id, .. }
            | Self::KeyValue { id, .. }
            | Self::Button { id, .. }
            | Self::ListItem { id, .. }
            | Self::Graph { id, .. }
            | Self::Divider { id }
            | Self::Spacer { id, .. } => id,
        }
    }

    pub fn children(&self) -> &[UiNode] {
        match self {
            Self::Panel { children, .. }
            | Self::Row { children, .. }
            | Self::Column { children, .. }
            | Self::Grid { children, .. } => children,
            _ => &[],
        }
    }

    /// Locates an actionable node (Button, ListItem or graph node) by node id
    /// and returns its action name and static payload.
    pub fn find_action(&self, node_id: &str) -> Option<(&str, Option<&Value>)> {
        if self.id() == node_id {
            return match self {
                Self::Button {
                    action, payload, ..
                }
                | Self::ListItem {
                    action, payload, ..
                } => Some((action.as_str(), payload.as_ref())),
                _ => None,
            };
        }
        if let Self::Graph { nodes, .. } = self {
            if let Some(node) = nodes.iter().find(|node| node.id == node_id) {
                return Some((node.action.as_str(), node.payload.as_ref()));
            }
        }
        for child in self.children() {
            if let Some(found) = child.find_action(node_id) {
                return Some(found);
            }
        }
        None
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UiGraphNode {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub subtitle: Option<String>,
    #[serde(default)]
    pub badge: Option<String>,
    #[serde(default)]
    pub badge_tone: UiTone,
    pub action: String,
    #[serde(default)]
    pub payload: Option<Value>,
    #[serde(default)]
    pub selected: bool,
    #[serde(default)]
    pub disabled: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UiGraphEdge {
    pub from: String,
    pub to: String,
    #[serde(default)]
    pub label: Option<String>,
}

fn default_window() -> String {
    DEFAULT_WINDOW.to_string()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UiContribution {
    pub protocol: u32,
    pub surface_id: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default = "default_window")]
    pub window: String,
    /// Optional settings category for `window: "settings"` surfaces. Legacy
    /// surfaces omit this field and default to [`DEFAULT_SETTINGS_CATEGORY`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    #[serde(default)]
    pub slot: UiSlot,
    #[serde(default)]
    pub order: i32,
    pub root: UiNode,
}

impl UiContribution {
    /// Returns the declared settings category, or `core` for legacy surfaces
    /// (and surfaces that omit the optional field).
    pub fn category_or_default(&self) -> &str {
        self.category
            .as_deref()
            .filter(|category| !category.is_empty())
            .unwrap_or(DEFAULT_SETTINGS_CATEGORY)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UiSurface {
    pub owner: String,
    pub seq: u64,
    pub contribution: UiContribution,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UiSnapshot {
    pub protocol: u32,
    pub bridge_id: String,
    pub seq: u64,
    pub surfaces: Vec<UiSurface>,
}
