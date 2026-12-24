//! FO4, FO76 and Skyrim material build. Defaulted values treat zero as missing, as `num_or` does. Shader flags
//! are packed integers in every parsed NIF, so the flag-name list branches (falloff, double-sided, effect
//! lighting) are not ported.

use std::collections::{BTreeMap, HashMap};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::PathBuf;
use std::sync::Arc;

use materials::bgem::{self, BgemData};
use materials::bgsm::{self, BgsmData};
use nif_core::model::{NifBlock, NifFile, NifValue};
use nif_core::schema::SCHEMA;

use super::readers::{self, MaterialData};
use super::{MODEL_METALLIC_ROUGHNESS, Material, ShadingModel, fo3, oblivion, starfield};
use crate::families::GameId;
use crate::gpu::Gpu;
use crate::texture::{AssetContext, ResolvedTexture, TextureCache};

const SLOT_DIFFUSE: usize = 0;
const SLOT_NORMAL: usize = 1;
const SLOT_GLOW: usize = 2;
const SLOT_GREYSCALE: usize = 3;
const SLOT_CUBEMAP: usize = 4;
const SLOT_ENVMASK: usize = 5;
const SLOT_INNER_LAYER: usize = 6;
const SLOT_SPECULAR: usize = 7;
const SLOT_REFLECTIVITY: usize = 9;
const SLOT_LIGHTING: usize = 10;

const FO76_TEXTURE_ARRAY_SLOTS: [(usize, &str); 4] =
    [(SLOT_DIFFUSE, "diffuse"), (SLOT_NORMAL, "normal"), (SLOT_REFLECTIVITY, "reflectivity"), (SLOT_LIGHTING, "lighting")];

const MAX_MATERIAL_CACHE: usize = 256;

/// A parsed BGSM, BGEM or Starfield `.mat` material file.
#[derive(Debug)]
pub enum MaterialFile {
    Bgsm(Box<BgsmData>),
    Bgem(Box<BgemData>),
    Mat(Box<MaterialData>),
}

/// Texture paths and parameters of parsed material files, keyed by resolved source and shared across
/// NIF loads (a hit skips the sibling-texture lookups).
#[derive(Debug, Default)]
pub struct MaterialCache {
    parsed: HashMap<String, Option<TexturePaths>>,
}

impl MaterialCache {
    pub fn invalidate(&mut self, keys: &[String]) {
        for key in keys {
            self.parsed.remove(key);
        }
    }

    pub fn clear(&mut self) {
        self.parsed.clear();
    }

    fn put(&mut self, key: String, value: Option<TexturePaths>) {
        // shortcut: wipe instead of evicting the oldest entry; fine for a cache this cheap to refill.
        if self.parsed.len() >= MAX_MATERIAL_CACHE {
            self.parsed.clear();
        }
        self.parsed.insert(key, value);
    }
}

/// Semantic slot -> texture path, plus the material file and its palette hints.
#[derive(Debug, Default, Clone)]
pub struct TexturePaths {
    pub paths: BTreeMap<String, String>,
    pub grayscale_to_palette_color: bool,
    pub palette_scale: Option<f32>,
    pub file: Option<Arc<MaterialFile>>,
}

impl TexturePaths {
    pub fn get(&self, slot: &str) -> &str {
        self.paths.get(slot).map_or("", String::as_str)
    }

    fn set(&mut self, slot: &str, path: impl Into<String>) {
        self.paths.insert(slot.to_string(), path.into());
    }
}

pub(super) struct Env<'a> {
    pub(super) textures: &'a mut TextureCache,
    pub(super) materials: &'a mut MaterialCache,
    pub(super) assets: &'a AssetContext,
    pub(super) requested: &'a mut Vec<String>,
}

impl Env<'_> {
    fn resolve(&mut self, path: &str) -> Option<ResolvedTexture> {
        self.requested.push(path.to_string());
        self.textures.resolve_texture_path(self.assets, path)
    }

    pub(super) fn load(&mut self, gpu: &Gpu, path: &str) -> Option<Arc<crate::texture::Texture2d>> {
        self.requested.push(path.to_string());
        self.textures.load_texture_path(gpu, self.assets, path).ok()
    }
}

pub(super) fn f64_of(v: &NifValue) -> Option<f64> {
    match v {
        NifValue::Float(f) => Some(*f),
        NifValue::Int(i) => Some(*i as f64),
        NifValue::UInt(u) => Some(*u as f64),
        NifValue::Bool(b) => Some(f64::from(u8::from(*b))),
        _ => None,
    }
}

/// `value` as f32, or `default` when it is missing or zero.
pub(super) fn num_or(v: Option<&NifValue>, default: f64) -> f32 {
    match v.and_then(f64_of) {
        Some(x) if x != 0.0 => x as f32,
        _ => default as f32,
    }
}

fn string_of(v: Option<&NifValue>) -> String {
    match v {
        Some(NifValue::String(s) | NifValue::Char(s)) => s.clone(),
        _ => String::new(),
    }
}

pub(super) fn ref_id(v: Option<&NifValue>) -> i64 {
    match v {
        Some(NifValue::Ref(r)) => i64::from(*r),
        Some(NifValue::Int(i)) => *i,
        Some(NifValue::UInt(u)) => *u as i64,
        _ => -1,
    }
}

