//! Skyrim SE, FO3/FNV and FO76 shader families. Every case renders within the image tolerance of
//! `img/<case>/<variant>.png`; side-by-sides are written to `target/side_by_side/`.

mod common;

use std::path::{Path, PathBuf};

use glam::Vec3;
use renderer::lighting::ScenePreset;
use renderer::scene::SceneNode;
use renderer::{AssetContext, GameId, Gpu, LightingSetup, OrbitCamera, SceneRenderer, TextureCache, load_nif_to_scene, read_rgba};

const SIZE: u32 = 512;
const IMAGE_CHANNEL_TOLERANCE: u8 = 8;
const IMAGE_MAX_DIFFERING_FRACTION: f64 = 0.005;

/// (case id, variant) of every non-FO4 textured render in the goldens.
const CASES: [(&str, &str); 5] = [
    ("sse_bstrishape_static", "default"),
    ("fnv_nitristrips_static", "default"),
    ("fo76_bgsm_v22_static", "default"),
    ("fo76_bgsm_v22_static", "lighting_preset2"),
    ("fo76_tree_billboard", "default"),
];

fn game_of(id: &str) -> GameId {
    match id {
        "skyrimse" => GameId::SkyrimSe,
        "fnv" => GameId::Fnv,
        "fo3" => GameId::Fo3,
        "fo76" => GameId::Fo76,
        other => panic!("unexpected game {other}"),
    }
}

fn side_by_side_dir() -> PathBuf {
    let target = std::env::var_os("CARGO_TARGET_DIR")
        .map_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target"), PathBuf::from);
    let dir = target.join("side_by_side");
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// golden | rust | |diff| x 4, for side-by-side review.
fn write_side_by_side(golden: &Path, actual: &image::RgbaImage, out: &Path) {
    let golden = image::open(golden).unwrap().to_rgba8();
    let mut sheet = image::RgbaImage::new(SIZE * 3, SIZE);
    for (x, y, px) in golden.enumerate_pixels() {
        let a = actual.get_pixel(x, y);
        sheet.put_pixel(x, y, *px);
        sheet.put_pixel(SIZE + x, y, *a);
        let d = |i: usize| px.0[i].abs_diff(a.0[i]).saturating_mul(4);
        sheet.put_pixel(2 * SIZE + x, y, image::Rgba([d(0), d(1), d(2), 255]));
    }
    sheet.save(out).unwrap();
}

fn scene_bounds(node: &SceneNode, lo: &mut Vec3, hi: &mut Vec3) {
    if !node.visible {
        return;
    }
    if !node.meshes.is_empty() && node.bound_radius > 0.0 {
        *lo = lo.min(node.bound_center - Vec3::splat(node.bound_radius));
        *hi = hi.max(node.bound_center + Vec3::splat(node.bound_radius));
    }
    for child in &node.children {
        scene_bounds(child, lo, hi);
    }
}

fn framed_camera(root: &SceneNode) -> OrbitCamera {
    let (mut lo, mut hi) = (Vec3::splat(1e30), Vec3::splat(-1e30));
    scene_bounds(root, &mut lo, &mut hi);
    if lo.x > hi.x {
        (lo, hi) = (Vec3::splat(-0.5), Vec3::splat(0.5));
    }
    let mut camera = OrbitCamera::default();
    camera.azimuth = 35.0;
    camera.elevation = 20.0;
    camera.frame_on_bounds((lo + hi) * 0.5, ((hi - lo).length() * 0.5).max(1e-3));
    camera
}

fn render_case(gpu: &Gpu, assets: &AssetContext, nif: &Path, lighting: &LightingSetup) -> image::RgbaImage {
    let root = load_nif_to_scene(gpu, &mut TextureCache::default(), nif, assets).unwrap();
    let camera = framed_camera(&root);
    let mut renderer = SceneRenderer::new(gpu);
    renderer.ensure_game_backend(gpu, assets.game);
    renderer.ensure_fbo(gpu, SIZE, SIZE);
    renderer.scene_root = Some(root);
    renderer.try_render(gpu, &camera, lighting).unwrap();
    read_rgba(gpu, renderer.color_texture().unwrap()).unwrap()
}

#[test]
fn family_images_match_the_baseline() {
    let Some(root) = parity::parity_dir().map(|dir| dir.join("u2")) else {
        eprintln!("skipped families: MK_PARITY_DIR is not set");
        return;
    };
    let Some(gpu) = common::headless_gpu() else { return };
    let cases: serde_json::Value = serde_json::from_slice(&std::fs::read(root.join("cases.json")).unwrap()).unwrap();
    let out_dir = side_by_side_dir();

    let mut failures = Vec::new();
    for (case, variant) in CASES {
        let entry = cases["cases"].as_array().unwrap().iter().find(|c| c["id"] == case).unwrap();
        let game = entry["game"].as_str().unwrap();
        let assets = AssetContext {
            texture_dirs: vec![root.join("fixture").join(game)],
            archives: Vec::new(),
            game: game_of(game),
        };
        let nif = root.join(entry["fixture"].as_str().unwrap());
        let mut lighting = LightingSetup::default();
        if variant == "lighting_preset2" {
            lighting.set_preset(ScenePreset::Dramatic);
        }
        let actual = render_case(&gpu, &assets, &nif, &lighting);
        let golden = root.join("img").join(case).join(format!("{variant}.png"));
        let actual_path = out_dir.join(format!("{case}_{variant}_rust.png"));
        actual.save(&actual_path).unwrap();
        write_side_by_side(&golden, &actual, &out_dir.join(format!("{case}_{variant}.png")));
        if common::bless(&golden, &actual) {
            continue;
        }
        let diff = parity::diff_png(&golden, &actual_path, IMAGE_CHANNEL_TOLERANCE).unwrap();
        let fraction = diff.differing_pixels as f64 / f64::from(SIZE * SIZE);
        eprintln!(
            "families {case} [{variant}]: {} differing pixels ({:.3}% of {:.1}% allowed), max channel delta {}",
            diff.differing_pixels,
            fraction * 100.0,
            IMAGE_MAX_DIFFERING_FRACTION * 100.0,
            diff.max_channel_delta
        );
        if fraction > IMAGE_MAX_DIFFERING_FRACTION {
            failures.push(format!("{case} [{variant}]: {:.3}% differ, first at {:?}", fraction * 100.0, diff.first_difference));
        }
    }
    assert!(failures.is_empty(), "image parity failed:\n{}", failures.join("\n"));
}
