//! Starfield `.mat` JSON reader.
//!
//! Loose coercions (`float(x)`, `int(x)`, `bool(x)`, `x or default`) are applied to `serde_json::Value`; a value
//! that cannot be coerced becomes a `ReadError`.

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::{Map, Value};

const LAYER_KEYS: [&str; 6] = ["Layer1", "Layer2", "Layer3", "Layer4", "Layer5", "Layer6"];

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct ReadError(pub String);

type Read<T> = std::result::Result<T, ReadError>;

fn fail<T>(what: &str) -> Read<T> {
    Err(ReadError(what.to_string()))
}

#[derive(Debug, Clone, PartialEq)]
pub struct LayerData {
    pub texture_paths: BTreeMap<String, String>,
    pub tint_color: Option<[f64; 3]>,
    pub opacity: f64,
    pub normal_intensity: f64,
    pub uv_channel: i64,
    pub uv_scale: [f64; 2],
    pub uv_offset: [f64; 2],
}

impl Default for LayerData {
    fn default() -> Self {
        Self {
            texture_paths: BTreeMap::new(),
            tint_color: None,
            opacity: 1.0,
            normal_intensity: 1.0,
            uv_channel: 0,
            uv_scale: [1.0, 1.0],
            uv_offset: [0.0, 0.0],
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct BlenderData {
    pub mode: String,
    pub mask_texture: Option<String>,
    pub vertex_color_channel: Option<String>,
    pub height_blend_threshold: f64,
    pub height_blend_factor: f64,
    pub mask_intensity: f64,
    pub blend_albedo: bool,
    pub blend_normal: bool,
    pub blend_metal: bool,
    pub blend_rough: bool,
    pub blend_ao: bool,
}

impl Default for BlenderData {
    fn default() -> Self {
        Self {
            mode: "linear".into(),
            mask_texture: None,
            vertex_color_channel: None,
            height_blend_threshold: 0.5,
            height_blend_factor: 1.0,
            mask_intensity: 1.0,
            blend_albedo: false,
            blend_normal: true,
            blend_metal: false,
            blend_rough: false,
            blend_ao: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AlphaSettings {
    pub has_opacity: bool,
    pub opacity_source_layer: i64,
    pub is_decal: bool,
    pub alpha_test_threshold: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DecalSettings {
    pub is_decal: bool,
    pub material_overall_alpha: f64,
    pub write_mask: i64,
    pub render_layer: i64,
    pub blend_mode: i64,
    pub is_projected: bool,
    pub use_parallax_occlusion: bool,
    pub parallax_scale: f64,
    pub max_parallax_steps: i64,
}

impl Default for DecalSettings {
    fn default() -> Self {
        Self {
            is_decal: false,
            material_overall_alpha: 1.0,
            write_mask: 0xFFFF_FFFF,
            render_layer: 0,
            blend_mode: 0,
            is_projected: false,
            use_parallax_occlusion: false,
            parallax_scale: 0.0,
            max_parallax_steps: 200,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct EmissiveSettings {
    pub is_enabled: bool,
    pub emissive_source_layer: i64,
    pub luminous_emittance: f64,
    pub adaptive_emittance: bool,
}

/// Game-independent reader output. `texture_paths` mirrors `layers[0].texture_paths` (a
/// backward-compatibility shortcut); `params` is always empty for `.mat`.
#[derive(Debug, Clone, PartialEq)]
pub struct MaterialData {
    pub texture_paths: BTreeMap<String, String>,
    pub material_model: String,
    pub layers: Vec<LayerData>,
    pub blenders: Vec<BlenderData>,
    pub alpha_settings: Option<AlphaSettings>,
    pub decal_settings: Option<DecalSettings>,
    pub emissive_settings: Option<EmissiveSettings>,
}

impl MaterialData {
    fn metallic_roughness() -> Self {
        Self {
            texture_paths: BTreeMap::new(),
            material_model: crate::material::MODEL_METALLIC_ROUGHNESS.to_string(),
            layers: Vec::new(),
            blenders: Vec::new(),
            alpha_settings: None,
            decal_settings: None,
            emissive_settings: None,
        }
    }
}

fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|x| x != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

fn truthy_or(v: Option<&Value>, default: bool) -> bool {
    v.map_or(default, truthy)
}

/// `float(x)`.
fn py_float(v: &Value) -> Read<f64> {
    match v {
        Value::Number(n) => n.as_f64().ok_or_else(|| ReadError("float() overflow".into())),
        Value::Bool(b) => Ok(f64::from(u8::from(*b))),
        Value::String(s) => s.trim().parse().map_err(|_| ReadError(format!("could not convert string to float: {s:?}"))),
        _ => fail("float() argument must be a string or a real number"),
    }
}

/// `int(x)`.
fn py_int(v: &Value) -> Read<i64> {
    match v {
        Value::Number(n) => match n.as_i64() {
            Some(i) => Ok(i),
            None => {
                let f = n.as_f64().filter(|f| f.is_finite()).ok_or_else(|| ReadError("int() of non-finite".into()))?;
                Ok(f.trunc() as i64)
            }
        },
        Value::Bool(b) => Ok(i64::from(*b)),
        Value::String(s) => s.trim().parse().map_err(|_| ReadError(format!("invalid literal for int(): {s:?}"))),
        _ => fail("int() argument must be a string or a real number"),
    }
}

/// `str(x)` for the scalar cases the reader can meet.
fn py_str(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => "None".into(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        other => other.to_string(),
    }
}

fn float_or(obj: &Map<String, Value>, key: &str, default: f64) -> Read<f64> {
    obj.get(key).map_or(Ok(default), py_float)
}

fn int_or(obj: &Map<String, Value>, key: &str, default: i64) -> Read<i64> {
    obj.get(key).map_or(Ok(default), py_int)
}

/// `value.get(...)` needs a dict.
fn as_dict<'a>(v: &'a Value, what: &str) -> Read<&'a Map<String, Value>> {
    v.as_object().ok_or_else(|| ReadError(format!("{what} is not a dict")))
}

/// `d.get(key) or {}` then used as a dict.
fn dict_or_empty<'a>(
    obj: &'a Map<String, Value>,
    key: &str,
    empty: &'a Map<String, Value>,
) -> Read<&'a Map<String, Value>> {
    match obj.get(key) {
        Some(v) if truthy(v) => as_dict(v, key),
        _ => Ok(empty),
    }
}

fn semantic_key(name: &str) -> String {
    match name.to_lowercase().as_str() {
        "albedo" => "diffuse".into(),
        "metalness" => "metallic".into(),
        "ambientocclusion" => "ao".into(),
        "emissive" => "glow".into(),
        other => other.to_string(),
    }
}

fn blend_mode(raw: &str) -> String {
    match raw {
        "lerp" | "linear" => "linear".into(),
        "additive" | "add" => "additive".into(),
        "positioncontrast" | "position_contrast" => "position_contrast".into(),
        "multiply" => "multiply".into(),
        "screen" => "screen".into(),
        other => other.to_string(),
    }
}

fn extract_textures(textures: &Value) -> Read<BTreeMap<String, String>> {
    let textures = as_dict(textures, "Textures")?;
    let mut out = BTreeMap::new();
    for (name, info) in textures {
        let Some(info) = info.as_object() else { continue };
        if truthy_or(info.get("UseReplacement"), false) {
            continue;
        }
        let file = info.get("File").cloned().unwrap_or_else(|| Value::String(String::new()));
        if !truthy(&file) {
            continue;
        }
        let Value::String(file) = file else { return fail("File is not a string") };
        out.insert(semantic_key(name), file.replace('\\', "/"));
    }
    Ok(out)
}

fn extract_layer(layer: &Value) -> Read<LayerData> {
    let layer = as_dict(layer, "layer")?;
    let empty_map = Map::new();
    let empty_textures = Value::Object(Map::new());
    let texture_paths = extract_textures(layer.get("Textures").unwrap_or(&empty_textures))?;

    let tint_color = match layer.get("TintColor") {
        Some(Value::Object(t)) => Some([float_or(t, "R", 1.0)?, float_or(t, "G", 1.0)?, float_or(t, "B", 1.0)?]),
        _ => None,
    };
    let opacity = float_or(layer, "Opacity", 1.0)?;

    let uv = dict_or_empty(layer, "UVStream", &empty_map)?;
    let uv_channel = match uv.get("Channel") {
        Some(v) if truthy(v) => py_int(v)?,
        _ => 0,
    };
    let scale = dict_or_empty(uv, "Scale", &empty_map)?;
    let offset = dict_or_empty(uv, "Offset", &empty_map)?;
    Ok(LayerData {
        texture_paths,
        tint_color,
        opacity,
        normal_intensity: 1.0,
        uv_channel,
        uv_scale: [float_or(scale, "x", 1.0)?, float_or(scale, "y", 1.0)?],
        uv_offset: [float_or(offset, "x", 0.0)?, float_or(offset, "y", 0.0)?],
    })
}

fn extract_blender(blender: &Map<String, Value>) -> Read<BlenderData> {
    let raw_mode = blender.get("BlendMode").map_or_else(|| "linear".to_string(), py_str).to_lowercase();
    let mode = blend_mode(raw_mode.trim());

    let mask_texture = match blender.get("MaskTexture") {
        Some(Value::Object(info)) => {
            let file = info.get("File").cloned().unwrap_or_else(|| Value::String(String::new()));
            if truthy(&file) && !truthy_or(info.get("UseReplacement"), false) {
                let Value::String(file) = file else { return fail("File is not a string") };
                Some(file.replace('\\', "/"))
            } else {
                None
            }
        }
        Some(Value::String(s)) if !s.is_empty() => Some(s.replace('\\', "/")),
        _ => None,
    };

    let vertex_color_channel = match blender.get("VertexColorChannel") {
        Some(Value::String(s)) if matches!(s.to_lowercase().as_str(), "r" | "g" | "b" | "a") => Some(s.to_lowercase()),
        _ => None,
    };

    Ok(BlenderData {
        mode,
        mask_texture,
        vertex_color_channel,
        height_blend_threshold: float_or(blender, "HeightBlendThreshold", 0.5)?,
        height_blend_factor: float_or(blender, "HeightBlendFactor", 1.0)?,
        mask_intensity: float_or(blender, "MaskIntensity", 1.0)?,
        blend_albedo: truthy_or(blender.get("BlendTextureAlbedo"), false),
        blend_normal: truthy_or(blender.get("BlendTextureNormal"), true),
        blend_metal: truthy_or(blender.get("BlendTextureMetal"), false),
        blend_rough: truthy_or(blender.get("BlendTextureRoughness"), false),
        blend_ao: truthy_or(blender.get("BlendTextureAo"), false),
    })
}

/// Layers and the blenders nested under every layer past the first (`Summary.LayerN.Blender`).
fn extract_layers(summary: &Map<String, Value>) -> Read<(Vec<LayerData>, Vec<BlenderData>)> {
    let mut layers = Vec::new();
    let mut blenders = Vec::new();
    let empty_map = Map::new();
    for (i, key) in LAYER_KEYS.iter().enumerate() {
        let Some(layer) = summary.get(*key).filter(|v| !v.is_null()) else { continue };
        layers.push(extract_layer(layer)?);
        if i > 0 {
            blenders.push(extract_blender(dict_or_empty(as_dict(layer, "layer")?, "Blender", &empty_map)?)?);
        }
    }
    Ok((layers, blenders))
}

type ObjectsSection = (Option<AlphaSettings>, Option<DecalSettings>, Option<EmissiveSettings>, BTreeMap<i64, f64>);

fn extract_objects_section(raw: &Map<String, Value>) -> Read<ObjectsSection> {
    let mut alpha = None;
    let mut decal = None;
    let mut emissive = None;
    let mut normal_intensities = BTreeMap::new();
    let objects = match raw.get("Objects") {
        None => return Ok((None, None, None, normal_intensities)),
        Some(v) if !truthy(v) => return Ok((None, None, None, normal_intensities)),
        Some(Value::Array(a)) => a,
        Some(_) => return fail("Objects is not iterable"),
    };

    for obj in objects {
        let Some(obj) = obj.as_object() else { continue };
        let obj_type = [obj.get("Type"), obj.get("type")]
            .into_iter()
            .flatten()
            .find(|v| truthy(v))
            .map_or_else(String::new, py_str);
        let data = match obj.get("Data") {
            Some(d) => as_dict(d, "Data")?,
            None => obj,
        };

        if obj_type.contains("AlphaSettingsComponent") {
            alpha = Some(AlphaSettings {
                has_opacity: truthy_or(data.get("HasOpacity"), false),
                opacity_source_layer: int_or(data, "OpacitySourceLayer", 0)?,
                is_decal: truthy_or(data.get("IsDecal"), false),
                alpha_test_threshold: float_or(data, "AlphaTestThreshold", 0.5)?,
            });
        } else if obj_type.contains("DecalSettingsComponent") {
            decal = Some(DecalSettings {
                is_decal: truthy_or(data.get("IsDecal"), false),
                material_overall_alpha: float_or(data, "MaterialOverallAlpha", 1.0)?,
                write_mask: int_or(data, "WriteMask", 0xFFFF_FFFF)?,
                render_layer: int_or(data, "RenderLayer", 0)?,
                blend_mode: int_or(data, "BlendMode", 0)?,
                is_projected: truthy_or(data.get("IsProjected"), false),
                use_parallax_occlusion: truthy_or(data.get("UseParallaxOcclusionMapping"), false),
                parallax_scale: float_or(data, "ParallaxOcclusionScale", 0.0)?,
                max_parallax_steps: int_or(data, "MaxParallaxOcclusionSteps", 200)?,
            });
        } else if obj_type.contains("EmissiveSettingsComponent") {
            emissive = Some(EmissiveSettings {
                is_enabled: truthy_or(data.get("IsEnabled"), false),
                emissive_source_layer: int_or(data, "EmissiveSourceLayer", 0)?,
                luminous_emittance: float_or(data, "LuminousEmittance", 0.0)?,
                adaptive_emittance: truthy_or(data.get("AdaptiveEmittance"), false),
            });
        } else if obj_type.contains("TextureSet") || obj_type.contains("LayeredMaterial") {
            extract_normal_intensities(data, &mut normal_intensities)?;
        }
    }
    Ok((alpha, decal, emissive, normal_intensities))
}

fn extract_normal_intensities(data: &Map<String, Value>, result: &mut BTreeMap<i64, f64>) -> Read<()> {
    let layer_index = match data.get("LayerIndex").or_else(|| data.get("layerIndex")) {
        Some(v) => py_int(v)?,
        None => 0,
    };
    let Some(Value::Object(textures)) = data.get("Textures") else { return Ok(()) };
    for (name, info) in textures {
        let Some(info) = info.as_object() else { continue };
        if name.to_lowercase() != "normal" {
            continue;
        }
        if let Some(param) = info.get("FloatParam").or_else(|| info.get("floatParam")).filter(|v| !v.is_null()) {
            result.insert(layer_index, py_float(param)?);
        }
    }
    Ok(())
}

/// Deep merge, `child` wins on conflict.
fn merge_mat(parent: &Map<String, Value>, child: &Map<String, Value>) -> Map<String, Value> {
    let mut result = Map::new();
    for (key, value) in child {
        let merged = match (parent.get(key), value) {
            (Some(Value::Object(p)), Value::Object(c)) => Value::Object(merge_mat(p, c)),
            _ => value.clone(),
        };
        result.insert(key.clone(), merged);
    }
    for (key, value) in parent {
        if !child.contains_key(key) {
            result.insert(key.clone(), value.clone());
        }
    }
    result
}

fn load_raw_json(path: &Path) -> Option<Map<String, Value>> {
    match serde_json::from_slice(&source_vfs::read(path).ok()?) {
        Ok(Value::Object(map)) => Some(map),
        _ => None,
    }
}

/// A `.mat` file with its `Import` chain merged in. An unreadable or non-JSON file gives an empty
/// metallic-roughness material; structural surprises are errors.
pub fn read_mat_json(path: &Path) -> Read<MaterialData> {
    let parsed = source_vfs::read(path).ok().and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
    let Some(parsed) = parsed else {
        log::warn!("Failed to read .mat file {}", path.display());
        return Ok(MaterialData::metallic_roughness());
    };
    let mut raw = as_dict(&parsed, ".mat root")?.clone();

    let imports = match raw.get("Import") {
        None => Vec::new(),
        Some(Value::Array(a)) => a.clone(),
        Some(_) => return fail("Import is not iterable"),
    };
    for import in imports {
        let Value::String(import) = import else { return fail("Import entry is not a path") };
        let mut import_path = Path::new(&import).to_path_buf();
        if !import_path.is_absolute() {
            import_path = path.parent().unwrap_or(Path::new("")).join(import_path);
        }
        if source_vfs::exists(&import_path)
            && let Some(parent) = load_raw_json(&import_path)
        {
            raw = merge_mat(&parent, &raw);
        }
    }

    let file_name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    build_material_data(&raw, Some(&file_name))
}

/// Builds the reader output. `file_name` is `Some` for the file reader, which also reads the Objects section and
/// applies the decal heuristic; the archive-bytes path does neither.
fn build_material_data(raw: &Map<String, Value>, file_name: Option<&str>) -> Read<MaterialData> {
    let empty_map = Map::new();
    let summary = match raw.get("Summary") {
        None => &empty_map,
        Some(v) => as_dict(v, "Summary")?,
    };
    let (mut layers, blenders) = extract_layers(summary)?;
    let texture_paths = layers.first().map(|l| l.texture_paths.clone()).unwrap_or_default();

    let mut data = MaterialData {
        texture_paths,
        material_model: crate::material::MODEL_METALLIC_ROUGHNESS.to_string(),
        layers: Vec::new(),
        blenders,
        alpha_settings: None,
        decal_settings: None,
        emissive_settings: None,
    };

    if let Some(file_name) = file_name {
        let (alpha, decal, emissive, normal_intensities) = extract_objects_section(raw)?;
        data.alpha_settings = alpha;
        data.decal_settings = decal;
        data.emissive_settings = emissive;
        for (index, intensity) in normal_intensities {
            if let Some(layer) = usize::try_from(index).ok().and_then(|i| layers.get_mut(i)) {
                layer.normal_intensity = intensity;
            }
        }

        // Decal-ness often exists only on the imported parent shader model, which may be missing.
        let filename_l = match raw.get("Filename") {
            Some(v) if truthy(v) => py_str(v),
            _ => file_name.to_string(),
        }
        .to_lowercase();
        let mut parent_imports: Vec<String> = match raw.get("Import") {
            Some(Value::Array(a)) => a.iter().map(|p| py_str(p).to_lowercase()).collect(),
            _ => Vec::new(),
        };
        let layer1_parent = match summary.get("Layer1") {
            None => String::new(),
            Some(v) => as_dict(v, "Layer1")?.get("Parent").map_or_else(String::new, py_str),
        };
        parent_imports.push(layer1_parent.to_lowercase());
        if filename_l.contains("decal") || parent_imports.iter().any(|p| p.contains("decal")) {
            data.decal_settings.get_or_insert_with(DecalSettings::default).is_decal = true;
            let alpha = data.alpha_settings.get_or_insert(AlphaSettings {
                has_opacity: true,
                opacity_source_layer: 0,
                is_decal: true,
                alpha_test_threshold: 0.5,
            });
            alpha.has_opacity = true;
            alpha.is_decal = true;
        }
    }
    data.layers = layers;
    Ok(data)
}

fn non_empty(data: MaterialData) -> Option<MaterialData> {
    (!data.texture_paths.is_empty() || !data.layers.is_empty()).then_some(data)
}

/// Parses a loose file; `None` when the reader fails or finds nothing.
pub fn parse_mat_file(path: &Path) -> Option<MaterialData> {
    non_empty(read_mat_json(path).ok()?)
}

/// Parses archive bytes: layers and blenders only.
pub fn parse_mat_bytes(bytes: &[u8]) -> Option<MaterialData> {
    let parsed: Value = serde_json::from_slice(bytes).ok()?;
    non_empty(build_material_data(parsed.as_object()?, None).ok()?)
}