fn numbers(items: &[NifValue]) -> Vec<f32> {
    items.iter().filter_map(f64_of).map(|x| x as f32).collect()
}

fn components(v: Option<&NifValue>, keys: &[&str], default: f32) -> Option<Vec<f32>> {
    match v? {
        NifValue::Struct(m) => {
            Some(keys.iter().map(|k| m.get(*k).and_then(f64_of).map_or(default, |x| x as f32)).collect())
        }
        NifValue::Color3(c) | NifValue::Vec3(c) => Some(c.to_vec()),
        NifValue::Color4(c) | NifValue::Vec4(c) => Some(c.to_vec()),
        NifValue::Array(items) => Some(numbers(items)).filter(|n| n.len() >= 3),
        _ => None,
    }
}

pub(super) fn rgb(v: Option<&NifValue>, default: f32) -> Option<[f32; 3]> {
    let c = components(v, &["r", "g", "b"], default)?;
    (c.len() >= 3).then(|| [c[0], c[1], c[2]])
}

fn trim_nul(s: &str) -> String {
    s.trim_end_matches('\0').to_string()
}

fn opt_str(s: &Option<String>) -> String {
    s.as_deref().map(trim_nul).unwrap_or_default()
}

/// The block field, else the FO76 nested `Shader Property Data`.
fn shader_field<'a>(shader: &'a NifBlock, name: &str) -> Option<&'a NifValue> {
    if let Some(v) = shader.get_field(name) {
        return Some(v);
    }
    let NifValue::Struct(data) = shader.get_field("Shader Property Data")? else {
        return None;
    };
    let nested = match name {
        "Shader Flags 1" => "SF1",
        "Shader Flags 2" => "SF2",
        other => other,
    };
    data.get(nested)
}

pub(super) fn flags_of(v: Option<&NifValue>) -> u64 {
    v.map_or(0, |v| v.as_i64() as u64)
}

fn is_texture_collectable_shape(type_name: &str) -> bool {
    ["BSTriShape", "NiTriShape", "NiTriStrips"].iter().any(|base| SCHEMA.is_subtype_of(type_name, base))
}

/// Resolves a shape's property from a direct ref field, else from the legacy `Properties` list.
pub(super) fn shape_property_block<'a>(
    nif: &'a NifFile,
    shape: &NifBlock,
    field: &str,
    property_type: &str,
) -> Option<&'a NifBlock> {
    let direct = ref_id(shape.get_field(field));
    if direct >= 0
        && let Some(block) = usize::try_from(direct).ok().and_then(|i| nif.get_block(i))
    {
        return Some(block);
    }
    let NifValue::Array(props) = shape.get_field("Properties")? else {
        return None;
    };
    props.iter().find_map(|prop| {
        let block = usize::try_from(ref_id(Some(prop))).ok().and_then(|i| nif.get_block(i))?;
        (SCHEMA.is_subtype_of(&block.type_name, property_type) || block.type_name == property_type)
            .then_some(block)
    })
}

/// `(alpha_flags, alpha_threshold, blend_src, blend_dst)` from the shape's NiAlphaProperty.
pub(super) fn extract_alpha_flags(nif: &NifFile, shape: &NifBlock) -> (u32, f32, u32, u32) {
    let Some(alpha) = shape_property_block(nif, shape, "Alpha Property", "NiAlphaProperty") else {
        return (0, 0.0, 0, 0);
    };
    let flags = flags_of(alpha.get_field("Flags")) as u32;
    let test_enabled = (flags >> 9) & 1 != 0;
    let test_func = (flags >> 10) & 7;
    let blend_enabled = flags & 1;
    let threshold = if test_enabled { num_or(alpha.get_field("Threshold"), 128.0) } else { 0.0 };
    (test_func | (blend_enabled << 3), threshold / 255.0, (flags >> 1) & 0xF, (flags >> 5) & 0xF)
}

fn material_name(shader: &NifBlock) -> (String, String) {
    let name = string_of(shader.get_field("Name")).trim().trim_end_matches('\0').to_string();
    let lower = name.to_lowercase();
    (name, lower)
}

fn is_material_file_name(lower: &str) -> bool {
    [".bgsm", ".bgem", ".mat"].iter().any(|ext| lower.ends_with(ext))
}

fn resolve_material_file(env: &mut Env, name: &str) -> Option<ResolvedTexture> {
    env.resolve(name).or_else(|| env.resolve(&format!("Materials/{name}")))
}

fn material_cache_key(lower_name: &str, resolved: &ResolvedTexture) -> String {
    match resolved {
        ResolvedTexture::File(p) => format!("file:{}", p.to_string_lossy().to_lowercase().replace('/', "\\")),
        ResolvedTexture::Bytes(b) => {
            let mut h = DefaultHasher::new();
            b.hash(&mut h);
            format!("ba2:{lower_name}:{:016x}", h.finish())
        }
    }
}

fn infer_sibling_texture_path(env: &mut Env, texture_path: &str, from: &str, to: &str) -> String {
    if texture_path.is_empty() {
        return String::new();
    }
    let clean = texture_path.replace('\\', "/").trim().trim_end_matches('\0').to_string();
    if !clean.to_lowercase().ends_with(from) {
        return String::new();
    }
    let candidate = format!("{}{to}", &clean[..clean.len() - from.len()]);
    if env.resolve(&candidate).is_some() { candidate } else { String::new() }
}

