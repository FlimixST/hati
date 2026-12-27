//! Single-line UTF-8 text input editing, selection, word stepping, and pointer hit-testing.

use hati_core::Modifiers;

const MULTI_CLICK_WINDOW_MS: u64 = 400;
const MULTI_CLICK_TOLERANCE_PX: f32 = 6.0;

/// Retained cursor, selection, and horizontal scroll state for one text input.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct TextInputState {
    pub cursor: usize,
    pub anchor: usize,
    pub scroll_x: f32,
    pub last_click_ms: u64,
    pub last_click_x: f32,
    pub click_count: u8,
}

/// Outcome produced by handling a keyboard event on a text input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TextInputAction {
    None,
    Changed(String),
    Submit(String),
    Escape,
    Copy(String),
    Cut { next: String, copied: String },
    RequestPaste,
}

impl TextInputState {
    /// Clamps `cursor` and `anchor` to valid UTF-8 character boundaries within `value`.
    pub fn clamp(&mut self, value: &str) {
        self.cursor = clamp_char_boundary(value, self.cursor);
        self.anchor = clamp_char_boundary(value, self.anchor);
    }

    /// Returns the ordered `(start, end)` byte range if a non-empty selection is active.
    pub fn selection(&self, value: &str) -> Option<(usize, usize)> {
        let a = clamp_char_boundary(value, self.anchor);
        let b = clamp_char_boundary(value, self.cursor);
        if a == b {
            None
        } else if a < b {
            Some((a, b))
        } else {
            Some((b, a))
        }
    }

