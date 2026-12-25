use std::ffi::CStr;
use std::os::fd::{AsFd, AsRawFd, OwnedFd};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use rustix::fs::{fcntl_add_seals, ftruncate, memfd_create, MemfdFlags, SealFlags};
use wayland_client::protocol::wl_buffer::WlBuffer;
use wayland_client::protocol::wl_shm::{self, WlShm};
use wayland_client::protocol::wl_shm_pool::WlShmPool;
use wayland_client::{Proxy, QueueHandle, WEnum};
use wayland_protocols::ext::foreign_toplevel_list::v1::client::ext_foreign_toplevel_handle_v1::{
    self, ExtForeignToplevelHandleV1,
};
use wayland_protocols::ext::foreign_toplevel_list::v1::client::ext_foreign_toplevel_list_v1::{
    self, ExtForeignToplevelListV1,
};
use wayland_protocols::ext::image_capture_source::v1::client::ext_foreign_toplevel_image_capture_source_manager_v1::ExtForeignToplevelImageCaptureSourceManagerV1;
use wayland_protocols::ext::image_capture_source::v1::client::ext_image_capture_source_v1::ExtImageCaptureSourceV1;
use wayland_protocols::ext::image_copy_capture::v1::client::ext_image_copy_capture_frame_v1::{
    self, ExtImageCopyCaptureFrameV1,
};
use wayland_protocols::ext::image_copy_capture::v1::client::ext_image_copy_capture_manager_v1::{
    self, ExtImageCopyCaptureManagerV1,
};
use wayland_protocols::ext::image_copy_capture::v1::client::ext_image_copy_capture_session_v1::{
    self, ExtImageCopyCaptureSessionV1,
};
use wayland_protocols::wp::linux_dmabuf::zv1::client::zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1;

use crate::platform::dmabuf::{
    self, DRM_FORMAT_MOD_INVALID, DRM_FORMAT_MOD_LINEAR, DmaBufBuffer, GbmDevice, MAX_MODIFIERS,
};
use crate::platform::wayland::WaylandState;

pub const SLOTS_MAX: usize = 128;
pub const MAX_CAPTURE_DIM_PX: u32 = 8192;

const DMABUF_RING_LEN: usize = 3;
const SHM_RING_LEN: usize = 2;
const RETRY_BACKOFF_MS: [u64; 5] = [0, 50, 100, 250, 500];

