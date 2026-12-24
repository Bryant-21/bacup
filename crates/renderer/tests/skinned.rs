//! Skinned renderer. Bone palettes and bind worlds equal the golden (`cpu/skinned/palettes.json`),
//! and the shaded images stay within the tolerance of `img/skinned/*.png`.

mod common;

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use glam::{Mat3, Mat4, Vec3};
use nif_core::bone_edit::skeleton::SkeletonManager;
use nif_core::model::NifFile;
use nif_core::skinning::reference_body::extract_skin_data_from_nif;
use renderer::OrbitCamera;
use renderer::Gpu;
use renderer::skinned::{
    BoneDelta, DEPTH_FORMAT, DrawParams, SegmentSubmesh, SkinnedMesh, SkinnedRenderer, attach_nif_bind_worlds,
    compute_bone_matrices,
};
use serde_json::Value;
use wgpu::util::DeviceExt;

const SIZE: u32 = 256;
const COLOR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
const CLEAR: wgpu::Color = wgpu::Color { r: 0.2, g: 0.2, b: 0.25, a: 1.0 };
const IMAGE_CHANNEL_TOLERANCE: u8 = 8;
const IMAGE_MAX_DIFFERING_FRACTION: f64 = 0.005;

struct Fixture {
    nif: PathBuf,
    golden: Value,
    img_dir: PathBuf,
}

fn fixture() -> Option<Fixture> {
    let Some(root) = parity::parity_dir().map(|dir| dir.join("u2")) else {
        eprintln!("skipped skinned: MK_PARITY_DIR is not set");
        return None;
    };
    let nif = root.join("fixture/fo4/meshes/armor/armyfatigues/armyhelmetf.nif");
    let golden: Value = serde_json::from_slice(&std::fs::read(root.join("cpu/skinned/palettes.json")).unwrap()).unwrap();
    Some(Fixture { nif, golden, img_dir: root.join("img/skinned") })
}

fn load_mesh(gpu: &Gpu, nif: &Path) -> SkinnedMesh {
    let file = NifFile::load(nif).unwrap();
    let skin = extract_skin_data_from_nif(&file, "armyhelmetf").unwrap();
    SkinnedMesh::from_skin_data(gpu, &skin, None).expect("skinned mesh")
}

fn synthetic_skeleton(names: &[&str], parents: &[i32]) -> SkeletonManager {
    let n = names.len();
    let translations = (0..n).map(|i| [0.1 * i as f64, 0.05 * (i % 3) as f64, 0.02 * i as f64]).collect();
    let rotations = (0..n)
        .map(|i| {
            let q = [0.05 * (i % 4) as f64, 0.03 * (i % 5) as f64, 0.02 * i as f64, 1.0];
            let len = q.iter().map(|c| c * c).sum::<f64>().sqrt();
            q.map(|c| c / len)
        })
        .collect();
    SkeletonManager::new(
        names.iter().map(|n| n.to_string()).collect(),
        parents.to_vec(),
        translations,
        rotations,
        vec![[1.0; 3]; n],
    )
}

fn rot_z(angle: f64) -> [[f64; 3]; 3] {
    let (s, c) = angle.sin_cos();
    [[c, -s, 0.0], [s, c, 0.0], [0.0, 0.0, 1.0]]
}

fn mul3(a: &[[f64; 3]; 3], b: &[[f64; 3]; 3]) -> [[f64; 3]; 3] {
    std::array::from_fn(|r| std::array::from_fn(|c| (0..3).map(|k| a[r][k] * b[k][c]).sum()))
}

type AnimData = (HashMap<String, [f64; 3]>, HashMap<String, [[f64; 3]; 3]>);

fn anim_data(skeleton: &SkeletonManager, skip_every_third: bool) -> AnimData {
    let (mut positions, mut rotations) = (HashMap::new(), HashMap::new());
    for (i, name) in skeleton.bone_names.iter().enumerate() {
        if skip_every_third && i % 3 == 2 {
            continue;
        }
        let (t, r) = skeleton.get_bone_world_transform(name).unwrap();
        let offset = (1 + i % 2) as f64;
        positions.insert(name.clone(), [t[0] + 0.5 * offset, t[1] + 0.2 * offset, t[2] - 0.1 * offset]);
        rotations.insert(name.clone(), mul3(&rot_z(0.3 * (1 + i % 3) as f64), &r));
    }
    (positions, rotations)
}

fn assert_close(what: &str, actual: f64, expected: f64) {
    let tol = 1e-4 + 1e-6 * expected.abs();
    assert!((actual - expected).abs() <= tol, "{what}: {actual} vs {expected} (tol {tol})");
}

