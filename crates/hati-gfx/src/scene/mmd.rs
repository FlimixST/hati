//! MMD (PMX/VMD/VPD) character rig backed by `mani::mmd` (`MmdModel`, `MmdPlayer`, `MmdMythRig`,
//! and `MmdToonMaterial`).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use glam::{Affine3A, Mat4, Vec3};
use mani::anim::{AssetServer, BindMode, Skeleton, SkeletonKey};
use mani::mmd::mmd_anim_runtime::PhysicsMode;
use mani::mmd::{
    MMD_FPS, MmdClip, MmdEdgeMaterial, MmdError, MmdMaterial, MmdMaterialOverride, MmdModel,
    MmdMythRig, MmdPlayer, MmdToonMaterial, generate_shared_toon_rgba, load_vpd_file,
};
use mani::render3d::myth_resources::buffer::CpuBuffer;
use mani::render3d::myth_resources::image::{ColorSpace, Image, ImageDimension, PixelFormat};
use mani::render3d::myth_resources::texture::{Texture, TextureSampler};
use mani::render3d::myth_resources::{
    Geometry, GeometryHandle, Material, MaterialHandle, Mesh, TextureHandle,
};
use mani::scene::{NodeHandle, Scene};

/// Complete runtime state for a loaded PMX character driven by `mani::mmd`.
#[derive(Debug)]
pub struct MmdCharacter {
    pub name: String,
    pub model: Arc<MmdModel>,
    pub player: MmdPlayer,
    pub rig: MmdMythRig,
    pub clips: Vec<(String, MmdClip)>,
    pub active_clip: Option<usize>,
    pub time_sec: f32,
    pub looping: bool,
    pub paused: bool,
    pub speed: f32,
    pub skeleton_key: SkeletonKey,
    pub root_node: NodeHandle,
    pub submesh_nodes: Vec<NodeHandle>,
    submesh_material_indices: Vec<usize>,
    edge_submesh_nodes: Vec<(usize, NodeHandle)>,
    last_visible: bool,
    morph_submeshes: Vec<(GeometryHandle, Geometry)>,
    vertex_morph_indices: Vec<usize>,
    last_vertex_morph_weights: Vec<f32>,
    material_morph_indices: Vec<usize>,
    last_material_morph_weights: Vec<f32>,
    material_overrides: Vec<MmdMaterialOverride>,
    pub material_handles: Vec<MaterialHandle>,
    edge_material_handles: Vec<Option<MaterialHandle>>,
    last_light_dir: Vec3,
    morph_dirty: bool,
    needs_physics_snap: bool,
}

