//! Skyrim skin under FO4's Skin Tint shader: the arms, hands and legs an armor shows.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use conv_core::error::ConversionError;
use conv_legacy_model::formkey_mapper::FormKeyMapper;
use conv_legacy_model::ids::{FormKey, SigCode};
use conv_legacy_model::record::{FieldValue, Record};
use conv_legacy_model::sym::{StringInterner, Sym};
use nif_core_native::model::{NifFile, NifValue};
use rayon::prelude::*;

use super::race_heads::set_field;
use super::{FO4_FEMALE_BODY_MEAN, FO4_MALE_BODY_MEAN, TangentFrameVertex, field_form_key, field_strings, model_to_tangent_normal_map};
use crate::phase::copy_materialized_facegen::resolve_path_ci;
use crate::phase::{PhaseCtx, PhaseError};
use crate::source_read::{form_key_to_read_str, iter_form_keys_of_sig, read_record};

/// The naked parts every Skyrim skin texture is laid out on; armor skin shapes reuse their UVs and pose.
const REFERENCE_MESHES: [&str; 6] = ["malebody_1", "malefeet_1", "malehands_1", "femalebody_1", "femalefeet_1", "femalehands_1"];
const SHADER_TYPE_SKIN_TINT: i64 = 5;

pub(crate) struct SkyrimSkinTextures {
    /// Skyrim texture (lowercase, `textures/`-relative) → FO4 texture-set path of its replacement.
    pub(crate) replacements: HashMap<String, String>,
    /// Each written file with the source texture it was baked from.
    pub(crate) written: Vec<(PathBuf, PathBuf)>,
}

#[derive(Default)]
struct SkinTexture {
    diffuse: String,
    female: bool,
    frames: Vec<TangentFrameVertex>,
    triangles: Vec<[usize; 3]>,
    /// Per frame vertex, its skin weight in each `skin_region`.
    regions: Vec<[f32; REGIONS]>,
}

type Baked = (Vec<(String, String)>, Vec<(PathBuf, PathBuf)>);

/// Hand, forearm, upper arm, foot, leg, torso: FO4's skin is darker on the forearms and hands than on the chest, Skyrim's is not, so each
/// region is toned on its own.
const REGIONS: usize = 6;

/// A bone's skin region, from its name in either game (Skyrim `NPC L Forearm [LLar]`, FO4 `LArm_ForeArm1`).
fn skin_region(bone: &str) -> usize {
    let bone = bone.to_ascii_lowercase();
    let has = |keys: &[&str]| keys.iter().any(|key| bone.contains(key));
    if has(&["hand", "finger", "thumb"]) {
        0
    } else if has(&["forearm"]) {
        1
    } else if has(&["upperarm"]) || (bone.contains("arm") && bone.contains("upper")) {
        2
    } else if has(&["foot", "toe"]) {
        3
    } else if has(&["thigh", "calf", "knee"]) {
        4
    } else {
        5
    }
}

fn region_weights<'a>(influences: impl IntoIterator<Item = (&'a str, f32)>) -> [f32; REGIONS] {
    let mut weights = [0.0; REGIONS];
    for (bone, weight) in influences {
        weights[skin_region(bone)] += weight.max(0.0);
    }
    let total: f32 = weights.iter().sum();
    if total > 0.0 { weights.map(|weight| weight / total) } else { std::array::from_fn(|region| f32::from(u8::from(region == REGIONS - 1))) }
}

/// FO4 tints skin only through a tangent-space map, and Skyrim skin has a model-space one. Re-expresses each skin map in the tangent frames
/// the NIF conversion gives the naked body (`_msn` → `_n`) and tones its diffuse to FO4's body (`_d`). With FO4's naked body and hands at hand
/// (`target_root`), each body region is toned to FO4's own there.
pub(crate) fn write_skyrim_skin_textures(source_root: &Path, target_root: Option<&Path>, data_root: &Path) -> Result<SkyrimSkinTextures, ConversionError> {
    let fo4_regions = [false, true].map(|female| target_root.and_then(|root| fo4_region_means(root, female)));
    let baked = skin_textures(source_root)?
        .into_par_iter()
        .map(|(msn, texture)| bake(source_root, data_root, &msn, &texture, fo4_regions[usize::from(texture.female)].as_ref()))
        .collect::<Result<Vec<_>, _>>()?;
    let mut result = SkyrimSkinTextures { replacements: HashMap::new(), written: Vec::new() };
    for (replacements, written) in baked {
        result.replacements.extend(replacements);
        result.written.extend(written);
    }
    Ok(result)
}

