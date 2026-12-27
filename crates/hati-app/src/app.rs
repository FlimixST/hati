//! Single-threaded epoll application loop, UI rendering, event dispatch, and clean shutdown.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use hati_core::{ReactorEvent, TimerToken, WindowId};
use hati_gfx::{
    Compositor, CompositorError, SceneId, encode_blit, encode_blit_uv, encode_custom_post,
};
use hati_services::{AudioEvent, DbusEvent, FsWatchEvent, IpcEvent, ProcessEvent};
use hati_ui::{CanvasDrawer, LayoutBox, PreviewResolver, UiEvent, paint_tree};
use hati_wayland::{HotkeyEvent, WaylandError, WindowEvent};
use mani::gpu::{GpuContext, GpuTexture};
use mani::render2d::kurbo::Affine;
use mani::render2d::{peniko, vello};
use mlua::{Function, Lua, Value};
use thiserror::Error;

use crate::error_surface;
use crate::hot_reload::{HotReloadTransaction, HotReloadWatcher};
use crate::perf::{FrameReason, FrameTimings, PerfTracker, elapsed_us};
use crate::runtime::platform::wm_snapshot_to_lua;
use crate::runtime::scene::NodeHandle;
use crate::runtime::services::{
    IpcConnHandle, dbus_value_to_lua, lua_to_dbus_value, mixer_snapshot_to_lua,
    spectrum_frame_to_lua,
};
use crate::runtime::ui_bridge::{
    CanvasCmd, CanvasCtx, parse_ui_tree, prepare_canvas_shaders, replay_canvas_cmds,
};
use crate::runtime::{HostState, Runtime, RuntimeError, SharedHost, SharedVm};

const RENDER_RETRY_MAX: u32 = 6;
const FRAME_INTERVAL_SEC: f64 = 1.0 / 60.0;
const FRAME_DEADLINE_EPSILON_SEC: f64 = 0.0005;
const CARET_BLINK_INTERVAL: Duration = Duration::from_millis(530);

#[derive(Debug, Clone)]
pub struct RunOptions {
    pub script_path: String,
    pub hot_reload: bool,
    pub perf: bool,
}