fn parse_material_file(lower_name: &str, resolved: &ResolvedTexture) -> Option<Arc<MaterialFile>> {
    if lower_name.ends_with(".mat") {
        let data = match resolved {
            ResolvedTexture::File(p) => readers::parse_mat_file(p),
            ResolvedTexture::Bytes(b) => readers::parse_mat_bytes(b),
        };
        return data.map(|d| Arc::new(MaterialFile::Mat(Box::new(d))));
    }
    let bytes = match resolved {
        ResolvedTexture::File(p) => source_vfs::read(p).ok()?,
        ResolvedTexture::Bytes(b) => b.clone(),
    };
    if lower_name.ends_with(".bgem") {
        return bgem::parse(&bytes).ok().map(|d| Arc::new(MaterialFile::Bgem(Box::new(d))));
    }
    bgsm::parse(&bytes).ok().map(|d| Arc::new(MaterialFile::Bgsm(Box::new(d))))
}

fn paths_from_file(env: &mut Env, file: &Arc<MaterialFile>) -> TexturePaths {
    let mut out = TexturePaths { file: Some(file.clone()), ..TexturePaths::default() };
    match &**file {
        MaterialFile::Bgsm(d) => {
            let pbr = d.PBR.unwrap_or(false);
            let diffuse = trim_nul(&d.DiffuseTexture);
            let reflectivity = opt_str(&d.SpecularTexture);
            let smooth_spec = trim_nul(&d.SmoothSpecTexture);
            let specular = if !smooth_spec.is_empty() || pbr { smooth_spec } else { reflectivity.clone() };
            let mut glow = opt_str(&d.GlowTexture);
            if pbr && glow.is_empty() {
                glow = infer_sibling_texture_path(env, &diffuse, "_d.dds", "_g.dds");
            }
            out.set("diffuse", diffuse);
            out.set("normal", trim_nul(&d.NormalTexture));
            out.set("specular", specular);
            out.set("glow", glow);
            out.set("reflectivity", reflectivity);
            out.set("lighting", opt_str(&d.LightingTexture));
            out.set("greyscale", trim_nul(&d.GreyscaleTexture));
            out.set("cubemap", opt_str(&d.EnvmapTexture));
            out.set("inner_layer", opt_str(&d.InnerLayerTexture));
            out.set("wrinkles", opt_str(&d.WrinklesTexture));
            out.set("displacement", opt_str(&d.DisplacementTexture));
            out.set("flow", opt_str(&d.FlowTexture));
            out.set("distance_field_alpha", opt_str(&d.DistanceFieldAlphaTexture));
            out.grayscale_to_palette_color = d.header.grayscale_to_palette_color;
            out.palette_scale = Some(d.GrayscaleToPaletteScale);
        }
        MaterialFile::Bgem(d) => {
            out.set("diffuse", trim_nul(&d.BaseTexture));
            out.set("normal", trim_nul(&d.NormalTexture));
            out.set("specular", opt_str(&d.SpecularTexture));
            out.set("glow", opt_str(&d.GlowTexture));
            out.set("lighting", opt_str(&d.LightingTexture));
            out.set("greyscale", trim_nul(&d.GrayscaleTexture));
            out.set("cubemap", trim_nul(&d.EnvmapTexture));
            out.set("envmask", trim_nul(&d.EnvmapMaskTexture));
            out.set("glass_roughness_scratch", opt_str(&d.GlassRoughnessScratch));
            out.set("glass_dirt_overlay", opt_str(&d.GlassDirtOverlay));
            out.grayscale_to_palette_color = d.header.grayscale_to_palette_color;
            out.palette_scale = Some(1.0);
        }
        MaterialFile::Mat(d) => {
            // `ambientocclusion` is also read, a key the `.mat` reader never produces (it maps to `ao`).
            for (slot, key) in [("diffuse", "diffuse"), ("normal", "normal"), ("specular", "roughness"), ("metallic", "metallic"), ("glow", "glow"), ("opacity", "opacity")] {
                out.set(slot, d.texture_paths.get(key).cloned().unwrap_or_default());
            }
            out.palette_scale = Some(1.0);
        }
    }
    out
}

fn texture_set_paths(nif: &NifFile, shader: &NifBlock, out: &mut TexturePaths) {
    let Some(set) = usize::try_from(ref_id(shader_field(shader, "Texture Set"))).ok().and_then(|i| nif.get_block(i))
    else {
        return;
    };
    let Some(NifValue::Array(slots)) = set.get_field("Textures") else {
        return;
    };
    let slot_names = [
        (SLOT_DIFFUSE, "diffuse"),
        (SLOT_NORMAL, "normal"),
        (SLOT_GLOW, "glow"),
        (SLOT_GREYSCALE, "greyscale"),
        (SLOT_CUBEMAP, "cubemap"),
        (SLOT_ENVMASK, "envmask"),
        (SLOT_INNER_LAYER, "inner_layer"),
        (SLOT_SPECULAR, "specular"),
        (SLOT_REFLECTIVITY, "reflectivity"),
        (SLOT_LIGHTING, "lighting"),
    ];
    for (slot, name) in slot_names {
        if let Some(value) = slots.get(slot) {
            out.set(name, string_of(Some(value)));
        }
    }
}

