//! SCTK shell/compositor/shm handlers and custom protocol `Dispatch` implementations
//! for fractional scale, WM tracking, toplevel capture, and hotkeys.

use smithay_client_toolkit::compositor::CompositorHandler;
use smithay_client_toolkit::output::OutputState;
use smithay_client_toolkit::registry::{ProvidesRegistryState, RegistryState};
use smithay_client_toolkit::seat::SeatState;
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shell::wlr_layer::{
    LayerShellHandler, LayerSurface, LayerSurfaceConfigure,
};
use smithay_client_toolkit::shell::xdg::XdgSurface;
use smithay_client_toolkit::shell::xdg::popup::{Popup, PopupConfigure, PopupHandler};
use smithay_client_toolkit::shell::xdg::window::{Window, WindowConfigure, WindowHandler};
use smithay_client_toolkit::shm::{Shm, ShmHandler};
use smithay_client_toolkit::{delegate_dispatch2, delegate_registry, registry_handlers};
use wayland_client::protocol::wl_buffer::WlBuffer;
use wayland_client::protocol::wl_output::{Transform, WlOutput};
use wayland_client::protocol::wl_shm_pool::WlShmPool;
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::{Connection, Dispatch, QueueHandle};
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
use wayland_protocols::wp::fractional_scale::v1::client::wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1;
use wayland_protocols::wp::fractional_scale::v1::client::wp_fractional_scale_v1::{
    self, WpFractionalScaleV1,
};
use wayland_protocols::wp::linux_dmabuf::zv1::client::zwp_linux_buffer_params_v1::ZwpLinuxBufferParamsV1;
use wayland_protocols::wp::linux_dmabuf::zv1::client::zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1;
use wayland_protocols::wp::viewporter::client::wp_viewport::WpViewport;
use wayland_protocols::wp::viewporter::client::wp_viewporter::WpViewporter;
use wayland_protocols::xdg::shell::client::xdg_positioner::XdgPositioner;
use wayland_protocols_wlr::foreign_toplevel::v1::client::zwlr_foreign_toplevel_handle_v1::{
    self, ZwlrForeignToplevelHandleV1,
};
use wayland_protocols_wlr::foreign_toplevel::v1::client::zwlr_foreign_toplevel_manager_v1::{
    self, ZwlrForeignToplevelManagerV1,
};
use wayland_protocols_wlr::screencopy::v1::client::zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1;

use crate::hotkeys::HotkeySlotData;
use crate::protocols::hyprland_global_shortcuts_v1::hyprland_global_shortcut_v1::{
    self, HyprlandGlobalShortcutV1,
};
use crate::protocols::hyprland_global_shortcuts_v1::hyprland_global_shortcuts_manager_v1::HyprlandGlobalShortcutsManagerV1;
use crate::protocols::xx_hotkey_v1::xx_hotkey_manager_v1::XxHotkeyManagerV1;
use crate::protocols::xx_hotkey_v1::xx_hotkey_v1::{self, XxHotkeyV1};
use crate::surface::SurfaceScaleData;
use crate::types::WindowEvent;
use crate::wayland::WaylandState;

delegate_registry!(WaylandState);
delegate_dispatch2!(WaylandState);

impl ProvidesRegistryState for WaylandState {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }

    registry_handlers![OutputState, SeatState];
}

impl CompositorHandler for WaylandState {
    fn scale_factor_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlSurface,
        _: i32,
    ) {
    }

    fn transform_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlSurface,
        _: Transform,
    ) {
    }

    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, surface: &WlSurface, _: u32) {
        if let Some(win_id) = self.target_window_for_surface(surface)
            && let Some(win) = self.windows.get_mut(win_id)
            && let Some(surf) = &mut win.surface
        {
            surf.clear_frame_callback();
            self.needs_update = true;
        }
    }

    fn surface_enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlSurface,
        _: &WlOutput,
    ) {
    }

    fn surface_leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlSurface,
        _: &WlOutput,
    ) {
    }
}

impl ShmHandler for WaylandState {
    fn shm_state(&mut self) -> &mut Shm {
        self.shm
            .as_mut()
            .expect("ShmHandler only invoked when wl_shm is bound")
    }
}

impl LayerShellHandler for WaylandState {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, layer: &LayerSurface) {
        if let Some(win_id) = self.target_window_for_surface(layer.wl_surface()) {
            self.push_window_event(WindowEvent::Closed { window_id: win_id });
            self.needs_update = true;
        }
    }

    fn configure(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        layer: &LayerSurface,
        configure: LayerSurfaceConfigure,
        _: u32,
    ) {
        let Some(win_id) = self.target_window_for_surface(layer.wl_surface()) else {
            return;
        };
        let Some(win) = self.windows.get_mut(win_id) else {
            return;
        };
        let (width, height) = configure.new_size;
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
            self.push_window_event(WindowEvent::Resize {
                window_id: win_id,
                width: resolved_w,
                height: resolved_h,
            });
        }
        self.needs_update = true;
    }
}

