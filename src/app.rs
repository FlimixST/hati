use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, Instant};

use rustix::event::epoll::EventFlags;
use thiserror::Error;

use crate::platform::{
    PopupPlacement, SCALE_BASE, WaylandConnection, WaylandError, WindowEvent, WindowKind,
};
use crate::runtime::{FdToken, Host, Reactor, ReactorEvent, ReactorOptions, Runtime, RuntimeError};
use crate::sys::Inotify;
use crate::ui::{UiCommand, WindowManager};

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
    let mut rt = Runtime::new(Rc::clone(&reactor), &host, None, SCALE_BASE)?;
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
    rt.windows
        .borrow_mut()
        .set_outputs(&output_names, &output_scales);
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
        reload_at: None,
        start_time: Instant::now(),
        render_frame: 0,
    };

    app.flush_commands();
    if options.hot_reload
        && let Err(err) = app.setup_hot_reload()
    {
        log::warn!("script reload unavailable: {err}");
    }

    let run_result = app.event_loop();
    app.teardown();
    run_result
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
    reload_at: Option<Instant>,
    start_time: Instant,
    render_frame: u64,
}

impl App {
    fn setup_hot_reload(&mut self) -> Result<(), std::io::Error> {
        let inotify = Inotify::new()?;
        // SAFETY: `inotify` stays alive in `self.inotify` until `remove_fd` runs in `teardown`.
        let token = unsafe {
            self.reactor
                .borrow_mut()
                .add_fd(inotify.as_raw_fd(), EventFlags::IN)?
        };
        self.inotify = Some(inotify);
        self.inotify_token = Some(token);
        self.add_script_watches();
        Ok(())
    }

    fn add_script_watches(&mut self) {
        let Some(inotify) = &self.inotify else {
            return;
        };
        let paths = self.rt.module_paths.borrow();
        for path in
            std::iter::once(self.script_path.as_str()).chain(paths.iter().map(String::as_str))
        {
            let Some(parent) = Path::new(path).parent() else {
                continue;
            };
            let parent_str = parent.to_string_lossy();
            let dir = if parent_str.is_empty() {
                "."
            } else {
                parent_str.as_ref()
            };
            if !self.watched_dirs.contains(dir) {
                match inotify.add_dir(dir) {
                    Ok(_) => {
                        self.watched_dirs.insert(dir.to_string());
                    }
                    Err(err) => {
                        log::warn!("failed to watch {dir}: {err}");
                    }
                }
            }
        }
    }

    fn clear_window_surface(&self, index: usize) {
        self.rt.windows.borrow_mut().set_window_surface(index, None);
    }

    fn destroy_all_platform_windows(&mut self) {
        let mut popups = Vec::new();
        let mut parents = Vec::new();
        {
            let conn = self.conn.borrow();
            for (&ui_idx, &plat_id) in &self.window_map {
                let is_popup = conn
                    .window(plat_id)
                    .is_some_and(|w| w.kind == WindowKind::Popup);
                if is_popup {
                    popups.push((ui_idx, plat_id));
                } else {
                    parents.push((ui_idx, plat_id));
                }
            }
        }
        // Wayland xdg-shell requires child popups to be destroyed before their parent.
        let ordered: Vec<(usize, usize)> = popups.into_iter().chain(parents).collect();
        for &(ui_idx, _) in &ordered {
            // Destroy wgpu SurfaceTarget before destroying wl_surface.
            self.clear_window_surface(ui_idx);
            self.conn
                .borrow_mut()
                .capture_mut()
                .clear_window_previews(ui_idx);
        }
        // Drain in-flight GPU work referencing the dropped swapchains before destroying wl_surfaces.
        if !ordered.is_empty()
            && let Some(dev) = self.host.compositor.borrow().device()
        {
            dev.device.poll(wgpu::Maintain::Wait);
        }
        for &(_, plat_id) in &ordered {
            self.conn.borrow_mut().destroy_window(plat_id);
        }
        self.window_map.clear();
        self.platform_to_ui.clear();
    }

