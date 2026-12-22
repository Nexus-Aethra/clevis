use crate::admin::{self, AdminView};
use crate::control::ControlClient;
use crate::interaction::{
    collect_surface_elements, sort_elements, InteractiveElement as UiInteractiveElement,
    SharedInteraction,
};
use crate::model::{ActionOrigin, DetailPage, Notice, PendingAction};
use crate::render::{self, FontStackExt, GraphView, Theme, MONO_FONT, UI_FONT};
use crate::worker::{spawn_worker, WorkerCommand, WorkerEvent};
use clevis_rpc::{AuditEvent, ControlSnapshot};
use clevis_ui::{UiSlot, UiSurface, UiTone};
use gpui::prelude::*;
use gpui::{
    div, px, rems, AnyElement, Context, FontWeight, MouseButton, MouseMoveEvent, Pixels, Render,
    SharedString, Task, Window,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

pub struct ClevisUi {
    theme: Theme,
    stop: Arc<AtomicBool>,
    worker_handle: Option<JoinHandle<()>>,
    interaction: SharedInteraction,
    cmd_tx: Sender<WorkerCommand>,
    snapshot: Option<ControlSnapshot>,
    audit: Vec<AuditEvent>,
    admin_error: Option<String>,
    remote_surfaces: Vec<UiSurface>,
    bridge_error: Option<String>,
    selected_plugin: Option<String>,
    detail_page: DetailPage,
    interface_path: Option<String>,
    folder_path: String,
    pub(crate) focused_plugin: Option<String>,
    graph_zoom: f32,
    graph_pan: (f32, f32),
    graph_drag: Option<(f32, f32, f32, f32)>,
    pub(crate) graph_click_suppressed: bool,
    show_activity: bool,
    settings_open: bool,
    pending: Option<PendingAction>,
    notice: Option<Notice>,
    _poll_task: Task<()>,
}

impl ClevisUi {
    pub fn new(
        cx: &mut Context<Self>,
        client: ControlClient,
        theme: Theme,
        stop: Arc<AtomicBool>,
        interaction: SharedInteraction,
    ) -> Self {
        let worker_stop = stop.clone();
        let (cmd_tx, event_rx, worker_handle) = spawn_worker(client, worker_stop);
        let poll_stop = stop.clone();
        let poll_interaction = interaction.clone();
        let poll_task = cx.spawn(async move |this, cx| loop {
            cx.background_executor()
                .timer(Duration::from_millis(50))
                .await;
            if poll_stop.load(Ordering::Relaxed) {
                if let Ok(mut state) = poll_interaction.lock() {
                    for command in state.pending_clicks.drain(..) {
                        let _ = command.respond.send(Err("UI is shutting down".to_string()));
                    }
                    for command in state.pending_activations.drain(..) {
                        let _ = command.respond.send(Err("UI is shutting down".to_string()));
                    }
                }
                let _ = this.update(cx, |_this, cx| cx.quit());
                break;
            }
            let commands = poll_interaction
                .lock()
                .map(|mut state| std::mem::take(&mut state.pending_clicks))
                .unwrap_or_default();
            if !commands.is_empty() {
                let target_generation = poll_interaction
                    .lock()
                    .map(|state| state.render_generation.wrapping_add(1))
                    .unwrap_or(0);
                let mut results = Vec::new();
                let updated = this.update(cx, |this, cx| {
                    for command in commands {
                        let result = this.handle_interaction_click(&command.id);
                        this.sync_interaction_elements();
                        results.push((command.respond, result));
                    }
                    cx.notify();
                });
                if updated.is_err() {
                    break;
                }
                let mut attempts = 0;
                loop {
                    let current = poll_interaction
                        .lock()
                        .map(|state| state.render_generation)
                        .unwrap_or(0);
                    if current >= target_generation || attempts >= 50 {
                        break;
                    }
                    attempts += 1;
                    cx.background_executor()
                        .timer(Duration::from_millis(10))
                        .await;
                }
                cx.background_executor()
                    .timer(Duration::from_millis(20))
                    .await;
                for (respond, result) in results {
                    let _ = respond.send(result);
                }
            }
            let activations = poll_interaction
                .lock()
                .map(|mut state| std::mem::take(&mut state.pending_activations))
                .unwrap_or_default();
            if !activations.is_empty() {
                let entity_id = this.entity_id();
                let updated = this.update(cx, |_this, cx| {
                    for command in activations {
                        let result = gpui::AppContext::with_window(cx, entity_id, |window, _| {
                            window.activate_window()
                        })
                        .ok_or_else(|| "UI window is no longer available".to_string());
                        let _ = command.respond.send(result);
                    }
                });
                if updated.is_err() {
                    break;
                }
            }
            let mut events = Vec::new();
            while let Ok(event) = event_rx.try_recv() {
                events.push(event);
            }
            if events.is_empty() {
                continue;
            }
            let updated = this.update(cx, |this, cx| {
                this.apply_events(events);
                this.sync_interaction_elements();
                cx.notify();
            });
            if updated.is_err() {
                break;
            }
        });
        let ui = Self {
            theme,
            stop,
            worker_handle: Some(worker_handle),
            interaction,
            cmd_tx,
            snapshot: None,
            audit: Vec::new(),
            admin_error: None,
            remote_surfaces: Vec::new(),
            bridge_error: None,
            selected_plugin: None,
            detail_page: DetailPage::default(),
            interface_path: None,
            folder_path: String::new(),
            focused_plugin: None,
            graph_zoom: 1.0,
            graph_pan: (crate::graph::DEFAULT_PAN_X, crate::graph::DEFAULT_PAN_Y),
            graph_drag: None,
            graph_click_suppressed: false,
            show_activity: true,
            settings_open: false,
            pending: None,
            notice: None,
            _poll_task: poll_task,
        };
        ui.sync_interaction_elements();
        ui
    }

    fn admin_view(&self) -> AdminView<'_> {
        AdminView {
            snapshot: self.snapshot.as_ref(),
            audit: &self.audit,
            admin_error: self.admin_error.as_deref(),
            remote_error: self.bridge_error.as_deref(),
            selected: self.selected_plugin.as_deref(),
            detail_page: self.detail_page,
            interface_path: self.interface_path.as_deref(),
            folder: &self.folder_path,
            focused: self.focused_plugin.as_deref(),
            graph_zoom: self.graph_zoom,
            show_activity: self.show_activity,
            settings_open: self.settings_open,
            pending: self.pending.as_ref(),
            notice: self.notice.as_ref(),
        }
    }

    fn collect_interaction_elements(&self) -> Vec<UiInteractiveElement> {
        let mut elements = vec![UiInteractiveElement {
            id: "shell.settings.orb".into(),
            node_id: "shell.settings.orb".into(),
            kind: "button".into(),
            subtitle: None,
            label: crate::i18n::localize(if self.settings_open {
                "Close settings"
            } else {
                "Settings"
            }),
            action: "admin.settings.toggle".into(),
            payload: None,
            selected: self.settings_open,
            disabled: false,
            origin: "local".into(),
            owner: None,
            surface_id: None,
            seq: None,
            slot: "bottom".into(),
            order: 0,
            depth: None,
        }];
        let local = {
            let view = self.admin_view();
            admin::local_surfaces(&view)
        };
        for surface in local {
            collect_surface_elements(&surface, &ActionOrigin::Local, &mut elements);
        }
        let mut remote: Vec<&UiSurface> = if self.settings_open {
            self.remote_surfaces
                .iter()
                .filter(|surface| surface.contribution.window == "settings")
                .collect()
        } else {
            self.remote_surfaces
                .iter()
                .filter(|surface| {
                    surface.contribution.window == "home" || surface.contribution.window == "main"
                })
                .collect()
        };
        remote.sort_by(|left, right| {
            left.contribution
                .order
                .cmp(&right.contribution.order)
                .then_with(|| left.owner.cmp(&right.owner))
                .then_with(|| {
                    left.contribution
                        .surface_id
                        .cmp(&right.contribution.surface_id)
                })
        });
        for surface in remote {
            let origin = ActionOrigin::Remote {
                owner: surface.owner.clone(),
                surface_id: surface.contribution.surface_id.clone(),
                seq: surface.seq,
            };
            collect_surface_elements(surface, &origin, &mut elements);
        }
        sort_elements(&mut elements);
        elements
    }

    fn sync_interaction_elements(&self) {
        let elements = self.collect_interaction_elements();
        if let Ok(mut state) = self.interaction.lock() {
            state.elements = elements;
        }
    }

    fn handle_interaction_click(&mut self, id: &str) -> Result<(), String> {
        let elements = self.collect_interaction_elements();
        let element = elements
            .into_iter()
            .find(|element| element.id == id)
            .ok_or_else(|| format!("unknown or stale interactive element: {id}"))?;
        if element.disabled {
            return Err(format!("interactive element is disabled: {id}"));
        }
        let origin = if element.origin == "remote" {
            match (&element.owner, &element.surface_id) {
                (Some(owner), Some(surface_id)) => ActionOrigin::Remote {
                    owner: owner.clone(),
                    surface_id: surface_id.clone(),
                    seq: element.seq.unwrap_or(0),
                },
                _ => ActionOrigin::Local,
            }
        } else {
            ActionOrigin::Local
        };
        self.on_node_action(origin, element.node_id, element.action, element.payload);
        Ok(())
    }

    fn apply_events(&mut self, events: Vec<WorkerEvent>) {
        for event in events {
            match event {
                WorkerEvent::Admin {
                    snapshot,
                    audit,
                    error,
                } => {
                    if let Some(snapshot) = snapshot {
                        self.audit = audit;
                        self.folder_path = admin::resolve_folder(&snapshot, &self.folder_path);
                        self.snapshot = Some(snapshot);
                        self.ensure_selection();
                    }
                    self.admin_error = error;
                }
                WorkerEvent::Remote {
                    changed,
                    surfaces,
                    error,
                } => {
                    if changed {
                        self.remote_surfaces = surfaces;
                    }
                    self.bridge_error = error;
                }
                WorkerEvent::Notice { text, tone } => {
                    self.notice = Some(Notice { text, tone });
                }
            }
        }
    }

    fn ensure_selection(&mut self) {
        let Some(snapshot) = &self.snapshot else {
            return;
        };
        let selected_exists = self
            .selected_plugin
            .as_deref()
            .map(|selected| {
                snapshot
                    .plugins
                    .iter()
                    .any(|plugin| plugin.plugin_id == selected)
            })
            .unwrap_or(false);
        if !selected_exists {
            self.selected_plugin = None;
            self.detail_page = DetailPage::default();
            self.interface_path = None;
            self.pending = None;
        }
        let focused_exists = self
            .focused_plugin
            .as_deref()
            .map(|focused| {
                snapshot
                    .plugins
                    .iter()
                    .any(|plugin| plugin.plugin_id == focused)
            })
            .unwrap_or(false);
        if !focused_exists && self.focused_plugin.is_some() {
            self.reset_graph_view();
        }
    }

    fn focus_graph_plugin(&mut self, plugin_id: &str) {
        self.settings_open = true;
        self.focused_plugin = Some(plugin_id.to_string());
        self.selected_plugin = None;
        self.detail_page = DetailPage::default();
        self.interface_path = None;
        self.pending = None;
        self.graph_zoom = crate::graph::FOCUS_ZOOM;
        self.graph_drag = None;
        self.graph_pan = self
            .snapshot
            .as_ref()
            .and_then(|snapshot| admin::graph_focus_pan(snapshot, plugin_id, self.graph_zoom))
            .unwrap_or((crate::graph::DEFAULT_PAN_X, crate::graph::DEFAULT_PAN_Y));
    }

    fn set_graph_zoom(&mut self, zoom: f32) {
        let zoom = zoom.clamp(crate::graph::MIN_ZOOM, crate::graph::MAX_ZOOM);
        if (zoom - self.graph_zoom).abs() < 0.001 {
            self.graph_zoom = zoom;
            return;
        }
        let viewport_center_x = crate::graph::VIEWPORT_WIDTH / 2.0;
        let viewport_center_y = crate::graph::VIEWPORT_HEIGHT / 2.0;
        let content_x = (viewport_center_x - self.graph_pan.0) / self.graph_zoom;
        let content_y = (viewport_center_y - self.graph_pan.1) / self.graph_zoom;
        self.graph_zoom = zoom;
        self.graph_pan = (
            viewport_center_x - content_x * zoom,
            viewport_center_y - content_y * zoom,
        );
    }

    pub(crate) fn zoom_graph_wheel(&mut self, delta: f32) {
        if delta.abs() < f32::EPSILON {
            return;
        }
        let factor = if delta > 0.0 { 1.08 } else { 1.0 / 1.08 };
        self.set_graph_zoom(self.graph_zoom * factor);
    }

    pub(crate) fn zoom_graph_pinch(&mut self, delta: f32) {
        let factor = (1.0 + delta).clamp(0.85, 1.18);
        self.set_graph_zoom(self.graph_zoom * factor);
    }

    pub(crate) fn begin_graph_drag(&mut self, x: f32, y: f32) {
        self.graph_click_suppressed = false;
        self.graph_drag = Some((x, y, self.graph_pan.0, self.graph_pan.1));
    }

    pub(crate) fn move_graph_drag(&mut self, x: f32, y: f32) {
        if let Some((start_x, start_y, pan_x, pan_y)) = self.graph_drag {
            self.graph_pan = (pan_x + x - start_x, pan_y + y - start_y);
            if (self.graph_pan.0 - pan_x).abs() > 3.0 || (self.graph_pan.1 - pan_y).abs() > 3.0 {
                self.graph_click_suppressed = true;
            }
        }
    }

    pub(crate) fn end_graph_drag(&mut self) {
        self.graph_drag = None;
    }

    pub(crate) fn reset_graph_view(&mut self) {
        self.focused_plugin = None;
        self.graph_zoom = 1.0;
        self.graph_pan = (crate::graph::DEFAULT_PAN_X, crate::graph::DEFAULT_PAN_Y);
        self.graph_drag = None;
    }

    pub(crate) fn on_node_action(
        &mut self,
        origin: ActionOrigin,
        node_id: String,
        action: String,
        payload: Option<Value>,
    ) {
        match origin {
            ActionOrigin::Local => self.on_local_action(&action, payload),
            ActionOrigin::Remote {
                owner,
                surface_id,
                seq,
            } => {
                let _ = self.cmd_tx.send(WorkerCommand::RemoteAction {
                    owner: owner.clone(),
                    surface_id,
                    seq,
                    node_id,
                    action: action.clone(),
                });
                self.notice = Some(Notice {
                    text: format!("Dispatched {action} to {owner}"),
                    tone: UiTone::Info,
                });
            }
        }
        self.sync_interaction_elements();
    }

    fn on_local_action(&mut self, action: &str, payload: Option<Value>) {
        let plugin_id = payload
            .as_ref()
            .and_then(|payload| payload.get("plugin_id"))
            .and_then(|value| value.as_str())
            .map(str::to_string);
        let payload_path = payload
            .as_ref()
            .and_then(|payload| payload.get("path"))
            .and_then(|value| value.as_str())
            .map(str::to_string);
        match action {
            "admin.refresh" => {
                let _ = self.cmd_tx.send(WorkerCommand::RefreshAdmin);
                self.notice = Some(Notice {
                    text: "Refreshing control snapshot and UI bridge".into(),
                    tone: UiTone::Info,
                });
            }
            "admin.select" | "admin.open_detail" => {
                if let Some(plugin_id) = plugin_id {
                    self.settings_open = true;
                    if self.selected_plugin.as_deref() != Some(plugin_id.as_str()) {
                        self.detail_page = DetailPage::default();
                        self.interface_path = None;
                    }
                    self.focused_plugin = Some(plugin_id.clone());
                    self.selected_plugin = Some(plugin_id);
                    self.pending = None;
                }
            }
            "admin.focus" => {
                if let Some(plugin_id) = plugin_id {
                    self.focus_graph_plugin(&plugin_id);
                }
            }
            "admin.inspect" => {
                if let Some(plugin_id) = plugin_id {
                    self.settings_open = true;
                    self.focused_plugin = Some(plugin_id);
                    self.selected_plugin = None;
                    self.detail_page = DetailPage::default();
                    self.interface_path = None;
                    self.pending = None;
                }
            }
            "admin.deselect" => {
                self.selected_plugin = None;
                self.detail_page = DetailPage::default();
                self.interface_path = None;
                self.pending = None;
                self.reset_graph_view();
            }
            "admin.settings.toggle" => {
                self.settings_open = !self.settings_open;
                if !self.settings_open {
                    self.selected_plugin = None;
                    self.detail_page = DetailPage::default();
                    self.interface_path = None;
                    self.pending = None;
                    self.reset_graph_view();
                }
            }
            "admin.graph.zoom_in" => {
                self.set_graph_zoom(self.graph_zoom * 1.15);
            }
            "admin.graph.zoom_out" => {
                self.set_graph_zoom(self.graph_zoom / 1.15);
            }
            "admin.graph.zoom_reset" => {
                self.reset_graph_view();
            }
            "admin.folder.open" => {
                if let Some(path) = payload_path.as_deref() {
                    self.folder_path = match &self.snapshot {
                        Some(snapshot) => admin::resolve_folder(snapshot, path),
                        None => admin::normalize_folder(path),
                    };
                }
            }
            "admin.page" => {
                if let Some(page) = payload
                    .as_ref()
                    .and_then(|payload| payload.get("page"))
                    .and_then(|value| value.as_str())
                    .and_then(DetailPage::parse)
                {
                    self.detail_page = page;
                    self.interface_path = None;
                    self.pending = None;
                }
            }
            "admin.interface.open" => {
                if let Some(path) = payload_path {
                    self.detail_page = DetailPage::Interfaces;
                    self.interface_path = Some(path);
                    self.pending = None;
                }
            }
            "admin.interface.back" => {
                self.interface_path = None;
            }
            "admin.activity.toggle" => {
                self.show_activity = !self.show_activity;
            }
            "admin.confirm" => {
                if let Some(pending) = self.pending.take() {
                    let label = pending.label.clone();
                    let _ = self.cmd_tx.send(WorkerCommand::AdminAction {
                        label: label.clone(),
                        method: pending.method,
                        payload: pending.payload,
                    });
                    self.notice = Some(Notice {
                        text: format!("Requested {label}"),
                        tone: UiTone::Info,
                    });
                }
            }
            "admin.cancel" => {
                self.pending = None;
            }
            "plugin.reload" | "plugin.enable" => {
                if let Some(plugin_id) = plugin_id {
                    let verb = action.strip_prefix("plugin.").unwrap_or(action);
                    let label = format!("{verb} {plugin_id}");
                    let request_payload =
                        payload.unwrap_or_else(|| json!({"plugin_id": plugin_id}));
                    let _ = self.cmd_tx.send(WorkerCommand::AdminAction {
                        label: label.clone(),
                        method: action.to_string(),
                        payload: request_payload,
                    });
                    self.pending = None;
                    self.notice = Some(Notice {
                        text: format!("Requested {label}"),
                        tone: UiTone::Info,
                    });
                }
            }
            "plugin.rollback" | "plugin.disable" | "plugin.unload" => {
                if let Some(plugin_id) = plugin_id {
                    let verb = action.strip_prefix("plugin.").unwrap_or(action);
                    let label = format!("{verb} {plugin_id}");
                    let request_payload =
                        payload.unwrap_or_else(|| json!({"plugin_id": plugin_id}));
                    self.pending = Some(PendingAction {
                        label,
                        method: action.to_string(),
                        payload: request_payload,
                    });
                }
            }
            other => {
                self.notice = Some(Notice {
                    text: format!("Unknown local action: {other}"),
                    tone: UiTone::Warning,
                });
            }
        }
    }
}

