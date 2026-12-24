//! FO76 face texture sets carry only a BGSM, but FO4 face customization reads the TXST slots and packs them into one texture array
//! with the race's base head. An empty slot, or a slice whose format or size differs from the base head, hangs the CK in
//! `BSFaceGenUtils::PrepareHeadPartForShaders` (cell load hangs).

use conv_core::error::ConversionError;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

use rayon::prelude::*;

use conv_legacy_model::ids::{FormKey, SigCode, SubrecordSig};
use crate::phase::copy_materialized_facegen::resolve_path_ci;
use crate::phase::{LogLevel, PhaseCtx, PhaseError, PhaseEvent, PhaseReport};
use conv_legacy_model::record::{FieldEntry, FieldValue, Record};
use crate::session::open_session;
use conv_legacy_model::sym::StringInterner;
use crate::game::Game;

const FACEGEN_TEXTURES: u64 = 0x02;
const HUMAN_RACE: u32 = 0x013746;
const GHOUL_RACE: u32 = 0x0EAFB6;
const SUPER_MUTANT_RACE: u32 = 0x01A009;
const FACE_SUFFIX: &str = "_bacup_face.dds";

#[derive(Clone, Copy)]
enum Slot {
    Diffuse,
    Normal,
    SmoothSpec,
}

const SLOTS: [Slot; 3] = [Slot::Diffuse, Slot::Normal, Slot::SmoothSpec];

impl Slot {
    fn sig(self) -> SubrecordSig {
        SubrecordSig(match self {
            Slot::Diffuse => *b"TX00",
            Slot::Normal => *b"TX01",
            Slot::SmoothSpec => *b"TX07",
        })
    }

    fn face_format(self, mutant: bool) -> (&'static str, u32) {
        match self {
            Slot::Diffuse if mutant => ("BC1_UNORM", 1024),
            Slot::Diffuse => ("BC3_UNORM", 1024),
            Slot::Normal => ("BC5_UNORM", 1024),
            Slot::SmoothSpec => ("BC5_UNORM", 512),
        }
    }
}

fn field<'a>(record: &'a Record, sig: &[u8; 4]) -> Option<&'a FieldValue> {
    record
        .fields
        .iter()
        .find(|entry| &entry.sig.0 == sig)
        .map(|entry| &entry.value)
}

fn form_key_field(record: &Record, sig: &[u8; 4]) -> Option<FormKey> {
    match field(record, sig)? {
        FieldValue::FormKey(fk) if fk.local != 0 => Some(*fk),
        _ => None,
    }
}

fn string_field(record: &Record, sig: &[u8; 4], interner: &StringInterner) -> Option<String> {
    let value = match field(record, sig)? {
        FieldValue::String(sym) => interner.resolve(*sym)?.to_owned(),
        FieldValue::Bytes(bytes) => String::from_utf8_lossy(bytes).into_owned(),
        _ => return None,
    };
    let value = value.trim_matches('\0').trim().to_owned();
    (!value.is_empty()).then_some(value)
}

fn flags(record: &Record) -> u64 {
    match field(record, b"DNAM") {
        Some(FieldValue::Uint(value)) => *value,
        Some(FieldValue::Int(value)) => *value as u64,
        _ => 0,
    }
}

/// Texture path relative to `Textures/`, forward slashes, original case.
fn texture_rel(path: &str) -> Option<String> {
    let path = path.trim_matches('\0').trim().replace('\\', "/");
    let path = path.trim_start_matches('/');
    let path = match path.get(..9) {
        Some(prefix) if prefix.eq_ignore_ascii_case("textures/") => &path[9..],
        _ => path,
    };
    if path.is_empty() || path.contains(':') || path.split('/').any(|part| part == "..") {
        return None;
    }
    // Some FO76 BGSMs name a texture without its extension.
    let has_extension = path.rsplit('/').next().is_some_and(|name| name.contains('.'));
    Some(if has_extension { path.to_owned() } else { format!("{path}.dds") })
}

fn material_slots(data_root: &Path, material: &str) -> Result<[Option<String>; 3], ConversionError> {
    let material_rel = Path::new("materials").join(material.replace('\\', "/"));
    let path = resolve_path_ci(data_root, &material_rel)
        .ok_or_else(|| ConversionError::Missing(format!("converted material {material} is missing")))?;
    let bytes = source_vfs::read(&path).map_err(|e| ConversionError::context(format!("read {}: {e}", path.display()), e))?;
    let bgsm = materials_native::bgsm::parse(&bytes)
        .map_err(|e| ConversionError::context(format!("parse {}: {e}", path.display()), e))?;
    let mut slots = [
        texture_rel(&bgsm.DiffuseTexture),
        texture_rel(&bgsm.NormalTexture),
        texture_rel(&bgsm.SmoothSpecTexture),
    ];
    // Some converted heads ship `_s` beside `_d` while the BGSM slot is empty.
    if slots[2].is_none() {
        slots[2] = slots[0]
            .as_deref()
            .and_then(|diffuse| {
                let stem = diffuse.get(..diffuse.len().checked_sub(6)?)?;
                diffuse[stem.len()..]
                    .eq_ignore_ascii_case("_d.dds")
                    .then(|| format!("{stem}_s.dds"))
            })
            .filter(|spec| texture_file(data_root, spec).is_some());
    }
    Ok(slots)
}

fn texture_file(data_root: &Path, rel: &str) -> Option<PathBuf> {
    resolve_path_ci(data_root, &Path::new("textures").join(rel))
}

/// Head texture sets worn by human, ghoul or super mutant NPCs, whose face
/// arrays are built from the vanilla base head formats; `true` = super mutant.
fn face_texture_sets(
    session: &mut crate::session::PluginSession,
    ctx: &PhaseCtx<'_>,
) -> Result<HashMap<FormKey, bool>, PhaseError> {
    let interner = &ctx.run.interner;
    let mut sets = HashMap::new();
    for key in session
        .form_keys_of_sig(SigCode(*b"NPC_"), interner)
        .map_err(|e| PhaseError::Internal(e.to_string()))?
    {
        let npc = session
            .record_decoded(&key, &ctx.run.schema_target, interner)
            .map_err(|e| PhaseError::Internal(e.to_string()))?;
        let (Some(race), Some(texture)) = (form_key_field(&npc, b"RNAM"), form_key_field(&npc, b"FTST"))
        else {
            continue;
        };
        let vanilla = interner
            .resolve(race.plugin)
            .is_some_and(|plugin| plugin.eq_ignore_ascii_case("Fallout4.esm"));
        if vanilla && matches!(race.local, HUMAN_RACE | GHOUL_RACE | SUPER_MUTANT_RACE) {
            sets.entry(texture).or_insert(race.local == SUPER_MUTANT_RACE);
        }
    }
    Ok(sets)
}

