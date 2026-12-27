//! Per-window interaction state, clipped/scrolled hit-testing, focus cycling, and input routing.

use std::collections::HashMap;

use hati_core::{CursorShape, Modifiers, Position};
use hati_gfx::UiAssets;

use crate::layout::{TREE_DEPTH_MAX, resolve_input_text_style};
use crate::node::{EventMask, NodeId, NodeKind, UiNode, UiTree};
use crate::text_input::{TextInputAction, TextInputState};

pub const BTN_LEFT: u32 = 272;
pub const BTN_RIGHT: u32 = 273;
pub const BTN_MIDDLE: u32 = 274;

/// High-level UI event emitted by [`UiWindowState`] for host or script dispatch.
#[derive(Debug, Clone, PartialEq)]
pub enum UiEvent {
    Click {
        node: NodeId,
        callback_id: Option<u32>,
        x: f32,
        y: f32,
    },
    RightClick {
        node: NodeId,
        callback_id: Option<u32>,
        x: f32,
        y: f32,
    },
    MiddleClick {
        node: NodeId,
        callback_id: Option<u32>,
        x: f32,
        y: f32,
    },
    Press {
        node: NodeId,
        callback_id: Option<u32>,
        button: u32,
        x: f32,
        y: f32,
    },
    Release {
        node: NodeId,
        callback_id: Option<u32>,
        button: u32,
        x: f32,
        y: f32,
    },
    Hover {
        node: NodeId,
        callback_id: Option<u32>,
        entered: bool,
    },
    Drag {
        node: NodeId,
        callback_id: Option<u32>,
        x: f32,
        y: f32,
        dx: f32,
        dy: f32,
    },
    Scroll {
        node: NodeId,
        callback_id: Option<u32>,
        dx: f32,
        dy: f32,
    },
    Key {
        node: NodeId,
        callback_id: Option<u32>,
        key: String,
        text: Option<String>,
        modifiers: Modifiers,
    },
    InputChange {
        node: NodeId,
        callback_id: Option<u32>,
        key: String,
        value: String,
    },
    InputSubmit {
        node: NodeId,
        callback_id: Option<u32>,
        key: String,
        value: String,
    },
    InputEscape {
        node: NodeId,
        callback_id: Option<u32>,
        key: String,
    },
    ClipboardCopy {
        text: String,
    },
    ClipboardPasteRequest {
        node: NodeId,
        key: String,
    },
    FocusChange {
        previous: Option<String>,
        current: Option<String>,
    },
}

const SCROLLBAR_INSET: f32 = 4.0;
const SCROLLBAR_MIN_THUMB: f32 = 24.0;
const SCROLLBAR_HIT_WIDTH: f32 = 12.0;

#[derive(Debug, Clone, Copy)]
pub(crate) struct ScrollbarTrack {
    pub origin: f32,
    pub len: f32,
    pub thumb_pos: f32,
    pub thumb_len: f32,
    pub max_scroll: f32,
}

