use crate::app::ClevisUi;
use crate::model::ActionOrigin;
use clevis_ui::MAX_INPUT_VALUE_BYTES;
use gpui::{
    Bounds, Context, EntityInputHandler, KeyDownEvent, Pixels, Point, TextInputAction,
    TextInputConfiguration, UTF16Selection, Window,
};
use serde_json::Value;
use std::ops::Range;

#[derive(Clone, Debug, Default)]
pub(crate) struct TextInputState {
    pub text: String,
    /// Cursor position as a UTF-16 offset.
    pub cursor: usize,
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

fn snapshot_state(state: &TextInputState) -> (String, usize, Option<Range<usize>>) {
    (state.text.clone(), state.cursor, state.marked.clone())
}

fn state_changed(state: &TextInputState, before: &(String, usize, Option<Range<usize>>)) -> bool {
    state.text != before.0 || state.cursor != before.1 || state.marked != before.2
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
        state.marked = None;
        return state_changed(state, &before);
    }
    let cursor = normalize_utf16_range(&state.text, state.cursor..state.cursor).start;
    if cursor == 0 {
        state.cursor = 0;
        return state_changed(state, &before);
    }
    let start = prev_char_boundary_utf16(&state.text, cursor);
    let (range_start, _) = replace_range_raw(state, start..cursor, "", MAX_INPUT_VALUE_BYTES);
    state.cursor = range_start;
    state.marked = None;
    state_changed(state, &before)
}

pub(crate) fn delete_forward(state: &mut TextInputState) -> bool {
    let before = snapshot_state(state);
    if let Some(marked) = state.marked.clone() {
        let range = normalize_utf16_range(&state.text, marked);
        let (start, _) = replace_range_raw(state, range, "", MAX_INPUT_VALUE_BYTES);
        state.cursor = start;
        state.marked = None;
        return state_changed(state, &before);
    }
    let cursor = normalize_utf16_range(&state.text, state.cursor..state.cursor).start;
    if cursor >= utf16_len(&state.text) {
        state.cursor = cursor;
        return state_changed(state, &before);
    }
    let end = next_char_boundary_utf16(&state.text, cursor);
    let (range_start, _) = replace_range_raw(state, cursor..end, "", MAX_INPUT_VALUE_BYTES);
    state.cursor = range_start;
    state.marked = None;
    state_changed(state, &before)
}

pub(crate) fn move_cursor_left(state: &mut TextInputState) -> bool {
    let before = snapshot_state(state);
    let cursor = normalize_utf16_range(&state.text, state.cursor..state.cursor).start;
    state.cursor = prev_char_boundary_utf16(&state.text, cursor);
    state.marked = None;
    state_changed(state, &before)
}

pub(crate) fn move_cursor_right(state: &mut TextInputState) -> bool {
    let before = snapshot_state(state);
    let cursor = normalize_utf16_range(&state.text, state.cursor..state.cursor).start;
    state.cursor = next_char_boundary_utf16(&state.text, cursor);
    state.marked = None;
    state_changed(state, &before)
}

pub(crate) fn move_cursor_home(state: &mut TextInputState) -> bool {
    let before = snapshot_state(state);
    state.cursor = 0;
    state.marked = None;
    state_changed(state, &before)
}