fn force_shm_mode() -> bool {
    static FORCE_SHM: OnceLock<bool> = OnceLock::new();
    *FORCE_SHM.get_or_init(|| {
        std::env::var("HATI_CAPTURE_MODE")
            .map(|v| v == "shm")
            .unwrap_or(false)
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BufferBackend {
    None,
    DmaBuf,
    Shm,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct ShmFormatInfo {
    pub format: wl_shm::Format,
    pub wgpu_format: wgpu::TextureFormat,
    pub bpp: u8,
    pub bgra: bool,
    pub force_opaque: bool,
    pub priority: u8,
}

pub(super) fn classify_shm_format(
    fmt: wl_shm::Format,
    prefer_opaque: bool,
) -> Option<ShmFormatInfo> {
    match fmt {
        wl_shm::Format::Argb8888 => Some(ShmFormatInfo {
            format: fmt,
            wgpu_format: wgpu::TextureFormat::Bgra8Unorm,
            bpp: 4,
            bgra: true,
            force_opaque: false,
            priority: if prefer_opaque { 5 } else { 6 },
        }),
        wl_shm::Format::Xrgb8888 => Some(ShmFormatInfo {
            format: fmt,
            wgpu_format: wgpu::TextureFormat::Bgra8Unorm,
            bpp: 4,
            bgra: true,
            force_opaque: true,
            priority: if prefer_opaque { 6 } else { 5 },
        }),
        wl_shm::Format::Abgr8888 => Some(ShmFormatInfo {
            format: fmt,
            wgpu_format: wgpu::TextureFormat::Rgba8Unorm,
            bpp: 4,
            bgra: false,
            force_opaque: false,
            priority: if prefer_opaque { 3 } else { 4 },
        }),
        wl_shm::Format::Xbgr8888 => Some(ShmFormatInfo {
            format: fmt,
            wgpu_format: wgpu::TextureFormat::Rgba8Unorm,
            bpp: 4,
            bgra: false,
            force_opaque: true,
            priority: if prefer_opaque { 4 } else { 3 },
        }),
        wl_shm::Format::Bgr888 => Some(ShmFormatInfo {
            format: fmt,
            wgpu_format: wgpu::TextureFormat::Rgba8Unorm,
            bpp: 3,
            bgra: false,
            force_opaque: true,
            priority: 2,
        }),
        wl_shm::Format::Rgb888 => Some(ShmFormatInfo {
            format: fmt,
            wgpu_format: wgpu::TextureFormat::Bgra8Unorm,
            bpp: 3,
            bgra: true,
            force_opaque: true,
            priority: 1,
        }),
        _ => None,
    }
}

pub(super) struct MappedShm {
    fd: OwnedFd,
    ptr: *mut u8,
    len: usize,
}

impl MappedShm {
    pub(super) fn create(name: &CStr, byte_len: usize) -> Option<Self> {
        if byte_len == 0 {
            return None;
        }
        let len_u64 = u64::try_from(byte_len).ok()?;
        let fd = memfd_create(name, MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING).ok()?;
        ftruncate(&fd, len_u64).ok()?;
        // Seal against shrinking so a peer cannot trigger SIGBUS on our mmap.
        fcntl_add_seals(&fd, SealFlags::SHRINK | SealFlags::SEAL).ok()?;
        // SAFETY: fd is a freshly sized memfd and byte_len > 0.
        let ptr = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                byte_len,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                fd.as_raw_fd(),
                0,
            )
        };
        if ptr == libc::MAP_FAILED {
            return None;
        }
        Some(Self {
            fd,
            ptr: ptr.cast::<u8>(),
            len: byte_len,
        })
    }

    pub(super) fn as_slice(&self) -> &[u8] {
        // SAFETY: ptr is a valid MAP_SHARED mapping of len bytes for the lifetime of self.
        unsafe { std::slice::from_raw_parts(self.ptr, self.len) }
    }

    pub(super) fn fd(&self) -> &OwnedFd {
        &self.fd
    }
}

impl Drop for MappedShm {
    fn drop(&mut self) {
        if !self.ptr.is_null() && self.len > 0 {
            // SAFETY: ptr and len came from mmap in MappedShm::create.
            unsafe {
                libc::munmap(self.ptr.cast(), self.len);
            }
        }
    }
}

pub struct GpuPreview {
    pub view: wgpu::TextureView,
    pub width: u32,
    pub height: u32,
    pub force_opaque: bool,
}

struct ShmBuffer {
    mapped: Option<MappedShm>,
    pool: Option<WlShmPool>,
    wl_buffer: Option<WlBuffer>,
    width: u32,
    height: u32,
    stride: u32,
    bpp: u8,
    shm_format: Option<wl_shm::Format>,
    wgpu_format: wgpu::TextureFormat,
    force_opaque: bool,
}

impl Default for ShmBuffer {
    fn default() -> Self {
        Self {
            mapped: None,
            pool: None,
            wl_buffer: None,
            width: 0,
            height: 0,
            stride: 0,
            bpp: 4,
            shm_format: None,
            wgpu_format: wgpu::TextureFormat::Bgra8Unorm,
            force_opaque: true,
        }
    }
}

impl ShmBuffer {
    fn deinit(&mut self) {
        if let Some(buf) = self.wl_buffer.take() {
            buf.destroy();
        }
        if let Some(pool) = self.pool.take() {
            pool.destroy();
        }
        self.mapped = None;
        self.width = 0;
        self.height = 0;
        self.stride = 0;
        self.shm_format = None;
    }

    fn matches(&self, width: u32, height: u32, fmt: wl_shm::Format) -> bool {
        self.wl_buffer.is_some()
            && self.shm_format == Some(fmt)
            && self.width == width
            && self.height == height
    }

    fn mapped_slice(&self) -> Option<&[u8]> {
        self.mapped.as_ref().map(MappedShm::as_slice)
    }

    fn allocate(
        &mut self,
        shm: &WlShm,
        width: u32,
        height: u32,
        fmt: wl_shm::Format,
        qh: &QueueHandle<WaylandState>,
    ) -> bool {
        if width == 0 || height == 0 || width > MAX_CAPTURE_DIM_PX || height > MAX_CAPTURE_DIM_PX {
            return false;
        }
        let Some(info) = classify_shm_format(fmt, false) else {
            return false;
        };
        self.deinit();

        let Some(stride) = width.checked_mul(u32::from(info.bpp)) else {
            return false;
        };
        let Some(byte_len) = (stride as usize).checked_mul(height as usize) else {
            return false;
        };
        let (Ok(byte_len_i32), Ok(width_i32), Ok(height_i32), Ok(stride_i32)) = (
            i32::try_from(byte_len),
            i32::try_from(width),
            i32::try_from(height),
            i32::try_from(stride),
        ) else {
            return false;
        };
        let Some(mapped) = MappedShm::create(c"hati-preview", byte_len) else {
            return false;
        };

        let pool = shm.create_pool(mapped.fd().as_fd(), byte_len_i32, qh, ());
        let wl_buf = pool.create_buffer(0, width_i32, height_i32, stride_i32, fmt, qh, ());

        self.mapped = Some(mapped);
        self.pool = Some(pool);
        self.wl_buffer = Some(wl_buf);
        self.width = width;
        self.height = height;
        self.stride = stride;
        self.bpp = info.bpp;
        self.shm_format = Some(fmt);
        self.wgpu_format = info.wgpu_format;
        self.force_opaque = info.force_opaque;
        true
    }
}

impl Drop for ShmBuffer {
    fn drop(&mut self) {
        self.deinit();
    }
}

#[derive(Debug, Default, Clone, Copy)]
struct WindowBitset([u64; 4]);

impl WindowBitset {
    const MAX_WINDOWS: usize = 256;

    fn set(&mut self, idx: usize) {
        if idx < Self::MAX_WINDOWS {
            self.0[idx / 64] |= 1u64 << (idx % 64);
        }
    }

    fn contains(&self, idx: usize) -> bool {
        idx < Self::MAX_WINDOWS && (self.0[idx / 64] & (1u64 << (idx % 64))) != 0
    }

    fn clear(&mut self, idx: usize) {
        if idx < Self::MAX_WINDOWS {
            self.0[idx / 64] &= !(1u64 << (idx % 64));
        }
    }

    fn is_empty(&self) -> bool {
        self.0 == [0; 4]
    }

    fn clear_all(&mut self) {
        self.0 = [0; 4];
    }
}

struct CaptureFrameBuffer<'a> {
    wl_buf: &'a WlBuffer,
    width: u32,
    height: u32,
    backend: BufferBackend,
}

pub struct CaptureSlot {
    pub handle: Option<ExtForeignToplevelHandleV1>,
    pub identifier: String,
    pub app_id: String,
    pub title: String,

    source: Option<ExtImageCaptureSourceV1>,
    session: Option<ExtImageCopyCaptureSessionV1>,
    frame: Option<ExtImageCopyCaptureFrameV1>,

    active_backend: BufferBackend,
    capture_backend: BufferBackend,

    // Triple-buffered DMA-BUF ring: front (current UI), prev (previous GPU submit), back (capture).
    dmabuf_buffers: [DmaBufBuffer; DMABUF_RING_LEN],
    dmabuf_front_idx: usize,
    dmabuf_prev_idx: usize,
    dmabuf_capture_idx: usize,
    dmabuf_has_front: bool,
    dmabuf_has_prev: bool,
    dmabuf_linear_only: bool,
    dmabuf_disabled: bool,

    // Double-buffered SHM fallback when DMA-BUF is unavailable or unsupported.
    shm_buffers: [ShmBuffer; SHM_RING_LEN],
    front_idx: usize,
    capture_idx: usize,
    has_front: bool,

    pub consumed: bool,
    drawn_windows: WindowBitset,
    dmabuf_formats_in_batch: bool,
    shm_formats_in_batch: bool,
    constraints_dirty: bool,
    needs_restart: bool,
    retry_count: u8,
    retry_after: Option<Instant>,

    dmabuf_dev_id: Option<libc::dev_t>,
    dmabuf_format: Option<u32>,
    dmabuf_format_priority: u8,
    dmabuf_modifiers: Vec<u64>,
    dmabuf_has_linear: bool,

    shm_format: Option<wl_shm::Format>,
    shm_format_priority: u8,
    buf_width: u32,
    buf_height: u32,
    in_flight_width: u32,
    in_flight_height: u32,
    capturing: bool,

    gpu_tex: Option<wgpu::Texture>,
    gpu_view: Option<wgpu::TextureView>,
    gpu_width: u32,
    gpu_height: u32,
    gpu_format: wgpu::TextureFormat,
    gpu_force_opaque: bool,
    gpu_dirty: bool,
    upload_buf: Vec<u8>,
}

impl Default for CaptureSlot {
    fn default() -> Self {
        Self {
            handle: None,
            identifier: String::new(),
            app_id: String::new(),
            title: String::new(),
            source: None,
            session: None,
            frame: None,
            active_backend: BufferBackend::None,
            capture_backend: BufferBackend::None,
            dmabuf_buffers: std::array::from_fn(|_| DmaBufBuffer::new()),
            dmabuf_front_idx: 0,
            dmabuf_prev_idx: 0,
            dmabuf_capture_idx: 0,
            dmabuf_has_front: false,
            dmabuf_has_prev: false,
            dmabuf_linear_only: false,
            dmabuf_disabled: false,
            shm_buffers: std::array::from_fn(|_| ShmBuffer::default()),
            front_idx: 0,
            capture_idx: 0,
            has_front: false,
            consumed: false,
            drawn_windows: WindowBitset::default(),
            dmabuf_formats_in_batch: false,
            shm_formats_in_batch: false,
            constraints_dirty: false,
            needs_restart: false,
            retry_count: 0,
            retry_after: None,
            dmabuf_dev_id: None,
            dmabuf_format: None,
            dmabuf_format_priority: 0,
            dmabuf_modifiers: Vec::new(),
            dmabuf_has_linear: false,
            shm_format: None,
            shm_format_priority: 0,
            buf_width: 0,
            buf_height: 0,
            in_flight_width: 0,
            in_flight_height: 0,
            capturing: false,
            gpu_tex: None,
            gpu_view: None,
            gpu_width: 0,
            gpu_height: 0,
            gpu_format: wgpu::TextureFormat::Bgra8Unorm,
            gpu_force_opaque: true,
            gpu_dirty: false,
            upload_buf: Vec::new(),
        }
    }
}

impl CaptureSlot {
    pub fn acquire_gpu_preview(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
    ) -> Option<GpuPreview> {
        match self.active_backend {
            BufferBackend::DmaBuf => self.acquire_dmabuf_preview(device),
            BufferBackend::Shm => self.acquire_shm_preview(device, queue),
            BufferBackend::None => None,
        }
    }

    fn acquire_dmabuf_preview(&mut self, device: &wgpu::Device) -> Option<GpuPreview> {
        if !self.dmabuf_has_front {
            return None;
        }
        let front = &mut self.dmabuf_buffers[self.dmabuf_front_idx];
        if front.width == 0 || front.height == 0 {
            return None;
        }
        let width = front.width;
        let height = front.height;
        let force_opaque = front.force_opaque;
        let modifier = front.modifier;

        match front.acquire_texture_view(device) {
            Some(view) => Some(GpuPreview {
                view,
                width,
                height,
                force_opaque,
            }),
            None => {
                if !self.dmabuf_linear_only && self.dmabuf_has_linear {
                    log::warn!(
                        "capture: dmabuf import failed for modifier 0x{modifier:x}, retrying linear"
                    );
                    self.dmabuf_linear_only = true;
                    self.constraints_dirty = true;
                } else {
                    log::warn!(
                        "capture: dmabuf import failed for modifier 0x{modifier:x}, falling back to shm"
                    );
                    self.dmabuf_disabled = true;
                    self.dmabuf_has_front = false;
                    self.active_backend = if self.has_front {
                        BufferBackend::Shm
                    } else {
                        BufferBackend::None
                    };
                    self.constraints_dirty = true;
                }
                None
            }
        }
    }

    fn acquire_shm_preview(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
    ) -> Option<GpuPreview> {
        if !self.has_front {
            return None;
        }
        let (front_w, front_h, front_stride, front_bpp, front_fmt, front_opaque) = {
            let front = &self.shm_buffers[self.front_idx];
            let mapped = front.mapped_slice()?;
            if front.width == 0 || front.height == 0 {
                return None;
            }
            let byte_len = (front.stride as usize).checked_mul(front.height as usize)?;
            if mapped.len() < byte_len {
                return None;
            }
            (
                front.width,
                front.height,
                front.stride,
                front.bpp,
                front.wgpu_format,
                front.force_opaque,
            )
        };

        let need_recreate = self.gpu_tex.is_none()
            || self.gpu_view.is_none()
            || self.gpu_width != front_w
            || self.gpu_height != front_h
            || self.gpu_format != front_fmt;

        if need_recreate {
            self.release_shm_gpu();
            let tex = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("shm-preview"),
                size: wgpu::Extent3d {
                    width: front_w,
                    height: front_h,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: front_fmt,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
            self.gpu_tex = Some(tex);
            self.gpu_view = Some(view);
            self.gpu_width = front_w;
            self.gpu_height = front_h;
            self.gpu_format = front_fmt;
            self.gpu_force_opaque = front_opaque;
            self.gpu_dirty = true;
        }

        if self.gpu_dirty {
            let byte_len = (front_stride as usize).checked_mul(front_h as usize)?;
            let mapped = self.shm_buffers[self.front_idx].mapped_slice()?;
            let tex = self.gpu_tex.as_ref()?;
            let (upload_slice, upload_stride) = if front_bpp == 3 {
                let pixel_count = (front_w as usize).checked_mul(front_h as usize)?;
                let dst_len = pixel_count.checked_mul(4)?;
                let upload_stride = front_w.checked_mul(4)?;
                if self.upload_buf.len() < dst_len {
                    self.upload_buf.resize(dst_len, 255);
                }
                let dst = &mut self.upload_buf[..dst_len];
                for px in 0..pixel_count {
                    let s = px * 3;
                    let d = px * 4;
                    dst[d] = mapped[s];
                    dst[d + 1] = mapped[s + 1];
                    dst[d + 2] = mapped[s + 2];
                    dst[d + 3] = 255;
                }
                (&self.upload_buf[..dst_len], upload_stride)
            } else {
                (&mapped[..byte_len], front_stride)
            };

            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                upload_slice,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(upload_stride),
                    rows_per_image: Some(front_h),
                },
                wgpu::Extent3d {
                    width: front_w,
                    height: front_h,
                    depth_or_array_layers: 1,
                },
            );
            self.gpu_force_opaque = front_opaque;
            self.gpu_dirty = false;
        }

        let view = self.gpu_view.clone()?;
        Some(GpuPreview {
            view,
            width: self.gpu_width,
            height: self.gpu_height,
            force_opaque: self.gpu_force_opaque,
        })
    }

    pub fn mark_drawn_by_window(&mut self, window_index: Option<usize>) {
        let Some(idx) = window_index else { return };
        self.drawn_windows.set(idx);
    }

    fn pick_free_dmabuf_index(&self) -> usize {
        if !self.dmabuf_has_front {
            return 0;
        }
        for idx in 0..DMABUF_RING_LEN {
            if idx == self.dmabuf_front_idx {
                continue;
            }
            if self.dmabuf_has_prev && idx == self.dmabuf_prev_idx {
                continue;
            }
            return idx;
        }
        (self.dmabuf_front_idx + 1) % DMABUF_RING_LEN
    }

    fn pick_free_shm_index(&self) -> usize {
        if !self.has_front {
            return 0;
        }
        (self.front_idx + 1) % SHM_RING_LEN
    }

    fn reset_pending_constraints(&mut self) {
        self.buf_width = 0;
        self.buf_height = 0;
        self.dmabuf_dev_id = None;
        self.dmabuf_format = None;
        self.dmabuf_format_priority = 0;
        self.dmabuf_modifiers.clear();
        self.dmabuf_has_linear = false;
        self.shm_format = None;
        self.shm_format_priority = 0;
    }

    fn release_shm_gpu(&mut self) {
        self.gpu_view = None;
        self.gpu_tex = None;
        self.gpu_width = 0;
        self.gpu_height = 0;
        self.gpu_dirty = false;
    }

    fn release_dmabuf_buffers(&mut self) {
        for buf in &mut self.dmabuf_buffers {
            buf.deinit();
        }
        self.dmabuf_has_front = false;
        self.dmabuf_has_prev = false;
        self.dmabuf_front_idx = 0;
        self.dmabuf_prev_idx = 0;
        self.dmabuf_capture_idx = 0;
    }

    fn release_shm_buffers(&mut self) {
        self.release_shm_gpu();
        self.upload_buf.clear();
        for buf in &mut self.shm_buffers {
            buf.deinit();
        }
        self.has_front = false;
        self.front_idx = 0;
        self.capture_idx = 0;
    }

    fn release_session_keep_front(&mut self) {
        if let Some(frame) = self.frame.take() {
            frame.destroy();
        }
        if let Some(session) = self.session.take() {
            session.destroy();
        }
        if let Some(source) = self.source.take() {
            source.destroy();
        }
        self.in_flight_width = 0;
        self.in_flight_height = 0;
        self.dmabuf_formats_in_batch = false;
        self.shm_formats_in_batch = false;
        self.constraints_dirty = false;
        self.reset_pending_constraints();
        self.capturing = false;
    }

    fn release_capture_resources(&mut self) {
        self.release_session_keep_front();
        self.release_dmabuf_buffers();
        self.release_shm_buffers();
        self.active_backend = BufferBackend::None;
        self.capture_backend = BufferBackend::None;
        self.consumed = false;
        self.drawn_windows.clear_all();
    }

    fn handle_capture_failure(&mut self, streaming: bool) {
        if streaming {
            self.release_session_keep_front();
            self.schedule_restart();
        } else {
            self.release_capture_resources();
        }
    }

    fn attach_and_capture_frame(
        &mut self,
        slot_idx: usize,
        session: &ExtImageCopyCaptureSessionV1,
        buf: CaptureFrameBuffer<'_>,
        qh: &QueueHandle<WaylandState>,
    ) {
        let (Ok(w_i32), Ok(h_i32)) = (i32::try_from(buf.width), i32::try_from(buf.height)) else {
            return;
        };
        let frame = session.create_frame(qh, slot_idx);
        frame.attach_buffer(buf.wl_buf);
        frame.damage_buffer(0, 0, w_i32, h_i32);
        frame.capture();

        self.frame = Some(frame);
        self.capture_backend = buf.backend;
        self.in_flight_width = buf.width;
        self.in_flight_height = buf.height;
        self.capturing = true;
    }

    fn schedule_restart(&mut self) {
        let idx = (self.retry_count as usize).min(RETRY_BACKOFF_MS.len() - 1);
        let delay_ms = RETRY_BACKOFF_MS[idx];
        self.retry_after = if delay_ms == 0 {
            None
        } else {
            Some(Instant::now() + Duration::from_millis(delay_ms))
        };
        self.retry_count = self.retry_count.saturating_add(1);
        self.needs_restart = true;
    }
}

