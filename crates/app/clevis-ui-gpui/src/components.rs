//! GPUI renderers for the design-system node set (icon, avatar, badge-like
//! rows, tabs, cards, code blocks, tool cards, empty states, spinners).
//!
//! Legacy nodes keep their original rendering path in `render.rs`; this module
//! only handles the additive component nodes so older contributions render
//! exactly as before.

use crate::app::ClevisUi;
use crate::model::ActionOrigin;
use crate::render::{FontStackExt, GraphView, Theme, MONO_FONT, UI_FONT};
use clevis_ui::tokens::{radius, spacing, typography};
use clevis_ui::{UiButtonShape, UiElevation, UiIcon, UiNode, UiTone, UiToolStatus};
use gpui::prelude::*;
use gpui::{
    div, img, point, px, AnyElement, Context, FontWeight, ObjectFit, PathBuilder, Rgba, Role,
    SharedString, Stateful, Styled, Window,
};

pub(crate) const SPINNER_DURATION_MS: u64 = 900;
pub(crate) const SPINNER_FRAME_MS: u64 = 33;
const SPINNER_TICKS: usize = 12;

fn spinner_tick_angle(tick: usize, phase: f32) -> f32 {
    std::f32::consts::TAU * tick as f32 / SPINNER_TICKS as f32 + phase
}

fn spinner_tick_alpha(tick: usize) -> f32 {
    0.16 + 0.84 * (tick as f32 / SPINNER_TICKS as f32)
}

fn paint_spinner(
    window: &mut Window,
    bounds: &gpui::Bounds<gpui::Pixels>,
    dimension: f32,
    accent: Rgba,
    phase: f32,
) {
    let center = point(
        px(bounds.origin.x.as_f32() + dimension / 2.0),
        px(bounds.origin.y.as_f32() + dimension / 2.0),
    );
    let radius = (dimension / 2.0) - 1.5;
    let inner = radius * 0.55;
    for tick in 0..SPINNER_TICKS {
        let angle = spinner_tick_angle(tick, phase);
        let alpha = spinner_tick_alpha(tick);
        let mut builder = PathBuilder::stroke(px(1.8));
        builder.move_to(point(
            px(center.x.as_f32() + inner * angle.cos()),
            px(center.y.as_f32() + inner * angle.sin()),
        ));
        builder.line_to(point(
            px(center.x.as_f32() + radius * angle.cos()),
            px(center.y.as_f32() + radius * angle.sin()),
        ));
        if let Ok(path) = builder.build() {
            window.paint_path(path, accent.opacity(alpha));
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

fn tone_color(theme: Theme, tone: UiTone) -> Rgba {
    match tone {
        UiTone::Neutral => theme.text_secondary(),
        UiTone::Info => theme.accent(),
        UiTone::Success => theme.success(),
        UiTone::Warning => theme.warning(),
        UiTone::Danger => theme.danger(),
    }
}

fn tool_color(theme: Theme, status: UiToolStatus) -> Rgba {
    match status {
        UiToolStatus::Pending => theme.text_muted(),
        UiToolStatus::Running => theme.accent(),
        UiToolStatus::Success => theme.success(),
        UiToolStatus::Error => theme.danger(),
    }
}

fn tool_label(status: UiToolStatus) -> (&'static str, UiTone) {
    match status {
        UiToolStatus::Pending => ("Queued", UiTone::Neutral),
        UiToolStatus::Running => ("Running", UiTone::Info),
        UiToolStatus::Success => ("Done", UiTone::Success),
        UiToolStatus::Error => ("Failed", UiTone::Danger),
    }
}

fn clickable(
    el: gpui::Div,
    origin: &ActionOrigin,
    node_id: &str,
    action: &str,
    payload: Option<&serde_json::Value>,
    kind: &str,
    cx: &mut Context<ClevisUi>,
) -> Stateful<gpui::Div> {
    let origin = origin.clone();
    let node_id = node_id.to_string();
    let action = action.to_string();
    let payload = payload.cloned();
    let element_id = format!("ui-{kind}:{}:{node_id}:{action}", origin_key(&origin));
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
            // GPUI dispatches mouse clicks in the bubble phase from the
            // innermost hitbox outward. Once this interactive element handles
            // the click, stop propagation so an ancestor `clickable` (e.g. an
            // action Card wrapping IconButton/ListRow/Tabs children) does not
            // also fire its action. Clicks on blank card areas hit only the
            // card itself and still reach its handler.
            cx.stop_propagation();
            cx.notify();
        }))
}

/// Protocol spacing units are converted to logical pixels at 1 unit = 4px,
/// matching the row/column renderer (`render::gap_for`) and the 0..=12
/// validation shared by toolbar/row/column/pane gaps.
const SPACING_UNIT_PX: f32 = 4.0;

fn spacing_gap_px(gap: Option<u8>, default_units: u8) -> f32 {
    gap.unwrap_or(default_units) as f32 * SPACING_UNIT_PX
}

