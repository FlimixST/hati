//! Luau bindings for `@hati/scene`: `SceneHandle` and `NodeHandle` backed by `hati_gfx::SceneManager`.

use std::any::Any;
use std::borrow::Cow;
use std::path::PathBuf;
use std::rc::Rc;

use bytemuck::{Pod, Zeroable};
use glam::{EulerRot, Quat, Vec3, Vec4};
use hati_gfx::scene::lighting::SceneLight;
use hati_gfx::scene::particles::ParticleShape;
use hati_gfx::scene::post::{BloomConfig, SsaoConfig, VignetteConfig};
use hati_gfx::{
    CameraEasing, CameraKeyframe, CameraProjection, CameraTrack, CustomPostEffectSpec, EmitterDesc,
    EmitterId, LightId, NodeId, PrimitiveKind, SceneId,
};
use mani::core::LinearColor;
use mani::gpu::{BlendMode, MsaaSamples};
use mani::mmd::MmdToonMaterial;
use mani::physics::{BodyDesc, BodyType, ColliderShape, CollisionGroups, QueryFilter};
use mani::render3d::ShaderTemplateMode;
use mani::render3d::myth_resources::buffer::{BufferRef, CpuBuffer, GpuData};
use mani::render3d::myth_resources::builder::ResourceBuilder;
use mani::render3d::myth_resources::material::{
    MaterialPublicationGate, MaterialSettings, MaterialTrait, RenderableMaterialTrait,
};
use mani::render3d::myth_resources::shader_defines::ShaderDefines;
use mani::render3d::myth_resources::texture::TextureSource;
use mani::render3d::myth_resources::uniforms::WgslStruct;
use mani::render3d::myth_resources::{AlphaMode, Material, PhysicalMaterial, Side};
use mani::scene::ProceduralSkyParams;
use mlua::{Function, Lua, Table, UserData, UserDataMethods, Value};
use slotmap::{Key, KeyData};

use crate::runtime::ui_bridge::parse_linear_color;
use crate::runtime::{SharedHost, SharedVm};

/// Luau handle wrapping a 3D [`SceneId`] owned by `SceneManager`.
#[derive(Clone)]
pub struct SceneHandle {
    pub id: SceneId,
    host: SharedHost,
    vm: SharedVm,
}

/// Luau handle wrapping a registered custom 3D WGSL shader template.
#[derive(Clone)]
pub struct ShaderHandle {
    pub name: String,
    pub source: String,
}

impl UserData for ShaderHandle {}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
struct CustomShaderUniforms {
    color: [f32; 4],
}

impl GpuData for CustomShaderUniforms {
    fn as_bytes(&self) -> &[u8] {
        bytemuck::bytes_of(self)
    }

    fn byte_size(&self) -> usize {
        size_of::<Self>()
    }
}

impl WgslStruct for CustomShaderUniforms {
    fn wgsl_struct_def(struct_name: &str) -> String {
        format!("struct {struct_name} {{\n\tcolor: vec4<f32>,\n}};")
    }
}

#[derive(Debug)]
struct CustomShaderMaterial {
    name: String,
    source: String,
    uniforms: CpuBuffer<CustomShaderUniforms>,
    publication: MaterialPublicationGate,
}

impl CustomShaderMaterial {
    fn new(name: String, source: String) -> Self {
        let uniforms = CpuBuffer::new(
            CustomShaderUniforms { color: [1.0; 4] },
            wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            Some("HatiCustomMaterial"),
        );
        Self {
            name,
            source,
            uniforms,
            publication: MaterialPublicationGate::new(),
        }
    }
}

impl MaterialTrait for CustomShaderMaterial {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

impl RenderableMaterialTrait for CustomShaderMaterial {
    fn shader_name(&self) -> Cow<'_, str> {
        Cow::Borrowed(&self.name)
    }

    fn shader_template(&self) -> Option<Cow<'_, str>> {
        Some(Cow::Borrowed(&self.source))
    }

    fn shader_template_mode(&self) -> ShaderTemplateMode {
        ShaderTemplateMode::MaterialBody
    }

    fn publication_gate(&self) -> &MaterialPublicationGate {
        &self.publication
    }

    fn version(&self) -> u64 {
        1
    }

    fn shader_defines(&self) -> ShaderDefines {
        ShaderDefines::new()
    }

    fn settings(&self) -> MaterialSettings {
        MaterialSettings::default()
    }

    fn visit_textures(&self, _visitor: &mut dyn FnMut(&TextureSource)) {}

    fn define_bindings<'a>(&'a self, builder: &mut ResourceBuilder<'a>) {
        builder.add_uniform(
            "material",
            &self.uniforms,
            wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT,
        );
    }

    fn uniform_buffer(&self) -> BufferRef {
        self.uniforms.handle()
    }

    fn with_uniform_bytes(&self, f: &mut dyn FnMut(&[u8])) {
        f(self.uniforms.read().as_bytes());
    }
}

/// Luau handle wrapping a 3D [`NodeId`] inside a [`SceneId`].
#[derive(Clone)]
pub struct NodeHandle {
    pub scene_id: SceneId,
    pub node_id: NodeId,
    host: SharedHost,
    vm: SharedVm,
}

impl NodeHandle {
    pub fn new(scene_id: SceneId, node_id: NodeId, host: SharedHost, vm: SharedVm) -> Self {
        Self {
            scene_id,
            node_id,
            host,
            vm,
        }
    }
}

impl UserData for NodeHandle {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("id", |_, this, ()| Ok(this.node_id.data().as_ffi()));

        methods.add_method("pos", |_, this, (x, y, z): (f32, f32, f32)| {
            let mut h = this.host.borrow_mut();
            if let Some(scene) = h.scenes.as_mut().and_then(|m| m.scene_mut(this.scene_id)) {
                scene.set_pos(this.node_id, Vec3::new(x, y, z));
            }
            Ok(this.clone())
        });

        methods.add_method("rot", |_, this, (x, y, z): (f32, f32, f32)| {
            let mut h = this.host.borrow_mut();
            if let Some(scene) = h.scenes.as_mut().and_then(|m| m.scene_mut(this.scene_id)) {
                scene.set_rot(this.node_id, Quat::from_euler(EulerRot::YXZ, y, x, z));
            }
            Ok(this.clone())
        });

        methods.add_method("look_at", |_, this, (x, y, z): (f32, f32, f32)| {
            let mut h = this.host.borrow_mut();
            if let Some(scene) = h.scenes.as_mut().and_then(|m| m.scene_mut(this.scene_id))
                && let Some(pos) = scene.get_pos(this.node_id)
            {
                let target = Vec3::new(x, y, z);
                let dir = target - pos;
                if dir.length_squared() > 1e-8 {
                    let up = if dir.normalize().dot(Vec3::Y).abs() > 0.99 {
                        Vec3::Z
                    } else {
                        Vec3::Y
                    };
                    let mat = glam::Mat4::look_at_rh(pos, target, up).inverse();
                    let (_, rot, _) = mat.to_scale_rotation_translation();
                    scene.set_rot(this.node_id, rot);
                }
            }
            Ok(this.clone())
        });

        methods.add_method("scale", |_, this, (x, y, z): (f32, f32, f32)| {
            let mut h = this.host.borrow_mut();
            if let Some(scene) = h.scenes.as_mut().and_then(|m| m.scene_mut(this.scene_id)) {
                scene.set_scale(this.node_id, Vec3::new(x, y, z));
            }
            Ok(this.clone())
        });

        methods.add_method("materials", |lua, this, ()| {
            let out = lua.create_table()?;
            let h = this.host.borrow();
            if let Some(scene) = h.scenes.as_ref().and_then(|m| m.scene(this.scene_id)) {
                if let Some(mmd) = scene.mmd_rigs.get(&this.node_id) {
                    for (i, mat) in mmd.materials().iter().enumerate() {
                        out.set(i + 1, mat.name.as_str())?;
                    }
                } else if let Some(node) = scene.nodes.get(this.node_id) {
                    for i in 0..node.materials.len() {
                        out.set(i + 1, format!("material_{i}"))?;
                    }
                }
            }
            Ok(out)
        });

