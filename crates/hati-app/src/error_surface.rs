//! Pure-Rust Wayland overlay error banner for startup and hot-reload diagnostics.

use std::io::IsTerminal;

use hati_core::WindowId;
use hati_ui::{Border, Color, CornerRadii, NodeKind, TextProps, UiNode, UiTree};
use hati_wayland::{Anchors, Keyboard, Layer, Margins, WindowKind, WindowOptions};
use taffy::prelude::{AlignItems, Dimension, FlexDirection, LengthPercentage, Rect, Size, Style};

use crate::runtime::{AppWindow, HostState};

const ERROR_LINES_MAX: usize = 2;
const ERROR_LINE_CHARS_MAX: usize = 52;
const ERROR_CHARS_MAX: usize = 160;
const BANNER_WIDTH_PX: u32 = 440;
const BANNER_HEIGHT_PX: u32 = 84;

pub fn is_headless_stderr() -> bool {
    !std::io::stderr().is_terminal()
}

/// Strips stack tracebacks, shortens `$HOME` to `~`, removes control characters,
/// and wraps into at most two bounded lines.
pub fn format_error_body(raw: &str) -> String {
    let trimmed = raw.trim();
    let trimmed = trimmed
        .strip_prefix("luau error: runtime error: ")
        .or_else(|| trimmed.strip_prefix("luau error: syntax error: "))
        .or_else(|| trimmed.strip_prefix("luau error: "))
        .unwrap_or(trimmed);

    let primary = trimmed
        .split("\nstack traceback:")
        .next()
        .unwrap_or(trimmed)
        .trim();

    let shortened = match std::env::var("HOME") {
        Ok(home) if !home.is_empty() => primary.replace(&home, "~"),
        _ => primary.to_owned(),
    };

    let mut clean = String::with_capacity(shortened.len().min(ERROR_CHARS_MAX));
    let mut truncated = false;
    for ch in shortened.chars() {
        if ch == '\r' || (ch.is_control() && ch != '\n' && ch != '\t') {
            continue;
        }
        if clean.chars().count() >= ERROR_CHARS_MAX {
            truncated = true;
            break;
        }
        clean.push(if ch == '\t' || ch == '\n' { ' ' } else { ch });
    }

    let mut lines: Vec<String> = Vec::with_capacity(ERROR_LINES_MAX);
    let mut current = String::new();
    let mut current_len = 0usize;

    for word in clean.split_whitespace() {
        let word_len = word.chars().count();
        let need_space = usize::from(!current.is_empty());
        if current_len + need_space + word_len <= ERROR_LINE_CHARS_MAX {
            if need_space == 1 {
                current.push(' ');
                current_len += 1;
            }
            current.push_str(word);
            current_len += word_len;
        } else if lines.len() + 1 < ERROR_LINES_MAX {
            if !current.is_empty() {
                lines.push(std::mem::take(&mut current));
            }
            if word_len > ERROR_LINE_CHARS_MAX {
                let head: String = word.chars().take(ERROR_LINE_CHARS_MAX).collect();
                lines.push(head);
                let rest: String = word.chars().skip(ERROR_LINE_CHARS_MAX).collect();
                current_len = rest.chars().count().min(ERROR_LINE_CHARS_MAX);
                current = rest.chars().take(ERROR_LINE_CHARS_MAX).collect();
                if rest.chars().count() > ERROR_LINE_CHARS_MAX {
                    truncated = true;
                    break;
                }
            } else {
                current.push_str(word);
                current_len = word_len;
            }
        } else {
            truncated = true;
            break;
        }
    }

    if !current.is_empty() && lines.len() < ERROR_LINES_MAX {
        lines.push(current);
    }
    if lines.is_empty() {
        return "unknown error".to_owned();
    }
    if truncated && let Some(last) = lines.last_mut() {
        while last.chars().count() + 3 > ERROR_LINE_CHARS_MAX && !last.is_empty() {
            last.pop();
        }
        last.push_str("...");
    }
    lines.join("\n")
}

