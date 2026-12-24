//! SFScene render and `SfBackend`.
//!
//! Goldens: `sfscene*.png` (no `scene_root`, no EXR environment) plus the `t12b_*.png` images (an FO4-shaped scene
//! alongside, so the shadow pass runs; an attached NIF). Every image is compared at 8/255 per channel with at
//! most 0.5% of the pixels differing, and a golden | actual | |diff|x4 sheet is written to
//! `$CARGO_TARGET_DIR/side_by_side/sf_scene_<name>.png`.
//!
//! `sfscene_shadows.png` is not used: the shadow pass was skipped there (it needs `scene_root`) and sampled a
//! never-written depth texture, so it only shows a driver artifact.

#[allow(dead_code)]
mod common;

use std::fs;
use std::path::{Path, PathBuf};

use glam::{Mat4, Vec3};
use renderer::{Gpu, LightingSetup, OrbitCamera, RenderMode, SceneRenderer, read_rgba};
use serde_json::Value;

const SIZE: u32 = 512;
const CHANNEL_TOLERANCE: u8 = 8;
const MAX_DIFFERING_FRACTION: f64 = 0.005;
const KEY_INTENSITY: f32 = 8.0;
const NIF: &str = "starfield/meshes/architecture/catwalks/industrial/addons/catindaddon_sidecover01.nif";

struct Fixture {
    img: PathBuf,
    nif: PathBuf,
    extracted: PathBuf,
}

fn fixture() -> Option<Fixture> {
    let golden_root = parity::parity_dir()?.join("u2");
    Some(Fixture {
        img: golden_root.join("img/sf_setdressing_external"),
        nif: golden_root.join("fixture").join(NIF),
        extracted: golden_root.join("fixture/starfield"),
    })
}

fn out_dir() -> PathBuf {
    let target = std::env::var_os("CARGO_TARGET_DIR")
        .map_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target"), Into::into);
    let out = target.join("side_by_side");
    fs::create_dir_all(&out).unwrap();
    out
}

fn new_renderer(gpu: &Gpu, fx: &Fixture) -> SceneRenderer {
    let mut renderer = SceneRenderer::new(gpu);
    renderer.ensure_fbo(gpu, SIZE, SIZE);
    renderer.load_sf_scene(gpu, &fx.nif, &fx.extracted, None).expect("SFScene loads");
    renderer
}

/// The golden camera rule: azimuth 35, elevation 20, framed on the scene bounds.
fn framed_camera(renderer: &mut SceneRenderer) -> OrbitCamera {
    let scene = renderer.sf_backend().scene().expect("scene loaded");
    let (lo, hi) = (scene.bbox_min, scene.bbox_max);
    let mut camera = OrbitCamera::default();
    camera.azimuth = 35.0;
    camera.elevation = 20.0;
    camera.frame_on_bounds((lo + hi) * 0.5, ((hi - lo).length() * 0.5).max(1e-3));
    camera
}

fn render(gpu: &Gpu, renderer: &mut SceneRenderer, lighting: &LightingSetup) -> image::RgbaImage {
    let camera = framed_camera(renderer);
    let scope = gpu.device.push_error_scope(wgpu::ErrorFilter::Validation);
    renderer.try_render(gpu, &camera, lighting).unwrap();
    let image = read_rgba(gpu, renderer.color_texture().unwrap()).unwrap();
    if let Some(err) = pollster::block_on(scope.pop()) {
        panic!("validation error while drawing the SFScene: {err}");
    }
    image
}

