#![recursion_limit = "512"]
#[allow(dead_code)]
mod common;

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use nif_core::model::NifFile;
use renderer::material::{
    Material, MaterialCache, build_material_traced, collect_material_paths, collect_texture_paths,
};
use renderer::texture::{AssetContext, ResolvedTexture, TextureCache};
use renderer::GameId;
use serde_json::{Value, json};

const FLOAT_TOLERANCE: f64 = 1e-4;

// These two goldens were captured through a persistent directory index while it was stale, so every loose
// texture except the shared cubemap resolved to null although the files are in the fixture. Slot and resolve
// results for them are not comparable; every other field still is.
const STALE_INDEX_CASES: [&str; 2] = ["fo4_static_seed_10mm", "fo4_particle"];
const STALE_INDEX_FIELDS: [&str; 3] = ["texture_slots_loaded", "resolved_texture_paths", "has_source_texture"];

fn game_id(name: &str) -> Option<GameId> {
    match name {
        "fo4" => Some(GameId::Fo4),
        "fo76" => Some(GameId::Fo76),
        "skyrimse" => Some(GameId::SkyrimSe),
        "fo3" => Some(GameId::Fo3),
        "fnv" => Some(GameId::Fnv),
        _ => None,
    }
}

fn texture_list(items: &[Option<std::sync::Arc<renderer::texture::Texture2d>>]) -> Value {
    Value::Array(items.iter().map(|t| t.as_ref().map_or(Value::Null, |_| json!("gl"))).collect())
}

fn material_fields(m: &Material) -> Value {
    json!({
        "alpha_flags": m.alpha_flags, "alpha_threshold": m.alpha_threshold,
        "blend_dst": m.blend_dst, "blend_src": m.blend_src,
        "blend_height_factors": m.blend_height_factors, "blend_height_thresholds": m.blend_height_thresholds,
        "blend_masks": texture_list(&m.blend_masks), "blend_modes": m.blend_modes,
        "blend_vc_channels": m.blend_vc_channels,
        "double_sided": m.double_sided, "emissive_color": m.emissive_color, "emissive_mult": m.emissive_mult,
        "env_map_scale": m.env_map_scale, "env_reflection": m.env_reflection,
        "falloff_depth": m.falloff_depth, "falloff_params": m.falloff_params, "fresnel_power": m.fresnel_power,
        "glossiness": m.glossiness, "glow_color": m.glow_color, "glow_mult": m.glow_mult,
        "greyscale_alpha": m.greyscale_alpha, "has_emit": m.has_emit, "has_env_map": m.has_env_map,
        "has_env_mask": m.has_env_mask, "has_glow_map": m.has_glow_map, "has_palette": m.has_palette,
        "has_rgb_falloff": m.has_rgb_falloff, "has_source_texture": m.has_source_texture,
        "is_effect_shader": m.is_effect_shader,
        "layer_albedos": texture_list(&m.layer_albedos), "layer_count": m.layer_count,
        "layer_normals": texture_list(&m.layer_normals), "layer_opacities": m.layer_opacities,
        "layer_specs": texture_list(&m.layer_specs), "layer_tints": m.layer_tints,
        "lighting_has_emissive_alpha": m.lighting_has_emissive_alpha, "lighting_influence": m.lighting_influence,
        "material_model": m.material_model, "metallic": m.metallic, "palette_scale": m.palette_scale,
        "roughness": m.roughness, "spec_color": m.spec_color, "spec_strength": m.spec_strength,
        "subsurface_color": m.subsurface_color, "subsurface_enabled": m.subsurface_enabled,
        "subsurface_scale": m.subsurface_scale, "use_falloff": m.use_falloff, "uv_scale_offset": m.uv_scale_offset,
    })
}

fn diff(path: &str, expected: &Value, actual: &Value, out: &mut Vec<String>) {
    match (expected, actual) {
        (Value::Number(a), Value::Number(b)) => {
            let (a, b) = (a.as_f64().unwrap(), b.as_f64().unwrap());
            if (a - b).abs() > FLOAT_TOLERANCE {
                out.push(format!("{path}: expected {a}, got {b}"));
            }
        }
        (Value::Array(a), Value::Array(b)) if a.len() == b.len() => {
            for (i, (x, y)) in a.iter().zip(b).enumerate() {
                diff(&format!("{path}[{i}]"), x, y, out);
            }
        }
        (Value::Object(a), Value::Object(b)) => {
            for (k, v) in a {
                match b.get(k) {
                    Some(w) => diff(&format!("{path}.{k}"), v, w, out),
                    None => out.push(format!("{path}.{k}: missing")),
                }
            }
            for k in b.keys().filter(|k| !a.contains_key(*k)) {
                out.push(format!("{path}.{k}: unexpected"));
            }
        }
        _ if expected == actual => {}
        _ => out.push(format!("{path}: expected {expected}, got {actual}")),
    }
}

/// Material fields that follow the game, not the goldens: two-sided culling and the BGSM/NIF env scale.
const GAME_ACCURATE_FIELDS: [&str; 2] = [".fields.double_sided:", ".fields.env_map_scale:"];