/// Captures live window previews via `ext-foreign-toplevel-list-v1` and
/// `ext-image-copy-capture-v1`, preferring zero-copy DMA-BUF with `wl_shm` fallback.
pub struct ToplevelCapture {
    pub(crate) shm: Option<WlShm>,
    pub(crate) dmabuf_mgr: Option<ZwpLinuxDmabufV1>,
    gbm_dev: GbmDevice,
    has_gpu_device: bool,
    vk_bgra_mods: Vec<u64>,
    vk_rgba_mods: Vec<u64>,
    pub(crate) toplevel_list: Option<ExtForeignToplevelListV1>,
    pub(crate) source_mgr: Option<ExtForeignToplevelImageCaptureSourceManagerV1>,
    pub(crate) capture_mgr: Option<ExtImageCopyCaptureManagerV1>,
    slots: Vec<CaptureSlot>,
    streaming: bool,
    ready_revision: u64,
    pub dirty: bool,
}

impl Default for ToplevelCapture {
    fn default() -> Self {
        Self::new()
    }
}

impl ToplevelCapture {
    pub fn new() -> Self {
        Self {
            shm: None,
            dmabuf_mgr: None,
            gbm_dev: GbmDevice::new(),
            has_gpu_device: false,
            vk_bgra_mods: Vec::new(),
            vk_rgba_mods: Vec::new(),
            toplevel_list: None,
            source_mgr: None,
            capture_mgr: None,
            slots: Vec::new(),
            streaming: false,
            ready_revision: 0,
            dirty: false,
        }
    }

