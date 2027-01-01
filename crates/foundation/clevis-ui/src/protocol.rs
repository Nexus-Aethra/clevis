use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

pub const UI_PROTOCOL_VERSION: u32 = 1;

/// Opacity of an [`UiNode::Overlay`] backdrop scrim drawn behind the overlay
/// and covering the whole window. `1.0` means fully opaque; the default
/// (`None`) renders no backdrop.
pub const MAX_OVERLAY_BACKDROP_OPACITY: f32 = 1.0;

/// Optional modal backdrop for [`UiNode::Overlay`].
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UiOverlayBackdrop {
    /// Scrim opacity in `0.0..=1.0`; the scrim color follows the theme
    /// (primary text color at the given opacity, inverted against surface).
    #[serde(default = "default_overlay_backdrop_opacity")]
    pub opacity: f32,
    /// Whether clicks on the scrim outside the overlay trigger the overlay's
    /// `dismiss_action` (default: true).
    #[serde(default = "default_overlay_backdrop_dismiss")]
    pub dismiss_on_click: bool,
}

fn default_overlay_backdrop_opacity() -> f32 {
    0.35
}

fn default_overlay_backdrop_dismiss() -> bool {
    true
}
pub const DEFAULT_WINDOW: &str = "main";
/// Settings surfaces without an explicit category belong to `core`.
pub const DEFAULT_SETTINGS_CATEGORY: &str = "core";
pub const MAX_SURFACES: usize = 128;
pub const MAX_NODES: usize = 1024;
pub const MAX_NODE_DEPTH: usize = 24;
pub const MAX_CONTRIBUTION_BYTES: usize = 256 * 1024;
pub const MAX_TEXT_BYTES: usize = 64 * 1024;
pub const MAX_NODE_TEXT_BYTES: usize = 8 * 1024;
/// Maximum UTF-8 byte length of a Markdown node's restricted Markdown source.
pub const MAX_MARKDOWN_BYTES: usize = 16 * 1024;
/// Maximum UTF-8 byte length of a Markdown node's real reasoning text.
pub const MAX_MARKDOWN_REASONING_BYTES: usize = 16 * 1024;
pub const MAX_INPUT_VALUE_BYTES: usize = 8 * 1024;
pub const MAX_ACTION_PAYLOAD_BYTES: usize = 16 * 1024;
pub const MAX_RENDERER_REQUEST_BYTES: usize = 384 * 1024;
/// Maximum decoded size of a single embedded image or SVG payload.
pub const MAX_MEDIA_BYTES: usize = 96 * 1024;
/// Maximum encoded data URI length accepted for media sources.
pub const MAX_MEDIA_DATA_URI_BYTES: usize = MAX_MEDIA_BYTES * 4 / 3 + 64;
/// Maximum width or height of an embedded raster image.
pub const MAX_MEDIA_DIMENSION: u32 = 4096;
/// Maximum pixel count of an embedded raster image.
pub const MAX_MEDIA_PIXELS: u64 = 16 * 1024 * 1024;
pub const MAX_OVERLAY_SIZE: u16 = 2048;
pub const MAX_OVERLAY_COORD: i32 = 10_000;
pub const MAX_OVERLAY_Z: i32 = 1000;
pub const MIN_OVERLAY_SCALE: f32 = 0.1;
pub const MAX_OVERLAY_SCALE: f32 = 4.0;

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
    Send,
    Plus,
    Paperclip,
    Gear,
    Chat,
    ChevronRight,
    ChevronDown,
    Check,
    Close,
    Terminal,
    File,
    Search,
    More,
    Sparkle,
    Clock,
    Alert,
    Info,
}

/// Semantic surface elevation used by cards and floating panels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum UiElevation {
    #[default]
    Flat,
    Low,
    Medium,
    High,
}

/// Shape treatment for icon-only controls.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum UiButtonShape {
    #[default]
    Rounded,
    Circle,
}

/// Lifecycle status of a tool invocation rendered as a tool card.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum UiToolStatus {
    #[default]
    Pending,
    Running,
    Success,
    Error,
}

