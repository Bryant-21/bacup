#![recursion_limit = "512"]
//! Starfield `.mat` readers, the layered material build and the Starfield program.
//!
//! * reader JSON equals `cpu/sf_mat_readers/mat_readers.json`;
//! * per-shape materials equal `cpu/sf_setdressing_external/shapes.json`;
//! * the Starfield program draws a layered fixture on a headless `Gpu` and equals
//!   `img/sf_setdressing_external/nif_loader.png`, which is drawn with the procedural environment. FO76
//!   metallic-roughness images belong to the FO76 family program, because FO76 materials never reach
//!   `SFMaterialBackend`.
//!
//! `shapes.json` and `nif_loader.png` are Rust baselines of the game-accurate Starfield shading; re-capture them
//! with `MK_BLESS=1`. The reader JSON is unchanged.

#[allow(dead_code)]
mod common;

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use nif_core::model::NifFile;
use renderer::material::readers::{self, AlphaSettings, BlenderData, DecalSettings, EmissiveSettings, LayerData, MaterialData};
use renderer::material::{Material, MaterialCache, build_material_traced};
use renderer::texture::{AssetContext, ResolvedTexture, TextureCache};
use renderer::{GameId, LightingSetup, OrbitCamera, SceneRenderer, load_nif_to_scene, read_rgba};
use serde_json::{Value, json};

const FLOAT_TOLERANCE: f64 = 1e-4;
const SIZE: u32 = 512;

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

fn layer_json(l: &LayerData) -> Value {
    json!({
        "normal_intensity": l.normal_intensity, "opacity": l.opacity, "texture_paths": l.texture_paths,
        "tint_color": l.tint_color, "uv_channel": l.uv_channel, "uv_offset": l.uv_offset, "uv_scale": l.uv_scale,
    })
}

fn blender_json(b: &BlenderData) -> Value {
    json!({
        "blend_albedo": b.blend_albedo, "blend_ao": b.blend_ao, "blend_metal": b.blend_metal,
        "blend_normal": b.blend_normal, "blend_rough": b.blend_rough,
        "height_blend_factor": b.height_blend_factor, "height_blend_threshold": b.height_blend_threshold,
        "mask_intensity": b.mask_intensity, "mask_texture": b.mask_texture, "mode": b.mode,
        "vertex_color_channel": b.vertex_color_channel,
    })
}

fn alpha_json(a: &Option<AlphaSettings>) -> Value {
    a.as_ref().map_or(Value::Null, |a| {
        json!({
            "alpha_test_threshold": a.alpha_test_threshold, "has_opacity": a.has_opacity, "is_decal": a.is_decal,
            "opacity_source_layer": a.opacity_source_layer,
        })
    })
}

fn decal_json(d: &Option<DecalSettings>) -> Value {
    d.as_ref().map_or(Value::Null, |d| {
        json!({
            "blend_mode": d.blend_mode, "is_decal": d.is_decal, "is_projected": d.is_projected,
            "material_overall_alpha": d.material_overall_alpha, "max_parallax_steps": d.max_parallax_steps,
            "parallax_scale": d.parallax_scale, "render_layer": d.render_layer,
            "use_parallax_occlusion": d.use_parallax_occlusion, "write_mask": d.write_mask,
        })
    })
}

fn emissive_json(e: &Option<EmissiveSettings>) -> Value {
    e.as_ref().map_or(Value::Null, |e| {
        json!({
            "adaptive_emittance": e.adaptive_emittance, "emissive_source_layer": e.emissive_source_layer,
            "is_enabled": e.is_enabled, "luminous_emittance": e.luminous_emittance,
        })
    })
}

fn read_mat_json_value(d: &MaterialData) -> Value {
    json!({
        "alpha_settings": alpha_json(&d.alpha_settings),
        "blenders": d.blenders.iter().map(blender_json).collect::<Vec<_>>(),
        "decal_settings": decal_json(&d.decal_settings),
        "emissive_settings": emissive_json(&d.emissive_settings),
        "layers": d.layers.iter().map(layer_json).collect::<Vec<_>>(),
        "material_model": d.material_model,
        "params": {},
        "texture_paths": d.texture_paths,
    })
}