impl Drop for ClevisUi {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.worker_handle.take() {
            let _ = handle.join();
        }
    }
}

fn render_surface(
    surface: &UiSurface,
    origin: &ActionOrigin,
    theme: Theme,
    graph_view: GraphView,
    cx: &mut Context<ClevisUi>,
) -> AnyElement {
    let content = render::render_node(&surface.contribution.root, origin, theme, graph_view, cx);
    match origin {
        ActionOrigin::Local => content,
        ActionOrigin::Remote { owner, .. } => div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .w_full()
            .min_w(px(0.))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .px(px(2.))
                    .child(
                        div()
                            .w(px(5.))
                            .h(px(5.))
                            .rounded_full()
                            .bg(theme.accent())
                            .opacity(0.75),
                    )
                    .child(
                        div()
                            .text_size(rems(0.625))
                            .font_stack(UI_FONT)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.text_muted())
                            .child(crate::i18n::localize("REMOTE")),
                    )
                    .child(
                        div()
                            .text_size(rems(0.6875))
                            .font_stack(MONO_FONT)
                            .text_color(theme.text_secondary())
                            .child(SharedString::from(owner.clone())),
                    )
                    .child(
                        div()
                            .text_size(rems(0.6875))
                            .font_stack(MONO_FONT)
                            .text_color(theme.text_faint())
                            .child(SharedString::from(format!(
                                "/ {}",
                                surface.contribution.surface_id
                            ))),
                    )
                    .child(div().flex_1())
                    .child(
                        div()
                            .px(px(8.))
                            .py(px(2.))
                            .rounded_full()
                            .bg(theme.field_bg())
                            .text_size(rems(0.625))
                            .font_stack(MONO_FONT)
                            .text_color(theme.text_muted())
                            .child(SharedString::from(format!("seq {}", surface.seq))),
                    ),
            )
            .child(content)
            .into_any_element(),
    }
}

