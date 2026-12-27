//! Wayland surface wrapper with fractional scaling, viewporter, and frame callbacks.

use std::ffi::c_void;

use hati_core::WindowId;
use wayland_client::protocol::wl_callback::WlCallback;
use wayland_client::protocol::wl_compositor::WlCompositor;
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

#[derive(Debug, Clone, Copy)]
pub(crate) struct FrameCallbackData {
    pub window_id: WindowId,
}

/// GPU-backed Wayland surface with optional fractional scale and viewport state.
pub struct Surface {
    surface: WlSurface,
    viewport: Option<WpViewport>,
    viewport_size: Option<(i32, i32)>,
    fscale: Option<WpFractionalScaleV1>,
    frame_cb: Option<WlCallback>,
    pub scale_num: u32,
    destroyed: bool,
}

impl Surface {
    pub(crate) fn new(
        window_id: WindowId,
        compositor: &WlCompositor,
        viewporter: Option<&WpViewporter>,
        fractional_scale: Option<&WpFractionalScaleManagerV1>,
        initial_scale_num: u32,
        qh: &QueueHandle<WaylandState>,
    ) -> Self {
        let surface = compositor.create_surface(qh, ());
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
            frame_cb: None,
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

    pub(crate) fn request_frame(&mut self, window_id: WindowId, qh: &QueueHandle<WaylandState>) {
        if self.frame_cb.is_some() {
            return;
        }
        let cb = self.surface.frame(qh, FrameCallbackData { window_id });
        self.frame_cb = Some(cb);
    }

    pub(crate) fn clear_frame_callback(&mut self) {
        self.frame_cb = None;
    }

    pub fn cancel_frame(&mut self) {
        // wl_callback has no destroy request; dropping clears pending state and stale
        // done events are rejected via proxy id comparison.
        self.frame_cb.take();
    }

    pub(crate) fn matches_frame_callback(&self, cb: &WlCallback) -> bool {
        self.frame_cb.as_ref().is_some_and(|h| h.id() == cb.id())
    }

    pub(crate) fn matches_fractional_scale(&self, fscale: &WpFractionalScaleV1) -> bool {
        self.fscale.as_ref().is_some_and(|h| h.id() == fscale.id())
    }

    pub fn has_pending_frame(&self) -> bool {
        self.frame_cb.is_some()
    }

    pub fn commit(&self) {
        self.surface.commit();
    }

    fn destroy_inner(&mut self) {
        if self.destroyed {
            return;
        }
        self.destroyed = true;
        // Destroy attached extensions before wl_surface to satisfy protocol order.
        self.frame_cb.take();
        if let Some(fs) = self.fscale.take() {
            fs.destroy();
        }
        if let Some(vp) = self.viewport.take() {
            vp.destroy();
        }
        self.surface.destroy();
    }

    pub fn destroy(mut self) {
        self.destroy_inner();
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        self.destroy_inner();
    }
}
