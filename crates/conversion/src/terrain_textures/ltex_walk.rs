use conv_core::error::ConversionError;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use esp_authoring_core::plugin_runtime::{
    plugin_handle_read_authoring_record_by_editor_id_and_signature_json,
    plugin_handle_read_authoring_record_value_json,
};
use materials_native::bgsm;

use super::ba2_resolver::Ba2Resolver;
use super::manifest::TextureBundle;

/// Keep `[A-Za-z0-9_]` characters; drop spaces; replace all other chars with `_`.
pub(crate) fn safe_name(label: &str) -> String {
    let mut out = String::with_capacity(label.len());
    for ch in label.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            out.push(ch);
        } else if ch == ' ' {
        } else {
            out.push('_');
        }
    }
    out
}

pub(crate) fn join_manifest_path(root: &str, name: &str) -> String {
    let root = root.trim_matches('/');
    let name = name.trim_matches('/');
    if root.is_empty() {
        name.to_string()
    } else {
        format!("{}/{}", root, name)
    }
}

pub(crate) fn material_path_for_output_prefix(prefix: &str) -> String {
    let stripped = prefix.strip_prefix("textures/").unwrap_or(prefix);
    format!("{}.bgsm", stripped)
}

fn trim_path(path: &str) -> &str {
    path.trim_matches(|c: char| c.is_ascii_whitespace() || c == '\0')
}

/// Normalizes a texture path to forward slashes with a `textures/` prefix. Does not lowercase.
pub(crate) fn normalize_texture_path(path: &str) -> String {
    let forward = trim_path(path).replace('\\', "/");
    let lower = forward.to_ascii_lowercase();
    let forward = if lower.starts_with("data/") {
        forward[5..].to_owned()
    } else {
        forward
    };
    let lower = forward.to_ascii_lowercase();
    if lower.starts_with("textures/") {
        forward
    } else {
        format!("textures/{}", forward)
    }
}

pub(crate) fn normalize_material_path(path: &str) -> String {
    let forward = trim_path(path).replace('\\', "/");
    let lower = forward.to_ascii_lowercase();
    if lower.starts_with("materials/") {
        forward
    } else {
        format!("materials/{}", forward)
    }
}

pub(crate) fn field_value<'a>(
    fields: &'a [serde_json::Value],
    key: &str,
) -> Option<&'a serde_json::Value> {
    for entry in fields {
        if let Some(obj) = entry.as_object() {
            if let Some(v) = obj.get(key) {
                return Some(v);
            }
        }
    }
    None
}

pub(crate) fn field_str<'a>(fields: &'a [serde_json::Value], key: &str) -> Option<&'a str> {
    field_value(fields, key)?.as_str()
}

/// Reads a record-reference field (`{"reference": {"plugin": ..., "object_id": ...}}`) as a `"Plugin:ObjectId"` form_key string.
pub(crate) fn field_reference_form_key(fields: &[serde_json::Value], key: &str) -> Option<String> {
    let v = field_value(fields, key)?;
    let r = v.get("reference")?;
    let plugin = r.get("plugin").and_then(|x| x.as_str())?;
    let object_id = r.get("object_id").and_then(|x| x.as_str())?;
    let plugin = plugin.trim();
    let object_id = object_id.trim();
    if plugin.is_empty() || object_id.is_empty() {
        return None;
    }
    Some(format!("{plugin}:{object_id}"))
}

/// Same as `field_reference_form_key` but returns all matches in order.
pub(crate) fn field_all_reference_form_keys(
    fields: &[serde_json::Value],
    key: &str,
) -> Vec<String> {
    field_all(fields, key)
        .into_iter()
        .filter_map(|v| {
            let r = v.get("reference")?;
            let plugin = r.get("plugin").and_then(|x| x.as_str()).map(str::trim)?;
            let object_id = r.get("object_id").and_then(|x| x.as_str()).map(str::trim)?;
            if plugin.is_empty() || object_id.is_empty() {
                return None;
            }
            Some(format!("{plugin}:{object_id}"))
        })
        .collect()
}

/// Returns all values whose single key matches `key`, for repeated subrecords like `GrassTexture`.
pub(crate) fn field_all<'a>(
    fields: &'a [serde_json::Value],
    key: &str,
) -> Vec<&'a serde_json::Value> {
    let mut out = Vec::new();
    for entry in fields {
        if let Some(obj) = entry.as_object() {
            if let Some(v) = obj.get(key) {
                out.push(v);
            }
        }
    }
    out
}

