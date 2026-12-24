use std::ffi::c_void;
use std::sync::mpsc;

use mani::core::surface::{AlphaMode, NativeSurface, PresentMode, SurfaceConfig};
use mani::gpu::{Device, GpuError, SurfaceTarget};
use mani::render2d::UiRenderer;
use mani::ui::UiLayer;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum CompositorError {
    #[error("gpu error: {0}")]
    Gpu(#[from] GpuError),
    #[error("invalid render dimensions")]
    InvalidDimensions,
    #[error("gpu readback failed")]
    ReadbackFailed,
    #[error("layer hook failed: {0}")]
    LayerHook(String),
}

pub type LayerEncodeFn = LayerEncoder<'static>;
pub(crate) type LayerEncoder<'a> = dyn FnMut(
    &Device,
    &mut wgpu::CommandEncoder,
    &wgpu::TextureView,
    u32,
    u32,
    bool,
) -> Result<(), CompositorError> + 'a;

/// Optional background pass encoded before the 2D UI overlay draws on top.
pub struct LayerHook {
    pub encode: Box<LayerEncodeFn>,
}

/// Shared WebGPU device and 2D UI renderer backing all Wayland windows.
pub struct Compositor {
    device: Option<Device>,
    ui_renderer: Option<UiRenderer>,
}

impl Compositor {
    pub fn new() -> Self {
        Self {
            device: None,
            ui_renderer: None,
        }
    }

    pub fn shutdown(&mut self) {
        self.ui_renderer = None;
        self.device = None;
    }

    pub fn device(&self) -> Option<&Device> {
        self.device.as_ref()
    }

    pub fn ensure_device(&mut self) -> Result<&Device, CompositorError> {
        if self.device.is_none() {
            self.device = Some(Device::new()?);
        }
        Ok(self.device.as_ref().unwrap())
    }

    pub fn ensure_ui_renderer(&mut self) -> Result<(&Device, &mut UiRenderer), CompositorError> {
        if self.device.is_none() {
            self.device = Some(Device::new()?);
        }
        let dev = self.device.as_ref().unwrap();
        if self.ui_renderer.is_none() {
            self.ui_renderer = Some(UiRenderer::new(dev));
        }
        Ok((self.device.as_ref().unwrap(), self.ui_renderer.as_mut().unwrap()))
    }