    pub fn bind_shm(&mut self, shm: WlShm) {
        self.shm = Some(shm);
    }

    pub fn bind_dmabuf(&mut self, mgr: ZwpLinuxDmabufV1) {
        self.dmabuf_mgr = Some(mgr);
    }

    pub fn set_gpu_device(&mut self, device: &wgpu::Device) {
        self.has_gpu_device = true;
        self.vk_bgra_mods =
            dmabuf::query_vulkan_dmabuf_modifiers(device, wgpu::TextureFormat::Bgra8Unorm);
        self.vk_rgba_mods =
            dmabuf::query_vulkan_dmabuf_modifiers(device, wgpu::TextureFormat::Rgba8Unorm);
    }

    pub fn bind_toplevel_list(&mut self, list: ExtForeignToplevelListV1) {
        if let Some(old) = self.toplevel_list.replace(list) {
            old.destroy();
        }
    }

    pub fn bind_source_manager(&mut self, mgr: ExtForeignToplevelImageCaptureSourceManagerV1) {
        if let Some(old) = self.source_mgr.replace(mgr) {
            old.destroy();
        }
    }

    pub fn bind_capture_manager(&mut self, mgr: ExtImageCopyCaptureManagerV1) {
        if let Some(old) = self.capture_mgr.replace(mgr) {
            old.destroy();
        }
    }