fn skin_textures(source_root: &Path) -> Result<BTreeMap<String, SkinTexture>, ConversionError> {
    let mut textures = BTreeMap::<String, SkinTexture>::new();
    for name in REFERENCE_MESHES {
        let relative = format!("meshes/actors/character/character assets/{name}.nif");
        let Some(path) = resolve_path_ci(source_root, Path::new(&relative)) else { continue };
        let nif = NifFile::load(&path).map_err(|error| ConversionError::InvalidData(format!("load {}: {error}", path.display())))?;
        for shape_id in 0..nif.blocks.len() {
            let Some((diffuse, msn)) = skin_texture_keys(&nif, shape_id) else { continue };
            let Some(frames) = nif_core_native::skin::skinned_shape_shading_frames(&nif, shape_id) else { continue };
            let count = frames.uvs.len();
            if [frames.normals.len(), frames.along_u.len(), frames.along_v.len()] != [count; 3] {
                continue;
            }
            let texture = textures.entry(msn).or_insert_with(|| SkinTexture { diffuse, female: name.starts_with("female"), ..SkinTexture::default() });
            let offset = texture.frames.len();
            texture.triangles.extend(frames.triangles.iter().map(|triangle| triangle.map(|index| index as usize + offset)));
            texture.frames.extend((0..count).map(|i| TangentFrameVertex {
                uv: frames.uvs[i],
                normal: frames.normals[i],
                along_v: frames.along_v[i],
                along_u: frames.along_u[i],
            }));
            texture.regions.extend((0..count).map(|i| {
                region_weights(frames.influences.get(i).into_iter().flatten().map(|(bone, weight)| (bone.as_str(), *weight)))
            }));
        }
    }
    Ok(textures)
}

fn skin_texture_keys(nif: &NifFile, shape_id: usize) -> Option<(String, String)> {
    let shader = nif.get_block(usize::try_from(nif.blocks[shape_id].get_field("Shader Property")?.as_i64()).ok()?)?;
    if shader.type_name != "BSLightingShaderProperty" || shader.get_field("Shader Type").map(NifValue::as_i64) != Some(SHADER_TYPE_SKIN_TINT) {
        return None;
    }
    let set = nif.get_block(usize::try_from(shader.get_field("Texture Set")?.as_i64()).ok()?)?;
    let Some(NifValue::Array(slots)) = set.get_field("Textures") else { return None };
    let key = |slot: usize| match slots.get(slot) {
        Some(NifValue::String(path)) => Some(texture_key(path)).filter(|key| !key.is_empty()),
        _ => None,
    };
    Some((key(0).unwrap_or_default(), key(1)?))
}