#[derive(Debug, Error)]
pub enum AppError {
    #[error("wayland error: {0}")]
    Wayland(#[from] WaylandError),
    #[error("runtime error: {0}")]
    Runtime(#[from] RuntimeError),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

/// Validates syntax of `script_path` in a headless Luau VM without connecting to Wayland.
pub fn check_script(script_path: &str) -> Result<(), AppError> {
    let path = Path::new(script_path);
    let base_dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf();
    let rt = Runtime::new_headless(base_dir)?;
    let _ = rt.compile_file(path)?;
    Ok(())
}

/// Runs the Wayland desktop shell loop for `options.script_path`.
pub fn run(options: RunOptions) -> Result<(), AppError> {
    let script_path = PathBuf::from(&options.script_path);
    let base_dir = script_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf();

    let host = Rc::new(RefCell::new(HostState::new_wayland()?));
    host.borrow_mut().assets.set_base_dir(&base_dir);
    host.borrow_mut().reactor.set_running(true);

    let mut watcher = if options.hot_reload {
        match HotReloadWatcher::new(&mut host.borrow_mut().reactor, &script_path) {
            Ok(w) => Some(w),
            Err(err) => {
                log::warn!("hot reload disabled: {err}");
                None
            }
        }
    } else {
        None
    };

    let mut runtime = Runtime::new(Rc::clone(&host), &base_dir)?;
    if let Err(err) = runtime.exec_file(&script_path) {
        if options.hot_reload && !error_surface::is_headless_stderr() {
            let msg = err.to_string();
            log::error!("startup script error: {msg}");
            let mut h = host.borrow_mut();
            let _ = error_surface::show_error_banner(&mut h, "Script error", &msg);
        } else {
            shutdown_all(&host, &mut watcher, &runtime);
            return Err(AppError::Runtime(err));
        }
    }

    let mut events = Vec::with_capacity(64);
    let mut last_tick = Instant::now();
    let mut next_frame_at: Option<Instant> = None;
    let mut next_caret_blink_at: Option<Instant> = None;
    let mut perf = PerfTracker::new(options.perf);

    // Top-level event loop runs until SIGINT/SIGTERM or Wayland hangup.
    loop {
        if !host.borrow().reactor.is_running() {
            break;
        }

        let wl_has_work = {
            let mut h = host.borrow_mut();
            let h_ref = &mut *h;
            match h_ref.wayland.as_mut() {
                Some(wl) => match wl.prepare_wait(&mut h_ref.reactor) {
                    Ok(work) => work,
                    Err(err) => {
                        log::error!("wayland prepare_wait failed: {err}");
                        break;
                    }
                },
                None => false,
            }
        };

        let timeout = compute_poll_timeout(&host, wl_has_work, next_frame_at, next_caret_blink_at);
        perf.record_poll(timeout, wl_has_work);
        let poll_res = {
            let mut h = host.borrow_mut();
            h.reactor.poll(timeout, &mut events)
        };
        if let Err(err) = poll_res {
            log::error!("reactor poll failed: {err}");
            break;
        }

        let mut fired_timers: Vec<TimerToken> = Vec::new();
        let mut fs_events: Vec<FsWatchEvent> = Vec::new();
        let mut proc_events: Vec<ProcessEvent> = Vec::new();
        let mut ipc_events: Vec<IpcEvent> = Vec::new();
        let mut wayland_dead = false;

        for &ev in &events {
            if let Some(w) = watcher.as_mut()
                && w.handle_event(&mut host.borrow_mut().reactor, ev)
            {
                continue;
            }
            let handled = {
                let mut h = host.borrow_mut();
                let h_ref = &mut *h;
                match ev {
                    ReactorEvent::Signal => {
                        h_ref.reactor.set_running(false);
                        true
                    }
                    ReactorEvent::Wake => {
                        perf.record_wake();
                        true
                    }
                    ReactorEvent::Timer { token } => {
                        perf.record_timer();
                        let wl_used = h_ref
                            .wayland
                            .as_mut()
                            .is_some_and(|wl| wl.handle_timer_event(token, &mut h_ref.reactor));
                        if !wl_used {
                            fired_timers.push(token);
                        }
                        true
                    }
                    ReactorEvent::Fd { token, flags } => {
                        if h_ref.wayland.as_ref().and_then(|wl| wl.fd_token()) == Some(token) {
                            perf.record_wl_fd();
                            if let Some(wl) = h_ref.wayland.as_mut()
                                && let Err(err) = wl.handle_fd_event(flags, &mut h_ref.reactor)
                            {
                                log::error!("wayland fd error: {err}");
                                wayland_dead = true;
                            }
                            true
                        } else {
                            perf.record_other_fd();
                            let _ = h_ref.fs_watcher.handle_event(ev, &mut fs_events)
                                || h_ref.processes.handle_event(
                                    &mut h_ref.reactor,
                                    ev,
                                    &mut proc_events,
                                )
                                || h_ref
                                    .ipc
                                    .handle_event(&mut h_ref.reactor, ev, &mut ipc_events);
                            true
                        }
                    }
                }
            };
            let _ = handled;
        }

        // Cancel any unconsumed Wayland read guard if the Wayland fd did not wake this tick.
        if let Some(wl) = host.borrow_mut().wayland.as_mut() {
            wl.cancel_read();
        }

        if wayland_dead {
            break;
        }

        if !fired_timers.is_empty() {
            runtime.drain_timers(&fired_timers);
        }

        dispatch_service_events(&runtime, &host, fs_events, proc_events, ipc_events);
        dispatch_wayland_events(&runtime, &host, &mut perf);

        if watcher.as_mut().is_some_and(HotReloadWatcher::take_pending) {
            let _ = HotReloadTransaction::execute(&host, &mut runtime, &script_path);
        }

        let now = Instant::now();
        let dt_sec = now.duration_since(last_tick).as_secs_f32().min(0.1);
        last_tick = now;

        {
            let mut h = host.borrow_mut();
            let has_input = h
                .windows
                .values()
                .any(|w| w.ui_state.has_focused_input(&w.tree));
            if has_input {
                match next_caret_blink_at {
                    Some(deadline) if now >= deadline => {
                        for win in h.windows.values_mut() {
                            if win.ui_state.has_focused_input(&win.tree) {
                                win.ui_state.toggle_caret_blink();
                                win.dirty = true;
                            }
                        }
                        next_caret_blink_at = Some(now + CARET_BLINK_INTERVAL);
                    }
                    None => {
                        next_caret_blink_at = Some(now + CARET_BLINK_INTERVAL);
                    }
                    Some(_) => {}
                }
            } else {
                next_caret_blink_at = None;
            }
        }

        pump_assets_and_scenes(&runtime, &host, dt_sec, &mut perf);
        render_dirty_windows(&runtime, &host, &mut perf);
        perf.maybe_flush(Instant::now(), || {
            let h = host.borrow();
            (h.compositor.memory_stats(), h.assets.memory_stats())
        });

        let needs_timer_tick = host_needs_timer_tick(&host, &runtime);
        if needs_timer_tick {
            let target = next_frame_at
                .map(|prev| prev + Duration::from_secs_f64(FRAME_INTERVAL_SEC))
                .filter(|&t| t > now)
                .unwrap_or_else(|| now + Duration::from_secs_f64(FRAME_INTERVAL_SEC));
            next_frame_at = Some(target);
        } else {
            next_frame_at = None;
        }

        runtime.expire_registry_values();
    }

    shutdown_all(&host, &mut watcher, &runtime);
    Ok(())
}

fn window_is_renderable(wl: Option<&hati_wayland::WaylandConnection>, id: WindowId) -> bool {
    let Some(wl) = wl else {
        return true;
    };
    let Some(pwin) = wl.window(id) else {
        return false;
    };
    if !pwin.mapped || !pwin.configured || pwin.width <= 0 || pwin.height <= 0 {
        return false;
    }
    !pwin
        .surface
        .as_ref()
        .is_some_and(hati_wayland::Surface::has_pending_frame)
}

fn window_has_preview(tree: &hati_ui::UiTree) -> bool {
    tree.nodes
        .iter()
        .any(|node| matches!(node.kind, hati_ui::NodeKind::Preview(_)))
}

fn window_has_images(tree: &hati_ui::UiTree) -> bool {
    tree.nodes.iter().any(|node| {
        matches!(
            node.kind,
            hati_ui::NodeKind::Image(_) | hati_ui::NodeKind::Canvas(_)
        )
    })
}

/// Detects a simple full-window `ui.image` (such as `hati:background`) that can be blitted
/// directly onto the swapchain quad without uploading a 2K/4K wallpaper into Vello's image atlas.
fn detect_direct_image_backdrop(
    tree: &hati_ui::UiTree,
    logical_w: f32,
    logical_h: f32,
) -> Option<(String, hati_ui::ImageFit, u32)> {
    let root_id = tree.root?;
    let root = tree.node(root_id)?;
    let img_id = match &root.kind {
        hati_ui::NodeKind::Image(_) if root.children.is_empty() => root_id,
        hati_ui::NodeKind::Box
            if root.children.len() == 1
                && root.style.opacity >= 0.999
                && root.style.border.is_none()
                && root.style.shadow.is_none()
                && root.style.radius.to_array().iter().all(|&r| r <= 0.0) =>
        {
            root.children[0]
        }
        _ => return None,
    };
    let img_node = tree.node(img_id)?;
    if !img_node.children.is_empty()
        || img_node.style.opacity < 0.999
        || img_node.style.border.is_some()
        || img_node.style.shadow.is_some()
        || img_node.style.radius.to_array().iter().any(|&r| r > 0.0)
    {
        return None;
    }
    let hati_ui::NodeKind::Image(props) = &img_node.kind else {
        return None;
    };
    if props.path.is_empty()
        || props.path.starts_with(hati_gfx::PIXMAP_URI_PREFIX)
        || props.blur_radius > 0.0
        || !matches!(
            props.fit,
            hati_ui::ImageFit::Cover | hati_ui::ImageFit::Fill
        )
        || props.tint.r < 0.999
        || props.tint.g < 0.999
        || props.tint.b < 0.999
        || props.tint.a < 0.999
    {
        return None;
    }
    let layout = tree.layout(img_id)?;
    if layout.x.abs() > 0.5
        || layout.y.abs() > 0.5
        || (layout.width - logical_w).abs() > 1.0
        || (layout.height - logical_h).abs() > 1.0
    {
        return None;
    }
    let max_dim = props
        .max_dim
        .unwrap_or_else(|| layout.width.max(layout.height).ceil().max(1.0) as u32);
    Some((props.path.clone(), props.fit, max_dim))
}

fn compute_direct_image_uv(
    dst_w: f32,
    dst_h: f32,
    tex_w: u32,
    tex_h: u32,
    fit: hati_ui::ImageFit,
) -> [f32; 4] {
    if tex_w == 0 || tex_h == 0 || dst_w <= 0.0 || dst_h <= 0.0 {
        return [0.0, 0.0, 1.0, 1.0];
    }
    match fit {
        hati_ui::ImageFit::Cover => {
            let tw = tex_w as f32;
            let th = tex_h as f32;
            let scale = (dst_w / tw).max(dst_h / th);
            let vw = (dst_w / (tw * scale)).clamp(0.0, 1.0);
            let vh = (dst_h / (th * scale)).clamp(0.0, 1.0);
            let u0 = (1.0 - vw) * 0.5;
            let v0 = (1.0 - vh) * 0.5;
            [u0, v0, u0 + vw, v0 + vh]
        }
        _ => [0.0, 0.0, 1.0, 1.0],
    }
}

fn collect_window_scene_ids(win: &crate::runtime::AppWindow, out: &mut Vec<SceneId>) {
    if let Some(sid) = win.scene
        && !out.contains(&sid)
    {
        out.push(sid);
    }
    for node in &win.tree.nodes {
        if let hati_ui::NodeKind::Viewport(vp) = &node.kind
            && vp.scene_id != 0
        {
            let sid = SceneId::from(slotmap::KeyData::from_ffi(vp.scene_id));
            if !out.contains(&sid) {
                out.push(sid);
            }
        }
    }
}

fn window_scene_due(
    win: &crate::runtime::AppWindow,
    scenes: Option<&hati_gfx::SceneManager>,
    now: Instant,
) -> bool {
    let Some(mgr) = scenes else {
        return false;
    };
    let mut ids = Vec::new();
    collect_window_scene_ids(win, &mut ids);
    ids.into_iter()
        .any(|sid| mgr.scene(sid).is_some_and(|s| s.is_due(now)))
}

fn window_scene_next_deadline(
    win: &crate::runtime::AppWindow,
    scenes: Option<&hati_gfx::SceneManager>,
) -> Option<Instant> {
    let mgr = scenes?;
    let mut ids = Vec::new();
    collect_window_scene_ids(win, &mut ids);
    ids.into_iter()
        .filter_map(|sid| {
            mgr.scene(sid)
                .and_then(hati_gfx::SceneInstance::next_frame_at)
        })
        .min()
}

fn compute_poll_timeout(
    host: &SharedHost,
    wl_has_work: bool,
    next_frame_at: Option<Instant>,
    next_caret_blink_at: Option<Instant>,
) -> Option<Duration> {
    if wl_has_work {
        return Some(Duration::ZERO);
    }
    let now = Instant::now();
    let h = host.borrow();
    let has_ready_window = h.windows.iter().any(|(&id, w)| {
        (w.dirty || w.repaint_dirty || w.animating || window_scene_due(w, h.scenes.as_ref(), now))
            && window_is_renderable(h.wayland.as_ref(), id)
    });
    if h.needs_redraw || h.assets.images_dirty() || has_ready_window {
        return Some(Duration::ZERO);
    }
    let mut earliest = match (next_frame_at, next_caret_blink_at) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    };
    for win in h.windows.values() {
        if let Some(retry_at) = win.next_retry_at {
            earliest = Some(match earliest {
                Some(cur) => cur.min(retry_at),
                None => retry_at,
            });
        }
        if let Some(scene_at) = window_scene_next_deadline(win, h.scenes.as_ref()) {
            earliest = Some(match earliest {
                Some(cur) => cur.min(scene_at),
                None => scene_at,
            });
        }
    }
    earliest.map(|deadline| {
        if deadline <= now {
            Duration::ZERO
        } else {
            let rem = deadline.duration_since(now).as_secs_f64();
            if rem <= FRAME_DEADLINE_EPSILON_SEC {
                Duration::ZERO
            } else {
                Duration::from_secs_f64(rem)
            }
        }
    })
}

fn host_needs_timer_tick(host: &SharedHost, rt: &Runtime) -> bool {
    let mut h = host.borrow_mut();
    let frame_req = std::mem::take(&mut h.frame_requested);
    let has_monitor = rt.vm.borrow().audio_monitor_cb.is_some();
    let now = Instant::now();
    let headless_anim = h.wayland.is_none()
        && (frame_req
            || h.windows
                .values()
                .any(|w| w.animating || window_scene_due(w, h.scenes.as_ref(), now)));
    headless_anim || has_monitor
}

fn dispatch_service_events(
    rt: &Runtime,
    host: &SharedHost,
    fs_events: Vec<FsWatchEvent>,
    proc_events: Vec<ProcessEvent>,
    ipc_events: Vec<IpcEvent>,
) {
    for ev in fs_events {
        let cb = rt
            .vm
            .borrow()
            .fs_watches
            .get(&ev.id)
            .and_then(|k| rt.lua.registry_value::<Function>(k).ok());
        if let Some(f) = cb
            && let Err(err) = f.call::<()>(ev.name)
        {
            log::error!("fs.watch callback error: {err}");
        }
    }

    let mut http_events = Vec::new();
    let mut dbus_events = Vec::new();
    let mut audio_events = Vec::new();
    {
        let mut h = host.borrow_mut();
        h.http.drain_events(&mut http_events);
        h.dbus.drain_events(&mut dbus_events);
        h.audio_mixer.drain_events(&mut audio_events);
    }

    for ev in http_events {
        let cb = rt
            .vm
            .borrow_mut()
            .http_callbacks
            .remove(&ev.id)
            .and_then(|k| rt.lua.registry_value::<Function>(&k).ok());
        if let Some(f) = cb {
            let res = match ev.result {
                Ok(resp) => {
                    let tbl = rt.lua.create_table();
                    match tbl.and_then(|t| {
                        t.set("status", resp.status)?;
                        t.set("body", rt.lua.create_string(&resp.body)?)?;
                        Ok(t)
                    }) {
                        Ok(t) => f.call::<()>((Value::Table(t), Value::Nil)),
                        Err(err) => Err(err),
                    }
                }
                Err(err) => f.call::<()>((Value::Nil, err.to_string())),
            };
            if let Err(err) = res {
                log::error!("net.request callback error: {err}");
            }
        }
    }

    for ev in proc_events {
        match ev {
            ProcessEvent::Stdout { id, data } => {
                let cb = rt
                    .vm
                    .borrow()
                    .process_callbacks
                    .get(&id)
                    .and_then(|c| c.on_stdout.as_ref())
                    .and_then(|k| rt.lua.registry_value::<Function>(k).ok());
                if let Some(f) = cb
                    && let Ok(s) = rt.lua.create_string(&data)
                    && let Err(err) = f.call::<()>(s)
                {
                    log::error!("process on_stdout error: {err}");
                }
            }
            ProcessEvent::Stderr { id, data } => {
                let cb = rt
                    .vm
                    .borrow()
                    .process_callbacks
                    .get(&id)
                    .and_then(|c| c.on_stderr.as_ref())
                    .and_then(|k| rt.lua.registry_value::<Function>(k).ok());
                if let Some(f) = cb
                    && let Ok(s) = rt.lua.create_string(&data)
                    && let Err(err) = f.call::<()>(s)
                {
                    log::error!("process on_stderr error: {err}");
                }
            }
            ProcessEvent::Exited { id, status } => {
                let cb = rt
                    .vm
                    .borrow_mut()
                    .process_callbacks
                    .remove(&id)
                    .and_then(|c| c.on_exit)
                    .and_then(|k| rt.lua.registry_value::<Function>(&k).ok());
                if let Some(f) = cb {
                    let (code, sig) = match status {
                        hati_services::ExitStatus::Code(c) => (Some(c), None),
                        hati_services::ExitStatus::Signal(s) => (None, Some(s)),
                        hati_services::ExitStatus::Unknown => (None, None),
                    };
                    if let Err(err) = f.call::<()>((code, sig)) {
                        log::error!("process on_exit error: {err}");
                    }
                }
            }
            ProcessEvent::ExecDone {
                id,
                status,
                stdout,
                stderr,
            } => {
                let cb = rt
                    .vm
                    .borrow_mut()
                    .process_callbacks
                    .remove(&id)
                    .and_then(|c| c.on_exec_done)
                    .and_then(|k| rt.lua.registry_value::<Function>(&k).ok());
                if let Some(f) = cb
                    && let Ok(tbl) = rt.lua.create_table()
                {
                    let _ = tbl.set("ok", status.success());
                    match status {
                        hati_services::ExitStatus::Code(c) => {
                            let _ = tbl.set("code", c);
                        }
                        hati_services::ExitStatus::Signal(s) => {
                            let _ = tbl.set("signal", s);
                        }
                        hati_services::ExitStatus::Unknown => {}
                    }
                    if let Ok(s) = rt.lua.create_string(&stdout) {
                        let _ = tbl.set("stdout", s);
                    }
                    if let Ok(s) = rt.lua.create_string(&stderr) {
                        let _ = tbl.set("stderr", s);
                    }
                    if let Err(err) = f.call::<()>(tbl) {
                        log::error!("process.exec callback error: {err}");
                    }
                }
            }
        }
    }

    for ev in ipc_events {
        match ev {
            IpcEvent::Accepted { server, conn } => {
                let cb = rt
                    .vm
                    .borrow()
                    .ipc_servers
                    .get(&server)
                    .and_then(|k| rt.lua.registry_value::<Function>(k).ok());
                if let Some(f) = cb {
                    let handle = IpcConnHandle::new(conn, Rc::clone(host), Rc::clone(&rt.vm));
                    if let Err(err) = f.call::<()>(handle) {
                        log::error!("ipc listen callback error: {err}");
                    }
                }
            }
            IpcEvent::Data { conn, data } => {
                let cb = rt
                    .vm
                    .borrow()
                    .ipc_conns
                    .get(&conn)
                    .and_then(|k| rt.lua.registry_value::<Function>(k).ok());
                if let Some(f) = cb
                    && let Ok(s) = rt.lua.create_string(&data)
                    && let Err(err) = f.call::<()>(("data", s))
                {
                    log::error!("ipc data callback error: {err}");
                }
            }
            IpcEvent::Closed { conn } => {
                let cb = rt
                    .vm
                    .borrow_mut()
                    .ipc_conns
                    .remove(&conn)
                    .and_then(|k| rt.lua.registry_value::<Function>(&k).ok());
                if let Some(f) = cb
                    && let Err(err) = f.call::<()>(("closed", Value::Nil))
                {
                    log::error!("ipc close callback error: {err}");
                }
            }
        }
    }

    for ev in dbus_events {
        dispatch_dbus_event(rt, host, ev);
    }

    for ev in audio_events {
        if let AudioEvent::MixerChanged(snap) = ev {
            let watchers: Vec<Function> = rt
                .vm
                .borrow()
                .audio_mixer_watchers
                .iter()
                .filter_map(|k| rt.lua.registry_value::<Function>(k).ok())
                .collect();
            for f in watchers {
                if let Ok(tbl) = mixer_snapshot_to_lua(&rt.lua, &snap)
                    && let Err(err) = f.call::<()>(tbl)
                {
                    log::error!("audio watch_mixer callback error: {err}");
                }
            }
        }
    }

    let monitor_cb = rt
        .vm
        .borrow()
        .audio_monitor_cb
        .as_ref()
        .and_then(|k| rt.lua.registry_value::<Function>(k).ok());
    if let Some(f) = monitor_cb {
        let frame = host.borrow().audio_monitor.read();
        if let Ok(tbl) = spectrum_frame_to_lua(&rt.lua, &frame)
            && let Err(err) = f.call::<()>(tbl)
        {
            log::error!("audio monitor callback error: {err}");
        }
    }
}

fn dispatch_dbus_event(rt: &Runtime, host: &SharedHost, ev: DbusEvent) {
    match ev {
        DbusEvent::CallReply {
            bus,
            call_id,
            result,
        } => {
            let cb = rt
                .vm
                .borrow_mut()
                .dbus_calls
                .remove(&(bus, call_id))
                .and_then(|k| rt.lua.registry_value::<Function>(&k).ok());
            if let Some(f) = cb {
                let call_res = match result {
                    Ok(vals) => match rt.lua.create_table() {
                        Ok(tbl) => {
                            for (i, v) in vals.iter().enumerate() {
                                if let Ok(lv) = dbus_value_to_lua(&rt.lua, v) {
                                    let _ = tbl.set(i + 1, lv);
                                }
                            }
                            f.call::<()>((Value::Table(tbl), Value::Nil))
                        }
                        Err(err) => Err(err),
                    },
                    Err(err) => f.call::<()>((Value::Nil, err.to_string())),
                };
                if let Err(err) = call_res {
                    log::error!("dbus call callback error: {err}");
                }
            }
        }
        DbusEvent::Signal {
            bus,
            match_id,
            sender,
            path,
            interface,
            member,
            args,
        } => {
            let cb = rt
                .vm
                .borrow()
                .dbus_signals
                .get(&(bus, match_id))
                .and_then(|k| rt.lua.registry_value::<Function>(k).ok());
            if let Some(f) = cb
                && let Ok(tbl) = rt.lua.create_table()
            {
                let _ = tbl.set("sender", sender);
                let _ = tbl.set("path", path);
                let _ = tbl.set("interface", interface);
                let _ = tbl.set("member", member);
                if let Ok(arg_tbl) = rt.lua.create_table() {
                    for (i, v) in args.iter().enumerate() {
                        if let Ok(lv) = dbus_value_to_lua(&rt.lua, v) {
                            let _ = arg_tbl.set(i + 1, lv);
                        }
                    }
                    let _ = tbl.set("args", arg_tbl);
                }
                if let Err(err) = f.call::<()>(tbl) {
                    log::error!("dbus signal callback error: {err}");
                }
            }
        }
        DbusEvent::IncomingMethod {
            bus,
            export_id,
            reply_id,
            sender,
            method_name,
            output_sig,
            args,
            ..
        } => {
            let handler = rt
                .vm
                .borrow()
                .dbus_exports
                .get(&(bus, export_id))
                .and_then(|e| e.methods.get(&method_name))
                .and_then(|k| rt.lua.registry_value::<Function>(k).ok());
            let Some(f) = handler else {
                let _ = host.borrow().dbus.reply_error(
                    bus,
                    reply_id,
                    "org.freedesktop.DBus.Error.UnknownMethod",
                    "method not implemented",
                );
                return;
            };
            let arg_tbl = rt.lua.create_table().ok();
            if let Some(ref tbl) = arg_tbl {
                for (i, v) in args.iter().enumerate() {
                    if let Ok(lv) = dbus_value_to_lua(&rt.lua, v) {
                        let _ = tbl.set(i + 1, lv);
                    }
                }
            }
            match f.call::<mlua::MultiValue>((arg_tbl, sender)) {
                Ok(values) => {
                    if values.is_empty()
                        || (values.len() == 1 && matches!(values.front(), Some(Value::Nil)))
                    {
                        let _ = host.borrow().dbus.reply_empty(bus, reply_id);
                    } else {
                        let mut encoded = Vec::with_capacity(values.len());
                        let mut ok = true;
                        for val in &values {
                            match lua_to_dbus_value(val) {
                                Ok(dv) => encoded.push(dv),
                                Err(err) => {
                                    let _ = host.borrow().dbus.reply_error(
                                        bus,
                                        reply_id,
                                        "org.freedesktop.DBus.Error.Failed",
                                        err.to_string(),
                                    );
                                    ok = false;
                                    break;
                                }
                            }
                        }
                        if ok {
                            let _ = host.borrow().dbus.reply_method(
                                bus,
                                reply_id,
                                &output_sig,
                                &encoded,
                            );
                        }
                    }
                }
                Err(err) => {
                    let _ = host.borrow().dbus.reply_error(
                        bus,
                        reply_id,
                        "org.freedesktop.DBus.Error.Failed",
                        err.to_string(),
                    );
                }
            }
        }
        DbusEvent::IncomingPropertyGet {
            bus,
            export_id,
            reply_id,
            property_name,
            signature,
        } => {
            let getter = rt
                .vm
                .borrow()
                .dbus_exports
                .get(&(bus, export_id))
                .and_then(|e| e.prop_getters.get(&property_name))
                .and_then(|(_, k)| rt.lua.registry_value::<Function>(k).ok());
            match getter.and_then(|f| f.call::<Value>(()).ok()) {
                Some(val) => {
                    if let Ok(dv) = lua_to_dbus_value(&val) {
                        let _ = host
                            .borrow()
                            .dbus
                            .reply_property_get(bus, reply_id, &signature, &dv);
                    }
                }
                None => {
                    let _ = host.borrow().dbus.reply_error(
                        bus,
                        reply_id,
                        "org.freedesktop.DBus.Error.UnknownProperty",
                        "property not found",
                    );
                }
            }
        }
        DbusEvent::IncomingPropertySet {
            bus,
            export_id,
            reply_id,
            property_name,
            value,
        } => {
            let setter = rt
                .vm
                .borrow()
                .dbus_exports
                .get(&(bus, export_id))
                .and_then(|e| e.prop_setters.get(&property_name))
                .and_then(|k| rt.lua.registry_value::<Function>(k).ok());
            if let Some(f) = setter
                && let Ok(lv) = dbus_value_to_lua(&rt.lua, &value)
                && f.call::<()>(lv).is_ok()
            {
                let _ = host.borrow().dbus.reply_empty(bus, reply_id);
            } else {
                let _ = host.borrow().dbus.reply_error(
                    bus,
                    reply_id,
                    "org.freedesktop.DBus.Error.PropertyReadOnly",
                    "property is read-only",
                );
            }
        }
        DbusEvent::IncomingPropertyGetAll {
            bus,
            export_id,
            reply_id,
        } => {
            let getters: Vec<(String, String, Function)> = rt
                .vm
                .borrow()
                .dbus_exports
                .get(&(bus, export_id))
                .map(|e| {
                    e.prop_getters
                        .iter()
                        .filter_map(|(name, (sig, k))| {
                            rt.lua
                                .registry_value::<Function>(k)
                                .ok()
                                .map(|f| (name.clone(), sig.clone(), f))
                        })
                        .collect()
                })
                .unwrap_or_default();
            let mut entries = Vec::with_capacity(getters.len());
            for (name, sig, f) in getters {
                if let Ok(val) = f.call::<Value>(())
                    && let Ok(dv) = lua_to_dbus_value(&val)
                {
                    entries.push((name, sig, dv));
                }
            }
            let _ = host
                .borrow()
                .dbus
                .reply_property_get_all(bus, reply_id, &entries);
        }
        DbusEvent::NameOwnerChanged { .. } => {}
    }
}

fn dispatch_wayland_events(rt: &Runtime, host: &SharedHost, perf: &mut PerfTracker) {
    let (win_events, hk_events, wm_snap) = {
        let mut h = host.borrow_mut();
        let Some(wl) = h.wayland.as_mut() else {
            return;
        };
        let win_events = wl.drain_events();
        let hk_events = wl.hotkeys_mut().drain_events();
        let wm_dirty = wl.take_wm_dirty();
        let outputs_dirty = wl.take_outputs_dirty();
        let scale_dirty = wl.take_scale_dirty();
        let capture_changed = wl.capture_mut().take_changed_revision().is_some();
        let wm_snap = if wm_dirty || outputs_dirty || scale_dirty {
            Some(wl.wm_snapshot())
        } else {
            None
        };
        if scale_dirty {
            h.needs_redraw = true;
            for w in h.windows.values_mut() {
                w.dirty = true;
            }
        }
        if capture_changed {
            perf.record_capture_rev();
            let mut any_preview = false;
            for w in h.windows.values_mut() {
                if window_has_preview(&w.tree) {
                    w.repaint_dirty = true;
                    any_preview = true;
                }
            }
            if any_preview {
                h.needs_redraw = true;
            }
        }
        (win_events, hk_events, wm_snap)
    };

    for ev in win_events {
        handle_window_event(rt, host, ev);
    }

    for hk in hk_events {
        dispatch_hotkey_event(rt, hk);
    }

    if let Some(snap) = wm_snap {
        let watchers: Vec<Function> = rt
            .vm
            .borrow()
            .wm_watchers
            .iter()
            .filter_map(|k| rt.lua.registry_value::<Function>(k).ok())
            .collect();
        for f in watchers {
            if let Ok(tbl) = wm_snapshot_to_lua(&rt.lua, &snap)
                && let Err(err) = f.call::<()>(tbl)
            {
                log::error!("wm.watch callback error: {err}");
            }
        }
    }
}

fn dispatch_hotkey_event(rt: &Runtime, hk: HotkeyEvent) {
    let cb = rt
        .vm
        .borrow()
        .hotkey_callbacks
        .get(&hk.id)
        .and_then(|k| rt.lua.registry_value::<Function>(k).ok());
    if let Some(f) = cb
        && let Ok(tbl) = rt.lua.create_table()
    {
        let _ = tbl.set("id", hk.id);
        let _ = tbl.set("kind", hk.kind.as_str());
        if !hk.reason.is_empty() {
            let _ = tbl.set("reason", hk.reason);
        }
        if !hk.message.is_empty() {
            let _ = tbl.set("message", hk.message);
        }
        if let Err(err) = f.call::<()>(tbl) {
            log::error!("hotkey callback error: {err}");
        }
    }
}

fn handle_window_event(rt: &Runtime, host: &SharedHost, ev: WindowEvent) {
    let mut ui_events: Vec<(WindowId, UiEvent)> = Vec::new();
    let mut resize_event: Option<(WindowId, i32, i32)> = None;
    {
        let mut h = host.borrow_mut();
        match ev {
            WindowEvent::Resize {
                window_id,
                width,
                height,
            } => {
                if let Some(w) = h.windows.get_mut(&window_id) {
                    w.dirty = true;
                }
                h.needs_redraw = true;
                resize_event = Some((window_id, width, height));
            }
            WindowEvent::Scale { window_id, .. } => {
                if let Some(w) = h.windows.get_mut(&window_id) {
                    w.dirty = true;
                }
                h.needs_redraw = true;
            }
            WindowEvent::Closed { window_id } => {
                h.compositor.destroy_surface(window_id);
                if let Some(wl) = h.wayland.as_mut() {
                    wl.destroy_window(window_id);
                }
                h.windows.remove(&window_id);
                rt.vm.borrow_mut().window_renders.remove(&window_id);
                rt.vm.borrow_mut().window_resizes.remove(&window_id);
                rt.vm.borrow_mut().window_callbacks.remove(&window_id);
                rt.vm.borrow_mut().window_canvases.remove(&window_id);
            }
            WindowEvent::PopupDone { window_id } => {
                h.compositor.destroy_surface(window_id);
                if let Some(wl) = h.wayland.as_mut() {
                    wl.hide_popup(window_id);
                }
            }
            WindowEvent::Motion {
                window_id,
                position,
            } => {
                let h_ref = &mut *h;
                if let Some(win) = h_ref.windows.get_mut(&window_id) {
                    let evs = match position {
                        Some(pos) => {
                            win.ui_state
                                .handle_motion(&win.tree, pos, Some(&mut h_ref.assets))
                        }
                        None => win.ui_state.handle_pointer_leave(&win.tree),
                    };
                    let cursor = win.ui_state.cursor;
                    if !evs.is_empty() || win.ui_state.take_dirty() {
                        win.dirty = true;
                        h_ref.needs_redraw = true;
                    }
                    if let Some(wl) = h_ref.wayland.as_ref() {
                        wl.set_cursor_shape(cursor);
                    }
                    for ue in evs {
                        ui_events.push((window_id, ue));
                    }
                }
            }
            WindowEvent::Button {
                window_id,
                button,
                down,
                position,
            } => {
                let now_ms = h.elapsed_ms() as u64;
                let mods = h
                    .wayland
                    .as_ref()
                    .map_or_else(hati_core::Modifiers::default, |wl| wl.modifiers());
                let h_ref = &mut *h;
                if let Some(win) = h_ref.windows.get_mut(&window_id) {
                    if down {
                        win.ui_state.reset_caret_blink();
                    }
                    let evs = win.ui_state.handle_button(
                        &win.tree,
                        button,
                        down,
                        position,
                        now_ms,
                        mods,
                        Some(&mut h_ref.assets),
                    );
                    if !evs.is_empty() || win.ui_state.take_dirty() {
                        win.dirty = true;
                        h_ref.needs_redraw = true;
                    }
                    if let Some(wl) = h_ref.wayland.as_ref() {
                        wl.set_cursor_shape(win.ui_state.cursor);
                    }
                    for ue in evs {
                        ui_events.push((window_id, ue));
                    }
                }
            }
            WindowEvent::Scroll {
                window_id,
                position,
                dx,
                dy,
            } => {
                if let Some(win) = h.windows.get_mut(&window_id) {
                    let evs = win
                        .ui_state
                        .handle_scroll(&win.tree, position, dx as f32, dy as f32);
                    win.dirty = true;
                    h.needs_redraw = true;
                    for ue in evs {
                        ui_events.push((window_id, ue));
                    }
                }
            }
            WindowEvent::Key {
                window_id,
                name,
                text,
                mods,
            } => {
                let text_opt = if text.is_empty() {
                    None
                } else {
                    Some(text.as_str())
                };
                if let Some(win) = h.windows.get_mut(&window_id) {
                    win.ui_state.reset_caret_blink();
                    let evs = win.ui_state.handle_key(&win.tree, &name, text_opt, mods);
                    if !evs.is_empty() {
                        win.dirty = true;
                        h.needs_redraw = true;
                    }
                    for ue in evs {
                        ui_events.push((window_id, ue));
                    }
                }
            }
            WindowEvent::KeyboardLeave { .. } => {}
        }
    }

    if let Some((window_id, width, height)) = resize_event {
        let cb = rt
            .vm
            .borrow()
            .window_resizes
            .get(&window_id)
            .and_then(|k| rt.lua.registry_value::<Function>(k).ok());
        if let Some(func) = cb
            && let Err(err) = func.call::<()>((width, height))
        {
            log::error!("window on_resize callback error: {err}");
        }
    }

    for (window_id, ue) in ui_events {
        dispatch_ui_event(rt, host, window_id, ue);
    }
}

fn dispatch_ui_event(rt: &Runtime, host: &SharedHost, window_id: WindowId, ev: UiEvent) {
    match ev {
        UiEvent::ClipboardCopy { text } => {
            if let Some(wl) = host.borrow_mut().wayland.as_mut() {
                wl.set_clipboard(&text);
            }
        }
        UiEvent::ClipboardPasteRequest { key, .. } => {
            let pasted = host
                .borrow()
                .wayland
                .as_ref()
                .and_then(|wl| wl.get_clipboard());
            if let Some(text) = pasted {
                let change_ev = host
                    .borrow_mut()
                    .windows
                    .get_mut(&window_id)
                    .and_then(|w| w.ui_state.apply_paste(&w.tree, &key, &text));
                if let Some(ce) = change_ev {
                    dispatch_ui_event(rt, host, window_id, ce);
                }
            }
        }
        UiEvent::Click {
            callback_id: Some(cid),
            x,
            y,
            ..
        } => call_node_cb(rt, window_id, cid, |c| c.on_click.as_ref(), (x, y)),
        UiEvent::RightClick {
            callback_id: Some(cid),
            x,
            y,
            ..
        } => call_node_cb(rt, window_id, cid, |c| c.on_right_click.as_ref(), (x, y)),
        UiEvent::MiddleClick {
            callback_id: Some(cid),
            x,
            y,
            ..
        } => call_node_cb(rt, window_id, cid, |c| c.on_middle_click.as_ref(), (x, y)),
        UiEvent::Press {
            callback_id: Some(cid),
            button,
            x,
            y,
            ..
        } => call_node_cb(rt, window_id, cid, |c| c.on_press.as_ref(), (x, y, button)),
        UiEvent::Release {
            callback_id: Some(cid),
            button,
            x,
            y,
            ..
        } => call_node_cb(
            rt,
            window_id,
            cid,
            |c| c.on_release.as_ref(),
            (x, y, button),
        ),
        UiEvent::Hover {
            callback_id: Some(cid),
            entered,
            ..
        } => call_node_cb(rt, window_id, cid, |c| c.on_hover.as_ref(), entered),
        UiEvent::Drag {
            callback_id: Some(cid),
            x,
            y,
            dx,
            dy,
            ..
        } => call_node_cb(rt, window_id, cid, |c| c.on_drag.as_ref(), (x, y, dx, dy)),
        UiEvent::Scroll {
            callback_id: Some(cid),
            dx,
            dy,
            ..
        } => call_node_cb(rt, window_id, cid, |c| c.on_scroll.as_ref(), (dx, dy)),
        UiEvent::Key {
            callback_id: Some(cid),
            key,
            text,
            modifiers,
            ..
        } => {
            let mods_tbl = rt.lua.create_table().ok();
            if let Some(ref tbl) = mods_tbl {
                let _ = tbl.set("shift", modifiers.shift);
                let _ = tbl.set("ctrl", modifiers.ctrl);
                let _ = tbl.set("alt", modifiers.alt);
                let _ = tbl.set("super", modifiers.super_key);
            }
            call_node_cb(
                rt,
                window_id,
                cid,
                |c| c.on_key.as_ref(),
                (key, text, mods_tbl),
            );
        }
        UiEvent::InputChange {
            callback_id: Some(cid),
            value,
            ..
        } => call_node_cb(rt, window_id, cid, |c| c.on_change.as_ref(), value),
        UiEvent::InputSubmit {
            callback_id: Some(cid),
            value,
            ..
        } => call_node_cb(rt, window_id, cid, |c| c.on_submit.as_ref(), value),
        UiEvent::InputEscape {
            callback_id: Some(cid),
            ..
        } => call_node_cb(rt, window_id, cid, |c| c.on_escape.as_ref(), ()),
        _ => {}
    }
}

fn call_node_cb<A: mlua::IntoLuaMulti>(
    rt: &Runtime,
    window_id: WindowId,
    callback_id: u32,
    pick: impl FnOnce(&crate::runtime::NodeCallbacks) -> Option<&mlua::RegistryKey>,
    args: A,
) {
    let func = rt
        .vm
        .borrow()
        .window_callbacks
        .get(&window_id)
        .and_then(|m| m.get(&callback_id))
        .and_then(pick)
        .and_then(|k| rt.lua.registry_value::<Function>(k).ok());
    if let Some(f) = func
        && let Err(err) = f.call::<()>(args)
    {
        log::error!("ui callback error: {err}");
    }
}

fn pump_assets_and_scenes(rt: &Runtime, host: &SharedHost, dt_sec: f32, perf: &mut PerfTracker) {
    let completed_models = {
        let mut h = host.borrow_mut();
        let h_ref = &mut *h;
        let gpu_ctx = h_ref.compositor.context();
        if h_ref.assets.pump_images(gpu_ctx) {
            perf.record_image_upload();
            let mut any_img = false;
            for w in h_ref.windows.values_mut() {
                if window_has_images(&w.tree) {
                    w.repaint_dirty = true;
                    any_img = true;
                }
            }
            if any_img {
                h_ref.needs_redraw = true;
            }
        }
        let mut completed = Vec::new();
        if let Some(mgr) = h_ref.scenes.as_mut() {
            mgr.drain_async_models(&mut completed);
            let mut scene_ids = Vec::new();
            for w in h_ref.windows.values() {
                collect_window_scene_ids(w, &mut scene_ids);
            }
            for sid in scene_ids {
                let _ = mgr.update_scene(sid, dt_sec);
            }
        }
        completed
    };

    for item in completed_models {
        let cb_entry = rt
            .vm
            .borrow_mut()
            .scene_model_callbacks
            .remove(&item.request_id);
        let Some((scene_id, key)) = cb_entry else {
            continue;
        };
        let Ok(func) = rt.lua.registry_value::<Function>(&key) else {
            continue;
        };
        match item.result {
            Ok(loaded) => {
                let inst_res = {
                    let mut h = host.borrow_mut();
                    match h.scenes.as_mut() {
                        Some(mgr) => mgr
                            .instantiate_loaded_model(scene_id, loaded)
                            .map_err(|e| e.to_string()),
                        None => Err("scene manager unavailable".to_string()),
                    }
                };
                match inst_res {
                    Ok(nodes) => {
                        if let Ok(tbl) = rt.lua.create_table() {
                            for (i, nid) in nodes.into_iter().enumerate() {
                                let _ = tbl.set(
                                    i + 1,
                                    NodeHandle::new(
                                        scene_id,
                                        nid,
                                        Rc::clone(host),
                                        Rc::clone(&rt.vm),
                                    ),
                                );
                            }
                            let _ = func.call::<()>((Value::Table(tbl), Value::Nil));
                        }
                    }
                    Err(err) => {
                        let _ = func.call::<()>((Value::Nil, err));
                    }
                }
            }
            Err(err) => {
                let _ = func.call::<()>((Value::Nil, err.to_string()));
            }
        }
    }
}

struct ReplayCanvasDrawer<'a> {
    batches: &'a HashMap<u32, Vec<CanvasCmd>>,
    shader_images: &'a HashMap<u32, HashMap<usize, peniko::ImageData>>,
}

impl CanvasDrawer for ReplayCanvasDrawer<'_> {
    fn draw_canvas(
        &mut self,
        canvas_id: u32,
        bounds: LayoutBox,
        assets: &mut hati_gfx::UiAssets,
        _gpu: Option<&GpuContext>,
        scene: &mut vello::Scene,
    ) {
        if let Some(cmds) = self.batches.get(&canvas_id) {
            replay_canvas_cmds(
                cmds,
                bounds,
                scene,
                assets,
                self.shader_images.get(&canvas_id),
            );
        }
    }
}

