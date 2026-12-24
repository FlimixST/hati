use std::cell::RefCell;
use std::ffi::c_void;
use std::rc::Rc;

use mlua::{Function, Lua, MultiValue, RegistryKey, Result as LuaResult, Table, Value};
use mani::gpu::SurfaceTarget;
use mani::ui::{UiDrawList, UiLayer};

use crate::gpu::{Compositor, CompositorError, LayerHook, SceneManager, UiAssets};
use crate::platform::{
    AnchorRect, Anchors, CapturedImage, CursorShape, HotkeyEvent, InputMode, Keyboard, Layer,
    Margins, Modifiers, PopupAlign, Position, WaylandConnection, WindowEvent, WindowKind,
    WindowOptions, WmSnapshot,
};
use crate::runtime::vm;
use crate::ui::WindowId;
use crate::ui::draw_bindings;
use crate::ui::layout::LayoutEngine;

pub const WINDOWS_MAX: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PopupInfo {
    pub parent: usize,
    pub alignment: PopupAlign,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PopupRequest {
    Show(AnchorRect),
    Hide,
}

/// GPU preview texture acquired from a Wayland capture slot.
pub struct PreviewTexture {
    pub view: wgpu::TextureView,
    pub width: u32,
    pub height: u32,
    pub force_opaque: bool,
}

#[derive(Debug, Clone)]
pub enum HotkeyTrigger {
    KeyCombo(String),
    Keysym(u32),
    Button(u32),
}

#[derive(Debug, Clone)]
pub struct XxHotkeySpec {
    pub trigger: HotkeyTrigger,
    pub modifiers: Modifiers,
    pub description: String,
    pub app_id: String,
}

#[derive(Debug, Clone)]
pub struct GlobalShortcutSpec {
    pub id: String,
    pub app_id: String,
    pub description: String,
    pub trigger_description: String,
}

/// Deferred UI commands queued by Luau for the platform event loop to execute.
#[derive(Debug, Clone)]
pub enum UiCommand {
    WindowCreated {
        index: usize,
        options: WindowOptions,
        popup: Option<PopupInfo>,
    },
    WindowConfigured {
        index: usize,
        options: WindowOptions,
    },
    WindowDeleted {
        index: usize,
    },
    WindowStartMove {
        index: usize,
    },
    PopupShow {
        index: usize,
        anchor: AnchorRect,
    },
    PopupHide {
        index: usize,
    },
    SetCursor(CursorShape),
}

/// Bridge implemented by the platform host for synchronous Wayland queries and actions.
pub trait PlatformBridge {
    fn wayland_display_ptr(&self) -> Option<*mut c_void> {
        None
    }

    fn clipboard_get(&mut self) -> Option<String> {
        None
    }

    fn clipboard_set_text(&mut self, _text: &str) -> bool {
        false
    }

    fn clipboard_set_png(&mut self, _png_bytes: &[u8]) -> bool {
        false
    }

    fn capture_output_rgba(&mut self, _output_name: &str) -> Result<CapturedImage, String> {
        Err("wayland unavailable".to_string())
    }

    fn wm_available(&self) -> bool {
        false
    }

    fn wm_state(&self) -> WmSnapshot {
        WmSnapshot::default()
    }

    fn wm_focus_workspace(&mut self, _target: &str) -> bool {
        false
    }

    fn wm_focus_window(&mut self, _id: u32) -> bool {
        false
    }

    fn wm_close_window(&mut self, _id: u32) -> bool {
        false
    }

    fn capture_available(&self) -> bool {
        false
    }

    fn capture_start(&mut self, _max_dim: u32, _device: Option<&mani::gpu::Device>) -> u32 {
        0
    }

    fn capture_stop(&mut self) {}

    fn capture_refresh(&mut self, _max_dim: u32, _device: Option<&mani::gpu::Device>) -> u32 {
        0
    }

    fn capture_revision(&self) -> u64 {
        0
    }

    fn capture_acquire_preview(
        &mut self,
        _win_id: &str,
        _app_id: &str,
        _title: &str,
        _device: &mani::gpu::Device,
        _window_index: Option<usize>,
    ) -> Option<PreviewTexture> {
        None
    }

    fn hotkeys_ready(&self) -> bool {
        false
    }

    fn hotkeys_protocols(&self) -> (bool, bool) {
        (false, false)
    }

    fn hotkeys_bind_xx(&mut self, _spec: XxHotkeySpec) -> Result<u32, String> {
        Err("WaylandUnavailable".to_string())
    }

    fn hotkeys_bind_shortcut(&mut self, _spec: GlobalShortcutSpec) -> Result<u32, String> {
        Err("WaylandUnavailable".to_string())
    }

    fn hotkeys_unbind(&mut self, _id: u32) -> bool {
        false
    }

    fn hotkeys_drain_events(&mut self) -> Vec<HotkeyEvent> {
        Vec::new()
    }
}

pub struct UiWindow {
    pub active: bool,
    pub generation: u16,
    pub surface: Option<*mut c_void>,
    pub options: WindowOptions,
    pub scale_num: u32,
    pub popup: Option<PopupInfo>,
    pub width: u32,
    pub height: u32,
    pub dirty: bool,
    pub options_dirty: bool,
    pub pointer_down: bool,
    pub draw_list: Option<UiDrawList>,
    pub surface_target: Option<SurfaceTarget>,
    pub backdrop: Option<LayerHook>,
    pub backdrop_scene: Option<u32>,
    pub on_press: Option<RegistryKey>,
    pub on_release: Option<RegistryKey>,
    pub on_move: Option<RegistryKey>,
    pub on_leave: Option<RegistryKey>,
    pub on_drag: Option<RegistryKey>,
    pub on_scroll: Option<RegistryKey>,
    pub on_key: Option<RegistryKey>,
    pub on_dismiss: Option<RegistryKey>,
    pub on_close: Option<RegistryKey>,
    pub on_frame: Option<RegistryKey>,
    pub on_resize: Option<RegistryKey>,
    pub on_scale: Option<RegistryKey>,
}

impl UiWindow {
    fn inactive(generation: u16) -> Self {
        Self {
            active: false,
            generation,
            surface: None,
            options: WindowOptions::default(),
            scale_num: 120,
            popup: None,
            width: 0,
            height: 0,
            dirty: false,
            options_dirty: false,
            pointer_down: false,
            draw_list: None,
            surface_target: None,
            backdrop: None,
            backdrop_scene: None,
            on_press: None,
            on_release: None,
            on_move: None,
            on_leave: None,
            on_drag: None,
            on_scroll: None,
            on_key: None,
            on_dismiss: None,
            on_close: None,
            on_frame: None,
            on_resize: None,
            on_scale: None,
        }
    }

    pub fn close(&mut self) {
        self.backdrop = None;
        self.backdrop_scene = None;
        self.surface_target = None;
        self.draw_list = None;
        self.surface = None;
        self.width = 0;
        self.height = 0;
        self.dirty = false;
        self.pointer_down = false;
        self.clear_callbacks();
    }

    fn clear_callbacks(&mut self) {
        self.on_press = None;
        self.on_release = None;
        self.on_move = None;
        self.on_leave = None;
        self.on_drag = None;
        self.on_scroll = None;
        self.on_key = None;
        self.on_dismiss = None;
        self.on_close = None;
        self.on_frame = None;
        self.on_resize = None;
        self.on_scale = None;
    }

    pub fn scale_factor(&self) -> f32 {
        (self.scale_num as f32) / 120.0
    }
}

pub struct WindowManager {
    pub assets: Rc<RefCell<UiAssets>>,
    pub compositor: Rc<RefCell<Compositor>>,
    pub scenes: Rc<RefCell<SceneManager>>,
    pub wayland: Option<Rc<RefCell<WaylandConnection>>>,
    pub wayland_display: Option<*mut c_void>,
    pub bridge: Option<Box<dyn PlatformBridge>>,
    pub windows: Vec<UiWindow>,
    pub count: usize,
    pub pending_popups: Vec<Option<PopupRequest>>,
    pub pending_moves: Vec<bool>,
    pub pending_cursor: Option<CursorShape>,
    pub commands: Vec<UiCommand>,
    pub on_outputs_changed: Option<RegistryKey>,
    pub on_wl_wm_changed: Option<RegistryKey>,
    pub on_wl_capture_changed: Option<RegistryKey>,
    pub on_wl_hotkeys_event: Option<RegistryKey>,
    pub on_images_ready: Option<RegistryKey>,
    pub pointer: Option<Position>,
    pub window_dirty: bool,
    pub svg_atlas_reset: bool,
    pub scale_num: u32,
    pub outputs: Vec<String>,
    pub output_scales: Vec<u32>,
    pub offscreen_dl: Option<UiDrawList>,
    pub offscreen_scale: f32,
    layout: LayoutEngine,
}

impl WindowManager {
    pub fn new(
        assets: Rc<RefCell<UiAssets>>,
        compositor: Rc<RefCell<Compositor>>,
        scenes: Rc<RefCell<SceneManager>>,
        wayland: Option<Rc<RefCell<WaylandConnection>>>,
        scale_num: u32,
    ) -> Self {
        let mut windows = Vec::with_capacity(WINDOWS_MAX);
        for _ in 0..WINDOWS_MAX {
            windows.push(UiWindow::inactive(1));
        }
        Self {
            assets,
            compositor,
            scenes,
            wayland,
            wayland_display: None,
            bridge: None,
            windows,
            count: 0,
            pending_popups: vec![None; WINDOWS_MAX],
            pending_moves: vec![false; WINDOWS_MAX],
            pending_cursor: None,
            commands: Vec::new(),
            on_outputs_changed: None,
            on_wl_wm_changed: None,
            on_wl_capture_changed: None,
            on_wl_hotkeys_event: None,
            on_images_ready: None,
            pointer: None,
            window_dirty: false,
            svg_atlas_reset: false,
            scale_num: if scale_num == 0 { 120 } else { scale_num },
            outputs: Vec::new(),
            output_scales: Vec::new(),
            offscreen_dl: None,
            offscreen_scale: 1.0,
            layout: LayoutEngine::new(),
        }
    }

    pub fn set_bridge(&mut self, bridge: Box<dyn PlatformBridge>) {
        self.wayland_display = bridge.wayland_display_ptr();
        self.bridge = Some(bridge);
    }

    pub fn set_wayland_display(&mut self, display: Option<*mut c_void>) {
        self.wayland_display = display;
    }

    pub fn set_window_surface(&mut self, index: usize, surface: Option<*mut c_void>) {
        if let Some(win) = self.windows.get_mut(index) {
            win.surface = surface;
            if surface.is_none() {
                win.surface_target = None;
            }
        }
    }

    pub fn has_wayland_display(&self) -> bool {
        self.wayland_display.is_some()
            || self
                .bridge
                .as_ref()
                .is_some_and(|b| b.wayland_display_ptr().is_some())
    }

    pub fn wake(&self) {
        self.assets.borrow().waker().wake();
    }

    pub fn drain_commands(&mut self) -> Vec<UiCommand> {
        std::mem::take(&mut self.commands)
    }

    pub fn shutdown(&mut self) {
        self.offscreen_dl = None;
        self.on_outputs_changed = None;
        self.on_wl_wm_changed = None;
        self.on_wl_capture_changed = None;
        self.on_wl_hotkeys_event = None;
        self.on_images_ready = None;
        for win in &mut self.windows {
            if win.active {
                win.close();
                win.active = false;
            }
        }
        self.count = 0;
        self.commands.clear();
    }

    pub fn resolve(&self, id: WindowId) -> Option<&UiWindow> {
        let win = self.windows.get(id.index as usize)?;
        if !win.active || win.generation != id.generation {
            return None;
        }
        Some(win)
    }

    pub fn resolve_mut(&mut self, id: WindowId) -> Option<&mut UiWindow> {
        let win = self.windows.get_mut(id.index as usize)?;
        if !win.active || win.generation != id.generation {
            return None;
        }
        Some(win)
    }

    pub fn resolve_raw_mut(&mut self, raw: i32) -> Option<&mut UiWindow> {
        let id = WindowId::decode(raw)?;
        self.resolve_mut(id)
    }

    pub fn set_outputs(&mut self, names: &[String], scales: &[u32]) {
        self.outputs = names.to_vec();
        self.output_scales = scales.to_vec();
    }

    pub fn scale_for_output(&self, name: &str) -> u32 {
        if name.is_empty() {
            return self.scale_num;
        }
        for (i, out_name) in self.outputs.iter().enumerate() {
            if out_name == name {
                let sc = self.output_scales.get(i).copied().unwrap_or(0);
                return if sc != 0 { sc } else { self.scale_num };
            }
        }
        self.scale_num
    }

    pub fn has_output(&self, name: &str) -> bool {
        self.outputs.iter().any(|n| n == name)
    }

    pub fn delete_window(&mut self, index: usize) {
        if index >= self.count || !self.windows[index].active {
            return;
        }
        let next_gen = next_generation(self.windows[index].generation);
        self.windows[index].close();
        self.windows[index] = UiWindow::inactive(next_gen);
        self.pending_moves[index] = false;
        self.pending_popups[index] = None;
        self.commands.push(UiCommand::WindowDeleted { index });

        for child_idx in 0..self.count {
            if child_idx == index || !self.windows[child_idx].active {
                continue;
            }
            if let Some(info) = self.windows[child_idx].popup
                && info.parent == index
            {
                let child_gen = next_generation(self.windows[child_idx].generation);
                self.windows[child_idx].close();
                self.windows[child_idx] = UiWindow::inactive(child_gen);
                self.pending_moves[child_idx] = false;
                self.pending_popups[child_idx] = None;
                self.commands
                    .push(UiCommand::WindowDeleted { index: child_idx });
            }
        }
        self.window_dirty = true;
        self.wake();
    }

    pub fn take_popup(&mut self, index: usize) -> Option<PopupRequest> {
        self.pending_popups.get_mut(index)?.take()
    }

    pub fn take_move(&mut self, index: usize) -> bool {
        let Some(slot) = self.pending_moves.get_mut(index) else {
            return false;
        };
        std::mem::take(slot)
    }

    pub fn has_frame_callback(&self, index: usize) -> bool {
        self.windows
            .get(index)
            .is_some_and(|w| w.active && w.on_frame.is_some())
    }

    pub fn has_backdrop(&self, index: usize) -> bool {
        self.windows.get(index).is_some_and(|w| {
            if !w.active {
                return false;
            }
            if w.backdrop.is_some() {
                return true;
            }
            w.backdrop_scene
                .is_some_and(|id| self.scenes.borrow().backdrop_is_active(id))
        })
    }

    pub fn needs_paint(&self, index: usize) -> bool {
        self.windows.get(index).is_some_and(|w| {
            if !w.active {
                return false;
            }
            if w.dirty || w.backdrop.is_some() {
                return true;
            }
            w.backdrop_scene
                .is_some_and(|id| self.scenes.borrow().backdrop_is_active(id))
        })
    }

    /// Renders a window's draw list to its Wayland presentation surface.
    ///
    /// # Safety
    /// The window's stored Wayland display and surface pointers must be valid.
    pub unsafe fn render_gpu(
        &mut self,
        index: usize,
        pixel_w: u32,
        pixel_h: u32,
        now_s: f64,
        frame_id: u64,
    ) -> Result<(), CompositorError> {
        if index >= self.count {
            return Ok(());
        }
        let display = self
            .wayland_display
            .or_else(|| self.bridge.as_ref().and_then(|b| b.wayland_display_ptr()))
            .ok_or_else(|| CompositorError::LayerHook("wayland unavailable".to_string()))?;

        let win = &mut self.windows[index];
        if !win.active {
            return Ok(());
        }
        let surface = win
            .surface
            .ok_or_else(|| CompositorError::LayerHook("window surface not ready".to_string()))?;

        let w = pixel_w.max(1);
        let h = pixel_h.max(1);
        win.width = w;
        win.height = h;

        let Some(dl) = win.draw_list.as_ref() else {
            return Ok(());
        };

        let assets = self.assets.borrow();
        let ui_layer = UiLayer {
            draw_list: dl,
            fonts: assets.fonts.as_ref(),
            svgs: assets.svgs.as_ref(),
        };

        let mut comp = self.compositor.borrow_mut();
        // SAFETY: Caller guarantees Wayland display and surface stay valid.
        let target = unsafe {
            comp.ensure_surface(&mut win.surface_target, display, surface, w, h)?
        };
        if let Some(scene_id) = win.backdrop_scene {
            let scenes_rc = Rc::clone(&self.scenes);
            let mut hook = LayerHook {
                encode: Box::new(move |dev, encoder, back_view, bw, bh, premul| {
                    scenes_rc.borrow_mut().present_backdrop(
                        scene_id,
                        dev,
                        encoder,
                        back_view,
                        [bw, bh],
                        premul,
                        now_s,
                        frame_id,
                    )
                }),
            };
            comp.render_ui(target, ui_layer, Some(&mut hook))?;
        } else {
            comp.render_ui(target, ui_layer, win.backdrop.as_mut())?;
        }
        win.dirty = false;
        Ok(())
    }

    pub fn create_native_table(this: Rc<RefCell<Self>>, lua: &Lua) -> LuaResult<Table> {
        let tbl = lua.create_table()?;

        macro_rules! bind {
            ($name:expr, $f:expr) => {{
                let mgr = Rc::clone(&this);
                tbl.set(
                    $name,
                    lua.create_function(move |lua, args: MultiValue| $f(&mgr, lua, args))?,
                )?;
            }};
        }

        bind!("window", lua_new_window);
        bind!("margin", lua_window_margin);
        bind!("window_configure", lua_window_configure);
        bind!("window_scene", lua_window_scene);
        bind!("window_start_move", lua_window_start_move);
        bind!("popup_show", lua_popup_show);
        bind!("popup_hide", lua_popup_hide);
        bind!("pointer", lua_pointer);
        bind!("set_cursor", lua_set_cursor);
        bind!("outputs", lua_outputs);
        bind!("on_outputs_changed", lua_on_outputs_changed);
        bind!("clipboard_get", lua_clipboard_get);
        bind!("clipboard_set", lua_clipboard_set);
        bind!("window_on", lua_window_on);
        bind!("window_remove", lua_window_remove);
        bind!("wl_wm_available", lua_wl_wm_available);
        bind!("wl_wm_state", lua_wl_wm_state);
        bind!("wl_wm_on_change", lua_wl_wm_on_change);
        bind!("wl_wm_focus_workspace", lua_wl_wm_focus_workspace);
        bind!("wl_wm_focus_window", lua_wl_wm_focus_window);
        bind!("wl_wm_close_window", lua_wl_wm_close_window);
        bind!("wl_capture_available", lua_wl_capture_available);
        bind!("wl_capture_start", lua_wl_capture_start);
        bind!("wl_capture_stop", lua_wl_capture_stop);
        bind!("wl_capture_refresh", lua_wl_capture_refresh);
        bind!("wl_capture_revision", lua_wl_capture_revision);
        bind!("wl_capture_on_change", lua_wl_capture_on_change);
        bind!("wl_hotkeys_ready", lua_wl_hotkeys_ready);
        bind!("wl_hotkeys_protocols", lua_wl_hotkeys_protocols);
        bind!("wl_hotkeys_bind_xx", lua_wl_hotkeys_bind_xx);
        bind!("wl_hotkeys_bind_shortcut", lua_wl_hotkeys_bind_shortcut);
        bind!("wl_hotkeys_unbind", lua_wl_hotkeys_unbind);
        bind!("wl_hotkeys_on_event", lua_wl_hotkeys_on_event);
        bind!("ui_on_images_ready", lua_ui_on_images_ready);

        draw_bindings::register_draw_bindings(Rc::clone(&this), lua, &tbl)?;

        {
            let mgr = Rc::clone(&this);
            tbl.set(
                "yoga_layout",
                lua.create_function(move |lua, args: MultiValue| {
                    let mut it = args.into_iter();
                    let root = it.next().unwrap_or(Value::Nil);
                    let avail_w = match it.next() {
                        Some(Value::Number(n)) => Some(n as f32),
                        Some(Value::Integer(i)) => Some(i as f32),
                        _ => None,
                    };
                    let avail_h = match it.next() {
                        Some(Value::Number(n)) => Some(n as f32),
                        Some(Value::Integer(i)) => Some(i as f32),
                        _ => None,
                    };
                    let assets_rc = Rc::clone(&mgr.borrow().assets);
                    let mut assets = assets_rc.borrow_mut();
                    mgr.borrow_mut()
                        .layout
                        .layout_tree(&mut assets, lua, root, avail_w, avail_h)
                })?,
            )?;
        }

        Ok(tbl)
    }

    // Event dispatchers below always release the RefCell borrow before invoking Luau.

    pub fn dispatch_window_event(this: &Rc<RefCell<Self>>, lua: &Lua, event: WindowEvent) {
        match event {
            WindowEvent::Button {
                window_id,
                button,
                down,
                position,
            } => {
                {
                    let mut mgr = this.borrow_mut();
                    mgr.pointer = Some(position);
                    if button == 0x110
                        && let Some(win) = mgr.windows.get_mut(window_id)
                    {
                        win.pointer_down = down;
                    }
                }
                if down {
                    Self::on_press(this, lua, window_id, button, position);
                } else {
                    Self::on_release(this, lua, window_id, button, position);
                }
            }
            WindowEvent::Motion {
                window_id,
                position,
            } => {
                let dragging = {
                    let mut mgr = this.borrow_mut();
                    mgr.pointer = position;
                    if position.is_none() {
                        if let Some(win) = mgr.windows.get_mut(window_id) {
                            win.pointer_down = false;
                        }
                        false
                    } else {
                        mgr.windows
                            .get(window_id)
                            .is_some_and(|w| w.pointer_down)
                    }
                };
                match position {
                    Some(pos) => {
                        Self::on_move(this, lua, window_id, pos);
                        if dragging {
                            Self::on_drag(this, lua, window_id, pos);
                        }
                    }
                    None => Self::on_leave(this, lua, window_id),
                }
            }
            WindowEvent::Scroll {
                window_id,
                position,
                dy,
                dx,
            } => {
                this.borrow_mut().pointer = Some(position);
                Self::on_scroll(this, lua, window_id, dy, dx);
            }
            WindowEvent::Key {
                window_id,
                name,
                text,
                mods,
            } => Self::on_key(this, lua, window_id, &name, &text, mods),
            WindowEvent::KeyboardLeave { .. } => {}
            WindowEvent::Resize {
                window_id,
                width,
                height,
            } => Self::on_resize(this, lua, window_id, width, height),
            WindowEvent::Scale {
                window_id,
                scale_num,
            } => Self::on_scale(this, lua, window_id, scale_num),
            WindowEvent::PopupDone { window_id } => Self::on_dismiss(this, lua, window_id),
            WindowEvent::Closed { window_id } => Self::on_close(this, lua, window_id),
        }
    }

    pub fn notify_outputs_changed(this: &Rc<RefCell<Self>>, lua: &Lua) {
        let (func, outputs) = {
            let mgr = this.borrow();
            let Some(key) = mgr.on_outputs_changed.as_ref() else {
                return;
            };
            let Ok(f) = lua.registry_value::<Function>(key) else {
                return;
            };
            (f, mgr.outputs.clone())
        };
        if let Ok(tbl) = lua.create_table_with_capacity(outputs.len(), 0) {
            for (i, name) in outputs.iter().enumerate() {
                let _ = tbl.raw_set(i + 1, name.as_str());
            }
            if let Err(err) = func.call::<()>(tbl) {
                log::error!("outputs_changed: {err}");
            }
        }
    }

    pub fn notify_wl_wm_changed(this: &Rc<RefCell<Self>>, lua: &Lua) {
        let func = {
            let mgr = this.borrow();
            mgr.on_wl_wm_changed
                .as_ref()
                .and_then(|k| lua.registry_value::<Function>(k).ok())
        };
        if let Some(f) = func
            && let Err(err) = f.call::<()>(())
        {
            log::error!("wl_wm_changed: {err}");
        }
    }

    pub fn notify_wl_capture_changed(this: &Rc<RefCell<Self>>, lua: &Lua) {
        let func = {
            let mgr = this.borrow();
            mgr.on_wl_capture_changed
                .as_ref()
                .and_then(|k| lua.registry_value::<Function>(k).ok())
        };
        if let Some(f) = func
            && let Err(err) = f.call::<()>(())
        {
            log::error!("wl_capture_changed: {err}");
        }
    }

    pub fn pump_hotkeys(this: &Rc<RefCell<Self>>, lua: &Lua) {
        let (events, func) = {
            let mut mgr = this.borrow_mut();
            let events = mgr
                .bridge
                .as_mut()
                .map(|b| b.hotkeys_drain_events())
                .unwrap_or_default();
            if events.is_empty() {
                return;
            }
            let func = mgr
                .on_wl_hotkeys_event
                .as_ref()
                .and_then(|k| lua.registry_value::<Function>(k).ok());
            (events, func)
        };
        let Some(f) = func else {
            return;
        };
        for ev in events {
            let reason = if ev.reason.is_empty() {
                Value::Nil
            } else {
                match lua.create_string(&ev.reason) {
                    Ok(s) => Value::String(s),
                    Err(_) => Value::Nil,
                }
            };
            let message = if ev.message.is_empty() {
                Value::Nil
            } else {
                match lua.create_string(&ev.message) {
                    Ok(s) => Value::String(s),
                    Err(_) => Value::Nil,
                }
            };
            if let Err(err) = f.call::<()>((ev.id as i32, ev.kind.as_str(), reason, message)) {
                log::error!("wl_hotkeys_event: {err}");
            }
        }
    }

    pub fn pump_images(this: &Rc<RefCell<Self>>, lua: &Lua) {
        let (changed, func) = {
            let mgr = this.borrow();
            let mut comp = mgr.compositor.borrow_mut();
            let dev = comp.ensure_device().ok();
            let changed = mgr.assets.borrow_mut().pump_images(dev);
            if !changed {
                return;
            }
            let func = mgr
                .on_images_ready
                .as_ref()
                .and_then(|k| lua.registry_value::<Function>(k).ok());
            (changed, func)
        };
        if changed
            && let Some(f) = func
            && let Err(err) = f.call::<()>(())
        {
            log::error!("images_ready: {err}");
        }
    }

    pub fn on_press(
        this: &Rc<RefCell<Self>>,
        lua: &Lua,
        index: usize,
        button: u32,
        pos: Position,
    ) {
        let func = take_window_fn(this, lua, index, |w| w.on_press.as_ref());
        if let Some(f) = func
            && let Err(err) = f.call::<()>((pos.x, pos.y, button_name(button)))
        {
            log::error!("window.press: {err}");
        }
    }

    pub fn on_release(
        this: &Rc<RefCell<Self>>,
        lua: &Lua,
        index: usize,
        button: u32,
        pos: Position,
    ) {
        let func = take_window_fn(this, lua, index, |w| w.on_release.as_ref());
        if let Some(f) = func
            && let Err(err) = f.call::<()>((pos.x, pos.y, button_name(button)))
        {
            log::error!("window.release: {err}");
        }
    }

    pub fn on_move(this: &Rc<RefCell<Self>>, lua: &Lua, index: usize, pos: Position) {
        let func = take_window_fn(this, lua, index, |w| w.on_move.as_ref());
        if let Some(f) = func
            && let Err(err) = f.call::<()>((pos.x, pos.y))
        {
            log::error!("window.move: {err}");
        }
    }

    pub fn on_leave(this: &Rc<RefCell<Self>>, lua: &Lua, index: usize) {
        let func = take_window_fn(this, lua, index, |w| w.on_leave.as_ref());
        if let Some(f) = func
            && let Err(err) = f.call::<()>(())
        {
            log::error!("window.leave: {err}");
        }
    }

    pub fn on_drag(this: &Rc<RefCell<Self>>, lua: &Lua, index: usize, pos: Position) {
        let func = take_window_fn(this, lua, index, |w| w.on_drag.as_ref());
        if let Some(f) = func
            && let Err(err) = f.call::<()>((pos.x, pos.y))
        {
            log::error!("window.drag: {err}");
        }
    }

    pub fn on_scroll(this: &Rc<RefCell<Self>>, lua: &Lua, index: usize, dy: f64, dx: f64) {
        let func = take_window_fn(this, lua, index, |w| w.on_scroll.as_ref());
        if let Some(f) = func
            && let Err(err) = f.call::<()>((dy, dx))
        {
            log::error!("window.scroll: {err}");
        }
    }

    pub fn on_key(
        this: &Rc<RefCell<Self>>,
        lua: &Lua,
        index: usize,
        name: &str,
        text: &str,
        mods: Modifiers,
    ) {
        let func = take_window_fn(this, lua, index, |w| w.on_key.as_ref());
        let Some(f) = func else {
            return;
        };
        if let Ok(mod_tbl) = lua.create_table_with_capacity(0, 4) {
            let _ = mod_tbl.raw_set("shift", mods.shift);
            let _ = mod_tbl.raw_set("ctrl", mods.ctrl);
            let _ = mod_tbl.raw_set("alt", mods.alt);
            let _ = mod_tbl.raw_set("super", mods.super_key);
            if let Err(err) = f.call::<()>((name, text, mod_tbl)) {
                log::error!("window.key: {err}");
            }
        }
    }

    pub fn on_resize(this: &Rc<RefCell<Self>>, lua: &Lua, index: usize, width: i32, height: i32) {
        let func = take_window_fn(this, lua, index, |w| w.on_resize.as_ref());
        if let Some(f) = func
            && let Err(err) = f.call::<()>((f64::from(width), f64::from(height)))
        {
            log::error!("window.resize: {err}");
        }
    }

    pub fn on_scale(this: &Rc<RefCell<Self>>, lua: &Lua, index: usize, scale_num: u32) {
        let func = {
            let mut mgr = this.borrow_mut();
            let Some(win) = mgr.windows.get_mut(index) else {
                return;
            };
            if !win.active || scale_num == 0 || win.scale_num == scale_num {
                return;
            }
            win.scale_num = scale_num;
            win.dirty = true;
            win.on_scale
                .as_ref()
                .and_then(|k| lua.registry_value::<Function>(k).ok())
        };
        if let Some(f) = func
            && let Err(err) = f.call::<()>(f64::from(scale_num) / 120.0)
        {
            log::error!("window.scale: {err}");
        }
    }

    pub fn on_frame(this: &Rc<RefCell<Self>>, lua: &Lua, index: usize, seconds: f64) {
        let func = take_window_fn(this, lua, index, |w| w.on_frame.as_ref());
        if let Some(f) = func
            && let Err(err) = f.call::<()>(seconds)
        {
            log::error!("window.frame: {err}");
        }
    }

    pub fn on_dismiss(this: &Rc<RefCell<Self>>, lua: &Lua, index: usize) {
        let func = take_window_fn(this, lua, index, |w| w.on_dismiss.as_ref());
        if let Some(f) = func
            && let Err(err) = f.call::<()>(())
        {
            log::error!("window.dismiss: {err}");
        }
    }

    pub fn on_close(this: &Rc<RefCell<Self>>, lua: &Lua, index: usize) {
        let func = take_window_fn(this, lua, index, |w| w.on_close.as_ref());
        if let Some(f) = func
            && let Err(err) = f.call::<()>(())
        {
            log::error!("window.close: {err}");
        }
    }
}

fn take_window_fn(
    this: &Rc<RefCell<WindowManager>>,
    lua: &Lua,
    index: usize,
    select: impl FnOnce(&UiWindow) -> Option<&RegistryKey>,
) -> Option<Function> {
    let mgr = this.borrow();
    let win = mgr.windows.get(index)?;
    if !win.active {
        return None;
    }
    let key = select(win)?;
    lua.registry_value::<Function>(key).ok()
}

fn next_generation(generation: u16) -> u16 {
    let bumped = generation.wrapping_add(1);
    if bumped == 0 { 1 } else { bumped }
}

fn button_name(code: u32) -> &'static str {
    match code {
        0x110 => "left",
        0x111 => "right",
        0x112 => "middle",
        0x113 => "back",
        0x114 => "forward",
        _ => "other",
    }
}

