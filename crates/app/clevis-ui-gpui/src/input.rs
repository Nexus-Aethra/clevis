use crate::app::ClevisUi;
use crate::model::ActionOrigin;
use crate::worker::WorkerCommand;
use clevis_ui::MAX_INPUT_VALUE_BYTES;
use gpui::{
    Bounds, ClipboardEntry, ClipboardItem, Context, EntityInputHandler, KeyDownEvent, Pixels,
    Point, TextInputAction, TextInputConfiguration, UTF16Selection, Window,
};
use serde_json::Value;
use std::ops::Range;

/// Largest PNG we accept for a single pasted image (kept in line with the
/// protocol media limit so the composer can render a preview data URI).
pub(crate) const MAX_PASTED_IMAGE_BYTES: usize = 92 * 1024;

#[derive(Clone, Debug, Default)]
pub(crate) struct TextInputState {
    pub text: String,
    /// Cursor position as a UTF-16 offset (the active selection edge).
    pub cursor: usize,
    /// Selection anchor as a UTF-16 offset. A selection exists while this is
    /// set and different from `cursor`. Reversed selections are represented by
    /// an anchor after the cursor.
    pub anchor: Option<usize>,
    /// IME pre-edit range as UTF-16 offsets.
    pub marked: Option<Range<usize>>,
    /// Declared value from the UI protocol that was last synchronized.
    pub last_declared: Option<String>,
    /// Last committed baseline used to decide whether `change_action` fires.
    pub last_committed: Option<String>,
}

#[derive(Clone, Debug)]
pub(crate) struct FocusedInput {
    pub key: String,
    pub origin: ActionOrigin,
    pub node_id: String,
    pub action: String,
    pub change_action: Option<String>,
    pub payload: Option<Value>,
    pub escape_action: Option<String>,
    pub image_paste_action: Option<String>,
    pub live_change: bool,
}

pub(crate) fn utf16_len(text: &str) -> usize {
    text.chars().map(char::len_utf16).sum()
}

/// Converts a UTF-16 offset to a byte offset, clamping out-of-range indices
/// and snapping indices inside surrogate pairs to the start of the character.
pub(crate) fn utf16_to_byte(text: &str, index: usize) -> usize {
    let mut utf16 = 0usize;
    for (byte, ch) in text.char_indices() {
        let len = ch.len_utf16();
        if index < utf16 + len {
            return byte;
        }
        utf16 += len;
    }
    text.len()
}

/// Converts a byte offset to a UTF-16 offset, snapping non-boundary byte
/// positions down to the preceding character boundary.
pub(crate) fn byte_to_utf16(text: &str, byte: usize) -> usize {
    let mut byte = byte.min(text.len());
    while byte > 0 && !text.is_char_boundary(byte) {
        byte -= 1;
    }
    text[..byte].chars().map(char::len_utf16).sum()
}

pub(crate) fn normalize_utf16_range(text: &str, range: Range<usize>) -> Range<usize> {
    let len = utf16_len(text);
    let start = byte_to_utf16(text, utf16_to_byte(text, range.start.min(len)));
    let end = byte_to_utf16(text, utf16_to_byte(text, range.end.min(len)));
    if start <= end {
        start..end
    } else {
        end..start
    }
}

fn normalize_cursor(state: &TextInputState, cursor: usize) -> usize {
    normalize_utf16_range(&state.text, cursor..cursor).start
}

/// Returns the active normalized UTF-16 selection range, if any.
pub(crate) fn selection_range(state: &TextInputState) -> Option<Range<usize>> {
    let anchor = state.anchor?;
    let anchor = normalize_cursor(state, anchor);
    let cursor = normalize_cursor(state, state.cursor);
    if anchor == cursor {
        None
    } else if anchor < cursor {
        Some(anchor..cursor)
    } else {
        Some(cursor..anchor)
    }
}

fn selection_reversed(state: &TextInputState) -> bool {
    match state.anchor {
        Some(anchor) => anchor > state.cursor,
        None => false,
    }
}

pub(crate) fn selected_text(state: &TextInputState) -> Option<String> {
    let range = selection_range(state)?;
    let start = utf16_to_byte(&state.text, range.start);
    let end = utf16_to_byte(&state.text, range.end);
    Some(state.text[start..end].to_string())
}

fn collapse_if_empty(state: &mut TextInputState) {
    if let Some(anchor) = state.anchor {
        if normalize_cursor(state, anchor) == normalize_cursor(state, state.cursor) {
            state.anchor = None;
        }
    }
}

/// Drops control characters (including newlines, tabs and NUL) and truncates
/// the result to at most `max_bytes` bytes on a character boundary.
pub(crate) fn sanitize_input_text(text: &str, max_bytes: usize) -> String {
    let mut out = String::new();
    for ch in text.chars() {
        if ch.is_control() {
            continue;
        }
        if out.len() + ch.len_utf8() > max_bytes {
            break;
        }
        out.push(ch);
    }
    out
}

