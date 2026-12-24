//! Shadow map, SSAO and composite. The SSAO-on and shadows-on FO4 cases render within the
//! image tolerance of `img/<case>/<variant>.png`; side-by-sides are written to `target/side_by_side/`.
//! The FO76 variants run the same checks on `fo76_bgsm_v22_static`; the Starfield ones are in `sf_scene`.

mod common;

use std::path::{Path, PathBuf};

use glam::Vec3;
use renderer::scene::SceneNode;
use renderer::{AssetContext, GameId, Gpu, LightingSetup, OrbitCamera, SceneRenderer, TextureCache, load_nif_to_scene, read_rgba};

const SIZE: u32 = 512;
const IMAGE_CHANNEL_TOLERANCE: u8 = 8;
const IMAGE_MAX_DIFFERING_FRACTION: f64 = 0.005;
const CASE: &str = "fo4_static_specgloss_envmask";
const FO76_CASE: &str = "fo76_bgsm_v22_static";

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
    let mut camera = OrbitCamera::default();
    camera.azimuth = 35.0;
    camera.elevation = 20.0;
    camera.frame_on_bounds((lo + hi) * 0.5, ((hi - lo).length() * 0.5).max(1e-3));
    camera
}

struct Fixture {
    case: &'static str,
    root: PathBuf,
    assets: AssetContext,
    nif: PathBuf,
}

fn fixture() -> Option<Fixture> {
    fixture_for(CASE, "fo4", GameId::Fo4)
}

fn fixture_for(case: &'static str, dir: &str, game: GameId) -> Option<Fixture> {
    let root = parity::parity_dir().map(|dir| dir.join("u2"))?;
    let cases: serde_json::Value = serde_json::from_slice(&std::fs::read(root.join("cases.json")).unwrap()).unwrap();
    let entry = cases["cases"].as_array().unwrap().iter().find(|c| c["id"] == case).unwrap();
    let nif = root.join(entry["fixture"].as_str().unwrap());
    let assets = AssetContext { texture_dirs: vec![root.join("fixture").join(dir)], archives: Vec::new(), game };
    Some(Fixture { case, root, assets, nif })
}

fn scene(gpu: &Gpu, fx: &Fixture) -> (SceneRenderer, OrbitCamera) {
    let root = load_nif_to_scene(gpu, &mut TextureCache::default(), &fx.nif, &fx.assets).unwrap();
    let camera = framed_camera(&root);
    let mut renderer = SceneRenderer::new(gpu);
    renderer.ensure_game_backend(gpu, fx.assets.game);
    renderer.ensure_fbo(gpu, SIZE, SIZE);
    renderer.scene_root = Some(root);
    (renderer, camera)
}

fn draw(gpu: &Gpu, renderer: &mut SceneRenderer, camera: &OrbitCamera) -> image::RgbaImage {
    renderer.try_render(gpu, camera, &LightingSetup::default()).unwrap();
    read_rgba(gpu, renderer.color_texture().unwrap()).unwrap()
}

fn render(gpu: &Gpu, fx: &Fixture, configure: impl FnOnce(&mut SceneRenderer)) -> image::RgbaImage {
    let (mut renderer, camera) = scene(gpu, fx);
    configure(&mut renderer);
    draw(gpu, &mut renderer, &camera)
}

fn differing_fraction(a: &image::RgbaImage, b: &image::RgbaImage) -> f64 {
    let differing = a
        .pixels()
        .zip(b.pixels())
        .filter(|(p, q)| p.0.iter().zip(q.0).any(|(x, y)| x.abs_diff(y) > IMAGE_CHANNEL_TOLERANCE))
        .count();
    differing as f64 / f64::from(SIZE * SIZE)
}