fn collect_canvas_nodes(tree: &hati_ui::UiTree) -> Vec<(u32, LayoutBox)> {
    let mut out = Vec::new();
    for (idx, node) in tree.nodes.iter().enumerate() {
        if let hati_ui::NodeKind::Canvas(canvas_id) = node.kind
            && let Some(&bounds) = tree.layout_boxes.get(idx)
        {
            out.push((canvas_id, bounds));
        }
    }
    out
}

fn collect_canvas_batches(
    lua: &Lua,
    vm: &SharedVm,
    window_id: WindowId,
    pending: &[(u32, LayoutBox)],
) -> HashMap<u32, Vec<CanvasCmd>> {
    let mut recorded = HashMap::with_capacity(pending.len());
    for &(canvas_id, bounds) in pending {
        let func = vm
            .borrow()
            .window_canvases
            .get(&window_id)
            .and_then(|m| m.get(&canvas_id))
            .and_then(|k| lua.registry_value::<Function>(k).ok());
        let Some(f) = func else {
            continue;
        };
        let cmds: Rc<RefCell<Vec<CanvasCmd>>> = Rc::new(RefCell::new(Vec::new()));
        let ctx_ud = CanvasCtx {
            x: bounds.x,
            y: bounds.y,
            width: bounds.width,
            height: bounds.height,
            cmds: Rc::clone(&cmds),
        };
        if let Err(err) = f.call::<()>(ctx_ud) {
            log::error!("canvas draw error: {err}");
            continue;
        }
        let batch = std::mem::take(&mut *cmds.borrow_mut());
        if !batch.is_empty() {
            recorded.insert(canvas_id, batch);
        }
    }
    recorded
}

