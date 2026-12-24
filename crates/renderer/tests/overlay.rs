//! Overlay primitives, collision draw and connect points.
//!
//! - collision selection rules,
//! - connect-point geometry against `cpu/overlay/<case>/connect_points.json`,
//! - `LineBatch` widths against the pixel counts moderngl `line_width` produced,
//! - grid, collision wireframe, selected solid and connect-point renders against `img/<case>/<variant>.png`;
//!   side-by-sides go to `target/side_by_side/`.

mod common;

use std::path::{Path, PathBuf};

use glam::{Mat4, Vec2, Vec3};
use nif_core::model::NifFile;
use renderer::nif::collision::{CollisionOverlay, CollisionShapeOverlay};
use renderer::overlay::collision::{
    CollisionShapeSelection, CollisionView, SelectionKey, ShapeMesh, collect_overlays,
};
use renderer::overlay::connect_point::{
    AttachedNif, ConnectPointDisplay, ConnectPointSource, compute_cp_world_transform,
};
use renderer::overlay::{Cross, DrawStyle, Labels, LineBatch, OverlayPrograms};
use renderer::scene::SceneNode;
use renderer::{AssetContext, GameId, Gpu, LightingSetup, OrbitCamera, SceneRenderer, TextureCache, load_nif_to_scene, read_rgba};
use serde_json::Value;

const SIZE: u32 = 512;
const IMAGE_CHANNEL_TOLERANCE: u8 = 8;
const IMAGE_MAX_DIFFERING_FRACTION: f64 = 0.005;
const CP_TOLERANCE: f32 = 1e-4;

fn shape(nif_id: &str, block: usize, body: Option<usize>, index: Option<usize>) -> ShapeMesh {
    ShapeMesh {
        nif_id: nif_id.to_owned(),
        source_block_id: block,
        body_id: body,
        shape_index: index,
        vertices: Vec::new(),
        triangles: Vec::new(),
    }
}

fn indices(selected: &[&ShapeMesh]) -> Vec<Option<usize>> {
    selected.iter().map(|s| s.shape_index).collect()
}

#[test]
fn virtual_collision_selection_picks_one_sub_shape_or_the_whole_body() {
    let shapes = [shape("main", 31, Some(2), Some(0)), shape("main", 31, Some(2), Some(1))];
    let mut view = CollisionView::default();
    assert!(!view.selection_requested());

    view.shape = Some(CollisionShapeSelection {
        nif_id: "main".into(),
        block_id: 31,
        body_id: Some(2),
        shape_index: Some(1),
    });
    let (key, selected) = view.selected_shapes(&shapes);
    assert!(view.selection_requested());
    assert_eq!(key, SelectionKey::Shape(view.shape.clone().unwrap()));
    assert_eq!(indices(&selected), [Some(1)]);

    view.shape.as_mut().unwrap().shape_index = None;
    assert_eq!(indices(&view.selected_shapes(&shapes).1), [Some(0), Some(1)]);

    view.shape.as_mut().unwrap().body_id = Some(3);
    assert!(view.selected_shapes(&shapes).1.is_empty(), "another body selects nothing");
}

#[test]
fn collision_overlays_collect_in_world_space() {
    let overlay = CollisionOverlay {
        positions: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0]],
        color: [0.9, 0.7, 0.4, 0.85],
        shapes: vec![CollisionShapeOverlay {
            source_block_id: 5,
            body_id: Some(1),
            shape_index: Some(0),
            shape_type: "box".into(),
            vertices: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
            triangles: vec![[0, 1, 2]],
            positions: Vec::new(),
            transform: [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0]],
        }],
    };
    let mut child = SceneNode::new("child", Some(3), "main");
    child.world = Mat4::from_translation(Vec3::new(10.0, 0.0, 0.0));
    child.collision_overlay = Some(std::sync::Arc::new(overlay));
    let mut root = SceneNode::new("root", None, "main");
    root.children.push(child);

    let (lines, shapes) = collect_overlays(&root);
    assert_eq!(lines.width, 2.0);
    assert_eq!(lines.segments().len(), 1);
    assert_eq!(lines.segments()[0].p0, [10.0, 0.0, 0.0]);
    assert_eq!(lines.segments()[0].p1, [11.0, 0.0, 0.0]);
    assert_eq!(lines.segments()[0].c0, [0.9, 0.7, 0.4, 0.85]);
    assert_eq!(shapes.len(), 1);
    assert_eq!(shapes[0].vertices[1], [11.0, 0.0, 0.0]);
    assert_eq!((shapes[0].nif_id.as_str(), shapes[0].source_block_id, shapes[0].body_id), ("main", 5, Some(1)));
}

