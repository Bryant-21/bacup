use std::path::{Path, PathBuf};

use glam::Mat4;
use renderer::backend::sf_scene::load::{MAX_LAYERS, MatDef, SfScene, TexKind};
use serde_json::Value;

mod common;

const NIF: &str = "starfield/meshes/architecture/catwalks/industrial/addons/catindaddon_sidecover01.nif";
const TOL: f32 = 1e-4;

struct Fixture {
    scene_json: Value,
    dir: PathBuf,
    nif: PathBuf,
    extracted: PathBuf,
}

fn fixture() -> Option<Fixture> {
    let Some(root) = parity::parity_dir() else {
        eprintln!("skipped: MK_PARITY_DIR is not set");
        return None;
    };
    let root = root.join("u2");
    let dir = root.join("cpu/sf_scene_load");
    let scene_json = serde_json::from_slice(&std::fs::read(dir.join("scene.json")).unwrap()).unwrap();
    Some(Fixture { scene_json, dir, nif: root.join("fixture").join(NIF), extracted: root.join("fixture/starfield") })
}

fn floats(v: &Value) -> Vec<f32> {
    v.as_array().unwrap().iter().map(|x| x.as_f64().unwrap() as f32).collect()
}

fn read_bin<T>(path: &Path, from: impl Fn(&[u8]) -> T) -> Vec<T> {
    std::fs::read(path).unwrap_or_else(|e| panic!("{}: {e}", path.display())).chunks_exact(4).map(from).collect()
}

fn assert_close(what: &str, actual: &[f32], expected: &[f32]) {
    assert_eq!(actual.len(), expected.len(), "{what}: length");
    for (i, (a, e)) in actual.iter().zip(expected).enumerate() {
        assert!((a - e).abs() <= TOL, "{what}[{i}]: {a} vs {e}");
    }
}

/// The golden lists only a `.mat`'s own `Summary`; SFScene also resolves parent materials, so every path the
/// golden lists must still be there, and inherited ones may be added.
fn assert_mat(what: &str, mat: &MatDef, g: &Value) {
    assert!(mat.filename.eq_ignore_ascii_case(g["filename"].as_str().unwrap()), "{what} filename");
    let layers = g["layers"].as_array().unwrap();
    assert!(mat.layers.len() >= layers.len().min(MAX_LAYERS), "{what} layer count");
    for (i, (l, gl)) in mat.layers.iter().zip(layers).enumerate() {
        for (kind, key) in [
            (TexKind::Albedo, "albedo_path"),
            (TexKind::Normal, "normal_path"),
            (TexKind::Roughness, "rough_path"),
            (TexKind::Metalness, "metal_path"),
            (TexKind::Ao, "ao_path"),
            (TexKind::Opacity, "opacity_path"),
            (TexKind::Emissive, "emissive_path"),
        ] {
            let want = gl[key].as_str().unwrap();
            if !want.is_empty() {
                assert!(l.texture(kind).path.eq_ignore_ascii_case(want), "{what} L{i} {key}");
            }
        }
    }
}

fn assert_tex(what: &str, scene: &SfScene, key: &Option<String>, golden: &Value) {
    let actual = key.as_ref().map(|k| {
        let rel = scene.texture_paths[k].strip_prefix(&scene.extracted_dir).unwrap();
        rel.to_string_lossy().replace('\\', "/").to_lowercase()
    });
    assert_eq!(actual, golden.as_str().map(str::to_lowercase), "{what}");
}

