//! Wayland window abstraction supporting layer-shell, xdg-toplevel, and xdg-popup roles
//! backed by `smithay-client-toolkit`.

use std::ffi::c_void;

use hati_core::{Position, WindowId};
use smithay_client_toolkit::compositor::{CompositorState, Region};
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shell::wlr_layer::{
    Anchor, KeyboardInteractivity, Layer as SctkLayer, LayerShell, LayerSurface,
};
use smithay_client_toolkit::shell::xdg::XdgShell;
use smithay_client_toolkit::shell::xdg::popup::Popup;
use smithay_client_toolkit::shell::xdg::window::{Window, WindowDecorations};
use wayland_client::QueueHandle;
use wayland_client::protocol::wl_output::WlOutput;
use wayland_client::protocol::wl_seat::WlSeat;
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_protocols::wp::fractional_scale::v1::client::wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1;
use wayland_protocols::wp::viewporter::client::wp_viewporter::WpViewporter;
use wayland_protocols::xdg::shell::client::xdg_positioner;

use crate::surface::{SCALE_BASE, Surface};
use crate::types::{
    InputMode, InputRect, Keyboard, Layer, PopupAlign, PopupPlacement, WindowKind, WindowOptions,
};
use crate::wayland::WaylandState;

pub(crate) struct SurfaceEnv<'a> {
    pub compositor: &'a CompositorState,
    pub viewporter: Option<&'a WpViewporter>,
    pub fractional_scale: Option<&'a WpFractionalScaleManagerV1>,
    pub qh: &'a QueueHandle<WaylandState>,
}

/// Active SCTK role objects owned by a [`PlatformWindow`].
pub enum WindowRole {
    Layer { layer_surface: Option<LayerSurface> },
    Toplevel { window: Option<Window> },
    Popup { popup: Option<Popup> },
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
                layer_surface.take();
            }
            Self::Toplevel { window } => {
                window.take();
            }
            Self::Popup { popup } => {
                popup.take();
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
}

impl PlatformWindow {
    pub(crate) fn new_layer(
        id: WindowId,
        env: &SurfaceEnv<'_>,
        layer_shell: &LayerShell,
        output: Option<WlOutput>,
        scale_num: u32,
        options: &WindowOptions,
    ) -> Self {
        let wl_surface = env.compositor.create_surface(env.qh);
        let surface = Surface::from_wl_surface(
            id,
            wl_surface.clone(),
            env.viewporter,
            env.fractional_scale,
            scale_num,
            env.qh,
        );
        let layer = layer_shell.create_layer_surface(
            env.qh,
            wl_surface,
            to_sctk_layer(options.layer),
            Some(options.namespace.clone()),
            output.as_ref(),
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
        };
        win.apply_options(Some(env.compositor), options);
        win
    }

    pub(crate) fn new_toplevel(
        id: WindowId,
        env: &SurfaceEnv<'_>,
        xdg_shell: &XdgShell,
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
        let wl_surface = env.compositor.create_surface(env.qh);
        let surface = Surface::from_wl_surface(
            id,
            wl_surface.clone(),
            env.viewporter,
            env.fractional_scale,
            scale_num,
            env.qh,
        );
        let window = xdg_shell.create_window(wl_surface, WindowDecorations::None, env.qh);
        window.set_title(options.title.clone());
        window.set_app_id(options.app_id.clone());
        if options.min_width > 0 || options.min_height > 0 {
            window.set_min_size(Some((
                u32::try_from(options.min_width.max(0)).unwrap_or(0),
                u32::try_from(options.min_height.max(0)).unwrap_or(0),
            )));
        }
        if options.max_width > 0 || options.max_height > 0 {
            window.set_max_size(Some((
                u32::try_from(options.max_width.max(0)).unwrap_or(0),
                u32::try_from(options.max_height.max(0)).unwrap_or(0),
            )));
        }
        window.commit();

        Self {
            id,
            role: WindowRole::Toplevel {
                window: Some(window),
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
            role: WindowRole::Popup { popup: None },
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
        })
    }

    pub fn kind(&self) -> WindowKind {
        self.role.kind()
    }

    pub fn is_popup(&self) -> bool {
        matches!(self.role, WindowRole::Popup { .. })
    }

    pub fn layer_surface(&self) -> Option<&LayerSurface> {
        match &self.role {
            WindowRole::Layer { layer_surface } => layer_surface.as_ref(),
            _ => None,
        }
    }

    pub fn xdg_window(&self) -> Option<&Window> {
        match &self.role {
            WindowRole::Toplevel { window } => window.as_ref(),
            _ => None,
        }
    }

    pub fn xdg_popup(&self) -> Option<&Popup> {
        match &self.role {
            WindowRole::Popup { popup } => popup.as_ref(),
            _ => None,
        }
    }

    pub(crate) fn show_popup(
        &mut self,
        parent: &LayerSurface,
        placement: PopupPlacement,
        env: &SurfaceEnv<'_>,
        xdg_shell: &XdgShell,
        seat: &WlSeat,
    ) -> Result<(), &'static str> {
        let WindowRole::Popup { popup: slot_popup } = &mut self.role else {
            return Ok(());
        };
        if slot_popup.is_some() {
            return Ok(());
        }
        let anchor = placement.anchor;
        if anchor.width <= 0 || anchor.height <= 0 {
            return Err("invalid popup anchor rect");
        }

