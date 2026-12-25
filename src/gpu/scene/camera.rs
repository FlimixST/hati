use std::cell::RefCell;
use std::rc::Rc;

use glam::{Vec3, Vec4};
use mani::formats::vmd as rmmd_vmd;
use mani::scene::camera::Projection;
use mani::scene::world::World;
use mlua::{Lua, MultiValue, Result as LuaResult, Value};

use crate::runtime::vm;

use super::lua_args::*;
use super::{MAX_ASSET_FILE_BYTES, SceneManager, read_file_bounded};

const CAMERA_NEAR_MAX: f32 = 1e6;
const CAMERA_FAR_MAX: f32 = 1e9;

fn clamp_near_far(near: f32, far: f32) -> (f32, f32) {
    let near = near.clamp(0.001, CAMERA_NEAR_MAX);
    // Relative epsilon keeps far strictly greater than near in f32 at large distances.
    let min_far = near * (1.0 + 1e-4) + 0.1;
    let far = far.max(min_far).min(CAMERA_FAR_MAX);
    (near, far)
}

pub(super) struct OrbitState {
    target: Vec3,
    distance: f32,
    yaw_deg: f32,
    pitch_deg: f32,
}

impl Default for OrbitState {
    fn default() -> Self {
        Self {
            target: Vec3::new(0.0, 1.0, 0.0),
            distance: 3.2,
            yaw_deg: 0.0,
            pitch_deg: 7.0,
        }
    }
}

pub(super) struct VmdCameraTrack {
    frames: Vec<rmmd_vmd::CameraFrame>,
    duration_seconds: f32,
    time: f32,
    looping: bool,
    speed: f32,
}

impl VmdCameraTrack {
    pub(super) fn is_active(&self, has_music: bool) -> bool {
        if has_music || self.looping || self.duration_seconds <= 0.0 {
            return true;
        }
        if self.speed > 0.0 {
            self.time < self.duration_seconds
        } else if self.speed < 0.0 {
            self.time > 0.0
        } else {
            false
        }
    }

    pub(super) fn step(&mut self, world: &mut World, synced_time: Option<f32>, dt: f32) -> bool {
        let eval_t = if let Some(st) = synced_time {
            if self.duration_seconds > 0.0 {
                if self.looping {
                    st.rem_euclid(self.duration_seconds)
                } else {
                    st.clamp(0.0, self.duration_seconds)
                }
            } else {
                st.max(0.0)
            }
        } else {
            if !self.is_active(false) {
                return false;
            }
            self.time += dt * self.speed;
            if self.duration_seconds > 0.0 {
                if self.looping {
                    self.time = self.time.rem_euclid(self.duration_seconds);
                } else {
                    self.time = self.time.clamp(0.0, self.duration_seconds);
                }
            } else {
                self.time = self.time.max(0.0);
            }
            self.time
        };
        if let Some(sample) = rmmd_vmd::sample_camera(&self.frames, eval_t) {
            apply_vmd_camera_sample(world, sample);
            return true;
        }
        false
    }
}