/// Converts the terrain crate's `"ObjectId:Plugin"` form key to the ESP index's `"Plugin:ObjectId"`; anything else is returned unchanged.
pub(crate) fn normalize_esp_form_key(fk: &str) -> std::borrow::Cow<'_, str> {
    if let Some((left, right)) = fk.split_once(':') {
        let left = left.trim();
        let right = right.trim();
        let left_is_hex = !left.is_empty() && left.chars().all(|c| c.is_ascii_hexdigit());
        let right_is_plugin = right.contains('.');
        if left_is_hex && right_is_plugin {
            return std::borrow::Cow::Owned(format!("{right}:{left}"));
        }
    }
    std::borrow::Cow::Borrowed(fk)
}

/// Builds a `TextureBundle` for one LTEX record. Grass is left empty for the grass walk to fill.
pub fn build_bundle(
    handle_id: u64,
    ltex_form_key: &str,
    resolver: &Ba2Resolver,
    extraction_root: &Path,
    output_prefix_root: &str,
    source_game: &str,
    materials_cdb_path: Option<&Path>,
) -> Result<TextureBundle, ConversionError> {
    // Terrain crate emits form keys as "ObjectId:Plugin"; ESP index expects "Plugin:ObjectId".
    let ltex_form_key_normalized = normalize_esp_form_key(ltex_form_key);
    let ltex_json =
        plugin_handle_read_authoring_record_value_json(handle_id, &ltex_form_key_normalized)
            .map_err(|e| ConversionError::context(format!("plugin lookup failed for {ltex_form_key}: {e}"), e))?
            .ok_or_else(|| ConversionError::Missing(format!("LTEX record not found: {ltex_form_key}")))?;

    let ltex_eid = ltex_json
        .get("eid")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    let fields = ltex_json
        .get("fields")
        .and_then(|v| v.as_array())
        .map(|a| a.as_slice())
        .unwrap_or(&[]);

    // BNAM: authoring key "Texture" (FO76) or "MaterialFile" (Starfield).
    let texture_field = field_str(fields, "Texture")
        .or_else(|| field_str(fields, "MaterialFile"))
        .or_else(|| field_str(fields, "BNAM"))
        .unwrap_or("")
        .to_string();

    let (havok_friction, havok_restitution) = read_havok_data(fields);

    let material_type_object_id = read_material_type_object_id(fields);

    let texture_lower = texture_field.to_ascii_lowercase();
    let is_bgsm = texture_lower.ends_with(".bgsm") || texture_lower.ends_with(".bgem");
    let is_starfield_material = source_game == "starfield" && texture_lower.ends_with(".mat");

    let source_txst_form_key = field_reference_form_key(fields, "TNAM")
        .or_else(|| field_reference_form_key(fields, "TextureSet"));

    let (
        diffuse_path,
        normal_path,
        reflectivity_path,
        lighting_path,
        source_txst_form_key,
        source_txst_editor_id,
        output_material_path,
        source_material_path,
        source_material_file,
    ) = if is_bgsm {
        bgsm_branch(
            &texture_field,
            resolver,
            extraction_root,
            output_prefix_root,
            &ltex_eid,
        )?
    } else if is_starfield_material {
        let cdb_path = materials_cdb_path.ok_or_else(|| {
            ConversionError::InvalidData(format!(
                "LTEX {ltex_form_key} references starfield material {texture_field} but no materials CDB path was provided"
            ))
        })?;
        mat_branch(
            &texture_field,
            cdb_path,
            resolver,
            extraction_root,
            output_prefix_root,
            &ltex_eid,
        )?
    } else if let Some(txst_form_key) = source_txst_form_key.as_deref() {
        let (a, b, c, d, e, f, g) = txst_branch_by_form_key(
            handle_id,
            txst_form_key,
            resolver,
            extraction_root,
            output_prefix_root,
        )
        .map_err(|e| ConversionError::context(format!("{e} (from LTEX {ltex_form_key})"), e))?;
        (a, b, c, d, e, f, g, String::new(), String::new())
    } else {
        let (a, b, c, d, e, f, g) = txst_branch_by_editor_id(
            handle_id,
            &ltex_eid,
            &texture_field,
            resolver,
            extraction_root,
            output_prefix_root,
        )
        .map_err(|e| ConversionError::context(format!("{e} (from LTEX {ltex_form_key})"), e))?;
        (a, b, c, d, e, f, g, String::new(), String::new())
    };

    let label = if !ltex_eid.is_empty() {
        ltex_eid.clone()
    } else if !source_txst_editor_id.is_empty() {
        source_txst_editor_id.clone()
    } else {
        "Texture".to_string()
    };
    let output_prefix = join_manifest_path(output_prefix_root, &safe_name(&label));

    Ok(TextureBundle {
        source_ltex_form_key: ltex_form_key.to_string(),
        source_ltex_editor_id: ltex_eid,
        source_gcvr_form_key: None,
        source_gcvr_editor_id: None,
        source_txst_form_key,
        source_txst_editor_id,
        diffuse_path,
        normal_path,
        reflectivity_path,
        lighting_path,
        output_prefix,
        raw_source_prefix: None,
        raw_material_rows: None,
        raw_bank_only: false,
        output_material_path,
        source_material_path,
        source_material_file,
        material_type_object_id,
        material_type_plugin: None,
        havok_friction,
        havok_restitution,
        grass: Vec::new(),
    })
}

