use crate::app::ClevisUi;
use crate::graph;
use crate::interaction::element_key_for;
use crate::model::ActionOrigin;
use crate::overlay::{apply_easing, lerp_pose, OverlayPose, OverlaySpec, OverlayTween};
use clevis_ui::{
    UiAlign, UiGraphNode, UiIcon, UiImageFit, UiMediaKind, UiNode, UiScrollAxis, UiTextStyle,
    UiTone, MAX_OVERLAY_BACKDROP_OPACITY,
};
use gpui::prelude::*;
use gpui::{
    div, img, point, px, relative, rems, rgb, Animation, AnimationExt, AnyElement, Context,
    FontFallbacks, FontWeight, MouseButton, MouseDownEvent, MouseMoveEvent, ObjectFit, PathBuilder,
    PinchEvent, Rgba, ScrollDelta, ScrollEvent, SharedString, Styled,
};
use std::time::{Duration, Instant};

pub(crate) const UI_FONT: &str = "Inter";
pub(crate) const DISPLAY_FONT: &str = "Inter Display";
pub(crate) const MONO_FONT: &str = "DejaVu Sans Mono";

/// Extra fallback families so CJK and other non-Latin plugin descriptions
/// render instead of showing missing-glyph boxes. The first installed family
/// is picked by the platform text system.
pub(crate) const FONT_FALLBACKS: &[&str] = &[
    "Noto Sans CJK SC",
    "Noto Sans CJK TC",
    "Noto Sans CJK JP",
    "Noto Sans SC",
    "WenQuanYi Zen Hei",
    "Droid Sans Fallback",
    "DejaVu Sans",
    "Arial Unicode MS",
    "Microsoft YaHei UI",
    "Microsoft YaHei",
    "SimSun",
    "SimHei",
    "Microsoft JhengHei",
    "Segoe UI",
];

fn font_fallbacks() -> FontFallbacks {
    FontFallbacks::from_fonts(
        FONT_FALLBACKS
            .iter()
            .map(|family| (*family).to_string())
            .collect(),
    )
}

