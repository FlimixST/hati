//! Single-line UTF-8 text input backed by `parley::PlainEditor`.

use std::cell::RefCell;

use hati_core::Modifiers;
use parley::{Affinity, Cursor, FontContext, LayoutContext, PlainEditor, PlainEditorDriver};

const MULTI_CLICK_WINDOW_MS: u64 = 400;
const MULTI_CLICK_TOLERANCE_PX: f32 = 6.0;
const DEFAULT_EDITOR_FONT_SIZE: f32 = 14.0;

struct SharedContexts {
    font_cx: FontContext,
    layout_cx: LayoutContext<()>,
}

thread_local! {
    static EDITOR_CONTEXTS: RefCell<SharedContexts> = RefCell::new(SharedContexts {
        font_cx: FontContext::new(),
        layout_cx: LayoutContext::new(),
    });
}

/// Retained editing, selection, and horizontal scroll state for one text input.
#[derive(Debug, Clone)]
pub struct TextInputState {
    editor: PlainEditor<()>,
    pub scroll_x: f32,
    pub last_click_ms: u64,
    pub last_click_x: f32,
    pub click_count: u8,
}

impl Default for TextInputState {
    fn default() -> Self {
        Self {
            editor: PlainEditor::new(DEFAULT_EDITOR_FONT_SIZE),
            scroll_x: 0.0,
            last_click_ms: 0,
            last_click_x: 0.0,
            click_count: 0,
        }
    }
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
    /// Syncs the editor buffer with `value`, clamping cursor and selection to UTF-8 boundaries.
    pub fn clamp(&mut self, value: &str) {
        if self.editor.raw_text() != value {
            self.editor.set_text(value);
        }
    }

    /// Returns the caret byte offset clamped to a UTF-8 character boundary within `value`.
    pub fn cursor(&self, value: &str) -> usize {
        clamp_char_boundary(value, self.editor.raw_selection().focus().index())
    }

    /// Returns the ordered `(start, end)` byte range if a non-empty selection is active.
    pub fn selection(&self, value: &str) -> Option<(usize, usize)> {
        let range = self.editor.raw_selection().text_range();
        let start = clamp_char_boundary(value, range.start);
        let end = clamp_char_boundary(value, range.end);
        (start != end).then_some((start.min(end), start.max(end)))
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
        self.with_driver(|drv| drv.insert_or_replace_selection(&clean));
        self.editor.raw_text().to_string()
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
                self.with_driver(|drv| match (mods.shift, mods.ctrl) {
                    (false, false) => drv.move_left(),
                    (false, true) => drv.move_word_left(),
                    (true, false) => drv.select_left(),
                    (true, true) => drv.select_word_left(),
                });
                TextInputAction::None
            }
            "Right" => {
                self.with_driver(|drv| match (mods.shift, mods.ctrl) {
                    (false, false) => drv.move_right(),
                    (false, true) => drv.move_word_right(),
                    (true, false) => drv.select_right(),
                    (true, true) => drv.select_word_right(),
                });
                TextInputAction::None
            }
            "Home" => {
                self.with_driver(|drv| {
                    if mods.shift {
                        drv.select_to_text_start();
                    } else {
                        drv.move_to_text_start();
                    }
                });
                TextInputAction::None
            }
            "End" => {
                self.with_driver(|drv| {
                    if mods.shift {
                        drv.select_to_text_end();
                    } else {
                        drv.move_to_text_end();
                    }
                });
                TextInputAction::None
            }
            "BackSpace" | "Backspace" => self.apply_delete(value, |drv| {
                if mods.ctrl {
                    drv.backdelete_word();
                } else {
                    drv.backdelete();
                }
            }),
            "Delete" => self.apply_delete(value, |drv| {
                if mods.ctrl {
                    drv.delete_word();
                } else {
                    drv.delete();
                }
            }),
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

