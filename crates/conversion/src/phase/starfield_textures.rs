use conv_core::error::ConversionError;
// Params (JSON via `run_phase`): `source_extracted` (root that relative set paths resolve against) and `texture_sets`, each with
// `base_name`, `material` (the source BGSM), `color` (FO4 _d source), optional `output_subdir`, `bgsm_rel`, `normal`, `spec_gloss`,
// `emissive`, `envmap`, and `opacity` (a BGSM of the set shows _d alpha). The PBR derivation is `material_upgrade_native::pbr_core`,
// shared with the F4FS upgrade. `assets_written` counts DDS files; `warnings` counts failed sets; `run` logs the other counters.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use material_upgrade_native::kernels::{NEUTRAL, SmoothnessCurve, cube_tint, gloss_is_flat, metalness_base_color, normal_map_ao, resize_rgba8};
use material_upgrade_native::pbr_core::{Fo4Surface, describe_bgsm, metalness, roughness};
use material_upgrade_native::plan::METAL_DIFFUSE_MIN_MASK;
use materials_native::starfield_mat::parse_fo4_material;
use serde_json::{Value as JsonValue, json};
use unicode_casefold::UnicodeCaseFold;

use crate::phase::progress::ProgressReporter;
use crate::phase::{LogLevel, Phase, PhaseCtx, PhaseError, PhaseEvent, PhaseReport};

const COLOR_FORMAT: &str = "BC7_UNORM_SRGB";
const NORMAL_FORMAT: &str = "BC5_UNORM";
const SINGLE_CHANNEL_FORMAT: &str = "BC4_UNORM";

pub(crate) fn texture_reference(raw: &str) -> String {
    let normalized = raw.replace('\0', "").trim().replace('\\', "/");
    let path = normalized.trim_start_matches('/');
    if path.get(..9).is_some_and(|prefix| prefix.eq_ignore_ascii_case("textures/")) {
        path[9..].into()
    } else {
        path.into()
    }
}

fn texture_directory_and_stem(path: &str) -> (String, String) {
    // Match PurePosixPath's lexical normalization without resolving '..' or touching disk.
    let parts: Vec<_> = path.split('/').filter(|part| !part.is_empty() && *part != ".").collect();
    let Some((name, parents)) = parts.split_last() else {
        return (String::new(), String::new());
    };
    let stem = match name.rfind('.') {
        Some(index) if index > 0 && index + 1 < name.len() => &name[..index],
        _ => name,
    };
    (parents.join("/"), stem.into())
}

fn casefold(value: &str) -> String {
    value.case_fold().collect()
}

fn classification_key(bgsm_rel: &str) -> String {
    bgsm_rel.to_ascii_lowercase().replace('\\', "/")
}

pub fn texture_sets_from_materials(
    materials: &[(String, String)],
    resolved_textures: &HashMap<String, String>,
) -> (Vec<JsonValue>, Vec<String>) {
    let mut sets: Vec<JsonValue> = Vec::new();
    let mut warnings = Vec::new();
    let mut seen: HashMap<String, usize> = HashMap::new();
    let mut role_resolved: HashMap<(usize, &str), bool> = HashMap::new();
    for (source_path, resolved_path) in materials {
        let material = match source_vfs::read(resolved_path)
            .map_err(ConversionError::external)
            .and_then(|bytes| parse_fo4_material(&bytes).map(|(data, _)| data).map_err(ConversionError::external))
        {
            Ok(material) => material,
            Err(error) => {
                warnings.push(format!("{source_path}: cannot read material ({error})"));
                continue;
            }
        };
        let metal_envmap = describe_bgsm(&material, &classification_key(source_path)).metal_envmap.unwrap_or_default();
        let lookup = |rel: &str| {
            let source_rel = format!("Textures/{rel}");
            let key = casefold(&crate::asset_collection::normalized(&source_rel));
            resolved_textures.get(&key).map_or((json!(source_rel), false), |path| (json!(path), true))
        };
        let resolve = |rel: &str| lookup(rel).0;
        let palette = materials_native::starfield_mat::palette_suffix(&material).map(|suffix| {
            json!({ "suffix": suffix, "greyscale": resolve(&texture_reference(&material.GreyscaleTexture)), "row": material.GrayscaleToPaletteScale })
        });
        let refs: Vec<_> = [
            ("color", material.DiffuseTexture.as_str()),
            ("normal", material.NormalTexture.as_str()),
            ("spec_gloss", material.SmoothSpecTexture.as_str()),
            ("emissive", material.GlowTexture.as_deref().unwrap_or_default()),
            ("envmap", metal_envmap.as_str()),
            ("height", material.DisplacementTexture.as_deref().unwrap_or_default()),
        ]
        .into_iter()
        .filter(|(_, raw)| !raw.replace('\0', "").trim().is_empty())
        .map(|(role, raw)| (role, texture_reference(raw)))
        .collect();
        let Some((_, diffuse)) = refs.iter().find(|(role, path)| *role == "color" && !path.is_empty()) else {
            warnings.push(format!("{source_path}: no DiffuseTexture; no Starfield texture set"));
            continue;
        };
        let (output_subdir, mut base_name) = texture_directory_and_stem(diffuse);
        if base_name.to_ascii_lowercase().ends_with("_d") {
            base_name.truncate(base_name.len() - 2);
        }
        let opacity = materials_native::starfield_mat::bgsm_uses_opacity(&material);
        let key = casefold(&format!("{output_subdir}/{base_name}"));
        let add_palette = |entry: &mut JsonValue| {
            if let Some(palette) = &palette {
                let palettes = entry["palettes"].as_array_mut().unwrap();
                if !palettes.iter().any(|p| p["suffix"] == palette["suffix"]) {
                    palettes.push(palette.clone());
                }
            }
        };
        if let Some(&index) = seen.get(&key) {
            // A shared set writes `_opacity` when any sharer shows alpha; each sharer's baked palette is its own `_color`.
            if opacity {
                sets[index]["opacity"] = json!(true);
            }
            add_palette(&mut sets[index]);
            // The set writes a map when any sharer has it; a resolved source replaces an unresolved one.
            for (role, rel) in &refs {
                let (path, resolved) = lookup(rel);
                if sets[index][*role].is_null() || (resolved && !role_resolved[&(index, *role)]) {
                    sets[index][*role] = path;
                    role_resolved.insert((index, *role), resolved);
                }
            }
            continue;
        }
        seen.insert(key, sets.len());
        let mut entry = json!({
            "base_name": base_name,
            "output_subdir": output_subdir,
            "material": resolved_path,
            "bgsm_rel": source_path,
            "opacity": opacity,
            "palettes": [],
        });
        add_palette(&mut entry);
        for (role, rel) in refs {
            if role != "color" && role != "envmap" {
                let (role_dir, mut role_base) = texture_directory_and_stem(&rel);
                let mut suffix = role_base.char_indices().rev();
                if suffix.next().is_some() {
                    if let Some((index, '_')) = suffix.next() {
                        role_base.truncate(index);
                    }
                }
                if casefold(&role_dir) != casefold(&output_subdir) || casefold(&role_base) != casefold(&base_name) {
                    warnings.push(format!(
                        "{source_path}: {role} map {rel} does not share the diffuse set's directory/stem ({output_subdir}/{base_name}); the .mat will name it under the diffuse set"
                    ));
                }
            }
            let (path, resolved) = lookup(&rel);
            entry[role] = path;
            role_resolved.insert((sets.len(), role), resolved);
        }
        sets.push(entry);
    }
    (sets, warnings)
}

