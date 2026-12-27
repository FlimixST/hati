//! 3D CPU particle simulation (`mani::scene::particles`) rendered as camera-facing billboards in `myth_scene`.

use glam::{Vec3, Vec4};
use mani::anim::AssetServer;
use mani::gpu::BlendMode;
use mani::render3d::myth_resources::image::{ColorSpace, Image, ImageDimension, PixelFormat};
use mani::render3d::myth_resources::texture::{Texture, TextureSampler};
use mani::render3d::myth_resources::{
    AlphaMode, Attribute, Geometry, GeometryHandle, Material, MaterialHandle, Mesh, Side,
    UnlitMaterial, VertexFormat,
};
use mani::scene::{NodeHandle, ParticleConfig, ParticleSystem, Scene};
use slotmap::SlotMap;

use super::EmitterId;
use super::camera::SceneCamera;

const EMITTER_CAPACITY_MAX: usize = 16_384;

/// Billboard shape preset for a particle emitter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ParticleShape {
    #[default]
    Soft,
    Circle,
    Quad,
    Ring,
    Star,
}

/// Configuration for creating a particle emitter in a scene.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EmitterDesc {
    pub capacity: usize,
    pub config: ParticleConfig,
    pub shape: ParticleShape,
    pub blend: BlendMode,
    pub seed: u64,
    pub emitting: bool,
}

impl Default for EmitterDesc {
    fn default() -> Self {
        Self {
            capacity: 512,
            config: ParticleConfig::default(),
            shape: ParticleShape::Soft,
            blend: BlendMode::Additive,
            seed: 1,
            emitting: true,
        }
    }
}

#[derive(Debug)]
struct EmitterEntry {
    system: ParticleSystem,
    shape: ParticleShape,
    blend: BlendMode,
}

/// Manages all particle emitters in a scene and builds camera-facing billboard geometry for `myth_scene`.
#[derive(Debug)]
pub struct SceneParticles {
    emitters: SlotMap<EmitterId, EmitterEntry>,
    billboard_node: Option<NodeHandle>,
    billboard_geom: Option<GeometryHandle>,
    billboard_geom_data: Option<Geometry>,
    billboard_mat: Option<MaterialHandle>,
    positions: Vec<[f32; 3]>,
    normals: Vec<[f32; 3]>,
    uvs: Vec<[f32; 2]>,
    colors: Vec<[f32; 4]>,
    indices: Vec<u32>,
}

impl Default for SceneParticles {
    fn default() -> Self {
        Self::new()
    }
}

impl SceneParticles {
    #[must_use]
    pub fn new() -> Self {
        Self {
            emitters: SlotMap::with_key(),
            billboard_node: None,
            billboard_geom: None,
            billboard_geom_data: None,
            billboard_mat: None,
            positions: Vec::new(),
            normals: Vec::new(),
            uvs: Vec::new(),
            colors: Vec::new(),
            indices: Vec::new(),
        }
    }

    pub fn add_emitter(&mut self, desc: EmitterDesc) -> EmitterId {
        let cap = desc.capacity.clamp(1, EMITTER_CAPACITY_MAX);
        let mut system = ParticleSystem::new(cap, desc.config, desc.seed);
        system.set_emitting(desc.emitting);
        self.emitters.insert(EmitterEntry {
            system,
            shape: desc.shape,
            blend: desc.blend,
        })
    }

    pub fn remove_emitter(&mut self, id: EmitterId) -> bool {
        self.emitters.remove(id).is_some()
    }

    pub fn set_emitting(&mut self, id: EmitterId, emitting: bool) -> bool {
        if let Some(entry) = self.emitters.get_mut(id) {
            entry.system.set_emitting(emitting);
            true
        } else {
            false
        }
    }

    pub fn set_origin(&mut self, id: EmitterId, origin: Vec3) -> bool {
        if let Some(entry) = self.emitters.get_mut(id) {
            entry.system.config.origin = origin;
            true
        } else {
            false
        }
    }

    pub fn emitter_config_mut(&mut self, id: EmitterId) -> Option<&mut ParticleConfig> {
        self.emitters
            .get_mut(id)
            .map(|entry| &mut entry.system.config)
    }

