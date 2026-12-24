//! Particle quads. Packing equals the recorded vertices (bit for bit, on the batches in
//! `img/particles/batches.json`), and the four particle renders are within the
//! image tolerance. Side-by-sides go to `target/side_by_side/`.

mod common;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use glam::Vec3;
use renderer::particles::{ParticleDrawBatch, pack_particle_vertices};
use renderer::scene::SceneNode;
use renderer::texture::{DecodedTexture, upload_decoded};
use renderer::{AssetContext, GameId, Gpu, LightingSetup, OrbitCamera, SceneRenderer, TextureCache, load_nif_to_scene, read_rgba};
use serde_json::Value;

const SIZE: u32 = 512;
const IMAGE_CHANNEL_TOLERANCE: u8 = 8;
const IMAGE_MAX_DIFFERING_FRACTION: f64 = 0.005;

fn floats<const N: usize>(value: &Value) -> [f32; N] {
    let mut out = [0.0; N];
    for (slot, v) in out.iter_mut().zip(value.as_array().unwrap()) {
        *slot = v.as_f64().unwrap() as f32;
    }
    out
}

fn column<const N: usize>(value: &Value) -> Vec<[f32; N]> {
    value.as_array().unwrap().iter().map(floats::<N>).collect()
}

fn texture(gpu: &Gpu, value: &Value) -> Option<Arc<renderer::texture::Texture2d>> {
    let entry = value.as_object()?;
    let rgba = entry["rgba"].as_array().unwrap().iter().map(|b| b.as_u64().unwrap() as u8).collect();
    let decoded = DecodedTexture { width: entry["width"].as_u64().unwrap() as u32, height: entry["height"].as_u64().unwrap() as u32, rgba };
    Some(upload_decoded(gpu, &decoded, false))
}

fn batch(gpu: &Gpu, spec: &Value) -> ParticleDrawBatch {
    ParticleDrawBatch {
        nif_id: "main".into(),
        system_block_id: spec["system_block_id"].as_i64().unwrap() as i32,
        positions: column::<3>(&spec["positions"]),
        colors: column::<4>(&spec["colors"]),
        sizes: spec["sizes"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap() as f32).collect(),
        rotations: spec["rotations"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap() as f32).collect(),
        atlas_indices: spec["atlas_indices"].as_array().unwrap().iter().map(|v| v.as_i64().unwrap() as i32).collect(),
        atlas_offsets: column::<4>(&spec["atlas_offsets"]),
        texture: texture(gpu, &spec["texture"]),
        greyscale_texture: texture(gpu, &spec["greyscale_texture"]),
        greyscale_color: spec["greyscale_color"].as_bool().unwrap_or(false),
        greyscale_alpha: spec["greyscale_alpha"].as_bool().unwrap_or(false),
    }
}

fn golden_root() -> Option<PathBuf> {
    let root = parity::parity_dir().map(|dir| dir.join("u2"));
    if root.is_none() {
        eprintln!("skipped particles: MK_PARITY_DIR is not set");
    }
    root
}

fn read_f32(path: &Path) -> Vec<u32> {
    std::fs::read(path).unwrap().chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect()
}

fn batches_json(root: &Path) -> Value {
    serde_json::from_slice(&std::fs::read(root.join("img/particles/batches.json")).unwrap()).unwrap()
}

#[test]
fn packing_equals_the_baseline() {
    let Some(root) = golden_root() else { return };
    let Some(gpu) = common::headless_gpu() else { return };
    let dir = root.join("img/particles");
    let mut checked = 0;
    for variant in batches_json(&root)["variants"].as_array().unwrap() {
        let name = variant["name"].as_str().unwrap();
        for (index, spec) in variant["batches"].as_array().unwrap().iter().enumerate() {
            let (vertices, indices) = pack_particle_vertices(&batch(&gpu, spec));
            let vertex_bits: Vec<u32> = vertices.iter().map(|f| f.to_bits()).collect();
            assert_eq!(vertex_bits, read_f32(&dir.join(format!("{name}_{index}.vertices.bin"))), "{name} batch {index} vertices");
            assert_eq!(indices, read_f32(&dir.join(format!("{name}_{index}.indices.bin"))), "{name} batch {index} indices");
            checked += 1;
        }
    }
    assert_eq!(checked, 5);
}

fn one_particle(atlas_index: i32, atlas_offsets: Vec<[f32; 4]>) -> ParticleDrawBatch {
    ParticleDrawBatch {
        positions: vec![[1.0, 2.0, 3.0]],
        colors: vec![[1.0, 0.5, 0.25, 0.75]],
        sizes: vec![2.0],
        rotations: vec![0.0],
        atlas_indices: vec![atlas_index],
        atlas_offsets,
        ..Default::default()
    }
}

#[test]
fn each_particle_becomes_four_vertices_and_six_indices() {
    let (vertices, indices) = pack_particle_vertices(&one_particle(0, vec![[0.0, 1.0, 0.0, 1.0]]));
    assert_eq!(vertices.len(), 4 * 13);
    assert_eq!(indices, [0, 1, 2, 0, 2, 3]);
    assert_eq!(vertices[0..3], [1.0, 2.0, 3.0]);
    assert_eq!(vertices[7..11], [1.0, 0.5, 0.25, 0.75]);

    let mut two = one_particle(0, vec![[0.0, 1.0, 0.0, 1.0]]);
    two.positions.push([4.0, 5.0, 6.0]);
    two.colors.push([0.25, 0.5, 1.0, 0.5]);
    two.sizes.push(3.0);
    two.rotations.push(0.5);
    two.atlas_indices.push(0);
    let (vertices, indices) = pack_particle_vertices(&two);
    assert_eq!(vertices.len(), 8 * 13);
    assert_eq!(indices, [0, 1, 2, 0, 2, 3, 4, 5, 6, 4, 6, 7]);
    assert_eq!(vertices[4 * 13..4 * 13 + 3], [4.0, 5.0, 6.0]);
}