fn render_slot_column(
    id: &'static str,
    width: Option<Pixels>,
    entries: &[(UiSurface, ActionOrigin)],
    theme: Theme,
    graph_view: GraphView,
    cx: &mut Context<ClevisUi>,
) -> AnyElement {
    let mut el = div()
        .id(id)
        .flex()
        .flex_col()
        .gap(px(12.))
        .h_full()
        .min_w(px(0.))
        .overflow_y_scroll();
    el = match width {
        Some(width) => el.w(width).flex_shrink_0(),
        None => el.flex_1().min_w(px(0.)),
    };
    for (surface, origin) in entries {
        el = el.child(render_surface(surface, origin, theme, graph_view, cx));
    }
    el.into_any_element()
}

fn render_slot_full_width(
    entries: &[(UiSurface, ActionOrigin)],
    theme: Theme,
    graph_view: GraphView,
    cx: &mut Context<ClevisUi>,
) -> AnyElement {
    let mut el = div().flex().flex_col().gap(px(12.)).w_full();
    for (surface, origin) in entries {
        el = el.child(render_surface(surface, origin, theme, graph_view, cx));
    }
    el.into_any_element()
}

impl ClevisUi {
    fn render_settings_orb(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        div()
            .id("shell-settings-orb")
            .absolute()
            .left(px(20.))
            .bottom(px(20.))
            .w(px(48.))
            .h(px(48.))
            .rounded_full()
            .bg(if self.settings_open {
                theme.accent().opacity(0.24)
            } else {
                theme.field_bg()
            })
            .text_color(theme.text_primary())
            .shadow_lg()
            .flex()
            .items_center()
            .justify_center()
            .text_size(rems(1.1))
            .cursor_pointer()
            .hover(|style| style.opacity(0.86))
            .child("⚙")
            .on_click(cx.listener(|this, _event, _window, cx| {
                this.on_local_action("admin.settings.toggle", None);
                cx.notify();
            }))
            .into_any_element()
    }