pub struct TextureSetPaths {
    pub base_name: String,
    pub material: PathBuf,
    pub bgsm_rel: String,
    pub color: PathBuf,
    pub normal: Option<PathBuf>,
    pub spec_gloss: Option<PathBuf>,
    pub emissive: Option<PathBuf>,
    pub envmap: Option<PathBuf>,
    /// BGSM `DisplacementTexture` -> `_height`.
    pub height: Option<PathBuf>,
    /// Greyscale palettes baked into extra `<suffix>_color` maps: `(suffix, palette, row)`.
    pub palettes: Vec<(String, PathBuf, f32)>,
}

pub struct BgsmFlags {
    /// Some BGSM of the set shows the `_d` alpha (alpha test/blend or decal).
    pub opacity: bool,
}

#[derive(Debug, Default)]
pub struct TextureSetOutput {
    pub files_written: Vec<PathBuf>,
    /// Minimum mip count among outputs with max(width, height) >= 4; `None` if every texture was smaller.
    pub mips_min: Option<u32>,
}

type Chain = Vec<(u32, u32, Vec<u8>)>;

/// The derived Starfield maps of one set, as RGBA8 mip chains (single-channel maps in R).
pub struct DerivedSet {
    pub surface: Fo4Surface,
    pub color: Chain,
    pub rough: Chain,
    pub metal: Chain,
    pub ao: Option<Chain>,
    pub opacity: Option<Chain>,
    /// `(suffix, colour)` per baked palette.
    pub palette_colors: Vec<(String, Chain)>,
}

fn read_mips(source: &Path) -> Result<Chain, ConversionError> {
    directxtex_native::read_dds_mips_rgba8(source)
        .map(|decoded| decoded.mips)
        .map_err(|error| ConversionError::context(format!("{}: {error}", source.display()), error))
}

fn gray(values: impl Iterator<Item = u8>) -> Vec<u8> {
    values.flat_map(|v| [v, v, v, 255]).collect()
}

fn unit_u8(value: f32) -> u8 {
    (value.clamp(0.0, 1.0) * 255.0 + 0.5) as u8
}

/// Normal-map AO with a box-filtered chain. Without a GPU the set still gets the `_ao` its
/// `.mat` names, white (no occlusion), and the run says so once.
fn bake_ao(normal: &Path) -> Result<Chain, ConversionError> {
    let mips = read_mips(normal)?;
    let (w, h, px) = &mips[0];
    match normal_map_ao(px, *w, *h) {
        Ok(ao) => directxtex_native::rgba8_box_mip_chain(*w, *h, &gray(ao.into_iter().map(unit_u8))).map_err(ConversionError::external),
        Err(error) => {
            static WARNED: std::sync::Once = std::sync::Once::new();
            WARNED.call_once(|| eprintln!("starfield_textures: normal-map AO skipped, _ao stays white ({error})"));
            Ok(vec![(4, 4, [255u8; 4].repeat(16))])
        }
    }
}

/// FO4 greyscale-to-palette: the `_d` green channel picks the palette column, the BGSM
/// `GrayscaleToPaletteScale` its row; `_d` alpha is kept. Starfield has no palette lookup.
fn bake_palette(diffuse: &Chain, palette: &Path, row: f32) -> Result<Chain, ConversionError> {
    let (pw, ph, px) = read_mips(palette)?.swap_remove(0);
    let y = ((row.clamp(0.0, 1.0) * (ph - 1) as f32).round() as u32).min(ph - 1);
    Ok(diffuse
        .iter()
        .map(|(w, h, d)| {
            let baked = d
                .as_chunks::<4>()
                .0
                .iter()
                .flat_map(|t| {
                    let x = (u32::from(t[1]) * (pw - 1) + 127) / 255;
                    let i = ((y * pw + x) * 4) as usize;
                    [px[i], px[i + 1], px[i + 2], t[3]]
                })
                .collect();
            (*w, *h, baked)
        })
        .collect())
}

