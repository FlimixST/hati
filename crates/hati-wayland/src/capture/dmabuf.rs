//! GBM DMA-BUF allocation and Vulkan external-memory import into `wgpu`.

use std::fs::{File, OpenOptions};
use std::os::fd::{AsFd, AsRawFd, FromRawFd, IntoRawFd, OwnedFd};
use std::os::linux::fs::MetadataExt;
use std::path::Path;

use ash::vk;
use drm_fourcc::DrmFourcc;
use gbm::{BufferObject, BufferObjectFlags, Format as GbmFormat, Modifier as GbmModifier};
use wayland_client::QueueHandle;
use wayland_client::protocol::wl_buffer::WlBuffer;
use wayland_protocols::wp::linux_dmabuf::zv1::client::zwp_linux_buffer_params_v1;
use wayland_protocols::wp::linux_dmabuf::zv1::client::zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1;

use crate::wayland::WaylandState;

pub const MAX_PLANES: usize = 3;
pub const MAX_MODIFIERS: usize = 64;

pub const DRM_FORMAT_MOD_LINEAR: u64 = 0;
pub const DRM_FORMAT_MOD_INVALID: u64 = 0x00ff_ffff_ffff_ffff;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DmaBufFormatInfo {
    pub wgpu_format: wgpu::TextureFormat,
    pub vk_format: vk::Format,
    pub force_opaque: bool,
    pub priority: u8,
}

pub fn format_info(drm_format: u32) -> Option<DmaBufFormatInfo> {
    match DrmFourcc::try_from(drm_format).ok()? {
        DrmFourcc::Argb8888 => Some(DmaBufFormatInfo {
            wgpu_format: wgpu::TextureFormat::Bgra8Unorm,
            vk_format: vk::Format::B8G8R8A8_UNORM,
            force_opaque: false,
            priority: 4,
        }),
        DrmFourcc::Xrgb8888 => Some(DmaBufFormatInfo {
            wgpu_format: wgpu::TextureFormat::Bgra8Unorm,
            vk_format: vk::Format::B8G8R8A8_UNORM,
            force_opaque: true,
            priority: 3,
        }),
        DrmFourcc::Abgr8888 => Some(DmaBufFormatInfo {
            wgpu_format: wgpu::TextureFormat::Rgba8Unorm,
            vk_format: vk::Format::R8G8B8A8_UNORM,
            force_opaque: false,
            priority: 2,
        }),
        DrmFourcc::Xbgr8888 => Some(DmaBufFormatInfo {
            wgpu_format: wgpu::TextureFormat::Rgba8Unorm,
            vk_format: vk::Format::R8G8B8A8_UNORM,
            force_opaque: true,
            priority: 1,
        }),
        _ => None,
    }
}

/// Cached DRM render node and GBM allocator device for DMA-BUF allocation.
pub struct GbmDevice {
    device: Option<gbm::Device<File>>,
    dev_id: Option<libc::dev_t>,
}

impl Default for GbmDevice {
    fn default() -> Self {
        Self::new()
    }
}

impl GbmDevice {
    pub fn new() -> Self {
        Self {
            device: None,
            dev_id: None,
        }
    }

    pub fn ensure_open(&mut self, dev_id: Option<libc::dev_t>) -> Option<&gbm::Device<File>> {
        if self.device.is_some() {
            match dev_id {
                Some(want) if self.dev_id == Some(want) => return self.device.as_ref(),
                None => return self.device.as_ref(),
                _ => {}
            }
        }

        self.device = None;
        self.dev_id = None;
        let file = open_drm_node(dev_id)?;
        let actual_dev_id = rustix::fs::fstat(&file)
            .ok()
            .and_then(|st| libc::dev_t::try_from(st.st_rdev).ok());
        let gbm = gbm::Device::new(file).ok()?;
        self.device = Some(gbm);
        self.dev_id = actual_dev_id;
        self.device.as_ref()
    }
}

