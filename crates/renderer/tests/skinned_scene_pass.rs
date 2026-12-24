#[allow(dead_code)]
mod common;

use glam::Vec3;
use nif_core::skinning::skin_data::SkinData;
use renderer::frame::FrameInfo;
use renderer::skinned::{DrawParams, SkinnedMesh, SkinnedRenderer};
use renderer::{Gpu, LightingSetup, OrbitCamera, Overlay, SceneRenderer, read_rgba};

struct SkinnedOverlay {
    renderer: SkinnedRenderer,
    mesh: SkinnedMesh,
}

impl Overlay for SkinnedOverlay {
    fn draw(&mut self, gpu: &Gpu, pass: &mut wgpu::RenderPass<'_>, frame: &FrameInfo) {
        let draw = DrawParams { mvp: frame.proj * frame.view, ..Default::default() };
        self.renderer.render(gpu, pass, &self.mesh, &draw);
    }
}

#[test]
fn skinned_mesh_draws_inside_the_overlay_pass() {
    let Some(gpu) = common::headless_gpu() else { return };
    let skin = SkinData {
        vertices: vec![[-1.0, 0.0, -1.0], [1.0, 0.0, -1.0], [0.0, 0.0, 1.0]],
        triangles: vec![[0, 1, 2]],
        normals: vec![[0.0, -1.0, 0.0]; 3],
        uvs: vec![[0.0, 0.0]; 3],
        bone_names: vec!["Root".into()],
        weights: vec![vec![1.0]; 3],
        bone_indices: vec![vec![0]; 3],
        segment_ids: vec![-1],
        max_bones_per_vertex: 1,
        ..Default::default()
    };
    let mesh = SkinnedMesh::from_skin_data(&gpu, &skin, None).expect("mesh");
    let mut scene = SceneRenderer::new(&gpu);
    scene.bg_color = [0.0; 3];
    scene.overlays.push(Box::new(SkinnedOverlay { renderer: SkinnedRenderer::for_scene_pass(&gpu).unwrap(), mesh }));
    scene.ensure_fbo(&gpu, 64, 64);
    let mut camera = OrbitCamera::default();
    camera.frame_on_bounds(Vec3::ZERO, 1.0);
    camera.azimuth = -90.0;
    camera.elevation = 0.0;
    scene.try_render(&gpu, &camera, &LightingSetup::default()).unwrap();
    let image = read_rgba(&gpu, scene.color_texture().unwrap()).unwrap();
    let center = image.get_pixel(32, 32).0;
    assert!(center[..3].iter().any(|c| *c > 20), "triangle not drawn: {center:?}");
}