fn replace_range_raw(
    state: &mut TextInputState,
    range: Range<usize>,
    text: &str,
    max_bytes: usize,
) -> (usize, usize) {
    let range = normalize_utf16_range(&state.text, range);
    let start_byte = utf16_to_byte(&state.text, range.start);
    let end_byte = utf16_to_byte(&state.text, range.end);
    let surrounding = start_byte + (state.text.len() - end_byte);
    let remaining = max_bytes.saturating_sub(surrounding);
    let sanitized = sanitize_input_text(text, remaining);
    let inserted = utf16_len(&sanitized);
    let mut new_text = String::with_capacity(surrounding + sanitized.len());
    new_text.push_str(&state.text[..start_byte]);
    new_text.push_str(&sanitized);
    new_text.push_str(&state.text[end_byte..]);
    state.text = new_text;
    (range.start, inserted)
}

fn snapshot_state(state: &TextInputState) -> (String, usize, Option<usize>, Option<Range<usize>>) {
    (
        state.text.clone(),
        state.cursor,
        state.anchor,
        state.marked.clone(),
    )
}

fn state_changed(
    state: &TextInputState,
    before: &(String, usize, Option<usize>, Option<Range<usize>>),
) -> bool {
    state.text != before.0
        || state.cursor != before.1
        || state.anchor != before.2
        || state.marked != before.3
}

pub(crate) fn replace_range(
    state: &mut TextInputState,
    range: Range<usize>,
    text: &str,
    max_bytes: usize,
) -> bool {
    let before = snapshot_state(state);
    let (start, inserted) = replace_range_raw(state, range, text, max_bytes);
    state.cursor = start + inserted;
    state.anchor = None;
    state.marked = None;
    state_changed(state, &before)
}

pub(crate) fn replace_and_mark_range(
    state: &mut TextInputState,
    range: Range<usize>,
    text: &str,
    selected: Option<Range<usize>>,
    max_bytes: usize,
) -> bool {
    let before = snapshot_state(state);
    let (start, inserted) = replace_range_raw(state, range, text, max_bytes);
    state.anchor = None;
    if inserted == 0 {
        state.marked = None;
        state.cursor = start;
    } else {
        state.marked = Some(start..start + inserted);
        state.cursor = match selected {
            Some(selection) => start + selection.end.min(inserted),
            None => start + inserted,
        };
    }
    state_changed(state, &before)
}

/// Replaces the active selection, IME marked range, or inserts at the cursor.
pub(crate) fn replace_selection_or_cursor(
    state: &mut TextInputState,
    text: &str,
    max_bytes: usize,
) -> bool {
    let range = state
        .marked
        .clone()
        .or_else(|| selection_range(state))
        .unwrap_or(state.cursor..state.cursor);
    replace_range(state, range, text, max_bytes)
}

fn prev_char_boundary_utf16(text: &str, cursor: usize) -> usize {
    let byte = utf16_to_byte(text, cursor);
    if byte == 0 {
        return 0;
    }
    let prev_byte = text[..byte]
        .char_indices()
        .next_back()
        .map(|(index, _)| index)
        .unwrap_or(0);
    byte_to_utf16(text, prev_byte)
}

fn next_char_boundary_utf16(text: &str, cursor: usize) -> usize {
    let byte = utf16_to_byte(text, cursor);
    if byte >= text.len() {
        return utf16_len(text);
    }
    let current = byte_to_utf16(text, byte);
    let len = text[byte..]
        .chars()
        .next()
        .map(char::len_utf16)
        .unwrap_or(0);
    current + len
}

pub(crate) fn backspace(state: &mut TextInputState) -> bool {
    let before = snapshot_state(state);
    if let Some(marked) = state.marked.clone() {
        let range = normalize_utf16_range(&state.text, marked);
        let (start, _) = replace_range_raw(state, range, "", MAX_INPUT_VALUE_BYTES);
        state.cursor = start;
        state.anchor = None;
        state.marked = None;
        return state_changed(state, &before);
    }
    if let Some(selection) = selection_range(state) {
        let (start, _) = replace_range_raw(state, selection, "", MAX_INPUT_VALUE_BYTES);
        state.cursor = start;
        state.anchor = None;
        state.marked = None;
        return state_changed(state, &before);
    }
    let cursor = normalize_cursor(state, state.cursor);
    if cursor == 0 {
        state.cursor = 0;
        state.anchor = None;
        return state_changed(state, &before);
    }
    let start = prev_char_boundary_utf16(&state.text, cursor);
    let (range_start, _) = replace_range_raw(state, start..cursor, "", MAX_INPUT_VALUE_BYTES);
    state.cursor = range_start;
    state.anchor = None;
    state.marked = None;
    state_changed(state, &before)
}

pub(crate) fn delete_forward(state: &mut TextInputState) -> bool {
    let before = snapshot_state(state);
    if let Some(marked) = state.marked.clone() {
        let range = normalize_utf16_range(&state.text, marked);
        let (start, _) = replace_range_raw(state, range, "", MAX_INPUT_VALUE_BYTES);
        state.cursor = start;
        state.anchor = None;
        state.marked = None;
        return state_changed(state, &before);
    }
    if let Some(selection) = selection_range(state) {
        let (start, _) = replace_range_raw(state, selection, "", MAX_INPUT_VALUE_BYTES);
        state.cursor = start;
        state.anchor = None;
        state.marked = None;
        return state_changed(state, &before);
    }
    let cursor = normalize_cursor(state, state.cursor);
    if cursor >= utf16_len(&state.text) {
        state.cursor = cursor;
        state.anchor = None;
        return state_changed(state, &before);
    }
    let end = next_char_boundary_utf16(&state.text, cursor);
    let (range_start, _) = replace_range_raw(state, cursor..end, "", MAX_INPUT_VALUE_BYTES);
    state.cursor = range_start;
    state.anchor = None;
    state.marked = None;
    state_changed(state, &before)
}