/// Adds the CJK-aware fallback chain while keeping the primary family.
pub(crate) trait FontStackExt: Sized {
    fn font_stack(self, family: &'static str) -> Self;
}

impl FontStackExt for gpui::Div {
    fn font_stack(mut self, family: &'static str) -> Self {
        let style = self.text_style();
        style.font_family = Some(family.into());
        style.font_fallbacks = Some(font_fallbacks());
        self
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct GraphView {
    pub zoom: f32,
    pub pan_x: f32,
    pub pan_y: f32,
}

impl Default for GraphView {
    fn default() -> Self {
        Self {
            zoom: 1.0,
            pan_x: graph::DEFAULT_PAN_X,
            pan_y: graph::DEFAULT_PAN_Y,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ThemeBase {
    #[default]
    Black,
    White,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AccentColor {
    #[default]
    Blue,
    Violet,
    Emerald,
    Amber,
    Rose,
}

impl AccentColor {
    pub const ALL: [Self; 5] = [
        Self::Blue,
        Self::Violet,
        Self::Emerald,
        Self::Amber,
        Self::Rose,
    ];

    pub fn parse(value: &str) -> Result<Self, String> {
        match value.trim().to_ascii_lowercase().as_str() {
            "blue" | "default" => Ok(Self::Blue),
            "violet" | "purple" => Ok(Self::Violet),
            "emerald" | "green" => Ok(Self::Emerald),
            "amber" | "yellow" | "orange" => Ok(Self::Amber),
            "rose" | "pink" | "red" => Ok(Self::Rose),
            other => Err(format!("unknown accent color: {other}")),
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Blue => "blue",
            Self::Violet => "violet",
            Self::Emerald => "emerald",
            Self::Amber => "amber",
            Self::Rose => "rose",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Blue => "Blue",
            Self::Violet => "Violet",
            Self::Emerald => "Emerald",
            Self::Amber => "Amber",
            Self::Rose => "Rose",
        }
    }

    pub fn colors(self, base: ThemeBase) -> (Rgba, Rgba) {
        match (self, base) {
            (Self::Blue, ThemeBase::Black) => (rgb(0x8ea2ff), rgb(0xc9d3ff)),
            (Self::Blue, ThemeBase::White) => (rgb(0x4c5bd4), rgb(0x3341a8)),
            (Self::Violet, ThemeBase::Black) => (rgb(0xb39bff), rgb(0xded2ff)),
            (Self::Violet, ThemeBase::White) => (rgb(0x6d42cf), rgb(0x4a2a98)),
            (Self::Emerald, ThemeBase::Black) => (rgb(0x5fe3ad), rgb(0xbdf7e2)),
            (Self::Emerald, ThemeBase::White) => (rgb(0x0b8a60), rgb(0x08664a)),
            (Self::Amber, ThemeBase::Black) => (rgb(0xf2c56b), rgb(0xfde7b5)),
            (Self::Amber, ThemeBase::White) => (rgb(0x9a5f00), rgb(0x734700)),
            (Self::Rose, ThemeBase::Black) => (rgb(0xff8fb3), rgb(0xffd2df)),
            (Self::Rose, ThemeBase::White) => (rgb(0xc23163), rgb(0x96244c)),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ThemeMode {
    #[default]
    Dark,
    Light,
    System,
}

impl ThemeMode {
    pub fn parse(value: &str) -> Result<Self, String> {
        match value.trim().to_ascii_lowercase().as_str() {
            "dark" | "black" => Ok(Self::Dark),
            "light" | "white" => Ok(Self::Light),
            "system" | "auto" => Ok(Self::System),
            other => Err(format!("unknown theme mode: {other}")),
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Dark => "dark",
            Self::Light => "light",
            Self::System => "system",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Dark => "Dark",
            Self::Light => "Light",
            Self::System => "System",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AppearanceSettings {
    pub mode: ThemeMode,
    pub accent: AccentColor,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AppearanceRuntime {
    pub settings: AppearanceSettings,
    pub effective: Theme,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Theme {
    pub base: ThemeBase,
    pub accent: AccentColor,
}

impl Default for Theme {
    fn default() -> Self {
        Self {
            base: ThemeBase::Black,
            accent: AccentColor::Blue,
        }
    }
}

impl Theme {
    pub fn black() -> Self {
        Self {
            base: ThemeBase::Black,
            accent: AccentColor::Blue,
        }
    }

    pub fn white() -> Self {
        Self {
            base: ThemeBase::White,
            accent: AccentColor::Blue,
        }
    }

    pub fn from_appearance(settings: AppearanceSettings, system_dark: bool) -> Self {
        let base = match settings.mode {
            ThemeMode::Dark => ThemeBase::Black,
            ThemeMode::Light => ThemeBase::White,
            ThemeMode::System => {
                if system_dark {
                    ThemeBase::Black
                } else {
                    ThemeBase::White
                }
            }
        };
        Self {
            base,
            accent: settings.accent,
        }
    }

    pub fn with_base(mut self, base: ThemeBase) -> Self {
        self.base = base;
        self
    }

    pub fn with_accent(mut self, accent: AccentColor) -> Self {
        self.accent = accent;
        self
    }

    pub fn name(self) -> &'static str {
        match self.base {
            ThemeBase::Black => "black",
            ThemeBase::White => "white",
        }
    }

    pub fn mode_name(self) -> &'static str {
        self.name()
    }

    pub fn accent_name(self) -> &'static str {
        self.accent.name()
    }

    pub fn base_bg(self) -> Rgba {
        match self.base {
            ThemeBase::Black => rgb(0x000000),
            ThemeBase::White => rgb(0xffffff),
        }
    }

    pub fn surface_bg(self) -> Rgba {
        match self.base {
            ThemeBase::Black => rgb(0x0b0b0e),
            ThemeBase::White => rgb(0xf6f6f8),
        }
    }

    pub fn surface_hover(self) -> Rgba {
        match self.base {
            ThemeBase::Black => rgb(0x17171c),
            ThemeBase::White => rgb(0xececef),
        }
    }

    pub fn field_bg(self) -> Rgba {
        match self.base {
            ThemeBase::Black => rgb(0x141418),
            ThemeBase::White => rgb(0xf0f0f3),
        }
    }

    pub fn field_hover(self) -> Rgba {
        match self.base {
            ThemeBase::Black => rgb(0x1d1d23),
            ThemeBase::White => rgb(0xe3e3e8),
        }
    }

    pub fn divider(self) -> Rgba {
        match self.base {
            ThemeBase::Black => rgb(0x1a1a20),
            ThemeBase::White => rgb(0xe9e9ee),
        }
    }

    pub fn text_primary(self) -> Rgba {
        match self.base {
            ThemeBase::Black => rgb(0xf1f1f4),
            ThemeBase::White => rgb(0x121216),
        }
    }

    /// Base color of modal backdrop scrims. Always a dark tone: using
    /// `text_primary` made the scrim near-white in the dark theme.
    pub fn scrim(self) -> Rgba {
        match self.base {
            ThemeBase::Black => rgb(0x000000),
            ThemeBase::White => rgb(0x0a0a0f),
        }
    }

    pub fn text_secondary(self) -> Rgba {
        match self.base {
            ThemeBase::Black => rgb(0xb5b6c0),
            ThemeBase::White => rgb(0x3e3f47),
        }
    }

    pub fn text_muted(self) -> Rgba {
        match self.base {
            ThemeBase::Black => rgb(0x81828d),
            ThemeBase::White => rgb(0x6a6b75),
        }
    }

    pub fn text_faint(self) -> Rgba {
        match self.base {
            ThemeBase::Black => rgb(0x565761),
            ThemeBase::White => rgb(0x9a9ba5),
        }
    }

    pub fn accent(self) -> Rgba {
        self.accent.colors(self.base).0
    }

    pub fn accent_soft(self) -> Rgba {
        self.accent.colors(self.base).1
    }

    pub fn on_accent(self) -> Rgba {
        match self.base {
            ThemeBase::Black => rgb(0x0b0b10),
            ThemeBase::White => rgb(0xffffff),
        }
    }

    pub fn tone(self, tone: UiTone) -> Rgba {
        match tone {
            UiTone::Neutral => self.text_secondary(),
            UiTone::Info => self.accent(),
            UiTone::Success => match self.base {
                ThemeBase::Black => rgb(0x5fe3ad),
                ThemeBase::White => rgb(0x0b8a60),
            },
            UiTone::Warning => match self.base {
                ThemeBase::Black => rgb(0xf2c56b),
                ThemeBase::White => rgb(0x9a5f00),
            },
            UiTone::Danger => match self.base {
                ThemeBase::Black => rgb(0xff7f8e),
                ThemeBase::White => rgb(0xcc3347),
            },
        }
    }
}

fn origin_key(origin: &ActionOrigin) -> String {
    match origin {
        ActionOrigin::Local => "local".into(),
        ActionOrigin::Remote {
            owner, surface_id, ..
        } => format!("remote/{owner}/{surface_id}"),
    }
}

fn text_block_with_style(
    theme: Theme,
    text: &str,
    style: UiTextStyle,
    color_override: Option<Rgba>,
) -> AnyElement {
    let mut el = div().flex().flex_col().min_w(px(0.));
    el = match style {
        UiTextStyle::Heading => el
            .text_size(rems(1.25))
            .font_stack(DISPLAY_FONT)
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(theme.text_primary())
            .line_height(relative(1.25)),
        UiTextStyle::Strong => el
            .text_size(rems(0.8125))
            .font_stack(UI_FONT)
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(theme.text_primary())
            .line_height(relative(1.35)),
        UiTextStyle::Body => el
            .text_size(rems(0.8125))
            .font_stack(UI_FONT)
            .text_color(theme.text_secondary())
            .line_height(relative(1.5)),
        UiTextStyle::Muted => el
            .text_size(rems(0.8125))
            .font_stack(UI_FONT)
            .text_color(theme.text_muted())
            .line_height(relative(1.5)),
        UiTextStyle::Small => el
            .text_size(rems(0.75))
            .font_stack(UI_FONT)
            .text_color(theme.text_muted())
            .line_height(relative(1.45)),
        UiTextStyle::Label => el
            .text_size(rems(0.6875))
            .font_stack(UI_FONT)
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(theme.text_muted())
            .line_height(relative(1.3)),
        UiTextStyle::Mono => el
            .text_size(rems(0.75))
            .font_stack(MONO_FONT)
            .text_color(theme.text_secondary())
            .line_height(relative(1.5)),
    };
    if let Some(color) = color_override {
        el = el.text_color(color);
    }
    for line in text.split('\n') {
        let line = if line.is_empty() { " " } else { line };
        el = el.child(SharedString::from(line.to_string()));
    }
    el.into_any_element()
}

fn badge_element(theme: Theme, text: &str, tone: UiTone, compact: bool) -> AnyElement {
    badge_element_scaled(theme, text, tone, compact, 1.0)
}

fn badge_element_scaled(
    theme: Theme,
    text: &str,
    tone: UiTone,
    compact: bool,
    scale: f32,
) -> AnyElement {
    let color = if tone == UiTone::Neutral {
        theme.text_secondary()
    } else {
        theme.tone(tone)
    };
    let background = if tone == UiTone::Neutral {
        theme.field_bg()
    } else {
        color.opacity(0.12)
    };
    let mut el = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6. * scale))
        .px(px(if compact { 7. } else { 9. } * scale))
        .py(px(3. * scale))
        .rounded_full()
        .bg(background)
        .text_size(rems(if compact { 0.625 } else { 0.6875 } * scale))
        .font_stack(UI_FONT)
        .font_weight(FontWeight::MEDIUM)
        .text_color(color);
    if tone != UiTone::Neutral {
        el = el.child(
            div()
                .w(px(5. * scale))
                .h(px(5. * scale))
                .rounded_full()
                .bg(color),
        );
    }
    el.child(SharedString::from(text.to_string()))
        .into_any_element()
}

fn gap_for(gap: Option<u8>, default_units: u8) -> gpui::Pixels {
    px(gap.unwrap_or(default_units) as f32 * 4.0)
}

fn caret_element(theme: Theme) -> AnyElement {
    div()
        .w(px(1.))
        .h(px(18.))
        .flex_none()
        .bg(theme.accent())
        .into_any_element()
}

fn text_input_segments(
    theme: Theme,
    text: &str,
    cursor: usize,
    selection: Option<std::ops::Range<usize>>,
    marked: Option<std::ops::Range<usize>>,
    focused: bool,
    color: Rgba,
    wrap: bool,
) -> Vec<AnyElement> {
    let len = crate::input::utf16_len(text);
    let cursor = cursor.min(len);
    let normalize = |range: std::ops::Range<usize>| {
        let start = range.start.min(len);
        let end = range.end.min(len).max(start);
        start..end
    };
    let marked = marked
        .map(&normalize)
        .filter(|range| range.start < range.end);
    let selection = selection
        .map(&normalize)
        .filter(|range| range.start < range.end);
    let mut cuts = vec![0usize, len, cursor];
    for range in [&marked, &selection].into_iter().flatten() {
        cuts.push(range.start);
        cuts.push(range.end);
    }
    cuts.sort_unstable();
    cuts.dedup();
    let mut segments = Vec::new();
    let mut caret_inserted = false;
    for pair in cuts.windows(2) {
        let start = pair[0];
        let end = pair[1];
        if focused && !caret_inserted && start == cursor {
            segments.push(caret_element(theme));
            caret_inserted = true;
        }
        if start == end {
            continue;
        }
        let start_byte = crate::input::utf16_to_byte(text, start);
        let end_byte = crate::input::utf16_to_byte(text, end);
        let segment = &text[start_byte..end_byte];
        let underlined = marked
            .as_ref()
            .map(|range| start >= range.start && end <= range.end)
            .unwrap_or(false);
        let selected = selection
            .as_ref()
            .map(|range| start >= range.start && end <= range.end)
            .unwrap_or(false);
        let mut el = div()
            .text_size(rems(0.8125))
            .font_stack(UI_FONT)
            .text_color(color)
            .child(SharedString::from(segment.to_string()));
        if wrap {
            // Let the segment shrink to the field width so the platform text
            // shaper wraps CJK text inside the composer instead of expanding
            // the flex row past the shell's frame.
            el = el.min_w(px(0.)).whitespace_normal();
        } else {
            el = el.whitespace_nowrap();
        }
        if underlined {
            el = el.underline();
        }
        if selected {
            el = el.bg(theme.accent().opacity(0.28));
        }
        segments.push(el.into_any_element());
    }
    if focused && !caret_inserted {
        segments.push(caret_element(theme));
    }
    segments
}

pub fn render_node(
    node: &UiNode,
    origin: &ActionOrigin,
    ui: &ClevisUi,
    theme: Theme,
    graph_view: GraphView,
    cx: &mut Context<ClevisUi>,
) -> AnyElement {
    render_node_scoped(node, origin, ui, theme, graph_view, false, cx)
}

/// Renders a node with an explicit layout scope. When in_composer is true the
/// node lives inside a UiNode::Composer shell, which owns the single outer
/// border and focus ring for its inputs.
pub(crate) fn render_node_scoped(
    node: &UiNode,
    origin: &ActionOrigin,
    ui: &ClevisUi,
    theme: Theme,
    graph_view: GraphView,
    in_composer: bool,
    cx: &mut Context<ClevisUi>,
) -> AnyElement {
    match node {
        UiNode::Panel {
            id,
            title,
            tone,
            grow,
            padding,
            max_width,
            align,
            elevated,
            children,
            ..
        } => {
            let background = match tone {
                Some(tone) => theme.tone(*tone).opacity(0.10),
                None => theme.surface_bg(),
            };
            let border = match tone {
                Some(tone) => theme.tone(*tone).opacity(0.24),
                None => theme.divider(),
            };
            let mut el = div()
                .flex()
                .flex_col()
                .gap(px(10.))
                .w_full()
                .min_w(px(0.))
                .p(px(padding.unwrap_or(16) as f32))
                .rounded_xl()
                .bg(background)
                .border_1()
                .border_color(border);
            if let Some(max_width) = max_width {
                el = el.max_w(px(*max_width as f32));
                match align.unwrap_or(UiAlign::Start) {
                    UiAlign::Start => {}
                    UiAlign::Center => el = el.self_center(),
                    UiAlign::End => el = el.self_end(),
                }
            }
            if *elevated {
                el = el.shadow_lg();
            }
            if *grow {
                el = el.flex_1().min_h(px(0.));
            }
            if id == "admin.map.panel" {
                el = el.on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, event: &MouseDownEvent, _window, cx| {
                        this.begin_graph_drag(event.position.x.as_f32(), event.position.y.as_f32());
                        if this.focused_plugin.is_some() {
                            this.reset_graph_view();
                            cx.notify();
                        }
                    }),
                );
            }
            if let Some(title) = title {
                let title_color = tone
                    .map(|tone| theme.tone(tone))
                    .unwrap_or_else(|| theme.text_muted());
                el = el.child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .text_size(rems(0.6875))
                        .font_stack(UI_FONT)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(title_color)
                        .child(SharedString::from(title.clone())),
                );
            }
            for child in children {
                el = el.child(render_node_scoped(
                    child,
                    origin,
                    ui,
                    theme,
                    graph_view,
                    in_composer,
                    cx,
                ));
            }
            el.into_any_element()
        }
        UiNode::Row { id, gap, children } if id == "admin.core.split" => {
            let mut el = div()
                .id("admin-core-split")
                .flex()
                .flex_row()
                .items_stretch()
                .gap(gap_for(*gap, 2))
                .w_full()
                .h_full()
                .min_w(px(0.))
                .min_h(px(0.));
            for (index, child) in children.iter().enumerate() {
                let rendered =
                    render_node_scoped(child, origin, ui, theme, graph_view, in_composer, cx);
                let holder = if index == 0 {
                    div()
                        .w(px(210.))
                        .flex_shrink_0()
                        .h_full()
                        .min_h(px(0.))
                        .flex()
                        .flex_col()
                } else {
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .h_full()
                        .min_h(px(0.))
                        .flex()
                        .flex_col()
                };
                el = el.child(holder.child(rendered));
            }
            el.into_any_element()
        }
        UiNode::Row { gap, children, .. } => {
            let mut el = div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap(gap_for(*gap, 2));
            for child in children {
                el = el.child(render_node_scoped(
                    child,
                    origin,
                    ui,
                    theme,
                    graph_view,
                    in_composer,
                    cx,
                ));
            }
            el.into_any_element()
        }
        UiNode::Column { id, gap, children } if id == "admin.core.stack" => {
            let mut el = div()
                .id("admin-core-stack")
                .flex()
                .flex_col()
                .gap(gap_for(*gap, 2))
                .w_full()
                .h_full()
                .flex_1()
                .min_w(px(0.))
                .min_h(px(0.));
            for (index, child) in children.iter().enumerate() {
                let rendered =
                    render_node_scoped(child, origin, ui, theme, graph_view, in_composer, cx);
                let holder = if index == 0 {
                    div().flex_none().w_full().min_h(px(0.)).flex().flex_col()
                } else {
                    div().flex_1().min_w(px(0.)).min_h(px(0.)).flex().flex_col()
                };
                el = el.child(holder.child(rendered));
            }
            el.into_any_element()
        }
        UiNode::Column { gap, children, .. } => {
            let mut el = div().flex().flex_col().gap(gap_for(*gap, 2)).min_w(px(0.));
            for child in children {
                el = el.child(render_node_scoped(
                    child,
                    origin,
                    ui,
                    theme,
                    graph_view,
                    in_composer,
                    cx,
                ));
            }
            el.into_any_element()
        }
        UiNode::Grid {
            columns, children, ..
        } => {
            let columns = (*columns as usize).clamp(1, 4);
            let mut el = div().flex().flex_col().gap(px(14.)).w_full();
            for chunk in children.chunks(columns) {
                let mut row = div().flex().flex_row().items_start().gap(px(18.)).w_full();
                for child in chunk {
                    row = row.child(div().flex_1().min_w(px(0.)).child(render_node_scoped(
                        child,
                        origin,
                        ui,
                        theme,
                        graph_view,
                        in_composer,
                        cx,
                    )));
                }
                for _ in chunk.len()..columns {
                    row = row.child(div().flex_1().min_w(px(0.)));
                }
                el = el.child(row);
            }
            el.into_any_element()
        }
        UiNode::Text { text, style, .. } => text_block_with_style(theme, text, *style, None),
        UiNode::Badge { text, tone, .. } => badge_element(theme, text, *tone, false),
        UiNode::KeyValue {
            label, value, tone, ..
        } => {
            let value_color = match tone {
                UiTone::Neutral => theme.text_primary(),
                UiTone::Info => theme.accent_soft(),
                other => theme.tone(*other),
            };
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .min_w(px(0.))
                .child(
                    div()
                        .text_size(rems(0.6875))
                        .font_stack(UI_FONT)
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.text_muted())
                        .child(SharedString::from(label.clone())),
                )
                .child(text_block_with_style(
                    theme,
                    value,
                    UiTextStyle::Body,
                    Some(value_color),
                ))
                .into_any_element()
        }
        UiNode::Button {
            id,
            label,
            action,
            payload,
            tone,
            selected,
            disabled,
            compact,
        } => {
            let is_primary = *tone == UiTone::Info;
            let tone_color_value = theme.tone(*tone);
            let (background, foreground, hover_bg) = if *disabled {
                (theme.surface_bg(), theme.text_faint(), theme.surface_bg())
            } else if *selected {
                (
                    theme.accent().opacity(0.20),
                    theme.accent_soft(),
                    theme.accent().opacity(0.28),
                )
            } else if is_primary {
                (
                    theme.accent(),
                    theme.on_accent(),
                    theme.accent().opacity(0.88),
                )
            } else if *tone == UiTone::Neutral {
                (theme.field_bg(), theme.text_primary(), theme.field_hover())
            } else {
                (
                    tone_color_value.opacity(0.12),
                    tone_color_value,
                    tone_color_value.opacity(0.2),
                )
            };
            let base = div()
                .flex()
                .flex_row()
                .items_center()
                .justify_center()
                .h(px(if *compact { 26. } else { 34. }))
                .px(px(if *compact { 9. } else { 14. }))
                .rounded_lg()
                .bg(background)
                .text_size(rems(if *compact { 0.6875 } else { 0.75 }))
                .font_stack(UI_FONT)
                .font_weight(FontWeight::MEDIUM)
                .text_color(foreground)
                .whitespace_nowrap()
                .child(SharedString::from(label.clone()));
            if *disabled {
                base.into_any_element()
            } else {
                let origin = origin.clone();
                let node_id = id.clone();
                let action = action.clone();
                let payload = payload.clone();
                let element_id =
                    format!("ui-button:{}:{}:{}", origin_key(&origin), node_id, action);
                base.id(SharedString::from(element_id))
                    .cursor_pointer()
                    .hover(move |style| style.bg(hover_bg))
                    .on_click(cx.listener(move |this, _event, _window, cx| {
                        this.on_node_action(
                            origin.clone(),
                            node_id.clone(),
                            action.clone(),
                            payload.clone(),
                            cx,
                        );
                        cx.notify();
                    }))
                    .into_any_element()
            }
        }
        UiNode::TextInput {
            id,
            label,
            placeholder,
            value,
            action,
            change_action,
            payload,
            disabled,
            autofocus: _,
            escape_action,
            image_paste_action,
            live_change,
        } => {
            let key = element_key_for(origin, id);
            let declared = value.clone();
            let current = ui.input_text(&key, declared.as_deref());
            let cursor = ui.input_cursor(&key, &current);
            let selection = ui.input_selection(&key);
            let marked = ui.input_marked(&key);
            let focused = !*disabled && ui.is_input_focused(&key);
            let mut outer = div()
                .flex()
                .flex_col()
                .gap(px(if in_composer { 0. } else { 5. }))
                .min_w(px(0.))
                .w_full();
            if let Some(label) = label {
                outer = outer.child(
                    div()
                        .text_size(rems(0.6875))
                        .font_stack(UI_FONT)
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.text_muted())
                        .child(SharedString::from(label.clone())),
                );
            }
            let background = if *disabled {
                theme.surface_bg()
            } else if focused {
                theme.field_hover()
            } else {
                theme.field_bg()
            };
            let foreground = if *disabled {
                theme.text_faint()
            } else {
                theme.text_primary()
            };
            // The input itself never draws a border or focus outline: inside a
            // Composer the outer shell owns the single frame and focus color;
            // standalone inputs are flat tonal fields without a nested box.
            let base_field = div()
                .relative()
                .flex()
                .flex_row()
                .min_w(px(0.))
                .text_size(rems(0.8125))
                .font_stack(UI_FONT)
                .text_color(foreground);
            let styled_field = if in_composer {
                base_field
                    .w_full()
                    .items_start()
                    .flex_wrap()
                    .min_h(px(24.))
                    .py(px(2.))
                    .whitespace_normal()
            } else {
                base_field
                    .items_center()
                    .min_h(px(40.))
                    .px(px(12.))
                    .rounded_lg()
                    .bg(background)
                    .overflow_hidden()
                    .whitespace_nowrap()
            };
            let mut field = styled_field.id(SharedString::from(format!(
                "ui-text-input:{}:{}",
                origin_key(origin),
                id
            )));
            if current.is_empty() {
                if focused {
                    field = field.child(caret_element(theme));
                }
                if let Some(placeholder) = placeholder {
                    let mut hint = div()
                        .text_size(rems(0.8125))
                        .font_stack(UI_FONT)
                        .text_color(theme.text_faint())
                        .child(SharedString::from(placeholder.clone()));
                    if in_composer {
                        hint = hint.whitespace_normal();
                    } else {
                        hint = hint.whitespace_nowrap();
                    }
                    field = field.child(hint);
                }
            } else {
                for segment in text_input_segments(
                    theme,
                    &current,
                    cursor,
                    selection,
                    marked,
                    focused,
                    foreground,
                    in_composer,
                ) {
                    field = field.child(segment);
                }
            }
            if focused {
                let view = cx.entity();
                let focus_handle = ui.input_focus.clone();
                field = field.child(
                    gpui::canvas(
                        |_, _, _| {},
                        move |bounds, _, window, cx| {
                            window.handle_input(
                                &focus_handle,
                                gpui::ElementInputHandler::new(bounds, view.clone()),
                                cx,
                            );
                        },
                    )
                    .absolute()
                    .left(px(0.))
                    .top(px(0.))
                    .size_full(),
                );
            }
            if !*disabled {
                let origin = origin.clone();
                let node_id = id.clone();
                let action = action.clone();
                let change_action = change_action.clone();
                let payload = payload.clone();
                let escape_action = escape_action.clone();
                let image_paste_action = image_paste_action.clone();
                let live_change = *live_change;
                let declared_for_click = declared.clone();
                let key_for_click = key.clone();
                field = field.cursor_text().on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _event: &MouseDownEvent, window, cx| {
                        this.focus_text_input(
                            crate::input::FocusedInput {
                                key: key_for_click.clone(),
                                origin: origin.clone(),
                                node_id: node_id.clone(),
                                action: action.clone(),
                                change_action: change_action.clone(),
                                payload: payload.clone(),
                                escape_action: escape_action.clone(),
                                image_paste_action: image_paste_action.clone(),
                                live_change,
                            },
                            declared_for_click.clone(),
                            window,
                            cx,
                        );
                        cx.stop_propagation();
                        cx.notify();
                    }),
                );
            }
            outer = outer.child(field);
            outer.into_any_element()
        }
        UiNode::ListItem {
            id,
            title,
            subtitle,
            badge,
            badge_tone,
            icon,
            action,
            payload,
            selected,
            disabled,
            depth,
        } => {
            let indent = depth.unwrap_or(0).min(8) as f32 * 18.0;
            let is_folder = matches!(icon, Some(UiIcon::Folder | UiIcon::FolderOpen));
            let mut row = div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.))
                .w_full()
                .min_w(px(0.))
                .pl(px(10. + indent))
                .pr(px(10.))
                .py(px(9.))
                .rounded_md();
            if *selected {
                row = row.bg(theme.accent().opacity(0.12));
            }
            if is_folder {
                let folder_color = if *selected {
                    theme.accent()
                } else {
                    theme.text_secondary()
                };
                let mut folder = div().relative().w(px(16.)).h(px(14.)).flex_none();
                folder = folder.child(
                    div()
                        .absolute()
                        .left(px(1.))
                        .top(px(1.))
                        .w(px(7.))
                        .h(px(4.))
                        .rounded(px(1.5))
                        .bg(folder_color.opacity(0.45)),
                );
                folder = folder.child(
                    div()
                        .absolute()
                        .left(px(0.))
                        .top(px(3.))
                        .w(px(16.))
                        .h(px(11.))
                        .rounded(px(2.5))
                        .bg(folder_color.opacity(0.24)),
                );
                row = row.child(folder);
            } else {
                let dot_color = if *badge_tone == UiTone::Neutral {
                    theme.text_faint()
                } else {
                    theme.tone(*badge_tone)
                };
                row = row.child(
                    div()
                        .w(px(16.))
                        .h(px(16.))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(div().w(px(6.)).h(px(6.)).rounded_full().bg(if *disabled {
                            theme.text_faint()
                        } else {
                            dot_color
                        })),
                );
            }
            let mut text_col = div().flex().flex_col().flex_1().min_w(px(0.)).gap(px(3.));
            text_col = text_col.child(
                div()
                    .text_size(rems(0.8125))
                    .font_stack(UI_FONT)
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(if *disabled {
                        theme.text_faint()
                    } else {
                        theme.text_primary()
                    })
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .text_ellipsis()
                    .child(SharedString::from(title.clone())),
            );
            if let Some(subtitle) = subtitle {
                text_col = text_col.child(
                    div()
                        .text_size(rems(0.6875))
                        .font_stack(UI_FONT)
                        .text_color(if *disabled {
                            theme.text_faint()
                        } else {
                            theme.text_muted()
                        })
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis()
                        .child(SharedString::from(subtitle.clone())),
                );
            }
            row = row.child(text_col);
            if let Some(badge) = badge {
                row = row.child(badge_element(theme, badge, *badge_tone, true));
            }
            if *disabled {
                row.into_any_element()
            } else {
                let origin = origin.clone();
                let node_id = id.clone();
                let action = action.clone();
                let payload = payload.clone();
                let element_id = format!("ui-item:{}:{}:{}", origin_key(&origin), node_id, action);
                let hover_bg = if *selected {
                    theme.accent().opacity(0.18)
                } else {
                    theme.surface_hover()
                };
                row.id(SharedString::from(element_id))
                    .cursor_pointer()
                    .hover(move |style| style.bg(hover_bg))
                    .on_click(cx.listener(move |this, _event, _window, cx| {
                        this.on_node_action(
                            origin.clone(),
                            node_id.clone(),
                            action.clone(),
                            payload.clone(),
                            cx,
                        );
                        cx.notify();
                    }))
                    .into_any_element()
            }
        }
        UiNode::Graph { nodes, edges, .. } => {
            render_graph(theme, nodes, edges, origin, graph_view, cx)
        }
        UiNode::Divider { .. } => div()
            .h(px(1.))
            .w_full()
            .bg(theme.divider())
            .into_any_element(),
        UiNode::Spacer { size, grow, .. } => {
            if *grow {
                div().flex_1().min_w(px(0.)).into_any_element()
            } else {
                let height = size.unwrap_or(2) as f32 * 4.0;
                div().h(px(height)).w_full().into_any_element()
            }
        }
        UiNode::Image {
            id,
            src,
            alt,
            fit,
            width,
            height,
            action,
            payload,
        } => render_media_node(
            theme,
            UiMediaKind::Png,
            id,
            src,
            alt.as_deref(),
            *fit,
            *width,
            *height,
            action.as_deref(),
            payload.as_ref(),
            origin,
            ui,
            cx,
        ),
        UiNode::Svg {
            id,
            src,
            alt,
            fit,
            width,
            height,
            action,
            payload,
        } => render_media_node(
            theme,
            UiMediaKind::Svg,
            id,
            src,
            alt.as_deref(),
            *fit,
            *width,
            *height,
            action.as_deref(),
            payload.as_ref(),
            origin,
            ui,
            cx,
        ),
        UiNode::Overlay { .. } => div().hidden().into_any_element(),
        UiNode::Scroll {
            id,
            axis,
            grow,
            children,
        } => {
            let mut el = div()
                .id(SharedString::from(format!(
                    "ui-scroll:{}:{}",
                    origin_key(origin),
                    id
                )))
                .flex()
                .min_w(px(0.))
                .min_h(px(0.))
                .w_full();
            el = match axis {
                UiScrollAxis::Vertical => el.flex_col().overflow_y_scroll(),
                UiScrollAxis::Horizontal => el.flex_row().overflow_x_scroll(),
                UiScrollAxis::Both => el.flex_col().overflow_scroll(),
            };
            if *grow {
                el = el.flex_1().min_h(px(0.));
            }
            for child in children {
                let mut item = div().flex_none();
                if *axis == UiScrollAxis::Vertical {
                    item = item.w_full().min_w(px(0.));
                }
                el = el.child(item.child(render_node_scoped(
                    child,
                    origin,
                    ui,
                    theme,
                    graph_view,
                    in_composer,
                    cx,
                )));
            }
            el.into_any_element()
        }
        _ => crate::components::render(node, origin, ui, theme, graph_view, in_composer, cx)
            .unwrap_or_else(|| div().hidden().into_any_element()),
    }
}

fn media_fallback(theme: Theme, text: &str, width: Option<u16>, height: Option<u16>) -> gpui::Div {
    let mut el = div()
        .flex()
        .items_center()
        .justify_center()
        .rounded_md()
        .bg(theme.field_bg())
        .px(px(8.))
        .py(px(4.))
        .text_size(rems(0.6875))
        .font_stack(UI_FONT)
        .text_color(theme.text_muted())
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
        .child(SharedString::from(text.to_string()));
    el = match width {
        Some(width) => el.w(px(width as f32)),
        None => el.w(px(96.)),
    };
    el = match height {
        Some(height) => el.h(px(height as f32)),
        None => el.h(px(48.)),
    };
    el
}

#[allow(clippy::too_many_arguments)]
fn render_media_node(
    theme: Theme,
    kind: UiMediaKind,
    id: &str,
    src: &str,
    alt: Option<&str>,
    fit: UiImageFit,
    width: Option<u16>,
    height: Option<u16>,
    action: Option<&str>,
    payload: Option<&serde_json::Value>,
    origin: &ActionOrigin,
    ui: &ClevisUi,
    cx: &mut Context<ClevisUi>,
) -> AnyElement {
    let fallback_text = alt.unwrap_or("image unavailable").to_string();
    let fallback_for_none = |cx: &mut Context<ClevisUi>| -> AnyElement {
        let fallback = media_fallback(theme, &fallback_text, width, height);
        match action {
            Some(action) => {
                let element_id = format!("ui-media:{}:{}:{}", origin_key(origin), id, action);
                let origin = origin.clone();
                let node_id = id.to_string();
                let action = action.to_string();
                let payload = payload.cloned();
                fallback
                    .id(SharedString::from(element_id))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _event, _window, cx| {
                        this.on_node_action(
                            origin.clone(),
                            node_id.clone(),
                            action.clone(),
                            payload.clone(),
                            cx,
                        );
                        cx.notify();
                    }))
                    .into_any_element()
            }
            None => fallback.into_any_element(),
        }
    };
    let Some(image) = ui.media_image(kind, src) else {
        return fallback_for_none(cx);
    };
    let fallback_text = alt.unwrap_or("image unavailable").to_string();
    let mut el = img(image)
        .object_fit(match fit {
            UiImageFit::Contain => ObjectFit::Contain,
            UiImageFit::Cover => ObjectFit::Cover,
            UiImageFit::Fill => ObjectFit::Fill,
        })
        .with_fallback(move || {
            media_fallback(theme, &fallback_text, width, height).into_any_element()
        });
    if let Some(width) = width {
        el = el.w(px(width as f32));
    }
    if let Some(height) = height {
        el = el.h(px(height as f32));
    }
    if let Some(alt) = alt {
        el = el.aria_label(SharedString::from(alt.to_string()));
    }
    match action {
        Some(action) => {
            let element_id = format!("ui-media:{}:{}:{}", origin_key(origin), id, action);
            let origin = origin.clone();
            let node_id = id.to_string();
            let action = action.to_string();
            let payload = payload.cloned();
            el.id(SharedString::from(element_id))
                .cursor_pointer()
                .on_click(cx.listener(move |this, _event, _window, cx| {
                    this.on_node_action(
                        origin.clone(),
                        node_id.clone(),
                        action.clone(),
                        payload.clone(),
                        cx,
                    );
                    cx.notify();
                }))
                .into_any_element()
        }
        None => el.into_any_element(),
    }
}