fn parse_mat_value(d: &MaterialData) -> Value {
    let mut out = serde_json::Map::new();
    out.insert("type".into(), json!("mat"));
    for (key, path) in &d.texture_paths {
        out.insert(key.clone(), json!(path));
    }
    out.insert("_material_model".into(), json!(d.material_model));
    out.insert("_layer_count".into(), json!(d.layers.len()));
    out.insert("_layers".into(), d.layers.iter().map(layer_json).collect());
    out.insert("_blenders".into(), d.blenders.iter().map(blender_json).collect());
    out.insert("_alpha_settings".into(), alpha_json(&d.alpha_settings));
    out.insert("_decal_settings".into(), decal_json(&d.decal_settings));
    out.insert("_emissive_settings".into(), emissive_json(&d.emissive_settings));
    Value::Object(out)
}

#[test]
fn reader_json_equals_cpu_goldens() {
    let parity_dir = parity::skip_unless_parity!();
    let golden_root = parity_dir.join("u2");
    let goldens: Value =
        serde_json::from_str(&fs::read_to_string(golden_root.join("cpu/sf_mat_readers/mat_readers.json")).unwrap()).unwrap();
    let mut problems = Vec::new();
    let mut errors_seen = 0;
    for (rel, golden) in goldens.as_object().unwrap() {
        let path = golden_root.join("fixture/starfield").join(rel);

        match (readers::read_mat_json(&path), golden["read_mat_json"].get("error")) {
            (Ok(data), None) => diff(&format!("{rel}.read_mat_json"), &golden["read_mat_json"], &read_mat_json_value(&data), &mut problems),
            (Err(_), Some(_)) => errors_seen += 1,
            (Ok(_), Some(error)) => problems.push(format!("{rel}.read_mat_json: golden raised {error}, Rust returned data")),
            (Err(err), None) => problems.push(format!("{rel}.read_mat_json: Rust raised {err}, golden returned data")),
        }

        match (readers::parse_mat_file(&path), &golden["parse_mat"]) {
            (Some(data), expected) if !expected.is_null() => {
                diff(&format!("{rel}.parse_mat"), expected, &parse_mat_value(&data), &mut problems);
            }
            (None, Value::Null) => {}
            (got, expected) => problems.push(format!("{rel}.parse_mat: expected {expected}, got {got:?}")),
        }
    }
    assert!(problems.is_empty(), "{} reader mismatches:\n{}", problems.len(), problems.join("\n"));
    assert!(errors_seen >= 1, "the goldens include files the reader raises on");
}

#[test]
fn archive_bytes_path_reads_layers_without_imports_or_objects() {
    let bytes = br#"{"Summary":{"Layer1":{"Textures":{"Albedo":{"File":"a\\b.dds"},"Metalness":{"File":"m.dds","UseReplacement":true}}},
        "Layer2":{"Blender":{"BlendMode":"Lerp","VertexColorChannel":"R"}}},
        "Objects":[{"Type":"X.DecalSettingsComponent","IsDecal":true}]}"#;
    let data = readers::parse_mat_bytes(bytes).expect("layers present");
    assert_eq!(data.layers.len(), 2);
    assert_eq!(data.texture_paths.get("diffuse").map(String::as_str), Some("a/b.dds"));
    assert!(!data.texture_paths.contains_key("metallic"), "replacement textures are skipped");
    assert_eq!(data.blenders[0].mode, "linear");
    assert_eq!(data.blenders[0].vertex_color_channel.as_deref(), Some("r"));
    assert!(data.decal_settings.is_none(), "the bytes path never reads the Objects section");
    assert!(readers::parse_mat_bytes(b"{}").is_none() && readers::parse_mat_bytes(b"not json").is_none());
}

fn texture_list(items: &[Option<std::sync::Arc<renderer::texture::Texture2d>>]) -> Value {
    Value::Array(items.iter().map(|t| t.as_ref().map_or(Value::Null, |_| json!("gl"))).collect())
}