pub(super) fn lua_set_camera(
    mgr_rc: &Rc<RefCell<SceneManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let Some(scene_id) = arg_u32(&args, 0) else {
        return vm::nil_err(lua, "invalid scene");
    };
    let Some(opts) = arg_table(&args, 1) else {
        return vm::nil_err(lua, "expected camera table");
    };

    let mut mgr = mgr_rc.borrow_mut();
    let Some(scene) = mgr.scenes.get_mut(&scene_id) else {
        return vm::nil_err(lua, "invalid scene");
    };

    if let Ok(Value::Table(orbit_tbl)) = opts.raw_get::<Value>("orbit") {
        if let Some(t) = tbl_vec3(&orbit_tbl, "target") {
            scene.orbit.target = Vec3::from_array(t);
        }
        if let Some(d) = tbl_f32(&orbit_tbl, "distance") {
            scene.orbit.distance = d.max(0.05);
        }
        if let Some(y) = tbl_f32(&orbit_tbl, "yaw") {
            scene.orbit.yaw_deg = y;
        }
        if let Some(p) = tbl_f32(&orbit_tbl, "pitch") {
            scene.orbit.pitch_deg = p.clamp(-85.0, 85.0);
        }
        scene.world.camera.set_orbit(
            scene.orbit.target,
            scene.orbit.distance,
            scene.orbit.yaw_deg.to_radians(),
            scene.orbit.pitch_deg.to_radians(),
        );
    } else {
        if let Some(p) = tbl_vec3(opts, "pos") {
            scene.world.camera.position = Vec3::from_array(p);
        }
        if let Some(t) = tbl_vec3(opts, "target") {
            scene.world.camera.target = Vec3::from_array(t);
        }
        if let Some(u) = tbl_vec3(opts, "up") {
            scene.world.camera.up = Vec3::from_array(u).normalize_or(Vec3::Y);
        }
    }

    if let Some(ortho_h) = tbl_f32(opts, "ortho") {
        let (cur_near, cur_far) = match scene.world.camera.projection {
            Projection::Perspective { near, far, .. }
            | Projection::Orthographic { near, far, .. } => (near, far),
        };
        let (near, far) = clamp_near_far(
            tbl_f32(opts, "near").unwrap_or(cur_near),
            tbl_f32(opts, "far").unwrap_or(cur_far),
        );
        scene.world.camera.projection = Projection::Orthographic {
            half_height: ortho_h.max(0.01),
            near,
            far,
        };
    } else if tbl_f32(opts, "fov").is_some()
        || tbl_f32(opts, "near").is_some()
        || tbl_f32(opts, "far").is_some()
    {
        let (cur_fov, cur_near, cur_far) = match scene.world.camera.projection {
            Projection::Perspective {
                fov_y_rad,
                near,
                far,
            } => (fov_y_rad, near, far),
            Projection::Orthographic { near, far, .. } => (45.0_f32.to_radians(), near, far),
        };
        let fov = tbl_f32(opts, "fov")
            .map(|deg| deg.clamp(5.0, 150.0).to_radians())
            .unwrap_or(cur_fov);
        let (near, far) = clamp_near_far(
            tbl_f32(opts, "near").unwrap_or(cur_near),
            tbl_f32(opts, "far").unwrap_or(cur_far),
        );
        scene.world.camera.projection = Projection::Perspective {
            fov_y_rad: fov,
            near,
            far,
        };
    }

    scene.bump();
    ok_bool(true)
}

pub(super) fn lua_set_camera_vmd(
    mgr_rc: &Rc<RefCell<SceneManager>>,
    lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let Some(scene_id) = arg_u32(&args, 0) else {
        return vm::nil_err(lua, "invalid scene");
    };
    let path_opt = arg_str(&args, 1);
    let opts = arg_table(&args, 2);
    let looping = opts.and_then(|t| tbl_bool(t, "loop")).unwrap_or(true);
    let speed = opts.and_then(|t| tbl_f32(t, "speed")).unwrap_or(1.0);

    let mut mgr = mgr_rc.borrow_mut();
    let Some(raw_path) = path_opt else {
        if let Some(scene) = mgr.scenes.get_mut(&scene_id) {
            scene.camera_vmd = None;
            scene.bump();
        }
        return ok_bool(true);
    };

    if !mgr.scenes.contains_key(&scene_id) {
        return vm::nil_err(lua, "invalid scene");
    }

    let resolved = mgr.resolve_path(&raw_path);
    let bytes = match read_file_bounded(&resolved, MAX_ASSET_FILE_BYTES) {
        Ok(b) => b,
        Err(err) => return vm::nil_err(lua, format!("failed to read camera vmd: {err}")),
    };
    let motion = match rmmd_vmd::parse(&bytes) {
        Ok(m) => m,
        Err(err) => return vm::nil_err(lua, format!("camera vmd parse failed: {err}")),
    };
    if motion.camera_frames.is_empty() {
        return vm::nil_err(lua, "vmd file has no camera frames");
    }

    let duration_seconds = motion.duration_seconds();
    let Some(scene) = mgr.scenes.get_mut(&scene_id) else {
        return vm::nil_err(lua, "invalid scene");
    };
    if let Some(sample) = rmmd_vmd::sample_camera(&motion.camera_frames, 0.0) {
        apply_vmd_camera_sample(&mut scene.world, sample);
    }
    scene.camera_vmd = Some(VmdCameraTrack {
        frames: motion.camera_frames,
        duration_seconds,
        time: 0.0,
        looping,
        speed,
    });
    scene.bump();
    ok_bool(true)
}

pub(super) fn apply_vmd_camera_sample(world: &mut World, sample: rmmd_vmd::CameraSample) {
    world.camera.position = Vec3::from_array(sample.position);
    world.camera.target = Vec3::from_array(sample.target);
    world.camera.up = Vec3::from_array(sample.up).normalize_or(Vec3::Y);
    let (near, far) = match world.camera.projection {
        Projection::Perspective { near, far, .. } | Projection::Orthographic { near, far, .. } => {
            (near, far)
        }
    };
    world.camera.projection = Projection::Perspective {
        fov_y_rad: sample.fov_y_rad,
        near,
        far,
    };
}