type TxstBranchResult = (
    String,
    String,
    String,
    String,
    String,
    String,
    Option<String>,
);

fn txst_branch_by_form_key(
    handle_id: u64,
    txst_form_key: &str,
    resolver: &Ba2Resolver,
    extraction_root: &Path,
    output_prefix_root: &str,
) -> Result<TxstBranchResult, ConversionError> {
    let txst_form_key_normalized = normalize_esp_form_key(txst_form_key);
    let txst_json =
        plugin_handle_read_authoring_record_value_json(handle_id, &txst_form_key_normalized)
            .map_err(|e| ConversionError::context(format!("plugin lookup failed for TXST {txst_form_key}: {e}"), e))?
            .ok_or_else(|| ConversionError::Missing(format!("TXST record not found: {txst_form_key}")))?;
    let txst_eid = txst_json
        .get("eid")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    txst_branch_from_json(
        txst_form_key_normalized.into_owned(),
        txst_eid,
        txst_json,
        resolver,
        extraction_root,
        output_prefix_root,
    )
}

fn txst_branch_by_editor_id(
    handle_id: u64,
    ltex_eid: &str,
    texture_field: &str,
    resolver: &Ba2Resolver,
    extraction_root: &Path,
    output_prefix_root: &str,
) -> Result<TxstBranchResult, ConversionError> {
    // TXST editor-id: "Landscape" plus the texture filename stem, or the LTEX eid without its "Landscape" prefix.
    let stem = if !texture_field.is_empty() {
        let forward = texture_field.replace('\\', "/");
        let filename = forward.rsplit('/').next().unwrap_or(&forward);
        let stem = filename.rsplit('.').skip(1).next().unwrap_or(filename);
        stem.to_string()
    } else {
        let stripped = ltex_eid.strip_prefix("Landscape").unwrap_or(ltex_eid);
        stripped.to_string()
    };

    let txst_eid = format!("Landscape{stem}");

    let (txst_form_key, txst_json) =
        plugin_handle_read_authoring_record_by_editor_id_and_signature_json(
            handle_id, &txst_eid, "TXST",
        )
        .map_err(|e| ConversionError::context(format!("plugin lookup failed for TXST {txst_eid}: {e}"), e))?
        .ok_or_else(|| ConversionError::Missing(format!("TXST record not found for editor id: {txst_eid}")))?;
    txst_branch_from_json(
        txst_form_key,
        txst_eid,
        txst_json,
        resolver,
        extraction_root,
        output_prefix_root,
    )
}

