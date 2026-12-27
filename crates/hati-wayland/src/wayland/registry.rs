//! Wayland global registry binding, output metadata tracking, and fractional scale probing.

use wayland_client::protocol::wl_compositor::WlCompositor;
use wayland_client::protocol::wl_data_device_manager::WlDataDeviceManager;
use wayland_client::protocol::wl_output::{self, WlOutput};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_seat::WlSeat;
use wayland_client::protocol::wl_shm::WlShm;
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, WEnum};
use wayland_protocols::ext::foreign_toplevel_list::v1::client::ext_foreign_toplevel_list_v1::ExtForeignToplevelListV1;
use wayland_protocols::ext::image_capture_source::v1::client::ext_foreign_toplevel_image_capture_source_manager_v1::ExtForeignToplevelImageCaptureSourceManagerV1;
use wayland_protocols::ext::image_capture_source::v1::client::ext_output_image_capture_source_manager_v1::ExtOutputImageCaptureSourceManagerV1;
use wayland_protocols::ext::image_copy_capture::v1::client::ext_image_copy_capture_manager_v1::ExtImageCopyCaptureManagerV1;
use wayland_protocols::ext::workspace::v1::client::ext_workspace_manager_v1::ExtWorkspaceManagerV1;
use wayland_protocols::wp::cursor_shape::v1::client::wp_cursor_shape_manager_v1::WpCursorShapeManagerV1;
use wayland_protocols::wp::fractional_scale::v1::client::wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1;
use wayland_protocols::wp::fractional_scale::v1::client::wp_fractional_scale_v1::{
    self, WpFractionalScaleV1,
};
use wayland_protocols::wp::linux_dmabuf::zv1::client::zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1;
use wayland_protocols::wp::viewporter::client::wp_viewporter::WpViewporter;
use wayland_protocols::xdg::shell::client::xdg_wm_base::XdgWmBase;
use wayland_protocols_wlr::foreign_toplevel::v1::client::zwlr_foreign_toplevel_manager_v1::ZwlrForeignToplevelManagerV1;
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_shell_v1::{self, ZwlrLayerShellV1};
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_surface_v1::{
    self, ZwlrLayerSurfaceV1,
};
use wayland_protocols_wlr::screencopy::v1::client::zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1;

use crate::protocols::hyprland_global_shortcuts_v1::hyprland_global_shortcuts_manager_v1::HyprlandGlobalShortcutsManagerV1;
use crate::protocols::xx_hotkey_v1::xx_hotkey_manager_v1::XxHotkeyManagerV1;
use crate::surface::SCALE_BASE;
use crate::wayland::WaylandState;

#[derive(Debug, Clone, Copy)]
pub(crate) struct OutputSlotData(pub usize);

pub(crate) struct OutputSlot {
    pub handle: WlOutput,
    pub global: u32,
    pub version: u32,
    pub name: String,
    pub model: String,
    pub x: i32,
    pub y: i32,
    pub mode_width: i32,
    pub mode_height: i32,
    pub transform: wl_output::Transform,
    pub width: i32,
    pub height: i32,
    pub scale_num: u32,
    pub has_fractional_scale: bool,
}

impl OutputSlot {
    pub fn sync_dimensions(&mut self) {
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

struct OutputProbe {
    scale_num: u32,
    received: bool,
}

wayland_client::delegate_noop!(OutputProbe: ignore WlSurface);

impl Dispatch<WpFractionalScaleV1, ()> for OutputProbe {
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

impl Dispatch<ZwlrLayerSurfaceV1, ()> for OutputProbe {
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

pub(crate) fn probe_scale(conn: &Connection, state: &mut WaylandState) {
    let (Some(manager), Some(compositor)) = (&state.fractional_scale, &state.compositor) else {
        return;
    };
    let mut queue = conn.new_event_queue::<OutputProbe>();
    let qh = queue.handle();
    let mut probe = OutputProbe {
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

pub(crate) fn probe_output_scales(conn: &Connection, state: &mut WaylandState) {
    let (Some(manager), Some(compositor), Some(layer_shell)) = (
        &state.fractional_scale,
        &state.compositor,
        &state.layer_shell,
    ) else {
        return;
    };

    for slot in state.outputs.iter_mut().flatten() {
        let mut queue = conn.new_event_queue::<OutputProbe>();
        let qh = queue.handle();
        let mut probe = OutputProbe {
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
            } => bind_global(state, registry, name, &interface, version, qh),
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

fn bind_global(
    state: &mut WaylandState,
    registry: &WlRegistry,
    name: u32,
    interface: &str,
    version: u32,
    qh: &QueueHandle<WaylandState>,
) {
    match interface {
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
            state.layer_shell = Some(registry.bind::<ZwlrLayerShellV1, _, _>(name, v, qh, ()));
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
        "zwlr_screencopy_manager_v1" if state.screencopy_mgr.is_none() => {
            let v = version.min(3);
            state.screencopy_mgr = Some((
                registry.bind::<ZwlrScreencopyManagerV1, _, _>(name, v, qh, ()),
                v,
            ));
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
        "ext_output_image_capture_source_manager_v1" if state.output_source_mgr.is_none() => {
            state.output_source_mgr =
                Some(registry.bind::<ExtOutputImageCaptureSourceManagerV1, _, _>(name, 1, qh, ()));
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
            let mgr = registry.bind::<HyprlandGlobalShortcutsManagerV1, _, _>(name, 1, qh, ());
            state.hotkeys.bind_hyprland_manager(mgr);
        }
        "xx_hotkey_manager_v1" if state.hotkeys.xx_mgr.is_none() => {
            let mgr = registry.bind::<XxHotkeyManagerV1, _, _>(name, 1, qh, ());
            state.hotkeys.bind_xx_manager(mgr);
        }
        "wl_data_device_manager" if state.clipboard.data_device_manager.is_none() => {
            let v = version.min(3);
            state.clipboard.data_device_manager =
                Some(registry.bind::<WlDataDeviceManager, _, _>(name, v, qh, ()));
            state.ensure_data_device(qh);
        }
        "wl_seat" if state.seat.is_none() && version >= 5 => {
            state.seat = Some(registry.bind::<WlSeat, _, _>(name, 5, qh, ()));
            state.ensure_data_device(qh);
        }
        _ => {}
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