fn blit_view_to_vello_image(
    compositor: &mut Compositor,
    src_view: &wgpu::TextureView,
    width: u32,
    height: u32,
) -> Option<peniko::ImageData> {
    if width == 0 || height == 0 {
        return None;
    }
    let tex = {
        let ctx = compositor.context()?;
        let device = ctx.device();
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("hati-vello-external-blit"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let dst_view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let blitter = wgpu::util::TextureBlitter::new(device, wgpu::TextureFormat::Rgba8Unorm);
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("hati-vello-external-blit-enc"),
        });
        blitter.copy(device, &mut encoder, src_view, &dst_view);
        ctx.queue().submit(std::iter::once(encoder.finish()));
        texture
    };
    compositor.register_external_texture(tex).ok()
}

const PREVIEW_DIM_MAX: u32 = 480;

fn fit_preview_dims(width: u32, height: u32, max_dim: u32) -> (u32, u32) {
    let longest = width.max(height);
    if longest <= max_dim || longest == 0 {
        return (width.max(1), height.max(1));
    }
    let scale = f64::from(max_dim) / f64::from(longest);
    let w = (f64::from(width) * scale).round().max(1.0) as u32;
    let h = (f64::from(height) * scale).round().max(1.0) as u32;
    (w, h)
}

fn preview_cache_key(toplevel_id: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in toplevel_id.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

struct AppPreviewResolver<'a> {
    wayland: Option<&'a mut hati_wayland::WaylandConnection>,
    compositor: &'a mut Compositor,
    viewport_images: &'a HashMap<u64, peniko::ImageData>,
    window_id: WindowId,
    registered_images: Vec<peniko::ImageData>,
}