impl MmdCharacter {
    /// Instantiates a parsed [`MmdModel`] into `scene` and `assets` under `root_node`.
    ///
    /// # Errors
    /// Returns [`MmdError`] if PMX geometry conversion fails.
    pub fn spawn_in_scene(
        model: Arc<MmdModel>,
        base_dir: &Path,
        scene: &mut Scene,
        assets: &AssetServer,
        root_node: NodeHandle,
    ) -> Result<Self, MmdError> {
        let mut myth_asset = model.to_myth_geometry()?;
        let rig = MmdMythRig::from_geometry(&myth_asset);
        let player = model.instantiate();

        let bone_count = model.bone_count().max(1);
        let mut skeleton = Skeleton::new(
            &model.parsed().metadata.name,
            Vec::new(),
            vec![Affine3A::IDENTITY; bone_count],
            0,
        );
        skeleton.joint_matrices = CpuBuffer::new(
            vec![Mat4::IDENTITY; bone_count],
            wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            Some("MmdJointMatrices"),
        );
        rig.sync_skeleton_matrices(&player, &mut skeleton);
        let skeleton_key = scene.add_skeleton(skeleton);

        let material_morph_indices: Vec<usize> = model
            .parsed()
            .morphs
            .iter()
            .enumerate()
            .filter(|(_, m)| !m.material_offsets.is_empty())
            .map(|(i, _)| i)
            .collect();
        let has_material_morphs = !material_morph_indices.is_empty();

        let mut tex_cache = PmxTextureCache::default();
        let mut material_handles = Vec::with_capacity(myth_asset.materials.len());
        let mut edge_material_handles = Vec::with_capacity(myth_asset.materials.len());
        for (idx, toon) in myth_asset.materials.drain(..).enumerate() {
            let meta = model.materials().get(idx);
            if let Some(meta) = meta {
                bind_pmx_textures(&toon, meta, base_dir, assets, &mut tex_cache);
            }
            let handle = assets.materials.add(Material::from(toon));
            material_handles.push(handle);

            let needs_edge = meta
                .is_some_and(|m| m.draw_edge && (m.edge_size_meters > 0.0 || has_material_morphs));
            let edge_handle = if needs_edge {
                meta.map(|m| {
                    assets
                        .materials
                        .add(Material::from(MmdEdgeMaterial::from_pmx_material(m)))
                })
            } else {
                None
            };
            edge_material_handles.push(edge_handle);
        }

        let vertex_morph_indices: Vec<usize> = model
            .parsed()
            .morphs
            .iter()
            .enumerate()
            .filter(|(_, m)| !m.vertex_offsets.is_empty())
            .map(|(i, _)| i)
            .collect();
        let morphed_vertices: HashSet<u32> = vertex_morph_indices
            .iter()
            .flat_map(|&idx| model.parsed().morphs[idx].vertex_offsets.iter())
            .map(|o| o.vertex_index)
            .collect();
        let raw_indices = &model.parsed().geometry.indices;

        let mut submesh_nodes = Vec::with_capacity(myth_asset.submeshes.len());
        let mut submesh_material_indices = Vec::with_capacity(myth_asset.submeshes.len());
        let mut edge_submesh_nodes = Vec::new();
        let mut morph_submeshes = Vec::new();
        for (sub_idx, submesh) in myth_asset.submeshes.iter().enumerate() {
            let Some(geom) = myth_asset.submesh_geometry(sub_idx) else {
                continue;
            };
            let Some(&mat_handle) = material_handles.get(submesh.material_index) else {
                continue;
            };
            let geom_handle = assets.geometries.add(clone_geometry(&geom));
            let mut mesh = Mesh::new(geom_handle, mat_handle);
            let meta = model.materials().get(submesh.material_index);
            if let Some(meta) = meta {
                mesh.cast_shadows = meta.cast_shadow;
                mesh.receive_shadows = meta.receive_shadow;
            }
            let child = scene.add_mesh_to_parent(mesh, root_node);
            scene.bind_skeleton(child, skeleton_key, BindMode::Attached);
            submesh_nodes.push(child);
            submesh_material_indices.push(submesh.material_index);

            if let Some(Some(edge_mat_handle)) = edge_material_handles.get(submesh.material_index) {
                let mut edge_mesh = Mesh::new(geom_handle, *edge_mat_handle);
                edge_mesh.cast_shadows = false;
                edge_mesh.receive_shadows = false;
                let edge_child = scene.add_mesh_to_parent(edge_mesh, root_node);
                scene.bind_skeleton(edge_child, skeleton_key, BindMode::Attached);
                let edge_visible = meta.is_some_and(|m| {
                    m.draw_edge
                        && m.edge_size_meters > 0.0
                        && m.edge_color[3] > 0.01
                        && m.diffuse[3] > 0.01
                });
                scene.edit_node(edge_child).set_visible(edge_visible);
                edge_submesh_nodes.push((submesh.material_index, edge_child));
            }

            let start = submesh.index_range.start as usize;
            let end = submesh.index_range.end as usize;
            let touches_morph = !morphed_vertices.is_empty()
                && raw_indices
                    .get(start..end)
                    .is_some_and(|slice| slice.iter().any(|idx| morphed_vertices.contains(idx)));
            if touches_morph {
                morph_submeshes.push((geom_handle, geom));
            }
        }
        let last_vertex_morph_weights = vec![0.0f32; vertex_morph_indices.len()];
        let last_material_morph_weights = vec![0.0f32; material_morph_indices.len()];
        let material_overrides = model
            .materials()
            .iter()
            .map(MmdMaterialOverride::from_material)
            .collect();

        let name = if model.parsed().metadata.name.is_empty() {
            "mmd_model".to_owned()
        } else {
            model.parsed().metadata.name.clone()
        };

        Ok(Self {
            name,
            model,
            player,
            rig,
            clips: Vec::new(),
            active_clip: None,
            time_sec: 0.0,
            looping: true,
            paused: false,
            speed: 1.0,
            skeleton_key,
            root_node,
            submesh_nodes,
            submesh_material_indices,
            edge_submesh_nodes,
            last_visible: true,
            morph_submeshes,
            vertex_morph_indices,
            last_vertex_morph_weights,
            material_morph_indices,
            last_material_morph_weights,
            material_overrides,
            material_handles,
            edge_material_handles,
            last_light_dir: Vec3::ZERO,
            morph_dirty: false,
            needs_physics_snap: true,
        })
    }