/// Re-encode `input` at the base head's format and size. sRGB tags are dropped without converting texels: FO4 shades face textures
/// as stored.
fn write_face_texture(input: &Path, output: &Path, slot: Slot, mutant: bool) -> Result<(), ConversionError> {
    let mut bytes = source_vfs::read(input).map_err(|e| ConversionError::context(format!("read {}: {e}", input.display()), e))?;
    untag_srgb(&mut bytes);
    let image = directxtex_native::read_dds_rgba_image_bytes(&bytes)
        .map_err(|e| ConversionError::context(format!("decode {}: {e}", input.display()), e))?;
    let (format, size) = slot.face_format(mutant);
    let chain = face_mip_chain(image.width, image.height, image.rgba, size)
        .map_err(|e| ConversionError::context(format!("{}: {e}", input.display()), e))?;
    let encoded = directxtex_native::encode_dds_from_owned_rgba8_chain(chain, format, true, None)?;
    std::fs::write(output, encoded).map_err(|e| ConversionError::context(format!("write {}: {e}", output.display()), e))
}

fn untag_srgb(bytes: &mut [u8]) -> bool {
    if bytes.get(84..88) != Some(b"DX10") || bytes.len() < 132 {
        return false;
    }
    let format = u32::from_le_bytes(bytes[128..132].try_into().unwrap());
    let unorm = match format {
        29 => 28,
        72 => 71,
        75 => 74,
        78 => 77,
        91 => 87,
        93 => 88,
        99 => 98,
        _ => return false,
    };
    bytes[128..132].copy_from_slice(&u32::to_le_bytes(unorm));
    true
}

fn face_mip_chain(
    width: u32,
    height: u32,
    rgba: Vec<u8>,
    size: u32,
) -> Result<Vec<(u32, u32, Vec<u8>)>, ConversionError> {
    if width != height || !width.is_power_of_two() {
        return Err(ConversionError::InvalidData(format!("{width}x{height} is not a square power-of-two texture")));
    }
    let (base_size, base) = if width < size {
        (size, upscale_nearest(&rgba, width, size / width))
    } else {
        (width, rgba)
    };
    Ok(directxtex_native::rgba8_box_mip_chain(base_size, base_size, &base)?
        .into_iter()
        .skip_while(|(level_width, _, _)| *level_width > size)
        .collect())
}

fn upscale_nearest(rgba: &[u8], width: u32, factor: u32) -> Vec<u8> {
    let (width, factor) = (width as usize, factor as usize);
    let out_width = width * factor;
    let mut out = Vec::with_capacity(out_width * out_width * 4);
    for y in 0..out_width {
        let row = &rgba[(y / factor) * width * 4..(y / factor + 1) * width * 4];
        for x in 0..out_width {
            out.extend_from_slice(&row[(x / factor) * 4..(x / factor) * 4 + 4]);
        }
    }
    out
}

/// The race's base head texture for slot `index`: FO4's super mutant head, or the human/ghoul head of the race folder the set sits under.
fn base_head_texture(slots: &[Option<String>; 3], index: usize, mutant: bool) -> Option<String> {
    let suffix = ["_d", "_n", "_s"][index];
    if mutant {
        return Some(format!("Actors/SuperMutant/SuperMutantHead{suffix}.dds"));
    }
    slots.iter().flatten().find_map(|rel| {
        rel.split('/').find_map(|part| {
            let part = part.to_ascii_lowercase();
            BASE_HEADS
                .iter()
                .find(|(race, _)| *race == part)
                .map(|(race, stem)| format!("Actors/Character/{race}/{stem}{suffix}.dds"))
        })
    })
}

/// The CK builds a face from its set's material, not its slots, whenever it has one; FO4's human face sets carry none.
/// A FO76 head BGSM's sRGB `_d` fails the face array's format check, the CK drops that face without waiting for its
/// streamed slices, and their late completions hang the next face's exact-count wait.
fn drop_material(texture: &mut Record) -> bool {
    let before = texture.fields.len();
    texture.fields.retain(|entry| entry.sig.0 != *b"MNAM");
    texture.fields.len() != before
}

fn face_rel(rel: &str) -> String {
    format!("{}{FACE_SUFFIX}", rel.strip_suffix(".dds").unwrap_or(rel))
}

/// FO4's human and ghoul base heads: (race folder, file stem). The face array
/// takes their `_d`/`_n`/`_s` as slices, so a replacement must keep FO4's format.
const BASE_HEADS: [(&str, &str); 4] = [
    ("basehumanmale", "basemalehead"),
    ("basehumanfemale", "basefemalehead"),
    ("ghoulmale", "ghoulmalehead"),
    ("ghoulfemale", "ghoulfemalehead"),
];

fn bgsm_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if source_vfs::is_dir(&path) {
            bgsm_files(&path, out);
        } else if path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("bgsm")) {
            out.push(path);
        }
    }
}

/// A real head texture for a FO76 `Actors/Customization/Character/...` path, which FO76 composites at runtime: the same file outside
/// `Customization/`, else the race folder's base head. Copied in from the FO76 source when the mod lacks it.
fn customization_replacement(data_root: &Path, source_root: &Path, rel: &str) -> Option<String> {
    let lower = rel.to_ascii_lowercase();
    let start = lower.find("customization/")?;
    let plain = format!("{}{}", &rel[..start], &rel[start + "customization/".len()..]);
    let suffix = &lower[lower.rfind('_')?..];
    let folder = plain.rsplit('/').nth(1)?.to_ascii_lowercase();
    let base = BASE_HEADS
        .iter()
        .find(|(race, _)| *race == folder)
        .map(|(race, stem)| format!("Actors/Character/{race}/{stem}{suffix}"));
    let candidate = std::iter::once(plain).chain(base).next()?;
    if texture_file(data_root, &candidate).is_some() {
        return Some(candidate);
    }
    let source = resolve_path_ci(source_root, &Path::new("textures").join(&candidate))?;
    let output = data_root.join("textures").join(candidate.to_ascii_lowercase());
    std::fs::create_dir_all(output.parent()?).ok()?;
    std::fs::write(&output, source_vfs::read(source).ok()?).ok()?;
    Some(candidate)
}

/// Points FO76 head BGSMs at real textures. Actors without FaceGen (the player)
/// render the race head material as is, so a `Customization/` slot draws nothing.
fn resolve_customization_heads(
    data_root: &Path,
    source_root: &Path,
    warnings: &mut Vec<String>,
) -> Result<u32, PhaseError> {
    let mut materials = Vec::new();
    bgsm_files(&data_root.join("materials").join("actors"), &mut materials);
    let mut changed = 0;
    for path in materials {
        let Ok(bytes) = source_vfs::read(&path) else { continue };
        let Ok(mut bgsm) = materials_native::bgsm::parse(&bytes) else { continue };
        let mut dirty = false;
        let slots = [Some(&mut bgsm.DiffuseTexture), Some(&mut bgsm.NormalTexture), bgsm.LightingTexture.as_mut()];
        for slot in slots.into_iter().flatten() {
            let Some(rel) = texture_rel(slot) else { continue };
            if !rel.to_ascii_lowercase().contains("/customization/") || texture_file(data_root, &rel).is_some() {
                continue;
            }
            match customization_replacement(data_root, source_root, &rel) {
                Some(real) => {
                    *slot = real;
                    dirty = true;
                }
                None => warnings.push(format!("{}: no real texture for {rel}", path.display())),
            }
        }
        if dirty {
            std::fs::write(&path, materials_native::bgsm::write(&bgsm))
                .map_err(|e| PhaseError::Internal(format!("write {}: {e}", path.display())))?;
            changed += 1;
        }
    }
    Ok(changed)
}

