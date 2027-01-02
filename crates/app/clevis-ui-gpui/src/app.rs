use crate::admin::{self, AdminView};
use crate::control::ControlClient;
use crate::interaction::{
    collect_surface_elements, element_key_for, sort_elements,
    InteractiveElement as UiInteractiveElement, SharedInteraction, TextInputError,
};
use crate::kernel::KernelUiState;
use crate::model::{
    category_label, effective_settings_category, settings_categories, ActionOrigin, DetailPage,
    Notice, PendingAction, SettingsState, SETTINGS_SHELL_ANIMATION_MS,
};
use crate::overlay::{self, OverlaySpec, OverlayTween};
use crate::render::{
    self, AccentColor, AppearanceRuntime, AppearanceSettings, FontStackExt, GraphView, Theme,
    ThemeMode, MONO_FONT, UI_FONT,
};
use crate::worker::{spawn_worker, WorkerCommand, WorkerEvent};
use clevis_rpc::{AuditEvent, ControlSnapshot};
use clevis_ui::{UiChrome, UiNode, UiSlot, UiSurface, UiTone};
use gpui::prelude::*;
use gpui::{
    div, px, rems, Animation, AnimationExt, AnyElement, Context, FontWeight, KeyDownEvent,
    MouseButton, MouseMoveEvent, Pixels, Render, SharedString, Task, Window,
};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

const MEDIA_CACHE_LIMIT: usize = 64;
const OVERLAY_DRAG_THRESHOLD: f32 = 4.0;
const ACTION_SUPPRESS_AFTER_DRAG: Duration = Duration::from_millis(450);

struct OverlayDrag {
    key: String,
    start_pointer: (f32, f32),
    start_left: f32,
    start_top: f32,
    width: f32,
    height: f32,
    moved: bool,
    origin: ActionOrigin,
    node_id: String,
    action: Option<String>,
    payload: Option<Value>,
    modal_backdrop: bool,
}

#[derive(Clone)]
struct DismissTarget {
    origin: ActionOrigin,
    node_id: String,
    action: String,
}