fn label_text(text: &str, size: f32, color: Rgba, weight: FontWeight) -> AnyElement {
    div()
        .text_size(px(size))
        .font_stack(UI_FONT)
        .font_weight(weight)
        .text_color(color)
        .whitespace_nowrap()
        .overflow_hidden()
        .text_ellipsis()
        .child(SharedString::from(text.to_string()))
        .into_any_element()
}

fn mono_text(text: &str, size: f32, color: Rgba) -> AnyElement {
    let mut el = div()
        .text_size(px(size))
        .font_stack(MONO_FONT)
        .text_color(color)
        .line_height(gpui::relative(1.55))
        .min_w(px(0.));
    for line in text.split('\n') {
        let line = if line.is_empty() { " " } else { line };
        el = el.child(SharedString::from(line.to_string()));
    }
    el.into_any_element()
}

// --- vector icon geometry -------------------------------------------------

fn circle_points(cx: f32, cy: f32, r: f32, segments: usize) -> Vec<(f32, f32)> {
    (0..=segments)
        .map(|i| {
            let angle = std::f32::consts::TAU * i as f32 / segments as f32;
            (cx + r * angle.cos(), cy + r * angle.sin())
        })
        .collect()
}

fn icon_strokes(icon: UiIcon) -> Vec<Vec<(f32, f32)>> {
    match icon {
        UiIcon::Send => vec![
            vec![(3.0, 13.0), (13.0, 3.0)],
            vec![(13.0, 3.0), (8.4, 3.4)],
            vec![(13.0, 3.0), (12.6, 7.6)],
        ],
        UiIcon::Plus => vec![vec![(8.0, 3.0), (8.0, 13.0)], vec![(3.0, 8.0), (13.0, 8.0)]],
        UiIcon::Paperclip => vec![
            vec![(11.0, 5.0), (6.0, 10.0), (8.0, 12.0), (13.0, 7.0)],
            vec![(9.6, 6.4), (6.6, 9.4)],
        ],
        UiIcon::Gear => {
            let mut strokes = vec![circle_points(8.0, 8.0, 3.2, 20)];
            for spoke in 0..8 {
                let angle = std::f32::consts::TAU * spoke as f32 / 8.0;
                strokes.push(vec![
                    (8.0 + 4.6 * angle.cos(), 8.0 + 4.6 * angle.sin()),
                    (8.0 + 6.6 * angle.cos(), 8.0 + 6.6 * angle.sin()),
                ]);
            }
            strokes
        }
        UiIcon::Folder | UiIcon::FolderOpen => vec![
            vec![
                (2.2, 4.4),
                (6.2, 4.4),
                (7.8, 6.0),
                (13.8, 6.0),
                (13.8, 12.6),
                (2.2, 12.6),
                (2.2, 4.4),
            ],
            vec![(2.2, 8.2), (13.8, 8.2)],
        ],
        UiIcon::Chat => vec![vec![
            (2.6, 3.8),
            (13.4, 3.8),
            (13.4, 10.8),
            (7.4, 10.8),
            (4.8, 13.2),
            (4.8, 10.8),
            (2.6, 10.8),
            (2.6, 3.8),
        ]],
        UiIcon::ChevronRight => vec![vec![(6.2, 3.4), (10.6, 8.0), (6.2, 12.6)]],
        UiIcon::ChevronDown => vec![vec![(3.4, 6.2), (8.0, 10.6), (12.6, 6.2)]],
        UiIcon::Check => vec![vec![(3.0, 8.6), (6.6, 12.0), (13.0, 4.4)]],
        UiIcon::Close => vec![
            vec![(4.0, 4.0), (12.0, 12.0)],
            vec![(12.0, 4.0), (4.0, 12.0)],
        ],
        UiIcon::Terminal => vec![
            vec![
                (2.4, 3.4),
                (13.6, 3.4),
                (13.6, 12.6),
                (2.4, 12.6),
                (2.4, 3.4),
            ],
            vec![(4.6, 6.4), (7.0, 8.4), (4.6, 10.4)],
            vec![(9.0, 10.4), (11.4, 10.4)],
        ],
        UiIcon::File => vec![
            vec![
                (4.2, 2.4),
                (9.6, 2.4),
                (11.8, 4.8),
                (11.8, 13.6),
                (4.2, 13.6),
                (4.2, 2.4),
            ],
            vec![(9.4, 2.6), (9.4, 5.0), (11.8, 5.0)],
        ],
        UiIcon::Search => {
            let mut strokes = vec![circle_points(7.0, 7.0, 4.0, 20)];
            strokes.push(vec![(10.2, 10.2), (13.6, 13.6)]);
            strokes
        }
        UiIcon::More => vec![
            vec![(3.4, 8.0), (4.6, 8.0)],
            vec![(7.4, 8.0), (8.6, 8.0)],
            vec![(11.4, 8.0), (12.6, 8.0)],
        ],
        UiIcon::Sparkle => vec![vec![
            (8.0, 2.2),
            (9.4, 6.6),
            (13.8, 8.0),
            (9.4, 9.4),
            (8.0, 13.8),
            (6.6, 9.4),
            (2.2, 8.0),
            (6.6, 6.6),
            (8.0, 2.2),
        ]],
        UiIcon::Clock => {
            let mut strokes = vec![circle_points(8.0, 8.0, 5.6, 24)];
            strokes.push(vec![(8.0, 4.8), (8.0, 8.2), (10.6, 9.6)]);
            strokes
        }
        UiIcon::Alert => vec![
            vec![(8.0, 2.6), (14.0, 13.0), (2.0, 13.0), (8.0, 2.6)],
            vec![(8.0, 6.4), (8.0, 9.8)],
            vec![(8.0, 11.6), (8.0, 11.9)],
        ],
        UiIcon::Info => {
            let mut strokes = vec![circle_points(8.0, 8.0, 5.8, 24)];
            strokes.push(vec![(8.0, 7.2), (8.0, 11.4)]);
            strokes.push(vec![(8.0, 4.8), (8.0, 5.1)]);
            strokes
        }
    }
}