fn ok_bool(v: bool) -> LuaResult<MultiValue> {
    Ok(MultiValue::from_vec(vec![Value::Boolean(v)]))
}

fn arg_i32(args: &[Value], idx: usize, min: i32, max: i32) -> Option<i32> {
    let v = match args.get(idx)? {
        Value::Integer(i) => *i as f64,
        Value::Number(n) if n.is_finite() => *n,
        _ => return None,
    };
    if v.fract() != 0.0 || v < f64::from(min) || v > f64::from(max) {
        return None;
    }
    Some(v as i32)
}

fn arg_num(args: &[Value], idx: usize) -> Option<f64> {
    match args.get(idx)? {
        Value::Number(n) if n.is_finite() => Some(*n),
        Value::Integer(i) => Some(*i as f64),
        _ => None,
    }
}

fn arg_str(args: &[Value], idx: usize) -> Option<String> {
    match args.get(idx)? {
        Value::String(s) => s.to_str().ok().map(|s| s.to_string()),
        _ => None,
    }
}

fn tbl_str(tbl: &Table, key: &str) -> Option<String> {
    match tbl.raw_get::<Value>(key) {
        Ok(Value::String(s)) => s.to_str().ok().map(|s| s.to_string()),
        _ => None,
    }
}

fn tbl_bool(tbl: &Table, key: &str) -> Option<bool> {
    match tbl.raw_get::<Value>(key) {
        Ok(Value::Boolean(b)) => Some(b),
        _ => None,
    }
}