    fn render_titlebar(&self, _window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let button_style = || {
            div()
                .w(px(28.))
                .h(px(20.))
                .rounded_md()
                .bg(theme.field_bg())
                .text_color(theme.text_secondary())
                .flex()
                .items_center()
                .justify_center()
                .text_size(rems(0.75))
        };
        div()
            .id("clevis-window-titlebar")
            .w_full()
            .h(px(28.))
            .flex()
            .items_center()
            .gap(px(4.))
            .px(px(8.))
            .bg(theme.base_bg())
            .child(
                div()
                    .flex_1()
                    .h_full()
                    .flex()
                    .items_center()
                    .px(px(8.))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|_this, _event, window, cx| {
                            window.start_window_move();
                            cx.stop_propagation();
                        }),
                    ),
            )
            .child(
                button_style()
                    .id("clevis-window-minimize")
                    .cursor_pointer()
                    .hover(|style| style.bg(theme.text_faint().opacity(0.18)))
                    .child("−")
                    .on_click(cx.listener(|_this, _event, window, _cx| {
                        window.minimize_window();
                    })),
            )
            .child(
                button_style()
                    .id("clevis-window-close")
                    .cursor_pointer()
                    .hover(|style| style.bg(theme.text_faint().opacity(0.18)))
                    .child("×")
                    .on_click(cx.listener(|_this, _event, _window, cx| {
                        cx.quit();
                    })),
            )
            .into_any_element()
    }
}