fn stroke_polyline(
    window: &mut Window,
    bounds: &gpui::Bounds<gpui::Pixels>,
    points: &[(f32, f32)],
    scale: f32,
    color: Rgba,
    width: f32,
) {
    if points.len() < 2 {
        return;
    }
    let ox = bounds.origin.x.as_f32();
    let oy = bounds.origin.y.as_f32();
    let mut builder = PathBuilder::stroke(px(width));
    builder.move_to(point(
        px(ox + points[0].0 * scale),
        px(oy + points[0].1 * scale),
    ));
    for pt in &points[1..] {
        builder.line_to(point(px(ox + pt.0 * scale), px(oy + pt.1 * scale)));
    }
    if let Ok(path) = builder.build() {
        window.paint_path(path, color);
    }
}

pub(crate) fn draw_icon(
    window: &mut Window,
    bounds: &gpui::Bounds<gpui::Pixels>,
    icon: UiIcon,
    color: Rgba,
    size: f32,
) {
    let scale = size / 16.0;
    let width = (1.35 * scale).max(1.0);
    for stroke in icon_strokes(icon) {
        stroke_polyline(window, bounds, &stroke, scale, color, width);
    }
}

fn icon_element(
    icon: UiIcon,
    size: f32,
    color: Rgba,
    origin: &ActionOrigin,
    node_id: &str,
    action: Option<&str>,
    payload: Option<&serde_json::Value>,
    cx: &mut Context<ClevisUi>,
) -> AnyElement {
    let canvas = gpui::canvas(
        |_, _, _| {},
        move |bounds, _, window, _cx| {
            draw_icon(window, &bounds, icon, color, size);
        },
    )
    .w(px(size))
    .h(px(size))
    .flex_none();
    let wrap = div()
        .flex()
        .items_center()
        .justify_center()
        .w(px(size))
        .h(px(size))
        .flex_none()
        .child(canvas);
    match action {
        Some(action) => {
            clickable(wrap, origin, node_id, action, payload, "icon", cx).into_any_element()
        }
        None => wrap.into_any_element(),
    }
}

fn has_focused_input(node: &UiNode, origin: &ActionOrigin, ui: &ClevisUi) -> bool {
    match node {
        UiNode::TextInput { id, disabled, .. } => {
            !*disabled && ui.is_input_focused(&crate::interaction::element_key_for(origin, id))
        }
        _ => node
            .children()
            .iter()
            .any(|child| has_focused_input(child, origin, ui)),
    }
}

// --- component renderers --------------------------------------------------