fn tbl_num(tbl: &Table, key: &str) -> Option<f64> {
    match tbl.raw_get::<Value>(key) {
        Ok(Value::Number(n)) if n.is_finite() => Some(n),
        Ok(Value::Integer(i)) => Some(i as f64),
        _ => None,
    }
}

fn tbl_i32(tbl: &Table, key: &str, min: i32, max: i32) -> Option<i32> {
    let v = tbl_num(tbl, key)?;
    if v.fract() != 0.0 || v < f64::from(min) || v > f64::from(max) {
        return None;
    }
    Some(v as i32)
}

fn read_hook(lua: &Lua, tbl: &Table, key: &str) -> LuaResult<Option<RegistryKey>> {
    match tbl.raw_get::<Value>(key)? {
        Value::Function(f) => Ok(Some(lua.create_registry_value(f)?)),
        _ => Ok(None),
    }
}

fn parse_layer(s: &str) -> Option<Layer> {
    match s {
        "background" => Some(Layer::Background),
        "bottom" => Some(Layer::Bottom),
        "top" => Some(Layer::Top),
        "overlay" => Some(Layer::Overlay),
        _ => None,
    }
}

fn parse_keyboard(s: &str) -> Option<Keyboard> {
    match s {
        "none" => Some(Keyboard::None),
        "on_demand" => Some(Keyboard::OnDemand),
        "exclusive" => Some(Keyboard::Exclusive),
        _ => None,
    }
}