    /// Returns the base PMX material metadata list.
    #[must_use]
    pub fn materials(&self) -> &[MmdMaterial] {
        self.model.materials()
    }

    /// Returns the loaded VMD clip names.
    #[must_use]
    pub fn clip_names(&self) -> Vec<&str> {
        self.clips.iter().map(|(name, _)| name.as_str()).collect()
    }

    /// Returns the PMX morph names.
    #[must_use]
    pub fn morph_names(&self) -> Vec<&str> {
        self.model
            .parsed()
            .morphs
            .iter()
            .map(|m| m.name.as_str())
            .collect()
    }

    /// Enables Bullet physics on this character using the PMX rigid bodies and joints.
    ///
    /// # Errors
    /// Returns [`MmdError`] if Bullet world creation or settling fails.
    pub fn enable_physics(&mut self) -> Result<(), MmdError> {
        self.player = self.model.instantiate_with_physics()?;
        self.needs_physics_snap = true;
        Ok(())
    }

    /// Disables Bullet physics by resetting to a non-physics player.
    pub fn disable_physics(&mut self) {
        self.player = self.model.instantiate();
    }

    /// Resets Bullet physics to match the current evaluated pose.
    ///
    /// # Errors
    /// Returns [`MmdError`] if Bullet reset fails.
    pub fn reset_physics(&mut self) -> Result<(), MmdError> {
        self.player.reset_physics()
    }

    pub fn set_physics_mode(&mut self, mode: PhysicsMode) {
        self.player.set_physics_mode(mode);
    }

    /// Loads a `.vmd` motion file and binds it to this character's model.
    ///
    /// # Errors
    /// Returns [`MmdError`] if reading or parsing the VMD file fails.
    pub fn load_vmd_file(&mut self, path: impl AsRef<Path>) -> Result<usize, MmdError> {
        let path_ref = path.as_ref();
        let clip = self.model.load_vmd_file(path_ref)?;
        let name = path_ref
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("vmd")
            .to_owned();
        let index = self.clips.len();
        self.clips.push((name, clip));
        Ok(index)
    }

    /// Loads a VMD motion from raw bytes and binds it to this character's model.
    ///
    /// # Errors
    /// Returns [`MmdError`] if parsing or binding fails.
    pub fn load_vmd_bytes(
        &mut self,
        name: impl Into<String>,
        bytes: &[u8],
    ) -> Result<usize, MmdError> {
        let clip = self.model.load_vmd_bytes(bytes)?;
        let index = self.clips.len();
        self.clips.push((name.into(), clip));
        Ok(index)
    }

    /// Loads and applies a `.vpd` pose file to this character.
    ///
    /// # Errors
    /// Returns [`MmdError`] if reading, parsing, or physics reset fails.
    pub fn apply_vpd_file(&mut self, path: impl AsRef<Path>) -> Result<(), MmdError> {
        let vpd = load_vpd_file(path)?;
        self.active_clip = None;
        self.player.apply_vpd(&self.model, &vpd)?;
        self.morph_dirty = true;
        Ok(())
    }

    /// Starts playing clip `clip_index`.
    pub fn play_clip(&mut self, clip_index: usize, looping: bool) -> bool {
        let Some((_, clip)) = self.clips.get(clip_index) else {
            return false;
        };
        self.active_clip = Some(clip_index);
        self.time_sec = 0.0;
        self.looping = looping;
        self.paused = false;
        let _ = self.player.reset_to_clip_frame(clip, 0.0);
        self.needs_physics_snap = true;
        true
    }

    pub fn set_paused(&mut self, paused: bool) {
        self.paused = paused;
    }