/// The material file named by the shader wins, else the NIF's own slots.
pub(super) fn get_texture_paths(env: &mut Env, nif: &NifFile, shader: &NifBlock) -> TexturePaths {
    let (name, lower) = material_name(shader);
    if !name.is_empty()
        && is_material_file_name(&lower)
        && let Some(resolved) = resolve_material_file(env, &name)
    {
        let key = material_cache_key(&lower, &resolved);
        let parsed = match env.materials.parsed.get(&key) {
            Some(cached) => cached.clone(),
            None => {
                if let ResolvedTexture::File(p) = &resolved {
                    env.textures.remember_material_source(&key, &p.to_string_lossy());
                }
                let parsed = parse_material_file(&lower, &resolved).map(|file| paths_from_file(env, &file));
                env.materials.put(key, parsed.clone());
                parsed
            }
        };
        if let Some(paths) = parsed {
            return paths;
        }
    }

    let mut out = TexturePaths::default();
    if shader.type_name.contains("BSEffectShaderProperty") {
        out.set("diffuse", string_of(shader.get_field("Source Texture")));
        out.set("normal", string_of(shader.get_field("Normal Texture")));
        out.set("cubemap", string_of(shader.get_field("Env Map Texture")));
        out.set("greyscale", string_of(shader.get_field("Greyscale Texture")));
        out.set("specular", string_of(shader.get_field("Env Mask Texture")));
    } else if let Some(file) = shader.get_field("File Name") {
        out.set("diffuse", string_of(Some(file)));
    } else {
        texture_set_paths(nif, shader, &mut out);
    }
    out
}

/// Texture paths of one slice of an FO76 texture-array shader.
pub fn fo76_texture_array_paths(shader: &NifBlock, slice: usize) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let Some(NifValue::Struct(data)) = shader.get_field("Shader Property Data") else {
        return out;
    };
    if data.get("Has Texture Arrays").is_none_or(|v| v.as_i64() == 0) {
        return out;
    }
    let Some(NifValue::Array(arrays)) = data.get("Texture Arrays") else {
        return out;
    };
    for (slot, semantic) in FO76_TEXTURE_ARRAY_SLOTS {
        let Some(NifValue::Struct(entry)) = arrays.get(slot) else { continue };
        let Some(NifValue::Array(paths)) = entry.get("Texture Array") else { continue };
        if let Some(NifValue::String(path)) = paths.get(slice)
            && !path.is_empty()
        {
            out.insert(semantic.to_string(), path.clone());
        }
    }
    out
}

fn build_effect_material(mat: &mut Material, shader: &NifBlock) {
    mat.is_effect_shader = true;
    if mat.alpha_flags == 0 && mat.blend_src == 0 && mat.blend_dst == 0 {
        mat.alpha_flags |= 8;
    }
    if let Some(c) = components(shader.get_field("Base Color"), &["r", "g", "b", "a"], 1.0)
        && c.len() >= 3
    {
        mat.emissive_color = [c[0], c[1], c[2], c.get(3).copied().unwrap_or(1.0)];
    }
    mat.emissive_mult = num_or(shader.get_field("Base Color Scale"), 1.0);
    mat.falloff_params = [
        num_or(shader.get_field("Falloff Start Angle"), 1.0),
        num_or(shader.get_field("Falloff Stop Angle"), 0.0),
        num_or(shader.get_field("Falloff Start Opacity"), 1.0),
        num_or(shader.get_field("Falloff Stop Opacity"), 0.0),
    ];
    mat.falloff_depth = num_or(shader.get_field("Soft Falloff Depth"), 1.0);
    mat.env_reflection = num_or(shader.get_field("Environment Map Scale"), 1.0);
    mat.uv_scale_offset = shader_uv_scale_offset(shader);
}

/// `UV Scale` and `UV Offset` of a shader property as `[scale u, scale v, offset u, offset v]`.
fn shader_uv_scale_offset(shader: &NifBlock) -> [f32; 4] {
    let uv = |field: &str, upper: &str, lower: &str, default: f32| match shader_field(shader, field) {
        Some(NifValue::Struct(m)) => {
            m.get(upper).or_else(|| m.get(lower)).and_then(f64_of).map_or(default, |x| x as f32)
        }
        _ => default,
    };
    [uv("UV Scale", "U", "u", 1.0), uv("UV Scale", "V", "v", 1.0), uv("UV Offset", "U", "u", 0.0), uv("UV Offset", "V", "v", 0.0)]
}

/// The game takes a material file's UV transform over the NIF's copy of it.
fn material_file_uv_scale_offset(header: &materials::base::BaseHeader) -> [f32; 4] {
    [header.u_scale, header.v_scale, header.u_offset, header.v_offset]
}