/// A single tab inside a [`UiNode::Tabs`] strip.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UiTab {
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<UiIcon>,
    pub action: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload: Option<Value>,
    #[serde(default)]
    pub selected: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub badge: Option<String>,
    #[serde(default)]
    pub badge_tone: UiTone,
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

fn default_animation_ms() -> u32 {
    240
}

fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum UiImageFit {
    #[default]
    Contain,
    Cover,
    Fill,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum UiAnchor {
    #[default]
    TopLeft,
    TopCenter,
    TopRight,
    CenterLeft,
    Center,
    CenterRight,
    BottomLeft,
    BottomCenter,
    BottomRight,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum UiEasing {
    #[default]
    EaseOut,
    Linear,
    EaseIn,
    EaseInOut,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum UiAlign {
    #[default]
    Start,
    Center,
    End,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum UiScrollAxis {
    #[default]
    Vertical,
    Horizontal,
    Both,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum UiChrome {
    #[default]
    Default,
    Plain,
    /// Plain surface that also asks the renderer to lay the home canvas out
    /// full-bleed (no outer canvas padding or slot gaps) for this application.
    Bleed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UiAnimation {
    #[serde(default = "default_animation_ms")]
    pub duration_ms: u32,
    #[serde(default)]
    pub easing: UiEasing,
}

/// Looping floating motion applied by renderers to an overlay.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UiMotion {
    #[serde(default)]
    pub dx: i16,
    #[serde(default)]
    pub dy: i16,
    #[serde(default)]
    pub scale_delta: Option<f32>,
    pub duration_ms: u32,
    #[serde(default)]
    pub easing: UiEasing,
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
        /// Optional inner padding in pixels (0..=64; default 16).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        padding: Option<u8>,
        /// Optional maximum content width in pixels (1..=2048).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_width: Option<u16>,
        /// Optional cross-axis alignment inside a column (default start).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        align: Option<UiAlign>,
        /// Optional elevated surface treatment (border + shadow).
        #[serde(default, skip_serializing_if = "is_false")]
        elevated: bool,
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
    /// Restricted Markdown document (headings H1-H3, emphasis, ordered and
    /// unordered lists, quotes, inline code, fenced code blocks, http(s)
    /// links, horizontal rules). Renderers must never interpret raw HTML: it
    /// is escaped and shown as literal text. Optional real reasoning text or
    /// duration is shown in a collapsible thinking block only when present.
    Markdown {
        id: String,
        text: String,
        #[serde(default)]
        compact: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reasoning: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reasoning_ms: Option<u32>,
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
    /// Dropdown/menu trigger with an ellipsized primary label, optional secondary
    /// detail (e.g. reasoning effort) and a renderer-drawn chevron. Clicking
    /// dispatches `action`; renderers expose it as a button interactive element.
    Select {
        id: String,
        label: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
        action: String,
        #[serde(default)]
        payload: Option<Value>,
        #[serde(default)]
        selected: bool,
        #[serde(default)]
        disabled: bool,
        /// Optional maximum trigger width in pixels (40..=1024; default 280).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_width: Option<u16>,
    },
    /// Single-line text input that dispatches a submit action on Enter and an
    /// optional change action when an edited value is committed.
    TextInput {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        placeholder: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        value: Option<String>,
        /// Submit action dispatched on Enter.
        action: String,
        /// Optional change action dispatched when an edited value is committed.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        change_action: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        payload: Option<Value>,
        #[serde(default)]
        disabled: bool,
        /// Requests initial keyboard focus when the input appears in a visible
        /// window. Backward-compatible optional extension (default false).
        #[serde(default, skip_serializing_if = "is_false")]
        autofocus: bool,
        /// Optional action dispatched on Escape after change_action commit.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        escape_action: Option<String>,
        /// Optional action dispatched when a clipboard image is pasted into
        /// this input. The renderer stores PNG bytes in `/common/storage`
        /// under the owning plugin's mount and passes `{storage_path, key,
        /// mime, width, height}` as the action value.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        image_paste_action: Option<String>,
        /// When true the renderer dispatches `change_action` on every text
        /// edit (live search/filter fields) even before blur.
        #[serde(default, skip_serializing_if = "is_false")]
        live_change: bool,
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
    /// Embedded PNG image referenced by a `data:image/png;base64,` URI.
    Image {
        id: String,
        src: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        alt: Option<String>,
        #[serde(default)]
        fit: UiImageFit,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        width: Option<u16>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        height: Option<u16>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        action: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        payload: Option<Value>,
    },
    /// Embedded SVG image referenced by a `data:image/svg+xml;base64,` URI.
    Svg {
        id: String,
        src: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        alt: Option<String>,
        #[serde(default)]
        fit: UiImageFit,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        width: Option<u16>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        height: Option<u16>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        action: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        payload: Option<Value>,
    },
    /// Positioned layer anchored inside its containing surface.
    Overlay {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        x: Option<i32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        y: Option<i32>,
        width: u16,
        height: u16,
        #[serde(default)]
        anchor: UiAnchor,
        #[serde(default)]
        z: i32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        scale: Option<f32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        opacity: Option<f32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        action: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        payload: Option<Value>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        animation: Option<UiAnimation>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        motion: Option<UiMotion>,
        /// Optional node id of another overlay to follow (positioned beside it;
        /// the followed overlay's dragged position is used). The followed
        /// overlay must be visible in the same surface/window.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        follow: Option<String>,
        /// Optional action dispatched when the user clicks outside any overlay
        /// while this overlay is visible (renderer dispatches with no value).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        dismiss_action: Option<String>,
        /// Optional full-window modal scrim drawn behind this overlay.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        backdrop: Option<UiOverlayBackdrop>,
        #[serde(default)]
        children: Vec<UiNode>,
    },
    /// Scrollable container along the selected axis.
    Scroll {
        id: String,
        #[serde(default)]
        axis: UiScrollAxis,
        #[serde(default)]
        grow: bool,
        #[serde(default)]
        children: Vec<UiNode>,
    },
    /// Decorative or clickable vector icon from the built-in icon set.
    Icon {
        id: String,
        icon: UiIcon,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        size: Option<u8>,
        #[serde(default)]
        tone: UiTone,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        action: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        payload: Option<Value>,
    },
    /// Icon-only button for toolbars, composer actions and compact controls.
    IconButton {
        id: String,
        icon: UiIcon,
        label: String,
        action: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        payload: Option<Value>,
        #[serde(default)]
        tone: UiTone,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        size: Option<u8>,
        #[serde(default)]
        shape: UiButtonShape,
        #[serde(default)]
        selected: bool,
        #[serde(default)]
        disabled: bool,
    },
    /// Round avatar with an embedded PNG or initials fallback and presence dot.
    Avatar {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        src: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        initials: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        size: Option<u8>,
        #[serde(default)]
        tone: UiTone,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        status: Option<UiTone>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        action: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        payload: Option<Value>,
    },
    /// Small uppercase section label with optional leading icon and trailing text.
    SectionHeader {
        id: String,
        title: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        icon: Option<UiIcon>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        trailing: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        action: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        payload: Option<Value>,
    },
    /// Sidebar/navigation row with leading icon, trailing metadata and states.
    ListRow {
        id: String,
        title: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        subtitle: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        icon: Option<UiIcon>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        trailing: Option<String>,
        #[serde(default)]
        trailing_tone: UiTone,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        status: Option<UiTone>,
        action: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        payload: Option<Value>,
        #[serde(default)]
        selected: bool,
        #[serde(default)]
        disabled: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        depth: Option<u8>,
    },
    /// Compact horizontal action strip.
    Toolbar {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        gap: Option<u8>,
        #[serde(default)]
        children: Vec<UiNode>,
    },
    /// Segmented tab strip; each tab dispatches its own action.
    Tabs {
        id: String,
        #[serde(default)]
        tabs: Vec<UiTab>,
    },
    /// Elevated rounded surface with an optional header and click action.
    Card {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        subtitle: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tone: Option<UiTone>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        padding: Option<u8>,
        #[serde(default)]
        elevation: UiElevation,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_width: Option<u16>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        align: Option<UiAlign>,
        #[serde(default)]
        selected: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        action: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        payload: Option<Value>,
        #[serde(default)]
        children: Vec<UiNode>,
    },
    /// Monospaced read-only code snippet with an optional language header.
    CodeBlock {
        id: String,
        code: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        language: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_lines: Option<u8>,
    },
    /// Structured tool invocation card (name, argument summary, status, timing).
    ToolCallCard {
        id: String,
        name: String,
        summary: String,
        #[serde(default)]
        status: UiToolStatus,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        duration_ms: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        action: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        payload: Option<Value>,
    },
    /// Centered placeholder for empty lists, loading failures or first runs.
    EmptyState {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        icon: Option<UiIcon>,
        title: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        action_label: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        action: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        payload: Option<Value>,
    },
    /// Indeterminate activity spinner drawn by the renderer.
    Spinner {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        size: Option<u8>,
    },
    /// Rounded elevated composer shell. Children carry the input and toolbar
    /// buttons; the shell itself renders the model pill and shortcut hint.
    Composer {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        hint: Option<String>,
        #[serde(default)]
        children: Vec<UiNode>,
    },
    /// Flat, chrome-free vertical layout pane for full-bleed columns.
    Pane {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        padding: Option<u8>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        padding_bottom: Option<u8>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        gap: Option<u8>,
        #[serde(default)]
        grow: bool,
        #[serde(default)]
        children: Vec<UiNode>,
    },
    /// Template-only node: instantiate a named component from
    /// `UiContribution::components` with optional props (JSON object).
    Component {
        id: String,
        component: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        props: Option<Value>,
    },
    /// Template-only node: expand `children` once per element of the array at
    /// `items` (a dotted scope path). Element binds to `var` (default `item`)
    /// and the loop index to `$index` in string/payload interpolation.
    Each {
        id: String,
        items: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        var: Option<String>,
        #[serde(default)]
        children: Vec<UiNode>,
    },
    /// Template-only node: render `children` when the value at `cond` is
    /// truthy, or equals `equals` when `equals` is provided.
    If {
        id: String,
        cond: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        equals: Option<Value>,
        #[serde(default)]
        children: Vec<UiNode>,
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
            | Self::Markdown { id, .. }
            | Self::Badge { id, .. }
            | Self::KeyValue { id, .. }
            | Self::Button { id, .. }
            | Self::Select { id, .. }
            | Self::TextInput { id, .. }
            | Self::ListItem { id, .. }
            | Self::Graph { id, .. }
            | Self::Divider { id }
            | Self::Spacer { id, .. }
            | Self::Image { id, .. }
            | Self::Svg { id, .. }
            | Self::Overlay { id, .. }
            | Self::Scroll { id, .. }
            | Self::Icon { id, .. }
            | Self::IconButton { id, .. }
            | Self::Avatar { id, .. }
            | Self::SectionHeader { id, .. }
            | Self::ListRow { id, .. }
            | Self::Toolbar { id, .. }
            | Self::Tabs { id, .. }
            | Self::Card { id, .. }
            | Self::CodeBlock { id, .. }
            | Self::ToolCallCard { id, .. }
            | Self::EmptyState { id, .. }
            | Self::Spinner { id, .. }
            | Self::Composer { id, .. }
            | Self::Pane { id, .. } => id,
            Self::Component { id, .. } | Self::Each { id, .. } | Self::If { id, .. } => id,
        }
    }

    pub fn children(&self) -> &[UiNode] {
        match self {
            Self::Panel { children, .. }
            | Self::Row { children, .. }
            | Self::Column { children, .. }
            | Self::Grid { children, .. }
            | Self::Overlay { children, .. }
            | Self::Scroll { children, .. }
            | Self::Toolbar { children, .. }
            | Self::Card { children, .. }
            | Self::Composer { children, .. }
            | Self::Pane { children, .. }
            | Self::Each { children, .. }
            | Self::If { children, .. } => children,
            _ => &[],
        }
    }

    pub(crate) fn children_mut(&mut self) -> Option<&mut Vec<UiNode>> {
        match self {
            Self::Panel { children, .. }
            | Self::Row { children, .. }
            | Self::Column { children, .. }
            | Self::Grid { children, .. }
            | Self::Overlay { children, .. }
            | Self::Scroll { children, .. }
            | Self::Toolbar { children, .. }
            | Self::Card { children, .. }
            | Self::Composer { children, .. }
            | Self::Pane { children, .. } => Some(children),
            _ => None,
        }
    }

    /// Locates an actionable node (Button, TextInput, ListItem or graph node)
    /// by node id and returns its action name and static payload. For a
    /// TextInput this is its submit action; use [`Self::find_text_input`] to
    /// inspect optional change actions and the current value as well.
    pub fn find_action(&self, node_id: &str) -> Option<(&str, Option<&Value>)> {
        if self.id() == node_id {
            return match self {
                Self::Button {
                    action, payload, ..
                }
                | Self::Select {
                    action, payload, ..
                }
                | Self::TextInput {
                    action, payload, ..
                }
                | Self::ListItem {
                    action, payload, ..
                }
                | Self::IconButton {
                    action, payload, ..
                }
                | Self::ListRow {
                    action, payload, ..
                } => Some((action.as_str(), payload.as_ref())),
                Self::Image {
                    action: Some(action),
                    payload,
                    ..
                }
                | Self::Svg {
                    action: Some(action),
                    payload,
                    ..
                }
                | Self::Overlay {
                    action: Some(action),
                    payload,
                    ..
                }
                | Self::Icon {
                    action: Some(action),
                    payload,
                    ..
                }
                | Self::Avatar {
                    action: Some(action),
                    payload,
                    ..
                }
                | Self::SectionHeader {
                    action: Some(action),
                    payload,
                    ..
                }
                | Self::Card {
                    action: Some(action),
                    payload,
                    ..
                }
                | Self::ToolCallCard {
                    action: Some(action),
                    payload,
                    ..
                }
                | Self::EmptyState {
                    action: Some(action),
                    payload,
                    ..
                } => Some((action.as_str(), payload.as_ref())),
                _ => None,
            };
        }
        if let Self::Tabs { tabs, .. } = self {
            if let Some(tab) = tabs.iter().find(|tab| tab.id == node_id) {
                return Some((tab.action.as_str(), tab.payload.as_ref()));
            }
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

    /// Recursively locates a TextInput node by node id and returns a read-only
    /// view of its declared actions, static payload and current value.
    pub fn find_text_input(&self, node_id: &str) -> Option<UiTextInputRef<'_>> {
        if self.id() == node_id {
            return match self {
                Self::TextInput {
                    action,
                    change_action,
                    payload,
                    value,
                    ..
                } => Some(UiTextInputRef {
                    action: action.as_str(),
                    change_action: change_action.as_deref(),
                    payload: payload.as_ref(),
                    value: value.as_deref(),
                }),
                _ => None,
            };
        }
        for child in self.children() {
            if let Some(found) = child.find_text_input(node_id) {
                return Some(found);
            }
        }
        None
    }
}

/// Read-only view of a text input node returned by
/// [`UiNode::find_text_input`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct UiTextInputRef<'a> {
    pub action: &'a str,
    pub change_action: Option<&'a str>,
    pub payload: Option<&'a Value>,
    pub value: Option<&'a str>,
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
    /// Edge accent tone: Neutral for healthy dependency edges, Danger for a
    /// blocked required dependency and Warning for a degraded optional one.
    #[serde(default)]
    pub tone: UiTone,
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
    /// Optional chrome treatment for remote surfaces; `Plain` hides the
    /// renderer's remote ownership header.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chrome: Option<UiChrome>,
    pub root: UiNode,
    /// Reusable surface-scoped component definitions used by template nodes.
    /// Expanded (and cleared) via `expand_contribution` before validation.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub components: Vec<UiComponentDef>,
}

/// A parameterized UI template component ("custom building block").
/// `props` maps declared prop names to their default values and defines the
/// set of allowed prop keys on instances.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UiComponentDef {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub props: BTreeMap<String, Value>,
    pub root: Box<UiNode>,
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