        let wl_surface = env.compositor.create_surface(env.qh);
        let surface = Surface::from_wl_surface(
            self.id,
            wl_surface.clone(),
            env.viewporter,
            env.fractional_scale,
            self.scale_num,
            env.qh,
        );
        let positioner = xdg_shell.xdg_wm_base().create_positioner(env.qh, ());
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

        let popup = Popup::from_surface(None, &positioner, env.qh, wl_surface, xdg_shell)
            .map_err(|_| "failed to create xdg popup")?;
        positioner.destroy();
        parent.get_popup(popup.xdg_popup());
        if placement.serial != 0 {
            popup.xdg_popup().grab(seat, placement.serial);
        }

        self.width = 0;
        self.height = 0;
        self.configured = false;
        self.mapped = true;
        popup.wl_surface().commit();

        self.surface = Some(surface);
        *slot_popup = Some(popup);
        Ok(())
    }

    pub fn hide_popup(&mut self) {
        if !self.is_popup() {
            return;
        }
        if let Some(surface) = self.surface.take() {
            surface.destroy();
        }
        self.role.destroy();
        self.mapped = false;
        self.width = 0;
        self.height = 0;
        self.configured = false;
        self.position = None;
    }

    pub(crate) fn apply_options(
        &mut self,
        compositor: Option<&CompositorState>,
        options: &WindowOptions,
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
            WindowRole::Toplevel { window } => {
                if let Some(window) = window {
                    window.set_title(options.title.clone());
                    window.set_min_size(Some((
                        u32::try_from(options.min_width.max(0)).unwrap_or(0),
                        u32::try_from(options.min_height.max(0)).unwrap_or(0),
                    )));
                    window.set_max_size(Some((
                        u32::try_from(options.max_width.max(0)).unwrap_or(0),
                        u32::try_from(options.max_height.max(0)).unwrap_or(0),
                    )));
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

                let mut anchor = Anchor::empty();
                if options.anchor.top {
                    anchor |= Anchor::TOP;
                }
                if options.anchor.bottom {
                    anchor |= Anchor::BOTTOM;
                }
                if options.anchor.left {
                    anchor |= Anchor::LEFT;
                }
                if options.anchor.right {
                    anchor |= Anchor::RIGHT;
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
                    Keyboard::None => KeyboardInteractivity::None,
                    Keyboard::OnDemand => KeyboardInteractivity::OnDemand,
                    Keyboard::Exclusive => KeyboardInteractivity::Exclusive,
                });
                self.set_input(compositor, options.input, options.input_region.as_deref());
                layer.commit();
            }
        }
    }

    pub(crate) fn set_input(
        &self,
        compositor: Option<&CompositorState>,
        input: InputMode,
        rects: Option<&[InputRect]>,
    ) {
        let Some(surface) = &self.surface else {
            return;
        };
        match (input, rects) {
            (_, Some(rects)) => {
                let Some(compositor) = compositor else {
                    return;
                };
                let Ok(region) = Region::new(compositor) else {
                    return;
                };
                for rect in rects {
                    if rect.w > 0 && rect.h > 0 {
                        region.add(rect.x, rect.y, rect.w, rect.h);
                    }
                }
                surface
                    .wl_surface()
                    .set_input_region(Some(region.wl_region()));
            }
            (InputMode::Full, None) => surface.wl_surface().set_input_region(None),
            (InputMode::None, None) => {
                let Some(compositor) = compositor else {
                    return;
                };
                let Ok(region) = Region::new(compositor) else {
                    return;
                };
                surface
                    .wl_surface()
                    .set_input_region(Some(region.wl_region()));
            }
        }
    }

    pub fn start_move(&self, seat: Option<&WlSeat>, serial: u32) {
        if serial == 0 {
            return;
        }
        if let (Some(window), Some(seat)) = (self.xdg_window(), seat) {
            window.move_(seat, serial);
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
        if let Some(surface) = &mut self.surface {
            surface.request_frame(qh);
        }
    }

    pub fn cancel_frame(&mut self) {
        if let Some(surface) = &mut self.surface {
            surface.cancel_frame();
        }
    }

    pub(crate) fn set_pointer_position(&mut self, position: Option<Position>) {
        self.position = position;
    }

    pub fn destroy(&mut self) {
        if self.is_popup() {
            self.hide_popup();
            return;
        }
        // Destroy attached extensions before role/wl_surface teardown.
        if let Some(surface) = self.surface.take() {
            surface.destroy();
        }
        self.role.destroy();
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

fn to_sctk_layer(layer: Layer) -> SctkLayer {
    match layer {
        Layer::Background => SctkLayer::Background,
        Layer::Bottom => SctkLayer::Bottom,
        Layer::Top => SctkLayer::Top,
        Layer::Overlay => SctkLayer::Overlay,
    }
}