    /// Sets a manual morph weight by UTF-8 name.
    pub fn set_morph_weight(&mut self, name: &str, weight: f32) -> bool {
        let Some(idx) = self.model.find_morph(name) else {
            return false;
        };
        let clamped = if weight.is_finite() {
            weight.clamp(0.0, 1.0)
        } else {
            0.0
        };
        self.player
            .runtime_mut()
            .pose_mut()
            .set_morph_weight(idx, clamped);
        self.player.runtime_mut().expand_morphs();
        self.player.runtime_mut().evaluate_current_pose();
        self.morph_dirty = true;
        true
    }

    /// Advances animation/physics and syncs skeleton matrices, vertex morphs, and toon lights.
    ///
    /// # Errors
    /// Returns [`MmdError`] if Bullet physics stepping fails.
    pub fn update(
        &mut self,
        dt_sec: f32,
        master_time_sec: Option<f32>,
        scene: &mut Scene,
        assets: &AssetServer,
        sun_direction: Vec3,
    ) -> Result<(), MmdError> {
        let mut evaluated = false;
        let mut desired_visible = true;
        if let Some(clip_idx) = self.active_clip
            && let Some((_, clip)) = self.clips.get(clip_idx)
        {
            let prev_time_sec = self.time_sec;
            let duration = clip.duration_seconds();
            if let Some(master_t) = master_time_sec {
                self.time_sec = if duration > 0.0 {
                    master_t.clamp(0.0, duration)
                } else {
                    master_t.max(0.0)
                };
            } else if !self.paused && dt_sec.is_finite() && dt_sec > 0.0 {
                self.time_sec += dt_sec * self.speed;
                if duration > 0.0 {
                    if self.looping {
                        self.time_sec = self.time_sec.rem_euclid(duration);
                    } else if self.time_sec >= duration {
                        self.time_sec = duration;
                    }
                }
            }
            let frame = self.time_sec * MMD_FPS;
            desired_visible = clip.sample_visible(frame);
            let time_jumped = (self.time_sec - prev_time_sec).abs() > 0.25;
            if self.needs_physics_snap || time_jumped {
                self.player.reset_to_clip_frame(clip, frame)?;
                self.needs_physics_snap = false;
            } else {
                let step_dt = if self.paused {
                    0.0
                } else {
                    dt_sec.clamp(0.0, 1.0 / 30.0)
                };
                self.player.evaluate_frame(clip, frame, step_dt)?;
            }
            evaluated = true;
        }

        let mut visibility_dirty = false;
        if desired_visible != self.last_visible {
            self.last_visible = desired_visible;
            visibility_dirty = true;
        }

        if evaluated || self.morph_dirty {
            if let Some(skeleton) = scene.skeleton_pool.get_mut(self.skeleton_key) {
                self.rig.sync_skeleton_matrices(&self.player, skeleton);
            }
            self.sync_vertex_morphs(assets);
            if self.sync_material_morphs(assets) {
                visibility_dirty = true;
            }
            self.morph_dirty = false;
        }

        if visibility_dirty {
            self.apply_submesh_visibility(scene);
        }

        // Toon shader expects light direction pointing toward the surface.
        let light_dir = (-sun_direction).try_normalize().unwrap_or(Vec3::NEG_Y);
        if (light_dir - self.last_light_dir).length_squared() > 1e-8 {
            self.last_light_dir = light_dir;
            for &mat_handle in &self.material_handles {
                if let Some(mat) = assets.materials.get(mat_handle)
                    && let Some(toon) = mat.as_custom::<MmdToonMaterial>()
                {
                    toon.set_light_direction(light_dir);
                }
            }
        }

        Ok(())
    }