impl WindowHandler for WaylandState {
    fn request_close(&mut self, _: &Connection, _: &QueueHandle<Self>, window: &Window) {
        if let Some(win_id) = self.target_window_for_surface(window.wl_surface()) {
            self.push_window_event(WindowEvent::Closed { window_id: win_id });
            self.needs_update = true;
        }
    }

    fn configure(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        window: &Window,
        configure: WindowConfigure,
        _: u32,
    ) {
        let Some(win_id) = self.target_window_for_surface(window.wl_surface()) else {
            return;
        };
        let Some(win) = self.windows.get_mut(win_id) else {
            return;
        };
        let prev_w = win.width;
        let prev_h = win.height;
        win.width = configure
            .new_size
            .0
            .and_then(|w| i32::try_from(w.get()).ok())
            .unwrap_or(win.requested_width);
        win.height = configure
            .new_size
            .1
            .and_then(|h| i32::try_from(h.get()).ok())
            .unwrap_or(win.requested_height);
        win.configured = true;
        let new_w = win.width;
        let new_h = win.height;
        if new_w > 0 && new_h > 0 {
            window.xdg_surface().set_window_geometry(0, 0, new_w, new_h);
            if new_w != prev_w || new_h != prev_h {
                self.push_window_event(WindowEvent::Resize {
                    window_id: win_id,
                    width: new_w,
                    height: new_h,
                });
            }
        }
        self.needs_update = true;
    }
}

impl PopupHandler for WaylandState {
    fn configure(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        popup: &Popup,
        config: PopupConfigure,
    ) {
        if config.width <= 0 || config.height <= 0 {
            return;
        }
        let Some(win_id) = self.target_window_for_surface(popup.wl_surface()) else {
            return;
        };
        let Some(win) = self.windows.get_mut(win_id) else {
            return;
        };
        let prev_w = win.width;
        let prev_h = win.height;
        win.width = config.width;
        win.height = config.height;
        win.configured = true;
        popup
            .xdg_surface()
            .set_window_geometry(0, 0, config.width, config.height);
        if config.width != prev_w || config.height != prev_h {
            self.push_window_event(WindowEvent::Resize {
                window_id: win_id,
                width: config.width,
                height: config.height,
            });
        }
        self.needs_update = true;
    }

    fn done(&mut self, _: &Connection, _: &QueueHandle<Self>, popup: &Popup) {
        let Some(win_id) = self.target_window_for_surface(popup.wl_surface()) else {
            return;
        };
        if let Some(win) = self.windows.get_mut(win_id) {
            win.configured = false;
        }
        if self.active_window == Some(win_id) {
            self.active_window = None;
        }
        if self.keyboard_focus == Some(win_id) {
            self.stop_repeat();
            self.keyboard_focus = None;
        }
        self.push_window_event(WindowEvent::PopupDone { window_id: win_id });
        self.needs_update = true;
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
            let Some(win) = state.windows.get_mut(win_id) else {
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

// --- CaptureManager Dispatch ---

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

// --- HotkeyManager Dispatch ---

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

// --- No-op Dispatch for custom stateless globals and helper objects ---

wayland_client::delegate_noop!(WaylandState: ignore WlShmPool);
wayland_client::delegate_noop!(WaylandState: ignore WlBuffer);
wayland_client::delegate_noop!(WaylandState: ignore WpViewporter);
wayland_client::delegate_noop!(WaylandState: ignore WpViewport);
wayland_client::delegate_noop!(WaylandState: ignore WpFractionalScaleManagerV1);
wayland_client::delegate_noop!(WaylandState: ignore ZwlrScreencopyManagerV1);
wayland_client::delegate_noop!(WaylandState: ignore XdgPositioner);
wayland_client::delegate_noop!(WaylandState: ignore ZwpLinuxDmabufV1);
wayland_client::delegate_noop!(WaylandState: ignore ZwpLinuxBufferParamsV1);
wayland_client::delegate_noop!(WaylandState: ignore ExtForeignToplevelImageCaptureSourceManagerV1);
wayland_client::delegate_noop!(WaylandState: ignore ExtOutputImageCaptureSourceManagerV1);
wayland_client::delegate_noop!(WaylandState: ignore ExtImageCaptureSourceV1);
wayland_client::delegate_noop!(WaylandState: ignore ExtImageCopyCaptureManagerV1);
wayland_client::delegate_noop!(WaylandState: ignore HyprlandGlobalShortcutsManagerV1);
wayland_client::delegate_noop!(WaylandState: ignore XxHotkeyManagerV1);