#[test]
fn cross_labels_and_line_batch_geometry() {
    let mut batch = LineBatch::new(1.0);
    Cross::new([1.0, 2.0, 3.0], 0.5, [1.0; 4]).push_rays(&mut batch);
    assert_eq!(batch.len(), 6);
    assert_eq!(batch.segments()[1].p0, [1.0, 2.0, 3.0]);
    assert_eq!(batch.segments()[1].p1, [0.5, 2.0, 3.0]);
    let mut axes = LineBatch::new(1.0);
    Cross::new([1.0, 2.0, 3.0], 0.5, [1.0; 4]).push_axes(&mut axes);
    assert_eq!(axes.len(), 3);
    assert_eq!(axes.segments()[2].p0, [1.0, 2.0, 2.5]);
    assert_eq!(axes.segments()[2].p1, [1.0, 2.0, 3.5]);

    let camera = OrbitCamera::default();
    let view_proj = camera.projection_matrix(2.0) * camera.view_matrix();
    let centre = Labels::project(camera.target, view_proj, Vec2::new(10.0, 20.0), Vec2::new(200.0, 100.0), 16.0).unwrap();
    assert!((centre - Vec2::new(110.0, 54.0)).length() < 1e-3, "{centre:?}");
    let behind = camera.eye_position() * 2.0 - camera.target;
    assert!(Labels::project(behind, view_proj, Vec2::ZERO, Vec2::new(100.0, 100.0), 0.0).is_none());
}

fn floats(value: &Value) -> Vec<f32> {
    value.as_array().unwrap().iter().map(|v| v.as_f64().unwrap() as f32).collect()
}

fn assert_close(label: &str, actual: &[f32], expected: &[f32]) {
    assert_eq!(actual.len(), expected.len(), "{label}: length");
    for (i, (a, e)) in actual.iter().zip(expected).enumerate() {
        assert!((a - e).abs() <= CP_TOLERANCE, "{label}[{i}]: {a} vs {e}");
    }
}

fn assert_close_f64(label: &str, actual: &[f64], expected: &[f64]) {
    assert_eq!(actual.len(), expected.len(), "{label}: length");
    for (i, (a, e)) in actual.iter().zip(expected).enumerate() {
        assert!((a - e).abs() <= 1e-6, "{label}[{i}]: {a} vs {e}");
    }
}

fn doubles(value: &Value) -> Vec<f64> {
    value.as_array().unwrap().iter().flat_map(|v| match v {
        Value::Array(_) => doubles(v),
        _ => vec![v.as_f64().unwrap()],
    }).collect()
}

