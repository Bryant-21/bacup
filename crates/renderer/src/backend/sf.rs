//! Starfield SFScene backend. Owns the loaded `SfScene`, its GPU
//! buffers and the environment, and runs the Starfield frame (`render_full`): scene, grid, vertex points,
//! overlays, SSAO and composite. Shadows come from the shared shadow pass, which asks [`SfBackend::shadow_casters`]
//! for the meshes to draw.

use std::ops::Range;
use std::path::Path;

use glam::Mat4;

use super::sf_scene::load::SfScene;
use super::sf_scene::render::{self, MeshBuffers, SfResources};
use crate::error::Result;
use crate::frame::FrameInfo;
use crate::gpu::Gpu;
use crate::ibl::{self, EnvCubes};
use crate::lighting::{LightUniforms, LightingSetup};
use crate::scene::SceneRenderer;

/// A mesh of the SFScene as the shadow pass draws it: the depth-only pass reads positions at offset 0.
pub(crate) struct ShadowCaster<'a> {
    pub model: Mat4,
    pub vertex: &'a wgpu::Buffer,
    pub index: &'a wgpu::Buffer,
    pub index_count: u32,
    pub stride: u64,
}

/// The studio rig values the Starfield scene shader reads (`crate::shading`): key, fill, mirror and the ambient
/// hemisphere of `LightingSetup::uniforms`.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct SfLighting(pub LightUniforms);

impl SfLighting {
    pub fn from_setup(setup: &LightingSetup) -> Self {
        Self(setup.uniforms())
    }
}

/// `has_scene` is what the frame checks before taking the Starfield path.
#[derive(Default)]
pub struct SfBackend {
    pub(crate) scene: Option<SfScene>,
    /// Parallel to `scene.meshes`.
    pub(crate) buffers: Vec<MeshBuffers>,
    /// The studio environment; `None` only when no EXR decodes, and the shader then lights with the rig hemisphere.
    pub(crate) env: Option<EnvCubes>,
    pub(crate) resources: Option<SfResources>,
    pub(crate) lighting: SfLighting,
    /// Start of the UV scroll clock (scene load).
    clock: Option<std::time::Instant>,
    /// A fixed scroll time instead of the clock (review shots, tests).
    time_override: Option<f32>,
}

impl SfBackend {
    /// Builds the scene for a NIF, replacing any loaded one. `exr` is the HDR environment; a missing or
    /// unreadable file falls back to the bundled studio EXR. The shader rescales either to the rig's ambient level.
    pub fn load_sf_scene(&mut self, gpu: &Gpu, nif: &Path, extracted: &Path, exr: Option<&Path>) -> Result<()> {
        self.unload_sf_scene();
        let mut scene = SfScene::load(nif, extracted)?;
        scene.upload_textures(gpu);
        if self.resources.is_none() {
            self.resources = Some(SfResources::new(gpu)?);
        }
        let bytes = exr
            .and_then(|path| source_vfs::read(path).inspect_err(|e| log::warn!("EXR {}: {e}; using the studio EXR", path.display())).ok());
        let bytes = bytes.as_deref().unwrap_or(ibl::STARFIELD_ENVIRONMENT_EXR);
        self.env = ibl::build_environment_cubes(gpu, bytes).inspect_err(|e| log::warn!("EXR load failed: {e}")).ok();
        self.buffers = render::upload_meshes(gpu, &scene, 0..scene.meshes.len());
        log::info!("SF engine scene loaded: {} meshes from {}", scene.meshes.len(), nif.display());
        self.scene = Some(scene);
        self.clock = Some(std::time::Instant::now());
        Ok(())
    }

    /// Whether a visible material scrolls its UVs: the app keeps requesting redraws while this holds, and the
    /// scroll only advances on frames the app draws.
    pub fn is_animated(&self) -> bool {
        self.scene.iter().flat_map(|s| &s.meshes).any(|m| m.visible && !m.mat.uv_anims.is_empty())
    }