        methods.add_method(
            "material",
            |_, this, (opts, slot_arg): (Table, Option<usize>)| {
                let slot = slot_arg
                    .map(|s| s.saturating_sub(1))
                    .or_else(|| opts.get::<Option<usize>>("slot").ok().flatten())
                    .unwrap_or(0);
                let tex_path = opts
                    .get::<Option<String>>("texture")?
                    .filter(|s| !s.is_empty());
                let unlit = opts.get::<Option<bool>>("unlit")?.unwrap_or(false);
                let mut h = this.host.borrow_mut();
                if let Some(mgr) = h.scenes.as_mut() {
                    let loaded_tex = if let Some(raw_path) = tex_path {
                        let resolved = resolve_scene_path(&this.vm, &raw_path);
                        Some(
                            mgr.load_texture_srgb(&resolved)
                                .map_err(|e| mlua::Error::RuntimeError(e.to_string()))?,
                        )
                    } else {
                        None
                    };
                    let existing_mat = mgr
                        .scene(this.scene_id)
                        .and_then(|s| s.nodes.get(this.node_id))
                        .and_then(|n| n.materials.get(slot))
                        .copied()
                        .and_then(|mh| mgr.assets().materials.get(mh));

                    if let Some(existing) = existing_mat {
                        if let Some(toon) = existing.as_custom::<MmdToonMaterial>() {
                            apply_mmd_toon_patch(toon, &opts, loaded_tex);
                            return Ok(this.clone());
                        }
                        if let Some(phys) = existing.as_physical() {
                            apply_physical_material_patch(phys, &opts);
                            if let Some(tex_id) = loaded_tex {
                                phys.set_map(Some(tex_id));
                            }
                            if unlit {
                                apply_unlit_physical(phys);
                            }
                            return Ok(this.clone());
                        }
                    }

                    let mat = PhysicalMaterial::new(Vec4::ONE);
                    apply_physical_material_patch(&mat, &opts);
                    if let Some(tex_id) = loaded_tex {
                        mat.set_map(Some(tex_id));
                    }
                    if unlit {
                        apply_unlit_physical(&mat);
                    }
                    mgr.set_node_material(this.scene_id, this.node_id, slot, mat)
                        .map_err(|e| mlua::Error::RuntimeError(e.to_string()))?;
                }
                Ok(this.clone())
            },
        );

        methods.add_method("tint", |_, this, val: Value| {
            let color = parse_linear_color(&val).unwrap_or(LinearColor::WHITE);
            let mut h = this.host.borrow_mut();
            if let Some(scene) = h.scenes.as_mut().and_then(|m| m.scene_mut(this.scene_id)) {
                scene.set_tint(this.node_id, color);
            }
            Ok(this.clone())
        });

        methods.add_method("visible", |_, this, visible: bool| {
            let mut h = this.host.borrow_mut();
            if let Some(scene) = h.scenes.as_mut().and_then(|m| m.scene_mut(this.scene_id)) {
                scene.set_visible(this.node_id, visible);
            }
            Ok(this.clone())
        });

        methods.add_method("cast_shadows", |_, this, cast: bool| {
            let mut h = this.host.borrow_mut();
            if let Some(scene) = h.scenes.as_mut().and_then(|m| m.scene_mut(this.scene_id)) {
                scene.set_cast_shadows(this.node_id, cast);
            }
            Ok(this.clone())
        });

        methods.add_method("parent", |_, this, parent: Value| {
            let parent_id = match parent {
                Value::UserData(ud) => ud.borrow::<NodeHandle>().ok().map(|n| n.node_id),
                _ => None,
            };
            let mut h = this.host.borrow_mut();
            if let Some(scene) = h.scenes.as_mut().and_then(|m| m.scene_mut(this.scene_id)) {
                scene.set_parent(this.node_id, parent_id);
            }
            Ok(this.clone())
        });

        methods.add_method(
            "shader",
            |_, this, (shader_val, slot_arg): (Value, Option<usize>)| {
                let shader = match shader_val {
                    Value::UserData(ud) => ud.borrow::<ShaderHandle>().ok().map(|s| s.clone()),
                    _ => None,
                };
                let slot = slot_arg.map_or(0, |s| s.saturating_sub(1));
                let mut h = this.host.borrow_mut();
                if let Some(mgr) = h.scenes.as_mut() {
                    if let Some(sh) = shader {
                        let custom = CustomShaderMaterial::new(sh.name, sh.source);
                        mgr.set_node_custom_material(
                            this.scene_id,
                            this.node_id,
                            slot,
                            Material::new_custom(custom),
                        )
                        .map_err(|e| mlua::Error::RuntimeError(e.to_string()))?;
                    } else {
                        mgr.set_node_material(
                            this.scene_id,
                            this.node_id,
                            slot,
                            PhysicalMaterial::new(Vec4::ONE),
                        )
                        .map_err(|e| mlua::Error::RuntimeError(e.to_string()))?;
                    }
                }
                Ok(this.clone())
            },
        );

        methods.add_method("body", |_, this, opts: Table| {
            let mut h = this.host.borrow_mut();
            if let Some(scene) = h.scenes.as_mut().and_then(|m| m.scene_mut(this.scene_id)) {
                let transform = scene
                    .nodes
                    .get(this.node_id)
                    .map(|n| n.transform)
                    .unwrap_or_default();
                let desc = parse_body_desc(&opts, transform)?;
                scene
                    .physics
                    .add_body(this.node_id, desc)
                    .map_err(|e| mlua::Error::RuntimeError(e.to_string()))?;
            }
            Ok(this.clone())
        });

        methods.add_method("velocity", |_, this, (x, y, z): (f32, f32, f32)| {
            let mut h = this.host.borrow_mut();
            if let Some(scene) = h.scenes.as_mut().and_then(|m| m.scene_mut(this.scene_id)) {
                let _ = scene.physics.set_velocity(this.node_id, Vec3::new(x, y, z));
            }
            Ok(this.clone())
        });

        methods.add_method("get_pos", |_, this, ()| {
            let h = this.host.borrow();
            let p = h
                .scenes
                .as_ref()
                .and_then(|m| m.scene(this.scene_id))
                .and_then(|s| s.get_pos(this.node_id))
                .unwrap_or(Vec3::ZERO);
            Ok((p.x, p.y, p.z))
        });

        methods.add_method("get_rot", |_, this, ()| {
            let h = this.host.borrow();
            let r = h
                .scenes
                .as_ref()
                .and_then(|m| m.scene(this.scene_id))
                .and_then(|s| s.get_rot(this.node_id))
                .unwrap_or(Quat::IDENTITY);
            let (y, x, z) = r.to_euler(EulerRot::YXZ);
            Ok((x, y, z))
        });

        methods.add_method("get_scale", |_, this, ()| {
            let h = this.host.borrow();
            let s = h
                .scenes
                .as_ref()
                .and_then(|m| m.scene(this.scene_id))
                .and_then(|s| s.get_scale(this.node_id))
                .unwrap_or(Vec3::ONE);
            Ok((s.x, s.y, s.z))
        });

        methods.add_method("get_velocity", |_, this, ()| {
            let h = this.host.borrow();
            let vel = h
                .scenes
                .as_ref()
                .and_then(|m| m.scene(this.scene_id))
                .and_then(|s| s.get_velocity(this.node_id));
            match vel {
                Some(v) => Ok((Some(v.x), Some(v.y), Some(v.z))),
                None => Ok((None, None, None)),
            }
        });

        methods.add_method(
            "play_anim",
            |_, this, (target, opts): (Value, Option<Table>)| {
                let looping = opts
                    .as_ref()
                    .and_then(|t| t.get::<Option<bool>>("loop").ok().flatten())
                    .unwrap_or(true);
                let mut h = this.host.borrow_mut();
                if let Some(scene) = h.scenes.as_mut().and_then(|m| m.scene_mut(this.scene_id)) {
                    match target {
                        Value::Integer(idx) => {
                            let clip_idx = idx.max(0) as usize;
                            if let Some(mmd) = scene.mmd_rigs.get_mut(&this.node_id) {
                                mmd.play_clip(clip_idx, looping);
                            } else {
                                scene.play_gltf_clip(this.node_id, clip_idx, looping);
                            }
                        }
                        Value::String(path_str) => {
                            let path = resolve_scene_path(&this.vm, &path_str.to_str()?);
                            if let Some(mmd) = scene.mmd_rigs.get_mut(&this.node_id) {
                                let idx = mmd
                                    .load_vmd_file(&path)
                                    .map_err(|e| mlua::Error::RuntimeError(e.to_string()))?;
                                mmd.play_clip(idx, looping);
                            }
                        }
                        _ => {}
                    }
                }
                Ok(this.clone())
            },
        );