impl PreviewResolver for AppPreviewResolver<'_> {
    fn resolve_preview(
        &mut self,
        toplevel_id: &str,
        _blur_radius: f32,
    ) -> Option<peniko::ImageData> {
        let wl = self.wayland.as_deref_mut()?;
        let frame = {
            let gpu = self.compositor.context()?;
            let slot = wl
                .capture_mut()
                .find_slot(toplevel_id, toplevel_id, toplevel_id)?;
            let frame = slot.acquire_frame(gpu.device(), gpu.queue())?;
            slot.mark_drawn_by_window(Some(self.window_id));
            frame
        };
        let (dst_w, dst_h) = fit_preview_dims(frame.width, frame.height, PREVIEW_DIM_MAX);
        let key = preview_cache_key(toplevel_id);
        self.compositor
            .blit_cached_external_image(
                key,
                &frame.view,
                dst_w,
                dst_h,
                frame.force_opaque,
                frame.revision,
            )
            .ok()
    }

    fn resolve_blurred_image(
        &mut self,
        cache_key: u64,
        image: &peniko::ImageData,
        blur_radius: f32,
    ) -> Option<peniko::ImageData> {
        let blur_key =
            cache_key.wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ u64::from(blur_radius.to_bits());
        if let Some(cached) = self.compositor.get_cached_external_image(blur_key) {
            return Some(cached);
        }
        let w = image.width;
        let h = image.height;
        if w == 0 || h == 0 {
            return None;
        }
        let src_img = mani::core::ImageData::from_rgba(w, h, image.data.as_ref().to_vec()).ok()?;
        let src_tex = {
            let ctx = self.compositor.context()?;
            GpuTexture::from_image(
                ctx,
                &src_img,
                mani::core::ColorSpace::Linear,
                false,
                Some("hati-blur-src"),
            )
            .ok()?
        };
        let blurred_view = self
            .compositor
            .blur_image_cached(cache_key, src_tex.view(), w, h, blur_radius)
            .ok()?
            .view()
            .clone();
        self.compositor
            .blit_cached_external_image(blur_key, &blurred_view, w, h, false, 1)
            .ok()
    }

    fn resolve_viewport(
        &mut self,
        scene_id: u64,
        _width_px: u32,
        _height_px: u32,
    ) -> Option<peniko::ImageData> {
        self.viewport_images.get(&scene_id).cloned()
    }
}