impl Render for ClevisUi {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let graph_view = GraphView {
            zoom: self.graph_zoom,
            pan_x: self.graph_pan.0,
            pan_y: self.graph_pan.1,
        };
        let local = {
            let view = self.admin_view();
            admin::local_surfaces(&view)
        };
        let remote: Vec<UiSurface> = if self.settings_open {
            self.remote_surfaces
                .iter()
                .filter(|surface| surface.contribution.window == "settings")
                .cloned()
                .collect()
        } else {
            self.remote_surfaces
                .iter()
                .filter(|surface| {
                    surface.contribution.window == "home" || surface.contribution.window == "main"
                })
                .cloned()
                .collect()
        };
        let mut all: Vec<(UiSurface, ActionOrigin)> = local
            .into_iter()
            .map(|surface| (surface, ActionOrigin::Local))
            .collect();
        for surface in remote {
            let origin = ActionOrigin::Remote {
                owner: surface.owner.clone(),
                surface_id: surface.contribution.surface_id.clone(),
                seq: surface.seq,
            };
            all.push((surface, origin));
        }
        let mut by_slot: BTreeMap<u8, Vec<(UiSurface, ActionOrigin)>> = BTreeMap::new();
        for (surface, origin) in all {
            by_slot
                .entry(surface.contribution.slot.rank())
                .or_default()
                .push((surface, origin));
        }
        for entries in by_slot.values_mut() {
            entries.sort_by(|(left, _), (right, _)| {
                left.contribution
                    .order
                    .cmp(&right.contribution.order)
                    .then_with(|| left.owner.cmp(&right.owner))
                    .then_with(|| {
                        left.contribution
                            .surface_id
                            .cmp(&right.contribution.surface_id)
                    })
            });
        }
        let mut take = |slot: UiSlot| -> Vec<(UiSurface, ActionOrigin)> {
            by_slot.remove(&slot.rank()).unwrap_or_default()
        };
        let top = take(UiSlot::Top);
        let left = take(UiSlot::Left);
        let center = take(UiSlot::Center);
        let right = take(UiSlot::Right);
        let bottom = take(UiSlot::Bottom);