pub(crate) fn move_cursor_end(state: &mut TextInputState) -> bool {
    let before = snapshot_state(state);
    state.cursor = utf16_len(&state.text);
    state.marked = None;
    state_changed(state, &before)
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
                marked: None,
                last_declared: declared.clone(),
                last_committed: Some(initial),
            });
        self.focused_input = Some(meta);
        let handle = self.input_focus.clone();
        window.focus(&handle, cx);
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
        if event.keystroke.key_char.is_some() {
            return;
        }
        let modifiers = &event.keystroke.modifiers;
        if modifiers.control || modifiers.alt || modifiers.platform {
            return;
        }
        let key = event.keystroke.key.as_str();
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
                cx.stop_propagation();
            }
            "left" | "right" | "home" | "end" => {
                let Some(focused) = self.focused_input.clone() else {
                    return;
                };
                if let Some(state) = self.input_states.get_mut(&focused.key) {
                    match key {
                        "left" => {
                            move_cursor_left(state);
                        }
                        "right" => {
                            move_cursor_right(state);
                        }
                        "home" => {
                            move_cursor_home(state);
                        }
                        _ => {
                            move_cursor_end(state);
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
        Some(UTF16Selection {
            range: state.cursor..state.cursor,
            reversed: false,
        })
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
            let range =
                range.unwrap_or_else(|| state.marked.clone().unwrap_or(state.cursor..state.cursor));
            replace_range(state, range, text, MAX_INPUT_VALUE_BYTES);
        }
        self.sync_interaction_elements();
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
            let range =
                range.unwrap_or_else(|| state.marked.clone().unwrap_or(state.cursor..state.cursor));
            replace_and_mark_range(
                state,
                range,
                new_text,
                new_selected_range,
                MAX_INPUT_VALUE_BYTES,
            );
        }
        self.sync_interaction_elements();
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
            state.cursor = range.end;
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
        // Inside the surrogate pair snaps to the start of the emoji.
        assert_eq!(utf16_to_byte(text, 3), 4);
        assert_eq!(utf16_to_byte(text, 4), 8);
        assert_eq!(utf16_to_byte(text, 5), 9);
        assert_eq!(utf16_to_byte(text, 99), 9);

        assert_eq!(byte_to_utf16(text, 0), 0);
        assert_eq!(byte_to_utf16(text, 1), 1);
        assert_eq!(byte_to_utf16(text, 4), 2);
        assert_eq!(byte_to_utf16(text, 8), 4);
        assert_eq!(byte_to_utf16(text, 9), 5);
        // Byte offsets inside a multi-byte character snap down safely.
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
        // Insert before the emoji.
        assert!(replace_range(&mut state, 1..1, "中", MAX_INPUT_VALUE_BYTES));
        assert_eq!(state.text, "a中😀b");
        assert_eq!(state.cursor, 2);

        // Backspace removes the whole CJK character.
        assert!(backspace(&mut state));
        assert_eq!(state.text, "a😀b");
        assert_eq!(state.cursor, 1);

        // Forward delete removes the emoji as a single character.
        assert!(delete_forward(&mut state));
        assert_eq!(state.text, "ab");
        assert_eq!(state.cursor, 1);

        // Backspace at the start is a no-op.
        let mut start = state_with("😀", 0);
        assert!(!backspace(&mut start));
        assert_eq!(start.text, "😀");

        // Deleting past the end is a no-op.
        let mut end = state_with("😀", 2);
        assert!(!delete_forward(&mut end));
        assert_eq!(end.text, "😀");
    }

    #[test]
    fn range_insert_sanitizes_and_snaps_mid_surrogate_ranges() {
        let mut state = state_with("a😀b", 0);
        // Offset 2 is inside the surrogate pair; it snaps to the emoji start.
        replace_range(&mut state, 2..2, "x\ny", MAX_INPUT_VALUE_BYTES);
        assert_eq!(state.text, "axy😀b");
        assert_eq!(state.cursor, 3);

        let mut state = state_with("ab", 1);
        replace_range(&mut state, 0..2, "中文", 6);
        assert_eq!(state.text, "中文");
        assert_eq!(state.cursor, 2);

        let mut truncated = state_with("ab", 1);
        replace_range(&mut truncated, 0..2, "中文", 4);
        // The CJK insert is truncated on a character boundary to fit 4 bytes.
        assert_eq!(truncated.text, "中");
        assert_eq!(truncated.cursor, 1);
    }

    #[test]
    fn cursor_movement_steps_over_chars_and_clamps() {
        let mut state = state_with("a😀b", 0);
        assert!(move_cursor_right(&mut state));
        assert_eq!(state.cursor, 1);
        assert!(move_cursor_right(&mut state));
        assert_eq!(state.cursor, 3);
        assert!(move_cursor_right(&mut state));
        assert_eq!(state.cursor, 4);
        assert!(!move_cursor_right(&mut state));
        assert_eq!(state.cursor, 4);
        assert!(move_cursor_left(&mut state));
        assert_eq!(state.cursor, 3);
        assert!(move_cursor_left(&mut state));
        assert_eq!(state.cursor, 1);
        assert!(move_cursor_left(&mut state));
        assert_eq!(state.cursor, 0);
        assert!(!move_cursor_left(&mut state));

        assert!(move_cursor_end(&mut state));
        assert_eq!(state.cursor, 4);
        assert!(move_cursor_home(&mut state));
        assert_eq!(state.cursor, 0);
    }

    #[test]
    fn ime_preedit_marking_and_commit_flow() {
        let mut state = state_with("a", 1);
        // Start preedit at cursor: "ni" marked at 1..3.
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

        // Update preedit in place to a CJK character.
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

        // Clearing preedit with empty text removes it and clears marked.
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

        // Committing preedit via replace_range clears marked and moves cursor.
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
}