pub fn derive_set(paths: &TextureSetPaths, flags: &BgsmFlags) -> Result<DerivedSet, ConversionError> {
    let bytes = source_vfs::read(&paths.material).map_err(|error| ConversionError::context(format!("{}: {error}", paths.material.display()), error))?;
    let (data, _) = parse_fo4_material(&bytes).map_err(ConversionError::external)?;
    let surface = describe_bgsm(&data, &classification_key(&paths.bgsm_rel));
    let curve = SmoothnessCurve { scalar: surface.smoothness_scalar, gain: 1.0, knee: None };

    let diffuse = read_mips(&paths.color)?;
    let spec = paths.spec_gloss.as_deref().map(read_mips).transpose()?;
    let flat = spec.as_ref().is_none_or(|s| gloss_is_flat(&s[0].2));
    let tint = match (&surface.metal_envmap, &paths.envmap) {
        (Some(_), Some(cube)) => directxtex_native::read_dds_rgba_image(cube).map_or(NEUTRAL, |img| cube_tint(&img.rgba)),
        _ => NEUTRAL,
    };

    let metal_mask = |px: Option<&[u8]>, pixels: usize| metalness(&surface, px, flat, pixels);
    let (rough, metal): (Chain, Chain) = match &spec {
        Some(chain) => chain
            .iter()
            .map(|(w, h, px)| {
                let r = gray(roughness(&surface, Some(px.as_slice()), flat, curve, 0).into_iter());
                let m = gray(metal_mask(Some(px.as_slice()), 0).into_iter().map(unit_u8));
                ((*w, *h, r), (*w, *h, m))
            })
            .unzip(),
        None => (
            vec![(4, 4, gray(roughness(&surface, None, true, curve, 16).into_iter()))],
            vec![(4, 4, gray(metal_mask(None, 16).into_iter().map(unit_u8)))],
        ),
    };

    let opacity = flags.opacity.then(|| diffuse.iter().map(|(w, h, d)| (*w, *h, gray(d.as_chunks::<4>().0.iter().map(|p| p[3])))).collect());
    let top_peak = match &spec {
        Some(chain) => metal_mask(Some(chain[0].2.as_slice()), 0).into_iter().fold(0.0, f32::max),
        None => metal_mask(None, 1)[0],
    };
    let base_color = |diffuse: Chain| -> Chain {
        if top_peak < METAL_DIFFUSE_MIN_MASK {
            return diffuse;
        }
        diffuse
            .iter()
            .map(|(w, h, d)| {
                let mask = match spec.as_ref().map(|s| &s[0]) {
                    Some((sw, sh, s)) => metal_mask(Some(resize_rgba8(s, *sw, *sh, *w, *h).as_slice()), 0),
                    None => metal_mask(None, (*w * *h) as usize),
                };
                (*w, *h, metalness_base_color(d, mask.into_iter(), tint))
            })
            .collect()
    };
    let palette_colors = paths
        .palettes
        .iter()
        .map(|(suffix, palette, row)| Ok((suffix.clone(), base_color(bake_palette(&diffuse, palette, *row)?))))
        .collect::<Result<_, ConversionError>>()?;
    let color = base_color(diffuse);

    let ao = match &paths.normal {
        Some(normal) if !surface.model_space_normals => Some(bake_ao(normal)?),
        _ => None,
    };
    Ok(DerivedSet { surface, color, rough, metal, ao, opacity, palette_colors })
}

/// Where a converted texture goes: `(absolute destination, bytes)`.
pub type WriteDds<'a> = dyn Fn(&Path, &[u8]) -> Result<(), ConversionError> + Sync + 'a;

#[cfg(test)]
fn write_output_dds(dest: &Path, bytes: &[u8]) -> Result<(), ConversionError> {
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).map_err(ConversionError::external)?;
    }
    std::fs::write(dest, bytes).map_err(ConversionError::external)
}

pub fn convert_texture_set(
    paths: &TextureSetPaths,
    flags: &BgsmFlags,
    out_dir: &Path,
    write: &WriteDds<'_>,
) -> Result<TextureSetOutput, ConversionError> {
    let mut result = TextureSetOutput::default();
    let mut emit = |role: &str, chain: &Chain, format: &str, source: &Path| -> Result<(), ConversionError> {
        let bytes = directxtex_native::encode_dds_from_rgba8_chain(chain, format, false, None)
            .map_err(|error| ConversionError::context(format!("{}: {error}", source.display()), error))?;
        let dest = out_dir.join(format!("{}_{role}.dds", paths.base_name));
        write(&dest, &bytes)?;
        let (w, h, _) = &chain[0];
        if (*w).max(*h) >= 4 {
            let count = chain.len() as u32;
            result.mips_min = Some(result.mips_min.map_or(count, |m| m.min(count)));
        }
        result.files_written.push(dest);
        Ok(())
    };

    let derived = derive_set(paths, flags)?;
    let spec_source = paths.spec_gloss.as_deref().unwrap_or(&paths.material);
    emit("color", &derived.color, COLOR_FORMAT, &paths.color)?;
    if let Some(normal) = &paths.normal {
        emit("normal", &read_mips(normal)?, NORMAL_FORMAT, normal)?;
        if let Some(ao) = &derived.ao {
            emit("ao", ao, SINGLE_CHANNEL_FORMAT, normal)?;
        }
    }
    emit("rough", &derived.rough, SINGLE_CHANNEL_FORMAT, spec_source)?;
    emit("metal", &derived.metal, SINGLE_CHANNEL_FORMAT, spec_source)?;
    if let Some(opacity) = &derived.opacity {
        emit("opacity", opacity, SINGLE_CHANNEL_FORMAT, &paths.color)?;
    }
    if let Some(emissive) = &paths.emissive {
        emit("emissive", &read_mips(emissive)?, COLOR_FORMAT, emissive)?;
    }
    if let Some(height) = &paths.height {
        let chain: Chain = read_mips(height)?.into_iter().map(|(w, h, px)| (w, h, gray(px.as_chunks::<4>().0.iter().map(|p| p[0])))).collect();
        emit("height", &chain, SINGLE_CHANNEL_FORMAT, height)?;
    }
    for ((suffix, chain), (_, palette, _)) in derived.palette_colors.iter().zip(&paths.palettes) {
        emit(&format!("{suffix}_color"), chain, COLOR_FORMAT, palette)?;
    }
    Ok(result)
}