    pub fn available(&self) -> bool {
        let has_buffer_mgr = self.dmabuf_mgr.is_some() || self.shm.is_some();
        has_buffer_mgr
            && self.toplevel_list.is_some()
            && self.source_mgr.is_some()
            && self.capture_mgr.is_some()
    }

    pub fn is_streaming(&self) -> bool {
        self.streaming
    }

    pub fn take_changed_revision(&mut self) -> Option<u64> {
        std::mem::take(&mut self.dirty).then_some(self.ready_revision)
    }

    pub fn start_streaming(&mut self, qh: &QueueHandle<WaylandState>) -> u32 {
        if !self.available() {
            return 0;
        }
        self.streaming = true;
        let mut started = 0u32;
        for idx in 0..self.slots.len() {
            if self.slots[idx].handle.is_none() {
                continue;
            }
            self.slots[idx].retry_count = 0;
            self.slots[idx].retry_after = None;
            self.slots[idx].needs_restart = false;
            if self.slots[idx].session.is_some() {
                continue;
            }
            if self.start_slot_capture(idx, qh) {
                started += 1;
            }
        }
        started
    }

    pub fn stop_streaming(&mut self) {
        self.streaming = false;
        for slot in &mut self.slots {
            if slot.handle.is_none() {
                continue;
            }
            slot.retry_count = 0;
            slot.needs_restart = false;
            slot.retry_after = None;
            slot.release_capture_resources();
        }
    }

    pub fn refresh_all(&mut self, qh: &QueueHandle<WaylandState>) -> u32 {
        if !self.available() {
            return 0;
        }
        let mut started = 0u32;
        for idx in 0..self.slots.len() {
            if self.slots[idx].handle.is_none() {
                continue;
            }
            if self.slots[idx].capturing || self.slots[idx].session.is_some() {
                continue;
            }
            if self.start_slot_capture(idx, qh) {
                started += 1;
            }
        }
        started
    }

    pub fn commit_rendered_previews(&mut self, window_index: usize) {
        for slot in &mut self.slots {
            if slot.handle.is_none() || !slot.drawn_windows.contains(window_index) {
                continue;
            }
            slot.drawn_windows.clear(window_index);
            if slot.drawn_windows.is_empty() {
                slot.consumed = true;
            }
        }
    }

    pub fn clear_window_previews(&mut self, window_index: usize) {
        for slot in &mut self.slots {
            if slot.handle.is_none() {
                continue;
            }
            slot.drawn_windows.clear(window_index);
        }
    }

    pub fn pump_streaming(&mut self, qh: &QueueHandle<WaylandState>) {
        if !self.streaming {
            return;
        }
        let now = Instant::now();
        for idx in 0..self.slots.len() {
            if self.slots[idx].handle.is_none() {
                continue;
            }
            if self.slots[idx].needs_restart {
                if self.slots[idx].retry_after.is_some_and(|t| now < t) {
                    continue;
                }
                self.slots[idx].needs_restart = false;
                self.slots[idx].retry_after = None;
                if !self.start_slot_capture_keep_front(idx, qh) {
                    self.slots[idx].schedule_restart();
                }
                continue;
            }
            if self.slots[idx].session.is_none() {
                if !self.slots[idx].capturing && !self.start_slot_capture_keep_front(idx, qh) {
                    self.slots[idx].schedule_restart();
                }
                continue;
            }
            if self.slots[idx].capturing {
                if self.slots[idx].constraints_dirty && !self.restart_session_keep_front(idx, qh) {
                    self.slots[idx].schedule_restart();
                }
                continue;
            }
            if !self.slots[idx].consumed && !self.slots[idx].constraints_dirty {
                continue;
            }
            self.slots[idx].consumed = false;
            self.slots[idx].constraints_dirty = false;
            self.submit_capture_frame(idx, qh);
        }
    }

    pub fn next_retry_delay_ms(&self) -> Option<u32> {
        if !self.streaming {
            return None;
        }
        let now = Instant::now();
        let mut earliest: Option<Duration> = None;
        for slot in &self.slots {
            if slot.handle.is_none() || !slot.needs_restart {
                continue;
            }
            match slot.retry_after {
                None => return Some(1),
                Some(t) if t <= now => return Some(1),
                Some(t) => {
                    let rem = t.duration_since(now);
                    if earliest.is_none_or(|e| rem < e) {
                        earliest = Some(rem);
                    }
                }
            }
        }
        let rem = earliest?;
        let ms = rem.as_millis().max(1) as u32;
        Some(ms)
    }

    pub fn find_slot(&mut self, id: &str, app_id: &str, title: &str) -> Option<&mut CaptureSlot> {
        if !id.is_empty()
            && let Some(pos) = self
                .slots
                .iter()
                .position(|s| s.handle.is_some() && s.identifier == id)
        {
            return self.slots.get_mut(pos);
        }
        if !app_id.is_empty()
            && !title.is_empty()
            && let Some(pos) = self.slots.iter().position(|s| {
                s.handle.is_some() && s.app_id.eq_ignore_ascii_case(app_id) && s.title == title
            })
        {
            return self.slots.get_mut(pos);
        }
        if !title.is_empty()
            && let Some(pos) = self
                .slots
                .iter()
                .position(|s| s.handle.is_some() && s.title == title)
        {
            return self.slots.get_mut(pos);
        }
        if !app_id.is_empty()
            && let Some(pos) = self
                .slots
                .iter()
                .position(|s| s.handle.is_some() && s.app_id.eq_ignore_ascii_case(app_id))
        {
            return self.slots.get_mut(pos);
        }
        None
    }

    pub(crate) fn find_slot_by_handle(&self, handle: &ExtForeignToplevelHandleV1) -> Option<usize> {
        let target_id = handle.id();
        self.slots
            .iter()
            .position(|s| s.handle.as_ref().is_some_and(|h| h.id() == target_id))
    }

    pub(crate) fn alloc_slot(&mut self, handle: ExtForeignToplevelHandleV1) -> Option<usize> {
        for (idx, slot) in self.slots.iter_mut().enumerate() {
            if slot.handle.is_none() {
                *slot = CaptureSlot {
                    handle: Some(handle),
                    ..CaptureSlot::default()
                };
                return Some(idx);
            }
        }
        if self.slots.len() >= SLOTS_MAX {
            handle.destroy();
            return None;
        }
        let idx = self.slots.len();
        self.slots.push(CaptureSlot {
            handle: Some(handle),
            ..CaptureSlot::default()
        });
        Some(idx)
    }

