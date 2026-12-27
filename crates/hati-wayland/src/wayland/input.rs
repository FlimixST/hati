//! Wayland seat, pointer, cursor shape, and XKB keyboard dispatch.

use hati_core::{CursorShape, Position};
use wayland_client::protocol::wl_keyboard::{self, WlKeyboard};
use wayland_client::protocol::wl_pointer::{self, WlPointer};
use wayland_client::protocol::wl_seat::{self, WlSeat};
use wayland_client::{Connection, Dispatch, QueueHandle, WEnum};
use wayland_protocols::wp::cursor_shape::v1::client::wp_cursor_shape_device_v1;
use xkbcommon::xkb;

use crate::types::WindowEvent;
use crate::wayland::WaylandState;

pub(crate) struct RepeatInfo {
    pub code: u32,
    pub name: String,
    pub text: String,
}

pub(crate) fn to_protocol_cursor(shape: CursorShape) -> wp_cursor_shape_device_v1::Shape {
    match shape {
        CursorShape::Default => wp_cursor_shape_device_v1::Shape::Default,
        CursorShape::Pointer => wp_cursor_shape_device_v1::Shape::Pointer,
        CursorShape::Text => wp_cursor_shape_device_v1::Shape::Text,
        CursorShape::Move => wp_cursor_shape_device_v1::Shape::Move,
        CursorShape::Grab => wp_cursor_shape_device_v1::Shape::Grab,
        CursorShape::Grabbing => wp_cursor_shape_device_v1::Shape::Grabbing,
        CursorShape::NotAllowed => wp_cursor_shape_device_v1::Shape::NotAllowed,
        CursorShape::Wait => wp_cursor_shape_device_v1::Shape::Wait,
        CursorShape::Progress => wp_cursor_shape_device_v1::Shape::Progress,
        CursorShape::Crosshair => wp_cursor_shape_device_v1::Shape::Crosshair,
        CursorShape::EwResize => wp_cursor_shape_device_v1::Shape::EwResize,
        CursorShape::NsResize => wp_cursor_shape_device_v1::Shape::NsResize,
        CursorShape::NeswResize => wp_cursor_shape_device_v1::Shape::NeswResize,
        CursorShape::NwseResize => wp_cursor_shape_device_v1::Shape::NwseResize,
        CursorShape::ColResize => wp_cursor_shape_device_v1::Shape::ColResize,
        CursorShape::RowResize => wp_cursor_shape_device_v1::Shape::RowResize,
    }
}

impl Dispatch<WlSeat, ()> for WaylandState {
    fn event(
        state: &mut Self,
        seat: &WlSeat,
        event: wl_seat::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(caps),
        } = event
        else {
            return;
        };

        if caps.contains(wl_seat::Capability::Pointer) {
            if state.pointer.is_none() {
                state.pointer = Some(seat.get_pointer(qh, ()));
                state.ensure_cursor_device(qh);
            }
        } else if let Some(ptr) = state.pointer.take() {
            if let Some(dev) = state.cursor_device.take() {
                dev.destroy();
            }
            ptr.release();
            if let Some(win_id) = state.active_window.take() {
                if let Some(win) = state.windows.get_mut(win_id) {
                    win.set_pointer_position(None);
                }
                state.push_window_event(WindowEvent::Motion {
                    window_id: win_id,
                    position: None,
                });
            }
        }

        if caps.contains(wl_seat::Capability::Keyboard) {
            if state.keyboard.is_none() {
                state.keyboard = Some(seat.get_keyboard(qh, ()));
            }
        } else if let Some(kb) = state.keyboard.take() {
            kb.release();
            state.stop_repeat();
            state.keyboard_focus = None;
        }
    }
}