        methods.add_method("set_morph", |_, this, (name, weight): (String, f32)| {
            let mut h = this.host.borrow_mut();
            if let Some(scene) = h.scenes.as_mut().and_then(|m| m.scene_mut(this.scene_id))
                && let Some(mmd) = scene.mmd_rigs.get_mut(&this.node_id)
            {
                mmd.set_morph_weight(&name, weight);
            }
            Ok(this.clone())
        });

        methods.add_method("stop", |_, this, ()| {
            let mut h = this.host.borrow_mut();
            if let Some(scene) = h.scenes.as_mut().and_then(|m| m.scene_mut(this.scene_id)) {
                if let Some(mmd) = scene.mmd_rigs.get_mut(&this.node_id) {
                    mmd.set_paused(true);
                } else {
                    scene.stop_gltf_anim(this.node_id);
                }
            }
            Ok(this.clone())
        });

        methods.add_method("clips", |lua, this, ()| {
            let out = lua.create_table()?;
            let h = this.host.borrow();
            if let Some(scene) = h.scenes.as_ref().and_then(|m| m.scene(this.scene_id)) {
                if let Some(mmd) = scene.mmd_rigs.get(&this.node_id) {
                    for (i, name) in mmd.clip_names().into_iter().enumerate() {
                        out.set(i + 1, name)?;
                    }
                } else if let Some(node) = scene.nodes.get(this.node_id)
                    && let Some(ref rig) = node.skinned
                {
                    for (i, name) in rig.clips.iter().enumerate() {
                        out.set(i + 1, name.as_str())?;
                    }
                }
            }
            Ok(out)
        });

        methods.add_method("morphs", |lua, this, ()| {
            let out = lua.create_table()?;
            let h = this.host.borrow();
            if let Some(scene) = h.scenes.as_ref().and_then(|m| m.scene(this.scene_id))
                && let Some(mmd) = scene.mmd_rigs.get(&this.node_id)
            {
                for (i, name) in mmd.morph_names().into_iter().enumerate() {
                    out.set(i + 1, name)?;
                }
            }
            Ok(out)
        });

        methods.add_method("apply_impulse", |_, this, (x, y, z): (f32, f32, f32)| {
            let mut h = this.host.borrow_mut();
            if let Some(scene) = h.scenes.as_mut().and_then(|m| m.scene_mut(this.scene_id)) {
                let _ = scene
                    .physics
                    .apply_impulse(this.node_id, Vec3::new(x, y, z));
            }
            Ok(this.clone())
        });

        methods.add_method("destroy", |_, this, ()| {
            let mut h = this.host.borrow_mut();
            if let Some(scene) = h.scenes.as_mut().and_then(|m| m.scene_mut(this.scene_id)) {
                scene.remove_node(this.node_id);
            }
            Ok(())
        });
    }
}

impl UserData for SceneHandle {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("background", |_, this, val: Value| {
            let color = parse_linear_color(&val).unwrap_or(LinearColor::rgb(0.04, 0.05, 0.07));
            let mut h = this.host.borrow_mut();
            if let Some(scene) = h.scenes.as_mut().and_then(|m| m.scene_mut(this.id)) {
                scene.lighting.set_clear_color(color);
                scene.lighting.set_draw_skybox(false);
            }
            Ok(this.clone())
        });

        methods.add_method("sun", |_, this, opts: Table| {
            let dir = parse_vec3_field(&opts, "direction").unwrap_or(Vec3::new(0.4, 0.85, 0.35));
            let color = opts
                .get::<Value>("color")
                .ok()
                .and_then(|v| parse_linear_color(&v))
                .unwrap_or(LinearColor::WHITE);
            let intensity = opts.get::<Option<f32>>("intensity")?.unwrap_or(2.5);
            let ambient = opts
                .get::<Value>("ambient")
                .ok()
                .and_then(|v| parse_linear_color(&v));
            let mut h = this.host.borrow_mut();
            if let Some(scene) = h.scenes.as_mut().and_then(|m| m.scene_mut(this.id)) {
                scene.lighting.set_sun(dir, color, intensity);
                if let Some(amb) = ambient {
                    scene.lighting.ambient_color = amb;
                }
            }
            Ok(this.clone())
        });

        methods.add_method("sky", |_, this, opts: Table| {
            let enabled = opts.get::<Option<bool>>("enabled")?.unwrap_or(true);
            let ibl = opts.get::<Option<f32>>("ibl")?;
            let zenith = opts
                .get::<Value>("zenith_color")
                .ok()
                .and_then(|v| parse_linear_color(&v));
            let horizon = opts
                .get::<Value>("horizon_color")
                .ok()
                .and_then(|v| parse_linear_color(&v));
            let ground = opts
                .get::<Value>("ground_color")
                .ok()
                .and_then(|v| parse_linear_color(&v));
            let custom_gradient = if zenith.is_some() || horizon.is_some() || ground.is_some() {
                let top = zenith
                    .or(horizon)
                    .or(ground)
                    .unwrap_or(LinearColor::rgb(0.04, 0.05, 0.07));
                let bottom = ground.or(horizon).or(zenith).unwrap_or(top);
                Some((top, bottom))
            } else {
                None
            };

            let mut params = ProceduralSkyParams::default();
            if let Some(dir) = parse_vec3_field(&opts, "sun_direction")
                && let Some(norm) = dir.try_normalize()
            {
                params.sun_direction = norm;
            }
            if let Ok(Some(v)) = opts.get::<Option<f32>>("sun_intensity") {
                params.sun_intensity = v.max(0.0);
            }
            let mut h = this.host.borrow_mut();
            if let Some(scene) = h.scenes.as_mut().and_then(|m| m.scene_mut(this.id)) {
                if let Some(intensity) = ibl {
                    scene.lighting.ibl_intensity = intensity.max(0.0);
                }
                if enabled {
                    if let Some((top, bottom)) = custom_gradient {
                        scene.lighting.set_gradient_sky(top, bottom);
                    } else {
                        scene.lighting.set_sky(params);
                    }
                }
                scene.lighting.set_draw_skybox(enabled);
            }
            Ok(this.clone())
        });

        methods.add_method("physics", |_, this, opts: Table| {
            let mut h = this.host.borrow_mut();
            if let Some(scene) = h.scenes.as_mut().and_then(|m| m.scene_mut(this.id))
                && let Some(gravity) = parse_vec3_field(&opts, "gravity")
            {
                scene.physics.set_gravity(gravity);
            }
            Ok(this.clone())
        });

        methods.add_method("env", |_, this, hdr_path: String| {
            let resolved = resolve_scene_path(&this.vm, &hdr_path);
            let mut h = this.host.borrow_mut();
            if let Some(scene) = h.scenes.as_mut().and_then(|m| m.scene_mut(this.id)) {
                scene.lighting.set_env_hdr(resolved);
                scene.lighting.set_draw_skybox(true);
            }
            Ok(this.clone())
        });

