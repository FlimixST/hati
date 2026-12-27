//! MMD (PMX/VMD) character rig preserving IK chains, append bones, morph tables,
//! VMD show/IK tracks, vertex/UV/bone/material morphs, SDEF/QDEF skinning, and physics rig.

use std::collections::HashSet;
use std::path::Path;

use glam::{Mat4, Vec3};
use mani::anim::{
    AnimationClip, AnimationPlayer, MorphState, MorphTargetSet, PlaybackMode, Pose, Skeleton,
};
use mani::core::{SkinWeights, StaticVertex};
use mani::mmd::rmmd::pmx::{Joint as PmxJoint, RigidBody as PmxRigidBody};
use mani::mmd::rmmd::vmd as rmmd_vmd;
use mani::mmd::{
    LoadedPmx, MmdEdgeScales, MmdError, MmdMaterial, MmdMaterialOverride, MmdMorphEvaluator,
    MmdMorphTable, MmdPhysicsRig, MmdRigSolver, MmdSkinKind, MmdSkinner, MmdToonMaterial,
    SdefVertex, VmdShowIkTrack, extract_vmd_show_ik, vmd_to_clip_with_mmd_morphs,
};
use mani::physics::BodyHandle;
use mani::shader::ShaderId;

use crate::scene::NodeId;
use crate::scene::physics::ScenePhysics;

const PHYSICS_WARMUP_STEPS: u32 = 30;

/// Complete runtime state for a loaded PMX character driven by `mani-mmd`.
#[derive(Debug)]
pub struct MmdCharacter {
    pub name: String,
    pub skeleton: Skeleton,
    pub pose: Pose,
    pub rig_solver: MmdRigSolver,
    pub morph_table: MmdMorphTable,
    pub morph_evaluator: MmdMorphEvaluator,
    pub clip_morph_state: MorphState,
    pub morph_targets: Option<MorphTargetSet>,
    pub morph_state: Option<MorphState>,
    pub base_vertices: Vec<StaticVertex>,
    pub morphed_vertices: Vec<StaticVertex>,
    pub skinned_vertices: Vec<StaticVertex>,
    pub skin_weights: Vec<SkinWeights>,
    pub skin_kinds: Vec<MmdSkinKind>,
    pub sdef_vertices: Vec<SdefVertex>,
    pub use_cpu_mmd_skinning: bool,
    skinner: MmdSkinner,
    pub base_materials: Vec<MmdMaterial>,
    pub material_overrides: Vec<MmdMaterialOverride>,
    pub toon_materials: Vec<MmdToonMaterial>,
    pub edge_scales: MmdEdgeScales,
    pub pmx_rigid_bodies: Vec<PmxRigidBody>,
    pub pmx_joints: Vec<PmxJoint>,
    pub physics_rig: Option<MmdPhysicsRig>,
    attached_world_bodies: HashSet<BodyHandle>,
    needs_physics_reset: bool,
    pub player: AnimationPlayer,
    pub clips: Vec<AnimationClip>,
    pub show_ik_tracks: Vec<VmdShowIkTrack>,
    pub show_ik_visible: Option<bool>,
    materials_updated: bool,
    vertices_updated: bool,
}