fn parse_input_mode(s: &str) -> Option<InputMode> {
    match s {
        "full" | "normal" => Some(InputMode::Full),
        "none" | "passthrough" => Some(InputMode::None),
        _ => None,
    }
}

fn read_anchors(tbl: &Table) -> Result<Anchors, &'static str> {
    let mut anchors = Anchors::default();
    let count = tbl.raw_len();
    for i in 1..=count {
        let Ok(Value::String(s)) = tbl.raw_get::<Value>(i) else {
            return Err("InvalidWindowAnchor");
        };
        let Ok(name) = s.to_str() else {
            return Err("InvalidWindowAnchor");
        };
        match name.as_ref() {
            "top" => anchors.top = true,
            "bottom" => anchors.bottom = true,
            "left" => anchors.left = true,
            "right" => anchors.right = true,
            _ => return Err("InvalidWindowAnchor"),
        }
    }
    Ok(anchors)
}

fn read_margins(tbl: &Table) -> Result<Margins, &'static str> {
    Ok(Margins {
        top: margin_field(tbl, "top")?,
        right: margin_field(tbl, "right")?,
        bottom: margin_field(tbl, "bottom")?,
        left: margin_field(tbl, "left")?,
    })
}

fn margin_field(tbl: &Table, key: &str) -> Result<i32, &'static str> {
    match tbl.raw_get::<Value>(key) {
        Ok(Value::Nil) | Err(_) => Ok(0),
        Ok(Value::Integer(i)) if (-32768..=32768).contains(&i) => Ok(i),
        Ok(Value::Number(n)) if n.is_finite() && n.fract() == 0.0 && (-32768.0..=32768.0).contains(&n) => {
            Ok(n as i32)
        }
        _ => Err("InvalidWindowMargin"),
    }
}