    pub(crate) fn on_toplevel_list_event(&mut self, event: ext_foreign_toplevel_list_v1::Event) {
        if let ext_foreign_toplevel_list_v1::Event::Finished = event {
            self.toplevel_list = None;
        }
    }

    pub(crate) fn on_toplevel_event(
        &mut self,
        slot_idx: usize,
        event: ext_foreign_toplevel_handle_v1::Event,
        qh: &QueueHandle<WaylandState>,
    ) {
        let Some(slot) = self.slots.get_mut(slot_idx) else {
            return;
        };
        match event {
            ext_foreign_toplevel_handle_v1::Event::Title { title } => {
                slot.title = title;
            }
            ext_foreign_toplevel_handle_v1::Event::AppId { app_id } => {
                slot.app_id = app_id;
            }
            ext_foreign_toplevel_handle_v1::Event::Identifier { identifier } => {
                slot.identifier = identifier;
            }
            ext_foreign_toplevel_handle_v1::Event::Done => {
                if self.streaming && self.slots[slot_idx].session.is_none() {
                    self.start_slot_capture(slot_idx, qh);
                }
            }
            ext_foreign_toplevel_handle_v1::Event::Closed => {
                slot.release_capture_resources();
                if let Some(handle) = slot.handle.take() {
                    handle.destroy();
                }
                *slot = CaptureSlot::default();
            }
            _ => {}
        }
    }

    pub(crate) fn on_session_event(
        &mut self,
        slot_idx: usize,
        session: &ExtImageCopyCaptureSessionV1,
        event: ext_image_copy_capture_session_v1::Event,
        qh: &QueueHandle<WaylandState>,
    ) {
        if slot_idx >= self.slots.len() {
            return;
        }
        if self.slots[slot_idx]
            .session
            .as_ref()
            .is_none_or(|s| s.id() != session.id())
        {
            return;
        }
        match event {
            ext_image_copy_capture_session_v1::Event::BufferSize { width, height } => {
                self.slots[slot_idx].buf_width = width;
                self.slots[slot_idx].buf_height = height;
            }
            ext_image_copy_capture_session_v1::Event::ShmFormat { format } => {
                let WEnum::Value(fmt) = format else { return };
                let slot = &mut self.slots[slot_idx];
                if !slot.shm_formats_in_batch {
                    slot.shm_formats_in_batch = true;
                    slot.shm_format = None;
                    slot.shm_format_priority = 0;
                }
                let Some(info) = classify_shm_format(fmt, false) else {
                    return;
                };
                if info.priority <= slot.shm_format_priority {
                    return;
                }
                slot.shm_format = Some(fmt);
                slot.shm_format_priority = info.priority;
            }
            ext_image_copy_capture_session_v1::Event::DmabufDevice { device } => {
                if device.len() == std::mem::size_of::<libc::dev_t>() {
                    let mut raw = [0u8; std::mem::size_of::<libc::dev_t>()];
                    raw.copy_from_slice(&device);
                    self.slots[slot_idx].dmabuf_dev_id = Some(libc::dev_t::from_ne_bytes(raw));
                }
            }
            ext_image_copy_capture_session_v1::Event::DmabufFormat { format, modifiers } => {
                let vk_mods: Option<&[u64]> = if !self.has_gpu_device {
                    None
                } else {
                    dmabuf::format_info(format).map(|info| match info.wgpu_format {
                        wgpu::TextureFormat::Bgra8Unorm => self.vk_bgra_mods.as_slice(),
                        wgpu::TextureFormat::Rgba8Unorm => self.vk_rgba_mods.as_slice(),
                        _ => &[][..],
                    })
                };
                let slot = &mut self.slots[slot_idx];
                if !slot.dmabuf_formats_in_batch {
                    slot.dmabuf_formats_in_batch = true;
                    slot.dmabuf_format = None;
                    slot.dmabuf_format_priority = 0;
                    slot.dmabuf_modifiers.clear();
                    slot.dmabuf_has_linear = false;
                }
                record_dmabuf_format(slot, format, &modifiers, vk_mods);
            }
            ext_image_copy_capture_session_v1::Event::Done => {
                self.slots[slot_idx].dmabuf_formats_in_batch = false;
                self.slots[slot_idx].shm_formats_in_batch = false;
                if self.slots[slot_idx].frame.is_some() {
                    let size_changed = self.slots[slot_idx].buf_width
                        != self.slots[slot_idx].in_flight_width
                        || self.slots[slot_idx].buf_height != self.slots[slot_idx].in_flight_height;
                    if size_changed && self.streaming {
                        if !self.restart_session_keep_front(slot_idx, qh) {
                            self.slots[slot_idx].schedule_restart();
                        }
                    } else {
                        self.slots[slot_idx].constraints_dirty = true;
                    }
                } else {
                    self.submit_capture_frame(slot_idx, qh);
                }
            }
            ext_image_copy_capture_session_v1::Event::Stopped => {
                self.slots[slot_idx].handle_capture_failure(self.streaming);
            }
            _ => {}
        }
    }