fn build_lighting_material(mat: &mut Material, shader: &NifBlock) {
    mat.spec_color = rgb(shader_field(shader, "Specular Color"), 1.0).unwrap_or([1.0; 3]);
    mat.spec_strength = num_or(shader_field(shader, "Specular Strength"), 1.0);
    mat.glossiness = match (shader_field(shader, "Glossiness"), shader_field(shader, "Smoothness")) {
        (Some(g), _) => f64_of(g).unwrap_or(0.0) as f32 / 100.0,
        (None, Some(s)) => f64_of(s).unwrap_or(0.0) as f32,
        (None, None) => 0.8,
    };
    mat.fresnel_power = num_or(shader_field(shader, "Fresnel Power"), 5.0);
    mat.uv_scale_offset = shader_uv_scale_offset(shader);
    let sf1 = flags_of(shader_field(shader, "Shader Flags 1"));
    mat.has_palette = sf1 & (1 << 4) != 0;
    mat.has_emit = sf1 & (1 << 22) != 0;
    mat.palette_scale = num_or(shader_field(shader, "Grayscale to Palette Scale"), 1.0);
    mat.glow_color = rgb(shader_field(shader, "Emissive Color"), 0.0).unwrap_or([0.0; 3]);
    mat.glow_mult = num_or(shader_field(shader, "Emissive Multiple"), 1.0);
    lit_extras_from_nif(mat, shader, sf1);
}

/// FO4's default player skin tone (`HumanSkinBase02`, the Player record's QNAM): the game always replaces the
/// mesh's tint with an actor's, so a viewer without an actor uses this one (fo4-lightbox engine notes section 14).
const FO4_DEFAULT_SKIN_TONE: [f32; 4] = [0.914, 0.855, 0.847, 1.0];

/// Hair tint for FO4 hair without an actor: the default NPC hair colour. `HumanRace` (Fallout4.esm 013746) names
/// `HairColor01LightRed` (0A0439, "Ginger") as both default hair colours. That CLFM is a remapping index (0.988)
/// into the race's `HairColor_Lgrad_d.dds`; this is the mean of that row (row 505 of 512), as gamma values.
/// The engine writes the index into the material's palette scale and leaves the RGB tint alone
/// (`BSFaceGenUtils::PrepareHeadPartForShaders`), so gradient hair (`_LGrad` greyscale-to-palette, authored at
/// that same 0.988) takes its colour from the palette row instead: weight 0.
const FO4_DEFAULT_HAIR_COLOR: [f32; 3] = [0.435, 0.305, 0.204];

/// Shader-type ids of BSLightingShaderProperty (nif.xml `BSLightingShaderType`).
mod shader_type {
    pub const ENVIRONMENT_MAP: u32 = 1;
    pub const GLOW: u32 = 2;
    pub const FACEGEN: u32 = 4;
    pub const SKIN_TINT: u32 = 5;
    pub const HAIR_TINT: u32 = 6;
    pub const MULTILAYER_PARALLAX: u32 = 11;
    pub const EYE_ENVMAP: u32 = 16;
}

/// The lit-shader inputs of a NIF shader property (Skyrim flags when it carries `Glossiness`, FO4 flags otherwise).
fn lit_extras_from_nif(mat: &mut Material, shader: &NifBlock, sf1: u64) {
    let sf2 = flags_of(shader_field(shader, "Shader Flags 2"));
    let kind = shader_field(shader, "Shader Type").map_or(0, |v| v.as_i64() as u32);
    let bit = |flags: u64, n: u32| flags & (1 << n) != 0;
    mat.double_sided = bit(sf2, 4);
    let field = |name: &str, default: f64| num_or(shader_field(shader, name), default);
    let lit = &mut mat.lit;
    lit.specular_enabled = bit(sf1, 0);
    lit.model_space_normals = bit(sf1, 12);
    lit.tree_anim = bit(sf2, 29);
    lit.material_alpha = field("Alpha", 1.0);
    lit.env_mapping = bit(sf1, 7)
        || bit(sf1, 17)
        || matches!(kind, shader_type::ENVIRONMENT_MAP | shader_type::MULTILAYER_PARALLAX | shader_type::EYE_ENVMAP);
    mat.env_map_scale = match kind {
        shader_type::EYE_ENVMAP => field("Eye Cubemap Scale", 1.3),
        shader_type::MULTILAYER_PARALLAX => field("Parallax Envmap Strength", 1.0),
        _ => field("Environment Map Scale", 1.0),
    };
    let tint = |name: &str| rgb(shader_field(shader, name), 1.0).map(|c| [c[0], c[1], c[2], 1.0]);
    if shader_field(shader, "Glossiness").is_some() {
        lit.soft_lighting_on = bit(sf2, 25);
        lit.soft_lighting = field("Lighting Effect 1", 0.3);
        lit.rim_lighting = bit(sf2, 26);
        lit.rim_power = field("Lighting Effect 2", 2.0);
        lit.back_lighting = bit(sf2, 27);
        lit.model = match kind {
            shader_type::FACEGEN | shader_type::SKIN_TINT => ShadingModel::Skin,
            shader_type::HAIR_TINT => ShadingModel::Hair,
            shader_type::EYE_ENVMAP => ShadingModel::Eye,
            shader_type::MULTILAYER_PARALLAX => ShadingModel::MultiLayerParallax,
            _ => ShadingModel::Default,
        };
        lit.glow_map_emissive = kind == shader_type::GLOW || (bit(sf2, 6) && lit.model == ShadingModel::Default);
        match kind {
            shader_type::SKIN_TINT => lit.tint = tint("Skin Tint Color").unwrap_or(lit.tint),
            shader_type::HAIR_TINT => lit.tint = tint("Hair Tint Color").unwrap_or(lit.tint),
            _ => {}
        }
        if kind == shader_type::MULTILAYER_PARALLAX {
            let scale = components(shader_field(shader, "Parallax Inner Layer Texture Scale"), &["u", "v"], 1.0)
                .filter(|c| c.len() >= 2)
                .unwrap_or(vec![1.0, 1.0]);
            lit.inner_layer =
                [field("Parallax Inner Layer Thickness", 5.0), field("Parallax Refraction Scale", 0.25), scale[0], scale[1]];
            lit.inner_layer_env = mat.env_map_scale;
        }
    } else {
        lit.backlight_power = field("Backlight Power", 0.0);
        lit.back_lighting = lit.backlight_power > 0.0;
        lit.model = if bit(sf1, 18) {
            ShadingModel::Hair
        } else if bit(sf1, 21) || bit(sf1, 10) || kind == shader_type::SKIN_TINT {
            ShadingModel::Skin
        } else {
            ShadingModel::Default
        };
        if lit.model == ShadingModel::Skin {
            lit.tint = FO4_DEFAULT_SKIN_TONE;
        }
    }
}