/// The material's attributes minus `textures`, with the underscore attributes of `SFMaterialBackend`.
fn material_fields(m: &Material) -> Value {
    let mut fields = json!({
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
        "layer_tints": m.layer_tints,
        "lighting_has_emissive_alpha": m.lighting_has_emissive_alpha, "lighting_influence": m.lighting_influence,
        "material_model": m.material_model, "metallic": m.metallic, "palette_scale": m.palette_scale,
        "roughness": m.roughness, "spec_color": m.spec_color, "spec_strength": m.spec_strength,
        "subsurface_color": m.subsurface_color, "subsurface_enabled": m.subsurface_enabled,
        "subsurface_scale": m.subsurface_scale, "use_falloff": m.use_falloff, "uv_scale_offset": m.uv_scale_offset,
    });
    // The Starfield attributes live in SFScene's material model (`SfExtras::mat`), so the underscore attributes are
    // gone.
    if let Some(sf) = m.sf.as_deref() {
        fields.as_object_mut().unwrap().insert("_layer_count".into(), json!(sf.mat.layers.len()));
    }
    fields
}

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
fn starfield_shape_materials_equal_cpu_goldens() {
    let parity_dir = parity::skip_unless_parity!();
    let Some(gpu) = common::headless_gpu() else { return };
    let golden_root = parity_dir.join("u2");
    let fixture = golden_root.join("fixture");
    let shapes_json = golden_root.join("cpu/sf_setdressing_external/shapes.json");
    let doc: Value = serde_json::from_str(&fs::read_to_string(&shapes_json).unwrap()).unwrap();
    let mut blessed = doc.clone();
    let cases: Value = serde_json::from_str(&fs::read_to_string(golden_root.join("cases.json")).unwrap()).unwrap();
    let nif_rel = cases["cases"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == "sf_setdressing_external")
        .and_then(|c| c["fixture"].as_str())
        .unwrap();
    let nif = NifFile::load(golden_root.join(nif_rel)).unwrap();
    let assets = AssetContext { texture_dirs: vec![fixture.join("starfield")], archives: Vec::new(), game: GameId::Starfield };

    let mut textures = TextureCache::default();
    let mut materials = MaterialCache::default();
    let mut problems = Vec::new();
    let shapes = doc["shapes"].as_array().unwrap();
    for (index, shape) in shapes.iter().enumerate() {
        let block_id = shape["block_id"].as_u64().unwrap() as usize;
        let block = nif.get_block(block_id).unwrap();
        // The goldens were captured after `prepare_nif_data` had already filled the material cache.
        build_material_traced(&gpu, &mut textures, &mut materials, &assets, &nif, block, None, &mut Vec::new());
        let mut requested = Vec::new();
        let material =
            build_material_traced(&gpu, &mut textures, &mut materials, &assets, &nif, block, None, &mut requested);

        let label = format!("shape_{block_id:04}");
        let golden = &shape["material"];
        let actual = json!({"model": material.material_model, "fields": material_fields(&material)});
        let expected = json!({"model": golden["model"], "fields": golden["fields"]});
        diff(&label, &expected, &actual, &mut problems);

        // A key is recorded even when the assignment stored `None`; only loaded slots are comparable.
        let loaded: BTreeSet<&str> = golden["texture_slots_loaded"]
            .as_object()
            .unwrap()
            .iter()
            .filter(|(_, v)| v.as_bool() == Some(true))
            .map(|(k, _)| k.as_str())
            .collect();
        let got: BTreeSet<&str> = material.textures.keys().map(String::as_str).collect();
        if loaded != got {
            problems.push(format!("{label}.texture_slots_loaded: expected {loaded:?}, got {got:?}"));
        }

        let resolved = resolved_pairs(&mut textures, &assets, &fixture, &requested);
        let entry = &mut blessed["shapes"][index];
        entry["material"]["model"] = actual["model"].clone();
        entry["material"]["fields"] = actual["fields"].clone();
        entry["material"]["texture_slots_loaded"] = got.iter().map(|k| ((*k).to_string(), Value::Bool(true))).collect();
        entry["resolved_texture_paths"] = resolved.clone();
        diff(
            &format!("{label}.resolved_texture_paths"),
            &lowercase_resolved(&shape["resolved_texture_paths"]),
            &resolved,
            &mut problems,
        );
    }
    if std::env::var_os("MK_BLESS").is_some() {
        fs::write(&shapes_json, serde_json::to_string_pretty(&blessed).unwrap() + "\n").unwrap();
        eprintln!("blessed {}", shapes_json.display());
        return;
    }
    assert!(problems.is_empty(), "{} mismatches over {} shapes:\n{}", problems.len(), shapes.len(), problems.join("\n"));
}

