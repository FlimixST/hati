use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, Instant};

use rustix::event::epoll::EventFlags;
use thiserror::Error;

use crate::platform::{
    CapturedImage, HotkeyEvent, Modifiers, PopupPlacement, WaylandConnection, WaylandError,
    WindowEvent, WindowKind, WmSnapshot, XxModifiers,
};
use crate::runtime::{
    FdToken, Host, Reactor, ReactorEvent, ReactorOptions, Runtime, RuntimeError,
};
use crate::sys::Inotify;
use crate::ui::{
    GlobalShortcutSpec, HotkeyTrigger, PlatformBridge, PreviewTexture, UiCommand, WindowManager,
    XxHotkeySpec,
};

#[derive(Debug, Error)]
pub enum AppError {
    #[error("runtime error: {0}")]
    Runtime(#[from] RuntimeError),
    #[error("wayland error: {0}")]
    Wayland(#[from] WaylandError),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

pub struct RunOptions {
    pub script_path: String,
    pub hot_reload: bool,
}

/// Validates and runs a Luau script once in headless mode without connecting to Wayland.
pub fn check_script(script_path: &str) -> Result<(), AppError> {
    let reactor = Rc::new(RefCell::new(Reactor::new(ReactorOptions {
        handle_signals: false,
    })?));
    let host = Host::new(reactor.borrow().waker());
    let mut rt = Runtime::new(Rc::clone(&reactor), &host, None, 120)?;
    rt.windows.borrow_mut().set_outputs(&[], &[]);
    rt.load_file(script_path)?;
    drop(rt);
    host.shutdown();
    Ok(())
}

/// Runs the Wayland desktop shell event loop with optional hot reload.
pub fn run(options: RunOptions) -> Result<(), AppError> {
    let reactor = Rc::new(RefCell::new(Reactor::new(ReactorOptions {
        handle_signals: true,
    })?));
    let waker = reactor.borrow().waker();
    let host = Host::new(waker);

    let conn = {
        let mut r = reactor.borrow_mut();
        Rc::new(RefCell::new(WaylandConnection::connect(&mut r)?))
    };

    let (output_names, output_scales, default_scale) = {
        let c = conn.borrow();
        (c.output_names(), c.output_scales(), c.default_scale_num())
    };

    let mut rt = Runtime::new(
        Rc::clone(&reactor),
        &host,
        Some(Rc::clone(&conn)),
        default_scale,
    )?;
    attach_bridge(&rt, Rc::clone(&conn), &output_names, &output_scales);
    rt.load_file(&options.script_path)?;

    let mut app = App {
        reactor: Rc::clone(&reactor),
        host,
        conn: Rc::clone(&conn),
        rt,
        script_path: options.script_path,
        window_map: HashMap::new(),
        platform_to_ui: HashMap::new(),
        inotify: None,
        inotify_token: None,
        watched_dirs: HashSet::new(),
        reload_pending: false,
        start_time: Instant::now(),
        render_frame: 0,
    };

    app.flush_commands();
    if options.hot_reload && let Err(err) = app.setup_hot_reload() {
        log::warn!("script reload unavailable: {err}");
    }

    let run_result = app.event_loop();
    app.teardown();
    run_result
}

fn attach_bridge(
    rt: &Runtime,
    conn: Rc<RefCell<WaylandConnection>>,
    output_names: &[String],
    output_scales: &[u32],
) {
    let display_ptr = conn.borrow().raw_display_ptr();
    let mut wm = rt.windows.borrow_mut();
    wm.set_wayland_display(if display_ptr.is_null() {
        None
    } else {
        Some(display_ptr)
    });
    wm.set_outputs(output_names, output_scales);
    wm.set_bridge(Box::new(WaylandBridge { conn }));
}

fn modifiers_to_xx(mods: Modifiers) -> XxModifiers {
    let mut bits = 0u32;
    if mods.shift {
        bits |= XxModifiers::Shift.bits();
    }
    if mods.ctrl {
        bits |= XxModifiers::Ctrl.bits();
    }
    if mods.alt {
        bits |= XxModifiers::Alt.bits();
    }
    if mods.super_key {
        bits |= XxModifiers::Super.bits();
    }
    XxModifiers::from_bits_truncate(bits)
}

struct WaylandBridge {
    conn: Rc<RefCell<WaylandConnection>>,
}

impl PlatformBridge for WaylandBridge {
    fn wayland_display_ptr(&self) -> Option<*mut c_void> {
        let ptr = self.conn.borrow().raw_display_ptr();
        if ptr.is_null() { None } else { Some(ptr) }
    }

    fn clipboard_get(&mut self) -> Option<String> {
        self.conn.borrow().get_clipboard()
    }

    fn clipboard_set_text(&mut self, text: &str) -> bool {
        self.conn.borrow_mut().set_clipboard(text)
    }

    fn clipboard_set_png(&mut self, png_bytes: &[u8]) -> bool {
        self.conn.borrow_mut().set_clipboard_png(png_bytes)
    }

    fn capture_output_rgba(&mut self, output_name: &str) -> Result<CapturedImage, String> {
        self.conn
            .borrow_mut()
            .capture_output_rgba(output_name)
            .map_err(|e| e.to_string())
    }

    fn wm_available(&self) -> bool {
        self.conn.borrow().wm_available()
    }

    fn wm_state(&self) -> WmSnapshot {
        self.conn.borrow().wm_snapshot()
    }

    fn wm_focus_workspace(&mut self, target: &str) -> bool {
        self.conn.borrow().wm_activate_workspace(target)
    }

    fn wm_focus_window(&mut self, id: u32) -> bool {
        let id_str = id.to_string();
        self.conn.borrow().wm_activate_window(&id_str)
    }

    fn wm_close_window(&mut self, id: u32) -> bool {
        let id_str = id.to_string();
        self.conn.borrow().wm_close_window(&id_str)
    }

    fn capture_available(&self) -> bool {
        self.conn.borrow().capture().available()
    }

    fn capture_start(&mut self, _max_dim: u32, device: Option<&mani::gpu::Device>) -> u32 {
        let mut conn = self.conn.borrow_mut();
        if let Some(dev) = device {
            conn.capture_mut().set_gpu_device(&dev.device);
        }
        conn.start_capture_streaming()
    }

    fn capture_stop(&mut self) {
        self.conn.borrow_mut().stop_capture_streaming();
    }

    fn capture_refresh(&mut self, _max_dim: u32, device: Option<&mani::gpu::Device>) -> u32 {
        let mut conn = self.conn.borrow_mut();
        if let Some(dev) = device {
            conn.capture_mut().set_gpu_device(&dev.device);
        }
        conn.refresh_capture_all()
    }

    fn capture_revision(&self) -> u64 {
        self.conn.borrow().capture().ready_revision
    }

    fn capture_acquire_preview(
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
        Some(PreviewTexture {
            view: gpu.view,
            width: gpu.width,
            height: gpu.height,
            force_opaque: gpu.force_opaque,
        })
    }

    fn hotkeys_ready(&self) -> bool {
        self.conn.borrow().hotkeys().available()
    }

    fn hotkeys_protocols(&self) -> (bool, bool) {
        let conn = self.conn.borrow();
        let hk = conn.hotkeys();
        (hk.has_xx(), hk.has_hyprland())
    }

    fn hotkeys_bind_xx(&mut self, spec: XxHotkeySpec) -> Result<u32, String> {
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

    fn hotkeys_bind_shortcut(&mut self, spec: GlobalShortcutSpec) -> Result<u32, String> {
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

    fn hotkeys_unbind(&mut self, id: u32) -> bool {
        self.conn.borrow_mut().hotkeys_mut().unregister(id)
    }

    fn hotkeys_drain_events(&mut self) -> Vec<HotkeyEvent> {
        self.conn.borrow_mut().hotkeys_mut().drain_events()
    }
}

struct App {
    reactor: Rc<RefCell<Reactor>>,
    host: Host,
    conn: Rc<RefCell<WaylandConnection>>,
    rt: Runtime,
    script_path: String,
    window_map: HashMap<usize, usize>,
    platform_to_ui: HashMap<usize, usize>,
    inotify: Option<Inotify>,
    inotify_token: Option<FdToken>,
    watched_dirs: HashSet<String>,
    reload_pending: bool,
    start_time: Instant,
    render_frame: u64,
}

impl App {
    fn setup_hot_reload(&mut self) -> Result<(), std::io::Error> {
        let inotify = Inotify::new()?;
        let token = self
            .reactor
            .borrow_mut()
            .add_fd(inotify.as_raw_fd(), EventFlags::IN)?;
        self.inotify = Some(inotify);
        self.inotify_token = Some(token);
        self.add_script_watches();
        Ok(())
    }

    fn add_script_watches(&mut self) {
        let Some(inotify) = &self.inotify else {
            return;
        };
        let mut dirs = Vec::new();
        if let Some(parent) = Path::new(&self.script_path).parent() {
            let p = parent.to_string_lossy().into_owned();
            dirs.push(if p.is_empty() { ".".to_string() } else { p });
        }
        for path in self.rt.module_paths() {
            if let Some(parent) = Path::new(&path).parent() {
                let p = parent.to_string_lossy().into_owned();
                dirs.push(if p.is_empty() { ".".to_string() } else { p });
            }
        }
        for dir in dirs {
            if self.watched_dirs.contains(&dir) {
                continue;
            }
            if inotify.add_dir(&dir).is_ok() {
                self.watched_dirs.insert(dir);
            }
        }
    }

    fn destroy_all_platform_windows(&mut self) {
        let mut wm = self.rt.windows.borrow_mut();
        for (&ui_idx, &plat_id) in &self.window_map {
            // Destroy wgpu SurfaceTarget before destroying wl_surface.
            if ui_idx < wm.windows.len() {
                wm.windows[ui_idx].surface_target = None;
                wm.windows[ui_idx].surface = None;
            }
            self.conn.borrow_mut().capture_mut().clear_window_previews(ui_idx);
            self.conn.borrow_mut().destroy_window(plat_id);
        }
        self.window_map.clear();
        self.platform_to_ui.clear();
    }

    fn reload(&mut self) {
        let (output_names, output_scales, default_scale) = {
            let c = self.conn.borrow();
            (c.output_names(), c.output_scales(), c.default_scale_num())
        };

        // Build and validate the new session on the same Host before touching live windows.
        let mut next = match Runtime::new(
            Rc::clone(&self.reactor),
            &self.host,
            Some(Rc::clone(&self.conn)),
            default_scale,
        ) {
            Ok(rt) => rt,
            Err(err) => {
                log::warn!("script reload rejected: {err}");
                return;
            }
        };
        next.windows
            .borrow_mut()
            .set_outputs(&output_names, &output_scales);

        if let Err(err) = next.load_file(&self.script_path) {
            log::warn!("script reload rejected: {err}");
            return;
        }

        self.conn.borrow_mut().hotkeys_mut().clear_all();
        self.destroy_all_platform_windows();
        let old = std::mem::replace(&mut self.rt, next);
        drop(old);

        attach_bridge(&self.rt, Rc::clone(&self.conn), &output_names, &output_scales);
        self.flush_commands();
        self.add_script_watches();
        log::info!("reloaded {}", self.script_path);
    }

    fn flush_commands(&mut self) {
        let commands = self.rt.windows.borrow_mut().drain_commands();
        for cmd in commands {
            match cmd {
                UiCommand::WindowCreated {
                    index,
                    options,
                    popup: _,
                } => {
                    if let Some(old_plat) = self.window_map.remove(&index) {
                        self.platform_to_ui.remove(&old_plat);
                        self.rt.windows.borrow_mut().windows[index].surface_target = None;
                        self.rt.windows.borrow_mut().set_window_surface(index, None);
                        self.conn.borrow_mut().destroy_window(old_plat);
                    }
                    let created = self.conn.borrow_mut().create_window(&options);
                    match created {
                        Ok(plat_id) => {
                            let surf_ptr = self.conn.borrow().window_raw_surface_ptr(plat_id);
                            self.window_map.insert(index, plat_id);
                            self.platform_to_ui.insert(plat_id, index);
                            let opt_ptr = if surf_ptr.is_null() {
                                None
                            } else {
                                Some(surf_ptr)
                            };
                            self.rt.windows.borrow_mut().set_window_surface(index, opt_ptr);
                        }
                        Err(err) => {
                            log::warn!("create window {index}: {err}");
                        }
                    }
                }
                UiCommand::WindowConfigured { index, options } => {
                    if let Some(&plat_id) = self.window_map.get(&index) {
                        self.conn
                            .borrow_mut()
                            .apply_window_options(plat_id, &options);
                    }
                }
                UiCommand::WindowDeleted { index } => {
                    self.conn
                        .borrow_mut()
                        .capture_mut()
                        .clear_window_previews(index);
                    if let Some(plat_id) = self.window_map.remove(&index) {
                        self.platform_to_ui.remove(&plat_id);
                        self.rt.windows.borrow_mut().windows[index].surface_target = None;
                        self.rt.windows.borrow_mut().set_window_surface(index, None);
                        self.conn.borrow_mut().destroy_window(plat_id);
                    }
                }
                UiCommand::WindowStartMove { index } => {
                    if let Some(&plat_id) = self.window_map.get(&index) {
                        self.conn.borrow().start_window_move(plat_id);
                    }
                }
                UiCommand::PopupShow { index, anchor } => {
                    let (popup_info, plat_id) = {
                        let wm = self.rt.windows.borrow();
                        let info = wm.windows.get(index).and_then(|w| w.popup);
                        (info, self.window_map.get(&index).copied())
                    };
                    let (Some(info), Some(plat_id)) = (popup_info, plat_id) else {
                        continue;
                    };
                    let Some(&parent_plat_id) = self.window_map.get(&info.parent) else {
                        continue;
                    };
                    // Drop swapchain before recreating wl_surface to satisfy NVIDIA WSI.
                    {
                        let mut wm = self.rt.windows.borrow_mut();
                        wm.windows[index].surface_target = None;
                        wm.set_window_surface(index, None);
                    }
                    let serial = self.conn.borrow().last_serial();
                    let placement = PopupPlacement {
                        anchor,
                        serial,
                        alignment: info.alignment,
                    };
                    let show_res = {
                        let mut conn = self.conn.borrow_mut();
                        conn.hide_popup(plat_id);
                        conn.show_popup(plat_id, parent_plat_id, placement)
                    };
                    match show_res {
                        Ok(()) => {
                            let surf_ptr = self.conn.borrow().window_raw_surface_ptr(plat_id);
                            let mut wm = self.rt.windows.borrow_mut();
                            wm.set_window_surface(
                                index,
                                if surf_ptr.is_null() {
                                    None
                                } else {
                                    Some(surf_ptr)
                                },
                            );
                            wm.windows[index].dirty = true;
                        }
                        Err(err) => log::warn!("popup {index}: {err}"),
                    }
                }
                UiCommand::PopupHide { index } => {
                    {
                        let mut wm = self.rt.windows.borrow_mut();
                        if index < wm.windows.len() {
                            wm.windows[index].surface_target = None;
                            wm.set_window_surface(index, None);
                        }
                    }
                    if let Some(&plat_id) = self.window_map.get(&index) {
                        self.conn.borrow_mut().hide_popup(plat_id);
                    }
                }
                UiCommand::SetCursor(shape) => {
                    self.conn.borrow().set_cursor_shape(shape);
                }
            }
        }
    }

    fn dispatch_wayland_events(&mut self) {
        let events = self.conn.borrow_mut().drain_window_events();
        for ev in events {
            let plat_id = match &ev {
                WindowEvent::Button { window_id, .. }
                | WindowEvent::Motion { window_id, .. }
                | WindowEvent::Scroll { window_id, .. }
                | WindowEvent::Key { window_id, .. }
                | WindowEvent::KeyboardLeave { window_id }
                | WindowEvent::Resize { window_id, .. }
                | WindowEvent::Scale { window_id, .. }
                | WindowEvent::PopupDone { window_id }
                | WindowEvent::Closed { window_id } => *window_id,
            };
            let Some(&ui_idx) = self.platform_to_ui.get(&plat_id) else {
                continue;
            };

            match ev {
                WindowEvent::PopupDone { .. } => {
                    {
                        let mut wm = self.rt.windows.borrow_mut();
                        if ui_idx < wm.windows.len() {
                            wm.windows[ui_idx].surface_target = None;
                            wm.set_window_surface(ui_idx, None);
                        }
                    }
                    self.conn.borrow_mut().hide_popup(plat_id);
                    WindowManager::on_dismiss(&self.rt.windows, &self.rt.lua, ui_idx);
                }
                WindowEvent::Closed { .. } => {
                    self.conn
                        .borrow_mut()
                        .capture_mut()
                        .clear_window_previews(ui_idx);
                    WindowManager::on_close(&self.rt.windows, &self.rt.lua, ui_idx);
                    {
                        let mut wm = self.rt.windows.borrow_mut();
                        if ui_idx < wm.windows.len() && wm.windows[ui_idx].active {
                            wm.delete_window(ui_idx);
                        }
                    }
                    if let Some(pid) = self.window_map.remove(&ui_idx) {
                        self.platform_to_ui.remove(&pid);
                        self.conn.borrow_mut().destroy_window(pid);
                    }
                }
                WindowEvent::KeyboardLeave { .. } => {
                    let is_layer = self
                        .conn
                        .borrow()
                        .window(plat_id)
                        .is_some_and(|w| w.kind == WindowKind::Layer);
                    if is_layer {
                        WindowManager::on_dismiss(&self.rt.windows, &self.rt.lua, ui_idx);
                    }
                }
                other => {
                    let remapped = remap_event_window_id(other, ui_idx);
                    WindowManager::dispatch_window_event(&self.rt.windows, &self.rt.lua, remapped);
                }
            }
        }
    }

    fn render_windows(&mut self) -> Option<f64> {
        let mut next_paint: Option<f64> = None;
        let now_s = self.start_time.elapsed().as_secs_f64();
        self.render_frame = self.render_frame.wrapping_add(1).max(1);
        let frame_id = self.render_frame;
        let pairs: Vec<(usize, usize)> = self
            .window_map
            .iter()
            .map(|(&ui_idx, &plat_id)| (ui_idx, plat_id))
            .collect();

        for (ui_idx, plat_id) in pairs {
            let Some((mapped, configured, pending_frame, lw, lh, scale)) =
                self.conn.borrow().window(plat_id).map(|w| {
                    let lw = if w.width > 0 {
                        w.width
                    } else {
                        w.requested_width
                    };
                    let lh = if w.height > 0 {
                        w.height
                    } else {
                        w.requested_height
                    };
                    let pending = w.surface.as_ref().is_some_and(|s| s.has_pending_frame());
                    let scale = w.surface.as_ref().map(|s| s.scale_factor()).unwrap_or(1.0);
                    (w.mapped, w.configured, pending, lw, lh, scale)
                })
            else {
                continue;
            };

            if !mapped || !configured || pending_frame {
                continue;
            }

            if lw <= 0 || lh <= 0 {
                continue;
            }
            let Some(deadline) = self.rt.windows.borrow().paint_deadline(ui_idx) else {
                continue;
            };
            if deadline > now_s + 0.0005 {
                next_paint = Some(next_paint.map_or(deadline, |next| next.min(deadline)));
                continue;
            }
            if self.rt.windows.borrow().has_frame_callback(ui_idx) {
                WindowManager::on_frame(&self.rt.windows, &self.rt.lua, ui_idx, now_s);
            }

            let pw = ((lw as f64) * scale).round().max(1.0) as u32;
            let ph = ((lh as f64) * scale).round().max(1.0) as u32;
            {
                let mut conn = self.conn.borrow_mut();
                conn.set_window_viewport_destination(plat_id, lw, lh);
                conn.request_window_frame(plat_id);
            }

            // SAFETY: Wayland display and wl_surface remain valid while in window_map.
            let res = unsafe {
                self.rt
                    .windows
                    .borrow_mut()
                    .render_gpu(ui_idx, pw, ph, now_s, frame_id)
            };
            match res {
                Ok(()) => {
                    self.conn
                        .borrow_mut()
                        .capture_mut()
                        .commit_rendered_previews(ui_idx);
                }
                Err(err) => {
                    log::error!("render failed on window {ui_idx}: {err}");
                }
            }
        }
        next_paint
    }

    fn update(&mut self) -> Result<Option<f64>, AppError> {
        let outputs_dirty = self.conn.borrow_mut().take_outputs_dirty();
        let scale_dirty = self.conn.borrow_mut().take_scale_dirty();
        if outputs_dirty || scale_dirty {
            let (names, scales) = {
                let c = self.conn.borrow();
                (c.output_names(), c.output_scales())
            };
            self.rt.windows.borrow_mut().set_outputs(&names, &scales);
            WindowManager::notify_outputs_changed(&self.rt.windows, &self.rt.lua);
        }

        if self.conn.borrow_mut().take_wm_dirty() {
            WindowManager::notify_wl_wm_changed(&self.rt.windows, &self.rt.lua);
        }
        if self.conn.borrow_mut().capture_mut().take_dirty() {
            WindowManager::notify_wl_capture_changed(&self.rt.windows, &self.rt.lua);
        }

        WindowManager::pump_hotkeys(&self.rt.windows, &self.rt.lua);
        WindowManager::pump_images(&self.rt.windows, &self.rt.lua);

        if self.reload_pending {
            self.reload_pending = false;
            self.reload();
        }

        self.rt.pump();
        self.dispatch_wayland_events();
        self.flush_commands();
        let next_paint = self.render_windows();
        self.conn.borrow_mut().pump_capture_streaming();

        let mut reactor = self.reactor.borrow_mut();
        self.conn.borrow_mut().prepare_wait(&mut reactor)?;
        Ok(next_paint)
    }

    fn event_loop(&mut self) -> Result<(), AppError> {
        self.reactor.borrow_mut().set_running(true);
        let mut events = Vec::with_capacity(64);

        while self.reactor.borrow().is_running() {
            let next_paint = self.update()?;
            if !self.reactor.borrow().is_running() {
                break;
            }

            // No Wayland callback is pending for a frame deferred by fps_limit.
            let timeout = next_paint.map(|deadline| {
                Duration::from_secs_f64((deadline - self.start_time.elapsed().as_secs_f64()).max(0.0))
            });
            self.reactor.borrow_mut().poll(timeout, &mut events)?;

            let wl_token = self.conn.borrow().fd_token();
            let inotify_token = self.inotify_token;

            for ev in events.drain(..) {
                match ev {
                    ReactorEvent::Signal => {
                        self.reactor.borrow_mut().set_running(false);
                        break;
                    }
                    ReactorEvent::Wake => {}
                    ReactorEvent::Fd { token, flags, .. } if Some(token) == wl_token => {
                        let mut r = self.reactor.borrow_mut();
                        self.conn.borrow_mut().handle_fd_event(flags, &mut r)?;
                    }
                    ReactorEvent::Fd { token, .. } if Some(token) == inotify_token => {
                        if let Some(inotify) = &self.inotify {
                            let mut changed = false;
                            inotify.drain(|_, name| {
                                if name.ends_with(".luau") {
                                    changed = true;
                                }
                            });
                            if changed {
                                self.reload_pending = true;
                            }
                        }
                    }
                    ReactorEvent::Timer { token } => {
                        let handled = {
                            let mut r = self.reactor.borrow_mut();
                            self.conn.borrow_mut().handle_timer_event(token, &mut r)
                        };
                        if !handled {
                            self.rt.dispatch_event(ev);
                        }
                    }
                    other => {
                        self.rt.dispatch_event(other);
                    }
                }
            }

            // Cancel any unconsumed read guard when the Wayland fd did not wake this iteration.
            self.conn.borrow_mut().cancel_read();
        }
        Ok(())
    }

    fn teardown(&mut self) {
        if let Some(token) = self.inotify_token.take() {
            self.reactor.borrow_mut().remove_fd(token);
        }
        self.inotify = None;

        self.conn.borrow_mut().hotkeys_mut().clear_all();
        // Release GPU-imported DMA-BUF textures before destroying the WebGPU device.
        self.conn.borrow_mut().stop_capture_streaming();
        self.destroy_all_platform_windows();
        self.rt.shutdown();
        self.host.shutdown();

        let mut r = self.reactor.borrow_mut();
        self.conn.borrow_mut().shutdown(&mut r);
    }
}

fn remap_event_window_id(ev: WindowEvent, ui_idx: usize) -> WindowEvent {
    match ev {
        WindowEvent::Button {
            button,
            down,
            position,
            ..
        } => WindowEvent::Button {
            window_id: ui_idx,
            button,
            down,
            position,
        },
        WindowEvent::Motion { position, .. } => WindowEvent::Motion {
            window_id: ui_idx,
            position,
        },
        WindowEvent::Scroll {
            position, dy, dx, ..
        } => WindowEvent::Scroll {
            window_id: ui_idx,
            position,
            dy,
            dx,
        },
        WindowEvent::Key {
            name, text, mods, ..
        } => WindowEvent::Key {
            window_id: ui_idx,
            name,
            text,
            mods,
        },
        WindowEvent::KeyboardLeave { .. } => WindowEvent::KeyboardLeave { window_id: ui_idx },
        WindowEvent::Resize { width, height, .. } => WindowEvent::Resize {
            window_id: ui_idx,
            width,
            height,
        },
        WindowEvent::Scale { scale_num, .. } => WindowEvent::Scale {
            window_id: ui_idx,
            scale_num,
        },
        WindowEvent::PopupDone { .. } => WindowEvent::PopupDone { window_id: ui_idx },
        WindowEvent::Closed { .. } => WindowEvent::Closed { window_id: ui_idx },
    }
}