impl MmdCharacter {
    /// Builds an [`MmdCharacter`] from a parsed [`LoadedPmx`], preserving all MMD sidecar data.
    #[must_use]
    pub fn from_loaded_pmx(loaded: LoadedPmx, toon_shader_id: ShaderId) -> Self {
        let mut pose = Pose::from_skeleton(&loaded.skeleton);
        pose.compute_matrices(&loaded.skeleton);
        let bone_count = loaded.skeleton.bone_count();
        let rig_solver = MmdRigSolver::new(&loaded.skeleton, loaded.ik_chains, loaded.append_bones);
        let morph_evaluator = MmdMorphEvaluator::new(&loaded.morph_table);
        let clip_morph_state = MorphState::new(loaded.morph_table.len());
        let morph_state = loaded
            .morphs
            .as_ref()
            .map(|set| MorphState::new(set.target_count()));
        let base_vertices = loaded.mesh.vertices;
        let morphed_vertices = base_vertices.clone();
        let skin_weights = loaded.mesh.skin.unwrap_or_default();
        let use_cpu_mmd_skinning =
            !skin_weights.is_empty() && loaded.skin_kinds.iter().any(|&k| k != MmdSkinKind::Lbs);
        let skinned_vertices = if use_cpu_mmd_skinning {
            base_vertices.clone()
        } else {
            Vec::new()
        };
        let skinner = MmdSkinner::new(if use_cpu_mmd_skinning { bone_count } else { 0 });
        let material_overrides = loaded
            .materials
            .iter()
            .map(MmdMaterialOverride::from_material)
            .collect();
        let toon_materials = loaded
            .materials
            .iter()
            .map(|mat| MmdToonMaterial::from_pmx_material(toon_shader_id, mat))
            .collect();
        let player = AnimationPlayer::new(&loaded.skeleton);

        Self {
            name: loaded.name,
            skeleton: loaded.skeleton,
            pose,
            rig_solver,
            morph_table: loaded.morph_table,
            morph_evaluator,
            clip_morph_state,
            morph_targets: loaded.morphs,
            morph_state,
            base_vertices,
            morphed_vertices,
            skinned_vertices,
            skin_weights,
            skin_kinds: loaded.skin_kinds,
            sdef_vertices: loaded.sdef_vertices,
            use_cpu_mmd_skinning,
            skinner,
            base_materials: loaded.materials,
            material_overrides,
            toon_materials,
            edge_scales: loaded.edge_scales,
            pmx_rigid_bodies: loaded.rigid_bodies,
            pmx_joints: loaded.joints,
            physics_rig: None,
            attached_world_bodies: HashSet::new(),
            needs_physics_reset: false,
            player,
            clips: Vec::new(),
            show_ik_tracks: Vec::new(),
            show_ik_visible: None,
            materials_updated: false,
            vertices_updated: false,
        }
    }

    /// Spawns a Bullet3 MMD physics rig placed at `model_world`, mirrors scene colliders,
    /// adds a ground plane at `y = 0`, and warms the rig up on the current pose.
    ///
    /// # Errors
    /// Returns [`MmdError`] if Bullet world or constraint creation fails.
    pub fn enable_physics(
        &mut self,
        scene_physics: &ScenePhysics,
        self_node: NodeId,
        model_world: Mat4,
    ) -> Result<(), MmdError> {
        self.disable_physics();
        if self.pmx_rigid_bodies.is_empty() {
            return Ok(());
        }
        // Rigid body offsets are authored relative to bind pose, not the active animation frame.
        let mut rest_pose = Pose::from_skeleton(&self.skeleton);
        rest_pose.compute_matrices(&self.skeleton);
        let mut rig = MmdPhysicsRig::new(
            &self.skeleton,
            &rest_pose,
            &self.pmx_rigid_bodies,
            &self.pmx_joints,
        )?;
        let _ = rig.add_ground_plane(0.0);
        attach_new_world_bodies(
            &mut rig,
            &mut self.attached_world_bodies,
            scene_physics,
            self_node,
        );
        let _ = rig.sync_world_bodies(scene_physics.world());
        rig.reset_to_pose_in_world(&self.pose, model_world)?;
        rig.warmup_in_world(
            &self.skeleton,
            &mut self.pose,
            model_world,
            PHYSICS_WARMUP_STEPS,
        )?;
        self.physics_rig = Some(rig);
        Ok(())
    }

    pub fn reset_physics(&mut self, model_world: Mat4) {
        if let Some(ref mut rig) = self.physics_rig {
            let _ = rig.reset_to_pose_in_world(&self.pose, model_world);
            let _ = rig.warmup_in_world(&self.skeleton, &mut self.pose, model_world, 10);
        }
    }

