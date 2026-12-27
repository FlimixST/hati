//! Window and output capture over `ext-image-copy-capture-v1`, `zwlr-screencopy-v1`,
//! DMA-BUF, and `wl_shm`.

pub mod damage;
pub mod dmabuf;
pub mod output;
pub mod toplevel;

use wayland_client::protocol::wl_shm;

pub use damage::{BufferDamage, DAMAGE_RECTS_MAX, DamageRect};
pub use dmabuf::{
    DRM_FORMAT_MOD_INVALID, DRM_FORMAT_MOD_LINEAR, DmaBufBuffer, DmaBufFormatInfo, GbmDevice,
    MAX_MODIFIERS, MAX_PLANES, format_info, query_vulkan_dmabuf_modifiers,
};
pub use output::{OutputCaptureError, capture_output_rgba, capture_output_rgba_screencopy};
pub use toplevel::{CaptureBackend, CaptureFrame, CaptureManager, CaptureSlot, SLOTS_MAX};

pub const MAX_CAPTURE_DIM_PX: u32 = 8192;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ShmFormatInfo {
    pub format: wl_shm::Format,
    pub wgpu_format: wgpu::TextureFormat,
    pub bpp: u8,
    pub bgra: bool,
    pub force_opaque: bool,
    pub priority: u8,
}

pub(crate) fn classify_shm_format(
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

/// Converts a 3- or 4-byte SHM buffer into tightly packed 8-bit RGBA pixels.
/// Handles row stride padding and optional vertical flip (`y_invert`).
pub(crate) fn swizzle_shm_to_rgba(
    src: &[u8],
    width: u32,
    height: u32,
    stride: u32,
    info: ShmFormatInfo,
    y_invert: bool,
) -> Option<Vec<u8>> {
    let w = usize::try_from(width).ok()?;
    let h = usize::try_from(height).ok()?;
    let stride_usize = usize::try_from(stride).ok()?;
    let bpp = usize::from(info.bpp);
    let min_row_bytes = w.checked_mul(bpp)?;
    if stride_usize < min_row_bytes {
        return None;
    }
    let required_src = stride_usize.checked_mul(h)?;
    if src.len() < required_src {
        return None;
    }
    let rgba_len = w.checked_mul(h)?.checked_mul(4)?;
    let mut dst = vec![0u8; rgba_len];

    for row in 0..h {
        let src_row = if y_invert { h - 1 - row } else { row };
        let src_line = &src[src_row * stride_usize..src_row * stride_usize + min_row_bytes];
        let dst_line = &mut dst[row * w * 4..(row + 1) * w * 4];
        if bpp == 4 {
            for x in 0..w {
                let s = x * 4;
                let d = x * 4;
                if info.bgra {
                    dst_line[d] = src_line[s + 2];
                    dst_line[d + 1] = src_line[s + 1];
                    dst_line[d + 2] = src_line[s];
                } else {
                    dst_line[d] = src_line[s];
                    dst_line[d + 1] = src_line[s + 1];
                    dst_line[d + 2] = src_line[s + 2];
                }
                dst_line[d + 3] = if info.force_opaque {
                    255
                } else {
                    src_line[s + 3]
                };
            }
        } else {
            for x in 0..w {
                let s = x * 3;
                let d = x * 4;
                if info.bgra {
                    dst_line[d] = src_line[s + 2];
                    dst_line[d + 1] = src_line[s + 1];
                    dst_line[d + 2] = src_line[s];
                } else {
                    dst_line[d] = src_line[s];
                    dst_line[d + 1] = src_line[s + 1];
                    dst_line[d + 2] = src_line[s + 2];
                }
                dst_line[d + 3] = 255;
            }
        }
    }
    Some(dst)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swizzle_handles_bgra_force_opaque_stride_and_y_invert() {
        let info = classify_shm_format(wl_shm::Format::Xrgb8888, true).expect("xrgb8888");
        // 1x2 image with stride=8 (4 bytes padding per row):
        // row 0: B=10, G=20, R=30, X=0
        // row 1: B=40, G=50, R=60, X=0
        let src = [10, 20, 30, 0, 99, 99, 99, 99, 40, 50, 60, 0, 88, 88, 88, 88];
        let normal = swizzle_shm_to_rgba(&src, 1, 2, 8, info, false).expect("normal");
        assert_eq!(normal, vec![30, 20, 10, 255, 60, 50, 40, 255]);

        let flipped = swizzle_shm_to_rgba(&src, 1, 2, 8, info, true).expect("flipped");
        assert_eq!(flipped, vec![60, 50, 40, 255, 30, 20, 10, 255]);
    }

    #[test]
    fn swizzle_expands_24bit_rgb_and_bgr_to_opaque_rgba() {
        let bgr = classify_shm_format(wl_shm::Format::Bgr888, false).expect("bgr888");
        let out = swizzle_shm_to_rgba(&[1, 2, 3], 1, 1, 3, bgr, false).expect("bgr");
        assert_eq!(out, vec![1, 2, 3, 255]);

        let rgb = classify_shm_format(wl_shm::Format::Rgb888, false).expect("rgb888");
        let out = swizzle_shm_to_rgba(&[1, 2, 3], 1, 1, 3, rgb, false).expect("rgb");
        assert_eq!(out, vec![3, 2, 1, 255]);
    }
}
