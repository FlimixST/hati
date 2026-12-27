//! Wayland surface wrapper with fractional scaling, viewporter, and frame callbacks.

use std::ffi::c_void;

use hati_core::WindowId;
use smithay_client_toolkit::compositor::FrameCallbackData;
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::{Proxy, QueueHandle};
use wayland_protocols::wp::fractional_scale::v1::client::wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1;
use wayland_protocols::wp::fractional_scale::v1::client::wp_fractional_scale_v1::WpFractionalScaleV1;
use wayland_protocols::wp::viewporter::client::wp_viewport::WpViewport;
use wayland_protocols::wp::viewporter::client::wp_viewporter::WpViewporter;

use crate::wayland::WaylandState;

/// Denominator used by `wp_fractional_scale_v1` (120 == 1.0x).
pub const SCALE_BASE: u32 = 120;

#[derive(Debug, Clone, Copy)]
pub(crate) struct SurfaceScaleData {
    pub window_id: WindowId,
}

/// GPU-backed Wayland surface metadata with optional fractional scale and viewport state.
///
/// The underlying `wl_surface` lifetime is owned by the SCTK shell role (`LayerSurface`,
/// `Window`, or `Popup`); this wrapper destroys attached `wp_fractional_scale_v1` and
/// `wp_viewport` extensions before the role drops the surface.
pub struct Surface {
    surface: WlSurface,
    viewport: Option<WpViewport>,
    viewport_size: Option<(i32, i32)>,
    fscale: Option<WpFractionalScaleV1>,
    pending_frame: bool,
    pub scale_num: u32,
    destroyed: bool,
}

impl Surface {
    pub(crate) fn from_wl_surface(
        window_id: WindowId,
        surface: WlSurface,
        viewporter: Option<&WpViewporter>,
        fractional_scale: Option<&WpFractionalScaleManagerV1>,
        initial_scale_num: u32,
        qh: &QueueHandle<WaylandState>,
    ) -> Self {
        let (viewport, fscale) = match (viewporter, fractional_scale) {
            (Some(vp), Some(fs)) => {
                let viewport = vp.get_viewport(&surface, qh, ());
                let scale = fs.get_fractional_scale(&surface, qh, SurfaceScaleData { window_id });
                (Some(viewport), Some(scale))
            }
            _ => (None, None),
        };

        Self {
            surface,
            viewport,
            viewport_size: None,
            fscale,
            pending_frame: false,
            scale_num: if initial_scale_num == 0 {
                SCALE_BASE
            } else {
                initial_scale_num
            },
            destroyed: false,
        }
    }

    pub fn wl_surface(&self) -> &WlSurface {
        &self.surface
    }

    /// Returns the native `wl_surface*` pointer via `wayland-client/system`.
    pub fn raw_surface_ptr(&self) -> *mut c_void {
        self.surface.id().as_ptr().cast()
    }

    pub fn effective_scale_num(&self) -> u32 {
        if self.viewport.is_none() || self.scale_num == 0 {
            return SCALE_BASE;
        }
        self.scale_num
    }

    pub fn scale_factor(&self) -> f64 {
        f64::from(self.effective_scale_num()) / f64::from(SCALE_BASE)
    }

    pub fn has_viewport(&self) -> bool {
        self.viewport.is_some()
    }

    pub fn set_viewport_destination(&mut self, width: i32, height: i32) {
        if let Some(vp) = &self.viewport
            && width > 0
            && height > 0
            && self.viewport_size != Some((width, height))
        {
            vp.set_destination(width, height);
            self.viewport_size = Some((width, height));
        }
    }

    pub(crate) fn request_frame(&mut self, qh: &QueueHandle<WaylandState>) {
        if self.pending_frame {
            return;
        }
        self.surface
            .frame(qh, FrameCallbackData(self.surface.clone()));
        self.pending_frame = true;
    }

    pub(crate) fn clear_frame_callback(&mut self) {
        self.pending_frame = false;
    }

    pub fn cancel_frame(&mut self) {
        self.pending_frame = false;
    }

    pub(crate) fn matches_fractional_scale(&self, fscale: &WpFractionalScaleV1) -> bool {
        self.fscale.as_ref().is_some_and(|h| h.id() == fscale.id())
    }

    pub fn has_pending_frame(&self) -> bool {
        self.pending_frame
    }

    pub fn commit(&self) {
        self.surface.commit();
    }

    fn destroy_extensions(&mut self) {
        if self.destroyed {
            return;
        }
        self.destroyed = true;
        self.pending_frame = false;
        if let Some(fs) = self.fscale.take() {
            fs.destroy();
        }
        if let Some(vp) = self.viewport.take() {
            vp.destroy();
        }
    }

    pub fn destroy(mut self) {
        self.destroy_extensions();
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        self.destroy_extensions();
    }
}
