use std::ffi::c_void;

use wayland_client::protocol::wl_callback::WlCallback;
use wayland_client::protocol::wl_compositor::WlCompositor;
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::{Proxy, QueueHandle};
use wayland_protocols::wp::fractional_scale::v1::client::wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1;
use wayland_protocols::wp::fractional_scale::v1::client::wp_fractional_scale_v1::WpFractionalScaleV1;
use wayland_protocols::wp::viewporter::client::wp_viewport::WpViewport;
use wayland_protocols::wp::viewporter::client::wp_viewporter::WpViewporter;

use crate::platform::wayland::WaylandState;

pub const SCALE_BASE: u32 = 120;

#[derive(Debug, Clone, Copy)]
pub struct SurfaceScaleData {
    pub window_id: usize,
}

#[derive(Debug, Clone, Copy)]
pub struct FrameCallbackData {
    pub window_id: usize,
}

/// Wayland surface wrapper for GPU-backed windows with fractional scale, viewport, and frame pacing.
pub struct Surface {
    surface: WlSurface,
    viewport: Option<WpViewport>,
    fscale: Option<WpFractionalScaleV1>,
    frame_cb: Option<WlCallback>,
    pub scale_num: u32,
    pub dirty: bool,
}

impl Surface {
    pub fn new(
        window_id: usize,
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
            fscale,
            frame_cb: None,
            scale_num: if initial_scale_num == 0 {
                SCALE_BASE
            } else {
                initial_scale_num
            },
            dirty: false,
        }
    }

    pub fn wl_surface(&self) -> &WlSurface {
        &self.surface
    }

    /// Returns the native `wl_surface*` pointer via `wayland-client/system`.
    pub fn raw_surface_ptr(&self) -> *mut c_void {
        self.surface.id().as_ptr().cast()
    }

    pub fn scale_factor(&self) -> f64 {
        if self.viewport.is_none() {
            return 1.0;
        }
        f64::from(self.scale_num) / f64::from(SCALE_BASE)
    }

    pub fn set_viewport_destination(&self, width: i32, height: i32) {
        if let Some(vp) = &self.viewport {
            if width > 0 && height > 0 {
                vp.set_destination(width, height);
            }
        }
    }

    pub fn request_frame(&mut self, window_id: usize, qh: &QueueHandle<WaylandState>) {
        if self.frame_cb.is_some() {
            return;
        }
        let cb = self.surface.frame(qh, FrameCallbackData { window_id });
        self.frame_cb = Some(cb);
    }

    pub fn clear_frame_callback(&mut self) {
        self.frame_cb = None;
    }

    pub fn has_pending_frame(&self) -> bool {
        self.frame_cb.is_some()
    }

    pub fn commit(&self) {
        self.surface.commit();
    }

    pub fn destroy(mut self) {
        self.frame_cb.take();
        if let Some(fs) = self.fscale.take() {
            fs.destroy();
        }
        if let Some(vp) = self.viewport.take() {
            vp.destroy();
        }
        self.surface.destroy();
    }
}