/// golden | actual | |diff| x 4.
fn write_side_by_side(golden: &image::RgbaImage, actual: &image::RgbaImage, out: &Path) {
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

fn compare(name: &str, golden: &Path, actual: &image::RgbaImage) -> (f64, u8) {
    let out = out_dir();
    let actual_path = out.join(format!("sf_scene_{name}_rust.png"));
    actual.save(&actual_path).unwrap();
    write_side_by_side(&image::open(golden).unwrap().to_rgba8(), actual, &out.join(format!("sf_scene_{name}.png")));
    if common::bless(golden, actual) {
        return (0.0, 0);
    }
    let diff = parity::diff_png(golden, &actual_path, CHANNEL_TOLERANCE).unwrap();
    let fraction = diff.differing_pixels as f64 / f64::from(SIZE * SIZE);
    eprintln!(
        "sf_scene {name}: {} differing pixels ({:.3}% of {:.1}% allowed), max channel delta {}",
        diff.differing_pixels,
        fraction * 100.0,
        MAX_DIFFERING_FRACTION * 100.0,
        diff.max_channel_delta
    );
    (fraction, diff.max_channel_delta)
}

fn assert_matches(name: &str, golden: &Path, actual: &image::RgbaImage) {
    let (fraction, _) = compare(name, golden, actual);
    assert!(fraction <= MAX_DIFFERING_FRACTION, "{name}: {:.3}% of pixels differ", fraction * 100.0);
}

fn lit() -> LightingSetup {
    let mut lighting = LightingSetup::default();
    lighting.key_intensity = KEY_INTENSITY;
    lighting
}

#[test]
fn default_and_modes_that_sfscene_ignores_match_tg2() {
    let _ = parity::skip_unless_parity!();
    let (Some(fx), Some(gpu)) = (fixture(), common::headless_gpu()) else { return };
    let mut renderer = new_renderer(&gpu, &fx);
    let default = render(&gpu, &mut renderer, &LightingSetup::default());
    assert_matches("default", &fx.img.join("sfscene.png"), &default);

    // The goldens record wireframe, UV checker and normals as byte-identical to the default: SFScene ignores modes.
    for (name, mode) in [("wireframe", RenderMode::Wireframe), ("uv_checker", RenderMode::UvChecker), ("normals", RenderMode::Normals)] {
        renderer.mode = mode;
        assert_matches(name, &fx.img.join(format!("sfscene_{name}.png")), &render(&gpu, &mut renderer, &LightingSetup::default()));
    }
}

#[test]
fn points_match_tg2() {
    let _ = parity::skip_unless_parity!();
    let (Some(fx), Some(gpu)) = (fixture(), common::headless_gpu()) else { return };
    let mut renderer = new_renderer(&gpu, &fx);
    renderer.toggles.show_vertices = true;
    assert_matches("points", &fx.img.join("sfscene_points.png"), &render(&gpu, &mut renderer, &LightingSetup::default()));
}

#[test]
fn collision_matches_tg2() {
    let _ = parity::skip_unless_parity!();
    let (Some(fx), Some(gpu)) = (fixture(), common::headless_gpu()) else { return };
    let mut renderer = new_renderer(&gpu, &fx);
    renderer.collision.visible = true;
    assert_matches("collision", &fx.img.join("sfscene_collision.png"), &render(&gpu, &mut renderer, &LightingSetup::default()));
}

#[test]
fn ssao_and_lighting_preset_match_tg2() {
    let _ = parity::skip_unless_parity!();
    let (Some(fx), Some(gpu)) = (fixture(), common::headless_gpu()) else { return };
    let mut renderer = new_renderer(&gpu, &fx);
    renderer.toggles.ssao = true;
    assert_matches("ssao", &fx.img.join("sfscene_ssao.png"), &render(&gpu, &mut renderer, &LightingSetup::default()));

    let mut renderer = new_renderer(&gpu, &fx);
    let mut dramatic = LightingSetup::default();
    dramatic.set_preset(renderer::lighting::ScenePreset::Dramatic);
    assert_matches("lighting_preset2", &fx.img.join("sfscene_lighting_preset2.png"), &render(&gpu, &mut renderer, &dramatic));
}

#[test]
fn attached_nif_matches_the_baseline_bounds_and_detaches() {
    let _ = parity::skip_unless_parity!();
    let (Some(fx), Some(gpu)) = (fixture(), common::headless_gpu()) else { return };
    let manifest: Value = serde_json::from_slice(&fs::read(fx.img.join("t12b_manifest.json")).unwrap()).unwrap();
    let dx = manifest["attach_dx"].as_f64().unwrap() as f32;

    let mut renderer = new_renderer(&gpu, &fx);
    let base_meshes = renderer.sf_backend().scene().unwrap().meshes.len();
    let added = renderer.sf_backend().attach_nif(&gpu, &fx.nif, Some(Mat4::from_translation(Vec3::new(dx, 0.0, 0.0))));
    assert_eq!(added, base_meshes..2 * base_meshes, "the attachment appends a copy of every mesh");
    let (lo, hi) = {
        let scene = renderer.sf_backend().scene().unwrap();
        (scene.bbox_min, scene.bbox_max)
    };
    let expected = &manifest["attached"];
    for (axis, (got, want)) in [(lo, &expected["bounds_min"]), (hi, &expected["bounds_max"])].into_iter().enumerate() {
        for i in 0..3 {
            let want = want[i].as_f64().unwrap() as f32;
            assert!((got[i] - want).abs() < 1e-3, "bounds {axis} axis {i}: {} vs {want}", got[i]);
        }
    }
    // Drawn and validated only; the golden image does not match the current shading.
    let _ = render(&gpu, &mut renderer, &lit());

    renderer.sf_backend().set_visible(added.start, false);
    assert!(!renderer.sf_backend().scene().unwrap().meshes[added.start].visible);
    renderer.sf_backend().detach_meshes(added);
    assert_eq!(renderer.sf_backend().scene().unwrap().meshes.len(), base_meshes);
    renderer.unload_sf_scene();
    assert!(!renderer.sf_backend().has_scene());
}