fn check_scene(what: &str, scene: &SfScene, g: &Value, dir: &Path) {
    let meshes = g["meshes"].as_array().unwrap();
    assert_eq!(scene.meshes.len(), meshes.len(), "{what} mesh count");
    assert_close(&format!("{what} bbox_min"), &scene.bbox_min.to_array(), &floats(&g["bbox_min"]));
    assert_close(&format!("{what} bbox_max"), &scene.bbox_max.to_array(), &floats(&g["bbox_max"]));
    let (center, radius) = scene.bounds();
    assert_close(&format!("{what} center"), &center.to_array(), &floats(&g["bounds_center"]));
    assert_close(&format!("{what} radius"), &[radius], &[g["bounds_radius"].as_f64().unwrap() as f32]);
    for (i, (mesh, gm)) in scene.meshes.iter().zip(meshes).enumerate() {
        let tag = format!("{what} mesh {i}");
        assert_eq!(mesh.name, gm["name"].as_str().unwrap(), "{tag} name");
        assert_eq!(mesh.visible, gm["visible"].as_bool().unwrap(), "{tag} visible");
        assert_eq!(mesh.vertices.len() as u64, gm["num_verts"].as_u64().unwrap(), "{tag} num_verts");
        assert_close(&format!("{tag} model"), &mesh.model.to_cols_array(), &floats(&gm["model_colmajor"]));
        assert_mat(&tag, &mesh.mat, &gm["mat"]);

        let mdir = dir.join(format!("mesh_{i:04}"));
        let expected = read_bin(&mdir.join("vertices.bin"), |c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]));
        let actual: Vec<f32> = bytemuck::cast_slice::<_, f32>(&mesh.vertices).to_vec();
        assert_close(&format!("{tag} vertices"), &actual, &expected);
        let tris = read_bin(&mdir.join("tris.bin"), |c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]));
        let actual_tris: Vec<u32> = mesh.triangles.iter().flatten().copied().collect();
        assert_eq!(actual_tris, tris, "{tag} tris");

        let layers = gm["layer_texs"].as_array().unwrap();
        for (l, (slot, gl)) in mesh.layer_texs.iter().zip(layers).enumerate() {
            for (kind, name) in [
                (TexKind::Albedo, "albedo"),
                (TexKind::Normal, "normal"),
                (TexKind::Roughness, "rough"),
                (TexKind::Metalness, "metal"),
                (TexKind::Ao, "ao"),
                (TexKind::Opacity, "opacity"),
            ] {
                if !gl[name].is_null() {
                    assert_tex(&format!("{tag} L{l} {name}"), scene, &slot[kind as usize], &gl[name]);
                }
            }
        }
        // Mask i composited layer i + 1.
        for (b, gb) in gm["blender_masks"].as_array().unwrap().iter().enumerate() {
            if !gb.is_null() && b + 1 < MAX_LAYERS {
                assert_tex(&format!("{tag} mask {b}"), scene, &mesh.blender_masks[b + 1], gb);
            }
        }
    }
}

#[test]
fn sf_scene_load_matches_baseline() {
    let Some(f) = fixture() else { return };
    let scene = SfScene::load(&f.nif, &f.extracted).unwrap();
    assert!(!scene.meshes.is_empty());
    check_scene("base", &scene, &f.scene_json["base"], &f.dir);
}

#[test]
fn sf_scene_attached_nif_matches_baseline() {
    let Some(f) = fixture() else { return };
    let mut scene = SfScene::load(&f.nif, &f.extracted).unwrap();
    let attach = &f.scene_json["attach"];
    let parent = Mat4::from_cols_array(&floats(&attach["parent_colmajor"]).try_into().unwrap());
    let added = scene.add_attached_nif(&f.nif, parent);
    assert_eq!(added.start, attach["first_new_index"].as_u64().unwrap() as usize);
    assert_eq!(added.len() as u64, attach["added"].as_u64().unwrap());
    check_scene("attach", &scene, &attach["scene"], &f.dir);

    let missing = scene.add_attached_nif(&f.nif.with_file_name("nope.nif"), parent);
    assert_eq!(missing.len() as u64, f.scene_json["attach_missing_added"].as_u64().unwrap());
}

#[test]
fn sf_scene_textures_upload_what_decodes() {
    let Some(f) = fixture() else { return };
    let Some(gpu) = common::headless_gpu() else { return };
    let mut scene = SfScene::load(&f.nif, &f.extracted).unwrap();
    scene.upload_textures(&gpu);
    assert!(!scene.texture_paths.is_empty());
    for (key, path) in &scene.texture_paths {
        assert_eq!(scene.textures.contains_key(key), renderer::texture::decode_texture(path).is_some(), "{key}");
    }
}
