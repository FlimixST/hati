//! SCTK seat, pointer, cursor shape, and keyboard handlers.

use hati_core::{CursorShape, Modifiers, Position};
use smithay_client_toolkit::seat::keyboard::{
    KeyEvent, KeyboardHandler, Keysym, Modifiers as SctkModifiers, RawModifiers,
    RepeatInfo as SctkRepeatInfo,
};
use smithay_client_toolkit::seat::pointer::{
    AxisScroll, PointerEvent, PointerEventKind, PointerHandler,
};
use smithay_client_toolkit::seat::{Capability, SeatHandler, SeatState};
use wayland_client::protocol::wl_keyboard::WlKeyboard;
use wayland_client::protocol::wl_pointer::WlPointer;
use wayland_client::protocol::wl_seat::WlSeat;
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::{Connection, Proxy, QueueHandle};
use wayland_protocols::wp::cursor_shape::v1::client::wp_cursor_shape_device_v1;
use xkbcommon::xkb;

use crate::types::WindowEvent;
use crate::wayland::WaylandState;

pub(crate) struct RepeatInfo {
    pub raw_code: u32,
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

fn scroll_steps(axis: AxisScroll) -> f64 {
    if axis.value120 != 0 {
        -(f64::from(axis.value120) / 120.0)
    } else if axis.discrete != 0 {
        -f64::from(axis.discrete)
    } else {
        -(axis.absolute / 10.0)
    }
}

impl SeatHandler for WaylandState {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seat_state
    }

    fn new_seat(&mut self, _: &Connection, qh: &QueueHandle<Self>, seat: WlSeat) {
        if self.seat.is_none() {
            self.seat = Some(seat.clone());
            self.ensure_data_device(qh);
        }
    }

    fn new_capability(
        &mut self,
        _: &Connection,
        qh: &QueueHandle<Self>,
        seat: WlSeat,
        capability: Capability,
    ) {
        if self.seat.is_none() {
            self.seat = Some(seat.clone());
            self.ensure_data_device(qh);
        }
        if self.seat.as_ref().is_none_or(|s| s.id() != seat.id()) {
            return;
        }
        match capability {
            Capability::Pointer if self.pointer.is_none() => {
                if let Ok(pointer) = self.seat_state.get_pointer(qh, &seat) {
                    self.pointer = Some(pointer);
                    self.ensure_cursor_device(qh);
                }
            }
            Capability::Keyboard if self.keyboard.is_none() => {
                if let Ok(keyboard) = self.seat_state.get_keyboard(qh, &seat, None) {
                    self.keyboard = Some(keyboard);
                }
            }
            _ => {}
        }
    }

    fn remove_capability(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        seat: WlSeat,
        capability: Capability,
    ) {
        if self.seat.as_ref().is_none_or(|s| s.id() != seat.id()) {
            return;
        }
        match capability {
            Capability::Pointer => {
                if let Some(dev) = self.cursor_device.take() {
                    dev.destroy();
                }
                if let Some(ptr) = self.pointer.take() {
                    ptr.release();
                }
                if let Some(win_id) = self.active_window.take() {
                    if let Some(win) = self.windows.get_mut(win_id) {
                        win.set_pointer_position(None);
                    }
                    self.push_window_event(WindowEvent::Motion {
                        window_id: win_id,
                        position: None,
                    });
                }
            }
            Capability::Keyboard => {
                if let Some(kb) = self.keyboard.take() {
                    kb.release();
                }
                self.stop_repeat();
                self.keyboard_focus = None;
            }
            _ => {}
        }
    }

    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, seat: WlSeat) {
        if self.seat.as_ref().is_some_and(|s| s.id() == seat.id()) {
            self.seat = None;
            self.clipboard.clear_data_device();
        }
    }
}