    /// Pins UV scroll at `time` seconds; `None` runs it from the scene load.
    pub fn set_animation_time(&mut self, time: Option<f32>) {
        self.time_override = time;
    }

    pub(crate) fn animation_time(&self) -> f32 {
        self.time_override.unwrap_or_else(|| self.clock.map_or(0.0, |c| c.elapsed().as_secs_f32()))
    }

    pub fn unload_sf_scene(&mut self) {
        self.scene = None;
        self.buffers.clear();
        self.env = None;
    }

    pub fn has_scene(&self) -> bool {
        self.scene.is_some()
    }

    pub fn scene(&self) -> Option<&SfScene> {
        self.scene.as_ref()
    }

    /// Loads a child NIF into the active scene under `parent` (the connect point's world transform, identity
    /// when `None`) and returns the new mesh indices. Empty when no scene is loaded.
    pub fn attach_nif(&mut self, gpu: &Gpu, path: &Path, parent: Option<Mat4>) -> Range<usize> {
        let Some(scene) = self.scene.as_mut() else {
            log::warn!("attach_nif called with no SF scene loaded - attachment ignored: {}", path.display());
            return 0..0;
        };
        let added = scene.add_attached_nif(path, parent.unwrap_or(Mat4::IDENTITY));
        scene.upload_textures(gpu);
        self.buffers.extend(render::upload_meshes(gpu, scene, added.clone()));
        added
    }

    /// Removes meshes returned by `attach_nif`; a stale or out-of-range index is ignored.
    pub fn detach_meshes(&mut self, indices: impl IntoIterator<Item = usize>) {
        let Some(scene) = self.scene.as_mut() else { return };
        let mut doomed: Vec<usize> = indices.into_iter().filter(|&i| i < scene.meshes.len()).collect();
        doomed.sort_unstable();
        doomed.dedup();
        for &i in doomed.iter().rev() {
            scene.meshes.remove(i);
            self.buffers.remove(i);
        }
        if !doomed.is_empty() {
            log::info!("detach_meshes: removed {} SF meshes", doomed.len());
        }
    }

    /// The "Hide mesh part" toggle; a bad index is ignored.
    pub fn set_visible(&mut self, index: usize, visible: bool) {
        if let Some(mesh) = self.scene.as_mut().and_then(|s| s.meshes.get_mut(index)) {
            mesh.visible = visible;
        }
    }

    /// Visible opaque meshes: the depth-only pass cannot alpha-test, so tested and blended ones cast nothing.
    pub(crate) fn shadow_casters(&self) -> impl Iterator<Item = ShadowCaster<'_>> {
        let meshes = self.scene.iter().flat_map(|s| s.meshes.iter());
        meshes.zip(&self.buffers).filter(|(m, _)| m.visible && m.mat.casts_shadow()).map(
            |(mesh, buffers)| ShadowCaster {
                model: mesh.model,
                vertex: &buffers.vertex,
                index: &buffers.index,
                index_count: buffers.index_count,
                stride: std::mem::size_of::<super::sf_scene::load::SfVertex>() as u64,
            },
        )
    }
}

/// The scene, grid, vertex points, collision overlays, SSAO and composite.
/// There is no FO4 fallback for attachments SFScene could not load (no scene node is an
/// attachment here), and wireframe, UV checker, normals and the FO4 selection outline are not drawn.
pub(crate) fn render_frame(renderer: &mut SceneRenderer, gpu: &Gpu, frame: &FrameInfo) -> Result<()> {
    render::draw_scene(renderer, gpu, frame)?;
    crate::grid::draw(renderer, gpu, frame)?;
    if renderer.toggles.show_vertices {
        render::draw_points(renderer, gpu, frame)?;
    }
    crate::overlay::draw_all(renderer, gpu, frame)?;
    crate::post::render_ssao(renderer, gpu, frame)?;
    crate::post::composite(renderer, gpu, frame)
}