        let click_count = self.click_count;
        self.with_driver(|drv| match click_count {
            3 => drv.select_all(),
            2 => {
                let layout = drv.layout();
                let rect = Cursor::from_byte_index(layout, offset, Affinity::Downstream)
                    .geometry(layout, 0.0);
                drv.select_word_at_point(rect.x0 as f32, ((rect.y0 + rect.y1) * 0.5) as f32);
            }
            _ if shift => drv.extend_selection_to_byte(offset),
            _ => drv.move_to_byte(offset),
        });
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
        let offset = byte_offset_at_x(value, content_x, measure);
        self.with_driver(|drv| drv.extend_selection_to_byte(offset));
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
        let cursor = self.cursor(value);
        let caret_x = measure(&value[..cursor]);
        let margin = 2.0_f32.min(viewport_width * 0.25);
        if caret_x < self.scroll_x {
            self.scroll_x = caret_x.max(0.0);
        } else if caret_x > self.scroll_x + viewport_width - margin {
            self.scroll_x = (caret_x - viewport_width + margin).max(0.0);
        }
    }

    fn with_driver<R>(&mut self, f: impl FnOnce(&mut PlainEditorDriver<'_, ()>) -> R) -> R {
        EDITOR_CONTEXTS.with(|cell| {
            let mut ctx = cell.borrow_mut();
            let SharedContexts { font_cx, layout_cx } = &mut *ctx;
            let mut driver = self.editor.driver(font_cx, layout_cx);
            f(&mut driver)
        })
    }

    fn apply_delete(
        &mut self,
        value: &str,
        op: impl FnOnce(&mut PlainEditorDriver<'_, ()>),
    ) -> TextInputAction {
        self.with_driver(op);
        let next = self.editor.raw_text();
        if next == value {
            TextInputAction::None
        } else {
            TextInputAction::Changed(next.to_string())
        }
    }

    fn handle_ctrl_shortcut(&mut self, value: &str, key: &str) -> Option<TextInputAction> {
        match key {
            "a" | "A" | "Cyrillic_ef" | "Cyrillic_EF" => {
                self.with_driver(|drv| drv.select_all());
                Some(TextInputAction::None)
            }
            "c" | "C" | "Cyrillic_es" | "Cyrillic_ES" => {
                let Some(sel) = self.selected_text(value) else {
                    return Some(TextInputAction::None);
                };
                Some(TextInputAction::Copy(sel.to_string()))
            }
            "x" | "X" | "Cyrillic_che" | "Cyrillic_CHE" => {
                let Some(copied) = self.selected_text(value).map(str::to_owned) else {
                    return Some(TextInputAction::None);
                };
                self.with_driver(|drv| drv.delete_selection());
                Some(TextInputAction::Cut {
                    next: self.editor.raw_text().to_string(),
                    copied,
                })
            }
            "v" | "V" | "Cyrillic_em" | "Cyrillic_EM" => Some(TextInputAction::RequestPaste),
            "u" | "U" | "Cyrillic_ghe" | "Cyrillic_GHE" => {
                let cursor = self.cursor(value);
                if cursor == 0 {
                    return Some(TextInputAction::None);
                }
                self.with_driver(|drv| {
                    drv.select_byte_range(0, cursor);
                    drv.delete_selection();
                });
                Some(TextInputAction::Changed(self.editor.raw_text().to_string()))
            }
            _ => None,
        }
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

/// Clamps `offset` down to the nearest valid UTF-8 character boundary in `text`.
pub fn clamp_char_boundary(text: &str, offset: usize) -> usize {
    let mut idx = offset.min(text.len());
    while idx > 0 && !text.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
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
        let none = Modifiers::default();
        let ctrl = Modifiers {
            ctrl: true,
            ..Modifiers::default()
        };
        let mut state = TextInputState::default();

        state.handle_key(text, "Home", None, none);
        assert_eq!(state.cursor(text), 0);

        state.handle_key(text, "Right", None, ctrl);
        assert_eq!(state.cursor(text), 5);

        // Step right over the space and into the Cyrillic word.
        state.handle_key(text, "Right", None, none);
        assert_eq!(state.cursor(text), 6);
        state.handle_key(text, "Right", None, none);
        assert_eq!(state.cursor(text), 8);
        state.handle_key(text, "Left", None, none);
        assert_eq!(state.cursor(text), 6);

        state.handle_key(text, "End", None, none);
        assert_eq!(state.cursor(text), text.len());
        state.handle_key(text, "Left", None, ctrl);
        assert_eq!(state.cursor(text), 13);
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

        state.clamp(value);
        state.with_driver(|drv| drv.move_to_byte(5));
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
        assert_eq!(state.cursor(value), 2);
        assert_eq!(state.selection(value), None);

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