#[test]
fn connect_points_match_the_baseline_goldens() {
    let root = parity::skip_unless_parity!().join("u2");
    let cases: Value = serde_json::from_slice(&std::fs::read(root.join("cases.json")).unwrap()).unwrap();
    let mut compared = 0;
    for case in cases["cases"].as_array().unwrap() {
        let id = case["id"].as_str().unwrap();
        let Ok(bytes) = std::fs::read(root.join("cpu/overlay").join(id).join("connect_points.json")) else { continue };
        let golden: Value = serde_json::from_slice(&bytes).unwrap();
        let nif = NifFile::load(root.join(case["fixture"].as_str().unwrap())).unwrap();
        assert_eq!(u64::from(nif.header.bs_version), golden["bs_version"].as_u64().unwrap(), "{id}: bs_version");

        for (name, variant) in golden["variants"].as_object().unwrap() {
            let label = format!("{id} [{name}]");
            let mut display = ConnectPointDisplay::new();
            if let Some(block) = variant["selected_block"].as_u64() {
                display.select_connect_point(block as usize, variant["selected_index"].as_u64().map(|i| i as usize));
            }
            display.set_scene_radius(variant["radius"].as_f64().unwrap() as f32);
            assert!((f64::from(display.marker_size()) - variant["marker_size"].as_f64().unwrap()).abs() < 1e-6, "{label}: marker size");
            let geometry = display.collect(&nif, id, &[]);

            let vertices: Vec<f32> = geometry.lines.segments().iter().flat_map(|s| [s.p0, s.p1]).flatten().collect();
            let colors: Vec<f32> = geometry.lines.segments().iter().flat_map(|s| [s.c0, s.c1]).flatten().collect();
            assert_close(&format!("{label} vertices"), &vertices, &floats(&variant["vertices"]));
            assert_close(&format!("{label} colours"), &colors, &floats(&variant["colors"]));

            let labels = variant["labels"].as_array().unwrap();
            assert_eq!(geometry.labels.len(), labels.len(), "{label}: label count");
            for (actual, expected) in geometry.labels.iter().zip(labels) {
                assert_eq!(actual.text, expected[0].as_str().unwrap(), "{label}: label text");
                assert_close(&format!("{label} label {}", actual.text), &actual.position, &floats(&Value::Array(expected.as_array().unwrap()[1..4].to_vec())));
                assert_eq!(actual.selected, expected[4].as_bool().unwrap(), "{label}: label selected");
                assert_eq!(actual.child, expected[5].as_bool().unwrap(), "{label}: label child");
            }

            let nodes = variant["nodes"].as_array().unwrap();
            assert_eq!(geometry.nodes.len(), nodes.len(), "{label}: node count");
            for (actual, expected) in geometry.nodes.iter().zip(nodes) {
                let node = &actual.node;
                assert_eq!(node.name, expected["name"].as_str().unwrap());
                assert_eq!(u64::from(node.block_id.unwrap()), expected["block_id"].as_u64().unwrap());
                assert_eq!(node.nif_id, expected["nif_id"].as_str().unwrap());
                assert_close(&format!("{label} node world"), &node.world.to_cols_array(), &floats(&expected["world"]));
                assert_close(&format!("{label} node centre"), &node.bound_center.to_array(), &floats(&expected["bound_center"]));
                assert_close(&format!("{label} node radius"), &[node.bound_radius], &[expected["bound_radius"].as_f64().unwrap() as f32]);
                assert_eq!(actual.cp_block_id as u64, expected["cp_block_id"].as_u64().unwrap());
                assert_eq!(actual.cp_index as u64, expected["cp_index"].as_u64().unwrap());
                assert_eq!(actual.owner_id as u64, expected["cp_owner_id"].as_u64().unwrap());
                let rotation: Vec<f64> = actual.owner_world_rot.iter().flatten().copied().collect();
                assert_close_f64(&format!("{label} node rotation"), &rotation, &doubles(&expected["cp_owner_world_rot"]));
            }
            compared += 1;
        }

        for (name, expected) in golden["transforms"].as_object().unwrap() {
            let actual = compute_cp_world_transform(&nif, name);
            if expected.is_null() {
                assert!(actual.is_none(), "{id}: {name} should not resolve");
                continue;
            }
            let (position, rotation) = actual.unwrap_or_else(|| panic!("{id}: {name} did not resolve"));
            assert_close_f64(&format!("{id} {name} position"), &position, &doubles(&expected["position"]));
            let rotation: Vec<f64> = rotation.iter().flatten().copied().collect();
            assert_close_f64(&format!("{id} {name} rotation"), &rotation, &doubles(&expected["rotation"]));
        }
    }
    assert_eq!(compared, 9,"expected the connect point variants to be compared, got {compared}");
}

#[test]
fn selection_changes_follow_the_baseline() {
    let mut display = ConnectPointDisplay::new();
    assert!(!display.visible());
    display.on_selection_changed(Some((4, Some("BSConnectPoint::Parents"))));
    assert!(display.visible() && display.needs_rebuild());
    display.on_selection_changed(Some((9, Some("NiNode"))));
    assert!(!display.visible(), "a non connect point block hides the markers");
    display.on_selection_changed(None);
    assert!(!display.visible());
    display.select_connect_point(4, Some(1));
    assert!(display.visible());
    display.set_visible(false);
    assert!(display.labels().is_empty());
}