fn window_perf_label(win: &crate::runtime::AppWindow, id: WindowId) -> String {
    if !win.options.namespace.is_empty() {
        return win.options.namespace.clone();
    }
    if !win.options.title.is_empty() {
        return win.options.title.clone();
    }
    format!("win-{id:?}")
}

fn render_dirty_windows(rt: &Runtime, host: &SharedHost, perf: &mut PerfTracker) {
    let now = Instant::now();
    let perf_on = perf.is_enabled();
    let targets: Vec<(WindowId, String, FrameReason, bool)> = {
        let mut h = host.borrow_mut();
        h.needs_redraw = false;
        h.windows
            .iter()
            .filter_map(|(&id, w)| {
                if !window_is_renderable(h.wayland.as_ref(), id) {
                    return None;
                }
                let retry_due = w.next_retry_at.is_some_and(|t| now >= t);
                let has_scene = window_scene_due(w, h.scenes.as_ref(), now);
                if !(w.dirty || w.repaint_dirty || w.animating || has_scene || retry_due) {
                    return None;
                }
                let needs_layout = w.dirty
                    || w.animating
                    || retry_due
                    || w.tree.layout_boxes.len() != w.tree.nodes.len();
                let label = if perf_on {
                    window_perf_label(w, id)
                } else {
                    String::new()
                };
                Some((
                    id,
                    label,
                    FrameReason {
                        dirty: w.dirty || w.repaint_dirty,
                        animating: w.animating,
                        scene: has_scene,
                        retry: retry_due,
                    },
                    needs_layout,
                ))
            })
            .collect()
    };

    for (wid, label, reason, needs_layout) in targets {
        let mut timings = FrameTimings::default();
        // Evaluate Luau render function BEFORE borrowing host mutably.
        let render_fn = if needs_layout {
            rt.vm
                .borrow()
                .window_renders
                .get(&wid)
                .and_then(|k| rt.lua.registry_value::<Function>(k).ok())
        } else {
            None
        };
        if let Some(f) = render_fn {
            let t_luau = perf_on.then(Instant::now);
            host.borrow_mut().frame_requested = false;
            match f.call::<Value>(()) {
                Ok(Value::Table(root_tbl)) => match parse_ui_tree(&rt.lua, &root_tbl) {
                    Ok(parsed) => {
                        {
                            let mut vm = rt.vm.borrow_mut();
                            vm.window_callbacks.insert(wid, parsed.callbacks);
                            vm.window_canvases.insert(wid, parsed.canvases);
                        }
                        let mut h = host.borrow_mut();
                        let anim = h.frame_requested;
                        if let Some(win) = h.windows.get_mut(&wid) {
                            win.tree = parsed.tree;
                            win.animating = anim;
                            win.ui_state.sync_auto_focus(&win.tree);
                        }
                    }
                    Err(err) => {
                        log::error!("parse_ui_tree error: {err}");
                        if let Some(win) = host.borrow_mut().windows.get_mut(&wid) {
                            win.animating = false;
                        }
                    }
                },
                Ok(Value::Nil) => {
                    let mut h = host.borrow_mut();
                    let anim = h.frame_requested;
                    if let Some(win) = h.windows.get_mut(&wid) {
                        win.tree.clear();
                        win.animating = anim;
                    }
                }
                Ok(_) => {}
                Err(err) => {
                    log::error!("window render error: {err}");
                    if let Some(win) = host.borrow_mut().windows.get_mut(&wid) {
                        win.animating = false;
                    }
                }
            }
            timings.luau_us = elapsed_us(t_luau);
        }

        if let Err(err) =
            render_single_window(rt, host, wid, now, needs_layout, perf_on, &mut timings)
        {
            let mut h = host.borrow_mut();
            if let Some(win) = h.windows.get_mut(&wid) {
                if win.render_retry < RENDER_RETRY_MAX {
                    win.render_retry += 1;
                    let delay_ms = 16u64 << win.render_retry.min(6);
                    win.next_retry_at = Some(now + Duration::from_millis(delay_ms));
                    log::warn!("render retry {} for window: {err}", win.render_retry);
                } else {
                    log::error!("render failed after retries: {err}");
                    win.dirty = false;
                    win.repaint_dirty = false;
                    win.next_retry_at = None;
                }
            }
        } else if perf_on {
            perf.record_frame(&label, reason, timings);
        }
    }
}

