//! Debug modes and selection. Wireframe, UV checker, normals, vertex points and the selection outline render
//! within the image tolerance of `img/<case>/<variant>.png`; side-by-sides are written to
//! `target/side_by_side/`. Wireframe is checked on both paths: `POLYGON_MODE_LINE` (when the adapter has it) and
//! the culled edge-list fallback.

mod common;

use std::path::{Path, PathBuf};

use glam::Vec3;
use renderer::debug_modes::{OutlineStyle, Selection};
use renderer::scene::SceneNode;
use renderer::{
    AssetContext, GameId, Gpu, LightingSetup, OrbitCamera, RenderMode, SceneRenderer, TextureCache, load_nif_to_scene,
    read_rgba,
};

const SIZE: u32 = 512;
const IMAGE_CHANNEL_TOLERANCE: u8 = 8;
const IMAGE_MAX_DIFFERING_FRACTION: f64 = 0.005;

/// Allowed fraction of differing pixels for the line cases above the default budget. Each budget is the measured
/// value plus about 13%, and comes from rounding inside the GL driver that rendered the goldens:
/// - cryolator wireframe 0.843% on both paths: GL rasterizes lines diamond-exit with 1/256-pixel snapping and
///   major-axis interpolation; wgpu has no such mode. That changes which of the two draws of each shared edge of
///   the depth-writing blended frost shell pass `<=` (24777 fragments in GL, 30888 here), so the blended alpha
///   differs.
/// - cryolator normals 0.660%: normals.frag rasterizes GL's line rule exactly, but the golden tips went through
///   the driver's float32 inverse(u_mvp) (exact tips move 0.425% of the golden image), and depth ties between
///   near-coincident segments flip on 1-unit depth changes (0.25% in the golden itself).
fn allowed_fraction(case: &str, variant: Variant) -> f64 {
    match (case, variant) {
        ("fo4_static_specgloss_envmask", Variant::Wireframe) => 0.0095,
        ("fo4_static_specgloss_envmask", Variant::Normals) => 0.0075,
        _ => IMAGE_MAX_DIFFERING_FRACTION,
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Variant {
    Wireframe,
    UvChecker,
    Normals,
    Points,
    Outline,
}

impl Variant {
    fn name(self) -> &'static str {
        match self {
            Variant::Wireframe => "wireframe",
            Variant::UvChecker => "uv_checker",
            Variant::Normals => "normals",
            Variant::Points => "points",
            Variant::Outline => "outline",
        }
    }
}

const ALL_VARIANTS: [Variant; 5] =
    [Variant::Wireframe, Variant::UvChecker, Variant::Normals, Variant::Points, Variant::Outline];
/// FO76 draws through the metallic-roughness program; modes that shade the textured base with it
/// (points, outline) are not comparable until that lands.
const SHADING_FREE_VARIANTS: [Variant; 3] = [Variant::UvChecker, Variant::Normals, Variant::Wireframe];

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

/// The selection: the first node (pre-order) that has a mesh.
fn first_mesh_path(node: &SceneNode, path: &mut Vec<usize>) -> bool {
    if !node.meshes.is_empty() {
        return true;
    }
    for (index, child) in node.children.iter().enumerate() {
        path.push(index);
        if first_mesh_path(child, path) {
            return true;
        }
        path.pop();
    }
    false
}

struct Setup {
    variant: Variant,
    outline_style: OutlineStyle,
    force_edge_list: bool,
}

fn render_case(gpu: &Gpu, assets: &AssetContext, nif: &Path, setup: &Setup) -> image::RgbaImage {
    let root = load_nif_to_scene(gpu, &mut TextureCache::default(), nif, assets).unwrap();
    let camera = framed_camera(&root);
    let mut renderer = SceneRenderer::new(gpu);
    renderer.ensure_game_backend(gpu, assets.game);
    renderer.ensure_fbo(gpu, SIZE, SIZE);
    renderer.debug.force_edge_list_wireframe = setup.force_edge_list;
    match setup.variant {
        Variant::Wireframe => renderer.mode = RenderMode::Wireframe,
        Variant::UvChecker => renderer.mode = RenderMode::UvChecker,
        Variant::Normals => renderer.mode = RenderMode::Normals,
        Variant::Points => renderer.toggles.show_vertices = true,
        Variant::Outline => {
            let mut path = Vec::new();
            assert!(first_mesh_path(&root, &mut path), "fixture has a mesh node");
            let mut selection = Selection::new(path);
            selection.style = setup.outline_style;
            renderer.selection = Some(selection);
        }
    }
    renderer.scene_root = Some(root);
    renderer.try_render(gpu, &camera, &LightingSetup::default()).unwrap();
    read_rgba(gpu, renderer.color_texture().unwrap()).unwrap()
}

fn gpu_with_polygon_line() -> Option<Gpu> {
    let instance = wgpu::Instance::default();
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default())).ok()?;
    if !adapter.features().contains(wgpu::Features::POLYGON_MODE_LINE) {
        return None;
    }
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_features: wgpu::Features::POLYGON_MODE_LINE,
        ..Default::default()
    }))
    .ok()?;
    Some(Gpu::from_app(&device, &queue))
}

