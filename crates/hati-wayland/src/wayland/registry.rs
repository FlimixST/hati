//! SCTK output tracking and fractional scale probing.

use smithay_client_toolkit::output::{OutputHandler, OutputState};
use wayland_client::globals::GlobalList;
use wayland_client::protocol::wl_compositor::WlCompositor;
use wayland_client::protocol::wl_output::WlOutput;
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle};
use wayland_protocols::wp::fractional_scale::v1::client::wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1;
use wayland_protocols::wp::fractional_scale::v1::client::wp_fractional_scale_v1::{
    self, WpFractionalScaleV1,
};
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_shell_v1::{self, ZwlrLayerShellV1};
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_surface_v1::{
    self, ZwlrLayerSurfaceV1,
};

use crate::wayland::WaylandState;

struct OutputProbe {
    scale_num: u32,
    received: bool,
}

wayland_client::delegate_noop!(OutputProbe: ignore WlCompositor);
wayland_client::delegate_noop!(OutputProbe: ignore WlSurface);
wayland_client::delegate_noop!(OutputProbe: ignore WpFractionalScaleManagerV1);
wayland_client::delegate_noop!(OutputProbe: ignore ZwlrLayerShellV1);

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

pub(crate) fn probe_scale(conn: &Connection, globals: &GlobalList, state: &mut WaylandState) {
    let mut queue = conn.new_event_queue::<OutputProbe>();
    let qh = queue.handle();
    let Ok(manager) = globals.bind::<WpFractionalScaleManagerV1, _, _>(&qh, 1..=1, ()) else {
        return;
    };
    let Ok(compositor) = globals.bind::<WlCompositor, _, _>(&qh, 4..=6, ()) else {
        manager.destroy();
        return;
    };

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
    manager.destroy();
}

pub(crate) fn probe_output_scales(
    conn: &Connection,
    globals: &GlobalList,
    state: &mut WaylandState,
) {
    let outputs: Vec<WlOutput> = state.output_state.outputs().collect();
    if outputs.is_empty() {
        return;
    }

    let mut queue = conn.new_event_queue::<OutputProbe>();
    let qh = queue.handle();
    let Ok(manager) = globals.bind::<WpFractionalScaleManagerV1, _, _>(&qh, 1..=1, ()) else {
        return;
    };
    let Ok(compositor) = globals.bind::<WlCompositor, _, _>(&qh, 4..=6, ()) else {
        manager.destroy();
        return;
    };
    let Ok(layer_shell) = globals.bind::<ZwlrLayerShellV1, _, _>(&qh, 1..=4, ()) else {
        manager.destroy();
        return;
    };

    for output in outputs {
        let mut probe = OutputProbe {
            scale_num: state.scale_for_output(Some(&output)),
            received: false,
        };
        let surface = compositor.create_surface(&qh, ());
        let fscale = manager.get_fractional_scale(&surface, &qh, ());
        let layer = layer_shell.get_layer_surface(
            &surface,
            Some(&output),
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
            state
                .output_scales
                .insert(output.id().protocol_id(), probe.scale_num);
        }
        layer.destroy();
        fscale.destroy();
        surface.destroy();
    }

    layer_shell.destroy();
    manager.destroy();
}

impl OutputHandler for WaylandState {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }

    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlOutput) {
        if self.ready {
            self.outputs_dirty = true;
        }
    }

    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlOutput) {
        if self.ready {
            self.outputs_dirty = true;
        }
    }

    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, output: WlOutput) {
        self.output_scales.remove(&output.id().protocol_id());
        if self.ready {
            self.outputs_dirty = true;
        }
    }
}
