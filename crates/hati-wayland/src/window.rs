//! Wayland window abstraction supporting layer-shell, xdg-toplevel, and xdg-popup roles.

use std::ffi::c_void;

use hati_core::{Position, WindowId};
use wayland_client::QueueHandle;
use wayland_client::protocol::wl_compositor::WlCompositor;
use wayland_client::protocol::wl_output::WlOutput;
use wayland_client::protocol::wl_pointer;
use wayland_client::protocol::wl_seat::WlSeat;
use wayland_client::protocol::wl_surface::WlSurface;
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

use crate::surface::{SCALE_BASE, Surface};
use crate::types::{
    InputMode, InputRect, Keyboard, Layer, PopupAlign, PopupPlacement, WindowKind, WindowOptions,
};
use crate::wayland::WaylandState;

#[derive(Debug, Clone, Copy)]
pub(crate) struct WindowUserData(pub WindowId);

#[derive(Debug, Clone, Copy, Default)]
struct ScrollAxis {
    distance: f64,
    discrete: Option<f64>,
}

impl ScrollAxis {
    fn take(&mut self) -> f64 {
        // Legacy axis events report distance even when discrete wheel steps are available.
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

pub(crate) struct SurfaceEnv<'a> {
    pub compositor: &'a WlCompositor,
    pub viewporter: Option<&'a WpViewporter>,
    pub fractional_scale: Option<&'a WpFractionalScaleManagerV1>,
    pub qh: &'a QueueHandle<WaylandState>,
}

/// Active Wayland role objects owned by a [`PlatformWindow`].
pub enum WindowRole {
    Layer {
        layer_surface: Option<ZwlrLayerSurfaceV1>,
    },
    Toplevel {
        xdg_surface: Option<XdgSurface>,
        xdg_toplevel: Option<XdgToplevel>,
    },
    Popup {
        xdg_surface: Option<XdgSurface>,
        xdg_popup: Option<XdgPopup>,
    },
}

impl WindowRole {
    pub fn kind(&self) -> WindowKind {
        match self {
            Self::Layer { .. } => WindowKind::Layer,
            Self::Toplevel { .. } => WindowKind::Toplevel,
            Self::Popup { .. } => WindowKind::Popup,
        }
    }

    fn destroy(&mut self) {
        match self {
            Self::Layer { layer_surface } => {
                if let Some(layer) = layer_surface.take() {
                    layer.destroy();
                }
            }
            Self::Toplevel {
                xdg_surface,
                xdg_toplevel,
            } => {
                if let Some(toplevel) = xdg_toplevel.take() {
                    toplevel.destroy();
                }
                if let Some(xdg) = xdg_surface.take() {
                    xdg.destroy();
                }
            }
            Self::Popup {
                xdg_surface,
                xdg_popup,
            } => {
                if let Some(popup) = xdg_popup.take() {
                    popup.destroy();
                }
                if let Some(xdg) = xdg_surface.take() {
                    xdg.destroy();
                }
            }
        }
    }
}

/// Wayland window supporting layer-shell, xdg-popup, and xdg-toplevel surfaces.
pub struct PlatformWindow {
    pub id: WindowId,
    pub role: WindowRole,
    pub output: Option<WlOutput>,
    pub scale_num: u32,
    pub surface: Option<Surface>,
    pub requested_width: i32,
    pub requested_height: i32,
    pub width: i32,
    pub height: i32,
    pub mapped: bool,
    pub configured: bool,
    pub position: Option<Position>,
    scroll: ScrollFrame,
}

impl PlatformWindow {
    pub(crate) fn new_layer(
        id: WindowId,
        env: &SurfaceEnv<'_>,
        layer_shell: &ZwlrLayerShellV1,
        output: Option<WlOutput>,
        scale_num: u32,
        options: &WindowOptions,
    ) -> Self {
        let surface = Surface::new(
            id,
            env.compositor,
            env.viewporter,
            env.fractional_scale,
            scale_num,
            env.qh,
        );
        let layer = layer_shell.get_layer_surface(
            surface.wl_surface(),
            output.as_ref(),
            to_protocol_layer(options.layer),
            options.namespace.clone(),
            env.qh,
            WindowUserData(id),
        );

        let mut win = Self {
            id,
            role: WindowRole::Layer {
                layer_surface: Some(layer),
            },
            output,
            scale_num: normalize_scale(scale_num),
            surface: Some(surface),
            requested_width: i32::try_from(options.width).unwrap_or(i32::MAX),
            requested_height: i32::try_from(options.height).unwrap_or(i32::MAX),
            width: 0,
            height: 0,
            mapped: true,
            configured: false,
            position: None,
            scroll: ScrollFrame::default(),
        };
        win.apply_options(Some(env.compositor), options, env.qh);
        win
    }

