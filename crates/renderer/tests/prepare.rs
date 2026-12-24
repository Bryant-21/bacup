use std::path::{Path, PathBuf};

use renderer::{AssetContext, GameId, prepare_nif_data};
use serde_json::Value;

fn game_id(name: &str) -> GameId {
    match name {
        "fo4" => GameId::Fo4,
        "fo76" => GameId::Fo76,
        "skyrimse" => GameId::SkyrimSe,
        "fo3" => GameId::Fo3,
        "fnv" => GameId::Fnv,
        "starfield" => GameId::Starfield,
        other => panic!("unknown game {other}"),
    }
}

fn read_f32(path: &Path) -> Vec<f32> {
    std::fs::read(path)
        .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
        .chunks_exact(4)
        .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect()
}

fn read_u32(path: &Path) -> Vec<u32> {
    std::fs::read(path)
        .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
        .chunks_exact(4)
        .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect()
}

fn assert_close(what: &str, actual: &[f32], expected: &[f32], tol: f32) {
    assert_eq!(actual.len(), expected.len(), "{what}: length");
    for (i, (a, e)) in actual.iter().zip(expected).enumerate() {
        assert!((a - e).abs() <= tol, "{what}[{i}]: {a} vs {e} (tol {tol})");
    }
}

fn flat<const N: usize>(rows: &[[f32; N]]) -> Vec<f32> {
    rows.iter().flatten().copied().collect()
}

fn check_float_array<const N: usize>(
    case: &str,
    block: u64,
    name: &str,
    dir: &Path,
    golden: &Value,
    actual: Option<&Vec<[f32; N]>>,
    tol: f32,
) {
    let what = format!("{case} shape {block} {name}");
    match (golden.get(name), actual) {
        (None, None) => {}
        (Some(g), Some(a)) => {
            let expected = read_f32(&dir.join(g["file"].as_str().unwrap()));
            assert_close(&what, &flat(a), &expected, tol);
        }
        (g, a) => panic!("{what}: golden present {} vs actual present {}", g.is_some(), a.is_some()),
    }
}

#[test]
fn prepared_shapes_match_tg1_goldens() {
    let root = parity::skip_unless_parity!().join("u2");
    let cases: Value = serde_json::from_slice(&std::fs::read(root.join("cases.json")).unwrap()).unwrap();
    let mut checked = 0;
    for case in cases["cases"].as_array().unwrap().iter().filter(|c| c["kind"] == "nif") {
        let id = case["id"].as_str().unwrap();
        let game = case["game"].as_str().unwrap();
        let cpu = root.join("cpu").join(id);
        let golden: Value = serde_json::from_slice(&std::fs::read(cpu.join("shapes.json")).unwrap()).unwrap();
        let assets = AssetContext { texture_dirs: vec![root.join("fixture").join(game)], archives: vec![], game: game_id(game) };
        let nif_path: PathBuf = root.join(case["fixture"].as_str().unwrap());
        let prepared = prepare_nif_data(&nif_path, &assets, id).unwrap_or_else(|e| panic!("{id}: {e}"));

        let golden_shapes = golden["shapes"].as_array().unwrap();
        let golden_ids: Vec<u32> = golden_shapes.iter().map(|s| s["block_id"].as_u64().unwrap() as u32).collect();
        assert_eq!(prepared.shapes.keys().copied().collect::<Vec<_>>(), golden_ids, "{id}: shape ids");
        assert_eq!(prepared.render_batches.as_ref().map_or(0, Vec::len), golden["render_batches"].as_u64().unwrap() as usize, "{id}: batches");

        for g in golden_shapes {
            let block = g["block_id"].as_u64().unwrap();
            let shape = &prepared.shapes[&(block as u32)];
            let sdir = cpu.join(format!("shape_{block:04}"));
            assert_eq!(shape.name, g["name"].as_str().unwrap(), "{id} {block}: name");
            assert_eq!(shape.verts.len() as u64, g["counts"]["verts"], "{id} {block}: verts");
            assert_eq!(shape.tris.len() as u64, g["counts"]["tris"], "{id} {block}: tris");
            assert_eq!(shape.uvs.len() as u64, g["counts"]["uvs"], "{id} {block}: uvs");
            let flags = &g["flags"];
            assert_eq!(shape.colors.is_some(), flags["has_colors"], "{id} {block}: has_colors");
            assert_eq!(shape.tangents.is_some(), flags["has_tangents"], "{id} {block}: has_tangents");
            assert_eq!(shape.bitangents.is_some(), flags["has_bitangents"], "{id} {block}: has_bitangents");
            assert_eq!(shape.uv2.is_some(), flags["has_uv2"], "{id} {block}: has_uv2");
            assert_eq!(shape.texture_slices.as_ref().map_or(0, Vec::len) as u64, flags["texture_slices"], "{id} {block}: slices");
            if let Some(expected) = flags["block_flags"].as_i64() {
                let actual = prepared.nif.blocks[block as usize].get_field("Flags").map(|v| v.as_i64());
                assert_eq!(actual, Some(expected), "{id} {block}: block flags");
            }
            let paths: Vec<&str> = g["external_mesh_paths"].as_array().unwrap().iter().map(|p| p.as_str().unwrap()).collect();
            assert_eq!(shape.external_mesh_paths, paths, "{id} {block}: external paths");

            let transform: Vec<f32> = g["transform_colmajor"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap() as f32).collect();
            assert_close(&format!("{id} {block} transform"), &shape.transform.to_cols_array(), &transform, 1e-4);

            let arrays = &g["arrays"];
            check_float_array(id, block, "verts", &sdir, arrays, Some(&shape.verts), 1e-4);
            check_float_array(id, block, "normals", &sdir, arrays, Some(&shape.normals), 1e-3);
            check_float_array(id, block, "uvs", &sdir, arrays, Some(&shape.uvs), 1e-4);
            check_float_array(id, block, "colors", &sdir, arrays, shape.colors.as_ref(), 1e-4);
            check_float_array(id, block, "tangents", &sdir, arrays, shape.tangents.as_ref(), 1e-3);
            check_float_array(id, block, "bitangents", &sdir, arrays, shape.bitangents.as_ref(), 1e-3);
            check_float_array(id, block, "uv2", &sdir, arrays, shape.uv2.as_ref(), 1e-4);
            let tris: Vec<u32> = shape.tris.iter().flatten().copied().collect();
            assert_eq!(tris, read_u32(&sdir.join("tris.bin")), "{id} {block}: tris exact");
            checked += 1;
        }
    }
    assert!(checked > 0, "no shapes checked");
}