pub(crate) fn scrollbar_track(
    origin: f32,
    viewport_len: f32,
    content_len: f32,
    offset: f32,
) -> Option<ScrollbarTrack> {
    if content_len <= viewport_len + 1.0 || viewport_len <= 16.0 {
        return None;
    }
    let max_scroll = (content_len - viewport_len).max(1.0);
    let track_origin = origin + SCROLLBAR_INSET;
    let track_len = (viewport_len - SCROLLBAR_INSET * 2.0).max(1.0);
    let thumb_len = (viewport_len / content_len * track_len)
        .clamp(SCROLLBAR_MIN_THUMB.min(track_len), track_len);
    let progress = (offset / max_scroll).clamp(0.0, 1.0);
    let thumb_pos = track_origin + progress * (track_len - thumb_len);
    Some(ScrollbarTrack {
        origin: track_origin,
        len: track_len,
        thumb_pos,
        thumb_len,
        max_scroll,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ScrollbarAxis {
    Vertical,
    Horizontal,
}

#[derive(Debug, Clone)]
struct ScrollbarDrag {
    key: String,
    axis: ScrollbarAxis,
    track_origin: f32,
    track_len: f32,
    thumb_len: f32,
    max_scroll: f32,
    grab_offset: f32,
}

/// Retained per-window pointer, focus, scroll, and text input state.
#[derive(Debug)]
pub struct UiWindowState {
    pub hovered: Option<NodeId>,
    hovered_chain: Vec<NodeId>,
    pub pressed: Option<(NodeId, u32)>,
    pub dragging: Option<NodeId>,
    pub focused_key: Option<String>,
    pub caret_visible: bool,
    pub scroll_offsets: HashMap<String, (f32, f32)>,
    pub inputs: HashMap<String, TextInputState>,
    pub cursor: CursorShape,
    last_pointer: Option<(f32, f32)>,
    active_input_drag: Option<(NodeId, String, f32)>,
    active_scrollbar_drag: Option<ScrollbarDrag>,
    hovered_scrollbar: Option<(String, ScrollbarAxis)>,
    internal_dirty: bool,
}

impl Default for UiWindowState {
    fn default() -> Self {
        Self {
            hovered: None,
            hovered_chain: Vec::new(),
            pressed: None,
            dragging: None,
            focused_key: None,
            caret_visible: true,
            scroll_offsets: HashMap::new(),
            inputs: HashMap::new(),
            cursor: CursorShape::Default,
            last_pointer: None,
            active_input_drag: None,
            active_scrollbar_drag: None,
            hovered_scrollbar: None,
            internal_dirty: false,
        }
    }
}

impl UiWindowState {
    pub fn last_pointer(&self) -> Option<(f32, f32)> {
        self.last_pointer
    }

    /// Returns true if internal interaction state (such as scrollbar hover/drag) changed.
    pub fn take_dirty(&mut self) -> bool {
        std::mem::take(&mut self.internal_dirty)
    }

    pub(crate) fn is_scrollbar_active(&self, key: &str, axis: ScrollbarAxis) -> bool {
        self.active_scrollbar_drag
            .as_ref()
            .is_some_and(|d| d.key == key && d.axis == axis)
    }

    pub(crate) fn is_scrollbar_hovered(&self, key: &str, axis: ScrollbarAxis) -> bool {
        self.hovered_scrollbar
            .as_ref()
            .is_some_and(|(k, a)| k == key && *a == axis)
    }
}

#[derive(Debug, Clone, Copy)]
struct ClipBounds {
    min_x: f32,
    min_y: f32,
    max_x: f32,
    max_y: f32,
}

impl ClipBounds {
    const UNBOUNDED: Self = Self {
        min_x: f32::NEG_INFINITY,
        min_y: f32::NEG_INFINITY,
        max_x: f32::INFINITY,
        max_y: f32::INFINITY,
    };

    fn contains(self, x: f32, y: f32) -> bool {
        x >= self.min_x && x < self.max_x && y >= self.min_y && y < self.max_y
    }

    fn intersect_rect(self, x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            min_x: self.min_x.max(x),
            min_y: self.min_y.max(y),
            max_x: self.max_x.min(x + width.max(0.0)),
            max_y: self.max_y.min(y + height.max(0.0)),
        }
    }
}

/// Returns the topmost node at `pos`, respecting clip rects, scroll offsets, and paint order.
pub fn hit_test(tree: &UiTree, state: &UiWindowState, pos: Position) -> Option<NodeId> {
    let root = tree.root?;
    let px = pos.x as f32;
    let py = pos.y as f32;
    hit_test_node(
        tree,
        state,
        root,
        px,
        py,
        0.0,
        0.0,
        ClipBounds::UNBOUNDED,
        0,
    )
}

#[allow(clippy::too_many_arguments)]
fn hit_test_node(
    tree: &UiTree,
    state: &UiWindowState,
    node_id: NodeId,
    px: f32,
    py: f32,
    scroll_x: f32,
    scroll_y: f32,
    clip: ClipBounds,
    depth: usize,
) -> Option<NodeId> {
    if depth >= TREE_DEPTH_MAX {
        return None;
    }
    let node = tree.node(node_id)?;
    if node.style.opacity <= 0.0 || !clip.contains(px, py) {
        return None;
    }
    let layout = tree.layout(node_id)?;
    let screen_x = layout.x - scroll_x;
    let screen_y = layout.y - scroll_y;

    let child_clip = if node.style.clip || node.style.scroll_x || node.style.scroll_y {
        clip.intersect_rect(screen_x, screen_y, layout.width, layout.height)
    } else {
        clip
    };

    let (next_sx, next_sy) = child_scroll_offset(node, state, scroll_x, scroll_y);
    for &child_id in node.children.iter().rev() {
        if let Some(hit) = hit_test_node(
            tree,
            state,
            child_id,
            px,
            py,
            next_sx,
            next_sy,
            child_clip,
            depth.saturating_add(1),
        ) {
            return Some(hit);
        }
    }

    let in_self = px >= screen_x
        && px < screen_x + layout.width
        && py >= screen_y
        && py < screen_y + layout.height;
    if in_self && (depth == 0 || is_hit_target(node)) {
        Some(node_id)
    } else {
        None
    }
}

fn is_hit_target(node: &UiNode) -> bool {
    !node.events.is_empty()
        || node.style.focusable
        || node.style.cursor.is_some()
        || node.style.scroll_x
        || node.style.scroll_y
        || node.style.background.is_some()
        || node.style.gradient.is_some()
        || !matches!(node.kind, NodeKind::Box)
}

impl UiWindowState {
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns true if the currently focused node is an enabled `NodeKind::Input`.
    pub fn has_focused_input(&self, tree: &UiTree) -> bool {
        let Some(key) = self.focused_key.as_deref() else {
            return false;
        };
        let Some(node_id) = find_node_by_focus_key(tree, key) else {
            return false;
        };
        matches!(
            tree.node(node_id).map(|n| &n.kind),
            Some(NodeKind::Input(p)) if !p.disabled
        )
    }

    /// Resets the caret to visible (called on focus, click, or key input).
    pub fn reset_caret_blink(&mut self) {
        self.caret_visible = true;
    }

    /// Toggles caret visibility for the blink timer.
    pub fn toggle_caret_blink(&mut self) {
        self.caret_visible = !self.caret_visible;
    }

    /// Returns the topmost node under `pos` using this window's scroll offsets.
    pub fn hit_test(&self, tree: &UiTree, pos: Position) -> Option<NodeId> {
        hit_test(tree, self, pos)
    }

    /// Focuses the first enabled `Input` with `auto_focus = true` if nothing is focused.
    pub fn sync_auto_focus(&mut self, tree: &UiTree) -> Option<UiEvent> {
        if self.focused_key.is_some() {
            return None;
        }
        let root = tree.root?;
        let mut found = None;
        find_auto_focus(tree, root, 0, &mut found);
        let key = found?;
        self.set_focus(Some(key))
    }

    /// Processes pointer motion, updating hover, cursor shape, and active drag state.
    pub fn handle_motion(
        &mut self,
        tree: &UiTree,
        pos: Position,
        assets: Option<&mut UiAssets>,
    ) -> Vec<UiEvent> {
        let mut events = Vec::new();
        let x = pos.x as f32;
        let y = pos.y as f32;
        let (dx, dy) = match self.last_pointer {
            Some((prev_x, prev_y)) => (x - prev_x, y - prev_y),
            None => (0.0, 0.0),
        };
        self.last_pointer = Some((x, y));

        if let Some(drag) = self.active_scrollbar_drag.clone() {
            let coord = match drag.axis {
                ScrollbarAxis::Vertical => y,
                ScrollbarAxis::Horizontal => x,
            };
            let max_travel = (drag.track_len - drag.thumb_len).max(1.0);
            let next_thumb = (coord - drag.grab_offset - drag.track_origin).clamp(0.0, max_travel);
            let next_offset = (next_thumb / max_travel) * drag.max_scroll;
            let entry = self.scroll_offsets.entry(drag.key).or_insert((0.0, 0.0));
            match drag.axis {
                ScrollbarAxis::Vertical => entry.1 = next_offset,
                ScrollbarAxis::Horizontal => entry.0 = next_offset,
            }
            self.cursor = CursorShape::Grabbing;
            self.internal_dirty = true;
            return events;
        }

        if let Some(drag_node) = self.dragging
            && let Some(node) = tree.node(drag_node)
            && node.events.contains(EventMask::DRAG)
        {
            events.push(UiEvent::Drag {
                node: drag_node,
                callback_id: node.callback_id,
                x,
                y,
                dx,
                dy,
            });
        }

        if let Some((input_node, ref input_key, origin_x)) = self.active_input_drag.clone()
            && let Some(node) = tree.node(input_node)
            && let NodeKind::Input(props) = &node.kind
        {
            let input_state = self.inputs.entry(input_key.clone()).or_default();
            let local_x = x - origin_x;
            if let Some(assets_ref) = assets {
                let style = resolve_input_text_style(assets_ref, props);
                let mut measure =
                    |s: &str| assets_ref.measure_text(s, &style).map_or(0.0, |m| m.width);
                input_state.handle_pointer_drag(&props.value, local_x, &mut measure);
            } else {
                let mut measure = |s: &str| fallback_text_width(s, props.font_size);
                input_state.handle_pointer_drag(&props.value, local_x, &mut measure);
            }
        }

        let next_hovered = hit_test(tree, self, pos);
        let next_chain: Vec<NodeId> = match next_hovered {
            Some(hit_id) => ancestor_chain(tree, hit_id)
                .into_iter()
                .filter(|&id| {
                    tree.node(id)
                        .is_some_and(|n| n.events.contains(EventMask::HOVER))
                })
                .collect(),
            None => Vec::new(),
        };

        if next_chain != self.hovered_chain {
            for &prev_id in &self.hovered_chain {
                if !next_chain.contains(&prev_id)
                    && let Some(prev_node) = tree.node(prev_id)
                    && prev_node.events.contains(EventMask::HOVER)
                {
                    events.push(UiEvent::Hover {
                        node: prev_id,
                        callback_id: prev_node.callback_id,
                        entered: false,
                    });
                }
            }
            for &next_id in &next_chain {
                if !self.hovered_chain.contains(&next_id)
                    && let Some(next_node) = tree.node(next_id)
                    && next_node.events.contains(EventMask::HOVER)
                {
                    events.push(UiEvent::Hover {
                        node: next_id,
                        callback_id: next_node.callback_id,
                        entered: true,
                    });
                }
            }
            self.hovered_chain = next_chain;
        }
        self.hovered = next_hovered;

        let next_sb_hover = next_hovered
            .and_then(|hit_id| {
                let chain = ancestor_chain(tree, hit_id);
                hit_test_scrollbar(tree, self, &chain, x, y)
            })
            .map(|hit| (hit.key, hit.axis));
        if next_sb_hover != self.hovered_scrollbar {
            self.hovered_scrollbar = next_sb_hover;
            self.internal_dirty = true;
        }

        self.cursor = if self.hovered_scrollbar.is_some() {
            CursorShape::Grab
        } else {
            resolve_cursor(tree, next_hovered)
        };
        events
    }

    /// Clears hover state when the pointer leaves the window surface.
    pub fn handle_pointer_leave(&mut self, tree: &UiTree) -> Vec<UiEvent> {
        let mut events = Vec::new();
        for prev_id in self.hovered_chain.drain(..) {
            if let Some(prev_node) = tree.node(prev_id)
                && prev_node.events.contains(EventMask::HOVER)
            {
                events.push(UiEvent::Hover {
                    node: prev_id,
                    callback_id: prev_node.callback_id,
                    entered: false,
                });
            }
        }
        if self.hovered_scrollbar.take().is_some() {
            self.internal_dirty = true;
        }
        self.hovered = None;
        self.last_pointer = None;
        self.cursor = CursorShape::Default;
        events
    }

    /// Processes a pointer button press or release at `pos`.
    #[allow(clippy::too_many_arguments)]
    pub fn handle_button(
        &mut self,
        tree: &UiTree,
        button: u32,
        pressed: bool,
        pos: Position,
        time_ms: u64,
        mods: Modifiers,
        assets: Option<&mut UiAssets>,
    ) -> Vec<UiEvent> {
        let x = pos.x as f32;
        let y = pos.y as f32;
        self.last_pointer = Some((x, y));

        if pressed {
            self.handle_button_press(tree, button, pos, x, y, time_ms, mods, assets)
        } else {
            self.handle_button_release(tree, button, pos, x, y)
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_button_press(
        &mut self,
        tree: &UiTree,
        button: u32,
        pos: Position,
        x: f32,
        y: f32,
        time_ms: u64,
        mods: Modifiers,
        assets: Option<&mut UiAssets>,
    ) -> Vec<UiEvent> {
        let mut events = Vec::new();
        let Some(hit_id) = hit_test(tree, self, pos) else {
            if let Some(ev) = self.set_focus(None) {
                events.push(ev);
            }
            return events;
        };

        let chain = ancestor_chain(tree, hit_id);
        if button == BTN_LEFT
            && let Some(hit) = hit_test_scrollbar(tree, self, &chain, x, y)
        {
            let coord = match hit.axis {
                ScrollbarAxis::Vertical => y,
                ScrollbarAxis::Horizontal => x,
            };
            let on_thumb = coord >= hit.thumb_pos && coord <= hit.thumb_pos + hit.thumb_len;
            let grab_offset = if on_thumb {
                coord - hit.thumb_pos
            } else {
                let half = hit.thumb_len * 0.5;
                let max_travel = (hit.track_len - hit.thumb_len).max(1.0);
                let next_thumb = (coord - half - hit.track_origin).clamp(0.0, max_travel);
                let next_offset = (next_thumb / max_travel) * hit.max_scroll;
                let entry = self
                    .scroll_offsets
                    .entry(hit.key.clone())
                    .or_insert((0.0, 0.0));
                match hit.axis {
                    ScrollbarAxis::Vertical => entry.1 = next_offset,
                    ScrollbarAxis::Horizontal => entry.0 = next_offset,
                }
                half
            };
            self.active_scrollbar_drag = Some(ScrollbarDrag {
                key: hit.key,
                axis: hit.axis,
                track_origin: hit.track_origin,
                track_len: hit.track_len,
                thumb_len: hit.thumb_len,
                max_scroll: hit.max_scroll,
                grab_offset,
            });
            self.cursor = CursorShape::Grabbing;
            self.internal_dirty = true;
            return events;
        }

        let focus_key = chain.iter().rev().find_map(|&id| {
            let node = tree.node(id)?;
            focusable_key(node)
        });
        if let Some(ev) = self.set_focus(focus_key) {
            events.push(ev);
        }

        if button == BTN_LEFT
            && let Some(&input_id) = chain.iter().rev().find(|&&id| {
                matches!(
                    tree.node(id).map(|n| &n.kind),
                    Some(NodeKind::Input(p)) if !p.disabled
                )
            })
            && let Some(node) = tree.node(input_id)
            && let NodeKind::Input(props) = &node.kind
        {
            let origin_x = screen_origin_for_node(tree, self, &chain, input_id).0;
            let local_x = x - origin_x;
            let input_state = self.inputs.entry(props.key.clone()).or_default();
            if let Some(assets_ref) = assets {
                let style = resolve_input_text_style(assets_ref, props);
                let mut measure =
                    |s: &str| assets_ref.measure_text(s, &style).map_or(0.0, |m| m.width);
                input_state.handle_pointer_down(
                    &props.value,
                    local_x,
                    time_ms,
                    mods.shift,
                    &mut measure,
                );
            } else {
                let mut measure = |s: &str| fallback_text_width(s, props.font_size);
                input_state.handle_pointer_down(
                    &props.value,
                    local_x,
                    time_ms,
                    mods.shift,
                    &mut measure,
                );
            }
            self.active_input_drag = Some((input_id, props.key.clone(), origin_x));
        }

        let target_mask = button_target_mask(button);
        let target_id = chain
            .iter()
            .rev()
            .copied()
            .find(|&id| {
                tree.node(id)
                    .is_some_and(|n| n.events.intersects(target_mask))
            })
            .unwrap_or(hit_id);

        self.pressed = Some((target_id, button));
        if let Some(node) = tree.node(target_id) {
            if node.events.contains(EventMask::PRESS) {
                events.push(UiEvent::Press {
                    node: target_id,
                    callback_id: node.callback_id,
                    button,
                    x,
                    y,
                });
            }
            if button == BTN_LEFT && node.events.contains(EventMask::DRAG) {
                self.dragging = Some(target_id);
            }
        }
        events
    }

    fn handle_button_release(
        &mut self,
        tree: &UiTree,
        button: u32,
        pos: Position,
        x: f32,
        y: f32,
    ) -> Vec<UiEvent> {
        let mut events = Vec::new();
        self.active_input_drag = None;
        if button == BTN_LEFT {
            if self.active_scrollbar_drag.take().is_some() {
                self.cursor = if self.hovered_scrollbar.is_some() {
                    CursorShape::Grab
                } else {
                    CursorShape::Default
                };
                self.internal_dirty = true;
                return events;
            }
            self.dragging = None;
        }
        let Some((press_node, press_btn)) = self.pressed else {
            return events;
        };
        if press_btn != button {
            return events;
        }
        self.pressed = None;

        let Some(node) = tree.node(press_node) else {
            return events;
        };
        if node.events.contains(EventMask::RELEASE) {
            events.push(UiEvent::Release {
                node: press_node,
                callback_id: node.callback_id,
                button,
                x,
                y,
            });
        }

        let is_inside = hit_test(tree, self, pos)
            .is_some_and(|hit_id| ancestor_chain(tree, hit_id).contains(&press_node));
        if !is_inside {
            return events;
        }

        match button {
            BTN_LEFT if node.events.contains(EventMask::CLICK) => {
                events.push(UiEvent::Click {
                    node: press_node,
                    callback_id: node.callback_id,
                    x,
                    y,
                });
            }
            BTN_RIGHT if node.events.contains(EventMask::RIGHT_CLICK) => {
                events.push(UiEvent::RightClick {
                    node: press_node,
                    callback_id: node.callback_id,
                    x,
                    y,
                });
            }
            BTN_MIDDLE if node.events.contains(EventMask::MIDDLE_CLICK) => {
                events.push(UiEvent::MiddleClick {
                    node: press_node,
                    callback_id: node.callback_id,
                    x,
                    y,
                });
            }
            _ => {}
        }
        events
    }

    /// Processes wheel or touchpad scroll deltas at `pos`, updating scrollable containers.
    pub fn handle_scroll(
        &mut self,
        tree: &UiTree,
        pos: Position,
        dx: f32,
        dy: f32,
    ) -> Vec<UiEvent> {
        let mut events = Vec::new();
        let Some(hit_id) = hit_test(tree, self, pos) else {
            return events;
        };
        let chain = ancestor_chain(tree, hit_id);

        if let Some(&scroll_cb_id) = chain.iter().rev().find(|&&id| {
            tree.node(id)
                .is_some_and(|n| n.events.contains(EventMask::SCROLL))
        }) && let Some(node) = tree.node(scroll_cb_id)
        {
            events.push(UiEvent::Scroll {
                node: scroll_cb_id,
                callback_id: node.callback_id,
                dx,
                dy,
            });
        }

        for &id in chain.iter().rev() {
            let Some(node) = tree.node(id) else {
                continue;
            };
            if !node.style.scroll_x && !node.style.scroll_y {
                continue;
            }
            let Some(key) = node.key.as_ref() else {
                continue;
            };
            let Some(layout) = tree.layout(id) else {
                continue;
            };
            const SCROLL_STEP_PX: f32 = 48.0;
            let max_x = (layout.content_width - layout.width).max(0.0);
            let max_y = (layout.content_height - layout.height).max(0.0);
            let entry = self.scroll_offsets.entry(key.clone()).or_insert((0.0, 0.0));
            let prev = *entry;
            if node.style.scroll_x {
                entry.0 = (entry.0 - dx * SCROLL_STEP_PX).clamp(0.0, max_x);
            }
            if node.style.scroll_y {
                entry.1 = (entry.1 - dy * SCROLL_STEP_PX).clamp(0.0, max_y);
            }
            if *entry != prev {
                break;
            }
        }

        events
    }

    /// Processes a keyboard event, handling `Tab`/`Shift+Tab` focus cycling and focused inputs.
    pub fn handle_key(
        &mut self,
        tree: &UiTree,
        key: &str,
        text: Option<&str>,
        mods: Modifiers,
    ) -> Vec<UiEvent> {
        let mut events = Vec::new();
        if !mods.ctrl && !mods.alt && !mods.super_key && matches!(key, "Tab" | "ISO_Left_Tab") {
            let reverse = mods.shift || key == "ISO_Left_Tab";
            if let Some(ev) = self.cycle_focus(tree, reverse) {
                events.push(ev);
            }
            return events;
        }

        let focused_node = self
            .focused_key
            .as_deref()
            .and_then(|k| find_node_by_focus_key(tree, k));

        let mut input_handled = false;
        if let Some(node_id) = focused_node
            && let Some(node) = tree.node(node_id)
            && let NodeKind::Input(props) = &node.kind
            && !props.disabled
        {
            let input_state = self.inputs.entry(props.key.clone()).or_default();
            match input_state.handle_key(&props.value, key, text, mods) {
                TextInputAction::None => {}
                TextInputAction::Changed(value) => {
                    input_handled = true;
                    events.push(UiEvent::InputChange {
                        node: node_id,
                        callback_id: node.callback_id,
                        key: props.key.clone(),
                        value,
                    });
                }
                TextInputAction::Submit(value) => {
                    input_handled = true;
                    events.push(UiEvent::InputSubmit {
                        node: node_id,
                        callback_id: node.callback_id,
                        key: props.key.clone(),
                        value,
                    });
                }
                TextInputAction::Escape => {
                    input_handled = true;
                    events.push(UiEvent::InputEscape {
                        node: node_id,
                        callback_id: node.callback_id,
                        key: props.key.clone(),
                    });
                }
                TextInputAction::Copy(copied) => {
                    input_handled = true;
                    events.push(UiEvent::ClipboardCopy { text: copied });
                }
                TextInputAction::Cut { next, copied } => {
                    input_handled = true;
                    events.push(UiEvent::ClipboardCopy { text: copied });
                    events.push(UiEvent::InputChange {
                        node: node_id,
                        callback_id: node.callback_id,
                        key: props.key.clone(),
                        value: next,
                    });
                }
                TextInputAction::RequestPaste => {
                    input_handled = true;
                    events.push(UiEvent::ClipboardPasteRequest {
                        node: node_id,
                        key: props.key.clone(),
                    });
                }
            }
        }

        if let Some(node_id) = focused_node {
            // Bubble key events from the focused node up to the nearest key handler.
            let chain = ancestor_chain(tree, node_id);
            for &anc_id in chain.iter().rev() {
                if input_handled && anc_id != node_id {
                    break;
                }
                if let Some(anc) = tree.node(anc_id)
                    && anc.events.contains(EventMask::KEY)
                {
                    events.push(UiEvent::Key {
                        node: anc_id,
                        callback_id: anc.callback_id,
                        key: key.to_string(),
                        text: text.map(str::to_owned),
                        modifiers: mods,
                    });
                    break;
                }
            }
        } else if let Some(root) = tree.root
            && let Some(key_node_id) = find_first_key_handler(tree, root, 0)
            && let Some(key_node) = tree.node(key_node_id)
        {
            // No input is focused (e.g. fullscreen overlay): deliver to the window's key handler.
            events.push(UiEvent::Key {
                node: key_node_id,
                callback_id: key_node.callback_id,
                key: key.to_string(),
                text: text.map(str::to_owned),
                modifiers: mods,
            });
        }
        events
    }

    /// Inserts pasted clipboard text into the `Input` identified by `input_key`.
    pub fn apply_paste(&mut self, tree: &UiTree, input_key: &str, pasted: &str) -> Option<UiEvent> {
        let node_id = find_node_by_focus_key(tree, input_key)?;
        let node = tree.node(node_id)?;
        let NodeKind::Input(props) = &node.kind else {
            return None;
        };
        if props.disabled {
            return None;
        }
        let input_state = self.inputs.entry(props.key.clone()).or_default();
        let next = input_state.insert_text(&props.value, pasted);
        Some(UiEvent::InputChange {
            node: node_id,
            callback_id: node.callback_id,
            key: props.key.clone(),
            value: next,
        })
    }

    fn set_focus(&mut self, next: Option<String>) -> Option<UiEvent> {
        if self.focused_key == next {
            return None;
        }
        let previous = std::mem::replace(&mut self.focused_key, next.clone());
        Some(UiEvent::FocusChange {
            previous,
            current: next,
        })
    }

    fn cycle_focus(&mut self, tree: &UiTree, reverse: bool) -> Option<UiEvent> {
        let root = tree.root?;
        let mut focusables = Vec::new();
        collect_focusable_keys(tree, root, 0, &mut focusables);
        if focusables.is_empty() {
            return None;
        }
        let next_key = match self
            .focused_key
            .as_deref()
            .and_then(|cur| focusables.iter().position(|k| k == cur))
        {
            Some(idx) if reverse => {
                if idx == 0 {
                    focusables[focusables.len() - 1].clone()
                } else {
                    focusables[idx - 1].clone()
                }
            }
            Some(idx) => focusables[(idx + 1) % focusables.len()].clone(),
            None if reverse => focusables[focusables.len() - 1].clone(),
            None => focusables[0].clone(),
        };
        self.set_focus(Some(next_key))
    }
}

struct ScrollbarHit {
    key: String,
    axis: ScrollbarAxis,
    track_origin: f32,
    track_len: f32,
    thumb_pos: f32,
    thumb_len: f32,
    max_scroll: f32,
}

fn hit_test_scrollbar(
    tree: &UiTree,
    state: &UiWindowState,
    chain: &[NodeId],
    x: f32,
    y: f32,
) -> Option<ScrollbarHit> {
    for &id in chain.iter().rev() {
        let Some(node) = tree.node(id) else {
            continue;
        };
        if !node.style.scroll_x && !node.style.scroll_y {
            continue;
        }
        let Some(key) = node.key.as_deref() else {
            continue;
        };
        let Some(layout) = tree.layout(id) else {
            continue;
        };
        let (ox_screen, oy_screen) = screen_origin_for_node(tree, state, chain, id);
        let (scroll_x, scroll_y) = state.scroll_offsets.get(key).copied().unwrap_or((0.0, 0.0));

        if node.style.scroll_y
            && let Some(track) =
                scrollbar_track(oy_screen, layout.height, layout.content_height, scroll_y)
        {
            let hit_left = ox_screen + layout.width - SCROLLBAR_HIT_WIDTH;
            let hit_right = ox_screen + layout.width;
            if x >= hit_left && x <= hit_right && y >= oy_screen && y <= oy_screen + layout.height {
                return Some(ScrollbarHit {
                    key: key.to_string(),
                    axis: ScrollbarAxis::Vertical,
                    track_origin: track.origin,
                    track_len: track.len,
                    thumb_pos: track.thumb_pos,
                    thumb_len: track.thumb_len,
                    max_scroll: track.max_scroll,
                });
            }
        }

        if node.style.scroll_x
            && let Some(track) =
                scrollbar_track(ox_screen, layout.width, layout.content_width, scroll_x)
        {
            let hit_top = oy_screen + layout.height - SCROLLBAR_HIT_WIDTH;
            let hit_bottom = oy_screen + layout.height;
            if y >= hit_top && y <= hit_bottom && x >= ox_screen && x <= ox_screen + layout.width {
                return Some(ScrollbarHit {
                    key: key.to_string(),
                    axis: ScrollbarAxis::Horizontal,
                    track_origin: track.origin,
                    track_len: track.len,
                    thumb_pos: track.thumb_pos,
                    thumb_len: track.thumb_len,
                    max_scroll: track.max_scroll,
                });
            }
        }
    }
    None
}

fn button_target_mask(button: u32) -> EventMask {
    match button {
        BTN_LEFT => EventMask::CLICK | EventMask::PRESS | EventMask::RELEASE | EventMask::DRAG,
        BTN_RIGHT => EventMask::RIGHT_CLICK | EventMask::PRESS | EventMask::RELEASE,
        BTN_MIDDLE => EventMask::MIDDLE_CLICK | EventMask::PRESS | EventMask::RELEASE,
        _ => EventMask::PRESS | EventMask::RELEASE,
    }
}

fn child_scroll_offset(
    node: &UiNode,
    state: &UiWindowState,
    scroll_x: f32,
    scroll_y: f32,
) -> (f32, f32) {
    if !node.style.scroll_x && !node.style.scroll_y {
        return (scroll_x, scroll_y);
    }
    let Some(key) = node.key.as_deref() else {
        return (scroll_x, scroll_y);
    };
    let (ox, oy) = state.scroll_offsets.get(key).copied().unwrap_or((0.0, 0.0));
    (
        scroll_x + if node.style.scroll_x { ox } else { 0.0 },
        scroll_y + if node.style.scroll_y { oy } else { 0.0 },
    )
}

fn focusable_key(node: &UiNode) -> Option<String> {
    match &node.kind {
        NodeKind::Input(props) if !props.disabled && !props.key.is_empty() => {
            Some(props.key.clone())
        }
        _ if node.style.focusable => node.key.clone(),
        _ => None,
    }
}

fn collect_focusable_keys(tree: &UiTree, node_id: NodeId, depth: usize, out: &mut Vec<String>) {
    if depth >= TREE_DEPTH_MAX {
        return;
    }
    let Some(node) = tree.node(node_id) else {
        return;
    };
    if node.style.opacity <= 0.0 {
        return;
    }
    if let Some(key) = focusable_key(node) {
        out.push(key);
    }
    for &child in &node.children {
        collect_focusable_keys(tree, child, depth.saturating_add(1), out);
    }
}

fn find_first_key_handler(tree: &UiTree, node_id: NodeId, depth: usize) -> Option<NodeId> {
    if depth >= TREE_DEPTH_MAX {
        return None;
    }
    let node = tree.node(node_id)?;
    if node.events.contains(EventMask::KEY) {
        return Some(node_id);
    }
    for &child in &node.children {
        if let Some(found) = find_first_key_handler(tree, child, depth.saturating_add(1)) {
            return Some(found);
        }
    }
    None
}

fn find_auto_focus(tree: &UiTree, node_id: NodeId, depth: usize, out: &mut Option<String>) {
    if depth >= TREE_DEPTH_MAX || out.is_some() {
        return;
    }
    let Some(node) = tree.node(node_id) else {
        return;
    };
    if let NodeKind::Input(props) = &node.kind
        && props.auto_focus
        && !props.disabled
        && !props.key.is_empty()
    {
        *out = Some(props.key.clone());
        return;
    }
    for &child in &node.children {
        find_auto_focus(tree, child, depth.saturating_add(1), out);
    }
}

fn find_node_by_focus_key(tree: &UiTree, target_key: &str) -> Option<NodeId> {
    let root = tree.root?;
    find_node_by_focus_key_rec(tree, root, target_key, 0)
}

fn find_node_by_focus_key_rec(
    tree: &UiTree,
    node_id: NodeId,
    target_key: &str,
    depth: usize,
) -> Option<NodeId> {
    if depth >= TREE_DEPTH_MAX {
        return None;
    }
    let node = tree.node(node_id)?;
    if focusable_key(node).as_deref() == Some(target_key) {
        return Some(node_id);
    }
    for &child in &node.children {
        if let Some(found) =
            find_node_by_focus_key_rec(tree, child, target_key, depth.saturating_add(1))
        {
            return Some(found);
        }
    }
    None
}

fn ancestor_chain(tree: &UiTree, target: NodeId) -> Vec<NodeId> {
    let Some(root) = tree.root else {
        return Vec::new();
    };
    let mut path = Vec::new();
    if build_ancestor_chain(tree, root, target, 0, &mut path) {
        path
    } else {
        vec![target]
    }
}

fn build_ancestor_chain(
    tree: &UiTree,
    current: NodeId,
    target: NodeId,
    depth: usize,
    path: &mut Vec<NodeId>,
) -> bool {
    if depth >= TREE_DEPTH_MAX {
        return false;
    }
    path.push(current);
    if current == target {
        return true;
    }
    if let Some(node) = tree.node(current) {
        for &child in &node.children {
            if build_ancestor_chain(tree, child, target, depth.saturating_add(1), path) {
                return true;
            }
        }
    }
    path.pop();
    false
}

fn screen_origin_for_node(
    tree: &UiTree,
    state: &UiWindowState,
    chain: &[NodeId],
    target: NodeId,
) -> (f32, f32) {
    let mut sx = 0.0;
    let mut sy = 0.0;
    for &id in chain {
        if id == target {
            break;
        }
        if let Some(node) = tree.node(id) {
            (sx, sy) = child_scroll_offset(node, state, sx, sy);
        }
    }
    let layout = tree.layout(target).unwrap_or_default();
    (layout.x - sx, layout.y - sy)
}

fn resolve_cursor(tree: &UiTree, hovered: Option<NodeId>) -> CursorShape {
    let Some(hit_id) = hovered else {
        return CursorShape::Default;
    };
    let chain = ancestor_chain(tree, hit_id);
    for &id in chain.iter().rev() {
        let Some(node) = tree.node(id) else {
            continue;
        };
        if let Some(cursor) = node.style.cursor {
            return cursor;
        }
        match &node.kind {
            NodeKind::Input(p) if !p.disabled => return CursorShape::Text,
            _ if node.events.contains(EventMask::CLICK) => return CursorShape::Pointer,
            _ => {}
        }
    }
    CursorShape::Default
}

fn fallback_text_width(text: &str, font_size: f32) -> f32 {
    text.chars().count() as f32 * font_size.max(1.0) * 0.6
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::node::{InputProps, LayoutBox};

    fn set_box(tree: &mut UiTree, id: NodeId, x: f32, y: f32, w: f32, h: f32) {
        tree.layout_boxes[id.0] = LayoutBox {
            x,
            y,
            width: w,
            height: h,
            content_width: w,
            content_height: h,
        };
    }

    #[test]
    fn hit_test_respects_clip_scroll_and_reverse_paint_order() {
        let mut tree = UiTree::new();
        let mut root_node = UiNode::container();
        root_node.key = Some("scroll".to_string());
        root_node.style.clip = true;
        root_node.style.scroll_y = true;
        let root = tree.add_node(root_node).expect("root");
        tree.set_root(root).expect("set root");

        let mut back_node = UiNode::container();
        back_node.events = EventMask::CLICK;
        let back = tree.add_node(back_node).expect("back");
        let mut front_node = UiNode::container();
        front_node.events = EventMask::CLICK;
        let front = tree.add_node(front_node).expect("front");
        tree.append_child(root, back).expect("append back");
        tree.append_child(root, front).expect("append front");

        set_box(&mut tree, root, 0.0, 0.0, 100.0, 100.0);
        tree.layout_boxes[root.0].content_height = 250.0;
        set_box(&mut tree, back, 10.0, 120.0, 80.0, 40.0);
        set_box(&mut tree, front, 10.0, 120.0, 80.0, 40.0);

        let mut state = UiWindowState::new();
        // Outside clip rect before scrolling.
        assert_eq!(state.hit_test(&tree, Position { x: 20.0, y: 130.0 }), None);

        // Scroll down by 2 wheel steps (96px) so both overlapping children enter the viewport; topmost wins.
        state.handle_scroll(&tree, Position { x: 50.0, y: 50.0 }, 0.0, -2.0);
        assert_eq!(
            state.hit_test(&tree, Position { x: 20.0, y: 30.0 }),
            Some(front)
        );
    }

    #[test]
    fn tab_and_shift_tab_cycle_focus_across_focusable_nodes() {
        let mut tree = UiTree::new();
        let root = tree.add_node(UiNode::container()).expect("root");
        tree.set_root(root).expect("set root");

        let mut btn = UiNode::container();
        btn.key = Some("btn".to_string());
        btn.style.focusable = true;
        let btn_id = tree.add_node(btn).expect("btn");

        let input = UiNode::new(NodeKind::Input(InputProps {
            key: "search".to_string(),
            ..InputProps::default()
        }));
        let input_id = tree.add_node(input).expect("input");

        tree.append_child(root, btn_id).expect("append btn");
        tree.append_child(root, input_id).expect("append input");

        let mut state = UiWindowState::new();
        let ev1 = state.handle_key(&tree, "Tab", None, Modifiers::default());
        assert_eq!(
            ev1,
            vec![UiEvent::FocusChange {
                previous: None,
                current: Some("btn".to_string()),
            }]
        );

        let ev2 = state.handle_key(&tree, "Tab", None, Modifiers::default());
        assert_eq!(
            ev2,
            vec![UiEvent::FocusChange {
                previous: Some("btn".to_string()),
                current: Some("search".to_string()),
            }]
        );

        let shift = Modifiers {
            shift: true,
            ..Modifiers::default()
        };
        let ev3 = state.handle_key(&tree, "Tab", None, shift);
        assert_eq!(
            ev3,
            vec![UiEvent::FocusChange {
                previous: Some("search".to_string()),
                current: Some("btn".to_string()),
            }]
        );
    }

    #[test]
    fn click_and_hover_emit_expected_events() {
        let mut tree = UiTree::new();
        let mut root_node = UiNode::container();
        root_node.events = EventMask::CLICK | EventMask::HOVER;
        root_node.callback_id = Some(42);
        let root = tree.add_node(root_node).expect("root");
        tree.set_root(root).expect("set root");
        set_box(&mut tree, root, 0.0, 0.0, 100.0, 40.0);

        let mut state = UiWindowState::new();
        let pos = Position { x: 20.0, y: 20.0 };
        let hover = state.handle_motion(&tree, pos, None);
        assert_eq!(
            hover,
            vec![UiEvent::Hover {
                node: root,
                callback_id: Some(42),
                entered: true,
            }]
        );
        assert_eq!(state.cursor, CursorShape::Pointer);

        let press = state.handle_button(&tree, BTN_LEFT, true, pos, 10, Modifiers::default(), None);
        assert!(press.is_empty());

        let release =
            state.handle_button(&tree, BTN_LEFT, false, pos, 20, Modifiers::default(), None);
        assert_eq!(
            release,
            vec![UiEvent::Click {
                node: root,
                callback_id: Some(42),
                x: 20.0,
                y: 20.0,
            }]
        );
    }

    #[test]
    fn scrollbar_drag_updates_offset_without_clicking_items() {
        let mut tree = UiTree::new();
        let mut root_node = UiNode::container();
        root_node.key = Some("list".to_string());
        root_node.style.scroll_y = true;
        let root = tree.add_node(root_node).expect("root");
        tree.set_root(root).expect("set root");
        tree.layout_boxes
            .resize(2, crate::node::LayoutBox::default());
        tree.layout_boxes[root.0] = crate::node::LayoutBox {
            x: 0.0,
            y: 0.0,
            width: 200.0,
            height: 200.0,
            content_width: 200.0,
            content_height: 1000.0,
        };

        let mut item_node = UiNode::container();
        item_node.events = EventMask::CLICK;
        item_node.callback_id = Some(7);
        let item = tree.add_node(item_node).expect("item");
        tree.append_child(root, item).expect("append");
        set_box(&mut tree, item, 0.0, 0.0, 200.0, 200.0);

        let mut state = UiWindowState::new();
        let start = Position { x: 196.0, y: 12.0 };
        let press =
            state.handle_button(&tree, BTN_LEFT, true, start, 10, Modifiers::default(), None);
        assert!(press.is_empty());
        assert!(state.take_dirty());

        let moved = state.handle_motion(&tree, Position { x: 196.0, y: 108.0 }, None);
        assert!(moved.is_empty());
        assert!(state.take_dirty());
        let oy = state.scroll_offsets.get("list").map_or(0.0, |v| v.1);
        assert!(oy > 300.0 && oy < 650.0, "unexpected scroll offset {oy}");

        let release = state.handle_button(
            &tree,
            BTN_LEFT,
            false,
            Position { x: 196.0, y: 108.0 },
            20,
            Modifiers::default(),
            None,
        );
        assert!(release.is_empty());
    }

    #[test]
    fn transparent_overlay_passes_hits_to_sibling_underneath() {
        let mut tree = UiTree::new();
        let root = tree.add_node(UiNode::container()).expect("root");
        tree.set_root(root).expect("set root");
        set_box(&mut tree, root, 0.0, 0.0, 200.0, 200.0);

        let mut cell_node = UiNode::container();
        cell_node.events = EventMask::CLICK;
        cell_node.callback_id = Some(9);
        let cell = tree.add_node(cell_node).expect("cell");
        tree.append_child(root, cell).expect("append cell");
        set_box(&mut tree, cell, 0.0, 0.0, 100.0, 100.0);

        // Transparent layout overlay covering the same area as `cell`, with no events or background.
        let overlay = tree.add_node(UiNode::container()).expect("overlay");
        tree.append_child(root, overlay).expect("append overlay");
        set_box(&mut tree, overlay, 0.0, 0.0, 200.0, 200.0);

        let state = UiWindowState::new();
        assert_eq!(
            state.hit_test(&tree, Position { x: 50.0, y: 50.0 }),
            Some(cell)
        );
    }
}