    pub(crate) fn new_toplevel(
        id: WindowId,
        env: &SurfaceEnv<'_>,
        wm_base: &XdgWmBase,
        output: Option<WlOutput>,
        scale_num: u32,
        options: &WindowOptions,
    ) -> Self {
        let init_w = i32::try_from(options.width)
            .ok()
            .filter(|&w| w > 0)
            .unwrap_or(960);
        let init_h = i32::try_from(options.height)
            .ok()
            .filter(|&h| h > 0)
            .unwrap_or(640);
        let surface = Surface::new(
            id,
            env.compositor,
            env.viewporter,
            env.fractional_scale,
            scale_num,
            env.qh,
        );
        let xdg_surface = wm_base.get_xdg_surface(surface.wl_surface(), env.qh, WindowUserData(id));
        let toplevel = xdg_surface.get_toplevel(env.qh, WindowUserData(id));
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
            role: WindowRole::Toplevel {
                xdg_surface: Some(xdg_surface),
                xdg_toplevel: Some(toplevel),
            },
            output,
            scale_num: normalize_scale(scale_num),
            surface: Some(surface),
            requested_width: init_w,
            requested_height: init_h,
            width: 0,
            height: 0,
            mapped: true,
            configured: false,
            position: None,
            scroll: ScrollFrame::default(),
        }
    }

