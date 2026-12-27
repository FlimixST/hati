//! Wayland client connection backed by `smithay-client-toolkit` and integrated with [`Reactor`].

mod clipboard;
mod input;
mod registry;
mod window_dispatch;

use std::collections::HashMap;
use std::ffi::c_void;
use std::io;
use std::os::fd::{AsFd, AsRawFd, RawFd};
use std::time::Duration;

use hati_core::{CursorShape, FdToken, Modifiers, Reactor, TimerToken, WindowId};
use rustix::event::epoll::EventFlags;
use slotmap::SlotMap;
use smithay_client_toolkit::compositor::CompositorState;
use smithay_client_toolkit::data_device_manager::DataDeviceManagerState;
use smithay_client_toolkit::output::OutputState;
use smithay_client_toolkit::registry::RegistryState;
use smithay_client_toolkit::seat::SeatState;
use smithay_client_toolkit::seat::pointer::cursor_shape::CursorShapeManager;
use smithay_client_toolkit::shell::wlr_layer::LayerShell;
use smithay_client_toolkit::shell::xdg::XdgShell;
use smithay_client_toolkit::shm::Shm;
use smithay_client_toolkit::shm::slot::{Buffer as ShmSlotBuffer, SlotPool};
use thiserror::Error;
use wayland_client::backend::ReadEventsGuard;
use wayland_client::globals::registry_queue_init;
use wayland_client::protocol::wl_keyboard::WlKeyboard;
use wayland_client::protocol::wl_output::{Transform, WlOutput};
use wayland_client::protocol::wl_pointer::WlPointer;
use wayland_client::protocol::wl_seat::WlSeat;
use wayland_client::protocol::wl_shm;
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::{Connection, EventQueue, Proxy, QueueHandle};
use wayland_protocols::ext::foreign_toplevel_list::v1::client::ext_foreign_toplevel_list_v1::ExtForeignToplevelListV1;
use wayland_protocols::ext::image_capture_source::v1::client::ext_foreign_toplevel_image_capture_source_manager_v1::ExtForeignToplevelImageCaptureSourceManagerV1;
use wayland_protocols::ext::image_capture_source::v1::client::ext_output_image_capture_source_manager_v1::ExtOutputImageCaptureSourceManagerV1;
use wayland_protocols::ext::image_copy_capture::v1::client::ext_image_copy_capture_manager_v1::ExtImageCopyCaptureManagerV1;
use wayland_protocols::ext::workspace::v1::client::ext_workspace_manager_v1::ExtWorkspaceManagerV1;
use wayland_protocols::wp::cursor_shape::v1::client::wp_cursor_shape_device_v1::WpCursorShapeDeviceV1;
use wayland_protocols::wp::fractional_scale::v1::client::wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1;
use wayland_protocols::wp::linux_dmabuf::zv1::client::zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1;
use wayland_protocols::wp::viewporter::client::wp_viewporter::WpViewporter;
use wayland_protocols_wlr::foreign_toplevel::v1::client::zwlr_foreign_toplevel_manager_v1::ZwlrForeignToplevelManagerV1;
use wayland_protocols_wlr::screencopy::v1::client::zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1;

use crate::capture::{
    CaptureManager, OutputCaptureError, capture_output_rgba, capture_output_rgba_screencopy,
};
use crate::hotkeys::{HotkeyBackup, HotkeyError, HotkeyManager, XxModifiers};
use crate::protocols::hyprland_global_shortcuts_v1::hyprland_global_shortcuts_manager_v1::HyprlandGlobalShortcutsManagerV1;
use crate::protocols::xx_hotkey_v1::xx_hotkey_manager_v1::XxHotkeyManagerV1;
use crate::surface::SCALE_BASE;
use crate::types::{
    CapturedImage, InputMode, InputRect, OutputInfo, PopupPlacement, WindowEvent, WindowKind,
    WindowOptions, WmSnapshot,
};
use crate::wayland::clipboard::ClipboardState;
use crate::wayland::input::{RepeatInfo, to_protocol_cursor};
use crate::wayland::registry::{probe_output_scales, probe_scale};
use crate::window::{PlatformWindow, SurfaceEnv};
use crate::wm::WmTracker;

const WINDOW_EVENTS_MAX: usize = 4096;
const WINDOWS_MAX: usize = 256;