/// Re-encodes FO76 files that replace FO4's base head textures to the face array's format and size.
fn reencode_base_heads(data_root: &Path) -> Result<u32, PhaseError> {
    let mut written = 0;
    for (race, stem) in BASE_HEADS {
        for (slot, suffix) in SLOTS.into_iter().zip(["_d", "_n", "_s"]) {
            let rel = format!("actors/character/{race}/{stem}{suffix}.dds");
            let Some(path) = texture_file(data_root, &rel) else { continue };
            let bytes = source_vfs::read(&path).map_err(|e| PhaseError::Internal(format!("read {}: {e}", path.display())))?;
            let probe = directxtex_native::read_dds_probe_bytes(&bytes).map_err(PhaseError::Internal)?;
            let (format, size) = slot.face_format(false);
            let wanted = match format {
                "BC3_UNORM" => 77,
                _ => 83,
            };
            if probe.dxgi_format == wanted && probe.width == size && probe.height == size {
                continue;
            }
            write_face_texture(&path, &path, slot, false).map_err(|error| PhaseError::Internal(error.to_string()))?;
            written += 1;
        }
    }
    Ok(written)
}

/// FO4 binds an NPC's FaceGen head textures by name (`<id>_d`, `_msn`, `_s`) whatever its NIF names, and a missing or mismatched one
/// hangs the CK in the same face-array wait. For each FO76-shipped face this writes the vanilla set: `_d` untagged, `_msn` BC1 1024 and
/// `_s` BC5 512, built like every FO76 spec/gloss map. `clones` are `(target_local, source_local)` pairs: materialized NPCs wearing a
/// copy of a FO76 face.
fn repair_facegen_textures(
    data_root: &Path,
    source_root: &Path,
    plugin: &str,
    clones: &[(u32, u32)],
    warnings: &mut Vec<String>,
) -> Result<u32, PhaseError> {
    let rel = Path::new("textures/actors/character/facecustomization").join(plugin.to_ascii_lowercase());
    let (dir, source_dir) = (data_root.join(&rel), source_root.join(&rel));
    if !source_vfs::is_dir(&dir) {
        return Ok(0);
    }
    if !source_vfs::is_dir(&source_dir) {
        warnings.push(format!(
            "FO76 FaceGen source faces not found at {}: only `_d` untagged, no `_msn`/`_s` written",
            source_dir.display()
        ));
        return untag_facegen_diffuse(&dir);
    }
    let entries = source_vfs::read_dir(&source_dir).map_err(|e| PhaseError::Internal(format!("read {}: {e}", source_dir.display())))?;
    let shipped: HashSet<String> = entries
        .into_iter()
        .filter_map(|entry| entry.file_name()?.to_str().map(str::to_owned))
        .filter_map(|name| name.to_ascii_lowercase().strip_suffix("_d.dds").map(str::to_owned))
        .collect();
    let mut faces: Vec<(String, String)> = shipped.iter().map(|stem| (stem.clone(), stem.clone())).collect();
    faces.extend(clones.iter().map(|(target, source)| (format!("{target:08x}"), format!("{source:08x}"))).filter(|(_, source)| shipped.contains(source)));
    faces.retain(|(stem, _)| source_vfs::is_file(&dir.join(format!("{stem}_d.dds"))));
    faces.sort();
    faces.dedup_by(|a, b| a.0 == b.0);
    let geometry = data_root.join("meshes/actors/character/facegendata/facegeom").join(plugin.to_ascii_lowercase());
    let mut written = vec![Ok(0); faces.len()];
    let mut families = HashMap::<String, Vec<_>>::new();
    for ((stem, source), result) in faces.into_iter().zip(&mut written) {
        families.entry(source).or_default().push((stem, result));
    }
    let flat_normal = std::sync::OnceLock::new();
    families.into_par_iter().for_each(|(source, family)| {
        let normal_path = source_dir.join(format!("{source}_n.dds"));
        let encoded;
        let normal = if source_vfs::is_file(&normal_path) {
            encoded = encode_facegen_normal(Some(&normal_path));
            &encoded
        } else {
            flat_normal.get_or_init(|| encode_facegen_normal(None))
        };
        let lighting = source_dir.join(format!("{source}_l.dds"));
        let lighting = source_vfs::is_file(&lighting).then_some(lighting.as_path());
        family.into_par_iter().for_each(|(stem, result)| {
            let facegeom = geometry.join(format!("{stem}.nif"));
            *result = repair_facegen_set(&dir, source_root, &facegeom, &stem, normal, lighting);
        });
    });
    written.into_iter().try_fold(0, |sum, result| result.map(|count| sum + count).map_err(PhaseError::Internal))
}

/// Drops the sRGB tag of every `<id>_d.dds` in `dir`, header only: FO4's FaceGen `_d` are BC1_UNORM.
fn untag_facegen_diffuse(dir: &Path) -> Result<u32, PhaseError> {
    let entries = std::fs::read_dir(dir).map_err(|e| PhaseError::Internal(format!("read {}: {e}", dir.display())))?;
    let mut written = 0;
    for path in entries.filter_map(|entry| Some(entry.ok()?.path())) {
        if !path.file_name().and_then(|name| name.to_str()).is_some_and(|name| name.to_ascii_lowercase().ends_with("_d.dds")) {
            continue;
        }
        written += untag_facegen_file(&path).map_err(PhaseError::Internal)?;
    }
    Ok(written)
}

fn untag_facegen_file(path: &Path) -> Result<u32, String> {
    use std::io::{ErrorKind, Read, Seek, SeekFrom, Write};
    let io = |e: std::io::Error| format!("{}: {e}", path.display());
    let mut file = std::fs::OpenOptions::new().read(true).write(true).open(path)
        .or_else(|_| std::fs::File::open(path)).map_err(io)?;
    let mut header = [0; 132];
    match file.read_exact(&mut header) {
        Ok(()) => {}
        Err(e) if e.kind() == ErrorKind::UnexpectedEof => return Ok(0),
        Err(e) => return Err(io(e)),
    }
    if !untag_srgb(&mut header) {
        return Ok(0);
    }
    file.seek(SeekFrom::Start(128)).map_err(io)?;
    file.write_all(&header[128..132]).map_err(io)?;
    Ok(1)
}

/// A two-channel tangent normal (BC5, decoded to RGBA8: 128 is zero, SNORM included) as a FO4 face `_msn`
/// pixel set: X and Y kept, Z rebuilt, so a flat normal is 128,128,255.
pub(crate) fn normal_with_z(rgba: &[u8]) -> Vec<u8> {
    rgba.chunks_exact(4)
        .flat_map(|p| {
            let [x, y] = [p[0], p[1]].map(|c| f32::from(c) / 255.0 * 2.0 - 1.0);
            let z = (1.0 - x * x - y * y).max(0.0).sqrt();
            [p[0], p[1], ((z * 0.5 + 0.5) * 255.0).round() as u8, 255]
        })
        .collect()
}

fn encode_facegen_dds(rgba: Vec<u8>, width: u32, height: u32, format: &str, size: u32) -> Result<Vec<u8>, String> {
    let chain = face_mip_chain(width, height, rgba, size).map_err(|e| e.to_string())?;
    directxtex_native::encode_dds_from_owned_rgba8_chain(chain, format, true, None)
}

