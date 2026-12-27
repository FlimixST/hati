//! 3D camera projection, `myth_scene::Camera` synchronization, and keyframe/VMD camera tracks.

use std::path::Path;

use glam::{Affine3A, EulerRot, Mat4, Quat, Vec3};
use mani::mmd::mmd_anim_format::vmd::VmdParsedCameraFrame;
use mani::mmd::mmd_anim_format::{parse_vmd_animation, sample_vmd_camera_frames};
use mani::mmd::{MMD_FPS, MMD_TO_METERS, MmdError, pmx_position_to_myth};
use mani::render3d::myth_resources::AntiAliasingMode;
use mani::scene::{Camera, ProjectionType, RenderCamera};

const FOV_DEG_MIN: f32 = 5.0;
const FOV_DEG_MAX: f32 = 160.0;
const NEAR_MIN: f32 = 1e-4;

/// Camera projection mode.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CameraProjection {
    Perspective { fov_deg: f32 },
    Orthographic { half_height: f32 },
}

impl Default for CameraProjection {
    fn default() -> Self {
        Self::Perspective { fov_deg: 60.0 }
    }
}

/// Single keyframe in a [`CameraTrack`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CameraKeyframe {
    pub time_sec: f32,
    pub position: Vec3,
    pub target: Vec3,
    pub fov_deg: f32,
}

/// Interpolation curve for camera animation playback.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CameraEasing {
    Linear,
    #[default]
    Smoothstep,
}

/// Ordered keyframe track driven by `camera_play`.
#[derive(Debug, Clone, PartialEq)]
pub struct CameraTrack {
    pub keyframes: Vec<CameraKeyframe>,
    pub looping: bool,
    pub speed: f32,
    pub easing: CameraEasing,
}

impl CameraTrack {
    #[must_use]
    pub fn duration(&self) -> f32 {
        self.keyframes.last().map_or(0.0, |kf| kf.time_sec.max(0.0))
    }
}

#[derive(Debug, Clone)]
struct ActiveCameraPlayback {
    track: CameraTrack,
    elapsed: f32,
}

#[derive(Debug, Clone)]
struct ActiveVmdCamera {
    frames: Vec<VmdParsedCameraFrame>,
    duration_sec: f32,
    elapsed: f32,
    looping: bool,
    speed: f32,
}

/// Scene camera state with optional active keyframe or VMD camera animation playback.
#[derive(Debug, Clone)]
pub struct SceneCamera {
    pub position: Vec3,
    pub target: Vec3,
    pub up: Vec3,
    pub projection: CameraProjection,
    pub near: f32,
    pub far: f32,
    pub aa_mode: AntiAliasingMode,
    myth_camera: Camera,
    playback: Option<ActiveCameraPlayback>,
    vmd_playback: Option<ActiveVmdCamera>,
}

impl Default for SceneCamera {
    fn default() -> Self {
        let mut myth_camera = Camera::new_perspective(60.0, 16.0 / 9.0, 0.1);
        myth_camera.set_far(200.0);
        Self {
            position: Vec3::new(0.0, 2.0, 5.0),
            target: Vec3::ZERO,
            up: Vec3::Y,
            projection: CameraProjection::default(),
            near: 0.1,
            far: 200.0,
            aa_mode: AntiAliasingMode::None,
            myth_camera,
            playback: None,
            vmd_playback: None,
        }
    }
}

impl SceneCamera {
    /// Starts playing a keyframe camera animation track (`camera_play`).
    pub fn play(&mut self, mut track: CameraTrack) {
        self.vmd_playback = None;
        if track.keyframes.is_empty() {
            self.playback = None;
            return;
        }
        track
            .keyframes
            .sort_by(|a, b| a.time_sec.total_cmp(&b.time_sec));
        if !track.speed.is_finite() || track.speed <= 0.0 {
            track.speed = 1.0;
        }
        self.playback = Some(ActiveCameraPlayback {
            track,
            elapsed: 0.0,
        });
        self.sample_playback();
    }

    /// Loads and starts playing a VMD camera track (`.vmd`).
    ///
    /// # Errors
    /// Returns [`MmdError`] if the VMD file cannot be read or parsed.
    pub fn play_vmd(&mut self, path: &Path, looping: bool, speed: f32) -> Result<(), MmdError> {
        let bytes = std::fs::read(path)?;
        let parsed = parse_vmd_animation(&bytes)?;
        self.playback = None;
        if parsed.camera_frames.is_empty() {
            self.vmd_playback = None;
            return Ok(());
        }
        let mut frames = parsed.camera_frames;
        frames.sort_by_key(|f| f.frame);
        let max_frame = frames.last().map_or(0, |f| f.frame);
        let duration_sec = (max_frame as f32) / MMD_FPS;
        let speed = if speed.is_finite() && speed > 0.0 {
            speed
        } else {
            1.0
        };
        self.vmd_playback = Some(ActiveVmdCamera {
            frames,
            duration_sec,
            elapsed: 0.0,
            looping,
            speed,
        });
        self.sample_vmd();
        Ok(())
    }