    pub(crate) fn on_frame_event(
        &mut self,
        slot_idx: usize,
        frame: &ExtImageCopyCaptureFrameV1,
        event: ext_image_copy_capture_frame_v1::Event,
        qh: &QueueHandle<WaylandState>,
    ) {
        if slot_idx >= self.slots.len() {
            return;
        }
        match event {
            ext_image_copy_capture_frame_v1::Event::Ready => {
                let slot = &mut self.slots[slot_idx];
                if slot.frame.as_ref().is_none_or(|f| f.id() != frame.id()) {
                    return;
                }
                if let Some(f) = slot.frame.take() {
                    f.destroy();
                }
                slot.in_flight_width = 0;
                slot.in_flight_height = 0;

                match slot.capture_backend {
                    BufferBackend::DmaBuf => {
                        if slot.dmabuf_has_front {
                            slot.dmabuf_prev_idx = slot.dmabuf_front_idx;
                            slot.dmabuf_has_prev = true;
                        }
                        slot.dmabuf_front_idx = slot.dmabuf_capture_idx;
                        slot.dmabuf_has_front = true;
                        slot.active_backend = BufferBackend::DmaBuf;
                    }
                    BufferBackend::Shm => {
                        slot.front_idx = slot.capture_idx;
                        slot.capture_idx = (slot.capture_idx + 1) % SHM_RING_LEN;
                        slot.has_front = true;
                        slot.gpu_dirty = true;
                        slot.active_backend = BufferBackend::Shm;
                    }
                    BufferBackend::None => {}
                }

                slot.capturing = false;
                slot.retry_count = 0;
                slot.retry_after = None;
                slot.needs_restart = false;
                if !self.streaming {
                    slot.release_session_keep_front();
                }
                self.ready_revision = self.ready_revision.wrapping_add(1);
                self.dirty = true;
            }
            ext_image_copy_capture_frame_v1::Event::Failed { reason } => {
                {
                    let slot = &mut self.slots[slot_idx];
                    if slot.frame.as_ref().is_none_or(|f| f.id() != frame.id()) {
                        return;
                    }
                    if let Some(f) = slot.frame.take() {
                        f.destroy();
                    }
                    slot.in_flight_width = 0;
                    slot.in_flight_height = 0;
                }

                let reason = match reason {
                    WEnum::Value(r) => r,
                    WEnum::Unknown(_) => ext_image_copy_capture_frame_v1::FailureReason::Unknown,
                };
                if reason == ext_image_copy_capture_frame_v1::FailureReason::BufferConstraints
                    && self.streaming
                {
                    if !self.restart_session_keep_front(slot_idx, qh) {
                        self.slots[slot_idx].schedule_restart();
                    }
                } else if self.slots[slot_idx].capture_backend == BufferBackend::DmaBuf
                    && reason == ext_image_copy_capture_frame_v1::FailureReason::Unknown
                    && self.streaming
                {
                    let has_shm = self.shm.is_some() && self.slots[slot_idx].shm_format.is_some();
                    let slot = &mut self.slots[slot_idx];
                    slot.capturing = false;
                    if !slot.dmabuf_linear_only && slot.dmabuf_has_linear {
                        log::warn!("capture: dmabuf frame failed, retrying linear");
                        slot.dmabuf_linear_only = true;
                        slot.constraints_dirty = true;
                    } else if has_shm {
                        log::warn!("capture: dmabuf frame failed, falling back to shm");
                        slot.dmabuf_disabled = true;
                        slot.constraints_dirty = true;
                    } else {
                        slot.handle_capture_failure(true);
                    }
                } else {
                    self.slots[slot_idx].handle_capture_failure(self.streaming);
                }
            }
            _ => {}
        }
    }

    fn restart_session_keep_front(
        &mut self,
        slot_idx: usize,
        qh: &QueueHandle<WaylandState>,
    ) -> bool {
        let Some(source) = self.slots[slot_idx].source.clone() else {
            return self.start_slot_capture_keep_front(slot_idx, qh);
        };
        let Some(capture_mgr) = &self.capture_mgr else {
            return false;
        };

        let slot = &mut self.slots[slot_idx];
        if let Some(frame) = slot.frame.take() {
            frame.destroy();
        }
        if let Some(session) = slot.session.take() {
            session.destroy();
        }
        slot.in_flight_width = 0;
        slot.in_flight_height = 0;
        slot.reset_pending_constraints();
        slot.dmabuf_formats_in_batch = false;
        slot.shm_formats_in_batch = false;
        slot.constraints_dirty = false;
        slot.capturing = true;

        let session = capture_mgr.create_session(
            &source,
            ext_image_copy_capture_manager_v1::Options::empty(),
            qh,
            slot_idx,
        );
        slot.session = Some(session);
        true
    }

    fn start_slot_capture_keep_front(
        &mut self,
        slot_idx: usize,
        qh: &QueueHandle<WaylandState>,
    ) -> bool {
        let Some(handle) = self.slots[slot_idx].handle.clone() else {
            return false;
        };
        let (Some(source_mgr), Some(capture_mgr)) = (&self.source_mgr, &self.capture_mgr) else {
            return false;
        };

        let slot = &mut self.slots[slot_idx];
        slot.release_session_keep_front();
        slot.capturing = true;

        let source = source_mgr.create_source(&handle, qh, ());
        let session = capture_mgr.create_session(
            &source,
            ext_image_copy_capture_manager_v1::Options::empty(),
            qh,
            slot_idx,
        );
        slot.source = Some(source);
        slot.session = Some(session);
        true
    }

    fn start_slot_capture(&mut self, slot_idx: usize, qh: &QueueHandle<WaylandState>) -> bool {
        self.slots[slot_idx].release_capture_resources();
        self.start_slot_capture_keep_front(slot_idx, qh)
    }

    fn submit_capture_frame(&mut self, slot_idx: usize, qh: &QueueHandle<WaylandState>) {
        let (w, h) = (
            self.slots[slot_idx].buf_width,
            self.slots[slot_idx].buf_height,
        );
        if w == 0 || h == 0 || w > MAX_CAPTURE_DIM_PX || h > MAX_CAPTURE_DIM_PX {
            self.slots[slot_idx].handle_capture_failure(self.streaming);
            return;
        }

        if !force_shm_mode()
            && !self.slots[slot_idx].dmabuf_disabled
            && self.dmabuf_mgr.is_some()
            && self.slots[slot_idx].dmabuf_format.is_some()
        {
            if self.submit_next_dmabuf_frame(slot_idx, qh) {
                return;
            }
            if !self.slots[slot_idx].dmabuf_linear_only && self.slots[slot_idx].dmabuf_has_linear {
                self.slots[slot_idx].dmabuf_linear_only = true;
                if self.submit_next_dmabuf_frame(slot_idx, qh) {
                    return;
                }
            }
            log::warn!("capture: dmabuf allocation failed, falling back to shm");
            self.slots[slot_idx].dmabuf_disabled = true;
        }

        if self.shm.is_none() || self.slots[slot_idx].shm_format.is_none() {
            self.slots[slot_idx].handle_capture_failure(self.streaming);
            return;
        }

        let shm_idx = self.slots[slot_idx].pick_free_shm_index();
        self.slots[slot_idx].capture_idx = shm_idx;
        self.submit_next_shm_frame(slot_idx, qh);
    }