        methods.add_method("post", |_, this, opts: Table| {
            let mut h = this.host.borrow_mut();
            if let Some(scene) = h.scenes.as_mut().and_then(|m| m.scene_mut(this.id)) {
                if let Ok(Some(exp)) = opts.get::<Option<f32>>("exposure") {
                    scene.post.set_exposure(exp);
                }
                if let Ok(Some(tm)) = opts.get::<Option<bool>>("tonemap") {
                    scene.post.tonemap_enabled = tm;
                    scene.post.mark_dirty();
                }
                if let Ok(bloom_tbl) = opts.get::<Table>("bloom") {
                    let mut cfg = BloomConfig {
                        enabled: bloom_tbl.get::<Option<bool>>("enabled")?.unwrap_or(true),
                        ..BloomConfig::default()
                    };
                    if let Ok(Some(s)) = bloom_tbl.get::<Option<f32>>("strength") {
                        if s.is_finite() {
                            cfg.strength = s.max(0.0);
                        }
                    } else if let Ok(Some(i)) = bloom_tbl.get::<Option<f32>>("intensity")
                        && i.is_finite()
                    {
                        // Legacy scripts pass thresholded bloom intensity; scale for myth's unthresholded bloom.
                        cfg.strength = (i.max(0.0) * 0.12).clamp(0.0, 0.15);
                    }
                    if let Ok(Some(r)) = bloom_tbl.get::<Option<f32>>("radius")
                        && r.is_finite()
                    {
                        cfg.radius = r.max(0.0);
                    }
                    scene.post.set_bloom(cfg);
                }
                if let Ok(ssao_tbl) = opts.get::<Table>("ssao") {
                    let mut cfg = SsaoConfig {
                        enabled: ssao_tbl.get::<Option<bool>>("enabled")?.unwrap_or(true),
                        ..SsaoConfig::default()
                    };
                    if let Ok(Some(r)) = ssao_tbl.get::<Option<f32>>("radius") {
                        cfg.radius = r;
                    }
                    if let Ok(Some(b)) = ssao_tbl.get::<Option<f32>>("bias") {
                        cfg.bias = b;
                    }
                    if let Ok(Some(i)) = ssao_tbl.get::<Option<f32>>("intensity") {
                        cfg.intensity = i;
                    }
                    if let Ok(Some(sc)) = ssao_tbl.get::<Option<u32>>("sample_count") {
                        cfg.sample_count = sc;
                    }
                    scene.post.set_ssao(cfg);
                }
                if let Ok(vig_tbl) = opts.get::<Table>("vignette") {
                    let mut cfg = VignetteConfig {
                        enabled: vig_tbl.get::<Option<bool>>("enabled")?.unwrap_or(true),
                        ..VignetteConfig::default()
                    };
                    if let Ok(Some(v)) = vig_tbl.get::<Option<f32>>("intensity") {
                        cfg.intensity = v;
                    }
                    if let Ok(Some(v)) = vig_tbl.get::<Option<f32>>("smoothness") {
                        cfg.smoothness = v;
                    }
                    if let Ok(Some(v)) = vig_tbl.get::<Option<f32>>("chromatic") {
                        cfg.chromatic_aberration = v;
                    }
                    if let Ok(Some(v)) = vig_tbl.get::<Option<f32>>("saturation") {
                        cfg.saturation = v;
                    }
                    if let Ok(Some(v)) = vig_tbl.get::<Option<f32>>("contrast") {
                        cfg.contrast = v;
                    }
                    if let Ok(Some(v)) = vig_tbl.get::<Option<f32>>("film_grain") {
                        cfg.film_grain = v;
                    }
                    scene.post.set_vignette(cfg);
                }
            }
            if let Ok(custom_val) = opts.get::<Value>("custom_shader") {
                let h_ref = &mut *h;
                match custom_val {
                    Value::Boolean(false) => {
                        if let Some(scene) =
                            h_ref.scenes.as_mut().and_then(|m| m.scene_mut(this.id))
                        {
                            scene.post.clear_custom_effects();
                        }
                    }
                    Value::Table(tbl) => {
                        let wgsl = tbl.get::<String>("wgsl")?;
                        let name = tbl
                            .get::<Option<String>>("name")?
                            .unwrap_or_else(|| "custom_post".to_string());
                        let enabled = tbl.get::<Option<bool>>("enabled")?.unwrap_or(true);
                        let mut params = [0.0f32; 12];
                        if let Ok(ptbl) = tbl.get::<Table>("params") {
                            for (i, slot) in params.iter_mut().enumerate() {
                                if let Ok(Some(v)) = ptbl.get::<Option<f32>>(i + 1) {
                                    *slot = v;
                                }
                            }
                        }
                        let (_, shaders) = h_ref
                            .compositor
                            .ensure_context_and_shaders()
                            .map_err(|e| mlua::Error::RuntimeError(e.to_string()))?;
                        let shader_id = shaders.register_source(name.clone(), wgsl);
                        if let Some(scene) =
                            h_ref.scenes.as_mut().and_then(|m| m.scene_mut(this.id))
                        {
                            scene.post.clear_custom_effects();
                            scene.post.push_custom_effect(CustomPostEffectSpec {
                                name,
                                shader_id,
                                enabled,
                                params,
                            });
                        }
                    }
                    _ => {}
                }
            }
            Ok(this.clone())
        });

        methods.add_method("camera", |_, this, opts: Table| {
            let mut h = this.host.borrow_mut();
            if let Some(scene) = h.scenes.as_mut().and_then(|m| m.scene_mut(this.id)) {
                if let Ok(orbit) = opts.get::<Table>("orbit") {
                    let target = parse_vec3_field(&orbit, "target").unwrap_or(scene.camera.target);
                    let dist = orbit
                        .get::<Option<f32>>("distance")?
                        .unwrap_or(5.0)
                        .max(0.05);
                    let yaw = orbit.get::<Option<f32>>("yaw")?.unwrap_or(0.0).to_radians();
                    let pitch = orbit
                        .get::<Option<f32>>("pitch")?
                        .unwrap_or(0.0)
                        .clamp(-89.0, 89.0)
                        .to_radians();
                    let horiz = dist * pitch.cos();
                    scene.camera.target = target;
                    scene.camera.position = Vec3::new(
                        target.x + yaw.sin() * horiz,
                        target.y + pitch.sin() * dist,
                        target.z + yaw.cos() * horiz,
                    );
                } else {
                    if let Some(pos) = parse_vec3_field(&opts, "pos") {
                        scene.camera.position = pos;
                    }
                    if let Some(target) = parse_vec3_field(&opts, "target") {
                        scene.camera.target = target;
                    }
                }
                if let Some(up) = parse_vec3_field(&opts, "up") {
                    scene.camera.up = up;
                }
                if let Ok(Some(half_h)) = opts.get::<Option<f32>>("ortho") {
                    scene.camera.projection = CameraProjection::Orthographic {
                        half_height: half_h.max(0.01),
                    };
                } else if let Ok(Some(fov)) = opts.get::<Option<f32>>("fov") {
                    scene.camera.projection = CameraProjection::Perspective { fov_deg: fov };
                }
                if let Ok(Some(near)) = opts.get::<Option<f32>>("near") {
                    scene.camera.near = near;
                }
                if let Ok(Some(far)) = opts.get::<Option<f32>>("far") {
                    scene.camera.far = far;
                }
            }
            Ok(this.clone())
        });

        methods.add_method(
            "camera_play",
            |_, this, (target, opts): (Value, Option<Table>)| {
                match target {
                    Value::String(path_str) => {
                        let resolved = resolve_scene_path(&this.vm, &path_str.to_str()?);
                        let looping = opts
                            .as_ref()
                            .and_then(|t| t.get::<Option<bool>>("loop").ok().flatten())
                            .unwrap_or(false);
                        let speed = opts
                            .as_ref()
                            .and_then(|t| t.get::<Option<f32>>("speed").ok().flatten())
                            .unwrap_or(1.0);
                        let mut h = this.host.borrow_mut();
                        if let Some(scene) = h.scenes.as_mut().and_then(|m| m.scene_mut(this.id)) {
                            scene
                                .camera
                                .play_vmd(&resolved, looping, speed)
                                .map_err(|e| mlua::Error::RuntimeError(e.to_string()))?;
                        }
                    }
                    Value::Table(track_tbl) => {
                        let mut keyframes = Vec::new();
                        if let Ok(kfs) = track_tbl.get::<Table>("keyframes") {
                            for entry in kfs.sequence_values::<Table>() {
                                let kf = entry?;
                                keyframes.push(CameraKeyframe {
                                    time_sec: kf.get::<Option<f32>>("time")?.unwrap_or(0.0),
                                    position: parse_vec3_field(&kf, "pos")
                                        .unwrap_or(Vec3::new(0.0, 2.0, 5.0)),
                                    target: parse_vec3_field(&kf, "target").unwrap_or(Vec3::ZERO),
                                    fov_deg: kf.get::<Option<f32>>("fov")?.unwrap_or(60.0),
                                });
                            }
                        }
                        let track = CameraTrack {
                            keyframes,
                            looping: track_tbl.get::<Option<bool>>("loop")?.unwrap_or(false),
                            speed: track_tbl.get::<Option<f32>>("speed")?.unwrap_or(1.0),
                            easing: match track_tbl.get::<Option<String>>("easing")?.as_deref() {
                                Some("linear") => CameraEasing::Linear,
                                _ => CameraEasing::Smoothstep,
                            },
                        };
                        let mut h = this.host.borrow_mut();
                        if let Some(scene) = h.scenes.as_mut().and_then(|m| m.scene_mut(this.id)) {
                            scene.camera.play(track);
                        }
                    }
                    _ => {}
                }
                Ok(this.clone())
            },
        );