fn apply_material_overrides(mat: &mut Material, paths: &TexturePaths, is_effect: bool, shader: &NifBlock) {
    if !is_effect {
        if paths.grayscale_to_palette_color {
            mat.has_palette = true;
        }
        if let Some(scale) = paths.palette_scale {
            mat.palette_scale = scale;
        }
    }

    match paths.file.as_deref() {
        Some(MaterialFile::Bgsm(d)) => apply_bgsm(mat, d),
        Some(MaterialFile::Bgem(d)) => apply_bgem(mat, d),
        Some(MaterialFile::Mat(_)) => {}
        None => {
            let name = string_of(shader.get_field("Name")).to_lowercase();
            if name.trim_end_matches('\0').ends_with(".bgem") {
                mat.is_effect_shader = true;
                mat.alpha_flags |= 8;
            }
        }
    }
}

fn apply_bgsm(mat: &mut Material, d: &BgsmData) {
    if d.PBR.unwrap_or(false) {
        mat.material_model = MODEL_METALLIC_ROUGHNESS.to_string();
    }
    mat.spec_color = d.SpecularColor;
    mat.spec_strength = d.SpecularMult;
    mat.glossiness = d.Smoothness;
    mat.fresnel_power = d.FresnelPower;
    mat.double_sided = d.header.two_sided;
    mat.uv_scale_offset = material_file_uv_scale_offset(&d.header);
    if let Some(scale) = d.header.env_mapping_mask_scale {
        mat.env_map_scale = scale;
    }
    let has_palette = mat.has_palette;
    let lit = &mut mat.lit;
    lit.specular_enabled = d.SpecularEnabled;
    lit.model_space_normals = d.ModelSpaceNormals;
    lit.tree_anim = d.Tree;
    lit.material_alpha = d.header.alpha;
    lit.env_mapping = d.header.env_mapping.unwrap_or_else(|| d.EnvmapTexture.as_deref().is_some_and(|t| !trim_nul(t).is_empty()));
    lit.back_lighting = d.BackLighting.unwrap_or(false);
    lit.backlight_power = d.BackLightPower.unwrap_or(0.0);
    lit.wrap = d.SubsurfaceLighting.unwrap_or(false);
    lit.subsurface_rolloff = d.SubsurfaceLightingRolloff.unwrap_or(0.0);
    (lit.model, lit.tint) = if d.Hair {
        let [r, g, b] = FO4_DEFAULT_HAIR_COLOR;
        (ShadingModel::Hair, [r, g, b, if has_palette { 0.0 } else { 1.0 }])
    } else if d.SkinTint || d.Facegen {
        (ShadingModel::Skin, FO4_DEFAULT_SKIN_TONE)
    } else {
        (ShadingModel::Default, lit.tint)
    };
    if d.Translucency.unwrap_or(false) {
        mat.subsurface_enabled = true;
        if let Some(c) = d.TranslucencySubsurfaceColor {
            mat.subsurface_color = c;
        }
        if let Some(s) = d.TranslucencyTransmissiveScale {
            mat.subsurface_scale = s;
        }
        mat.subsurface_turbulence = d.TranslucencyTurbulence.unwrap_or(0.0);
        mat.subsurface_mix_albedo = d.TranslucencyMixAlbedoWithSubsurfaceColor.unwrap_or(false);
        mat.subsurface_thick_object = d.TranslucencyThickObject.unwrap_or(false);
    }
    // BGSM v22 emission is exposure-referred: LumEmittance, or the adaptive offset/min/max when that is on.
    // Neither one (a luminance of 0) emits nothing.
    let adaptive_offset = d.AdaptativeEmissive_ExposureOffset.filter(|o| d.UseAdaptativeEmissive == Some(true) && *o != 0.0);
    mat.emit_exposure = match (adaptive_offset, d.LumEmittance) {
        (Some(offset), _) => [
            -offset.exp2(),
            d.AdaptativeEmissive_FinalExposureMin.unwrap_or(0.0),
            d.AdaptativeEmissive_FinalExposureMax.unwrap_or(0.0),
        ],
        (None, Some(lum)) => [lum, 0.0, 0.0],
        (None, None) => [0.0; 3],
    };
    let lit = adaptive_offset.is_some() || d.LumEmittance.is_none_or(|lum| lum > 0.0);
    if d.EmitEnabled && lit {
        mat.has_emit = true;
        if let Some(c) = d.EmittanceColor {
            mat.glow_color = c;
        }
        mat.glow_mult = d.EmittanceMult;
    } else if d.LumEmittance.is_some() && lit {
        mat.emit_from_albedo = true;
        mat.glow_mult = d.EmittanceMult;
    }
}