fn apply_cursor_move(state: &mut TextInputState, target: usize, extend: bool) -> bool {
    let before = snapshot_state(state);
    let target = normalize_cursor(state, target);
    if extend {
        if state.anchor.is_none() {
            state.anchor = Some(normalize_cursor(state, state.cursor));
        }
        state.cursor = target;
        state.marked = None;
        collapse_if_empty(state);
    } else {
        state.cursor = target;
        state.anchor = None;
        state.marked = None;
    }
    state_changed(state, &before)
}

pub(crate) fn move_cursor_left(state: &mut TextInputState, extend: bool) -> bool {
    let target = prev_char_boundary_utf16(&state.text, normalize_cursor(state, state.cursor));
    apply_cursor_move(state, target, extend)
}

pub(crate) fn move_cursor_right(state: &mut TextInputState, extend: bool) -> bool {
    let target = next_char_boundary_utf16(&state.text, normalize_cursor(state, state.cursor));
    apply_cursor_move(state, target, extend)
}

pub(crate) fn move_cursor_home(state: &mut TextInputState, extend: bool) -> bool {
    apply_cursor_move(state, 0, extend)
}

pub(crate) fn move_cursor_end(state: &mut TextInputState, extend: bool) -> bool {
    let end = utf16_len(&state.text);
    apply_cursor_move(state, end, extend)
}

pub(crate) fn select_all(state: &mut TextInputState) -> bool {
    let before = snapshot_state(state);
    let end = utf16_len(&state.text);
    if end == 0 {
        state.cursor = 0;
        state.anchor = None;
    } else {
        state.anchor = Some(0);
        state.cursor = end;
    }
    state.marked = None;
    state_changed(state, &before)
}

/// Normalizes a clipboard image to a PNG that fits the protocol media budget.
/// Returns `(png_bytes, width, height)`. Oversized screenshots are downscaled
/// until the encoded PNG fits.
pub(crate) fn normalize_clipboard_png(image: &gpui::Image) -> Result<(Vec<u8>, u32, u32), String> {
    let format = match image.format {
        gpui::ImageFormat::Png => image::ImageFormat::Png,
        gpui::ImageFormat::Jpeg => image::ImageFormat::Jpeg,
        gpui::ImageFormat::Webp => image::ImageFormat::WebP,
        gpui::ImageFormat::Gif => image::ImageFormat::Gif,
        gpui::ImageFormat::Bmp => image::ImageFormat::Bmp,
        gpui::ImageFormat::Tiff => image::ImageFormat::Tiff,
        gpui::ImageFormat::Ico => image::ImageFormat::Ico,
        gpui::ImageFormat::Pnm => image::ImageFormat::Pnm,
        _ => return Err("clipboard image format is not supported".into()),
    };
    let decoded = image::load_from_memory_with_format(&image.bytes, format)
        .map_err(|error| format!("decode clipboard image: {error}"))?;
    let (width, height) = (decoded.width(), decoded.height());
    if width == 0 || height == 0 {
        return Err("clipboard image has no pixels".into());
    }
    if image.format == gpui::ImageFormat::Png && image.bytes.len() <= MAX_PASTED_IMAGE_BYTES {
        return Ok((image.bytes.clone(), width, height));
    }
    let rgba = decoded.to_rgba8();
    for max_dimension in [1920u32, 1280, 960, 720, 512, 384, 256, 192, 128, 96, 64] {
        let scaled = if width.max(height) > max_dimension {
            let scale = max_dimension as f32 / width.max(height) as f32;
            let target_w = ((width as f32 * scale).round() as u32).max(1);
            let target_h = ((height as f32 * scale).round() as u32).max(1);
            image::imageops::resize(
                &rgba,
                target_w,
                target_h,
                image::imageops::FilterType::Triangle,
            )
        } else {
            rgba.clone()
        };
        let (scaled_w, scaled_h) = (scaled.width(), scaled.height());
        let mut png = Vec::new();
        image::DynamicImage::ImageRgba8(scaled)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .map_err(|error| format!("encode clipboard image: {error}"))?;
        if png.len() <= MAX_PASTED_IMAGE_BYTES {
            return Ok((png, scaled_w, scaled_h));
        }
    }
    Err("clipboard image exceeds the 92 KiB preview limit".into())
}

fn short_image_key(png: &[u8]) -> String {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    png.hash(&mut hasher);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    format!("img-{:x}-{:x}.png", hasher.finish(), nanos & 0xffff_ffff)
}

/// Updates the edit baseline after a live `change_action` dispatch.
///
/// Only `last_committed` advances: it records the text already sent so that
/// blur/Enter do not submit the same value again. `last_declared` must keep
/// tracking the value last reported by the plugin protocol. Advancing it to
/// the unconfirmed local draft would make the trailing
/// `sync_interaction_elements` (invoked by `on_node_action_with_value`) compare
/// the draft against the still-old declared value, conclude that the plugin
/// changed the value, and reset the input text to the old/empty value after
/// every keystroke.
fn note_live_change_dispatched(state: &mut TextInputState, text: &str) {
    state.last_committed = Some(text.to_string());
}