fn txst_branch_from_json(
    txst_form_key: String,
    txst_eid: String,
    txst_json: serde_json::Value,
    resolver: &Ba2Resolver,
    extraction_root: &Path,
    output_prefix_root: &str,
) -> Result<TxstBranchResult, ConversionError> {
    let txst_fields = txst_json
        .get("fields")
        .and_then(|v| v.as_array())
        .map(|a| a.as_slice())
        .unwrap_or(&[]);

    let diffuse_rel = txst_texture_field(txst_fields, &["Diffuse"])
        .ok_or_else(|| ConversionError::Missing(format!("TXST {txst_eid}: missing Diffuse field")))?
        .to_string();
    let normal_rel = txst_texture_field(txst_fields, &["NormalGloss"])
        .ok_or_else(|| ConversionError::Missing(format!("TXST {txst_eid}: missing NormalGloss field")))?
        .to_string();
    let spec_rel = txst_texture_field(txst_fields, &["Specular", "SmoothSpec"])
        .ok_or_else(|| ConversionError::Missing(format!("TXST {txst_eid}: missing Specular/SmoothSpec field")))?
        .to_string();
    let lighting_rel = txst_texture_field(txst_fields, &["Lighting", "Glow"])
        .ok_or_else(|| ConversionError::Missing(format!("TXST {txst_eid}: missing Lighting/Glow field")))?
        .to_string();

    let diffuse_norm = normalize_texture_path(&diffuse_rel);
    let normal_norm = normalize_texture_path(&normal_rel);
    let spec_norm = normalize_texture_path(&spec_rel);
    let lighting_norm = normalize_texture_path(&lighting_rel);

    let diffuse_out = resolver
        .extract_to(&diffuse_norm, extraction_root)
        .map_err(|e| ConversionError::context(format!("failed to extract diffuse for {txst_eid}: {e}"), e))?;
    let normal_out = resolver
        .extract_to(&normal_norm, extraction_root)
        .map_err(|e| ConversionError::context(format!("failed to extract normal for {txst_eid}: {e}"), e))?;
    let spec_out = resolver
        .extract_to(&spec_norm, extraction_root)
        .map_err(|e| ConversionError::context(format!("failed to extract specular for {txst_eid}: {e}"), e))?;
    let lighting_out = resolver
        .extract_to(&lighting_norm, extraction_root)
        .map_err(|e| ConversionError::context(format!("failed to extract lighting for {txst_eid}: {e}"), e))?;

    let _ = output_prefix_root; // output_prefix computed in caller

    Ok((
        path_to_string(diffuse_out),
        path_to_string(normal_out),
        path_to_string(spec_out),
        path_to_string(lighting_out),
        txst_form_key,
        txst_eid,
        None,
    ))
}

fn txst_texture_field<'a>(fields: &'a [serde_json::Value], keys: &[&str]) -> Option<&'a str> {
    for key in keys {
        if let Some(value) = field_str(fields, key).filter(|s| !s.is_empty()) {
            return Some(value);
        }
    }
    let texture_sets = field_value(fields, "TexturesRgbAs")?.as_array()?;
    for texture_set in texture_sets {
        let Some(texture_set) = texture_set.as_object() else {
            continue;
        };
        for key in keys {
            if let Some(value) = texture_set
                .get(*key)
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
            {
                return Some(value);
            }
        }
    }
    None
}

fn bgsm_branch(
    texture_field: &str,
    resolver: &Ba2Resolver,
    extraction_root: &Path,
    output_prefix_root: &str,
    ltex_eid: &str,
) -> Result<
    (
        String,
        String,
        String,
        String,
        String,
        String,
        Option<String>,
        String,
        String,
    ),
    ConversionError,
