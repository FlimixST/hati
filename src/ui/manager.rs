use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::rc::Rc;

use mani::gpu::SurfaceTarget;
use mani::render2d::UiShaderId;
use mani::ui::{UiDrawList, UiLayer};
use mlua::{Function, Lua, MultiValue, RegistryKey, Result as LuaResult, Table, Value};

use crate::gpu::{Compositor, CompositorError, SceneManager, UiAssets};
use crate::platform::{
    AnchorRect, Anchors, CursorShape, InputMode, InputRect, Keyboard, Layer, Margins, Modifiers,
    PopupAlign, Position, WaylandConnection, WindowEvent, WindowKind, WindowOptions, XxModifiers,
};
use crate::runtime::args::{arg_i32, arg_str, ok_bool, tbl_bool, tbl_i32, tbl_num, tbl_str};
use crate::runtime::vm;
use crate::ui::WindowId;
use crate::ui::draw_bindings;
use crate::ui::layout::LayoutEngine;

pub const WINDOWS_MAX: usize = 64;
const COMMANDS_MAX: usize = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PopupInfo {
    pub parent: usize,
    pub alignment: PopupAlign,
}

pub use crate::platform::GpuPreview as PreviewTexture;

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
    WindowInputRegion {
        index: usize,
        input: InputMode,
        rects: Option<Vec<InputRect>>,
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
    pub uses_svg: bool,
    pub hidden: bool,
    pub pointer_down: bool,
    pub draw_list: Option<UiDrawList>,
    pub surface_target: Option<SurfaceTarget>,
    pub backdrop_scene: Option<u32>,
    presented_scene_frame: u64,
    render_retry_count: u8,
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
            uses_svg: false,
            hidden: false,
            pointer_down: false,
            draw_list: None,
            surface_target: None,
            backdrop_scene: None,
            presented_scene_frame: 0,
            render_retry_count: 0,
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
        self.backdrop_scene = None;
        self.surface_target = None;
        self.draw_list = None;
        self.surface = None;
        self.width = 0;
        self.height = 0;
        self.dirty = false;
        self.uses_svg = false;
        self.hidden = false;
        self.pointer_down = false;
        self.render_retry_count = 0;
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
    pub(super) wayland: Option<Rc<RefCell<WaylandConnection>>>,
    pub windows: Vec<UiWindow>,
    pub count: usize,
    pub commands: Vec<UiCommand>,
    pub on_outputs_changed: Option<RegistryKey>,
    pub on_wl_wm_changed: Option<RegistryKey>,
    pub on_wl_capture_changed: Option<RegistryKey>,
    pub on_wl_hotkeys_event: Option<RegistryKey>,
    pub on_images_ready: Option<RegistryKey>,
    pub pointer: Option<Position>,
    pub svg_atlas_reset: bool,
    pub scale_num: u32,
    pub outputs: Vec<String>,
    pub output_scales: Vec<u32>,
    pub offscreen_dl: Option<UiDrawList>,
    pub offscreen_scale: f32,
    pub(super) ui_shaders: HashMap<i32, UiShaderId>,
    pub(super) next_ui_shader_handle: i32,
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
            windows,
            count: 0,
            commands: Vec::new(),
            on_outputs_changed: None,
            on_wl_wm_changed: None,
            on_wl_capture_changed: None,
            on_wl_hotkeys_event: None,
            on_images_ready: None,
            pointer: None,
            svg_atlas_reset: false,
            scale_num: if scale_num == 0 { 120 } else { scale_num },
            outputs: Vec::new(),
            output_scales: Vec::new(),
            offscreen_dl: None,
            offscreen_scale: 1.0,
            ui_shaders: HashMap::new(),
            next_ui_shader_handle: 1,
            layout: LayoutEngine::new(),
        }
    }

    pub(super) fn clear_layout_text_cache(&mut self) {
        self.layout.clear_text_cache();
    }

    pub fn set_window_surface(&mut self, index: usize, surface: Option<*mut c_void>) -> bool {
        let Some(win) = self.windows.get_mut(index) else {
            return false;
        };
        win.surface = surface;
        if surface.is_none() {
            win.render_retry_count = 0;
            win.surface_target.take().is_some()
        } else {
            false
        }
    }

    pub fn window_scale_num(&self, index: usize) -> Option<u32> {
        self.windows
            .get(index)
            .filter(|w| w.active)
            .map(|w| w.scale_num)
    }

    fn wayland_display_ptr(&self) -> Option<*mut c_void> {
        self.wayland.as_ref().and_then(|conn| {
            let ptr = conn.borrow().raw_display_ptr();
            (!ptr.is_null()).then_some(ptr)
        })
    }

    pub fn has_wayland_display(&self) -> bool {
        self.wayland_display_ptr().is_some()
    }

    pub fn has_pending_commands(&self) -> bool {
        !self.commands.is_empty()
    }

    pub fn drain_commands(&mut self) -> Vec<UiCommand> {
        std::mem::take(&mut self.commands)
    }

    fn push_command(&mut self, cmd: UiCommand) {
        // Always keep WindowDeleted so Wayland surfaces are not leaked if the queue fills.
        if self.commands.len() < COMMANDS_MAX || matches!(cmd, UiCommand::WindowDeleted { .. }) {
            self.commands.push(cmd);
        } else {
            log::warn!("ui command queue full ({COMMANDS_MAX}); dropping command");
        }
    }

    pub fn mark_svg_windows_dirty(&mut self) {
        for win in &mut self.windows[..self.count] {
            if win.active && win.uses_svg {
                win.dirty = true;
            }
        }
    }

    pub fn shutdown(&mut self) {
        self.offscreen_dl = None;
        self.on_outputs_changed = None;
        self.on_wl_wm_changed = None;
        self.on_wl_capture_changed = None;
        self.on_wl_hotkeys_event = None;
        self.on_images_ready = None;
        if !self.ui_shaders.is_empty() {
            let mut comp = self.compositor.borrow_mut();
            for (_, shader_id) in self.ui_shaders.drain() {
                comp.unregister_ui_shader(shader_id);
            }
        }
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

    pub fn set_outputs(&mut self, names: &[String], scales: &[u32], default_scale_num: u32) {
        self.outputs = names.to_vec();
        self.output_scales = scales.to_vec();
        if default_scale_num != 0 {
            self.scale_num = default_scale_num;
        }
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

    fn deactivate_window(&mut self, index: usize) {
        let next_gen = next_generation(self.windows[index].generation);
        self.windows[index].close();
        self.windows[index] = UiWindow::inactive(next_gen);
        self.push_command(UiCommand::WindowDeleted { index });
    }

    fn delete_window_recursive(&mut self, index: usize) {
        // Mark inactive before recursing to guard against parent cycles.
        self.windows[index].active = false;
        for child_idx in 0..self.count {
            if self.windows[child_idx].active
                && self.windows[child_idx]
                    .popup
                    .is_some_and(|info| info.parent == index)
            {
                self.delete_window_recursive(child_idx);
            }
        }
        // Post-order deletion ensures child popups are destroyed before their parent.
        self.deactivate_window(index);
    }

    pub fn delete_window(&mut self, index: usize) {
        if index >= self.count || !self.windows[index].active {
            return;
        }
        self.delete_window_recursive(index);
    }

    pub fn reset_window_surface_target(&mut self, index: usize) -> (bool, u8) {
        let Some(win) = self.windows.get_mut(index) else {
            return (false, 0);
        };
        let had_target = win.surface_target.take().is_some();
        win.dirty = true;
        win.render_retry_count = win.render_retry_count.saturating_add(1).min(6);
        (had_target, win.render_retry_count)
    }

    pub fn has_frame_callback(&self, index: usize) -> bool {
        self.windows
            .get(index)
            .is_some_and(|w| w.active && w.on_frame.is_some())
    }

    pub fn needs_paint(&self, index: usize) -> bool {
        self.paint_deadline(index).is_some()
    }

    pub(crate) fn paint_deadline(&self, index: usize) -> Option<f64> {
        let w = self.windows.get(index).filter(|w| w.active && !w.hidden)?;
        if w.dirty {
            return Some(0.0);
        }
        if let Some(id) = w.backdrop_scene {
            let scenes = self.scenes.borrow();
            if scenes.has_scene(id) {
                return scenes.backdrop_deadline(id, w.presented_scene_frame, w.on_frame.is_some());
            }
        }
        w.on_frame.is_some().then_some(0.0)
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
            .wayland_display_ptr()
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
        comp.set_ui_time(now_s as f32);
        // SAFETY: Caller guarantees Wayland display and surface stay valid.
        let target =
            unsafe { comp.ensure_surface(&mut win.surface_target, display, surface, w, h)? };
        if let Some(scene_id) = win
            .backdrop_scene
            .filter(|id| self.scenes.borrow().has_scene(*id))
        {
            let mut scenes = self.scenes.borrow_mut();
            comp.render_ui_with(
                target,
                ui_layer,
                Some(&mut |dev, encoder, view, bw, bh, premul| {
                    scenes.present_backdrop(
                        scene_id,
                        dev,
                        encoder,
                        view,
                        [bw, bh],
                        premul,
                        now_s,
                        frame_id,
                    )
                }),
            )?;
            win.presented_scene_frame = scenes.backdrop_frame(scene_id);
        } else {
            comp.render_ui_with(target, ui_layer, None)?;
        }
        win.dirty = false;
        win.render_retry_count = 0;
        Ok(())
    }

    pub fn create_native_table(this: Rc<RefCell<Self>>, lua: &Lua) -> LuaResult<Table> {
        let tbl = lua.create_table()?;

        macro_rules! bind {
            ($name:expr, callback $field:ident) => {{
                let mgr = Rc::clone(&this);
                tbl.set(
                    $name,
                    lua.create_function(move |lua, value: Value| {
                        let next = match value {
                            Value::Function(f) => Some(lua.create_registry_value(f)?),
                            _ => None,
                        };
                        let old = std::mem::replace(&mut mgr.borrow_mut().$field, next);
                        if let Some(old) = old {
                            let _ = lua.remove_registry_value(old);
                        }
                        Ok(())
                    })?,
                )?;
            }};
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
        bind!("window_input_region", lua_window_input_region);
        bind!("window_scene", lua_window_scene);
        bind!("window_start_move", lua_window_start_move);
        bind!("popup_show", lua_popup_show);
        bind!("popup_hide", lua_popup_hide);
        bind!("pointer", lua_pointer);
        bind!("set_cursor", lua_set_cursor);
        bind!("outputs", lua_outputs);
        bind!("on_outputs_changed", callback on_outputs_changed);
        bind!("clipboard_get", lua_clipboard_get);
        bind!("clipboard_set", lua_clipboard_set);
        bind!("window_on", lua_window_on);
        bind!("window_remove", lua_window_remove);
        bind!("wl_wm_available", lua_wl_wm_available);
        bind!("wl_wm_state", lua_wl_wm_state);
        bind!("wl_wm_on_change", callback on_wl_wm_changed);
        bind!("wl_wm_focus_workspace", lua_wl_wm_focus_workspace);
        bind!("wl_wm_focus_window", lua_wl_wm_focus_window);
        bind!("wl_wm_close_window", lua_wl_wm_close_window);
        bind!("wl_capture_available", lua_wl_capture_available);
        bind!("wl_capture_stop", lua_wl_capture_stop);
        for (name, capture) in [
            (
                "wl_capture_start",
                WaylandConnection::start_capture_streaming as fn(&mut WaylandConnection) -> u32,
            ),
            ("wl_capture_refresh", WaylandConnection::refresh_capture_all),
        ] {
            let mgr = Rc::clone(&this);
            tbl.set(
                name,
                lua.create_function(move |_, ()| {
                    let mgr = mgr.borrow();
                    let Some(wayland) = &mgr.wayland else {
                        return Ok(0);
                    };
                    let mut conn = wayland.borrow_mut();
                    if let Ok(device) = mgr.compositor.borrow_mut().ensure_device() {
                        conn.capture_mut().set_gpu_device(&device.device);
                    }
                    Ok(capture(&mut conn))
                })?,
            )?;
        }
        bind!("wl_capture_on_change", callback on_wl_capture_changed);
        bind!("wl_hotkeys_ready", lua_wl_hotkeys_ready);
        bind!("wl_hotkeys_protocols", lua_wl_hotkeys_protocols);
        bind!("wl_hotkeys_bind_xx", lua_wl_hotkeys_bind_xx);
        bind!("wl_hotkeys_bind_shortcut", lua_wl_hotkeys_bind_shortcut);
        bind!("wl_hotkeys_unbind", lua_wl_hotkeys_unbind);
        bind!("wl_hotkeys_on_event", callback on_wl_hotkeys_event);
        bind!("ui_on_images_ready", callback on_images_ready);

        draw_bindings::register_draw_bindings(Rc::clone(&this), lua, &tbl)?;

        {
            let mgr = Rc::clone(&this);
            tbl.set(
                "layout",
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
                        mgr.windows.get(window_id).is_some_and(|w| w.pointer_down)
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

    pub fn notify_wl_capture_changed(this: &Rc<RefCell<Self>>, lua: &Lua, revision: u64) {
        let func = {
            let mgr = this.borrow();
            mgr.on_wl_capture_changed
                .as_ref()
                .and_then(|k| lua.registry_value::<Function>(k).ok())
        };
        if let Some(f) = func
            && let Err(err) = f.call::<()>(revision as f64)
        {
            log::error!("wl_capture_changed: {err}");
        }
    }

    pub fn pump_hotkeys(this: &Rc<RefCell<Self>>, lua: &Lua) {
        let (events, func) = {
            let mgr = this.borrow();
            let events = mgr
                .wayland
                .as_ref()
                .map(|c| c.borrow_mut().hotkeys_mut().drain_events())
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
        let func = {
            let mgr = this.borrow();
            if !mgr.assets.borrow().images_dirty() {
                return;
            }
            let mut comp = mgr.compositor.borrow_mut();
            let dev = comp.ensure_device().ok();
            if !mgr.assets.borrow_mut().pump_images(dev) {
                return;
            }
            mgr.on_images_ready
                .as_ref()
                .and_then(|k| lua.registry_value::<Function>(k).ok())
        };
        if let Some(f) = func
            && let Err(err) = f.call::<()>(())
        {
            log::error!("images_ready: {err}");
        }
    }

    pub fn on_press(this: &Rc<RefCell<Self>>, lua: &Lua, index: usize, button: u32, pos: Position) {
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
        // Windows sharing a capped scene observe the same timestamp for one step.
        let seconds = {
            let mgr = this.borrow();
            mgr.windows
                .get(index)
                .and_then(|w| w.backdrop_scene)
                .map_or(seconds, |id| mgr.scenes.borrow().frame_time(id, seconds))
        };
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
        "normal" => Some(InputMode::Full),
        "passthrough" => Some(InputMode::None),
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
        Ok(Value::Number(n))
            if n.is_finite() && n.fract() == 0.0 && (-32768.0..=32768.0).contains(&n) =>
        {
            Ok(n as i32)
        }
        _ => Err("InvalidWindowMargin"),
    }
}

const INPUT_REGION_RECTS_MAX: usize = 64;

fn rect_coord(tbl: &Table, key: &str, min: i32, max: i32) -> Result<i32, &'static str> {
    match tbl.raw_get::<Value>(key) {
        Ok(Value::Integer(i)) if (min..=max).contains(&i) => Ok(i),
        Ok(Value::Number(n)) if n.is_finite() => {
            let rounded = n.round();
            if rounded < f64::from(min) || rounded > f64::from(max) {
                return Err("InvalidInputRegion");
            }
            Ok(rounded as i32)
        }
        _ => Err("InvalidInputRegion"),
    }
}

fn read_input_region(tbl: &Table) -> Result<Vec<InputRect>, &'static str> {
    let count = tbl.raw_len();
    if count > INPUT_REGION_RECTS_MAX {
        return Err("InvalidInputRegion");
    }
    let mut rects = Vec::with_capacity(count);
    for i in 1..=count {
        let Ok(Value::Table(entry)) = tbl.raw_get::<Value>(i) else {
            return Err("InvalidInputRegion");
        };
        let x = rect_coord(&entry, "x", -32768, 32768)?;
        let y = rect_coord(&entry, "y", -32768, 32768)?;
        let w = rect_coord(&entry, "w", 0, 32768)?;
        let h = rect_coord(&entry, "h", 0, 32768)?;
        if w > 0 && h > 0 {
            rects.push(InputRect { x, y, w, h });
        }
    }
    Ok(rects)
}

fn apply_configurable_options(opts: &mut WindowOptions, tbl: &Table) -> Result<(), &'static str> {
    if let Some(v) = tbl_i32(tbl, "width", 0, 32768) {
        opts.width = v as u32;
    }
    if let Some(v) = tbl_i32(tbl, "height", 0, 32768) {
        opts.height = v as u32;
    }
    if let Some(v) = tbl_i32(tbl, "min_width", 0, 32768) {
        opts.min_width = v;
    }
    if let Some(v) = tbl_i32(tbl, "min_height", 0, 32768) {
        opts.min_height = v;
    }
    if let Some(v) = tbl_i32(tbl, "max_width", 0, 32768) {
        opts.max_width = v;
    }
    if let Some(v) = tbl_i32(tbl, "max_height", 0, 32768) {
        opts.max_height = v;
    }
    if let Some(v) = tbl_i32(tbl, "exclusive_zone", -1, 32768) {
        opts.exclusive_zone = v;
    }
    if let Some(s) = tbl_str(tbl, "keyboard") {
        opts.keyboard = parse_keyboard(&s).ok_or("InvalidWindowKeyboard")?;
    }
    if let Some(s) = tbl_str(tbl, "input") {
        opts.input = parse_input_mode(&s).ok_or("InvalidWindowInput")?;
    }
    if let Ok(val) = tbl.raw_get::<Value>("input_region") {
        match val {
            Value::Nil => {}
            Value::Boolean(false) => opts.input_region = None,
            Value::Table(r) => opts.input_region = Some(read_input_region(&r)?),
            _ => return Err("InvalidInputRegion"),
        }
    }
    if let Ok(Value::Table(m)) = tbl.raw_get::<Value>("margin") {
        opts.margins = read_margins(&m)?;
    }
    if let Some(s) = tbl_str(tbl, "title") {
        if s.is_empty() || s.len() >= 128 || s.contains('\0') {
            return Err("InvalidWindowTitle");
        }
        opts.title = s;
    }
    Ok(())
}

fn read_window_options(mgr: &WindowManager, tbl: &Table) -> Result<WindowOptions, &'static str> {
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
    apply_configurable_options(&mut opts, tbl)?;

    if let Some(s) = tbl_str(tbl, "namespace") {
        if s.is_empty() || s.len() >= 64 || s.contains('\0') {
            return Err("InvalidWindowNamespace");
        }
        opts.namespace = s;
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

fn arg_window_raw(args: &MultiValue) -> Option<i32> {
    arg_i32(args, 0, i32::MIN, i32::MAX)
}

fn lua_new_window(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let opts_tbl = match args.front() {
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
        uses_svg: false,
        hidden: false,
        pointer_down: false,
        draw_list: Some(UiDrawList::new()),
        surface_target: None,
        backdrop_scene: None,
        presented_scene_frame: 0,
        render_retry_count: 0,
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
    mgr.push_command(UiCommand::WindowCreated {
        index: pos,
        options: cmd_options,
        popup,
    });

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
    let Some(raw) = arg_window_raw(&args) else {
        return vm::nil_err(lua, "invalid window");
    };
    let mut mgr = mgr_rc.borrow_mut();
    let Some(id) = WindowId::decode(raw).filter(|id| mgr.resolve(*id).is_some()) else {
        return vm::nil_err(lua, "invalid window");
    };
    mgr.delete_window(id.index as usize);
    ok_bool(true)
}

fn lua_window_scene(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let Some(raw) = arg_window_raw(&args) else {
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

    let Some(win) = mgr.resolve_raw_mut(raw) else {
        return vm::nil_err(lua, "invalid window");
    };
    win.backdrop_scene = scene_opt;
    win.presented_scene_frame = 0;
    win.dirty = true;
    ok_bool(true)
}

fn lua_window_margin(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let Some(raw) = arg_window_raw(&args) else {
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

    let Some(id) = WindowId::decode(raw) else {
        return vm::nil_err(lua, "invalid window");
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
    let opts = win.options.clone();
    mgr.push_command(UiCommand::WindowConfigured {
        index: id.index as usize,
        options: opts,
    });
    ok_bool(true)
}

fn lua_window_configure(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let Some(raw) = arg_window_raw(&args) else {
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
    if let Err(msg) = apply_configurable_options(&mut opts, opts_tbl) {
        return vm::nil_err(lua, msg);
    }

    win.options = opts.clone();
    mgr.push_command(UiCommand::WindowConfigured {
        index: id.index as usize,
        options: opts,
    });
    ok_bool(true)
}

fn lua_window_input_region(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let Some(raw) = arg_window_raw(&args) else {
        return vm::nil_err(lua, "invalid window");
    };
    let Some(id) = WindowId::decode(raw) else {
        return vm::nil_err(lua, "invalid window");
    };
    let next = match args.get(1) {
        None | Some(Value::Nil) => None,
        Some(Value::Table(tbl)) => match read_input_region(tbl) {
            Ok(rects) => Some(rects),
            Err(msg) => return vm::nil_err(lua, msg),
        },
        _ => return vm::nil_err(lua, "InvalidInputRegion"),
    };

    let mut mgr = mgr_rc.borrow_mut();
    let Some(win) = mgr.resolve_mut(id) else {
        return vm::nil_err(lua, "invalid window");
    };
    if win.options.input_region == next {
        return ok_bool(true);
    }
    let input = win.options.input;
    win.options.input_region = next.clone();
    mgr.push_command(UiCommand::WindowInputRegion {
        index: id.index as usize,
        input,
        rects: next,
    });
    ok_bool(true)
}

fn lua_window_start_move(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let Some(raw) = arg_window_raw(&args) else {
        return vm::nil_err(lua, "invalid window");
    };
    let Some(id) = WindowId::decode(raw) else {
        return vm::nil_err(lua, "invalid window");
    };
    let mut mgr = mgr_rc.borrow_mut();
    if mgr.resolve_mut(id).is_none() {
        return vm::nil_err(lua, "invalid window");
    }
    mgr.push_command(UiCommand::WindowStartMove {
        index: id.index as usize,
    });
    ok_bool(true)
}

fn lua_popup_show(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let Some(raw) = arg_window_raw(&args) else {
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
    let Some(win) = mgr.resolve_mut(id) else {
        return vm::nil_err(lua, "invalid popup");
    };
    if win.popup.is_none() {
        return vm::nil_err(lua, "not a popup");
    }
    win.hidden = false;
    let anchor = AnchorRect {
        x,
        y,
        width,
        height,
    };
    mgr.push_command(UiCommand::PopupShow {
        index: id.index as usize,
        anchor,
    });
    ok_bool(true)
}

fn lua_popup_hide(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let Some(raw) = arg_window_raw(&args) else {
        return vm::nil_err(lua, "invalid popup");
    };
    let Some(id) = WindowId::decode(raw) else {
        return vm::nil_err(lua, "invalid popup");
    };
    let mut mgr = mgr_rc.borrow_mut();
    let Some(win) = mgr.resolve_mut(id) else {
        return vm::nil_err(lua, "invalid popup");
    };
    if win.popup.is_none() {
        return vm::nil_err(lua, "not a popup");
    }
    win.hidden = true;
    win.dirty = false;
    mgr.push_command(UiCommand::PopupHide {
        index: id.index as usize,
    });
    ok_bool(true)
}

fn lua_window_on(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let Some(raw) = arg_window_raw(&args) else {
        return vm::nil_err(lua, "invalid window");
    };
    let Some(event) = arg_str(&args, 1) else {
        return vm::nil_err(lua, "expected an event name");
    };
    let callback_fn = match args.get(2) {
        Some(Value::Function(f)) => Some(f.clone()),
        Some(Value::Nil) | None => None,
        _ => return vm::nil_err(lua, "expected a callback or nil"),
    };

    let mut mgr = mgr_rc.borrow_mut();
    let Some(win) = mgr.resolve_raw_mut(raw) else {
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
    let next_cb = match callback_fn {
        Some(f) => Some(lua.create_registry_value(f)?),
        None => None,
    };
    if let Some(old) = std::mem::replace(slot, next_cb) {
        let _ = lua.remove_registry_value(old);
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
    let Some(name) = arg_str(&args, 0) else {
        return vm::nil_err(lua, "expected cursor shape");
    };
    let shape = CursorShape::from_name(&name).unwrap_or(CursorShape::Default);
    let mut mgr = mgr_rc.borrow_mut();
    mgr.push_command(UiCommand::SetCursor(shape));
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

fn lua_clipboard_get(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    lua: &Lua,
    _args: MultiValue,
) -> LuaResult<MultiValue> {
    let text = mgr_rc
        .borrow()
        .wayland
        .as_ref()
        .and_then(|c| c.borrow().get_clipboard());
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
    let Some(text) = arg_str(&args, 0) else {
        return vm::nil_err(lua, "expected string");
    };
    let ok = mgr_rc
        .borrow()
        .wayland
        .as_ref()
        .is_some_and(|c| c.borrow_mut().set_clipboard(&text));
    ok_bool(ok)
}

fn lua_wl_wm_available(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    _lua: &Lua,
    _args: MultiValue,
) -> LuaResult<MultiValue> {
    let ok = mgr_rc
        .borrow()
        .wayland
        .as_ref()
        .is_some_and(|c| c.borrow().wm_available());
    ok_bool(ok)
}

fn lua_wl_wm_state(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    lua: &Lua,
    _args: MultiValue,
) -> LuaResult<MultiValue> {
    let snap = mgr_rc
        .borrow()
        .wayland
        .as_ref()
        .map(|c| c.borrow().wm_snapshot())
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

fn lua_wl_wm_focus_workspace(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    _lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let Some(target) = arg_str(&args, 0) else {
        return ok_bool(false);
    };
    let mgr = mgr_rc.borrow();
    let ok = mgr
        .wayland
        .as_ref()
        .is_some_and(|c| c.borrow().wm_activate_workspace(&target));
    ok_bool(ok)
}

fn lua_wl_wm_focus_window(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    _lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let Some(id) = arg_i32(&args, 0, 1, i32::MAX) else {
        return ok_bool(false);
    };
    let mgr = mgr_rc.borrow();
    let ok = mgr
        .wayland
        .as_ref()
        .is_some_and(|c| c.borrow().wm_activate_toplevel(id as u32));
    ok_bool(ok)
}

fn lua_wl_wm_close_window(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    _lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let Some(id) = arg_i32(&args, 0, 1, i32::MAX) else {
        return ok_bool(false);
    };
    let mgr = mgr_rc.borrow();
    let ok = mgr
        .wayland
        .as_ref()
        .is_some_and(|c| c.borrow().wm_close_toplevel(id as u32));
    ok_bool(ok)
}

fn lua_wl_capture_available(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    _lua: &Lua,
    _args: MultiValue,
) -> LuaResult<MultiValue> {
    let ok = mgr_rc
        .borrow()
        .wayland
        .as_ref()
        .is_some_and(|c| c.borrow().capture().available());
    ok_bool(ok)
}

fn lua_wl_capture_stop(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    _lua: &Lua,
    _args: MultiValue,
) -> LuaResult<MultiValue> {
    if let Some(wayland) = mgr_rc.borrow().wayland.as_ref() {
        wayland.borrow_mut().stop_capture_streaming();
    }
    Ok(MultiValue::new())
}

fn lua_wl_hotkeys_ready(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    _lua: &Lua,
    _args: MultiValue,
) -> LuaResult<MultiValue> {
    let ready = mgr_rc
        .borrow()
        .wayland
        .as_ref()
        .is_some_and(|c| c.borrow().hotkeys().available());
    ok_bool(ready)
}

fn lua_wl_hotkeys_protocols(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    lua: &Lua,
    _args: MultiValue,
) -> LuaResult<MultiValue> {
    let (has_xx, has_gs) = mgr_rc
        .borrow()
        .wayland
        .as_ref()
        .map(|c| {
            let conn = c.borrow();
            let hk = conn.hotkeys();
            (hk.has_xx(), hk.has_hyprland())
        })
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
    let Some(Value::Table(opts_tbl)) = args.front() else {
        return vm::nil_err(lua, "expected options table");
    };

    let description = tbl_str(opts_tbl, "description").unwrap_or_default();
    let app_id = tbl_str(opts_tbl, "app_id").unwrap_or_else(|| "hati".to_string());

    let mut modifiers = XxModifiers::empty();
    if let Ok(Value::Table(mod_tbl)) = opts_tbl.raw_get::<Value>("modifiers") {
        modifiers.set(
            XxModifiers::Shift,
            tbl_bool(&mod_tbl, "shift").unwrap_or(false),
        );
        modifiers.set(
            XxModifiers::Ctrl,
            tbl_bool(&mod_tbl, "ctrl").unwrap_or(false),
        );
        modifiers.set(XxModifiers::Alt, tbl_bool(&mod_tbl, "alt").unwrap_or(false));
        modifiers.set(
            XxModifiers::Super,
            tbl_bool(&mod_tbl, "super").unwrap_or(false),
        );
    }

    let mgr = mgr_rc.borrow();
    let Some(wayland) = mgr.wayland.as_ref() else {
        return vm::nil_err(lua, "WaylandUnavailable");
    };
    let mut conn = wayland.borrow_mut();

    let res = if let Some(combo) = tbl_str(opts_tbl, "key") {
        conn.register_hotkey_combo(&combo, &description, &app_id)
    } else if let Some(sym) = tbl_num(opts_tbl, "keysym") {
        if sym.fract() != 0.0 || sym <= 0.0 || sym > f64::from(u32::MAX) {
            return vm::nil_err(lua, "InvalidTrigger");
        }
        conn.register_hotkey_xx_key(sym as u32, modifiers, &description, &app_id)
    } else if let Some(btn) = tbl_num(opts_tbl, "button") {
        if btn.fract() != 0.0 || btn <= 0.0 || btn > f64::from(u32::MAX) {
            return vm::nil_err(lua, "InvalidTrigger");
        }
        conn.register_hotkey_xx_button(btn as u32, modifiers, &description, &app_id)
    } else {
        return vm::nil_err(lua, "MissingTrigger");
    };

    match res {
        Ok(id) => Ok(MultiValue::from_vec(vec![Value::Integer(id as i32)])),
        Err(err) => vm::nil_err(lua, err.to_string()),
    }
}

fn lua_wl_hotkeys_bind_shortcut(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let Some(Value::Table(opts_tbl)) = args.front() else {
        return vm::nil_err(lua, "expected options table");
    };

    let Some(id) = tbl_str(opts_tbl, "id") else {
        return vm::nil_err(lua, "MissingShortcutId");
    };
    let app_id = tbl_str(opts_tbl, "app_id").unwrap_or_else(|| "hati".to_string());
    let description = tbl_str(opts_tbl, "description").unwrap_or_default();
    let trigger_description = tbl_str(opts_tbl, "trigger_description").unwrap_or_default();

    let mgr = mgr_rc.borrow();
    let Some(wayland) = mgr.wayland.as_ref() else {
        return vm::nil_err(lua, "WaylandUnavailable");
    };
    match wayland.borrow_mut().register_hyprland_shortcut(
        &id,
        &app_id,
        &description,
        &trigger_description,
    ) {
        Ok(bound_id) => Ok(MultiValue::from_vec(vec![Value::Integer(bound_id as i32)])),
        Err(err) => vm::nil_err(lua, err.to_string()),
    }
}

fn lua_wl_hotkeys_unbind(
    mgr_rc: &Rc<RefCell<WindowManager>>,
    _lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let Some(id) = arg_i32(&args, 0, 1, i32::MAX) else {
        return ok_bool(false);
    };
    let ok = mgr_rc
        .borrow()
        .wayland
        .as_ref()
        .is_some_and(|c| c.borrow_mut().hotkeys_mut().unregister(id as u32));
    ok_bool(ok)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn press_callback_can_reenter_window_bindings() {
        let rt = crate::runtime::test_runtime();
        let mgr = &rt.windows;
        let lua = &rt.lua;
        let native = WindowManager::create_native_table(Rc::clone(mgr), lua).expect("table");
        lua.globals().set("native", native).expect("set");

        let (raw_id, result): (i32, Table) = lua
            .load(
                r#"
                local result = {}
                local id = assert(native.window({ width = 320, height = 80 }))
                native.window_on(id, "press", function(x, y, btn)
                    -- Re-entering native while inside a callback must not panic.
                    native.window_clear(id)
                    native.window_rect(id, x, y, 20, 20, 255, 0, 0, 255, 4)
                    native.window_paint(id)
                    result.clicked = btn
                end)
                return id, result
                "#,
            )
            .eval()
            .expect("eval");

        let win_id = WindowId::decode(raw_id).expect("decode");
        WindowManager::on_press(
            mgr,
            lua,
            win_id.index as usize,
            0x110,
            Position { x: 12.0, y: 8.0 },
        );

        let clicked: String = result.get("clicked").expect("clicked");
        assert_eq!(clicked, "left");
        assert!(mgr.borrow().needs_paint(win_id.index as usize));
    }

    #[test]
    fn delete_window_destroys_child_popups_before_parent() {
        let rt = crate::runtime::test_runtime();
        let mgr = &rt.windows;
        let lua = &rt.lua;
        let native = WindowManager::create_native_table(Rc::clone(mgr), lua).expect("table");
        lua.globals().set("native", native).expect("set");

        let (parent_raw, child_raw, grandchild_raw): (i32, i32, i32) = lua
            .load(
                r#"
                local parent = assert(native.window({ width = 320, height = 80 }))
                local child = assert(native.window({ popup = true, parent = parent, width = 120, height = 60 }))
                local grandchild = assert(native.window({ popup = true, parent = child, width = 80, height = 40 }))
                return parent, child, grandchild
                "#,
            )
            .eval()
            .expect("eval");

        let parent_idx = WindowId::decode(parent_raw).expect("parent id").index as usize;
        let child_idx = WindowId::decode(child_raw).expect("child id").index as usize;
        let grandchild_idx = WindowId::decode(grandchild_raw)
            .expect("grandchild id")
            .index as usize;

        mgr.borrow_mut().drain_commands();
        mgr.borrow_mut().delete_window(parent_idx);
        let deleted: Vec<usize> = mgr
            .borrow_mut()
            .drain_commands()
            .into_iter()
            .filter_map(|cmd| match cmd {
                UiCommand::WindowDeleted { index } => Some(index),
                _ => None,
            })
            .collect();

        assert_eq!(deleted, vec![grandchild_idx, child_idx, parent_idx]);
    }

    #[test]
    fn dynamic_overlay_inherits_updated_default_fractional_scale() {
        let rt = crate::runtime::test_runtime();
        let mgr = &rt.windows;
        let lua = &rt.lua;
        let native = WindowManager::create_native_table(Rc::clone(mgr), lua).expect("table");
        lua.globals().set("native", native).expect("set");

        mgr.borrow_mut()
            .set_outputs(&["DP-1".to_string()], &[180], 180);

        let (raw_id, initial_scale, seen): (i32, f64, Table) = lua
            .load(
                r#"
                local seen = {}
                local id, scale = assert(native.window({
                    layer = "overlay",
                    anchor = { "bottom" },
                    width = 600,
                    height = 240,
                    on_scale = function(next_scale)
                        seen.scale = next_scale
                    end,
                }))
                return id, scale, seen
                "#,
            )
            .eval()
            .expect("eval");

        let idx = WindowId::decode(raw_id).expect("decode").index as usize;
        assert!((initial_scale - 1.5).abs() < 1e-6);
        assert_eq!(mgr.borrow().window_scale_num(idx), Some(180));
        assert_eq!(mgr.borrow().windows[idx].width, 900);
        assert_eq!(mgr.borrow().windows[idx].height, 360);

        mgr.borrow_mut().windows[idx].dirty = false;
        WindowManager::on_scale(mgr, lua, idx, 240);
        assert_eq!(mgr.borrow().window_scale_num(idx), Some(240));
        assert!(mgr.borrow().windows[idx].dirty);
        let updated_scale: f64 = seen.get("scale").expect("on_scale fired");
        assert!((updated_scale - 2.0).abs() < 1e-6);

        let mut last_count = 0;
        for _ in 0..8 {
            let (_, count) = mgr.borrow_mut().reset_window_surface_target(idx);
            last_count = count;
        }
        assert_eq!(last_count, 6);
        mgr.borrow_mut().set_window_surface(idx, None);
        assert_eq!(mgr.borrow().windows[idx].render_retry_count, 0);
    }
}