impl ClevisUi {
    fn focused_state(&self) -> Option<&TextInputState> {
        let focused = self.focused_input.as_ref()?;
        self.input_states.get(&focused.key)
    }

    fn focused_state_mut(&mut self) -> Option<&mut TextInputState> {
        let key = self.focused_input.as_ref()?.key.clone();
        self.input_states.get_mut(&key)
    }

    pub(crate) fn input_text(&self, key: &str, declared: Option<&str>) -> String {
        match self.input_states.get(key) {
            Some(state) => state.text.clone(),
            None => declared.unwrap_or("").to_string(),
        }
    }

    pub(crate) fn input_cursor(&self, key: &str, text: &str) -> usize {
        match self.input_states.get(key) {
            Some(state) => normalize_utf16_range(text, state.cursor..state.cursor).start,
            None => utf16_len(text),
        }
    }

    pub(crate) fn input_marked(&self, key: &str) -> Option<Range<usize>> {
        let state = self.input_states.get(key)?;
        let marked = state.marked.clone()?;
        let text = &state.text;
        let range = normalize_utf16_range(text, marked);
        if range.start == range.end {
            None
        } else {
            Some(range)
        }
    }

    pub(crate) fn input_selection(&self, key: &str) -> Option<Range<usize>> {
        let state = self.input_states.get(key)?;
        selection_range(state)
    }

    pub(crate) fn is_input_focused(&self, key: &str) -> bool {
        self.focused_input
            .as_ref()
            .map(|focused| focused.key == key)
            .unwrap_or(false)
    }

    /// Dispatches `change_action` for the currently focused input if its text
    /// differs from the last committed baseline.
    pub(crate) fn commit_focused_change(&mut self, cx: &mut Context<Self>) {
        let Some(focused) = self.focused_input.clone() else {
            return;
        };
        let Some(change_action) = focused.change_action.clone() else {
            return;
        };
        let Some(state) = self.input_states.get_mut(&focused.key) else {
            return;
        };
        let text = state.text.clone();
        if state.last_committed.as_deref() == Some(text.as_str()) {
            return;
        }
        state.last_committed = Some(text.clone());
        self.on_node_action_with_value(
            focused.origin,
            focused.node_id,
            change_action,
            focused.payload,
            Some(Value::String(text)),
            cx,
        );
    }

    pub(crate) fn focus_text_input(
        &mut self,
        meta: FocusedInput,
        declared: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let switching = self
            .focused_input
            .as_ref()
            .map(|focused| focused.key != meta.key)
            .unwrap_or(false);
        if switching {
            self.commit_focused_change(cx);
        }
        let initial = declared.clone().unwrap_or_default();
        self.input_states
            .entry(meta.key.clone())
            .or_insert_with(|| TextInputState {
                text: initial.clone(),
                cursor: utf16_len(&initial),
                anchor: None,
                marked: None,
                last_declared: declared.clone(),
                last_committed: Some(initial),
            });
        self.focused_input = Some(meta);
        let handle = self.input_focus.clone();
        window.focus(&handle, cx);
        cx.notify();
    }

