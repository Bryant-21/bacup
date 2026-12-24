//! Alpha-tested foliage coverage on Tree_Anim shapes, whose vertex alpha is a wind weight, not opacity.
//!
//! Needs a local extracted game tree: `MK_EXTRACTED_DIR=<extracted root holding fo4/ and skyrimse/>`; skips otherwise.
//! `FOLIAGE_SHOTS_OUT=<dir>` also writes `<dir>/<name>.png` for review.

mod common;

use std::path::PathBuf;

use glam::Vec3;
use renderer::scene::SceneNode;
use renderer::{AssetContext, GameId, LightingSetup, OrbitCamera, SceneRenderer, TextureCache, load_nif_to_scene, read_rgba};

const SIZE: u32 = 512;
const BACKGROUND: [u8; 4] = [46, 46, 51, 255];

// Expected coverage is about 7%. Without the Tree_Anim handling the vertex alpha cut the leaves to 0.0% (cedar)
// and 2.2% (pine, trunk only).
const SHOTS: [(&str, GameId, &str, &str, f64); 2] = [
    ("fo4_cedar01", GameId::Fo4, "fo4", "meshes/landscape/trees/cedar01.nif", 0.04),
    ("sse_treepineforest01", GameId::SkyrimSe, "skyrimse", "meshes/landscape/trees/treepineforest01.nif", 0.04),
];

fn bounds(node: &SceneNode, lo: &mut Vec3, hi: &mut Vec3) {
    if !node.visible {
        return;
    }
    if let (false, Some(verts)) = (node.meshes.is_empty(), node.local_verts.as_ref()) {
        for v in verts.iter() {
            let p = node.world.transform_point3(Vec3::from_array(*v));
            *lo = lo.min(p);
            *hi = hi.max(p);
        }
    }
    for child in &node.children {
        bounds(child, lo, hi);
    }
}

#[test]
fn tree_anim_foliage_is_not_cut_by_vertex_alpha() {
    let Some(extracted) = std::env::var_os("MK_EXTRACTED_DIR").map(PathBuf::from) else {
        eprintln!("skipped foliage shots: MK_EXTRACTED_DIR is not set");
        return;
    };
    let Some(gpu) = common::headless_gpu() else { return };
    let out = std::env::var_os("FOLIAGE_SHOTS_OUT").map(PathBuf::from);
    let mut failures = Vec::new();
    for (name, game, dir, rel, min_coverage) in SHOTS {
        let data = extracted.join(dir);
        let nif = data.join(rel);
        if !nif.exists() {
            eprintln!("skipped {name}: {} is missing", nif.display());
            continue;
        }
        let assets = AssetContext { texture_dirs: vec![data], archives: Vec::new(), game };
        let root = load_nif_to_scene(&gpu, &mut TextureCache::default(), &nif, &assets).unwrap();
        let (mut lo, mut hi) = (Vec3::splat(1e30), Vec3::splat(-1e30));
        bounds(&root, &mut lo, &mut hi);
        let mut camera = OrbitCamera::default();
        camera.azimuth = 35.0;
        camera.elevation = 10.0;
        camera.frame_on_bounds((lo + hi) * 0.5, ((hi - lo).length() * 0.5).max(1e-3));
        let mut renderer = SceneRenderer::new(&gpu);
        renderer.ensure_game_backend(&gpu, game);
        renderer.ensure_fbo(&gpu, SIZE, SIZE);
        renderer.scene_root = Some(root);
        renderer.try_render(&gpu, &camera, &LightingSetup::default()).unwrap();
        let image = read_rgba(&gpu, renderer.color_texture().unwrap()).unwrap();
        if let Some(out) = &out {
            std::fs::create_dir_all(out).unwrap();
            image.save(out.join(format!("{name}.png"))).unwrap();
        }
        let covered = image.pixels().filter(|p| p.0 != BACKGROUND).count() as f64 / f64::from(SIZE * SIZE);
        eprintln!("{name}: {:.1}% of the frame covered", covered * 100.0);
        if covered < min_coverage {
            failures.push(format!("{name}: {:.1}% covered, want >= {:.0}%", covered * 100.0, min_coverage * 100.0));
        }
    }
    assert!(failures.is_empty(), "foliage coverage:\n{}", failures.join("\n"));
}