struct TextureSetEntry {
    base_name: String,
    output_subdir: String,
    paths: TextureSetPaths,
    flags: BgsmFlags,
}

fn resolve_path(source_extracted: &Path, raw: &str) -> PathBuf {
    let p = Path::new(raw);
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        source_extracted.join(p)
    }
}

fn optional_path(entry: &JsonValue, key: &str, source_extracted: &Path) -> Option<PathBuf> {
    entry
        .get(key)
        .and_then(JsonValue::as_str)
        .map(|raw| resolve_path(source_extracted, raw))
}

fn palettes(entry: &JsonValue, source_extracted: &Path) -> Vec<(String, PathBuf, f32)> {
    let palettes = entry.get("palettes").and_then(JsonValue::as_array).into_iter().flatten();
    palettes
        .filter_map(|p| Some((p["suffix"].as_str()?.to_string(), resolve_path(source_extracted, p["greyscale"].as_str()?), p["row"].as_f64()? as f32)))
        .collect()
}

fn parse_texture_sets(
    params: &JsonValue,
    source_extracted: &Path,
) -> Result<Vec<TextureSetEntry>, PhaseError> {
    let Some(arr) = params.get("texture_sets").and_then(JsonValue::as_array) else {
        return Ok(Vec::new());
    };
    arr.iter()
        .enumerate()
        .map(|(index, entry)| {
            let required = |key: &str| {
                entry
                    .get(key)
                    .and_then(JsonValue::as_str)
                    .ok_or_else(|| PhaseError::BadParams(format!("texture_sets[{index}].{key} missing")))
            };
            let base_name = required("base_name")?.to_string();
            let output_subdir = entry
                .get("output_subdir")
                .and_then(JsonValue::as_str)
                .unwrap_or("")
                .to_string();
            let material = required("material")?;
            let opacity = entry.get("opacity").and_then(JsonValue::as_bool).unwrap_or(false);
            Ok(TextureSetEntry {
                paths: TextureSetPaths {
                    base_name: base_name.clone(),
                    material: resolve_path(source_extracted, material),
                    bgsm_rel: entry.get("bgsm_rel").and_then(JsonValue::as_str).unwrap_or(material).to_string(),
                    color: resolve_path(source_extracted, required("color")?),
                    normal: optional_path(entry, "normal", source_extracted),
                    spec_gloss: optional_path(entry, "spec_gloss", source_extracted),
                    emissive: optional_path(entry, "emissive", source_extracted),
                    envmap: optional_path(entry, "envmap", source_extracted),
                    height: optional_path(entry, "height", source_extracted),
                    palettes: palettes(entry, source_extracted),
                },
                flags: BgsmFlags { opacity },
                base_name,
                output_subdir,
            })
        })
        .collect()
}

pub(crate) fn texture_name_index(textures_dir: &Path) -> HashMap<String, Vec<PathBuf>> {
    let mut index: HashMap<String, Vec<PathBuf>> = HashMap::new();
    for path in source_vfs::walk_files(textures_dir) {
        index.entry(path.file_name().unwrap_or_default().to_string_lossy().to_ascii_lowercase()).or_default().push(path);
    }
    index
}

fn lower_components(path: &Path) -> Vec<String> {
    path.components().map(|c| c.as_os_str().to_string_lossy().to_ascii_lowercase()).collect()
}

/// Vanilla BGSMs name some textures in folders the files were moved out of. Takes the file of that name whose folders
/// share the most components with the stated path; ties go to the lowest path.
pub(crate) fn relocate_by_name(index: &HashMap<String, Vec<PathBuf>>, stated: &Path) -> Option<PathBuf> {
    let name = stated.file_name()?.to_string_lossy().to_ascii_lowercase();
    let stated_dirs = lower_components(stated.parent()?);
    let shared = |p: &PathBuf| p.parent().map_or(0, |dir| lower_components(dir).iter().filter(|c| stated_dirs.contains(c)).count());
    index
        .get(&name)?
        .iter()
        .max_by(|a, b| shared(a).cmp(&shared(b)).then_with(|| lower_components(b).cmp(&lower_components(a))))
        .cloned()
}

/// Points absent inputs at their relocated file and drops absent optional maps; `false` when the
/// `_d` itself is absent and the set cannot be built.
fn relocate_missing_inputs(paths: &mut TextureSetPaths, relocate: &dyn Fn(&Path) -> Option<PathBuf>, warnings: &mut Vec<String>) -> bool {
    let mut fix = |path: &mut PathBuf| {
        if source_vfs::exists(&path) {
            return true;
        }
        let found = relocate(path);
        match &found {
            Some(found) => warnings.push(format!("{} is absent; using {}", path.display(), found.display())),
            None => warnings.push(format!("{} is absent from the source data", path.display())),
        }
        found.map(|found| *path = found).is_some()
    };
    if !fix(&mut paths.color) {
        return false;
    }
    for slot in [&mut paths.normal, &mut paths.spec_gloss, &mut paths.emissive, &mut paths.envmap, &mut paths.height] {
        if slot.as_mut().is_some_and(|path| !fix(path)) {
            *slot = None;
        }
    }
    paths.palettes.retain_mut(|(_, palette, _)| fix(palette));
    true
}