/// FO4 lays a worn addon's skin texture (`NAM0`/`NAM1`) on every Skin Tint shape of its model, and an addon naming none keeps the
/// naked race skin's: FO4's own, laid out on other UVs than Skyrim's models. Each converted addon showing Skyrim's human skin names
/// a texture set of the baked one. Returns how many addons did.
/// shortcut: an addon has one skin for all wearers, so a Khajiit's or Argonian's bare arms in shared armor are human; choose by the
/// wearer's race skin at runtime (FusionFramework) to give them theirs.
pub(super) fn name_addon_skins<S: std::hash::BuildHasher>(
    ctx: &mut PhaseCtx<'_>,
    source_root: &Path,
    plugin: &str,
    source_to_target: &HashMap<FormKey, FormKey, S>,
) -> Result<usize, PhaseError> {
    let internal = |error: String| PhaseError::Internal(format!("armor skin textures: {error}"));
    let skins = skin_textures(source_root).map_err(|error| internal(error.to_string()))?;
    let run = &mut *ctx.run;
    let interner = &run.interner;
    let (own, fo4) = (interner.intern(plugin), interner.intern("Fallout4.esm"));
    let read = |handle: u64, schema, key: FormKey| read_record(handle, &form_key_to_read_str(&key, interner), schema, interner).ok();
    let addons: Vec<(FormKey, [Option<String>; 2])> = iter_form_keys_of_sig(run.source_handle_id, SigCode(*b"ARMA"), interner)
        .map_err(|error| internal(error.to_string()))?
        .into_iter()
        .filter_map(|source| {
            let target = source_to_target.get(&source).copied().filter(|target| target.plugin == own)?;
            let addon = read(run.source_handle_id, &run.schema_source, source)?;
            Some((target, ["MOD2", "MOD3"].map(|model| field_strings(&addon, model, interner).next().map(str::to_string))))
        })
        .collect();
    let shown: Vec<[Option<&str>; 2]> = addons
        .par_iter()
        .map(|(_, models)| {
            models.each_ref().map(|model| {
                let path = resolve_path_ci(source_root, &Path::new("meshes").join(model.as_ref()?.replace('\\', "/")))?;
                shown_skin(&NifFile::load(path).ok()?, &skins)
            })
        })
        .collect();

    let template = crate::run::read_target_record_if_available(
        interner,
        plugin,
        run.target_handle_id,
        &run.target_master_record_contexts,
        &run.schema_target,
        FormKey { local: FO4_SKIN_BODY_MALE, plugin: fo4 },
    )
    .map_err(|error| internal(error.to_string()))?;
    let Some(template) = template else { return Ok(0) };
    let state = run.mapper_state.as_mut().ok_or_else(|| internal("no mapper state".into()))?;
    let mut mapper = FormKeyMapper::from_state(state, interner);
    let mut sets = BTreeMap::<&str, Record>::new();
    let mut renamed = Vec::new();
    for ((target, _), shown) in addons.iter().zip(shown) {
        if shown == [None; 2] {
            continue;
        }
        let Some(mut addon) = read(run.target_handle_id, &run.schema_target, *target) else { continue };
        let mut changed = false;
        for (sig, msn) in ["NAM0", "NAM1"].into_iter().zip(shown) {
            let Some(msn) = msn.filter(|_| takes_human_skin(&addon, sig, fo4)) else { continue };
            if !sets.contains_key(msn) {
                let key = super::allocate_head_part(&mut mapper, "TXST.skyrim_skin", msn)?;
                sets.insert(msn, skin_texture_set(template.clone(), key, msn, &skins[msn], interner));
            }
            set_field(&mut addon, sig.as_bytes().try_into().expect("signature"), FieldValue::FormKey(sets[msn].form_key));
            changed = true;
        }
        if changed {
            renamed.push(addon);
        }
    }
    for set in sets.into_values() {
        crate::target_write::add_record_native(run.target_handle_id, set, &run.schema_target, interner).map_err(|error| internal(error.to_string()))?;
    }
    let count = renamed.len();
    crate::target_write::replace_records_native(run.target_handle_id, renamed, &run.schema_target, interner).map_err(|error| internal(error.to_string()))?;
    Ok(count)
}

/// SkinBodyMale_1.
const FO4_SKIN_BODY_MALE: u32 = 0x03_EDE8;

/// The baked skin a source model shows. No Skyrim model shows two.
fn shown_skin<'a>(nif: &NifFile, skins: &'a BTreeMap<String, SkinTexture>) -> Option<&'a str> {
    (0..nif.blocks.len()).find_map(|shape| {
        let (_, msn) = skin_texture_keys(nif, shape)?;
        skins.get_key_value(&msn).map(|(msn, _)| msn.as_str())
    })
}

/// An addon keeps a skin of its own (NakedTorsoKhajiit's). Skyrim's human skins share FO4's record ids, so theirs is FO4's texture.
fn takes_human_skin(addon: &Record, sig: &str, fo4: Sym) -> bool {
    field_form_key(addon, sig).is_none_or(|set| set.plugin == fo4)
}

fn skin_texture_set(mut set: Record, key: FormKey, msn: &str, skin: &SkinTexture, interner: &StringInterner) -> Record {
    let normal = msn.strip_suffix("_msn.dds").unwrap_or(msn);
    let eid = interner.intern(&format!("SkyrimSkin_{}", normal.rsplit('/').next().unwrap_or(normal)));
    set.form_key = key;
    set.eid = Some(eid);
    set_field(&mut set, *b"EDID", FieldValue::String(eid));
    let diffuse = skin.diffuse.strip_suffix(".dds").unwrap_or(&skin.diffuse);
    // Not every model names the gloss map its skin has (the female hands).
    for (slot, path) in [(*b"TX00", format!("{diffuse}_d.dds")), (*b"TX01", format!("{normal}_n.dds")), (*b"TX07", format!("{normal}_s.dds"))] {
        set_field(&mut set, slot, FieldValue::String(interner.intern(&path.replace('/', "\\"))));
    }
    set
}

fn texture_key(path: &str) -> String {
    let path = path.trim_end_matches('\0').trim().replace('\\', "/").to_ascii_lowercase();
    let path = path.trim_start_matches('/');
    path.strip_prefix("textures/").unwrap_or(path).to_string()
}