/// Pixel counts of moderngl `line_width` (measured on a 64x64 target):
/// (segment in NDC, width, lit pixels in column 32, lit pixels in total).
const OBSERVED_LINES: [([f32; 4], f32, u32, u32); 16] = [
    ([-1.0, 0.0, 1.0, 0.0], 1.0, 1, 64),
    ([-1.0, 0.0, 1.0, 0.0], 1.1, 1, 64),
    ([-1.0, 0.0, 1.0, 0.0], 2.0, 2, 128),
    ([-1.0, 0.0, 1.0, 0.0], 3.0, 3, 192),
    ([-1.0, -1.0, 1.0, 1.0], 1.0, 1, 64),
    ([-1.0, -1.0, 1.0, 1.0], 1.1, 1, 64),
    ([-1.0, -1.0, 1.0, 1.0], 2.0, 2, 127),
    ([-1.0, -1.0, 1.0, 1.0], 3.0, 3, 190),
    ([0.0, -1.0, 0.0, 1.0], 1.0, 64, 64),
    ([0.0, -1.0, 0.0, 1.0], 1.1, 64, 64),
    ([0.0, -1.0, 0.0, 1.0], 2.0, 64, 128),
    ([0.0, -1.0, 0.0, 1.0], 3.0, 64, 192),
    ([-1.0, -0.25, 1.0, 0.25], 1.0, 1, 64),
    ([-1.0, -0.25, 1.0, 0.25], 1.1, 1, 64),
    ([-1.0, -0.25, 1.0, 0.25], 2.0, 2, 128),
    ([-1.0, -0.25, 1.0, 0.25], 3.0, 3, 192),
];

fn render_segment(gpu: &Gpu, programs: &OverlayPrograms, ndc: [f32; 4], width: f32) -> image::RgbaImage {
    const N: u32 = 64;
    let texture = |format, usage| {
        gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("line test"),
            size: wgpu::Extent3d { width: N, height: N, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | usage,
            view_formats: &[],
        })
    };
    let color = texture(wgpu::TextureFormat::Rgba8Unorm, wgpu::TextureUsages::COPY_SRC);
    let normal = texture(wgpu::TextureFormat::Rgba16Float, wgpu::TextureUsages::empty());
    let depth = texture(wgpu::TextureFormat::Depth32Float, wgpu::TextureUsages::empty());
    let view = |t: &wgpu::Texture| t.create_view(&wgpu::TextureViewDescriptor::default());
    let (color_view, normal_view, depth_view) = (view(&color), view(&normal), view(&depth));

    let mut batch = LineBatch::new(width);
    batch.push([ndc[0], ndc[1], 0.5], [ndc[2], ndc[3], 0.5], [1.0; 4]);
    let lines = programs.upload_lines(gpu, &batch).unwrap();
    let attachment = |view| {
        Some(wgpu::RenderPassColorAttachment {
            view,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
        })
    };
    let mut encoder = gpu.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("line test") });
    {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("line test"),
            color_attachments: &[attachment(&color_view), attachment(&normal_view)],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &depth_view,
                depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Store }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        programs.draw_lines(gpu, &mut pass, &lines, Mat4::IDENTITY, (N, N), DrawStyle { depth_test: false, blend: false });
    }
    gpu.queue.submit([encoder.finish()]);
    read_rgba(gpu, &color).unwrap()
}