> {
    let mat_rel = normalize_material_path(texture_field);
    let mat_bytes = resolver
        .find(&mat_rel)
        .ok_or_else(|| ConversionError::Missing(format!("material file not found in FO76 archives: {mat_rel}")))?;

    let bgsm_data = bgsm::parse(&mat_bytes).map_err(|e| {
        let filename = mat_rel.rsplit('/').next().unwrap_or(&mat_rel);
        format!("failed to parse BGSM {filename}: {e}")
    })?;

    let diffuse_rel = normalize_texture_path(&bgsm_data.DiffuseTexture);
    let normal_rel = normalize_texture_path(&bgsm_data.NormalTexture);

    let spec_src = bgsm_data
        .SpecularTexture
        .as_deref()
        .filter(|s| !s.is_empty())
        .or_else(|| {
            if bgsm_data.SmoothSpecTexture.is_empty() {
                None
            } else {
                Some(bgsm_data.SmoothSpecTexture.as_str())
            }
        })
        .ok_or_else(|| {
            let filename = mat_rel.rsplit('/').next().unwrap_or(&mat_rel);
            format!("BGSM {filename}: missing specular texture (SpecularTexture and SmoothSpecTexture both empty)")
        })?;
    let spec_rel = normalize_texture_path(spec_src);

    let lighting_src = bgsm_data
        .LightingTexture
        .as_deref()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            let filename = mat_rel.rsplit('/').next().unwrap_or(&mat_rel);
            format!("BGSM {filename}: missing LightingTexture")
        })?;
    let lighting_rel = normalize_texture_path(lighting_src);

    let mat_out = resolver
        .extract_to(&mat_rel, extraction_root)
        .map_err(|e| ConversionError::context(format!("failed to extract material {mat_rel}: {e}"), e))?;
    let source_material_file = path_to_string(mat_out);

    let diffuse_out = resolver
        .extract_to(&diffuse_rel, extraction_root)
        .map_err(|e| ConversionError::context(format!("failed to extract diffuse for bgsm {mat_rel}: {e}"), e))?;
    let normal_out = resolver
        .extract_to(&normal_rel, extraction_root)
        .map_err(|e| ConversionError::context(format!("failed to extract normal for bgsm {mat_rel}: {e}"), e))?;
    let spec_out = resolver
        .extract_to(&spec_rel, extraction_root)
        .map_err(|e| ConversionError::context(format!("failed to extract specular for bgsm {mat_rel}: {e}"), e))?;
    let lighting_out = resolver
        .extract_to(&lighting_rel, extraction_root)
        .map_err(|e| ConversionError::context(format!("failed to extract lighting for bgsm {mat_rel}: {e}"), e))?;

    let label = if !ltex_eid.is_empty() {
        ltex_eid
    } else {
        mat_rel.rsplit('/').next().unwrap_or("Texture")
    };
    let prefix = join_manifest_path(output_prefix_root, &safe_name(label));
    let output_material_path = Some(material_path_for_output_prefix(&prefix));

    Ok((
        path_to_string(diffuse_out),
        path_to_string(normal_out),
        path_to_string(spec_out),
        path_to_string(lighting_out),
        String::new(), // no TXST form_key in BGSM path
        String::new(), // no TXST editor_id in BGSM path
        output_material_path,
        texture_field.to_owned(),
        source_material_file,
    ))
}

type MatBranchResult = (
    String,
    String,
    String,
    String,
    String,
    String,
    Option<String>,
    String,
    String,
);

/// Converts a Starfield `.mat` CDB material reference into the tuple `bgsm_branch` returns.
/// It goes through `sf_mat_bake` like NIF materials, so maps and layer stacks bake into the FO4 `_d`/`_n` pair.
/// Some terrain material classes bake to an empty normal slot, which is a valid "no texture" outcome.
fn mat_branch(
    texture_field: &str,
    materials_cdb_path: &Path,
    resolver: &Ba2Resolver,
    extraction_root: &Path,
    output_prefix_root: &str,
    ltex_eid: &str,
) -> Result<MatBranchResult, ConversionError> {
    let key = (extraction_root.to_path_buf(), materials_cdb_path.to_path_buf(), texture_field.to_owned());
    let [diffuse_out, normal_out, spec_out, source_material_file] = match resolver.baked_material(&key) {
        Some(files) => files,
        None => {
            let files = bake_mat_files(texture_field, materials_cdb_path, extraction_root)?;
            resolver.remember_baked_material(key, files.clone());
            files
        }
    };
    // The bake already wrote the final FO4 `_d`/`_n`/`_s` (the spec slot carries `_s`); with no FO76 lighting map the texture stage copies them.
    let lighting_out = String::new();

    let mat_rel = normalize_material_path(texture_field);
    let label = if !ltex_eid.is_empty() {
        ltex_eid
    } else {
        mat_rel.rsplit('/').next().unwrap_or("Texture")
    };
    let prefix = join_manifest_path(output_prefix_root, &safe_name(label));
    let output_material_path = Some(material_path_for_output_prefix(&prefix));

    Ok((
        diffuse_out,
        normal_out,
        spec_out,
        lighting_out,
        String::new(),
        String::new(),
        output_material_path,
        texture_field.to_owned(),
        source_material_file,
    ))
}