impl Drop for GbmDevice {
    fn drop(&mut self) {
        self.device = None;
        self.dev_id = None;
    }
}

fn open_drm_node(dev_id: Option<libc::dev_t>) -> Option<File> {
    if let Some(want) = dev_id
        && let Some(file) = open_matching_dri_node(want)
    {
        return Some(file);
    }
    open_rdwr(Path::new("/dev/dri/renderD128"))
}

fn open_matching_dri_node(want: libc::dev_t) -> Option<File> {
    let entries = std::fs::read_dir("/dev/dri").ok()?;
    let mut primary_match = None;
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = std::fs::metadata(&path) else {
            continue;
        };
        if meta.st_rdev() as libc::dev_t != want {
            continue;
        }
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with("renderD") {
            if let Some(file) = open_rdwr(&path) {
                return Some(file);
            }
        } else if name.starts_with("card") && primary_match.is_none() {
            primary_match = Some(path);
        }
    }
    if let Some(path) = primary_match {
        return open_rdwr(&path);
    }
    None
}

fn open_rdwr(path: &Path) -> Option<File> {
    OpenOptions::new().read(true).write(true).open(path).ok()
}

/// Queries Vulkan DRM format modifiers usable as sampled images for `format`.
pub fn query_vulkan_dmabuf_modifiers(
    device: &wgpu::Device,
    format: wgpu::TextureFormat,
) -> Vec<u64> {
    let vk_format = match format {
        wgpu::TextureFormat::Bgra8Unorm => vk::Format::B8G8R8A8_UNORM,
        wgpu::TextureFormat::Rgba8Unorm => vk::Format::R8G8B8A8_UNORM,
        _ => return Vec::new(),
    };

    // SAFETY: as_hal provides read-only access to the live Vulkan instance and physical device.
    unsafe {
        device.as_hal::<wgpu::hal::api::Vulkan, _, _>(|hal_dev| {
            let Some(hal_dev) = hal_dev else {
                return Vec::new();
            };
            let has_mod_ext = hal_dev
                .enabled_device_extensions()
                .contains(&ash::ext::image_drm_format_modifier::NAME);
            if !has_mod_ext {
                return Vec::new();
            }

            let instance = hal_dev.shared_instance().raw_instance();
            let phys = hal_dev.raw_physical_device();

            let mut list = vk::DrmFormatModifierPropertiesListEXT::default();
            let mut props = vk::FormatProperties2::default().push_next(&mut list);
            instance.get_physical_device_format_properties2(phys, vk_format, &mut props);

            let count = list.drm_format_modifier_count as usize;
            if count == 0 {
                return Vec::new();
            }

            let mut raw_mods = vec![vk::DrmFormatModifierPropertiesEXT::default(); count];
            let mut list = vk::DrmFormatModifierPropertiesListEXT::default()
                .drm_format_modifier_properties(&mut raw_mods);
            let mut props = vk::FormatProperties2::default().push_next(&mut list);
            instance.get_physical_device_format_properties2(phys, vk_format, &mut props);

            raw_mods
                .into_iter()
                .filter(|m| {
                    m.drm_format_modifier_tiling_features
                        .contains(vk::FormatFeatureFlags::SAMPLED_IMAGE)
                        && m.drm_format_modifier_plane_count > 0
                        && m.drm_format_modifier_plane_count as usize <= MAX_PLANES
                })
                .map(|m| m.drm_format_modifier)
                .take(MAX_MODIFIERS)
                .collect()
        })
    }
}

pub struct DmaBufBuffer {
    bo: Option<BufferObject<()>>,
    pub wl_buffer: Option<WlBuffer>,
    plane_fds: Vec<OwnedFd>,
    offsets: [u64; MAX_PLANES],
    strides: [u32; MAX_PLANES],
    pub plane_count: u32,
    pub width: u32,
    pub height: u32,
    pub drm_format: u32,
    pub modifier: u64,
    pub wgpu_format: wgpu::TextureFormat,
    vk_format: vk::Format,
    pub force_opaque: bool,
    linear_only: bool,
    gpu_tex: Option<wgpu::Texture>,
    gpu_view: Option<wgpu::TextureView>,
}