    pub(crate) fn new_popup(
        id: WindowId,
        scale_num: u32,
        options: &WindowOptions,
    ) -> Result<Self, &'static str> {
        let Ok(req_w) = i32::try_from(options.width) else {
            return Err("invalid popup window size");
        };
        let Ok(req_h) = i32::try_from(options.height) else {
            return Err("invalid popup window size");
        };
        if req_w <= 0 || req_h <= 0 {
            return Err("invalid popup window size");
        }
        Ok(Self {
            id,
            role: WindowRole::Popup {
                xdg_surface: None,
                xdg_popup: None,
            },
            output: None,
            scale_num: normalize_scale(scale_num),
            surface: None,
            requested_width: req_w,
            requested_height: req_h,
            width: 0,
            height: 0,
            mapped: false,
            configured: false,
            position: None,
            scroll: ScrollFrame::default(),
        })
    }

    pub fn kind(&self) -> WindowKind {
        self.role.kind()
    }

    pub fn is_popup(&self) -> bool {
        matches!(self.role, WindowRole::Popup { .. })
    }

    pub fn layer_surface(&self) -> Option<&ZwlrLayerSurfaceV1> {
        match &self.role {
            WindowRole::Layer { layer_surface } => layer_surface.as_ref(),
            _ => None,
        }
    }

    pub fn xdg_surface(&self) -> Option<&XdgSurface> {
        match &self.role {
            WindowRole::Toplevel { xdg_surface, .. } | WindowRole::Popup { xdg_surface, .. } => {
                xdg_surface.as_ref()
            }
            WindowRole::Layer { .. } => None,
        }
    }

    pub fn xdg_toplevel(&self) -> Option<&XdgToplevel> {
        match &self.role {
            WindowRole::Toplevel { xdg_toplevel, .. } => xdg_toplevel.as_ref(),
            _ => None,
        }
    }

    pub fn xdg_popup(&self) -> Option<&XdgPopup> {
        match &self.role {
            WindowRole::Popup { xdg_popup, .. } => xdg_popup.as_ref(),
            _ => None,
        }
    }

    pub(crate) fn show_popup(
        &mut self,
        parent: &ZwlrLayerSurfaceV1,
        placement: PopupPlacement,
        env: &SurfaceEnv<'_>,
        wm_base: &XdgWmBase,
        seat: &WlSeat,
    ) -> Result<(), &'static str> {
        let WindowRole::Popup {
            xdg_surface: slot_xdg,
            xdg_popup: slot_popup,
        } = &mut self.role
        else {
            return Ok(());
        };
        if slot_popup.is_some() {
            return Ok(());
        }
        let anchor = placement.anchor;
        if anchor.width <= 0 || anchor.height <= 0 {
            return Err("invalid popup anchor rect");
        }

        let surface = Surface::new(
            self.id,
            env.compositor,
            env.viewporter,
            env.fractional_scale,
            self.scale_num,
            env.qh,
        );
        let positioner = wm_base.create_positioner(env.qh, ());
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

        let xdg_surface =
            wm_base.get_xdg_surface(surface.wl_surface(), env.qh, WindowUserData(self.id));
        let popup = xdg_surface.get_popup(None, &positioner, env.qh, WindowUserData(self.id));
        positioner.destroy();
        parent.get_popup(&popup);
        if placement.serial != 0 {
            popup.grab(seat, placement.serial);
        }

        self.width = 0;
        self.height = 0;
        self.configured = false;
        self.mapped = true;
        surface.commit();

        self.surface = Some(surface);
        *slot_xdg = Some(xdg_surface);
        *slot_popup = Some(popup);
        Ok(())
    }

    pub fn hide_popup(&mut self) {
        if !self.is_popup() {
            return;
        }
        self.role.destroy();
        if let Some(surface) = self.surface.take() {
            surface.destroy();
        }
        self.mapped = false;
        self.width = 0;
        self.height = 0;
        self.configured = false;
        self.position = None;
        self.scroll = ScrollFrame::default();
    }

    pub(crate) fn apply_options(
        &mut self,
        compositor: Option<&WlCompositor>,
        options: &WindowOptions,
        qh: &QueueHandle<WaylandState>,
    ) {
        match &self.role {
            WindowRole::Popup { .. } => {
                if let Ok(w) = i32::try_from(options.width)
                    && w > 0
                {
                    self.requested_width = w;
                }
                if let Ok(h) = i32::try_from(options.height)
                    && h > 0
                {
                    self.requested_height = h;
                }
            }
            WindowRole::Toplevel { xdg_toplevel, .. } => {
                if let Some(toplevel) = xdg_toplevel {
                    toplevel.set_title(options.title.clone());
                    toplevel.set_min_size(options.min_width, options.min_height);
                    toplevel.set_max_size(options.max_width, options.max_height);
                }
                if let Some(surface) = &self.surface {
                    surface.commit();
                }
            }
            WindowRole::Layer { layer_surface } => {
                let Some(layer) = layer_surface.clone() else {
                    return;
                };
                self.requested_width = i32::try_from(options.width).unwrap_or(i32::MAX);
                self.requested_height = i32::try_from(options.height).unwrap_or(i32::MAX);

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
                self.set_input(
                    compositor,
                    options.input,
                    options.input_region.as_deref(),
                    qh,
                );
                if let Some(surface) = &self.surface {
                    surface.commit();
                }
            }
        }
    }

    pub(crate) fn set_input(
        &self,
        compositor: Option<&WlCompositor>,
        input: InputMode,
        rects: Option<&[InputRect]>,
        qh: &QueueHandle<WaylandState>,
    ) {
        let Some(surface) = &self.surface else {
            return;
        };
        match (input, rects) {
            (_, Some(rects)) => {
                let Some(compositor) = compositor else {
                    return;
                };
                let region = compositor.create_region(qh, ());
                for rect in rects {
                    if rect.w > 0 && rect.h > 0 {
                        region.add(rect.x, rect.y, rect.w, rect.h);
                    }
                }
                surface.wl_surface().set_input_region(Some(&region));
                region.destroy();
            }
            (InputMode::Full, None) => surface.wl_surface().set_input_region(None),
            (InputMode::None, None) => {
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
        if serial == 0 {
            return;
        }
        if let (Some(toplevel), Some(seat)) = (self.xdg_toplevel(), seat) {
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

    pub fn effective_scale_num(&self) -> u32 {
        self.surface
            .as_ref()
            .map(Surface::effective_scale_num)
            .unwrap_or_else(|| normalize_scale(self.scale_num))
    }

    pub fn scale_factor(&self) -> f64 {
        f64::from(self.effective_scale_num()) / f64::from(SCALE_BASE)
    }

    pub fn set_viewport_destination(&mut self, width: i32, height: i32) {
        if let Some(surface) = &mut self.surface {
            surface.set_viewport_destination(width, height);
        }
    }

    pub(crate) fn request_frame(&mut self, qh: &QueueHandle<WaylandState>) {
        let id = self.id;
        if let Some(surface) = &mut self.surface {
            surface.request_frame(id, qh);
        }
    }

    pub fn cancel_frame(&mut self) {
        if let Some(surface) = &mut self.surface {
            surface.cancel_frame();
        }
    }

    pub(crate) fn set_pointer_position(&mut self, position: Option<Position>) {
        self.position = position;
        if position.is_none() {
            self.scroll = ScrollFrame::default();
        }
    }

    pub(crate) fn pointer_axis(
        &mut self,
        axis: wl_pointer::Axis,
        value: f64,
        discrete: Option<i32>,
    ) {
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

    pub(crate) fn take_scroll_delta(&mut self) -> (f64, f64) {
        self.scroll.take()
    }

    pub fn destroy(&mut self) {
        if self.is_popup() {
            self.hide_popup();
            return;
        }
        // Destroy role objects before wl_surface.
        self.role.destroy();
        if let Some(surface) = self.surface.take() {
            surface.destroy();
        }
        self.mapped = false;
        self.configured = false;
    }
}

impl Drop for PlatformWindow {
    fn drop(&mut self) {
        self.destroy();
    }
}

fn normalize_scale(scale_num: u32) -> u32 {
    if scale_num == 0 {
        SCALE_BASE
    } else {
        scale_num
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