    fn notify_input_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let handle = self.input_focus.clone();
        cx.notify();
        window.notify_text_input_changed(&handle);
        self.sync_interaction_elements();
    }

    fn notify_selection_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let handle = self.input_focus.clone();
        cx.notify();
        window.notify_text_selection_changed(&handle);
    }

    /// Dispatches `change_action` immediately for inputs marked
    /// `live_change` (search/filter fields) after each edit.
    fn dispatch_live_change(&mut self, cx: &mut Context<Self>) {
        let Some(focused) = self.focused_input.clone() else {
            return;
        };
        if !focused.live_change {
            return;
        }
        let Some(change_action) = focused.change_action.clone() else {
            return;
        };
        let Some(state) = self.input_states.get_mut(&focused.key) else {
            return;
        };
        let text = state.text.clone();
        note_live_change_dispatched(state, &text);
        self.on_node_action_with_value(
            focused.origin,
            focused.node_id,
            change_action,
            focused.payload,
            Some(Value::String(text)),
            cx,
        );
    }

    /// Handles Ctrl+X: copies the focused selection to the clipboard and
    /// deletes it, then dispatches a live change like the Backspace path.
    fn cut_focused_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(text) = self.focused_selected_text() else {
            return false;
        };
        if text.is_empty() {
            return false;
        }
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        let deleted = self.delete_focused_selection(window, cx);
        if deleted {
            self.dispatch_live_change(cx);
        }
        deleted
    }

    fn focused_selected_text(&self) -> Option<String> {
        let state = self.focused_state()?;
        selected_text(state)
    }

    fn delete_focused_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(state) = self.focused_state_mut() else {
            return false;
        };
        let Some(range) = selection_range(state) else {
            return false;
        };
        let changed = replace_range(state, range, "", MAX_INPUT_VALUE_BYTES);
        if changed {
            self.notify_input_changed(window, cx);
        }
        changed
    }

    fn paste_clipboard_item(
        &mut self,
        item: ClipboardItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let supports_image = self
            .focused_input
            .as_ref()
            .and_then(|focused| focused.image_paste_action.clone())
            .is_some();
        let image = item.entries().iter().find_map(|entry| match entry {
            ClipboardEntry::Image(image) => Some(image.clone()),
            _ => None,
        });
        if supports_image {
            if let Some(image) = image {
                self.handle_pasted_image(&image, cx);
                return;
            }
        }
        if let Some(text) = item.text() {
            self.replace_text_in_range(None, &text, window, cx);
        }
    }

    fn handle_pasted_image(&mut self, image: &gpui::Image, cx: &mut Context<Self>) {
        let Some(focused) = self.focused_input.clone() else {
            return;
        };
        let Some(action) = focused.image_paste_action.clone() else {
            self.set_input_notice("Image paste is not enabled for this input.", false);
            cx.notify();
            return;
        };
        let ActionOrigin::Remote {
            owner,
            surface_id,
            seq,
        } = focused.origin.clone()
        else {
            return;
        };
        let (png, width, height) = match normalize_clipboard_png(image) {
            Ok(result) => result,
            Err(message) => {
                self.set_input_notice(&message, false);
                cx.notify();
                return;
            }
        };
        let mount = self.storage_mount_for_owner(&owner);
        let key = short_image_key(&png);
        let path = format!("{}/images", mount.trim_end_matches('/'));
        let _ = self.cmd_tx.send(WorkerCommand::PasteImage {
            owner,
            surface_id,
            seq,
            node_id: focused.node_id,
            action,
            payload: focused.payload,
            path,
            key,
            png,
            width,
            height,
        });
        cx.notify();
    }

    pub(crate) fn handle_input_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.focused_input.is_none() {
            return;
        }
        let key = event.keystroke.key.as_str();
        let modifiers = event.keystroke.modifiers;
        let primary = modifiers.control || modifiers.platform;
        if primary {
            match key.to_ascii_lowercase().as_str() {
                "a" => {
                    let changed = self.focused_state_mut().map(select_all).unwrap_or(false);
                    if changed {
                        self.notify_selection_changed(window, cx);
                    }
                    cx.stop_propagation();
                }
                "c" => {
                    if let Some(text) = self.focused_selected_text() {
                        if !text.is_empty() {
                            cx.write_to_clipboard(ClipboardItem::new_string(text));
                        }
                    }
                    cx.stop_propagation();
                }
                "x" => {
                    self.cut_focused_selection(window, cx);
                    cx.stop_propagation();
                }
                "v" => {
                    if let Some(item) = cx.read_from_clipboard() {
                        self.paste_clipboard_item(item, window, cx);
                    }
                    cx.stop_propagation();
                }
                _ => {}
            }
            return;
        }
        if modifiers.alt {
            return;
        }
        if event.keystroke.key_char.is_some() {
            // Printable characters and IME commits are inserted by the
            // platform input handler through EntityInputHandler.
            return;
        }
        match key {
            "enter" => {
                let has_marked = self
                    .focused_input
                    .as_ref()
                    .and_then(|focused| self.input_states.get(&focused.key))
                    .map(|state| state.marked.is_some())
                    .unwrap_or(false);
                if has_marked {
                    return;
                }
                if let Some(focused) = self.focused_input.clone() {
                    let text = self
                        .input_states
                        .get(&focused.key)
                        .map(|state| state.text.clone())
                        .unwrap_or_default();
                    if let Some(state) = self.input_states.get_mut(&focused.key) {
                        state.last_committed = Some(text.clone());
                        state.anchor = None;
                    }
                    self.on_node_action_with_value(
                        focused.origin,
                        focused.node_id,
                        focused.action,
                        focused.payload,
                        Some(Value::String(text)),
                        cx,
                    );
                    cx.stop_propagation();
                }
            }
            "backspace" | "delete" => {
                let Some(focused) = self.focused_input.clone() else {
                    return;
                };
                if let Some(state) = self.input_states.get_mut(&focused.key) {
                    if key == "backspace" {
                        backspace(state);
                    } else {
                        delete_forward(state);
                    }
                }
                let handle = self.input_focus.clone();
                cx.notify();
                window.notify_text_input_changed(&handle);
                self.sync_interaction_elements();
                self.dispatch_live_change(cx);
                cx.stop_propagation();
            }
            "left" | "right" | "home" | "end" => {
                let Some(focused) = self.focused_input.clone() else {
                    return;
                };
                let extend = modifiers.shift;
                if let Some(state) = self.input_states.get_mut(&focused.key) {
                    match key {
                        "left" => {
                            move_cursor_left(state, extend);
                        }
                        "right" => {
                            move_cursor_right(state, extend);
                        }
                        "home" => {
                            move_cursor_home(state, extend);
                        }
                        _ => {
                            move_cursor_end(state, extend);
                        }
                    }
                }
                let handle = self.input_focus.clone();
                cx.notify();
                window.notify_text_selection_changed(&handle);
                cx.stop_propagation();
            }
            "escape" => {
                self.commit_focused_change(cx);
                if let Some(focused) = self.focused_input.clone() {
                    if let Some(escape_action) = focused.escape_action.clone() {
                        let text = self
                            .input_states
                            .get(&focused.key)
                            .map(|state| state.text.clone())
                            .unwrap_or_default();
                        self.on_node_action_with_value(
                            focused.origin,
                            focused.node_id,
                            escape_action,
                            focused.payload,
                            Some(Value::String(text)),
                            cx,
                        );
                    }
                }
                self.focused_input = None;
                window.blur(cx);
                cx.stop_propagation();
                cx.notify();
            }
            _ => {}
        }
    }
}

