use std::ffi::c_void;

use wayland_client::protocol::wl_compositor::WlCompositor;
use wayland_client::protocol::wl_output::WlOutput;
use wayland_client::protocol::wl_pointer;
use wayland_client::protocol::wl_seat::WlSeat;
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::QueueHandle;
use wayland_protocols::wp::fractional_scale::v1::client::wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1;
use wayland_protocols::wp::viewporter::client::wp_viewporter::WpViewporter;
use wayland_protocols::xdg::shell::client::xdg_popup::XdgPopup;
use wayland_protocols::xdg::shell::client::xdg_positioner;
use wayland_protocols::xdg::shell::client::xdg_surface::XdgSurface;
use wayland_protocols::xdg::shell::client::xdg_toplevel::XdgToplevel;
use wayland_protocols::xdg::shell::client::xdg_wm_base::XdgWmBase;
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_shell_v1::{self, ZwlrLayerShellV1};
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_surface_v1::{
    self, ZwlrLayerSurfaceV1,
};

use crate::platform::surface::{Surface, SCALE_BASE};
use crate::platform::types::{
    InputMode, Keyboard, Layer, PopupAlign, PopupPlacement, Position, WindowKind, WindowOptions,
};
use crate::platform::wayland::WaylandState;

#[derive(Debug, Clone, Copy)]
pub struct WindowUserData(pub usize);

#[derive(Debug, Clone, Copy, Default)]
struct ScrollAxis {
    distance: f64,
    discrete: Option<f64>,
}