impl Default for DmaBufBuffer {
    fn default() -> Self {
        Self::new()
    }
}

impl DmaBufBuffer {
    pub fn new() -> Self {
        Self {
            bo: None,
            wl_buffer: None,
            plane_fds: Vec::new(),
            offsets: [0; MAX_PLANES],
            strides: [0; MAX_PLANES],
            plane_count: 0,
            width: 0,
            height: 0,
            drm_format: 0,
            modifier: DRM_FORMAT_MOD_INVALID,
            wgpu_format: wgpu::TextureFormat::Bgra8Unorm,
            vk_format: vk::Format::B8G8R8A8_UNORM,
            force_opaque: true,
            linear_only: false,
            gpu_tex: None,
            gpu_view: None,
        }
    }

    pub fn release_gpu(&mut self) {
        self.gpu_view = None;
        self.gpu_tex = None;
    }

    pub fn deinit(&mut self) {
        self.release_gpu();
        if let Some(buf) = self.wl_buffer.take() {
            buf.destroy();
        }
        self.plane_fds.clear();
        self.bo = None;
        self.offsets = [0; MAX_PLANES];
        self.strides = [0; MAX_PLANES];
        self.plane_count = 0;
        self.width = 0;
        self.height = 0;
        self.drm_format = 0;
        self.modifier = DRM_FORMAT_MOD_INVALID;
        self.linear_only = false;
    }

