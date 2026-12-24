//! Frame skeleton, FBO and FO4 backend. Every FO4 textured case renders within the image
//! tolerance of `img/<case>/<variant>.png`; side-by-sides are written to
//! `target/side_by_side/`.

mod common;

use std::path::{Path, PathBuf};

use glam::Vec3;
use renderer::lighting::ScenePreset;
use renderer::scene::SceneNode;
use renderer::{AssetContext, GameId, Gpu, LightingSetup, OrbitCamera, SceneRenderer, TextureCache, load_nif_to_scene, read_rgba};

const SIZE: u32 = 512;
const IMAGE_CHANNEL_TOLERANCE: u8 = 8;
const IMAGE_MAX_DIFFERING_FRACTION: f64 = 0.005;

/// (case id, variant) of every FO4 textured render in the goldens.
const CASES: [(&str, &str); 7] = [
    ("fo4_static_seed_10mm", "default"),
    ("fo4_static_specgloss_envmask", "default"),
    ("fo4_static_specgloss_envmask", "lighting_preset2"),
    ("fo4_alpha_foliage", "default"),
    ("fo4_bgem_effect", "default"),
    ("fo4_skinned_armor", "default"),
    ("fo4_bhknp_collision", "default"),
];

// `default.png` was rendered through a stale persistent directory index, so no loose texture resolved in
// it. `fresh_index.png` is the same case rendered with the index disabled.
const STALE_INDEX_CASES: [&str; 1] = ["fo4_static_seed_10mm"];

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
fn fo4_images_match_the_baseline() {
    let Some(root) = parity::parity_dir().map(|dir| dir.join("u2")) else {
        eprintln!("skipped fo4: MK_PARITY_DIR is not set");
        return;
    };
    let Some(gpu) = common::headless_gpu() else { return };
    let cases: serde_json::Value = serde_json::from_slice(&std::fs::read(root.join("cases.json")).unwrap()).unwrap();
    let assets = AssetContext { texture_dirs: vec![root.join("fixture/fo4")], archives: Vec::new(), game: GameId::Fo4 };
    let out_dir = side_by_side_dir();

    let mut failures = Vec::new();
    for (case, variant) in CASES {
        let entry = cases["cases"].as_array().unwrap().iter().find(|c| c["id"] == case).unwrap();
        let nif = root.join(entry["fixture"].as_str().unwrap());
        let mut lighting = LightingSetup::default();
        if variant == "lighting_preset2" {
            lighting.set_preset(ScenePreset::Dramatic);
        }
        let actual = render_case(&gpu, &assets, &nif, &lighting);
        let golden_name = if STALE_INDEX_CASES.contains(&case) { "fresh_index" } else { variant };
        let golden = root.join("img").join(case).join(format!("{golden_name}.png"));
        let actual_path = out_dir.join(format!("{case}_{variant}_rust.png"));
        actual.save(&actual_path).unwrap();
        write_side_by_side(&golden, &actual, &out_dir.join(format!("{case}_{variant}.png")));
        if common::bless(&golden, &actual) {
            continue;
        }
        let diff = parity::diff_png(&golden, &actual_path, IMAGE_CHANNEL_TOLERANCE).unwrap();
        let fraction = diff.differing_pixels as f64 / f64::from(SIZE * SIZE);
        eprintln!(
            "fo4 {case} [{variant}]: {} differing pixels ({:.3}% of {:.1}% allowed), max channel delta {}",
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

#[test]
fn empty_scene_shows_the_background_and_the_fbo_debounces() {
    let Some(gpu) = common::headless_gpu() else { return };
    let mut renderer = SceneRenderer::new(&gpu);
    assert!(renderer.color_texture().is_none(), "no targets before ensure_fbo");
    renderer.ensure_fbo(&gpu, 64, 48);
    renderer.try_render(&gpu, &OrbitCamera::default(), &LightingSetup::default()).unwrap();
    let image = read_rgba(&gpu, renderer.color_texture().unwrap()).unwrap();
    assert_eq!(image.dimensions(), (64, 48));
    assert!(image.pixels().all(|p| p.0 == [46, 46, 51, 255]), "background (0.18, 0.18, 0.20)");

    renderer.ensure_fbo(&gpu, 70, 50);
    assert_eq!(renderer.color_texture().unwrap().width(), 64, "resizes under 8 px are ignored");
    renderer.ensure_fbo(&gpu, 80, 48);
    assert_eq!(renderer.color_texture().unwrap().width(), 80);
}

#[test]
fn reused_draw_slots_render_like_a_fresh_renderer() {
    let Some(root) = parity::parity_dir().map(|dir| dir.join("u2")) else { return };
    let Some(gpu) = common::headless_gpu() else { return };
    let assets = AssetContext { texture_dirs: vec![root.join("fixture/fo4")], archives: Vec::new(), game: GameId::Fo4 };
    let nif = root.join("fixture/fo4/meshes/weapons/cryolator/cryolator.nif");
    let renderer_for = || {
        let scene = load_nif_to_scene(&gpu, &mut TextureCache::default(), &nif, &assets).unwrap();
        let camera = framed_camera(&scene);
        let mut renderer = SceneRenderer::new(&gpu);
        renderer.ensure_game_backend(&gpu, GameId::Fo4);
        renderer.ensure_fbo(&gpu, 256, 256);
        renderer.scene_root = Some(scene);
        (renderer, camera)
    };
    let draw = |renderer: &mut SceneRenderer, camera: &OrbitCamera, lighting: &LightingSetup| {
        renderer.try_render(&gpu, camera, lighting).unwrap();
        read_rgba(&gpu, renderer.color_texture().unwrap()).unwrap()
    };
    let mut dramatic = LightingSetup::default();
    dramatic.set_preset(ScenePreset::Dramatic);

    let (mut reused, camera) = renderer_for();
    let mut turned = camera.clone();
    turned.azimuth += 90.0;
    draw(&mut reused, &camera, &LightingSetup::default());
    let second = draw(&mut reused, &turned, &dramatic);
    let (mut fresh, _) = renderer_for();
    assert!(second == draw(&mut fresh, &turned, &dramatic), "a second frame through reused slots differs");
}
