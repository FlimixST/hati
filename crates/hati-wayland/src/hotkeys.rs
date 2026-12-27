//! Global hotkey management over `xx-hotkey-v1` and `hyprland-global-shortcuts-v1`.

use thiserror::Error;
use wayland_client::{QueueHandle, WEnum};
use xkbcommon::xkb;

use crate::protocols::hyprland_global_shortcuts_v1::hyprland_global_shortcut_v1::{
    self, HyprlandGlobalShortcutV1,
};
use crate::protocols::hyprland_global_shortcuts_v1::hyprland_global_shortcuts_manager_v1::HyprlandGlobalShortcutsManagerV1;
use crate::protocols::xx_hotkey_v1::xx_hotkey_manager_v1::{self, XxHotkeyManagerV1};
use crate::protocols::xx_hotkey_v1::xx_hotkey_v1::{self, XxHotkeyV1};
use crate::types::{HotkeyEvent, HotkeyEventKind};
use crate::wayland::WaylandState;

pub type XxModifiers = xx_hotkey_manager_v1::Modifiers;

const HOTKEY_EVENTS_MAX: usize = 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParsedCombo {
    pub keysym: u32,
    pub modifiers: XxModifiers,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct HotkeySlotData(pub u32);

#[derive(Debug, Error)]
pub enum HotkeyError {
    #[error("hotkey protocol unavailable")]
    ProtocolUnavailable,
    #[error("invalid hotkey arguments")]
    InvalidArguments,
    #[error("invalid hotkey trigger")]
    InvalidTrigger,
}

enum HotkeyHandle {
    Hyprland(HyprlandGlobalShortcutV1),
    Xx(XxHotkeyV1),
}

enum HotkeySpec {
    Hyprland {
        shortcut_id: String,
        app_id: String,
        description: String,
        trigger_description: String,
    },
    Xx {
        trigger: XxTrigger,
        description: String,
        app_id: String,
    },
}

struct HotkeySlot {
    id: u32,
    handle: HotkeyHandle,
    spec: HotkeySpec,
}

/// Snapshot of active hotkey registrations used to roll back a failed script reload.
pub struct HotkeyBackup {
    entries: Vec<(u32, HotkeySpec)>,
}

/// Client-side manager for global hotkeys over `xx-hotkey-v1` and
/// `hyprland-global-shortcuts-v1`.
pub struct HotkeyManager {
    pub(crate) hypr_mgr: Option<HyprlandGlobalShortcutsManagerV1>,
    pub(crate) xx_mgr: Option<XxHotkeyManagerV1>,
    xx_app_id_sent: bool,
    slots: Vec<HotkeySlot>,
    next_id: u32,
    events: Vec<HotkeyEvent>,
}

impl Default for HotkeyManager {
    fn default() -> Self {
        Self::new()
    }
}

impl HotkeyManager {
    pub fn new() -> Self {
        Self {
            hypr_mgr: None,
            xx_mgr: None,
            xx_app_id_sent: false,
            slots: Vec::new(),
            next_id: 1,
            events: Vec::new(),
        }
    }

    pub fn bind_hyprland_manager(&mut self, mgr: HyprlandGlobalShortcutsManagerV1) {
        if let Some(old) = self.hypr_mgr.replace(mgr) {
            old.destroy();
        }
    }

    pub fn bind_xx_manager(&mut self, mgr: XxHotkeyManagerV1) {
        if let Some(old) = self.xx_mgr.replace(mgr) {
            old.destroy();
        }
        self.xx_app_id_sent = false;
    }

    pub fn has_hyprland(&self) -> bool {
        self.hypr_mgr.is_some()
    }

    pub fn has_xx(&self) -> bool {
        self.xx_mgr.is_some()
    }

    pub fn available(&self) -> bool {
        self.hypr_mgr.is_some() || self.xx_mgr.is_some()
    }

    pub fn clear_all(&mut self) {
        for slot in self.slots.drain(..) {
            match slot.handle {
                HotkeyHandle::Hyprland(h) => h.destroy(),
                HotkeyHandle::Xx(h) => h.destroy(),
            }
        }
        self.events.clear();
    }

    pub fn take_backup_and_clear(&mut self) -> HotkeyBackup {
        let mut entries = Vec::with_capacity(self.slots.len());
        for slot in self.slots.drain(..) {
            match slot.handle {
                HotkeyHandle::Hyprland(h) => h.destroy(),
                HotkeyHandle::Xx(h) => h.destroy(),
            }
            entries.push((slot.id, slot.spec));
        }
        self.events.clear();
        HotkeyBackup { entries }
    }

    pub(crate) fn restore_backup(&mut self, backup: HotkeyBackup, qh: &QueueHandle<WaylandState>) {
        self.clear_all();
        for (id, spec) in backup.entries {
            let res = match spec {
                HotkeySpec::Hyprland {
                    shortcut_id,
                    app_id,
                    description,
                    trigger_description,
                } => self.register_hyprland_with_id(
                    id,
                    &shortcut_id,
                    &app_id,
                    &description,
                    &trigger_description,
                    qh,
                ),
                HotkeySpec::Xx {
                    trigger,
                    description,
                    app_id,
                } => self.register_xx_with_id(id, trigger, &description, &app_id, qh),
            };
            if let Err(err) = res {
                log::warn!("hotkeys: failed to restore binding {id}: {err}");
            }
        }
    }

    pub fn drain_events(&mut self) -> Vec<HotkeyEvent> {
        std::mem::take(&mut self.events)
    }

    pub(crate) fn register_shortcut(
        &mut self,
        shortcut_id: &str,
        app_id: &str,
        description: &str,
        trigger_description: &str,
        qh: &QueueHandle<WaylandState>,
    ) -> Result<u32, HotkeyError> {
        if shortcut_id.is_empty() || app_id.is_empty() {
            return Err(HotkeyError::InvalidArguments);
        }
        let uid = self.alloc_id();
        self.register_hyprland_with_id(
            uid,
            shortcut_id,
            app_id,
            description,
            trigger_description,
            qh,
        )?;
        Ok(uid)
    }

    fn register_hyprland_with_id(
        &mut self,
        uid: u32,
        shortcut_id: &str,
        app_id: &str,
        description: &str,
        trigger_description: &str,
        qh: &QueueHandle<WaylandState>,
    ) -> Result<(), HotkeyError> {
        let Some(mgr) = self.hypr_mgr.clone() else {
            return Err(HotkeyError::ProtocolUnavailable);
        };
        let handle = mgr.register_shortcut(
            shortcut_id.to_string(),
            app_id.to_string(),
            description.to_string(),
            trigger_description.to_string(),
            qh,
            HotkeySlotData(uid),
        );
        self.slots.push(HotkeySlot {
            id: uid,
            handle: HotkeyHandle::Hyprland(handle),
            spec: HotkeySpec::Hyprland {
                shortcut_id: shortcut_id.to_string(),
                app_id: app_id.to_string(),
                description: description.to_string(),
                trigger_description: trigger_description.to_string(),
            },
        });
        Ok(())
    }

    pub(crate) fn register_xx_key(
        &mut self,
        keysym: u32,
        modifiers: XxModifiers,
        description: &str,
        app_id: &str,
        qh: &QueueHandle<WaylandState>,
    ) -> Result<u32, HotkeyError> {
        if keysym == 0 {
            return Err(HotkeyError::InvalidTrigger);
        }
        self.register_xx_common(
            XxTrigger::Key { keysym, modifiers },
            description,
            app_id,
            qh,
        )
    }

    pub(crate) fn register_xx_button(
        &mut self,
        button: u32,
        modifiers: XxModifiers,
        description: &str,
        app_id: &str,
        qh: &QueueHandle<WaylandState>,
    ) -> Result<u32, HotkeyError> {
        if button == 0 {
            return Err(HotkeyError::InvalidTrigger);
        }
        self.register_xx_common(
            XxTrigger::Button { button, modifiers },
            description,
            app_id,
            qh,
        )
    }

    pub(crate) fn register_combo(
        &mut self,
        combo: &str,
        description: &str,
        app_id: &str,
        qh: &QueueHandle<WaylandState>,
    ) -> Result<u32, HotkeyError> {
        let parsed = parse_combo(combo).ok_or(HotkeyError::InvalidTrigger)?;
        self.register_xx_key(parsed.keysym, parsed.modifiers, description, app_id, qh)
    }

    pub fn unregister(&mut self, id: u32) -> bool {
        if id == 0 {
            return false;
        }
        if let Some(pos) = self.slots.iter().position(|s| s.id == id) {
            let slot = self.slots.remove(pos);
            match slot.handle {
                HotkeyHandle::Hyprland(h) => h.destroy(),
                HotkeyHandle::Xx(h) => h.destroy(),
            }
            return true;
        }
        false
    }

    pub(crate) fn on_hyprland_event(&mut self, id: u32, event: hyprland_global_shortcut_v1::Event) {
        if !self.slots.iter().any(|s| s.id == id) {
            return;
        }
        match event {
            hyprland_global_shortcut_v1::Event::Pressed { .. } => {
                self.push_event(HotkeyEvent {
                    id,
                    kind: HotkeyEventKind::Pressed,
                    reason: String::new(),
                    message: String::new(),
                });
            }
            hyprland_global_shortcut_v1::Event::Released { .. } => {
                self.push_event(HotkeyEvent {
                    id,
                    kind: HotkeyEventKind::Released,
                    reason: String::new(),
                    message: String::new(),
                });
            }
        }
    }

    pub(crate) fn on_xx_event(&mut self, id: u32, event: xx_hotkey_v1::Event) {
        if !self.slots.iter().any(|s| s.id == id) {
            return;
        }
        match event {
            xx_hotkey_v1::Event::Bound => {
                self.push_event(HotkeyEvent {
                    id,
                    kind: HotkeyEventKind::Bound,
                    reason: String::new(),
                    message: String::new(),
                });
            }
            xx_hotkey_v1::Event::Denied { reason, message } => {
                let reason_str = match reason {
                    WEnum::Value(xx_hotkey_v1::DenyReason::AlreadyBound) => "already_bound",
                    WEnum::Value(xx_hotkey_v1::DenyReason::NotPermitted) => "not_permitted",
                    _ => "denied",
                };
                self.unregister(id);
                self.push_event(HotkeyEvent {
                    id,
                    kind: HotkeyEventKind::Denied,
                    reason: reason_str.to_string(),
                    message,
                });
            }
            xx_hotkey_v1::Event::Revoked { message } => {
                self.unregister(id);
                self.push_event(HotkeyEvent {
                    id,
                    kind: HotkeyEventKind::Revoked,
                    reason: String::new(),
                    message,
                });
            }
            xx_hotkey_v1::Event::Triggered { .. } => {
                self.push_event(HotkeyEvent {
                    id,
                    kind: HotkeyEventKind::Pressed,
                    reason: String::new(),
                    message: String::new(),
                });
            }
            xx_hotkey_v1::Event::Released { .. } => {
                self.push_event(HotkeyEvent {
                    id,
                    kind: HotkeyEventKind::Released,
                    reason: String::new(),
                    message: String::new(),
                });
            }
        }
    }

    fn register_xx_common(
        &mut self,
        trigger: XxTrigger,
        description: &str,
        app_id: &str,
        qh: &QueueHandle<WaylandState>,
    ) -> Result<u32, HotkeyError> {
        let uid = self.alloc_id();
        self.register_xx_with_id(uid, trigger, description, app_id, qh)?;
        Ok(uid)
    }

    fn register_xx_with_id(
        &mut self,
        uid: u32,
        trigger: XxTrigger,
        description: &str,
        app_id: &str,
        qh: &QueueHandle<WaylandState>,
    ) -> Result<(), HotkeyError> {
        let Some(mgr) = self.xx_mgr.clone() else {
            return Err(HotkeyError::ProtocolUnavailable);
        };

        // xx_hotkey_manager_v1.set_app_id may only be sent once before the first commit.
        if !self.xx_app_id_sent && !app_id.is_empty() {
            mgr.set_app_id(app_id.to_string());
            self.xx_app_id_sent = true;
        }

        let handle = mgr.create_hotkey(qh, HotkeySlotData(uid));
        if !description.is_empty() {
            handle.set_description(description.to_string());
        }
        match trigger {
            XxTrigger::Key { keysym, modifiers } => handle.set_key_trigger(keysym, modifiers),
            XxTrigger::Button { button, modifiers } => handle.set_button_trigger(button, modifiers),
        }
        handle.commit();
        self.xx_app_id_sent = true;

        self.slots.push(HotkeySlot {
            id: uid,
            handle: HotkeyHandle::Xx(handle),
            spec: HotkeySpec::Xx {
                trigger,
                description: description.to_string(),
                app_id: app_id.to_string(),
            },
        });
        Ok(())
    }

    fn alloc_id(&mut self) -> u32 {
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        if self.next_id == 0 {
            self.next_id = 1;
        }
        id
    }

    fn push_event(&mut self, ev: HotkeyEvent) {
        if self.events.len() >= HOTKEY_EVENTS_MAX {
            log::warn!("hotkeys: event queue full ({HOTKEY_EVENTS_MAX}), dropping event");
            return;
        }
        self.events.push(ev);
    }
}

impl Drop for HotkeyManager {
    fn drop(&mut self) {
        self.clear_all();
        if let Some(mgr) = self.hypr_mgr.take() {
            mgr.destroy();
        }
        if let Some(mgr) = self.xx_mgr.take() {
            mgr.destroy();
        }
        self.xx_app_id_sent = false;
    }
}

#[derive(Clone, Copy)]
enum XxTrigger {
    Key { keysym: u32, modifiers: XxModifiers },
    Button { button: u32, modifiers: XxModifiers },
}

/// Parses a human-readable key combo such as `"Super+Shift+Space"` into a
/// lowercase ASCII keysym and `xx_hotkey_manager_v1::Modifiers` bitmask.
pub fn parse_combo(spec: &str) -> Option<ParsedCombo> {
    if spec.is_empty() {
        return None;
    }
    let mut mods = XxModifiers::empty();
    let mut key_token = "";

    for raw in spec.split('+') {
        let part = raw.trim();
        if part.is_empty() {
            continue;
        }
        if part.eq_ignore_ascii_case("shift") {
            mods |= XxModifiers::Shift;
        } else if part.eq_ignore_ascii_case("ctrl") || part.eq_ignore_ascii_case("control") {
            mods |= XxModifiers::Ctrl;
        } else if part.eq_ignore_ascii_case("alt") || part.eq_ignore_ascii_case("mod1") {
            mods |= XxModifiers::Alt;
        } else if part.eq_ignore_ascii_case("super")
            || part.eq_ignore_ascii_case("logo")
            || part.eq_ignore_ascii_case("meta")
            || part.eq_ignore_ascii_case("mod4")
        {
            mods |= XxModifiers::Super;
        } else {
            if !key_token.is_empty() {
                return None;
            }
            key_token = part;
        }
    }

    if key_token.is_empty() {
        return None;
    }
    let keysym = parse_keysym(key_token)?;
    Some(ParsedCombo {
        keysym,
        modifiers: mods,
    })
}

/// Resolves an XKB keysym name, folding uppercase ASCII letters to lowercase
/// as required by `xx-hotkey-v1`.
pub fn parse_keysym(name: &str) -> Option<u32> {
    if name.is_empty() || name.len() >= 64 || name.as_bytes().contains(&0) {
        return None;
    }
    let sym = xkb::keysym_from_name(name, xkb::KEYSYM_CASE_INSENSITIVE);
    let raw = sym.raw();
    if raw == 0 {
        return None;
    }
    if (b'A' as u32..=b'Z' as u32).contains(&raw) {
        return Some(raw + (b'a' - b'A') as u32);
    }
    Some(raw)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_combo_parses_modifiers_and_keysyms() {
        let c1 = parse_combo("Super+Space").expect("Super+Space");
        assert!(c1.modifiers.contains(XxModifiers::Super));
        assert!(!c1.modifiers.contains(XxModifiers::Ctrl));
        assert_eq!(c1.keysym, 0x0020);

        let c2 = parse_combo("Ctrl+Shift+A").expect("Ctrl+Shift+A");
        assert!(c2.modifiers.contains(XxModifiers::Ctrl));
        assert!(c2.modifiers.contains(XxModifiers::Shift));
        assert_eq!(c2.keysym, u32::from(b'a'));

        assert!(parse_combo("").is_none());
        assert!(parse_combo("Super+").is_none());
        assert!(parse_combo("Super+A+B").is_none());
    }
}