    fn sync_vertex_morphs(&mut self, assets: &AssetServer) {
        if self.vertex_morph_indices.is_empty() || self.morph_submeshes.is_empty() {
            return;
        }

        let weights = self.player.morph_weights();
        let mut changed = false;
        for (prev, &morph_idx) in self
            .last_vertex_morph_weights
            .iter_mut()
            .zip(self.vertex_morph_indices.iter())
        {
            let cur = weights.get(morph_idx).copied().unwrap_or(0.0);
            if (cur - *prev).abs() > 1e-6 {
                *prev = cur;
                changed = true;
            }
        }
        if !changed {
            return;
        }

        // Attribute::update_data uses Arc::make_mut (copy-on-write), so propagate the
        // updated shared position attribute to every submesh touched by vertex morphs.
        if let Some(((first_handle, first_geom), rest)) = self.morph_submeshes.split_first_mut() {
            self.rig
                .sync_vertex_morphs(&self.model, &self.player, first_geom);
            assets
                .geometries
                .update(*first_handle, clone_geometry(first_geom));
            if let Some(updated_pos) = first_geom.get_attribute("position").cloned() {
                for (handle, geom) in rest.iter_mut() {
                    geom.set_attribute("position", updated_pos.clone());
                    assets.geometries.update(*handle, clone_geometry(geom));
                }
            }
        }
    }

    fn sync_material_morphs(&mut self, assets: &AssetServer) -> bool {
        if self.material_morph_indices.is_empty() {
            return false;
        }
        let weights = self.player.morph_weights();
        let mut changed = false;
        for (prev, &morph_idx) in self
            .last_material_morph_weights
            .iter_mut()
            .zip(self.material_morph_indices.iter())
        {
            let cur = weights.get(morph_idx).copied().unwrap_or(0.0);
            if (cur - *prev).abs() > 1e-6 {
                *prev = cur;
                changed = true;
            }
        }
        if !changed {
            return false;
        }

        self.player
            .evaluate_material_morphs(&self.model, &mut self.material_overrides);
        let base_materials = self.model.materials();
        for (idx, (base, ov)) in base_materials
            .iter()
            .zip(self.material_overrides.iter())
            .enumerate()
        {
            if let Some(&mat_handle) = self.material_handles.get(idx)
                && let Some(mat) = assets.materials.get(mat_handle)
                && let Some(toon) = mat.as_custom::<MmdToonMaterial>()
            {
                toon.apply_override(base, ov);
            }
            if let Some(Some(edge_handle)) = self.edge_material_handles.get(idx)
                && let Some(mat) = assets.materials.get(*edge_handle)
                && let Some(edge) = mat.as_custom::<MmdEdgeMaterial>()
            {
                let edge_size = if base.draw_edge {
                    ov.edge_size_meters
                } else {
                    0.0
                };
                edge.set_edge(ov.edge_color, edge_size);
            }
        }
        true
    }

    fn apply_submesh_visibility(&self, scene: &mut Scene) {
        let model_visible = self.last_visible;
        scene.edit_node(self.root_node).set_visible(model_visible);
        let base_materials = self.model.materials();

        for (&submesh_node, &mat_idx) in self
            .submesh_nodes
            .iter()
            .zip(self.submesh_material_indices.iter())
        {
            let alpha = self
                .material_overrides
                .get(mat_idx)
                .map_or(1.0, |ov| ov.diffuse[3]);
            scene
                .edit_node(submesh_node)
                .set_visible(model_visible && alpha > 0.01);
        }

        for &(mat_idx, edge_node) in &self.edge_submesh_nodes {
            let base_draw = base_materials.get(mat_idx).is_some_and(|m| m.draw_edge);
            let edge_visible = model_visible
                && base_draw
                && self.material_overrides.get(mat_idx).is_some_and(|ov| {
                    ov.diffuse[3] > 0.01 && ov.edge_size_meters > 0.0 && ov.edge_color[3] > 0.01
                });
            scene.edit_node(edge_node).set_visible(edge_visible);
        }
    }
}

fn clone_geometry(src: &Geometry) -> Geometry {
    let mut dst = Geometry::new();
    for (name, attr) in src.attributes() {
        dst.set_attribute(name, attr.clone());
    }
    *dst.index_attribute_mut() = src.index_attribute().cloned();
    dst.topology = src.topology;
    dst.draw_range = src.draw_range.clone();
    dst.bounding_box = src.bounding_box;
    dst.bounding_sphere = src.bounding_sphere;
    dst
}

#[derive(Default)]
struct PmxTextureCache {
    files: HashMap<(PathBuf, ColorSpace, bool), Option<TextureHandle>>,
    shared_toons: HashMap<u8, TextureHandle>,
}