    pub fn burst(&mut self, id: EmitterId, count: usize) -> bool {
        if let Some(entry) = self.emitters.get_mut(id) {
            entry.system.burst(count);
            true
        } else {
            false
        }
    }

    pub fn clear_emitter(&mut self, id: EmitterId) -> bool {
        if let Some(entry) = self.emitters.get_mut(id) {
            entry.system.clear();
            true
        } else {
            false
        }
    }

    #[must_use]
    pub fn alive_count(&self, id: EmitterId) -> usize {
        self.emitters
            .get(id)
            .map_or(0, |entry| entry.system.alive_count())
    }

    #[must_use]
    pub fn total_alive_count(&self) -> usize {
        self.emitters
            .values()
            .map(|entry| entry.system.alive_count())
            .sum()
    }

    /// Advances all emitters by `dt_sec`.
    pub fn update(&mut self, dt_sec: f32) {
        if !dt_sec.is_finite() || dt_sec <= 0.0 {
            return;
        }
        for entry in self.emitters.values_mut() {
            entry.system.update(dt_sec);
        }
    }

    /// Rebuilds the camera-facing billboard mesh in `scene` from all alive particles.
    pub fn sync_to_myth_scene(
        &mut self,
        scene: &mut Scene,
        assets: &AssetServer,
        camera: &SceneCamera,
    ) {
        let total = self.total_alive_count();
        if total == 0 {
            if let Some(node) = self.billboard_node
                && let Some(n) = scene.node_mut(node)
            {
                n.visible = false;
            }
            return;
        }

        let view = camera.view_matrix();
        let right = Vec3::new(view.x_axis.x, view.y_axis.x, view.z_axis.x).normalize_or(Vec3::X);
        let up = Vec3::new(view.x_axis.y, view.y_axis.y, view.z_axis.y).normalize_or(Vec3::Y);
        let normal = right.cross(up).normalize_or(Vec3::Z).to_array();

        self.positions.clear();
        self.normals.clear();
        self.uvs.clear();
        self.colors.clear();
        self.indices.clear();

        self.positions.reserve(total * 4);
        self.normals.reserve(total * 4);
        self.uvs.reserve(total * 4);
        self.colors.reserve(total * 4);
        self.indices.reserve(total * 6);

        for entry in self.emitters.values() {
            let _ = (entry.shape, entry.blend);
            for p in entry.system.gpu_particles() {
                let half = p.size * 0.5;
                if half <= 0.0 {
                    continue;
                }
                let Ok(base) = u32::try_from(self.positions.len()) else {
                    break;
                };
                let center = Vec3::from_array(p.position);
                let rx = right * half;
                let uy = up * half;
                let c = p.color.to_array();

                self.positions.push((center - rx - uy).to_array());
                self.positions.push((center + rx - uy).to_array());
                self.positions.push((center + rx + uy).to_array());
                self.positions.push((center - rx + uy).to_array());

                self.normals.extend_from_slice(&[normal; 4]);
                self.uvs
                    .extend_from_slice(&[[0.0, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 0.0]]);
                self.colors.extend_from_slice(&[c; 4]);
                self.indices.extend_from_slice(&[
                    base,
                    base + 1,
                    base + 2,
                    base,
                    base + 2,
                    base + 3,
                ]);
            }
        }

        if self.indices.is_empty() {
            if let Some(node) = self.billboard_node
                && let Some(n) = scene.node_mut(node)
            {
                n.visible = false;
            }
            return;
        }

        let geom = self.billboard_geom_data.get_or_insert_with(|| {
            let mut g = Geometry::new();
            g.set_attribute(
                "position",
                Attribute::new_planar(&self.positions, VertexFormat::Float32x3),
            );
            g.set_attribute(
                "normal",
                Attribute::new_planar(&self.normals, VertexFormat::Float32x3),
            );
            g.set_attribute(
                "uv",
                Attribute::new_planar(&self.uvs, VertexFormat::Float32x2),
            );
            g.set_attribute(
                "color",
                Attribute::new_planar(&self.colors, VertexFormat::Float32x4),
            );
            g.set_indices_u32(&self.indices);
            g
        });

        if self.billboard_geom.is_some() {
            if let Some(attr) = geom.get_attribute_mut("position") {
                attr.update_data(&self.positions);
            }
            if let Some(attr) = geom.get_attribute_mut("normal") {
                attr.update_data(&self.normals);
            }
            if let Some(attr) = geom.get_attribute_mut("uv") {
                attr.update_data(&self.uvs);
            }
            if let Some(attr) = geom.get_attribute_mut("color") {
                attr.update_data(&self.colors);
            }
            if let Some(idx_attr) = geom.index_attribute_mut() {
                if let Some(arc_vec) = &mut idx_attr.data {
                    let bytes: &[u8] = bytemuck::cast_slice(&self.indices);
                    let vec = std::sync::Arc::make_mut(arc_vec);
                    if vec.len() != bytes.len() {
                        vec.resize(bytes.len(), 0);
                    }
                    vec.copy_from_slice(bytes);
                }
                idx_attr.count = self.indices.len() as u32;
                idx_attr.buffer.version = idx_attr.buffer.version.wrapping_add(1);
            }
        }
        geom.compute_bounding_volume();

        let geom_handle = match self.billboard_geom {
            Some(handle) => {
                assets.geometries.update(handle, geom.clone());
                handle
            }
            None => {
                let handle = assets.geometries.add(geom.clone());
                self.billboard_geom = Some(handle);
                handle
            }
        };

        let mat_handle = match self.billboard_mat {
            Some(handle) => handle,
            None => {
                let soft_tex = create_soft_particle_texture(assets);
                let mat = UnlitMaterial::new(Vec4::ONE)
                    .with_map(soft_tex)
                    .with_alpha_mode(AlphaMode::Blend)
                    .with_side(Side::Double)
                    .with_depth_write(false);
                let handle = assets.materials.add(Material::from(mat));
                self.billboard_mat = Some(handle);
                handle
            }
        };

        match self.billboard_node {
            Some(node) if scene.node(node).is_some() => {
                if let Some(n) = scene.node_mut(node) {
                    n.visible = true;
                }
            }
            _ => {
                let mut mesh = Mesh::new(geom_handle, mat_handle);
                mesh.cast_shadows = false;
                mesh.receive_shadows = false;
                let node = scene.add_mesh(mesh);
                scene.set_name(node, "hati_particles");
                self.billboard_node = Some(node);
            }
        }
    }
}