    pub fn disable_physics(&mut self) {
        self.physics_rig = None;
        self.attached_world_bodies.clear();
    }

    /// Loads a VMD motion file, mapping all MMD morph types and extracting show/IK tracks.
    ///
    /// # Errors
    /// Returns [`MmdError`] if the VMD file cannot be read or parsed.
    pub fn load_vmd_file(&mut self, path: impl AsRef<Path>) -> Result<usize, MmdError> {
        let motion = rmmd_vmd::load_file(path)?;
        let clip = vmd_to_clip_with_mmd_morphs(&motion, &self.skeleton, &self.morph_table);
        let show_ik = extract_vmd_show_ik(&motion, &self.skeleton);
        let index = self.clips.len();
        self.clips.push(clip);
        self.show_ik_tracks.push(show_ik);
        Ok(index)
    }

    /// Parses raw VMD bytes, mapping all MMD morph types and extracting show/IK tracks.
    ///
    /// # Errors
    /// Returns [`MmdError`] if the bytes are not valid VMD data.
    pub fn load_vmd_bytes(&mut self, bytes: &[u8]) -> Result<usize, MmdError> {
        let motion = rmmd_vmd::parse(bytes)?;
        let clip = vmd_to_clip_with_mmd_morphs(&motion, &self.skeleton, &self.morph_table);
        let show_ik = extract_vmd_show_ik(&motion, &self.skeleton);
        let index = self.clips.len();
        self.clips.push(clip);
        self.show_ik_tracks.push(show_ik);
        Ok(index)
    }

    pub fn play_clip(&mut self, clip_index: usize, mode: PlaybackMode) -> bool {
        if clip_index >= self.clips.len() {
            return false;
        }
        self.player.play(clip_index, mode);
        // Reset physics on the next update once the clip's starting pose is evaluated.
        self.needs_physics_reset = true;
        true
    }

    pub fn blend_to_clip(
        &mut self,
        clip_index: usize,
        mode: PlaybackMode,
        duration_sec: f32,
    ) -> bool {
        if clip_index >= self.clips.len() {
            return false;
        }
        self.player.blend_to(clip_index, mode, duration_sec);
        true
    }

    pub fn set_morph_weight(&mut self, name: &str, weight: f32) -> bool {
        self.morph_evaluator
            .set_weight_by_name(&self.morph_table, name, weight)
    }

    pub fn reset_morphs(&mut self) {
        self.morph_evaluator.reset();
    }

    pub fn has_sdef(&self) -> bool {
        !self.sdef_vertices.is_empty()
    }

    pub fn take_materials_updated(&mut self) -> bool {
        std::mem::take(&mut self.materials_updated)
    }

    pub fn take_vertices_updated(&mut self) -> bool {
        std::mem::take(&mut self.vertices_updated)
    }