fn apply_overlay_pose<E: Styled>(el: E, pose: OverlayPose) -> E {
    el.left(px(pose.x))
        .top(px(pose.y))
        .w(px(pose.width))
        .h(px(pose.height))
        .opacity(pose.opacity)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn render_overlay(
    spec: &OverlaySpec,
    tween: &OverlayTween,
    ui: &ClevisUi,
    theme: Theme,
    graph_view: GraphView,
    cx: &mut Context<ClevisUi>,
    exiting: bool,
) -> AnyElement {
    let mut inner = div()
        .size_full()
        .flex()
        .flex_col()
        .min_w(px(0.))
        .min_h(px(0.));
    for child in &spec.children {
        inner = inner.child(render_node(child, &spec.origin, ui, theme, graph_view, cx));
    }
    let draggable = spec.follow.is_none() && !exiting;
    let key_for_down = spec.key.clone();
    let pose_for_down = tween.pose_at(Instant::now());
    let modal_for_drag = spec.backdrop.is_some();
    let origin_for_down = spec.origin.clone();
    let node_for_down = spec.node_id.clone();
    let action_for_down = spec.action.clone();
    let payload_for_down = spec.payload.clone();
    let mut inner = inner.on_mouse_down(
        MouseButton::Left,
        cx.listener(move |this, event: &MouseDownEvent, _window, cx| {
            if draggable {
                this.begin_overlay_drag(
                    key_for_down.clone(),
                    pose_for_down.x,
                    pose_for_down.y,
                    pose_for_down.width,
                    pose_for_down.height,
                    (event.position.x.as_f32(), event.position.y.as_f32()),
                    origin_for_down.clone(),
                    node_for_down.clone(),
                    action_for_down.clone(),
                    payload_for_down.clone(),
                    modal_for_drag,
                );
            }
            cx.stop_propagation();
        }),
    );
    if exiting {
        // Ghosts are inert: a topmost occluding catcher swallows every
        // pointer event over the fading box so neither its child controls
        // nor the content underneath can be interacted with.
        inner = inner.child(
            div()
                .absolute()
                .left(px(0.))
                .top(px(0.))
                .size_full()
                .occlude()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|_this, _event, _window, cx| {
                        cx.stop_propagation();
                    }),
                ),
        );
    }
    if draggable {
        // The overlay element itself owns the mouse-up: a full-window root
        // listener can be excluded from hover hit-testing by scroll regions
        // underneath, while the overlay hitbox is always topmost under the
        // pointer during a drag/click.
        inner = inner.on_mouse_up(
            MouseButton::Left,
            cx.listener(|this, _event, _window, cx| {
                this.end_overlay_drag(true, cx);
                cx.stop_propagation();
            }),
        );
    }
    if draggable {
        inner = inner.cursor_pointer();
    }
    let inner = if !draggable && !exiting {
        if let Some(action) = &spec.action {
            let element_id = format!(
                "ui-overlay:{}:{}:{}",
                origin_key(&spec.origin),
                spec.node_id,
                action
            );
            let origin = spec.origin.clone();
            let node_id = spec.node_id.clone();
            let action = action.clone();
            let payload = spec.payload.clone();
            inner
                .id(SharedString::from(element_id))
                .on_click(cx.listener(move |this, _event, _window, cx| {
                    this.on_node_action(
                        origin.clone(),
                        node_id.clone(),
                        action.clone(),
                        payload.clone(),
                        cx,
                    );
                    cx.notify();
                }))
                .into_any_element()
        } else {
            inner.into_any_element()
        }
    } else {
        inner.into_any_element()
    };
    let base = div().absolute().child(inner);
    let now = Instant::now();
    let overlay_element: AnyElement = match &spec.motion {
        None => {
            if tween.is_animating(now) && tween.duration_ms > 0 {
                let from = tween.from;
                let to = tween.to;
                let easing = tween.easing;
                let animation_id = SharedString::from(format!(
                    "ui-overlay-tween:{}:{}",
                    spec.key, tween.generation
                ));
                base.with_animation(
                    animation_id,
                    Animation::new(Duration::from_millis(tween.duration_ms as u64)),
                    move |el, delta| {
                        let pose = lerp_pose(from, to, apply_easing(easing, delta));
                        apply_overlay_pose(el, pose)
                    },
                )
                .into_any_element()
            } else {
                apply_overlay_pose(base, tween.pose_at(now)).into_any_element()
            }
        }
        Some(motion) => {
            let from = tween.from;
            let to = tween.to;
            let easing = tween.easing;
            let tween_duration_ms = tween.duration_ms;
            let started_at = tween.started_at;
            let motion_dx = motion.dx as f32;
            let motion_dy = motion.dy as f32;
            let motion_scale_delta = motion.scale_delta;
            let motion_easing = motion.easing;
            let motion_duration_ms = motion.duration_ms.max(1);
            let animation_id = SharedString::from(format!(
                "ui-overlay-motion:{}:{}:{}:{}:{}:{:?}",
                spec.key,
                tween.generation,
                motion.dx,
                motion.dy,
                motion.duration_ms,
                motion.scale_delta
            ));
            let animation =
                Animation::new(Duration::from_millis(motion_duration_ms as u64)).repeat_synced();
            base.with_animation(animation_id, animation, move |el, delta| {
                let mut pose = if tween_duration_ms == 0 || from == to {
                    to
                } else {
                    let elapsed_ms = std::time::Instant::now()
                        .saturating_duration_since(started_at)
                        .as_secs_f32()
                        * 1000.0;
                    if elapsed_ms >= tween_duration_ms as f32 {
                        to
                    } else {
                        let t = (elapsed_ms / tween_duration_ms as f32).clamp(0.0, 1.0);
                        lerp_pose(from, to, apply_easing(easing, t))
                    }
                };
                let wave = (apply_easing(motion_easing, delta) * std::f32::consts::PI).sin();
                pose.x += motion_dx * wave;
                pose.y += motion_dy * wave;
                if let Some(scale_delta) = motion_scale_delta {
                    let factor = 1.0 + scale_delta * wave;
                    let new_width = pose.width * factor;
                    let new_height = pose.height * factor;
                    pose.x -= (new_width - pose.width) / 2.0;
                    pose.y -= (new_height - pose.height) / 2.0;
                    pose.width = new_width;
                    pose.height = new_height;
                }
                apply_overlay_pose(el, pose)
            })
            .into_any_element()
        }
    };
    let Some(backdrop) = &spec.backdrop else {
        return overlay_element;
    };
    // Modal overlays with a backdrop draw a full-window scrim underneath the
    // overlay box. Clicking the scrim outside the overlay triggers the
    // overlay's dismiss action when `dismiss_on_click` is enabled; clicks on
    // the overlay box itself stop propagation in its own handler.
    let dismiss_on_click = backdrop.dismiss_on_click && !exiting;
    let scrim_alpha = backdrop.opacity.clamp(0.0, MAX_OVERLAY_BACKDROP_OPACITY);
    let dismiss_for_click = spec.dismiss_action.clone();
    let dismiss_for_cursor = spec.dismiss_action.clone();
    let origin = spec.origin.clone();
    let node_id = spec.node_id.clone();
    let scrim_color = theme.scrim();
    let mut scrim = div()
        .absolute()
        .left(px(0.))
        .top(px(0.))
        .w_full()
        .h_full()
        // Fully modal: block hover, cursor, wheel, mouse-move and the
        // Windows native titlebar controls underneath the scrim, not just
        // click dispatch.
        .occlude()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _event, _window, cx| {
                if dismiss_on_click {
                    if let Some(action) = &dismiss_for_click {
                        this.on_node_action(
                            origin.clone(),
                            node_id.clone(),
                            action.clone(),
                            None,
                            cx,
                        );
                    }
                }
                cx.stop_propagation();
            }),
        );
    if dismiss_on_click && dismiss_for_cursor.is_some() {
        scrim = scrim.cursor_pointer();
    }
    // Scrim alpha follows the tween's pose opacity so enter/exit transitions
    // fade the scrim together with the dialog instead of popping at full
    // strength for a frame.
    let scrim_element: AnyElement =
        if spec.motion.is_none() && tween.is_animating(now) && tween.duration_ms > 0 {
            let from = tween.from;
            let to = tween.to;
            let easing = tween.easing;
            let animation_id = SharedString::from(format!(
                "ui-overlay-scrim:{}:{}",
                spec.key, tween.generation
            ));
            scrim
                .with_animation(
                    animation_id,
                    Animation::new(Duration::from_millis(tween.duration_ms as u64)),
                    move |el, delta| {
                        let pose = lerp_pose(from, to, apply_easing(easing, delta));
                        let alpha =
                            (scrim_alpha * pose.opacity).clamp(0.0, MAX_OVERLAY_BACKDROP_OPACITY);
                        el.bg(scrim_color.opacity(alpha))
                    },
                )
                .into_any_element()
        } else {
            let alpha =
                (scrim_alpha * tween.pose_at(now).opacity).clamp(0.0, MAX_OVERLAY_BACKDROP_OPACITY);
            scrim.bg(scrim_color.opacity(alpha)).into_any_element()
        };
    div()
        .absolute()
        .left(px(0.))
        .top(px(0.))
        .size_full()
        .child(scrim_element)
        .child(overlay_element)
        .into_any_element()
}
fn render_graph(
    theme: Theme,
    nodes: &[UiGraphNode],
    edges: &[clevis_ui::UiGraphEdge],
    origin: &ActionOrigin,
    graph_view: GraphView,
    cx: &mut Context<ClevisUi>,
) -> AnyElement {
    let layout = graph::layout_graph(nodes, edges);
    let zoom = graph_view.zoom.clamp(graph::MIN_ZOOM, graph::MAX_ZOOM);
    let pan_x = graph_view.pan_x;
    let pan_y = graph_view.pan_y;
    let focused_id = nodes
        .iter()
        .find(|node| node.selected)
        .map(|node| node.id.as_str());
    let has_focus = focused_id.is_some();
    let mut viewport = div()
        .id("clevis-graph-viewport")
        .relative()
        .w(px(graph::VIEWPORT_WIDTH))
        .h(px(graph::VIEWPORT_HEIGHT))
        .flex_none()
        .rounded(px(12.))
        .bg(theme.base_bg())
        .overflow_hidden()
        .on_scroll(cx.listener(|this, event: &ScrollEvent, _window, cx| {
            let delta = match event.delta {
                ScrollDelta::Lines(point) => point.y,
                ScrollDelta::Pixels(point) => point.y.as_f32() / 24.0,
            };
            this.zoom_graph_wheel(delta);
            cx.stop_propagation();
            cx.notify();
        }))
        .on_pinch(cx.listener(|this, event: &PinchEvent, _window, cx| {
            this.zoom_graph_pinch(event.delta);
            cx.stop_propagation();
            cx.notify();
        }))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, event: &MouseDownEvent, _window, cx| {
                this.begin_graph_drag(event.position.x.as_f32(), event.position.y.as_f32());
                if this.focused_plugin.is_some() {
                    this.reset_graph_view();
                    cx.notify();
                }
            }),
        )
        .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _window, cx| {
            if event.pressed_button == Some(MouseButton::Left) {
                this.move_graph_drag(event.position.x.as_f32(), event.position.y.as_f32());
                cx.notify();
            } else {
                this.end_graph_drag();
            }
        }))
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(|this, _event, _window, cx| {
                this.end_graph_drag();
                cx.notify();
            }),
        )
        .on_mouse_up_out(
            MouseButton::Left,
            cx.listener(|this, _event, _window, cx| {
                this.end_graph_drag();
                cx.notify();
            }),
        );
    let mut canvas = div()
        .absolute()
        .left(px(pan_x))
        .top(px(pan_y))
        .w(px(layout.width * zoom))
        .h(px(layout.height * zoom));
    let mut arrows: Vec<(graph::ArrowDirection, f32, f32, Rgba)> = Vec::new();
    for route in &layout.edges {
        let active = match focused_id {
            Some(focused) => {
                nodes.get(route.from).map(|node| node.id.as_str()) == Some(focused)
                    || nodes.get(route.to).map(|node| node.id.as_str()) == Some(focused)
            }
            None => true,
        };
        let tone_color = match route.tone {
            UiTone::Danger => Some(theme.danger()),
            UiTone::Warning => Some(theme.warning()),
            _ => None,
        };
        let line_color = match tone_color {
            Some(color) => {
                if has_focus && !active {
                    color.opacity(0.2)
                } else {
                    color
                }
            }
            None => {
                if has_focus {
                    if active {
                        theme.accent()
                    } else {
                        theme.accent().opacity(0.14)
                    }
                } else {
                    theme.accent().opacity(0.55)
                }
            }
        };
        let emphasis = if has_focus && active {
            1.8
        } else if tone_color.is_some() {
            1.6
        } else {
            1.0
        };
        for segment in &route.segments {
            if segment.w <= 0.0 || segment.h <= 0.0 {
                continue;
            }
            let horizontal = segment.w >= segment.h;
            let (left, top, width, height) = if horizontal {
                let height = segment.h * zoom * emphasis;
                (
                    segment.x * zoom,
                    (segment.y + segment.h / 2.0) * zoom - height / 2.0,
                    segment.w * zoom,
                    height,
                )
            } else {
                let width = segment.w * zoom * emphasis;
                (
                    (segment.x + segment.w / 2.0) * zoom - width / 2.0,
                    segment.y * zoom,
                    width,
                    segment.h * zoom,
                )
            };
            canvas = canvas.child(
                div()
                    .absolute()
                    .left(px(left))
                    .top(px(top))
                    .w(px(width))
                    .h(px(height))
                    .bg(line_color),
            );
        }
        if let Some(label) = &route.label {
            let label_background = if let Some(color) = tone_color {
                color.opacity(0.16)
            } else if has_focus && active {
                theme.accent().opacity(0.18)
            } else {
                theme.base_bg()
            };
            let label_color = if let Some(color) = tone_color {
                if has_focus && !active {
                    color.opacity(0.4)
                } else {
                    color
                }
            } else if has_focus {
                if active {
                    theme.accent_soft()
                } else {
                    theme.text_faint()
                }
            } else {
                theme.text_muted()
            };
            canvas = canvas.child(
                div()
                    .absolute()
                    .left(px(label.x * zoom))
                    .top(px(label.y * zoom))
                    .w(px(label.width * zoom))
                    .flex()
                    .flex_row()
                    .justify_center()
                    .child(
                        div()
                            .px(px(4.0 * zoom))
                            .py(px(1.0 * zoom))
                            .rounded(px(3.0 * zoom))
                            .bg(label_background)
                            .text_size(rems(0.5625 * zoom))
                            .font_stack(MONO_FONT)
                            .text_color(label_color)
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(SharedString::from(label.text.clone())),
                    ),
            );
        }
        let arrow_color = match tone_color {
            Some(color) => {
                if has_focus && !active {
                    color.opacity(0.25)
                } else {
                    color
                }
            }
            None => {
                if has_focus {
                    if active {
                        theme.accent()
                    } else {
                        theme.accent().opacity(0.18)
                    }
                } else {
                    theme.accent()
                }
            }
        };
        arrows.push((
            route.arrow.direction,
            route.arrow.x,
            route.arrow.y,
            arrow_color,
        ));
    }
    let arrow_width = layout.width * zoom;
    let arrow_height = layout.height * zoom;
    let arrow_layer = gpui::canvas(
        |_bounds, _window, _cx| {},
        move |bounds, _prepaint, window, _cx| {
            let origin_x = bounds.origin.x.as_f32();
            let origin_y = bounds.origin.y.as_f32();
            let length = 7.0 * zoom;
            let half_width = 3.6 * zoom;
            for &(direction, x, y, color) in &arrows {
                let tip_x = origin_x + x * zoom;
                let tip_y = origin_y + y * zoom;
                let mut builder = PathBuilder::fill();
                match direction {
                    graph::ArrowDirection::Down => {
                        builder.move_to(point(px(tip_x), px(tip_y)));
                        builder.line_to(point(px(tip_x - half_width), px(tip_y - length)));
                        builder.line_to(point(px(tip_x + half_width), px(tip_y - length)));
                    }
                    graph::ArrowDirection::Up => {
                        builder.move_to(point(px(tip_x), px(tip_y)));
                        builder.line_to(point(px(tip_x - half_width), px(tip_y + length)));
                        builder.line_to(point(px(tip_x + half_width), px(tip_y + length)));
                    }
                    graph::ArrowDirection::Right => {
                        builder.move_to(point(px(tip_x), px(tip_y)));
                        builder.line_to(point(px(tip_x - length), px(tip_y - half_width)));
                        builder.line_to(point(px(tip_x - length), px(tip_y + half_width)));
                    }
                    graph::ArrowDirection::Left => {
                        builder.move_to(point(px(tip_x), px(tip_y)));
                        builder.line_to(point(px(tip_x + length), px(tip_y - half_width)));
                        builder.line_to(point(px(tip_x + length), px(tip_y + half_width)));
                    }
                }
                builder.close();
                if let Ok(path) = builder.build() {
                    window.paint_path(path, color);
                }
            }
        },
    );
    canvas = canvas.child(
        div()
            .absolute()
            .left(px(0.))
            .top(px(0.))
            .w(px(arrow_width))
            .h(px(arrow_height))
            .child(arrow_layer.size_full()),
    );
    for (index, node) in nodes.iter().enumerate() {
        if let Some(position) = layout.nodes.get(index) {
            let dimmed = has_focus && !node.selected;
            canvas = canvas.child(render_graph_node(
                node, position, theme, origin, zoom, dimmed, cx,
            ));
        }
    }
    viewport = viewport.child(canvas);
    div()
        .flex()
        .flex_row()
        .justify_center()
        .w_full()
        .min_w(px(0.))
        .child(viewport)
        .into_any_element()
}