    pub fn stop_playback(&mut self) {
        self.playback = None;
        self.vmd_playback = None;
    }

    #[must_use]
    pub fn is_playing(&self) -> bool {
        self.playback.is_some() || self.vmd_playback.is_some()
    }

    #[must_use]
    pub fn has_vmd_playback(&self) -> bool {
        self.vmd_playback.is_some()
    }

    /// Sets the active VMD camera playback time directly (used for audio-synced playback).
    pub fn set_vmd_time(&mut self, time_sec: f32) {
        if let Some(ref mut vmd) = self.vmd_playback {
            let clamped = if vmd.duration_sec > 0.0 {
                time_sec.clamp(0.0, vmd.duration_sec)
            } else {
                time_sec.max(0.0)
            };
            vmd.elapsed = clamped;
            self.sample_vmd();
        }
    }

    /// Advances active camera track playback by `dt_sec` seconds.
    pub fn update(&mut self, dt_sec: f32) {
        if !dt_sec.is_finite() || dt_sec <= 0.0 {
            return;
        }
        if let Some(ref mut vmd) = self.vmd_playback {
            vmd.elapsed += dt_sec * vmd.speed;
            if vmd.duration_sec > 0.0 {
                if vmd.looping {
                    vmd.elapsed = vmd.elapsed.rem_euclid(vmd.duration_sec);
                } else if vmd.elapsed >= vmd.duration_sec {
                    vmd.elapsed = vmd.duration_sec;
                }
            }
            self.sample_vmd();
            if let Some(ref vmd) = self.vmd_playback
                && !vmd.looping
                && vmd.elapsed >= vmd.duration_sec
            {
                self.vmd_playback = None;
            }
            return;
        }
        let Some(ref mut play) = self.playback else {
            return;
        };
        let duration = play.track.duration();
        play.elapsed += dt_sec * play.track.speed;
        if duration > 0.0 {
            if play.track.looping {
                play.elapsed = play.elapsed.rem_euclid(duration);
            } else if play.elapsed >= duration {
                play.elapsed = duration;
            }
        }
        self.sample_playback();
        if let Some(ref play) = self.playback
            && !play.track.looping
            && play.elapsed >= duration
        {
            self.playback = None;
        }
    }

    /// Computes the right-handed view matrix for this camera.
    #[must_use]
    pub fn view_matrix(&self) -> Mat4 {
        let eye = self.position;
        let forward = self.target - eye;
        let target = if forward.length_squared() > 1e-8 {
            self.target
        } else {
            eye + Vec3::NEG_Z
        };
        let up = if self.up.length_squared() > 1e-8 {
            self.up.normalize()
        } else {
            Vec3::Y
        };
        Mat4::look_at_rh(eye, target, up)
    }

    /// Computes the right-handed projection matrix for a viewport of `(width, height)`.
    #[must_use]
    pub fn proj_matrix(&self, width: u32, height: u32) -> Mat4 {
        let aspect = (width.max(1) as f32) / (height.max(1) as f32);
        let near = self.near.max(NEAR_MIN);
        let far = self.far.max(near + 0.1);
        match self.projection {
            CameraProjection::Perspective { fov_deg } => {
                let clamped_fov = fov_deg.clamp(FOV_DEG_MIN, FOV_DEG_MAX);
                Mat4::perspective_rh(clamped_fov.to_radians(), aspect, near, far)
            }
            CameraProjection::Orthographic { half_height } => {
                let hh = half_height.max(0.01);
                let hw = hh * aspect;
                Mat4::orthographic_rh(-hw, hw, -hh, hh, near, far)
            }
        }
    }

    /// Synchronizes the internal `myth_scene::Camera` and extracts a [`RenderCamera`] snapshot.
    pub fn extract_render_camera(&mut self, width: u32, height: u32) -> RenderCamera {
        let w = width.max(1) as f32;
        let h = height.max(1) as f32;
        let aspect = w / h;
        let near = self.near.max(NEAR_MIN);
        let far = self.far.max(near + 0.1);

        self.myth_camera.set_viewport_size(w, h);
        self.myth_camera.set_aspect(aspect);
        self.myth_camera.set_near(near);
        self.myth_camera.set_far(far);
        self.myth_camera.set_aa_mode(self.aa_mode);

        match self.projection {
            CameraProjection::Perspective { fov_deg } => {
                if self.myth_camera.projection_type() != ProjectionType::Perspective {
                    self.myth_camera
                        .set_projection_type(ProjectionType::Perspective);
                }
                self.myth_camera
                    .set_fov_degrees_continuous(fov_deg.clamp(FOV_DEG_MIN, FOV_DEG_MAX));
            }
            CameraProjection::Orthographic { half_height } => {
                if self.myth_camera.projection_type() != ProjectionType::Orthographic {
                    self.myth_camera
                        .set_projection_type(ProjectionType::Orthographic);
                }
                self.myth_camera
                    .set_ortho_size_continuous(half_height.max(0.01));
            }
        }

        let world_xform = Affine3A::from_mat4(self.view_matrix().inverse());
        self.myth_camera.step_frame();
        self.myth_camera.update_view_projection(&world_xform);
        self.myth_camera.extract_render_camera()
    }