    /// Returns the selected UTF-8 slice if a non-empty selection is active.
    pub fn selected_text<'a>(&self, value: &'a str) -> Option<&'a str> {
        let (start, end) = self.selection(value)?;
        value.get(start..end)
    }

    /// Replaces the current selection (or inserts at cursor) with `inserted`, stripping newlines.
    pub fn insert_text(&mut self, value: &str, inserted: &str) -> String {
        self.clamp(value);
        let clean: String = inserted
            .chars()
            .filter(|c| !matches!(c, '\r' | '\n'))
            .collect();
        let (start, end) = self.selection(value).unwrap_or((self.cursor, self.cursor));
        let mut next = String::with_capacity(value.len() - (end - start) + clean.len());
        next.push_str(&value[..start]);
        next.push_str(&clean);
        next.push_str(&value[end..]);
        let next_pos = start + clean.len();
        self.cursor = next_pos;
        self.anchor = next_pos;
        next
    }

    /// Processes a keyboard event against `value` and updates cursor/selection state.
    pub fn handle_key(
        &mut self,
        value: &str,
        key: &str,
        text: Option<&str>,
        mods: Modifiers,
    ) -> TextInputAction {
        self.clamp(value);
        if mods.ctrl
            && !mods.alt
            && !mods.super_key
            && let Some(action) = self.handle_ctrl_shortcut(value, key)
        {
            return action;
        }
        match key {
            "Left" => {
                self.move_left(value, mods.shift, mods.ctrl);
                TextInputAction::None
            }
            "Right" => {
                self.move_right(value, mods.shift, mods.ctrl);
                TextInputAction::None
            }
            "Home" => {
                self.cursor = 0;
                if !mods.shift {
                    self.anchor = 0;
                }
                TextInputAction::None
            }
            "End" => {
                self.cursor = value.len();
                if !mods.shift {
                    self.anchor = value.len();
                }
                TextInputAction::None
            }
            "BackSpace" | "Backspace" => self.delete_backward(value, mods.ctrl),
            "Delete" => self.delete_forward(value, mods.ctrl),
            "Return" | "KP_Enter" | "Enter" => TextInputAction::Submit(value.to_string()),
            "Escape" => TextInputAction::Escape,
            _ => self.handle_text_insert(value, text, mods),
        }
    }

    /// Handles a pointer press at `local_x` relative to the text content origin.
    pub fn handle_pointer_down(
        &mut self,
        value: &str,
        local_x: f32,
        time_ms: u64,
        shift: bool,
        measure: &mut impl FnMut(&str) -> f32,
    ) {
        self.clamp(value);
        let is_consecutive = time_ms.saturating_sub(self.last_click_ms) <= MULTI_CLICK_WINDOW_MS
            && (local_x - self.last_click_x).abs() <= MULTI_CLICK_TOLERANCE_PX;
        self.click_count = if is_consecutive {
            self.click_count.saturating_add(1).min(3)
        } else {
            1
        };
        self.last_click_ms = time_ms;
        self.last_click_x = local_x;

        let content_x = (local_x + self.scroll_x).max(0.0);
        let offset = byte_offset_at_x(value, content_x, measure);

        match self.click_count {
            3 => {
                self.anchor = 0;
                self.cursor = value.len();
            }
            2 => {
                let (start, end) = word_bounds(value, offset);
                self.anchor = start;
                self.cursor = end;
            }
            _ => {
                self.cursor = offset;
                if !shift {
                    self.anchor = offset;
                }
            }
        }
    }

    /// Updates drag selection while the primary pointer button is held.
    pub fn handle_pointer_drag(
        &mut self,
        value: &str,
        local_x: f32,
        measure: &mut impl FnMut(&str) -> f32,
    ) {
        self.clamp(value);
        let content_x = (local_x + self.scroll_x).max(0.0);
        self.cursor = byte_offset_at_x(value, content_x, measure);
    }

    /// Scrolls horizontally so the caret remains inside `0..viewport_width`.
    pub fn ensure_cursor_visible(
        &mut self,
        value: &str,
        viewport_width: f32,
        measure: &mut impl FnMut(&str) -> f32,
    ) {
        self.clamp(value);
        if viewport_width <= 0.0 {
            self.scroll_x = 0.0;
            return;
        }
        let caret_x = measure(&value[..self.cursor]);
        let margin = 2.0_f32.min(viewport_width * 0.25);
        if caret_x < self.scroll_x {
            self.scroll_x = caret_x.max(0.0);
        } else if caret_x > self.scroll_x + viewport_width - margin {
            self.scroll_x = (caret_x - viewport_width + margin).max(0.0);
        }
    }

    fn handle_ctrl_shortcut(&mut self, value: &str, key: &str) -> Option<TextInputAction> {
        match key {
            "a" | "A" | "Cyrillic_ef" | "Cyrillic_EF" => {
                self.anchor = 0;
                self.cursor = value.len();
                Some(TextInputAction::None)
            }
            "c" | "C" | "Cyrillic_es" | "Cyrillic_ES" => {
                let Some(sel) = self.selected_text(value) else {
                    return Some(TextInputAction::None);
                };
                Some(TextInputAction::Copy(sel.to_string()))
            }
            "x" | "X" | "Cyrillic_che" | "Cyrillic_CHE" => {
                let Some((start, end)) = self.selection(value) else {
                    return Some(TextInputAction::None);
                };
                let copied = value[start..end].to_string();
                let next = delete_range(value, start, end);
                self.cursor = start;
                self.anchor = start;
                Some(TextInputAction::Cut { next, copied })
            }
            "v" | "V" | "Cyrillic_em" | "Cyrillic_EM" => Some(TextInputAction::RequestPaste),
            "u" | "U" | "Cyrillic_ghe" | "Cyrillic_GHE" => {
                if self.cursor == 0 && self.anchor == 0 {
                    return Some(TextInputAction::None);
                }
                let next = delete_range(value, 0, self.cursor);
                self.cursor = 0;
                self.anchor = 0;
                Some(TextInputAction::Changed(next))
            }
            _ => None,
        }
    }

    fn move_left(&mut self, value: &str, shift: bool, ctrl: bool) {
        if !shift && let Some((start, _)) = self.selection(value) {
            self.cursor = start;
            self.anchor = start;
            return;
        }
        self.cursor = if ctrl {
            prev_word(value, self.cursor)
        } else {
            prev_char(value, self.cursor)
        };
        if !shift {
            self.anchor = self.cursor;
        }
    }

    fn move_right(&mut self, value: &str, shift: bool, ctrl: bool) {
        if !shift && let Some((_, end)) = self.selection(value) {
            self.cursor = end;
            self.anchor = end;
            return;
        }
        self.cursor = if ctrl {
            next_word(value, self.cursor)
        } else {
            next_char(value, self.cursor)
        };
        if !shift {
            self.anchor = self.cursor;
        }
    }

    fn delete_backward(&mut self, value: &str, ctrl: bool) -> TextInputAction {
        if let Some((start, end)) = self.selection(value) {
            let next = delete_range(value, start, end);
            self.cursor = start;
            self.anchor = start;
            return TextInputAction::Changed(next);
        }
        if self.cursor == 0 {
            return TextInputAction::None;
        }
        let target = if ctrl {
            prev_word(value, self.cursor)
        } else {
            prev_char(value, self.cursor)
        };
        let next = delete_range(value, target, self.cursor);
        self.cursor = target;
        self.anchor = target;
        TextInputAction::Changed(next)
    }

    fn delete_forward(&mut self, value: &str, ctrl: bool) -> TextInputAction {
        if let Some((start, end)) = self.selection(value) {
            let next = delete_range(value, start, end);
            self.cursor = start;
            self.anchor = start;
            return TextInputAction::Changed(next);
        }
        if self.cursor >= value.len() {
            return TextInputAction::None;
        }
        let target = if ctrl {
            next_word(value, self.cursor)
        } else {
            next_char(value, self.cursor)
        };
        let next = delete_range(value, self.cursor, target);
        self.anchor = self.cursor;
        TextInputAction::Changed(next)
    }

    fn handle_text_insert(
        &mut self,
        value: &str,
        text: Option<&str>,
        mods: Modifiers,
    ) -> TextInputAction {
        if mods.ctrl || mods.alt || mods.super_key {
            return TextInputAction::None;
        }
        let Some(raw) = text else {
            return TextInputAction::None;
        };
        let printable: String = raw.chars().filter(|c| !c.is_control()).collect();
        if printable.is_empty() {
            return TextInputAction::None;
        }
        let next = self.insert_text(value, &printable);
        TextInputAction::Changed(next)
    }
}