fn render_graph_node(
    node: &UiGraphNode,
    position: &graph::GraphNodePos,
    theme: Theme,
    origin: &ActionOrigin,
    zoom: f32,
    dimmed: bool,
    cx: &mut Context<ClevisUi>,
) -> AnyElement {
    let selected = node.selected;
    let tone_color = match node.badge_tone {
        UiTone::Danger => Some(theme.danger()),
        UiTone::Warning => Some(theme.warning()),
        _ => None,
    };
    let background = if node.disabled {
        theme.surface_bg()
    } else if selected {
        theme.accent().opacity(0.24)
    } else if let Some(color) = tone_color {
        color.opacity(0.13)
    } else {
        theme.field_bg()
    };
    let hover_background = if selected {
        theme.accent().opacity(0.3)
    } else {
        theme.field_hover()
    };
    let title_color = if node.disabled {
        theme.text_faint()
    } else if selected {
        theme.accent_soft()
    } else if let Some(color) = tone_color {
        color
    } else {
        theme.text_primary()
    };
    let mut header = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.0 * zoom))
        .w_full()
        .min_w(px(0.));
    header = header.child(
        div()
            .flex_1()
            .min_w(px(0.))
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .text_size(rems(0.75 * zoom))
            .font_stack(UI_FONT)
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(title_color)
            .child(SharedString::from(node.label.clone())),
    );
    if let Some(badge) = &node.badge {
        header = header.child(badge_element_scaled(
            theme,
            badge,
            node.badge_tone,
            true,
            zoom,
        ));
    }
    let mut card = div()
        .absolute()
        .left(px(position.x * zoom))
        .top(px(position.y * zoom))
        .w(px(graph::NODE_WIDTH * zoom))
        .h(px(graph::NODE_HEIGHT * zoom))
        .px(px(10.0 * zoom))
        .py(px(8.0 * zoom))
        .rounded(px(8.0 * zoom))
        .bg(background)
        .flex()
        .flex_col()
        .justify_center()
        .gap(px(5.0 * zoom))
        .overflow_hidden()
        .child(header);
    if let Some(color) = tone_color {
        card = card.border_1().border_color(color.opacity(0.75));
    }
    if let Some(subtitle) = &node.subtitle {
        card = card.child(
            div()
                .w_full()
                .min_w(px(0.))
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_size(rems(0.625 * zoom))
                .font_stack(MONO_FONT)
                .text_color(if node.disabled {
                    theme.text_faint()
                } else {
                    theme.text_muted()
                })
                .child(SharedString::from(subtitle.clone())),
        );
    }
    if dimmed {
        card = card.opacity(0.32);
    }
    if node.disabled {
        return card.into_any_element();
    }
    let origin = origin.clone();
    let node_id = node.id.clone();
    let action = node.action.clone();
    let payload = node.payload.clone();
    let element_id = format!(
        "ui-graph-node:{}:{}:{}",
        origin_key(&origin),
        node_id,
        action
    );
    card.id(SharedString::from(element_id))
        .cursor_pointer()
        .hover(move |style| style.bg(hover_background))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, event: &MouseDownEvent, _window, cx| {
                this.begin_graph_drag(event.position.x.as_f32(), event.position.y.as_f32());
                cx.stop_propagation();
            }),
        )
        .on_click(cx.listener(move |this, _event, _window, cx| {
            if this.graph_click_suppressed {
                this.graph_click_suppressed = false;
                cx.stop_propagation();
                return;
            }
            this.on_node_action(
                origin.clone(),
                node_id.clone(),
                action.clone(),
                payload.clone(),
                cx,
            );
            cx.stop_propagation();
            cx.notify();
        }))
        .into_any_element()
}

#[cfg(test)]
mod scrim_tests {
    use super::*;

    #[test]
    fn modal_scrim_color_is_dark_in_both_themes() {
        for theme in [Theme::black(), Theme::white()] {
            let scrim = theme.scrim();
            assert_ne!(scrim, theme.text_primary());
            assert!(
                scrim.r < 0.1 && scrim.g < 0.1 && scrim.b < 0.1,
                "modal scrim must be a dark tone in both themes: {scrim:?}"
            );
        }
    }
}