fn bind_pmx_textures(
    toon: &MmdToonMaterial,
    meta: &MmdMaterial,
    base_dir: &Path,
    assets: &AssetServer,
    cache: &mut PmxTextureCache,
) {
    if let Some(ref rel) = meta.albedo_texture
        && let Some(handle) = load_pmx_texture(
            base_dir,
            rel,
            ColorSpace::Srgb,
            TextureSampler::default(),
            assets,
            cache,
        )
    {
        toon.set_albedo_map(Some(handle));
    }

    if let Some(ref rel) = meta.sphere_texture
        && let Some(handle) = load_pmx_texture(
            base_dir,
            rel,
            ColorSpace::Srgb,
            TextureSampler::LINEAR_CLAMP,
            assets,
            cache,
        )
    {
        toon.set_sphere_map(Some(handle));
    }

    if let Some(ref rel) = meta.toon_texture
        && let Some(handle) = load_pmx_texture(
            base_dir,
            rel,
            ColorSpace::Srgb,
            TextureSampler::LINEAR_CLAMP,
            assets,
            cache,
        )
    {
        toon.set_toon_map(Some(handle));
    } else if let Some(shared_idx) = meta.shared_toon_index {
        let handle = *cache
            .shared_toons
            .entry(shared_idx)
            .or_insert_with(|| create_shared_toon_texture(shared_idx, assets));
        toon.set_toon_map(Some(handle));
    }
}

fn create_shared_toon_texture(index: u8, assets: &AssetServer) -> TextureHandle {
    let (pixels, w, h) = generate_shared_toon_rgba(index);
    let img = Image::new(
        w,
        h,
        1,
        ImageDimension::D2,
        PixelFormat::Rgba8Unorm,
        Some(pixels.to_vec()),
    );
    let img_handle = assets.images.add(img);
    let mut tex = Texture::new_2d(Some("mmd_shared_toon"), img_handle);
    tex.sampler = TextureSampler::LINEAR_CLAMP;
    tex.color_space = ColorSpace::Srgb;
    assets.textures.add(tex)
}

fn load_pmx_texture(
    base_dir: &Path,
    relative: &str,
    color_space: ColorSpace,
    sampler: TextureSampler,
    assets: &AssetServer,
    cache: &mut PmxTextureCache,
) -> Option<TextureHandle> {
    let normalized = relative.replace('\\', "/");
    let joined = base_dir.join(&normalized);
    let resolved = resolve_case_insensitive_path(&joined);
    let clamped = sampler.address_mode_u == wgpu::AddressMode::ClampToEdge;
    let key = (resolved.clone(), color_space, clamped);
    if let Some(&cached) = cache.files.get(&key) {
        return cached;
    }

    let handle = (|| {
        let rgba = image::ImageReader::open(&resolved)
            .ok()?
            .with_guessed_format()
            .ok()?
            .decode()
            .ok()?
            .to_rgba8();
        let (w, h) = rgba.dimensions();
        let img = Image::new(
            w,
            h,
            1,
            ImageDimension::D2,
            PixelFormat::Rgba8Unorm,
            Some(rgba.into_raw()),
        );
        let img_handle = assets.images.add(img);
        let mut tex = Texture::new_2d(Some(&normalized), img_handle);
        tex.sampler = sampler;
        tex.color_space = color_space;
        Some(assets.textures.add(tex))
    })();
    cache.files.insert(key, handle);
    handle
}

/// Resolves Windows-authored PMX texture paths case-insensitively on Linux filesystems.
pub(crate) fn resolve_case_insensitive_path(path: &Path) -> PathBuf {
    if path.exists() {
        return path.to_path_buf();
    }
    let mut cur = PathBuf::new();
    for comp in path.components() {
        let next = cur.join(comp);
        if next.exists() {
            cur = next;
            continue;
        }
        let Some(target) = comp.as_os_str().to_str() else {
            return path.to_path_buf();
        };
        let found = std::fs::read_dir(&cur).ok().and_then(|entries| {
            entries.flatten().find_map(|entry| {
                let name = entry.file_name();
                name.to_str()
                    .filter(|s| s.eq_ignore_ascii_case(target))
                    .map(|_| entry.path())
            })
        });
        match found {
            Some(matched) => cur = matched,
            None => return path.to_path_buf(),
        }
    }
    cur
}