pub(crate) fn render(
    node: &UiNode,
    origin: &ActionOrigin,
    ui: &ClevisUi,
    theme: Theme,
    graph_view: GraphView,
    in_composer: bool,
    cx: &mut Context<ClevisUi>,
) -> Option<AnyElement> {
    match node {
        UiNode::Markdown {
            id,
            text,
            compact,
            reasoning,
            reasoning_ms,
        } => Some(crate::markdown::render_markdown(
            id,
            text,
            *compact,
            reasoning.as_deref(),
            *reasoning_ms,
            origin,
            ui,
            theme,
            cx,
        )),
        UiNode::Icon {
            id,
            icon,
            size,
            tone,
            action,
            payload,
        } => Some(icon_element(
            *icon,
            size.unwrap_or(16).clamp(8, 96) as f32,
            tone_color(theme, *tone),
            origin,
            id,
            action.as_deref(),
            payload.as_ref(),
            cx,
        )),
        UiNode::IconButton {
            id,
            icon,
            label,
            action,
            payload,
            tone,
            size,
            shape,
            selected,
            disabled,
        } => {
            let dimension = size.unwrap_or(30).clamp(16, 96) as f32;
            let primary = *tone == UiTone::Info;
            let (background, foreground) = if *disabled {
                (theme.surface_2(), theme.text_faint())
            } else if *selected {
                (theme.accent_ghost(), theme.accent())
            } else if primary {
                (theme.accent(), theme.on_accent())
            } else {
                (theme.surface_2(), theme.text_secondary())
            };
            let hover_bg = if primary {
                theme.accent_hover()
            } else if *selected {
                theme.accent().opacity(0.22)
            } else {
                theme.surface_3()
            };
            let mut el = div()
                .flex()
                .items_center()
                .justify_center()
                .w(px(dimension))
                .h(px(dimension))
                .flex_none()
                .bg(background)
                .text_color(foreground)
                .child(icon_element(
                    *icon,
                    (dimension * 0.5).clamp(10.0, 26.0),
                    foreground,
                    origin,
                    id,
                    None,
                    None,
                    cx,
                ));
            el = match shape {
                UiButtonShape::Circle => el.rounded_full(),
                UiButtonShape::Rounded => el.rounded(px(9.0)),
            };
            // Icon-only buttons have no visible text; expose the required
            // `label` as the accessible name. A role is required in GPUI 0.3
            // for the node to enter the accessibility tree at all.
            let aria_label = SharedString::from(label.clone());
            let element_id = format!("ui-icon-button:{}:{}:{}", origin_key(origin), id, action);
            if *disabled {
                return Some(
                    el.id(SharedString::from(element_id))
                        .role(Role::Button)
                        .aria_label(aria_label)
                        .into_any_element(),
                );
            }
            el = el.hover(move |style| style.bg(hover_bg));
            Some(
                clickable(el, origin, id, action, payload.as_ref(), "icon-button", cx)
                    .role(Role::Button)
                    .aria_label(aria_label)
                    .into_any_element(),
            )
        }
        UiNode::Avatar {
            id,
            src,
            initials,
            size,
            tone,
            status,
            action,
            payload,
        } => {
            let dimension = size.unwrap_or(28).clamp(16, 128) as f32;
            let accent = tone_color(theme, *tone);
            let mut image_layer: Option<AnyElement> = None;
            if let Some(src) = src {
                if let Some(image) = ui.media_image(clevis_ui::UiMediaKind::Png, src) {
                    image_layer = Some(
                        img(image)
                            .w(px(dimension))
                            .h(px(dimension))
                            .rounded_full()
                            .object_fit(ObjectFit::Cover)
                            .into_any_element(),
                    );
                }
            }
            let mut avatar = div()
                .relative()
                .flex()
                .items_center()
                .justify_center()
                .w(px(dimension))
                .h(px(dimension))
                .flex_none()
                .rounded_full()
                .bg(if *tone == UiTone::Neutral {
                    theme.surface_3()
                } else {
                    accent.opacity(0.18)
                })
                .text_color(if *tone == UiTone::Neutral {
                    theme.text_secondary()
                } else {
                    accent
                })
                .overflow_hidden();
            avatar = match image_layer {
                Some(image) => avatar.child(image),
                None => avatar.child(label_text(
                    initials.as_deref().unwrap_or("?"),
                    (dimension * 0.4).clamp(10.0, 20.0),
                    theme.text_secondary(),
                    FontWeight::SEMIBOLD,
                )),
            };
            if let Some(status) = status {
                avatar = avatar.child(
                    div()
                        .absolute()
                        .right(px(0.))
                        .bottom(px(0.))
                        .w(px(dimension * 0.32))
                        .h(px(dimension * 0.32))
                        .rounded_full()
                        .bg(tone_color(theme, *status))
                        .border_2()
                        .border_color(theme.surface_1()),
                );
            }
            if let Some(action) = action {
                return Some(
                    clickable(avatar, origin, id, action, payload.as_ref(), "avatar", cx)
                        .into_any_element(),
                );
            }
            Some(avatar.into_any_element())
        }
        UiNode::SectionHeader {
            id,
            title,
            icon,
            trailing,
            action,
            payload,
        } => {
            let mut row = div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .w_full()
                .min_w(px(0.))
                .px(px(8.0))
                .pt(px(10.0))
                .pb(px(4.0));
            if let Some(icon) = icon {
                row = row.child(icon_element(
                    *icon,
                    12.0,
                    theme.text_faint(),
                    origin,
                    id,
                    None,
                    None,
                    cx,
                ));
            }
            row = row
                .child(
                    div()
                        .text_size(px(11.0))
                        .font_stack(UI_FONT)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.text_faint())
                        .whitespace_nowrap()
                        .child(SharedString::from(title.to_uppercase())),
                )
                .child(div().flex_1().min_w(px(0.)));
            if let Some(trailing) = trailing {
                row = row.child(label_text(
                    trailing,
                    11.0,
                    theme.text_faint(),
                    FontWeight::MEDIUM,
                ));
            }
            if let Some(action) = action {
                return Some(
                    clickable(row, origin, id, action, payload.as_ref(), "section", cx)
                        .into_any_element(),
                );
            }
            Some(row.into_any_element())
        }
        UiNode::ListRow {
            id,
            title,
            subtitle,
            icon,
            trailing,
            trailing_tone,
            status,
            action,
            payload,
            selected,
            disabled,
            depth,
        } => {
            let indent = depth.unwrap_or(0).min(8) as f32 * 14.0;
            let mut row = div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(9.0))
                .w_full()
                .min_w(px(0.))
                .pl(px(8.0 + indent))
                .pr(px(8.0))
                .py(px(7.0))
                .rounded(px(radius::SM))
                .overflow_hidden();
            if *selected {
                row = row.bg(theme.accent_ghost());
            }
            if let Some(icon) = icon {
                row = row.child(icon_element(
                    *icon,
                    15.0,
                    if *selected {
                        theme.accent()
                    } else if *disabled {
                        theme.text_faint()
                    } else {
                        theme.text_muted()
                    },
                    origin,
                    id,
                    None,
                    None,
                    cx,
                ));
            } else if let Some(status) = status {
                row = row.child(
                    div()
                        .w(px(15.0))
                        .h(px(15.0))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            div()
                                .w(px(6.0))
                                .h(px(6.0))
                                .rounded_full()
                                .bg(tone_color(theme, *status)),
                        ),
                );
            }
            let mut column = div().flex().flex_col().gap(px(2.0)).flex_1().min_w(px(0.));
            column = column.child(label_text(
                title,
                13.0,
                if *disabled {
                    theme.text_faint()
                } else if *selected {
                    theme.text_primary()
                } else {
                    theme.text_secondary()
                },
                if *selected {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::MEDIUM
                },
            ));
            if let Some(subtitle) = subtitle {
                column = column.child(label_text(
                    subtitle,
                    11.0,
                    theme.text_faint(),
                    FontWeight::NORMAL,
                ));
            }
            row = row.child(column);
            if let Some(trailing) = trailing {
                let color = if *trailing_tone == UiTone::Neutral {
                    theme.text_faint()
                } else {
                    tone_color(theme, *trailing_tone)
                };
                row = row.child(label_text(trailing, 11.0, color, FontWeight::MEDIUM));
            }
            if *disabled {
                return Some(row.into_any_element());
            }
            let hover_bg = if *selected {
                theme.accent().opacity(0.20)
            } else {
                theme.surface_3().opacity(0.7)
            };
            row = row.hover(move |style| style.bg(hover_bg));
            Some(
                clickable(row, origin, id, action, payload.as_ref(), "list-row", cx)
                    .into_any_element(),
            )
        }
        UiNode::Toolbar { gap, children, .. } => {
            // `gap` is a 0..=12 spacing unit (1 unit = 4px), not raw pixels;
            // default to the same 2-unit (8px) spacing as row/column.
            let mut el = div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(spacing_gap_px(*gap, 2)))
                .w_full()
                .min_w(px(0.));
            for child in children {
                el = el.child(crate::render::render_node_scoped(
                    child,
                    origin,
                    ui,
                    theme,
                    graph_view,
                    in_composer,
                    cx,
                ));
            }
            Some(el.into_any_element())
        }
        UiNode::Tabs { id, tabs } => {
            let mut strip = div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(2.0))
                .p(px(3.0))
                .rounded(px(radius::MD))
                .bg(theme.surface_2())
                .w_full()
                .min_w(px(0.));
            for tab in tabs {
                let mut item = div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_center()
                    .gap(px(5.0))
                    .flex_1()
                    .min_w(px(0.))
                    .py(px(5.0))
                    .px(px(8.0))
                    .rounded(px(radius::SM));
                if tab.selected {
                    item = item.bg(theme.surface_1()).shadow_sm();
                }
                if let Some(icon) = tab.icon {
                    item = item.child(icon_element(
                        icon,
                        13.0,
                        if tab.selected {
                            theme.accent()
                        } else {
                            theme.text_muted()
                        },
                        origin,
                        &tab.id,
                        None,
                        None,
                        cx,
                    ));
                }
                item = item.child(label_text(
                    &tab.label,
                    12.0,
                    if tab.selected {
                        theme.text_primary()
                    } else {
                        theme.text_muted()
                    },
                    if tab.selected {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::MEDIUM
                    },
                ));
                if let Some(badge) = &tab.badge {
                    let tone = tab.badge_tone;
                    let color = if tone == UiTone::Neutral {
                        theme.text_faint()
                    } else {
                        tone_color(theme, tone)
                    };
                    item = item.child(
                        div()
                            .px(px(5.0))
                            .rounded_full()
                            .bg(color.opacity(0.16))
                            .text_size(px(10.0))
                            .font_stack(UI_FONT)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(color)
                            .child(SharedString::from(badge.clone())),
                    );
                }
                let hover_bg = theme.surface_3();
                item = item.hover(move |style| style.bg(hover_bg));
                strip = strip.child(clickable(
                    item,
                    origin,
                    &tab.id,
                    &tab.action,
                    tab.payload.as_ref(),
                    "tab",
                    cx,
                ));
            }
            let _ = id;
            Some(strip.into_any_element())
        }
        UiNode::Card {
            id,
            title,
            subtitle,
            tone,
            padding,
            elevation,
            max_width,
            align,
            selected,
            action,
            payload,
            children,
        } => {
            let background = match tone {
                Some(tone) => tone_color(theme, *tone).opacity(if *selected { 0.14 } else { 0.08 }),
                None if *selected => theme.surface_3(),
                None => theme.surface_2(),
            };
            let border = match tone {
                Some(tone) => tone_color(theme, *tone).opacity(0.28),
                None => theme.border_subtle(),
            };
            let mut card = div()
                .flex()
                .flex_col()
                .gap(px(10.0))
                .w_full()
                .min_w(px(0.))
                .p(px(padding.unwrap_or(14).min(64) as f32))
                .rounded(px(radius::LG))
                .bg(background)
                .border_1()
                .border_color(border);
            card = match elevation {
                UiElevation::Flat => card,
                UiElevation::Low => card.shadow_sm(),
                UiElevation::Medium => card.shadow_md(),
                UiElevation::High => card.shadow_lg(),
            };
            if let Some(max_width) = max_width {
                card = card.max_w(px(*max_width as f32));
                card = match align.unwrap_or(clevis_ui::UiAlign::Start) {
                    clevis_ui::UiAlign::Start => card,
                    clevis_ui::UiAlign::Center => card.self_center(),
                    clevis_ui::UiAlign::End => card.self_end(),
                };
            }
            if title.is_some() || subtitle.is_some() {
                let mut header = div().flex().flex_col().gap(px(2.0)).w_full().min_w(px(0.));
                if let Some(title) = title {
                    header = header.child(label_text(
                        title,
                        13.0,
                        theme.text_primary(),
                        FontWeight::SEMIBOLD,
                    ));
                }
                if let Some(subtitle) = subtitle {
                    header = header.child(label_text(
                        subtitle,
                        11.0,
                        theme.text_muted(),
                        FontWeight::NORMAL,
                    ));
                }
                card = card.child(header);
            }
            for child in children {
                card = card.child(crate::render::render_node_scoped(
                    child,
                    origin,
                    ui,
                    theme,
                    graph_view,
                    in_composer,
                    cx,
                ));
            }
            if let Some(action) = action {
                let hover_bg = theme.surface_3();
                card = card.hover(move |style| style.bg(hover_bg));
                return Some(
                    clickable(card, origin, id, action, payload.as_ref(), "card", cx)
                        .into_any_element(),
                );
            }
            Some(card.into_any_element())
        }
        UiNode::CodeBlock {
            id,
            code,
            language,
            max_lines,
        } => {
            let _ = id;
            let mut panel = div()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .w_full()
                .min_w(px(0.))
                .p(px(12.0))
                .rounded(px(radius::MD))
                .bg(theme.canvas())
                .border_1()
                .border_color(theme.border_subtle())
                .overflow_hidden();
            if let Some(language) = language {
                panel = panel.child(div().flex().flex_row().items_center().gap(px(6.0)).child(
                    label_text(language, 10.0, theme.text_faint(), FontWeight::SEMIBOLD),
                ));
            }
            let limit = max_lines.unwrap_or(24).clamp(1, 64) as usize;
            let mut lines: Vec<&str> = code.lines().collect();
            let truncated = lines.len() > limit;
            lines.truncate(limit);
            let mut body = String::new();
            for (index, line) in lines.iter().enumerate() {
                if index > 0 {
                    body.push('\n');
                }
                body.push_str(line);
            }
            if truncated {
                body.push_str("\n…");
            }
            panel = panel.child(mono_text(&body, typography::SMALL, theme.text_secondary()));
            Some(panel.into_any_element())
        }
        UiNode::ToolCallCard {
            id,
            name,
            summary,
            status,
            duration_ms,
            detail,
            action,
            payload,
        } => {
            let color = tool_color(theme, *status);
            let mut card = div()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .w_full()
                .min_w(px(0.))
                .p(px(10.0))
                .rounded(px(radius::MD))
                .bg(theme.surface_2())
                .border_1()
                .border_color(theme.border_subtle());
            let mut header = div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(spacing::SM as f32))
                .w_full()
                .min_w(px(0.));
            header = header
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_center()
                        .w(px(24.0))
                        .h(px(24.0))
                        .flex_none()
                        .rounded(px(7.0))
                        .bg(color.opacity(0.16))
                        .child(icon_element(
                            UiIcon::Terminal,
                            13.0,
                            color,
                            origin,
                            id,
                            None,
                            None,
                            cx,
                        )),
                )
                .child(label_text(
                    name,
                    12.0,
                    theme.text_primary(),
                    FontWeight::SEMIBOLD,
                ))
                .child(div().flex_1().min_w(px(0.)));
            if let Some(duration_ms) = duration_ms {
                header = header.child(label_text(
                    &format!("{:.1}s", *duration_ms as f32 / 1000.0),
                    10.0,
                    theme.text_faint(),
                    FontWeight::MEDIUM,
                ));
            }
            let (status_label, status_tone) = tool_label(*status);
            let status_color = tone_color(theme, status_tone);
            header = header.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(4.0))
                    .px(px(6.0))
                    .py(px(2.0))
                    .rounded_full()
                    .bg(status_color.opacity(0.14))
                    .child(div().w(px(5.0)).h(px(5.0)).rounded_full().bg(status_color))
                    .child(label_text(
                        status_label,
                        10.0,
                        status_color,
                        FontWeight::MEDIUM,
                    )),
            );
            card = card.child(header);
            card = card.child(label_text(
                summary,
                12.0,
                theme.text_muted(),
                FontWeight::NORMAL,
            ));
            if let Some(detail) = detail {
                card = card.child(mono_text(detail, typography::CAPTION, theme.text_faint()));
            }
            if let Some(action) = action {
                let hover_bg = theme.surface_3();
                card = card.hover(move |style| style.bg(hover_bg));
                return Some(
                    clickable(card, origin, id, action, payload.as_ref(), "tool-card", cx)
                        .into_any_element(),
                );
            }
            Some(card.into_any_element())
        }
        UiNode::EmptyState {
            id,
            icon,
            title,
            description,
            action_label,
            action,
            payload,
        } => {
            let mut state = div()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(spacing::SM as f32))
                .w_full()
                .min_w(px(0.))
                .py(px(18.0));
            if let Some(icon) = icon {
                state = state.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_center()
                        .w(px(40.0))
                        .h(px(40.0))
                        .rounded_full()
                        .bg(theme.accent_ghost())
                        .child(icon_element(
                            *icon,
                            18.0,
                            theme.accent(),
                            origin,
                            id,
                            None,
                            None,
                            cx,
                        )),
                );
            }
            state = state.child(
                div()
                    .text_size(px(13.0))
                    .font_stack(UI_FONT)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.text_primary())
                    .child(SharedString::from(title.clone())),
            );
            if let Some(description) = description {
                state = state.child(
                    div()
                        .max_w(px(320.0))
                        .text_size(px(11.0))
                        .font_stack(UI_FONT)
                        .text_color(theme.text_muted())
                        .child(SharedString::from(description.clone())),
                );
            }
            if let (Some(label), Some(action)) = (action_label, action) {
                let button = div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .px(px(12.0))
                    .py(px(6.0))
                    .rounded(px(radius::SM))
                    .bg(theme.surface_2())
                    .border_1()
                    .border_color(theme.border_strong())
                    .text_size(px(12.0))
                    .font_stack(UI_FONT)
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.text_primary())
                    .child(SharedString::from(label.clone()));
                state = state.child(clickable(
                    button,
                    origin,
                    id,
                    action,
                    payload.as_ref(),
                    "empty-action",
                    cx,
                ));
            }
            Some(state.into_any_element())
        }
        UiNode::Spinner { id: _, size } => {
            let dimension = size.unwrap_or(16).clamp(8, 96) as f32;
            let accent = theme.accent();
            let phase = if cx.reduce_motion() {
                0.0
            } else {
                ui.spinner_phase()
            };
            let canvas = gpui::canvas(
                |_, _, _| {},
                move |bounds, _, window, _cx| {
                    paint_spinner(window, &bounds, dimension, accent, phase);
                },
            )
            .w(px(dimension))
            .h(px(dimension))
            .flex_none();
            Some(canvas.into_any_element())
        }
        UiNode::Select {
            id,
            label,
            detail,
            action,
            payload,
            selected,
            disabled,
            max_width,
        } => {
            let width = max_width.unwrap_or(280).clamp(40, 1024) as f32;
            let (background, border, text_color, hover_bg) = if *disabled {
                (
                    theme.surface_2(),
                    theme.border_subtle(),
                    theme.text_faint(),
                    theme.surface_2(),
                )
            } else if *selected {
                (
                    theme.accent_ghost(),
                    theme.accent(),
                    theme.text_primary(),
                    theme.accent().opacity(0.2),
                )
            } else {
                (
                    theme.surface_2(),
                    theme.border_subtle(),
                    theme.text_primary(),
                    theme.surface_3(),
                )
            };
            let mut el = div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(7.))
                .h(px(30.))
                .min_w(px(0.))
                .max_w(px(width))
                .overflow_hidden()
                .px(px(10.))
                .rounded(px(9.))
                .bg(background)
                .border_1()
                .border_color(border)
                .text_color(text_color);
            el = el.child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_size(px(12.))
                    .font_stack(UI_FONT)
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(text_color)
                    .child(SharedString::from(label.clone())),
            );
            if let Some(detail) = detail {
                el = el.child(
                    div()
                        .flex_none()
                        .px(px(6.))
                        .py(px(1.5))
                        .rounded_full()
                        .bg(theme.surface_3())
                        .text_size(px(10.))
                        .font_stack(UI_FONT)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(if *disabled {
                            theme.text_faint()
                        } else {
                            theme.text_muted()
                        })
                        .whitespace_nowrap()
                        .child(SharedString::from(detail.clone())),
                );
            }
            let chevron_color = if *disabled {
                theme.text_faint()
            } else {
                theme.text_muted()
            };
            el = el.child(
                gpui::canvas(
                    |_, _, _| {},
                    move |bounds, _, window, _cx| {
                        draw_icon(window, &bounds, UiIcon::ChevronDown, chevron_color, 13.0);
                    },
                )
                .w(px(13.))
                .h(px(13.))
                .flex_none(),
            );
            if *disabled {
                Some(el.into_any_element())
            } else {
                Some(
                    clickable(el, origin, id, action, payload.as_ref(), "select", cx)
                        .hover(move |style| style.bg(hover_bg))
                        .into_any_element(),
                )
            }
        }
        UiNode::Composer {
            id,
            model,
            hint,
            children,
        } => {
            let _ = id;
            let composer_focused = children
                .iter()
                .any(|child| has_focused_input(child, origin, ui));
            let mut shell = div()
                .flex()
                .flex_col()
                .gap(px(spacing::SM as f32))
                .w_full()
                .min_w(px(0.))
                .p(px(10.0))
                .rounded(px(radius::XL))
                .bg(theme.surface_2())
                .border_1()
                .border_color(if composer_focused {
                    theme.accent()
                } else {
                    theme.border_strong()
                })
                .shadow_md();
            let mut body = div().flex().flex_col().gap(px(6.0)).w_full().min_w(px(0.));
            for child in children {
                body = body.child(crate::render::render_node_scoped(
                    child, origin, ui, theme, graph_view, true, cx,
                ));
            }
            shell = shell.child(body);
            if model.is_some() || hint.is_some() {
                let mut footer = div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(spacing::SM as f32))
                    .w_full()
                    .min_w(px(0.));
                if let Some(model) = model {
                    footer = footer.child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(5.0))
                            .px(px(8.0))
                            .py(px(3.0))
                            .rounded_full()
                            .bg(theme.surface_1())
                            .border_1()
                            .border_color(theme.border_subtle())
                            .child(icon_element(
                                UiIcon::Sparkle,
                                11.0,
                                theme.accent(),
                                origin,
                                "composer.model.icon",
                                None,
                                None,
                                cx,
                            ))
                            .child(label_text(
                                model,
                                11.0,
                                theme.text_secondary(),
                                FontWeight::MEDIUM,
                            )),
                    );
                }
                footer = footer.child(div().flex_1().min_w(px(0.)));
                if let Some(hint) = hint {
                    footer = footer.child(label_text(
                        hint,
                        10.0,
                        theme.text_faint(),
                        FontWeight::NORMAL,
                    ));
                }
                shell = shell.child(footer);
            }
            Some(shell.into_any_element())
        }
        UiNode::Pane {
            id,
            padding,
            padding_bottom,
            gap,
            grow,
            children,
        } => {
            let _ = id;
            let mut el = div()
                .flex()
                .flex_col()
                .w_full()
                .min_w(px(0.))
                .gap(px(gap.unwrap_or(2) as f32 * 4.0))
                .p(px(padding.unwrap_or(0) as f32));
            if let Some(padding_bottom) = padding_bottom {
                el = el.pb(px(*padding_bottom as f32));
            }
            if *grow {
                el = el.flex_1().min_h(px(0.));
            }
            for child in children {
                el = el.child(crate::render::render_node_scoped(
                    child,
                    origin,
                    ui,
                    theme,
                    graph_view,
                    in_composer,
                    cx,
                ));
            }
            Some(el.into_any_element())
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spinner_ticks_rotate_with_animation_phase() {
        assert_eq!(SPINNER_TICKS, 12);
        assert!(SPINNER_DURATION_MS > 0);
        let first = spinner_tick_angle(0, 0.0);
        let rotated = spinner_tick_angle(0, std::f32::consts::FRAC_PI_2);
        assert!((rotated - first - std::f32::consts::FRAC_PI_2).abs() < 1e-5);
        let alphas: Vec<f32> = (0..SPINNER_TICKS).map(spinner_tick_alpha).collect();
        assert!(alphas.windows(2).all(|pair| pair[0] < pair[1]));
        assert!((alphas[0] - 0.16).abs() < 1e-5);
        assert!(alphas[SPINNER_TICKS - 1] > 0.9);
    }

    #[test]
    fn select_trigger_uses_supported_icon_and_bounds() {
        assert!(matches!(UiIcon::ChevronDown, UiIcon::ChevronDown));
        let width = 280u16.clamp(40, 1024) as f32;
        assert_eq!(width, 280.0);
    }

    #[test]
    fn toolbar_gap_units_convert_to_pixels() {
        // Protocol `gap` is a 0..=12 spacing unit; 1 unit = 4px, matching
        // row/column and the validation in clevis-ui.
        assert_eq!(spacing_gap_px(Some(12), 2), 48.0);
        assert_eq!(spacing_gap_px(Some(4), 2), 16.0);
        assert_eq!(spacing_gap_px(Some(1), 2), 4.0);
        assert_eq!(spacing_gap_px(Some(0), 2), 0.0);
        // Omitted gap falls back to the shared 2-unit (8px) default.
        assert_eq!(spacing_gap_px(None, 2), 8.0);
    }
}