fn rows(value: &Value) -> Vec<Vec<f64>> {
    value.as_array().unwrap().iter().map(|r| r.as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect()).collect()
}

fn assert_palette(case: &str, actual: &[Mat4], expected: &Value) {
    let expected = expected.as_array().unwrap();
    assert_eq!(actual.len(), expected.len(), "{case}: bone count");
    for (i, (m, e)) in actual.iter().zip(expected).enumerate() {
        let cols = m.to_cols_array_2d();
        for (r, row) in rows(e).iter().enumerate() {
            for (c, want) in row.iter().enumerate() {
                assert_close(&format!("{case} bone {i} [{r}][{c}]"), f64::from(cols[c][r]), *want);
            }
        }
    }
}

fn names(value: &Value) -> Vec<String> {
    value.as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_owned()).collect()
}

#[test]
fn bone_palettes_equal_the_baseline() {
    let Some(fx) = fixture() else { return };
    let Some(gpu) = common::headless_gpu() else { return };
    let g = &fx.golden;
    let mut mesh = load_mesh(&gpu, &fx.nif);

    assert_eq!(mesh.bone_names, names(&g["bone_names"]));
    assert_eq!(u64::from(mesh.index_count), g["index_count"].as_u64().unwrap());
    assert_eq!(u64::from(mesh.vertex_count), g["vertex_count"].as_u64().unwrap());
    for (i, (m, e)) in mesh.inv_bind_transforms.iter().zip(g["inv_bind"].as_array().unwrap()).enumerate() {
        for (r, row) in rows(e).iter().enumerate() {
            for (c, want) in row.iter().enumerate() {
                assert_close(&format!("inv_bind {i}[{r}][{c}]"), f64::from(m[r][c]), *want);
            }
        }
    }

    let skel_names = names(&g["skeleton_bones"]);
    let skeleton = synthetic_skeleton(&skel_names.iter().map(String::as_str).collect::<Vec<_>>(), &[-1, 0, 1]);
    let sparse_names = names(&g["sparse_bones"]);
    let sparse = synthetic_skeleton(&sparse_names.iter().map(String::as_str).collect::<Vec<_>>(), &[-1, 0]);
    let (anim_pos, anim_rot) = anim_data(&skeleton, true);
    let (sparse_pos, sparse_rot) = anim_data(&sparse, false);
    let palettes = &g["palettes"];

    assert_palette("no_bind_rest", &compute_bone_matrices(&skeleton, &mesh, None, None, None), &palettes["no_bind_rest"]);
    assert_palette(
        "no_bind_anim",
        &compute_bone_matrices(&skeleton, &mesh, None, Some(&anim_pos), Some(&anim_rot)),
        &palettes["no_bind_anim"],
    );

    attach_nif_bind_worlds(&fx.nif, std::slice::from_mut(&mut mesh)).unwrap();
    let golden_worlds = g["bind_worlds"].as_object().unwrap();
    assert_eq!(mesh.bind_world_transforms.len(), golden_worlds.len());
    for (name, expected) in golden_worlds {
        let cols = mesh.bind_world_transforms[name].to_cols_array_2d();
        for (r, row) in rows(expected).iter().enumerate() {
            for (c, want) in row.iter().enumerate() {
                assert_close(&format!("bind world {name}[{r}][{c}]"), cols[c][r], *want);
            }
        }
    }

    let deltas = HashMap::from([
        (skel_names[1].clone(), BoneDelta { translation: [0.3, -0.2, 0.1], rotation: [0.0, 0.0, 0.2f64.sin(), 0.2f64.cos()] }),
        (skel_names[2].clone(), BoneDelta { translation: [0.1, 0.0, 0.0], rotation: [0.0, 0.0, 0.0, 1.0] }),
    ]);
    let unrelated = HashMap::from([("Other".to_owned(), [1.0, 2.0, 3.0])]);
    let cases: Vec<(&str, Vec<Mat4>)> = vec![
        ("bind_rest", compute_bone_matrices(&skeleton, &mesh, None, None, None)),
        ("bind_anim", compute_bone_matrices(&skeleton, &mesh, None, Some(&anim_pos), Some(&anim_rot))),
        ("bind_anim_deltas", compute_bone_matrices(&skeleton, &mesh, Some(&deltas), Some(&anim_pos), Some(&anim_rot))),
        ("bind_rest_deltas", compute_bone_matrices(&skeleton, &mesh, Some(&deltas), None, None)),
        ("bind_anim_no_rotations", compute_bone_matrices(&skeleton, &mesh, None, Some(&anim_pos), None)),
        ("bind_sparse_rest", compute_bone_matrices(&sparse, &mesh, None, None, None)),
        ("bind_sparse_anim", compute_bone_matrices(&sparse, &mesh, None, Some(&sparse_pos), Some(&sparse_rot))),
        ("bind_unrelated_anim", compute_bone_matrices(&skeleton, &mesh, None, Some(&unrelated), None)),
    ];
    for (case, matrices) in &cases {
        assert_palette(case, matrices, &palettes[case]);
    }
}