fn encode_facegen_normal(source: Option<&Path>) -> Result<Vec<u8>, String> {
    let (width, height, rgba) = match source {
        Some(normal) => {
            let bytes = source_vfs::read(normal).map_err(|e| format!("read {}: {e}", normal.display()))?;
            let image = directxtex_native::read_dds_rgba_image_bytes(&bytes).map_err(|e| format!("decode {}: {e}", normal.display()))?;
            (image.width, image.height, normal_with_z(&image.rgba))
        }
        None => (4, 4, [128, 128, 255, 255].repeat(16)),
    };
    encode_facegen_dds(rgba, width, height, "BC1_UNORM", 1024)
}

fn repair_facegen_set(
    dir: &Path,
    source_root: &Path,
    facegeom: &Path,
    stem: &str,
    normal: &Result<Vec<u8>, String>,
    source_lighting: Option<&Path>,
) -> Result<u32, String> {
    let file = |suffix: &str| dir.join(format!("{stem}_{suffix}.dds"));
    let write = |path: &Path, bytes: &[u8]| std::fs::write(path, bytes).map_err(|e| format!("write {}: {e}", path.display()));
    let written = untag_facegen_file(&file("d"))?;
    write(&file("msn"), normal.as_deref().map_err(|e| format!("{stem}: {e}"))?)?;
    // A face without its own `_l` takes its race head's, as FO76 does (an NPC's `_l` is the head's).
    let head = race_head_stem(facegeom).unwrap_or_else(|| "actors/character/basehumanmale/basemalehead".into());
    let head_map = |suffix: &str| Some(source_root.join(format!("textures/{head}_{suffix}.dds"))).filter(|path| source_vfs::is_file(&path));
    let lighting = source_lighting.map(Path::to_owned).or_else(|| head_map("l")).ok_or_else(|| format!("{stem}: no _l and no {head}_l"))?;
    let lighting = directxtex_native::read_dds_float_rgba_image(&lighting).map_err(|e| format!("decode {}: {e}", lighting.display()))?;
    // FO76 head reflectivity maps are flat (4x4, dielectric skin).
    let f0 = match head_map("r") {
        Some(path) => {
            let image = directxtex_native::read_dds_float_rgba_image(&path).map_err(|e| format!("decode {}: {e}", path.display()))?;
            let n = (image.rgba.len() / 4).max(1) as f32;
            std::array::from_fn::<f32, 4, _>(|c| image.rgba.iter().skip(c).step_by(4).sum::<f32>() / n)
        }
        None => [0.04, 0.04, 0.04, 1.0],
    };
    let (w, h) = (lighting.width as usize, lighting.height as usize);
    let reflectivity = f0.repeat(w * h);
    let spec = materials_native::texture_convert::fo76_reflectivity_lighting_to_fo4_specgloss_pixels(&reflectivity, &lighting.rgba, w, h, w, h)
        .map_err(|e| format!("{stem}: {e}"))?;
    let spec: Vec<u8> = spec.iter().map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8).collect();
    write(&file("s"), &encode_facegen_dds(spec, lighting.width, lighting.height, "BC5_UNORM", 512).map_err(|e| format!("{stem}: {e}"))?)?;
    Ok(written + 2)
}

/// `(target_local, source_local)` of the materialized NPCs `copy_materialized_facegen` gave a copy of
/// another of `plugin`'s faces.
fn materialized_faces(mod_path: &Path, plugin: &str) -> Result<Vec<(u32, u32)>, PhaseError> {
    let path = crate::materialized_npc_facegen::manifest_path(mod_path);
    if !source_vfs::is_file(&path) {
        return Ok(Vec::new());
    }
    let bytes = source_vfs::read(&path).map_err(|e| PhaseError::Internal(format!("read {}: {e}", path.display())))?;
    let manifest: crate::materialized_npc_facegen::FacegenAliasManifest =
        serde_json::from_slice(&bytes).map_err(|e| PhaseError::Internal(format!("decode {}: {e}", path.display())))?;
    Ok(manifest
        .aliases
        .iter()
        .filter(|alias| alias.target_plugin.eq_ignore_ascii_case(plugin) && alias.source_plugin.eq_ignore_ascii_case(plugin))
        .map(|alias| (alias.target_local, alias.source_local))
        .collect())
}

/// The race head (`actors/character/<race>/<head>`, lowercase) whose `_s` the FaceGen head's
/// texture set names in slot 7.
fn race_head_stem(facegeom: &Path) -> Option<String> {
    use nif_core_native::model::{NifFile, NifValue};
    let nif = NifFile::load(facegeom.to_path_buf()).ok()?;
    nif.blocks.iter().find_map(|block| {
        let NifValue::Array(textures) = block.get_field("Textures")? else { return None };
        let text = |index: usize| match textures.get(index)? {
            NifValue::String(value) => Some(value.replace('/', "\\").to_ascii_lowercase()),
            _ => None,
        };
        if !text(0)?.contains("facecustomization") {
            return None;
        }
        let spec = text(7)?;
        let spec = spec.strip_prefix("textures\\").unwrap_or(&spec);
        Some(spec.strip_suffix("_s.dds")?.replace('\\', "/"))
    })
}

/// The file-only head repairs, also run by the materials-only regen: `(heads, base_heads)`.
pub(crate) fn repair_head_files(
    data_root: &Path,
    source_root: &Path,
    warnings: &mut Vec<String>,
) -> Result<(u32, u32), PhaseError> {
    let heads = resolve_customization_heads(data_root, source_root, warnings)?;
    Ok((heads, reencode_base_heads(data_root)?))
}