fn apply_bgem(mat: &mut Material, d: &BgemData) {
    mat.is_effect_shader = true;
    mat.uv_scale_offset = material_file_uv_scale_offset(&d.header);
    let has_ni_alpha = mat.alpha_flags != 0 || mat.blend_src != 0 || mat.blend_dst != 0;
    if !has_ni_alpha {
        if d.header.alpha_test {
            mat.alpha_flags |= 4;
            mat.alpha_threshold = f32::from(d.header.alpha_test_ref) / 255.0;
        }
        if d.header.alpha_blend_mode0 != 0 {
            mat.alpha_flags |= 8;
            mat.blend_src = d.header.alpha_blend_mode1;
            mat.blend_dst = d.header.alpha_blend_mode2;
        }
    }
    if let Some(scale) = d.EnvironmentMappingMaskScale {
        mat.env_map_scale = scale;
    }
    mat.emissive_color = [d.BaseColor[0], d.BaseColor[1], d.BaseColor[2], d.header.alpha];
    mat.emissive_mult = d.BaseColorScale;
    if d.FalloffEnabled {
        mat.use_falloff = true;
        mat.falloff_params = [d.FalloffStartAngle, d.FalloffStopAngle, d.FalloffStartOpacity, d.FalloffStopOpacity];
    }
    if d.EffectLightingEnabled {
        let li = d.LightingInfluence;
        mat.lighting_influence = if li > 1.0 { li / 255.0 } else { li };
    }
    if d.EnvironmentMapping.unwrap_or(false) {
        mat.env_reflection = d.EnvironmentMappingMaskScale.unwrap_or(1.0);
    }
    if d.GrayscaleToPaletteAlpha {
        mat.greyscale_alpha = true;
    }
    if d.header.grayscale_to_palette_color {
        mat.has_palette = true;
    }
    if d.FalloffColorEnabled {
        mat.has_rgb_falloff = true;
    }
}

/// Loads the texture at `paths[path_key]` (when set) into `mat.textures[slot]`; true when it loaded.
pub(super) fn load_slot(env: &mut Env, gpu: &Gpu, mat: &mut Material, paths: &TexturePaths, path_key: &str, slot: &str) -> bool {
    let path = paths.get(path_key);
    if path.is_empty() {
        return false;
    }
    match env.load(gpu, path) {
        Some(t) => {
            mat.textures.insert(slot.into(), t);
            true
        }
        None => false,
    }
}

fn load_textures(env: &mut Env, gpu: &Gpu, mat: &mut Material, paths: &TexturePaths, is_effect: bool) {
    if !paths.get("diffuse").to_lowercase().ends_with("_n.dds") {
        load_slot(env, gpu, mat, paths, "diffuse", "diffuse");
    }
    load_slot(env, gpu, mat, paths, "normal", "normal");
    load_slot(env, gpu, mat, paths, "specular", "specular");

    if !paths.get("glow").is_empty() {
        if load_slot(env, gpu, mat, paths, "glow", "glow") {
            mat.has_glow_map = true;
        } else {
            mat.glow_color = [0.0; 3];
            mat.has_emit = false;
        }
    }

    if load_slot(env, gpu, mat, paths, "lighting", "lighting") {
        mat.lighting_has_emissive_alpha = texture_has_emissive_alpha(env, paths.get("lighting"));
    }
    load_slot(env, gpu, mat, paths, "reflectivity", "reflectivity");

    if mat.has_palette || mat.greyscale_alpha || is_effect {
        load_slot(env, gpu, mat, paths, "greyscale", "greyscale");
    }

    let cubemap = paths.get("cubemap");
    if !cubemap.is_empty() {
        env.requested.push(cubemap.to_string());
        if let Ok(t) = env.textures.load_cubemap_path(gpu, env.assets, cubemap) {
            mat.textures.insert("cubemap".into(), t);
            mat.has_env_map = true;
        }
    }

    if mat.lit.model == ShadingModel::MultiLayerParallax {
        load_slot(env, gpu, mat, paths, "inner_layer", "inner_layer");
    }

    if load_slot(env, gpu, mat, paths, "envmask", "envmask") {
        mat.has_env_mask = true;
    }

    if mat.is_effect_shader {
        mat.has_source_texture = mat.textures.contains_key("diffuse");
    }
}

fn texture_has_emissive_alpha(env: &mut Env, path: &str) -> bool {
    env.requested.push(path.to_string());
    let Some(decoded) = env.textures.get_decoded(env.assets, path) else {
        return false;
    };
    decoded.rgba.iter().skip(3).step_by(4).min().is_some_and(|min| *min < 250)
}