fn read_window_options(
    mgr: &WindowManager,
    tbl: &Table,
) -> Result<WindowOptions, &'static str> {
    let mut opts = WindowOptions::default();

    if let Some(s) = tbl_str(tbl, "kind") {
        match s.as_str() {
            "layer" => opts.kind = WindowKind::Layer,
            "toplevel" => opts.kind = WindowKind::Toplevel,
            _ => return Err("InvalidWindowKind"),
        }
    }
    if let Some(s) = tbl_str(tbl, "layer") {
        opts.layer = parse_layer(&s).ok_or("InvalidWindowLayer")?;
    }
    if let Ok(Value::Table(a)) = tbl.raw_get::<Value>("anchor") {
        opts.anchor = read_anchors(&a)?;
    }
    if let Ok(Value::Table(m)) = tbl.raw_get::<Value>("margin") {
        opts.margins = read_margins(&m)?;
    }
    opts.width = tbl_i32(tbl, "width", 0, 32768).unwrap_or(0) as u32;
    opts.height = tbl_i32(tbl, "height", 0, 32768).unwrap_or(0) as u32;
    opts.min_width = tbl_i32(tbl, "min_width", 0, 32768).unwrap_or(0);
    opts.min_height = tbl_i32(tbl, "min_height", 0, 32768).unwrap_or(0);
    opts.max_width = tbl_i32(tbl, "max_width", 0, 32768).unwrap_or(0);
    opts.max_height = tbl_i32(tbl, "max_height", 0, 32768).unwrap_or(0);
    opts.exclusive_zone = tbl_i32(tbl, "exclusive_zone", -1, 32768).unwrap_or(0);

    if let Some(s) = tbl_str(tbl, "keyboard") {
        opts.keyboard = parse_keyboard(&s).ok_or("InvalidWindowKeyboard")?;
    }
    if let Some(s) = tbl_str(tbl, "input") {
        opts.input = parse_input_mode(&s).ok_or("InvalidWindowInput")?;
    }
    if let Some(s) = tbl_str(tbl, "namespace") {
        if s.is_empty() || s.len() >= 64 || s.contains('\0') {
            return Err("InvalidWindowNamespace");
        }
        opts.namespace = s;
    }
    if let Some(s) = tbl_str(tbl, "title") {
        if s.is_empty() || s.len() >= 128 || s.contains('\0') {
            return Err("InvalidWindowTitle");
        }
        opts.title = s;
    }
    if let Some(s) = tbl_str(tbl, "app_id") {
        if s.is_empty() || s.len() >= 64 || s.contains('\0') {
            return Err("InvalidWindowAppId");
        }
        opts.app_id = s;
    }
    if let Some(s) = tbl_str(tbl, "output") {
        if s.is_empty() || s.len() >= 64 || !mgr.has_output(&s) {
            return Err("InvalidWindowOutput");
        }
        opts.output = Some(s);
    }

    Ok(opts)
}

fn lua_new_window(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let opts_tbl = match args.first() {
        Some(Value::Table(t)) => t.clone(),
        _ => lua.create_table()?,
    };

    let mut mgr = mgr_rc.borrow_mut();
    let Some(pos) = mgr.windows.iter().position(|w| !w.active) else {
        return vm::nil_err(lua, "too many windows");
    };
    let mut options = match read_window_options(&mgr, &opts_tbl) {
        Ok(o) => o,
        Err(msg) => return vm::nil_err(lua, msg),
    };

    let mut scale_num = mgr.scale_num;
    let mut popup: Option<PopupInfo> = None;
    if tbl_bool(&opts_tbl, "popup").unwrap_or(false) {
        let Some(parent_raw) = tbl_i32(&opts_tbl, "parent", i32::MIN, i32::MAX) else {
            return vm::nil_err(lua, "expected a parent window");
        };
        let Some(parent_id) = WindowId::decode(parent_raw) else {
            return vm::nil_err(lua, "expected a live parent window");
        };
        let Some(parent_win) = mgr.resolve(parent_id) else {
            return vm::nil_err(lua, "expected a live parent window");
        };
        let alignment = match tbl_str(&opts_tbl, "align").as_deref() {
            Some("right") => PopupAlign::Right,
            _ => PopupAlign::Left,
        };
        popup = Some(PopupInfo {
            parent: parent_id.index as usize,
            alignment,
        });
        options.kind = WindowKind::Popup;
        scale_num = parent_win.scale_num;
        if options.width == 0 {
            return vm::nil_err(lua, "popups need a width");
        }
    } else if let Some(out_name) = options.output.as_deref() {
        scale_num = mgr.scale_for_output(out_name);
    }

    let lw = if options.width > 0 {
        options.width as i32
    } else {
        1920
    };
    let lh = if options.height > 0 {
        options.height as i32
    } else {
        64
    };
    let scale = f64::from(scale_num) / 120.0;
    let pw = ((f64::from(lw) * scale) as i32).max(1) as u32;
    let ph = ((f64::from(lh) * scale) as i32).max(1) as u32;
    let generation = mgr.windows[pos].generation;

    let cmd_options = options.clone();
    mgr.windows[pos] = UiWindow {
        active: true,
        generation,
        surface: None,
        options,
        scale_num,
        popup,
        width: pw,
        height: ph,
        dirty: true,
        options_dirty: false,
        pointer_down: false,
        draw_list: Some(UiDrawList::new()),
        surface_target: None,
        backdrop: None,
        backdrop_scene: None,
        on_press: read_hook(lua, &opts_tbl, "on_press")?,
        on_release: read_hook(lua, &opts_tbl, "on_release")?,
        on_move: read_hook(lua, &opts_tbl, "on_move")?,
        on_leave: read_hook(lua, &opts_tbl, "on_leave")?,
        on_drag: read_hook(lua, &opts_tbl, "on_drag")?,
        on_scroll: read_hook(lua, &opts_tbl, "on_scroll")?,
        on_key: read_hook(lua, &opts_tbl, "on_key")?,
        on_dismiss: read_hook(lua, &opts_tbl, "on_dismiss")?,
        on_close: read_hook(lua, &opts_tbl, "on_close")?,
        on_frame: read_hook(lua, &opts_tbl, "on_frame")?,
        on_resize: read_hook(lua, &opts_tbl, "on_resize")?,
        on_scale: read_hook(lua, &opts_tbl, "on_scale")?,
    };
    if pos >= mgr.count {
        mgr.count = pos + 1;
    }
    mgr.window_dirty = true;
    mgr.commands.push(UiCommand::WindowCreated {
        index: pos,
        options: cmd_options,
        popup,
    });
    mgr.wake();

    let win_id = WindowId {
        index: pos as u16,
        generation,
    };
    Ok(MultiValue::from_vec(vec![
        Value::Integer(win_id.encode()),
        Value::Number(scale),
    ]))
}