fn scene_bounds(node: &renderer::SceneNode, lo: &mut glam::Vec3, hi: &mut glam::Vec3) {
    if !node.meshes.is_empty() && node.bound_radius > 0.0 {
        *lo = lo.min(node.bound_center - glam::Vec3::splat(node.bound_radius));
        *hi = hi.max(node.bound_center + glam::Vec3::splat(node.bound_radius));
    }
    for child in &node.children {
        scene_bounds(child, lo, hi);
    }
}

#[test]
fn starfield_program_draws_the_layered_fixture() {
    let parity_dir = parity::skip_unless_parity!();
    let Some(gpu) = common::headless_gpu() else { return };
    let golden_root = parity_dir.join("u2");
    let nif = golden_root.join("fixture/starfield/meshes/architecture/catwalks/industrial/addons/catindaddon_sidecover01.nif");
    let assets = AssetContext {
        texture_dirs: vec![golden_root.join("fixture/starfield")],
        archives: Vec::new(),
        game: GameId::Starfield,
    };
    let root = load_nif_to_scene(&gpu, &mut TextureCache::default(), &nif, &assets).unwrap();
    let (mut lo, mut hi) = (glam::Vec3::splat(1e30), glam::Vec3::splat(-1e30));
    scene_bounds(&root, &mut lo, &mut hi);
    let mut camera = OrbitCamera::default();
    camera.azimuth = 35.0;
    camera.elevation = 20.0;
    camera.frame_on_bounds((lo + hi) * 0.5, ((hi - lo).length() * 0.5).max(1e-3));

    let mut renderer = SceneRenderer::new(&gpu);
    // The golden environment could not read the HDR file and used the procedural cubes.
    renderer.use_procedural_starfield_environment(&gpu);
    renderer.ensure_fbo(&gpu, SIZE, SIZE);
    renderer.scene_root = Some(root);
    let scope = gpu.device.push_error_scope(wgpu::ErrorFilter::Validation);
    renderer.try_render(&gpu, &camera, &LightingSetup::default()).unwrap();
    let image = read_rgba(&gpu, renderer.color_texture().unwrap()).unwrap();
    if let Some(err) = pollster::block_on(scope.pop()) {
        panic!("validation error while drawing the Starfield program: {err}");
    }

    let background = *image.get_pixel(0, 0);
    let drawn = image.pixels().filter(|p| p.0 != background.0).count();
    let target = std::env::var_os("CARGO_TARGET_DIR")
        .map_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target"), Into::into);
    let out = target.join("side_by_side");
    fs::create_dir_all(&out).unwrap();
    let actual_path = out.join("sf_setdressing_external_nif_loader_rust.png");
    image.save(&actual_path).unwrap();
    assert!(drawn > (SIZE * SIZE) as usize / 50, "the layered fixture covers a visible part of the frame ({drawn} pixels)");

    let golden = golden_root.join("img/sf_setdressing_external/nif_loader.png");
    if !golden.is_file() {
        panic!("no nif_loader golden at {}", golden.display());
    }
    write_side_by_side(&golden, &image, &out.join("sf_setdressing_external_nif_loader.png"));
    if common::bless(&golden, &image) {
        return;
    }
    let diff = parity::diff_png(&golden, &actual_path, 8).unwrap();
    let fraction = diff.differing_pixels as f64 / f64::from(SIZE * SIZE);
    assert!(fraction <= 0.005, "nif_loader: {:.3}% of pixels differ, first at {:?}", fraction * 100.0, diff.first_difference);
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