pub(super) fn repair(ctx: &mut PhaseCtx<'_>) -> Result<PhaseReport, PhaseError> {
    if ctx.run.source != Game::Fo76 || ctx.run.target != Game::Fo4 {
        return Ok(PhaseReport::default());
    }
    let data_root = ctx.mod_path.join("data");
    let mut head_warnings = Vec::new();
    let (heads, base_heads) = repair_head_files(&data_root, ctx.source_extracted_dir, &mut head_warnings)?;
    let mut session = open_session(ctx.run.target_handle_id, None)
        .map_err(|e| PhaseError::Internal(e.to_string()))?;
    let output_plugin = ctx
        .run
        .interner
        .intern(&session.target_slot().parsed.plugin_name);
    let face_sets = face_texture_sets(&mut session, ctx)?;
    let plugin = session.target_slot().parsed.plugin_name.clone();
    let clones = materialized_faces(ctx.mod_path, &plugin)?;
    let facegen_textures = repair_facegen_textures(&data_root, ctx.source_extracted_dir, &plugin, &clones, &mut head_warnings)?;

    let mut report = PhaseReport::default();
    let mut warnings = head_warnings;
    let mut written = HashSet::new();
    let mut encodes = Vec::new();
    let mut filled = Vec::new();
    let mut incomplete_faces = Vec::new();
    for key in session
        .form_keys_of_sig(SigCode(*b"TXST"), &ctx.run.interner)
        .map_err(|e| PhaseError::Internal(e.to_string()))?
    {
        ctx.check_cancel()?;
        if key.plugin != output_plugin {
            continue;
        }
        let mut texture = session
            .record_decoded(&key, &ctx.run.schema_target, &ctx.run.interner)
            .map_err(|e| PhaseError::Internal(e.to_string()))?;
        let face = face_sets.get(&key).copied();
        let present = SLOTS.map(|slot| string_field(&texture, &slot.sig().0, &ctx.run.interner));
        // Face sets whose slots are already filled still need the base head's formats.
        let refill = face.is_some()
            && present.iter().flatten().filter_map(|rel| texture_rel(rel)).any(|rel| {
                !rel.to_ascii_lowercase().ends_with(FACE_SUFFIX) && texture_file(&data_root, &rel).is_some()
            });
        if flags(&texture) & FACEGEN_TEXTURES == 0 {
            continue;
        }
        if present.iter().any(Option::is_some) && !refill {
            if face.is_some() && drop_material(&mut texture) {
                filled.push(texture);
            }
            continue;
        }
        let slots = if present.iter().any(Option::is_some) {
            present.map(|rel| rel.and_then(|rel| texture_rel(&rel)))
        } else {
            let Some(material) = string_field(&texture, b"MNAM", &ctx.run.interner) else {
                continue;
            };
            match material_slots(&data_root, &material) {
                Ok(slots) => slots,
                Err(error) => {
                    warnings.push(format!("TXST {:06X}: {error}", key.local));
                    continue;
                }
            }
        };
        let mut entries = Vec::new();
        let mut empty_slot = false;
        for (index, slot) in SLOTS.into_iter().enumerate() {
            let rel = if let Some(mutant) = face {
                // A texture that exists nowhere falls back to the race's base head.
                let fallback = base_head_texture(&slots, index, mutant);
                let mut chosen = None;
                for candidate in slots[index].iter().cloned().chain(fallback) {
                    if let Some(input) = texture_file(&data_root, &candidate) {
                        chosen = Some((candidate, Some(input)));
                        break;
                    }
                    // A vanilla FO4 texture (the base ghoul heads) already has the face array's format.
                    if ctx.vanilla_target_file(&format!("textures/{}", candidate.to_ascii_lowercase())).is_some() {
                        chosen = Some((candidate, None));
                        break;
                    }
                }
                let Some((mut rel, input)) = chosen else {
                    empty_slot = true;
                    continue;
                };
                if let Some(input) = input {
                    let output_rel = face_rel(&rel);
                    let output = input.with_file_name(
                        Path::new(&output_rel).file_name().expect("texture file name"),
                    );
                    if written.insert(output.clone()) {
                        encodes.push((input, output, slot, mutant));
                    }
                    rel = output_rel;
                }
                rel
            } else {
                let Some(rel) = slots[index].clone() else { continue };
                rel
            };
            entries.push(FieldEntry {
                sig: slot.sig(),
                value: FieldValue::String(ctx.run.interner.intern(&rel.replace('/', "\\"))),
            });
        }
        if empty_slot {
            incomplete_faces.push(format!("{:06X}", key.local));
        }
        if entries.is_empty() {
            continue;
        }
        texture.fields.retain(|entry| !SLOTS.iter().any(|slot| entry.sig == slot.sig()));
        if face.is_some() {
            drop_material(&mut texture);
        }
        let insert_at = texture
            .fields
            .iter()
            .rposition(|entry| matches!(&entry.sig.0, b"OBND" | b"EDID"))
            .map_or(0, |index| index + 1);
        texture.fields.insert_many(insert_at, entries);
        filled.push(texture);
    }
    let cancel = ctx.cancel;
    let encoded: Vec<Result<(), ConversionError>> = encodes
        .par_iter()
        .map(|(input, output, slot, mutant)| {
            if cancel.load(Ordering::Relaxed) {
                Err(ConversionError::Cancelled)
            } else {
                write_face_texture(input, output, *slot, *mutant)
            }
        })
        .collect();
    ctx.check_cancel()?;
    for result in encoded {
        result.map_err(|error| PhaseError::Internal(error.to_string()))?;
    }
    for texture in filled {
        if session
            .replace_record_contents(texture, &ctx.run.schema_target, &ctx.run.interner)
            .map_err(|e| PhaseError::Internal(e.to_string()))?
        {
            report.records_changed += 1;
        }
    }
    report.assets_written = written.len() as u32 + heads + base_heads + facegen_textures;
    if !incomplete_faces.is_empty() {
        // An empty face slot hangs the CK and the game loading any cell with that NPC.
        warnings.push(format!(
            "{} face texture set(s) still have an empty slot (CK cell-load hang): TXST {}",
            incomplete_faces.len(),
            incomplete_faces.join(", ")
        ));
    }
    report.warnings = warnings.len() as u32;
    for message in warnings {
        let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
            phase: "finalize_plugin_records",
            level: LogLevel::Warn,
            message,
        });
    }
    let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
        phase: "finalize_plugin_records",
        level: LogLevel::Info,
        message: format!(
            "finalize_plugin_records: {} face texture set(s) filled from their materials, {} face texture(s) re-encoded, \
             {heads} head material(s) pointed at real textures, {base_heads} FO4 base head texture(s) re-encoded,              {facegen_textures} FaceGen texture(s) written in FO4's set",
            report.records_changed,
            written.len()
        ),
    });
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::phase::Phase;
    use crate::run::{RunConfig, RunError, RunParams, create_run};
    use conv_legacy_model::schema::AuthoringSchema;
    use esp_authoring_core::plugin_runtime::{
        plugin_handle_add_master_native, plugin_handle_close_native, plugin_handle_new_no_py,
    };
    use std::sync::{Arc, atomic::AtomicBool};

    const OUTPUT: &str = "SeventySix.esm";

    fn run_final(handle: u64, root: &Path) -> PhaseReport {
        let owned = create_run(RunParams {
            source: Game::Fo76,
            target: Game::Fo4,
            source_handle_id: 0,
            target_handle_id: handle,
            master_handle_ids: vec![],
            config: RunConfig::default(),
        })
        .unwrap();
        let vanilla = root.join("fo4");
        let report = owned.with(|run| -> Result<PhaseReport, RunError> {
            let params = serde_json::json!({"regenerate_modt": false, "rebuild_cell_offsets": false});
            let cancel = Arc::new(AtomicBool::new(false));
            let mut ctx = PhaseCtx {
                run,
                mod_path: root,
                source_extracted_dir: root,
                target_extracted_dir: Some(&vanilla),
                target_data_dir: None,
                params: &params,
                cancel: &cancel,
            };
            super::super::FinalizePluginRecordsPhase
                .run(&mut ctx)
                .map_err(|e| RunError::InvalidConfig(e.to_string()))
        })
        .unwrap();
        drop(owned);
        report
    }

    fn write_dds(path: &Path, format: &str, pixel: [u8; 4]) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let bytes = directxtex_native::encode_dds_from_owned_rgba8_chain(
            vec![(4, 4, pixel.repeat(16))],
            format,
            false,
            None,
        )
        .unwrap();
        std::fs::write(path, bytes).unwrap();
    }

    fn write_bgsm(path: &Path, diffuse: &str, normal: &str, spec: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut material = materials_native::bgsm::BgsmData::default();
        material.header.signature = materials_native::bgsm::BGSM_SIGNATURE;
        material.header.version = 2;
        material.DiffuseTexture = diffuse.into();
        material.NormalTexture = normal.into();
        material.SmoothSpecTexture = spec.into();
        std::fs::write(path, materials_native::bgsm::write(&material)).unwrap();
    }

    fn texture_txst(key: FormKey, material: &str, interner: &StringInterner) -> Record {
        let mut record = Record::new(SigCode(*b"TXST"), key);
        record.fields.extend([
            FieldEntry {
                sig: SubrecordSig(*b"DNAM"),
                value: FieldValue::Uint(FACEGEN_TEXTURES),
            },
            FieldEntry {
                sig: SubrecordSig(*b"MNAM"),
                value: FieldValue::String(interner.intern(material)),
            },
        ]);
        record
    }

    #[test]
    fn face_texture_sets_take_material_slots_and_base_head_formats() {
        let directory = tempfile::tempdir().unwrap();
        let data = directory.path().join("data");
        let textures = data.join("textures/actors/corpse/male");
        write_dds(&textures.join("head_d.dds"), "R8G8B8A8_UNORM_SRGB", [200, 100, 50, 255]);
        write_dds(&textures.join("head_n.dds"), "R8G8B8A8_UNORM", [128, 128, 255, 255]);
        write_dds(&textures.join("head_s.dds"), "R8G8B8A8_UNORM", [90, 30, 0, 255]);
        write_bgsm(
            &data.join("materials/actors/corpse/malehead.bgsm"),
            "Actors/Corpse/Male/Head_d.dds",
            "Actors/Corpse/Male/Head_n.dds",
            "",
        );
        write_bgsm(
            &data.join("materials/actors/corpse/malebody.bgsm"),
            "Actors/Corpse/Male/Body_d.dds",
            "Actors/Corpse/Male/Body_n.dds",
            "Actors/Corpse/Male/Body_s.dds",
        );

        let interner = StringInterner::new();
        let key = |local| FormKey {
            plugin: interner.intern(OUTPUT),
            local,
        };
        let mut npc = Record::new(SigCode(*b"NPC_"), key(0xA00));
        npc.fields.extend([
            FieldEntry {
                sig: SubrecordSig(*b"RNAM"),
                value: FieldValue::FormKey(FormKey {
                    plugin: interner.intern("Fallout4.esm"),
                    local: HUMAN_RACE,
                }),
            },
            FieldEntry {
                sig: SubrecordSig(*b"FTST"),
                value: FieldValue::FormKey(key(0x900)),
            },
        ]);
        let records = vec![
            texture_txst(key(0x900), r"actors\corpse\malehead.bgsm", &interner),
            texture_txst(key(0x901), r"actors\corpse\malebody.bgsm", &interner),
            npc,
        ];
        let handle = plugin_handle_new_no_py(OUTPUT, Some("fo4"));
        plugin_handle_add_master_native(handle, "Fallout4.esm", None).unwrap();
        let schema = AuthoringSchema::for_game("fo4").unwrap();
        open_session(handle, None)
            .unwrap()
            .add_records(records, &schema, &interner)
            .unwrap();

        let report = run_final(handle, directory.path());
        assert_eq!((report.records_changed, report.assets_written), (3, 3));

        let mut session = open_session(handle, None).unwrap();
        let mut slots = |local| {
            let record = session.record_decoded(&key(local), &schema, &interner).unwrap();
            SLOTS.map(|slot| string_field(&record, &slot.sig().0, &interner))
        };
        assert_eq!(
            slots(0x900),
            [
                Some(r"Actors\Corpse\Male\Head_d_bacup_face.dds".into()),
                Some(r"Actors\Corpse\Male\Head_n_bacup_face.dds".into()),
                Some(r"Actors\Corpse\Male\Head_s_bacup_face.dds".into()),
            ]
        );
        assert_eq!(
            slots(0x901),
            [
                Some(r"Actors\Corpse\Male\Body_d.dds".into()),
                Some(r"Actors\Corpse\Male\Body_n.dds".into()),
                Some(r"Actors\Corpse\Male\Body_s.dds".into()),
            ]
        );
        let mut material = |local| {
            let record = session.record_decoded(&key(local), &schema, &interner).unwrap();
            string_field(&record, b"MNAM", &interner)
        };
        assert_eq!(
            (material(0x900), material(0x901)),
            (None, Some(r"actors\corpse\malebody.bgsm".into()))
        );
        drop(session);

        for (name, size, format, mips) in [
            ("head_d_bacup_face.dds", 1024, 77, 11),
            ("head_n_bacup_face.dds", 1024, 83, 11),
            ("head_s_bacup_face.dds", 512, 83, 10),
        ] {
            let probe = directxtex_native::read_dds_probe(&textures.join(name)).unwrap();
            assert_eq!(
                (probe.width, probe.height, probe.dxgi_format, probe.mip_levels),
                (size, size, format, mips),
                "{name}"
            );
        }
        let diffuse =
            directxtex_native::read_dds_rgba_image(&textures.join("head_d_bacup_face.dds")).unwrap();
        for (channel, expected) in diffuse.rgba[..3].iter().zip([200_i32, 100, 50]) {
            assert!((i32::from(*channel) - expected).abs() <= 8, "{:?}", &diffuse.rgba[..4]);
        }

        let repeated = run_final(handle, directory.path());
        assert_eq!((repeated.records_changed, repeated.assets_written), (0, 0));
        assert!(plugin_handle_close_native(handle));
    }

    #[test]
    fn super_mutant_and_vanilla_ghoul_face_sets_get_filled_slots() {
        let directory = tempfile::tempdir().unwrap();
        let data = directory.path().join("data");
        let mutant = data.join("textures/actors/supermutant/crazed");
        write_dds(&mutant.join("head_d.dds"), "R8G8B8A8_UNORM_SRGB", [90, 120, 60, 255]);
        write_dds(&mutant.join("head_n.dds"), "R8G8B8A8_UNORM", [128, 128, 255, 255]);
        write_dds(&mutant.join("head_s.dds"), "R8G8B8A8_UNORM", [90, 30, 0, 255]);
        for suffix in ["d", "n", "s"] {
            write_dds(
                &directory.path().join(format!("fo4/textures/actors/character/ghoulmale/ghoulmalehead_{suffix}.dds")),
                "R8G8B8A8_UNORM",
                [100, 100, 100, 255],
            );
        }
        write_bgsm(
            &data.join("materials/fo76/actors/character/ghoulscommon/ghoulmalehead.bgsm"),
            "Actors/Character/GhoulMale/GhoulMaleHead_d.dds",
            "Actors/Character/GhoulMale/GhoulMaleHead_n.dds",
            "Actors/Character/GhoulMale/GhoulMaleHead_s",
        );
        write_bgsm(
            &data.join("materials/actors/character/ghoulmale/ghoul_bountyhunter.bgsm"),
            "Actors/Character/GhoulMale/Ghoul_BountyHunter_d.dds",
            "Actors/Character/GhoulMale/Ghoul_BountyHunter_n.dds",
            "Actors/Character/GhoulMale/GhoulMaleHead_s",
        );
        write_bgsm(&data.join("materials/actors/lost/face.bgsm"), "Actors/Lost/Face_d.dds", "", "");

        let interner = StringInterner::new();
        let key = |local| FormKey {
            plugin: interner.intern(OUTPUT),
            local,
        };
        let npc = |local, race, texture| {
            let mut npc = Record::new(SigCode(*b"NPC_"), key(local));
            npc.fields.extend([
                FieldEntry {
                    sig: SubrecordSig(*b"RNAM"),
                    value: FieldValue::FormKey(FormKey {
                        plugin: interner.intern("Fallout4.esm"),
                        local: race,
                    }),
                },
                FieldEntry {
                    sig: SubrecordSig(*b"FTST"),
                    value: FieldValue::FormKey(key(texture)),
                },
            ]);
            npc
        };
        let mut mutant_set = texture_txst(key(0x910), r"actors\supermutant\crazed\head.bgsm", &interner);
        for (slot, name) in SLOTS.into_iter().zip(["Head_d", "Head_n", "Head_s"]) {
            mutant_set.fields.push(FieldEntry {
                sig: slot.sig(),
                value: FieldValue::String(interner.intern(&format!(r"Actors\Supermutant\Crazed\{name}.dds"))),
            });
        }
        let mut vanilla_ghoul_set =
            texture_txst(key(0x914), r"FO76\actors\character\ghoulscommon\ghoulmalehead.BGSM", &interner);
        for (slot, suffix) in SLOTS.into_iter().zip(["d", "n", "s"]) {
            vanilla_ghoul_set.fields.push(FieldEntry {
                sig: slot.sig(),
                value: FieldValue::String(interner.intern(&format!(r"Actors\Character\GhoulMale\GhoulMaleHead_{suffix}.dds"))),
            });
        }
        let records = vec![
            mutant_set,
            vanilla_ghoul_set,
            npc(0xA14, GHOUL_RACE, 0x914),
            texture_txst(key(0x911), r"FO76\actors\character\ghoulscommon\ghoulmalehead.BGSM", &interner),
            npc(0xA10, SUPER_MUTANT_RACE, 0x910),
            npc(0xA11, GHOUL_RACE, 0x911),
            texture_txst(key(0x912), r"actors\character\ghoulmale\Ghoul_BountyHunter.bgsm", &interner),
            npc(0xA12, GHOUL_RACE, 0x912),
            texture_txst(key(0x913), r"actors\lost\face.bgsm", &interner),
            npc(0xA13, HUMAN_RACE, 0x913),
        ];
        let handle = plugin_handle_new_no_py(OUTPUT, Some("fo4"));
        plugin_handle_add_master_native(handle, "Fallout4.esm", None).unwrap();
        let schema = AuthoringSchema::for_game("fo4").unwrap();
        open_session(handle, None)
            .unwrap()
            .add_records(records, &schema, &interner)
            .unwrap();

        let report = run_final(handle, directory.path());
        assert_eq!(report.warnings, 1, "one summary warning naming TXST 000913");

        let mut session = open_session(handle, None).unwrap();
        let mut slots = |local| {
            let record = session.record_decoded(&key(local), &schema, &interner).unwrap();
            SLOTS.map(|slot| string_field(&record, &slot.sig().0, &interner))
        };
        assert_eq!(
            slots(0x910),
            [
                Some(r"Actors\Supermutant\Crazed\Head_d_bacup_face.dds".into()),
                Some(r"Actors\Supermutant\Crazed\Head_n_bacup_face.dds".into()),
                Some(r"Actors\Supermutant\Crazed\Head_s_bacup_face.dds".into()),
            ]
        );
        assert_eq!(
            slots(0x911),
            [
                Some(r"Actors\Character\GhoulMale\GhoulMaleHead_d.dds".into()),
                Some(r"Actors\Character\GhoulMale\GhoulMaleHead_n.dds".into()),
                Some(r"Actors\Character\GhoulMale\GhoulMaleHead_s.dds".into()),
            ]
        );
        assert_eq!(
            slots(0x912),
            [
                Some(r"Actors\Character\ghoulmale\ghoulmalehead_d.dds".into()),
                Some(r"Actors\Character\ghoulmale\ghoulmalehead_n.dds".into()),
                Some(r"Actors\Character\GhoulMale\GhoulMaleHead_s.dds".into()),
            ]
        );
        assert_eq!(slots(0x913), [None, None, None]);
        assert_eq!(
            slots(0x914),
            [
                Some(r"Actors\Character\GhoulMale\GhoulMaleHead_d.dds".into()),
                Some(r"Actors\Character\GhoulMale\GhoulMaleHead_n.dds".into()),
                Some(r"Actors\Character\GhoulMale\GhoulMaleHead_s.dds".into()),
            ]
        );
        let mut material = |local| {
            let record = session.record_decoded(&key(local), &schema, &interner).unwrap();
            string_field(&record, b"MNAM", &interner)
        };
        assert_eq!([0x910, 0x911, 0x912, 0x914].map(&mut material), [None, None, None, None]);
        drop(session);

        for (name, size, format) in [
            ("head_d_bacup_face.dds", 1024, 71),
            ("head_n_bacup_face.dds", 1024, 83),
            ("head_s_bacup_face.dds", 512, 83),
        ] {
            let probe = directxtex_native::read_dds_probe(&mutant.join(name)).unwrap();
            assert_eq!((probe.width, probe.height, probe.dxgi_format), (size, size, format), "{name}");
        }

        let repeated = run_final(handle, directory.path());
        assert_eq!((repeated.records_changed, repeated.assets_written), (0, 0));
        assert!(plugin_handle_close_native(handle));
    }

    #[test]
    fn customization_heads_get_real_textures_and_base_heads_keep_fo4_formats() {
        let directory = tempfile::tempdir().unwrap();
        let (data, source) = (directory.path().join("data"), directory.path().join("fo76"));
        let male = data.join("textures/actors/character/basehumanmale");
        write_dds(&male.join("basemalehead_d.dds"), "BC1_UNORM_SRGB", [200, 150, 120, 255]);
        write_dds(&source.join("textures/actors/character/basehumanmale/basemalehead_l.dds"), "BC1_UNORM", [90, 255, 0, 255]);
        let material = data.join("materials/actors/character/basehumanmale/basehumanskinhead.bgsm");
        write_bgsm(&material, "Actors/Customization/Character/BaseHumanMale/BaseMaleHead_d.dds", "", "");
        let mut bgsm = materials_native::bgsm::parse(&source_vfs::read(&material).unwrap()).unwrap();
        bgsm.NormalTexture = "Actors/Customization/Character/BaseHumanMale/Mayor_n.dds".into();
        bgsm.header.version = 22;
        bgsm.LightingTexture = Some("Actors/Customization/Character/BaseHumanMale/BaseMaleHead_l.dds".into());
        std::fs::write(&material, materials_native::bgsm::write(&bgsm)).unwrap();

        let mut warnings = Vec::new();
        assert_eq!(resolve_customization_heads(&data, &source, &mut warnings).unwrap(), 1);
        let bgsm = materials_native::bgsm::parse(&source_vfs::read(&material).unwrap()).unwrap();
        assert_eq!(bgsm.DiffuseTexture.trim_end_matches('\0'), "Actors/Character/BaseHumanMale/BaseMaleHead_d.dds");
        assert_eq!(bgsm.LightingTexture.as_deref().unwrap().trim_end_matches('\0'),"Actors/Character/BaseHumanMale/BaseMaleHead_l.dds");
        assert!(male.join("basemalehead_l.dds").is_file());
        assert_eq!(warnings.len(), 1, "{warnings:?}");

        assert_eq!(reencode_base_heads(&data).unwrap(), 1);
        let probe = directxtex_native::read_dds_probe_bytes(&source_vfs::read(male.join("basemalehead_d.dds")).unwrap()).unwrap();
        assert_eq!((probe.dxgi_format, probe.width), (77, 1024), "BC3_UNORM at the base head's 1024");
        assert_eq!(reencode_base_heads(&data).unwrap(), 0, "already in FO4's format");
    }

    #[test]
    fn fo76_facegen_textures_get_fo4s_named_set() {
        use nif_core_native::model::{NifFile, NifValue};
        let tmp = tempfile::tempdir().unwrap();
        let (data, source) = (tmp.path().join("data"), tmp.path().join("source"));
        let rel = "textures/actors/character/facecustomization/seventysix.esm";
        let (dir, from) = (data.join(rel), source.join(rel));
        for stem in ["001b3281", "00000900"] {
            write_dds(&dir.join(format!("{stem}_d.dds")), "BC1_UNORM_SRGB", [200, 150, 120, 255]);
            write_dds(&from.join(format!("{stem}_d.dds")), "BC1_UNORM_SRGB", [200, 150, 120, 255]);
        }
        write_dds(&dir.join("00000803_d.dds"), "BC1_UNORM_SRGB", [200, 150, 120, 255]);
        let clones = [(0x803, 0x1b3281)];
        write_dds(&from.join("001b3281_n.dds"), "BC5_UNORM", [160, 128, 0, 255]);
        write_dds(&from.join("001b3281_l.dds"), "R8G8B8A8_UNORM", [128, 255, 0, 255]);
        let head = source.join("textures/actors/character/basehumanmale");
        write_dds(&head.join("basemalehead_l.dds"), "R8G8B8A8_UNORM", [64, 255, 0, 255]);
        write_dds(&head.join("basemalehead_r.dds"), "R8G8B8A8_UNORM", [8, 8, 8, 255]);
        let geometry = data.join("meshes/actors/character/facegendata/facegeom/seventysix.esm");
        std::fs::create_dir_all(&geometry).unwrap();
        let mut clone = NifFile::new("fo4");
        let set = clone.add_block("BSShaderTextureSet", None);
        let mut textures = vec![NifValue::String(String::new()); 8];
        textures[0] = NifValue::String(format!("{rel}/00000803_d.dds"));
        textures[7] = NifValue::String("textures/actors/character/other/head_s.dds".into());
        clone.blocks[set].set_field("Num Textures", NifValue::UInt(8));
        clone.blocks[set].set_field("Textures", NifValue::Array(textures));
        clone.save(Some(geometry.join("00000803.nif"))).unwrap();
        write_dds(&source.join("textures/actors/character/other/head_r.dds"), "R8G8B8A8_UNORM", [240, 240, 240, 255]);
        write_dds(&dir.join("000010cc_d.dds"), "BC1_UNORM", [200, 150, 120, 255]);
        let original = std::fs::read(dir.join("00000803_d.dds")).unwrap();
        assert_eq!(repair_facegen_textures(&data, &source, "SeventySix.esm", &clones, &mut Vec::new()).unwrap(), 9);
        assert_eq!(std::fs::read(dir.join("00000803_d.dds")).unwrap()[132..], original[132..]);
        let source_normal = std::fs::read(dir.join("001b3281_msn.dds")).unwrap();
        assert!(std::fs::read(dir.join("00000803_msn.dds")).unwrap() == source_normal);
        let probe = |name: &str| {
            let probe = directxtex_native::read_dds_probe_bytes(&source_vfs::read(dir.join(name)).unwrap()).unwrap();
            (probe.dxgi_format, probe.width)
        };
        for stem in ["001b3281", "00000900", "00000803"] {
            assert_eq!(probe(&format!("{stem}_d.dds")).0, 71, "BC1 sRGB untagged");
            assert_eq!(probe(&format!("{stem}_msn.dds")), (71, 1024), "BC1 normal at 1024");
            assert_eq!(probe(&format!("{stem}_s.dds")), (83, 512), "BC5 spec/gloss at 512");
        }
        assert!(!dir.join("000010cc_msn.dds").exists(), "a face FO76 never shipped is the bake's");
        let pixel = |name: &str| directxtex_native::read_dds_rgba_image_bytes(&source_vfs::read(dir.join(name)).unwrap()).unwrap().rgba[..4].to_vec();
        assert!(pixel("001b3281_msn.dds")[2] > 240, "Z rebuilt from the BC5 normal");
        assert_ne!(pixel("001b3281_msn.dds"), pixel("00000900_msn.dds"), "the missing normal uses the flat default");
        // FO76's rule: R = 0.098 + 0.444 * smoothness for dielectric skin, G = smoothness (`_l` red).
        let [r, g] = [pixel("001b3281_s.dds")[0], pixel("001b3281_s.dds")[1]];
        assert!(r.abs_diff(82) <= 2 && g.abs_diff(128) <= 2, "own _l: {r} {g}");
        let [r, g] = [pixel("00000900_s.dds")[0], pixel("00000900_s.dds")[1]];
        assert!(r.abs_diff(53) <= 2 && g.abs_diff(64) <= 2, "race head _l: {r} {g}");
        let [r, g] = [pixel("00000803_s.dds")[0], pixel("00000803_s.dds")[1]];
        assert!(r.abs_diff(82) > 2 && g.abs_diff(128) <= 2, "clone uses its own head's reflectivity and its source face's lighting: {r} {g}");
        for name in ["001b3281_d.dds", "001b3281_msn.dds", "00000803_msn.dds"] {
            std::fs::remove_file(dir.join(name)).unwrap();
        }
        assert_eq!(repair_facegen_textures(&data, &source, "SeventySix.esm", &clones, &mut Vec::new()).unwrap(), 4, "_d is untagged once");
        assert!(std::fs::read(dir.join("00000803_msn.dds")).unwrap() == source_normal, "the clone also works without a shipped face in the output tree");
    }

    #[test]
    fn facegen_diffuse_is_untagged_without_fo76_source_faces() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        let dir = data.join("textures/actors/character/facecustomization/seventysix.esm");
        write_dds(&dir.join("001b3281_d.dds"), "BC1_UNORM_SRGB", [200, 150, 120, 255]);
        write_dds(&dir.join("001b3281_n.dds"), "BC5_UNORM", [128, 128, 0, 255]);
        let before = source_vfs::read(dir.join("001b3281_d.dds")).unwrap();
        let mut warnings = Vec::new();
        let missing = tmp.path().join("no_source");
        assert_eq!(repair_facegen_textures(&data, &missing, "SeventySix.esm", &[], &mut warnings).unwrap(), 1);
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        let probe = directxtex_native::read_dds_probe_bytes(&source_vfs::read(dir.join("001b3281_d.dds")).unwrap()).unwrap();
        assert_eq!(probe.dxgi_format, 71, "BC1 sRGB untagged like FO4's FaceGen _d");
        assert_eq!(source_vfs::read(dir.join("001b3281_d.dds")).unwrap()[132..], before[132..], "texels kept");
        assert!(!dir.join("001b3281_msn.dds").exists());
        assert_eq!(repair_facegen_textures(&data, &missing, "SeventySix.esm", &[], &mut Vec::new()).unwrap(), 0);
    }
}