fn lua_window_remove(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let Some(raw) = arg_i32(&args, 0, i32::MIN, i32::MAX) else {
        return vm::nil_err(lua, "invalid window");
    };
    let Some(id) = WindowId::decode(raw) else {
        return vm::nil_err(lua, "invalid window");
    };
    let mut mgr = mgr_rc.borrow_mut();
    if mgr.resolve(id).is_none() {
        return vm::nil_err(lua, "invalid window");
    }
    mgr.delete_window(id.index as usize);
    ok_bool(true)
}

fn lua_window_scene(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let Some(raw) = arg_i32(&args, 0, i32::MIN, i32::MAX) else {
        return vm::nil_err(lua, "invalid window");
    };
    let Some(id) = WindowId::decode(raw) else {
        return vm::nil_err(lua, "invalid window");
    };

    let scene_opt = match args.get(1) {
        None | Some(Value::Nil) | Some(Value::Boolean(false)) => None,
        Some(_) => match arg_i32(&args, 1, 1, i32::MAX) {
            Some(sid) => Some(sid as u32),
            None => return vm::nil_err(lua, "invalid scene"),
        },
    };

    let mut mgr = mgr_rc.borrow_mut();
    let scenes_rc = Rc::clone(&mgr.scenes);
    if let Some(scene_id) = scene_opt
        && !scenes_rc.borrow().has_scene(scene_id)
    {
        return vm::nil_err(lua, "invalid scene");
    }

    let Some(win) = mgr.resolve_mut(id) else {
        return vm::nil_err(lua, "invalid window");
    };
    win.backdrop = None;
    win.backdrop_scene = scene_opt;
    win.dirty = true;
    mgr.wake();
    ok_bool(true)
}

fn lua_window_margin(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let Some(raw) = arg_i32(&args, 0, i32::MIN, i32::MAX) else {
        return vm::nil_err(lua, "invalid window");
    };
    let Some(id) = WindowId::decode(raw) else {
        return vm::nil_err(lua, "invalid window");
    };
    let (Some(top), Some(right), Some(bottom), Some(left)) = (
        arg_i32(&args, 1, -32768, 32768),
        arg_i32(&args, 2, -32768, 32768),
        arg_i32(&args, 3, -32768, 32768),
        arg_i32(&args, 4, -32768, 32768),
    ) else {
        return vm::nil_err(lua, "expected a whole margin");
    };

    let mut mgr = mgr_rc.borrow_mut();
    let Some(win) = mgr.resolve_mut(id) else {
        return vm::nil_err(lua, "invalid window");
    };
    win.options.margins = Margins {
        top,
        right,
        bottom,
        left,
    };
    win.options_dirty = true;
    let opts = win.options.clone();
    mgr.window_dirty = true;
    mgr.commands.push(UiCommand::WindowConfigured {
        index: id.index as usize,
        options: opts,
    });
    mgr.wake();
    ok_bool(true)
}

fn lua_window_configure(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let Some(raw) = arg_i32(&args, 0, i32::MIN, i32::MAX) else {
        return vm::nil_err(lua, "invalid window");
    };
    let Some(id) = WindowId::decode(raw) else {
        return vm::nil_err(lua, "invalid window");
    };
    let Some(Value::Table(opts_tbl)) = args.get(1) else {
        return vm::nil_err(lua, "expected options table");
    };

    let mut mgr = mgr_rc.borrow_mut();
    let Some(win) = mgr.resolve_mut(id) else {
        return vm::nil_err(lua, "invalid window");
    };
    let mut opts = win.options.clone();

    if let Some(v) = tbl_i32(opts_tbl, "width", 0, 32768) {
        opts.width = v as u32;
    }
    if let Some(v) = tbl_i32(opts_tbl, "height", 0, 32768) {
        opts.height = v as u32;
    }
    if let Some(v) = tbl_i32(opts_tbl, "exclusive_zone", -1, 32768) {
        opts.exclusive_zone = v;
    }
    if let Some(s) = tbl_str(opts_tbl, "keyboard") {
        let Some(kb) = parse_keyboard(&s) else {
            return vm::nil_err(lua, "InvalidWindowKeyboard");
        };
        opts.keyboard = kb;
    }
    if let Some(s) = tbl_str(opts_tbl, "input") {
        let Some(inp) = parse_input_mode(&s) else {
            return vm::nil_err(lua, "InvalidWindowInput");
        };
        opts.input = inp;
    }
    if let Ok(Value::Table(m)) = opts_tbl.raw_get::<Value>("margin") {
        match read_margins(&m) {
            Ok(margins) => opts.margins = margins,
            Err(msg) => return vm::nil_err(lua, msg),
        }
    }
    if let Some(v) = tbl_i32(opts_tbl, "min_width", 0, 32768) {
        opts.min_width = v;
    }
    if let Some(v) = tbl_i32(opts_tbl, "min_height", 0, 32768) {
        opts.min_height = v;
    }
    if let Some(v) = tbl_i32(opts_tbl, "max_width", 0, 32768) {
        opts.max_width = v;
    }
    if let Some(v) = tbl_i32(opts_tbl, "max_height", 0, 32768) {
        opts.max_height = v;
    }
    if let Some(s) = tbl_str(opts_tbl, "title") {
        if s.is_empty() || s.len() >= 128 || s.contains('\0') {
            return vm::nil_err(lua, "InvalidWindowTitle");
        }
        opts.title = s;
    }

    win.options = opts.clone();
    win.options_dirty = true;
    mgr.window_dirty = true;
    mgr.commands.push(UiCommand::WindowConfigured {
        index: id.index as usize,
        options: opts,
    });
    mgr.wake();
    ok_bool(true)
}

fn lua_window_start_move(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let Some(raw) = arg_i32(&args, 0, i32::MIN, i32::MAX) else {
        return vm::nil_err(lua, "invalid window");
    };
    let Some(id) = WindowId::decode(raw) else {
        return vm::nil_err(lua, "invalid window");
    };
    let mut mgr = mgr_rc.borrow_mut();
    if mgr.resolve(id).is_none() {
        return vm::nil_err(lua, "invalid window");
    }
    let idx = id.index as usize;
    mgr.pending_moves[idx] = true;
    mgr.commands.push(UiCommand::WindowStartMove { index: idx });
    mgr.wake();
    ok_bool(true)
}

fn lua_popup_show(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let Some(raw) = arg_i32(&args, 0, i32::MIN, i32::MAX) else {
        return vm::nil_err(lua, "invalid popup");
    };
    let Some(id) = WindowId::decode(raw) else {
        return vm::nil_err(lua, "invalid popup");
    };
    let Some(x) = arg_i32(&args, 1, -32768, 32768) else {
        return vm::nil_err(lua, "invalid x");
    };
    let Some(y) = arg_i32(&args, 2, -32768, 32768) else {
        return vm::nil_err(lua, "invalid y");
    };
    let Some(width) = arg_i32(&args, 3, 1, 32768) else {
        return vm::nil_err(lua, "invalid width");
    };
    let Some(height) = arg_i32(&args, 4, 1, 32768) else {
        return vm::nil_err(lua, "invalid height");
    };

    let mut mgr = mgr_rc.borrow_mut();
    let Some(win) = mgr.resolve(id) else {
        return vm::nil_err(lua, "invalid popup");
    };
    if win.popup.is_none() {
        return vm::nil_err(lua, "not a popup");
    }
    let anchor = AnchorRect {
        x,
        y,
        width,
        height,
    };
    let idx = id.index as usize;
    mgr.pending_popups[idx] = Some(PopupRequest::Show(anchor));
    mgr.commands.push(UiCommand::PopupShow { index: idx, anchor });
    mgr.wake();
    ok_bool(true)
}

fn lua_popup_hide(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let Some(raw) = arg_i32(&args, 0, i32::MIN, i32::MAX) else {
        return vm::nil_err(lua, "invalid popup");
    };
    let Some(id) = WindowId::decode(raw) else {
        return vm::nil_err(lua, "invalid popup");
    };
    let mut mgr = mgr_rc.borrow_mut();
    let Some(win) = mgr.resolve(id) else {
        return vm::nil_err(lua, "invalid popup");
    };
    if win.popup.is_none() {
        return vm::nil_err(lua, "not a popup");
    }
    let idx = id.index as usize;
    mgr.pending_popups[idx] = Some(PopupRequest::Hide);
    mgr.commands.push(UiCommand::PopupHide { index: idx });
    mgr.wake();
    ok_bool(true)
}