pub(super) fn lua_pick(
    mgr_rc: &Rc<RefCell<SceneManager>>,
    _lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let (Some(scene_id), Some(x), Some(y), Some(w), Some(h)) = (
        arg_u32(&args, 0),
        arg_f32(&args, 1),
        arg_f32(&args, 2),
        arg_f32(&args, 3),
        arg_f32(&args, 4),
    ) else {
        return Ok(MultiValue::from_vec(vec![Value::Nil]));
    };

    let mut mgr = mgr_rc.borrow_mut();
    let Some(scene) = mgr.scenes.get_mut(&scene_id) else {
        return Ok(MultiValue::from_vec(vec![Value::Nil]));
    };
    scene.world.update_transforms();

    let Some(ray) = scene.world.camera.screen_ray(x, y, w, h) else {
        return Ok(MultiValue::from_vec(vec![Value::Nil]));
    };

    let mut best_id: Option<u32> = None;
    let mut best_t = f32::INFINITY;

    for (&node_id, node) in &scene.nodes {
        if !node.model_id.is_valid() {
            continue;
        }
        let Some(wn) = scene.world.get_node(node.world_node) else {
            continue;
        };
        if !wn.world_visible {
            continue;
        }
        let local_center = Vec3::from_array(node.bounds.center());
        let local_extents =
            (Vec3::from_array(node.bounds.max) - Vec3::from_array(node.bounds.min)) * 0.5;
        let local_radius = local_extents.length().max(0.05);

        let world_center = wn.world_matrix.transform_point3(local_center);
        let sx = wn.world_matrix.x_axis.truncate().length();
        let sy = wn.world_matrix.y_axis.truncate().length();
        let sz = wn.world_matrix.z_axis.truncate().length();
        let world_radius = local_radius * sx.max(sy).max(sz);

        if let Some(t) = ray_sphere_hit(ray.origin, ray.direction, world_center, world_radius)
            && t < best_t
        {
            best_t = t;
            best_id = Some(node_id);
        }
    }

    match best_id {
        Some(id) => Ok(MultiValue::from_vec(vec![Value::Integer(id as i32)])),
        None => Ok(MultiValue::from_vec(vec![Value::Nil])),
    }
}

pub(super) fn ray_sphere_hit(origin: Vec3, dir: Vec3, center: Vec3, radius: f32) -> Option<f32> {
    let oc = origin - center;
    let b = oc.dot(dir);
    let c = oc.dot(oc) - radius * radius;
    let disc = b * b - c;
    if disc < 0.0 {
        return None;
    }
    let sqrt_d = disc.sqrt();
    let t0 = -b - sqrt_d;
    if t0 >= 0.0 {
        return Some(t0);
    }
    let t1 = -b + sqrt_d;
    if t1 >= 0.0 { Some(t1) } else { None }
}

pub(super) fn lua_project(
    mgr_rc: &Rc<RefCell<SceneManager>>,
    _lua: &Lua,
    args: MultiValue,
) -> LuaResult<MultiValue> {
    let (Some(scene_id), Some(x), Some(y), Some(z), Some(w), Some(h)) = (
        arg_u32(&args, 0),
        arg_f32(&args, 1),
        arg_f32(&args, 2),
        arg_f32(&args, 3),
        arg_f32(&args, 4),
        arg_f32(&args, 5),
    ) else {
        return Ok(MultiValue::from_vec(vec![Value::Nil]));
    };
    if w <= 0.0 || h <= 0.0 {
        return Ok(MultiValue::from_vec(vec![Value::Nil]));
    }
    let mgr = mgr_rc.borrow();
    let Some(scene) = mgr.scenes.get(&scene_id) else {
        return Ok(MultiValue::from_vec(vec![Value::Nil]));
    };
    let vp = scene.world.camera.view_proj_matrix(w / h);
    let clip = vp * Vec4::new(x, y, z, 1.0);
    if clip.w <= 1e-6 {
        return Ok(MultiValue::from_vec(vec![Value::Nil]));
    }
    let ndc = clip.truncate() / clip.w;
    let sx = (ndc.x * 0.5 + 0.5) * w;
    let sy = (0.5 - ndc.y * 0.5) * h;
    Ok(MultiValue::from_vec(vec![
        Value::Number(f64::from(sx)),
        Value::Number(f64::from(sy)),
        Value::Number(f64::from(ndc.z)),
    ]))
}