#[derive(Debug, Error)]
pub enum WaylandError {
    #[error("failed to connect to wayland display: {0}")]
    Connect(String),
    #[error("wayland roundtrip failed: {0}")]
    Roundtrip(String),
    #[error("wayland dispatch failed: {0}")]
    Dispatch(String),
    #[error("missing required wayland global: {0}")]
    MissingGlobal(&'static str),
    #[error("invalid window operation: {0}")]
    InvalidWindow(&'static str),
    #[error("reactor error: {0}")]
    Reactor(#[from] io::Error),
}

/// Internal Wayland dispatch state owned by [`WaylandConnection`].
pub struct WaylandState {
    pub(crate) needs_update: bool,
    pub(crate) registry_state: RegistryState,
    pub(crate) compositor_state: CompositorState,
    pub(crate) layer_shell: LayerShell,
    pub(crate) xdg_shell: Option<XdgShell>,
    pub(crate) shm: Option<Shm>,
    pub(crate) output_state: OutputState,
    pub(crate) seat_state: SeatState,
    pub(crate) dmabuf: Option<ZwpLinuxDmabufV1>,
    pub(crate) output_source_mgr: Option<ExtOutputImageCaptureSourceManagerV1>,
    pub(crate) screencopy_mgr: Option<(ZwlrScreencopyManagerV1, u32)>,
    pub(crate) viewporter: Option<WpViewporter>,
    pub(crate) fractional_scale: Option<WpFractionalScaleManagerV1>,
    pub(crate) cursor_shape_mgr: Option<CursorShapeManager>,
    pub(crate) cursor_device: Option<WpCursorShapeDeviceV1>,
    pub(crate) clipboard: ClipboardState,
    pub(crate) seat: Option<WlSeat>,
    pub(crate) pointer: Option<WlPointer>,
    pub(crate) keyboard: Option<WlKeyboard>,
    pub(crate) modifiers: Modifiers,
    pub(crate) repeat_rate: i32,
    pub(crate) repeat_delay: i32,
    pub(crate) repeat_active: Option<RepeatInfo>,
    pub(crate) repeat_needs_arm: bool,
    pub(crate) repeat_needs_disarm: bool,
    pub(crate) output_scales: HashMap<u32, u32>,
    pub default_scale_num: u32,
    pub scale_dirty: bool,
    pub outputs_dirty: bool,
    pub(crate) ready: bool,
    pub serial: u32,
    pub pointer_enter_serial: u32,
    pub(crate) active_window: Option<WindowId>,
    pub(crate) keyboard_focus: Option<WindowId>,
    pub(crate) windows: SlotMap<WindowId, PlatformWindow>,
    pub(crate) window_events: Vec<WindowEvent>,
    pub wm: WmTracker,
    pub capture: CaptureManager,
    pub hotkeys: HotkeyManager,
}

impl WaylandState {
    pub(crate) fn ensure_cursor_device(&mut self, qh: &QueueHandle<Self>) {
        if self.cursor_device.is_some() {
            return;
        }
        if let (Some(mgr), Some(pointer)) = (&self.cursor_shape_mgr, &self.pointer) {
            self.cursor_device = Some(mgr.get_shape_device(pointer, qh));
        }
    }

    pub(crate) fn ensure_data_device(&mut self, qh: &QueueHandle<Self>) {
        self.clipboard.ensure_data_device(self.seat.as_ref(), qh);
    }

    pub(crate) fn target_window_for_surface(&self, surface: &WlSurface) -> Option<WindowId> {
        let target_id = surface.id();
        for (id, win) in &self.windows {
            if win.wl_surface().is_some_and(|s| s.id() == target_id) {
                return Some(id);
            }
        }
        None
    }

    fn supports_fractional_scale(&self) -> bool {
        self.viewporter.is_some() && self.fractional_scale.is_some()
    }

    pub(crate) fn scale_for_output(&self, output: Option<&WlOutput>) -> u32 {
        if !self.supports_fractional_scale() {
            return SCALE_BASE;
        }
        match output {
            Some(target) => self.resolved_output_scale(target),
            None => self
                .output_state
                .outputs()
                .next()
                .map(|o| self.resolved_output_scale(&o))
                .unwrap_or(self.default_scale_num),
        }
    }

    fn resolved_output_scale(&self, output: &WlOutput) -> u32 {
        let id = output.id().protocol_id();
        if let Some(&scale) = self.output_scales.get(&id) {
            return scale;
        }
        if let Some(info) = self.output_state.info(output)
            && info.scale_factor > 0
            && info.scale_factor <= 10
            && let Ok(factor) = u32::try_from(info.scale_factor)
            && let Some(scaled) = factor.checked_mul(SCALE_BASE)
        {
            return scaled;
        }
        self.default_scale_num
    }

    pub(crate) fn set_output_scale(&mut self, output: Option<&WlOutput>, scale_num: u32) {
        match output {
            Some(target) => {
                let id = target.id().protocol_id();
                let prev = self.output_scales.insert(id, scale_num);
                if prev != Some(scale_num) {
                    self.scale_dirty = true;
                }
            }
            None => {
                if self.default_scale_num != scale_num {
                    self.default_scale_num = scale_num;
                    self.scale_dirty = true;
                }
                let mut outputs = self.output_state.outputs();
                if let Some(single) = outputs.next()
                    && outputs.next().is_none()
                {
                    let id = single.id().protocol_id();
                    let prev = self.output_scales.insert(id, scale_num);
                    if prev != Some(scale_num) {
                        self.scale_dirty = true;
                    }
                }
            }
        }
    }

    pub(crate) fn stop_repeat(&mut self) {
        if self.repeat_active.take().is_some() {
            self.repeat_needs_disarm = true;
            self.repeat_needs_arm = false;
        }
    }

    pub(crate) fn start_repeat(&mut self, raw_code: u32, name: String, text: String) {
        if self.repeat_rate <= 0 || self.repeat_delay < 0 {
            return;
        }
        self.repeat_active = Some(RepeatInfo {
            raw_code,
            name,
            text,
        });
        self.repeat_needs_arm = true;
        self.repeat_needs_disarm = false;
    }

    fn output_infos(&self) -> Vec<OutputInfo> {
        self.output_state
            .outputs()
            .enumerate()
            .map(|(idx, output)| {
                let info = self.output_state.info(&output);
                let name = info
                    .as_ref()
                    .and_then(|i| i.name.clone())
                    .unwrap_or_else(|| format!("output-{idx}"));
                let model = info.as_ref().map(|i| i.model.clone()).unwrap_or_default();
                let (x, y) = info
                    .as_ref()
                    .and_then(|i| i.logical_position)
                    .or_else(|| info.as_ref().map(|i| i.location))
                    .unwrap_or((0, 0));
                let (width, height) = info
                    .as_ref()
                    .map(|i| {
                        let current = i
                            .modes
                            .iter()
                            .find(|m| m.current)
                            .map(|m| m.dimensions)
                            .unwrap_or((1920, 1080));
                        let rotated = matches!(
                            i.transform,
                            Transform::_90
                                | Transform::_270
                                | Transform::Flipped90
                                | Transform::Flipped270
                        );
                        if rotated {
                            (current.1, current.0)
                        } else {
                            current
                        }
                    })
                    .unwrap_or((1920, 1080));
                OutputInfo {
                    name,
                    model,
                    x,
                    y,
                    width,
                    height,
                    scale_num: self.resolved_output_scale(&output),
                }
            })
            .collect()
    }

    fn output_names_by_id(&self) -> HashMap<u32, String> {
        self.output_state
            .outputs()
            .enumerate()
            .map(|(idx, output)| {
                let name = self
                    .output_state
                    .info(&output)
                    .and_then(|i| i.name)
                    .unwrap_or_else(|| format!("output-{idx}"));
                (output.id().protocol_id(), name)
            })
            .collect()
    }

    pub(crate) fn push_window_event(&mut self, ev: WindowEvent) {
        if self.window_events.len() >= WINDOW_EVENTS_MAX {
            log::warn!("wayland: window event queue full ({WINDOW_EVENTS_MAX}), dropping event");
            return;
        }
        self.window_events.push(ev);
    }
}

struct TransparentShmBuffer {
    _pool: SlotPool,
    buffer: ShmSlotBuffer,
}

/// Shared Wayland connection integrated with [`Reactor`].
pub struct WaylandConnection {
    conn: Connection,
    event_queue: EventQueue<WaylandState>,
    qh: QueueHandle<WaylandState>,
    state: WaylandState,
    fd_token: Option<FdToken>,
    want_write: bool,
    repeat_timer: Option<TimerToken>,
    capture_retry_timer: Option<TimerToken>,
    read_guard: Option<ReadEventsGuard>,
    transparent_shm: Option<TransparentShmBuffer>,
}

impl WaylandConnection {
    pub fn connect(reactor: &mut Reactor) -> Result<Self, WaylandError> {
        let conn =
            Connection::connect_to_env().map_err(|e| WaylandError::Connect(e.to_string()))?;
        let (globals, mut event_queue) = registry_queue_init::<WaylandState>(&conn)
            .map_err(|e| WaylandError::Roundtrip(e.to_string()))?;
        let qh = event_queue.handle();

        let compositor_state = CompositorState::bind(&globals, &qh)
            .map_err(|_| WaylandError::MissingGlobal("wl_compositor"))?;
        let layer_shell = LayerShell::bind(&globals, &qh)
            .map_err(|_| WaylandError::MissingGlobal("zwlr_layer_shell_v1"))?;
        let xdg_shell = XdgShell::bind(&globals, &qh).ok();
        let shm = Shm::bind(&globals, &qh).ok();
        let data_device_manager = DataDeviceManagerState::bind(&globals, &qh).ok();
        let cursor_shape_mgr = CursorShapeManager::bind(&globals, &qh).ok();

        let viewporter = globals.bind::<WpViewporter, _, _>(&qh, 1..=1, ()).ok();
        let fractional_scale = globals
            .bind::<WpFractionalScaleManagerV1, _, _>(&qh, 1..=1, ())
            .ok();
        let dmabuf = globals.bind::<ZwpLinuxDmabufV1, _, _>(&qh, 2..=4, ()).ok();
        let screencopy_mgr = globals
            .bind::<ZwlrScreencopyManagerV1, _, _>(&qh, 1..=3, ())
            .ok()
            .map(|mgr| {
                let ver = mgr.version();
                (mgr, ver)
            });
        let output_source_mgr = globals
            .bind::<ExtOutputImageCaptureSourceManagerV1, _, _>(&qh, 1..=1, ())
            .ok();

        let mut capture = CaptureManager::new();
        if let Some(shm_state) = &shm {
            capture.bind_shm(shm_state.wl_shm().clone());
        }
        if let Some(dmabuf_mgr) = &dmabuf {
            capture.bind_dmabuf(dmabuf_mgr.clone());
        }
        if let Ok(list) = globals.bind::<ExtForeignToplevelListV1, _, _>(&qh, 1..=1, ()) {
            capture.bind_toplevel_list(list);
        }
        if let Ok(mgr) =
            globals.bind::<ExtForeignToplevelImageCaptureSourceManagerV1, _, _>(&qh, 1..=1, ())
        {
            capture.bind_source_manager(mgr);
        }
        if let Ok(mgr) = globals.bind::<ExtImageCopyCaptureManagerV1, _, _>(&qh, 1..=1, ()) {
            capture.bind_capture_manager(mgr);
        }

        let mut wm = WmTracker::new();
        if let Ok(mgr) = globals.bind::<ExtWorkspaceManagerV1, _, _>(&qh, 1..=1, ()) {
            wm.bind_workspace_manager(mgr);
        }
        if let Ok(mgr) = globals.bind::<ZwlrForeignToplevelManagerV1, _, _>(&qh, 1..=3, ()) {
            wm.bind_toplevel_manager(mgr);
        }

        let mut hotkeys = HotkeyManager::new();
        if let Ok(mgr) = globals.bind::<HyprlandGlobalShortcutsManagerV1, _, _>(&qh, 1..=1, ()) {
            hotkeys.bind_hyprland_manager(mgr);
        }
        if let Ok(mgr) = globals.bind::<XxHotkeyManagerV1, _, _>(&qh, 1..=1, ()) {
            hotkeys.bind_xx_manager(mgr);
        }

        let mut clipboard = ClipboardState::default();
        clipboard.data_device_manager = data_device_manager;

        let mut state = WaylandState {
            needs_update: false,
            registry_state: RegistryState::new(&globals),
            compositor_state,
            layer_shell,
            xdg_shell,
            shm,
            output_state: OutputState::new(&globals, &qh),
            seat_state: SeatState::new(&globals, &qh),
            dmabuf,
            output_source_mgr,
            screencopy_mgr,
            viewporter,
            fractional_scale,
            cursor_shape_mgr,
            cursor_device: None,
            clipboard,
            seat: None,
            pointer: None,
            keyboard: None,
            modifiers: Modifiers::default(),
            repeat_rate: 25,
            repeat_delay: 400,
            repeat_active: None,
            repeat_needs_arm: false,
            repeat_needs_disarm: false,
            output_scales: HashMap::new(),
            default_scale_num: SCALE_BASE,
            scale_dirty: false,
            outputs_dirty: false,
            ready: false,
            serial: 0,
            pointer_enter_serial: 0,
            active_window: None,
            keyboard_focus: None,
            windows: SlotMap::with_key(),
            window_events: Vec::new(),
            wm,
            capture,
            hotkeys,
        };

        event_queue
            .roundtrip(&mut state)
            .map_err(|e| WaylandError::Roundtrip(e.to_string()))?;

        probe_scale(&conn, &globals, &mut state);
        probe_output_scales(&conn, &globals, &mut state);
        state.ready = true;

        let fd = conn.as_fd().as_raw_fd();
        // SAFETY: fd belongs to conn, which outlives its reactor registration.
        let fd_token = unsafe { reactor.add_fd(fd, EventFlags::IN)? };

        Ok(Self {
            conn,
            event_queue,
            qh,
            state,
            fd_token: Some(fd_token),
            want_write: false,
            repeat_timer: None,
            capture_retry_timer: None,
            read_guard: None,
            transparent_shm: None,
        })
    }

    pub fn as_raw_fd(&self) -> RawFd {
        self.conn.as_fd().as_raw_fd()
    }

    /// Returns the native `wl_display*` pointer via `wayland-client/system`.
    pub fn raw_display_ptr(&self) -> *mut c_void {
        self.conn.backend().display_ptr().cast()
    }

    pub fn window_raw_surface_ptr(&self, window_id: WindowId) -> *mut c_void {
        self.window(window_id)
            .map(PlatformWindow::raw_surface_ptr)
            .unwrap_or(std::ptr::null_mut())
    }

    pub fn fd_token(&self) -> Option<FdToken> {
        self.fd_token
    }

    pub fn dispatch_pending(&mut self) -> Result<usize, WaylandError> {
        self.event_queue
            .dispatch_pending(&mut self.state)
            .map_err(|e| WaylandError::Dispatch(e.to_string()))
    }

    pub fn prepare_read(&mut self) -> Result<(), WaylandError> {
        loop {
            self.dispatch_pending()?;
            if self.read_guard.is_some() {
                return Ok(());
            }
            if let Some(guard) = self.event_queue.prepare_read() {
                self.read_guard = Some(guard);
                return Ok(());
            }
        }
    }

    pub fn prepare_wait(&mut self, reactor: &mut Reactor) -> Result<bool, WaylandError> {
        self.state.needs_update = false;
        self.sync_timers(reactor);
        loop {
            self.dispatch_pending()?;
            self.flush(reactor)?;
            if self.read_guard.is_some() {
                break;
            }
            if let Some(guard) = self.event_queue.prepare_read() {
                self.read_guard = Some(guard);
                break;
            }
        }
        let has_work = self.state.needs_update
            || !self.state.window_events.is_empty()
            || self.state.capture.dirty
            || self.state.wm.dirty
            || self.state.outputs_dirty
            || self.state.scale_dirty;
        self.state.needs_update = false;
        Ok(has_work)
    }

    pub fn cancel_read(&mut self) {
        self.read_guard = None;
    }

    pub fn handle_fd_event(
        &mut self,
        flags: EventFlags,
        reactor: &mut Reactor,
    ) -> Result<(), WaylandError> {
        if flags.contains(EventFlags::IN) {
            if let Some(guard) = self.read_guard.take()
                && let Err(err) = guard.read()
                && !matches!(
                    err,
                    wayland_client::backend::WaylandError::Io(ref io_err)
                        if io_err.kind() == io::ErrorKind::WouldBlock
                )
            {
                return Err(WaylandError::Dispatch(err.to_string()));
            }
            self.dispatch_pending()?;
        }
        if flags.intersects(EventFlags::HUP | EventFlags::ERR) {
            return Err(WaylandError::Dispatch("wayland socket hangup".to_string()));
        }

        if flags.contains(EventFlags::OUT) {
            self.flush(reactor)?;
        }
        self.sync_timers(reactor);
        Ok(())
    }

    pub fn handle_timer_event(&mut self, token: TimerToken, reactor: &mut Reactor) -> bool {
        if self.repeat_timer == Some(token) {
            if let (Some(rep), Some(win_id)) =
                (&self.state.repeat_active, self.state.keyboard_focus)
            {
                let mods = self.state.modifiers;
                let name = rep.name.clone();
                let text = rep.text.clone();
                self.state.push_window_event(WindowEvent::Key {
                    window_id: win_id,
                    name,
                    text,
                    mods,
                });
            } else if let Some(t) = self.repeat_timer.take() {
                reactor.cancel_timer(t);
            }
            return true;
        }
        if self.capture_retry_timer == Some(token) {
            self.capture_retry_timer = None;
            self.state.capture.pump_streaming(&self.qh);
            self.sync_capture_retry_timer(reactor);
            return true;
        }
        false
    }

    pub fn flush(&mut self, reactor: &mut Reactor) -> Result<(), WaylandError> {
        let Some(token) = self.fd_token else {
            return Ok(());
        };
        match self.conn.flush() {
            Ok(()) => {
                if self.want_write {
                    reactor.mod_fd(token, EventFlags::IN)?;
                    self.want_write = false;
                }
            }
            Err(wayland_client::backend::WaylandError::Io(ref err))
                if err.kind() == io::ErrorKind::WouldBlock =>
            {
                if !self.want_write {
                    reactor.mod_fd(token, EventFlags::IN | EventFlags::OUT)?;
                    self.want_write = true;
                }
            }
            Err(err) => return Err(WaylandError::Dispatch(err.to_string())),
        }
        Ok(())
    }

    pub fn create_window(&mut self, options: &WindowOptions) -> Result<WindowId, WaylandError> {
        if self.state.windows.len() >= WINDOWS_MAX {
            return Err(WaylandError::InvalidWindow("window limit reached"));
        }
        let output = options
            .output
            .as_deref()
            .and_then(|name| self.find_output(name));
        let scale_num = self.state.scale_for_output(output.as_ref());

        match options.kind {
            WindowKind::Layer => {}
            WindowKind::Toplevel => {
                if self.state.xdg_shell.is_none() {
                    return Err(WaylandError::MissingGlobal("xdg_wm_base"));
                }
            }
            WindowKind::Popup => {
                if i32::try_from(options.width).ok().is_none_or(|w| w <= 0)
                    || i32::try_from(options.height).ok().is_none_or(|h| h <= 0)
                {
                    return Err(WaylandError::InvalidWindow("invalid popup window size"));
                }
            }
        }

        let state = &mut self.state;
        let qh = &self.qh;
        let id = state.windows.insert_with_key(|id| match options.kind {
            WindowKind::Layer => {
                let env = SurfaceEnv {
                    compositor: &state.compositor_state,
                    viewporter: state.viewporter.as_ref(),
                    fractional_scale: state.fractional_scale.as_ref(),
                    qh,
                };
                PlatformWindow::new_layer(id, &env, &state.layer_shell, output, scale_num, options)
            }
            WindowKind::Toplevel => {
                let xdg_shell = state.xdg_shell.as_ref().expect("validated above");
                let env = SurfaceEnv {
                    compositor: &state.compositor_state,
                    viewporter: state.viewporter.as_ref(),
                    fractional_scale: state.fractional_scale.as_ref(),
                    qh,
                };
                PlatformWindow::new_toplevel(id, &env, xdg_shell, output, scale_num, options)
            }
            WindowKind::Popup => {
                PlatformWindow::new_popup(id, scale_num, options).expect("validated above")
            }
        });
        Ok(id)
    }

    pub fn show_popup(
        &mut self,
        popup_id: WindowId,
        parent_window_id: WindowId,
        placement: PopupPlacement,
    ) -> Result<(), WaylandError> {
        let (parent, parent_scale) = {
            let parent_win = self
                .window(parent_window_id)
                .ok_or(WaylandError::InvalidWindow("parent window not found"))?;
            let layer = parent_win
                .layer_surface()
                .cloned()
                .ok_or(WaylandError::InvalidWindow("parent has no layer surface"))?;
            (layer, parent_win.effective_scale_num())
        };
        let state = &mut self.state;
        let xdg_shell = state
            .xdg_shell
            .as_ref()
            .ok_or(WaylandError::MissingGlobal("xdg_wm_base"))?;
        let seat = state
            .seat
            .as_ref()
            .ok_or(WaylandError::MissingGlobal("wl_seat"))?;
        let env = SurfaceEnv {
            compositor: &state.compositor_state,
            viewporter: state.viewporter.as_ref(),
            fractional_scale: state.fractional_scale.as_ref(),
            qh: &self.qh,
        };
        let win = state
            .windows
            .get_mut(popup_id)
            .ok_or(WaylandError::InvalidWindow("popup window not found"))?;
        win.scale_num = parent_scale;
        win.show_popup(&parent, placement, &env, xdg_shell, seat)
            .map_err(WaylandError::InvalidWindow)
    }

    pub fn hide_popup(&mut self, popup_id: WindowId) {
        if self.state.active_window == Some(popup_id) {
            self.state.active_window = None;
        }
        if self.state.keyboard_focus == Some(popup_id) {
            self.state.stop_repeat();
            self.state.keyboard_focus = None;
        }
        if let Some(win) = self.window_mut(popup_id) {
            win.hide_popup();
        }
    }

    pub fn apply_window_options(&mut self, window_id: WindowId, options: &WindowOptions) {
        let state = &mut self.state;
        if let Some(win) = state.windows.get_mut(window_id) {
            win.apply_options(Some(&state.compositor_state), options);
        }
    }

    pub fn set_window_input_region(
        &mut self,
        window_id: WindowId,
        input: InputMode,
        rects: Option<&[InputRect]>,
    ) {
        let state = &mut self.state;
        if let Some(win) = state.windows.get_mut(window_id) {
            win.set_input(Some(&state.compositor_state), input, rects);
            if let Some(surface) = &win.surface {
                surface.commit();
            }
        }
    }

    pub fn start_window_move(&self, window_id: WindowId) {
        if let Some(win) = self.window(window_id) {
            win.start_move(self.state.seat.as_ref(), self.state.serial);
        }
    }

    pub fn request_window_frame(&mut self, window_id: WindowId) {
        let qh = self.qh.clone();
        if let Some(win) = self.window_mut(window_id) {
            win.request_frame(&qh);
        }
    }

    pub fn cancel_window_frame(&mut self, window_id: WindowId) {
        if let Some(win) = self.window_mut(window_id) {
            win.cancel_frame();
        }
    }

    pub fn set_window_viewport_destination(
        &mut self,
        window_id: WindowId,
        width: i32,
        height: i32,
    ) {
        if let Some(win) = self.window_mut(window_id) {
            win.set_viewport_destination(width, height);
        }
    }

    /// Commits a shared 1x1 transparent `wl_shm` buffer scaled via `wp_viewport` to `(width, height)`.
    ///
    /// Keeps invisible hit-only and hidden overlay windows mapped without allocating a Vulkan
    /// swapchain. Returns `false` when `wl_shm` or `wp_viewport` is unavailable.
    pub fn commit_transparent_window(
        &mut self,
        window_id: WindowId,
        width: i32,
        height: i32,
    ) -> bool {
        if width <= 0 || height <= 0 {
            return false;
        }
        let has_viewport = self
            .state
            .windows
            .get(window_id)
            .and_then(|w| w.surface.as_ref())
            .is_some_and(crate::surface::Surface::has_viewport);
        if !has_viewport {
            return false;
        }

        if self.transparent_shm.is_none() {
            let Some(shm) = self.state.shm.as_ref() else {
                return false;
            };
            let Ok(mut pool) = SlotPool::new(4, shm) else {
                return false;
            };
            let Ok((buffer, canvas)) = pool.create_buffer(1, 1, 4, wl_shm::Format::Argb8888) else {
                return false;
            };
            canvas.fill(0);
            self.transparent_shm = Some(TransparentShmBuffer {
                _pool: pool,
                buffer,
            });
        }

        let Some(transparent) = self.transparent_shm.as_ref() else {
            return false;
        };
        let Some(win) = self.state.windows.get_mut(window_id) else {
            return false;
        };
        let Some(surface) = win.surface.as_mut() else {
            return false;
        };
        surface.set_viewport_destination(width, height);
        surface
            .wl_surface()
            .attach(Some(transparent.buffer.wl_buffer()), 0, 0);
        surface.wl_surface().damage_buffer(0, 0, 1, 1);
        surface.commit();
        true
    }

    pub fn destroy_window(&mut self, window_id: WindowId) {
        if self.state.active_window == Some(window_id) {
            self.state.active_window = None;
        }
        if self.state.keyboard_focus == Some(window_id) {
            self.state.stop_repeat();
            self.state.keyboard_focus = None;
        }
        self.state.capture.clear_window_previews(window_id);
        if let Some(mut win) = self.state.windows.remove(window_id) {
            win.destroy();
        }
    }

    /// Destroys all windows in Wayland-safe order: popups first, then parent windows.
    pub fn destroy_all_windows(&mut self) {
        let popup_ids: Vec<WindowId> = self
            .state
            .windows
            .iter()
            .filter(|(_, w)| w.is_popup())
            .map(|(id, _)| id)
            .collect();
        for id in popup_ids {
            self.destroy_window(id);
        }
        let parent_ids: Vec<WindowId> = self.state.windows.keys().collect();
        for id in parent_ids {
            self.destroy_window(id);
        }
    }

    pub fn window(&self, window_id: WindowId) -> Option<&PlatformWindow> {
        self.state.windows.get(window_id)
    }

    pub fn window_mut(&mut self, window_id: WindowId) -> Option<&mut PlatformWindow> {
        self.state.windows.get_mut(window_id)
    }

    pub fn drain_events(&mut self) -> Vec<WindowEvent> {
        std::mem::take(&mut self.state.window_events)
    }

    pub fn modifiers(&self) -> Modifiers {
        self.state.modifiers
    }

    pub fn set_cursor_shape(&self, shape: CursorShape) {
        let Some(dev) = &self.state.cursor_device else {
            return;
        };
        if self.state.pointer_enter_serial == 0 {
            return;
        }
        dev.set_shape(self.state.pointer_enter_serial, to_protocol_cursor(shape));
    }

    pub fn set_clipboard(&mut self, text: &str) -> bool {
        self.state.clipboard.set_bytes(
            &self.conn,
            &self.qh,
            self.state.serial,
            text.as_bytes(),
            false,
        )
    }

    pub fn set_clipboard_png(&mut self, png_bytes: &[u8]) -> bool {
        self.state
            .clipboard
            .set_bytes(&self.conn, &self.qh, self.state.serial, png_bytes, true)
    }

    pub fn get_clipboard(&self) -> Option<String> {
        self.state.clipboard.get_text(&self.conn)
    }

    pub fn outputs(&self) -> Vec<OutputInfo> {
        self.state.output_infos()
    }

    pub fn output_names(&self) -> Vec<String> {
        self.state
            .output_infos()
            .into_iter()
            .map(|o| o.name)
            .collect()
    }

    pub fn output_scales(&self) -> Vec<u32> {
        let fractional = self.state.supports_fractional_scale();
        self.state
            .output_state
            .outputs()
            .map(|o| {
                if fractional {
                    self.state.resolved_output_scale(&o)
                } else {
                    SCALE_BASE
                }
            })
            .collect()
    }

    pub fn default_scale_num(&self) -> u32 {
        self.state.scale_for_output(None)
    }

    pub fn take_outputs_dirty(&mut self) -> bool {
        std::mem::take(&mut self.state.outputs_dirty)
    }

    pub fn take_scale_dirty(&mut self) -> bool {
        std::mem::take(&mut self.state.scale_dirty)
    }

    pub fn last_serial(&self) -> u32 {
        self.state.serial
    }

    pub fn wm(&self) -> &WmTracker {
        &self.state.wm
    }

    pub fn wm_mut(&mut self) -> &mut WmTracker {
        &mut self.state.wm
    }

    pub fn wm_available(&self) -> bool {
        self.state.wm.available()
    }

    pub fn wm_snapshot(&self) -> WmSnapshot {
        let outputs = self.state.output_infos();
        let by_id = self.state.output_names_by_id();
        self.state.wm.snapshot(&outputs, &by_id)
    }

    pub fn take_wm_dirty(&mut self) -> bool {
        self.state.wm.take_dirty()
    }

    pub fn wm_activate_workspace(&self, target: &str) -> bool {
        self.state.wm.activate_workspace(target)
    }

    pub fn wm_activate_toplevel(&self, id: u32) -> bool {
        self.state
            .wm
            .activate_toplevel(id, self.state.seat.as_ref())
    }

    pub fn wm_close_toplevel(&self, id: u32) -> bool {
        self.state.wm.close_toplevel(id)
    }

    pub fn hotkeys(&self) -> &HotkeyManager {
        &self.state.hotkeys
    }

    pub fn hotkeys_mut(&mut self) -> &mut HotkeyManager {
        &mut self.state.hotkeys
    }

    pub fn register_hotkey_combo(
        &mut self,
        combo: &str,
        description: &str,
        app_id: &str,
    ) -> Result<u32, HotkeyError> {
        self.state
            .hotkeys
            .register_combo(combo, description, app_id, &self.qh)
    }

    pub fn register_hotkey_xx_key(
        &mut self,
        keysym: u32,
        modifiers: XxModifiers,
        description: &str,
        app_id: &str,
    ) -> Result<u32, HotkeyError> {
        self.state
            .hotkeys
            .register_xx_key(keysym, modifiers, description, app_id, &self.qh)
    }

    pub fn register_hotkey_xx_button(
        &mut self,
        button: u32,
        modifiers: XxModifiers,
        description: &str,
        app_id: &str,
    ) -> Result<u32, HotkeyError> {
        self.state
            .hotkeys
            .register_xx_button(button, modifiers, description, app_id, &self.qh)
    }

    pub fn register_hyprland_shortcut(
        &mut self,
        shortcut_id: &str,
        app_id: &str,
        description: &str,
        trigger_description: &str,
    ) -> Result<u32, HotkeyError> {
        self.state.hotkeys.register_shortcut(
            shortcut_id,
            app_id,
            description,
            trigger_description,
            &self.qh,
        )
    }

    pub fn restore_hotkeys(&mut self, backup: HotkeyBackup) {
        self.state.hotkeys.restore_backup(backup, &self.qh);
    }

    pub fn capture(&self) -> &CaptureManager {
        &self.state.capture
    }

    pub fn capture_mut(&mut self) -> &mut CaptureManager {
        &mut self.state.capture
    }

    pub fn start_capture_streaming(&mut self) -> u32 {
        self.state.capture.start_streaming(&self.qh)
    }

    pub fn stop_capture_streaming(&mut self) {
        self.state.capture.stop_streaming();
    }

    pub fn refresh_capture_all(&mut self) -> u32 {
        self.state.capture.refresh_all(&self.qh)
    }

    pub fn pump_capture_streaming(&mut self) {
        self.state.capture.pump_streaming(&self.qh);
    }

    pub fn capture_output_rgba(
        &mut self,
        output_name: &str,
    ) -> Result<CapturedImage, OutputCaptureError> {
        // Cancel any active read guard before running synchronous dispatch on a secondary queue.
        self.cancel_read();
        let shm = self
            .state
            .shm
            .as_ref()
            .ok_or(OutputCaptureError::Unavailable)?
            .wl_shm();
        let target_output = self
            .find_output(output_name)
            .ok_or(OutputCaptureError::OutputNotFound)?;

        if let (Some(output_source_mgr), Some(capture_mgr)) = (
            self.state.output_source_mgr.as_ref(),
            self.state.capture.capture_mgr.as_ref(),
        ) {
            return capture_output_rgba(
                &self.conn,
                shm,
                output_source_mgr,
                capture_mgr,
                &target_output,
            );
        }

        if let Some((screencopy_mgr, version)) = self.state.screencopy_mgr.as_ref() {
            return capture_output_rgba_screencopy(
                &self.conn,
                shm,
                screencopy_mgr,
                &target_output,
                *version,
            );
        }

        Err(OutputCaptureError::Unavailable)
    }

    pub fn shutdown(&mut self, reactor: &mut Reactor) {
        self.cancel_read();
        if let Some(t) = self.repeat_timer.take() {
            reactor.cancel_timer(t);
        }
        if let Some(t) = self.capture_retry_timer.take() {
            reactor.cancel_timer(t);
        }
        if let Some(tok) = self.fd_token.take() {
            reactor.remove_fd(tok);
        }
        self.want_write = false;
        self.destroy_protocol_objects();
    }

    fn destroy_protocol_objects(&mut self) {
        self.destroy_all_windows();
        self.transparent_shm = None;
        drop(std::mem::take(&mut self.state.hotkeys));
        drop(std::mem::take(&mut self.state.capture));
        drop(std::mem::take(&mut self.state.wm));
        self.state.clipboard.destroy();
        if let Some(dev) = self.state.cursor_device.take() {
            dev.destroy();
        }
        self.state.cursor_shape_mgr = None;
        if let Some(kb) = self.state.keyboard.take() {
            kb.release();
        }
        if let Some(ptr) = self.state.pointer.take() {
            ptr.release();
        }
        self.state.seat = None;
        if let Some((mgr, _)) = self.state.screencopy_mgr.take() {
            mgr.destroy();
        }
        if let Some(mgr) = self.state.output_source_mgr.take() {
            mgr.destroy();
        }
        if let Some(dmabuf) = self.state.dmabuf.take() {
            dmabuf.destroy();
        }
        if let Some(fs) = self.state.fractional_scale.take() {
            fs.destroy();
        }
        if let Some(vp) = self.state.viewporter.take() {
            vp.destroy();
        }
        self.state.xdg_shell = None;
    }

    fn find_output(&self, name: &str) -> Option<WlOutput> {
        self.state
            .output_state
            .outputs()
            .enumerate()
            .find(|(idx, o)| {
                let candidate = self
                    .state
                    .output_state
                    .info(o)
                    .and_then(|i| i.name)
                    .unwrap_or_else(|| format!("output-{idx}"));
                candidate == name
            })
            .map(|(_, o)| o)
    }

    fn sync_timers(&mut self, reactor: &mut Reactor) {
        if self.state.repeat_needs_disarm {
            self.state.repeat_needs_disarm = false;
            if let Some(t) = self.repeat_timer.take() {
                reactor.cancel_timer(t);
            }
        }
        if self.state.repeat_needs_arm {
            self.state.repeat_needs_arm = false;
            if let Some(t) = self.repeat_timer.take() {
                reactor.cancel_timer(t);
            }
            if self.state.repeat_rate > 0 && self.state.repeat_delay >= 0 {
                let delay = Duration::from_millis(self.state.repeat_delay.max(1) as u64);
                let interval = Duration::from_millis((1000 / self.state.repeat_rate).max(1) as u64);
                self.repeat_timer = Some(reactor.add_timer(delay, Some(interval)));
            }
        }
        self.sync_capture_retry_timer(reactor);
    }

    fn sync_capture_retry_timer(&mut self, reactor: &mut Reactor) {
        let Some(delay_ms) = self.state.capture.next_retry_delay_ms() else {
            if let Some(t) = self.capture_retry_timer.take() {
                reactor.cancel_timer(t);
            }
            return;
        };
        if let Some(t) = self.capture_retry_timer.take() {
            reactor.cancel_timer(t);
        }
        self.capture_retry_timer =
            Some(reactor.add_timer(Duration::from_millis(u64::from(delay_ms)), None));
    }
}

impl Drop for WaylandConnection {
    fn drop(&mut self) {
        self.cancel_read();
        self.destroy_protocol_objects();
    }
}