fn lua_window_on(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let Some(raw) = arg_i32(&args, 0, i32::MIN, i32::MAX) else {
        return vm::nil_err(lua, "invalid window");
    };
    let Some(id) = WindowId::decode(raw) else {
        return vm::nil_err(lua, "invalid window");
    };
    let Some(event) = arg_str(&args, 1) else {
        return vm::nil_err(lua, "expected an event name");
    };

    let next_cb = match args.get(2) {
        Some(Value::Function(f)) => Some(lua.create_registry_value(f.clone())?),
        Some(Value::Nil) | None => None,
        _ => return vm::nil_err(lua, "expected a callback or nil"),
    };

    let mut mgr = mgr_rc.borrow_mut();
    let Some(win) = mgr.resolve_mut(id) else {
        return vm::nil_err(lua, "invalid window");
    };

    let slot = match event.as_str() {
        "press" => &mut win.on_press,
        "release" => &mut win.on_release,
        "move" => &mut win.on_move,
        "leave" => &mut win.on_leave,
        "drag" => &mut win.on_drag,
        "scroll" => &mut win.on_scroll,
        "key" => &mut win.on_key,
        "dismiss" => &mut win.on_dismiss,
        "close" => &mut win.on_close,
        "frame" => &mut win.on_frame,
        "resize" => &mut win.on_resize,
        "scale" => &mut win.on_scale,
        _ => return vm::nil_err(lua, "unknown event"),
    };
    *slot = next_cb;
    if event == "frame" && slot.is_some() {
        mgr.wake();
    }
    ok_bool(true)
}

fn lua_pointer(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    _lua: &Lua,
    _args: MultiValue,
) -> LuaResult<MultiValue> {
    let Some(pos) = mgr_rc.borrow().pointer else {
        return Ok(MultiValue::from_vec(vec![Value::Nil]));
    };
    Ok(MultiValue::from_vec(vec![
        Value::Number(pos.x),
        Value::Number(pos.y),
    ]))
}

fn lua_set_cursor(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let Some(name) = arg_str(&args, 0) else {
        return vm::nil_err(lua, "expected cursor shape");
    };
    let shape = CursorShape::from_name(&name).unwrap_or(CursorShape::Default);
    let mut mgr = mgr_rc.borrow_mut();
    mgr.pending_cursor = Some(shape);
    mgr.commands.push(UiCommand::SetCursor(shape));
    mgr.wake();
    ok_bool(true)
}

fn lua_outputs(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    lua: &Lua,
    _args: MultiValue,
) -> LuaResult<MultiValue> {
    let mgr = mgr_rc.borrow();
    let tbl = lua.create_table_with_capacity(mgr.outputs.len(), 0)?;
    for (i, name) in mgr.outputs.iter().enumerate() {
        tbl.raw_set(i + 1, name.as_str())?;
    }
    Ok(MultiValue::from_vec(vec![Value::Table(tbl)]))
}

fn lua_on_outputs_changed(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let mut mgr = mgr_rc.borrow_mut();
    mgr.on_outputs_changed = match args.front() {
        Some(Value::Function(f)) => Some(lua.create_registry_value(f.clone())?),
        _ => None,
    };
    Ok(MultiValue::new())
}

fn lua_clipboard_get(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    lua: &Lua,
    _args: MultiValue,
) -> LuaResult<MultiValue> {
    let mut mgr = mgr_rc.borrow_mut();
    let text = mgr.bridge.as_mut().and_then(|b| b.clipboard_get());
    match text {
        Some(s) => Ok(MultiValue::from_vec(vec![Value::String(
            lua.create_string(&s)?,
        )])),
        None => Ok(MultiValue::from_vec(vec![Value::Nil])),
    }
}

fn lua_clipboard_set(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let Some(text) = arg_str(&args, 0) else {
        return vm::nil_err(lua, "expected string");
    };
    let mut mgr = mgr_rc.borrow_mut();
    let ok = mgr
        .bridge
        .as_mut()
        .is_some_and(|b| b.clipboard_set_text(&text));
    ok_bool(ok)
}

fn lua_wl_wm_available(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    _lua: &Lua,
    _args: MultiValue,
) -> LuaResult<MultiValue> {
    let ok = mgr_rc
        .borrow()
        .bridge
        .as_ref()
        .is_some_and(|b| b.wm_available());
    ok_bool(ok)
}

fn lua_wl_wm_state(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    lua: &Lua,
    _args: MultiValue,
) -> LuaResult<MultiValue> {
    let snap = mgr_rc
        .borrow()
        .bridge
        .as_ref()
        .map(|b| b.wm_state())
        .unwrap_or_default();

    let out = lua.create_table_with_capacity(0, 3)?;

    let ws_tbl = lua.create_table_with_capacity(snap.workspaces.len(), 0)?;
    let mut ws_pos = 1i32;
    for ws in &snap.workspaces {
        if ws.hidden {
            continue;
        }
        let item = lua.create_table_with_capacity(0, 7)?;
        let id_num = ws.name.parse::<i32>().unwrap_or(ws_pos);
        item.raw_set("id", id_num)?;
        item.raw_set("name", ws.name.as_str())?;
        item.raw_set("active", ws.active)?;
        item.raw_set("focused", ws.active)?;
        item.raw_set("occupied", true)?;
        item.raw_set("urgent", ws.urgent)?;
        item.raw_set("output", ws.output.as_str())?;
        ws_tbl.raw_set(ws_pos, item)?;
        ws_pos += 1;
    }
    out.raw_set("workspaces", ws_tbl)?;

    let win_tbl = lua.create_table_with_capacity(snap.windows.len(), 0)?;
    let mut active_win = None;
    for (i, w) in snap.windows.iter().enumerate() {
        if w.activated {
            active_win = Some(w);
        }
        let item = lua.create_table_with_capacity(0, 12)?;
        item.raw_set("id", w.id.as_str())?;
        item.raw_set("app_id", w.app_id.as_str())?;
        item.raw_set("title", w.title.as_str())?;
        item.raw_set("output", w.output.as_str())?;
        item.raw_set("floating", false)?;
        item.raw_set("fullscreen", w.fullscreen)?;
        item.raw_set("pinned", false)?;
        item.raw_set("focused", w.activated)?;
        item.raw_set("urgent", false)?;
        item.raw_set("x", 0)?;
        item.raw_set("y", 0)?;
        item.raw_set("width", 0)?;
        item.raw_set("height", 0)?;
        win_tbl.raw_set(i + 1, item)?;
    }
    out.raw_set("windows", win_tbl)?;

    if let Some(act) = active_win {
        let act_tbl = lua.create_table_with_capacity(0, 5)?;
        act_tbl.raw_set("id", act.id.as_str())?;
        act_tbl.raw_set("title", act.title.as_str())?;
        act_tbl.raw_set("app_id", act.app_id.as_str())?;
        act_tbl.raw_set("floating", false)?;
        act_tbl.raw_set("fullscreen", act.fullscreen)?;
        out.raw_set("active_window", act_tbl)?;
    }

    Ok(MultiValue::from_vec(vec![Value::Table(out)]))
}

fn lua_wl_wm_on_change(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let mut mgr = mgr_rc.borrow_mut();
    mgr.on_wl_wm_changed = match args.front() {
        Some(Value::Function(f)) => Some(lua.create_registry_value(f.clone())?),
        _ => None,
    };
    Ok(MultiValue::new())
}

fn lua_wl_wm_focus_workspace(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    _lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let Some(target) = arg_str(&args, 0) else {
        return ok_bool(false);
    };
    let mut mgr = mgr_rc.borrow_mut();
    let ok = mgr
        .bridge
        .as_mut()
        .is_some_and(|b| b.wm_focus_workspace(&target));
    if ok {
        mgr.wake();
    }
    ok_bool(ok)
}

fn lua_wl_wm_focus_window(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    _lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let Some(id) = arg_i32(&args, 0, 1, i32::MAX) else {
        return ok_bool(false);
    };
    let mut mgr = mgr_rc.borrow_mut();
    let ok = mgr
        .bridge
        .as_mut()
        .is_some_and(|b| b.wm_focus_window(id as u32));
    if ok {
        mgr.wake();
    }
    ok_bool(ok)
}

fn lua_wl_wm_close_window(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    _lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let Some(id) = arg_i32(&args, 0, 1, i32::MAX) else {
        return ok_bool(false);
    };
    let mut mgr = mgr_rc.borrow_mut();
    let ok = mgr
        .bridge
        .as_mut()
        .is_some_and(|b| b.wm_close_window(id as u32));
    if ok {
        mgr.wake();
    }
    ok_bool(ok)
}

fn lua_wl_capture_available(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    _lua: &Lua,
    _args: MultiValue,
) -> LuaResult<MultiValue> {
    let ok = mgr_rc
        .borrow()
        .bridge
        .as_ref()
        .is_some_and(|b| b.capture_available());
    ok_bool(ok)
}

fn lua_wl_capture_start(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    _lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let max_dim = arg_num(&args, 0)
        .map(|v| v.clamp(64.0, 1024.0) as u32)
        .unwrap_or(384);
    let mut mgr = mgr_rc.borrow_mut();
    let comp_rc = Rc::clone(&mgr.compositor);
    let mut comp = comp_rc.borrow_mut();
    let dev = comp.ensure_device().ok();
    let started = mgr
        .bridge
        .as_mut()
        .map(|b| b.capture_start(max_dim, dev))
        .unwrap_or(0);
    Ok(MultiValue::from_vec(vec![Value::Integer(started as i32)]))
}