fn data_path(sink: &regen_core::Sink, dest: &Path) -> Result<regen_core::DataPath, ConversionError> {
    let rel = dest
        .strip_prefix(sink.data_root())
        .map_err(|_| ConversionError::InvalidData(format!("{} is outside {}", dest.display(), sink.data_root().display())))?;
    regen_core::DataPath::new(&rel.to_string_lossy()).map_err(ConversionError::external)
}

fn put_dds(sink: &regen_core::Sink, dest: &Path, bytes: &[u8], by: regen_core::JobRef) -> Result<(), ConversionError> {
    sink.put(&data_path(sink, dest)?, bytes, by).map(|_| ()).map_err(ConversionError::external)
}

struct TextureSetJob<'a> {
    entry: &'a TextureSetEntry,
    textures_root: &'a Path,
}

impl TextureSetJob<'_> {
    fn inputs(&self) -> Vec<&Path> {
        let paths = &self.entry.paths;
        [Some(&paths.material), Some(&paths.color), paths.normal.as_ref(), paths.spec_gloss.as_ref(), paths.emissive.as_ref(), paths.envmap.as_ref(), paths.height.as_ref()]
            .into_iter()
            .flatten()
            .chain(paths.palettes.iter().map(|(_, palette, _)| palette))
            .map(PathBuf::as_path)
            .collect()
    }
}

impl regen_core::AssetJob for TextureSetJob<'_> {
    const KIND: regen_core::JobKind = regen_core::JobKind::TextureGroup;
    type Out = Result<TextureSetOutput, ConversionError>;

    fn key(&self) -> regen_core::JobKey {
        let inputs = self.inputs();
        let params = format!(
            "fo4>starfield pbr1 {}/{} opacity={} {} {:?} {:?}",
            self.entry.output_subdir,
            self.entry.base_name,
            self.entry.flags.opacity,
            self.entry.paths.bgsm_rel,
            self.entry.paths.palettes.iter().map(|(suffix, _, row)| (suffix, row)).collect::<Vec<_>>(),
            inputs.iter().map(|path| path.file_name()).collect::<Vec<_>>(),
        );
        let inputs: Vec<[u8; 32]> = inputs.into_iter().map(regen_core::jobs::input_fingerprint).collect();
        regen_core::JobKey::new(Self::KIND, params.as_bytes(), &inputs)
    }

    fn estimate(&self) -> u64 {
        let bytes = self.inputs().into_iter().filter_map(|path| source_vfs::len(path).ok()).sum();
        Self::KIND.estimate(bytes)
    }

    fn run(&self, cx: &regen_core::JobCx<'_>) -> Result<Self::Out, regen_core::ItemFailure> {
        let out_dir = if self.entry.output_subdir.is_empty() {
            self.textures_root.to_path_buf()
        } else {
            self.textures_root.join(&self.entry.output_subdir)
        };
        let (sink, by) = (cx.sink(), cx.by());
        Ok(convert_texture_set(&self.entry.paths, &self.entry.flags, &out_dir, &|dest, bytes| put_dds(sink, dest, bytes, by)))
    }
}

pub struct StarfieldTexturesPhase;

