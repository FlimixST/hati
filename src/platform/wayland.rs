use std::collections::HashMap;
use std::ffi::c_void;
use std::io;
use std::os::fd::{AsFd, AsRawFd, OwnedFd};
use std::time::{Duration, Instant};

use rustix::event::epoll::EventFlags;
use rustix::event::{poll, PollFd, PollFlags, Timespec};
use rustix::fs::{fcntl_getfl, fcntl_setfl, OFlags};
use rustix::io::{read as rustix_read, write as rustix_write, Errno};
use rustix::pipe::{pipe_with, PipeFlags};
use thiserror::Error;
use wayland_client::backend::ReadEventsGuard;
use wayland_client::protocol::wl_buffer::WlBuffer;
use wayland_client::protocol::wl_callback::{self, WlCallback};
use wayland_client::protocol::wl_compositor::WlCompositor;
use wayland_client::protocol::wl_data_device::{self, WlDataDevice};
use wayland_client::protocol::wl_data_device_manager::WlDataDeviceManager;
use wayland_client::protocol::wl_data_offer::{self, WlDataOffer};
use wayland_client::protocol::wl_data_source::{self, WlDataSource};
use wayland_client::protocol::wl_keyboard::{self, WlKeyboard};
use wayland_client::protocol::wl_output::{self, WlOutput};
use wayland_client::protocol::wl_pointer::{self, WlPointer};
use wayland_client::protocol::wl_region::WlRegion;
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_seat::{self, WlSeat};
use wayland_client::protocol::wl_shm::WlShm;
use wayland_client::protocol::wl_shm_pool::WlShmPool;
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum};
use wayland_protocols::ext::foreign_toplevel_list::v1::client::ext_foreign_toplevel_handle_v1::{
    self, ExtForeignToplevelHandleV1,
};
use wayland_protocols::ext::foreign_toplevel_list::v1::client::ext_foreign_toplevel_list_v1::{
    self, ExtForeignToplevelListV1,
};
use wayland_protocols::ext::image_capture_source::v1::client::ext_foreign_toplevel_image_capture_source_manager_v1::ExtForeignToplevelImageCaptureSourceManagerV1;
use wayland_protocols::ext::image_capture_source::v1::client::ext_image_capture_source_v1::ExtImageCaptureSourceV1;
use wayland_protocols::ext::image_capture_source::v1::client::ext_output_image_capture_source_manager_v1::ExtOutputImageCaptureSourceManagerV1;
use wayland_protocols::ext::image_copy_capture::v1::client::ext_image_copy_capture_frame_v1::{
    self, ExtImageCopyCaptureFrameV1,
};
use wayland_protocols::ext::image_copy_capture::v1::client::ext_image_copy_capture_manager_v1::ExtImageCopyCaptureManagerV1;
use wayland_protocols::ext::image_copy_capture::v1::client::ext_image_copy_capture_session_v1::{
    self, ExtImageCopyCaptureSessionV1,
};
use wayland_protocols::ext::workspace::v1::client::ext_workspace_group_handle_v1::{
    self, ExtWorkspaceGroupHandleV1,
};
use wayland_protocols::ext::workspace::v1::client::ext_workspace_handle_v1::{
    self, ExtWorkspaceHandleV1,
};
use wayland_protocols::ext::workspace::v1::client::ext_workspace_manager_v1::{
    self, ExtWorkspaceManagerV1,
};
use wayland_protocols::wp::cursor_shape::v1::client::wp_cursor_shape_device_v1::{
    self, WpCursorShapeDeviceV1,
};
use wayland_protocols::wp::cursor_shape::v1::client::wp_cursor_shape_manager_v1::WpCursorShapeManagerV1;
use wayland_protocols::wp::fractional_scale::v1::client::wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1;
use wayland_protocols::wp::fractional_scale::v1::client::wp_fractional_scale_v1::{
    self, WpFractionalScaleV1,
};
use wayland_protocols::wp::linux_dmabuf::zv1::client::zwp_linux_buffer_params_v1::ZwpLinuxBufferParamsV1;
use wayland_protocols::wp::linux_dmabuf::zv1::client::zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1;
use wayland_protocols::wp::viewporter::client::wp_viewport::WpViewport;
use wayland_protocols::wp::viewporter::client::wp_viewporter::WpViewporter;
use wayland_protocols::xdg::shell::client::xdg_popup::{self, XdgPopup};
use wayland_protocols::xdg::shell::client::xdg_positioner::XdgPositioner;
use wayland_protocols::xdg::shell::client::xdg_surface::{self, XdgSurface};
use wayland_protocols::xdg::shell::client::xdg_toplevel::{self, XdgToplevel};
use wayland_protocols::xdg::shell::client::xdg_wm_base::{self, XdgWmBase};
use wayland_protocols_wlr::foreign_toplevel::v1::client::zwlr_foreign_toplevel_handle_v1::{
    self, ZwlrForeignToplevelHandleV1,
};
use wayland_protocols_wlr::foreign_toplevel::v1::client::zwlr_foreign_toplevel_manager_v1::{
    self, ZwlrForeignToplevelManagerV1,
};
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_shell_v1::{
    self, ZwlrLayerShellV1,
};
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_surface_v1::{
    self, ZwlrLayerSurfaceV1,
};
use xkbcommon::xkb;

use crate::platform::capture::ToplevelCapture;
use crate::platform::hotkeys::{HotkeySlotData, Hotkeys};
use crate::platform::output_capture::{self, OutputCaptureError};
use crate::platform::protocols::hyprland_global_shortcuts_v1::hyprland_global_shortcut_v1::{
    self, HyprlandGlobalShortcutV1,
};
use crate::platform::protocols::hyprland_global_shortcuts_v1::hyprland_global_shortcuts_manager_v1::HyprlandGlobalShortcutsManagerV1;
use crate::platform::protocols::xx_hotkey_v1::xx_hotkey_manager_v1::XxHotkeyManagerV1;
use crate::platform::protocols::xx_hotkey_v1::xx_hotkey_v1::{self, XxHotkeyV1};
use crate::platform::surface::{FrameCallbackData, SurfaceScaleData, SCALE_BASE};
use crate::platform::types::{
    CapturedImage, CursorShape, InputMode, InputRect, Modifiers, OutputInfo, PopupPlacement,
    Position, WindowEvent, WindowKind, WindowOptions, WmSnapshot,
};
use crate::platform::window::{PlatformWindow, SurfaceEnv, WindowUserData};
use crate::platform::wm_tracker::WmTracker;
use crate::runtime::reactor::{FdToken, Reactor, TimerToken};

const CLIPBOARD_MAX_BYTES: usize = 4 * 1024 * 1024;
const CLIPBOARD_RECV_TIMEOUT: Duration = Duration::from_millis(500);
const CLIPBOARD_SEND_TIMEOUT: Duration = Duration::from_millis(200);
const MAX_PENDING_OFFERS: usize = 16;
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

#[derive(Debug, Clone, Copy)]
struct OutputSlotData(usize);

struct OutputSlot {
    handle: WlOutput,
    global: u32,
    version: u32,
    name: String,
    model: String,
    x: i32,
    y: i32,
    mode_width: i32,
    mode_height: i32,
    transform: wl_output::Transform,
    width: i32,
    height: i32,
    scale_num: u32,
    has_fractional_scale: bool,
}

impl OutputSlot {
    fn sync_dimensions(&mut self) {
        let rotated = matches!(
            self.transform,
            wl_output::Transform::_90
                | wl_output::Transform::_270
                | wl_output::Transform::Flipped90
                | wl_output::Transform::Flipped270
        );
        if rotated {
            self.width = self.mode_height;
            self.height = self.mode_width;
        } else {
            self.width = self.mode_width;
            self.height = self.mode_height;
        }
    }
}

struct RepeatInfo {
    code: u32,
    name: String,
    text: String,
}

