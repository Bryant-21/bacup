use std::path::Path;

use nif_core::model::NifFile;
use renderer::nif::collision::{CollisionOverlay, extract_collision_overlay};
use serde_json::Value;

fn havok_scale(game: &str) -> f64 {
    match game {
        "starfield" => 1.0,
        "fnv" | "skyrimse" => 6.999125,
        _ => 69.99125,
    }
}

fn read_f32(path: &Path) -> Vec<f32> {
    std::fs::read(path)
        .unwrap()
        .chunks_exact(4)
        .map(|c| f32::from_le_bytes(c.try_into().unwrap()))
        .collect()
}

fn read_u32(path: &Path) -> Vec<u32> {
    std::fs::read(path)
        .unwrap()
        .chunks_exact(4)
        .map(|c| u32::from_le_bytes(c.try_into().unwrap()))
        .collect()
}

fn assert_points(label: &str, actual: &[[f32; 3]], golden: &Path) {
    let expected = read_f32(golden);
    assert_eq!(actual.len() * 3, expected.len(), "{label}: point count");
    for (i, (a, e)) in actual.iter().flatten().zip(&expected).enumerate() {
        assert!((a - e).abs() <= 1e-4, "{label}: component {i}: {a} vs {e}");
    }
}

fn check_overlay(label: &str, overlay: &CollisionOverlay, entry: &Value, dir: &Path) {
    let color: Vec<f32> = entry["color"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap() as f32).collect();
    assert_eq!(overlay.color.to_vec(), color, "{label}: colour");
    assert_points(&format!("{label} lines"), &overlay.positions, &dir.join(entry["positions"]["file"].as_str().unwrap()));
    let shapes = entry["shapes"].as_array().unwrap();
    assert_eq!(overlay.shapes.len(), shapes.len(), "{label}: shape count");
    for (i, (shape, golden)) in overlay.shapes.iter().zip(shapes).enumerate() {
        let label = format!("{label} shape {i}");
        assert_eq!(shape.source_block_id as u64, golden["source_block_id"].as_u64().unwrap(), "{label}: source block");
        assert_eq!(shape.body_id.map(|v| v as u64), golden["body_id"].as_u64(), "{label}: body id");
        assert_eq!(shape.shape_index.map(|v| v as u64), golden["shape_index"].as_u64(), "{label}: shape index");
        assert_eq!(shape.shape_type, golden["shape_type"].as_str().unwrap(), "{label}: shape type");
        assert_points(&format!("{label} vertices"), &shape.vertices, &dir.join(golden["vertices"]["file"].as_str().unwrap()));
        assert_points(&format!("{label} positions"), &shape.positions, &dir.join(golden["positions"]["file"].as_str().unwrap()));
        let triangles: Vec<u32> = shape.triangles.iter().flatten().copied().collect();
        assert_eq!(triangles, read_u32(&dir.join(golden["triangles"]["file"].as_str().unwrap())), "{label}: triangles");
    }
}

#[test]
fn collision_overlays_match_baseline_goldens() {
    let root = parity::skip_unless_parity!().join("u2");
    let cases: Value = serde_json::from_slice(&std::fs::read(root.join("cases.json")).unwrap()).unwrap();
    let mut compared = 0;
    for case in cases["cases"].as_array().unwrap() {
        let id = case["id"].as_str().unwrap();
        let golden_dir = root.join("cpu").join(id);
        let Ok(bytes) = std::fs::read(golden_dir.join("collision.json")) else { continue };
        let golden: Value = serde_json::from_slice(&bytes).unwrap();
        let nif = NifFile::load(root.join(case["fixture"].as_str().unwrap())).unwrap();
        let scale = Some(havok_scale(case["game"].as_str().unwrap()));
        let actual: Vec<(usize, CollisionOverlay)> = nif
            .blocks
            .iter()
            .filter_map(|b| extract_collision_overlay(&nif, b, scale).map(|o| (b.block_id, o)))
            .collect();
        let expected = golden["overlays"].as_array().unwrap();
        let ids: Vec<u64> = actual.iter().map(|(id, _)| *id as u64).collect();
        let golden_ids: Vec<u64> = expected.iter().map(|e| e["node_block_id"].as_u64().unwrap()).collect();
        assert_eq!(ids, golden_ids, "{id}: nodes with collision");
        for ((block_id, overlay), entry) in actual.iter().zip(expected) {
            let dir = golden_dir.join(format!("collision_{block_id:04}"));
            check_overlay(&format!("{id}#{block_id}"), overlay, entry, &dir);
            compared += 1;
        }
    }
    assert!(compared >= 7, "expected the collision cases to be compared, got {compared}");
}