struct Parity {
    root: PathBuf,
    cases: serde_json::Value,
}

impl Parity {
    fn open() -> Option<Self> {
        let Some(root) = parity::parity_dir().map(|dir| dir.join("u2")) else {
            eprintln!("skipped modes: MK_PARITY_DIR is not set");
            return None;
        };
        let cases = serde_json::from_slice(&std::fs::read(root.join("cases.json")).unwrap()).unwrap();
        Some(Self { root, cases })
    }

    fn nif(&self, case: &str) -> PathBuf {
        let entry = self.cases["cases"].as_array().unwrap().iter().find(|c| c["id"] == case).unwrap();
        self.root.join(entry["fixture"].as_str().unwrap())
    }

    fn assets(&self, game: GameId, dir: &str) -> AssetContext {
        AssetContext { texture_dirs: vec![self.root.join("fixture").join(dir)], archives: Vec::new(), game }
    }

    /// Renders `case` and compares it with `img/<case>/<variant>.png`; returns the failure text, if any.
    fn compare(&self, gpu: &Gpu, assets: &AssetContext, case: &str, setup: &Setup, label: &str) -> Option<String> {
        let name = setup.variant.name();
        let actual = render_case(gpu, assets, &self.nif(case), setup);
        let golden = self.root.join("img").join(case).join(format!("{name}.png"));
        let out_dir = side_by_side_dir();
        let actual_path = out_dir.join(format!("{case}_{name}_{label}_rust.png"));
        actual.save(&actual_path).unwrap();
        write_side_by_side(&golden, &actual, &out_dir.join(format!("{case}_{name}_{label}.png")));
        if common::bless(&golden, &actual) {
            return None;
        }
        let diff = parity::diff_png(&golden, &actual_path, IMAGE_CHANNEL_TOLERANCE).unwrap();
        let fraction = diff.differing_pixels as f64 / f64::from(SIZE * SIZE);
        let allowed = allowed_fraction(case, setup.variant);
        eprintln!(
            "modes {case} [{name}] ({label}): {} differing pixels ({:.3}% of {:.3}% allowed), max channel delta {}",
            diff.differing_pixels,
            fraction * 100.0,
            allowed * 100.0,
            diff.max_channel_delta
        );
        (fraction > allowed)
            .then(|| format!("{case} [{name}] ({label}): {:.3}% differ, first at {:?}", fraction * 100.0, diff.first_difference))
    }
}

fn setup(variant: Variant, force_edge_list: bool) -> Setup {
    Setup { variant, outline_style: OutlineStyle::Glow, force_edge_list }
}

#[test]
fn fo4_modes_match_the_baseline() {
    let Some(parity) = Parity::open() else { return };
    let Some(gpu) = common::headless_gpu() else { return };
    let assets = parity.assets(GameId::Fo4, "fo4");
    let label = if gpu.device.features().contains(wgpu::Features::POLYGON_MODE_LINE) { "line_mode" } else { "edge_list" };
    let failures: Vec<String> = ALL_VARIANTS
        .iter()
        .filter_map(|&variant| parity.compare(&gpu, &assets, "fo4_static_specgloss_envmask", &setup(variant, false), label))
        .collect();
    assert!(failures.is_empty(), "image parity failed:\n{}", failures.join("\n"));
}