fn check_variant(gpu: &Gpu, fx: &Fixture, variant: &str, configure: impl FnOnce(&mut SceneRenderer)) -> image::RgbaImage {
    let actual = render(gpu, fx, configure);
    let golden = fx.root.join("img").join(fx.case).join(format!("{variant}.png"));
    let out_dir = side_by_side_dir();
    let actual_path = out_dir.join(format!("{}_{variant}_rust.png", fx.case));
    actual.save(&actual_path).unwrap();
    write_side_by_side(&golden, &actual, &out_dir.join(format!("{}_{variant}.png", fx.case)));
    if common::bless(&golden, &actual) {
        return actual;
    }
    let diff = parity::diff_png(&golden, &actual_path, IMAGE_CHANNEL_TOLERANCE).unwrap();
    let fraction = diff.differing_pixels as f64 / f64::from(SIZE * SIZE);
    eprintln!(
        "post {} [{variant}]: {} differing pixels ({:.3}% of {:.1}% allowed), max channel delta {}",
        fx.case,
        diff.differing_pixels,
        fraction * 100.0,
        IMAGE_MAX_DIFFERING_FRACTION * 100.0,
        diff.max_channel_delta
    );
    assert!(
        fraction <= IMAGE_MAX_DIFFERING_FRACTION,
        "{} [{variant}]: {:.3}% differ, first at {:?}",
        fx.case,
        fraction * 100.0,
        diff.first_difference
    );
    actual
}

#[test]
fn ssao_image_matches_the_baseline() {
    let Some(fx) = fixture() else {
        eprintln!("skipped post: MK_PARITY_DIR is not set");
        return;
    };
    let Some(gpu) = common::headless_gpu() else { return };
    check_variant(&gpu, &fx, "ssao", |r| r.toggles.ssao = true);
}

#[test]
fn shadows_image_matches_the_baseline() {
    let Some(fx) = fixture() else {
        eprintln!("skipped post: MK_PARITY_DIR is not set");
        return;
    };
    let Some(gpu) = common::headless_gpu() else { return };
    check_variant(&gpu, &fx, "shadows", |r| r.toggles.shadows = true);
}

#[test]
fn color_view_is_the_composite_when_ssao_is_on() {
    let Some(fx) = fixture() else {
        eprintln!("skipped post: MK_PARITY_DIR is not set");
        return;
    };
    let Some(gpu) = common::headless_gpu() else { return };
    let (mut renderer, camera) = scene(&gpu, &fx);
    let plain = draw(&gpu, &mut renderer, &camera);
    let plain_texture = renderer.color_texture().unwrap().clone();
    renderer.toggles.ssao = true;
    let ssao = draw(&gpu, &mut renderer, &camera);
    assert_ne!(*renderer.color_texture().unwrap(), plain_texture, "SSAO shows the composite target");
    assert!(differing_fraction(&plain, &ssao) > 0.0005, "SSAO must darken part of the image");
    renderer.toggles.ssao = false;
    draw(&gpu, &mut renderer, &camera);
    assert_eq!(*renderer.color_texture().unwrap(), plain_texture, "SSAO off shows the scene colour again");

    let shadowed = render(&gpu, &fx, |r| r.toggles.shadows = true);
    assert!(differing_fraction(&plain, &shadowed) > 0.0005, "shadows must change part of the image");
}

#[test]
fn ssao_and_shadows_leave_an_empty_scene_alone() {
    let Some(gpu) = common::headless_gpu() else { return };
    let mut renderer = SceneRenderer::new(&gpu);
    renderer.ensure_fbo(&gpu, 64, 48);
    renderer.toggles.ssao = true;
    renderer.toggles.shadows = true;
    renderer.try_render(&gpu, &OrbitCamera::default(), &LightingSetup::default()).unwrap();
    let image = read_rgba(&gpu, renderer.color_texture().unwrap()).unwrap();
    assert!(image.pixels().all(|p| p.0 == [46, 46, 51, 255]), "no scene root, no post pass");
}

#[test]
fn fo76_ssao_and_shadows_images_match_the_baseline() {
    let Some(fx) = fixture_for(FO76_CASE, "fo76", GameId::Fo76) else {
        eprintln!("skipped post: MK_PARITY_DIR is not set");
        return;
    };
    let Some(gpu) = common::headless_gpu() else { return };
    check_variant(&gpu, &fx, "ssao", |r| r.toggles.ssao = true);
    check_variant(&gpu, &fx, "shadows", |r| r.toggles.shadows = true);
}