/// Builds the material for one shape. `paths_override` replaces the shader's own texture lookup
/// (FO76 texture-array slices); `requested` collects every path handed to the resolver.
/// Starfield shapes go to the layered-material backend.
#[allow(clippy::too_many_arguments)]
pub fn build_material_traced(
    gpu: &Gpu,
    textures: &mut TextureCache,
    materials: &mut MaterialCache,
    assets: &AssetContext,
    nif: &NifFile,
    shape: &NifBlock,
    paths_override: Option<&TexturePaths>,
    requested: &mut Vec<String>,
) -> Material {
    if assets.game == GameId::Starfield {
        let mut env = Env { textures, materials, assets, requested };
        return starfield::build_material(gpu, &mut env, nif, shape);
    }
    let mut mat = Material::default();
    let Some(shader) = shape_property_block(nif, shape, "Shader Property", "BSShaderProperty") else {
        return oblivion::build_material(gpu, &mut Env { textures, materials, assets, requested }, nif, shape);
    };
    let is_effect = shader.type_name.contains("BSEffectShaderProperty");
    let mut env = Env { textures, materials, assets, requested };

    let (alpha_flags, threshold, src, dst) = extract_alpha_flags(nif, shape);
    mat.alpha_flags = alpha_flags;
    mat.alpha_threshold = threshold;
    mat.blend_src = src;
    mat.blend_dst = dst;

    let legacy = fo3::is_legacy_shader(&shader.type_name);
    if is_effect {
        build_effect_material(&mut mat, shader);
    } else if legacy {
        fo3::build_material(&mut mat, nif, shape, shader);
    } else {
        build_lighting_material(&mut mat, shader);
    }

    let paths = match paths_override {
        Some(p) => p.clone(),
        None => get_texture_paths(&mut env, nif, shader),
    };
    apply_material_overrides(&mut mat, &paths, is_effect, shader);
    load_textures(&mut env, gpu, &mut mat, &paths, is_effect);
    if legacy {
        fo3::finish_textures(&mut env, gpu, &mut mat, &paths);
    }
    mat
}

pub fn build_material(
    gpu: &Gpu,
    textures: &mut TextureCache,
    materials: &mut MaterialCache,
    assets: &AssetContext,
    nif: &NifFile,
    shape: &NifBlock,
) -> Material {
    build_material_traced(gpu, textures, materials, assets, nif, shape, None, &mut Vec::new())
}

fn texture_key(path: &str, resolved: &ResolvedTexture) -> String {
    match resolved {
        ResolvedTexture::File(p) => p.to_string_lossy().into_owned(),
        ResolvedTexture::Bytes(_) => format!("ba2:{}", path.to_lowercase().replace('\\', "/")),
    }
}

/// Every texture a NIF's shapes (and `extra` path sets) reference, resolved, keyed like the
/// texture cache, for parallel pre-decode.
pub fn collect_texture_paths(
    textures: &mut TextureCache,
    materials: &mut MaterialCache,
    assets: &AssetContext,
    nif: &NifFile,
    extra: &[TexturePaths],
) -> Vec<(String, ResolvedTexture)> {
    let mut requested = Vec::new();
    let mut env = Env { textures, materials, assets, requested: &mut requested };
    let mut sets = Vec::new();
    for block in &nif.blocks {
        if !is_texture_collectable_shape(&block.type_name) {
            continue;
        }
        if let Some(shader) = shape_property_block(nif, block, "Shader Property", "BSShaderProperty") {
            sets.push(get_texture_paths(&mut env, nif, shader));
        }
    }
    sets.extend(extra.iter().cloned());

    let mut out: Vec<(String, ResolvedTexture)> = Vec::new();
    for set in &sets {
        for path in set.paths.values().filter(|p| !p.is_empty()) {
            if let Some(resolved) = env.resolve(path) {
                let key = texture_key(path, &resolved);
                if !out.iter().any(|(k, _)| *k == key) {
                    out.push((key, resolved));
                }
            }
        }
    }
    out
}

/// Loose material files referenced by renderable shapes, as (absolute path, lower-case NIF material
/// name). Archive-backed materials are skipped because file watchers cannot see them.
pub fn collect_material_paths(
    textures: &mut TextureCache,
    materials: &mut MaterialCache,
    assets: &AssetContext,
    nif: &NifFile,
) -> Vec<(PathBuf, String)> {
    let mut requested = Vec::new();
    let mut env = Env { textures, materials, assets, requested: &mut requested };
    let mut out: Vec<(PathBuf, String)> = Vec::new();
    for block in &nif.blocks {
        if !is_texture_collectable_shape(&block.type_name) {
            continue;
        }
        let Some(shader) = shape_property_block(nif, block, "Shader Property", "BSShaderProperty") else {
            continue;
        };
        let (name, lower) = material_name(shader);
        if name.is_empty() || !is_material_file_name(&lower) {
            continue;
        }
        if let Some(ResolvedTexture::File(path)) = resolve_material_file(&mut env, &name) {
            match out.iter_mut().find(|(p, _)| *p == path) {
                Some(entry) => entry.1 = lower,
                None => out.push((path, lower)),
            }
        }
    }
    out
}