#[test]
fn fo4_wireframe_matches_on_both_paths() {
    let Some(parity) = Parity::open() else { return };
    let Some(gpu) = gpu_with_polygon_line() else {
        eprintln!("skipped: the adapter has no POLYGON_MODE_LINE");
        return;
    };
    let assets = parity.assets(GameId::Fo4, "fo4");
    let case = "fo4_static_specgloss_envmask";
    let failures: Vec<String> = [(false, "feature_line_mode"), (true, "feature_edge_list")]
        .into_iter()
        .filter_map(|(force, label)| parity.compare(&gpu, &assets, case, &setup(Variant::Wireframe, force), label))
        .collect();
    assert!(failures.is_empty(), "image parity failed:\n{}", failures.join("\n"));
}

#[test]
fn fo76_shading_free_modes_match_the_baseline() {
    let Some(parity) = Parity::open() else { return };
    let Some(gpu) = common::headless_gpu() else { return };
    let assets = parity.assets(GameId::Fo76, "fo76");
    let failures: Vec<String> = SHADING_FREE_VARIANTS
        .iter()
        .filter_map(|&variant| parity.compare(&gpu, &assets, "fo76_bgsm_v22_static", &setup(variant, false), "default"))
        .collect();
    assert!(failures.is_empty(), "image parity failed:\n{}", failures.join("\n"));
}

#[test]
fn outline_styles_draw_and_none_draws_nothing() {
    let Some(parity) = Parity::open() else { return };
    let Some(gpu) = common::headless_gpu() else { return };
    let assets = parity.assets(GameId::Fo4, "fo4");
    let nif = parity.nif("fo4_static_specgloss_envmask");
    let plain = {
        let root = load_nif_to_scene(&gpu, &mut TextureCache::default(), &nif, &assets).unwrap();
        let camera = framed_camera(&root);
        let mut renderer = SceneRenderer::new(&gpu);
        renderer.ensure_fbo(&gpu, SIZE, SIZE);
        renderer.scene_root = Some(root);
        renderer.try_render(&gpu, &camera, &LightingSetup::default()).unwrap();
        read_rgba(&gpu, renderer.color_texture().unwrap()).unwrap()
    };
    let outline = |style, force| {
        render_case(&gpu, &assets, &nif, &Setup { variant: Variant::Outline, outline_style: style, force_edge_list: force })
    };
    assert_eq!(outline(OutlineStyle::None, false), plain, "a selection with no outline style changes nothing");
    assert_ne!(outline(OutlineStyle::Glow, false), plain, "the glow outline is visible");
    assert_ne!(outline(OutlineStyle::Wireframe, true), plain, "the wireframe outline is visible");
}

#[test]
fn outline_wireframe_native_and_edge_list_agree() {
    let Some(parity) = Parity::open() else { return };
    let Some(gpu) = gpu_with_polygon_line() else {
        eprintln!("skipped: the adapter has no POLYGON_MODE_LINE");
        return;
    };
    let assets = parity.assets(GameId::Fo4, "fo4");
    let nif = parity.nif("fo4_static_specgloss_envmask");
    let render = |force| {
        render_case(&gpu, &assets, &nif, &Setup { variant: Variant::Outline, outline_style: OutlineStyle::Wireframe, force_edge_list: force })
    };
    let (native, edges) = (render(false), render(true));
    let differing = native
        .pixels()
        .zip(edges.pixels())
        .filter(|(a, b)| a.0.iter().zip(b.0).any(|(x, y)| x.abs_diff(y) > IMAGE_CHANNEL_TOLERANCE))
        .count();
    let fraction = differing as f64 / f64::from(SIZE * SIZE);
    eprintln!("outline wireframe native vs edge list: {differing} differing pixels ({:.3}%)", fraction * 100.0);
    assert!(fraction <= IMAGE_MAX_DIFFERING_FRACTION, "native and edge-list wireframe outlines differ: {fraction}");
}