fn lua_wl_capture_stop(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    _lua: &Lua,
    _args: MultiValue,
) -> LuaResult<MultiValue> {
    if let Some(bridge) = mgr_rc.borrow_mut().bridge.as_mut() {
        bridge.capture_stop();
    }
    Ok(MultiValue::new())
}

fn lua_wl_capture_refresh(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    _lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let max_dim = arg_num(&args, 0)
        .map(|v| v.clamp(64.0, 1024.0) as u32)
        .unwrap_or(384);
    let mut mgr = mgr_rc.borrow_mut();
    let comp_rc = Rc::clone(&mgr.compositor);
    let mut comp = comp_rc.borrow_mut();
    let dev = comp.ensure_device().ok();
    let started = mgr
        .bridge
        .as_mut()
        .map(|b| b.capture_refresh(max_dim, dev))
        .unwrap_or(0);
    Ok(MultiValue::from_vec(vec![Value::Integer(started as i32)]))
}

fn lua_wl_capture_revision(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    _lua: &Lua,
    _args: MultiValue,
) -> LuaResult<MultiValue> {
    let rev = mgr_rc
        .borrow()
        .bridge
        .as_ref()
        .map(|b| b.capture_revision())
        .unwrap_or(0);
    Ok(MultiValue::from_vec(vec![Value::Number(rev as f64)]))
}

fn lua_wl_capture_on_change(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let mut mgr = mgr_rc.borrow_mut();
    mgr.on_wl_capture_changed = match args.front() {
        Some(Value::Function(f)) => Some(lua.create_registry_value(f.clone())?),
        _ => None,
    };
    Ok(MultiValue::new())
}

fn lua_wl_hotkeys_ready(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    _lua: &Lua,
    _args: MultiValue,
) -> LuaResult<MultiValue> {
    let ready = mgr_rc
        .borrow()
        .bridge
        .as_ref()
        .is_some_and(|b| b.hotkeys_ready());
    ok_bool(ready)
}

fn lua_wl_hotkeys_protocols(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    lua: &Lua,
    _args: MultiValue,
) -> LuaResult<MultiValue> {
    let (has_xx, has_gs) = mgr_rc
        .borrow()
        .bridge
        .as_ref()
        .map(|b| b.hotkeys_protocols())
        .unwrap_or((false, false));
    let tbl = lua.create_table_with_capacity(0, 2)?;
    tbl.raw_set("xx_hotkey", has_xx)?;
    tbl.raw_set("global_shortcuts", has_gs)?;
    Ok(MultiValue::from_vec(vec![Value::Table(tbl)]))
}

fn lua_wl_hotkeys_bind_xx(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let Some(Value::Table(opts_tbl)) = args.first() else {
        return vm::nil_err(lua, "expected options table");
    };

    let description = tbl_str(opts_tbl, "description").unwrap_or_default();
    let app_id = tbl_str(opts_tbl, "app_id").unwrap_or_else(|| "hati".to_string());

    let mut modifiers = Modifiers::default();
    if let Ok(Value::Table(mod_tbl)) = opts_tbl.raw_get::<Value>("modifiers") {
        modifiers.shift = tbl_bool(&mod_tbl, "shift").unwrap_or(false);
        modifiers.ctrl = tbl_bool(&mod_tbl, "ctrl").unwrap_or(false);
        modifiers.alt = tbl_bool(&mod_tbl, "alt").unwrap_or(false);
        modifiers.super_key = tbl_bool(&mod_tbl, "super").unwrap_or(false);
    }

    let trigger = if let Some(combo) = tbl_str(opts_tbl, "key") {
        HotkeyTrigger::KeyCombo(combo)
    } else if let Some(sym) = tbl_num(opts_tbl, "keysym") {
        if sym <= 0.0 || sym > f64::from(u32::MAX) {
            return vm::nil_err(lua, "InvalidTrigger");
        }
        HotkeyTrigger::Keysym(sym as u32)
    } else if let Some(btn) = tbl_num(opts_tbl, "button") {
        if btn <= 0.0 || btn > f64::from(u32::MAX) {
            return vm::nil_err(lua, "InvalidTrigger");
        }
        HotkeyTrigger::Button(btn as u32)
    } else {
        return vm::nil_err(lua, "MissingTrigger");
    };

    let mut mgr = mgr_rc.borrow_mut();
    let Some(bridge) = mgr.bridge.as_mut() else {
        return vm::nil_err(lua, "WaylandUnavailable");
    };
    match bridge.hotkeys_bind_xx(XxHotkeySpec {
        trigger,
        modifiers,
        description,
        app_id,
    }) {
        Ok(id) => Ok(MultiValue::from_vec(vec![Value::Integer(id as i32)])),
        Err(err) => vm::nil_err(lua, err),
    }
}

fn lua_wl_hotkeys_bind_shortcut(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let Some(Value::Table(opts_tbl)) = args.first() else {
        return vm::nil_err(lua, "expected options table");
    };

    let Some(id) = tbl_str(opts_tbl, "id") else {
        return vm::nil_err(lua, "MissingShortcutId");
    };
    let app_id = tbl_str(opts_tbl, "app_id").unwrap_or_else(|| "hati".to_string());
    let description = tbl_str(opts_tbl, "description").unwrap_or_default();
    let trigger_description = tbl_str(opts_tbl, "trigger_description").unwrap_or_default();

    let mut mgr = mgr_rc.borrow_mut();
    let Some(bridge) = mgr.bridge.as_mut() else {
        return vm::nil_err(lua, "WaylandUnavailable");
    };
    match bridge.hotkeys_bind_shortcut(GlobalShortcutSpec {
        id,
        app_id,
        description,
        trigger_description,
    }) {
        Ok(bound_id) => Ok(MultiValue::from_vec(vec![Value::Integer(bound_id as i32)])),
        Err(err) => vm::nil_err(lua, err),
    }
}

fn lua_wl_hotkeys_unbind(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    _lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let args: Vec<Value> = args.into_iter().collect();
    let Some(id) = arg_i32(&args, 0, 1, i32::MAX) else {
        return ok_bool(false);
    };
    let ok = mgr_rc
        .borrow_mut()
        .bridge
        .as_mut()
        .is_some_and(|b| b.hotkeys_unbind(id as u32));
    ok_bool(ok)
}

fn lua_wl_hotkeys_on_event(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let mut mgr = mgr_rc.borrow_mut();
    mgr.on_wl_hotkeys_event = match args.front() {
        Some(Value::Function(f)) => Some(lua.create_registry_value(f.clone())?),
        _ => None,
    };
    Ok(MultiValue::new())
}

fn lua_ui_on_images_ready(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let mut mgr = mgr_rc.borrow_mut();
    mgr.on_images_ready = match args.front() {
        Some(Value::Function(f)) => Some(lua.create_registry_value(f.clone())?),
        _ => None,
    };
    Ok(MultiValue::new())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::{Reactor, ReactorOptions};

    #[test]
    fn native_table_creates_window_and_dispatches_callbacks_without_reentrant_borrow_panic() {
        let reactor = Reactor::new(ReactorOptions {
            handle_signals: false,
        })
        .expect("reactor");
        let assets = Rc::new(RefCell::new(UiAssets::new(reactor.waker())));
        let compositor = Rc::new(RefCell::new(Compositor::new()));
        let scene_gpu = Rc::new(RefCell::new(crate::gpu::SceneGpu::new()));
        let scenes = Rc::new(RefCell::new(SceneManager::new(
            Rc::clone(&compositor),
            scene_gpu,
            Rc::new(RefCell::new(".".to_string())),
            reactor.waker(),
        )));
        let mgr = Rc::new(RefCell::new(WindowManager::new(
            assets,
            compositor,
            scenes,
            None,
            120,
        )));

        let lua = Lua::new();
        let native = WindowManager::create_native_table(Rc::clone(&mgr), &lua).expect("table");
        lua.globals().set("native", native).expect("set");

        let raw_id: i32 = lua
            .load(
                r#"
                local id, scale = native.window({ width = 320, height = 80 })
                assert(id ~= nil and scale == 1)
                native.window_on(id, "press", function(x, y, btn)
                    -- Re-entering native while inside a callback must not panic.
                    native.window_clear(id)
                    native.window_rect(id, x, y, 20, 20, 255, 0, 0, 255, 4)
                    native.window_paint(id)
                    _G.clicked = btn
                end)
                return id
                "#,
            )
            .eval()
            .expect("eval");

        let win_id = WindowId::decode(raw_id).expect("decode");
        WindowManager::on_press(
            &mgr,
            &lua,
            win_id.index as usize,
            0x110,
            Position { x: 12.0, y: 8.0 },
        );

        let clicked: String = lua.globals().get("clicked").expect("clicked");
        assert_eq!(clicked, "left");
        assert!(mgr.borrow().needs_paint(win_id.index as usize));
    }
}
