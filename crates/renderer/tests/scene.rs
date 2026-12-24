#[allow(dead_code)]
mod common;

use std::path::PathBuf;

use glam::{Mat4, Vec3};
use renderer::scene::{VertexStreams, interleave_vertex_data};
use renderer::{
    AssetContext, GameId, Mesh, MeshArrays, SceneNode, TextureCache, load_nif_to_scene, prepare_nif_data,
    rebuild_scene_from_nif, update_world_transforms, upload_nif,
};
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

fn close(what: &str, actual: f32, expected: f64, tol: f64) {
    let a = f64::from(actual);
    assert!((a - expected).abs() <= tol + 1e-5 * expected.abs(), "{what}: {a} vs {expected}");
}

fn close_all(what: &str, actual: &[f32], expected: &Value, tol: f64) {
    let expected = expected.as_array().unwrap();
    assert_eq!(actual.len(), expected.len(), "{what}: length");
    for (i, (a, e)) in actual.iter().zip(expected).enumerate() {
        close(&format!("{what}[{i}]"), *a, e.as_f64().unwrap(), tol);
    }
}

fn check_node(path: &str, node: &SceneNode, golden: &Value, skip_external: bool) {
    let here = format!("{path}/{}", node.name);
    assert_eq!(node.name, golden["name"].as_str().unwrap(), "{here}: name");
    let block_id = golden["block_id"].as_i64().unwrap();
    assert_eq!(node.block_id.map_or(-1, i64::from), block_id, "{here}: block id");
    assert_eq!(node.nif_id, golden["nif_id"].as_str().unwrap(), "{here}: nif id");
    // Editor-marker geometry is hidden on purpose (the games never draw it); the goldens show it.
    let editor_marker = node.name.to_ascii_lowercase().contains("editormarker");
    assert_eq!(node.visible, golden["visible"].as_bool().unwrap() && !editor_marker, "{here}: visible");
    close_all(&format!("{here} transform"), &node.transform.to_cols_array(), &golden["transform"], 1e-4);
    close_all(&format!("{here} world"), &node.world.to_cols_array(), &golden["world"], 1e-4);
    close_all(&format!("{here} bound centre"), &node.bound_center.to_array(), &golden["bound_center"], 1e-3);
    close(&format!("{here} bound radius"), node.bound_radius, golden["bound_radius"].as_f64().unwrap(), 1e-3);
    match golden["mesh_indices"].as_u64() {
        Some(n) => {
            assert_eq!(node.meshes.len(), 1, "{here}: mesh count");
            let mesh = &node.meshes[0];
            assert_eq!(u64::from(mesh.index_count), n, "{here}: index count");
            assert_eq!(mesh.index_buffer.size(), n * 4, "{here}: index buffer bytes");
            let verts = node.local_verts.as_ref().unwrap().len() as u64;
            assert_eq!(mesh.vertex_buffer.size(), verts * mesh.layout.stride, "{here}: vertex buffer bytes");
            assert_eq!(node.local_tris.as_ref().unwrap().len() as u64 * 3, n, "{here}: picking triangles");
        }
        None => assert!(node.meshes.is_empty(), "{here}: unexpected mesh"),
    }
    if !skip_external {
        assert_eq!(node.is_external_geometry, golden["is_external_geometry"], "{here}: external");
        assert_eq!(node.external_mesh_path, golden["external_mesh_path"].as_str().unwrap(), "{here}: external path");
        assert_eq!(node.is_lod_batch, golden["is_lod_batch"], "{here}: lod batch");
        let sources: Vec<u32> = golden["source_block_ids"].as_array().unwrap().iter().map(|v| v.as_u64().unwrap() as u32).collect();
        assert_eq!(node.source_block_ids, sources, "{here}: source ids");
    }
    let children = golden["children"].as_array().unwrap();
    assert_eq!(node.children.len(), children.len(), "{here}: child count");
    for (child, g) in node.children.iter().zip(children) {
        check_node(&here, child, g, skip_external);
    }
}

fn count(node: &SceneNode) -> usize {
    1 + node.children.iter().map(count).sum::<usize>()
}