fn bake(source_root: &Path, data_root: &Path, msn_key: &str, texture: &SkinTexture, fo4_regions: Option<&RegionMeans>) -> Result<Baked, ConversionError> {
    let mut baked = Baked::default();
    let (Some(stem), Some((msn_path, msn))) = (msn_key.strip_suffix("_msn.dds"), read(source_root, msn_key)) else {
        return Ok(baked);
    };
    let normal = model_to_tangent_normal_map(&msn.rgba, msn.width, msn.height, &texture.frames, &texture.triangles);
    let normal_key = format!("{stem}_n.dds");
    baked.1.push((write(data_root, &normal_key, msn.width, msn.height, &normal, "BC5_UNORM")?, msn_path));
    baked.0.push((msn_key.to_string(), texture_set_path(&normal_key)));
    if let (Some(stem), Some((diffuse_path, diffuse))) = (texture.diffuse.strip_suffix(".dds"), read(source_root, &texture.diffuse)) {
        let target = if texture.female { FO4_FEMALE_BODY_MEAN } else { FO4_MALE_BODY_MEAN };
        let mut toned = tone_matched(&diffuse.rgba, diffuse.width, diffuse.height, &normal, msn.width, msn.height, target);
        if let Some(fo4) = fo4_regions {
            toned = region_toned(&toned, diffuse.width, diffuse.height, texture, fo4);
        }
        let diffuse_key = format!("{stem}_d.dds");
        baked.1.push((write(data_root, &diffuse_key, diffuse.width, diffuse.height, &toned, "BC1_UNORM")?, diffuse_path));
        baked.0.push((texture.diffuse.clone(), texture_set_path(&diffuse_key)));
    }
    Ok(baked)
}

fn read(source_root: &Path, key: &str) -> Option<(PathBuf, directxtex_native::DdsRgbaImage)> {
    let path = resolve_path_ci(source_root, &Path::new("textures").join(key))?;
    let image = directxtex_native::read_dds_rgba_image(&path).ok()?;
    Some((path, image))
}

fn write(data_root: &Path, key: &str, width: u32, height: u32, rgba: &[u8], format: &str) -> Result<PathBuf, ConversionError> {
    let path = data_root.join("textures").join(key);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| ConversionError::context(format!("create {}: {error}", parent.display()), error))?;
    }
    directxtex_native::write_dds_rgba_image(&path, width, height, rgba, format, true)
        .map_err(|error| ConversionError::InvalidData(format!("write {}: {error}", path.display())))?;
    Ok(path)
}

fn texture_set_path(key: &str) -> String {
    format!("textures\\{}", key.replace('/', "\\"))
}

/// FO4 skin tones are picked against FO4's body diffuse, which the Skin Tint shader soft-lights them onto. Scales
/// the Skyrim diffuse so its mean over the texels the body covers (`coverage` alpha) is FO4's.
fn tone_matched(diffuse: &[u8], width: u32, height: u32, coverage: &[u8], coverage_width: u32, coverage_height: u32, target: [f64; 3]) -> Vec<u8> {
    let (w, h, cw, ch) = (width as usize, height as usize, coverage_width as usize, coverage_height as usize);
    let (mut sum, mut count) = ([0f64; 3], 0usize);
    for y in 0..h {
        for x in 0..w {
            if coverage[((y * ch / h) * cw + x * cw / w) * 4 + 3] == 0 {
                continue;
            }
            let at = (y * w + x) * 4;
            for channel in 0..3 {
                sum[channel] += f64::from(diffuse[at + channel]);
            }
            count += 1;
        }
    }
    let gain: [f64; 3] = std::array::from_fn(|channel| if sum[channel] > 0.0 { target[channel] * count as f64 / sum[channel] } else { 1.0 });
    let mut out = diffuse.to_vec();
    for pixel in out.chunks_exact_mut(4) {
        for channel in 0..3 {
            pixel[channel] = (f64::from(pixel[channel]) * gain[channel]).round().min(255.0) as u8;
        }
        pixel[3] = 255;
    }
    out
}

/// Per skin region, the mean diffuse (gamma 0-255) at the vertices skinned there; `None` where no vertex is.
type RegionMeans = [Option<[f64; 3]>; REGIONS];