#[test]
fn atlas_cells_select_uvs_and_wrap() {
    let atlas = vec![[0.0, 0.25, 0.0, 0.5], [0.5, 0.75, 0.25, 0.75]];
    let uvs = |index| {
        let (vertices, _) = pack_particle_vertices(&one_particle(index, atlas.clone()));
        (0..4).map(|v| [vertices[v * 13 + 5], vertices[v * 13 + 6]]).collect::<Vec<_>>()
    };
    let second = vec![[0.5, 0.75], [0.75, 0.75], [0.75, 0.25], [0.5, 0.25]];
    assert_eq!(uvs(1), second);
    assert_eq!(uvs(3), second, "an out-of-range index wraps around the atlas");
    assert_eq!(uvs(0), vec![[0.0, 0.5], [0.25, 0.5], [0.25, 0.0], [0.0, 0.0]]);
}

#[test]
fn update_batches_keys_by_system_and_drops_empty_batches() {
    let Some(gpu) = common::headless_gpu() else { return };
    let mut renderer = SceneRenderer::new(&gpu);
    let full = one_particle(0, vec![[0.0, 1.0, 0.0, 1.0]]);
    let empty = ParticleDrawBatch { system_block_id: 9, atlas_offsets: vec![[0.0, 1.0, 0.0, 1.0]], ..Default::default() };
    renderer.particles().update_batches(&gpu, std::slice::from_ref(&empty));
    assert!(renderer.particles().is_empty());
    renderer.particles().update_batches(&gpu, &[full.clone(), full.clone(), empty]);
    assert!(!renderer.particles().is_empty());
    renderer.particles().clear();
    assert!(renderer.particles().is_empty());
}

fn side_by_side_dir() -> PathBuf {
    let target = std::env::var_os("CARGO_TARGET_DIR")
        .map_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target"), PathBuf::from);
    let dir = target.join("side_by_side");
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// golden | rust | |diff| x 4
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

fn framed_camera(root: Option<&SceneNode>) -> OrbitCamera {
    let (mut lo, mut hi) = (Vec3::splat(1e30), Vec3::splat(-1e30));
    if let Some(root) = root {
        scene_bounds(root, &mut lo, &mut hi);
    }
    if lo.x > hi.x {
        (lo, hi) = (Vec3::splat(-0.5), Vec3::splat(0.5));
    }
    let mut camera = OrbitCamera::default();
    camera.azimuth = 35.0;
    camera.elevation = 20.0;
    camera.frame_on_bounds((lo + hi) * 0.5, ((hi - lo).length() * 0.5).max(1e-3));
    camera
}

#[test]
fn particle_images_match_the_baseline() {
    let Some(root) = golden_root() else { return };
    let Some(gpu) = common::headless_gpu() else { return };
    let cases: Value = serde_json::from_slice(&std::fs::read(root.join("cases.json")).unwrap()).unwrap();
    let assets = AssetContext { texture_dirs: vec![root.join("fixture/fo4")], archives: Vec::new(), game: GameId::Fo4 };
    let out_dir = side_by_side_dir();
    let lighting = LightingSetup::default();

    let mut failures = Vec::new();
    for variant in batches_json(&root)["variants"].as_array().unwrap() {
        let name = variant["name"].as_str().unwrap();
        let scene = variant["scene"].as_str().map(|case| {
            let entry = cases["cases"].as_array().unwrap().iter().find(|c| c["id"] == case).unwrap();
            let nif = root.join(entry["fixture"].as_str().unwrap());
            load_nif_to_scene(&gpu, &mut TextureCache::default(), &nif, &assets).unwrap()
        });
        let camera = framed_camera(scene.as_ref());
        let mut renderer = SceneRenderer::new(&gpu);
        renderer.ensure_game_backend(&gpu, assets.game);
        renderer.ensure_fbo(&gpu, SIZE, SIZE);
        renderer.scene_root = scene;
        let batches: Vec<_> = variant["batches"].as_array().unwrap().iter().map(|spec| batch(&gpu, spec)).collect();
        renderer.particles().update_batches(&gpu, &batches);
        renderer.try_render(&gpu, &camera, &lighting).unwrap();
        let actual = read_rgba(&gpu, renderer.color_texture().unwrap()).unwrap();

        let golden = root.join("img/particles").join(format!("{name}.png"));
        let actual_path = out_dir.join(format!("particles_{name}_rust.png"));
        actual.save(&actual_path).unwrap();
        write_side_by_side(&golden, &actual, &out_dir.join(format!("particles_{name}.png")));
        if common::bless(&golden, &actual) {
            continue;
        }
        let diff = parity::diff_png(&golden, &actual_path, IMAGE_CHANNEL_TOLERANCE).unwrap();
        let fraction = diff.differing_pixels as f64 / f64::from(SIZE * SIZE);
        eprintln!(
            "particles [{name}]: {} differing pixels ({:.3}% of {:.1}% allowed), max channel delta {}",
            diff.differing_pixels,
            fraction * 100.0,
            IMAGE_MAX_DIFFERING_FRACTION * 100.0,
            diff.max_channel_delta
        );
        if fraction > IMAGE_MAX_DIFFERING_FRACTION {
            failures.push(format!("{name}: {:.3}% differ, first at {:?}", fraction * 100.0, diff.first_difference));
        }
    }
    assert!(failures.is_empty(), "particle image parity failed:\n{}", failures.join("\n"));
}
