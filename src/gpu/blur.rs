use std::collections::HashMap;

use mani::gpu::{BlurOptions, Device, KawaseBlur};

pub const BLUR_RADIUS_PX_MAX: f32 = 256.0;
const BLUR_CACHE_ENTRIES_MAX: usize = 64;
const BLUR_CACHE_BYTES_MAX: usize = 64 * 1024 * 1024;
const HALF_RES_THRESHOLD_PX: f32 = 6.0;

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
struct BlurCacheKey {
    source_key: u64,
    radius_bucket: u32,
}

struct CachedBlur {
    _texture: wgpu::Texture,
    view: wgpu::TextureView,
    bytes: usize,
    last_used: u64,
}

/// Bounded LRU cache of GPU Dual Kawase blurred textures backed by `mani::gpu::KawaseBlur`.
pub struct BlurEngine {
    kawase: KawaseBlur,
    cache: HashMap<BlurCacheKey, CachedBlur>,
    cache_bytes: usize,
    tick: u64,
}

impl BlurEngine {
    pub fn new(device: &Device) -> Self {
        Self {
            kawase: KawaseBlur::new(device),
            cache: HashMap::new(),
            cache_bytes: 0,
            tick: 0,
        }
    }

    pub fn blur_cached(
        &mut self,
        device: &Device,
        source_key: u64,
        src_view: &wgpu::TextureView,
        width: u32,
        height: u32,
        radius_px: f32,
    ) -> Option<wgpu::TextureView> {
        if width == 0 || height == 0 {
            return None;
        }
        let clamped = radius_px.clamp(0.5, BLUR_RADIUS_PX_MAX);
        let radius_bucket = (clamped * 2.0).round() as u32;
        let key = BlurCacheKey {
            source_key,
            radius_bucket,
        };
        self.tick = self.tick.wrapping_add(1);
        if let Some(entry) = self.cache.get_mut(&key) {
            entry.last_used = self.tick;
            return Some(entry.view.clone());
        }

        let output = self
            .kawase
            .blur(device, src_view, width, height, blur_options(clamped));
        let bytes = (output.width_px as usize)
            .saturating_mul(output.height_px as usize)
            .saturating_mul(4);
        self.evict_for(bytes);
        let out_view = output.view.clone();
        self.cache_bytes = self.cache_bytes.saturating_add(bytes);
        self.cache.insert(
            key,
            CachedBlur {
                _texture: output.texture,
                view: output.view,
                bytes,
                last_used: self.tick,
            },
        );
        Some(out_view)
    }

    pub fn blur_transient(
        &self,
        device: &Device,
        src_view: &wgpu::TextureView,
        width: u32,
        height: u32,
        radius_px: f32,
    ) -> Option<wgpu::TextureView> {
        if width == 0 || height == 0 {
            return None;
        }
        let clamped = radius_px.clamp(0.5, BLUR_RADIUS_PX_MAX);
        Some(
            self.kawase
                .blur(device, src_view, width, height, blur_options(clamped))
                .view,
        )
    }

    fn evict_for(&mut self, incoming_bytes: usize) {
        while !self.cache.is_empty()
            && (self.cache.len() >= BLUR_CACHE_ENTRIES_MAX
                || self.cache_bytes.saturating_add(incoming_bytes) > BLUR_CACHE_BYTES_MAX)
        {
            let oldest = self
                .cache
                .iter()
                .min_by_key(|(_, entry)| entry.last_used)
                .map(|(k, _)| *k);
            let Some(oldest_key) = oldest else {
                break;
            };
            if let Some(removed) = self.cache.remove(&oldest_key) {
                self.cache_bytes = self.cache_bytes.saturating_sub(removed.bytes);
            }
        }
    }
}

fn blur_options(radius_px: f32) -> BlurOptions {
    BlurOptions {
        radius_px,
        format: wgpu::TextureFormat::Rgba8Unorm,
        half_res_threshold: Some(HALF_RES_THRESHOLD_PX),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blur_engine_caches_by_key_and_radius_bucket() {
        let dev = Device::new().expect("gpu device");
        let mut engine = BlurEngine::new(&dev);

        let w = 64u32;
        let h = 64u32;
        let src_tex = dev.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("test-blur-src"),
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let src_view = src_tex.create_view(&wgpu::TextureViewDescriptor::default());

        let _ = engine
            .blur_cached(&dev, 42, &src_view, w, h, 16.0)
            .expect("first blur");
        assert_eq!(engine.cache.len(), 1);
        let _ = engine
            .blur_cached(&dev, 42, &src_view, w, h, 16.0)
            .expect("cached blur");
        assert_eq!(engine.cache.len(), 1);
        let _ = engine
            .blur_cached(&dev, 42, &src_view, w, h, 24.0)
            .expect("second radius");
        assert_eq!(engine.cache.len(), 2);
        dev.wait_idle();
    }
}
