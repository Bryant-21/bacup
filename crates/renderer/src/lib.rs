//! GPU renderer on wgpu.
//!
//! Material shading is clean-room: game shader files, bytecode or transcriptions of them never enter this crate.
//! See [`shading`] for the rule and for the contract every game family's shaders follow.

pub mod backend;
pub mod camera;
pub mod debug_modes;
pub mod error;
pub mod families;
pub mod frame;
pub mod gpu;
pub mod grid;
pub mod ibl;
pub mod lighting;
pub mod material;
pub mod modes;
pub mod nif;
pub mod offscreen;
pub mod overlay;
pub mod particles;
pub mod picking;
pub mod post;
pub mod scene;
pub mod shader;
pub mod shading;
pub mod skinned;
pub mod texture;
pub mod toggles;

pub use camera::OrbitCamera;
pub use debug_modes::Selection;
pub use error::{RenderError, Result};
pub use families::GameId;
pub use frame::{Backend, FrameInfo};
pub use gpu::Gpu;
pub use lighting::LightingSetup;
pub use material::Material;
pub use modes::RenderMode;
pub use nif::prepare::{
    PreparedAttachData, PreparedNifData, collect_nif_material_paths, collect_nif_texture_paths,
    compute_tangents, prepare_attach_data, prepare_nif_data,
};
pub use nif::upload::{load_nif_to_scene, rebuild_scene_from_nif, upload_nif};
pub use offscreen::{read_rgba, render_nif_offscreen};
pub use overlay::{Overlay, collision::CollisionView};
pub use particles::ParticleRenderer;
pub use scene::{Mesh, MeshArrays, SceneNode, SceneRenderer, update_world_transforms};
pub use texture::{AssetContext, TextureCache};
pub use toggles::{RenderToggles, ShadingTuning};