/// Mean diffuse in a 5x5 texel window at `uv`.
fn texel_mean(rgba: &[u8], width: u32, height: u32, uv: [f32; 2]) -> [f64; 3] {
    let (w, h) = (i64::from(width), i64::from(height));
    let (x, y) = ((uv[0].rem_euclid(1.0) * width as f32) as i64, (uv[1].rem_euclid(1.0) * height as f32) as i64);
    let (mut sum, mut count) = ([0.0; 3], 0.0);
    for py in (y - 2).max(0)..(y + 3).min(h) {
        for px in (x - 2).max(0)..(x + 3).min(w) {
            let at = ((py * w + px) * 4) as usize;
            for channel in 0..3 {
                sum[channel] += f64::from(rgba[at + channel]);
            }
            count += 1.0;
        }
    }
    sum.map(|value| value / f64::max(count, 1.0))
}

fn region_means<'a>(samples: impl IntoIterator<Item = ([f64; 3], &'a [f32; REGIONS])>) -> RegionMeans {
    let (mut sum, mut weight) = ([[0.0f64; 3]; REGIONS], [0.0f64; REGIONS]);
    for (color, regions) in samples {
        for region in 0..REGIONS {
            let share = f64::from(regions[region]);
            weight[region] += share;
            for channel in 0..3 {
                sum[region][channel] += share * color[channel];
            }
        }
    }
    std::array::from_fn(|region| (weight[region] > 1e-3).then(|| sum[region].map(|value| value / weight[region])))
}

/// FO4's naked body and hands (`characterassets/{male,female}{body,hands}.nif`) per skin region, from each shape's own
/// diffuse at its vertices.
fn fo4_region_means(target_root: &Path, female: bool) -> Option<RegionMeans> {
    use nif_core_native::operations::access::{array, field, field_num, ref_list};
    let mut samples = Vec::new();
    for part in if female { ["femalebody", "femalehands"] } else { ["malebody", "malehands"] } {
        let path = resolve_path_ci(target_root, Path::new(&format!("meshes/actors/character/characterassets/{part}.nif")))?;
        let nif = NifFile::load(&path).ok()?;
        for shape in &nif.blocks {
            let block = |name: &str| usize::try_from(shape.get_field(name)?.as_i64()).ok().and_then(|id| nif.get_block(id));
            let Some(skin) = block("Skin").filter(|skin| skin.type_name == "BSSkin::Instance") else { continue };
            let bones: Vec<String> = ref_list(skin.get_field("Bones"))
                .into_iter()
                .map(|id| nif.get_block(usize::try_from(id).unwrap_or(usize::MAX)).map(|bone| nif_core_native::operations::access::string_field(bone, "Name")).unwrap_or_default())
                .collect();
            let Some((_, diffuse)) = block("Shader Property")
                .and_then(|shader| nif.get_block(usize::try_from(shader.get_field("Texture Set")?.as_i64()).ok()?))
                .and_then(|set| match array(set.get_field("Textures")).first() {
                    Some(NifValue::String(path)) => read(target_root, &texture_key(path)),
                    _ => None,
                })
            else {
                continue;
            };
            for vertex in array(shape.get_field("Vertex Data")) {
                let Some(uv) = field(vertex, "UV").and_then(|uv| Some([field_num(uv, "u")? as f32, field_num(uv, "v")? as f32])) else { continue };
                let (indices, weights) = (array(field(vertex, "Bone Indices")), array(field(vertex, "Bone Weights")));
                let influences = indices.iter().zip(weights).filter_map(|(index, weight)| {
                    let bone = bones.get(usize::try_from(index.as_i64()).ok()?)?;
                    Some((bone.as_str(), nif_core_native::operations::access::num(weight)? as f32))
                });
                samples.push((texel_mean(&diffuse.rgba, diffuse.width, diffuse.height, uv), region_weights(influences)));
            }
        }
    }
    let means = region_means(samples.iter().map(|(color, regions)| (*color, regions)));
    means.iter().any(Option::is_some).then_some(means)
}