/// Internal Wayland dispatch state owned by `WaylandConnection`.
pub struct WaylandState {
    needs_update: bool,
    pub(crate) compositor: Option<WlCompositor>,
    pub(crate) shm: Option<WlShm>,
    pub(crate) dmabuf: Option<ZwpLinuxDmabufV1>,
    pub(crate) output_source_mgr: Option<ExtOutputImageCaptureSourceManagerV1>,
    pub(crate) layer_shell: Option<ZwlrLayerShellV1>,
    pub(crate) wm_base: Option<XdgWmBase>,
    pub(crate) viewporter: Option<WpViewporter>,
    pub(crate) fractional_scale: Option<WpFractionalScaleManagerV1>,
    pub(crate) cursor_shape_mgr: Option<WpCursorShapeManagerV1>,
    pub(crate) cursor_device: Option<WpCursorShapeDeviceV1>,
    pub(crate) data_device_manager: Option<WlDataDeviceManager>,
    pub(crate) data_device: Option<WlDataDevice>,
    pending_offers: Vec<(WlDataOffer, Option<&'static str>)>,
    clipboard_offer: Option<WlDataOffer>,
    clipboard_offer_mime: Option<&'static str>,
    clipboard_source: Option<WlDataSource>,
    clipboard_data: Vec<u8>,
    clipboard_is_image: bool,
    pub(crate) seat: Option<WlSeat>,
    pub(crate) pointer: Option<WlPointer>,
    pub(crate) keyboard: Option<WlKeyboard>,
    xkb_context: Option<xkb::Context>,
    xkb_keymap: Option<xkb::Keymap>,
    xkb_state: Option<xkb::State>,
    repeat_rate: i32,
    repeat_delay: i32,
    repeat_active: Option<RepeatInfo>,
    repeat_needs_arm: bool,
    repeat_needs_disarm: bool,
    outputs: Vec<Option<OutputSlot>>,
    pub default_scale_num: u32,
    pub scale_dirty: bool,
    pub outputs_dirty: bool,
    ready: bool,
    pub serial: u32,
    pub pointer_enter_serial: u32,
    active_window: Option<usize>,
    keyboard_focus: Option<usize>,
    windows: Vec<Option<PlatformWindow>>,
    window_events: Vec<WindowEvent>,
    pub wm: WmTracker,
    pub capture: ToplevelCapture,
    pub hotkeys: Hotkeys,
}

impl WaylandState {
    fn new() -> Self {
        Self {
            needs_update: false,
            compositor: None,
            shm: None,
            dmabuf: None,
            output_source_mgr: None,
            layer_shell: None,
            wm_base: None,
            viewporter: None,
            fractional_scale: None,
            cursor_shape_mgr: None,
            cursor_device: None,
            data_device_manager: None,
            data_device: None,
            pending_offers: Vec::new(),
            clipboard_offer: None,
            clipboard_offer_mime: None,
            clipboard_source: None,
            clipboard_data: Vec::new(),
            clipboard_is_image: false,
            seat: None,
            pointer: None,
            keyboard: None,
            xkb_context: None,
            xkb_keymap: None,
            xkb_state: None,
            repeat_rate: 25,
            repeat_delay: 400,
            repeat_active: None,
            repeat_needs_arm: false,
            repeat_needs_disarm: false,
            outputs: Vec::new(),
            default_scale_num: SCALE_BASE,
            scale_dirty: false,
            outputs_dirty: false,
            ready: false,
            serial: 0,
            pointer_enter_serial: 0,
            active_window: None,
            keyboard_focus: None,
            windows: Vec::new(),
            window_events: Vec::new(),
            wm: WmTracker::new(),
            capture: ToplevelCapture::new(),
            hotkeys: Hotkeys::new(),
        }
    }

    fn ensure_cursor_device(&mut self, qh: &QueueHandle<Self>) {
        if self.cursor_device.is_some() {
            return;
        }
        if let (Some(mgr), Some(pointer)) = (&self.cursor_shape_mgr, &self.pointer) {
            self.cursor_device = Some(mgr.get_pointer(pointer, qh, ()));
        }
    }

    fn ensure_data_device(&mut self, qh: &QueueHandle<Self>) {
        if self.data_device.is_some() {
            return;
        }
        if let (Some(mgr), Some(seat)) = (&self.data_device_manager, &self.seat) {
            self.data_device = Some(mgr.get_data_device(seat, qh, ()));
        }
    }

    fn target_window_for_surface(&self, surface: &WlSurface) -> Option<usize> {
        let target_id = surface.id();
        for (idx, slot) in self.windows.iter().enumerate() {
            if let Some(win) = slot
                && win.wl_surface().is_some_and(|s| s.id() == target_id)
            {
                return Some(idx);
            }
        }
        None
    }

    fn supports_fractional_scale(&self) -> bool {
        self.viewporter.is_some() && self.fractional_scale.is_some()
    }

    fn scale_for_output(&self, output: Option<&WlOutput>) -> u32 {
        if !self.supports_fractional_scale() {
            return SCALE_BASE;
        }
        match output {
            Some(target) => {
                let target_id = target.id();
                for slot in self.outputs.iter().flatten() {
                    if slot.handle.id() == target_id {
                        return slot.scale_num;
                    }
                }
                self.default_scale_num
            }
            None => self
                .outputs
                .iter()
                .flatten()
                .next()
                .map(|o| o.scale_num)
                .unwrap_or(self.default_scale_num),
        }
    }

    fn set_output_scale(&mut self, output: Option<&WlOutput>, scale_num: u32) {
        match output {
            Some(target) => {
                let target_id = target.id();
                for slot in self.outputs.iter_mut().flatten() {
                    if slot.handle.id() == target_id {
                        if slot.scale_num != scale_num {
                            slot.scale_num = scale_num;
                            self.scale_dirty = true;
                        }
                        slot.has_fractional_scale = true;
                        return;
                    }
                }
            }
            None => {
                if self.default_scale_num != scale_num {
                    self.default_scale_num = scale_num;
                    self.scale_dirty = true;
                }
                let mut active_outputs = self.outputs.iter_mut().flatten();
                if let Some(single) = active_outputs.next()
                    && active_outputs.next().is_none()
                {
                    if single.scale_num != scale_num {
                        single.scale_num = scale_num;
                        self.scale_dirty = true;
                    }
                    single.has_fractional_scale = true;
                }
            }
        }
    }

    fn stop_repeat(&mut self) {
        if self.repeat_active.take().is_some() {
            self.repeat_needs_disarm = true;
            self.repeat_needs_arm = false;
        }
    }

    fn start_repeat(&mut self, code: u32, name: String, text: String) {
        if self.repeat_rate <= 0 || self.repeat_delay < 0 {
            return;
        }
        let Some(km) = &self.xkb_keymap else {
            return;
        };
        if !km.key_repeats(xkb::Keycode::new(code)) {
            return;
        }
        self.repeat_active = Some(RepeatInfo { code, name, text });
        self.repeat_needs_arm = true;
        self.repeat_needs_disarm = false;
    }

    fn current_modifiers(&self) -> Modifiers {
        let Some(state) = &self.xkb_state else {
            return Modifiers::default();
        };
        Modifiers {
            shift: state.mod_name_is_active(xkb::MOD_NAME_SHIFT, xkb::STATE_MODS_EFFECTIVE),
            ctrl: state.mod_name_is_active(xkb::MOD_NAME_CTRL, xkb::STATE_MODS_EFFECTIVE),
            alt: state.mod_name_is_active(xkb::MOD_NAME_ALT, xkb::STATE_MODS_EFFECTIVE),
            super_key: state.mod_name_is_active(xkb::MOD_NAME_LOGO, xkb::STATE_MODS_EFFECTIVE),
        }
    }

    fn output_infos(&self) -> Vec<OutputInfo> {
        self.outputs
            .iter()
            .flatten()
            .map(|o| OutputInfo {
                name: o.name.clone(),
                model: o.model.clone(),
                x: o.x,
                y: o.y,
                width: o.width,
                height: o.height,
                scale_num: o.scale_num,
            })
            .collect()
    }

    fn output_names_by_id(&self) -> HashMap<u32, String> {
        self.outputs
            .iter()
            .flatten()
            .map(|o| (o.handle.id().protocol_id(), o.name.clone()))
            .collect()
    }