impl Phase for StarfieldTexturesPhase {
    fn name(&self) -> &'static str {
        "starfield_textures"
    }

    fn run(&self, ctx: &mut PhaseCtx<'_>) -> Result<PhaseReport, PhaseError> {
        let mut sets = parse_texture_sets(ctx.params, ctx.source_extracted_dir)?;
        let name_index = std::cell::OnceCell::new();
        let relocate = |stated: &Path| relocate_by_name(name_index.get_or_init(|| texture_name_index(&ctx.source_extracted_dir.join("Textures"))), stated);
        let mut absent = Vec::new();
        sets.retain_mut(|entry| relocate_missing_inputs(&mut entry.paths, &relocate, &mut absent));
        for message in &absent {
            let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
                phase: "starfield_textures",
                level: LogLevel::Warn,
                message: format!("starfield_textures: {message}"),
            });
        }
        let textures_root = ctx.mod_path.join("data").join("Textures");
        let jobs_core = crate::phase::nifs::outputs::job_core(ctx);
        let sink = &jobs_core.sink;

        let mut assets_written = 0u32;
        let mut warnings = 0u32;
        let mut sets_converted = 0u32;
        let mut mips_min: Option<u32> = None;

        let reporter = ProgressReporter::new(
            "starfield_textures",
            sets.len() as u32,
            ctx.run.event_tx.clone(),
        );
        let jobs: Vec<TextureSetJob<'_>> =
            sets.iter().map(|entry| TextureSetJob { entry, textures_root: &textures_root }).collect();
        let runner = regen_core::Jobs {
            workers: ctx.run.config.conversion_workers,
            budget: &jobs_core.budget,
            sink,
            gpu: None,
            cancel: ctx.cancel,
        };
        let results = runner.run_with(&jobs, || reporter.inc(1));
        reporter.finish();
        ctx.check_cancel()?;

        for (entry, result) in sets.iter().zip(results) {
            match result.map_err(ConversionError::external).and_then(|converted| converted) {
                Ok(result) => {
                    assets_written += result.files_written.len() as u32;
                    sets_converted += 1;
                    if let Some(set_min) = result.mips_min {
                        mips_min = Some(mips_min.map_or(set_min, |m| m.min(set_min)));
                    }
                }
                Err(error) => {
                    warnings += 1;
                    let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
                        phase: "starfield_textures",
                        level: LogLevel::Error,
                        message: format!("starfield_textures: {}: {error}", entry.base_name),
                    });
                }
            }
        }
        if let Err(error) = regen_core::sink::store_receipts(ctx.mod_path, &sink.receipts()) {
            let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
                phase: "starfield_textures",
                level: LogLevel::Error,
                message: format!("starfield_textures: receipt store: {error}"),
            });
        }

        let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
            phase: "starfield_textures",
            level: LogLevel::Info,
            message: format!(
                "starfield_textures: sets_converted={sets_converted} mips_min={}",
                mips_min
                    .map(|m| m.to_string())
                    .unwrap_or_else(|| "n/a".to_string())
            ),
        });

        Ok(PhaseReport {
            assets_written,
            warnings: warnings + absent.len() as u32,
            items_failed: warnings,
            ..Default::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_constant_dds(path: &Path, width: u32, height: u32, r: u8, g: u8, b: u8, a: u8) {
        let rgba = [r, g, b, a].repeat((width * height) as usize);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        directxtex_native::write_dds_rgba_image(path, width, height, &rgba, "R8G8B8A8_UNORM", true)
            .unwrap();
    }

    fn write_bgsm(path: &Path, mutate: impl FnOnce(&mut materials_native::bgsm::BgsmData)) {
        let mut data = materials_native::bgsm::BgsmData { Smoothness: 1.0, ..Default::default() };
        data.header.signature = materials_native::bgsm::BGSM_SIGNATURE;
        data.header.version = 2;
        data.header.env_mapping_mask_scale = Some(1.0);
        mutate(&mut data);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, materials_native::bgsm::write(&data)).unwrap();
    }

    fn set_paths(src: &Path, name: &str, bgsm_rel: &str) -> TextureSetPaths {
        TextureSetPaths {
            base_name: name.to_string(),
            material: src.join(format!("{name}.bgsm")),
            bgsm_rel: bgsm_rel.to_string(),
            color: src.join(format!("{name}_d.dds")),
            normal: None,
            spec_gloss: Some(src.join(format!("{name}_s.dds"))),
            emissive: None,
            envmap: None,
            height: None,
            palettes: Vec::new(),
        }
    }

    const NO_OPACITY: BgsmFlags = BgsmFlags { opacity: false };

    #[test]
    fn absent_inputs_relocate_by_file_name_or_drop() {
        let tmp = tempfile::tempdir().unwrap();
        let textures = tmp.path().join("Textures");
        for rel in ["props/autoparts/chrome_d.dds", "props/comics/grognak/jul_d.dds", "props/comicshighres/grognak/jul_d.dds"] {
            std::fs::create_dir_all(textures.join(rel).parent().unwrap()).unwrap();
            std::fs::write(textures.join(rel), b"x").unwrap();
        }
        let index = texture_name_index(&textures);
        let relocate = |stated: &Path| relocate_by_name(&index, stated);
        let found = |stated: &str| relocate(&textures.join(stated)).map(|p| p.strip_prefix(&textures).unwrap().to_string_lossy().replace('\\', "/"));
        assert_eq!(found("SetDressing/Autoparts/Chrome_d.dds").as_deref(), Some("props/autoparts/chrome_d.dds"));
        assert_eq!(found("Props/Grognak/Jul_d.dds").as_deref(), Some("props/comics/grognak/jul_d.dds"), "tie -> lowest path");
        assert_eq!(found("Props/Grognak/JulBack_d.dds"), None);

        let mut warnings = Vec::new();
        let mut paths = set_paths(&textures.join("SetDressing/Autoparts"), "chrome", "materials/x.bgsm");
        paths.normal = Some(textures.join("Default_n.dds"));
        assert!(relocate_missing_inputs(&mut paths, &relocate, &mut warnings));
        assert_eq!(paths.color, textures.join("props/autoparts/chrome_d.dds"));
        assert_eq!((paths.normal, paths.spec_gloss), (None, None), "absent optional maps are dropped");
        assert_eq!(warnings.len(), 3);

        let mut paths = set_paths(&textures.join("Props/Grognak"), "JulBack", "materials/y.bgsm");
        assert!(!relocate_missing_inputs(&mut paths, &relocate, &mut warnings), "absent _d skips the set");
    }

    fn top(path: &Path) -> Vec<u8> {
        directxtex_native::read_dds_mips_rgba8(path).unwrap().mips.swap_remove(0).2
    }

    #[test]
    fn convert_texture_set_derives_rough_through_the_curve_and_preserves_mip_chain() {
        let tmp = tempfile::tempdir().unwrap();
        let src_dir = tmp.path().join("src");

        write_constant_dds(&src_dir.join("wall01_d.dds"), 8, 8, 200, 100, 50, 255);
        write_constant_dds(&src_dir.join("wall01_s.dds"), 8, 8, 200, 180, 0, 255);
        write_bgsm(&src_dir.join("wall01.bgsm"), |m| m.Smoothness = 0.5);

        let out_dir = tmp.path().join("out");
        let paths = set_paths(&src_dir, "wall01", "materials/architecture/concrete/wall01.bgsm");
        let result = convert_texture_set(&paths, &NO_OPACITY, &out_dir, &write_output_dds).expect("conversion succeeds");

        let rough_path = out_dir.join("wall01_rough.dds");
        assert!(result.files_written.contains(&rough_path));
        let rough_decoded = directxtex_native::read_dds_mips_rgba8(&rough_path).unwrap();
        assert_eq!(rough_decoded.mips.len(), 4, "mip count preserved from source");
        assert_eq!(rough_decoded.mips[0].2[0], unit_u8(1.0 - 0.21), "flat _s takes the stone default");

        let color_path = out_dir.join("wall01_color.dds");
        let color_probe = directxtex_native::read_dds_probe(&color_path).unwrap();
        assert_eq!(color_probe.dxgi_format, 99, "expected DXGI_FORMAT_BC7_UNORM_SRGB (99)");
        assert_eq!(directxtex_native::read_dds_mips_rgba8(&color_path).unwrap().mips.len(), 4);
        assert_eq!(result.mips_min, Some(4));
        assert_eq!(top(&out_dir.join("wall01_metal.dds"))[0], 0, "stone is dielectric");
    }

    #[test]
    fn detailed_gloss_goes_through_the_smoothness_scalar() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        write_constant_dds(&src.join("crate_d.dds"), 4, 4, 90, 60, 30, 255);
        let ramp: Vec<u8> = (0..16u32).flat_map(|i| [0, (i * 16) as u8, 0, 255]).collect();
        std::fs::create_dir_all(&src).unwrap();
        directxtex_native::write_dds_rgba_image(&src.join("crate_s.dds"), 4, 4, &ramp, "R8G8B8A8_UNORM", false).unwrap();
        write_bgsm(&src.join("crate.bgsm"), |m| m.Smoothness = 0.5);
        let derived = derive_set(&set_paths(&src, "crate", "materials/props/crate.bgsm"), &NO_OPACITY).unwrap();
        let last = &derived.rough[0].2[15 * 4];
        assert_eq!(*last, unit_u8(1.0 - 240.0 / 255.0 * 0.5), "rough = 1 - gloss x Smoothness");
    }

    #[test]
    fn metal_cube_makes_metal_and_darkens_color_to_the_metal_f0() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        write_constant_dds(&src.join("gun_d.dds"), 4, 4, 200, 160, 60, 255);
        write_constant_dds(&src.join("gun_s.dds"), 4, 4, 220, 250, 0, 255);
        write_bgsm(&src.join("gun.bgsm"), |m| m.EnvmapTexture = Some("Shared/Cubemaps/MetalChrome01Cube_e.dds".into()));
        let derived = derive_set(&set_paths(&src, "gun", "materials/weapons/gun.bgsm"), &NO_OPACITY).unwrap();
        assert_eq!(derived.metal[0].2[0], 255, "a full envmap share is metal");
        let base = &derived.color[0].2[0..4];
        let f0 = material_upgrade_native::kernels::blended_reflectance_from_mask([1.0].into_iter(), NEUTRAL, &[200, 160, 60, 255]);
        assert_eq!(&base[0..3], &f0[0..3], "metal base colour is the F4FS metal F0 colour");

        write_bgsm(&src.join("gun.bgsm"), |_| {});
        let plain = derive_set(&set_paths(&src, "gun", "materials/props/thing.bgsm"), &NO_OPACITY).unwrap();
        assert_eq!(plain.metal[0].2[0], 0, "no metal cube on a non-metal class is dielectric");
        assert_eq!(&plain.color[0].2[0..4], &[200, 160, 60, 255], "dielectric keeps _d");
    }

    #[test]
    fn opacity_ao_and_missing_spec() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        write_constant_dds(&src.join("leaf_d.dds"), 4, 4, 40, 120, 30, 77);
        write_constant_dds(&src.join("leaf_n.dds"), 4, 4, 128, 128, 255, 255);
        write_bgsm(&src.join("leaf.bgsm"), |m| m.header.alpha_test = true);
        let mut paths = set_paths(&src, "leaf", "materials/landscape/plants/leaf.bgsm");
        paths.spec_gloss = None;
        paths.normal = Some(src.join("leaf_n.dds"));
        let derived = derive_set(&paths, &BgsmFlags { opacity: true }).unwrap();
        assert_eq!(derived.opacity.as_ref().unwrap()[0].2[0], 77, "opacity is the _d alpha");
        assert!(derived.ao.as_ref().unwrap()[0].2.as_chunks::<4>().0.iter().all(|p| p[0] == 255), "flat normals give white AO");
        assert_eq!(derived.rough[0].2[0], unit_u8(1.0 - 0.23), "no _s: organic default smoothness");

        let out = tmp.path().join("out");
        let result = convert_texture_set(&paths, &BgsmFlags { opacity: true }, &out, &write_output_dds).unwrap();
        let names: Vec<_> = result.files_written.iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
        assert_eq!(names, ["leaf_color.dds", "leaf_normal.dds", "leaf_ao.dds", "leaf_rough.dds", "leaf_metal.dds", "leaf_opacity.dds"]);

        write_bgsm(&src.join("leaf.bgsm"), |m| m.ModelSpaceNormals = true);
        assert!(derive_set(&paths, &NO_OPACITY).unwrap().ao.is_none(), "model-space normals get no AO");
    }

    #[test]
    fn palette_bakes_per_palette_color_and_height_and_bgem_sets_join() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        std::fs::create_dir_all(&src).unwrap();
        directxtex_native::write_dds_rgba_image(&src.join("dye_d.dds"), 2, 1, &[9, 0, 9, 128, 9, 255, 9, 64], "R8G8B8A8_UNORM", false).unwrap();
        let palette = [0, 255, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 0, 0, 255];
        directxtex_native::write_dds_rgba_image(&src.join("pal.dds"), 2, 2, &palette, "R8G8B8A8_UNORM", false).unwrap();
        write_constant_dds(&src.join("dye_p.dds"), 2, 1, 77, 0, 0, 255);
        write_bgsm(&src.join("dye.bgsm"), |_| {});
        let mut paths = set_paths(&src, "dye", "materials/clothes/dye.bgsm");
        paths.spec_gloss = None;
        paths.height = Some(src.join("dye_p.dds"));
        paths.palettes = vec![("pal_p255".into(), src.join("pal.dds"), 1.0)];
        let derived = derive_set(&paths, &NO_OPACITY).unwrap();
        assert_eq!(derived.palette_colors[0].1[0].2, vec![0, 0, 255, 128, 255, 0, 0, 64], "green picks the column, row 1 the bottom row, alpha kept");
        assert_eq!(&derived.color[0].2[0..4], &[9, 0, 9, 128], "the plain _color stays unbaked for non-palette sharers");
        let out = tmp.path().join("out");
        let result = convert_texture_set(&paths, &NO_OPACITY, &out, &write_output_dds).unwrap();
        assert!(result.files_written.contains(&out.join("dye_pal_p255_color.dds")));
        assert_eq!(top(&out.join("dye_height.dds"))[0], 77, "height is the displacement R");

        // A BGEM joins the set table through its base texture; the palette rides the sharer.
        let bgem = tmp.path().join("fx.bgem");
        let mut e = materials_native::bgem::BgemData::default();
        e.header.signature = materials_native::bgem::BGEM_SIGNATURE;
        e.header.version = 2;
        e.header.alpha_blend_mode0 = 1;
        e.header.grayscale_to_palette_color = true;
        e.BaseTexture = "Clothes/Dye_d.dds".into();
        e.GrayscaleTexture = "Effects/Pal.dds".into();
        std::fs::write(&bgem, materials_native::bgem::write(&e)).unwrap();
        let bgsm = tmp.path().join("dye.bgsm");
        write_bgsm(&bgsm, |m| m.DiffuseTexture = "Clothes/Dye_d.dds".into());
        let rows = [
            ("Materials/Clothes/Dye.bgsm".to_string(), bgsm.to_string_lossy().into_owned()),
            ("Materials/Effects/Fx.bgem".to_string(), bgem.to_string_lossy().into_owned()),
        ];
        let (sets, warnings) = texture_sets_from_materials(&rows, &HashMap::new());
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(sets.len(), 1);
        assert_eq!(sets[0]["opacity"], true, "the blended effect needs _opacity");
        assert_eq!(sets[0]["palettes"][0]["suffix"], "pal_p128");
        assert_eq!(sets[0]["palettes"][0]["greyscale"], "Textures/Effects/Pal.dds");
    }

    #[test]
    fn shared_set_takes_each_map_any_sharer_has() {
        let tmp = tempfile::tempdir().unwrap();
        let bgsm = |name: &str, normal: &str| {
            let path = tmp.path().join(format!("{name}.bgsm"));
            write_bgsm(&path, |m| {
                m.DiffuseTexture = "Props/Box_d.dds".into();
                m.NormalTexture = normal.into();
            });
            (format!("Materials/Props/{name}.bgsm"), path.to_string_lossy().into_owned())
        };
        let resolved = HashMap::from([("textures/props/box_n.dds".to_string(), "D:/src/Textures/Props/Box_n.dds".to_string())]);
        let rows = [bgsm("Plain", ""), bgsm("Broken", "Default_n.dds"), bgsm("Bumped", "Props/Box_n.dds"), bgsm("Late", "Other_n.dds")];
        let (sets, _) = texture_sets_from_materials(&rows, &resolved);
        assert_eq!(sets.len(), 1);
        assert_eq!(sets[0]["normal"], "D:/src/Textures/Props/Box_n.dds", "a resolved sharer's map fills the set and replaces an unresolved one");
        let (sets, _) = texture_sets_from_materials(&rows[..2], &resolved);
        assert_eq!(sets[0]["normal"], "Textures/Default_n.dds", "the first sharer with a map fills an empty slot");
    }

    #[test]
    fn phase_run_converts_one_set() {
        use crate::run::{RunConfig, RunError, RunParams, create_run};
        use crate::game::Game;
        use std::sync::atomic::AtomicBool;

        let tmp = tempfile::tempdir().unwrap();
        let source = tmp.path().join("source");
        let mod_path = tmp.path().join("mod");
        write_constant_dds(&source.join("Textures/Weapons/gun01_d.dds"), 4, 4, 50, 60, 70, 255);
        write_constant_dds(&source.join("Textures/Weapons/gun01_s.dds"), 4, 4, 150, 200, 0, 255);
        write_bgsm(&source.join("Materials/Weapons/gun01.bgsm"), |_| {});

        let owned = create_run(RunParams {
            source: Game::Fo4,
            target: Game::Fo4,
            source_handle_id: 9999,
            target_handle_id: 9998,
            master_handle_ids: vec![],
            config: RunConfig {
                output_plugin_name: "Output.esp".into(),
                ..Default::default()
            },
        })
        .unwrap();

        let params = serde_json::json!({
            "texture_sets": [{
                "base_name": "gun01",
                "output_subdir": "Weapons",
                "material": "Materials/Weapons/gun01.bgsm",
                "color": "Textures/Weapons/gun01_d.dds",
                "spec_gloss": "Textures/Weapons/gun01_s.dds"
            }],
            "source_extracted": source.to_string_lossy(),
        });

        let report = owned.with(|run| -> Result<PhaseReport, RunError> {
            let cancel = AtomicBool::new(false);
            let mut ctx = PhaseCtx {
                run,
                mod_path: &mod_path,
                source_extracted_dir: &source,
                target_extracted_dir: None,
                target_data_dir: None,
                params: &params,
                cancel: &cancel,
            };
            StarfieldTexturesPhase
                .run(&mut ctx)
                .map_err(|error| RunError::InvalidConfig(error.to_string()))
        })
        .unwrap();

        assert_eq!(report.assets_written, 3);
        assert_eq!(report.warnings, 0);
        for name in ["gun01_color.dds", "gun01_rough.dds", "gun01_metal.dds"] {
            assert!(mod_path.join("data/Textures/Weapons").join(name).is_file(), "{name}");
        }

        let events = owned.with(|run| -> Result<Vec<PhaseEvent>, RunError> {
            Ok(run.event_rx.try_iter().collect())
        })
        .unwrap();
        assert!(events.iter().any(|event| matches!(
            event,
            PhaseEvent::Log { level: LogLevel::Info, message, .. }
                if message.contains("sets_converted=1") && message.contains("mips_min=")
        )));
    }
}