        methods.add_method("music", |_, this, (path, opts): (String, Option<Table>)| {
            let resolved = resolve_scene_path(&this.vm, &path);
            let looping = opts
                .as_ref()
                .and_then(|t| t.get::<Option<bool>>("loop").ok().flatten())
                .unwrap_or(false);
            let volume = opts
                .as_ref()
                .and_then(|t| t.get::<Option<f32>>("volume").ok().flatten())
                .unwrap_or(1.0);
            let mut h = this.host.borrow_mut();
            if let Some(scene) = h.scenes.as_mut().and_then(|m| m.scene_mut(this.id)) {
                scene
                    .play_music(&resolved, looping, volume)
                    .map_err(mlua::Error::RuntimeError)?;
            }
            Ok(this.clone())
        });

        methods.add_method("add_light", |_, this, opts: Table| {
            let pos = parse_vec3_field(&opts, "pos").unwrap_or(Vec3::new(0.0, 3.0, 0.0));
            let color = opts
                .get::<Value>("color")
                .ok()
                .and_then(|v| parse_linear_color(&v))
                .unwrap_or(LinearColor::WHITE);
            let intensity = opts.get::<Option<f32>>("intensity")?.unwrap_or(10.0);
            let range = opts.get::<Option<f32>>("range")?.unwrap_or(20.0);
            let light = match opts.get::<Option<String>>("kind")?.as_deref() {
                Some("spot") => {
                    let dir = parse_vec3_field(&opts, "dir").unwrap_or(Vec3::NEG_Y);
                    let inner = opts
                        .get::<Option<f32>>("inner")?
                        .unwrap_or(15.0)
                        .to_radians();
                    let outer = opts
                        .get::<Option<f32>>("outer")?
                        .unwrap_or(35.0)
                        .to_radians();
                    SceneLight::spot(pos, dir, color, intensity, range, inner, outer)
                }
                _ => SceneLight::point(pos, color, intensity, range),
            };
            let mut h = this.host.borrow_mut();
            let id = h
                .scenes
                .as_mut()
                .and_then(|m| m.scene_mut(this.id))
                .map(|s| s.lighting.add_light(light).data().as_ffi())
                .unwrap_or(0);
            Ok(id)
        });

        methods.add_method("update_light", |_, this, (raw_id, opts): (u64, Table)| {
            let light_id = LightId::from(KeyData::from_ffi(raw_id));
            let mut h = this.host.borrow_mut();
            if let Some(scene) = h.scenes.as_mut().and_then(|m| m.scene_mut(this.id))
                && let Some(mut light) = scene.lighting.light(light_id).copied()
            {
                if let Some(pos) = parse_vec3_field(&opts, "pos") {
                    light.position = pos;
                }
                if let Ok(v) = opts.get::<Value>("color")
                    && let Some(c) = parse_linear_color(&v)
                {
                    light.color = c;
                }
                if let Ok(Some(intensity)) = opts.get::<Option<f32>>("intensity") {
                    light.intensity = intensity.max(0.0);
                }
                if let Ok(Some(range)) = opts.get::<Option<f32>>("range") {
                    light.range = range.max(0.01);
                }
                scene.lighting.update_light(light_id, light);
            }
            Ok(this.clone())
        });

        methods.add_method("remove_light", |_, this, raw_id: u64| {
            let light_id = LightId::from(KeyData::from_ffi(raw_id));
            let mut h = this.host.borrow_mut();
            let removed = h
                .scenes
                .as_mut()
                .and_then(|m| m.scene_mut(this.id))
                .is_some_and(|s| s.lighting.remove_light(light_id));
            Ok(removed)
        });

        methods.add_method("fps", |_, this, ()| {
            let h = this.host.borrow();
            let fps = h
                .scenes
                .as_ref()
                .and_then(|m| m.scene(this.id))
                .map_or(0.0, hati_gfx::SceneInstance::fps);
            Ok(fps)
        });

        methods.add_method("pause", |_, this, paused: bool| {
            let mut h = this.host.borrow_mut();
            if let Some(scene) = h.scenes.as_mut().and_then(|m| m.scene_mut(this.id)) {
                scene.set_paused(paused);
            }
            Ok(this.clone())
        });

        methods.add_method("fps_limit", |_, this, limit: Value| {
            let fps = match limit {
                Value::Integer(v) if v > 0 => Some(v as f32),
                Value::Number(v) if v.is_finite() && v > 0.0 => Some(v as f32),
                _ => None,
            };
            let mut h = this.host.borrow_mut();
            if let Some(scene) = h.scenes.as_mut().and_then(|m| m.scene_mut(this.id)) {
                scene.set_fps_limit(fps);
            }
            Ok(this.clone())
        });

        methods.add_method("shadows", |_, this, enabled: bool| {
            let mut h = this.host.borrow_mut();
            if let Some(scene) = h.scenes.as_mut().and_then(|m| m.scene_mut(this.id)) {
                scene.shadows_enabled = enabled;
            }
            Ok(this.clone())
        });

        methods.add_method("msaa", |_, this, samples: u32| {
            let msaa = match samples {
                2.. => MsaaSamples::X4,
                _ => MsaaSamples::Off,
            };
            let mut h = this.host.borrow_mut();
            if let Some(scene) = h.scenes.as_mut().and_then(|m| m.scene_mut(this.id)) {
                scene.msaa = msaa;
            }
            Ok(this.clone())
        });

        methods.add_method("shader", |_, this, source_or_path: String| {
            let resolved = resolve_scene_path(&this.vm, &source_or_path);
            let (name, wgsl) = if !source_or_path.contains('\n') && resolved.is_file() {
                let src = std::fs::read_to_string(&resolved)
                    .map_err(|e| mlua::Error::RuntimeError(e.to_string()))?;
                (resolved.display().to_string(), src)
            } else {
                (format!("custom_3d_{:?}", this.id), source_or_path)
            };
            let mut h = this.host.borrow_mut();
            if let Some(scene) = h.scenes.as_mut().and_then(|m| m.scene_mut(this.id)) {
                scene
                    .register_shader_template(&name, &wgsl, ShaderTemplateMode::MaterialBody)
                    .map_err(|e| mlua::Error::RuntimeError(e.to_string()))?;
            }
            Ok(ShaderHandle { name, source: wgsl })
        });

        methods.add_method(
            "set_particles_origin",
            |_, this, (raw_id, x, y, z): (u64, f32, f32, f32)| {
                let id = EmitterId::from(KeyData::from_ffi(raw_id));
                let mut h = this.host.borrow_mut();
                if let Some(scene) = h.scenes.as_mut().and_then(|m| m.scene_mut(this.id)) {
                    scene.particles.set_origin(id, Vec3::new(x, y, z));
                }
                Ok(this.clone())
            },
        );

        methods.add_method(
            "set_particles_emitting",
            |_, this, (raw_id, emitting): (u64, bool)| {
                let id = EmitterId::from(KeyData::from_ffi(raw_id));
                let mut h = this.host.borrow_mut();
                if let Some(scene) = h.scenes.as_mut().and_then(|m| m.scene_mut(this.id)) {
                    scene.particles.set_emitting(id, emitting);
                }
                Ok(this.clone())
            },
        );

        methods.add_method("clear_particles", |_, this, raw_id: u64| {
            let id = EmitterId::from(KeyData::from_ffi(raw_id));
            let mut h = this.host.borrow_mut();
            if let Some(scene) = h.scenes.as_mut().and_then(|m| m.scene_mut(this.id)) {
                scene.particles.clear_emitter(id);
            }
            Ok(this.clone())
        });