    /// Advances animation, morphs, IK, world-space Bullet3 MMD physics, SDEF/QDEF skinning,
    /// and toon lights.
    pub fn update(
        &mut self,
        dt_sec: f32,
        master_time_sec: Option<f32>,
        scene_physics: &ScenePhysics,
        self_node: NodeId,
        model_world: Mat4,
        sun_direction: Vec3,
    ) -> &[Mat4] {
        let mut did_seek = std::mem::take(&mut self.needs_physics_reset);
        if let Some(master_t) = master_time_sec {
            if let Some(clip_idx) = self.player.current_clip()
                && let Some(clip) = self.clips.get(clip_idx)
            {
                let target_t = master_t.clamp(0.0, clip.duration.max(0.0));
                let cur_t = self.player.current_time();
                let delta = target_t - cur_t;
                if delta < -0.001 || delta > 0.10 {
                    self.player.play(clip_idx, PlaybackMode::Clamp);
                    if target_t > 0.0 {
                        self.player.update(target_t, &self.clips);
                    }
                    did_seek = true;
                } else if delta > 0.0 {
                    self.player.update(delta, &self.clips);
                }
            }
        } else if dt_sec.is_finite() && dt_sec > 0.0 {
            let prev_t = self.player.current_time();
            self.player.update(dt_sec, &self.clips);
            if self.player.current_time() < prev_t {
                did_seek = true;
            }
        }

        if let Some(clip_idx) = self.player.current_clip()
            && let Some(track) = self.show_ik_tracks.get(clip_idx)
            && !track.is_empty()
        {
            let vis = track.apply_to_solver(self.player.current_time(), &mut self.rig_solver);
            self.show_ik_visible = Some(vis);
        } else {
            self.show_ik_visible = None;
        }

        self.player.evaluate(
            &self.clips,
            &self.skeleton,
            &mut self.pose,
            Some(&mut self.clip_morph_state),
        );

        if self.clip_morph_state.is_dirty() {
            self.morph_evaluator
                .sync_from_morph_state(&self.clip_morph_state);
            self.clip_morph_state.clear_dirty();
        }

        self.morph_evaluator.evaluate_groups(&self.morph_table);

        let mut verts_changed = false;
        if let (Some(targets), Some(vstate)) = (&self.morph_targets, &mut self.morph_state) {
            self.morph_evaluator
                .sync_vertex_morphs(&self.morph_table, vstate);
            if targets.apply_to_vertices_if_dirty(
                &self.base_vertices,
                vstate,
                &mut self.morphed_vertices,
            ) {
                verts_changed = true;
            }
        }
        if self.morph_evaluator.apply_uv_morphs_to_vertices(
            &self.morph_table,
            &self.base_vertices,
            &mut self.morphed_vertices,
        ) {
            verts_changed = true;
        }
        if verts_changed {
            self.vertices_updated = true;
        }

        self.morph_evaluator
            .apply_bone_morphs(&self.morph_table, &mut self.pose);

        if self.morph_evaluator.apply_material_overrides(
            &self.morph_table,
            &self.base_materials,
            &mut self.material_overrides,
        ) {
            self.materials_updated = true;
        }

        if let Some(ref mut rig) = self.physics_rig {
            self.rig_solver
                .solve_before_physics(&self.skeleton, &mut self.pose);
            attach_new_world_bodies(
                rig,
                &mut self.attached_world_bodies,
                scene_physics,
                self_node,
            );
            let _ = rig.sync_world_bodies(scene_physics.world());
            if did_seek {
                let _ = rig.reset_to_pose_in_world(&self.pose, model_world);
                let _ = rig.warmup_in_world(&self.skeleton, &mut self.pose, model_world, 10);
            } else if dt_sec.is_finite() && dt_sec > 0.0 {
                let _ = rig.step_in_world(&self.skeleton, &mut self.pose, model_world, dt_sec);
            }
            self.rig_solver
                .solve_after_physics(&self.skeleton, &mut self.pose);
        } else {
            self.rig_solver.solve(&self.skeleton, &mut self.pose);
        }

        if self.use_cpu_mmd_skinning {
            self.skinner.skin(
                &self.pose,
                &self.morphed_vertices,
                &self.skin_weights,
                &self.skin_kinds,
                &self.sdef_vertices,
                &mut self.skinned_vertices,
            );
            self.vertices_updated = true;
        }

        for toon in &mut self.toon_materials {
            toon.set_light_direction(sun_direction);
        }

        self.pose.skin_matrices()
    }
}

fn attach_new_world_bodies(
    rig: &mut MmdPhysicsRig,
    attached: &mut HashSet<BodyHandle>,
    scene_physics: &ScenePhysics,
    self_node: NodeId,
) {
    let world = scene_physics.world();
    for (nid, handle) in scene_physics.body_handles() {
        if nid == self_node || !attached.insert(handle) {
            continue;
        }
        let _ = rig.attach_world_body(world, handle, 0xFFFF);
    }
}