    fn push_window_event(&mut self, ev: WindowEvent) {
        if self.window_events.len() >= WINDOW_EVENTS_MAX {
            log::warn!("wayland: window event queue full ({WINDOW_EVENTS_MAX}), dropping event");
            return;
        }
        self.window_events.push(ev);
    }
}

/// Shared Wayland connection integrated with `Reactor`.
pub struct WaylandConnection {
    conn: Connection,
    event_queue: EventQueue<WaylandState>,
    state: WaylandState,
    registry: WlRegistry,
    fd_token: Option<FdToken>,
    want_write: bool,
    repeat_timer: Option<TimerToken>,
    capture_retry_timer: Option<TimerToken>,
    read_guard: Option<ReadEventsGuard>,
}

impl WaylandConnection {
    pub fn connect(reactor: &mut Reactor) -> Result<Self, WaylandError> {
        let conn =
            Connection::connect_to_env().map_err(|e| WaylandError::Connect(e.to_string()))?;
        let mut event_queue = conn.new_event_queue::<WaylandState>();
        let qh = event_queue.handle();
        let mut state = WaylandState::new();
        let registry = conn.display().get_registry(&qh, ());

        event_queue
            .roundtrip(&mut state)
            .map_err(|e| WaylandError::Roundtrip(e.to_string()))?;

        if state.compositor.is_none() {
            return Err(WaylandError::MissingGlobal("wl_compositor"));
        }
        if state.layer_shell.is_none() {
            return Err(WaylandError::MissingGlobal("zwlr_layer_shell_v1"));
        }

        event_queue
            .roundtrip(&mut state)
            .map_err(|e| WaylandError::Roundtrip(e.to_string()))?;

        probe_scale(&conn, &mut state);
        probe_output_scales(&conn, &mut state);
        state.ready = true;

        let fd = conn.as_fd().as_raw_fd();
        // SAFETY: fd belongs to conn, which outlives its reactor registration.
        let fd_token = unsafe { reactor.add_fd(fd, EventFlags::IN)? };

        Ok(Self {
            conn,
            event_queue,
            state,
            registry,
            fd_token: Some(fd_token),
            want_write: false,
            repeat_timer: None,
            capture_retry_timer: None,
            read_guard: None,
        })
    }

    /// Returns the native `wl_display*` pointer via `wayland-client/system`.
    pub fn raw_display_ptr(&self) -> *mut c_void {
        self.conn.backend().display_ptr().cast()
    }

    pub fn window_raw_surface_ptr(&self, window_id: usize) -> *mut c_void {
        self.window(window_id)
            .map(PlatformWindow::raw_surface_ptr)
            .unwrap_or(std::ptr::null_mut())
    }

    pub fn fd_token(&self) -> Option<FdToken> {
        self.fd_token
    }