        methods.add_method("particles_count", |_, this, raw_id: u64| {
            let id = EmitterId::from(KeyData::from_ffi(raw_id));
            let h = this.host.borrow();
            let count = h
                .scenes
                .as_ref()
                .and_then(|m| m.scene(this.id))
                .map_or(0, |s| s.particles.alive_count(id));
            Ok(count)
        });

        methods.add_method("remove_particles", |_, this, raw_id: u64| {
            let id = EmitterId::from(KeyData::from_ffi(raw_id));
            let mut h = this.host.borrow_mut();
            let removed = h
                .scenes
                .as_mut()
                .and_then(|m| m.scene_mut(this.id))
                .is_some_and(|s| s.particles.remove_emitter(id));
            Ok(removed)
        });

        methods.add_method("particles", |_, this, opts: Table| {
            let mut desc = EmitterDesc::default();
            if let Ok(Some(cap)) = opts.get::<Option<usize>>("capacity") {
                desc.capacity = cap;
            }
            if let Some(origin) = parse_vec3_field(&opts, "origin") {
                desc.config.origin = origin;
            }
            if let Ok(Some(rate)) = opts.get::<Option<f32>>("rate") {
                desc.config.emit_rate = rate.max(0.0);
                if opts.get::<Option<bool>>("emitting")?.is_none() {
                    desc.emitting = rate > 0.0;
                }
            }
            if let Ok(Some(emitting)) = opts.get::<Option<bool>>("emitting") {
                desc.emitting = emitting;
            }
            if let Some(gravity) = parse_vec3_field(&opts, "gravity") {
                desc.config.gravity = gravity;
            }
            if let Ok(Some(drag)) = opts.get::<Option<f32>>("drag") {
                desc.config.drag = drag.max(0.0);
            }
            if let Ok(Some(v)) = opts.get::<Option<f32>>("size_start") {
                desc.config.size_start = v;
            }
            if let Ok(Some(v)) = opts.get::<Option<f32>>("size_end") {
                desc.config.size_end = v;
            }
            if let Ok(Some(v)) = opts.get::<Option<f32>>("life_min") {
                desc.config.lifetime_min = v;
            }
            if let Ok(Some(v)) = opts.get::<Option<f32>>("life_max") {
                desc.config.lifetime_max = v;
            }
            if let Ok(Some(v)) = opts.get::<Option<f32>>("speed_min") {
                desc.config.speed_min = v;
            }
            if let Ok(Some(v)) = opts.get::<Option<f32>>("speed_max") {
                desc.config.speed_max = v;
            }
            if let Ok(v) = opts.get::<Value>("color_start")
                && let Some(c) = parse_linear_color(&v)
            {
                desc.config.color_start = c;
            }
            if let Ok(v) = opts.get::<Value>("color_end")
                && let Some(c) = parse_linear_color(&v)
            {
                desc.config.color_end = c;
            }
            if let Ok(Some(shape)) = opts.get::<Option<String>>("shape") {
                desc.shape = match shape.as_str() {
                    "circle" => ParticleShape::Circle,
                    "quad" => ParticleShape::Quad,
                    "ring" => ParticleShape::Ring,
                    "star" => ParticleShape::Star,
                    _ => ParticleShape::Soft,
                };
            }
            if let Ok(Some(blend)) = opts.get::<Option<String>>("blend") {
                desc.blend = match blend.as_str() {
                    "alpha" => BlendMode::AlphaStraight,
                    _ => BlendMode::Additive,
                };
            }
            let mut h = this.host.borrow_mut();
            let id = h
                .scenes
                .as_mut()
                .and_then(|m| m.scene_mut(this.id))
                .map(|s| s.particles.add_emitter(desc).data().as_ffi())
                .unwrap_or(0);
            Ok(id)
        });

        methods.add_method(
            "burst_particles",
            |_, this, (raw_id, count, opts): (u64, usize, Option<Table>)| {
                let emitter_id = EmitterId::from(KeyData::from_ffi(raw_id));
                let mut h = this.host.borrow_mut();
                if let Some(scene) = h.scenes.as_mut().and_then(|m| m.scene_mut(this.id)) {
                    if let Some(ref tbl) = opts
                        && let Some(cfg) = scene.particles.emitter_config_mut(emitter_id)
                    {
                        if let Some(origin) = parse_vec3_field(tbl, "origin") {
                            cfg.origin = origin;
                        }
                        if let Ok(v) = tbl.get::<Value>("color_start")
                            && let Some(c) = parse_linear_color(&v)
                        {
                            cfg.color_start = c;
                        }
                        if let Ok(v) = tbl.get::<Value>("color_end")
                            && let Some(c) = parse_linear_color(&v)
                        {
                            cfg.color_end = c;
                        }
                        if let Ok(Some(v)) = tbl.get::<Option<f32>>("speed_min") {
                            cfg.speed_min = v;
                        }
                        if let Ok(Some(v)) = tbl.get::<Option<f32>>("speed_max") {
                            cfg.speed_max = v;
                        }
                    }
                    scene.particles.burst(emitter_id, count);
                }
                Ok(this.clone())
            },
        );

        methods.add_method(
            "primitive",
            |_, this, (kind_str, opts): (String, Option<Table>)| {
                let kind = match kind_str.as_str() {
                    "plane" => PrimitiveKind::Plane {
                        width: opts
                            .as_ref()
                            .and_then(|t| t.get::<Option<f32>>("width").ok().flatten())
                            .unwrap_or(10.0),
                        depth: opts
                            .as_ref()
                            .and_then(|t| t.get::<Option<f32>>("depth").ok().flatten())
                            .unwrap_or(10.0),
                    },
                    "sphere" => PrimitiveKind::Sphere {
                        radius: opts
                            .as_ref()
                            .and_then(|t| t.get::<Option<f32>>("radius").ok().flatten())
                            .unwrap_or(0.5),
                        segments: opts
                            .as_ref()
                            .and_then(|t| t.get::<Option<u32>>("segments").ok().flatten())
                            .unwrap_or(24),
                        rings: opts
                            .as_ref()
                            .and_then(|t| t.get::<Option<u32>>("rings").ok().flatten())
                            .unwrap_or(16),
                    },
                    "cylinder" => PrimitiveKind::Cylinder {
                        radius: opts
                            .as_ref()
                            .and_then(|t| t.get::<Option<f32>>("radius").ok().flatten())
                            .unwrap_or(0.5),
                        height: opts
                            .as_ref()
                            .and_then(|t| t.get::<Option<f32>>("height").ok().flatten())
                            .unwrap_or(1.0),
                        segments: opts
                            .as_ref()
                            .and_then(|t| t.get::<Option<u32>>("segments").ok().flatten())
                            .unwrap_or(24),
                    },
                    _ => PrimitiveKind::Box {
                        size: opts
                            .as_ref()
                            .and_then(|t| parse_vec3_field(t, "size"))
                            .unwrap_or(Vec3::ONE),
                    },
                };
                let mat = opts
                    .as_ref()
                    .map(parse_physical_material)
                    .unwrap_or_else(|| PhysicalMaterial::new(Vec4::ONE));
                let tex_path = opts
                    .as_ref()
                    .and_then(|t| t.get::<Option<String>>("texture").ok().flatten())
                    .filter(|s| !s.is_empty());
                let unlit = opts
                    .as_ref()
                    .and_then(|t| t.get::<Option<bool>>("unlit").ok().flatten())
                    .unwrap_or(false);

                let node_id = {
                    let mut h = this.host.borrow_mut();
                    let mgr = h
                        .scenes
                        .as_mut()
                        .ok_or_else(|| mlua::Error::RuntimeError("scene manager missing".into()))?;
                    if let Some(raw_path) = tex_path {
                        let resolved = resolve_scene_path(&this.vm, &raw_path);
                        let tex_id = mgr
                            .load_texture_srgb(&resolved)
                            .map_err(|e| mlua::Error::RuntimeError(e.to_string()))?;
                        mat.set_map(Some(tex_id));
                    }
                    if unlit {
                        if let Some(tex) = mat.map() {
                            mat.set_emissive_map(Some(tex));
                        }
                        let c = mat.color();
                        mat.set_emissive(Vec3::new(c.x, c.y, c.z));
                        mat.set_emissive_intensity(1.0);
                        mat.set_roughness(1.0);
                        mat.set_metalness(0.0);
                    }
                    mgr.add_primitive(this.id, &kind_str, kind, mat)
                        .map_err(|e| mlua::Error::RuntimeError(e.to_string()))?
                };
                Ok(NodeHandle::new(
                    this.id,
                    node_id,
                    Rc::clone(&this.host),
                    Rc::clone(&this.vm),
                ))
            },
        );