        let theme = self.theme;
        let mut root = div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.base_bg())
            .text_color(theme.text_primary());
        if matches!(
            window.window_decorations(),
            gpui::Decorations::Client { .. }
        ) {
            root = root.child(self.render_titlebar(window, cx));
        }
        let mut content = div()
            .flex_1()
            .min_h(px(0.))
            .flex()
            .flex_col()
            .gap(px(12.))
            .p(px(16.))
            .pb(px(72.))
            .font_stack(UI_FONT)
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _window, cx| {
                if this.graph_drag.is_none() {
                    return;
                }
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
                    let was_dragging = this.graph_drag.is_some();
                    this.end_graph_drag();
                    if was_dragging {
                        cx.notify();
                    }
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _event, _window, cx| {
                    let was_dragging = this.graph_drag.is_some();
                    this.end_graph_drag();
                    if was_dragging {
                        cx.notify();
                    }
                }),
            );
        if !top.is_empty() {
            content = content.child(render_slot_full_width(&top, theme, graph_view, cx));
        }
        let mut middle = div()
            .flex()
            .flex_row()
            .gap(px(12.))
            .flex_1()
            .min_h(px(0.))
            .min_w(px(0.))
            .overflow_hidden();
        if !left.is_empty() {
            middle = middle.child(render_slot_column(
                "clevis-ui-slot-left",
                Some(px(272.)),
                &left,
                theme,
                graph_view,
                cx,
            ));
        }
        if !center.is_empty() {
            middle = middle.child(render_slot_column(
                "clevis-ui-slot-center",
                None,
                &center,
                theme,
                graph_view,
                cx,
            ));
        } else if !left.is_empty() && !right.is_empty() {
            middle = middle.child(div().flex_1().min_w(px(0.)));
        }
        if !right.is_empty() {
            middle = middle.child(render_slot_column(
                "clevis-ui-slot-right",
                Some(px(340.)),
                &right,
                theme,
                graph_view,
                cx,
            ));
        }
        content = content.child(middle);
        if !bottom.is_empty() {
            content = content.child(render_slot_full_width(&bottom, theme, graph_view, cx));
        }
        if let Ok(mut state) = self.interaction.lock() {
            state.render_generation = state.render_generation.wrapping_add(1);
        }
        root.child(content).child(self.render_settings_orb(cx))
    }
}