/// Scales each body region of a (globally toned) Skyrim skin diffuse to FO4's mean there, blended across regions by
/// the skin weights the way the body bends; texels no triangle covers keep the global tone.
fn region_toned(diffuse: &[u8], width: u32, height: u32, texture: &SkinTexture, fo4: &RegionMeans) -> Vec<u8> {
    let uvs: Vec<[f32; 2]> = texture.frames.iter().map(|frame| frame.uv).collect();
    let ours = region_means(uvs.iter().zip(&texture.regions).map(|(uv, regions)| (texel_mean(diffuse, width, height, *uv), regions)));
    let gains: [[f64; 3]; REGIONS] = std::array::from_fn(|region| match (fo4[region], ours[region]) {
        (Some(fo4), Some(ours)) => std::array::from_fn(|channel| fo4[channel] / ours[channel].max(1.0)),
        _ => [1.0; 3],
    });
    let vertex_gains: Vec<[f64; 3]> = texture
        .regions
        .iter()
        .map(|regions| std::array::from_fn(|channel| (0..REGIONS).map(|region| f64::from(regions[region]) * gains[region][channel]).sum()))
        .collect();
    let mut out = diffuse.to_vec();
    super::for_each_uv_texel(&uvs, &texture.triangles, width as usize, height as usize, |texel, [a, b, c], l| {
        for channel in 0..3 {
            let gain = vertex_gains[a][channel] * f64::from(l[0]) + vertex_gains[b][channel] * f64::from(l[1]) + vertex_gains[c][channel] * f64::from(l[2]);
            out[texel * 4 + channel] = (f64::from(diffuse[texel * 4 + channel]) * gain).round().clamp(0.0, 255.0) as u8;
        }
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tone_match_moves_the_covered_mean_to_the_fo4_body() {
        let diffuse = [50, 40, 30, 7, 50, 40, 30, 7, 200, 200, 200, 7, 200, 200, 200, 7];
        let coverage = [0, 0, 0, 255, 0, 0, 0, 255, 0, 0, 0, 0, 0, 0, 0, 0];
        let out = tone_matched(&diffuse, 2, 2, &coverage, 2, 2, [100.0, 80.0, 60.0]);
        assert_eq!(&out[..8], &[100, 80, 60, 255, 100, 80, 60, 255]);
        assert_eq!(&out[8..12], &[255, 255, 255, 255], "uncovered texels take the same gain");
    }

    #[test]
    fn skin_regions_read_either_games_bone_names() {
        let region = |names: &[&str]| names.iter().map(|name| skin_region(name)).collect::<Vec<_>>();
        assert_eq!(region(&["NPC L Hand [LHnd]", "NPC R Finger12 [RF12]", "LArm_Hand", "RArm_Finger31"]), [0; 4]);
        assert_eq!(region(&["NPC L Forearm [LLar]", "NPC R ForearmTwist2 [RLt2]", "LArm_ForeArm1", "RArm_ForeArm3_skin"]), [1; 4]);
        assert_eq!(region(&["NPC L UpperArm [LUar]", "NPC R UpperarmTwist1 [RUt1]", "LArm_UpperArm", "RArm_UpperTwist1_skin"]), [2; 4]);
        assert_eq!(region(&["NPC L Foot [Lft ]", "NPC R Toe0 [RToe]", "LLeg_Foot", "RLeg_Toe1"]), [3; 4]);
        assert_eq!(region(&["NPC L Thigh [LThg]", "NPC R Calf [RClf]", "LLeg_Thigh", "RLeg_Calf_skin"]), [4; 4]);
        assert_eq!(region(&["NPC Spine2 [Spn2]", "NPC L Clavicle [LClv]", "Chest", "LArm_Collarbone", "Pelvis_skin"]), [5; 5]);
        assert_eq!(region_weights([("NPC L Forearm [LLar]", 0.75), ("NPC L Hand [LHnd]", 0.25)]), [0.25, 0.75, 0.0, 0.0, 0.0, 0.0]);
    }

    #[test]
    fn a_model_showing_skyrim_skin_names_the_baked_one_unless_its_addon_has_its_own() {
        let msn = "actors/character/male/malehands_1_msn.dds";
        let skins = BTreeMap::from([(msn.to_string(), SkinTexture { diffuse: "actors/character/male/malehands_1.dds".into(), ..SkinTexture::default() })]);
        let model = |shader_type: i64| {
            let mut nif = NifFile::new("skyrimse");
            let set = nif.add_block("BSShaderTextureSet", None);
            let path = |name: &str| NifValue::String(format!("textures\\Actors\\Character\\Male\\{name}"));
            nif.blocks[set].set_field("Textures", NifValue::Array(vec![path("MaleHands_1.dds"), path("MaleHands_1_msn.dds")]));
            let shader = nif.add_block("BSLightingShaderProperty", None);
            nif.blocks[shader].set_field("Shader Type", NifValue::Int(shader_type));
            nif.blocks[shader].set_field("Texture Set", NifValue::Ref(set as i32));
            let shape = nif.add_block("BSTriShape", None);
            nif.blocks[shape].set_field("Shader Property", NifValue::Ref(shader as i32));
            nif
        };
        assert_eq!(shown_skin(&model(SHADER_TYPE_SKIN_TINT), &skins), Some(msn));
        assert_eq!(shown_skin(&model(0), &skins), None, "FO4 swaps textures on Skin Tint shapes only");

        let interner = StringInterner::new();
        let key = |plugin: &str, local| FormKey { local, plugin: interner.intern(plugin) };
        let fo4 = interner.intern("Fallout4.esm");
        let mut addon = Record::new(SigCode(*b"ARMA"), key("Skyrim.esm", 0x103942));
        assert!(takes_human_skin(&addon, "NAM0", fo4));
        set_field(&mut addon, *b"NAM0", FieldValue::FormKey(key("Fallout4.esm", 0x03EDEA)));
        assert!(takes_human_skin(&addon, "NAM0", fo4), "merged with FO4's texture set of the same id");
        set_field(&mut addon, *b"NAM0", FieldValue::FormKey(key("Skyrim.esm", 0x081BA0)));
        assert!(!takes_human_skin(&addon, "NAM0", fo4));

        let set = skin_texture_set(Record::new(SigCode(*b"TXST"), key("Fallout4.esm", FO4_SKIN_BODY_MALE)), key("Skyrim.esm", 0xFFFFF0), msn, &skins[msn], &interner);
        let texture = |sig: &'static str| field_strings(&set, sig, &interner).next().unwrap().to_string();
        assert_eq!(set.form_key, key("Skyrim.esm", 0xFFFFF0));
        assert_eq!([texture("EDID"), texture("TX00"), texture("TX01"), texture("TX07")], [
            "SkyrimSkin_malehands_1",
            r"actors\character\male\malehands_1_d.dds",
            r"actors\character\male\malehands_1_n.dds",
            r"actors\character\male\malehands_1_s.dds",
        ]);
    }

    /// Ralof's cuffs and cuirass name Skyrim's hands and body in the saved plugin; the Khajiit's hands keep theirs, a horse has none.
    #[test]
    #[ignore = "uses official Skyrim.esm and Fallout4.esm and extracted Skyrim meshes (B21_SKYRIM_ESM, B21_FO4_ESM, B21_EXTRACTED)"]
    fn worn_addons_name_skyrims_skin_in_the_saved_plugin() {
        use crate::game::Game;
        use crate::run::{OwnedPluginHandle, RunConfig, RunError, RunParams, create_run};
        use conv_core::plugin::{Plugin, Rec, Sub};
        use conv_legacy_model::formkey_mapper::{MapperOptions, MapperState};
        const PLUGIN: &str = "SkinProbe.esp";
        const KHAJIIT_HANDS_SKIN: u32 = 0x081BA0;
        let env = |name: &str| PathBuf::from(std::env::var_os(name).unwrap_or_else(|| panic!("set {name}")));
        let (skyrim, fallout, extracted) = (env("B21_SKYRIM_ESM"), env("B21_FO4_ESM"), env("B21_EXTRACTED").join("skyrimse"));
        let out = tempfile::tempdir().unwrap();
        let addons = [0x103942u32, 0x0A6D7A, 0x081BA4, 0x036EA7];
        let seed: Vec<_> = addons
            .iter()
            .map(|id| {
                let mut subs = vec![Sub { sig: *b"EDID", data: format!("SkinProbe{id:06X}\0").into_bytes() }];
                if *id == 0x081BA4 {
                    subs.extend([*b"NAM0", *b"NAM1"].map(|sig| Sub { sig, data: (0x01000000 | KHAJIIT_HANDS_SKIN).to_le_bytes().to_vec() }));
                }
                Rec { sig: *b"ARMA", form_id: 0x01000000 | id, flags: 0, version_control: 0, form_version: 131, version2: 0, subs }
            })
            .collect();
        let path = out.path().join(PLUGIN);
        std::fs::write(&path, Plugin::from_records(PLUGIN, &["Fallout4.esm"], &seed).unwrap().bytes()).unwrap();
        let source = OwnedPluginHandle::load_index(&skyrim, "skyrimse").unwrap();
        let master = OwnedPluginHandle::load_index(&fallout, "fo4").unwrap();
        let target = OwnedPluginHandle::load(&path, "fo4", None).unwrap();
        let run = create_run(RunParams {
            source: Game::SkyrimSe, target: Game::Fo4, source_handle_id: source.id(), target_handle_id: target.id(), master_handle_ids: vec![master.id()],
            config: RunConfig { output_plugin_name: PLUGIN.into(), conversion_workers: Some(4), ..Default::default() },
        })
        .unwrap();
        let params = serde_json::json!({});
        let named = run
            .with(|run| -> Result<_, RunError> {
                let mut mapper = MapperState::new([], MapperOptions { output_plugin_name: PLUGIN.into(), generated_object_id_floor: 0xE00000, ..MapperOptions::default() });
                for id in addons {
                    let key = |plugin, local| FormKey { plugin: run.interner.intern(plugin), local };
                    mapper.source_to_target.insert(key("Skyrim.esm", id), key(PLUGIN, id));
                }
                let mapped = mapper.source_to_target.clone();
                run.mapper_state = Some(mapper);
                let mut ctx = PhaseCtx { run, mod_path: out.path(), source_extracted_dir: &extracted, target_extracted_dir: None, target_data_dir: None, params: &params, cancel: &std::sync::atomic::AtomicBool::new(false) };
                name_addon_skins(&mut ctx, &extracted, PLUGIN, &mapped).map_err(|error| RunError::InvalidConfig(error.to_string()))
            })
            .unwrap();
        assert_eq!(named, 2);
        esp_authoring_core::plugin_runtime::plugin_handle_save_no_py(target.id(), &path.to_string_lossy()).unwrap();
        let saved = OwnedPluginHandle::load(&path, "fo4", None).unwrap();
        let interner = StringInterner::new();
        let schema = conv_legacy_model::schema::AuthoringSchema::for_game("fo4").unwrap();
        let record = |local: u32| read_record(saved.id(), &format!("{PLUGIN}:{local:06X}"), &schema, &interner).unwrap();
        let skin = |addon: u32, sig: &str| {
            let set = field_form_key(&record(addon), sig)?;
            assert_eq!(interner.resolve(set.plugin), Some(PLUGIN));
            Some(["TX00", "TX01", "TX07"].map(|slot| field_strings(&record(set.local), slot, &interner).next().unwrap_or_default().to_ascii_lowercase()))
        };
        let of = |sex: &str, part: &str| Some(["_d", "_n", "_s"].map(|kind| format!(r"actors\character\{sex}\{sex}{part}_1{kind}.dds")));
        assert_eq!([skin(0x103942, "NAM0"), skin(0x103942, "NAM1")], [of("male", "hands"), of("female", "hands")]);
        assert_eq!([skin(0x0A6D7A, "NAM0"), skin(0x0A6D7A, "NAM1")], [of("male", "body"), of("female", "body")]);
        assert_eq!(field_form_key(&record(0x081BA4), "NAM0").map(|set| set.local), Some(KHAJIIT_HANDS_SKIN));
        assert_eq!(field_form_key(&record(0x036EA7), "NAM0"), None);
    }

    #[test]
    fn region_toning_gives_each_region_fo4s_tone() {
        let frame = |u: f32, v: f32| TangentFrameVertex { uv: [u, v], normal: [0.0; 3], along_v: [0.0; 3], along_u: [0.0; 3] };
        let forearm = region_weights([("LArm_ForeArm1", 1.0)]);
        let chest = region_weights([("Chest", 1.0)]);
        let texture = SkinTexture {
            frames: vec![frame(0.0, 0.0), frame(0.5, 0.0), frame(0.0, 0.5), frame(0.5, 0.5), frame(1.0, 0.5), frame(0.5, 1.0)],
            triangles: vec![[0, 1, 2], [3, 4, 5]],
            regions: vec![forearm, forearm, forearm, chest, chest, chest],
            ..SkinTexture::default()
        };
        let diffuse = [100u8, 100, 100, 255].repeat(64);
        let mut fo4: RegionMeans = [None; REGIONS];
        fo4[1] = Some([50.0, 40.0, 30.0]);
        fo4[5] = Some([120.0, 100.0, 80.0]);
        let out = region_toned(&diffuse, 8, 8, &texture, &fo4);
        let texel = |x: usize, y: usize| &out[(y * 8 + x) * 4..(y * 8 + x) * 4 + 3];
        assert_eq!(texel(0, 0), [50, 40, 30], "the forearm takes FO4's forearm");
        assert_eq!(texel(4, 4), [120, 100, 80], "the chest takes FO4's chest");
        assert_eq!(texel(7, 0), [100, 100, 100], "texels no triangle covers keep the global tone");
    }
}