        methods.add_method(
            "instances",
            |lua, this, (proto, xforms): (mlua::UserDataRef<NodeHandle>, Table)| {
                let out = lua.create_table()?;
                let mut h = this.host.borrow_mut();
                let mgr = h
                    .scenes
                    .as_mut()
                    .ok_or_else(|| mlua::Error::RuntimeError("scene manager missing".into()))?;
                for (i, entry) in xforms.sequence_values::<Table>().enumerate() {
                    let tbl = entry?;
                    let has_mat = tbl.contains_key("color")?
                        || tbl.contains_key("emissive")?
                        || tbl.contains_key("roughness")?
                        || tbl.contains_key("metallic")?
                        || tbl.contains_key("opacity")?;
                    let mat_override = has_mat.then(|| parse_physical_material(&tbl));
                    let nid = mgr
                        .add_instance(this.id, proto.node_id, mat_override)
                        .map_err(|e| mlua::Error::RuntimeError(e.to_string()))?;
                    if let Some(scene) = mgr.scene_mut(this.id) {
                        if let Some(pos) = parse_vec3_field(&tbl, "pos") {
                            scene.set_pos(nid, pos);
                        }
                        if let Some(rot) = parse_vec3_field(&tbl, "rot") {
                            scene
                                .set_rot(nid, Quat::from_euler(EulerRot::YXZ, rot.y, rot.x, rot.z));
                        }
                        if let Some(scale) = parse_vec3_field(&tbl, "scale") {
                            scene.set_scale(nid, scale);
                        }
                        if let Ok(Some(vis)) = tbl.get::<Option<bool>>("visible") {
                            scene.set_visible(nid, vis);
                        }
                        if let Ok(Some(cast)) = tbl.get::<Option<bool>>("cast_shadows") {
                            scene.set_cast_shadows(nid, cast);
                        }
                    }
                    out.set(
                        i + 1,
                        NodeHandle::new(this.id, nid, Rc::clone(&this.host), Rc::clone(&this.vm)),
                    )?;
                }
                Ok(out)
            },
        );

        methods.add_method(
            "model",
            |lua, this, (path, opts): (String, Option<Table>)| {
                let resolved = resolve_scene_path(&this.vm, &path);
                let enable_physics = opts
                    .as_ref()
                    .and_then(|t| t.get::<Option<bool>>("physics").ok().flatten())
                    .unwrap_or(false);
                let nodes = {
                    let mut h = this.host.borrow_mut();
                    let mgr = h
                        .scenes
                        .as_mut()
                        .ok_or_else(|| mlua::Error::RuntimeError("scene manager missing".into()))?;
                    let loaded = mgr
                        .load_model(this.id, &resolved)
                        .map_err(|e| mlua::Error::RuntimeError(e.to_string()))?;
                    if enable_physics {
                        for &nid in &loaded {
                            mgr.enable_mmd_physics(this.id, nid)
                                .map_err(|e| mlua::Error::RuntimeError(e.to_string()))?;
                        }
                    }
                    loaded
                };
                let out = lua.create_table()?;
                for (i, nid) in nodes.into_iter().enumerate() {
                    out.set(
                        i + 1,
                        NodeHandle::new(this.id, nid, Rc::clone(&this.host), Rc::clone(&this.vm)),
                    )?;
                }
                Ok(out)
            },
        );

        methods.add_method(
            "model_async",
            |lua, this, (path, cb, _opts): (String, Function, Option<Table>)| {
                let resolved = resolve_scene_path(&this.vm, &path);
                let req_id = {
                    let mut h = this.host.borrow_mut();
                    let mgr = h
                        .scenes
                        .as_mut()
                        .ok_or_else(|| mlua::Error::RuntimeError("scene manager missing".into()))?;
                    mgr.load_model_async(&resolved)
                        .map_err(|e| mlua::Error::RuntimeError(e.to_string()))?
                };
                let key = lua.create_registry_value(cb)?;
                this.vm
                    .borrow_mut()
                    .scene_model_callbacks
                    .insert(req_id, (this.id, key));
                Ok(req_id)
            },
        );

        methods.add_method(
            "raycast",
            |lua,
             this,
             (origin_tbl, dir_tbl, max_dist, mask): (Table, Table, Option<f32>, Option<u32>)| {
                let origin = parse_vec3_table(&origin_tbl).unwrap_or(Vec3::ZERO);
                let dir = parse_vec3_table(&dir_tbl)
                    .and_then(|v| v.try_normalize())
                    .unwrap_or(Vec3::NEG_Z);
                let max_d = max_dist.unwrap_or(100.0);
                let mut filter = QueryFilter::default();
                if let Some(m) = mask {
                    filter.groups = Some(CollisionGroups::new(u32::MAX, m));
                }
                let hit = {
                    let mut h = this.host.borrow_mut();
                    h.scenes
                        .as_mut()
                        .and_then(|m| m.scene_mut(this.id))
                        .and_then(|s| s.physics.raycast(origin, dir, max_d, filter))
                };
                let Some(hit) = hit else {
                    return Ok(Value::Nil);
                };
                let out = lua.create_table()?;
                out.set(
                    "node",
                    NodeHandle::new(
                        this.id,
                        hit.node,
                        Rc::clone(&this.host),
                        Rc::clone(&this.vm),
                    ),
                )?;
                out.set("distance", hit.distance)?;
                let pt = lua.create_table()?;
                pt.set(1, hit.point.x)?;
                pt.set(2, hit.point.y)?;
                pt.set(3, hit.point.z)?;
                out.set("point", pt)?;
                let norm = lua.create_table()?;
                norm.set(1, hit.normal.x)?;
                norm.set(2, hit.normal.y)?;
                norm.set(3, hit.normal.z)?;
                out.set("normal", norm)?;
                Ok(Value::Table(out))
            },
        );

        methods.add_method("group", |_, this, name: Option<String>| {
            let mut h = this.host.borrow_mut();
            let node_id = h
                .scenes
                .as_mut()
                .and_then(|m| m.scene_mut(this.id))
                .map(|s| s.add_empty_node(name.as_deref().unwrap_or("group")))
                .ok_or_else(|| mlua::Error::RuntimeError("scene not found".into()))?;
            Ok(NodeHandle::new(
                this.id,
                node_id,
                Rc::clone(&this.host),
                Rc::clone(&this.vm),
            ))
        });

        methods.add_method("pick", |_, this, (x, y, w, h_px): (f32, f32, f32, f32)| {
            let h = this.host.borrow();
            let picked = h
                .scenes
                .as_ref()
                .and_then(|m| m.pick_node(this.id, x, y, w, h_px));
            Ok(picked.map(|nid| {
                NodeHandle::new(this.id, nid, Rc::clone(&this.host), Rc::clone(&this.vm))
            }))
        });

        methods.add_method("destroy", |_, this, ()| {
            this.vm
                .borrow_mut()
                .owned_scenes
                .retain(|&id| id != this.id);
            let mut h = this.host.borrow_mut();
            if let Some(mgr) = h.scenes.as_mut() {
                mgr.destroy_scene(this.id);
            }
            for win in h.windows.values_mut() {
                if win.scene == Some(this.id) {
                    win.scene = None;
                }
            }
            Ok(())
        });
    }
}