    fn reload(&mut self) {
        // Ignore transient empty files created by editors that truncate before writing.
        if let Ok(text) = std::fs::read_to_string(&self.script_path)
            && text.trim().is_empty()
        {
            log::warn!("script reload skipped: {} is empty", self.script_path);
            return;
        }

        let (output_names, output_scales, default_scale) = {
            let c = self.conn.borrow();
            (c.output_names(), c.output_scales(), c.default_scale_num())
        };

        // Attach Wayland before loading so top-level wm, capture, clipboard, and hotkeys work.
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

        // Compile before clearing live Wayland state so syntax or I/O errors leave it intact.
        let entry_fn = match next.compile_file(&self.script_path) {
            Ok(func) => func,
            Err(err) => {
                log::warn!("script reload rejected: {err}");
                return;
            }
        };

        // Clear live bindings before running the new script so identical combos do not
        // collide on Wayland, but keep a snapshot to restore if the script fails at runtime.
        let (hotkey_backup, was_streaming) = {
            let mut conn = self.conn.borrow_mut();
            let backup = conn.hotkeys_mut().take_backup_and_clear();
            let streaming = conn.capture().is_streaming();
            conn.stop_capture_streaming();
            (backup, streaming)
        };

        if let Err(err) = next.run_compiled_file(&self.script_path, entry_fn) {
            log::warn!("script reload rejected: {err}");
            let mut conn = self.conn.borrow_mut();
            conn.restore_hotkeys(hotkey_backup);
            if was_streaming {
                conn.start_capture_streaming();
            } else {
                conn.stop_capture_streaming();
            }
            return;
        }

        self.destroy_all_platform_windows();
        // Drop queued events from destroyed windows before new windows reuse their platform ids.
        let _ = self.conn.borrow_mut().drain_window_events();
        let old = std::mem::replace(&mut self.rt, next);
        drop(old);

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
                        self.conn
                            .borrow_mut()
                            .capture_mut()
                            .clear_window_previews(index);
                        self.clear_window_surface(index);
                        self.conn.borrow_mut().destroy_window(old_plat);
                    }
                    let created = self.conn.borrow_mut().create_window(&options);
                    match created {
                        Ok(plat_id) => {
                            let surf_ptr = self.conn.borrow().window_raw_surface_ptr(plat_id);
                            self.window_map.insert(index, plat_id);
                            self.platform_to_ui.insert(plat_id, index);
                            let opt_ptr = (!surf_ptr.is_null()).then_some(surf_ptr);
                            self.rt
                                .windows
                                .borrow_mut()
                                .set_window_surface(index, opt_ptr);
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
                        self.clear_window_surface(index);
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
                    self.clear_window_surface(index);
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
                            wm.set_window_surface(index, (!surf_ptr.is_null()).then_some(surf_ptr));
                            if let Some(win) = wm.windows.get_mut(index) {
                                win.dirty = true;
                            }
                        }
                        Err(err) => log::warn!("popup {index}: {err}"),
                    }
                }
                UiCommand::PopupHide { index } => {
                    self.clear_window_surface(index);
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
        for mut ev in events {
            let plat_id = *event_window_id_mut(&mut ev);
            let Some(&ui_idx) = self.platform_to_ui.get(&plat_id) else {
                continue;
            };
            *event_window_id_mut(&mut ev) = ui_idx;

            match ev {
                WindowEvent::PopupDone { .. } => {
                    self.clear_window_surface(ui_idx);
                    self.conn.borrow_mut().hide_popup(plat_id);
                    WindowManager::on_dismiss(&self.rt.windows, &self.rt.lua, ui_idx);
                }
                WindowEvent::Closed { .. } => {
                    let expected_gen = self
                        .rt
                        .windows
                        .borrow()
                        .windows
                        .get(ui_idx)
                        .filter(|w| w.active)
                        .map(|w| w.generation);
                    self.conn
                        .borrow_mut()
                        .capture_mut()
                        .clear_window_previews(ui_idx);
                    WindowManager::on_close(&self.rt.windows, &self.rt.lua, ui_idx);
                    if let Some(expected_gen) = expected_gen {
                        let mut wm = self.rt.windows.borrow_mut();
                        if wm
                            .windows
                            .get(ui_idx)
                            .is_some_and(|w| w.active && w.generation == expected_gen)
                        {
                            // Queue post-order WindowDeleted commands so child popups close first.
                            wm.delete_window(ui_idx);
                        }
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
                    WindowManager::dispatch_window_event(&self.rt.windows, &self.rt.lua, other);
                }
            }
        }
    }

    fn render_windows(&mut self) -> Option<f64> {
        let mut next_paint: Option<f64> = None;
        let now_s = self.start_time.elapsed().as_secs_f64();
        self.render_frame = self.render_frame.wrapping_add(1).max(1);
        let frame_id = self.render_frame;

        for (&ui_idx, &plat_id) in &self.window_map {
            let Some((mapped, configured, pending_frame, mut lw, mut lh, mut scale)) =
                window_render_state(&self.conn.borrow(), plat_id)
            else {
                continue;
            };

            if !mapped || !configured || pending_frame || lw <= 0 || lh <= 0 {
                continue;
            }
            let Some(deadline) = self.rt.windows.borrow().paint_deadline(ui_idx) else {
                continue;
            };
            if deadline.is_finite() && deadline > now_s + 0.0005 {
                next_paint = Some(next_paint.map_or(deadline, |next| next.min(deadline)));
                continue;
            }
            if self.rt.windows.borrow().has_frame_callback(ui_idx) {
                WindowManager::on_frame(&self.rt.windows, &self.rt.lua, ui_idx, now_s);
                let alive = self
                    .rt
                    .windows
                    .borrow()
                    .windows
                    .get(ui_idx)
                    .is_some_and(|w| w.active && w.surface.is_some());
                if !alive {
                    continue;
                }
                let Some((mapped, configured, pending_frame, new_lw, new_lh, new_scale)) =
                    window_render_state(&self.conn.borrow(), plat_id)
                else {
                    continue;
                };
                if !mapped || !configured || pending_frame || new_lw <= 0 || new_lh <= 0 {
                    continue;
                }
                lw = new_lw;
                lh = new_lh;
                scale = new_scale;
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
                    // Reset swapchain and pending frame so transient WSI errors recover on retry.
                    self.rt
                        .windows
                        .borrow_mut()
                        .reset_window_surface_target(ui_idx);
                    self.conn.borrow_mut().cancel_window_frame(plat_id);
                    let retry_at = now_s + 0.016;
                    next_paint = Some(next_paint.map_or(retry_at, |next| next.min(retry_at)));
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
        let revision = self.conn.borrow_mut().capture_mut().take_changed_revision();
        if let Some(revision) = revision {
            WindowManager::notify_wl_capture_changed(&self.rt.windows, &self.rt.lua, revision);
        }

        WindowManager::pump_hotkeys(&self.rt.windows, &self.rt.lua);
        WindowManager::pump_images(&self.rt.windows, &self.rt.lua);

        if let Some(at) = self.reload_at
            && Instant::now() >= at
        {
            self.reload_at = None;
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
            let paint_timeout = next_paint.and_then(|deadline| {
                if !deadline.is_finite() {
                    return None;
                }
                let rem = (deadline - self.start_time.elapsed().as_secs_f64()).max(0.0);
                Some(Duration::try_from_secs_f64(rem).unwrap_or(Duration::ZERO))
            });
            let reload_timeout = self
                .reload_at
                .map(|at| at.saturating_duration_since(Instant::now()));
            let timeout = match (paint_timeout, reload_timeout) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            };
            self.reactor.borrow_mut().poll(timeout, &mut events)?;

            let wl_token = self.conn.borrow().fd_token();
            let inotify_token = self.inotify_token;

            for ev in events.drain(..) {
                match ev {
                    ReactorEvent::Signal => break,
                    ReactorEvent::Wake => {}
                    ReactorEvent::Fd { token, flags } if Some(token) == wl_token => {
                        let mut r = self.reactor.borrow_mut();
                        self.conn.borrow_mut().handle_fd_event(flags, &mut r)?;
                    }
                    ReactorEvent::Fd { token, .. } if Some(token) == inotify_token => {
                        if let Some(inotify) = &self.inotify {
                            let mut changed = false;
                            let overflowed = inotify.drain(|_, name| {
                                if name.ends_with(".luau") {
                                    changed = true;
                                }
                            });
                            if changed || overflowed {
                                self.reload_at = Some(Instant::now() + Duration::from_millis(60));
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

fn window_render_state(
    conn: &WaylandConnection,
    plat_id: usize,
) -> Option<(bool, bool, bool, i32, i32, f64)> {
    conn.window(plat_id).map(|w| {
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
}

fn event_window_id_mut(ev: &mut WindowEvent) -> &mut usize {
    match ev {
        WindowEvent::Button { window_id, .. }
        | WindowEvent::Motion { window_id, .. }
        | WindowEvent::Scroll { window_id, .. }
        | WindowEvent::Key { window_id, .. }
        | WindowEvent::KeyboardLeave { window_id }
        | WindowEvent::Resize { window_id, .. }
        | WindowEvent::Scale { window_id, .. }
        | WindowEvent::PopupDone { window_id }
        | WindowEvent::Closed { window_id } => window_id,
    }
}