/// Builds a pure-Rust [`UiTree`] for the error overlay banner.
pub fn build_error_banner_tree(title: &str, body: &str) -> UiTree {
    let mut tree = UiTree::new();
    let mut card = UiNode::container();
    card.style.background = Some(Color::from_u8(0x14, 0x17, 0x20, 0xf2));
    card.style.border = Some(Border {
        width: 1.5,
        color: Color::from_u8(0xf2, 0x8b, 0x82, 0xbb),
    });
    card.style.radius = CornerRadii::uniform(12.0);
    card.style.clip = true;
    card.style.layout = Style {
        flex_direction: FlexDirection::Column,
        align_items: Some(AlignItems::FlexStart),
        gap: Size {
            width: LengthPercentage::Length(0.0),
            height: LengthPercentage::Length(4.0),
        },
        padding: Rect {
            left: LengthPercentage::Length(14.0),
            right: LengthPercentage::Length(14.0),
            top: LengthPercentage::Length(10.0),
            bottom: LengthPercentage::Length(10.0),
        },
        size: Size {
            width: Dimension::Percent(1.0),
            height: Dimension::Percent(1.0),
        },
        ..Style::default()
    };

    let Ok(root) = tree.add_node(card) else {
        return tree;
    };
    let _ = tree.set_root(root);

    let title_node = UiNode::new(NodeKind::Text(TextProps {
        text: title.to_string(),
        font_size: 13.0,
        weight: Some(700),
        color: Color::from_u8(0xf2, 0x8b, 0x82, 0xff),
        ..TextProps::default()
    }));
    if let Ok(tid) = tree.add_node(title_node) {
        let _ = tree.append_child(root, tid);
    }

    for line in body.lines().take(ERROR_LINES_MAX) {
        let line_node = UiNode::new(NodeKind::Text(TextProps {
            text: line.to_string(),
            font_size: 11.5,
            color: Color::from_u8(0xc8, 0xd0, 0xde, 0xff),
            ..TextProps::default()
        }));
        if let Ok(lid) = tree.add_node(line_node) {
            let _ = tree.append_child(root, lid);
        }
    }

    tree
}

/// Shows or updates a pure-Rust Wayland overlay error banner window on `host`.
pub fn show_error_banner(host: &mut HostState, title: &str, raw_error: &str) -> Option<WindowId> {
    let body = format_error_body(raw_error);
    let tree = build_error_banner_tree(title, &body);

    if let Some((&existing_id, win)) = host.windows.iter_mut().find(|(_, w)| w.is_error_banner) {
        win.tree = tree;
        win.dirty = true;
        host.needs_redraw = true;
        return Some(existing_id);
    }

    let options = WindowOptions {
        kind: WindowKind::Layer,
        layer: Layer::Overlay,
        anchor: Anchors {
            top: true,
            bottom: false,
            left: false,
            right: false,
        },
        margins: Margins {
            top: 12,
            right: 0,
            bottom: 0,
            left: 0,
        },
        width: BANNER_WIDTH_PX,
        height: BANNER_HEIGHT_PX,
        exclusive_zone: 0,
        keyboard: Keyboard::None,
        namespace: "hati-error-banner".to_string(),
        ..WindowOptions::default()
    };

    let wl = host.wayland.as_mut()?;
    let id = wl.create_window(&options).ok()?;
    let mut win = AppWindow::new(id, None, options);
    win.tree = tree;
    win.dirty = true;
    win.is_error_banner = true;
    host.windows.insert(id, win);
    host.needs_redraw = true;
    Some(id)
}

/// Removes any active overlay error banner window.
pub fn dismiss_error_banner(host: &mut HostState) {
    let ids: Vec<WindowId> = host
        .windows
        .iter()
        .filter(|(_, w)| w.is_error_banner)
        .map(|(&id, _)| id)
        .collect();
    if !ids.is_empty() {
        crate::runtime::destroy_window_batch(host, &ids);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_error_body_bounds_lines_and_strips_traceback() {
        assert_eq!(format_error_body("  \n\t  "), "unknown error");
        assert_eq!(format_error_body("a\x07\tb\nc"), "a b c");
        assert_eq!(
            format_error_body(
                "luau error: runtime error: main.luau:5: oops\nstack traceback:\n\t[C]: in ?"
            ),
            "main.luau:5: oops"
        );
        let long_msg = "~/.config/hati/main.luau:56: attempt to index nil with 'start' and extra details that wrap past two lines cleanly";
        let formatted = format_error_body(long_msg);
        assert!(formatted.lines().count() <= ERROR_LINES_MAX);
        assert!(
            formatted
                .lines()
                .all(|l| l.chars().count() <= ERROR_LINE_CHARS_MAX)
        );
        assert!(formatted.ends_with("..."));
    }
}