impl Dispatch<WlPointer, ()> for WaylandState {
    fn event(
        state: &mut Self,
        _: &WlPointer,
        event: wl_pointer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_pointer::Event::Enter {
                serial,
                surface,
                surface_x,
                surface_y,
            } => {
                state.pointer_enter_serial = serial;
                let target = state.target_window_for_surface(&surface);
                if let Some(prev) = state.active_window
                    && Some(prev) != target
                {
                    if let Some(win) = state.windows.get_mut(prev) {
                        win.set_pointer_position(None);
                    }
                    state.push_window_event(WindowEvent::Motion {
                        window_id: prev,
                        position: None,
                    });
                }
                state.active_window = target;
                if let Some(win_id) = target {
                    let pos = Position {
                        x: surface_x,
                        y: surface_y,
                    };
                    if let Some(win) = state.windows.get_mut(win_id) {
                        win.set_pointer_position(Some(pos));
                    }
                    state.push_window_event(WindowEvent::Motion {
                        window_id: win_id,
                        position: Some(pos),
                    });
                }
            }
            wl_pointer::Event::Leave { .. } => {
                if let Some(win_id) = state.active_window.take() {
                    if let Some(win) = state.windows.get_mut(win_id) {
                        win.set_pointer_position(None);
                    }
                    state.push_window_event(WindowEvent::Motion {
                        window_id: win_id,
                        position: None,
                    });
                }
            }
            wl_pointer::Event::Motion {
                surface_x,
                surface_y,
                ..
            } => {
                let Some(win_id) = state.active_window else {
                    return;
                };
                let pos = Position {
                    x: surface_x,
                    y: surface_y,
                };
                if let Some(win) = state.windows.get_mut(win_id) {
                    if win.position.is_none() {
                        return;
                    }
                    win.set_pointer_position(Some(pos));
                }
                state.push_window_event(WindowEvent::Motion {
                    window_id: win_id,
                    position: Some(pos),
                });
            }
            wl_pointer::Event::Button {
                serial,
                button,
                state: btn_state,
                ..
            } => {
                state.serial = serial;
                let Some(win_id) = state.active_window else {
                    return;
                };
                let Some(win) = state.windows.get(win_id) else {
                    return;
                };
                let Some(position) = win.position else {
                    return;
                };
                let down = matches!(btn_state, WEnum::Value(wl_pointer::ButtonState::Pressed));
                state.push_window_event(WindowEvent::Button {
                    window_id: win_id,
                    button,
                    down,
                    position,
                });
            }
            wl_pointer::Event::Axis { axis, value, .. } => {
                let Some(win_id) = state.active_window else {
                    return;
                };
                let WEnum::Value(axis) = axis else { return };
                if let Some(win) = state.windows.get_mut(win_id) {
                    win.pointer_axis(axis, value, None);
                }
            }
            wl_pointer::Event::AxisDiscrete { axis, discrete } => {
                let Some(win_id) = state.active_window else {
                    return;
                };
                let WEnum::Value(axis) = axis else { return };
                if let Some(win) = state.windows.get_mut(win_id) {
                    win.pointer_axis(axis, 0.0, Some(discrete));
                }
            }
            wl_pointer::Event::Frame => {
                let Some(win_id) = state.active_window else {
                    return;
                };
                let Some(win) = state.windows.get_mut(win_id) else {
                    return;
                };
                let (dx, dy) = win.take_scroll_delta();
                let Some(position) = win.position else {
                    return;
                };
                if dx != 0.0 || dy != 0.0 {
                    state.push_window_event(WindowEvent::Scroll {
                        window_id: win_id,
                        position,
                        dy,
                        dx,
                    });
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<WlKeyboard, ()> for WaylandState {
    fn event(
        state: &mut Self,
        _: &WlKeyboard,
        event: wl_keyboard::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_keyboard::Event::Keymap { format, fd, size } => {
                if !matches!(format, WEnum::Value(wl_keyboard::KeymapFormat::XkbV1)) {
                    return;
                }
                if state.xkb_context.is_none() {
                    state.xkb_context = Some(xkb::Context::new(xkb::CONTEXT_NO_FLAGS));
                }
                let Some(ctx) = &state.xkb_context else {
                    return;
                };
                // SAFETY: fd is a valid Wayland keymap shm fd of `size` bytes.
                let compiled = unsafe {
                    xkb::Keymap::new_from_fd(
                        ctx,
                        fd,
                        size as usize,
                        xkb::KEYMAP_FORMAT_TEXT_V1,
                        xkb::KEYMAP_COMPILE_NO_FLAGS,
                    )
                };
                if let Ok(Some(km)) = compiled {
                    state.xkb_state = Some(xkb::State::new(&km));
                    state.xkb_keymap = Some(km);
                }
            }
            wl_keyboard::Event::Enter {
                serial, surface, ..
            } => {
                state.stop_repeat();
                state.serial = serial;
                state.keyboard_focus = state.target_window_for_surface(&surface);
            }
            wl_keyboard::Event::Leave { .. } => {
                state.stop_repeat();
                if let Some(prev) = state.keyboard_focus.take() {
                    state.push_window_event(WindowEvent::KeyboardLeave { window_id: prev });
                }
            }
            wl_keyboard::Event::RepeatInfo { rate, delay } => {
                state.repeat_rate = rate;
                state.repeat_delay = delay;
                if rate <= 0 {
                    state.stop_repeat();
                }
            }
            wl_keyboard::Event::Modifiers {
                mods_depressed,
                mods_latched,
                mods_locked,
                group,
                ..
            } => {
                if let Some(xkb_state) = &mut state.xkb_state {
                    xkb_state.update_mask(mods_depressed, mods_latched, mods_locked, 0, 0, group);
                }
            }
            wl_keyboard::Event::Key {
                serial,
                key,
                state: key_state,
                ..
            } => {
                state.serial = serial;
                // Wayland keycodes are Linux evdev scancodes; XKB offsets them by 8.
                let Some(code) = key.checked_add(8) else {
                    return;
                };
                let pressed = matches!(key_state, WEnum::Value(wl_keyboard::KeyState::Pressed));

                if !pressed {
                    if state.repeat_active.as_ref().is_some_and(|r| r.code == code) {
                        state.stop_repeat();
                    }
                    return;
                }

                let (name, text) = {
                    let Some(xkb_state) = &state.xkb_state else {
                        return;
                    };
                    let keycode = xkb::Keycode::new(code);
                    let sym = xkb_state.key_get_one_sym(keycode);
                    let name = xkb::keysym_get_name(sym);
                    let text = xkb_state.key_get_utf8(keycode);
                    (name, text)
                };

                let Some(win_id) = state.keyboard_focus else {
                    return;
                };
                let mods = state.current_modifiers();
                state.push_window_event(WindowEvent::Key {
                    window_id: win_id,
                    name: name.clone(),
                    text: text.clone(),
                    mods,
                });
                state.start_repeat(code, name, text);
            }
            _ => {}
        }
    }
}