/// Bakes `texture_field` and writes its textures and BGSM under `extraction_root`; returns the
/// written diffuse, normal, smooth-spec and BGSM paths (an empty string for a slot the bake left empty).
fn bake_mat_files(
    texture_field: &str,
    materials_cdb_path: &Path,
    extraction_root: &Path,
) -> Result<[String; 4], ConversionError> {
    let material = materials_native::cdb_to_bgsm::project_material(materials_cdb_path, texture_field)
        .map_err(|e| ConversionError::context(format!("project CE2 material {texture_field}: {e}"), e))?;
    // The CDB sits at `<extracted>/materials/materialsbeta.cdb`; textures resolve beside it.
    let source_root = materials_cdb_path.parent().and_then(Path::parent).unwrap_or(Path::new(""));
    let converted = materials_native::sf_mat_bake::convert(&material, source_root, texture_field, "")
        .map_err(|e| ConversionError::context(format!("bake CE2 material {texture_field}: {e}"), e))?;
    let materials_native::sf_mat_bake::SfMaterial::Bgsm(bgsm_data) = &converted.material else {
        return Err(ConversionError::InvalidData(format!(
            "terrain material {texture_field} uses an effect shader model; FO4 terrain needs a lit material"
        )));
    };
    let bgsm_bytes = bgsm::write(bgsm_data);
    let mut written = HashMap::new();
    for texture in &converted.textures {
        let out = write_bytes_to_extraction_root(&texture.path, &texture.bytes, extraction_root)?;
        written.insert(texture.path.clone(), path_to_string(out));
    }
    let slot_file = |slot: &str| written.get(&format!("textures/{slot}")).cloned().unwrap_or_default();
    let diffuse_out = slot_file(&bgsm_data.DiffuseTexture);
    let normal_out = slot_file(&bgsm_data.NormalTexture);
    let spec_out = slot_file(&bgsm_data.SmoothSpecTexture);
    let bgsm_rel = format!("{}.bgsm", normalize_material_path(texture_field));
    let mat_out = write_bytes_to_extraction_root(&bgsm_rel, &bgsm_bytes, extraction_root)?;
    Ok([diffuse_out, normal_out, spec_out, path_to_string(mat_out)])
}

/// Writes `bytes` under `extraction_root` at `rel_path` in `Ba2Resolver::extract_to`'s layout, for material bytes from neither an archive nor the extracted tree.
fn write_bytes_to_extraction_root(
    rel_path: &str,
    bytes: &[u8],
    extraction_root: &Path,
) -> Result<PathBuf, ConversionError> {
    let normalized = super::ba2_resolver::normalize_rel_path_strict(rel_path)?;
    let out_path = extraction_root.join(normalized.replace('/', std::path::MAIN_SEPARATOR_STR));
    if let Some(parent) = out_path.parent() {
        fs::create_dir_all(parent).map_err(|e| ConversionError::context(format!("mkdir {}: {e}", parent.display()), e))?;
    }
    fs::write(&out_path, bytes).map_err(|e| ConversionError::context(format!("write {}: {e}", out_path.display()), e))?;
    Ok(out_path)
}

fn read_havok_data(fields: &[serde_json::Value]) -> (Option<u8>, Option<u8>) {
    let Some(hd) = field_value(fields, "HavokData") else {
        return (None, None);
    };
    // HavokData is a struct-dict: { "Friction": 30, "Restitution": 30 }; each value defaults to 30.
    let friction = Some(havok_field(hd, "Friction", 30));
    let restitution = Some(havok_field(hd, "Restitution", 30));
    (friction, restitution)
}

/// Reads a u8 field from a `HavokData` JSON object, accepting a JSON integer or a numeric string. Clamps
/// to `0..=255` and returns `default` when the key is missing or unparseable.
pub(crate) fn havok_field(havok: &serde_json::Value, key: &str, default: u8) -> u8 {
    let Some(v) = havok.get(key) else {
        return default;
    };
    let parsed = v
        .as_u64()
        .or_else(|| v.as_str().and_then(|s| s.trim().parse::<u64>().ok()));
    parsed.map(|n| n.min(255) as u8).unwrap_or(default)
}

