//! Codex-style demo page built from the shared design-system components.
//!
//! Node ids and types the media e2e relies on stay unchanged
//! (`codex.session.1` list item, `codex.composer` text input, the PNG/SVG
//! fixtures and `codex.kv.last_media`); everything else is rebuilt with icons,
//! avatars, tabs, cards, tool cards and a composer shell.

use clevis_ui::{
    png_data_uri, svg_data_uri, UiAlign, UiButtonShape, UiElevation, UiIcon, UiImageFit, UiNode,
    UiScrollAxis, UiTab, UiTextStyle, UiTone, UiToolStatus,
};
use serde_json::json;

const LONG_MESSAGE: &str = "I reviewed the media, overlay and scroll rendering path end to end. The embedded PNG is decoded once and cached by payload hash, the SVG is rasterized at its declared 96x96 box, and both sit inside the context panel without shifting the rest of the column. The message list is a real vertical scroll container: each message is a card, so the conversation overflows the center column and scrolls independently of the composer at the bottom.";

fn text(id: &str, value: impl Into<String>, style: UiTextStyle) -> UiNode {
    UiNode::Text {
        id: id.into(),
        text: value.into(),
        style,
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

fn icon_button(id: &str, icon: UiIcon, label: &str, action: &str) -> UiNode {
    UiNode::IconButton {
        id: id.into(),
        icon,
        label: label.into(),
        action: action.into(),
        payload: None,
        tone: UiTone::Neutral,
        size: None,
        shape: UiButtonShape::Rounded,
        selected: false,
        disabled: false,
    }
}

fn guest_card(id: &str, value: &str) -> UiNode {
    UiNode::Card {
        id: id.into(),
        title: None,
        subtitle: None,
        tone: None,
        padding: Some(11),
        elevation: UiElevation::Low,
        max_width: Some(430),
        align: Some(UiAlign::End),
        selected: false,
        action: None,
        payload: None,
        children: vec![text(&format!("{id}.text"), value, UiTextStyle::Body)],
    }
}

fn agent_card(id: &str, children: Vec<UiNode>) -> UiNode {
    UiNode::Card {
        id: id.into(),
        title: None,
        subtitle: None,
        tone: Some(UiTone::Info),
        padding: Some(12),
        elevation: UiElevation::Flat,
        max_width: Some(620),
        align: None,
        selected: false,
        action: None,
        payload: None,
        children,
    }
}

pub(crate) fn left() -> UiNode {
    UiNode::Panel {
        id: "codex.left.root".into(),
        title: None,
        tone: None,
        grow: true,
        padding: Some(12),
        max_width: None,
        align: None,
        elevated: false,
        children: vec![
            row(
                "codex.left.profile",
                8,
                vec![
                    UiNode::Avatar {
                        id: "codex.avatar.workspace".into(),
                        src: Some(png_data_uri(include_bytes!("../assets/fixture.png"))),
                        initials: None,
                        size: Some(32),
                        tone: UiTone::Info,
                        status: Some(UiTone::Success),
                        action: Some("codex.workspace.open".into()),
                        payload: Some(json!({"workspace": "clevis-banana"})),
                    },
                    column(
                        "codex.left.profile.text",
                        1,
                        vec![
                            text("codex.left.title", "Banana Workspace", UiTextStyle::Strong),
                            text(
                                "codex.left.subtitle",
                                "3 sessions · local workspace",
                                UiTextStyle::Small,
                            ),
                        ],
                    ),
                    spacer("codex.left.profile.spacer"),
                    icon_button(
                        "codex.toolbar.search",
                        UiIcon::Search,
                        "Search sessions",
                        "codex.search",
                    ),
                ],
            ),
            divider("codex.left.divider"),
            UiNode::SectionHeader {
                id: "codex.left.projects.header".into(),
                title: "Projects".into(),
                icon: Some(UiIcon::Folder),
                trailing: Some("2".into()),
                action: None,
                payload: None,
            },
            UiNode::ListRow {
                id: "codex.project.clevis".into(),
                title: "clevis".into(),
                subtitle: Some("UI capability worktree".into()),
                icon: Some(UiIcon::Folder),
                trailing: None,
                trailing_tone: UiTone::Neutral,
                status: None,
                action: "codex.project.select".into(),
                payload: Some(json!({"project": "clevis"})),
                selected: false,
                disabled: false,
                depth: None,
            },
            UiNode::ListRow {
                id: "codex.project.banana".into(),
                title: "clevis-banana".into(),
                subtitle: Some("Agent plugins + assets".into()),
                icon: Some(UiIcon::Folder),
                trailing: Some("active".into()),
                trailing_tone: UiTone::Success,
                status: None,
                action: "codex.project.select".into(),
                payload: Some(json!({"project": "clevis-banana"})),
                selected: false,
                disabled: false,
                depth: None,
            },
            UiNode::SectionHeader {
                id: "codex.left.sessions.header".into(),
                title: "Sessions".into(),
                icon: Some(UiIcon::Chat),
                trailing: Some("3".into()),
                action: None,
                payload: None,
            },
            UiNode::ListItem {
                id: "codex.session.1".into(),
                title: "Design review".into(),
                subtitle: Some("banana-singleton".into()),
                badge: Some("active".into()),
                badge_tone: UiTone::Info,
                icon: None,
                action: "codex.select".into(),
                payload: Some(json!({"session": "1"})),
                selected: true,
                disabled: false,
                depth: None,
            },
            UiNode::ListItem {
                id: "codex.session.2".into(),
                title: "Release checklist".into(),
                subtitle: Some("clevis-banana".into()),
                badge: Some("idle".into()),
                badge_tone: UiTone::Neutral,
                icon: None,
                action: "codex.select".into(),
                payload: Some(json!({"session": "2"})),
                selected: false,
                disabled: false,
                depth: None,
            },
            UiNode::ListItem {
                id: "codex.session.3".into(),
                title: "UI capability audit".into(),
                subtitle: Some("clevis".into()),
                badge: Some("idle".into()),
                badge_tone: UiTone::Neutral,
                icon: None,
                action: "codex.select".into(),
                payload: Some(json!({"session": "3"})),
                selected: false,
                disabled: false,
                depth: None,
            },
            spacer("codex.left.spacer"),
            divider("codex.left.divider.bottom"),
            UiNode::ListRow {
                id: "codex.settings.entry".into(),
                title: "Settings".into(),
                subtitle: None,
                icon: Some(UiIcon::Gear),
                trailing: None,
                trailing_tone: UiTone::Neutral,
                status: None,
                action: "codex.settings".into(),
                payload: None,
                selected: false,
                disabled: false,
                depth: None,
            },
            text(
                "codex.left.footer",
                "Clevis local agent shell",
                UiTextStyle::Small,
            ),
        ],
    }
}

pub(crate) fn center() -> UiNode {
    let messages = vec![
        guest_card(
            "codex.msg.1",
            "Can you audit the new media, overlay and scroll rendering path before the release cut?",
        ),
        agent_card(
            "codex.msg.2",
            vec![
                text("codex.msg.2.text", LONG_MESSAGE, UiTextStyle::Body),
                UiNode::ToolCallCard {
                    id: "codex.tool.call".into(),
                    name: "clevis.discover".into(),
                    summary: "Listed 24 UI surfaces in the active window".into(),
                    status: UiToolStatus::Success,
                    duration_ms: Some(420),
                    detail: Some("scope: banana · audit: ok · grant: /ui/bridge".into()),
                    action: Some("codex.tool.open".into()),
                    payload: Some(json!({"tool": "clevis.discover"})),
                },
                text("codex.msg.2.worked", "Worked for 2s", UiTextStyle::Small),
            ],
        ),
        guest_card(
            "codex.msg.3",
            "Show me the embedded PNG and SVG fixtures side by side in the context panel.",
        ),
        agent_card(
            "codex.msg.4",
            vec![
                text(
                    "codex.msg.4.text",
                    "Both assets sit in the right column. The PNG is a four-quadrant color grid and the SVG is a purple-to-teal gradient, so any decoding regression is visible immediately.",
                    UiTextStyle::Body,
                ),
                UiNode::CodeBlock {
                    id: "codex.code.socket".into(),
                    code: "clevis call /ui/bridge sync --socket \"$SOCK\"\nclevis call /ui/render/r-gpui screenshot --socket \"$SOCK\"".into(),
                    language: Some("shell".into()),
                    max_lines: Some(6),
                },
            ],
        ),
        guest_card("codex.msg.5", "What happens when I click the floating banana?"),
        agent_card(
            "codex.msg.6",
            vec![text(
                "codex.msg.6.text",
                "The overlay keeps its dragged position and opens the banana-singleton chat panel beside it.",
                UiTextStyle::Body,
            )],
        ),
        guest_card(
            "codex.msg.7",
            "Also verify the message list keeps scrolling when the conversation grows.",
        ),
        agent_card(
            "codex.msg.8",
            vec![text(
                "codex.msg.8.text",
                "Scrolling stays inside the center column while the composer and both side columns remain pinned.",
                UiTextStyle::Body,
            )],
        ),
    ];
    UiNode::Panel {
        id: "codex.center.root".into(),
        title: None,
        tone: None,
        grow: true,
        padding: Some(14),
        max_width: None,
        align: None,
        elevated: false,
        children: vec![
            row(
                "codex.center.header",
                10,
                vec![
                    UiNode::Avatar {
                        id: "codex.avatar.agent".into(),
                        src: None,
                        initials: Some("BA".into()),
                        size: Some(30),
                        tone: UiTone::Info,
                        status: Some(UiTone::Success),
                        action: Some("codex.agent.open".into()),
                        payload: None,
                    },
                    column(
                        "codex.center.header.text",
                        1,
                        vec![
                            text("codex.center.title", "Banana Agent", UiTextStyle::Strong),
                            text(
                                "codex.center.subtitle",
                                "banana-singleton · workspace clevis-banana",
                                UiTextStyle::Small,
                            ),
                        ],
                    ),
                    spacer("codex.center.header.spacer"),
                    UiNode::Badge {
                        id: "codex.center.badge".into(),
                        text: "ready".into(),
                        tone: UiTone::Success,
                    },
                    icon_button(
                        "codex.center.more",
                        UiIcon::More,
                        "More actions",
                        "codex.more",
                    ),
                ],
            ),
            divider("codex.center.divider.top"),
            UiNode::Scroll {
                id: "codex.messages".into(),
                axis: UiScrollAxis::Vertical,
                grow: true,
                children: vec![column("codex.messages.col", 10, messages)],
            },
            divider("codex.center.divider.bottom"),
            UiNode::Composer {
                id: "codex.composer.shell".into(),
                model: Some("person-deepseek-v4-1-flash".into()),
                hint: Some("Enter to send · Shift+Enter for newline".into()),
                children: vec![
                    UiNode::TextInput {
                        id: "codex.composer".into(),
                        label: None,
                        placeholder: Some("Message Banana…".into()),
                        value: None,
                        action: "codex.send".into(),
                        change_action: None,
                        payload: None,
                        disabled: false,
                        autofocus: false,
                        escape_action: None,
                        image_paste_action: None,
                        live_change: false,
                    },
                    row(
                        "codex.composer.toolbar",
                        6,
                        vec![
                            icon_button(
                                "codex.composer.attach",
                                UiIcon::Paperclip,
                                "Attach file",
                                "codex.attach",
                            ),
                            icon_button(
                                "codex.composer.plus",
                                UiIcon::Plus,
                                "Add context",
                                "codex.context.add",
                            ),
                            spacer("codex.composer.toolbar.spacer"),
                            UiNode::IconButton {
                                id: "codex.send".into(),
                                icon: UiIcon::Send,
                                label: "Send".into(),
                                action: "codex.send".into(),
                                payload: None,
                                tone: UiTone::Info,
                                size: Some(34),
                                shape: UiButtonShape::Circle,
                                selected: false,
                                disabled: false,
                            },
                        ],
                    ),
                ],
            },
        ],
    }
}

pub(crate) fn right(last_media: Option<&str>) -> UiNode {
    UiNode::Panel {
        id: "codex.right.root".into(),
        title: None,
        tone: None,
        grow: true,
        padding: Some(12),
        max_width: None,
        align: None,
        elevated: false,
        children: vec![
            row(
                "codex.right.header",
                8,
                vec![
                    text("codex.right.title", "Context", UiTextStyle::Heading),
                    spacer("codex.right.header.spacer"),
                    icon_button(
                        "codex.right.more",
                        UiIcon::More,
                        "Context actions",
                        "codex.context.more",
                    ),
                ],
            ),
            UiNode::Tabs {
                id: "codex.tabs".into(),
                tabs: vec![
                    UiTab {
                        id: "codex.tabs.overview".into(),
                        label: "Session".into(),
                        icon: Some(UiIcon::Chat),
                        action: "codex.tab.overview".into(),
                        payload: None,
                        selected: true,
                        badge: None,
                        badge_tone: UiTone::Neutral,
                    },
                    UiTab {
                        id: "codex.tabs.assets".into(),
                        label: "Assets".into(),
                        icon: Some(UiIcon::File),
                        action: "codex.tab.assets".into(),
                        payload: None,
                        selected: false,
                        badge: Some("2".into()),
                        badge_tone: UiTone::Info,
                    },
                    UiTab {
                        id: "codex.tabs.activity".into(),
                        label: "Activity".into(),
                        icon: Some(UiIcon::Clock),
                        action: "codex.tab.activity".into(),
                        payload: None,
                        selected: false,
                        badge: None,
                        badge_tone: UiTone::Neutral,
                    },
                ],
            },
            UiNode::Card {
                id: "codex.card.media".into(),
                title: Some("Embedded assets".into()),
                subtitle: Some("PNG + SVG fixtures".into()),
                tone: None,
                padding: Some(12),
                elevation: UiElevation::Medium,
                max_width: None,
                align: None,
                selected: false,
                action: None,
                payload: None,
                children: vec![row(
                    "codex.media.row",
                    8,
                    vec![
                        UiNode::Image {
                            id: "codex.png".into(),
                            src: png_data_uri(include_bytes!("../assets/fixture.png")),
                            alt: Some("PNG test fixture".into()),
                            fit: UiImageFit::Contain,
                            width: Some(96),
                            height: Some(96),
                            action: Some("media.png".into()),
                            payload: Some(json!({"asset": "png"})),
                        },
                        UiNode::Svg {
                            id: "codex.svg".into(),
                            src: svg_data_uri(include_bytes!("../assets/fixture.svg")),
                            alt: Some("SVG test fixture".into()),
                            fit: UiImageFit::Contain,
                            width: Some(96),
                            height: Some(96),
                            action: Some("media.svg".into()),
                            payload: Some(json!({"asset": "svg"})),
                        },
                    ],
                )],
            },
            UiNode::Card {
                id: "codex.card.session".into(),
                title: Some("Session".into()),
                subtitle: None,
                tone: None,
                padding: Some(12),
                elevation: UiElevation::Low,
                max_width: None,
                align: None,
                selected: false,
                action: None,
                payload: None,
                children: vec![
                    UiNode::KeyValue {
                        id: "codex.kv.model".into(),
                        label: "Model".into(),
                        value: "person-deepseek-v4-1-flash".into(),
                        tone: UiTone::Info,
                    },
                    UiNode::KeyValue {
                        id: "codex.kv.workspace".into(),
                        label: "Workspace".into(),
                        value: "clevis-banana".into(),
                        tone: UiTone::Neutral,
                    },
                    UiNode::KeyValue {
                        id: "codex.kv.last_media".into(),
                        label: "Last media".into(),
                        value: last_media.unwrap_or("(none)").into(),
                        tone: UiTone::Info,
                    },
                ],
            },
            UiNode::SectionHeader {
                id: "codex.right.activity.header".into(),
                title: "Activity".into(),
                icon: Some(UiIcon::Terminal),
                trailing: Some("live".into()),
                action: None,
                payload: None,
            },
            UiNode::ToolCallCard {
                id: "codex.tool.recent".into(),
                name: "screenshot".into(),
                summary: "Captured window 1640x980".into(),
                status: UiToolStatus::Running,
                duration_ms: None,
                detail: None,
                action: None,
                payload: None,
            },
            UiNode::EmptyState {
                id: "codex.empty.pending".into(),
                icon: Some(UiIcon::Check),
                title: "No pending confirmations".into(),
                description: Some("Tools that need approval will appear here.".into()),
                action_label: Some("Review tools".into()),
                action: Some("codex.tools.review".into()),
                payload: None,
            },
            row(
                "codex.right.live",
                6,
                vec![
                    UiNode::Spinner {
                        id: "codex.right.spinner".into(),
                        size: Some(12),
                    },
                    text(
                        "codex.right.hint",
                        "Live renderer · reduced motion aware",
                        UiTextStyle::Small,
                    ),
                ],
            ),
        ],
    }
}