fn media_cache_key(kind: clevis_ui::UiMediaKind, src: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let tag: u64 = match kind {
        clevis_ui::UiMediaKind::Png => 1,
        clevis_ui::UiMediaKind::Svg => 2,
    };
    hash ^= tag;
    hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    for &byte in src.as_bytes() {
        hash ^= byte as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

pub struct ClevisUi {
    theme: Theme,
    #[cfg(target_os = "windows")]
    dwm_dark_applied: Option<bool>,
    appearance: AppearanceSettings,
    system_dark: bool,
    appearance_runtime: Arc<std::sync::Mutex<AppearanceRuntime>>,
    appearance_sub: Option<gpui::Subscription>,
    stop: Arc<AtomicBool>,
    worker_handle: Option<JoinHandle<()>>,
    interaction: SharedInteraction,
    pub(crate) cmd_tx: Sender<WorkerCommand>,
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
    graph_manual_view: bool,
    show_activity: bool,
    settings: SettingsState,
    settings_close_task: Option<Task<()>>,
    kernel_ui: KernelUiState,
    kernel_selected_plugins: BTreeSet<String>,
    kernel_view_instance: Option<String>,
    kernel_tree_mode: crate::kernel::TreeViewMode,
    kernel_tree_folder: String,
    kernel_repo_folder: String,
    kernel_sidebar_collapsed: bool,
    kernel_create_open: bool,
    kernel_tree_density: crate::kernel::TreeDensity,
    kernel_detail_plugin: Option<String>,
    kernel_instance_menu: Option<String>,
    window_title: String,
    multi_window: bool,
    pending: Option<PendingAction>,
    notice: Option<Notice>,
    launch_entries: Vec<crate::launch::LaunchEntryView>,
    launch_error: Option<String>,
    launch_feedback: Option<Notice>,
    launch_page: usize,
    pub(crate) input_focus: gpui::FocusHandle,
    pub(crate) input_states: BTreeMap<String, crate::input::TextInputState>,
    pub(crate) focused_input: Option<crate::input::FocusedInput>,
    /// Collapsed collapsible reasoning blocks keyed by element key. Real
    /// reasoning is expanded by default so thinking content is visible; the
    /// header toggles individual blocks closed or open.
    markdown_reasoning_closed: BTreeSet<String>,
    media_cache: RefCell<BTreeMap<u64, Arc<gpui::Image>>>,
    overlay_states: BTreeMap<String, OverlayTween>,
    /// Overlays that left the surface tree and are still fading out.
    exiting_overlays: BTreeMap<String, overlay::ExitingOverlay>,
    /// Last synced spec per active overlay key (source for exit ghosts).
    overlay_specs: BTreeMap<String, OverlaySpec>,
    /// Whether the previous rendered frame showed the settings window.
    last_overlay_window: Option<bool>,
    overlay_manual_positions: BTreeMap<String, (f32, f32)>,
    overlay_drag: Option<OverlayDrag>,
    suppress_actions_until: Option<Instant>,
    dismiss_targets: Vec<DismissTarget>,
    last_viewport: (f32, f32),
    spinner_epoch: Instant,
    spinner_visible: bool,
    spinner_running: bool,
    spinner_task: Option<Task<()>>,
    _poll_task: Task<()>,
}

impl ClevisUi {
    pub fn new(
        cx: &mut Context<Self>,
        client: ControlClient,
        appearance: AppearanceSettings,
        appearance_runtime: Arc<std::sync::Mutex<AppearanceRuntime>>,
        stop: Arc<AtomicBool>,
        interaction: SharedInteraction,
        _window_scope: Option<String>,
        window_title: String,
        multi_window: bool,
    ) -> Self {
        let worker_stop = stop.clone();
        let (cmd_tx, event_rx, worker_handle) = spawn_worker(client, worker_stop);
        let input_focus = cx.focus_handle();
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
                    for command in state.pending_text_inputs.drain(..) {
                        let _ = command.respond.send(Err(TextInputError::NotRunning(
                            "UI is shutting down".into(),
                        )));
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
                        let result = this.handle_interaction_click(&command.id, cx);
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
            let text_inputs = poll_interaction
                .lock()
                .map(|mut state| std::mem::take(&mut state.pending_text_inputs))
                .unwrap_or_default();
            if !text_inputs.is_empty() {
                let target_generation = poll_interaction
                    .lock()
                    .map(|state| state.render_generation.wrapping_add(1))
                    .unwrap_or(0);
                let mut results = Vec::new();
                let updated = this.update(cx, |this, cx| {
                    for command in text_inputs {
                        let result = this.handle_text_input_command(&command.id, &command.text, cx);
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
        let mut ui = Self {
            theme: Theme::from_appearance(appearance, true),
            #[cfg(target_os = "windows")]
            dwm_dark_applied: None,
            appearance,
            system_dark: true,
            appearance_runtime,
            appearance_sub: None,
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
            graph_manual_view: false,
            show_activity: false,
            settings: SettingsState::default(),
            settings_close_task: None,
            kernel_ui: KernelUiState::default(),
            kernel_selected_plugins: BTreeSet::new(),
            kernel_view_instance: None,
            kernel_tree_mode: crate::kernel::TreeViewMode::default(),
            kernel_tree_folder: String::new(),
            kernel_repo_folder: String::new(),
            kernel_sidebar_collapsed: false,
            kernel_create_open: false,
            kernel_tree_density: crate::kernel::TreeDensity::default(),
            kernel_detail_plugin: None,
            kernel_instance_menu: None,
            window_title,
            multi_window,
            pending: None,
            notice: None,
            launch_entries: Vec::new(),
            launch_error: None,
            launch_feedback: None,
            launch_page: 0,
            input_focus,
            input_states: BTreeMap::new(),
            focused_input: None,
            markdown_reasoning_closed: BTreeSet::new(),
            media_cache: RefCell::new(BTreeMap::new()),
            overlay_states: BTreeMap::new(),
            exiting_overlays: BTreeMap::new(),
            overlay_specs: BTreeMap::new(),
            last_overlay_window: None,
            overlay_manual_positions: BTreeMap::new(),
            overlay_drag: None,
            suppress_actions_until: None,
            dismiss_targets: Vec::new(),
            last_viewport: (1640.0, 920.0),
            spinner_epoch: Instant::now(),
            spinner_visible: false,
            spinner_running: false,
            spinner_task: None,
            _poll_task: poll_task,
        };
        ui.sync_interaction_elements();
        ui
    }

    pub(crate) fn media_image(
        &self,
        kind: clevis_ui::UiMediaKind,
        src: &str,
    ) -> Option<Arc<gpui::Image>> {
        let key = media_cache_key(kind, src);
        if let Some(image) = self.media_cache.borrow().get(&key).cloned() {
            return Some(image);
        }
        let bytes = clevis_ui::media::decode_media_data_uri(src, kind).ok()?;
        let format = match kind {
            clevis_ui::UiMediaKind::Png => gpui::ImageFormat::Png,
            clevis_ui::UiMediaKind::Svg => gpui::ImageFormat::Svg,
        };
        let image = Arc::new(gpui::Image::from_bytes(format, bytes));
        let mut cache = self.media_cache.borrow_mut();
        if cache.len() >= MEDIA_CACHE_LIMIT {
            cache.clear();
        }
        cache.insert(key, image.clone());
        Some(image)
    }

    /// Current spinner rotation phase derived from wall-clock time. The
    /// spinner animation ticker repaints while a spinner is visible so the
    /// ticks rotate at ~30 fps; reduce_motion pins the phase to a static frame.
    pub(crate) fn spinner_phase(&self) -> f32 {
        let elapsed_ms = self.spinner_epoch.elapsed().as_secs_f32() * 1000.0;
        let turns = elapsed_ms / crate::components::SPINNER_DURATION_MS as f32;
        turns - turns.floor()
    }

    fn sync_spinner_animation(&mut self, cx: &mut Context<Self>, visible: bool) {
        let reduce_motion = cx.reduce_motion();
        let active = visible && !reduce_motion;
        self.spinner_visible = visible;
        if active && !self.spinner_running {
            self.spinner_running = true;
            self.spinner_task = Some(cx.spawn(async move |this, cx| loop {
                cx.background_executor()
                    .timer(Duration::from_millis(crate::components::SPINNER_FRAME_MS))
                    .await;
                let keep = this
                    .update(cx, |ui, cx| {
                        if !ui.spinner_visible || cx.reduce_motion() {
                            ui.spinner_running = false;
                            false
                        } else {
                            cx.notify();
                            true
                        }
                    })
                    .unwrap_or(false);
                if !keep {
                    break;
                }
            }));
        } else if !active && self.spinner_running {
            self.spinner_running = false;
            self.spinner_task = None;
        }
    }

    pub fn observe_appearance(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let subscription = cx.observe_window_appearance(window, |this, window, cx| {
            this.refresh_theme(window);
            cx.notify();
        });
        self.appearance_sub = Some(subscription);
    }

    fn refresh_theme(&mut self, window: &Window) {
        self.system_dark = !matches!(
            window.appearance(),
            gpui::WindowAppearance::Light | gpui::WindowAppearance::VibrantLight
        );
        let effective = Theme::from_appearance(self.appearance, self.system_dark);
        if effective != self.theme {
            self.theme = effective;
        }
        if let Ok(mut runtime) = self.appearance_runtime.lock() {
            let next = AppearanceRuntime {
                settings: self.appearance,
                effective,
            };
            if *runtime != next {
                *runtime = next;
            }
        }
    }

    pub(crate) fn sync_overlay_states(
        &mut self,
        overlays: &[OverlaySpec],
        width: f32,
        height: f32,
        animate: bool,
        allow_exit: bool,
        cx: &mut Context<Self>,
    ) {
        let now = Instant::now();
        let poses = overlay::compute_poses(overlays, width, height, &self.overlay_manual_positions);
        let dragging_key = self.overlay_drag.as_ref().map(|drag| drag.key.clone());
        if let Some(delay) = overlay::update_overlay_states(
            &mut self.overlay_states,
            &mut self.exiting_overlays,
            &mut self.overlay_specs,
            overlays,
            &poses,
            animate,
            allow_exit,
            dragging_key.as_deref(),
            now,
        ) {
            let wait = delay + Duration::from_millis(80);
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(wait).await;
                let _ = this.update(cx, |ui, cx| {
                    if ui.prune_exiting_overlays() {
                        cx.notify();
                    }
                });
            })
            .detach();
        }
    }

    /// Removes finished exit ghosts; returns whether anything was removed.
    fn prune_exiting_overlays(&mut self) -> bool {
        let now = Instant::now();
        let before = self.exiting_overlays.len();
        self.exiting_overlays
            .retain(|_, ghost| ghost.tween.is_animating(now));
        self.exiting_overlays.len() != before
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn begin_overlay_drag(
        &mut self,
        key: String,
        left: f32,
        top: f32,
        width: f32,
        height: f32,
        pointer: (f32, f32),
        origin: ActionOrigin,
        node_id: String,
        action: Option<String>,
        payload: Option<Value>,
        modal_backdrop: bool,
    ) {
        self.suppress_actions_until = None;
        self.overlay_drag = Some(OverlayDrag {
            key,
            start_pointer: pointer,
            start_left: left,
            start_top: top,
            width,
            height,
            moved: false,
            origin,
            node_id,
            action,
            payload,
            modal_backdrop,
        });
    }

    pub(crate) fn update_overlay_drag(&mut self, px: f32, py: f32, cx: &mut Context<Self>) {
        let Some(drag) = self.overlay_drag.as_mut() else {
            return;
        };
        let dx = px - drag.start_pointer.0;
        let dy = py - drag.start_pointer.1;
        if !drag.moved && dx * dx + dy * dy >= OVERLAY_DRAG_THRESHOLD * OVERLAY_DRAG_THRESHOLD {
            drag.moved = true;
        }
        if !drag.moved {
            return;
        }
        let (left, top) = overlay::clamp_manual_position(
            drag.start_left + dx,
            drag.start_top + dy,
            drag.width,
            drag.height,
            self.last_viewport.0,
            self.last_viewport.1,
            drag.modal_backdrop,
        );
        let key = drag.key.clone();
        let width = drag.width;
        let height = drag.height;
        self.overlay_manual_positions
            .insert(key.clone(), (left, top));
        if let Some(tween) = self.overlay_states.get_mut(&key) {
            let opacity = tween.to.opacity;
            let pose = overlay::OverlayPose {
                x: left,
                y: top,
                width,
                height,
                opacity,
            };
            tween.from = pose;
            tween.to = pose;
            tween.duration_ms = 0;
            tween.generation = tween.generation.wrapping_add(1);
            tween.started_at = Instant::now();
        }
        cx.notify();
    }

    pub(crate) fn end_overlay_drag(&mut self, activate: bool, cx: &mut Context<Self>) {
        if let Some(drag) = self.overlay_drag.take() {
            if drag.moved {
                self.suppress_actions_until = Some(Instant::now() + ACTION_SUPPRESS_AFTER_DRAG);
                cx.notify();
            } else if activate {
                if let Some(action) = drag.action {
                    self.on_node_action(drag.origin, drag.node_id, action, drag.payload, cx);
                    cx.notify();
                }
            }
        }
    }

    pub(crate) fn clear_action_suppression(&mut self) {
        self.suppress_actions_until = None;
    }

    pub(crate) fn take_action_suppression(&mut self) -> bool {
        if let Some(until) = self.suppress_actions_until.take() {
            return Instant::now() < until;
        }
        false
    }

    pub(crate) fn dismiss_overlays_outside(&mut self, cx: &mut Context<Self>) {
        if self.dismiss_targets.is_empty() {
            return;
        }
        let targets = std::mem::take(&mut self.dismiss_targets);
        for target in targets {
            self.on_node_action(target.origin, target.node_id, target.action, None, cx);
        }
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
            focused: self.focused_plugin.as_deref(),
            folder: self.folder_path.as_str(),
            graph_zoom: self.graph_zoom,
            show_activity: self.show_activity,
            settings_open: self.settings.is_visible(),
            pending: self.pending.as_ref(),
            notice: self.notice.as_ref(),
            launch_entries: &self.launch_entries,
            launch_error: self.launch_error.as_deref(),
            launch_feedback: self.launch_feedback.as_ref(),
            launch_page: self.launch_page,
            appearance: self.appearance,
            system_dark: self.system_dark,
            kernel_state: &self.kernel_ui,
            kernel_selected_plugins: &self.kernel_selected_plugins,
            kernel_view_instance: self.kernel_view_instance.as_deref(),
            kernel_tree_mode: self.kernel_tree_mode,
            kernel_tree_folder: &self.kernel_tree_folder,
            kernel_repo_folder: &self.kernel_repo_folder,
            kernel_sidebar_collapsed: self.kernel_sidebar_collapsed,
            kernel_create_open: self.kernel_create_open,
            kernel_tree_density: self.kernel_tree_density,
            kernel_detail_plugin: self.kernel_detail_plugin.as_deref(),
            kernel_instance_menu: self.kernel_instance_menu.as_deref(),
        }
    }

    fn settings_categories_with(&self, local: &[UiSurface]) -> Vec<String> {
        settings_categories(
            local
                .iter()
                .filter(|surface| surface.contribution.window == "settings")
                .chain(
                    self.remote_surfaces
                        .iter()
                        .filter(|surface| surface.contribution.window == "settings"),
                ),
        )
    }

    fn clear_settings_selection(&mut self) {
        self.selected_plugin = None;
        self.detail_page = DetailPage::default();
        self.interface_path = None;
        self.pending = None;
        self.reset_graph_view();
    }

    fn open_settings(&mut self) {
        let _cancelled = self.settings_close_task.take();
        self.overlay_drag = None;
        self.dismiss_targets.clear();
        let _ = self.settings.open();
    }

    fn close_settings(&mut self, cx: &mut Context<Self>) {
        if !self.settings.is_open() && !self.settings.is_closing() {
            return;
        }
        if self.settings.is_closing() && !self.settings.is_open() {
            return;
        }
        let animate = !cx.reduce_motion();
        if let Some(generation) = self.settings.start_close(animate) {
            self.settings_close_task = Some(cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(SETTINGS_SHELL_ANIMATION_MS))
                    .await;
                let _ = this.update(cx, |ui, cx| {
                    if ui.settings.finish_close(generation) {
                        ui.clear_settings_selection();
                        ui.sync_interaction_elements();
                        cx.notify();
                    }
                });
            }));
            self.sync_interaction_elements();
        } else {
            let _cancelled = self.settings_close_task.take();
            self.clear_settings_selection();
            self.sync_interaction_elements();
        }
    }

    fn collect_interaction_elements(&self) -> Vec<UiInteractiveElement> {
        let mut elements = vec![UiInteractiveElement {
            id: "shell.settings.orb".into(),
            node_id: "shell.settings.orb".into(),
            kind: "button".into(),
            subtitle: None,
            label: crate::i18n::localize(if self.settings.is_open() {
                "Close settings"
            } else {
                "Settings"
            }),
            action: "admin.settings.toggle".into(),
            payload: None,
            selected: self.settings.is_open(),
            disabled: false,
            origin: "local".into(),
            owner: None,
            surface_id: None,
            seq: None,
            slot: "bottom".into(),
            order: 0,
            depth: None,
            value: None,
            change_action: None,
            escape_action: None,
            editable: None,
        }];
        if self.settings.is_visible() {
            let local = {
                let view = self.admin_view();
                admin::local_surfaces(&view)
            };
            let categories = self.settings_categories_with(&local);
            let active =
                effective_settings_category(self.settings.category(), &categories).to_string();
            for category in &categories {
                elements.push(UiInteractiveElement {
                    id: format!("shell.settings.category.{category}"),
                    node_id: format!("shell.settings.category.{category}"),
                    kind: "button".into(),
                    subtitle: None,
                    label: category_label(category),
                    action: "admin.settings.category".into(),
                    payload: Some(json!({ "category": category })),
                    selected: category == &active,
                    disabled: false,
                    origin: "local".into(),
                    owner: None,
                    surface_id: None,
                    seq: None,
                    slot: "left".into(),
                    order: 0,
                    depth: None,
                    value: None,
                    change_action: None,
                    escape_action: None,
                    editable: None,
                });
            }
            for surface in local.iter().filter(|surface| {
                surface.contribution.window == "settings"
                    && surface.contribution.category_or_default() == active.as_str()
            }) {
                collect_surface_elements(surface, &ActionOrigin::Local, &mut elements);
            }
            let mut remote: Vec<&UiSurface> = self
                .remote_surfaces
                .iter()
                .filter(|surface| {
                    surface.contribution.window == "settings"
                        && surface.contribution.category_or_default() == active.as_str()
                })
                .collect();
            sort_remote_surfaces(&mut remote);
            for surface in remote {
                let origin = ActionOrigin::Remote {
                    owner: surface.owner.clone(),
                    surface_id: surface.contribution.surface_id.clone(),
                    seq: surface.seq,
                };
                collect_surface_elements(surface, &origin, &mut elements);
            }
        } else {
            let mut remote: Vec<&UiSurface> = self
                .remote_surfaces
                .iter()
                .filter(|surface| {
                    surface.contribution.window == "home" || surface.contribution.window == "main"
                })
                .collect();
            sort_remote_surfaces(&mut remote);
            for surface in remote {
                let origin = ActionOrigin::Remote {
                    owner: surface.owner.clone(),
                    surface_id: surface.contribution.surface_id.clone(),
                    seq: surface.seq,
                };
                collect_surface_elements(surface, &origin, &mut elements);
            }
        }
        sort_elements(&mut elements);
        elements
    }

    pub(crate) fn sync_interaction_elements(&mut self) {
        let mut elements = self.collect_interaction_elements();
        let declared: Vec<(String, Option<String>, bool)> = elements
            .iter()
            .filter(|element| element.kind == "text_input")
            .map(|element| (element.id.clone(), element.value.clone(), element.disabled))
            .collect();
        for (key, value, _disabled) in &declared {
            if let Some(state) = self.input_states.get_mut(key) {
                if state.last_declared != *value {
                    let text = value.clone().unwrap_or_default();
                    state.text = text.clone();
                    state.cursor = crate::input::utf16_len(&state.text);
                    state.anchor = None;
                    state.marked = None;
                    state.last_declared = value.clone();
                    state.last_committed = Some(text);
                }
            }
        }
        if let Some(focused) = self.focused_input.clone() {
            match elements.iter().find(|element| element.id == focused.key) {
                Some(element) if element.kind == "text_input" && !element.disabled => {
                    if let Some(current) = self.focused_input.as_mut() {
                        current.origin = element_origin(element);
                        current.action = element.action.clone();
                        current.change_action = element.change_action.clone();
                        current.payload = element.payload.clone();
                    }
                }
                _ => {
                    self.focused_input = None;
                }
            }
        }
        let valid: BTreeSet<String> = declared.iter().map(|(key, _, _)| key.clone()).collect();
        self.input_states.retain(|key, _| valid.contains(key));
        for element in elements.iter_mut() {
            if element.kind == "text_input" {
                let text = self
                    .input_states
                    .get(&element.id)
                    .map(|state| state.text.clone())
                    .unwrap_or_else(|| element.value.clone().unwrap_or_default());
                element.value = Some(text);
            }
        }
        sort_elements(&mut elements);
        if let Ok(mut state) = self.interaction.lock() {
            state.elements = elements;
        }
    }

    fn handle_interaction_click(&mut self, id: &str, cx: &mut Context<Self>) -> Result<(), String> {
        let elements = self.collect_interaction_elements();
        let element = elements
            .into_iter()
            .find(|element| element.id == id)
            .ok_or_else(|| format!("unknown or stale interactive element: {id}"))?;
        if element.kind == "text_input" {
            return Err(format!(
                "interactive element is not clickable (use type_text): {id}"
            ));
        }
        if element.disabled {
            return Err(format!("interactive element is disabled: {id}"));
        }
        let origin = element_origin(&element);
        self.on_node_action(origin, element.node_id, element.action, element.payload, cx);
        Ok(())
    }

    fn handle_text_input_command(
        &mut self,
        id: &str,
        text: &str,
        cx: &mut Context<Self>,
    ) -> Result<UiInteractiveElement, TextInputError> {
        let elements = self.collect_interaction_elements();
        let element = elements
            .iter()
            .find(|element| element.id == id)
            .cloned()
            .ok_or_else(|| {
                TextInputError::NotFound(format!("unknown interactive element: {id}"))
            })?;
        if element.kind != "text_input" {
            return Err(TextInputError::NotEditable(format!(
                "interactive element is not editable: {id} (kind: {})",
                element.kind
            )));
        }
        if element.disabled {
            return Err(TextInputError::Disabled(format!(
                "interactive element is disabled: {id}"
            )));
        }
        let declared = element.value.clone();
        {
            let state = self.input_states.entry(id.to_string()).or_insert_with(|| {
                crate::input::TextInputState {
                    text: String::new(),
                    cursor: 0,
                    anchor: None,
                    marked: None,
                    last_declared: declared.clone(),
                    last_committed: Some(declared.clone().unwrap_or_default()),
                }
            });
            state.text = text.to_string();
            state.cursor = crate::input::utf16_len(text);
            state.anchor = None;
            state.marked = None;
            state.last_declared = declared;
        }
        if self
            .focused_input
            .as_ref()
            .map(|focused| focused.key == id)
            .unwrap_or(false)
        {
            if let Some(focused) = self.focused_input.as_mut() {
                focused.origin = element_origin(&element);
                focused.action = element.action.clone();
                focused.change_action = element.change_action.clone();
                focused.payload = element.payload.clone();
            }
        }
        self.sync_interaction_elements();
        cx.notify();
        let live = self
            .interaction
            .lock()
            .ok()
            .and_then(|state| state.elements.iter().find(|entry| entry.id == id).cloned());
        Ok(live.unwrap_or_else(|| {
            let mut updated = element;
            updated.value = Some(text.to_string());
            updated
        }))
    }

    fn apply_events(&mut self, events: Vec<WorkerEvent>) {
        for event in events {
            match event {
                WorkerEvent::Admin {
                    snapshot,
                    audit,
                    launch,
                    launch_error,
                    error,
                } => {
                    if let Some(snapshot) = snapshot {
                        self.audit = audit;
                        self.folder_path = admin::resolve_folder(&snapshot, &self.folder_path);
                        if !self.graph_manual_view && self.focused_plugin.is_none() {
                            let (zoom, pan_x, pan_y) = admin::graph_fit_view(&snapshot);
                            self.graph_zoom = zoom;
                            self.graph_pan = (pan_x, pan_y);
                        }
                        self.snapshot = Some(snapshot);
                        self.ensure_selection();
                    }
                    self.admin_error = error;
                    if let Some(launch) = launch {
                        self.launch_entries = launch;
                        let total_pages = if self.launch_entries.is_empty() {
                            1
                        } else {
                            self.launch_entries
                                .len()
                                .div_ceil(crate::admin::LAUNCH_PAGE_SIZE)
                        };
                        if self.launch_page >= total_pages {
                            self.launch_page = total_pages - 1;
                        }
                    }
                    self.launch_error = launch_error;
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
                    let notice = Notice { text, tone };
                    self.notice = Some(notice.clone());
                    self.launch_feedback = Some(notice);
                }
                WorkerEvent::Kernel { state } => {
                    self.kernel_ui = *state;
                    let selected = &mut self.kernel_selected_plugins;
                    selected.retain(|plugin_id| {
                        self.kernel_ui
                            .plugins
                            .iter()
                            .any(|plugin| plugin.available && &plugin.id == plugin_id)
                    });
                    if let Some(view_id) = &self.kernel_view_instance {
                        let exists = self
                            .kernel_ui
                            .list
                            .as_ref()
                            .map(|list| list.vkernels.iter().any(|info| &info.id == view_id))
                            .unwrap_or(false);
                        if !exists {
                            self.kernel_view_instance = None;
                        }
                    }
                }
                WorkerEvent::PackageResult {
                    id,
                    format,
                    message,
                    tone,
                } => {
                    let text = if message.trim().is_empty() {
                        format!("Package {format} for {id} finished")
                    } else {
                        message
                    };
                    let notice = Notice { text, tone };
                    self.notice = Some(notice.clone());
                    self.launch_feedback = Some(notice);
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
        self.open_settings();
        self.focused_plugin = Some(plugin_id.to_string());
        self.selected_plugin = None;
        self.detail_page = DetailPage::default();
        self.interface_path = None;
        self.pending = None;
        self.graph_manual_view = true;
        self.graph_zoom = crate::graph::FOCUS_ZOOM;
        self.graph_drag = None;
        self.graph_pan = self
            .snapshot
            .as_ref()
            .and_then(|snapshot| admin::graph_focus_pan(snapshot, plugin_id, self.graph_zoom))
            .unwrap_or((crate::graph::DEFAULT_PAN_X, crate::graph::DEFAULT_PAN_Y));
    }

    fn set_graph_zoom(&mut self, zoom: f32) {
        self.graph_manual_view = true;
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
                self.graph_manual_view = true;
            }
        }
    }

    pub(crate) fn end_graph_drag(&mut self) {
        self.graph_drag = None;
    }

    pub(crate) fn reset_graph_view(&mut self) {
        self.focused_plugin = None;
        self.graph_manual_view = false;
        if let Some(snapshot) = self.snapshot.as_ref() {
            let (zoom, pan_x, pan_y) = admin::graph_fit_view(snapshot);
            self.graph_zoom = zoom;
            self.graph_pan = (pan_x, pan_y);
        } else {
            self.graph_zoom = 1.0;
            self.graph_pan = (crate::graph::DEFAULT_PAN_X, crate::graph::DEFAULT_PAN_Y);
        }
        self.graph_drag = None;
    }

    pub(crate) fn on_node_action(
        &mut self,
        origin: ActionOrigin,
        node_id: String,
        action: String,
        payload: Option<Value>,
        cx: &mut Context<Self>,
    ) {
        if self.take_action_suppression() {
            return;
        }
        // Commit a dirty focused text input before dispatching the clicked
        // action, so a Send button receives the current draft via
        // change_action before its own action callback (both keep the same
        // surface seq when change_action returns no updated surface).
        self.commit_focused_change(cx);
        self.on_node_action_with_value(origin, node_id, action, payload, None, cx);
    }

    fn auto_focus_visible_input(
        &mut self,
        entries: &[(UiSurface, ActionOrigin)],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        type AutoFocus = (
            String,
            Option<String>,
            String,
            Option<String>,
            Option<Value>,
            Option<String>,
            Option<String>,
            bool,
        );
        fn find_autofocus(node: &UiNode) -> Option<AutoFocus> {
            match node {
                UiNode::TextInput {
                    id,
                    value,
                    action,
                    change_action,
                    payload,
                    disabled,
                    autofocus,
                    escape_action,
                    image_paste_action,
                    live_change,
                    ..
                } if *autofocus && !*disabled => Some((
                    id.clone(),
                    value.clone(),
                    action.clone(),
                    change_action.clone(),
                    payload.clone(),
                    escape_action.clone(),
                    image_paste_action.clone(),
                    *live_change,
                )),
                _ => node.children().iter().find_map(find_autofocus),
            }
        }
        fn find_overlay_autofocus(node: &UiNode) -> Option<AutoFocus> {
            if matches!(node, UiNode::Overlay { .. }) {
                return node.children().iter().find_map(find_autofocus);
            }
            node.children().iter().find_map(find_overlay_autofocus)
        }
        let mut target: Option<(ActionOrigin, AutoFocus)> = None;
        for (surface, origin) in entries {
            if let Some(found) = find_overlay_autofocus(&surface.contribution.root) {
                target = Some((origin.clone(), found));
                break;
            }
        }
        if target.is_none() {
            for (surface, origin) in entries {
                if let Some(found) = find_autofocus(&surface.contribution.root) {
                    target = Some((origin.clone(), found));
                    break;
                }
            }
        }
        let Some((
            origin,
            (
                id,
                value,
                action,
                change_action,
                payload,
                escape_action,
                image_paste_action,
                live_change,
            ),
        )) = target
        else {
            return;
        };
        let key = element_key_for(&origin, &id);
        if self
            .focused_input
            .as_ref()
            .map(|focused| focused.key == key)
            .unwrap_or(false)
        {
            return;
        }
        self.focus_text_input(
            crate::input::FocusedInput {
                key,
                origin,
                node_id: id,
                action,
                change_action,
                payload,
                escape_action,
                image_paste_action,
                live_change,
            },
            value,
            window,
            cx,
        );
    }

    pub(crate) fn on_node_action_with_value(
        &mut self,
        origin: ActionOrigin,
        node_id: String,
        action: String,
        payload: Option<Value>,
        value: Option<Value>,
        cx: &mut Context<Self>,
    ) {
        // Shell actions belong to the renderer: a contributed surface (for
        // example the sidebar settings row) may ask the shell to open or close
        // the settings page without any control-plane grant.
        if action == "shell.settings.open" {
            self.open_settings();
            if let Some(category) = payload
                .as_ref()
                .and_then(|payload| payload.get("category"))
                .and_then(Value::as_str)
            {
                self.settings.select_category(category);
            }
            self.sync_interaction_elements();
            cx.notify();
            return;
        }
        match origin {
            ActionOrigin::Local => self.on_local_action(&action, payload, cx),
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
                    value,
                });
                let _ = action;
            }
        }
        self.sync_interaction_elements();
    }

    /// Whether a collapsible Markdown reasoning block is expanded.
    pub(crate) fn markdown_reasoning_open(&self, key: &str) -> bool {
        !self.markdown_reasoning_closed.contains(key)
    }

    pub(crate) fn toggle_markdown_reasoning(&mut self, key: &str) {
        if !self.markdown_reasoning_closed.remove(key) {
            self.markdown_reasoning_closed.insert(key.to_string());
        }
    }

    /// Resolves the /common/storage mount for a UI owner plugin so pasted
    /// clipboard images can be stored under its isolated namespace.
    pub(crate) fn storage_mount_for_owner(&self, owner: &str) -> String {
        self.snapshot
            .as_ref()
            .and_then(|snapshot| {
                snapshot
                    .plugins
                    .iter()
                    .find(|plugin| plugin.plugin_id == owner)
            })
            .and_then(|plugin| {
                plugin
                    .manifest
                    .as_ref()
                    .and_then(|manifest| manifest.mount.clone())
                    .or_else(|| plugin.declared_mount.clone())
            })
            .unwrap_or_else(|| format!("/ui/{owner}"))
    }

    pub(crate) fn set_input_notice(&mut self, text: &str, success: bool) {
        self.notice = Some(Notice {
            text: text.to_string(),
            tone: if success {
                UiTone::Success
            } else {
                UiTone::Danger
            },
        });
    }

    fn apply_appearance(&mut self, cx: &mut Context<Self>) {
        self.theme = Theme::from_appearance(self.appearance, self.system_dark);
        if let Ok(mut runtime) = self.appearance_runtime.lock() {
            *runtime = AppearanceRuntime {
                settings: self.appearance,
                effective: self.theme,
            };
        }
        let _ = self.cmd_tx.send(WorkerCommand::SaveAppearance {
            mode: self.appearance.mode.name().to_string(),
            accent: self.appearance.accent.name().to_string(),
            theme: self.theme.name().to_string(),
        });
        cx.notify();
    }

    fn on_local_action(&mut self, action: &str, payload: Option<Value>, cx: &mut Context<Self>) {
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
            "appearance.mode" => {
                if let Some(mode) = payload
                    .as_ref()
                    .and_then(|payload| payload.get("mode"))
                    .and_then(Value::as_str)
                    .and_then(|value| ThemeMode::parse(value).ok())
                {
                    self.appearance.mode = mode;
                    self.apply_appearance(cx);
                }
            }
            "appearance.accent" => {
                if let Some(accent) = payload
                    .as_ref()
                    .and_then(|payload| payload.get("accent"))
                    .and_then(Value::as_str)
                    .and_then(|value| AccentColor::parse(value).ok())
                {
                    self.appearance.accent = accent;
                    self.apply_appearance(cx);
                }
            }
            "appearance.preview" => {}
            "admin.refresh" => {
                let _ = self.cmd_tx.send(WorkerCommand::RefreshAdmin);
                self.notice = Some(Notice {
                    text: "Refreshing control snapshot and UI bridge".into(),
                    tone: UiTone::Info,
                });
            }
            "admin.select" | "admin.open_detail" => {
                if let Some(plugin_id) = plugin_id {
                    self.open_settings();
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
                    self.open_settings();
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
                if self.settings.is_open() {
                    self.close_settings(cx);
                } else {
                    self.open_settings();
                }
            }
            "admin.settings.category" => {
                self.kernel_instance_menu = None;
                if let Some(category) = payload
                    .as_ref()
                    .and_then(|payload| payload.get("category"))
                    .and_then(Value::as_str)
                {
                    self.settings.select_category(category);
                    self.kernel_create_open = false;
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
            "kernel.plugin.toggle" => {
                if let Some(plugin_id) = payload
                    .as_ref()
                    .and_then(|payload| payload.get("plugin"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|plugin_id| !plugin_id.is_empty())
                {
                    if !self.kernel_selected_plugins.remove(plugin_id) {
                        self.kernel_selected_plugins.insert(plugin_id.to_string());
                    }
                }
            }
            "kernel.view_instance" => {
                self.kernel_instance_menu = None;
                if let Some(id) = payload
                    .as_ref()
                    .and_then(|payload| payload.get("id"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|id| !id.is_empty())
                    .map(str::to_string)
                {
                    self.kernel_view_instance = Some(id.clone());
                    self.kernel_tree_folder.clear();
                    self.kernel_create_open = false;
                    self.kernel_detail_plugin = None;
                    self.selected_plugin = None;
                    self.focused_plugin = None;
                    self.folder_path.clear();
                    self.detail_page = DetailPage::default();
                    self.interface_path = None;
                    let _ = self.cmd_tx.send(WorkerCommand::SelectKernelView { id });
                }
            }
            "kernel.tree.mode" => {
                if let Some(mode) = payload
                    .as_ref()
                    .and_then(|payload| payload.get("mode"))
                    .and_then(Value::as_str)
                {
                    self.kernel_tree_mode = match mode {
                        "tree" => crate::kernel::TreeViewMode::Tree,
                        _ => crate::kernel::TreeViewMode::Folders,
                    };
                }
            }
            "kernel.tree.folder" => {
                if let Some(path) = payload
                    .as_ref()
                    .and_then(|payload| payload.get("path"))
                    .and_then(Value::as_str)
                {
                    self.kernel_tree_folder = clean_folder_path(path);
                    self.kernel_detail_plugin = None;
                    if let Some(mode) = payload
                        .as_ref()
                        .and_then(|value| value.get("mode"))
                        .and_then(Value::as_str)
                    {
                        self.kernel_tree_mode = match mode {
                            "tree" => crate::kernel::TreeViewMode::Tree,
                            "folders" => crate::kernel::TreeViewMode::Folders,
                            _ => self.kernel_tree_mode,
                        };
                    }
                }
            }
            "kernel.repo.folder" => {
                if let Some(path) = payload
                    .as_ref()
                    .and_then(|payload| payload.get("path"))
                    .and_then(Value::as_str)
                {
                    self.kernel_repo_folder = clean_folder_path(path);
                }
            }
            "kernel.sidebar.toggle" => {
                self.kernel_sidebar_collapsed = !self.kernel_sidebar_collapsed;
                self.kernel_instance_menu = None;
            }
            "kernel.instance.menu.toggle" if payload.is_some() => {
                let id = payload
                    .as_ref()
                    .and_then(|value| value.get("id"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if !id.is_empty() {
                    if self.kernel_instance_menu.as_deref() == Some(id) {
                        self.kernel_instance_menu = None;
                    } else {
                        self.kernel_instance_menu = Some(id.to_string());
                    }
                }
            }
            "kernel.instance.menu.close" => {
                self.kernel_instance_menu = None;
            }
            "kernel.create.open" => {
                self.kernel_create_open = true;
            }
            "kernel.create.close" => {
                self.kernel_create_open = false;
            }
            "kernel.tree.density" => {
                self.kernel_tree_density = match payload
                    .as_ref()
                    .and_then(|value| value.get("density"))
                    .and_then(Value::as_str)
                {
                    Some("detailed") => crate::kernel::TreeDensity::Detailed,
                    _ => crate::kernel::TreeDensity::Brief,
                };
            }
            "kernel.tree.plugin" => {
                let plugin_id = payload
                    .as_ref()
                    .and_then(|value| value.get("plugin_id"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_string();
                if plugin_id.is_empty()
                    || self.kernel_detail_plugin.as_deref() == Some(plugin_id.as_str())
                {
                    self.kernel_detail_plugin = None;
                } else {
                    self.kernel_detail_plugin = Some(plugin_id);
                }
            }
            "kernel.create" => {
                let id = self
                    .input_text(
                        &element_key_for(&ActionOrigin::Local, "clevis.kernel.create.id"),
                        None,
                    )
                    .trim()
                    .to_string();
                let display_name = self
                    .input_text(
                        &element_key_for(&ActionOrigin::Local, "clevis.kernel.create.name"),
                        None,
                    )
                    .trim()
                    .to_string();
                if id.is_empty() {
                    self.notice = Some(Notice {
                        text: "Enter a v-kernel name first".into(),
                        tone: UiTone::Warning,
                    });
                } else {
                    let plugins: Vec<String> =
                        self.kernel_selected_plugins.iter().cloned().collect();
                    let mut request = json!({"id": id, "plugins": plugins});
                    if !display_name.is_empty() {
                        request["display_name"] = json!(display_name);
                    }
                    self.kernel_view_instance = Some(id.clone());
                    self.kernel_tree_folder.clear();
                    self.kernel_create_open = false;
                    self.kernel_detail_plugin = None;
                    let _ = self
                        .cmd_tx
                        .send(WorkerCommand::SelectKernelView { id: id.clone() });
                    let label = format!("create v-kernel {id}");
                    let _ = self.cmd_tx.send(WorkerCommand::AdminAction {
                        label: label.clone(),
                        method: "vkernel.create".into(),
                        payload: request,
                    });
                    self.notice = Some(Notice {
                        text: format!("Requested {label}"),
                        tone: UiTone::Info,
                    });
                }
            }
            "vkernel.start" | "vkernel.stop" | "vkernel.enable" | "vkernel.disable"
            | "vkernel.switch" => {
                self.kernel_instance_menu = None;
                let id = payload
                    .as_ref()
                    .and_then(|payload| payload.get("id"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|id| !id.is_empty())
                    .map(str::to_string);
                match id {
                    Some(id) => {
                        let label = format!("{action} {id}");
                        let _ = self.cmd_tx.send(WorkerCommand::AdminAction {
                            label: label.clone(),
                            method: action.to_string(),
                            payload: json!({"id": id}),
                        });
                        self.notice = Some(Notice {
                            text: format!("Requested {label}"),
                            tone: UiTone::Info,
                        });
                    }
                    None => {
                        self.notice = Some(Notice {
                            text: format!("{action} requires a v-kernel id"),
                            tone: UiTone::Warning,
                        });
                    }
                }
            }
            "data_dir.pick" => {
                let title = crate::i18n::localize("Select new data directory");
                match crate::folder_picker::pick_folder(&title) {
                    Ok(Some(path)) => {
                        self.pending = Some(PendingAction {
                            label: format!("Migrate data_dir to {path}"),
                            method: "data_dir.migrate".into(),
                            payload: json!({"new_data_dir": path}),
                        });
                        self.notice = Some(Notice {
                            text: "Confirm the migration to the selected directory".into(),
                            tone: UiTone::Info,
                        });
                    }
                    Ok(None) => {}
                    Err(error) => {
                        self.notice = Some(Notice {
                            text: format!("Folder picker unavailable: {error}"),
                            tone: UiTone::Danger,
                        });
                    }
                }
            }
            "data_dir.migrate.request" => {
                let target = self
                    .input_text(
                        &element_key_for(&ActionOrigin::Local, "clevis.data.target"),
                        None,
                    )
                    .trim()
                    .to_string();
                if target.is_empty() {
                    self.notice = Some(Notice {
                        text: "Enter a new data directory path first".into(),
                        tone: UiTone::Warning,
                    });
                } else {
                    self.pending = Some(PendingAction {
                        label: format!("Migrate data_dir to {target}"),
                        method: "data_dir.migrate".into(),
                        payload: json!({"new_data_dir": target}),
                    });
                    self.notice = Some(Notice {
                        text: "Review the migration confirmation below".into(),
                        tone: UiTone::Info,
                    });
                }
            }
            "launch.page.prev" => {
                self.launch_page = self.launch_page.saturating_sub(1);
            }
            "launch.page.next" => {
                self.launch_page = self.launch_page.saturating_add(1);
            }
            "launch.package" => {
                let id = payload
                    .as_ref()
                    .and_then(|payload| payload.get("id"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|id| !id.is_empty());
                let format = payload
                    .as_ref()
                    .and_then(|payload| payload.get("format"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|format| !format.is_empty());
                match (id, format) {
                    (Some(id), Some(format)) => {
                        let _ = self.cmd_tx.send(WorkerCommand::PackageLaunch {
                            id: id.to_string(),
                            format: format.to_string(),
                        });
                        let feedback = Notice {
                            text: format!("Building {format} for {id}..."),
                            tone: UiTone::Info,
                        };
                        self.notice = Some(feedback.clone());
                        self.launch_feedback = Some(feedback);
                    }
                    _ => {
                        let feedback = Notice {
                            text: "Package request requires id and format".into(),
                            tone: UiTone::Warning,
                        };
                        self.notice = Some(feedback.clone());
                        self.launch_feedback = Some(feedback);
                    }
                }
            }
            "launch.autostart.enable" | "launch.autostart.disable" => {
                let id = payload
                    .as_ref()
                    .and_then(|payload| payload.get("id"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|id| !id.is_empty());
                match id {
                    Some(id) => {
                        let method = if action == "launch.autostart.enable" {
                            "autostart.enable"
                        } else {
                            "autostart.disable"
                        };
                        let label = format!("{method} {id}");
                        let _ = self.cmd_tx.send(WorkerCommand::AdminAction {
                            label: label.clone(),
                            method: method.to_string(),
                            payload: json!({"id": id}),
                        });
                        let feedback = Notice {
                            text: format!("Requested {label}"),
                            tone: UiTone::Info,
                        };
                        self.notice = Some(feedback.clone());
                        self.launch_feedback = Some(feedback);
                    }
                    None => {
                        let feedback = Notice {
                            text: "Autostart request requires id".into(),
                            tone: UiTone::Warning,
                        };
                        self.notice = Some(feedback.clone());
                        self.launch_feedback = Some(feedback);
                    }
                }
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

fn element_origin(element: &UiInteractiveElement) -> ActionOrigin {
    if element.origin == "remote" {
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
    }
}

fn node_has_spinner(node: &UiNode) -> bool {
    matches!(node, UiNode::Spinner { .. }) || node.children().iter().any(node_has_spinner)
}

fn sort_remote_surfaces(surfaces: &mut Vec<&UiSurface>) {
    surfaces.sort_by(|left, right| {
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

/// Whether a home layout may apply full-bleed chrome.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BleedMode {
    /// Settings shell: bleed chrome is ignored; slots keep padded chrome.
    Disabled,
    /// Home canvas: bleed is scoped per slot, and only an all-bleed layout
    /// removes the shared canvas padding/gaps.
    Home,
}

fn surface_is_bleed(surface: &UiSurface) -> bool {
    surface.contribution.chrome == Some(UiChrome::Bleed)
}

/// A slot column is bleed only when every surface stacked in it asks for the
/// bleed chrome. A mixed column keeps the ordinary gap/scroll chrome so a
/// normal surface can never be clipped by the bleed `overflow_hidden` shell.
/// The same predicate over the whole home entry list tells whether the shared
/// canvas padding/gaps may be removed for an all-bleed home.
fn slot_is_bleed(entries: &[(UiSurface, ActionOrigin)]) -> bool {
    !entries.is_empty() && entries.iter().all(|(surface, _)| surface_is_bleed(surface))
}

fn render_surface(
    surface: &UiSurface,
    origin: &ActionOrigin,
    ui: &ClevisUi,
    theme: Theme,
    graph_view: GraphView,
    constrain_remote: bool,
    cx: &mut Context<ClevisUi>,
) -> AnyElement {
    let content = render::render_node(
        &surface.contribution.root,
        origin,
        ui,
        theme,
        graph_view,
        cx,
    );
    match origin {
        ActionOrigin::Local => content,
        ActionOrigin::Remote { owner, .. } => {
            if matches!(
                surface.contribution.chrome,
                Some(UiChrome::Plain) | Some(UiChrome::Bleed)
            ) {
                if constrain_remote {
                    return div()
                        .flex()
                        .flex_col()
                        .w_full()
                        .min_w(px(0.))
                        .flex_none()
                        .child(content)
                        .into_any_element();
                }
                return content;
            }
            let mut wrapper = div().flex().flex_col().gap(px(8.)).w_full().min_w(px(0.));
            if constrain_remote {
                // Settings pages keep remote surfaces at intrinsic height so a
                // single `panel.grow` cannot claim the whole category column
                // or cover the settings shell sidebar.
                wrapper = wrapper.flex_none();
            }
            wrapper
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
                .into_any_element()
        }
    }
}

fn render_slot_column(
    id: &'static str,
    width: Option<Pixels>,
    entries: &[(UiSurface, ActionOrigin)],
    ui: &ClevisUi,
    theme: Theme,
    graph_view: GraphView,
    constrain_remote: bool,
    column_bleed: bool,
    cx: &mut Context<ClevisUi>,
) -> AnyElement {
    let mut el = div()
        .id(id)
        .flex()
        .flex_col()
        .gap(px(if column_bleed { 0. } else { 12. }))
        .h_full()
        .min_h(px(0.))
        .min_w(px(0.));
    // A bleed column is an app shell: it must hand the viewport height to
    // the contributed root so inner scroll regions can grow. Scrolling here
    // would give children an intrinsic height and break bottom-pinned nodes.
    // Ordinary columns keep the outer scroll so long content stays reachable.
    el = if column_bleed {
        el.overflow_hidden()
    } else {
        el.overflow_y_scroll()
    };
    if column_bleed && id == "clevis-ui-slot-left" {
        el = el.border_r_1().border_color(theme.divider());
    }
    el = match width {
        Some(width) => el.w(width).flex_shrink_0(),
        None => el.flex_1().min_w(px(0.)).min_h(px(0.)),
    };
    for (surface, origin) in entries {
        el = el.child(render_surface(
            surface,
            origin,
            ui,
            theme,
            graph_view,
            constrain_remote,
            cx,
        ));
    }
    el.into_any_element()
}

fn render_slot_full_width(
    entries: &[(UiSurface, ActionOrigin)],
    ui: &ClevisUi,
    theme: Theme,
    graph_view: GraphView,
    constrain_remote: bool,
    cx: &mut Context<ClevisUi>,
) -> AnyElement {
    let mut el = div().flex().flex_col().gap(px(12.)).w_full().min_w(px(0.));
    for (surface, origin) in entries {
        el = el.child(render_surface(
            surface,
            origin,
            ui,
            theme,
            graph_view,
            constrain_remote,
            cx,
        ));
    }
    el.into_any_element()
}

fn render_slot_layout(
    entries: Vec<(UiSurface, ActionOrigin)>,
    ui: &ClevisUi,
    theme: Theme,
    graph_view: GraphView,
    constrain_remote: bool,
    bleed_mode: BleedMode,
    cx: &mut Context<ClevisUi>,
) -> AnyElement {
    let all_bleed = bleed_mode == BleedMode::Home && slot_is_bleed(&entries);
    let mut by_slot: BTreeMap<u8, Vec<(UiSurface, ActionOrigin)>> = BTreeMap::new();
    for (surface, origin) in entries {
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

    // Bleed is scoped to the slot that actually owns bleed surfaces; ordinary
    // columns keep their gap/scroll chrome even when another slot is bleed.
    let left_bleed = bleed_mode == BleedMode::Home && slot_is_bleed(&left);
    let center_bleed = bleed_mode == BleedMode::Home && slot_is_bleed(&center);
    let right_bleed = bleed_mode == BleedMode::Home && slot_is_bleed(&right);
    let container_gap = if all_bleed { 0. } else { 12. };

    let mut layout = div()
        .flex()
        .flex_col()
        .gap(px(container_gap))
        .w_full()
        .flex_1()
        .min_h(px(0.))
        .min_w(px(0.))
        .overflow_hidden();
    if !top.is_empty() {
        layout = layout.child(render_slot_full_width(
            &top,
            ui,
            theme,
            graph_view,
            constrain_remote,
            cx,
        ));
    }
    let mut middle = div()
        .flex()
        .flex_row()
        .gap(px(container_gap))
        .flex_1()
        .min_h(px(0.))
        .min_w(px(0.))
        .overflow_hidden();
    if !left.is_empty() {
        middle = middle.child(render_slot_column(
            "clevis-ui-slot-left",
            Some(px(272.)),
            &left,
            ui,
            theme,
            graph_view,
            constrain_remote,
            left_bleed,
            cx,
        ));
    }
    if !center.is_empty() {
        middle = middle.child(render_slot_column(
            "clevis-ui-slot-center",
            None,
            &center,
            ui,
            theme,
            graph_view,
            constrain_remote,
            center_bleed,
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
            ui,
            theme,
            graph_view,
            constrain_remote,
            right_bleed,
            cx,
        ));
    }
    layout = layout.child(middle);
    if !bottom.is_empty() {
        layout = layout.child(render_slot_full_width(
            &bottom,
            ui,
            theme,
            graph_view,
            constrain_remote,
            cx,
        ));
    }
    layout.into_any_element()
}

fn render_settings_empty(theme: Theme) -> AnyElement {
    div()
        .flex_1()
        .min_h(px(0.))
        .w_full()
        .flex()
        .items_center()
        .justify_center()
        .rounded_xl()
        .bg(theme.surface_bg())
        .text_size(rems(0.8125))
        .font_stack(UI_FONT)
        .text_color(theme.text_muted())
        .child(SharedString::from(crate::i18n::localize(
            "No settings in this category.",
        )))
        .into_any_element()
}

fn render_settings_shell(
    categories: &[String],
    active: &str,
    content: AnyElement,
    theme: Theme,
    closing: bool,
    generation: u64,
    cx: &mut Context<ClevisUi>,
) -> AnyElement {
    let sidebar_inner =
        {
            let mut inner = div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .w_full()
                .h_full()
                .min_h(px(0.));
            inner = inner.child(
                div()
                    .px(px(8.))
                    .pb(px(6.))
                    .text_size(rems(0.6875))
                    .font_stack(UI_FONT)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.text_muted())
                    .child(SharedString::from(crate::i18n::localize("Settings"))),
            );
            for category in categories {
                let selected = category == active;
                let node_id = format!("shell.settings.category.{category}");
                let payload = json!({ "category": category });
                let label = category_label(category);
                let hover_bg = if selected {
                    theme.accent().opacity(0.22)
                } else {
                    theme.surface_hover()
                };
                let item =
                    div()
                        .id(SharedString::from(format!("settings-category-{category}")))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.))
                        .w_full()
                        .min_w(px(0.))
                        .px(px(10.))
                        .py(px(8.))
                        .rounded_md()
                        .cursor_pointer()
                        .bg(if selected {
                            theme.accent().opacity(0.16)
                        } else {
                            theme.surface_bg()
                        })
                        .hover(move |style| style.bg(hover_bg))
                        .child(div().w(px(6.)).h(px(6.)).flex_none().rounded_full().bg(
                            if selected {
                                theme.accent()
                            } else {
                                theme.text_faint().opacity(0.55)
                            },
                        ))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .text_ellipsis()
                                .text_size(rems(0.8125))
                                .font_stack(UI_FONT)
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(if selected {
                                    theme.accent_soft()
                                } else {
                                    theme.text_primary()
                                })
                                .child(SharedString::from(label)),
                        )
                        .on_click(cx.listener(move |this, _event, _window, cx| {
                            this.on_node_action(
                                ActionOrigin::Local,
                                node_id.clone(),
                                "admin.settings.category".into(),
                                Some(payload.clone()),
                                cx,
                            );
                            cx.notify();
                        }));
                inner = inner.child(item);
            }
            inner
        };
    let sidebar_animation = Animation::new(Duration::from_millis(SETTINGS_SHELL_ANIMATION_MS))
        .with_easing(gpui::ease_out_quint());
    let sidebar_inner = sidebar_inner.with_animation(
        ("settings-sidebar", generation),
        sidebar_animation,
        move |el, delta| {
            let progress = (if closing { 1.0 - delta } else { delta }).clamp(0.0, 1.0);
            el.ml(px(-10.0 * (1.0 - progress)))
                .opacity(0.25 + 0.75 * progress)
        },
    );
    let sidebar = div()
        .w(px(204.))
        .h_full()
        .flex_none()
        .p(px(12.))
        .rounded_xl()
        .bg(theme.surface_bg())
        .overflow_hidden()
        .child(sidebar_inner);
    let content_area = div()
        .flex_1()
        .min_w(px(0.))
        .min_h(px(0.))
        .h_full()
        .flex()
        .flex_col()
        .overflow_hidden()
        .child(content);
    let shell = div()
        .flex()
        .flex_row()
        .gap(px(12.))
        .w_full()
        .flex_1()
        .min_w(px(0.))
        .min_h(px(0.))
        .overflow_hidden()
        .child(sidebar)
        .child(content_area);
    let shell_animation = Animation::new(Duration::from_millis(SETTINGS_SHELL_ANIMATION_MS))
        .with_easing(gpui::ease_out_quint());
    shell
        .with_animation(
            ("settings-shell", generation),
            shell_animation,
            move |el, delta| {
                let progress = (if closing { 1.0 - delta } else { delta }).clamp(0.0, 1.0);
                el.opacity(progress)
                    .px(px(10.0 * (1.0 - progress)))
                    .py(px(6.0 * (1.0 - progress)))
            },
        )
        .into_any_element()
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
            .bg(if self.settings.is_open() {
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
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|_this, _event, _window, cx| {
                    cx.stop_propagation();
                }),
            )
            .on_click(cx.listener(|this, _event, _window, cx| {
                this.on_node_action(
                    ActionOrigin::Local,
                    "shell.settings.orb".into(),
                    "admin.settings.toggle".into(),
                    None,
                    cx,
                );
                cx.notify();
            }))
            .into_any_element()
    }

    fn render_titlebar(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        // Blend into the window canvas: no contrasting background strip and no
        // button color blocks, keeping only a subtle hover highlight.
        let button_style = || {
            div()
                .w(px(42.))
                .h(px(30.))
                .rounded_none()
                .bg(theme.base_bg())
                .text_color(theme.text_primary())
                .flex()
                .items_center()
                .justify_center()
        };
        let mut drag_area = div().flex_1().h_full().flex().items_center().px(px(8.));
        #[cfg(target_os = "windows")]
        {
            // Windows GPUI relies on HTCAPTION from WM_NCHITTEST (start_window_move
            // is a no-op on Windows). No on_mouse_down here so WM_NCLBUTTONDOWN
            // reaches DefWindowProcW and starts native drag / double-click toggle.
            drag_area = drag_area.window_control_area(gpui::WindowControlArea::Drag);
        }
        #[cfg(not(target_os = "windows"))]
        {
            drag_area = drag_area.on_mouse_down(
                MouseButton::Left,
                cx.listener(|_this, _event, window, cx| {
                    window.start_window_move();
                    cx.stop_propagation();
                }),
            );
        }

        let mut titlebar = div()
            .id("clevis-window-titlebar")
            .w_full()
            .h(px(32.))
            .flex()
            .items_center()
            .gap(px(0.))
            .px(px(0.))
            .bg(theme.base_bg())
            .child(drag_area);
        if self.multi_window {
            titlebar = titlebar.child(
                div()
                    .flex_none()
                    .px(px(8.))
                    .text_size(rems(0.6875))
                    .font_stack(UI_FONT)
                    .text_color(theme.text_muted())
                    .child(SharedString::from(self.window_title.clone())),
            );
        }

        let maximized = window.is_maximized();
        let max_icon = div()
            .relative()
            .w(px(10.))
            .h(px(10.))
            .child(
                div()
                    .absolute()
                    .top(px(0.))
                    .left(if maximized { px(2.) } else { px(0.) })
                    .w(px(if maximized { 8. } else { 10. }))
                    .h(px(if maximized { 8. } else { 10. }))
                    .border_1()
                    .border_color(theme.text_primary()),
            )
            .when(maximized, |el| {
                el.child(
                    div()
                        .absolute()
                        .top(px(2.))
                        .left(px(0.))
                        .w(px(8.))
                        .h(px(8.))
                        .bg(theme.base_bg())
                        .border_1()
                        .border_color(theme.text_primary()),
                )
            });

        let min_btn = button_style()
            .id("clevis-window-minimize")
            .cursor_pointer()
            .hover(|style| style.bg(theme.surface_hover()))
            .child(div().w(px(10.)).h(px(1.)).bg(theme.text_primary()))
            .on_click(cx.listener(|_this, _event, window, _cx| {
                window.minimize_window();
            }));

        let mut max_btn = button_style()
            .id("clevis-window-maximize")
            .cursor_pointer()
            .hover(|style| style.bg(theme.surface_hover()))
            .child(max_icon);
        #[cfg(target_os = "windows")]
        {
            // HTMAXBUTTON on Windows toggles SW_MAXIMIZE / SW_NORMAL natively
            // (zoom_window only maximizes). Avoid on_click swallowing the click.
            max_btn = max_btn.window_control_area(gpui::WindowControlArea::Max);
        }
        #[cfg(not(target_os = "windows"))]
        {
            max_btn = max_btn.on_click(cx.listener(|_this, _event, window, _cx| {
                window.zoom_window();
            }));
        }

        let close_btn = button_style()
            .id("clevis-window-close")
            .cursor_pointer()
            .hover(|style| style.bg(gpui::rgb(0xe81123)))
            .child("×")
            .on_click(cx.listener(|this, _event, window, cx| {
                if this.multi_window {
                    window.remove_window();
                } else {
                    cx.quit();
                }
            }));

        titlebar
            .child(min_btn)
            .child(max_btn)
            .child(close_btn)
            .into_any_element()
    }
}

#[cfg(target_os = "windows")]
fn apply_windows_dwm_chrome(window: &Window, dark: bool) {
    use raw_window_handle::RawWindowHandle;
    use windows_sys::Win32::Graphics::Dwm::{
        DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_CAPTION_COLOR, DWMWA_COLOR_NONE,
        DWMWA_USE_IMMERSIVE_DARK_MODE,
    };
    let Ok(handle) = raw_window_handle::HasWindowHandle::window_handle(window) else {
        return;
    };
    let RawWindowHandle::Win32(win32) = handle.as_raw() else {
        return;
    };
    let hwnd = win32.hwnd.get() as *mut core::ffi::c_void;
    unsafe {
        let immersive: i32 = if dark { 1 } else { 0 };
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE as u32,
            &immersive as *const i32 as *const core::ffi::c_void,
            core::mem::size_of::<i32>() as u32,
        );
        // Remove the Windows 11 1px outer window outline (DWM border) that shows
        // up as a contrasting line around the top edge of frameless windows.
        let border_none: u32 = DWMWA_COLOR_NONE;
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR as u32,
            &border_none as *const u32 as *const core::ffi::c_void,
            core::mem::size_of::<u32>() as u32,
        );
        // Fallback caption tint in case Windows draws any residual non-client area.
        let caption_bgr: u32 = if dark { 0x00000000 } else { 0x00ffffff };
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_CAPTION_COLOR as u32,
            &caption_bgr as *const u32 as *const core::ffi::c_void,
            core::mem::size_of::<u32>() as u32,
        );
    }
}

impl Render for ClevisUi {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.refresh_theme(window);
        #[cfg(target_os = "windows")]
        {
            let dark = self.theme.mode_name() == "black";
            if self.dwm_dark_applied != Some(dark) {
                apply_windows_dwm_chrome(window, dark);
                self.dwm_dark_applied = Some(dark);
            }
        }
        let graph_view = GraphView {
            zoom: self.graph_zoom,
            pan_x: self.graph_pan.0,
            pan_y: self.graph_pan.1,
        };
        let theme = self.theme;
        let settings_visible = self.settings.is_visible();
        let settings_window_switched = self.last_overlay_window != Some(settings_visible);
        self.last_overlay_window = Some(settings_visible);
        let local: Vec<UiSurface> = if settings_visible {
            let view = self.admin_view();
            admin::local_surfaces(&view)
        } else {
            Vec::new()
        };
        let has_spinner = local
            .iter()
            .chain(self.remote_surfaces.iter())
            .any(|surface| node_has_spinner(&surface.contribution.root));
        self.sync_spinner_animation(cx, has_spinner);
        let mut root = div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.base_bg())
            .text_color(theme.text_primary())
            .overflow_hidden()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _event, _window, cx| {
                    this.clear_action_suppression();
                    this.dismiss_overlays_outside(cx);
                }),
            )
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _window, cx| {
                if this.graph_drag.is_some() {
                    if event.pressed_button == Some(MouseButton::Left) {
                        this.move_graph_drag(event.position.x.as_f32(), event.position.y.as_f32());
                        cx.notify();
                    } else {
                        this.end_graph_drag();
                    }
                }
                if event.pressed_button == Some(MouseButton::Left) {
                    this.update_overlay_drag(
                        event.position.x.as_f32(),
                        event.position.y.as_f32(),
                        cx,
                    );
                } else if this.overlay_drag.is_some() {
                    this.end_overlay_drag(false, cx);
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
                    this.end_overlay_drag(true, cx);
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
                    this.end_overlay_drag(false, cx);
                }),
            );
        if cfg!(target_os = "windows")
            || matches!(
                window.window_decorations(),
                gpui::Decorations::Client { .. }
            )
        {
            root = root.child(self.render_titlebar(window, cx));
        }
        let viewport = window.viewport_size();
        let viewport_width = viewport.width.as_f32();
        let viewport_height = viewport.height.as_f32();
        self.last_viewport = (viewport_width, viewport_height);
        let mut content = div()
            .flex_1()
            .min_h(px(0.))
            .flex()
            .flex_col()
            .font_stack(UI_FONT)
            .track_focus(&self.input_focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                this.handle_input_key_down(event, window, cx);
            }));
        let overlay_entries: Vec<OverlaySpec>;
        if settings_visible {
            let categories = self.settings_categories_with(&local);
            let active =
                effective_settings_category(self.settings.category(), &categories).to_string();
            let mut entries: Vec<(UiSurface, ActionOrigin)> = local
                .into_iter()
                .filter(|surface| {
                    surface.contribution.window == "settings"
                        && surface.contribution.category_or_default() == active.as_str()
                })
                .map(|surface| (surface, ActionOrigin::Local))
                .collect();
            let remote: Vec<UiSurface> = self
                .remote_surfaces
                .iter()
                .filter(|surface| {
                    surface.contribution.window == "settings"
                        && surface.contribution.category_or_default() == active.as_str()
                })
                .cloned()
                .collect();
            for surface in remote {
                let origin = ActionOrigin::Remote {
                    owner: surface.owner.clone(),
                    surface_id: surface.contribution.surface_id.clone(),
                    seq: surface.seq,
                };
                entries.push((surface, origin));
            }
            // Settings surfaces may contribute modal overlays too (for
            // example confirmation dialogs): collect them from the visible
            // category exactly like the home branch does, so `UiNode::Overlay`
            // nodes are not silently dropped.
            overlay_entries = overlay::collect_overlays(&entries);
            let animate = !cx.reduce_motion();
            self.sync_overlay_states(
                &overlay_entries,
                viewport_width,
                viewport_height,
                animate,
                !settings_window_switched,
                cx,
            );
            self.dismiss_targets = overlay_entries
                .iter()
                .filter_map(|spec| {
                    spec.dismiss_action.as_ref().map(|action| DismissTarget {
                        origin: spec.origin.clone(),
                        node_id: spec.node_id.clone(),
                        action: action.clone(),
                    })
                })
                .collect();
            self.auto_focus_visible_input(&entries, window, cx);
            let category_content = if entries.is_empty() {
                render_settings_empty(theme)
            } else {
                render_slot_layout(
                    entries,
                    &*self,
                    theme,
                    graph_view,
                    true,
                    BleedMode::Disabled,
                    cx,
                )
            };
            content = content.gap(px(12.)).p(px(16.)).pb(px(72.));
            let shell = render_settings_shell(
                &categories,
                &active,
                category_content,
                theme,
                self.settings.is_closing(),
                self.settings.generation(),
                cx,
            );
            content = content.child(shell);
        } else {
            let remote: Vec<UiSurface> = self
                .remote_surfaces
                .iter()
                .filter(|surface| {
                    surface.contribution.window == "home" || surface.contribution.window == "main"
                })
                .cloned()
                .collect();
            let mut entries: Vec<(UiSurface, ActionOrigin)> = Vec::new();
            for surface in remote {
                let origin = ActionOrigin::Remote {
                    owner: surface.owner.clone(),
                    surface_id: surface.contribution.surface_id.clone(),
                    seq: surface.seq,
                };
                entries.push((surface, origin));
            }
            overlay_entries = overlay::collect_overlays(&entries);
            let animate = !cx.reduce_motion();
            self.sync_overlay_states(
                &overlay_entries,
                viewport_width,
                viewport_height,
                animate,
                !settings_window_switched,
                cx,
            );
            self.dismiss_targets = overlay_entries
                .iter()
                .filter_map(|spec| {
                    spec.dismiss_action.as_ref().map(|action| DismissTarget {
                        origin: spec.origin.clone(),
                        node_id: spec.node_id.clone(),
                        action: action.clone(),
                    })
                })
                .collect();
            // The shared canvas padding/gaps are removed only for an
            // all-bleed home. In a mixed home ordinary slots keep their
            // inset and scroll; bleed is applied per slot inside the layout.
            let all_bleed = slot_is_bleed(&entries);
            if !all_bleed {
                content = content.gap(px(12.)).p(px(16.)).pb(px(72.));
            }
            self.auto_focus_visible_input(&entries, window, cx);
            content = content.child(render_slot_layout(
                entries,
                &*self,
                theme,
                graph_view,
                false,
                BleedMode::Home,
                cx,
            ));
        }
        if let Ok(mut state) = self.interaction.lock() {
            state.render_generation = state.render_generation.wrapping_add(1);
        }
        root = root.child(content);
        for spec in &overlay_entries {
            if let Some(tween) = self.overlay_states.get(&spec.key) {
                root = root.child(render::render_overlay(
                    spec, tween, &*self, theme, graph_view, cx, false,
                ));
            }
        }
        let mut ghosts: Vec<&overlay::ExitingOverlay> = self.exiting_overlays.values().collect();
        ghosts.sort_by(|a, b| {
            a.spec
                .z
                .cmp(&b.spec.z)
                .then_with(|| a.spec.slot_rank.cmp(&b.spec.slot_rank))
                .then_with(|| a.spec.order.cmp(&b.spec.order))
                .then_with(|| a.spec.owner_key.cmp(&b.spec.owner_key))
                .then_with(|| a.spec.surface_key.cmp(&b.spec.surface_key))
                .then_with(|| a.spec.node_id.cmp(&b.spec.node_id))
        });
        for ghost in ghosts {
            root = root.child(render::render_overlay(
                &ghost.spec,
                &ghost.tween,
                &*self,
                theme,
                graph_view,
                cx,
                true,
            ));
        }
        root.child(self.render_settings_orb(cx))
    }
}

#[cfg(test)]
mod bleed_tests {
    use super::*;
    use serde_json::json;

    fn surface(chrome: Option<UiChrome>) -> UiSurface {
        let mut contribution: clevis_ui::UiContribution = serde_json::from_value(json!({
            "protocol": clevis_ui::UI_PROTOCOL_VERSION,
            "surface_id": "s1",
            "root": {"type": "text", "id": "t1", "text": "hi"}
        }))
        .unwrap();
        contribution.chrome = chrome;
        UiSurface {
            owner: "owner".into(),
            seq: 1,
            contribution,
        }
    }

    fn entries(surfaces: Vec<UiSurface>) -> Vec<(UiSurface, ActionOrigin)> {
        surfaces
            .into_iter()
            .map(|surface| (surface, ActionOrigin::Local))
            .collect()
    }

    #[test]
    fn empty_layout_is_not_bleed() {
        assert!(!slot_is_bleed(&[]));
    }

    #[test]
    fn pure_bleed_slot_is_bleed() {
        let bleed = entries(vec![surface(Some(UiChrome::Bleed))]);
        assert!(slot_is_bleed(&bleed));

        let two = entries(vec![
            surface(Some(UiChrome::Bleed)),
            surface(Some(UiChrome::Bleed)),
        ]);
        assert!(slot_is_bleed(&two));
    }

    #[test]
    fn ordinary_and_plain_surfaces_are_not_bleed() {
        for chrome in [None, Some(UiChrome::Default), Some(UiChrome::Plain)] {
            let slot = entries(vec![surface(chrome)]);
            assert!(!slot_is_bleed(&slot), "chrome {chrome:?}");
        }
    }

    #[test]
    fn mixed_slot_is_not_bleed_but_pure_bleed_slot_stays_bleed() {
        let mixed = entries(vec![surface(Some(UiChrome::Bleed)), surface(None)]);
        // A slot stacking bleed with an ordinary surface keeps normal chrome so
        // the ordinary surface cannot be clipped by overflow_hidden; the same
        // predicate over the whole home keeps the shared canvas padding.
        assert!(!slot_is_bleed(&mixed));

        let bleed_only = entries(vec![surface(Some(UiChrome::Bleed))]);
        let ordinary_only = entries(vec![surface(None)]);
        assert!(slot_is_bleed(&bleed_only));
        assert!(!slot_is_bleed(&ordinary_only));
    }
}

fn clean_folder_path(raw: &str) -> String {
    let segments: Vec<&str> = raw.split('/').filter(|s| !s.is_empty()).collect();
    if segments.is_empty() {
        String::new()
    } else {
        format!("/{}", segments.join("/"))
    }
}