fn side_by_side_dir() -> PathBuf {
    let target = std::env::var_os("CARGO_TARGET_DIR")
        .map_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target"), PathBuf::from);
    let dir = target.join("side_by_side");
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn read_back(gpu: &Gpu, texture: &wgpu::Texture) -> image::RgbaImage {
    let buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("skinned readback"),
        size: u64::from(SIZE * SIZE * 4),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(SIZE * 4), rows_per_image: Some(SIZE) },
        },
        wgpu::Extent3d { width: SIZE, height: SIZE, depth_or_array_layers: 1 },
    );
    gpu.queue.submit([encoder.finish()]);
    buffer.slice(..).map_async(wgpu::MapMode::Read, |r| r.unwrap());
    gpu.device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    let data = buffer.slice(..).get_mapped_range().unwrap().to_vec();
    image::RgbaImage::from_raw(SIZE, SIZE, data).unwrap()
}

struct Target {
    color: wgpu::Texture,
    color_view: wgpu::TextureView,
    depth_view: wgpu::TextureView,
}

fn target(gpu: &Gpu) -> Target {
    let make = |format, usage| {
        gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("skinned target"),
            size: wgpu::Extent3d { width: SIZE, height: SIZE, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage,
            view_formats: &[],
        })
    };
    let color = make(COLOR_FORMAT, wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC);
    let depth = make(DEPTH_FORMAT, wgpu::TextureUsages::RENDER_ATTACHMENT);
    Target { color_view: color.create_view(&Default::default()), depth_view: depth.create_view(&Default::default()), color }
}

fn draw(gpu: &Gpu, target: &Target, record: impl FnOnce(&mut wgpu::RenderPass<'_>)) -> image::RgbaImage {
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("skinned test"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &target.color_view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Clear(CLEAR), store: wgpu::StoreOp::Store },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &target.depth_view,
                depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Store }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        record(&mut pass);
    }
    gpu.queue.submit([encoder.finish()]);
    read_back(gpu, &target.color)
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