impl PointerHandler for WaylandState {
    fn pointer_frame(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlPointer,
        events: &[PointerEvent],
    ) {
        for event in events {
            let target = self.target_window_for_surface(&event.surface);
            let pos = Position {
                x: event.position.0,
                y: event.position.1,
            };
            match event.kind {
                PointerEventKind::Enter { serial } => {
                    self.pointer_enter_serial = serial;
                    if let Some(prev) = self.active_window
                        && Some(prev) != target
                    {
                        if let Some(win) = self.windows.get_mut(prev) {
                            win.set_pointer_position(None);
                        }
                        self.push_window_event(WindowEvent::Motion {
                            window_id: prev,
                            position: None,
                        });
                    }
                    self.active_window = target;
                    if let Some(win_id) = target {
                        if let Some(win) = self.windows.get_mut(win_id) {
                            win.set_pointer_position(Some(pos));
                        }
                        self.push_window_event(WindowEvent::Motion {
                            window_id: win_id,
                            position: Some(pos),
                        });
                    }
                }
                PointerEventKind::Leave { .. } => {
                    if let Some(win_id) = self.active_window.take() {
                        if let Some(win) = self.windows.get_mut(win_id) {
                            win.set_pointer_position(None);
                        }
                        self.push_window_event(WindowEvent::Motion {
                            window_id: win_id,
                            position: None,
                        });
                    }
                }
                PointerEventKind::Motion { .. } => {
                    let Some(win_id) = target.or(self.active_window) else {
                        continue;
                    };
                    if let Some(win) = self.windows.get_mut(win_id) {
                        if win.position.is_none() {
                            continue;
                        }
                        win.set_pointer_position(Some(pos));
                    }
                    self.push_window_event(WindowEvent::Motion {
                        window_id: win_id,
                        position: Some(pos),
                    });
                }
                PointerEventKind::Press { button, serial, .. } => {
                    self.serial = serial;
                    let Some(win_id) = target.or(self.active_window) else {
                        continue;
                    };
                    let Some(position) = self.windows.get(win_id).and_then(|w| w.position) else {
                        continue;
                    };
                    self.push_window_event(WindowEvent::Button {
                        window_id: win_id,
                        button,
                        down: true,
                        position,
                    });
                }
                PointerEventKind::Release { button, serial, .. } => {
                    self.serial = serial;
                    let Some(win_id) = target.or(self.active_window) else {
                        continue;
                    };
                    let Some(position) = self.windows.get(win_id).and_then(|w| w.position) else {
                        continue;
                    };
                    self.push_window_event(WindowEvent::Button {
                        window_id: win_id,
                        button,
                        down: false,
                        position,
                    });
                }
                PointerEventKind::Axis {
                    horizontal,
                    vertical,
                    ..
                } => {
                    let Some(win_id) = target.or(self.active_window) else {
                        continue;
                    };
                    let Some(position) = self.windows.get(win_id).and_then(|w| w.position) else {
                        continue;
                    };
                    let dx = scroll_steps(horizontal);
                    let dy = scroll_steps(vertical);
                    if dx != 0.0 || dy != 0.0 {
                        self.push_window_event(WindowEvent::Scroll {
                            window_id: win_id,
                            position,
                            dy,
                            dx,
                        });
                    }
                }
            }
        }
    }
}

impl KeyboardHandler for WaylandState {
    fn enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlKeyboard,
        surface: &WlSurface,
        serial: u32,
        _: &[u32],
        _: &[Keysym],
    ) {
        self.stop_repeat();
        self.serial = serial;
        self.keyboard_focus = self.target_window_for_surface(surface);
    }

    fn leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlKeyboard,
        _: &WlSurface,
        _: u32,
    ) {
        self.stop_repeat();
        if let Some(prev) = self.keyboard_focus.take() {
            self.push_window_event(WindowEvent::KeyboardLeave { window_id: prev });
        }
    }

    fn press_key(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlKeyboard,
        serial: u32,
        event: KeyEvent,
    ) {
        self.serial = serial;
        let Some(win_id) = self.keyboard_focus else {
            return;
        };
        let name = xkb::keysym_get_name(xkb::Keysym::new(event.keysym.raw()));
        let text = event.utf8.unwrap_or_default();
        let mods = self.modifiers;
        self.push_window_event(WindowEvent::Key {
            window_id: win_id,
            name: name.clone(),
            text: text.clone(),
            mods,
        });
        self.start_repeat(event.raw_code, name, text);
    }

    fn repeat_key(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlKeyboard,
        serial: u32,
        event: KeyEvent,
    ) {
        self.serial = serial;
        // Compositor-driven repeat (wl_keyboard v10+); disarm local fallback timer.
        self.stop_repeat();
        let Some(win_id) = self.keyboard_focus else {
            return;
        };
        let name = xkb::keysym_get_name(xkb::Keysym::new(event.keysym.raw()));
        let text = event.utf8.unwrap_or_default();
        let mods = self.modifiers;
        self.push_window_event(WindowEvent::Key {
            window_id: win_id,
            name,
            text,
            mods,
        });
    }

    fn release_key(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlKeyboard,
        serial: u32,
        event: KeyEvent,
    ) {
        self.serial = serial;
        if self
            .repeat_active
            .as_ref()
            .is_some_and(|r| r.raw_code == event.raw_code)
        {
            self.stop_repeat();
        }
    }

    fn update_modifiers(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlKeyboard,
        _: u32,
        modifiers: SctkModifiers,
        _: RawModifiers,
        _: u32,
    ) {
        self.modifiers = Modifiers {
            shift: modifiers.shift,
            ctrl: modifiers.ctrl,
            alt: modifiers.alt,
            super_key: modifiers.logo,
        };
    }

    fn update_repeat_info(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlKeyboard,
        info: SctkRepeatInfo,
    ) {
        match info {
            SctkRepeatInfo::Repeat { rate, delay } => {
                self.repeat_rate = i32::try_from(rate.get()).unwrap_or(25);
                self.repeat_delay = i32::try_from(delay).unwrap_or(400);
            }
            SctkRepeatInfo::Disable => {
                self.repeat_rate = 0;
                self.stop_repeat();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scroll_steps_prefers_discrete_wheel_steps_over_touchpad_distance() {
        assert_eq!(
            scroll_steps(AxisScroll {
                absolute: 15.0,
                discrete: 2,
                ..AxisScroll::default()
            }),
            -2.0
        );
        assert_eq!(
            scroll_steps(AxisScroll {
                absolute: -2.5,
                ..AxisScroll::default()
            }),
            0.25
        );
    }
}