    /// Creates or resizes a Wayland presentation surface target.
    ///
    /// # Safety
    /// `wayland_display` and `wayland_surface` must stay valid until the returned `SurfaceTarget` is dropped.
    pub unsafe fn ensure_surface<'a>(
        &mut self,
        slot: &'a mut Option<SurfaceTarget>,
        wayland_display: *mut c_void,
        wayland_surface: *mut c_void,
        width_px: u32,
        height_px: u32,
    ) -> Result<&'a mut SurfaceTarget, CompositorError> {
        let w = width_px.max(1);
        let h = height_px.max(1);
        let dev = self.ensure_device()?;
        if slot.is_none() {
            let config = SurfaceConfig {
                width_px: w,
                height_px: h,
                alpha_mode: AlphaMode::Premultiplied,
                present_mode: PresentMode::Mailbox,
                msaa_samples: 1,
            };
            let native = NativeSurface::Wayland {
                display: wayland_display,
                surface: wayland_surface,
            };
            // SAFETY: Caller upholds the native Wayland handle lifetime contract.
            let target = unsafe { SurfaceTarget::new(dev, native, config)? };
            *slot = Some(target);
        }
        let target = slot.as_mut().unwrap();
        target.resize(dev, w, h);
        Ok(target)
    }

    pub fn render_ui(
        &mut self,
        target: &mut SurfaceTarget,
        ui_layer: UiLayer<'_>,
        backdrop: Option<&mut LayerHook>,
    ) -> Result<(), CompositorError> {
        self.render_ui_with(
            target,
            ui_layer,
            backdrop.map(|hook| hook.encode.as_mut() as &mut LayerEncoder<'_>),
        )
    }

    pub(crate) fn render_ui_with(
        &mut self,
        target: &mut SurfaceTarget,
        ui_layer: UiLayer<'_>,
        backdrop: Option<&mut LayerEncoder<'_>>,
    ) -> Result<(), CompositorError> {
        let (dev, ur) = self.ensure_ui_renderer()?;
        let Some(hook) = backdrop else {
            ur.render_to_surface(dev, target, ui_layer, [0.0, 0.0, 0.0, 0.0])?;
            return Ok(());
        };

        let frame = target.acquire_frame(dev)?;
        let back_view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());

        let quad_count = ur.prepare(dev, ui_layer);
        let mut encoder = dev
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("hati-ui-backdrop"),
            });

        let premul = target.alpha_mode == AlphaMode::Premultiplied;
        hook(
            dev,
            &mut encoder,
            &back_view,
            target.width_px,
            target.height_px,
            premul,
        )?;

        if quad_count > 0 {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("hati-ui-overlay"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &back_view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                ..Default::default()
            });
            ur.draw_pass(
                dev,
                &mut pass,
                target.width_px,
                target.height_px,
                quad_count,
                target.alpha_mode,
            );
        }

        dev.queue.submit(std::iter::once(encoder.finish()));
        frame.present();
        Ok(())
    }

    /// Renders a 2D UI layer into an offscreen GPU texture and reads back tightly packed RGBA8.
    pub fn render_offscreen_rgba(
        &mut self,
        ui_layer: UiLayer<'_>,
        width_px: u32,
        height_px: u32,
    ) -> Result<Vec<u8>, CompositorError> {
        if width_px == 0 || height_px == 0 {
            return Err(CompositorError::InvalidDimensions);
        }
        let (dev, ur) = self.ensure_ui_renderer()?;
        let format = Device::swapchain_format();

        let tex = dev.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("hati-offscreen"),
            size: wgpu::Extent3d {
                width: width_px,
                height: height_px,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = tex.create_view(&wgpu::TextureViewDescriptor::default());

        ur.render_to_view(
            dev,
            &view,
            width_px,
            height_px,
            ui_layer,
            [0.0, 0.0, 0.0, 0.0],
            AlphaMode::Opaque,
        );

        let unpadded_row = width_px * 4;
        let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let padded_row = unpadded_row.div_ceil(align) * align;
        let readback_size = (padded_row as u64) * (height_px as u64);

        let staging = dev.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("hati-offscreen-readback"),
            size: readback_size,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });

        let mut encoder = dev
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("hati-offscreen-copy"),
            });
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &staging,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded_row),
                    rows_per_image: Some(height_px),
                },
            },
            wgpu::Extent3d {
                width: width_px,
                height: height_px,
                depth_or_array_layers: 1,
            },
        );
        dev.queue.submit(std::iter::once(encoder.finish()));

        let slice = staging.slice(..);
        let (tx, rx) = mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        dev.wait_idle();

        rx.recv()
            .map_err(|_| CompositorError::ReadbackFailed)?
            .map_err(|_| CompositorError::ReadbackFailed)?;

        let mapped = slice.get_mapped_range();
        let unpadded = unpadded_row as usize;
        let padded = padded_row as usize;
        let mut out = vec![0u8; unpadded * (height_px as usize)];
        let is_bgra = format == wgpu::TextureFormat::Bgra8Unorm;

        for y in 0..(height_px as usize) {
            let src = &mapped[y * padded..y * padded + unpadded];
            let dst = &mut out[y * unpadded..(y + 1) * unpadded];
            if is_bgra {
                for x in (0..unpadded).step_by(4) {
                    dst[x] = src[x + 2];
                    dst[x + 1] = src[x + 1];
                    dst[x + 2] = src[x];
                    dst[x + 3] = src[x + 3];
                }
            } else {
                dst.copy_from_slice(src);
            }
        }
        drop(mapped);
        staging.unmap();
        Ok(out)
    }
}

impl Default for Compositor {
    fn default() -> Self {
        Self::new()
    }
}