impl EntityInputHandler for ClevisUi {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let state = self.focused_state()?;
        let range = normalize_utf16_range(&state.text, range);
        *adjusted_range = Some(range.clone());
        let start = utf16_to_byte(&state.text, range.start);
        let end = utf16_to_byte(&state.text, range.end);
        Some(state.text[start..end].to_string())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let state = self.focused_state()?;
        let range = selection_range(state).unwrap_or_else(|| {
            let cursor = normalize_cursor(state, state.cursor);
            cursor..cursor
        });
        let reversed = selection_range(state).is_some() && selection_reversed(state);
        Some(UTF16Selection { range, reversed })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.focused_state().and_then(|state| state.marked.clone())
    }

    fn unmark_text(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if let Some(state) = self.focused_state_mut() {
            if state.marked.take().is_some() {
                cx.notify();
            }
        }
    }

    fn paste(&mut self, item: ClipboardItem, window: &mut Window, cx: &mut Context<Self>) {
        self.paste_clipboard_item(item, window, cx);
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(focused) = self.focused_input.clone() else {
            return;
        };
        if let Some(state) = self.input_states.get_mut(&focused.key) {
            match range {
                Some(range) => {
                    replace_range(state, range, text, MAX_INPUT_VALUE_BYTES);
                }
                None => {
                    replace_selection_or_cursor(state, text, MAX_INPUT_VALUE_BYTES);
                }
            }
        }
        self.sync_interaction_elements();
        self.dispatch_live_change(cx);
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        new_text: &str,
        new_selected_range: Option<Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(focused) = self.focused_input.clone() else {
            return;
        };
        if let Some(state) = self.input_states.get_mut(&focused.key) {
            let range = range
                .or_else(|| state.marked.clone())
                .or_else(|| selection_range(state))
                .unwrap_or(state.cursor..state.cursor);
            replace_and_mark_range(
                state,
                range,
                new_text,
                new_selected_range,
                MAX_INPUT_VALUE_BYTES,
            );
        }
        self.sync_interaction_elements();
        self.dispatch_live_change(cx);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        _range_utf16: Range<usize>,
        element_bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        Some(element_bounds)
    }

    fn character_index_for_point(
        &mut self,
        _point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }

    fn set_selected_text_range(
        &mut self,
        range_utf16: Range<usize>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(state) = self.focused_state_mut() {
            let range = normalize_utf16_range(&state.text, range_utf16);
            if range.start == range.end {
                state.cursor = range.end;
                state.anchor = None;
            } else {
                state.anchor = Some(range.start);
                state.cursor = range.end;
            }
            cx.notify();
        }
    }

    fn text_length_utf16(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        self.focused_state().map(|state| utf16_len(&state.text))
    }

    fn accepts_text_input(&self, _window: &mut Window, _cx: &mut Context<Self>) -> bool {
        self.focused_input.is_some()
    }

    fn text_input_configuration(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> TextInputConfiguration {
        TextInputConfiguration {
            input_action: TextInputAction::Done,
            ..Default::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state_with(text: &str, cursor: usize) -> TextInputState {
        TextInputState {
            text: text.to_string(),
            cursor,
            anchor: None,
            marked: None,
            last_declared: Some(text.to_string()),
            last_committed: Some(text.to_string()),
        }
    }

    #[test]
    fn utf16_offsets_handle_ascii_cjk_and_surrogate_pairs() {
        let text = "a中😀b";
        assert_eq!(utf16_len(text), 5);
        assert_eq!(utf16_len(""), 0);

        assert_eq!(utf16_to_byte(text, 0), 0);
        assert_eq!(utf16_to_byte(text, 1), 1);
        assert_eq!(utf16_to_byte(text, 2), 4);
        assert_eq!(utf16_to_byte(text, 3), 4);
        assert_eq!(utf16_to_byte(text, 4), 8);
        assert_eq!(utf16_to_byte(text, 5), 9);
        assert_eq!(utf16_to_byte(text, 99), 9);

        assert_eq!(byte_to_utf16(text, 0), 0);
        assert_eq!(byte_to_utf16(text, 1), 1);
        assert_eq!(byte_to_utf16(text, 4), 2);
        assert_eq!(byte_to_utf16(text, 8), 4);
        assert_eq!(byte_to_utf16(text, 9), 5);
        assert_eq!(byte_to_utf16(text, 2), 1);
        assert_eq!(byte_to_utf16(text, 6), 2);
        assert_eq!(byte_to_utf16(text, 100), 5);
    }

    #[test]
    fn sanitize_filters_controls_and_truncates_on_char_boundaries() {
        assert_eq!(sanitize_input_text("hello\n\t\0world", 64), "helloworld");
        assert_eq!(sanitize_input_text("a\u{0007}b", 64), "ab");
        assert_eq!(sanitize_input_text("中文abc", 4), "中");
        assert_eq!(sanitize_input_text("中文abc", 3), "中");
        assert_eq!(sanitize_input_text("中文abc", 2), "");
        assert_eq!(sanitize_input_text("😀x", 3), "");
        assert_eq!(sanitize_input_text("😀x", 4), "😀");
        assert_eq!(sanitize_input_text("😀x", 5), "😀x");
    }

    #[test]
    fn insert_and_delete_respect_utf16_ranges_and_emoji() {
        let mut state = state_with("a😀b", 1);
        assert!(replace_range(&mut state, 1..1, "中", MAX_INPUT_VALUE_BYTES));
        assert_eq!(state.text, "a中😀b");
        assert_eq!(state.cursor, 2);

        assert!(backspace(&mut state));
        assert_eq!(state.text, "a😀b");
        assert_eq!(state.cursor, 1);

        assert!(delete_forward(&mut state));
        assert_eq!(state.text, "ab");
        assert_eq!(state.cursor, 1);

        let mut start = state_with("😀", 0);
        assert!(!backspace(&mut start));
        assert_eq!(start.text, "😀");

        let mut end = state_with("😀", 2);
        assert!(!delete_forward(&mut end));
        assert_eq!(end.text, "😀");
    }

    #[test]
    fn range_insert_sanitizes_and_snaps_mid_surrogate_ranges() {
        let mut state = state_with("a😀b", 0);
        replace_range(&mut state, 2..2, "x\ny", MAX_INPUT_VALUE_BYTES);
        assert_eq!(state.text, "axy😀b");
        assert_eq!(state.cursor, 3);

        let mut state = state_with("ab", 1);
        replace_range(&mut state, 0..2, "中文", 6);
        assert_eq!(state.text, "中文");
        assert_eq!(state.cursor, 2);

        let mut truncated = state_with("ab", 1);
        replace_range(&mut truncated, 0..2, "中文", 4);
        assert_eq!(truncated.text, "中");
        assert_eq!(truncated.cursor, 1);
    }

    #[test]
    fn cursor_movement_steps_over_chars_and_clamps() {
        let mut state = state_with("a😀b", 0);
        assert!(move_cursor_right(&mut state, false));
        assert_eq!(state.cursor, 1);
        assert!(move_cursor_right(&mut state, false));
        assert_eq!(state.cursor, 3);
        assert!(move_cursor_right(&mut state, false));
        assert_eq!(state.cursor, 4);
        assert!(!move_cursor_right(&mut state, false));
        assert_eq!(state.cursor, 4);
        assert!(move_cursor_left(&mut state, false));
        assert_eq!(state.cursor, 3);
        assert!(move_cursor_left(&mut state, false));
        assert_eq!(state.cursor, 1);
        assert!(move_cursor_left(&mut state, false));
        assert_eq!(state.cursor, 0);
        assert!(!move_cursor_left(&mut state, false));

        assert!(move_cursor_end(&mut state, false));
        assert_eq!(state.cursor, 4);
        assert!(move_cursor_home(&mut state, false));
        assert_eq!(state.cursor, 0);
    }

    #[test]
    fn selection_extends_with_shift_and_replaces_on_edit() {
        let mut state = state_with("hello world", 0);
        assert!(move_cursor_right(&mut state, true));
        assert!(move_cursor_right(&mut state, true));
        assert!(move_cursor_right(&mut state, true));
        assert!(move_cursor_right(&mut state, true));
        assert!(move_cursor_right(&mut state, true));
        assert_eq!(selection_range(&state), Some(0..5));
        assert_eq!(selected_text(&state).as_deref(), Some("hello"));
        assert!(!selection_reversed(&state));

        // Reversed selection (anchor after cursor) is reported.
        let mut reversed = state_with("hello", 5);
        assert!(move_cursor_left(&mut reversed, true));
        assert!(move_cursor_left(&mut reversed, true));
        assert_eq!(selection_range(&reversed), Some(3..5));
        assert!(selection_reversed(&reversed));

        // Replacing the selection removes it and collapses the anchor.
        let mut state = state_with("hello world", 0);
        for _ in 0..5 {
            move_cursor_right(&mut state, true);
        }
        assert!(replace_selection_or_cursor(
            &mut state,
            "hi",
            MAX_INPUT_VALUE_BYTES
        ));
        assert_eq!(state.text, "hi world");
        assert_eq!(state.anchor, None);
        assert_eq!(state.cursor, 2);

        // Backspace deletes the selection first.
        let mut state = state_with("hello world", 0);
        for _ in 0..5 {
            move_cursor_right(&mut state, true);
        }
        assert!(backspace(&mut state));
        assert_eq!(state.text, " world");
        assert_eq!(state.anchor, None);
        assert_eq!(state.cursor, 0);

        // Select all covers the whole text in UTF-16 units.
        let mut state = state_with("a中😀", 0);
        assert!(select_all(&mut state));
        assert_eq!(selection_range(&state), Some(0..4));
        assert_eq!(selected_text(&state).as_deref(), Some("a中😀"));
    }

    #[test]
    fn ime_preedit_marking_and_commit_flow() {
        let mut state = state_with("a", 1);
        assert!(replace_and_mark_range(
            &mut state,
            1..1,
            "ni",
            Some(2..2),
            MAX_INPUT_VALUE_BYTES
        ));
        assert_eq!(state.text, "ani");
        assert_eq!(state.marked, Some(1..3));
        assert_eq!(state.cursor, 3);

        assert!(replace_and_mark_range(
            &mut state,
            1..3,
            "你",
            None,
            MAX_INPUT_VALUE_BYTES
        ));
        assert_eq!(state.text, "a你");
        assert_eq!(state.marked, Some(1..2));
        assert_eq!(state.cursor, 2);

        assert!(replace_and_mark_range(
            &mut state,
            1..2,
            "",
            None,
            MAX_INPUT_VALUE_BYTES
        ));
        assert_eq!(state.text, "a");
        assert_eq!(state.marked, None);
        assert_eq!(state.cursor, 1);

        let mut state = state_with("", 0);
        replace_and_mark_range(&mut state, 0..0, "ni", None, MAX_INPUT_VALUE_BYTES);
        assert!(replace_range(&mut state, 0..2, "你", MAX_INPUT_VALUE_BYTES));
        assert_eq!(state.text, "你");
        assert_eq!(state.marked, None);
        assert_eq!(state.cursor, 1);
    }

    #[test]
    fn backspace_deletes_marked_range_first() {
        let mut state = state_with("ani", 3);
        state.marked = Some(1..3);
        assert!(backspace(&mut state));
        assert_eq!(state.text, "a");
        assert_eq!(state.marked, None);
        assert_eq!(state.cursor, 1);
    }

    /// Mirrors the declared-value adoption loop in
    /// `ClevisUi::sync_interaction_elements` (app.rs): whenever the plugin
    /// declared value differs from `last_declared`, the local draft is
    /// replaced by the declared value.
    fn sync_adopt_declared(state: &mut TextInputState, declared: Option<&str>) {
        let declared = declared.map(str::to_string);
        if state.last_declared != declared {
            let text = declared.clone().unwrap_or_default();
            state.text = text.clone();
            state.cursor = utf16_len(&text);
            state.anchor = None;
            state.marked = None;
            state.last_declared = declared;
            state.last_committed = Some(text);
        }
    }

    /// Mirrors the blur/Enter dedup check in `commit_focused_change`: a
    /// change action is skipped while the text equals the committed baseline.
    fn commit_would_fire(state: &TextInputState) -> bool {
        state.last_committed.as_deref() != Some(state.text.as_str())
    }

    #[test]
    fn live_change_dispatch_keeps_declared_baseline_and_preserves_draft() {
        // ui-demo pattern: the plugin handles change_action but never echoes
        // the input value, so the declared value stays `None` throughout.
        let mut state = TextInputState {
            text: String::new(),
            cursor: 0,
            anchor: None,
            marked: None,
            last_declared: None,
            last_committed: Some(String::new()),
        };
        let mut declared: Option<&str> = None;

        // First keystroke: edit, pre-dispatch sync, live dispatch, and the
        // trailing sync inside on_node_action_with_value.
        assert!(replace_range(&mut state, 0..0, "a", MAX_INPUT_VALUE_BYTES));
        sync_adopt_declared(&mut state, declared);
        let text = state.text.clone();
        note_live_change_dispatched(&mut state, &text);
        sync_adopt_declared(&mut state, declared);

        assert_eq!(state.text, "a");
        assert_eq!(state.last_declared, None);
        assert_eq!(state.last_committed.as_deref(), Some("a"));
        // Blur/Enter must not re-submit the dispatched text.
        assert!(!commit_would_fire(&state));

        // Second keystroke must not be reset by a stale declared baseline.
        assert!(replace_range(&mut state, 1..1, "b", MAX_INPUT_VALUE_BYTES));
        sync_adopt_declared(&mut state, declared);
        let text = state.text.clone();
        note_live_change_dispatched(&mut state, &text);
        sync_adopt_declared(&mut state, declared);
        assert_eq!(state.text, "ab");
        assert_eq!(state.last_declared, None);
        assert_eq!(state.last_committed.as_deref(), Some("ab"));

        // Plugin writeback equal to the draft still synchronizes normally.
        declared = Some("ab");
        sync_adopt_declared(&mut state, declared);
        assert_eq!(state.text, "ab");
        assert_eq!(state.last_declared.as_deref(), Some("ab"));

        // A further edit keeps the draft until the plugin responds.
        assert!(replace_range(&mut state, 2..2, "c", MAX_INPUT_VALUE_BYTES));
        sync_adopt_declared(&mut state, declared);
        let text = state.text.clone();
        note_live_change_dispatched(&mut state, &text);
        sync_adopt_declared(&mut state, declared);
        assert_eq!(state.text, "abc");
        assert_eq!(state.last_declared.as_deref(), Some("ab"));

        // Plugin normalization/rewrite overrides the local draft.
        declared = Some("ABC");
        sync_adopt_declared(&mut state, declared);
        assert_eq!(state.text, "ABC");
        assert_eq!(state.last_declared.as_deref(), Some("ABC"));
        assert_eq!(state.last_committed.as_deref(), Some("ABC"));
        assert!(!commit_would_fire(&state));
    }

    #[test]
    fn live_change_dispatch_does_not_touch_declared_baseline() {
        let mut state = state_with("old", 3);
        state.last_declared = Some("old".to_string());
        state.last_committed = Some("old".to_string());

        note_live_change_dispatched(&mut state, "new");

        assert_eq!(state.last_declared.as_deref(), Some("old"));
        assert_eq!(state.last_committed.as_deref(), Some("new"));
    }
}