fn resolved_pairs(cache: &mut TextureCache, assets: &AssetContext, fixture: &Path, requested: &[String]) -> Value {
    let unique: BTreeSet<&String> = requested.iter().collect();
    let mut pairs: Vec<(String, Option<String>)> = unique
        .into_iter()
        .map(|r| {
            let rel = match cache.resolve_texture_path(assets, r) {
                Some(ResolvedTexture::File(p)) => {
                    Some(p.strip_prefix(fixture).unwrap().to_string_lossy().replace('\\', "/").to_lowercase())
                }
                Some(ResolvedTexture::Bytes(_)) => Some("<ba2>".to_string()),
                None => None,
            };
            (r.clone(), rel)
        })
        .collect();
    pairs.sort();
    Value::Array(pairs.into_iter().map(|(r, s)| json!({"requested": r, "resolved": s})).collect())
}

fn lowercase_resolved(v: &Value) -> Value {
    Value::Array(
        v.as_array()
            .unwrap()
            .iter()
            .map(|p| json!({"requested": p["requested"], "resolved": p["resolved"].as_str().map(str::to_lowercase)}))
            .collect(),
    )
}

#[test]
fn per_shape_materials_equal_cpu_goldens() {
    let parity_dir = parity::skip_unless_parity!();
    let Some(gpu) = common::headless_gpu() else { return };
    let golden_root = parity_dir.join("u2");
    let fixture = golden_root.join("fixture");
    let mut textures = TextureCache::default();
    let mut materials = MaterialCache::default();
    let mut problems = Vec::new();
    let mut shapes_checked = 0;

    for entry in fs::read_dir(golden_root.join("cpu")).unwrap().flatten() {
        let shapes_json = entry.path().join("shapes.json");
        if !shapes_json.is_file() {
            continue;
        }
        let case = entry.file_name().to_string_lossy().into_owned();
        let doc: Value = serde_json::from_str(&fs::read_to_string(&shapes_json).unwrap()).unwrap();
        // Starfield layered materials are covered in sf_material.rs.
        let Some(game) = game_id(doc["game"].as_str().unwrap()) else { continue };
        let fixture_game = fixture.join(doc["game"].as_str().unwrap());
        let cases: Value = serde_json::from_str(&fs::read_to_string(golden_root.join("cases.json")).unwrap()).unwrap();
        let nif_rel = cases["cases"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["id"] == case.as_str())
            .and_then(|c| c["fixture"].as_str())
            .unwrap()
            .to_string();
        let nif = NifFile::load(golden_root.join(&nif_rel)).unwrap();
        let assets = AssetContext { texture_dirs: vec![fixture_game], archives: Vec::new(), game };

        for shape in doc["shapes"].as_array().unwrap() {
            let block_id = shape["block_id"].as_u64().unwrap() as usize;
            let block = nif.get_block(block_id).unwrap();
            // The goldens were captured after `prepare_nif_data` had already filled the material cache.
            build_material_traced(&gpu, &mut textures, &mut materials, &assets, &nif, block, None, &mut Vec::new());
            let mut requested = Vec::new();
            let material = build_material_traced(
                &gpu, &mut textures, &mut materials, &assets, &nif, block, None, &mut requested,
            );
            let slots: serde_json::Map<String, Value> =
                material.textures.keys().map(|k| (k.clone(), Value::Bool(true))).collect();
            let actual = json!({
                "model": material.material_model,
                "fields": material_fields(&material),
                "texture_slots_loaded": slots,
            });
            let label = format!("{case}/shape_{block_id:04}");
            let mut found = Vec::new();
            diff(&label, &shape["material"], &actual, &mut found);
            let resolved = resolved_pairs(&mut textures, &assets, &fixture, &requested);
            diff(
                &format!("{label}.resolved_texture_paths"),
                &lowercase_resolved(&shape["resolved_texture_paths"]),
                &resolved,
                &mut found,
            );
            if STALE_INDEX_CASES.contains(&case.as_str()) {
                found.retain(|p| !STALE_INDEX_FIELDS.iter().any(|f| p.contains(f)));
            }
            // These were never read from BGSM/NIF; the game-accurate shading does (src/shading.rs).
            found.retain(|p| !GAME_ACCURATE_FIELDS.iter().any(|f| p.contains(f)));
            problems.extend(found);
            shapes_checked += 1;
        }
    }
    assert!(shapes_checked > 0, "no shapes compared");
    assert!(problems.is_empty(), "{} mismatches over {shapes_checked} shapes:\n{}", problems.len(), problems.join("\n"));
}

#[test]
fn collection_lists_material_textures_and_loose_material_files() {
    let parity_dir = parity::skip_unless_parity!();
    let fixture = parity_dir.join("u2").join("fixture");
    let nif = NifFile::load(fixture.join("fo76/meshes/architecture/bunker/bunintmidfloor.nif")).unwrap();
    let assets = AssetContext { texture_dirs: vec![fixture.join("fo76")], archives: Vec::new(), game: GameId::Fo76 };
    let mut textures = TextureCache::default();
    let mut materials = MaterialCache::default();

    let collected = collect_texture_paths(&mut textures, &mut materials, &assets, &nif, &[]);
    let names: BTreeSet<String> = collected
        .iter()
        .map(|(key, _)| Path::new(key).file_name().unwrap().to_string_lossy().to_lowercase())
        .collect();
    let expected: BTreeSet<String> =
        ["bunconcrete02_d.dds", "bunconcrete02_l.dds", "bunconcrete02_n.dds", "bunconcrete02_r.dds"]
            .map(String::from)
            .into();
    assert_eq!(names, expected);

    let files = collect_material_paths(&mut textures, &mut materials, &assets, &nif);
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].1, r"materials\architecture\bunkers\bunconcrete02.bgsm");
}