fn create_soft_particle_texture(
    assets: &AssetServer,
) -> mani::render3d::myth_resources::TextureHandle {
    const SIZE: u32 = 64;
    let mut pixels = Vec::with_capacity((SIZE * SIZE * 4) as usize);
    let half = (SIZE as f32) * 0.5;
    for y in 0..SIZE {
        let dy = (y as f32 + 0.5 - half) / half;
        for x in 0..SIZE {
            let dx = (x as f32 + 0.5 - half) / half;
            let r2 = (dx * dx + dy * dy).min(1.0);
            let falloff = (1.0 - r2).powi(2);
            let alpha = (falloff * 255.0).round().clamp(0.0, 255.0) as u8;
            pixels.extend_from_slice(&[255, 255, 255, alpha]);
        }
    }
    let img = Image::new(
        SIZE,
        SIZE,
        1,
        ImageDimension::D2,
        PixelFormat::Rgba8Unorm,
        Some(pixels),
    );
    let img_handle = assets.images.add(img);
    let mut tex = Texture::new_2d(Some("hati_particle_soft"), img_handle);
    tex.sampler = TextureSampler::LINEAR_CLAMP;
    tex.color_space = ColorSpace::Linear;
    assets.textures.add(tex)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn particle_emitter_bursts_and_updates_alive_count() {
        let mut particles = SceneParticles::new();
        let id = particles.add_emitter(EmitterDesc {
            capacity: 64,
            emitting: false,
            shape: ParticleShape::Star,
            blend: BlendMode::Additive,
            ..EmitterDesc::default()
        });
        assert!(particles.burst(id, 10));
        particles.update(0.016);
        assert_eq!(particles.alive_count(id), 10);
        assert_eq!(particles.total_alive_count(), 10);
    }
}