#[test]
fn scene_graphs_match_baseline_and_upload_on_headless_gpu() {
    let root = parity::skip_unless_parity!().join("u2");
    let Some(gpu) = common::headless_gpu() else { return };
    let cases: Value = serde_json::from_slice(&std::fs::read(root.join("cases.json")).unwrap()).unwrap();
    let mut cache = TextureCache::default();
    let mut nodes = 0;
    for case in cases["cases"].as_array().unwrap().iter().filter(|c| c["kind"] == "nif") {
        let id = case["id"].as_str().unwrap();
        let game = case["game"].as_str().unwrap();
        let golden: Value =
            serde_json::from_slice(&std::fs::read(root.join("cpu").join(id).join("scene.json")).unwrap()).unwrap();
        let assets = AssetContext { texture_dirs: vec![root.join("fixture").join(game)], archives: vec![], game: game_id(game) };
        let nif_path: PathBuf = root.join(case["fixture"].as_str().unwrap());

        let prepared = prepare_nif_data(&nif_path, &assets, id).unwrap();
        let scene = upload_nif(&gpu, &mut cache, prepared).unwrap_or_else(|e| panic!("{id}: {e}"));
        let loaded = load_nif_to_scene(&gpu, &mut cache, &nif_path, &assets).unwrap();
        assert_eq!(loaded.nif_id, "main");
        assert_eq!(count(&loaded), count(&scene), "{id}: load_nif_to_scene node count");
        check_node(id, &scene, &golden["root"], false);
        nodes += count(&scene);

        if game != "starfield" {
            let nif = nif_core::model::NifFile::load(&nif_path).unwrap();
            let rebuilt = rebuild_scene_from_nif(&gpu, &mut cache, &nif, &assets, "main").unwrap_or_else(|e| panic!("{id}: {e}"));
            // The rebuild path names its session "main" and keeps no LOD-batch grouping.
            if golden["root"]["children"][0]["is_lod_batch"] != true {
                assert_eq!(count(&rebuilt), count(&scene), "{id}: rebuilt node count");
            }
        }
    }
    assert!(nodes > 0, "no nodes checked");
}

#[test]
fn world_transforms_and_bounds_follow_parents() {
    let mut parent = SceneNode::new("parent", Some(1), "t");
    parent.transform = Mat4::from_translation(Vec3::new(1.0, 2.0, 3.0)) * Mat4::from_scale(Vec3::splat(2.0));
    let mut child = SceneNode::new("child", Some(2), "t");
    child.transform = Mat4::from_translation(Vec3::new(1.0, 0.0, 0.0));
    child.local_verts = Some(std::sync::Arc::new(vec![[0.0, 0.0, 0.0], [2.0, 0.0, 0.0]]));
    parent.children.push(child);
    // Bounds only exist on nodes that carry a mesh.
    let Some(gpu) = common::headless_gpu() else { return };
    let mesh = Mesh::from_arrays(
        &gpu,
        MeshArrays { positions: vec![[0.0; 3]; 3], normals: vec![[0.0, 0.0, 1.0]; 3], uvs: vec![[0.0; 2]; 3], indices: vec![0, 1, 2] },
        Default::default(),
    )
    .unwrap();
    parent.children[0].meshes.push(mesh);
    update_world_transforms(&mut parent, Mat4::IDENTITY);
    let child = &parent.children[0];
    assert_eq!(child.world.transform_point3(Vec3::ZERO), Vec3::new(3.0, 2.0, 3.0));
    assert!((child.bound_center - Vec3::new(5.0, 2.0, 3.0)).length() < 1e-5);
    assert!((child.bound_radius - 2.0).abs() < 1e-5);
}

#[test]
fn mesh_from_arrays_rejects_mismatched_streams() {
    let Some(gpu) = common::headless_gpu() else { return };
    let bad = MeshArrays { positions: vec![[0.0; 3]; 2], normals: vec![[0.0; 3]], uvs: vec![[0.0; 2]; 2], indices: vec![] };
    assert!(Mesh::from_arrays(&gpu, bad, Default::default()).is_err());
}

#[test]
fn interleave_follows_baseline_attribute_order() {
    let p = [[1.0, 2.0, 3.0]];
    let n = [[0.0, 0.0, 1.0]];
    let uv = [[0.5, 0.25]];
    let uv2 = [[0.1, 0.2]];
    let colors = [[1.0, 0.0, 0.0, 1.0]];
    let tangents = [[1.0, 0.0, 0.0]];
    let (data, layout) = interleave_vertex_data(
        &p,
        &n,
        &uv,
        VertexStreams { uv2: Some(&uv2), colors: Some(&colors), tangents: Some(&tangents), bitangents: None },
    );
    let names: Vec<&str> = layout.attrs.iter().map(|a| a.name).collect();
    assert_eq!(names, ["in_position", "in_normal", "in_texcoord", "in_texcoord2", "in_color", "in_tangent"]);
    assert_eq!(layout.stride, 17 * 4);
    assert_eq!(data.len(), 17);
    assert_eq!(layout.attrs[4].offset, 10 * 4);
    assert_eq!(&data[8..10], &[0.1, 0.2]);
}
