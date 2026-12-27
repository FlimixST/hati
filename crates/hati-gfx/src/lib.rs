//! WebGPU rendering, 2D UI assets, Dual Kawase blur, palette extraction, PNG codec,
//! and 3D scene engine for `hati` built on `mani` v0.3.

pub mod assets;
pub mod blur;
pub mod canvas_shader;
pub mod compositor;
pub mod fontconfig;
pub mod palette;
pub mod png;
pub mod scene;

pub use assets::{
    AcquireImageResult, AssetError, AssetMemStats, FontVariation, MemoryPixmap, PIXMAP_URI_PREFIX,
    PixmapFormat, TextMetrics, TextStyle, UiAssets,
};
pub use blur::{BLUR_FORMAT, BLUR_RADIUS_PX_MAX, BlurEngine};
pub use canvas_shader::{CanvasShaderUniform, wrap_canvas_shader_source};
pub use compositor::{
    BackdropHook, BlurQueue, Compositor, CompositorError, CompositorMemStats, encode_blit,
    encode_blit_uv, encode_custom_post,
};
pub use fontconfig::resolve_font_family;
pub use palette::{
    PaletteError, extract_palette_from_rgba, extract_seed_from_file, extract_seed_from_rgba,
};
pub use png::{PngError, decode_rgba, encode_rgba};
pub use scene::camera::{CameraEasing, CameraKeyframe, CameraProjection, CameraTrack, SceneCamera};
pub use scene::lighting::{EnvSource, SceneLighting};
pub use scene::loader::{
    AsyncModelLoader, CompletedModelLoad, LoadedModel, ModelLoadError, PrimitiveKind,
    load_model_sync,
};
pub use scene::mmd::MmdCharacter;
pub use scene::particles::{EmitterDesc, SceneParticles};
pub use scene::physics::{ScenePhysics, SceneRaycastHit};
pub use scene::post::{CustomPostEffect, CustomPostEffectSpec, CustomPostUniforms, ScenePostState};
pub use scene::{
    EmitterId, LightId, NodeId, SceneError, SceneId, SceneInstance, SceneManager, SceneNode,
    SkinnedRig,
};