    pub fn prepare_wait(&mut self, reactor: &mut Reactor) -> Result<bool, WaylandError> {
        self.state.needs_update = false;
        self.sync_timers(reactor);
        loop {
            self.event_queue
                .dispatch_pending(&mut self.state)
                .map_err(|e| WaylandError::Dispatch(e.to_string()))?;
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
            self.event_queue
                .dispatch_pending(&mut self.state)
                .map_err(|e| WaylandError::Dispatch(e.to_string()))?;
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
                let mods = self.state.current_modifiers();
                let name = rep.name.clone();
                let text = rep.text.clone();
                self.state.push_window_event(WindowEvent::Key {
                    window_id: win_id,
                    name,
                    text,
                    mods,
                });
            } else {
                if let Some(t) = self.repeat_timer.take() {
                    reactor.cancel_timer(t);
                }
            }
            return true;
        }
        if self.capture_retry_timer == Some(token) {
            self.capture_retry_timer = None;
            let qh = self.event_queue.handle();
            self.state.capture.pump_streaming(&qh);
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

    pub fn create_window(&mut self, options: &WindowOptions) -> Result<usize, WaylandError> {
        let qh = self.event_queue.handle();
        let output = options
            .output
            .as_deref()
            .and_then(|name| self.find_output(name).cloned());
        let scale_num = self.state.scale_for_output(output.as_ref());
        let id = self.alloc_window_id()?;

        let window = match options.kind {
            WindowKind::Layer => {
                let compositor = self
                    .state
                    .compositor
                    .as_ref()
                    .ok_or(WaylandError::MissingGlobal("wl_compositor"))?;
                let layer_shell = self
                    .state
                    .layer_shell
                    .as_ref()
                    .ok_or(WaylandError::MissingGlobal("zwlr_layer_shell_v1"))?;
                let env = SurfaceEnv {
                    compositor,
                    viewporter: self.state.viewporter.as_ref(),
                    fractional_scale: self.state.fractional_scale.as_ref(),
                    qh: &qh,
                };
                PlatformWindow::new_layer(id, &env, layer_shell, output, scale_num, options)
            }
            WindowKind::Toplevel => {
                let compositor = self
                    .state
                    .compositor
                    .as_ref()
                    .ok_or(WaylandError::MissingGlobal("wl_compositor"))?;
                let wm_base = self
                    .state
                    .wm_base
                    .as_ref()
                    .ok_or(WaylandError::MissingGlobal("xdg_wm_base"))?;
                let env = SurfaceEnv {
                    compositor,
                    viewporter: self.state.viewporter.as_ref(),
                    fractional_scale: self.state.fractional_scale.as_ref(),
                    qh: &qh,
                };
                PlatformWindow::new_toplevel(id, &env, wm_base, output, scale_num, options)
            }
            WindowKind::Popup => PlatformWindow::new_popup(id, scale_num, options)
                .map_err(WaylandError::InvalidWindow)?,
        };

        self.state.windows[id] = Some(window);
        Ok(id)
    }

    pub fn show_popup(
        &mut self,
        popup_id: usize,
        parent_window_id: usize,
        placement: PopupPlacement,
    ) -> Result<(), WaylandError> {
        let (parent, parent_scale) = {
            let parent_win = self
                .window(parent_window_id)
                .ok_or(WaylandError::InvalidWindow("parent window not found"))?;
            let layer = parent_win
                .layer_surface
                .clone()
                .ok_or(WaylandError::InvalidWindow("parent has no layer surface"))?;
            (layer, parent_win.effective_scale_num())
        };
        let compositor = self
            .state
            .compositor
            .clone()
            .ok_or(WaylandError::MissingGlobal("wl_compositor"))?;
        let wm_base = self
            .state
            .wm_base
            .clone()
            .ok_or(WaylandError::MissingGlobal("xdg_wm_base"))?;
        let seat = self
            .state
            .seat
            .clone()
            .ok_or(WaylandError::MissingGlobal("wl_seat"))?;
        let viewporter = self.state.viewporter.clone();
        let fractional_scale = self.state.fractional_scale.clone();
        let qh = self.event_queue.handle();

        let env = SurfaceEnv {
            compositor: &compositor,
            viewporter: viewporter.as_ref(),
            fractional_scale: fractional_scale.as_ref(),
            qh: &qh,
        };
        let win = self
            .window_mut(popup_id)
            .ok_or(WaylandError::InvalidWindow("popup window not found"))?;
        win.scale_num = parent_scale;
        win.show_popup(&parent, placement, &env, &wm_base, &seat)
            .map_err(WaylandError::InvalidWindow)
    }

    pub fn hide_popup(&mut self, popup_id: usize) {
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

    pub fn apply_window_options(&mut self, window_id: usize, options: &WindowOptions) {
        let compositor = self.state.compositor.clone();
        let qh = self.event_queue.handle();
        if let Some(win) = self.window_mut(window_id) {
            win.apply_options(compositor.as_ref(), options, &qh);
        }
    }

    pub fn set_window_input_region(
        &mut self,
        window_id: usize,
        input: InputMode,
        rects: Option<&[InputRect]>,
    ) {
        let compositor = self.state.compositor.clone();
        let qh = self.event_queue.handle();
        if let Some(win) = self.window_mut(window_id) {
            win.set_input(compositor.as_ref(), input, rects, &qh);
            if let Some(surface) = &win.surface {
                surface.commit();
            }
        }
    }

    pub fn start_window_move(&self, window_id: usize) {
        if let Some(win) = self.window(window_id) {
            win.start_move(self.state.seat.as_ref(), self.state.serial);
        }
    }

    pub fn request_window_frame(&mut self, window_id: usize) {
        let qh = self.event_queue.handle();
        if let Some(win) = self.window_mut(window_id) {
            win.request_frame(&qh);
        }
    }

    pub fn cancel_window_frame(&mut self, window_id: usize) {
        if let Some(win) = self.window_mut(window_id) {
            win.cancel_frame();
        }
    }

    pub fn set_window_viewport_destination(&mut self, window_id: usize, width: i32, height: i32) {
        if let Some(win) = self.window_mut(window_id) {
            win.set_viewport_destination(width, height);
        }
    }

    pub fn destroy_window(&mut self, window_id: usize) {
        if self.state.active_window == Some(window_id) {
            self.state.active_window = None;
        }
        if self.state.keyboard_focus == Some(window_id) {
            self.state.stop_repeat();
            self.state.keyboard_focus = None;
        }
        self.state.capture.clear_window_previews(window_id);
        if let Some(slot) = self.state.windows.get_mut(window_id)
            && let Some(mut win) = slot.take()
        {
            win.destroy();
        }
    }

    pub fn window(&self, window_id: usize) -> Option<&PlatformWindow> {
        self.state.windows.get(window_id).and_then(|w| w.as_ref())
    }

    pub fn window_mut(&mut self, window_id: usize) -> Option<&mut PlatformWindow> {
        self.state
            .windows
            .get_mut(window_id)
            .and_then(|w| w.as_mut())
    }

    pub fn drain_window_events(&mut self) -> Vec<WindowEvent> {
        std::mem::take(&mut self.state.window_events)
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
        self.set_clipboard_bytes(text.as_bytes(), false)
    }

    pub fn set_clipboard_png(&mut self, png_bytes: &[u8]) -> bool {
        self.set_clipboard_bytes(png_bytes, true)
    }

    fn set_clipboard_bytes(&mut self, data: &[u8], is_image: bool) -> bool {
        let (Some(mgr), Some(dev)) = (
            self.state.data_device_manager.clone(),
            self.state.data_device.clone(),
        ) else {
            return false;
        };

        self.state.clipboard_data = data.to_vec();
        self.state.clipboard_is_image = is_image;

        if let Some(old) = self.state.clipboard_source.take() {
            old.destroy();
        }
        let qh = self.event_queue.handle();
        let source = mgr.create_data_source(&qh, ());
        if is_image {
            source.offer("image/png".to_string());
        } else {
            source.offer("text/plain;charset=utf-8".to_string());
            source.offer("text/plain".to_string());
        }
        dev.set_selection(Some(&source), self.state.serial);
        self.state.clipboard_source = Some(source);
        if let Err(err) = self.conn.flush()
            && !matches!(
                err,
                wayland_client::backend::WaylandError::Io(ref io_err)
                    if io_err.kind() == io::ErrorKind::WouldBlock
            )
        {
            log::warn!("wayland: clipboard flush failed: {err}");
        }
        true
    }

    pub fn get_clipboard(&self) -> Option<String> {
        if self.state.clipboard_source.is_some() && !self.state.clipboard_is_image {
            return Some(String::from_utf8_lossy(&self.state.clipboard_data).into_owned());
        }
        let offer = self.state.clipboard_offer.as_ref()?;
        let mime = self.state.clipboard_offer_mime?;

        let (read_fd, write_fd) = pipe_with(PipeFlags::CLOEXEC | PipeFlags::NONBLOCK).ok()?;
        offer.receive(mime.to_string(), write_fd.as_fd());
        drop(write_fd);
        if let Err(err) = self.conn.flush()
            && !matches!(
                err,
                wayland_client::backend::WaylandError::Io(ref io_err)
                    if io_err.kind() == io::ErrorKind::WouldBlock
            )
        {
            log::warn!("wayland: clipboard receive flush failed: {err}");
        }

        let mut out = Vec::new();
        let mut buf = [0u8; 8192];
        let deadline = Instant::now() + CLIPBOARD_RECV_TIMEOUT;
        let mut got_eof = false;

        while out.len() < CLIPBOARD_MAX_BYTES {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            let timeout = Timespec {
                tv_sec: i64::try_from(remaining.as_secs()).unwrap_or(i64::MAX),
                tv_nsec: i64::from(remaining.subsec_nanos()),
            };
            let mut pfd = [PollFd::new(&read_fd, PollFlags::IN)];
            match poll(&mut pfd, Some(&timeout)) {
                Ok(0) => break,
                Ok(_) => {}
                Err(Errno::INTR) => continue,
                Err(_) => break,
            }
            let revents = pfd[0].revents();
            if revents.intersects(PollFlags::IN | PollFlags::HUP) {
                let mut eof = false;
                loop {
                    let cap = (CLIPBOARD_MAX_BYTES - out.len()).min(buf.len());
                    if cap == 0 {
                        break;
                    }
                    match rustix_read(&read_fd, &mut buf[..cap]) {
                        Ok(0) => {
                            eof = true;
                            break;
                        }
                        Ok(n) => {
                            out.extend_from_slice(&buf[..n]);
                        }
                        Err(Errno::INTR) => continue,
                        Err(Errno::AGAIN) => break,
                        Err(_) => {
                            eof = true;
                            break;
                        }
                    }
                }
                if eof {
                    got_eof = true;
                    break;
                }
            }
            if revents.intersects(PollFlags::ERR | PollFlags::HUP) {
                got_eof = true;
                break;
            }
        }
        if out.is_empty() && !got_eof {
            return None;
        }
        Some(String::from_utf8_lossy(&out).into_owned())
    }

    pub fn outputs(&self) -> Vec<OutputInfo> {
        self.state.output_infos()
    }

    pub fn output_names(&self) -> Vec<String> {
        self.state
            .outputs
            .iter()
            .flatten()
            .map(|o| o.name.clone())
            .collect()
    }

    pub fn output_scales(&self) -> Vec<u32> {
        let fractional = self.state.supports_fractional_scale();
        self.state
            .outputs
            .iter()
            .flatten()
            .map(|o| if fractional { o.scale_num } else { SCALE_BASE })
            .collect()
    }

    pub fn default_scale_num(&self) -> u32 {
        self.state.scale_for_output(None)
    }

    pub fn take_outputs_dirty(&mut self) -> bool {
        let d = self.state.outputs_dirty;
        self.state.outputs_dirty = false;
        d
    }

    pub fn take_scale_dirty(&mut self) -> bool {
        let d = self.state.scale_dirty;
        self.state.scale_dirty = false;
        d
    }

    pub fn last_serial(&self) -> u32 {
        self.state.serial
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

    pub fn hotkeys(&self) -> &Hotkeys {
        &self.state.hotkeys
    }

    pub fn hotkeys_mut(&mut self) -> &mut Hotkeys {
        &mut self.state.hotkeys
    }

    pub fn register_hotkey_combo(
        &mut self,
        combo: &str,
        description: &str,
        app_id: &str,
    ) -> Result<u32, crate::platform::hotkeys::HotkeyError> {
        let qh = self.event_queue.handle();
        self.state
            .hotkeys
            .register_combo(combo, description, app_id, &qh)
    }

    pub fn register_hotkey_xx_key(
        &mut self,
        keysym: u32,
        modifiers: crate::platform::hotkeys::XxModifiers,
        description: &str,
        app_id: &str,
    ) -> Result<u32, crate::platform::hotkeys::HotkeyError> {
        let qh = self.event_queue.handle();
        self.state
            .hotkeys
            .register_xx_key(keysym, modifiers, description, app_id, &qh)
    }

    pub fn register_hotkey_xx_button(
        &mut self,
        button: u32,
        modifiers: crate::platform::hotkeys::XxModifiers,
        description: &str,
        app_id: &str,
    ) -> Result<u32, crate::platform::hotkeys::HotkeyError> {
        let qh = self.event_queue.handle();
        self.state
            .hotkeys
            .register_xx_button(button, modifiers, description, app_id, &qh)
    }

    pub fn register_hyprland_shortcut(
        &mut self,
        shortcut_id: &str,
        app_id: &str,
        description: &str,
        trigger_description: &str,
    ) -> Result<u32, crate::platform::hotkeys::HotkeyError> {
        let qh = self.event_queue.handle();
        self.state.hotkeys.register_shortcut(
            shortcut_id,
            app_id,
            description,
            trigger_description,
            &qh,
        )
    }

    pub fn restore_hotkeys(&mut self, backup: crate::platform::hotkeys::HotkeyBackup) {
        let qh = self.event_queue.handle();
        self.state.hotkeys.restore_backup(backup, &qh);
    }

    pub fn capture(&self) -> &ToplevelCapture {
        &self.state.capture
    }

    pub fn capture_mut(&mut self) -> &mut ToplevelCapture {
        &mut self.state.capture
    }

    pub fn start_capture_streaming(&mut self) -> u32 {
        let qh = self.event_queue.handle();
        self.state.capture.start_streaming(&qh)
    }

    pub fn stop_capture_streaming(&mut self) {
        self.state.capture.stop_streaming();
    }

    pub fn refresh_capture_all(&mut self) -> u32 {
        let qh = self.event_queue.handle();
        self.state.capture.refresh_all(&qh)
    }

    pub fn pump_capture_streaming(&mut self) {
        let qh = self.event_queue.handle();
        self.state.capture.pump_streaming(&qh);
    }

    pub fn capture_output_rgba(
        &mut self,
        output_name: &str,
    ) -> Result<CapturedImage, OutputCaptureError> {
        self.cancel_read();
        let shm = self
            .state
            .shm
            .as_ref()
            .ok_or(OutputCaptureError::Unavailable)?;
        let output_source_mgr = self
            .state
            .output_source_mgr
            .as_ref()
            .ok_or(OutputCaptureError::Unavailable)?;
        let capture_mgr = self
            .state
            .capture
            .capture_mgr
            .as_ref()
            .ok_or(OutputCaptureError::Unavailable)?;
        let target_output = self
            .find_output(output_name)
            .ok_or(OutputCaptureError::OutputNotFound)?;

        output_capture::capture_output_rgba(
            &self.conn,
            shm,
            output_source_mgr,
            capture_mgr,
            target_output,
        )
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
        for slot in &mut self.state.windows {
            if let Some(mut win) = slot.take() {
                win.destroy();
            }
        }
        drop(std::mem::take(&mut self.state.hotkeys));
        drop(std::mem::take(&mut self.state.capture));
        drop(std::mem::take(&mut self.state.wm));
        for slot in self.state.outputs.drain(..).flatten() {
            if slot.version >= 3 {
                slot.handle.release();
            }
        }
        if let Some(src) = self.state.clipboard_source.take() {
            src.destroy();
        }
        if let Some(offer) = self.state.clipboard_offer.take() {
            offer.destroy();
        }
        for (offer, _) in self.state.pending_offers.drain(..) {
            offer.destroy();
        }
        if let Some(dev) = self.state.data_device.take() {
            dev.release();
        }
        if let Some(dev) = self.state.cursor_device.take() {
            dev.destroy();
        }
        if let Some(mgr) = self.state.cursor_shape_mgr.take() {
            mgr.destroy();
        }
        if let Some(kb) = self.state.keyboard.take() {
            kb.release();
        }
        if let Some(ptr) = self.state.pointer.take() {
            ptr.release();
        }
        if let Some(seat) = self.state.seat.take() {
            seat.release();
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
        if let Some(wm_base) = self.state.wm_base.take() {
            wm_base.destroy();
        }
        if let Some(ls) = self.state.layer_shell.take() {
            ls.destroy();
        }
        let _ = &self.registry;
    }

    fn find_output(&self, name: &str) -> Option<&WlOutput> {
        self.state
            .outputs
            .iter()
            .flatten()
            .find(|o| o.name == name)
            .map(|o| &o.handle)
    }

    fn alloc_window_id(&mut self) -> Result<usize, WaylandError> {
        for (idx, slot) in self.state.windows.iter().enumerate() {
            if slot.is_none() {
                return Ok(idx);
            }
        }
        if self.state.windows.len() >= WINDOWS_MAX {
            return Err(WaylandError::InvalidWindow("window limit reached"));
        }
        let id = self.state.windows.len();
        self.state.windows.push(None);
        Ok(id)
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

fn write_clipboard_fd(fd: OwnedFd, data: &[u8]) {
    if let Ok(flags) = fcntl_getfl(&fd)
        && let Err(err) = fcntl_setfl(&fd, flags | OFlags::NONBLOCK)
    {
        log::warn!("wayland: failed to set clipboard pipe non-blocking: {err}");
    }
    let mut offset = 0usize;
    let deadline = Instant::now() + CLIPBOARD_SEND_TIMEOUT;
    while offset < data.len() {
        match rustix_write(&fd, &data[offset..]) {
            Ok(0) => break,
            Ok(written) => offset += written,
            Err(Errno::INTR) => continue,
            Err(Errno::AGAIN) => {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    break;
                }
                let timeout = Timespec {
                    tv_sec: i64::try_from(remaining.as_secs()).unwrap_or(i64::MAX),
                    tv_nsec: i64::from(remaining.subsec_nanos()),
                };
                let mut pfd = [PollFd::new(&fd, PollFlags::OUT)];
                match poll(&mut pfd, Some(&timeout)) {
                    Ok(0) => break,
                    Ok(_) => {
                        if pfd[0].revents().intersects(PollFlags::ERR | PollFlags::HUP) {
                            break;
                        }
                    }
                    Err(Errno::INTR) => continue,
                    Err(_) => break,
                }
            }
            Err(_) => break,
        }
    }
}

// --- Fractional scale probing ---

struct ScaleProbeState {
    scale_num: u32,
    received: bool,
}

wayland_client::delegate_noop!(ScaleProbeState: ignore WlSurface);

impl Dispatch<WpFractionalScaleV1, ()> for ScaleProbeState {
    fn event(
        state: &mut Self,
        _: &WpFractionalScaleV1,
        event: wp_fractional_scale_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = event
            && scale != 0
        {
            state.scale_num = scale;
            state.received = true;
        }
    }
}

impl Dispatch<ZwlrLayerSurfaceV1, ()> for ScaleProbeState {
    fn event(
        _: &mut Self,
        layer: &ZwlrLayerSurfaceV1,
        event: zwlr_layer_surface_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwlr_layer_surface_v1::Event::Configure { serial, .. } = event {
            layer.ack_configure(serial);
        }
    }
}

fn probe_scale(conn: &Connection, state: &mut WaylandState) {
    let (Some(manager), Some(compositor)) = (&state.fractional_scale, &state.compositor) else {
        return;
    };
    let mut queue = conn.new_event_queue::<ScaleProbeState>();
    let qh = queue.handle();
    let mut probe = ScaleProbeState {
        scale_num: state.default_scale_num,
        received: false,
    };
    let surface = compositor.create_surface(&qh, ());
    let fscale = manager.get_fractional_scale(&surface, &qh, ());
    if let Err(err) = queue.roundtrip(&mut probe) {
        log::warn!("wayland: scale probe roundtrip failed: {err}");
    }
    state.default_scale_num = probe.scale_num;
    fscale.destroy();
    surface.destroy();
}

fn probe_output_scales(conn: &Connection, state: &mut WaylandState) {
    let (Some(manager), Some(compositor), Some(layer_shell)) = (
        &state.fractional_scale,
        &state.compositor,
        &state.layer_shell,
    ) else {
        return;
    };

    for slot in state.outputs.iter_mut().flatten() {
        let mut queue = conn.new_event_queue::<ScaleProbeState>();
        let qh = queue.handle();
        let mut probe = ScaleProbeState {
            scale_num: slot.scale_num,
            received: false,
        };
        let surface = compositor.create_surface(&qh, ());
        let fscale = manager.get_fractional_scale(&surface, &qh, ());
        let layer = layer_shell.get_layer_surface(
            &surface,
            Some(&slot.handle),
            zwlr_layer_shell_v1::Layer::Overlay,
            "hati-probe".to_string(),
            &qh,
            (),
        );
        layer.set_anchor(zwlr_layer_surface_v1::Anchor::Top | zwlr_layer_surface_v1::Anchor::Left);
        layer.set_size(1, 1);
        layer.set_keyboard_interactivity(zwlr_layer_surface_v1::KeyboardInteractivity::None);
        surface.commit();
        if let Err(err) = queue.roundtrip(&mut probe) {
            log::warn!("wayland: output scale probe roundtrip failed: {err}");
        }
        if probe.received {
            slot.scale_num = probe.scale_num;
            slot.has_fractional_scale = true;
        }
        layer.destroy();
        fscale.destroy();
        surface.destroy();
    }
}

fn to_protocol_cursor(shape: CursorShape) -> wp_cursor_shape_device_v1::Shape {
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

// --- Dispatch implementations for WaylandState ---

impl Dispatch<WlRegistry, ()> for WaylandState {
    fn event(
        state: &mut Self,
        registry: &WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            wl_registry::Event::Global {
                name,
                interface,
                version,
            } => match interface.as_str() {
                "wl_output" => {
                    let v = version.min(4);
                    let idx = state
                        .outputs
                        .iter()
                        .position(|s| s.is_none())
                        .unwrap_or_else(|| {
                            let i = state.outputs.len();
                            state.outputs.push(None);
                            i
                        });
                    let handle = registry.bind::<WlOutput, _, _>(name, v, qh, OutputSlotData(idx));
                    state.outputs[idx] = Some(OutputSlot {
                        handle,
                        global: name,
                        version: v,
                        name: format!("output-{idx}"),
                        model: String::new(),
                        x: 0,
                        y: 0,
                        mode_width: 1920,
                        mode_height: 1080,
                        transform: wl_output::Transform::Normal,
                        width: 1920,
                        height: 1080,
                        scale_num: SCALE_BASE,
                        has_fractional_scale: false,
                    });
                    if state.ready {
                        state.outputs_dirty = true;
                    }
                }
                "wl_compositor" if state.compositor.is_none() && version >= 4 => {
                    state.compositor = Some(registry.bind::<WlCompositor, _, _>(name, 4, qh, ()));
                }
                "zwlr_layer_shell_v1" if state.layer_shell.is_none() => {
                    let v = version.min(4);
                    state.layer_shell =
                        Some(registry.bind::<ZwlrLayerShellV1, _, _>(name, v, qh, ()));
                }
                "xdg_wm_base" if state.wm_base.is_none() => {
                    state.wm_base = Some(registry.bind::<XdgWmBase, _, _>(name, 1, qh, ()));
                }
                "wp_viewporter" if state.viewporter.is_none() => {
                    state.viewporter = Some(registry.bind::<WpViewporter, _, _>(name, 1, qh, ()));
                }
                "wp_fractional_scale_manager_v1" if state.fractional_scale.is_none() => {
                    state.fractional_scale =
                        Some(registry.bind::<WpFractionalScaleManagerV1, _, _>(name, 1, qh, ()));
                }
                "wp_cursor_shape_manager_v1" if state.cursor_shape_mgr.is_none() => {
                    state.cursor_shape_mgr =
                        Some(registry.bind::<WpCursorShapeManagerV1, _, _>(name, 1, qh, ()));
                    state.ensure_cursor_device(qh);
                }
                "wl_shm" if state.shm.is_none() => {
                    let shm = registry.bind::<WlShm, _, _>(name, 1, qh, ());
                    state.capture.bind_shm(shm.clone());
                    state.shm = Some(shm);
                }
                "zwp_linux_dmabuf_v1" if state.dmabuf.is_none() && version >= 2 => {
                    let v = version.min(4);
                    let dmabuf = registry.bind::<ZwpLinuxDmabufV1, _, _>(name, v, qh, ());
                    state.capture.bind_dmabuf(dmabuf.clone());
                    state.dmabuf = Some(dmabuf);
                }
                "ext_foreign_toplevel_list_v1" if state.capture.toplevel_list.is_none() => {
                    let list = registry.bind::<ExtForeignToplevelListV1, _, _>(name, 1, qh, ());
                    state.capture.bind_toplevel_list(list);
                }
                "ext_foreign_toplevel_image_capture_source_manager_v1"
                    if state.capture.source_mgr.is_none() =>
                {
                    let mgr = registry.bind::<ExtForeignToplevelImageCaptureSourceManagerV1, _, _>(
                        name,
                        1,
                        qh,
                        (),
                    );
                    state.capture.bind_source_manager(mgr);
                }
                "ext_output_image_capture_source_manager_v1"
                    if state.output_source_mgr.is_none() =>
                {
                    state.output_source_mgr =
                        Some(registry.bind::<ExtOutputImageCaptureSourceManagerV1, _, _>(
                            name,
                            1,
                            qh,
                            (),
                        ));
                }
                "ext_image_copy_capture_manager_v1" if state.capture.capture_mgr.is_none() => {
                    let mgr = registry.bind::<ExtImageCopyCaptureManagerV1, _, _>(name, 1, qh, ());
                    state.capture.bind_capture_manager(mgr);
                }
                "ext_workspace_manager_v1" if state.wm.workspace_mgr.is_none() => {
                    let mgr = registry.bind::<ExtWorkspaceManagerV1, _, _>(name, 1, qh, ());
                    state.wm.bind_workspace_manager(mgr);
                }
                "zwlr_foreign_toplevel_manager_v1" if state.wm.toplevel_mgr.is_none() => {
                    let v = version.min(3);
                    let mgr = registry.bind::<ZwlrForeignToplevelManagerV1, _, _>(name, v, qh, ());
                    state.wm.bind_toplevel_manager(mgr);
                }
                "hyprland_global_shortcuts_manager_v1" if state.hotkeys.hypr_mgr.is_none() => {
                    let mgr =
                        registry.bind::<HyprlandGlobalShortcutsManagerV1, _, _>(name, 1, qh, ());
                    state.hotkeys.bind_hyprland_manager(mgr);
                }
                "xx_hotkey_manager_v1" if state.hotkeys.xx_mgr.is_none() => {
                    let mgr = registry.bind::<XxHotkeyManagerV1, _, _>(name, 1, qh, ());
                    state.hotkeys.bind_xx_manager(mgr);
                }
                "wl_data_device_manager" if state.data_device_manager.is_none() => {
                    let v = version.min(3);
                    state.data_device_manager =
                        Some(registry.bind::<WlDataDeviceManager, _, _>(name, v, qh, ()));
                    state.ensure_data_device(qh);
                }
                "wl_seat" if state.seat.is_none() && version >= 5 => {
                    state.seat = Some(registry.bind::<WlSeat, _, _>(name, 5, qh, ()));
                    state.ensure_data_device(qh);
                }
                _ => {}
            },
            wl_registry::Event::GlobalRemove { name } => {
                for slot in &mut state.outputs {
                    if slot.as_ref().is_some_and(|o| o.global == name) {
                        if let Some(o) = slot.take()
                            && o.version >= 3
                        {
                            o.handle.release();
                        }
                        if state.ready {
                            state.outputs_dirty = true;
                        }
                        break;
                    }
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<WlOutput, OutputSlotData> for WaylandState {
    fn event(
        state: &mut Self,
        output: &WlOutput,
        event: wl_output::Event,
        data: &OutputSlotData,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(Some(slot)) = state.outputs.get_mut(data.0) else {
            return;
        };
        if slot.handle.id() != output.id() {
            return;
        }
        match event {
            wl_output::Event::Name { name } => {
                if slot.name != name {
                    slot.name = name;
                    if state.ready {
                        state.outputs_dirty = true;
                    }
                }
            }
            wl_output::Event::Geometry {
                x,
                y,
                model,
                transform,
                ..
            } => {
                slot.x = x;
                slot.y = y;
                slot.model = model;
                if let WEnum::Value(t) = transform {
                    slot.transform = t;
                    slot.sync_dimensions();
                }
                if state.ready {
                    state.outputs_dirty = true;
                }
            }
            wl_output::Event::Mode {
                flags: WEnum::Value(bits),
                width,
                height,
                ..
            } if bits.contains(wl_output::Mode::Current) && width > 0 && height > 0 => {
                slot.mode_width = width;
                slot.mode_height = height;
                slot.sync_dimensions();
                if state.ready {
                    state.outputs_dirty = true;
                }
            }
            wl_output::Event::Scale { factor }
                if !slot.has_fractional_scale && factor > 0 && factor <= 10 =>
            {
                let Some(scale_num) = u32::try_from(factor)
                    .ok()
                    .and_then(|f| f.checked_mul(SCALE_BASE))
                else {
                    return;
                };
                if scale_num != slot.scale_num {
                    slot.scale_num = scale_num;
                    state.scale_dirty = true;
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<XdgWmBase, ()> for WaylandState {
    fn event(
        _: &mut Self,
        wm_base: &XdgWmBase,
        event: xdg_wm_base::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            wm_base.pong(serial);
        }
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
                if let Some(Some(win)) = state.windows.get_mut(win_id) {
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
                    if let Some(Some(win)) = state.windows.get_mut(prev) {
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
                    if let Some(Some(win)) = state.windows.get_mut(win_id) {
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
                    if let Some(Some(win)) = state.windows.get_mut(win_id) {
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
                if let Some(Some(win)) = state.windows.get_mut(win_id) {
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
                let Some(Some(win)) = state.windows.get(win_id) else {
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
                if let Some(Some(win)) = state.windows.get_mut(win_id) {
                    win.pointer_axis(axis, value, None);
                }
            }
            wl_pointer::Event::AxisDiscrete { axis, discrete } => {
                let Some(win_id) = state.active_window else {
                    return;
                };
                let WEnum::Value(axis) = axis else { return };
                if let Some(Some(win)) = state.windows.get_mut(win_id) {
                    win.pointer_axis(axis, 0.0, Some(discrete));
                }
            }
            wl_pointer::Event::Frame => {
                let Some(win_id) = state.active_window else {
                    return;
                };
                let Some(Some(win)) = state.windows.get_mut(win_id) else {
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

impl Dispatch<WlDataDevice, ()> for WaylandState {
    fn event(
        state: &mut Self,
        _: &WlDataDevice,
        event: wl_data_device::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_data_device::Event::DataOffer { id } => {
                if state.pending_offers.len() >= MAX_PENDING_OFFERS {
                    let (old, _) = state.pending_offers.remove(0);
                    old.destroy();
                }
                state.pending_offers.push((id, None));
            }
            wl_data_device::Event::Enter {
                id: Some(dnd_offer),
                ..
            } => {
                let target_id = dnd_offer.id();
                if let Some(pos) = state
                    .pending_offers
                    .iter()
                    .position(|(o, _)| o.id() == target_id)
                {
                    let (old, _) = state.pending_offers.remove(pos);
                    old.destroy();
                } else {
                    dnd_offer.destroy();
                }
            }
            wl_data_device::Event::Selection { id } => {
                let incoming_id = id.as_ref().map(Proxy::id);
                if let Some(old) = state.clipboard_offer.take()
                    && incoming_id.as_ref() != Some(&old.id())
                {
                    old.destroy();
                }
                state.clipboard_offer = id;
                if let Some(target_id) = incoming_id {
                    if let Some(pos) = state
                        .pending_offers
                        .iter()
                        .position(|(o, _)| o.id() == target_id)
                    {
                        let (_, mime) = state.pending_offers.remove(pos);
                        state.clipboard_offer_mime = mime;
                    } else {
                        state.clipboard_offer_mime = None;
                    }
                } else {
                    state.clipboard_offer_mime = None;
                }
            }
            _ => {}
        }
    }

    wayland_client::event_created_child!(WaylandState, WlDataDevice, [
        wl_data_device::EVT_DATA_OFFER_OPCODE => (WlDataOffer, ()),
    ]);
}

impl Dispatch<WlDataOffer, ()> for WaylandState {
    fn event(
        state: &mut Self,
        offer: &WlDataOffer,
        event: wl_data_offer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let wl_data_offer::Event::Offer { mime_type } = event else {
            return;
        };
        let offer_id = offer.id();
        let slot = if let Some((_, mime)) = state
            .pending_offers
            .iter_mut()
            .find(|(o, _)| o.id() == offer_id)
        {
            mime
        } else if state
            .clipboard_offer
            .as_ref()
            .is_some_and(|o| o.id() == offer_id)
        {
            &mut state.clipboard_offer_mime
        } else {
            return;
        };
        if mime_type == "text/plain;charset=utf-8" {
            *slot = Some("text/plain;charset=utf-8");
        } else if mime_type == "text/plain" && slot.is_none() {
            *slot = Some("text/plain");
        }
    }
}

impl Dispatch<WlDataSource, ()> for WaylandState {
    fn event(
        state: &mut Self,
        source: &WlDataSource,
        event: wl_data_source::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_data_source::Event::Send { mime_type, fd } => {
                if state
                    .clipboard_source
                    .as_ref()
                    .is_none_or(|s| s.id() != source.id())
                {
                    return;
                }
                let mime_matches = if state.clipboard_is_image {
                    mime_type == "image/png"
                } else {
                    mime_type == "text/plain;charset=utf-8" || mime_type == "text/plain"
                };
                if !mime_matches {
                    return;
                }
                // Offload blocking pipe writes so dispatch_pending never stalls the main loop.
                let data = state.clipboard_data.clone();
                if let Err(err) = std::thread::Builder::new()
                    .name("hati-clip-send".to_string())
                    .spawn(move || write_clipboard_fd(fd, &data))
                {
                    log::warn!("wayland: failed to spawn clipboard writer thread: {err}");
                }
            }
            wl_data_source::Event::Cancelled => {
                if state
                    .clipboard_source
                    .as_ref()
                    .is_some_and(|s| s.id() == source.id())
                {
                    state.clipboard_source = None;
                }
                source.destroy();
            }
            _ => {}
        }
    }
}

impl Dispatch<ZwlrLayerSurfaceV1, WindowUserData> for WaylandState {
    fn event(
        state: &mut Self,
        layer: &ZwlrLayerSurfaceV1,
        event: zwlr_layer_surface_v1::Event,
        data: &WindowUserData,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let win_id = data.0;
        let Some(Some(win)) = state.windows.get_mut(win_id) else {
            return;
        };
        if win
            .layer_surface
            .as_ref()
            .is_none_or(|h| h.id() != layer.id())
        {
            return;
        }
        match event {
            zwlr_layer_surface_v1::Event::Configure {
                serial,
                width,
                height,
            } => {
                layer.ack_configure(serial);
                let resolved_w = if width != 0 {
                    let Ok(w) = i32::try_from(width) else {
                        return;
                    };
                    w
                } else if win.requested_width > 0 {
                    win.requested_width
                } else {
                    win.width
                };
                let resolved_h = if height != 0 {
                    let Ok(h) = i32::try_from(height) else {
                        return;
                    };
                    h
                } else if win.requested_height > 0 {
                    win.requested_height
                } else {
                    win.height
                };
                if resolved_w <= 0 || resolved_h <= 0 {
                    return;
                }
                let prev_w = win.width;
                let prev_h = win.height;
                win.width = resolved_w;
                win.height = resolved_h;
                win.configured = true;
                if resolved_w != prev_w || resolved_h != prev_h {
                    state.push_window_event(WindowEvent::Resize {
                        window_id: win_id,
                        width: resolved_w,
                        height: resolved_h,
                    });
                }
                state.needs_update = true;
            }
            zwlr_layer_surface_v1::Event::Closed => {
                state.push_window_event(WindowEvent::Closed { window_id: win_id });
                state.needs_update = true;
            }
            _ => {}
        }
    }
}

impl Dispatch<XdgSurface, WindowUserData> for WaylandState {
    fn event(
        state: &mut Self,
        surface: &XdgSurface,
        event: xdg_surface::Event,
        data: &WindowUserData,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(Some(win)) = state.windows.get_mut(data.0) else {
            return;
        };
        if win
            .xdg_surface
            .as_ref()
            .is_none_or(|h| h.id() != surface.id())
        {
            return;
        }
        if let xdg_surface::Event::Configure { serial } = event {
            surface.ack_configure(serial);
            if win.width > 0 && win.height > 0 {
                surface.set_window_geometry(0, 0, win.width, win.height);
            }
            state.needs_update = true;
        }
    }
}

impl Dispatch<XdgToplevel, WindowUserData> for WaylandState {
    fn event(
        state: &mut Self,
        toplevel: &XdgToplevel,
        event: xdg_toplevel::Event,
        data: &WindowUserData,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let win_id = data.0;
        let Some(Some(win)) = state.windows.get_mut(win_id) else {
            return;
        };
        if win
            .xdg_toplevel
            .as_ref()
            .is_none_or(|h| h.id() != toplevel.id())
        {
            return;
        }
        match event {
            xdg_toplevel::Event::Configure { width, height, .. } => {
                let prev_w = win.width;
                let prev_h = win.height;
                win.width = if width > 0 {
                    width
                } else {
                    win.requested_width
                };
                win.height = if height > 0 {
                    height
                } else {
                    win.requested_height
                };
                win.configured = true;
                let new_w = win.width;
                let new_h = win.height;
                if new_w > 0 && new_h > 0 && (new_w != prev_w || new_h != prev_h) {
                    state.push_window_event(WindowEvent::Resize {
                        window_id: win_id,
                        width: new_w,
                        height: new_h,
                    });
                }
                state.needs_update = true;
            }
            xdg_toplevel::Event::Close => {
                state.push_window_event(WindowEvent::Closed { window_id: win_id });
                state.needs_update = true;
            }
            _ => {}
        }
    }
}

impl Dispatch<XdgPopup, WindowUserData> for WaylandState {
    fn event(
        state: &mut Self,
        popup: &XdgPopup,
        event: xdg_popup::Event,
        data: &WindowUserData,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let win_id = data.0;
        let Some(Some(win)) = state.windows.get_mut(win_id) else {
            return;
        };
        if win.xdg_popup.as_ref().is_none_or(|h| h.id() != popup.id()) {
            return;
        }
        match event {
            xdg_popup::Event::Configure { width, height, .. } => {
                if width <= 0 || height <= 0 {
                    return;
                }
                let prev_w = win.width;
                let prev_h = win.height;
                win.width = width;
                win.height = height;
                win.configured = true;
                if let Some(xdg_surface) = &win.xdg_surface {
                    xdg_surface.set_window_geometry(0, 0, width, height);
                }
                if width != prev_w || height != prev_h {
                    state.push_window_event(WindowEvent::Resize {
                        window_id: win_id,
                        width,
                        height,
                    });
                }
                state.needs_update = true;
            }
            xdg_popup::Event::PopupDone => {
                win.configured = false;
                if state.active_window == Some(win_id) {
                    state.active_window = None;
                }
                if state.keyboard_focus == Some(win_id) {
                    state.stop_repeat();
                    state.keyboard_focus = None;
                }
                state.push_window_event(WindowEvent::PopupDone { window_id: win_id });
                state.needs_update = true;
            }
            _ => {}
        }
    }
}

impl Dispatch<WpFractionalScaleV1, SurfaceScaleData> for WaylandState {
    fn event(
        state: &mut Self,
        fscale: &WpFractionalScaleV1,
        event: wp_fractional_scale_v1::Event,
        data: &SurfaceScaleData,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let wp_fractional_scale_v1::Event::PreferredScale { scale } = event else {
            return;
        };
        if scale == 0 {
            return;
        }
        let win_id = data.window_id;
        let output = {
            let Some(Some(win)) = state.windows.get_mut(win_id) else {
                return;
            };
            let Some(surface) = &mut win.surface else {
                return;
            };
            if !surface.matches_fractional_scale(fscale) {
                return;
            }
            if surface.scale_num == scale {
                return;
            }
            surface.scale_num = scale;
            win.scale_num = scale;
            win.output.clone()
        };
        state.set_output_scale(output.as_ref(), scale);
        state.push_window_event(WindowEvent::Scale {
            window_id: win_id,
            scale_num: scale,
        });
        state.needs_update = true;
    }
}

impl Dispatch<WlCallback, FrameCallbackData> for WaylandState {
    fn event(
        state: &mut Self,
        cb: &WlCallback,
        event: wl_callback::Event,
        data: &FrameCallbackData,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_callback::Event::Done { .. } = event
            && let Some(Some(win)) = state.windows.get_mut(data.window_id)
            && let Some(surface) = &mut win.surface
            && surface.matches_frame_callback(cb)
        {
            surface.clear_frame_callback();
            state.needs_update = true;
        }
    }
}

// --- WmTracker Dispatch ---

impl Dispatch<ExtWorkspaceManagerV1, ()> for WaylandState {
    fn event(
        state: &mut Self,
        _: &ExtWorkspaceManagerV1,
        event: ext_workspace_manager_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        state.wm.on_workspace_manager_event(event);
    }

    wayland_client::event_created_child!(WaylandState, ExtWorkspaceManagerV1, [
        ext_workspace_manager_v1::EVT_WORKSPACE_GROUP_OPCODE => (ExtWorkspaceGroupHandleV1, ()),
        ext_workspace_manager_v1::EVT_WORKSPACE_OPCODE => (ExtWorkspaceHandleV1, ()),
    ]);
}

impl Dispatch<ExtWorkspaceGroupHandleV1, ()> for WaylandState {
    fn event(
        state: &mut Self,
        group: &ExtWorkspaceGroupHandleV1,
        event: ext_workspace_group_handle_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let idx = state.wm.alloc_or_find_group(group);
        state.wm.on_workspace_group_event(idx, event);
    }
}

impl Dispatch<ExtWorkspaceHandleV1, ()> for WaylandState {
    fn event(
        state: &mut Self,
        ws: &ExtWorkspaceHandleV1,
        event: ext_workspace_handle_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let idx = state.wm.alloc_or_find_workspace(ws);
        state.wm.on_workspace_event(idx, event);
    }
}

impl Dispatch<ZwlrForeignToplevelManagerV1, ()> for WaylandState {
    fn event(
        state: &mut Self,
        _: &ZwlrForeignToplevelManagerV1,
        event: zwlr_foreign_toplevel_manager_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwlr_foreign_toplevel_manager_v1::Event::Toplevel { toplevel } = event {
            state.wm.alloc_toplevel_id(toplevel);
        } else {
            state.wm.on_toplevel_manager_event(event);
        }
    }

    wayland_client::event_created_child!(WaylandState, ZwlrForeignToplevelManagerV1, [
        zwlr_foreign_toplevel_manager_v1::EVT_TOPLEVEL_OPCODE => (ZwlrForeignToplevelHandleV1, ()),
    ]);
}

impl Dispatch<ZwlrForeignToplevelHandleV1, ()> for WaylandState {
    fn event(
        state: &mut Self,
        handle: &ZwlrForeignToplevelHandleV1,
        event: zwlr_foreign_toplevel_handle_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let Some(id) = state.wm.find_toplevel_id(handle) {
            state.wm.on_toplevel_event(id, event);
        }
    }
}

// --- ToplevelCapture Dispatch ---

impl Dispatch<ExtForeignToplevelListV1, ()> for WaylandState {
    fn event(
        state: &mut Self,
        _: &ExtForeignToplevelListV1,
        event: ext_foreign_toplevel_list_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_foreign_toplevel_list_v1::Event::Toplevel { toplevel } = event {
            state.capture.alloc_slot(toplevel);
        } else {
            state.capture.on_toplevel_list_event(event);
        }
    }

    wayland_client::event_created_child!(WaylandState, ExtForeignToplevelListV1, [
        ext_foreign_toplevel_list_v1::EVT_TOPLEVEL_OPCODE => (ExtForeignToplevelHandleV1, ()),
    ]);
}

impl Dispatch<ExtForeignToplevelHandleV1, ()> for WaylandState {
    fn event(
        state: &mut Self,
        handle: &ExtForeignToplevelHandleV1,
        event: ext_foreign_toplevel_handle_v1::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let Some(idx) = state.capture.find_slot_by_handle(handle) {
            state.capture.on_toplevel_event(idx, event, qh);
        }
    }
}

impl Dispatch<ExtImageCopyCaptureSessionV1, usize> for WaylandState {
    fn event(
        state: &mut Self,
        session: &ExtImageCopyCaptureSessionV1,
        event: ext_image_copy_capture_session_v1::Event,
        slot_idx: &usize,
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        state
            .capture
            .on_session_event(*slot_idx, session, event, qh);
    }
}

impl Dispatch<ExtImageCopyCaptureFrameV1, usize> for WaylandState {
    fn event(
        state: &mut Self,
        frame: &ExtImageCopyCaptureFrameV1,
        event: ext_image_copy_capture_frame_v1::Event,
        slot_idx: &usize,
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        state.capture.on_frame_event(*slot_idx, frame, event, qh);
    }
}

// --- Hotkeys Dispatch ---

impl Dispatch<HyprlandGlobalShortcutV1, HotkeySlotData> for WaylandState {
    fn event(
        state: &mut Self,
        _: &HyprlandGlobalShortcutV1,
        event: hyprland_global_shortcut_v1::Event,
        data: &HotkeySlotData,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        state.hotkeys.on_hyprland_event(data.0, event);
        state.needs_update = true;
    }
}

impl Dispatch<XxHotkeyV1, HotkeySlotData> for WaylandState {
    fn event(
        state: &mut Self,
        _: &XxHotkeyV1,
        event: xx_hotkey_v1::Event,
        data: &HotkeySlotData,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        state.hotkeys.on_xx_event(data.0, event);
        state.needs_update = true;
    }
}

// --- No-op Dispatch for stateless globals and helper objects ---

wayland_client::delegate_noop!(WaylandState: ignore WlCompositor);
wayland_client::delegate_noop!(WaylandState: ignore WlSurface);
wayland_client::delegate_noop!(WaylandState: ignore WlRegion);
wayland_client::delegate_noop!(WaylandState: ignore WlShm);
wayland_client::delegate_noop!(WaylandState: ignore WlShmPool);
wayland_client::delegate_noop!(WaylandState: ignore WlBuffer);
wayland_client::delegate_noop!(WaylandState: ignore WlDataDeviceManager);
wayland_client::delegate_noop!(WaylandState: ignore WpViewporter);
wayland_client::delegate_noop!(WaylandState: ignore WpViewport);
wayland_client::delegate_noop!(WaylandState: ignore WpFractionalScaleManagerV1);
wayland_client::delegate_noop!(WaylandState: ignore WpCursorShapeManagerV1);
wayland_client::delegate_noop!(WaylandState: ignore WpCursorShapeDeviceV1);
wayland_client::delegate_noop!(WaylandState: ignore ZwlrLayerShellV1);
wayland_client::delegate_noop!(WaylandState: ignore XdgPositioner);
wayland_client::delegate_noop!(WaylandState: ignore ZwpLinuxDmabufV1);
wayland_client::delegate_noop!(WaylandState: ignore ZwpLinuxBufferParamsV1);
wayland_client::delegate_noop!(WaylandState: ignore ExtForeignToplevelImageCaptureSourceManagerV1);
wayland_client::delegate_noop!(WaylandState: ignore ExtOutputImageCaptureSourceManagerV1);
wayland_client::delegate_noop!(WaylandState: ignore ExtImageCaptureSourceV1);
wayland_client::delegate_noop!(WaylandState: ignore ExtImageCopyCaptureManagerV1);
wayland_client::delegate_noop!(WaylandState: ignore HyprlandGlobalShortcutsManagerV1);
wayland_client::delegate_noop!(WaylandState: ignore XxHotkeyManagerV1);