pub fn create_scene_module(
    lua: &Lua,
    host: SharedHost,
    vm: SharedVm,
) -> Result<Table, mlua::Error> {
    let t = lua.create_table()?;
    t.set(
        "new",
        lua.create_function(move |_, _opts: Option<Table>| {
            let scene_id = {
                let mut h = host.borrow_mut();
                h.ensure_scenes().map_err(mlua::Error::RuntimeError)?;
                let h_ref = &mut *h;
                let ctx = h_ref
                    .compositor
                    .ensure_context()
                    .map_err(|e| mlua::Error::RuntimeError(e.to_string()))?;
                let mgr = h_ref
                    .scenes
                    .as_mut()
                    .ok_or_else(|| mlua::Error::RuntimeError("scene manager unavailable".into()))?;
                mgr.create_scene(ctx)
                    .map_err(|e| mlua::Error::RuntimeError(e.to_string()))?
            };
            vm.borrow_mut().owned_scenes.push(scene_id);
            Ok(SceneHandle {
                id: scene_id,
                host: Rc::clone(&host),
                vm: Rc::clone(&vm),
            })
        })?,
    )?;
    Ok(t)
}

fn resolve_scene_path(vm: &SharedVm, raw: &str) -> PathBuf {
    let p = PathBuf::from(raw);
    if p.is_absolute() {
        p
    } else {
        vm.borrow().base_dir.join(p)
    }
}

fn parse_vec3_table(t: &Table) -> Option<Vec3> {
    let x = t.get::<f32>(1).ok()?;
    let y = t.get::<f32>(2).ok()?;
    let z = t.get::<f32>(3).ok()?;
    Some(Vec3::new(x, y, z))
}

fn parse_vec3_field(t: &Table, key: &str) -> Option<Vec3> {
    let sub = t.get::<Table>(key).ok()?;
    parse_vec3_table(&sub)
}

fn apply_unlit_physical(mat: &PhysicalMaterial) {
    if let Some(tex) = mat.map() {
        mat.set_emissive_map(Some(tex));
    }
    let c = mat.color();
    mat.set_emissive(Vec3::new(c.x, c.y, c.z));
    mat.set_emissive_intensity(1.0);
    mat.set_roughness(1.0);
    mat.set_metalness(0.0);
}

fn apply_mmd_toon_patch(
    toon: &MmdToonMaterial,
    opts: &Table,
    loaded_tex: Option<mani::render3d::myth_resources::TextureHandle>,
) {
    let mut diffuse = toon.uniforms().diffuse_color;
    let mut diffuse_changed = false;
    if let Ok(v) = opts.get::<Value>("color")
        && let Some(c) = parse_linear_color(&v)
    {
        diffuse = [c.r, c.g, c.b, c.a];
        diffuse_changed = true;
    }
    if let Ok(Some(opacity)) = opts.get::<Option<f32>>("opacity")
        && opacity.is_finite()
    {
        diffuse[3] = opacity.clamp(0.0, 1.0);
        diffuse_changed = true;
    }
    if diffuse_changed {
        toon.set_diffuse_color(diffuse);
    }
    if let Ok(Some(true)) = opts.get::<Option<bool>>("transparent") {
        toon.set_alpha_mode(AlphaMode::Blend);
    }
    if let Ok(Some(ds)) = opts.get::<Option<bool>>("double_sided") {
        toon.set_side(if ds { Side::Double } else { Side::Front });
    }
    if let Ok(v) = opts.get::<Value>("emissive")
        && let Some(c) = parse_linear_color(&v)
    {
        let strength = opts
            .get::<Option<f32>>("emissive_strength")
            .ok()
            .flatten()
            .filter(|v| v.is_finite())
            .unwrap_or(1.0)
            .clamp(0.0, 2.0);
        toon.set_ambient_color([c.r * strength, c.g * strength, c.b * strength]);
    }
    if let Some(tex_id) = loaded_tex {
        toon.set_albedo_map(Some(tex_id));
    }
}

fn apply_physical_material_patch(mat: &PhysicalMaterial, opts: &Table) {
    if let Ok(v) = opts.get::<Value>("color")
        && let Some(c) = parse_linear_color(&v)
    {
        mat.set_color(Vec4::new(c.r, c.g, c.b, c.a));
    }
    if let Ok(Some(opacity)) = opts.get::<Option<f32>>("opacity") {
        let clamped = opacity.clamp(0.0, 1.0);
        mat.set_opacity(clamped);
        let mut c = mat.color();
        c.w = clamped;
        mat.set_color(c);
        if clamped < 0.999 {
            mat.set_alpha_mode(AlphaMode::Blend);
        }
    }
    if let Ok(Some(true)) = opts.get::<Option<bool>>("transparent") {
        mat.set_alpha_mode(AlphaMode::Blend);
    }
    if let Ok(v) = opts.get::<Value>("emissive")
        && let Some(c) = parse_linear_color(&v)
    {
        let strength = opts
            .get::<Option<f32>>("emissive_strength")
            .ok()
            .flatten()
            .unwrap_or(1.0)
            .max(0.0);
        mat.set_emissive(Vec3::new(c.r, c.g, c.b));
        mat.set_emissive_intensity(strength);
    } else if let Ok(Some(strength)) = opts.get::<Option<f32>>("emissive_strength") {
        let s = strength.max(0.0);
        if let Some(tex) = mat.map() {
            mat.set_emissive_map(Some(tex));
        }
        let c = mat.color();
        mat.set_emissive(Vec3::new(c.x, c.y, c.z));
        mat.set_emissive_intensity(s);
    }
    if let Ok(Some(r)) = opts.get::<Option<f32>>("roughness") {
        mat.set_roughness(r.clamp(0.0, 1.0));
    }
    if let Ok(Some(m)) = opts.get::<Option<f32>>("metallic") {
        mat.set_metalness(m.clamp(0.0, 1.0));
    }
    if let Ok(Some(ds)) = opts.get::<Option<bool>>("double_sided") {
        mat.set_side(if ds { Side::Double } else { Side::Front });
    }
}

fn parse_physical_material(opts: &Table) -> PhysicalMaterial {
    let mat = PhysicalMaterial::new(Vec4::ONE);
    apply_physical_material_patch(&mat, opts);
    mat
}

fn parse_body_desc(
    opts: &Table,
    transform: mani::core::Transform,
) -> Result<BodyDesc, mlua::Error> {
    let body_type = match opts.get::<Option<String>>("motion")?.as_deref() {
        Some("static") | Some("fixed") => BodyType::Fixed,
        Some("kinematic") => BodyType::KinematicPosition,
        _ => BodyType::Dynamic,
    };
    let shape = match opts.get::<Option<String>>("shape")?.as_deref() {
        Some("sphere") => ColliderShape::Sphere {
            radius: opts.get::<Option<f32>>("radius")?.unwrap_or(0.5).max(0.001),
        },
        Some("cylinder") => ColliderShape::Cylinder {
            half_height: (opts.get::<Option<f32>>("height")?.unwrap_or(1.0) * 0.5).max(0.001),
            radius: opts.get::<Option<f32>>("radius")?.unwrap_or(0.5).max(0.001),
        },
        Some("capsule") => ColliderShape::CapsuleY {
            half_height: (opts.get::<Option<f32>>("height")?.unwrap_or(1.0) * 0.5).max(0.001),
            radius: opts.get::<Option<f32>>("radius")?.unwrap_or(0.5).max(0.001),
        },
        _ => {
            let size = parse_vec3_field(opts, "size").unwrap_or(Vec3::ONE);
            ColliderShape::Cuboid {
                half_extents: (size * 0.5).max(Vec3::splat(0.001)),
            }
        }
    };
    let mut desc = BodyDesc {
        body_type,
        shape,
        transform,
        mass: opts.get::<Option<f32>>("mass")?,
        ..BodyDesc::default()
    };
    if let Ok(Some(f)) = opts.get::<Option<f32>>("friction") {
        desc.friction = f.max(0.0);
    }
    if let Ok(Some(r)) = opts.get::<Option<f32>>("restitution") {
        desc.restitution = r.max(0.0);
    }
    if let Ok(Some(d)) = opts.get::<Option<f32>>("linear_damping") {
        desc.linear_damping = d.max(0.0);
    }
    if let Ok(Some(d)) = opts.get::<Option<f32>>("angular_damping") {
        desc.angular_damping = d.max(0.0);
    }
    let group = opts.get::<Option<u32>>("group")?;
    let mask = opts.get::<Option<u32>>("mask")?;
    if group.is_some() || mask.is_some() {
        desc.collision_groups =
            CollisionGroups::new(group.unwrap_or(u32::MAX), mask.unwrap_or(u32::MAX));
    }
    Ok(desc)
}
