#[allow(dead_code)]
mod common;

use glam::Vec3;
use nif_core::skinning::skin_data::SkinData;
use renderer::frame::FrameInfo;
use renderer::skinned::{DrawParams, SkinnedMesh, SkinnedRenderer};
use renderer::{Gpu, LightingSetup, OrbitCamera, Overlay, SceneRenderer, read_rgba};

struct Draw {
    renderer: SkinnedRenderer,
    mesh: SkinnedMesh,
    segment_mode: bool,
}

impl Overlay for Draw {
    fn draw(&mut self, gpu: &Gpu, pass: &mut wgpu::RenderPass<'_>, frame: &FrameInfo) {
        let draw = DrawParams {
            mvp: frame.proj * frame.view,
            segment_mode: self.segment_mode,
            weight_mode: !self.segment_mode,
            selected_bone_index: 1,
            ..Default::default()
        };
        self.renderer.render(gpu, pass, &self.mesh, &draw);
    }
}

fn center_pixel(gpu: &Gpu, mesh: SkinnedMesh, segment_mode: bool) -> [u8; 4] {
    let mut scene = SceneRenderer::new(gpu);
    scene.bg_color = [0.0; 3];
    scene.overlays.push(Box::new(Draw { renderer: SkinnedRenderer::for_scene_pass(gpu).unwrap(), mesh, segment_mode }));
    scene.ensure_fbo(gpu, 64, 64);
    let mut camera = OrbitCamera::default();
    camera.frame_on_bounds(Vec3::ZERO, 1.0);
    camera.azimuth = -90.0;
    camera.elevation = 0.0;
    scene.try_render(gpu, &camera, &LightingSetup::default()).unwrap();
    read_rgba(gpu, scene.color_texture().unwrap()).unwrap().get_pixel(32, 32).0
}

#[test]
fn segment_colors_and_weights_update_in_place() {
    let Some(gpu) = common::headless_gpu() else { return };
    let skin = SkinData {
        vertices: vec![[-1.0, 0.0, -1.0], [1.0, 0.0, -1.0], [0.0, 0.0, 1.0]],
        triangles: vec![[0, 1, 2]],
        normals: vec![[0.0, -1.0, 0.0]; 3],
        uvs: vec![[0.0, 0.0]; 3],
        bone_names: vec!["A".into(), "B".into()],
        weights: vec![vec![1.0]; 3],
        bone_indices: vec![vec![0]; 3],
        segment_ids: vec![-1],
        max_bones_per_vertex: 1,
        ..Default::default()
    };

    let mesh = SkinnedMesh::from_skin_data(&gpu, &skin, None).unwrap();
    mesh.set_segment_colors(&gpu, &[[0.0, 1.0, 0.0]; 3]);
    let green = center_pixel(&gpu, mesh, true);
    assert!(green[1] > 100 && green[0] < 60, "segment colour not uploaded: {green:?}");

    // Bone 1 has no weight, then full weight: the heatmap must change.
    let before = center_pixel(&gpu, SkinnedMesh::from_skin_data(&gpu, &skin, None).unwrap(), false);
    let mesh = SkinnedMesh::from_skin_data(&gpu, &skin, None).unwrap();
    assert!(mesh.set_weights(&gpu, &vec![vec![1.0]; 2], &vec![vec![1]; 2]).is_err(), "size mismatch must be an error");
    mesh.set_weights(&gpu, &vec![vec![1.0]; 3], &vec![vec![1]; 3]).unwrap();
    let after = center_pixel(&gpu, mesh, false);
    assert_ne!(before, after, "weights not uploaded");
}
