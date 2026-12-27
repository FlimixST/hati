//! Built-in 3D primitives (`myth_resources::primitives`) and sync/async model loading (glTF/GLB + PMX).

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread::{self, JoinHandle};

use glam::Vec3;
use hati_core::Waker;
use mani::anim::{AssetServer, GltfLoader, MythError, Prefab};
use mani::mmd::{MmdError, MmdModel};
use mani::render3d::myth_resources::Geometry;
use mani::render3d::myth_resources::geometry::{Attribute, VertexFormat};
use mani::render3d::myth_resources::primitives::{
    CylinderOptions, SphereOptions, create_box, create_cylinder, create_sphere,
};
use thiserror::Error;

const MODEL_QUEUE_CAPACITY: usize = 64;

/// Built-in procedural primitive geometry backed by `myth_resources::primitives`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PrimitiveKind {
    Box {
        size: Vec3,
    },
    Plane {
        width: f32,
        depth: f32,
    },
    Sphere {
        radius: f32,
        segments: u32,
        rings: u32,
    },
    Cylinder {
        radius: f32,
        height: f32,
        segments: u32,
    },
}

impl PrimitiveKind {
    /// Generates a [`Geometry`] using `myth_resources::primitives` builders.
    #[must_use]
    pub fn build_geometry(self) -> Geometry {
        match self {
            Self::Box { size } => create_box(
                size.x.abs().max(1e-4),
                size.y.abs().max(1e-4),
                size.z.abs().max(1e-4),
            ),
            Self::Plane { width, depth } => build_xz_plane(width, depth),
            Self::Sphere {
                radius,
                segments,
                rings,
            } => create_sphere(&SphereOptions {
                radius: radius.abs().max(1e-4),
                width_segments: segments.max(3),
                height_segments: rings.max(2),
            }),
            Self::Cylinder {
                radius,
                height,
                segments,
            } => {
                let r = radius.abs().max(1e-4);
                create_cylinder(&CylinderOptions {
                    radius_top: r,
                    radius_bottom: r,
                    height: height.abs().max(1e-4),
                    radial_segments: segments.max(3),
                    height_segments: 1,
                    open_ended: false,
                })
            }
        }
    }
}

/// Builds a horizontal XZ plane facing `+Y` (`myth`'s `create_plane` is vertical XY).
fn build_xz_plane(width: f32, depth: f32) -> Geometry {
    let hw = width.abs().max(1e-4) * 0.5;
    let hd = depth.abs().max(1e-4) * 0.5;
    let positions: [[f32; 3]; 4] = [
        [-hw, 0.0, -hd],
        [-hw, 0.0, hd],
        [hw, 0.0, hd],
        [hw, 0.0, -hd],
    ];
    let normals: [[f32; 3]; 4] = [[0.0, 1.0, 0.0]; 4];
    let uvs: [[f32; 2]; 4] = [[0.0, 0.0], [0.0, 1.0], [1.0, 1.0], [1.0, 0.0]];
    let indices: [u16; 6] = [0, 1, 3, 1, 2, 3];

    let mut geo = Geometry::new();
    geo.set_attribute(
        "position",
        Attribute::new_planar(&positions, VertexFormat::Float32x3),
    );
    geo.set_attribute(
        "normal",
        Attribute::new_planar(&normals, VertexFormat::Float32x3),
    );
    geo.set_attribute("uv", Attribute::new_planar(&uvs, VertexFormat::Float32x2));
    geo.set_indices(&indices);
    geo.compute_bounding_volume();
    geo
}

