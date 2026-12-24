//! FO76 material screenshots from a local extracted FO76 tree, for comparing shader changes by eye.
//!
//! Ignored by default. Run with
//! `FO76_EXTRACTED=<extracted/fo76> FO76_SHOTS_OUT=<dir> FO76_SHOTS_TAG=<tag> cargo test -p renderer --test fo76_shading_shots -- --ignored --nocapture`.
//! Writes `<dir>/<name>_<tag>.png` per mesh and prints each mesh's material summary.

mod common;

use std::path::{Path, PathBuf};

use glam::Vec3;
use renderer::scene::SceneNode;
use renderer::{AssetContext, GameId, LightingSetup, OrbitCamera, SceneRenderer, TextureCache, load_nif_to_scene, read_rgba};

const SIZE: u32 = 768;

const SHOTS: [(&str, &str); 5] = [
    ("metal_helmet", "meshes/armor/metal/go_helmet_static.nif"),
    ("metal_armor", "meshes/armor/metal/farml_heavy_1.nif"),
    ("painted_vimcola", "meshes/dlc03/setdressing/vimcolamachine/dlc03_vimcolamachine.nif"),
    ("glass_aquarium", "meshes/atx/setdressing/atx_displaycase_axolotlaquarium/atx_displaycase_axolotlaquarium.nif"),
    ("emissive_exitsign", "meshes/setdressing/lightfixtures/exitsignon01.nif"),
];

fn bounds(node: &SceneNode, lo: &mut Vec3, hi: &mut Vec3) {
    if node.visible && !node.meshes.is_empty() && node.bound_radius > 0.0 {
        *lo = lo.min(node.bound_center - Vec3::splat(node.bound_radius));
        *hi = hi.max(node.bound_center + Vec3::splat(node.bound_radius));
    }
    for child in &node.children {
        bounds(child, lo, hi);
    }
}

fn describe(node: &SceneNode, depth: usize) {
    for mesh in &node.meshes {
        let m = &mesh.material;
        let slots: Vec<&str> = m.textures.keys().map(String::as_str).collect();
        eprintln!(
            "{:indent$}{}: model={} effect={} emit={} l_alpha={} glow={:?}x{} exp={:?} albedo_emit={} sss={} alpha={} slots={slots:?}",
            "",
            node.name,
            m.material_model,
            m.is_effect_shader,
            m.has_emit,
            m.lighting_has_emissive_alpha,
            m.glow_color,
            m.glow_mult,
            m.emit_exposure,
            m.emit_from_albedo,
            m.subsurface_enabled,
            m.alpha_flags,
            indent = depth * 2
        );
    }
    for child in &node.children {
        describe(child, depth + 1);
    }
}

fn render(gpu: &renderer::Gpu, assets: &AssetContext, nif: &Path) -> image::RgbaImage {
    let root = load_nif_to_scene(gpu, &mut TextureCache::default(), nif, assets).unwrap();
    describe(&root, 1);
    let (mut lo, mut hi) = (Vec3::splat(1e30), Vec3::splat(-1e30));
    bounds(&root, &mut lo, &mut hi);
    let mut camera = OrbitCamera::default();
    camera.azimuth = 35.0;
    camera.elevation = 15.0;
    camera.frame_on_bounds((lo + hi) * 0.5, ((hi - lo).length() * 0.5).max(1e-3));
    let mut renderer = SceneRenderer::new(gpu);
    renderer.ensure_game_backend(gpu, GameId::Fo76);
    renderer.ensure_fbo(gpu, SIZE, SIZE);
    renderer.scene_root = Some(root);
    renderer.try_render(gpu, &camera, &LightingSetup::default()).unwrap();
    read_rgba(gpu, renderer.color_texture().unwrap()).unwrap()
}

#[test]
#[ignore = "needs a local extracted FO76 tree"]
fn fo76_material_shots() {
    let (Some(data), Some(out)) = (std::env::var_os("FO76_EXTRACTED"), std::env::var_os("FO76_SHOTS_OUT")) else {
        eprintln!("set FO76_EXTRACTED and FO76_SHOTS_OUT");
        return;
    };
    let tag = std::env::var("FO76_SHOTS_TAG").unwrap_or_else(|_| "shot".into());
    let (data, out) = (PathBuf::from(data), PathBuf::from(out));
    std::fs::create_dir_all(&out).unwrap();
    let Some(gpu) = common::headless_gpu() else { return };
    let assets = AssetContext { texture_dirs: vec![data.clone()], archives: Vec::new(), game: GameId::Fo76 };
    for (name, rel) in SHOTS {
        eprintln!("{name} ({rel})");
        let image = render(&gpu, &assets, &data.join(rel));
        let path = out.join(format!("{name}_{tag}.png"));
        image.save(&path).unwrap();
        eprintln!("  wrote {}", path.display());
    }
}