    fn submit_next_dmabuf_frame(
        &mut self,
        slot_idx: usize,
        qh: &QueueHandle<WaylandState>,
    ) -> bool {
        let Some(dmabuf_mgr) = self.dmabuf_mgr.clone() else {
            return false;
        };
        let Some(session) = self.slots[slot_idx].session.clone() else {
            return false;
        };
        let Some(drm_format) = self.slots[slot_idx].dmabuf_format else {
            return false;
        };
        if self.slots[slot_idx].frame.is_some() {
            return true;
        }

        let dev_id = self.slots[slot_idx].dmabuf_dev_id;
        let Some(gbm) = self.gbm_dev.ensure_open(dev_id) else {
            return false;
        };

        let slot = &mut self.slots[slot_idx];
        let capture_idx = slot.pick_free_dmabuf_index();
        let linear_only = slot.dmabuf_linear_only;
        let width = slot.buf_width;
        let height = slot.buf_height;

        let back = &mut slot.dmabuf_buffers[capture_idx];
        if !back.matches(width, height, drm_format, linear_only) {
            if !back.allocate(
                gbm,
                &dmabuf_mgr,
                width,
                height,
                drm_format,
                &slot.dmabuf_modifiers,
                linear_only,
                qh,
            ) {
                return false;
            }
        } else {
            // Drop cached Vulkan/wgpu import before the compositor overwrites this DMA-BUF
            // so the next acquire_texture_view re-imports with PREINITIALIZED and a fresh barrier.
            back.release_gpu();
        }

        let Some(wl_buf) = back.wl_buffer.clone() else {
            return false;
        };
        let bw = back.width;
        let bh = back.height;

        slot.dmabuf_capture_idx = capture_idx;
        slot.attach_and_capture_frame(
            slot_idx,
            &session,
            CaptureFrameBuffer {
                wl_buf: &wl_buf,
                width: bw,
                height: bh,
                backend: BufferBackend::DmaBuf,
            },
            qh,
        );
        true
    }

    fn submit_next_shm_frame(&mut self, slot_idx: usize, qh: &QueueHandle<WaylandState>) {
        let (Some(shm), Some(session), Some(fmt)) = (
            self.shm.clone(),
            self.slots[slot_idx].session.clone(),
            self.slots[slot_idx].shm_format,
        ) else {
            self.slots[slot_idx].handle_capture_failure(self.streaming);
            return;
        };
        if self.slots[slot_idx].frame.is_some() {
            return;
        }

        let slot = &mut self.slots[slot_idx];
        let capture_idx = slot.capture_idx;
        let width = slot.buf_width;
        let height = slot.buf_height;

        let back = &mut slot.shm_buffers[capture_idx];
        if !back.matches(width, height, fmt) && !back.allocate(&shm, width, height, fmt, qh) {
            slot.handle_capture_failure(self.streaming);
            return;
        }

        let Some(wl_buf) = back.wl_buffer.clone() else {
            slot.handle_capture_failure(self.streaming);
            return;
        };
        let bw = back.width;
        let bh = back.height;

        slot.attach_and_capture_frame(
            slot_idx,
            &session,
            CaptureFrameBuffer {
                wl_buf: &wl_buf,
                width: bw,
                height: bh,
                backend: BufferBackend::Shm,
            },
            qh,
        );
    }
}

impl Drop for ToplevelCapture {
    fn drop(&mut self) {
        self.streaming = false;
        for slot in &mut self.slots {
            slot.release_capture_resources();
            if let Some(handle) = slot.handle.take() {
                handle.destroy();
            }
        }
        self.slots.clear();
        if let Some(mgr) = self.capture_mgr.take() {
            mgr.destroy();
        }
        if let Some(mgr) = self.source_mgr.take() {
            mgr.destroy();
        }
        if let Some(list) = self.toplevel_list.take() {
            list.destroy();
        }
        self.dmabuf_mgr = None;
        self.shm = None;
        self.dirty = false;
    }
}

fn record_dmabuf_format(
    slot: &mut CaptureSlot,
    drm_format: u32,
    modifiers_bytes: &[u8],
    vk_modifiers: Option<&[u64]>,
) {
    let Some(info) = dmabuf::format_info(drm_format) else {
        return;
    };
    if info.priority <= slot.dmabuf_format_priority {
        return;
    }

    let mut valid_mods = Vec::new();
    let mut has_linear = false;

    for chunk in modifiers_bytes.as_chunks::<8>().0.iter().take(1024) {
        let mod_val = u64::from_ne_bytes(*chunk);
        if mod_val == DRM_FORMAT_MOD_INVALID {
            continue;
        }
        if let Some(allowed) = vk_modifiers
            && !allowed.contains(&mod_val)
        {
            continue;
        }
        if mod_val == DRM_FORMAT_MOD_LINEAR {
            has_linear = true;
        }
        if valid_mods.len() < MAX_MODIFIERS {
            valid_mods.push(mod_val);
        }
    }

    if valid_mods.is_empty() {
        return;
    }

    slot.dmabuf_format = Some(drm_format);
    slot.dmabuf_format_priority = info.priority;
    slot.dmabuf_modifiers = valid_mods;
    slot.dmabuf_has_linear = has_linear;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pick_free_dmabuf_index_avoids_front_and_prev() {
        let mut slot = CaptureSlot::default();
        assert_eq!(slot.pick_free_dmabuf_index(), 0);

        slot.dmabuf_has_front = true;
        slot.dmabuf_front_idx = 0;
        assert_eq!(slot.pick_free_dmabuf_index(), 1);

        slot.dmabuf_has_prev = true;
        slot.dmabuf_prev_idx = 0;
        slot.dmabuf_front_idx = 1;
        assert_eq!(slot.pick_free_dmabuf_index(), 2);

        slot.dmabuf_prev_idx = 1;
        slot.dmabuf_front_idx = 2;
        assert_eq!(slot.pick_free_dmabuf_index(), 0);
    }

    #[test]
    fn record_dmabuf_format_filters_invalid_and_tracks_linear() {
        let mut slot = CaptureSlot::default();
        let invalid_bytes = DRM_FORMAT_MOD_INVALID.to_ne_bytes();
        record_dmabuf_format(
            &mut slot,
            drm_fourcc::DrmFourcc::Argb8888 as u32,
            &invalid_bytes,
            None,
        );
        assert!(slot.dmabuf_format.is_none());

        let mut mixed = Vec::new();
        mixed.extend_from_slice(&DRM_FORMAT_MOD_INVALID.to_ne_bytes());
        mixed.extend_from_slice(&0x0300_0000_0060_6010u64.to_ne_bytes());
        mixed.extend_from_slice(&DRM_FORMAT_MOD_LINEAR.to_ne_bytes());
        let vk_allowed = [DRM_FORMAT_MOD_LINEAR];
        let xrgb = drm_fourcc::DrmFourcc::Xrgb8888 as u32;
        record_dmabuf_format(&mut slot, xrgb, &mixed, Some(&vk_allowed));
        assert_eq!(slot.dmabuf_format, Some(xrgb));
        assert_eq!(slot.dmabuf_modifiers.len(), 1);
        assert!(slot.dmabuf_has_linear);
    }
}