#[derive(Debug, Error)]
pub enum ModelLoadError {
    #[error("unsupported model format: {0}")]
    UnsupportedFormat(String),
    #[error("gltf load failed: {0}")]
    Gltf(#[from] MythError),
    #[error("pmx load failed: {0}")]
    Pmx(#[from] MmdError),
    #[error("async model queue is full")]
    QueueFull,
}

/// Decoded CPU-side 3D model asset ready for instantiation into a scene.
#[derive(Debug)]
pub enum LoadedModel {
    Gltf(Arc<Prefab>),
    Pmx {
        model: Arc<MmdModel>,
        base_dir: PathBuf,
    },
}

/// Loads a `.gltf`, `.glb`, or `.pmx` model synchronously from disk.
///
/// # Errors
/// Returns [`ModelLoadError`] on unsupported extension, I/O error, or parse failure.
pub fn load_model_sync(
    path: impl AsRef<Path>,
    assets: Arc<AssetServer>,
) -> Result<LoadedModel, ModelLoadError> {
    let path_ref = path.as_ref();
    let ext = path_ref
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();

    match ext.as_str() {
        "gltf" | "glb" => {
            let uri = path_ref.to_string_lossy();
            let prefab = GltfLoader::load_sync(uri.as_ref(), assets)?;
            Ok(LoadedModel::Gltf(prefab))
        }
        "pmx" => {
            let model = MmdModel::from_pmx_file(path_ref)?;
            let base_dir = path_ref
                .parent()
                .map_or_else(PathBuf::new, Path::to_path_buf);
            Ok(LoadedModel::Pmx {
                model: Arc::new(model),
                base_dir,
            })
        }
        other => Err(ModelLoadError::UnsupportedFormat(other.to_string())),
    }
}

/// Completed async model decode delivered back to the main thread.
#[derive(Debug)]
pub struct CompletedModelLoad {
    pub request_id: u64,
    pub path: PathBuf,
    pub result: Result<LoadedModel, ModelLoadError>,
}

struct PendingModelReq {
    request_id: u64,
    path: PathBuf,
}

struct LoaderState {
    pending: VecDeque<PendingModelReq>,
    completed: VecDeque<CompletedModelLoad>,
    shutting_down: bool,
}

struct SharedModelLoader {
    state: Mutex<LoaderState>,
    cv: Condvar,
    waker: Waker,
    assets: Arc<AssetServer>,
}

/// Bounded background worker for non-blocking `model_async` file loading.
pub struct AsyncModelLoader {
    shared: Arc<SharedModelLoader>,
    worker: Option<JoinHandle<()>>,
    next_id: u64,
}

impl std::fmt::Debug for AsyncModelLoader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AsyncModelLoader")
            .field("next_id", &self.next_id)
            .finish()
    }
}

impl AsyncModelLoader {
    pub fn new(waker: Waker, assets: Arc<AssetServer>) -> Self {
        let shared = Arc::new(SharedModelLoader {
            state: Mutex::new(LoaderState {
                pending: VecDeque::with_capacity(MODEL_QUEUE_CAPACITY),
                completed: VecDeque::with_capacity(MODEL_QUEUE_CAPACITY),
                shutting_down: false,
            }),
            cv: Condvar::new(),
            waker,
            assets,
        });

        let shared_worker = Arc::clone(&shared);
        let worker = thread::Builder::new()
            .name("hati-model-loader".into())
            .spawn(move || model_worker_loop(&shared_worker))
            .ok();

        Self {
            shared,
            worker,
            next_id: 1,
        }
    }

    /// Enqueues an off-thread model load and returns its correlation ID.
    ///
    /// # Errors
    /// Returns [`ModelLoadError::QueueFull`] when the bounded pending queue is full.
    pub fn request(&mut self, path: impl Into<PathBuf>) -> Result<u64, ModelLoadError> {
        let mut state = self
            .shared
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if state.pending.len() >= MODEL_QUEUE_CAPACITY {
            return Err(ModelLoadError::QueueFull);
        }
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1).max(1);
        state.pending.push_back(PendingModelReq {
            request_id: id,
            path: path.into(),
        });
        self.shared.cv.notify_one();
        Ok(id)
    }

    /// Drains completed model loads into `out`.
    pub fn drain_completed(&self, out: &mut Vec<CompletedModelLoad>) {
        let mut state = self
            .shared
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        out.extend(state.completed.drain(..));
    }
}

impl Drop for AsyncModelLoader {
    fn drop(&mut self) {
        {
            let mut state = self
                .shared
                .state
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            state.shutting_down = true;
            state.pending.clear();
            self.shared.cv.notify_all();
        }
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

fn model_worker_loop(shared: &SharedModelLoader) {
    loop {
        let req = {
            let mut state = shared.state.lock().unwrap_or_else(PoisonError::into_inner);
            while state.pending.is_empty() && !state.shutting_down {
                state = shared
                    .cv
                    .wait(state)
                    .unwrap_or_else(PoisonError::into_inner);
            }
            if state.shutting_down {
                return;
            }
            state.pending.pop_front()
        };

        let Some(req) = req else {
            continue;
        };
        let result = load_model_sync(&req.path, Arc::clone(&shared.assets));
        {
            let mut state = shared.state.lock().unwrap_or_else(PoisonError::into_inner);
            if state.shutting_down {
                return;
            }
            state.completed.push_back(CompletedModelLoad {
                request_id: req.request_id,
                path: req.path,
                result,
            });
        }
        shared.waker.wake();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_four_builtin_primitives_produce_valid_geometry() {
        let cases = [
            PrimitiveKind::Box {
                size: Vec3::new(1.0, 2.0, 3.0),
            },
            PrimitiveKind::Plane {
                width: 4.0,
                depth: 4.0,
            },
            PrimitiveKind::Sphere {
                radius: 1.0,
                segments: 16,
                rings: 12,
            },
            PrimitiveKind::Cylinder {
                radius: 0.5,
                height: 2.0,
                segments: 16,
            },
        ];
        for prim in cases {
            let geom = prim.build_geometry();
            assert!(geom.get_attribute("position").is_some());
            assert!(geom.index_attribute().is_some());
        }
    }
}