fn delete_range(value: &str, start: usize, end: usize) -> String {
    let mut next = String::with_capacity(value.len().saturating_sub(end.saturating_sub(start)));
    next.push_str(&value[..start]);
    next.push_str(&value[end..]);
    next
}

/// Clamps `offset` down to the nearest valid UTF-8 character boundary in `text`.
pub fn clamp_char_boundary(text: &str, offset: usize) -> usize {
    let mut idx = offset.min(text.len());
    while idx > 0 && !text.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

/// Returns the UTF-8 byte offset of the character preceding `offset`.
pub fn prev_char(text: &str, offset: usize) -> usize {
    let idx = clamp_char_boundary(text, offset);
    if idx == 0 {
        return 0;
    }
    text[..idx]
        .char_indices()
        .next_back()
        .map_or(0, |(pos, _)| pos)
}

/// Returns the UTF-8 byte offset of the character following `offset`.
pub fn next_char(text: &str, offset: usize) -> usize {
    let idx = clamp_char_boundary(text, offset);
    if idx >= text.len() {
        return text.len();
    }
    text[idx..]
        .chars()
        .next()
        .map_or(text.len(), |ch| idx + ch.len_utf8())
}

fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

/// Returns the byte offset of the start of the previous word from `offset`.
pub fn prev_word(text: &str, offset: usize) -> usize {
    let idx = clamp_char_boundary(text, offset);
    let mut iter = text[..idx].char_indices().rev().peekable();
    while let Some(&(_, ch)) = iter.peek() {
        if !is_word_char(ch) {
            iter.next();
        } else {
            break;
        }
    }
    let mut result = 0;
    while let Some(&(pos, ch)) = iter.peek() {
        if is_word_char(ch) {
            result = pos;
            iter.next();
        } else {
            break;
        }
    }
    result
}

/// Returns the byte offset of the end of the next word from `offset`.
pub fn next_word(text: &str, offset: usize) -> usize {
    let idx = clamp_char_boundary(text, offset);
    let mut iter = text[idx..].char_indices().peekable();
    while let Some(&(_, ch)) = iter.peek() {
        if !is_word_char(ch) {
            iter.next();
        } else {
            break;
        }
    }
    while let Some(&(_, ch)) = iter.peek() {
        if is_word_char(ch) {
            iter.next();
        } else {
            break;
        }
    }
    iter.peek().map_or(text.len(), |&(rel, _)| idx + rel)
}

/// Returns `(start, end)` byte bounds of the word or non-word run containing `offset`.
pub fn word_bounds(text: &str, offset: usize) -> (usize, usize) {
    let idx = clamp_char_boundary(text, offset);
    if text.is_empty() {
        return (0, 0);
    }
    let probe = if idx < text.len() {
        idx
    } else {
        prev_char(text, idx)
    };
    let Some(ch) = text[probe..].chars().next() else {
        return (0, 0);
    };
    let want_word = is_word_char(ch);

    let mut start = probe;
    for (pos, c) in text[..probe].char_indices().rev() {
        if is_word_char(c) == want_word {
            start = pos;
        } else {
            break;
        }
    }

    let mut end = probe;
    for (rel, c) in text[probe..].char_indices() {
        if is_word_char(c) == want_word {
            end = probe + rel + c.len_utf8();
        } else {
            break;
        }
    }
    (start, end)
}

/// Finds the UTF-8 byte offset whose measured prefix width is closest to `target_x`.
pub fn byte_offset_at_x(text: &str, target_x: f32, measure: &mut impl FnMut(&str) -> f32) -> usize {
    if text.is_empty() || target_x <= 0.0 {
        return 0;
    }
    let mut boundaries: Vec<usize> = text.char_indices().map(|(i, _)| i).collect();
    boundaries.push(text.len());

    let mut lo = 0usize;
    let mut hi = boundaries.len() - 1;
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        let width = measure(&text[..boundaries[mid]]);
        if width < target_x {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    if lo == 0 {
        return 0;
    }
    let right_offset = boundaries[lo];
    let left_offset = boundaries[lo - 1];
    let left_w = measure(&text[..left_offset]);
    let right_w = measure(&text[..right_offset]);
    if (target_x - left_w).abs() <= (right_w - target_x).abs() {
        left_offset
    } else {
        right_offset
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mono_measure(s: &str) -> f32 {
        s.chars().count() as f32 * 10.0
    }

    #[test]
    fn utf8_char_and_word_navigation() {
        let text = "hello мир world";
        assert_eq!(next_char(text, 6), 8);
        assert_eq!(prev_char(text, 8), 6);
        assert_eq!(next_word(text, 0), 5);
        assert_eq!(next_word(text, 5), 12);
        assert_eq!(prev_word(text, text.len()), 13);
        assert_eq!(word_bounds(text, 8), (6, 12));
    }

    #[test]
    fn ctrl_shortcuts_support_latin_and_cyrillic_keysyms() {
        let ctrl = Modifiers {
            ctrl: true,
            ..Modifiers::default()
        };
        let mut state = TextInputState::default();
        let value = "hello world";

        assert_eq!(
            state.handle_key(value, "Cyrillic_ef", None, ctrl),
            TextInputAction::None
        );
        assert_eq!(state.selection(value), Some((0, value.len())));

        assert_eq!(
            state.handle_key(value, "Cyrillic_es", None, ctrl),
            TextInputAction::Copy(value.to_string())
        );

        assert_eq!(
            state.handle_key(value, "Cyrillic_che", None, ctrl),
            TextInputAction::Cut {
                next: String::new(),
                copied: value.to_string(),
            }
        );

        assert_eq!(
            state.handle_key(value, "Cyrillic_em", None, ctrl),
            TextInputAction::RequestPaste
        );

        state.cursor = 5;
        state.anchor = 5;
        assert_eq!(
            state.handle_key(value, "Cyrillic_ghe", None, ctrl),
            TextInputAction::Changed(" world".to_string())
        );
    }

    #[test]
    fn pointer_click_multi_click_and_drag_selection() {
        let value = "alpha beta";
        let mut state = TextInputState::default();
        let mut measure = mono_measure;

        state.handle_pointer_down(value, 22.0, 100, false, &mut measure);
        assert_eq!(state.cursor, 2);
        assert_eq!(state.anchor, 2);

        state.handle_pointer_drag(value, 54.0, &mut measure);
        assert_eq!(state.selection(value), Some((2, 5)));

        // Double-click selects the word under the pointer.
        state.handle_pointer_down(value, 22.0, 200, false, &mut measure);
        assert_eq!(state.selection(value), Some((0, 5)));

        // Triple-click selects the entire line.
        state.handle_pointer_down(value, 22.0, 300, false, &mut measure);
        assert_eq!(state.selection(value), Some((0, value.len())));
    }
}