fn read_material_type_object_id(fields: &[serde_json::Value]) -> Option<String> {
    let form_key_str = field_reference_form_key(fields, "MaterialType")?;
    let (_, object_id_text) = form_key_str.rsplit_once(':')?;
    let object_id = u32::from_str_radix(object_id_text.trim(), 16).ok()?;
    Some(format!("{:06X}", object_id & 0x00FF_FFFF))
}

fn path_to_string(path: PathBuf) -> String {
    path.to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every worldspace bakes the same terrain materials, so the second ask reuses the first bake and must return what a fresh bake does, byte-identical.
    #[test]
    fn a_repeat_terrain_material_reuses_the_bake_with_identical_output() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../extracted/starfield");
        let cdb = root.join("materials/materialsbeta.cdb");
        if !source_vfs::is_file(&cdb) {
            eprintln!("skipped: no extracted Starfield materials at {}", root.display());
            return;
        }
        let shared_root = tempfile::tempdir().unwrap();
        let shared = Ba2Resolver::open(shared_root.path()).unwrap();
        for name in ["RockWallRough01", "SandSmooth01"] {
            let field = format!(r"Materials\Terrain\{name}.mat");
            let first_started = std::time::Instant::now();
            let first = mat_branch(&field, &cdb, &shared, shared_root.path(), "Terrain/A", name).unwrap();
            let first_elapsed = first_started.elapsed();
            let repeat_started = std::time::Instant::now();
            let repeat = mat_branch(&field, &cdb, &shared, shared_root.path(), "Terrain/B", name).unwrap();
            let repeat_elapsed = repeat_started.elapsed();
            eprintln!("{name}: bake {first_elapsed:?}, reuse {repeat_elapsed:?}");

            let fresh_root = tempfile::tempdir().unwrap();
            let fresh_resolver = Ba2Resolver::open(fresh_root.path()).unwrap();
            let fresh = mat_branch(&field, &cdb, &fresh_resolver, fresh_root.path(), "Terrain/B", name).unwrap();
            let relative = |path: &str, root: &Path| {
                if path.is_empty() { (PathBuf::new(), Vec::new()) } else {
                    (Path::new(path).strip_prefix(root).unwrap().to_owned(), source_vfs::read(path).unwrap())
                }
            };
            for (reused, baked) in [(&repeat.0, &fresh.0), (&repeat.1, &fresh.1), (&repeat.8, &fresh.8)] {
                assert_eq!(relative(reused, shared_root.path()), relative(baked, fresh_root.path()), "{name}");
            }
            assert_eq!((&repeat.6, &repeat.7), (&fresh.6, &fresh.7), "{name}");
            assert_eq!((&first.0, &first.1, &first.8), (&repeat.0, &repeat.1, &repeat.8), "{name}");
            assert_ne!(first.6, repeat.6, "the output prefix still follows each worldspace");
        }
    }

    #[test]
    fn txst_texture_field_reads_direct_fields_and_textures_rgbas_entries() {
        use serde_json::json;
        let fields = vec![
            json!({ "Diffuse": "terrain/appalachia/foo_d.dds" }),
            json!({ "Specular": "terrain/appalachia/foo_s.dds" }),
        ];
        assert_eq!(
            txst_texture_field(&fields, &["Diffuse"]),
            Some("terrain/appalachia/foo_d.dds")
        );
        assert_eq!(
            txst_texture_field(&fields, &["Specular", "SmoothSpec"]),
            Some("terrain/appalachia/foo_s.dds")
        );
        let fields = vec![json!({
            "TexturesRgbAs": [{
                "Diffuse": "terrain\\appalachia\\foo_d.dds",
                "NormalGloss": "terrain\\appalachia\\foo_n.dds",
                "SmoothSpec": "terrain\\appalachia\\foo_s.dds",
                "Glow": "terrain\\appalachia\\foo_g.dds"
            }]
        })];
        assert_eq!(
            txst_texture_field(&fields, &["Diffuse"]),
            Some("terrain\\appalachia\\foo_d.dds")
        );
        assert_eq!(
            txst_texture_field(&fields, &["Specular", "SmoothSpec"]),
            Some("terrain\\appalachia\\foo_s.dds")
        );
        assert_eq!(
            txst_texture_field(&fields, &["Lighting", "Glow"]),
            Some("terrain\\appalachia\\foo_g.dds")
        );
    }
}
