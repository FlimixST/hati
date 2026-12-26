use std::io::IsTerminal;

use crate::runtime::{Runtime, RuntimeError};

const ERROR_LINES_MAX: usize = 2;
const ERROR_LINE_CHARS_MAX: usize = 46;
const ERROR_CHARS_MAX: usize = 140;

const ERROR_BANNER_LUAU: &str = r##"
local state = require("@hati/state")
local time = require("@hati/time")
local ui = require("@hati/ui")

local DURATION_MS = 8000
local ENTRY_SPRING: ui.SpringSpec = { damping = 0.84, stiffness = 480 }

-- White strokes are required so multiplicative color tinting applies cleanly.
local ICON_ALERT = '<svg viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="9"/><line x1="12" y1="8" x2="12" y2="12"/><line x1="12" y1="16" x2="12.01" y2="16"/></svg>'
local ICON_CLOSE = '<svg viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2.2" stroke-linecap="round"><line x1="6" y1="6" x2="18" y2="18"/><line x1="18" y1="6" x2="6" y2="18"/></svg>'

local title = tostring(__hati_error_title or "Config error")
local body = tostring(__hati_error_body or "unknown error")

local existing = __hati_error_banner
if type(existing) == "table" and existing.win and existing.win._handle then
    existing.reset()
    existing.title:set(title)
    existing.body:set(body)
    return
end

local title_sig = state.signal(title)
local body_sig = state.signal(body)
local hovered_sig = state.signal(false)
local close_hovered_sig = state.signal(false)
local open_sig = state.signal(true)

local remaining_ms = DURATION_MS
local last_tick_ms: number? = nil

local win
local function dismiss()
    __hati_error_banner = nil
    if win and win._handle then
        win:delete()
    end
end

win = ui.window({
    kind = "layer",
    layer = "overlay",
    anchor = { "top" },
    width = 416,
    height = 86,
    exclusive_zone = 0,
    keyboard = "on_demand",
    namespace = "hati-error-banner",
    on_close = function()
        __hati_error_banner = nil
    end,
}, function()
    local cur_title = title_sig:get()
    local cur_body = body_sig:get()
    local is_hovered = hovered_sig:get()
    local close_hovered = close_hovered_sig:get()
    local is_open = open_sig:get()

    local reveal = ui.spring("hati_err_reveal", if is_open then 1 else 0, ENTRY_SPRING, 0)
    local alpha = math.clamp(reveal, 0, 1)
    local shift_y = math.round((1 - alpha) * -8)

    if not is_hovered then
        local now = time.now()
        if last_tick_ms ~= nil then
            remaining_ms = math.max(0, remaining_ms - math.min(now - last_tick_ms, 100))
        end
        last_tick_ms = now
        if remaining_ms <= 0 then
            dismiss()
            return nil
        end
        local _ = ui.clock()
    else
        last_tick_ms = nil
    end

    local pct = math.clamp((remaining_ms / DURATION_MS) * 100, 0, 100)

    local body_nodes: { ui.Node } = {}
    for line in string.gmatch(cur_body, "[^\n]+") do
        body_nodes[#body_nodes + 1] = ui.text(line, {
            font_size = 11.5,
            color = "#9aa3b2",
        })
    end

    return ui.box({
        width = "100%",
        height = "100%",
        margin_top = shift_y,
        opacity = alpha,
    }, {
        ui.stack({
            key = "hati_error_card",
            width = 416,
            height = 86,
            radius = 16,
            background = if is_hovered then "#151921" else "#101319",
            border_width = 1,
            border_color = if is_hovered then "#ffffff24" else "#ffffff14",
            clip = true,
            on_hover = function(h: boolean)
                hovered_sig:set(h)
            end,
        }, {
            ui.row({
                width = "100%",
                height = "100%",
                padding_x = 14,
                padding_y = 12,
                align = "center",
                gap = 11,
            }, {
                ui.box({
                    width = 32,
                    height = 32,
                    radius = 16,
                    background = "#f28b821f",
                    border_width = 1.5,
                    border_color = "#f28b82aa",
                    justify = "center",
                    align = "center",
                }, {
                    ui.icon(ICON_ALERT, {
                        size = 16,
                        color = "#f28b82",
                    }),
                }),
                ui.column({
                    flex_grow = 1,
                    gap = 2,
                    clip = true,
                }, {
                    ui.row({
                        width = "100%",
                        justify = "space_between",
                        align = "center",
                    }, {
                        ui.text(cur_title, {
                            font_size = 13,
                            color = "#e8ecf4",
                        }),
                        ui.box({
                            key = "hati_error_close",
                            width = 22,
                            height = 22,
                            radius = 11,
                            justify = "center",
                            align = "center",
                            background = if close_hovered then "#ffffff18" else "#00000000",
                            cursor = "pointer",
                            on_hover = function(h: boolean)
                                close_hovered_sig:set(h)
                            end,
                            on_click = dismiss,
                        }, {
                            ui.icon(ICON_CLOSE, {
                                size = 12,
                                color = if close_hovered then "#e8ecf4" else "#7f8899",
                            }),
                        }),
                    }),
                    ui.column({
                        width = "100%",
                        gap = 1,
                    }, body_nodes),
                }),
            }),
            ui.box({
                position = "absolute",
                left = 0,
                bottom = 0,
                width = string.format("%.2f%%", pct),
                height = 5,
                clip = true,
            }, {
                ui.box({
                    position = "absolute",
                    left = 0,
                    bottom = 0,
                    width = 416,
                    height = 86,
                    radius = 16,
                    border_width = 1.5,
                    border_color = "#f28b82",
                }),
            }),
        }),
    })
end)

win:margin(12, 0, 0, 0)
win:on("key", function(name)
    if name == "Escape" then
        dismiss()
        return true
    end
    return false
end)

__hati_error_banner = {
    win = win,
    title = title_sig,
    body = body_sig,
    reset = function()
        remaining_ms = DURATION_MS
        last_tick_ms = nil
        open_sig:set(true)
    end,
}
"##;

pub fn is_headless_stderr() -> bool {
    !std::io::stderr().is_terminal()
}

pub fn format_error_body(raw: &str) -> String {
    let trimmed = raw.trim();
    let trimmed = trimmed
        .strip_prefix("luau error: runtime error: ")
        .or_else(|| trimmed.strip_prefix("luau error: syntax error: "))
        .or_else(|| trimmed.strip_prefix("luau error: "))
        .unwrap_or(trimmed);

    // Keep the primary error message before the stack traceback.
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
        if ch == '\r' {
            continue;
        }
        if ch.is_control() && ch != '\n' && ch != '\t' {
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

pub fn show_error_banner(rt: &mut Runtime, title: &str, body: &str) -> Result<(), RuntimeError> {
    let globals = rt.lua.globals();
    globals.set("__hati_error_title", title)?;
    globals.set("__hati_error_body", body)?;
    let res = rt.load_and_run_buffer(ERROR_BANNER_LUAU, "=hati-error-banner");
    let _ = globals.set("__hati_error_title", mlua::Value::Nil);
    let _ = globals.set("__hati_error_body", mlua::Value::Nil);
    res.map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_error_body_bounds_lines_chars_and_strips_controls() {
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
