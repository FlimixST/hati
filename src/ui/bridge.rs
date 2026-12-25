use std::cell::RefCell;
use std::ffi::c_void;
use std::rc::Rc;

use super::{GlobalShortcutSpec, HotkeyTrigger, PreviewTexture, XxHotkeySpec};
use crate::platform::{
    CapturedImage, HotkeyEvent, Modifiers, WaylandConnection, WmSnapshot, XxModifiers,
};

fn modifiers_to_xx(mods: Modifiers) -> XxModifiers {
    let mut flags = XxModifiers::empty();
    flags.set(XxModifiers::Shift, mods.shift);
    flags.set(XxModifiers::Ctrl, mods.ctrl);
    flags.set(XxModifiers::Alt, mods.alt);
    flags.set(XxModifiers::Super, mods.super_key);
    flags
}

pub(super) struct WaylandBridge {
    pub(super) conn: Rc<RefCell<WaylandConnection>>,
}

impl WaylandBridge {
    pub(super) fn wayland_display_ptr(&self) -> Option<*mut c_void> {
        let ptr = self.conn.borrow().raw_display_ptr();
        if ptr.is_null() { None } else { Some(ptr) }
    }

    pub(super) fn clipboard_get(&mut self) -> Option<String> {
        self.conn.borrow().get_clipboard()
    }

    pub(super) fn clipboard_set_text(&mut self, text: &str) -> bool {
        self.conn.borrow_mut().set_clipboard(text)
    }

    pub(super) fn clipboard_set_png(&mut self, png_bytes: &[u8]) -> bool {
        self.conn.borrow_mut().set_clipboard_png(png_bytes)
    }

    pub(super) fn capture_output_rgba(
        &mut self,
        output_name: &str,
    ) -> Result<CapturedImage, String> {
        self.conn
            .borrow_mut()
            .capture_output_rgba(output_name)
            .map_err(|e| e.to_string())
    }

    pub(super) fn wm_available(&self) -> bool {
        self.conn.borrow().wm_available()
    }

    pub(super) fn wm_state(&self) -> WmSnapshot {
        self.conn.borrow().wm_snapshot()
    }

    pub(super) fn wm_focus_workspace(&mut self, target: &str) -> bool {
        self.conn.borrow().wm_activate_workspace(target)
    }

    pub(super) fn wm_focus_window(&mut self, id: u32) -> bool {
        let id_str = id.to_string();
        self.conn.borrow().wm_activate_window(&id_str)
    }

    pub(super) fn wm_close_window(&mut self, id: u32) -> bool {
        let id_str = id.to_string();
        self.conn.borrow().wm_close_window(&id_str)
    }

    pub(super) fn capture_available(&self) -> bool {
        self.conn.borrow().capture().available()
    }

    pub(super) fn capture_stop(&mut self) {
        self.conn.borrow_mut().stop_capture_streaming();
    }

    pub(super) fn capture_acquire_preview(
        &mut self,
        win_id: &str,
        app_id: &str,
        title: &str,
        device: &mani::gpu::Device,
        window_index: Option<usize>,
    ) -> Option<PreviewTexture> {
        let mut conn = self.conn.borrow_mut();
        let cap = conn.capture_mut();
        let slot = cap.find_slot(win_id, app_id, title)?;
        let gpu = slot.acquire_gpu_preview(&device.device, &device.queue)?;
        slot.mark_drawn_by_window(window_index);
        Some(gpu)
    }

    pub(super) fn hotkeys_ready(&self) -> bool {
        self.conn.borrow().hotkeys().available()
    }

    pub(super) fn hotkeys_protocols(&self) -> (bool, bool) {
        let conn = self.conn.borrow();
        let hk = conn.hotkeys();
        (hk.has_xx(), hk.has_hyprland())
    }

    pub(super) fn hotkeys_bind_xx(&mut self, spec: XxHotkeySpec) -> Result<u32, String> {
        let mut conn = self.conn.borrow_mut();
        let res = match spec.trigger {
            HotkeyTrigger::KeyCombo(combo) => {
                conn.register_hotkey_combo(&combo, &spec.description, &spec.app_id)
            }
            HotkeyTrigger::Keysym(keysym) => conn.register_hotkey_xx_key(
                keysym,
                modifiers_to_xx(spec.modifiers),
                &spec.description,
                &spec.app_id,
            ),
            HotkeyTrigger::Button(button) => conn.register_hotkey_xx_button(
                button,
                modifiers_to_xx(spec.modifiers),
                &spec.description,
                &spec.app_id,
            ),
        };
        res.map_err(|e| e.to_string())
    }

    pub(super) fn hotkeys_bind_shortcut(
        &mut self,
        spec: GlobalShortcutSpec,
    ) -> Result<u32, String> {
        self.conn
            .borrow_mut()
            .register_hyprland_shortcut(
                &spec.id,
                &spec.app_id,
                &spec.description,
                &spec.trigger_description,
            )
            .map_err(|e| e.to_string())
    }

    pub(super) fn hotkeys_unbind(&mut self, id: u32) -> bool {
        self.conn.borrow_mut().hotkeys_mut().unregister(id)
    }

    pub(super) fn hotkeys_drain_events(&mut self) -> Vec<HotkeyEvent> {
        self.conn.borrow_mut().hotkeys_mut().drain_events()
    }
}