    fn sample_vmd(&mut self) {
        let Some(ref vmd) = self.vmd_playback else {
            return;
        };
        let frame = vmd.elapsed * MMD_FPS;
        let Some(state) = sample_vmd_camera_frames(&vmd.frames, frame) else {
            return;
        };

        // VMD stores target position, distance, and LH Euler angles (pitch, yaw, roll).
        let target_lh = Vec3::from_array(state.position);
        let [rx, ry, rz] = state.rotation;
        let rot = Quat::from_euler(EulerRot::YXZ, -ry, -rx, rz);
        let eye_lh = target_lh + rot * Vec3::new(0.0, 0.0, state.distance);
        let up_lh = rot * Vec3::Y;

        self.target = Vec3::from_array(pmx_position_to_myth(target_lh.to_array(), MMD_TO_METERS));
        self.position = Vec3::from_array(pmx_position_to_myth(eye_lh.to_array(), MMD_TO_METERS));
        self.up = Vec3::new(up_lh.x, up_lh.y, -up_lh.z).normalize_or(Vec3::Y);
        self.projection = CameraProjection::Perspective {
            fov_deg: state.fov.clamp(FOV_DEG_MIN, FOV_DEG_MAX),
        };
    }

    fn sample_playback(&mut self) {
        let Some(ref play) = self.playback else {
            return;
        };
        let kfs = &play.track.keyframes;
        if kfs.len() == 1 || play.elapsed <= kfs[0].time_sec {
            self.apply_keyframe(kfs[0]);
            return;
        }
        let last = kfs[kfs.len() - 1];
        if play.elapsed >= last.time_sec {
            self.apply_keyframe(last);
            return;
        }

        let idx = kfs
            .partition_point(|kf| kf.time_sec <= play.elapsed)
            .saturating_sub(1)
            .min(kfs.len() - 2);
        let a = kfs[idx];
        let b = kfs[idx + 1];
        let span = (b.time_sec - a.time_sec).max(1e-6);
        let raw_t = ((play.elapsed - a.time_sec) / span).clamp(0.0, 1.0);
        let t = match play.track.easing {
            CameraEasing::Linear => raw_t,
            CameraEasing::Smoothstep => raw_t * raw_t * (3.0 - 2.0 * raw_t),
        };

        self.position = a.position.lerp(b.position, t);
        self.target = a.target.lerp(b.target, t);
        if matches!(self.projection, CameraProjection::Perspective { .. }) {
            let fov = a.fov_deg + (b.fov_deg - a.fov_deg) * t;
            self.projection = CameraProjection::Perspective {
                fov_deg: fov.clamp(FOV_DEG_MIN, FOV_DEG_MAX),
            };
        }
    }

    fn apply_keyframe(&mut self, kf: CameraKeyframe) {
        self.position = kf.position;
        self.target = kf.target;
        if matches!(self.projection, CameraProjection::Perspective { .. }) {
            self.projection = CameraProjection::Perspective {
                fov_deg: kf.fov_deg.clamp(FOV_DEG_MIN, FOV_DEG_MAX),
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn camera_play_interpolates_and_stops_when_non_looping() {
        let mut cam = SceneCamera::default();
        cam.play(CameraTrack {
            keyframes: vec![
                CameraKeyframe {
                    time_sec: 0.0,
                    position: Vec3::new(0.0, 0.0, 10.0),
                    target: Vec3::ZERO,
                    fov_deg: 60.0,
                },
                CameraKeyframe {
                    time_sec: 2.0,
                    position: Vec3::new(10.0, 0.0, 10.0),
                    target: Vec3::new(0.0, 2.0, 0.0),
                    fov_deg: 40.0,
                },
            ],
            looping: false,
            speed: 1.0,
            easing: CameraEasing::Linear,
        });

        assert!(cam.is_playing());
        cam.update(1.0);
        assert!((cam.position.x - 5.0).abs() < 1e-4);
        assert!((cam.target.y - 1.0).abs() < 1e-4);
        assert_eq!(
            cam.projection,
            CameraProjection::Perspective { fov_deg: 50.0 }
        );

        cam.update(2.0);
        assert!(!cam.is_playing());
        assert!((cam.position.x - 10.0).abs() < 1e-4);
    }
}