#[test]
fn line_batch_widths_match_gl_line_width() {
    let Some(gpu) = common::headless_gpu() else { return };
    let programs = OverlayPrograms::new(&gpu).unwrap();
    for (ndc, width, column, total) in OBSERVED_LINES {
        let image = render_segment(&gpu, &programs, ndc, width);
        let lit = |x: u32, y: u32| image.get_pixel(x, y).0[0] > 0;
        let in_column = (0..64).filter(|&y| lit(32, y)).count() as u32;
        let in_total = (0..64).flat_map(|y| (0..64).map(move |x| (x, y))).filter(|&(x, y)| lit(x, y)).count() as u32;
        eprintln!("line {ndc:?} width {width}: column {in_column} (GL {column}), total {in_total} (GL {total})");
        assert_eq!(in_column, column, "{ndc:?} width {width}: lit pixels in column 32");
        assert!(in_total.abs_diff(total) <= 3, "{ndc:?} width {width}: {in_total} lit pixels, GL drew {total}");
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

/// The framed camera and the half diagonal it was framed with (the connect-point `scene_radius`).
fn framed_camera(root: &SceneNode) -> (OrbitCamera, f32) {
    let (mut lo, mut hi) = (Vec3::splat(1e30), Vec3::splat(-1e30));
    scene_bounds(root, &mut lo, &mut hi);
    if lo.x > hi.x {
        (lo, hi) = (Vec3::splat(-0.5), Vec3::splat(0.5));
    }
    let radius = (hi - lo).length() * 0.5;
    let mut camera = OrbitCamera::default();
    camera.azimuth = 35.0;
    camera.elevation = 20.0;
    camera.frame_on_bounds((lo + hi) * 0.5, radius.max(1e-3));
    (camera, radius)
}

#[derive(Clone, Copy)]
enum Setup {
    None,
    Wire,
    SelectedShape { shape_index: Option<usize>, wire: bool },
    ConnectPoints,
    Grid,
}

struct ImageCase {
    case: &'static str,
    variant: &'static str,
    game: GameId,
    fixture_dir: &'static str,
    setup: Setup,
}

const IMAGE_CASES: [ImageCase; 6] = [
    ImageCase { case: "fo4_static_specgloss_envmask", variant: "collision", game: GameId::Fo4, fixture_dir: "fo4", setup: Setup::Wire },
    ImageCase {
        case: "fo4_static_specgloss_envmask",
        variant: "collision_selected",
        game: GameId::Fo4,
        fixture_dir: "fo4",
        setup: Setup::SelectedShape { shape_index: Some(2), wire: false },
    },
    ImageCase {
        case: "fo4_static_specgloss_envmask",
        variant: "collision_selected_body_wire",
        game: GameId::Fo4,
        fixture_dir: "fo4",
        setup: Setup::SelectedShape { shape_index: None, wire: true },
    },
    ImageCase {
        case: "fo4_static_specgloss_envmask",
        variant: "connect_points",
        game: GameId::Fo4,
        fixture_dir: "fo4",
        setup: Setup::ConnectPoints,
    },
    ImageCase { case: "fo4_static_specgloss_envmask", variant: "grid", game: GameId::Fo4, fixture_dir: "fo4", setup: Setup::Grid },
    // The FO76 base draws through the FO4 program until it has its own family program, so only what the overlay changed is compared.
    ImageCase { case: "fo76_bgsm_v22_static", variant: "collision", game: GameId::Fo76, fixture_dir: "fo76", setup: Setup::Wire },
];

/// Cases whose base render is not ported yet: compare the pixels the overlay changed, against the golden's.
const OVERLAY_DELTA_CASES: [&str; 0] = [];

fn changed_pixels(base: &image::RgbaImage, overlaid: &image::RgbaImage) -> Vec<bool> {
    base.pixels()
        .zip(overlaid.pixels())
        .map(|(a, b)| a.0.iter().zip(b.0).any(|(x, y)| x.abs_diff(y) > IMAGE_CHANNEL_TOLERANCE))
        .collect()
}

/// The block the selected-solid goldens were captured against (the cryolator's bhkNP body).
const COLLISION_BLOCK: usize = 146;

fn render_image_case(gpu: &Gpu, root: &Path, entry: &Value, spec: &ImageCase) -> image::RgbaImage {
    let assets = AssetContext { texture_dirs: vec![root.join("fixture").join(spec.fixture_dir)], archives: Vec::new(), game: spec.game };
    let nif_path = root.join(entry["fixture"].as_str().unwrap());
    let scene = load_nif_to_scene(gpu, &mut TextureCache::default(), &nif_path, &assets).unwrap();
    let (camera, radius) = framed_camera(&scene);
    let mut renderer = SceneRenderer::new(gpu);
    renderer.ensure_game_backend(gpu, spec.game);
    renderer.ensure_fbo(gpu, SIZE, SIZE);
    renderer.scene_root = Some(scene);
    match spec.setup {
        Setup::None => {}
        Setup::Wire => renderer.collision.visible = true,
        Setup::SelectedShape { shape_index, wire } => {
            renderer.collision.visible = wire;
            renderer.collision.shape = Some(CollisionShapeSelection {
                nif_id: "main".into(),
                block_id: COLLISION_BLOCK,
                body_id: Some(0),
                shape_index,
            });
        }
        Setup::Grid => {
            renderer.init_grid(radius);
            renderer.grid_visible = true;
        }
        Setup::ConnectPoints => {
            let nif = NifFile::load(&nif_path).unwrap();
            let mut display = ConnectPointDisplay::new();
            display.set_visible(true);
            let attached: [AttachedNif; 0] = [];
            display.rebuild(gpu, &[ConnectPointSource { nif_id: "main", nif: &nif, attached: &attached }], radius);
            renderer.overlays.push(Box::new(display));
        }
    }
    let lighting = LightingSetup::default();
    renderer.try_render(gpu, &camera, &lighting).unwrap();
    read_rgba(gpu, renderer.color_texture().unwrap()).unwrap()
}

#[test]
fn overlay_images_match_the_baseline() {
    let Some(root) = parity::parity_dir().map(|dir| dir.join("u2")) else {
        eprintln!("skipped overlay: MK_PARITY_DIR is not set");
        return;
    };
    let Some(gpu) = common::headless_gpu() else { return };
    let cases: Value = serde_json::from_slice(&std::fs::read(root.join("cases.json")).unwrap()).unwrap();
    let out_dir = side_by_side_dir();

    let mut failures = Vec::new();
    for spec in &IMAGE_CASES {
        let entry = cases["cases"].as_array().unwrap().iter().find(|c| c["id"] == spec.case).unwrap();
        let actual = render_image_case(&gpu, &root, entry, spec);
        let golden = root.join("img").join(spec.case).join(format!("{}.png", spec.variant));
        let actual_path = out_dir.join(format!("overlay_{}_{}_rust.png", spec.case, spec.variant));
        actual.save(&actual_path).unwrap();
        write_side_by_side(&golden, &actual, &out_dir.join(format!("overlay_{}_{}.png", spec.case, spec.variant)));
        if common::bless(&golden, &actual) {
            continue;
        }
        if OVERLAY_DELTA_CASES.contains(&spec.case) {
            let base_spec = ImageCase { variant: "default", setup: Setup::None, ..*spec };
            let base = render_image_case(&gpu, &root, entry, &base_spec);
            let golden_base = image::open(root.join("img").join(spec.case).join("default.png")).unwrap().to_rgba8();
            let golden_overlaid = image::open(&golden).unwrap().to_rgba8();
            let expected = changed_pixels(&golden_base, &golden_overlaid);
            let ours = changed_pixels(&base, &actual);
            let mismatched = expected.iter().zip(&ours).filter(|(a, b)| a != b).count();
            let fraction = mismatched as f64 / f64::from(SIZE * SIZE);
            eprintln!(
                "overlay {} [{}] (overlay delta only): golden changed {} pixels, rust {}, {} differ ({:.3}% of {:.1}% allowed)",
                spec.case,
                spec.variant,
                expected.iter().filter(|c| **c).count(),
                ours.iter().filter(|c| **c).count(),
                mismatched,
                fraction * 100.0,
                IMAGE_MAX_DIFFERING_FRACTION * 100.0
            );
            if fraction > IMAGE_MAX_DIFFERING_FRACTION {
                failures.push(format!("{} [{}]: overlay delta differs in {:.3}% of pixels", spec.case, spec.variant, fraction * 100.0));
            }
            continue;
        }
        let diff = parity::diff_png(&golden, &actual_path, IMAGE_CHANNEL_TOLERANCE).unwrap();
        let fraction = diff.differing_pixels as f64 / f64::from(SIZE * SIZE);
        eprintln!(
            "overlay {} [{}]: {} differing pixels ({:.3}% of {:.1}% allowed), max channel delta {}",
            spec.case,
            spec.variant,
            diff.differing_pixels,
            fraction * 100.0,
            IMAGE_MAX_DIFFERING_FRACTION * 100.0,
            diff.max_channel_delta
        );
        if fraction > IMAGE_MAX_DIFFERING_FRACTION {
            failures.push(format!("{} [{}]: {:.3}% differ, first at {:?}", spec.case, spec.variant, fraction * 100.0, diff.first_difference));
        }
    }
    assert!(failures.is_empty(), "image parity failed:\n{}", failures.join("\n"));
}