fn render_single_window(
    rt: &Runtime,
    host: &SharedHost,
    wid: WindowId,
    now: Instant,
    needs_layout: bool,
    perf_on: bool,
    timings: &mut FrameTimings,
) -> Result<(), CompositorError> {
    let mut h = host.borrow_mut();
    let time_sec = h.elapsed_sec() as f32;
    let (raw_display, raw_surface, width_px, height_px, logical_w, logical_h, scale) = {
        let Some(wl) = h.wayland.as_ref() else {
            return Ok(());
        };
        let Some(pwin) = wl.window(wid) else {
            return Ok(());
        };
        if !pwin.mapped || !pwin.configured || pwin.width <= 0 || pwin.height <= 0 {
            return Ok(());
        }
        let scale = pwin.scale_factor();
        let lw = pwin.width as f32;
        let lh = pwin.height as f32;
        let pw = (f64::from(pwin.width) * scale).round().max(1.0) as u32;
        let ph = (f64::from(pwin.height) * scale).round().max(1.0) as u32;
        (
            wl.raw_display_ptr(),
            pwin.raw_surface_ptr(),
            pw,
            ph,
            lw,
            lh,
            scale,
        )
    };

    if raw_display.is_null() || raw_surface.is_null() {
        return Ok(());
    }

    h.compositor.set_ui_time(time_sec);

    let h_ref = &mut *h;
    let Some(win) = h_ref.windows.get_mut(&wid) else {
        return Ok(());
    };
    let scene_id = win.scene;
    timings.nodes = win.tree.len();
    let t_layout = perf_on.then(Instant::now);
    let pending_canvases = if !win.tree.is_empty() {
        if needs_layout || win.tree.layout_boxes.len() != win.tree.nodes.len() {
            let _ = h_ref
                .layout
                .compute(&mut win.tree, logical_w, logical_h, &mut h_ref.assets);
        }
        collect_canvas_nodes(&win.tree)
    } else {
        Vec::new()
    };
    timings.layout_us = elapsed_us(t_layout);

    // Release host borrow before invoking Luau canvas callbacks so they can
    // register shaders, query window size, or call ui.spring/ui.pixmap safely.
    drop(h);

    let t_canvas = perf_on.then(Instant::now);
    let canvas_batches = if pending_canvases.is_empty() {
        HashMap::new()
    } else {
        host.borrow_mut().frame_requested = false;
        let batches = collect_canvas_batches(&rt.lua, &rt.vm, wid, &pending_canvases);
        let mut h = host.borrow_mut();
        if h.frame_requested
            && let Some(win) = h.windows.get_mut(&wid)
        {
            win.animating = true;
        }
        batches
    };
    timings.canvas_us = elapsed_us(t_canvas);

    let mut h = host.borrow_mut();
    let h_ref = &mut *h;
    let Some(win) = h_ref.windows.get(&wid) else {
        return Ok(());
    };
    let mut scene = vello::Scene::new();
    let mut registered_externals: Vec<peniko::ImageData> = Vec::new();
    let mut viewport_map: HashMap<u64, peniko::ImageData> = HashMap::new();
    if !win.tree.is_empty() {
        let mut vp_requests: Vec<(u64, u32, u32)> = Vec::new();
        for (idx, node) in win.tree.nodes.iter().enumerate() {
            if let hati_ui::NodeKind::Viewport(vp) = &node.kind
                && vp.scene_id != 0
                && let Some(&bounds) = win.tree.layout_boxes.get(idx)
            {
                let w_px = (bounds.width * scale as f32).round().max(1.0) as u32;
                let h_px = (bounds.height * scale as f32).round().max(1.0) as u32;
                vp_requests.push((vp.scene_id, w_px, h_px));
            }
        }
        if !vp_requests.is_empty()
            && let Some(mgr) = h_ref.scenes.as_mut()
            && h_ref.compositor.ensure_context().is_ok()
        {
            for (raw_sid, w_px, h_px) in vp_requests {
                if viewport_map.contains_key(&raw_sid) {
                    continue;
                }
                let sid = SceneId::from(slotmap::KeyData::from_ffi(raw_sid));
                let view_opt = h_ref
                    .compositor
                    .context()
                    .and_then(|ctx| mgr.render_scene(ctx, sid, w_px, h_px).ok())
                    .cloned();
                if let Some(view) = view_opt
                    && let Some(img) =
                        blit_view_to_vello_image(&mut h_ref.compositor, &view, w_px, h_px)
                {
                    registered_externals.push(img.clone());
                    viewport_map.insert(raw_sid, img);
                }
            }
        }
    }
    let mut canvas_shader_images: HashMap<u32, HashMap<usize, peniko::ImageData>> = HashMap::new();
    for (&canvas_id, cmds) in &canvas_batches {
        let rendered = prepare_canvas_shaders(
            cmds,
            scale as f32,
            &h_ref.ui_shaders,
            &mut h_ref.compositor,
            &mut registered_externals,
        );
        if !rendered.is_empty() {
            canvas_shader_images.insert(canvas_id, rendered);
        }
    }
    let direct_wallpaper: Option<(wgpu::TextureView, [f32; 4])> = if scene_id.is_none()
        && canvas_batches.is_empty()
        && let Some((path, fit, max_dim)) =
            detect_direct_image_backdrop(&win.tree, logical_w, logical_h)
        && h_ref.compositor.ensure_context().is_ok()
        && let Some(ctx) = h_ref.compositor.context()
        && let Some((view, tex_w, tex_h)) = h_ref.assets.acquire_image_gpu(ctx, &path, max_dim)
    {
        let uv_rect = compute_direct_image_uv(logical_w, logical_h, tex_w, tex_h, fit);
        Some((view, uv_rect))
    } else {
        None
    };

    let t_paint = perf_on.then(Instant::now);
    if !win.tree.is_empty() && direct_wallpaper.is_none() {
        let mut preview_resolver = AppPreviewResolver {
            wayland: h_ref.wayland.as_mut(),
            compositor: &mut h_ref.compositor,
            viewport_images: &viewport_map,
            window_id: wid,
            registered_images: Vec::new(),
        };
        let mut canvas_drawer = ReplayCanvasDrawer {
            batches: &canvas_batches,
            shader_images: &canvas_shader_images,
        };
        paint_tree(
            &win.tree,
            &win.ui_state,
            &mut h_ref.assets,
            None,
            &mut scene,
            &mut preview_resolver,
            &mut canvas_drawer,
        );
        registered_externals.extend(preview_resolver.registered_images);
    }
    timings.paint_us = elapsed_us(t_paint);

    let final_scene = if (scale - 1.0).abs() > 1e-4 && !scene.encoding().is_empty() {
        let mut scaled = vello::Scene::new();
        scaled.append(&scene, Some(Affine::scale(scale)));
        scaled
    } else {
        scene
    };

    if scene_id.is_none() && direct_wallpaper.is_none() && final_scene.encoding().is_empty() {
        for img in registered_externals.drain(..) {
            h_ref.compositor.unregister_external_texture(img);
        }
        h_ref.compositor.destroy_surface(wid);
        let is_animating = h_ref.windows.get(&wid).is_some_and(|w| w.animating);
        if let Some(wl) = h_ref.wayland.as_mut() {
            if is_animating {
                wl.request_window_frame(wid);
            }
            if wl.commit_transparent_window(wid, logical_w as i32, logical_h as i32) {
                wl.capture_mut().commit_rendered_previews(wid);
                wl.pump_capture_streaming();
                let _ = wl.flush(&mut h_ref.reactor);
                if let Some(win) = h_ref.windows.get_mut(&wid) {
                    win.dirty = false;
                    win.repaint_dirty = false;
                    win.render_retry = 0;
                    win.next_retry_at = None;
                }
                return Ok(());
            }
            if is_animating {
                wl.cancel_window_frame(wid);
            }
        }
    }

    // SAFETY: Wayland display and surface stay alive until Compositor::destroy_surface is called.
    unsafe {
        h_ref
            .compositor
            .ensure_surface(wid, raw_display, raw_surface, width_px, height_px)?;
    }
    if let Some(wl) = h_ref.wayland.as_mut() {
        wl.set_window_viewport_destination(wid, logical_w as i32, logical_h as i32);
    }

    let mut scene_backdrop_storage = scene_id.and_then(|sid| {
        h_ref.scenes.as_mut().map(|mgr| {
            move |ctx: &GpuContext,
                  shaders: &mut mani::shader::ShaderRegistry,
                  fullscreen: &mut mani::render2d::FullscreenPass,
                  blit_shader: mani::shader::ShaderId,
                  encoder: &mut wgpu::CommandEncoder,
                  dst_view: &wgpu::TextureView,
                  dst_format: wgpu::TextureFormat,
                  w: u32,
                  h: u32,
                  premul: bool|
                  -> Result<(), CompositorError> {
                let custom_post = mgr.scene(sid).and_then(|s| {
                    s.post
                        .custom_effects
                        .iter()
                        .find(|e| e.enabled)
                        .map(|e| (e.shader_id, e.params, s.time_sec()))
                });
                let src_view = mgr
                    .render_scene(ctx, sid, w, h)
                    .map_err(|e| CompositorError::Backdrop(e.to_string()))?;
                if let Some((shader_id, params, time_sec)) = custom_post {
                    match encode_custom_post(
                        ctx, shaders, fullscreen, shader_id, params, time_sec, encoder, src_view,
                        dst_view, dst_format, w, h,
                    ) {
                        Ok(()) => return Ok(()),
                        Err(err) => log::error!("custom post shader failed: {err}"),
                    }
                }
                encode_blit(
                    ctx,
                    shaders,
                    fullscreen,
                    blit_shader,
                    encoder,
                    src_view,
                    dst_view,
                    dst_format,
                    premul,
                    true,
                )
            }
        })
    });
    let mut image_backdrop_storage = direct_wallpaper.map(|(src_view, uv_rect)| {
        move |ctx: &GpuContext,
              shaders: &mut mani::shader::ShaderRegistry,
              fullscreen: &mut mani::render2d::FullscreenPass,
              blit_shader: mani::shader::ShaderId,
              encoder: &mut wgpu::CommandEncoder,
              dst_view: &wgpu::TextureView,
              dst_format: wgpu::TextureFormat,
              _w: u32,
              _h: u32,
              premul: bool|
              -> Result<(), CompositorError> {
            encode_blit_uv(
                ctx,
                shaders,
                fullscreen,
                blit_shader,
                encoder,
                &src_view,
                dst_view,
                dst_format,
                premul,
                true,
                uv_rect,
            )
        }
    });
    let backdrop_hook: Option<&mut hati_gfx::BackdropHook<'_>> =
        if let Some(f) = scene_backdrop_storage.as_mut() {
            Some(f as &mut hati_gfx::BackdropHook<'_>)
        } else {
            image_backdrop_storage
                .as_mut()
                .map(|f| f as &mut hati_gfx::BackdropHook<'_>)
        };
    if let Some(wl) = h_ref.wayland.as_mut() {
        wl.request_window_frame(wid);
    }

    let t_gpu = perf_on.then(Instant::now);
    let render_res = h_ref
        .compositor
        .render_window(wid, &final_scene, backdrop_hook);
    timings.gpu_us = elapsed_us(t_gpu);

    for img in registered_externals {
        h_ref.compositor.unregister_external_texture(img);
    }

    if let Err(err) = render_res {
        if let Some(wl) = h_ref.wayland.as_mut() {
            wl.cancel_window_frame(wid);
        }
        return Err(err);
    }

    if let Some(wl) = h_ref.wayland.as_mut() {
        wl.capture_mut().commit_rendered_previews(wid);
        wl.pump_capture_streaming();
        let _ = wl.flush(&mut h_ref.reactor);
    }
    if let Some(win) = h_ref.windows.get_mut(&wid) {
        win.dirty = false;
        win.repaint_dirty = false;
        win.render_retry = 0;
        win.next_retry_at = None;
    }
    let _ = now;
    Ok(())
}

/// Executes Wayland/GPU-safe teardown order:
/// stop capture -> destroy popups -> destroy parent GPU surfaces -> destroy Wayland windows
/// -> release GPU assets -> shutdown Wayland.
fn shutdown_all(host: &SharedHost, watcher: &mut Option<HotReloadWatcher>, runtime: &Runtime) {
    runtime.release_host_resources();

    let mut h = host.borrow_mut();
    if let Some(w) = watcher.as_mut() {
        w.shutdown(&mut h.reactor);
    }
    if let Some(wl) = h.wayland.as_mut() {
        wl.stop_capture_streaming();
    }

    let popup_ids: Vec<WindowId> = h
        .windows
        .iter()
        .filter(|(_, w)| w.parent_id.is_some())
        .map(|(&id, _)| id)
        .collect();
    let parent_ids: Vec<WindowId> = h
        .windows
        .iter()
        .filter(|(_, w)| w.parent_id.is_none())
        .map(|(&id, _)| id)
        .collect();

    for id in popup_ids {
        h.compositor.destroy_surface(id);
        if let Some(wl) = h.wayland.as_mut() {
            wl.destroy_window(id);
        }
        h.windows.remove(&id);
    }
    for id in parent_ids {
        h.compositor.destroy_surface(id);
        if let Some(wl) = h.wayland.as_mut() {
            wl.destroy_window(id);
        }
        h.windows.remove(&id);
    }

    h.scenes = None;
    h.assets.release_gpu();
    h.compositor.shutdown();

    let h_ref = &mut *h;
    if let Some(wl) = h_ref.wayland.as_mut() {
        wl.shutdown(&mut h_ref.reactor);
    }
    h_ref.fs_watcher.shutdown(&mut h_ref.reactor);
    h_ref.ipc.shutdown(&mut h_ref.reactor);
    h_ref.http.shutdown();
    h_ref.audio_monitor.stop();
    h_ref.audio_mixer.shutdown();
    h_ref.dbus.shutdown();
}