    pub fn matches(&self, width: u32, height: u32, drm_format: u32, linear_only: bool) -> bool {
        if self.wl_buffer.is_none() || self.bo.is_none() {
            return false;
        }
        if self.width != width || self.height != height || self.drm_format != drm_format {
            return false;
        }
        if linear_only && self.modifier != DRM_FORMAT_MOD_LINEAR {
            return false;
        }
        self.linear_only == linear_only
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn allocate(
        &mut self,
        gbm: &gbm::Device<File>,
        dmabuf_mgr: &ZwpLinuxDmabufV1,
        width: u32,
        height: u32,
        drm_format: u32,
        modifiers: &[u64],
        linear_only: bool,
        qh: &QueueHandle<WaylandState>,
    ) -> bool {
        if width == 0 || height == 0 {
            return false;
        }
        let (Ok(width_i32), Ok(height_i32)) = (i32::try_from(width), i32::try_from(height)) else {
            return false;
        };
        let Some(info) = format_info(drm_format) else {
            return false;
        };
        let Ok(gbm_fmt) = GbmFormat::try_from(drm_format) else {
            return false;
        };

        self.deinit();

        let Some(bo) = allocate_bo(gbm, width, height, gbm_fmt, modifiers, linear_only) else {
            return false;
        };

        let modifier = u64::from(bo.modifier());
        if modifier == DRM_FORMAT_MOD_INVALID {
            return false;
        }

        let plane_count = bo.plane_count();
        if plane_count == 0 || plane_count as usize > MAX_PLANES {
            return false;
        }

        let Some((plane_fds, offsets, strides)) = extract_planes(&bo, plane_count) else {
            return false;
        };

        let Some(wl_buf) = create_wl_dmabuf(
            dmabuf_mgr, width_i32, height_i32, drm_format, modifier, &plane_fds, &offsets,
            &strides, qh,
        ) else {
            return false;
        };

        self.bo = Some(bo);
        self.wl_buffer = Some(wl_buf);
        self.plane_fds = plane_fds;
        self.offsets = offsets;
        self.strides = strides;
        self.plane_count = plane_count;
        self.width = width;
        self.height = height;
        self.drm_format = drm_format;
        self.modifier = modifier;
        self.wgpu_format = info.wgpu_format;
        self.vk_format = info.vk_format;
        self.force_opaque = info.force_opaque;
        self.linear_only = linear_only;
        true
    }

    /// Imports this DMA-BUF into `wgpu::Device` via Vulkan external memory and returns a view.
    pub fn acquire_texture_view(&mut self, device: &wgpu::Device) -> Option<wgpu::TextureView> {
        if self.plane_count == 0 || self.plane_fds.is_empty() {
            return None;
        }

        if self.gpu_view.is_none() || self.gpu_tex.is_none() {
            self.release_gpu();
            let (tex, view) = import_dmabuf_into_wgpu(
                device,
                self.width,
                self.height,
                self.wgpu_format,
                self.vk_format,
                self.modifier,
                &self.plane_fds,
                &self.offsets[..self.plane_count as usize],
                &self.strides[..self.plane_count as usize],
            )?;
            self.gpu_tex = Some(tex);
            self.gpu_view = Some(view);
        }

        self.gpu_view.clone()
    }
}

impl Drop for DmaBufBuffer {
    fn drop(&mut self) {
        self.deinit();
    }
}

fn extract_planes(
    bo: &BufferObject<()>,
    plane_count: u32,
) -> Option<(Vec<OwnedFd>, [u64; MAX_PLANES], [u32; MAX_PLANES])> {
    let mut plane_fds = Vec::with_capacity(plane_count as usize);
    let mut offsets = [0u64; MAX_PLANES];
    let mut strides = [0u32; MAX_PLANES];

    for idx in 0..plane_count as usize {
        let plane_i = i32::try_from(idx).ok()?;
        let fd = if plane_count == 1 {
            bo.fd()
        } else {
            bo.fd_for_plane(plane_i)
        }
        .ok()?;
        let stride = if plane_count == 1 {
            bo.stride()
        } else {
            bo.stride_for_plane(plane_i)
        };
        if stride == 0 {
            return None;
        }
        let offset = u64::from(bo.offset(plane_i));
        u32::try_from(offset).ok()?;
        plane_fds.push(fd);
        offsets[idx] = offset;
        strides[idx] = stride;
    }
    Some((plane_fds, offsets, strides))
}

#[allow(clippy::too_many_arguments)]
fn create_wl_dmabuf(
    dmabuf_mgr: &ZwpLinuxDmabufV1,
    width: i32,
    height: i32,
    drm_format: u32,
    modifier: u64,
    plane_fds: &[OwnedFd],
    offsets: &[u64; MAX_PLANES],
    strides: &[u32; MAX_PLANES],
    qh: &QueueHandle<WaylandState>,
) -> Option<WlBuffer> {
    let params = dmabuf_mgr.create_params(qh, ());
    let mod_hi = (modifier >> 32) as u32;
    let mod_lo = modifier as u32;
    for (idx, fd) in plane_fds.iter().enumerate() {
        let Ok(plane_idx) = u32::try_from(idx) else {
            params.destroy();
            return None;
        };
        let Ok(offset_u32) = u32::try_from(offsets[idx]) else {
            params.destroy();
            return None;
        };
        params.add(
            fd.as_fd(),
            plane_idx,
            offset_u32,
            strides[idx],
            mod_hi,
            mod_lo,
        );
    }
    let wl_buf = params.create_immed(
        width,
        height,
        drm_format,
        zwp_linux_buffer_params_v1::Flags::empty(),
        qh,
        (),
    );
    params.destroy();
    Some(wl_buf)
}

fn allocate_bo(
    gbm: &gbm::Device<File>,
    width: u32,
    height: u32,
    fmt: GbmFormat,
    modifiers: &[u64],
    linear_only: bool,
) -> Option<BufferObject<()>> {
    if linear_only {
        let linear = [GbmModifier::Linear];
        if let Ok(bo) = gbm.create_buffer_object_with_modifiers2::<()>(
            width,
            height,
            fmt,
            linear.into_iter(),
            BufferObjectFlags::RENDERING,
        ) {
            return Some(bo);
        }
        return gbm
            .create_buffer_object::<()>(
                width,
                height,
                fmt,
                BufferObjectFlags::RENDERING | BufferObjectFlags::LINEAR,
            )
            .ok();
    }

    if !modifiers.is_empty() {
        let mods = modifiers.iter().copied().map(GbmModifier::from);
        if let Ok(bo) = gbm.create_buffer_object_with_modifiers2::<()>(
            width,
            height,
            fmt,
            mods,
            BufferObjectFlags::RENDERING,
        ) {
            return Some(bo);
        }
    }

    let linear = [GbmModifier::Linear];
    gbm.create_buffer_object_with_modifiers2::<()>(
        width,
        height,
        fmt,
        linear.into_iter(),
        BufferObjectFlags::RENDERING,
    )
    .ok()
}

fn plane_fds_share_buffer(plane_fds: &[OwnedFd]) -> bool {
    let Some(first) = plane_fds.first() else {
        return false;
    };
    if plane_fds.len() == 1 {
        return true;
    }
    let Ok(base) = rustix::fs::fstat(first) else {
        return false;
    };
    plane_fds[1..].iter().all(|fd| {
        rustix::fs::fstat(fd)
            .map(|st| st.st_dev == base.st_dev && st.st_ino == base.st_ino)
            .unwrap_or(false)
    })
}

#[allow(clippy::too_many_arguments)]
fn import_dmabuf_into_wgpu(
    device: &wgpu::Device,
    width: u32,
    height: u32,
    wgpu_format: wgpu::TextureFormat,
    vk_format: vk::Format,
    modifier: u64,
    plane_fds: &[OwnedFd],
    offsets: &[u64],
    strides: &[u32],
) -> Option<(wgpu::Texture, wgpu::TextureView)> {
    // Reject disjoint multi-plane FDs since single-memory bind only imports plane_fds[0].
    if !plane_fds_share_buffer(plane_fds) {
        return None;
    }

    let layouts: Vec<vk::SubresourceLayout> = offsets
        .iter()
        .zip(strides.iter())
        .map(|(&offset, &stride)| vk::SubresourceLayout {
            offset,
            size: 0,
            row_pitch: u64::from(stride),
            array_pitch: 0,
            depth_pitch: 0,
        })
        .collect();

    // SAFETY: Vulkan handles are created on the live wgpu device and freed in the drop callback
    // once wgpu releases the texture; dup_fd transfers ownership to Vulkan on allocate_memory.
    let hal_texture = unsafe {
        device.as_hal::<wgpu::hal::api::Vulkan, _, _>(|hal_dev| {
            let hal_dev = hal_dev?;
            let exts = hal_dev.enabled_device_extensions();
            if !exts.contains(&ash::khr::external_memory_fd::NAME)
                || !exts.contains(&ash::ext::external_memory_dma_buf::NAME)
                || !exts.contains(&ash::ext::image_drm_format_modifier::NAME)
            {
                return None;
            }

            let raw_instance = hal_dev.shared_instance().raw_instance();
            let raw_device = hal_dev.raw_device();
            let phys = hal_dev.raw_physical_device();

            let mut drm_mod_info = vk::ImageDrmFormatModifierExplicitCreateInfoEXT::default()
                .drm_format_modifier(modifier)
                .plane_layouts(&layouts);
            let mut ext_mem_info = vk::ExternalMemoryImageCreateInfo::default()
                .handle_types(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);

            let image_info = vk::ImageCreateInfo::default()
                .image_type(vk::ImageType::TYPE_2D)
                .format(vk_format)
                .extent(vk::Extent3D {
                    width,
                    height,
                    depth: 1,
                })
                .mip_levels(1)
                .array_layers(1)
                .samples(vk::SampleCountFlags::TYPE_1)
                .tiling(vk::ImageTiling::DRM_FORMAT_MODIFIER_EXT)
                .usage(vk::ImageUsageFlags::SAMPLED)
                .sharing_mode(vk::SharingMode::EXCLUSIVE)
                // PREINITIALIZED preserves compositor-written DMA-BUF contents on first transition.
                .initial_layout(vk::ImageLayout::PREINITIALIZED)
                .push_next(&mut ext_mem_info)
                .push_next(&mut drm_mod_info);

            let image = raw_device.create_image(&image_info, None).ok()?;
            let mem_reqs = raw_device.get_image_memory_requirements(image);

            let ext_fd_fn = ash::khr::external_memory_fd::Device::new(raw_instance, raw_device);
            let mut fd_props = vk::MemoryFdPropertiesKHR::default();
            if ext_fd_fn
                .get_memory_fd_properties(
                    vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT,
                    plane_fds[0].as_raw_fd(),
                    &mut fd_props,
                )
                .is_err()
            {
                raw_device.destroy_image(image, None);
                return None;
            }

            let type_bits = mem_reqs.memory_type_bits & fd_props.memory_type_bits;
            let mem_props = raw_instance.get_physical_device_memory_properties(phys);
            let mem_type_index =
                (0..mem_props.memory_type_count).find(|&idx| (type_bits & (1u32 << idx)) != 0);
            let Some(mem_type_index) = mem_type_index else {
                raw_device.destroy_image(image, None);
                return None;
            };

            let Ok(dup_fd) = rustix::io::dup(&plane_fds[0]) else {
                raw_device.destroy_image(image, None);
                return None;
            };
            let raw_dup_fd = dup_fd.into_raw_fd();

            let mut import_info = vk::ImportMemoryFdInfoKHR::default()
                .handle_type(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT)
                .fd(raw_dup_fd);
            let mut dedicated_info = vk::MemoryDedicatedAllocateInfo::default().image(image);
            let alloc_info = vk::MemoryAllocateInfo::default()
                .allocation_size(mem_reqs.size)
                .memory_type_index(mem_type_index)
                .push_next(&mut import_info)
                .push_next(&mut dedicated_info);

            let memory = match raw_device.allocate_memory(&alloc_info, None) {
                Ok(mem) => mem,
                Err(_) => {
                    // Vulkan only takes ownership of raw_dup_fd on success.
                    drop(OwnedFd::from_raw_fd(raw_dup_fd));
                    raw_device.destroy_image(image, None);
                    return None;
                }
            };

            if raw_device.bind_image_memory(image, memory, 0).is_err() {
                raw_device.free_memory(memory, None);
                raw_device.destroy_image(image, None);
                return None;
            }

            let hal_desc = wgpu::hal::TextureDescriptor {
                label: Some("dmabuf-preview"),
                size: wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu_format,
                usage: wgpu::hal::TextureUses::RESOURCE,
                memory_flags: wgpu::hal::MemoryFlags::empty(),
                view_formats: vec![],
            };

            let drop_dev = raw_device.clone();
            let drop_cb: wgpu::hal::DropCallback = Box::new(move || {
                drop_dev.destroy_image(image, None);
                drop_dev.free_memory(memory, None);
            });

            Some(wgpu::hal::vulkan::Device::texture_from_raw(
                image,
                &hal_desc,
                Some(drop_cb),
            ))
        })
    }?;

    let wgpu_desc = wgpu::TextureDescriptor {
        label: Some("dmabuf-preview"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu_format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    };

    // SAFETY: hal_texture was created from this device with matching descriptor metadata.
    let tex = unsafe {
        device.create_texture_from_hal::<wgpu::hal::api::Vulkan>(hal_texture, &wgpu_desc)
    };
    let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
    Some((tex, view))
}