impl ScrollAxis {
    fn take(&mut self) -> f64 {
        // Legacy axis events report distance even when discrete steps are available.
        let steps = self.discrete.unwrap_or(self.distance / 10.0);
        *self = Self::default();
        -steps
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct ScrollFrame {
    vertical: ScrollAxis,
    horizontal: ScrollAxis,
}

impl ScrollFrame {
    fn take(&mut self) -> (f64, f64) {
        (self.horizontal.take(), self.vertical.take())
    }
}

/// Wayland window supporting layer-shell, xdg-popup, and xdg-toplevel surfaces.
pub struct PlatformWindow {
    pub id: usize,
    pub kind: WindowKind,
    pub output: Option<WlOutput>,
    pub scale_num: u32,
    pub surface: Option<Surface>,
    pub layer_surface: Option<ZwlrLayerSurfaceV1>,
    pub xdg_surface: Option<XdgSurface>,
    pub xdg_popup: Option<XdgPopup>,
    pub xdg_toplevel: Option<XdgToplevel>,
    pub requested_width: i32,
    pub requested_height: i32,
    pub width: i32,
    pub height: i32,
    pub mapped: bool,
    pub configured: bool,
    pub closed: bool,
    pub popup_done: bool,
    pub position: Option<Position>,
    scroll: ScrollFrame,
}

impl PlatformWindow {
    pub fn new_layer(
        id: usize,
        compositor: &WlCompositor,
        layer_shell: &ZwlrLayerShellV1,
        viewporter: Option<&WpViewporter>,
        fractional_scale: Option<&WpFractionalScaleManagerV1>,
        output: Option<WlOutput>,
        scale_num: u32,
        options: &WindowOptions,
        qh: &QueueHandle<WaylandState>,
    ) -> Self {
        let surface = Surface::new(id, compositor, viewporter, fractional_scale, scale_num, qh);
        let layer = layer_shell.get_layer_surface(
            surface.wl_surface(),
            output.as_ref(),
            to_protocol_layer(options.layer),
            options.namespace.clone(),
            qh,
            WindowUserData(id),
        );

        let mut win = Self {
            id,
            kind: WindowKind::Layer,
            output,
            scale_num: if scale_num == 0 { SCALE_BASE } else { scale_num },
            surface: Some(surface),
            layer_surface: Some(layer),
            xdg_surface: None,
            xdg_popup: None,
            xdg_toplevel: None,
            requested_width: options.width as i32,
            requested_height: options.height as i32,
            width: 0,
            height: 0,
            mapped: true,
            configured: false,
            closed: false,
            popup_done: false,
            position: None,
            scroll: ScrollFrame::default(),
        };
        win.apply_options(Some(compositor), options, qh);
        win
    }

    pub fn new_toplevel(
        id: usize,
        compositor: &WlCompositor,
        wm_base: &XdgWmBase,
        viewporter: Option<&WpViewporter>,
        fractional_scale: Option<&WpFractionalScaleManagerV1>,
        output: Option<WlOutput>,
        scale_num: u32,
        options: &WindowOptions,
        qh: &QueueHandle<WaylandState>,
    ) -> Self {
        let init_w = if options.width > 0 {
            options.width as i32
        } else {
            960
        };
        let init_h = if options.height > 0 {
            options.height as i32
        } else {
            640
        };
        let surface = Surface::new(id, compositor, viewporter, fractional_scale, scale_num, qh);
        let xdg_surface = wm_base.get_xdg_surface(surface.wl_surface(), qh, WindowUserData(id));
        let toplevel = xdg_surface.get_toplevel(qh, WindowUserData(id));
        toplevel.set_title(options.title.clone());
        toplevel.set_app_id(options.app_id.clone());
        if options.min_width > 0 || options.min_height > 0 {
            toplevel.set_min_size(options.min_width, options.min_height);
        }
        if options.max_width > 0 || options.max_height > 0 {
            toplevel.set_max_size(options.max_width, options.max_height);
        }
        surface.commit();

        Self {
            id,
            kind: WindowKind::Toplevel,
            output,
            scale_num: if scale_num == 0 { SCALE_BASE } else { scale_num },
            surface: Some(surface),
            layer_surface: None,
            xdg_surface: Some(xdg_surface),
            xdg_popup: None,
            xdg_toplevel: Some(toplevel),
            requested_width: init_w,
            requested_height: init_h,
            width: 0,
            height: 0,
            mapped: true,
            configured: false,
            closed: false,
            popup_done: false,
            position: None,
            scroll: ScrollFrame::default(),
        }
    }

    pub fn new_popup(id: usize, scale_num: u32, options: &WindowOptions) -> Result<Self, &'static str> {
        let req_w = options.width as i32;
        let req_h = options.height as i32;
        if req_w <= 0 || req_h <= 0 {
            return Err("invalid popup window size");
        }
        Ok(Self {
            id,
            kind: WindowKind::Popup,
            output: None,
            scale_num: if scale_num == 0 { SCALE_BASE } else { scale_num },
            surface: None,
            layer_surface: None,
            xdg_surface: None,
            xdg_popup: None,
            xdg_toplevel: None,
            requested_width: req_w,
            requested_height: req_h,
            width: 0,
            height: 0,
            mapped: false,
            configured: false,
            closed: false,
            popup_done: false,
            position: None,
            scroll: ScrollFrame::default(),
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn show_popup(
        &mut self,
        parent: &ZwlrLayerSurfaceV1,
        placement: PopupPlacement,
        compositor: &WlCompositor,
        wm_base: &XdgWmBase,
        seat: &WlSeat,
        viewporter: Option<&WpViewporter>,
        fractional_scale: Option<&WpFractionalScaleManagerV1>,
        qh: &QueueHandle<WaylandState>,
    ) -> Result<(), &'static str> {
        if self.kind != WindowKind::Popup || self.xdg_popup.is_some() {
            return Ok(());
        }
        let anchor = placement.anchor;
        if anchor.width <= 0 || anchor.height <= 0 {
            return Err("invalid popup anchor rect");
        }

        let surface = Surface::new(
            self.id,
            compositor,
            viewporter,
            fractional_scale,
            self.scale_num,
            qh,
        );
        let positioner = wm_base.create_positioner(qh, ());
        positioner.set_size(self.requested_width, self.requested_height);
        positioner.set_anchor_rect(anchor.x, anchor.y, anchor.width, anchor.height);
        match placement.alignment {
            PopupAlign::Left => {
                positioner.set_anchor(xdg_positioner::Anchor::BottomLeft);
                positioner.set_gravity(xdg_positioner::Gravity::BottomRight);
            }
            PopupAlign::Right => {
                positioner.set_anchor(xdg_positioner::Anchor::BottomRight);
                positioner.set_gravity(xdg_positioner::Gravity::BottomLeft);
            }
        }
        positioner.set_constraint_adjustment(
            xdg_positioner::ConstraintAdjustment::SlideX
                | xdg_positioner::ConstraintAdjustment::SlideY
                | xdg_positioner::ConstraintAdjustment::FlipX
                | xdg_positioner::ConstraintAdjustment::FlipY,
        );

        let xdg_surface = wm_base.get_xdg_surface(surface.wl_surface(), qh, WindowUserData(self.id));
        let popup = xdg_surface.get_popup(None, &positioner, qh, WindowUserData(self.id));
        positioner.destroy();
        parent.get_popup(&popup);
        if placement.serial != 0 {
            popup.grab(seat, placement.serial);
        }

        self.width = 0;
        self.height = 0;
        self.configured = false;
        self.popup_done = false;
        self.mapped = true;
        surface.commit();

        self.surface = Some(surface);
        self.xdg_surface = Some(xdg_surface);
        self.xdg_popup = Some(popup);
        Ok(())
    }

    pub fn hide_popup(&mut self) {
        if self.kind != WindowKind::Popup {
            return;
        }
        if let Some(popup) = self.xdg_popup.take() {
            popup.destroy();
        }
        if let Some(xdg_surface) = self.xdg_surface.take() {
            xdg_surface.destroy();
        }
        if let Some(surface) = self.surface.take() {
            surface.destroy();
        }
        self.mapped = false;
        self.width = 0;
        self.height = 0;
        self.configured = false;
        self.popup_done = false;
        self.position = None;
        self.scroll = ScrollFrame::default();
    }

    pub fn apply_options(
        &mut self,
        compositor: Option<&WlCompositor>,
        options: &WindowOptions,
        qh: &QueueHandle<WaylandState>,
    ) {
        match self.kind {
            WindowKind::Popup => {
                if options.width > 0 {
                    self.requested_width = options.width as i32;
                }
                if options.height > 0 {
                    self.requested_height = options.height as i32;
                }
            }
            WindowKind::Toplevel => {
                if let Some(toplevel) = &self.xdg_toplevel {
                    toplevel.set_title(options.title.clone());
                    toplevel.set_min_size(options.min_width, options.min_height);
                    toplevel.set_max_size(options.max_width, options.max_height);
                }
                if let Some(surface) = &self.surface {
                    surface.commit();
                }
            }
            WindowKind::Layer => {
                let Some(layer) = &self.layer_surface else {
                    return;
                };
                self.requested_width = options.width as i32;
                self.requested_height = options.height as i32;

                let mut anchor = zwlr_layer_surface_v1::Anchor::empty();
                if options.anchor.top {
                    anchor |= zwlr_layer_surface_v1::Anchor::Top;
                }
                if options.anchor.bottom {
                    anchor |= zwlr_layer_surface_v1::Anchor::Bottom;
                }
                if options.anchor.left {
                    anchor |= zwlr_layer_surface_v1::Anchor::Left;
                }
                if options.anchor.right {
                    anchor |= zwlr_layer_surface_v1::Anchor::Right;
                }
                layer.set_anchor(anchor);
                layer.set_size(options.width, options.height);
                layer.set_margin(
                    options.margins.top,
                    options.margins.right,
                    options.margins.bottom,
                    options.margins.left,
                );
                layer.set_exclusive_zone(options.exclusive_zone);
                layer.set_keyboard_interactivity(match options.keyboard {
                    Keyboard::None => zwlr_layer_surface_v1::KeyboardInteractivity::None,
                    Keyboard::OnDemand => zwlr_layer_surface_v1::KeyboardInteractivity::OnDemand,
                    Keyboard::Exclusive => zwlr_layer_surface_v1::KeyboardInteractivity::Exclusive,
                });
                self.set_input(compositor, options.input, qh);
                if let Some(surface) = &self.surface {
                    surface.commit();
                }
            }
        }
    }

    pub fn set_input(
        &self,
        compositor: Option<&WlCompositor>,
        input: InputMode,
        qh: &QueueHandle<WaylandState>,
    ) {
        let Some(surface) = &self.surface else {
            return;
        };
        match input {
            InputMode::Full => surface.wl_surface().set_input_region(None),
            InputMode::None => {
                let Some(compositor) = compositor else {
                    return;
                };
                let region = compositor.create_region(qh, ());
                surface.wl_surface().set_input_region(Some(&region));
                region.destroy();
            }
        }
    }

    pub fn start_move(&self, seat: Option<&WlSeat>, serial: u32) {
        if self.kind != WindowKind::Toplevel || serial == 0 {
            return;
        }
        if let (Some(toplevel), Some(seat)) = (&self.xdg_toplevel, seat) {
            toplevel._move(seat, serial);
        }
    }

    pub fn raw_surface_ptr(&self) -> *mut c_void {
        self.surface
            .as_ref()
            .map(Surface::raw_surface_ptr)
            .unwrap_or(std::ptr::null_mut())
    }

    pub fn wl_surface(&self) -> Option<&WlSurface> {
        self.surface.as_ref().map(Surface::wl_surface)
    }

    pub fn scale_factor(&self) -> f64 {
        self.surface
            .as_ref()
            .map(Surface::scale_factor)
            .unwrap_or_else(|| f64::from(self.scale_num) / f64::from(SCALE_BASE))
    }

    pub fn set_viewport_destination(&self, width: i32, height: i32) {
        if let Some(surface) = &self.surface {
            surface.set_viewport_destination(width, height);
        }
    }

    pub fn request_frame(&mut self, qh: &QueueHandle<WaylandState>) {
        let id = self.id;
        if let Some(surface) = &mut self.surface {
            surface.request_frame(id, qh);
        }
    }

    pub fn set_dirty(&mut self, dirty: bool) {
        if let Some(surface) = &mut self.surface {
            surface.dirty = dirty;
        }
    }

    pub fn is_dirty(&self) -> bool {
        self.surface.as_ref().is_some_and(|s| s.dirty)
    }

    pub fn set_pointer_position(&mut self, position: Option<Position>) {
        self.position = position;
        if position.is_none() {
            self.scroll = ScrollFrame::default();
        }
    }

    pub fn pointer_axis(&mut self, axis: wl_pointer::Axis, value: f64, discrete: Option<i32>) {
        let target = match axis {
            wl_pointer::Axis::VerticalScroll => &mut self.scroll.vertical,
            wl_pointer::Axis::HorizontalScroll => &mut self.scroll.horizontal,
            _ => return,
        };
        target.distance += value;
        if let Some(steps) = discrete {
            target.discrete = Some(target.discrete.unwrap_or(0.0) + f64::from(steps));
        }
    }

    pub fn take_scroll_delta(&mut self) -> (f64, f64) {
        self.scroll.take()
    }

    pub fn destroy(&mut self) {
        if self.kind == WindowKind::Popup {
            self.hide_popup();
            return;
        }
        if let Some(toplevel) = self.xdg_toplevel.take() {
            toplevel.destroy();
        }
        if let Some(xdg_surface) = self.xdg_surface.take() {
            xdg_surface.destroy();
        }
        if let Some(layer) = self.layer_surface.take() {
            layer.destroy();
        }
        if let Some(surface) = self.surface.take() {
            surface.destroy();
        }
        self.mapped = false;
        self.configured = false;
    }
}

fn to_protocol_layer(layer: Layer) -> zwlr_layer_shell_v1::Layer {
    match layer {
        Layer::Background => zwlr_layer_shell_v1::Layer::Background,
        Layer::Bottom => zwlr_layer_shell_v1::Layer::Bottom,
        Layer::Top => zwlr_layer_shell_v1::Layer::Top,
        Layer::Overlay => zwlr_layer_shell_v1::Layer::Overlay,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wheel_frames_use_discrete_steps_once_and_preserve_touchpad_distance() {
        let mut scroll = ScrollAxis {
            distance: 15.0,
            discrete: Some(2.0),
        };
        assert_eq!(scroll.take(), -2.0);
        assert_eq!(scroll.take(), 0.0);
        scroll.distance = -2.5;
        assert_eq!(scroll.take(), 0.25);
    }
}