#[test]
fn skinned_images_match_the_baseline() {
    let Some(fx) = fixture() else { return };
    let Some(gpu) = common::headless_gpu() else { return };
    let g = &fx.golden;
    let mut mesh = load_mesh(&gpu, &fx.nif);
    attach_nif_bind_worlds(&fx.nif, std::slice::from_mut(&mut mesh)).unwrap();
    mesh.segment_submeshes = g["submeshes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| SegmentSubmesh {
            segment_id: s["segment_id"].as_i64().unwrap() as i32,
            start_index: s["start_index"].as_u64().unwrap() as u32,
            tri_count: s["tri_count"].as_u64().unwrap() as u32,
            color: std::array::from_fn(|i| s["color"][i].as_f64().unwrap() as f32),
        })
        .collect();

    let skel_names = names(&g["skeleton_bones"]);
    let skeleton = synthetic_skeleton(&skel_names.iter().map(String::as_str).collect::<Vec<_>>(), &[-1, 0, 1]);
    let (anim_pos, anim_rot) = anim_data(&skeleton, true);
    let rest = compute_bone_matrices(&skeleton, &mesh, None, None, None);
    let posed = compute_bone_matrices(&skeleton, &mesh, None, Some(&anim_pos), Some(&anim_rot));

    let cam = &g["camera"];
    let mut camera = OrbitCamera::default();
    camera.azimuth = cam["azimuth"].as_f64().unwrap() as f32;
    camera.elevation = cam["elevation"].as_f64().unwrap() as f32;
    camera.frame_on_bounds(
        Vec3::new(cam["center"][0].as_f64().unwrap() as f32, cam["center"][1].as_f64().unwrap() as f32, cam["center"][2].as_f64().unwrap() as f32),
        cam["radius"].as_f64().unwrap() as f32,
    );
    let mvp = camera.projection_matrix(1.0) * camera.view_matrix();
    let heavy = g["heavy_bone"].as_i64().unwrap() as i32;

    let renderer = SkinnedRenderer::new(&gpu, COLOR_FORMAT).expect("skinned pipeline");
    let target = target(&gpu);
    fn base(mvp: Mat4, bones: &[Mat4]) -> DrawParams<'_> {
        DrawParams { mvp, normal_matrix: Mat3::IDENTITY, bone_matrices: bones, ..Default::default() }
    }

    type Variant<'a> = (&'a str, Box<dyn Fn(&mut wgpu::RenderPass<'_>) + 'a>);
    let (r, p, m, gpu_ref, renderer_ref) = (&rest, &posed, &mesh, &gpu, &renderer);
    let variants: Vec<Variant> = vec![
        ("normal_rest", Box::new(move |pass| renderer_ref.render(gpu_ref, pass, m, &base(mvp, r)))),
        ("normal_posed", Box::new(move |pass| renderer_ref.render(gpu_ref, pass, m, &base(mvp, p)))),
        ("weight_total", Box::new(move |pass| renderer_ref.render(gpu_ref, pass, m, &DrawParams { weight_mode: true, ..base(mvp, r) }))),
        (
            "weight_bone",
            Box::new(move |pass| renderer_ref.render(gpu_ref, pass, m, &DrawParams { weight_mode: true, selected_bone_index: heavy, ..base(mvp, r) })),
        ),
        (
            "weight_bone_posed",
            Box::new(move |pass| renderer_ref.render(gpu_ref, pass, m, &DrawParams { weight_mode: true, selected_bone_index: heavy, ..base(mvp, p) })),
        ),
        ("segment_vertex", Box::new(move |pass| renderer_ref.render(gpu_ref, pass, m, &DrawParams { segment_mode: true, ..base(mvp, r) }))),
        ("vertex_color", Box::new(move |pass| renderer_ref.render(gpu_ref, pass, m, &DrawParams { vertex_color_mode: true, ..base(mvp, r) }))),
        ("alpha_half", Box::new(move |pass| renderer_ref.render(gpu_ref, pass, m, &DrawParams { alpha: 0.5, ..base(mvp, r) }))),
        ("submeshes", Box::new(move |pass| renderer_ref.render_submeshes(gpu_ref, pass, m, &base(mvp, p), -1, 0.25))),
        ("submeshes_dim", Box::new(move |pass| renderer_ref.render_submeshes(gpu_ref, pass, m, &base(mvp, p), 1, 0.25))),
    ];

    let out_dir = side_by_side_dir();
    let mut failures = Vec::new();
    for (name, record) in &variants {
        let actual = draw(&gpu, &target, |pass| record(pass));
        let golden = fx.img_dir.join(format!("{name}.png"));
        let actual_path = out_dir.join(format!("skinned_{name}_rust.png"));
        actual.save(&actual_path).unwrap();
        write_side_by_side(&golden, &actual, &out_dir.join(format!("skinned_{name}.png")));
        let diff = parity::diff_png(&golden, &actual_path, IMAGE_CHANNEL_TOLERANCE).unwrap();
        let fraction = diff.differing_pixels as f64 / f64::from(SIZE * SIZE);
        eprintln!("skinned {name}: {} differing pixels ({:.3}%), max channel delta {}", diff.differing_pixels, fraction * 100.0, diff.max_channel_delta);
        if fraction > IMAGE_MAX_DIFFERING_FRACTION {
            failures.push(format!("{name}: {:.3}% differ, first at {:?}", fraction * 100.0, diff.first_difference));
        }
    }
    assert!(failures.is_empty(), "image parity failed:\n{}", failures.join("\n"));
}

#[test]
fn diffuse_texture_is_sampled_in_normal_mode() {
    let Some(fx) = fixture() else { return };
    let Some(gpu) = common::headless_gpu() else { return };
    let mut mesh = load_mesh(&gpu, &fx.nif);
    let red = gpu.device.create_texture_with_data(
        &gpu.queue,
        &wgpu::TextureDescriptor {
            label: Some("red"),
            size: wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        },
        wgpu::util::TextureDataOrder::LayerMajor,
        &[255, 0, 0, 255],
    );
    mesh.diffuse = Some(red.create_view(&Default::default()));
    let mut camera = OrbitCamera::default();
    camera.frame_on_bounds(Vec3::new(0.0, 0.0, 6.0), 16.0);
    let mvp = camera.projection_matrix(1.0) * camera.view_matrix();
    let renderer = SkinnedRenderer::new(&gpu, COLOR_FORMAT).unwrap();
    let image = draw(&gpu, &target(&gpu), |pass| {
        renderer.render(&gpu, pass, &mesh, &DrawParams { mvp, ..Default::default() });
    });
    let red_pixels = image.pixels().filter(|p| p.0[0] > p.0[1].saturating_add(40) && p.0[0] > p.0[2].saturating_add(40)).count();
    assert!(red_pixels > 500, "textured mesh should draw red pixels, got {red_pixels}");
}
