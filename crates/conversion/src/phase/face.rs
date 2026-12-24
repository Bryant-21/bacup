use conv_core::error::ConversionError;
// Phase `convert_face`: writes FaceGeom NIFs and FaceTint DDS files under mod_path.
// Params: npc_form_keys (default: every NPC_), hair_table_path, translation_maps_dir (needed for Skyrim beast FaceGeom), fo4_morph_faces, fo4_hair.
// records_changed = NPCs baked; records_dropped = NPCs degraded to race defaults; warnings = NPCs whose bake failed.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::Instant;

use rayon::prelude::*;
use serde_json::Value as JsonValue;

use conv_core::converter_ids::form;
use conv_legacy_model::formkey_mapper::FormKeyMapper;
use conv_legacy_model::ids::{FormKey, SigCode};
use crate::phase::{LogLevel, Phase, PhaseCtx, PhaseError, PhaseEvent, PhaseReport};
use conv_legacy_model::record::{FieldEntry, FieldValue, Record};
use crate::skyrimse_fo4_runtime::humanoid::{SkyrimHumanoidFaceKind, source_humanoid_face_kind};
use crate::source_read::{
    form_key_to_read_str, iter_form_keys_of_sig, parse_form_key_str, read_record,
};
use conv_legacy_model::sym::{StringInterner, Sym};
use crate::target_write::replace_records_native;

mod anim_tri;
mod fo4_morphs;
mod legacy_parts;
mod race_heads;
pub(crate) mod sf_morph;
pub(crate) mod skyrim_skin;
#[cfg(test)]
#[path = "face/composite_beard_tests.rs"]
mod composite_beard_tests;

/// Worker nanoseconds spent in DDS encodes during bakes, BC5 then BC7, for the `convert_face:bake` row.
static FACE_ENCODE_NANOS: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];

fn timed_encode<T>(slot: usize, encode: impl FnOnce() -> T) -> T {
    let started = Instant::now();
    let result = encode();
    FACE_ENCODE_NANOS[slot].fetch_add(u64::try_from(started.elapsed().as_nanos()).unwrap_or(u64::MAX), Ordering::Relaxed);
    result
}

static EMBEDDED_HAIR_LOOKUP_YAML: &str = include_str!("resources/face/hair_lookup.yaml");

const FNV_HUMAN_MALE_IDS: &[&str] = &[
    "000019", "000023", "00001b", "00001d", "0038e5", "0038e6", "0038e7", "0038e8", "00f43d",
    "00f43c",
];

const FNV_HUMAN_FEMALE_IDS: &[&str] = &[
    "00001a", "00001c", "00001e", "000024", "0038e9", "0038ea", "0038eb", "0038ec",
];
const FNV_GHOUL_IDS: &[&str] = &["003b3e", "0083d7"];
const FNV_CHILD_IDS: &[&str] = &["0042be", "0042c0", "0042c2", "0042c4"];
/// The `*Old` races: HeadHuman.nif under an aged texture.
const FNV_OLD_SKIN_RACE_LOCALS: &[u32] = &[0x0000_42BF, 0x0000_42C1, 0x0000_42C3, 0x0000_42C5];
/// The `*OldAged` races: HeadOld.nif, with its own texture.
const FNV_OLD_HEAD_RACE_LOCALS: &[u32] = &[0x0009_87DC, 0x0009_87DD, 0x0009_87DE, 0x0009_87DF];
const FO4_HUMAN_RACE_LOCAL: u32 = 0x0001_3746;
const FO4_GHOUL_RACE_LOCAL: u32 = 0x000E_AFB6;
const FO4_HUMAN_CHILD_RACE_LOCAL: u32 = 0x0011_D83F;
const FO4_HUMAN_MALE_HEAD_PARTS: &[u32] = &[
    0x0001_F735,
    0x0005_1631,
    0x0014_108D,
    0x0004_23AF,
    0x0008_44A7,
    0x0011_CCBD,
    0x0001_EEBB,
];
const FO4_HUMAN_FEMALE_HEAD_PARTS: &[u32] = &[
    0x001E_55C4,
    0x0004_D0EC,
    0x000F_159E,
    0x0014_EC22,
    0x0004_D0E9,
    0x000C_FB4E,
    0x000C_FB3F,
];
const FO4_GHOUL_MALE_HEAD_PARTS: &[u32] = &[0x0014_1091, 0x0017_A5EA, 0x000E_AFBB];
const FO4_GHOUL_FEMALE_HEAD_PARTS: &[u32] = &[
    0x0014_4A9F,
    0x0014_4A9E,
    0x0004_D0E9,
    0x000C_FB4E,
    0x0017_A5EB,
    0x0014_EC22,
    0x000F_159E,
    0x0004_D0EC,
    0x000F_6E5A,
];
const FO4_CHILD_MALE_HEAD_PARTS: &[u32] = &[0x0024_7507, 0x0017_B410];
const FO4_CHILD_FEMALE_HEAD_PARTS: &[u32] = &[0x0024_7508, 0x0017_B417];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum RaceClass {
    HumanMale,
    HumanFemale,
    GhoulMale,
    GhoulFemale,
    ChildMale,
    ChildFemale,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum SourceHeadProfile {
    Standard,
    Old,
    /// Oblivion: the race's own head model (`RACE` face data 0), set on FO4's head by the eyes ([`eye_aligned_head_frame`]); no TES4 correspondence is committed.
    Tes4(Sym),
}

/// Whether an FNV/FO3 NPC of `source_race` takes FO4's old skin and age layers, on either source head.
fn is_old_race(source_race: Option<FormKey>, race_class: RaceClass) -> bool {
    matches!(race_class, RaceClass::HumanMale | RaceClass::HumanFemale)
        && source_race.is_some_and(|race| FNV_OLD_SKIN_RACE_LOCALS.contains(&race.local) || FNV_OLD_HEAD_RACE_LOCALS.contains(&race.local))
}

fn classify_source_head_profile(
    source_race: Option<FormKey>,
    race_class: RaceClass,
) -> SourceHeadProfile {
    if matches!(race_class, RaceClass::HumanMale | RaceClass::HumanFemale)
        && source_race.is_some_and(|race| FNV_OLD_HEAD_RACE_LOCALS.contains(&race.local))
    {
        SourceHeadProfile::Old
    } else {
        SourceHeadProfile::Standard
    }
}

pub const TARGET_CHARACTER_ASSETS: &str = "meshes/actors/character/characterassets/";

/// What else the bake reads under `target_extracted`: each race's FaceGeom template and its tint.
pub fn target_template_paths() -> Vec<String> {
    [RaceClass::HumanMale, RaceClass::HumanFemale, RaceClass::GhoulMale, RaceClass::GhoulFemale, RaceClass::ChildMale, RaceClass::ChildFemale]
        .into_iter()
        .filter_map(RaceClass::template_facegeom_form_id)
        .flat_map(|id| {
            let id = id.to_ascii_lowercase();
            [
                format!("meshes/actors/character/facegendata/facegeom/fallout4.esm/{id}.nif"),
                format!("textures/actors/character/facecustomization/fallout4.esm/{id}_d.dds"),
            ]
        })
        .collect()
}

impl RaceClass {
    fn is_bakeable(self) -> bool {
        !matches!(self, Self::Unknown)
    }

    fn is_female(self) -> bool {
        matches!(self, Self::HumanFemale | Self::GhoulFemale | Self::ChildFemale)
    }

    fn mandatory_head_parts(self) -> &'static [u32] {
        match self {
            Self::HumanMale => FO4_HUMAN_MALE_HEAD_PARTS,
            Self::HumanFemale => FO4_HUMAN_FEMALE_HEAD_PARTS,
            Self::GhoulMale => FO4_GHOUL_MALE_HEAD_PARTS,
            Self::GhoulFemale => FO4_GHOUL_FEMALE_HEAD_PARTS,
            Self::ChildMale => FO4_CHILD_MALE_HEAD_PARTS,
            Self::ChildFemale => FO4_CHILD_FEMALE_HEAD_PARTS,
            Self::Unknown => &[],
        }
    }

    fn template_facegeom_form_id(self) -> Option<&'static str> {
        match self {
            Self::HumanMale => Some("000A0E2F"),
            Self::HumanFemale => Some("00002F1E"),
            Self::GhoulMale => Some("00022613"),
            Self::GhoulFemale => Some("00022952"),
            Self::ChildMale => Some("001338EE"),
            Self::ChildFemale => Some("00002F20"),
            Self::Unknown => None,
        }
    }

    fn primary_head_shape_name(self) -> Option<&'static str> {
        match self {
            Self::HumanMale => Some("MaleHeadHuman"),
            Self::HumanFemale => Some("FemaleHeadHuman"),
            Self::GhoulMale => Some("MaleHeadGhoul"),
            Self::GhoulFemale => Some("FemaleHeadGhoul"),
            Self::ChildMale => Some("MaleHeadHumanChild"),
            Self::ChildFemale => Some("FemaleHeadHumanChild"),
            Self::Unknown => None,
        }
    }

    fn head_rear_model(self) -> Option<&'static str> {
        Some(match self {
            Self::HumanMale => "Meshes/Actors/Character/CharacterAssets/FaceParts/maleheadrear.nif",
            // GhoulRace's female rear is the human one.
            Self::HumanFemale | Self::GhoulFemale => "Meshes/Actors/Character/CharacterAssets/FaceParts/femaleheadrear.nif",
            Self::GhoulMale => "Meshes/Actors/Character/CharacterAssets/FaceParts/maleghoulheadrear.nif",
            Self::ChildMale | Self::ChildFemale => "Meshes/Actors/Character/CharacterAssets/FaceParts/childheadrear.nif",
            Self::Unknown => return None,
        })
    }

    fn template_hair_color(self) -> Option<u32> {
        match self {
            Self::HumanMale => Some(0x000A_042F),
            Self::HumanFemale => Some(0x0019_EE5E),
            Self::GhoulMale => Some(0x000A_042E),
            Self::GhoulFemale => Some(0x000A_042D),
            Self::ChildMale | Self::ChildFemale => Some(0x0019_EE67),
            Self::Unknown => None,
        }
    }
}

fn classify_race(object_id: &str) -> RaceClass {
    let lower = object_id.trim().to_ascii_lowercase();
    if FNV_HUMAN_MALE_IDS.contains(&lower.as_str()) {
        return RaceClass::HumanMale;
    }
    if FNV_HUMAN_FEMALE_IDS.contains(&lower.as_str()) {
        return RaceClass::HumanFemale;
    }
    RaceClass::Unknown
}

fn classify_source_race(object_id: &str, is_female: bool) -> RaceClass {
    let human = classify_race(object_id);
    if human != RaceClass::Unknown {
        return human;
    }
    let lower = object_id.trim().to_ascii_lowercase();
    if FNV_GHOUL_IDS.contains(&lower.as_str()) {
        return if is_female {
            RaceClass::GhoulFemale
        } else {
            RaceClass::GhoulMale
        };
    }
    if FNV_CHILD_IDS.contains(&lower.as_str()) {
        return if is_female {
            RaceClass::ChildFemale
        } else {
            RaceClass::ChildMale
        };
    }
    RaceClass::Unknown
}

fn classify_mapped_race(target_race: Option<FormKey>, is_female: bool) -> RaceClass {
    match target_race.map(|race| race.local) {
        Some(FO4_HUMAN_RACE_LOCAL) if is_female => RaceClass::HumanFemale,
        Some(FO4_HUMAN_RACE_LOCAL) => RaceClass::HumanMale,
        Some(FO4_GHOUL_RACE_LOCAL) if is_female => RaceClass::GhoulFemale,
        Some(FO4_GHOUL_RACE_LOCAL) => RaceClass::GhoulMale,
        Some(FO4_HUMAN_CHILD_RACE_LOCAL) if is_female => RaceClass::ChildFemale,
        Some(FO4_HUMAN_CHILD_RACE_LOCAL) => RaceClass::ChildMale,
        _ => RaceClass::Unknown,
    }
}

fn should_attempt_bake(race_class: RaceClass, coefficients: &[f32]) -> bool {
    if !race_class.is_bakeable() {
        return false;
    }
    if coefficients.len() != 80 {
        return false;
    }
    coefficients.iter().any(|&v| v.abs() > 1e-6)
}

/// Parse a numpy .npy file and return f32 array + shape (flattened, row-major).
fn parse_npy_f32(data: &[u8]) -> Result<(Vec<f32>, Vec<usize>), ConversionError> {
    if data.len() < 10 {
        return Err(ConversionError::InvalidData("NPY file too short".into()));
    }
    if &data[0..6] != b"\x93NUMPY" {
        return Err(ConversionError::InvalidData("Not an NPY file (bad magic)".into()));
    }
    let major = data[6];
    let header_len = if major == 1 {
        if data.len() < 10 {
            return Err(ConversionError::InvalidData("NPY v1 header too short".into()));
        }
        u16::from_le_bytes([data[8], data[9]]) as usize
    } else if major == 2 {
        if data.len() < 12 {
            return Err(ConversionError::InvalidData("NPY v2 header too short".into()));
        }
        u32::from_le_bytes([data[8], data[9], data[10], data[11]]) as usize
    } else {
        return Err(ConversionError::InvalidData(format!("Unsupported NPY major version {major}")));
    };
    let header_start = if major == 1 { 10 } else { 12 };
    if data.len() < header_start + header_len {
        return Err(ConversionError::InvalidData("NPY header truncated".into()));
    }
    let header_str = std::str::from_utf8(&data[header_start..header_start + header_len])
        .map_err(|e| ConversionError::context(format!("NPY header UTF-8: {e}"), e))?;

    // Header is a dict string: {'descr': '<f4', 'fortran_order': False, 'shape': (N, 3), }
    let dtype = extract_npy_field(header_str, "descr");
    let shape_str = extract_npy_field(header_str, "shape");
    let fortran = extract_npy_field(header_str, "fortran_order");

    if fortran.trim() == "True" {
        return Err(ConversionError::Unsupported("Fortran-order NPY arrays not supported".into()));
    }

    let element_bytes: usize = match dtype.trim() {
        "'<f4'" | "\"<f4\"" | "<f4" => 4,
        "'<f8'" | "\"<f8\"" | "<f8" => 8, // f64, converted
        "'<i4'" | "\"<i4\"" | "<i4" => 4,
        "'<i2'" | "\"<i2\"" | "<i2" => 2,
        other => return Err(ConversionError::InvalidData(format!("Unsupported NPY dtype: {other}"))),
    };

    let shape = parse_npy_shape(&shape_str)?;
    let total_elements: usize = shape.iter().product();
    let data_start = header_start + header_len;
    let expected_bytes = total_elements * element_bytes;
    if data.len() < data_start + expected_bytes {
        return Err(ConversionError::InvalidData(format!(
            "NPY data truncated: need {expected_bytes} bytes at offset {data_start}, got {}",
            data.len() - data_start
        )));
    }

    let raw = &data[data_start..data_start + expected_bytes];

    let floats: Vec<f32> = match dtype.trim() {
        "'<f4'" | "\"<f4\"" | "<f4" => raw
            .chunks_exact(4)
            .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
            .collect(),
        "'<f8'" | "\"<f8\"" | "<f8" => raw
            .chunks_exact(8)
            .map(|b| f64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]) as f32)
            .collect(),
        "'<i4'" | "\"<i4\"" | "<i4" => raw
            .chunks_exact(4)
            .map(|b| i32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f32)
            .collect(),
        "'<i2'" | "\"<i2\"" | "<i2" => raw
            .chunks_exact(2)
            .map(|b| i16::from_le_bytes([b[0], b[1]]) as f32)
            .collect(),
        _ => unreachable!(),
    };

    Ok((floats, shape))
}

fn parse_npy_i32(data: &[u8]) -> Result<(Vec<i32>, Vec<usize>), ConversionError> {
    if data.len() < 10 {
        return Err(ConversionError::InvalidData("NPY file too short".into()));
    }
    if &data[0..6] != b"\x93NUMPY" {
        return Err(ConversionError::InvalidData("Not an NPY file (bad magic)".into()));
    }
    let major = data[6];
    let header_len = if major == 1 {
        u16::from_le_bytes([data[8], data[9]]) as usize
    } else if major == 2 {
        if data.len() < 12 {
            return Err(ConversionError::InvalidData("NPY v2 header too short".into()));
        }
        u32::from_le_bytes([data[8], data[9], data[10], data[11]]) as usize
    } else {
        return Err(ConversionError::InvalidData(format!("Unsupported NPY major version {major}")));
    };
    let header_start: usize = if major == 1 { 10 } else { 12 };
    let header = header_start
        .checked_add(header_len)
        .and_then(|end| data.get(header_start..end))
        .ok_or_else(|| ConversionError::InvalidData("NPY header truncated".into()))?;
    let header_str = std::str::from_utf8(header)
        .map_err(|e| ConversionError::context(format!("NPY header UTF-8: {e}"), e))?;

    let dtype = extract_npy_field(header_str, "descr");
    let shape_str = extract_npy_field(header_str, "shape");
    let shape = parse_npy_shape(&shape_str)?;
    let element_bytes: usize = match dtype.trim() {
        "'<i4'" | "\"<i4\"" | "<i4" => 4,
        "'<i2'" | "\"<i2\"" | "<i2" => 2,
        other => return Err(ConversionError::InvalidData(format!("Unsupported i32 NPY dtype: {other}"))),
    };
    let data_start = header_start + header_len;
    let raw = shape
        .iter()
        .try_fold(element_bytes, |bytes, &dim| bytes.checked_mul(dim))
        .and_then(|bytes| data_start.checked_add(bytes))
        .and_then(|end| data.get(data_start..end))
        .ok_or_else(|| ConversionError::InvalidData(format!("NPY data truncated at offset {data_start}")))?;

    let ints: Vec<i32> = if element_bytes == 4 {
        raw.chunks_exact(4)
            .map(|b| i32::from_le_bytes([b[0], b[1], b[2], b[3]]))
            .collect()
    } else {
        raw.chunks_exact(2)
            .map(|b| i16::from_le_bytes([b[0], b[1]]) as i32)
            .collect()
    };
    Ok((ints, shape))
}

fn extract_npy_field<'a>(header: &'a str, key: &str) -> &'a str {
    for quote in &["'", "\""] {
        let needle = format!("{quote}{key}{quote}");
        if let Some(pos) = header.find(&needle) {
            let after = &header[pos + needle.len()..];
            let after = after.trim_start_matches(':').trim_start();
            if after.starts_with('(') {
                if let Some(end) = after.find(')') {
                    return after[..=end].trim();
                }
            }
            return after
                .split(|c| c == ',' || c == '}')
                .next()
                .unwrap_or("")
                .trim();
        }
    }
    ""
}

fn parse_npy_shape(s: &str) -> Result<Vec<usize>, ConversionError> {
    let s = s.trim().trim_matches('(').trim_matches(')').trim();
    if s.is_empty() {
        return Ok(vec![]);
    }
    s.split(',')
        .filter(|p| !p.trim().is_empty())
        .map(|p| {
            p.trim()
                .parse::<usize>()
                .map_err(|e| ConversionError::context(format!("Shape parse: {e}"), e))
        })
        .collect()
}

/// Minimal reader for unencrypted ZIPs: returns file bytes by filename.
fn read_zip_entries(data: &[u8]) -> Result<HashMap<String, Vec<u8>>, ConversionError> {
    use flate2::read::DeflateDecoder;
    use std::io::Read;

    let mut entries: HashMap<String, Vec<u8>> = HashMap::new();
    let mut pos = 0usize;

    while pos + 4 <= data.len() {
        if &data[pos..pos + 4] == b"PK\x03\x04" {
            if pos + 30 > data.len() {
                break;
            }
            let compression = u16::from_le_bytes([data[pos + 8], data[pos + 9]]);
            let compressed_size_32 = u32::from_le_bytes([
                data[pos + 18],
                data[pos + 19],
                data[pos + 20],
                data[pos + 21],
            ]);
            let uncompressed_size_32 = u32::from_le_bytes([
                data[pos + 22],
                data[pos + 23],
                data[pos + 24],
                data[pos + 25],
            ]);
            let fname_len = u16::from_le_bytes([data[pos + 26], data[pos + 27]]) as usize;
            let extra_len = u16::from_le_bytes([data[pos + 28], data[pos + 29]]) as usize;
            let header_end = pos + 30 + fname_len + extra_len;
            if header_end > data.len() {
                break;
            }

            let mut compressed_size = compressed_size_32 as u64;
            let mut uncompressed_size = uncompressed_size_32 as u64;
            if compressed_size_32 == u32::MAX || uncompressed_size_32 == u32::MAX {
                let extra = &data[pos + 30 + fname_len..header_end];
                let mut extra_pos = 0usize;
                while extra_pos + 4 <= extra.len() {
                    let header_id = u16::from_le_bytes([extra[extra_pos], extra[extra_pos + 1]]);
                    let field_len =
                        u16::from_le_bytes([extra[extra_pos + 2], extra[extra_pos + 3]]) as usize;
                    extra_pos += 4;
                    if extra_pos + field_len > extra.len() {
                        break;
                    }
                    if header_id == 0x0001 {
                        let field = &extra[extra_pos..extra_pos + field_len];
                        let mut value_pos = 0usize;
                        let mut read_u64 = || -> Result<u64, ConversionError> {
                            if value_pos + 8 > field.len() {
                                return Err(ConversionError::InvalidData("ZIP64 extra field is truncated".to_string()));
                            }
                            let value = u64::from_le_bytes(
                                field[value_pos..value_pos + 8].try_into().unwrap(),
                            );
                            value_pos += 8;
                            Ok(value)
                        };
                        if uncompressed_size_32 == u32::MAX {
                            uncompressed_size = read_u64()?;
                        }
                        if compressed_size_32 == u32::MAX {
                            compressed_size = read_u64()?;
                        }
                        break;
                    }
                    extra_pos += field_len;
                }
            }
            let compressed_size = usize::try_from(compressed_size)
                .map_err(|_| ConversionError::InvalidData("ZIP compressed entry is too large".to_string()))?;
            let uncompressed_size = usize::try_from(uncompressed_size)
                .map_err(|_| ConversionError::InvalidData("ZIP uncompressed entry is too large".to_string()))?;
            let data_end = header_end + compressed_size;

            if data_end > data.len() {
                break;
            }

            let fname = String::from_utf8_lossy(&data[pos + 30..pos + 30 + fname_len]).into_owned();
            let raw = &data[header_end..data_end];

            let decompressed = match compression {
                0 => raw.to_vec(), // stored
                8 => {
                    let mut decoder = DeflateDecoder::new(raw);
                    let mut out = Vec::with_capacity(uncompressed_size);
                    decoder
                        .read_to_end(&mut out)
                        .map_err(|e| ConversionError::context(format!("ZIP deflate: {e}"), e))?;
                    out
                }
                other => return Err(ConversionError::Unsupported(format!("ZIP compression method {other} not supported"))),
            };

            entries.insert(fname, decompressed);
            pos = data_end;
        } else if &data[pos..pos + 4] == b"PK\x01\x02" {
            break;
        } else {
            pos += 1;
        }
    }

    Ok(entries)
}

fn load_npz_f32(path: &Path, key: &str) -> Result<(Vec<f32>, Vec<usize>), ConversionError> {
    let data = source_vfs::read(path).map_err(|e| ConversionError::context(format!("read {}: {e}", path.display()), e))?;
    let entries = read_zip_entries(&data)?;
    let npy_name = format!("{key}.npy");
    let npy_data = entries
        .get(&npy_name)
        .or_else(|| entries.get(key))
        .ok_or_else(|| ConversionError::Missing(format!("Key '{key}' not found in {}", path.display())))?;
    parse_npy_f32(npy_data)
}

fn load_npz_i32(path: &Path, key: &str) -> Result<(Vec<i32>, Vec<usize>), ConversionError> {
    let data = source_vfs::read(path).map_err(|e| ConversionError::context(format!("read {}: {e}", path.display()), e))?;
    let entries = read_zip_entries(&data)?;
    let npy_name = format!("{key}.npy");
    let npy_data = entries
        .get(&npy_name)
        .or_else(|| entries.get(key))
        .ok_or_else(|| ConversionError::Missing(format!("Key '{key}' not found in {}", path.display())))?;
    parse_npy_i32(npy_data)
}

/// Triangle/barycentric correspondence for interpolating FNV vertices onto FO4's.
#[derive(Clone)]
struct Correspondence {
    /// (sample_count, 3): vertex indices into the FNV mesh
    triangle_indices: Vec<[i32; 3]>,
    /// (sample_count, 3): barycentric weights
    barycentrics: Vec<[f32; 3]>,
    sample_count: usize,
}

impl Correspondence {
    fn load(path: &Path) -> Result<Self, ConversionError> {
        let (ti_flat, ti_shape) = load_npz_i32(path, "triangle_indices")?;
        let (bc_flat, bc_shape) = load_npz_f32(path, "barycentrics")?;

        if ti_shape.len() != 2 || ti_shape[1] != 3 {
            return Err(ConversionError::InvalidData(format!(
                "triangle_indices shape must be (N,3), got {:?}",
                ti_shape
            )));
        }
        if bc_shape.len() != 2 || bc_shape[1] != 3 {
            return Err(ConversionError::InvalidData(format!(
                "barycentrics shape must be (N,3), got {:?}",
                bc_shape
            )));
        }
        let n = ti_shape[0];
        if bc_shape[0] != n {
            return Err(ConversionError::InvalidData("triangle_indices and barycentrics row counts differ".into()));
        }

        let triangle_indices: Vec<[i32; 3]> = ti_flat
            .chunks_exact(3)
            .map(|c| [c[0], c[1], c[2]])
            .collect();
        let barycentrics: Vec<[f32; 3]> = bc_flat
            .chunks_exact(3)
            .map(|c| [c[0], c[1], c[2]])
            .collect();

        Ok(Self {
            triangle_indices,
            barycentrics,
            sample_count: n,
        })
    }

    /// `source_vertices`: (N_fnv, 3); returns (sample_count, 3).
    fn interpolate(&self, source_vertices: &[[f32; 3]]) -> Result<Vec<[f32; 3]>, ConversionError> {
        let n_src = source_vertices.len();
        let mut out = Vec::with_capacity(self.sample_count);
        for i in 0..self.sample_count {
            let ti = &self.triangle_indices[i];
            let bc = &self.barycentrics[i];
            for &idx in ti {
                if idx < 0 || idx as usize >= n_src {
                    return Err(ConversionError::InvalidData(format!(
                        "Correspondence triangle index {idx} out of range [0, {n_src})"
                    )));
                }
            }
            let v0 = &source_vertices[ti[0] as usize];
            let v1 = &source_vertices[ti[1] as usize];
            let v2 = &source_vertices[ti[2] as usize];
            out.push([
                v0[0] * bc[0] + v1[0] * bc[1] + v2[0] * bc[2],
                v0[1] * bc[0] + v1[1] * bc[1] + v2[1] * bc[2],
                v0[2] * bc[0] + v1[2] * bc[1] + v2[2] * bc[2],
            ]);
        }
        Ok(out)
    }

}

const TRI_MAGIC: &[u8; 8] = b"FRTRI003";
const TRI_HEADER_SIZE: usize = 64;

fn parse_tri_neutral_vertices(path: &Path) -> Result<Vec<[f32; 3]>, ConversionError> {
    let data = source_vfs::read(path).map_err(|e| ConversionError::context(format!("read TRI {}: {e}", path.display()), e))?;
    if data.len() < TRI_HEADER_SIZE {
        return Err(ConversionError::InvalidData(format!("TRI file too short: {}", path.display())));
    }
    if &data[..8] != TRI_MAGIC {
        return Err(ConversionError::InvalidData(format!("TRI bad magic: {}", path.display())));
    }
    // EGM spans the TRI's base vertices plus its modifier vertices.
    let vertex_count = u32::from_le_bytes([data[8], data[9], data[10], data[11]]) as usize;
    let modifier_vertex_count =
        u32::from_le_bytes([data[44], data[45], data[46], data[47]]) as usize;
    let total_vertices = vertex_count + modifier_vertex_count;

    let needed = TRI_HEADER_SIZE + total_vertices * 12;
    if data.len() < needed {
        return Err(ConversionError::InvalidData(format!(
            "TRI truncated: need {needed} bytes, got {}",
            data.len()
        )));
    }

    let mut vertices = Vec::with_capacity(total_vertices);
    let mut offset = TRI_HEADER_SIZE;
    for _ in 0..total_vertices {
        let x = f32::from_le_bytes([
            data[offset],
            data[offset + 1],
            data[offset + 2],
            data[offset + 3],
        ]);
        let y = f32::from_le_bytes([
            data[offset + 4],
            data[offset + 5],
            data[offset + 6],
            data[offset + 7],
        ]);
        let z = f32::from_le_bytes([
            data[offset + 8],
            data[offset + 9],
            data[offset + 10],
            data[offset + 11],
        ]);
        vertices.push([x, y, z]);
        offset += 12;
    }
    Ok(vertices)
}

/// The base triangles of an FNV .tri file, which follow its base and modifier vertices.
fn parse_tri_triangles(path: &Path) -> Result<Vec<[usize; 3]>, ConversionError> {
    let data = source_vfs::read(path).map_err(|e| ConversionError::context(format!("read TRI {}: {e}", path.display()), e))?;
    if data.len() < TRI_HEADER_SIZE || &data[..8] != TRI_MAGIC {
        return Err(ConversionError::InvalidData(format!("not a TRI file: {}", path.display())));
    }
    let (vertex_count, triangle_count) = (word_at(&data, 8), word_at(&data, 12));
    let start = TRI_HEADER_SIZE + (vertex_count + word_at(&data, 44)) * 12;
    let bytes = data
        .get(start..start + triangle_count * 12)
        .ok_or_else(|| ConversionError::InvalidData(format!("TRI truncated: {}", path.display())))?;
    bytes
        .chunks_exact(12)
        .map(|chunk| {
            let triangle: [usize; 3] = std::array::from_fn(|k| word_at(chunk, k * 4));
            if triangle.iter().all(|&index| index < vertex_count) {
                Ok(triangle)
            } else {
                Err(ConversionError::InvalidData(format!("TRI triangle {triangle:?} past {vertex_count} vertices: {}", path.display())))
            }
        })
        .collect()
}

fn word_at(bytes: &[u8], at: usize) -> usize {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]) as usize
}

const EGM_HEADER_SIZE: usize = 64;
const EGM_MAGIC: &[u8; 5] = b"FREGM";

fn parse_egm_basis(path: &Path) -> Result<(usize, usize, Vec<f32>), ConversionError> {
    let parsed = parse_egm_basis_full(path)?;
    Ok((
        parsed.symmetric_count + parsed.asymmetric_count,
        parsed.vertex_count,
        parsed.basis,
    ))
}

#[derive(Debug)]
struct ParsedEgmBasis {
    symmetric_count: usize,
    asymmetric_count: usize,
    vertex_count: usize,
    basis: Vec<f32>,
}

fn parse_egm_basis_full(path: &Path) -> Result<ParsedEgmBasis, ConversionError> {
    let data = source_vfs::read(path).map_err(|e| ConversionError::context(format!("read EGM {}: {e}", path.display()), e))?;
    if data.len() < EGM_HEADER_SIZE {
        return Err(ConversionError::InvalidData(format!("EGM file too short: {}", path.display())));
    }
    if &data[..5] != EGM_MAGIC {
        return Err(ConversionError::InvalidData(format!("EGM bad magic: {}", path.display())));
    }
    let num_vertices = u32::from_le_bytes([data[8], data[9], data[10], data[11]]) as usize;
    let num_differences = u32::from_le_bytes([data[12], data[13], data[14], data[15]]) as usize;
    let num_asymmetric = u32::from_le_bytes([data[16], data[17], data[18], data[19]]) as usize;
    let total_morphs = num_differences + num_asymmetric;
    let morph_stride = 4 + num_vertices * 3 * 2;
    let expected = EGM_HEADER_SIZE + total_morphs * morph_stride;
    if data.len() != expected {
        return Err(ConversionError::InvalidData(format!(
            "EGM payload length mismatch: expected {expected} bytes, got {}",
            data.len()
        )));
    }

    let mut basis = vec![0.0f32; total_morphs * num_vertices * 3];
    let mut offset = EGM_HEADER_SIZE;
    for morph_idx in 0..total_morphs {
        let scale = f32::from_le_bytes([
            data[offset],
            data[offset + 1],
            data[offset + 2],
            data[offset + 3],
        ]);
        if !scale.is_finite() {
            return Err(ConversionError::InvalidData(format!("EGM morph {morph_idx} has a non-finite scale")));
        }
        offset += 4;
        for vert_xyz in 0..(num_vertices * 3) {
            let packed = i16::from_le_bytes([data[offset], data[offset + 1]]) as f32;
            basis[morph_idx * num_vertices * 3 + vert_xyz] = packed * scale;
            offset += 2;
        }
    }

    Ok(ParsedEgmBasis {
        symmetric_count: num_differences,
        asymmetric_count: num_asymmetric,
        vertex_count: num_vertices,
        basis,
    })
}

fn reconstruct_fnv_face_from_basis(
    neutral: &[[f32; 3]],
    num_diffs: usize,
    num_verts: usize,
    basis: &[f32],
    coefficients: &[f32],
) -> Result<Vec<[f32; 3]>, ConversionError> {
    if coefficients.len() != num_diffs {
        return Err(ConversionError::InvalidData(format!(
            "EGM coefficient count {} != basis count {}",
            coefficients.len(),
            num_diffs
        )));
    }
    if neutral.len() != num_verts {
        return Err(ConversionError::InvalidData(format!(
            "EGM vertex count {} != TRI neutral vertex count {}",
            num_verts,
            neutral.len()
        )));
    }
    if basis.len() != num_diffs * num_verts * 3 {
        return Err(ConversionError::InvalidData(format!(
            "EGM basis value count {} != expected {}",
            basis.len(),
            num_diffs * num_verts * 3
        )));
    }
    if coefficients
        .iter()
        .any(|coefficient| !coefficient.is_finite())
    {
        return Err(ConversionError::InvalidData("EGM coefficients contain a non-finite value".to_string()));
    }
    if basis.iter().any(|value| !value.is_finite())
        || neutral.iter().flatten().any(|value| !value.is_finite())
    {
        return Err(ConversionError::InvalidData("EGM source geometry contains a non-finite value".to_string()));
    }

    // displacement[v][xyz] = sum_k(coeff[k] * basis[k][v][xyz])
    let mut displaced = neutral.to_vec();
    for k in 0..num_diffs {
        let c = coefficients[k];
        if c.abs() < 1e-9 {
            continue;
        }
        for v in 0..num_verts {
            let base = k * num_verts * 3 + v * 3;
            displaced[v][0] += c * basis[base];
            displaced[v][1] += c * basis[base + 1];
            displaced[v][2] += c * basis[base + 2];
        }
    }
    Ok(displaced)
}

fn load_fo4_neutral_vertices(nif_path: &Path) -> Result<Vec<[f32; 3]>, ConversionError> {
    use nif_core_native::model::{NifFile, NifValue};

    let nif = NifFile::load(nif_path.to_path_buf())
        .map_err(|e| ConversionError::context(format!("load NIF {}: {e}", nif_path.display()), e))?;

    let schema = nif_core_native::schema::NifSchema::from_generated();

    let shape_ids: Vec<usize> = (0..nif.blocks.len())
        .filter(|&i| {
            if let Some(block) = nif.get_block(i) {
                schema.is_subtype_of(&block.type_name, "BSTriShape")
                    && matches!(block.get_field("Vertex Data"), Some(NifValue::Array(_)))
            } else {
                false
            }
        })
        .collect();

    if shape_ids.is_empty() {
        return Err(ConversionError::InvalidData(format!(
            "No BSTriShape with vertex data in {}",
            nif_path.display()
        )));
    }
    if shape_ids.len() > 1 {
        return Err(ConversionError::InvalidData(format!(
            "Expected exactly 1 BSTriShape in face NIF {}, got {}",
            nif_path.display(),
            shape_ids.len()
        )));
    }

    let block = nif.get_block(shape_ids[0]).unwrap();
    let vd = match block.get_field("Vertex Data") {
        Some(NifValue::Array(arr)) => arr,
        _ => return Err(ConversionError::InvalidData("Vertex Data is not an array".into())),
    };

    let mut verts = Vec::with_capacity(vd.len());
    for (i, entry) in vd.iter().enumerate() {
        if let NifValue::Struct(s) = entry {
            if let Some(NifValue::Struct(vertex)) = s.get("Vertex") {
                let x = extract_struct_f32(vertex, "x").unwrap_or(0.0);
                let y = extract_struct_f32(vertex, "y").unwrap_or(0.0);
                let z = extract_struct_f32(vertex, "z").unwrap_or(0.0);
                verts.push([x, y, z]);
            } else {
                return Err(ConversionError::InvalidData(format!("Vertex Data entry {i} has no Vertex sub-struct")));
            }
        } else {
            return Err(ConversionError::InvalidData(format!("Vertex Data entry {i} is not a struct")));
        }
    }
    Ok(verts)
}

fn nif_triangles(value: Option<&nif_core_native::model::NifValue>) -> Vec<[usize; 3]> {
    use nif_core_native::model::NifValue;
    let index = |value: Option<&NifValue>| match value {
        Some(NifValue::UInt(i)) => Some(*i as usize),
        Some(NifValue::Int(i)) if *i >= 0 => Some(*i as usize),
        _ => None,
    };
    match value {
        Some(NifValue::Array(triangles)) => triangles
            .iter()
            .filter_map(|triangle| match triangle {
                NifValue::Struct(fields) => Some([index(fields.get("v1"))?, index(fields.get("v2"))?, index(fields.get("v3"))?]),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

fn load_fo4_head_mesh(nif_path: &Path) -> Result<HeadMesh, ConversionError> {
    use nif_core_native::model::{NifFile, NifValue};
    let vertices = load_fo4_neutral_vertices(nif_path)?;
    let nif = NifFile::load(nif_path.to_path_buf())
        .map_err(|e| ConversionError::context(format!("load NIF {}: {e}", nif_path.display()), e))?;
    let triangles = nif
        .blocks
        .iter()
        .find(|block| matches!(block.get_field("Vertex Data"), Some(NifValue::Array(_))))
        .map(|block| nif_triangles(block.get_field("Triangles")))
        .unwrap_or_default();
    if triangles.is_empty() {
        return Err(ConversionError::InvalidData(format!("no triangles in {}", nif_path.display())));
    }
    Ok((vertices, triangles))
}

fn extract_struct_f32(
    s: &indexmap::IndexMap<String, nif_core_native::model::NifValue>,
    key: &str,
) -> Option<f32> {
    use nif_core_native::model::NifValue;
    match s.get(key) {
        Some(NifValue::Float(f)) => Some(*f as f32),
        Some(NifValue::Int(i)) => Some(*i as f32),
        Some(NifValue::UInt(u)) => Some(*u as f32),
        _ => None,
    }
}

fn write_fallback_facetint_dds(out_path: &Path, color_rgba: [u8; 4]) -> Result<(), ConversionError> {
    const W: u32 = 1024;
    const H: u32 = 1024;
    let rgba: Vec<u8> = (0..(W * H))
        .flat_map(|_| color_rgba.iter().copied())
        .collect();

    if let Some(parent) = out_path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| ConversionError::context(format!("create dirs {}: {e}", parent.display()), e))?;
    }

    directxtex_native::write_dds_rgba_image(out_path, W, H, &rgba, "BC7_UNORM", false)
        .map_err(|e| ConversionError::context(format!("write facetint DDS: {e}"), e))
}

fn deterministic_facetint_color(formid_hex: &str) -> [u8; 4] {
    let seed = u32::from_str_radix(formid_hex, 16).unwrap_or(0);
    [
        96 + ((seed & 0x3F) as u8),
        80 + (((seed >> 8) & 0x3F) as u8),
        72 + (((seed >> 16) & 0x3F) as u8),
        255,
    ]
}

/// Blends a FaceGen map over the race head diffuse, per channel in gamma space, at head resolution.
fn blend_head_with_facegen_map(head_rgba: &[u8], head_w: u32, head_h: u32, map_rgba: &[u8], map_w: u32, map_h: u32, blend: impl Fn(u8, u8) -> u8) -> Vec<u8> {
    let (hw, hh, mw, mh) = (head_w as usize, head_h as usize, map_w as usize, map_h as usize);
    let mut out = head_rgba.to_vec();
    for y in 0..hh {
        let my = y * mh / hh;
        for x in 0..hw {
            let mx = x * mw / hw;
            let (o, m) = ((y * hw + x) * 4, (my * mw + mx) * 4);
            for channel in 0..3 {
                out[o + channel] = blend(head_rgba[o + channel], map_rgba[m + channel]);
            }
            out[o + 3] = 255;
        }
    }
    out
}

/// Skyrim's FaceGen base color (gamma space): the FaceTint soft-lights the race head, b² + 2tb(1 - b), then the detail map
/// scales it by 255/64 × (detail + 1/255 on red and blue); a (63, 64, 63) detail is neutral.
fn skyrim_facegen_base_color(
    head: &directxtex_native::DdsRgbaImage,
    tint: &directxtex_native::DdsRgbaImage,
    detail: Option<&directxtex_native::DdsRgbaImage>,
) -> Vec<u8> {
    let (width, height) = (head.width as usize, head.height as usize);
    let sample = |map: &directxtex_native::DdsRgbaImage, x: usize, y: usize, channel: usize| {
        let (mx, my) = (x * map.width as usize / width, y * map.height as usize / height);
        f32::from(map.rgba[(my * map.width as usize + mx) * 4 + channel]) / 255.0
    };
    let mut out = head.rgba.clone();
    for y in 0..height {
        for x in 0..width {
            let at = (y * width + x) * 4;
            for channel in 0..3 {
                let (base, tone) = (f32::from(head.rgba[at + channel]) / 255.0, sample(tint, x, y, channel));
                let scale = detail.map_or(1.0, |detail| {
                    3.984_375 * (sample(detail, x, y, channel) + if channel == 1 { 0.0 } else { 1.0 / 255.0 })
                });
                out[at + channel] = ((base * base + 2.0 * tone * base * (1.0 - base)) * scale * 255.0).round().clamp(0.0, 255.0) as u8;
            }
            out[at + 3] = 255;
        }
    }
    out
}

/// FNV/FO3 FaceGen `facemods/<id>_0.dds` is a signed offset, not modulation (`SKIN2000.pso`: `base + 2*detail - 1`).
fn add_legacy_facegen_detail_to_head(head_rgba: &[u8], head_w: u32, head_h: u32, detail_rgba: &[u8], detail_w: u32, detail_h: u32) -> Vec<u8> {
    blend_head_with_facegen_map(head_rgba, head_w, head_h, detail_rgba, detail_w, detail_h, |head, detail| (i32::from(head) + 2 * i32::from(detail) - 255).clamp(0, 255) as u8)
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct HairRef {
    plugin: String,
    object_id: String,
}

impl HairRef {
    fn from_key(key: FormKey, interner: &StringInterner) -> Self {
        Self {
            plugin: interner.resolve(key.plugin).unwrap_or_default().to_string(),
            object_id: format!("{:06X}", key.local),
        }
    }

    fn normalize_key(&self) -> String {
        format!(
            "{}:{}",
            self.plugin.to_ascii_lowercase(),
            self.object_id.to_ascii_lowercase()
        )
    }
}

struct HairTable {
    explicit: HashMap<String, HairRef>,
    male_default: Option<HairRef>,
    female_default: Option<HairRef>,
    /// FalloutNV.esm HAIR object id (upper hex) -> the FO4 hair a face-morph head wears, `[male, female]`.
    fo4_styles: HashMap<String, [HairRef; 2]>,
    /// Fallout4.esm hair object id (upper hex) -> its `*_Hairline` extra parts' object ids.
    fo4_hairlines: HashMap<String, Vec<u32>>,
}

impl HairTable {
    fn load(yaml_text: &str) -> Result<Self, ConversionError> {
        let val: JsonValue =
            serde_saphyr::from_str(yaml_text).map_err(|e| ConversionError::context(format!("hair_table YAML: {e}"), e))?;

        let mut explicit: HashMap<String, HairRef> = HashMap::new();
        if let Some(mappings) = val.get("mappings").and_then(|m| m.as_array()) {
            for entry in mappings {
                let fnv = entry.get("fnv");
                let fo4 = entry.get("fo4");
                if let (Some(f), Some(t)) = (fnv, fo4) {
                    let key = HairRef {
                        plugin: f
                            .get("plugin")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                        object_id: f
                            .get("object_id")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                    }
                    .normalize_key();
                    explicit.insert(
                        key,
                        HairRef {
                            plugin: t
                                .get("plugin")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .to_string(),
                            object_id: t
                                .get("object_id")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .to_string(),
                        },
                    );
                }
            }
        }

        let defaults = val.get("race_defaults");
        let male_default = defaults.and_then(|d| d.get("human_male")).map(|v| HairRef {
            plugin: v
                .get("plugin")
                .and_then(|p| p.as_str())
                .unwrap_or("")
                .to_string(),
            object_id: v
                .get("object_id")
                .and_then(|o| o.as_str())
                .unwrap_or("")
                .to_string(),
        });
        let female_default = defaults
            .and_then(|d| d.get("human_female"))
            .map(|v| HairRef {
                plugin: v
                    .get("plugin")
                    .and_then(|p| p.as_str())
                    .unwrap_or("")
                    .to_string(),
                object_id: v
                    .get("object_id")
                    .and_then(|o| o.as_str())
                    .unwrap_or("")
                    .to_string(),
            });

        let fo4_hair = |object_id: &str| HairRef { plugin: "Fallout4.esm".to_string(), object_id: object_id.to_string() };
        let mut fo4_styles = HashMap::new();
        for row in val.get("fo4_styles").and_then(|rows| rows.as_array()).into_iter().flatten() {
            let ids: Vec<&str> = row.as_array().into_iter().flatten().filter_map(|id| id.as_str()).collect();
            let [fnv, male, female] = ids[..] else {
                return Err(ConversionError::InvalidData(format!("hair_table fo4_styles row {row}: want [fnv, male, female]")));
            };
            fo4_styles.insert(fnv.to_ascii_uppercase(), [fo4_hair(male), fo4_hair(female)]);
        }
        let mut fo4_hairlines = HashMap::new();
        for (hair, parts) in val.get("fo4_hairlines").and_then(|table| table.as_object()).into_iter().flatten() {
            let parts = parts
                .as_array()
                .into_iter()
                .flatten()
                .map(|part| part.as_str().and_then(|id| u32::from_str_radix(id, 16).ok()))
                .collect::<Option<Vec<u32>>>()
                .ok_or_else(|| ConversionError::InvalidData(format!("hair_table fo4_hairlines {hair}: want hex object ids")))?;
            fo4_hairlines.insert(hair.to_ascii_uppercase(), parts);
        }

        Ok(Self {
            explicit,
            male_default,
            female_default,
            fo4_styles,
            fo4_hairlines,
        })
    }

    /// The hairline extra parts (Fallout4.esm object ids) of the FO4 hair a face-morph head would wear.
    fn fo4_hairlines(&self, fo4_hair: Option<&HairRef>) -> &[u32] {
        fo4_hair
            .filter(|hair| hair.plugin.eq_ignore_ascii_case("Fallout4.esm"))
            .and_then(|hair| self.fo4_hairlines.get(&hair.object_id.to_ascii_uppercase()))
            .map_or(&[], Vec::as_slice)
    }

    /// The FO4 hair a face-morph head wears for its source hair; sources the style table lacks keep `lookup`'s.
    fn fo4_style(&self, source: Option<&HairRef>, race_class: RaceClass) -> Option<HairRef> {
        let female = match race_class {
            RaceClass::HumanMale => false,
            RaceClass::HumanFemale => true,
            // A ghoul without a HAIR is bald, not in the human default style.
            RaceClass::GhoulMale | RaceClass::GhoulFemale => return source.and_then(|_| self.lookup(source, race_class)),
            _ => return self.lookup(source, race_class),
        };
        source
            .filter(|hair| ["FalloutNV.esm", "Fallout3.esm"].iter().any(|plugin| hair.plugin.eq_ignore_ascii_case(plugin)))
            .and_then(|hair| self.fo4_styles.get(&hair.object_id.trim_start_matches("0x").to_ascii_uppercase()))
            .map(|styles| styles[usize::from(female)].clone())
            .or_else(|| self.lookup(source, race_class))
    }

    fn lookup(&self, fnv_ref: Option<&HairRef>, race_class: RaceClass) -> Option<HairRef> {
        if let Some(r) = fnv_ref {
            if let Some(mapped) = self.explicit.get(&r.normalize_key()) {
                return Some(mapped.clone());
            }
            // The table is keyed on FalloutNV.esm; Fallout3.esm HAIR records share its EditorIDs and local ids.
            if r.plugin.eq_ignore_ascii_case("Fallout3.esm") {
                let fnv = HairRef { plugin: "FalloutNV.esm".to_string(), object_id: r.object_id.clone() };
                if let Some(mapped) = self.explicit.get(&fnv.normalize_key()) {
                    return Some(mapped.clone());
                }
            }
        }
        if fnv_ref.is_none() {
            return match race_class {
                RaceClass::HumanMale | RaceClass::GhoulMale => self.male_default.clone(),
                RaceClass::HumanFemale | RaceClass::GhoulFemale => self.female_default.clone(),
                RaceClass::ChildMale => Some(HairRef {
                    plugin: "Fallout4.esm".to_string(),
                    object_id: "20D6D6".to_string(),
                }),
                RaceClass::ChildFemale => Some(HairRef {
                    plugin: "Fallout4.esm".to_string(),
                    object_id: "0CFF71".to_string(),
                }),
                RaceClass::Unknown => None,
            };
        }
        let source_local = fnv_ref
            .and_then(|source| {
                u32::from_str_radix(source.object_id.trim_start_matches("0x"), 16).ok()
            })
            .unwrap_or(0);
        let (plugin, object_id) = match race_class {
            RaceClass::HumanMale | RaceClass::GhoulMale => {
                if source_local & 1 == 0 {
                    ("Fallout4.esm", "094D04")
                } else {
                    ("Fallout4.esm", "094D05")
                }
            }
            RaceClass::HumanFemale | RaceClass::GhoulFemale => {
                if source_local & 1 == 0 {
                    ("Fallout4.esm", "09C29B")
                } else {
                    ("Fallout4.esm", "09C29C")
                }
            }
            RaceClass::ChildMale => ("Fallout4.esm", "20D6D6"),
            RaceClass::ChildFemale => ("Fallout4.esm", "0CFF71"),
            RaceClass::Unknown => return None,
        };
        Some(HairRef {
            plugin: plugin.to_string(),
            object_id: object_id.to_string(),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct HeadPartSpec {
    plugin: String,
    local: u32,
    model_path: String,
    source_model_path: Option<String>,
    shape_name: String,
}

fn target_hair_spec(hair: &HairRef) -> Option<HeadPartSpec> {
    let local = u32::from_str_radix(hair.object_id.trim_start_matches("0x"), 16).ok()?;
    let (model_path, shape_name) = match local {
        0x0009_4D04 => (
            "Meshes/Actors/Character/CharacterAssets/Hair/Male/Hair19.nif",
            "HairMale19",
        ),
        0x0009_4D05 => (
            "Meshes/Actors/Character/CharacterAssets/Hair/Male/Hair20.nif",
            "HairMale20",
        ),
        0x0014_77D0 => (
            "Meshes/Actors/Character/CharacterAssets/Hair/Male/Hair18.nif",
            "HairMale18",
        ),
        0x0009_C29B => (
            "Meshes/Actors/Character/CharacterAssets/Hair/Female/FemaleHair19.nif",
            "HairFemale19",
        ),
        0x0009_C29C => (
            "Meshes/Actors/Character/CharacterAssets/Hair/Female/FemaleHair20.nif",
            "HairFemale20",
        ),
        0x0020_D6D6 => (
            "Meshes/Actors/Character/CharacterAssets/Hair/Male/BoyHair03.nif",
            "BoyHair03",
        ),
        0x000C_FF71 => (
            "Meshes/Actors/Character/CharacterAssets/Hair/Female/GirlHair02.nif",
            "GirlHair02",
        ),
        _ => return None,
    };
    Some(HeadPartSpec {
        plugin: hair.plugin.clone(),
        local,
        model_path: model_path.to_string(),
        source_model_path: None,
        shape_name: shape_name.to_string(),
    })
}

const FO4_BEARD_FORM_IDS: &[u32] = &[
    0x000E_12A4,
    0x0013_5A95,
    0x0013_5A9E,
    0x0013_5AA3,
    0x0013_5A97,
    0x0013_5A9A,
    0x0013_5A9F,
    0x0013_5A96,
    0x0013_5AA0,
    0x0013_5A9B,
    0x0013_5A9D,
    0x0013_5AA4,
    0x0013_5A99,
    0x0013_5A98,
    0x0013_5AA1,
    0x0013_5AA2,
    0x0013_5A9C,
    0x0002_9667,
    0x0002_966C,
    0x0002_9671,
];

/// FO4 has no mesh-brow head parts. HumanBeard10 supplies head-bone binds and the vanilla greyscale-to-palette decal shader, so the brows take the NPC hair color like a beard.
fn target_eyebrow_spec(race_class: RaceClass) -> Option<HeadPartSpec> {
    if !matches!(race_class, RaceClass::HumanMale | RaceClass::HumanFemale | RaceClass::GhoulMale | RaceClass::GhoulFemale) {
        return None;
    }
    Some(HeadPartSpec {
        plugin: "Fallout4.esm".to_string(),
        local: FO4_BEARD_FORM_IDS[9],
        model_path: "Meshes/Actors/Character/CharacterAssets/Beards/HumanBeard10.nif".to_string(),
        source_model_path: None,
        shape_name: "Eyebrows".to_string(),
    })
}

const FO4_TINT_VALUE: u16 = 2;
/// HumanRace keeps a tint template list per sex; an index from the other sex's list does not resolve.
const FO4_TINT_AGE_MALE: [u16; 2] = [1563, 1564];
const FO4_TINT_AGE_FEMALE: [u16; 2] = [1750, 1752];
const FO4_SKIN_HEAD_OLD_MALE: u32 = 0x0012_8C59;
const FO4_SKIN_HEAD_OLD_FEMALE: u32 = 0x0003_C655;

/// The engine rebuilds the head from the record whenever it skips the baked FaceGeom, so the record carries the age inputs
/// vanilla old NPCs use: the old head texture set (FTST) plus the age tint layers.
fn apply_age_fields(
    record: &mut Record,
    race_class: RaceClass,
    old: bool,
    interner: &StringInterner,
) {
    let (head_texture, [cheek_creases, eyes_gaunt]) = match (race_class, old) {
        (RaceClass::HumanMale, true) => (FO4_SKIN_HEAD_OLD_MALE, FO4_TINT_AGE_MALE),
        (RaceClass::HumanFemale, true) => (FO4_SKIN_HEAD_OLD_FEMALE, FO4_TINT_AGE_FEMALE),
        _ => return,
    };
    let sig = |name: &str| conv_legacy_model::ids::SubrecordSig::from_str(name).expect("4-byte signature");
    record
        .fields
        .retain(|entry| !matches!(entry.sig.as_str(), "FTST" | "TETI" | "TEND"));
    // NPC_ subrecord order: ... HCLF FTST QNAM MSDK MSDV TETI/TEND MRSV FMRI FMRS FMIN ...
    let position_before = |record: &Record, later: &[&str]| {
        record
            .fields
            .iter()
            .position(|entry| later.contains(&entry.sig.as_str()))
            .unwrap_or(record.fields.len())
    };
    let at = position_before(record, &["QNAM", "MSDK", "MSDV", "MRSV", "FMRI", "FMRS", "FMIN"]);
    record.fields.insert(
        at,
        FieldEntry {
            sig: sig("FTST"),
            value: FieldValue::FormKey(FormKey {
                plugin: interner.intern("Fallout4.esm"),
                local: head_texture,
            }),
        },
    );
    let mut at = position_before(record, &["MRSV", "FMRI", "FMRS", "FMIN"]);
    for (index, value) in [(cheek_creases, 100u8), (eyes_gaunt, 60)] {
        let mut teti = smallvec::SmallVec::new();
        teti.extend_from_slice(&FO4_TINT_VALUE.to_le_bytes());
        teti.extend_from_slice(&index.to_le_bytes());
        record.fields.insert(at, FieldEntry { sig: sig("TETI"), value: FieldValue::Bytes(teti) });
        record.fields.insert(
            at + 1,
            FieldEntry { sig: sig("TEND"), value: FieldValue::Bytes(smallvec::smallvec![value]) },
        );
        at += 2;
    }
}

fn target_beard_spec(source: &HairRef, race_class: RaceClass) -> Option<HeadPartSpec> {
    if !matches!(race_class, RaceClass::HumanMale | RaceClass::GhoulMale) {
        return None;
    }
    let source_local = u32::from_str_radix(source.object_id.trim_start_matches("0x"), 16).ok()?;
    if source_local == 0x0009_F923 {
        return Some(HeadPartSpec {
            plugin: "Fallout4.esm".to_string(),
            local: 0x0006_17BC,
            model_path: "Meshes/Actors/Character/CharacterAssets/Beards/BigBeard03.nif".to_string(),
            source_model_path: Some("Meshes/Characters/Hair/BeardFullOld.NIF".to_string()),
            shape_name: "BeardFullOld:0".to_string(),
        });
    }
    if matches!(
        source_local,
        0x000B_5BEA
            | 0x000B_6DE4
            | 0x000B_4016
            | 0x000B_4017
            | 0x000B_4018
            | 0x000B_4019
            | 0x0007_3D56
    ) {
        return None;
    }
    let index = match source_local {
        0x0006_6FD0 | 0x0007_B47B => 19, // The Gentleman
        0x0006_6FCF => 8,                // Gunslinger
        0x0007_B489 | 0x0009_F921 => 10, // Swashbuckler
        0x0007_B474 | 0x0009_F920 => 12, // Man's Man
        0x000B_22C0 => 18,               // Chin Dusting
        0x000B_22C2 => 14,               // Daddy O
        0x000B_CBF3 => 11,               // Mephistopheles
        0x000B_CBF7 => 9,                // Renegade
        0x000B_CBFC => 7,                // Dashing Rogue
        _ => source_local as usize % FO4_BEARD_FORM_IDS.len(),
    };
    fo4_human_beard_spec(index + 1)
}

/// FO4's shell beard `number` (HDPT Beard01..Beard20, model HumanBeard1..HumanBeard20).
fn fo4_human_beard_spec(number: usize) -> Option<HeadPartSpec> {
    let local = *FO4_BEARD_FORM_IDS.get(number.checked_sub(1)?)?;
    let file_number = if number == 1 { "1".to_string() } else { format!("{number:02}") };
    Some(HeadPartSpec {
        plugin: "Fallout4.esm".to_string(),
        local,
        model_path: format!("Meshes/Actors/Character/CharacterAssets/Beards/HumanBeard{file_number}.nif"),
        source_model_path: None,
        shape_name: format!("Beard{number:02}"),
    })
}

fn field_form_keys(record: &Record, sig: [u8; 4]) -> impl Iterator<Item = FormKey> {
    record.fields.iter().filter_map(move |field| match field.value {
        FieldValue::FormKey(key) if field.sig.0 == sig => Some(key),
        _ => None,
    })
}

#[cfg(test)]
fn extract_pnam_refs(record: &Record, interner: &StringInterner) -> Vec<HairRef> {
    field_form_keys(record, *b"PNAM").map(|key| HairRef::from_key(key, interner)).collect()
}

struct SourceHeadPart {
    key: FormKey,
    record: Result<Record, String>,
    from_composite: bool,
}

fn source_bake_head_parts(
    npc: &Record,
    fnv: bool,
    interner: &StringInterner,
    mut read: impl FnMut(FormKey) -> Result<Record, String>,
) -> Vec<SourceHeadPart> {
    let roots = field_form_keys(npc, *b"HNAM").take(1).chain(field_form_keys(npc, *b"PNAM")).collect::<Vec<_>>();
    if !fnv {
        return roots.into_iter().map(|key| SourceHeadPart { key, record: read(key), from_composite: false }).collect();
    }

    let mut parts: Vec<SourceHeadPart> = Vec::new();
    let mut seen: HashMap<FormKey, Option<usize>> = HashMap::new();
    let mut stack = vec![(None, roots.into_iter())];
    while let Some((parent, siblings)) = stack.last_mut() {
        let from_composite = parent.is_some();
        let Some(key) = siblings.next() else {
            stack.pop();
            continue;
        };
        if let Some(previous) = seen.get(&key) {
            if let Some(index) = previous {
                parts[*index].from_composite |= from_composite;
            } else if stack.iter().any(|(parent, _)| *parent == Some(key)) {
                let record = Err(format!("cycle in head part {}", form_key_to_read_str(&key, interner)));
                parts.push(SourceHeadPart { key, record, from_composite });
            }
            continue;
        }
        let record = read(key);
        // A model-less FNV HDPT can be a list of beard pieces. The first authored occurrence wins.
        if let Ok(part) = &record
            && part.sig.0 == *b"HDPT"
            && !field_strings(part, "MODL", interner).any(|path| !path.is_empty())
        {
            let nested = field_form_keys(part, *b"HNAM").collect::<Vec<_>>();
            if !nested.is_empty() {
                seen.insert(key, None);
                stack.push((Some(key), nested.into_iter()));
                continue;
            }
        }
        seen.insert(key, Some(parts.len()));
        parts.push(SourceHeadPart { key, record, from_composite });
    }
    parts
}

/// A face-morph NPC's beards in authored order, as (part, record, from a composite, the FO4 beard the bake skins it from): PNAM beards and
/// composite leaves in both games (the bake expands FNV's only), not hair or brows. Every beard after the first is Misc: the engine drives one facial-hair part.
fn morph_beards(
    npc: &Record,
    race_class: RaceClass,
    interner: &StringInterner,
    read: impl Fn(FormKey) -> Option<Record>,
) -> Vec<(FormKey, Record, bool, HeadPartSpec)> {
    source_bake_head_parts(npc, true, interner, |key| read(key).ok_or_else(String::new))
        .into_iter()
        .filter_map(|SourceHeadPart { key, record, from_composite }| {
            let record = record.ok().filter(|part| part.sig.0 != *b"HAIR" && !legacy_parts::is_eyebrow(part, interner))?;
            Some((key, record, from_composite, target_beard_spec(&HairRef::from_key(key, interner), race_class)?))
        })
        .collect()
}

/// The source head a beard was modelled on (the `Beard*Old` models sit on HeadOld, the others on HeadHuman), whichever head its wearer has: FaceFit keeps a beard's gap to that head.
fn beard_head_profile(beard: &Record, race_class: RaceClass, interner: &StringInterner) -> SourceHeadProfile {
    let on_old_head = field_strings(beard, "MODL", interner).any(|model| model.to_ascii_lowercase().ends_with("old.nif"));
    if race_class == RaceClass::HumanMale && on_old_head { SourceHeadProfile::Old } else { SourceHeadProfile::Standard }
}

/// FO4 reads MWGT as barycentric Thin/Muscular/Fat weights (vanilla NPCs sum to 1) and scales every `_skin` bone by them:
/// an average weight is the triangle's centre, and a lone corner weight below 1 shrinks the skin bones toward zero.
fn fnv_weight_to_fo4_morphs(weight: f32) -> (f32, f32, f32) {
    let clamped = weight.clamp(-1.0, 1.0);
    // Every below-average weight is Thin; the middle band must not write a negative Muscular weight.
    let corner = if clamped < 0.0 {
        (1.0, 0.0, 0.0) // Thin, Muscular, Fat
    } else if clamped >= 0.33 {
        (0.0, 0.0, 1.0)
    } else {
        (0.0, 1.0, 0.0)
    };
    let toward_corner = clamped.abs();
    let centre = (1.0 - toward_corner) / 3.0;
    (centre + toward_corner * corner.0, centre + toward_corner * corner.1, centre + toward_corner * corner.2)
}

fn extract_facegen_geometry_coefficients(record: &Record) -> Option<Vec<f32>> {
    let mut coefficients = extract_facegen_coefficients(record, "FGGS")?;
    coefficients
        .extend(extract_facegen_coefficients(record, "FGGA").unwrap_or_else(|| vec![0.0; 30]));
    Some(coefficients)
}

/// The face the Gamebryo engines build: NPC coefficients are offsets from the RACE's own (male then female), as the
/// baked facemods show for FGTS. An Oblivion RACE has one set for both sexes.
fn npc_face_geometry_coefficients(npc: &Record, race: Option<&Record>, female: bool) -> Option<Vec<f32>> {
    let mut coefficients = extract_facegen_geometry_coefficients(npc)?;
    let Some(race) = race else { return Some(coefficients) };
    let mut offset = 0;
    for (signature, count) in [("FGGS", 50), ("FGGA", 30)] {
        let mut sets = facegen_coefficient_fields(race, signature).collect::<Vec<_>>();
        let base = if sets.len() > usize::from(female) { Some(sets.swap_remove(usize::from(female))) } else { sets.into_iter().next() };
        if let Some(base) = base
            && base.len() == count
            && coefficients.len() >= offset + count
        {
            coefficients[offset..offset + count].iter_mut().zip(base).for_each(|(value, base)| *value += base);
        }
        offset += count;
    }
    Some(coefficients)
}

fn extract_facegen_coefficients(record: &Record, signature: &str) -> Option<Vec<f32>> {
    facegen_coefficient_fields(record, signature).next()
}

fn facegen_coefficient_fields<'a>(record: &'a Record, signature: &'a str) -> impl Iterator<Item = Vec<f32>> + 'a {
    record.fields.iter().filter(move |entry| entry.sig.as_str() == signature).filter_map(|entry| match &entry.value {
        FieldValue::Bytes(bytes) if bytes.len() % 4 == 0 => {
            Some(bytes.chunks(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect())
        }
        _ => None,
    })
}

fn extract_is_female(record: &Record) -> bool {
    for entry in &record.fields {
        if entry.sig.as_str() == "ACBS" {
            if let FieldValue::Bytes(bytes) = &entry.value {
                if bytes.len() >= 4 {
                    let flags = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
                    return flags & 1 != 0;
                }
            }
        }
    }
    false
}

fn extract_rnam_form_key(record: &Record) -> Option<FormKey> {
    for entry in &record.fields {
        if entry.sig.as_str() == "RNAM" {
            if let FieldValue::FormKey(fk) = &entry.value {
                return Some(*fk);
            }
        }
    }
    None
}

fn field_form_key(record: &Record, sig: &str) -> Option<FormKey> {
    record.fields.iter().filter(|entry| entry.sig.as_str() == sig).find_map(|entry| match &entry.value {
        FieldValue::FormKey(key) => Some(*key),
        // TES4 NPC_ ENAM is a FormID array (of one).
        FieldValue::List(items) => items.iter().find_map(|item| match item {
            FieldValue::FormKey(key) => Some(*key),
            _ => None,
        }),
        _ => None,
    })
}

fn field_strings<'a>(
    record: &'a Record,
    sig: &'a str,
    interner: &'a StringInterner,
) -> impl Iterator<Item = &'a str> + 'a {
    record.fields.iter().filter_map(move |entry| match &entry.value {
        FieldValue::String(value) if entry.sig.as_str() == sig => interner.resolve(*value),
        _ => None,
    })
}

fn find_source_texture(source_roots: &[&Path], texture: &str) -> Option<PathBuf> {
    let relative = texture.replace('\\', "/");
    source_roots
        .iter()
        .flat_map(|root| {
            [relative.clone(), relative.to_ascii_lowercase()]
                .into_iter()
                .flat_map(move |relative| [root.join("textures").join(&relative), root.join("Textures").join(relative)])
        })
        .find(|path| source_vfs::is_file(&path))
}

fn extract_hnam_ref(record: &Record, interner: &StringInterner) -> Option<HairRef> {
    field_form_keys(record, *b"HNAM").next().map(|key| HairRef {
        plugin: interner.resolve(key.plugin).unwrap_or_default().to_string(),
        object_id: format!("{:06x}", key.local),
    })
}

fn extract_nam7_weight_value(record: &Record) -> Option<f32> {
    for entry in &record.fields {
        if entry.sig.as_str() == "NAM7" {
            if let FieldValue::Float(f) = &entry.value {
                return Some(*f as f32);
            }
            if let FieldValue::Bytes(bytes) = &entry.value {
                if bytes.len() >= 4 {
                    return Some(f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]));
                }
            }
        }
    }
    None
}

/// FNV/FO3 NAM7 is a default multiplier, not a body weight, and their bodies have no weight morphs.
fn extract_nam7_weight(_record: &Record) -> f32 {
    0.0
}

fn extract_skyrim_body_weight(record: &Record) -> f32 {
    extract_nam7_weight_value(record)
        .map(|weight| weight.clamp(0.0, 100.0) / 50.0 - 1.0)
        .unwrap_or(0.0)
}

fn extract_hclr_rgb(record: &Record, interner: &StringInterner) -> Option<[u8; 3]> {
    let value = &record
        .fields
        .iter()
        .find(|entry| entry.sig.as_str() == "HCLR")?
        .value;
    match value {
        FieldValue::Bytes(bytes) if bytes.len() >= 3 => Some([bytes[0], bytes[1], bytes[2]]),
        FieldValue::Struct(fields) => {
            let component = |name: &str| {
                fields.iter().find_map(|(field_name, value)| {
                    interner
                        .resolve(*field_name)
                        .is_some_and(|field_name| field_name.eq_ignore_ascii_case(name))
                        .then(|| match value {
                            FieldValue::Int(value) => u8::try_from(*value).ok(),
                            FieldValue::Uint(value) => u8::try_from(*value).ok(),
                            _ => None,
                        })
                        .flatten()
                })
            };
            Some([component("red")?, component("green")?, component("blue")?])
        }
        _ => None,
    }
}

fn find_source_head_nif(
    source_roots: &[&Path],
    race_class: RaceClass,
    source_profile: SourceHeadProfile,
) -> Option<PathBuf> {
    let candidates: &[&str] = match (race_class, source_profile) {
        (RaceClass::HumanFemale, SourceHeadProfile::Old) => &[
            "Meshes/Characters/Head/headoldfemale.nif",
            "meshes/characters/head/headoldfemale.nif",
        ],
        (RaceClass::HumanMale, SourceHeadProfile::Old) => &[
            "Meshes/Characters/Head/headold.nif",
            "meshes/characters/head/headold.nif",
        ],
        (RaceClass::ChildFemale, _) => &[
            "Meshes/Characters/Head/headchildfemale.nif",
            "meshes/characters/head/headchildfemale.nif",
        ],
        (RaceClass::ChildMale, _) => &[
            "Meshes/Characters/Head/headchild.nif",
            "meshes/characters/head/headchild.nif",
        ],
        (RaceClass::GhoulFemale, _) => &[
            "Meshes/Characters/Head/headghoulfemale.nif",
            "meshes/characters/head/headghoulfemale.nif",
        ],
        (RaceClass::GhoulMale, _) => &[
            "Meshes/Characters/Head/headghoul.nif",
            "meshes/characters/head/headghoul.nif",
        ],
        (RaceClass::HumanFemale, _) => &[
            "Meshes/Characters/Head/headfemale.nif",
            "meshes/characters/head/headfemale.nif",
        ],
        (RaceClass::HumanMale, _) => &[
            "Meshes/Characters/Head/headhuman.nif",
            "meshes/characters/head/headhuman.nif",
        ],
        (RaceClass::Unknown, _) => &[],
    };
    source_roots.iter().flat_map(|root| candidates.iter().map(|c| root.join(c))).find(|path| source_vfs::is_file(&path))
}

fn find_target_base_head_nif(target_extracted: &Path, race_class: RaceClass) -> Option<PathBuf> {
    let candidates: &[&str] = match race_class {
        RaceClass::ChildFemale => &[
            "Meshes/Actors/Character/CharacterAssets/ChildFemaleHead.nif",
            "meshes/actors/character/characterassets/childfemalehead.nif",
        ],
        RaceClass::ChildMale => &[
            "Meshes/Actors/Character/CharacterAssets/ChildMaleHead.nif",
            "meshes/actors/character/characterassets/childmalehead.nif",
        ],
        RaceClass::GhoulFemale => &[
            "Meshes/Actors/Character/CharacterAssets/FemaleGhoulHead.nif",
            "meshes/actors/character/characterassets/femaleghoulhead.nif",
        ],
        RaceClass::GhoulMale => &[
            "Meshes/Actors/Character/CharacterAssets/MaleGhoulHead.nif",
            "meshes/actors/character/characterassets/maleghoulhead.nif",
        ],
        RaceClass::HumanFemale => &[
            "Meshes/Actors/Character/CharacterAssets/BaseFemaleHead.nif",
            "meshes/actors/character/characterassets/basefemalehead.nif",
            "Meshes/Actors/Character/CharacterAssets/FaceParts/FemaleHead.nif",
        ],
        RaceClass::HumanMale => &[
            "Meshes/Actors/Character/CharacterAssets/BaseMaleHead.nif",
            "meshes/actors/character/characterassets/basemalehead.nif",
            "Meshes/Actors/Character/CharacterAssets/FaceParts/MaleHead.nif",
        ],
        RaceClass::Unknown => &[],
    };
    for c in candidates {
        let path = target_extracted.join(c);
        if source_vfs::is_file(&path) {
            return Some(path);
        }
    }
    None
}

fn find_target_facegeom_template(
    target_extracted: &Path,
    race_class: RaceClass,
) -> Option<PathBuf> {
    let form_id = race_class.template_facegeom_form_id()?;
    let relative_roots = [
        "Meshes/Actors/Character/FaceGenData/FaceGeom/Fallout4.esm",
        "meshes/actors/character/facegendata/facegeom/fallout4.esm",
    ];
    for root in relative_roots {
        for file_name in [
            format!("{form_id}.nif"),
            format!("{}.nif", form_id.to_ascii_lowercase()),
        ] {
            let path = target_extracted.join(root).join(file_name);
            if source_vfs::is_file(&path) {
                return Some(path);
            }
        }
    }
    None
}

/// The skin reference of a baked FaceGen head is the race's base head, whose weights vanilla FaceGeoms carry: the `_faceBones` head
/// weights the jaw to skin_bone_* bones a FaceGeom lacks, and dropping them leaves the jaw on Neck_skin alone.
fn load_head_skin_reference(base_head: &Path) -> Option<nif_core_native::model::NifFile> {
    nif_core_native::model::NifFile::load(base_head.to_path_buf())
        .map_err(|error| eprintln!("[convert_face] WARN: face skin reference {}: {error}", base_head.display()))
        .ok()
}

fn find_target_face_bones_nif(target_extracted: &Path, race_class: RaceClass) -> Option<PathBuf> {
    let candidates: &[&str] = match race_class {
        RaceClass::ChildFemale | RaceClass::ChildMale => &[],
        RaceClass::GhoulFemale => &[
            "Meshes/Actors/Character/CharacterAssets/FemaleGhoulHead_faceBones.nif",
            "meshes/actors/character/characterassets/femaleghoulhead_facebones.nif",
        ],
        RaceClass::GhoulMale => &[
            "Meshes/Actors/Character/CharacterAssets/MaleGhoulHead_faceBones.nif",
            "meshes/actors/character/characterassets/maleghoulhead_facebones.nif",
        ],
        RaceClass::HumanFemale => &[
            "Meshes/Actors/Character/CharacterAssets/BaseFemaleHead_faceBones.nif",
            "meshes/actors/character/characterassets/basefemalehead_facebones.nif",
        ],
        RaceClass::HumanMale => &[
            "Meshes/Actors/Character/CharacterAssets/BaseMaleHead_faceBones.nif",
            "meshes/actors/character/characterassets/basemalehead_facebones.nif",
        ],
        RaceClass::Unknown => &[],
    };
    for c in candidates {
        let path = target_extracted.join(c);
        if source_vfs::is_file(&path) {
            return Some(path);
        }
    }
    None
}

fn find_skyrim_facegeom_nif(
    source_extracted: &Path,
    source_plugin_name: &str,
    formid_hex: &str,
) -> Option<PathBuf> {
    for root in [
        "Meshes/Actors/Character/FaceGenData/FaceGeom",
        "meshes/actors/character/facegendata/facegeom",
    ] {
        for file_name in [
            format!("{formid_hex}.nif"),
            format!("{}.nif", formid_hex.to_ascii_lowercase()),
        ] {
            let path = source_extracted
                .join(root)
                .join(source_plugin_name)
                .join(file_name);
            if source_vfs::is_file(&path) {
                return Some(path);
            }
        }
    }
    None
}

fn facegeom_relpath(output_plugin_name: &str, formid_hex: &str) -> String {
    format!("Meshes/Actors/Character/FaceGenData/FaceGeom/{output_plugin_name}/{formid_hex}.nif")
}

fn facetint_relpath(output_plugin_name: &str, formid_hex: &str) -> String {
    format!("Textures/Actors/Character/FaceCustomization/{output_plugin_name}/{formid_hex}_d.dds")
}

fn facetint_texture_path(facetint_rel: &str) -> String {
    facetint_rel
        .strip_prefix("Textures/")
        .unwrap_or(facetint_rel)
        .replace('/', "\\")
}

fn shape_texture_set(nif: &nif_core_native::model::NifFile, shape: usize) -> Option<usize> {
    use nif_core_native::model::NifValue;
    let ref_field = |block: usize, name: &str| match nif.get_block(block)?.get_field(name)? {
        NifValue::Ref(id) if *id >= 0 => Some(*id as usize),
        _ => None,
    };
    ref_field(ref_field(shape, "Shader Property")?, "Texture Set")
}

fn set_shape_texture(nif: &mut nif_core_native::model::NifFile, shape: usize, slot: usize, path: &str) {
    use nif_core_native::model::NifValue;
    let Some(set) = shape_texture_set(nif, shape) else {
        return;
    };
    if let Some(NifValue::Array(textures)) = nif.blocks[set].get_field_mut("Textures")
        && let Some(texture) = textures.get_mut(slot)
    {
        *texture = NifValue::String(path.to_string());
    }
}

/// The NPC's own FaceGen detail map, `facemods/<plugin>/<id>_0.dds`, from its own plugin's folder only: another plugin's file with the same id
/// is a different NPC's face. A map shipped once per race is `m<race>_<id>_0.dds`.
fn find_source_facetint_dds(
    source_roots: &[&Path],
    source_plugin_name: &str,
    formid_hex: &str,
    race: Option<u32>,
) -> Option<PathBuf> {
    let hex_lower = formid_hex.to_ascii_lowercase();
    let val = u32::from_str_radix(&hex_lower, 16).ok()?;
    let plugin = source_plugin_name.to_ascii_lowercase();
    // FNV/FO3 `characters/facemods/`, Oblivion `faces/` (its `_1`/`_2` are the male/female ears').
    source_roots
        .iter()
        .flat_map(|root| [root.join("textures/characters/facemods").join(&plugin), root.join("textures/faces").join(&plugin)])
        .flat_map(|root| {
            let by_race = race.map(|race| format!("m{race:08x}_{hex_lower}_0.dds"));
            [format!("{hex_lower}_0.dds"), format!("{val:x}_0.dds")].into_iter().chain(by_race).map(move |stem| root.join(stem))
        })
        .find(|path| source_vfs::is_file(&path))
}

fn legacy_npc_origin(origins: &HashMap<u32, (String, u32)>, key: FormKey, interner: &StringInterner) -> (String, u32) {
    origins
        .get(&(key.local & 0x00FF_FFFF))
        .cloned()
        .unwrap_or_else(|| (interner.resolve(key.plugin).unwrap_or("").to_string(), key.local))
}

/// Merged-source NPC local id -> the plugin it came from and its id there: the merge renumbers colliding records and folds
/// DLC records into the primary plugin, so the merged key alone names no facemods file.
fn legacy_npc_origins(rows: &[crate::merge_sources::LegacyRuntimeOriginRow]) -> HashMap<u32, (String, u32)> {
    let local = |key: &str| key.split('@').next().and_then(|hex| u32::from_str_radix(hex, 16).ok()).map(|id| id & 0x00FF_FFFF);
    rows.iter()
        .filter(|row| row.signature == "NPC_")
        .filter_map(|row| Some((local(&row.merged_form_key)?, (row.source_plugin.clone(), local(&row.source_form_key)?))))
        .collect()
}

fn fo4_body_morph_bytes(body_weight: f32) -> smallvec::SmallVec<[u8; 32]> {
    let (thin, muscular, fat) = fnv_weight_to_fo4_morphs(body_weight);
    let mut bytes = smallvec::SmallVec::new();
    bytes.extend_from_slice(&thin.to_le_bytes());
    bytes.extend_from_slice(&muscular.to_le_bytes());
    bytes.extend_from_slice(&fat.to_le_bytes());
    bytes
}

/// Gives each face-morph NPC its converted FNV hair and beard parts, or the FO4 stand-in for one that failed.
fn attach_morph_parts(
    records: &mut [Record],
    morph_parts: Vec<(usize, LegacyPartKey, Option<HairRef>)>,
    parts: &HashMap<LegacyPartKey, Option<Arc<FacePartAsset>>>,
    interner: &StringInterner,
) {
    let mut failed = HashSet::new();
    for (index, part, fo4_part) in morph_parts {
        let record = &mut records[index];
        match parts.get(&part) {
            Some(Some(asset)) => add_head_part(record, &asset.spec.plugin, asset.spec.local, interner),
            _ => {
                if failed.insert(part.clone()) {
                    let stand_in = fo4_part.as_ref().map_or("nothing".into(), |fo4| format!("{}:{}", fo4.plugin, fo4.object_id));
                    eprintln!("[convert_face] WARN: {} ({:?}) did not convert; face-morph NPCs wear {stand_in}", part.part_name, part.race_class);
                }
                if let Some(fo4_part) = fo4_part
                    && let Ok(local) = u32::from_str_radix(&fo4_part.object_id, 16)
                {
                    add_head_part(record, &fo4_part.plugin, local, interner);
                }
            }
        }
    }
}

fn add_head_part(record: &mut Record, plugin: &str, local: u32, interner: &StringInterner) {
    let pnam_sig = conv_legacy_model::ids::SubrecordSig::from_str("PNAM").expect("PNAM is 4 bytes");
    let head_part = FormKey {
        local,
        plugin: interner.intern(plugin),
    };
    if !record
        .fields
        .iter()
        .any(|entry| entry.sig == pnam_sig && entry.value == FieldValue::FormKey(head_part))
    {
        record.fields.push(FieldEntry {
            sig: pnam_sig,
            value: FieldValue::FormKey(head_part),
        });
    }
}

/// Fallout4.esm playable hair colors: (CLFM, ColorIndex = HairColor_LGrad_d row, that row's color
/// at the 150/255 column, where `legacy_parts::palette_greyscale` puts the converted hair's mean).
const FO4_HAIR_COLORS: [(u32, f32, [u8; 3]); 22] = [
    (0x000A_042C, 0.863, [44, 47, 49]),    // HairColor05Graying
    (0x000A_042D, 0.957, [88, 72, 55]),    // HairColor02LightBrown
    (0x000A_042E, 0.895, [112, 112, 107]), // HairColor04Silver
    (0x000A_042F, 0.924, [134, 113, 85]),  // HairColor03GoldenBlond
    (0x000A_0431, 0.832, [104, 70, 36]),   // HairColor06Red
    (0x000A_0439, 0.988, [118, 81, 49]),   // HairColor01LightRed
    (0x0019_EE5A, 0.8, [129, 132, 134]),   // HairColor07White
    (0x0019_EE5B, 0.769, [151, 154, 156]), // HairColor08Bleached
    (0x0019_EE5C, 0.738, [96, 97, 101]),   // HairColor09Gray
    (0x0019_EE5D, 0.707, [69, 70, 66]),    // HairColor10SteelGray
    (0x0019_EE5E, 0.675, [44, 39, 41]),    // HairColor11WarmBlack
    (0x0019_EE5F, 0.644, [60, 54, 49]),    // HairColor12CoolBrown
    (0x0019_EE60, 0.613, [33, 32, 33]),    // HairColor13JetBlack
    (0x0019_EE61, 0.582, [52, 47, 44]),    // HairColor14DarkBrown
    (0x0019_EE62, 0.55, [77, 45, 33]),     // HairColor15DeepRed
    (0x0019_EE63, 0.519, [134, 117, 88]),  // HairColor16Blond
    (0x0019_EE64, 0.488, [151, 134, 107]), // HairColor17PlatinumBlond
    (0x0019_EE65, 0.457, [52, 46, 44]),    // HairColor18DeepBrown
    (0x0019_EE66, 0.425, [107, 90, 63]),   // HairColor19DirtyBlond
    (0x0019_EE67, 0.394, [58, 45, 33]),    // HairColor20ChestnutBrown
    (0x0019_EE68, 0.363, [63, 53, 38]),    // HairColor21Brown
    (0x0019_EE69, 0.331, [77, 55, 36]),    // HairColor22Auburn
];

/// Gamebryo hair (SM3002.pso) renders diffuse x 2 x HCLR; 0.41 is the HairBun diffuse mean and 1.5 the FNV-over-FO4 light gain.
const GAMEBRYO_HAIR_TINT_GAIN: f32 = 1.2;

/// FO4 looks the diffuse luminance up in the HCLF palette row where FNV/FO3 compute diffuse x 2 x HCLR: with the converted diffuse
/// at mean 150/255, the row whose color there is closest to the source's rendered color gives the same hair color.
fn target_hair_color(source_rgb: Option<[u8; 3]>, race_class: RaceClass) -> Option<u32> {
    let Some(source) = source_rgb else { return race_class.template_hair_color() };
    let wanted = source.map(|c| f32::from(c) * GAMEBRYO_HAIR_TINT_GAIN);
    FO4_HAIR_COLORS
        .iter()
        .min_by(|(_, _, a), (_, _, b)| {
            let distance = |rgb: &[u8; 3]| (0..3).map(|i| (f32::from(rgb[i]) - wanted[i]).powi(2)).sum::<f32>();
            distance(a).total_cmp(&distance(b))
        })
        .map(|(local, ..)| *local)
}

/// HCLF ColorIndex (the HairColor_LGrad row) of every hair color `target_hair_color` emits.
fn hair_color_index(local: u32) -> Option<f32> {
    FO4_HAIR_COLORS.iter().find(|(color, ..)| *color == local).map(|(_, index, _)| *index)
}

fn set_template_hair_color(
    record: &mut Record,
    source_rgb: Option<[u8; 3]>,
    race_class: RaceClass,
    interner: &StringInterner,
) {
    if let Some(local) = target_hair_color(source_rgb, race_class) {
        set_hair_color(record, local, interner);
    }
}

fn set_hair_color(record: &mut Record, local: u32, interner: &StringInterner) {
    let hclf_sig = conv_legacy_model::ids::SubrecordSig::from_str("HCLF").expect("HCLF is 4 bytes");
    let value = FieldValue::FormKey(FormKey { local, plugin: interner.intern("Fallout4.esm") });
    match record.fields.iter_mut().find(|entry| entry.sig == hclf_sig) {
        Some(entry) => entry.value = value,
        None => record.fields.push(FieldEntry { sig: hclf_sig, value }),
    }
}

fn replace_face_fields_in_record(
    record: &mut Record,
    pnam_refs: &[(String, String)], // (plugin, object_id)
    body_weight: f32,
    source_hair_color: Option<[u8; 3]>,
    race_class: RaceClass,
    interner: &StringInterner,
) {
    const FACE_SIGS: &[&str] = &[
        "BCLF", "PNAM", "HCLF", "MSDK", "MSDV", "MRSV", "FMRI", "FMRS", "FMIN", "MWGT", "NAM7",
    ];

    record
        .fields
        .retain(|f| !FACE_SIGS.contains(&f.sig.as_str()));

    // MWGT: FO4 body morph weights.
    let mwgt_sig = conv_legacy_model::ids::SubrecordSig::from_str("MWGT").expect("MWGT is 4 bytes");
    record.fields.push(FieldEntry {
        sig: mwgt_sig,
        value: FieldValue::Bytes(fo4_body_morph_bytes(body_weight)),
    });

    // PNAM: head parts (one per head part, repeatable).
    for (plugin, object_id) in pnam_refs {
        let Ok(local) = u32::from_str_radix(object_id.trim_start_matches("0x"), 16) else {
            continue;
        };
        add_head_part(record, plugin, local, interner);
    }
    set_template_hair_color(record, source_hair_color, race_class, interner);

    // FMIN: facial morph intensity (f32 = 1.0).
    let fmin_sig = conv_legacy_model::ids::SubrecordSig::from_str("FMIN").expect("FMIN is 4 bytes");
    let fmin_bytes = smallvec::SmallVec::from_slice(&1.0f32.to_le_bytes());
    record.fields.push(FieldEntry {
        sig: fmin_sig,
        value: FieldValue::Bytes(fmin_bytes),
    });
}

#[allow(dead_code)]
struct BakeResult {
    facegeom_relpath: String,
    facetint_relpath: String,
    skin_tone: Option<[f32; 3]>,
    /// Beast head/eyes/mouth: the source FaceGeom shape names (= source HDPT EditorIDs).
    face_part_sources: [Option<String>; 3],
    /// The Fallout4.esm hair color (HCLF) the FaceGeom's palette hair was baked with.
    hair_color: Option<u32>,
    /// The tinted face's color at the neck.
    neck: Option<[f64; 3]>,
    /// The beast eyes' lashes and tear ducts, split to their own part ([`split_skyrim_eye_shape`]), in FaceGen space.
    eye_parts: Option<anim_tri::Mesh>,
}

/// FNV/FO3 NPCs keep their own FaceGen head and face parts; FO4 supplies the frame, the neck seam, the face-bone skin and the materials.
struct FaceBakeProfile {
    template: nif_core_native::model::NifFile,
    template_shape_id: usize,
    frame: HeadFrame,
    neck_seam: Vec<[f32; 3]>,
    /// The race head's vanilla `_faceBones` variant, the face shapes' skin reference.
    head_skin_reference: Option<nif_core_native::model::NifFile>,
    /// The rear head part: the FNV/FO3 head is one closed head, and its back of the neck must take
    /// the body's neck weights the rear carries, not the face edge's (they part when the neck bends).
    head_rear_reference: Option<nif_core_native::model::NifFile>,
    skin_tone_reference: Option<SkinToneReference>,
    /// The race's vanilla FaceGen head's skin offset: FaceGen space is the head bone's.
    facegen_origin: Option<[f32; 3]>,
}

/// FO4 head spec-gloss (R spec, G gloss) as a flat map: the vanilla `_s` maps average a narrow band, and their FO4 UV layout does not fit the FNV head.
const LEGACY_HEAD_SPEC: [u8; 4] = [23, 64, 0, 255];
static LEGACY_HEAD_SPEC_DDS: std::sync::LazyLock<Result<Vec<u8>, String>> = std::sync::LazyLock::new(|| {
    directxtex_native::encode_dds_from_rgba8_chain(&[(4, 4, LEGACY_HEAD_SPEC.repeat(16))], "BC5_UNORM", true, None)
});

/// Per-axis `(scale, offset)` taking FNV head-bone space to FO4 head space.
type HeadFrame = [[f32; 2]; 3];

/// Least-squares per-axis fit over corresponding points. FNV hair and beards are authored around the FNV head,
/// whose origin sits lower than FO4's, so they must ride it.
fn fit_head_frame(source: &[[f32; 3]], target: &[[f32; 3]]) -> HeadFrame {
    let n = source.len().min(target.len()) as f64;
    std::array::from_fn(|axis| {
        let (mut sx, mut sy, mut sxx, mut sxy) = (0.0f64, 0.0f64, 0.0f64, 0.0f64);
        for (s, t) in source.iter().zip(target) {
            let (x, y) = (s[axis] as f64, t[axis] as f64);
            sx += x;
            sy += y;
            sxx += x * x;
            sxy += x * y;
        }
        let variance = n * sxx - sx * sx;
        let scale = if n > 1.0 && variance.abs() > f64::EPSILON { (n * sxy - sx * sy) / variance } else { 1.0 };
        [scale as f32, ((sy - scale * sx) / n.max(1.0)) as f32]
    })
}

/// A TES4 head set on FO4's by the fronts of the eyeballs, translation only: both are head-bone-space heads in the
/// same units, and the eyes are what FO4's lids, brows and face bones sit around.
fn eye_aligned_head_frame(source_eyes: &[[f32; 3]], target_eyes: &[[f32; 3]]) -> Option<HeadFrame> {
    let (source, target) = (eye_front_midpoint(source_eyes)?, eye_front_midpoint(target_eyes)?);
    Some(std::array::from_fn(|axis| [1.0, target[axis] - source[axis]]))
}

/// Midway between the fronts of the two eyeballs (each eye's x/z box centre and its most forward y): the lids wrap
/// the front of the eye, so a head set there keeps FO4's lids off its brow and out of its eyeballs.
fn eye_front_midpoint(eyes: &[[f32; 3]]) -> Option<[f32; 3]> {
    let front = |side: f32| {
        let (low, high) = eyes.iter().filter(|point| point[0] * side > 0.0).fold(
            ([f32::INFINITY; 3], [f32::NEG_INFINITY; 3]),
            |(low, high), point| ([0, 1, 2].map(|axis| low[axis].min(point[axis])), [0, 1, 2].map(|axis| high[axis].max(point[axis]))),
        );
        (low[0] <= high[0]).then(|| [(low[0] + high[0]) / 2.0, high[1], (low[2] + high[2]) / 2.0])
    };
    let (left, right) = (front(1.0)?, front(-1.0)?);
    Some([0, 1, 2].map(|axis| (left[axis] + right[axis]) / 2.0))
}

fn apply_head_frame(frame: &HeadFrame, vertex: [f32; 3]) -> [f32; 3] {
    std::array::from_fn(|axis| vertex[axis] * frame[axis][0] + frame[axis][1])
}

struct SkinToneReference {
    border_uvs: Vec<[f32; 2]>,
    template_border: [f64; 3],
    template_qnam: [f32; 3],
}

/// Template NPCs' QNAM, read from Fallout4.esm; their CK FaceGeoms bake the same value into the rear head's Skin Tint Color.
fn template_qnam(race_class: RaceClass) -> Option<[f32; 3]> {
    match race_class {
        RaceClass::HumanMale | RaceClass::ChildMale | RaceClass::ChildFemale => Some([0.968_627_5, 0.937_255, 0.933_333_4]),
        RaceClass::HumanFemale => Some([0.913_725_6, 0.854_902, 0.847_058_9]),
        _ => None,
    }
}

fn template_skin_tone_reference(
    target_extracted: &Path,
    race_class: RaceClass,
    template: &nif_core_native::model::NifFile,
    head_shape: usize,
) -> Option<SkinToneReference> {
    let template_qnam = template_qnam(race_class)?;
    let form_id = race_class.template_facegeom_form_id()?.to_ascii_lowercase();
    let tint = target_extracted
        .join("textures/actors/character/facecustomization/fallout4.esm")
        .join(format!("{form_id}_d.dds"));
    let border_uvs = head_border_uvs(template, head_shape);
    let template_border = border_mean(&tint, &border_uvs)?;
    Some(SkinToneReference { border_uvs, template_border, template_qnam })
}

/// UVs of the face mesh's open-edge vertices, where it meets the rear head and the neck.
fn head_border_uvs(nif: &nif_core_native::model::NifFile, shape: usize) -> Vec<[f32; 2]> {
    use nif_core_native::model::NifValue;
    let block = &nif.blocks[shape];
    let mut edges = HashMap::<(usize, usize), u32>::new();
    if let Some(NifValue::Array(triangles)) = block.get_field("Triangles") {
        for triangle in triangles {
            let NifValue::Struct(fields) = triangle else { continue };
            let [a, b, c] = ["v1", "v2", "v3"].map(|key| fields.get(key).map_or(0, |v| v.as_i64() as usize));
            for (p, q) in [(a, b), (b, c), (c, a)] {
                *edges.entry((p.min(q), p.max(q))).or_default() += 1;
            }
        }
    }
    let border = edges.into_iter().filter(|(_, n)| *n == 1).flat_map(|((p, q), _)| [p, q]).collect::<HashSet<_>>();
    let Some(NifValue::Array(vertices)) = block.get_field("Vertex Data") else { return Vec::new() };
    border
        .into_iter()
        .filter_map(|index| match vertices.get(index)? {
            NifValue::Struct(fields) => match fields.get("UV")? {
                NifValue::Struct(uv) => match (uv.get("u")?, uv.get("v")?) {
                    (NifValue::Float(u), NifValue::Float(v)) => Some([*u as f32, *v as f32]),
                    _ => None,
                },
                _ => None,
            },
            _ => None,
        })
        .collect()
}

fn border_mean(path: &Path, uvs: &[[f32; 2]]) -> Option<[f64; 3]> {
    let image = directxtex_native::read_dds_rgba_image(path).ok()?;
    rgba_border_mean(&image.rgba, image.width, image.height, uvs)
}

/// Mean color in a 9x9 texel window around each UV.
fn rgba_border_mean(rgba: &[u8], width: u32, height: u32, uvs: &[[f32; 2]]) -> Option<[f64; 3]> {
    let (width, height) = (i64::from(width), i64::from(height));
    let (mut sum, mut count) = ([0.0f64; 3], 0usize);
    for uv in uvs {
        let x = ((uv[0].rem_euclid(1.0)) * width as f32) as i64;
        let y = ((uv[1].rem_euclid(1.0)) * height as f32) as i64;
        for py in (y - 4).max(0)..(y + 5).min(height) {
            for px in (x - 4).max(0)..(x + 5).min(width) {
                let at = ((py * width + px) * 4) as usize;
                for c in 0..3 {
                    sum[c] += rgba[at + c] as f64;
                }
                count += 1;
            }
        }
    }
    (count > 0).then(|| sum.map(|value| value / count as f64))
}

/// QNAM skin tone. The body, hands and rear head (Skin Tint shader) take their color from it, so it must meet our baked face where the face mesh ends:
/// the template's QNAM scaled by our tint over the template's CK tint along that border.
fn facetint_skin_tone(facetint: &Path, reference: &SkinToneReference) -> Option<[f32; 3]> {
    let ours = border_mean(facetint, &reference.border_uvs)?;
    Some(std::array::from_fn(|c| {
        let ratio = if reference.template_border[c] > 1.0 { (ours[c] / reference.template_border[c]) as f32 } else { 1.0 };
        (reference.template_qnam[c] * ratio).clamp(0.3, 1.0)
    }))
}

/// Whole-texture means (gamma 0-255) of the `basemalebody_d.dds` and `femalebody_d.dds` textures converted humans render with (RNAM is FO4's HumanRace).
pub(crate) const FO4_MALE_BODY_MEAN: [f64; 3] = [97.0, 76.0, 61.0];
pub(crate) const FO4_FEMALE_BODY_MEAN: [f64; 3] = [104.0, 85.0, 68.0];
/// The same for `humanchildren/childmalebody_d.dds` and `childfemalebody_d.dds`.
const FO4_CHILD_MALE_BODY_MEAN: [f64; 3] = [100.0, 77.0, 57.0];
const FO4_CHILD_FEMALE_BODY_MEAN: [f64; 3] = [101.0, 79.0, 60.0];

fn fo4_body_diffuse_mean(race_class: RaceClass) -> Option<[f64; 3]> {
    match race_class {
        RaceClass::HumanMale => Some(FO4_MALE_BODY_MEAN),
        RaceClass::HumanFemale => Some(FO4_FEMALE_BODY_MEAN),
        RaceClass::ChildMale => Some(FO4_CHILD_MALE_BODY_MEAN),
        RaceClass::ChildFemale => Some(FO4_CHILD_FEMALE_BODY_MEAN),
        _ => None,
    }
}

/// The tint that makes the Skin Tint shader's soft light turn `body` into `target` (0-255, gamma encoded; inverse of the engine's blend). `target` is the
/// FaceGen `_d` neck bytes as they are: QNAM reaches the shader unchanged, so gamma-converting the neck first would whiten the body against its face.
fn soft_light_tint_matching(body: [f64; 3], target: [f64; 3]) -> [f32; 3] {
    std::array::from_fn(|channel| {
        let (b, f) = ((body[channel] / 255.0).clamp(1e-3, 1.0 - 1e-3), target[channel] / 255.0);
        let tint = if f <= b {
            (f - b * b) / (2.0 * b * (1.0 - b))
        } else {
            (f - 2.0 * b + b.sqrt()) / (2.0 * (b.sqrt() - b))
        };
        tint.clamp(0.0, 1.0) as f32
    })
}

/// HumanRace's and HumanChildRace's "Skin tone" tint template index (TTGP group, mask TintMasks\SkinTone.dds) per sex.
fn skin_tone_tint_index(race_class: RaceClass) -> Option<u16> {
    match race_class {
        RaceClass::HumanMale => Some(1156),
        RaceClass::HumanFemale => Some(1168),
        RaceClass::ChildMale => Some(1214),
        RaceClass::ChildFemale => Some(1225),
        _ => None,
    }
}

/// QNAM only reaches precalc (Fallout4.esm/DLC) NPCs. A runtime-built NPC takes its body and rear-head Skin Tint color and the face composite's skin layer
/// from its Skin tone TETI entry (`TESNPC::CalculateBodyTintColor`); without one the body is flat 0x808080 and the face has no skin layer.
fn set_skin_tone(record: &mut Record, tone: [f32; 3], race_class: RaceClass) {
    let sig = |name: &str| conv_legacy_model::ids::SubrecordSig::from_str(name).expect("4-byte signature");
    let qnam = sig("QNAM");
    let at = record
        .fields
        .iter()
        .position(|entry| entry.sig == qnam || ["MSDK", "MSDV", "TETI", "TEND", "MRSV", "FMRI", "FMRS", "FMIN"].contains(&entry.sig.as_str()))
        .unwrap_or(record.fields.len());
    record.fields.retain(|entry| entry.sig != qnam);
    let mut bytes = smallvec::SmallVec::new();
    for channel in [tone[0], tone[1], tone[2], 1.0] {
        bytes.extend_from_slice(&channel.to_le_bytes());
    }
    record.fields.insert(at.min(record.fields.len()), FieldEntry { sig: qnam, value: FieldValue::Bytes(bytes) });

    let Some(index) = skin_tone_tint_index(race_class) else { return };
    // TETI: data type u16 (1 ValueColor) + template index u16.
    let mut teti = smallvec::SmallVec::new();
    teti.extend_from_slice(&1u16.to_le_bytes());
    teti.extend_from_slice(&index.to_le_bytes());
    let mut fields = Vec::with_capacity(record.fields.len() + 2);
    let mut drop_tend = false;
    for entry in std::mem::take(&mut record.fields) {
        if entry.sig.as_str() == "TETI" && matches!(&entry.value, FieldValue::Bytes(b) if b.len() == 4 && b[2..] == index.to_le_bytes()) {
            drop_tend = true;
            continue;
        }
        if std::mem::take(&mut drop_tend) && entry.sig.as_str() == "TEND" {
            continue;
        }
        fields.push(entry);
    }
    record.fields = fields.into();
    // TEND: value u8, color RGB + pad u8, template color index i16 (-1: free color).
    let rgb = tone.map(|c| (c.clamp(0.0, 1.0) * 255.0).round() as u8);
    let mut tend = smallvec::SmallVec::new();
    tend.extend_from_slice(&[100, rgb[0], rgb[1], rgb[2], 0]);
    tend.extend_from_slice(&(-1i16).to_le_bytes());
    let at = record
        .fields
        .iter()
        .position(|entry| ["TETI", "TEND", "MRSV", "FMRI", "FMRS", "FMIN"].contains(&entry.sig.as_str()))
        .unwrap_or(record.fields.len());
    record.fields.insert(at, FieldEntry { sig: sig("TETI"), value: FieldValue::Bytes(teti) });
    record.fields.insert(at + 1, FieldEntry { sig: sig("TEND"), value: FieldValue::Bytes(tend) });
}

type HeadMesh = (Vec<[f32; 3]>, Vec<[usize; 3]>);

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    std::array::from_fn(|i| a[i] - b[i])
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn length(a: [f32; 3]) -> f32 {
    dot(a, a).sqrt()
}

fn unit(a: [f32; 3]) -> Option<[f32; 3]> {
    let l = length(a);
    (l > 1e-9).then(|| a.map(|c| c / l))
}

struct SkyrimFaceBakeProfile {
    race_class: RaceClass,
    template: nif_core_native::model::NifFile,
    head_skin_reference: Option<nif_core_native::model::NifFile>,
    /// `legacy_parts::PALETTE_HAIR_REFERENCES` and their shapes.
    palette_references: Vec<(nif_core_native::model::NifFile, usize)>,
    neck_seam: Vec<[f32; 3]>,
}

struct FacePartAsset {
    spec: HeadPartSpec,
    nif: nif_core_native::model::NifFile,
    shape_ids: Vec<usize>,
    skin_reference: Option<nif_core_native::model::NifFile>,
    /// A legacy hair's extra part (the Hat cut): baked into the FaceGeom with it, listed by its HNAM, not by the NPC.
    extra: Option<Arc<FacePartAsset>>,
}

struct PartTask {
    cache_key: LegacyPartKey,
    /// Not the NPC's first part of its type: the record becomes Misc (`retype_as_misc`).
    repeat_type: bool,
    part: Record,
    key: FormKey,
    hat_key: Option<FormKey>,
    race_class: RaceClass,
    reference: HeadPartSpec,
    head_frame: Option<HeadFrame>,
    /// Face-morph NPCs' unmorphed parts: the fit onto FO4's runtime head.
    scalp: Option<Arc<legacy_parts::ScalpFit>>,
    /// Face-morph NPCs' unmorphed beards: their place and tris on FO4's runtime head.
    face: Option<Arc<FaceFit>>,
    /// Vanilla head parts the converted part carries as extra parts (a face-morph hair's FO4 hairlines).
    extra_parts: Vec<FormKey>,
    morph: Option<Vec<f32>>,
    /// The NPC's source head tri; one per race class and head profile, as the cache key assumes.
    head_tri: Option<PathBuf>,
    eid: String,
}

/// The FaceGen tri next to a legacy source model (`<model>.tri`), from the first source root that ships one.
fn legacy_source_tri(roots: &[&Path], model: &str) -> Option<PathBuf> {
    let relative = legacy_model_relative(model);
    roots.iter().map(|root| root.join("Meshes").join(&relative).with_extension("tri")).find(|path| source_vfs::is_file(&path))
}

fn legacy_model_relative(model: &str) -> String {
    let relative = model.replace('\\', "/");
    relative.strip_prefix("Meshes/").or_else(|| relative.strip_prefix("meshes/")).unwrap_or(&relative).to_string()
}

/// The whole model path as a tri name stem: the face-part tri memo keys on it, not on the geometry, so two heads both named `head.nif` must not share one.
fn tri_stem(model: &str) -> String {
    let relative = legacy_model_relative(model).to_ascii_lowercase();
    let relative = relative.rsplit_once('.').map_or(relative.as_str(), |(stem, _)| stem);
    relative.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect()
}

struct FaceBakeJob {
    target_record: Record,
    coefficients: Vec<f32>,
    race_class: RaceClass,
    body_weight: f32,
    source_hair_color: Option<[u8; 3]>,
    source_head_profile: SourceHeadProfile,
    hair_ref_source: Option<HairRef>,
    pnam_refs_target: Vec<(String, String)>,
    formid_hex: String,
    source_formid_hex: String,
    source_plugin_name: String,
    source_race: Option<u32>,
    /// The source NPC as a converter-key FormKey: its runtime face parts' ids key on it.
    source_npc: String,
    source_head_diffuse: Option<PathBuf>,
    /// FNV ENAM eye texture (under `textures/`).
    eye_texture: Option<String>,
    face_models: Vec<legacy_parts::FaceModel>,
    eid: String,
}

struct SkyrimFaceBakeJob {
    target_record: Record,
    source_facegeom: PathBuf,
    source_face_kind: SkyrimHumanoidFaceKind,
    race_class: RaceClass,
    body_weight: f32,
    source_hair_color: Option<[u8; 3]>,
    pnam_refs_target: Vec<(String, String)>,
    /// Wears FO4's human body (no race skin of its own): it takes its color from the Skin tone, and the head its neck.
    human_body: bool,
    /// Per-NPC face/eyes/mouth head parts plus the translated source parts that replace the vanilla human parts once the FaceGeom bakes.
    beast_face: Option<BeastFaceParts>,
    formid_hex: String,
    /// The source NPC as a converter-key FormKey: its beast face parts' ids key on it.
    source_npc: String,
    eid: String,
}

/// FO4 only loads precomputed FaceGeom for NPCs owned by Fallout4.esm, DLC or CC masters (`BSFaceGenManager::CheckNPCUsesPreCalcFace`); every other NPC's head is built at
/// runtime from its HDPT models (the first BSTriShape under each root), so a beast head needs head parts of its own whose models are its converted face shapes.
#[derive(Clone)]
struct BeastFaceParts {
    /// Face, Eyes, Teeth EditorIDs (also the FaceGeom shape names).
    eids: [String; 3],
    source_part_refs: Vec<(String, String)>,
    /// The kept source parts the face moves: facial hair, scars and brows.
    driven_parts: Vec<FormKey>,
}

const BEAST_FACE_PART_TYPES: [u64; 3] = [1, 2, 8];
const BEAST_FACE_PART_SUFFIXES: [&str; 3] = ["Head", "Eyes", "Mouth"];

fn beast_face_part_eids(npc_eid: &str, formid_hex: &str) -> [String; 3] {
    let stem = if npc_eid.is_empty() { formid_hex } else { npc_eid };
    BEAST_FACE_PART_SUFFIXES.map(|suffix| format!("{stem}Face{suffix}"))
}

/// `Actors/Character/FaceParts/<plugin>/<id>_<Head|Eyes|Mouth>.nif` under `meshes/`.
fn beast_face_part_relpath(output_plugin_name: &str, formid_hex: &str, slot: usize) -> String {
    format!(
        "Actors/Character/FaceParts/{output_plugin_name}/{formid_hex}_{}.nif",
        BEAST_FACE_PART_SUFFIXES[slot]
    )
}

fn beast_eye_parts_eid(eyes_eid: &str) -> String {
    format!("{eyes_eid}Parts")
}

fn beast_eye_parts_relpath(output_plugin_name: &str, formid_hex: &str) -> String {
    format!("Actors/Character/FaceParts/{output_plugin_name}/{formid_hex}_EyeParts.nif")
}

/// The pupil's U in every Skyrim eye texture (human, elf and orc atlases, Khajiit and Argonian irises alike). A mirrored eyeball turns
/// about it, so its pupil stays where Skyrim set it, the mirror image of the other eye's; any other pivot shifts one iris sideways at rest.
const SKYRIM_EYE_PUPIL_U: f64 = 0.49;

/// FO4 moves the eyes by scrolling the Eyes part's UVs (`EyeTrackingService`), where Skyrim turns the eyeballs. Skyrim's eye shape also
/// holds the lash cards and tear ducts, whose texture would slide with it, and one eyeball's U runs mirrored, which would send that iris
/// the other way. Gives every eyeball FO4's U direction (U falling with +x, as both of FO4's) and moves the rest to a copy of the shape
/// named `extras_name`, under `face_node`; returns that copy. An eyeball is a component whose normals all face away from its centre.
fn split_skyrim_eye_shape(
    nif: &mut nif_core_native::model::NifFile,
    eyes: usize,
    face_node: usize,
    extras_name: &str,
) -> Result<Option<usize>, ConversionError> {
    use nif_core_native::model::NifValue;
    let Some(NifValue::Array(vertices)) = nif.blocks[eyes].get_field("Vertex Data") else { return Ok(None) };
    let attribute = |vertex: &NifValue, key: &str| match vertex {
        NifValue::Struct(fields) => fields.get(key).and_then(nif_vec3),
        _ => None,
    };
    let positions: Vec<[f32; 3]> = vertices.iter().map(|vertex| attribute(vertex, "Vertex").unwrap_or([0.0; 3])).collect();
    let normals: Vec<[f32; 3]> = vertices.iter().map(|vertex| attribute(vertex, "Normal").unwrap_or([0.0; 3])).collect();
    let triangles = nif_triangles(nif.blocks[eyes].get_field("Triangles"));
    let component = mesh_components(positions.len(), &triangles);
    let count = component.iter().copied().max().map_or(0, |last| last + 1);
    let mut members = vec![Vec::new(); count];
    for (vertex, &id) in component.iter().enumerate() {
        members[id].push(vertex);
    }
    let eyeball: Vec<bool> = members
        .iter()
        .map(|vertices| {
            let centre = vertices.iter().fold([0.0f32; 3], |sum, &v| std::array::from_fn(|i| sum[i] + positions[v][i] / vertices.len() as f32));
            let outward = vertices
                .iter()
                .filter(|&&v| {
                    let radial = sub(positions[v], centre);
                    dot(normals[v], radial) > 0.5 * dot(radial, radial).sqrt()
                })
                .count();
            !vertices.is_empty() && outward * 10 >= vertices.len() * 9
        })
        .collect();
    if !eyeball.contains(&true) {
        return Ok(None);
    }

    if let Some(NifValue::Array(vertices)) = nif.blocks[eyes].get_field_mut("Vertex Data") {
        let uv = |vertex: &NifValue| match vertex {
            NifValue::Struct(fields) => match fields.get("UV") {
                Some(NifValue::Struct(uv)) => match uv.get("u") {
                    Some(NifValue::Float(u)) => Some(*u),
                    _ => None,
                },
                _ => None,
            },
            _ => None,
        };
        for members in members.iter().zip(&eyeball).filter_map(|(members, &is_eyeball)| is_eyeball.then_some(members)) {
            let samples: Vec<(f64, f64)> = members.iter().filter_map(|&v| Some((f64::from(positions[v][0]), uv(&vertices[v])?))).collect();
            let n = samples.len() as f64;
            let (mean_x, mean_u) = samples.iter().fold((0.0, 0.0), |(x, u), s| (x + s.0 / n, u + s.1 / n));
            let slope = samples.iter().map(|(x, u)| (x - mean_x) * (u - mean_u)).sum::<f64>();
            if slope <= 0.0 {
                continue;
            }
            for &v in members {
                if let NifValue::Struct(fields) = &mut vertices[v]
                    && let Some(NifValue::Struct(uv)) = fields.get_mut("UV")
                    && let Some(NifValue::Float(u)) = uv.get_mut("u")
                {
                    *u = 2.0 * SKYRIM_EYE_PUPIL_U - *u;
                }
            }
        }
    }

    if eyeball.iter().all(|&is_eyeball| is_eyeball) {
        return Ok(None);
    }
    let source = nif.clone();
    let extras = append_face_part_shape(nif, &source, eyes, face_node, extras_name)?;
    let keep_eyeballs: Vec<bool> = triangles.iter().map(|triangle| eyeball[component[triangle[0]]]).collect();
    keep_shape_triangles(&mut nif.blocks[eyes], &keep_eyeballs);
    keep_shape_triangles(&mut nif.blocks[extras], &keep_eyeballs.iter().map(|keep| !keep).collect::<Vec<_>>());
    Ok(Some(extras))
}

/// Each vertex's connected component (triangles sharing a vertex index), numbered from 0 in first-vertex order.
fn mesh_components(vertex_count: usize, triangles: &[[usize; 3]]) -> Vec<usize> {
    fn root(parent: &mut [usize], mut v: usize) -> usize {
        while parent[v] != v {
            parent[v] = parent[parent[v]];
            v = parent[v];
        }
        v
    }
    let mut parent: Vec<usize> = (0..vertex_count).collect();
    for triangle in triangles {
        for &other in &triangle[1..] {
            let (a, b) = (root(&mut parent, triangle[0]), root(&mut parent, other));
            parent[b] = a;
        }
    }
    let mut ids = HashMap::new();
    (0..vertex_count)
        .map(|v| {
            let r = root(&mut parent, v);
            let next = ids.len();
            *ids.entry(r).or_insert(next)
        })
        .collect()
}

/// Keeps the triangles `keep` marks and the vertices they use, renumbered in order, as one segment.
fn keep_shape_triangles(shape: &mut nif_core_native::model::NifBlock, keep: &[bool]) {
    use nif_core_native::model::NifValue;
    use nif_core_native::operations::access::triangle_value;
    let triangles: Vec<[usize; 3]> = nif_triangles(shape.get_field("Triangles"))
        .into_iter()
        .zip(keep)
        .filter_map(|(triangle, &keep)| keep.then_some(triangle))
        .collect();
    let Some(NifValue::Array(vertices)) = shape.get_field("Vertex Data") else { return };
    let mut remap = vec![None; vertices.len()];
    let mut kept = Vec::new();
    for &v in triangles.iter().flatten() {
        if remap[v].is_none() {
            remap[v] = Some(kept.len());
            kept.push(vertices[v].clone());
        }
    }
    let triangles: Vec<NifValue> = triangles
        .iter()
        .map(|triangle| triangle_value(triangle.map(|v| remap[v].unwrap_or(0) as i64)))
        .collect();
    let count = triangles.len() as u64;
    shape.set_field("Num Vertices", NifValue::UInt(kept.len() as u64));
    shape.set_field("Vertex Data", NifValue::Array(kept));
    shape.set_field("Num Triangles", NifValue::UInt(count));
    shape.set_field("Triangles", NifValue::Array(triangles));
    if shape.type_name == "BSSubIndexTriShape" {
        shape.set_field("Num Primitives", NifValue::UInt(count));
        shape.set_field("Num Segments", NifValue::UInt(1));
        shape.set_field("Total Segments", NifValue::UInt(1));
        shape.set_field(
            "Segment",
            NifValue::Array(vec![nif_core_native::operations::access::structure([
                ("Start Index", NifValue::UInt(0)),
                ("Num Primitives", NifValue::UInt(count)),
                ("Parent Array Index", NifValue::UInt(0xFFFF_FFFF)),
                ("Num Sub Segments", NifValue::UInt(0)),
                ("Sub Segment", NifValue::Array(Vec::new())),
            ])]),
        );
    }
}

fn beast_face_part_record(
    key: FormKey,
    eid: &str,
    model: &str,
    kind: u64,
    female: bool,
    interner: &StringInterner,
) -> Record {
    let mut record = Record::new(SigCode(*b"HDPT"), key);
    record.eid = Some(interner.intern(eid));
    record.fields = vec![
        FieldEntry { sig: conv_legacy_model::ids::SubrecordSig(*b"EDID"), value: FieldValue::String(interner.intern(eid)) },
        FieldEntry {
            sig: conv_legacy_model::ids::SubrecordSig(*b"MODL"),
            value: FieldValue::String(interner.intern(&model.replace('/', "\\"))),
        },
        // HDPT DATA: 2 Male, 4 Female.
        FieldEntry { sig: conv_legacy_model::ids::SubrecordSig(*b"DATA"), value: FieldValue::Uint(if female { 4 } else { 2 }) },
        FieldEntry { sig: conv_legacy_model::ids::SubrecordSig(*b"PNAM"), value: FieldValue::Uint(kind) },
    ]
    .into();
    record
}

#[derive(Clone, Copy, PartialEq)]
enum BeastPartKind {
    Head,
    /// An eye shape whose lashes and tear ducts were split off, and those extras.
    Eyeball,
    EyeExtras,
    /// Keeps the material its shape was converted with.
    AsConverted,
}

/// One face shape as a runtime head-part model: the shape directly under the root next to the bone nodes, skinned against the root.
/// The head drops the FaceGen shader type: on a runtime head `PrepareHeadPartForShaders` would swap in the race's default (human)
/// face texture set, while a default lighting shader keeps the baked Skyrim diffuse.
fn write_beast_face_part_nif(
    assembled: &nif_core_native::model::NifFile,
    shape: usize,
    kind: BeastPartKind,
    out: &Path,
) -> Result<(), ConversionError> {
    let mut part = beast_face_part_nif(assembled, shape, kind == BeastPartKind::Head)?;
    if let Some(parent) = out.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| ConversionError::context(format!("create {}: {error}", parent.display()), error))?;
    }
    match kind {
        BeastPartKind::Head => write_beast_head_material(&mut part, out)?,
        BeastPartKind::Eyeball | BeastPartKind::EyeExtras => write_split_eye_material(&mut part, kind == BeastPartKind::Eyeball, out)?,
        BeastPartKind::AsConverted => {}
    }
    part.save(Some(out.to_path_buf()))
        .map_err(|error| ConversionError::context(format!("write {}: {error}", out.display()), error))
}

/// The inline head shader as a BGSM next to the part (`Materials/<path under Meshes>.bgsm`): every beast part that renders carries one,
/// and the inline head without one was never drawn.
fn write_beast_head_material(part: &mut nif_core_native::model::NifFile, out: &Path) -> Result<(), ConversionError> {
    use materials_native::bgsm;
    use nif_core_native::model::NifValue;
    let Some(shape) = part.blocks.iter().position(|block| block.get_field("Shader Property").is_some()) else {
        return Ok(());
    };
    let Some(NifValue::Ref(shader)) = part.blocks[shape].get_field("Shader Property").cloned() else { return Ok(()) };
    let textures = match shape_texture_set(part, shape).and_then(|set| part.blocks[set].get_field("Textures")) {
        Some(NifValue::Array(textures)) => textures
            .iter()
            .map(|texture| match texture {
                NifValue::String(path) => path.trim_end_matches('\0').to_string(),
                _ => String::new(),
            })
            .collect::<Vec<_>>(),
        _ => Vec::new(),
    };
    // BGSM paths are relative to Textures\; Skyrim slots carry that root, which would resolve as Textures\textures\.
    let slot = |index: usize| {
        let path = textures.get(index).map(String::as_str).unwrap_or_default();
        match path.get(..9) {
            Some(root) if root.eq_ignore_ascii_case("textures\\") || root.eq_ignore_ascii_case("textures/") => path[9..].to_string(),
            _ => path.to_string(),
        }
    };
    let shader_block = &part.blocks[shader as usize];
    let float = |field: &str, default: f32| match shader_block.get_field(field) {
        Some(NifValue::Float(value)) => *value as f32,
        _ => default,
    };
    let material = bgsm::BgsmData {
        header: materials_native::base::BaseHeader {
            signature: bgsm::BGSM_SIGNATURE,
            version: 2,
            tile_u: true,
            tile_v: true,
            u_scale: 1.0,
            v_scale: 1.0,
            alpha: 1.0,
            alpha_blend_mode1: 6,
            alpha_blend_mode2: 7,
            alpha_test_ref: 128,
            zbuffer_write: true,
            zbuffer_test: true,
            env_mapping: Some(false),
            env_mapping_mask_scale: Some(1.0),
            depth_bias: Some(false),
            mask_writes: Some(0),
            ..Default::default()
        },
        DiffuseTexture: slot(0),
        NormalTexture: slot(1),
        SmoothSpecTexture: slot(7),
        SpecularEnabled: true,
        SpecularColor: match shader_block.get_field("Specular Color") {
            Some(NifValue::Color3(color)) => *color,
            Some(NifValue::Struct(color)) => ["r", "g", "b"].map(|channel| match color.get(channel) {
                Some(NifValue::Float(value)) => *value as f32,
                _ => 1.0,
            }),
            _ => [1.0; 3],
        },
        SpecularMult: float("Specular Strength", 1.0),
        Smoothness: float("Smoothness", 1.0),
        FresnelPower: 5.0,
        WetnessControlSpecScale: -1.0,
        WetnessControlSpecPowerScale: -1.0,
        WetnessControlSpecMinvar: -1.0,
        WetnessControlEnvMapScale: Some(-1.0),
        WetnessControlFresnelPower: -1.0,
        WetnessControlMetalness: -1.0,
        EmittanceMult: 1.0,
        ModelSpaceNormals: true,
        CastShadows: true,
        GrayscaleToPaletteScale: 1.0,
        BackLighting: Some(false),
        BackLightPower: Some(0.0),
        ..Default::default()
    };
    write_part_material(part, shader as usize, out, &material)
}

/// Writes `material` to `Materials/<path of out under Meshes>.bgsm` and names it on the shader.
fn write_part_material(
    part: &mut nif_core_native::model::NifFile,
    shader: usize,
    out: &Path,
    material: &materials_native::bgsm::BgsmData,
) -> Result<(), ConversionError> {
    use nif_core_native::model::NifValue;
    let Some(meshes) = out.ancestors().find(|dir| dir.file_name().is_some_and(|name| name.eq_ignore_ascii_case("Meshes"))) else {
        return Ok(());
    };
    let relative = out.strip_prefix(meshes).map_err(ConversionError::external)?.with_extension("bgsm");
    let material_path = meshes.with_file_name("Materials").join(&relative);
    if let Some(parent) = material_path.parent() {
        std::fs::create_dir_all(parent).map_err(ConversionError::external)?;
    }
    std::fs::write(&material_path, materials_native::bgsm::write(material))
        .map_err(|error| ConversionError::context(format!("write {}: {error}", material_path.display()), error))?;
    let name = format!("Materials\\{}", relative.to_string_lossy().replace('/', "\\"));
    part.blocks[shader].set_field("Name", NifValue::String(name));
    Ok(())
}

/// The whole Skyrim eye shape shares one alpha-tested BGSM, which cuts the soft lashes and lid shadows down to black scraps and leaves the
/// lid's inner edge bare round the eye. Once split, the eyeball draws opaque and the rest blends as a decal, as FO4's Eyes and EyeLashes do.
fn write_split_eye_material(part: &mut nif_core_native::model::NifFile, is_eyeball: bool, out: &Path) -> Result<(), ConversionError> {
    use nif_core_native::model::NifValue;
    let linked = |block: &nif_core_native::model::NifBlock, field: &str| match block.get_field(field) {
        Some(NifValue::Ref(id)) if *id >= 0 => Some(*id as usize),
        _ => None,
    };
    let Some((shader, alpha)) = part.blocks.iter().find_map(|block| Some((linked(block, "Shader Property")?, linked(block, "Alpha Property")))) else {
        return Ok(());
    };
    let Some(data_root) = out.ancestors().find(|dir| dir.file_name().is_some_and(|name| name.eq_ignore_ascii_case("Meshes"))).and_then(Path::parent) else {
        return Ok(());
    };
    let Some(NifValue::String(name)) = part.blocks[shader].get_field("Name") else { return Ok(()) };
    let Some(mut material) = std::fs::read(data_root.join(name.trim_end_matches('\0').replace('\\', "/")))
        .ok()
        .and_then(|bytes| materials_native::bgsm::parse(&bytes).ok())
    else {
        return Ok(());
    };
    material.header.alpha_test = false;
    let alpha_flags = if is_eyeball {
        0
    } else {
        material.header.alpha_blend_mode0 = 1;
        material.header.alpha_blend_mode1 = 6;
        material.header.alpha_blend_mode2 = 7;
        material.header.decal = true;
        material.CastShadows = false;
        material.SpecularMult = 0.0;
        // FO4 draws a blended lit shape only as a decal.
        const DECAL: u64 = 1 << 26 | 1 << 27;
        let flags = part.blocks[shader].get_field("Shader Flags 1").map_or(0, |value| value.as_i64() as u64);
        part.blocks[shader].set_field("Shader Flags 1", NifValue::UInt(flags | DECAL));
        4333
    };
    if let Some(alpha) = alpha {
        part.blocks[alpha].set_field("Flags", NifValue::UInt(alpha_flags));
    }
    write_part_material(part, shader, out, &material)
}

fn beast_face_part_nif(
    assembled: &nif_core_native::model::NifFile,
    shape: usize,
    is_head: bool,
) -> Result<nif_core_native::model::NifFile, ConversionError> {
    use nif_core_native::model::NifValue;
    let mut part = assembled.clone();
    let face_node = find_face_node(&part)
        .ok_or_else(|| ConversionError::InvalidData("FaceGeom has no BSFaceGenNiNodeSkinned node".to_string()))?;
    let others = match part.blocks[face_node].get_field("Children") {
        Some(NifValue::Array(children)) => children
            .iter()
            .filter_map(|child| match child {
                NifValue::Ref(id) if *id >= 0 && *id as usize != shape => Some(*id as usize),
                _ => None,
            })
            .collect::<Vec<_>>(),
        _ => Vec::new(),
    };
    let root = 0;
    let mut root_children = match part.blocks[root].get_field("Children") {
        Some(NifValue::Array(children)) => children
            .iter()
            .filter(|child| !matches!(child, NifValue::Ref(id) if *id as usize == face_node))
            .cloned()
            .collect::<Vec<_>>(),
        _ => Vec::new(),
    };
    root_children.push(NifValue::Ref(shape as i32));
    part.blocks[root].set_field("Num Children", NifValue::UInt(root_children.len() as u64));
    part.blocks[root].set_field("Children", NifValue::Array(root_children));
    part.blocks[face_node].set_field("Num Children", NifValue::UInt(0));
    part.blocks[face_node].set_field("Children", NifValue::Array(Vec::new()));
    if let Some(NifValue::Ref(skin)) = part.blocks[shape].get_field("Skin").cloned()
        && skin >= 0
    {
        part.blocks[skin as usize].set_field("Skeleton Root", NifValue::Ref(root as i32));
    }
    let mut remove = shape_owned_blocks(&part, others);
    if is_head {
        // The default-type head must land on the skinned model-space-normal technique (T|Sk|Msn, as the converted body): Own_Emit, External_Emit,
        // Face or alpha test name a permutation Shaders011.fxp lacks and the head is never drawn.
        const FACE: u64 = 1 << 10;
        const OWN_EMIT: u64 = 1 << 22;
        const EXTERNAL_EMIT: u64 = 1 << 29;
        if let Some(NifValue::Ref(shader)) = part.blocks[shape].get_field("Shader Property").cloned()
            && shader >= 0
        {
            let shader = &mut part.blocks[shader as usize];
            shader.set_field("Shader Type", NifValue::UInt(0));
            let flags = shader.get_field("Shader Flags 1").map(|value| value.as_i64() as u64).unwrap_or(0);
            shader.set_field("Shader Flags 1", NifValue::UInt(flags & !(FACE | OWN_EMIT | EXTERNAL_EMIT)));
        }
        if let Some(NifValue::Ref(alpha)) = part.blocks[shape].get_field("Alpha Property").cloned()
            && alpha >= 0
        {
            part.blocks[shape].set_field("Alpha Property", NifValue::Ref(-1));
            remove.push(alpha as usize);
        }
    }
    remove.push(face_node);
    remove.sort_unstable();
    remove.dedup();
    part.remove_blocks(&remove);
    Ok(part)
}

/// Once the material name goes the engine reads the NIF's spec fields, which still hold Skyrim's values (tinted color, raw strength,
/// full smoothness): a mirror-wet face.
fn adopt_bgsm_specular(shader: &mut nif_core_native::model::NifBlock, data_root: &Path) {
    use nif_core_native::model::NifValue;
    let Some(NifValue::String(name)) = shader.get_field("Name") else { return };
    let Some(material) = std::fs::read(data_root.join(name.trim_end_matches('\0').replace('\\', "/")))
        .ok()
        .and_then(|bytes| materials_native::bgsm::parse(&bytes).ok())
    else {
        return;
    };
    shader.set_field("Smoothness", NifValue::Float(f64::from(material.Smoothness)));
    shader.set_field("Specular Strength", NifValue::Float(f64::from(material.SpecularMult)));
    shader.set_field("Specular Color", NifValue::Color3(material.SpecularColor));
}

/// The FaceGeom head gets vanilla FaceGen face flags: `DetermineBaseTechnique` picks the technique from the flags, not the shader type, and without Face (0x400) the Skyrim
/// head asked for a permutation Shaders011.fxp lacks, so it never drew. Vanilla faces are Face|Sk with no Msn flag, no alpha property, and empty slots 2/3.
fn use_fo4_face_technique(nif: &mut nif_core_native::model::NifFile, shape: usize) {
    use nif_core_native::model::NifValue;
    const FACE: u64 = 1 << 10;
    const MODEL_SPACE_NORMALS: u64 = 1 << 12;
    if let Some(NifValue::Ref(shader)) = nif.blocks[shape].get_field("Shader Property").cloned()
        && shader >= 0
    {
        let shader = &mut nif.blocks[shader as usize];
        let flags = shader.get_field("Shader Flags 1").map(|value| value.as_i64() as u64).unwrap_or(0);
        shader.set_field("Shader Flags 1", NifValue::UInt((flags | FACE) & !MODEL_SPACE_NORMALS));
    }
    set_shape_texture(nif, shape, 2, "");
    set_shape_texture(nif, shape, 3, "");
    if let Some(NifValue::Ref(alpha)) = nif.blocks[shape].get_field("Alpha Property").cloned()
        && alpha >= 0
    {
        nif.blocks[shape].set_field("Alpha Property", NifValue::Ref(-1));
        nif.remove_blocks(&[alpha as usize]);
    }
}

/// The palette-greyscale diffuse of every hair-tinted Skyrim head part (`nif_core::is_skyrim_head_part_asset`), as named by the palette
/// BGSMs and published for FaceGeoms. Returns what could not be published.
fn publish_skyrim_head_part_palettes(source_extracted: &Path, mod_path: &Path) -> Vec<String> {
    use nif_core_native::model::{NifFile, NifValue};
    let root = source_extracted.join("meshes").join(nif_core_native::SKYRIM_HEAD_PART_ASSETS);
    let nifs: Vec<PathBuf> = source_vfs::walk_files(root)
        .into_iter()
        .filter(|path| path.extension().is_some_and(|extension| extension.eq_ignore_ascii_case("nif")))
        .collect();
    nifs.par_iter()
        .flat_map_iter(|path| match NifFile::load(path.clone()) {
            Ok(nif) => hair_tint_diffuses(&nif)
                .into_iter()
                // Unused vanilla leftover NIFs name a HairLong01.dds Skyrim never shipped.
                .filter(|diffuse| {
                    let relative = diffuse.replace('\\', "/");
                    let relative = relative.strip_prefix("textures/").or_else(|| relative.strip_prefix("Textures/")).unwrap_or(&relative);
                    find_source_texture(&[source_extracted], relative).is_some()
                })
                .filter_map(|diffuse| {
                    let mut slot = [NifValue::String(diffuse)];
                    legacy_parts::copy_texture_slots(&mut slot, &[source_extracted], mod_path, nif_core_native::SKYRIM_HEAD_PART_NAMESPACE, true)
                        .err()
                        .map(|error| error.to_string())
                })
                .collect(),
            Err(error) => vec![format!("{}: {error}", path.display())],
        })
        .collect()
}

/// The diffuse of each shader Skyrim tints with the hair color (shader type 6).
fn hair_tint_diffuses(nif: &nif_core_native::model::NifFile) -> Vec<String> {
    use nif_core_native::model::NifValue;
    nif.blocks
        .iter()
        .filter(|block| block.type_name == "BSLightingShaderProperty" && block.get_field("Shader Type").map(NifValue::as_i64) == Some(6))
        .filter_map(|shader| match shader.get_field("Texture Set") {
            Some(NifValue::Ref(set)) if *set >= 0 => match nif.blocks.get(*set as usize)?.get_field("Textures") {
                Some(NifValue::Array(slots)) => match slots.first() {
                    Some(NifValue::String(path)) if !path.trim_end_matches('\0').is_empty() => Some(path.trim_end_matches('\0').to_string()),
                    _ => None,
                },
                _ => None,
            },
            _ => None,
        })
        .collect()
}

/// Skyrim.esm's hair colors (CLFM CNAM; FaceGeoms bake them as Hair Tint Color x 2) and the Fallout4.esm hair color (`FO4_HAIR_COLORS`) of the same name:
/// Skyrim's tint renders on dark, warm diffuses, so no brightness match of the two palettes keeps the names.
const SKYRIM_HAIR_COLORS: [([u8; 3], u32); 15] = [
    ([16, 18, 18], 0x0019_EE60),  // HairColor12BlackTrue -> HairColor13JetBlack
    ([20, 20, 24], 0x0019_EE60),  // HairColor10BlueBlack -> HairColor13JetBlack
    ([26, 28, 28], 0x0019_EE5E),  // HairColor11Black -> HairColor11WarmBlack
    ([39, 38, 35], 0x0019_EE61),  // HairColor09DarkBrown -> HairColor14DarkBrown
    ([47, 41, 36], 0x0019_EE68),  // HairColor08MediumBrown -> HairColor21Brown
    ([48, 35, 33], 0x0019_EE69),  // HairColor06Auburn -> HairColor22Auburn
    ([66, 53, 45], 0x0019_EE67),  // HairColor07Chestnut -> HairColor20ChestnutBrown
    ([92, 88, 80], 0x0019_EE64),  // HairColor01PlatinumBlond -> HairColor17PlatinumBlond
    ([81, 77, 57], 0x000A_042F),  // HairColor03BrightBlond -> HairColor03GoldenBlond
    ([67, 61, 46], 0x0019_EE63),  // HairColor02LightBlond -> HairColor16Blond
    ([57, 55, 40], 0x0019_EE66),  // HairColor04HoneyBlond -> HairColor19DirtyBlond
    ([56, 59, 44], 0x0019_EE66),  // HairColor05DarkBlond -> HairColor19DirtyBlond
    ([90, 95, 105], 0x000A_042E), // HairColor13BrightGrey -> HairColor04Silver
    ([70, 75, 85], 0x0019_EE5C),  // HairColor14Grey -> HairColor09Gray
    ([43, 49, 51], 0x0019_EE5D),  // HairColor15SteelGrey -> HairColor10SteelGray
];

/// The FO4 hair color for a FaceGeom Hair Tint Color: its Skyrim hair color's, or the nearest one's (DLC and mod colors).
fn skyrim_hair_color(tint: [f32; 3]) -> u32 {
    let clfm = tint.map(|channel| channel * 255.0 / 2.0);
    let distance = |rgb: &[u8; 3]| (0..3).map(|i| (f32::from(rgb[i]) - clfm[i]).powi(2)).sum::<f32>();
    SKYRIM_HAIR_COLORS
        .iter()
        .min_by(|(a, _), (b, _)| distance(a).total_cmp(&distance(b)))
        .map_or(SKYRIM_HAIR_COLORS[0].1, |(_, fo4)| *fo4)
}

/// Skyrim tints hair, beards, brows and hairlines (shader type 6) as diffuse x Hair Tint Color; FO4 colors them from the NPC's HCLF palette row, so they become palette hair as FNV's
/// converted parts do: greyscale diffuse at vanilla brightness, the vanilla part's material (`legacy_parts::PALETTE_HAIR_REFERENCES`) and Skyrim's alpha. Returns the hair color baked into every part.
fn use_fo4_hair_palette(
    nif: &mut nif_core_native::model::NifFile,
    references: &[(nif_core_native::model::NifFile, usize)],
    source_root: &Path,
    mod_path: &Path,
    namespace: &str,
) -> Result<Option<u32>, ConversionError> {
    use nif_core_native::model::NifValue;
    const SHADER_TYPE_HAIR_TINT: i64 = 6;
    const ALPHA_BLEND: i64 = 1;
    const SLSF1_VERTEX_ALPHA: i64 = 1 << 3;
    let block_ref = |nif: &nif_core_native::model::NifFile, block: usize, field: &str| match nif.blocks[block].get_field(field) {
        Some(NifValue::Ref(id)) if *id >= 0 => Some(*id as usize),
        _ => None,
    };
    let tinted: Vec<(usize, usize)> = (0..nif.blocks.len())
        .filter_map(|shape| block_ref(nif, shape, "Shader Property").map(|shader| (shape, shader)))
        .filter(|(_, shader)| nif.blocks[*shader].get_field("Shader Type").map(NifValue::as_i64) == Some(SHADER_TYPE_HAIR_TINT))
        .collect();
    let hair_color = tinted.iter().find_map(|(_, shader)| match nif.blocks[*shader].get_field("Hair Tint Color") {
        Some(NifValue::Struct(rgb)) => Some(skyrim_hair_color(["r", "g", "b"].map(|key| match rgb.get(key) {
            Some(NifValue::Float(value)) => *value as f32,
            _ => 0.0,
        }))),
        _ => None,
    });

    let mut relocated = HashSet::new();
    for (shape, shader) in tinted {
        let alpha = block_ref(nif, shape, "Alpha Property");
        let own_alpha = alpha.map(|alpha| nif.blocks[alpha].fields.clone());
        let blended = alpha.and_then(|alpha| nif.blocks[alpha].get_field("Flags")).is_some_and(|flags| flags.as_i64() & ALPHA_BLEND != 0);
        let vertex_alpha = nif.blocks[shader].get_field("Shader Flags 1").map_or(0, NifValue::as_i64) & SLSF1_VERTEX_ALPHA;
        let name = match nif.blocks[shape].get_field("Name") {
            Some(NifValue::String(name)) => name.to_ascii_lowercase(),
            _ => String::new(),
        };
        if let Some(set) = block_ref(nif, shader, "Texture Set").filter(|set| relocated.insert(*set))
            && let Some(NifValue::Array(slots)) = nif.blocks[set].get_field_mut("Textures")
        {
            legacy_parts::copy_texture_slots(slots, &[source_root], mod_path, namespace, true)?;
        }
        // No material name keeps the engine on the NIF fields, so the per-NPC BGSM `convert_nif_file` wrote goes.
        if let Some(NifValue::String(material)) = nif.blocks[shader].get_field("Name")
            && material.to_ascii_lowercase().contains("facegendata")
        {
            let _ = std::fs::remove_file(mod_path.join("data").join(material.replace('\\', "/")));
        }
        let kind = if blended { 2 } else if name.contains("hair") { 0 } else { 1 };
        let (reference, reference_shape) = &references[kind];
        legacy_parts::mirror_reference_material(nif, shape, reference, *reference_shape)?;
        nif.blocks[shader].set_field("Name", NifValue::String(String::new()));
        if let (Some(alpha), Some(fields)) = (alpha, own_alpha) {
            nif.blocks[alpha].fields = fields;
        }
        let flags = nif.blocks[shader].get_field("Shader Flags 1").map_or(0, NifValue::as_i64);
        nif.blocks[shader].set_field("Shader Flags 1", NifValue::UInt(((flags & !SLSF1_VERTEX_ALPHA) | vertex_alpha) as u64));
        if kind == 0 {
            // Skyrim hair normal alphas already sit in vanilla FO4's hair spec range.
            legacy_parts::use_anisotropic_hair_highlight(nif, shape, 1.0);
        }
        if let Some(color_index) = hair_color.and_then(hair_color_index) {
            legacy_parts::apply_hair_color_index(nif, shape, color_index);
        }
    }
    Ok(hair_color)
}

fn target_head_part_refs(
    race_class: RaceClass,
    variable_parts: &[Arc<FacePartAsset>],
) -> Vec<(String, String)> {
    let mut refs = race_class
        .mandatory_head_parts()
        .iter()
        .map(|local| ("Fallout4.esm".to_string(), format!("{local:06X}")))
        .collect::<Vec<_>>();
    refs.extend(variable_parts.iter().map(|asset| {
        (
            asset.spec.plugin.clone(),
            format!("{:06X}", asset.spec.local),
        )
    }));
    refs
}

fn target_preserved_face_part_refs(race_class: RaceClass) -> Vec<(String, String)> {
    let locals: &[u32] = match race_class {
        RaceClass::HumanMale => &[0x0005_1631, 0x0014_108D, 0x0001_EEBB],
        RaceClass::HumanFemale => &[0x001E_55C4, 0x000C_FB4E, 0x000C_FB3F],
        _ => return target_head_part_refs(race_class, &[]),
    };
    locals
        .iter()
        .map(|local| ("Fallout4.esm".to_string(), format!("{local:06X}")))
        .collect()
}

/// `<root>` of `<root>/meshes/actors/character/facegendata/facegeom/<plugin>/<id>.nif`.
fn skyrim_facegeom_data_root(source_facegeom: &Path) -> Option<&Path> {
    source_facegeom.ancestors().nth(7)
}

/// `<root>/meshes/actors/character/facegendata/facegeom/<plugin>/<id>.nif` →
/// `<root>/textures/actors/character/facegendata/facetint/<plugin>/<id>.dds` (both casings).
fn skyrim_facetint_candidates(source_facegeom: &Path) -> Vec<PathBuf> {
    let (Some(stem), Some(plugin_dir)) = (source_facegeom.file_stem(), source_facegeom.parent()) else {
        return Vec::new();
    };
    let (Some(plugin), Some(root)) = (plugin_dir.file_name(), skyrim_facegeom_data_root(source_facegeom)) else {
        return Vec::new();
    };
    let file = format!("{}.dds", stem.to_string_lossy());
    ["Textures/Actors/Character/FaceGenData/FaceTint", "textures/actors/character/facegendata/facetint"]
        .iter()
        .flat_map(|dir| [root.join(dir).join(plugin).join(&file), root.join(dir).join(plugin).join(file.to_ascii_lowercase())])
        .collect()
}

/// Skyrim renders a FaceGen head from the race head diffuse, the NPC's FaceTint and the head's detail map (`skyrim_facegen_base_color`); FO4 wants the
/// finished face diffuse. Bakes them (the head keeps Skyrim's UVs) into `out`; `false` when the diffuse or the tint is missing.
fn write_skyrim_tinted_head_diffuse(
    nif: &nif_core_native::model::NifFile,
    head_shape: usize,
    source_facegeom: &Path,
    out: &Path,
) -> Result<bool, ConversionError> {
    use nif_core_native::model::NifValue;
    let Some(root) = skyrim_facegeom_data_root(source_facegeom) else {
        return Ok(false);
    };
    let slot = |index: usize| {
        shape_texture_set(nif, head_shape)
            .and_then(|set| match nif.blocks[set].get_field("Textures") {
                Some(NifValue::Array(textures)) => match textures.get(index) {
                    Some(NifValue::String(path)) if !path.is_empty() => Some(path.replace('\\', "/")),
                    _ => None,
                },
                _ => None,
            })
            .map(|path| root.join(path))
    };
    let tint = skyrim_facetint_candidates(source_facegeom).into_iter().find(|path| source_vfs::is_file(&path));
    let (Some(diffuse), Some(tint)) = (slot(0), tint) else {
        return Ok(false);
    };
    let (Ok(head), Ok(tint)) = (directxtex_native::read_dds_rgba_image(&diffuse), directxtex_native::read_dds_rgba_image(&tint)) else {
        return Ok(false);
    };
    let detail = slot(3).and_then(|path| directxtex_native::read_dds_rgba_image(&path).ok());
    let rgba = skyrim_facegen_base_color(&head, &tint, detail.as_ref());
    if let Some(parent) = out.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| ConversionError::context(format!("create {}: {error}", parent.display()), error))?;
    }
    // BC1 like vanilla FaceCustomization `_d`; a CPU BC7 encode per NPC is too slow.
    timed_encode(1, || directxtex_native::write_dds_rgba_image(out, head.width, head.height, &rgba, "BC1_UNORM", true))
        .map_err(|error| ConversionError::InvalidData(format!("write {}: {error}", out.display())))?;
    Ok(true)
}

/// The FO4 FaceGen face technique reads slot 1 as a tangent-space map and has no model-space variant, so the Skyrim head's model-space map
/// would read as tangent space and light one side of the face black. Re-expresses it in the head's own tangent frames.
fn write_skyrim_head_tangent_normal(
    nif: &nif_core_native::model::NifFile,
    head_shape: usize,
    source_facegeom: &Path,
    out: &Path,
) -> Result<bool, ConversionError> {
    use nif_core_native::model::NifValue;
    let Some(root) = skyrim_facegeom_data_root(source_facegeom) else {
        return Ok(false);
    };
    let msn = shape_texture_set(nif, head_shape).and_then(|set| match nif.blocks[set].get_field("Textures") {
        Some(NifValue::Array(textures)) => match textures.get(1) {
            Some(NifValue::String(path)) if !path.is_empty() => Some(root.join(path.replace('\\', "/"))),
            _ => None,
        },
        _ => None,
    });
    let Some(Ok(msn)) = msn.map(|path| directxtex_native::read_dds_rgba_image(&path)) else {
        return Ok(false);
    };
    let Some(frames) = tangent_frames(nif, head_shape) else {
        return Ok(false);
    };
    let triangles = nif_triangles(nif.blocks[head_shape].get_field("Triangles"));
    let rgba = model_to_tangent_normal_map(&msn.rgba, msn.width, msn.height, &frames, &triangles);
    if let Some(parent) = out.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| ConversionError::context(format!("create {}: {error}", parent.display()), error))?;
    }
    timed_encode(0, || directxtex_native::write_dds_rgba_image(out, msn.width, msn.height, &rgba, "BC5_UNORM", true))
        .map_err(|error| ConversionError::InvalidData(format!("write {}: {error}", out.display())))?;
    Ok(true)
}

fn tangent_frames(nif: &nif_core_native::model::NifFile, shape: usize) -> Option<Vec<TangentFrameVertex>> {
    use nif_core_native::model::NifValue;
    let Some(NifValue::Array(vertices)) = nif.blocks[shape].get_field("Vertex Data") else {
        return None;
    };
    let float = |fields: &indexmap::IndexMap<String, NifValue>, key: &str| match fields.get(key) {
        Some(NifValue::Float(v)) => *v as f32,
        _ => 0.0,
    };
    let frames = vertices
        .iter()
        .filter_map(|vertex| {
            let NifValue::Struct(fields) = vertex else { return None };
            let NifValue::Struct(uv) = fields.get("UV")? else { return None };
            Some(TangentFrameVertex {
                uv: [float(uv, "u"), float(uv, "v")],
                normal: nif_vec3(fields.get("Normal")?)?,
                along_v: nif_vec3(fields.get("Tangent")?)?,
                along_u: [float(fields, "Bitangent X"), float(fields, "Bitangent Y"), float(fields, "Bitangent Z")],
            })
        })
        .collect::<Vec<_>>();
    (frames.len() == vertices.len()).then_some(frames)
}

/// FO4 vertex data: `Tangent` follows +v (dP/dv), `Bitangent` follows +u (dP/du).
struct TangentFrameVertex {
    uv: [f32; 2],
    normal: [f32; 3],
    along_v: [f32; 3],
    along_u: [f32; 3],
}

/// Rasterises the mesh in UV space and writes each texel's model-space normal (Skyrim encoding: R=x, G=z, B=y, measured against the head's vertex
/// normals) as R=+u, G=+v, B=normal, A=255 where a triangle covers the texel (BC5 drops it).
/// shortcut: texels outside every triangle stay flat and UV seams get no dilation; dilate if mip
/// bleed shows at the seams.
fn model_to_tangent_normal_map(msn: &[u8], width: u32, height: u32, frames: &[TangentFrameVertex], triangles: &[[usize; 3]]) -> Vec<u8> {
    let (w, h) = (width as usize, height as usize);
    let mut out = [128u8, 128, 255, 0].repeat(w * h);
    let decode = |c: u8| c as f32 / 127.5 - 1.0;
    let encode = |x: f32| ((x.clamp(-1.0, 1.0) + 1.0) * 127.5).round() as u8;
    let lerp3 = |a: [f32; 3], b: [f32; 3], c: [f32; 3], l: [f32; 3]| [0, 1, 2].map(|i| a[i] * l[0] + b[i] * l[1] + c[i] * l[2]);
    let unit = |v: [f32; 3]| {
        let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt().max(1e-6);
        v.map(|x| x / len)
    };
    let dot = |a: [f32; 3], b: [f32; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let uvs = frames.iter().map(|frame| frame.uv).collect::<Vec<_>>();
    for_each_uv_texel(&uvs, triangles, w, h, |index, [a, b, c], l| {
        let (fa, fb, fc) = (&frames[a], &frames[b], &frames[c]);
        let texel = index * 4;
        let model = unit([decode(msn[texel]), decode(msn[texel + 2]), decode(msn[texel + 1])]);
        let normal = unit(lerp3(fa.normal, fb.normal, fc.normal, l));
        let along_u = unit(lerp3(fa.along_u, fb.along_u, fc.along_u, l));
        let along_v = unit(lerp3(fa.along_v, fb.along_v, fc.along_v, l));
        out[texel] = encode(dot(model, along_u));
        out[texel + 1] = encode(dot(model, along_v));
        out[texel + 2] = encode(dot(model, normal));
        out[texel + 3] = 255;
    });
    out
}

/// Calls `texel(index, triangle, barycentrics)` for each texel centre of a `width`x`height` map that a triangle covers
/// in UV space; triangles naming a vertex past `uvs` are skipped.
fn for_each_uv_texel(uvs: &[[f32; 2]], triangles: &[[usize; 3]], width: usize, height: usize, mut texel: impl FnMut(usize, [usize; 3], [f32; 3])) {
    let (w, h) = (width, height);
    for &triangle in triangles {
        let [Some(ua), Some(ub), Some(uc)] = triangle.map(|index| uvs.get(index)) else { continue };
        let p = [ua, ub, uc].map(|uv| [uv[0] * w as f32, uv[1] * h as f32]);
        let area = (p[1][0] - p[0][0]) * (p[2][1] - p[0][1]) - (p[2][0] - p[0][0]) * (p[1][1] - p[0][1]);
        if area.abs() < 1e-9 {
            continue;
        }
        let x0 = p.iter().map(|q| q[0]).fold(f32::INFINITY, f32::min).floor().max(0.0) as usize;
        let x1 = (p.iter().map(|q| q[0]).fold(f32::NEG_INFINITY, f32::max).ceil() as usize).min(w);
        let y0 = p.iter().map(|q| q[1]).fold(f32::INFINITY, f32::min).floor().max(0.0) as usize;
        let y1 = (p.iter().map(|q| q[1]).fold(f32::NEG_INFINITY, f32::max).ceil() as usize).min(h);
        for y in y0..y1 {
            for x in x0..x1 {
                let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
                let l1 = ((px - p[0][0]) * (p[2][1] - p[0][1]) - (p[2][0] - p[0][0]) * (py - p[0][1])) / area;
                let l2 = ((p[1][0] - p[0][0]) * (py - p[0][1]) - (px - p[0][0]) * (p[1][1] - p[0][1])) / area;
                let l = [1.0 - l1 - l2, l1, l2];
                if l.iter().any(|v| *v < -1e-4) {
                    continue;
                }
                texel(y * w + x, triangle, l);
            }
        }
    }
}

fn nif_vec3(value: &nif_core_native::model::NifValue) -> Option<[f32; 3]> {
    use nif_core_native::model::NifValue;
    match value {
        NifValue::Vec3(v) => Some(*v),
        NifValue::Struct(fields) => {
            let axis = |key: &str| match fields.get(key) {
                Some(NifValue::Float(v)) => Some(*v as f32),
                _ => None,
            };
            Some([axis("x")?, axis("y")?, axis("z")?])
        }
        _ => None,
    }
}

fn shifted_vec3(value: &nif_core_native::model::NifValue, offset: [f32; 3]) -> Option<nif_core_native::model::NifValue> {
    let v = nif_vec3(value)?;
    Some(nif_core_native::model::NifValue::Vec3([v[0] - offset[0], v[1] - offset[1], v[2] - offset[2]]))
}

/// Skyrim FaceGen shapes share the HEAD bone frame except the head itself, whose shape translation the skin conversion bakes into its vertices while leaving the translation set.
/// FO4 FaceGen wants every shape in that frame with an identity transform; left as is, the head renders a head-height too high and picks up neck weights.
fn unbake_facegen_shape_translation(shape: &mut nif_core_native::model::NifBlock) {
    use nif_core_native::model::NifValue;
    let Some(offset) = shape.get_field("Translation").and_then(nif_vec3) else {
        return;
    };
    if let Some(NifValue::Array(vertices)) = shape.get_field_mut("Vertex Data") {
        for vertex in vertices.iter_mut() {
            if let NifValue::Struct(fields) = vertex
                && let Some(moved) = fields.get("Vertex").and_then(|v| shifted_vec3(v, offset))
            {
                fields.insert("Vertex".to_string(), moved);
            }
        }
    }
    if let Some(NifValue::Struct(sphere)) = shape.get_field_mut("Bounding Sphere")
        && let Some(moved) = sphere.get("Center").and_then(|v| shifted_vec3(v, offset))
    {
        sphere.insert("Center".to_string(), moved);
    }
    shape.set_field("Translation", NifValue::Vec3([0.0, 0.0, 0.0]));
}

/// Skyrim HDPT `PNAM` part type (0 Misc, 1 Face, 2 Eyes, 3 Hair, 4 FacialHair, 5 Scar, 6 Eyebrows).
fn skyrim_head_part_type(record: &Record) -> Option<u64> {
    record.fields.iter().find(|entry| entry.sig.as_str() == "PNAM").and_then(|entry| match &entry.value {
        FieldValue::Uint(value) => Some(*value),
        FieldValue::Int(value) => u64::try_from(*value).ok(),
        FieldValue::Bytes(bytes) if bytes.len() >= 4 => Some(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as u64),
        _ => None,
    })
}

/// The preserved beast FaceGeom keeps hair, facial hair, scar and brow shapes under their source HDPT names, so the NPC keeps those translated parts;
/// face, eyes and mouth are renamed onto FO4's human parts by `preserved_face_shape_name`.
fn preserved_source_part_refs(
    source_npc: &Record,
    part_type: impl Fn(FormKey) -> Option<u64>,
    source_to_target: &rustc_hash::FxHashMap<FormKey, FormKey>,
    interner: &StringInterner,
) -> Vec<(String, String)> {
    source_npc
        .fields
        .iter()
        .filter(|entry| entry.sig.as_str() == "PNAM")
        .filter_map(|entry| match entry.value {
            FieldValue::FormKey(part) => Some(part),
            _ => None,
        })
        .filter(|part| matches!(part_type(*part), Some(3..=6)))
        .filter_map(|part| source_to_target.get(&part))
        .filter_map(|target| Some((interner.resolve(target.plugin)?.to_string(), format!("{:06X}", target.local))))
        .collect()
}

/// The human `SkinNaked`: an NPC wearing it keeps FO4's human body; only a race with a skin of its own wears the skin.
fn is_skyrim_human_skin(skin: FormKey, interner: &StringInterner) -> bool {
    skin.local == 0x000D64 && interner.resolve(skin.plugin).is_some_and(|plugin| plugin.eq_ignore_ascii_case("Skyrim.esm"))
}

/// Beast races map to FO4's HumanRace, so the beast body, hands, feet and tail come from a
/// skin armor on the NPC itself: its own, else its source race's.
fn apply_beast_race_skin(target_npc: &mut Record, target_skin: FormKey) {
    let wnam = conv_legacy_model::ids::SubrecordSig(*b"WNAM");
    target_npc.fields.retain(|entry| entry.sig != wnam);
    target_npc.fields.push(FieldEntry { sig: wnam, value: FieldValue::FormKey(target_skin) });
}

/// The addons of a source skin that `race` wears, when the skin also holds other races' addons. Skyrim picks them by race;
/// every addon is HumanRace's in FO4, which would draw all.
fn own_race_addons(skin: &Record, race: FormKey, read_source: impl Fn(FormKey) -> Option<Record>) -> Option<Vec<FormKey>> {
    let addons: Vec<FormKey> = field_form_keys(skin, *b"MODL").collect();
    let own: Vec<FormKey> = addons
        .iter()
        .copied()
        .filter(|addon| read_source(*addon).is_some_and(|arma| field_form_keys(&arma, *b"RNAM").chain(field_form_keys(&arma, *b"MODL")).any(|worn_by| worn_by == race)))
        .collect();
    (!own.is_empty() && own.len() < addons.len()).then_some(own)
}

/// `skin` (a converted ARMO) with only the `INDX` + `MODL` rows of `addons`.
fn race_skin_record(mut skin: Record, key: FormKey, eid: &str, addons: &[FormKey], interner: &StringInterner) -> Record {
    skin.form_key = key;
    skin.eid = Some(interner.intern(eid));
    let mut fields: Vec<FieldEntry> = Vec::new();
    for mut entry in std::mem::take(&mut skin.fields) {
        match &entry.sig.0 {
            b"EDID" => entry.value = FieldValue::String(interner.intern(eid)),
            b"MODL" if !matches!(entry.value, FieldValue::FormKey(addon) if addons.contains(&addon)) => {
                fields.pop_if(|last| last.sig.0 == *b"INDX");
                continue;
            }
            _ => {}
        }
        fields.push(entry);
    }
    skin.fields = fields.into();
    skin
}

fn is_variable_face_shape(name: &str) -> bool {
    let lower = name.trim_end_matches('\0').to_ascii_lowercase();
    lower.starts_with("hair")
        || lower.starts_with("beard")
        || lower.starts_with("boyhair")
        || lower.starts_with("girlhair")
}

fn strip_variable_face_shapes(nif: &mut nif_core_native::model::NifFile) {
    use nif_core_native::model::NifValue;

    let schema = nif_core_native::schema::NifSchema::from_generated();
    let remove = nif
        .blocks
        .iter()
        .filter(|block| {
            schema.is_subtype_of(&block.type_name, "BSTriShape")
                && matches!(block.get_field("Name"), Some(NifValue::String(name)) if is_variable_face_shape(name))
        })
        .map(|block| block.block_id)
        .collect::<HashSet<_>>();
    if remove.is_empty() {
        return;
    }
    for block in &mut nif.blocks {
        let Some(NifValue::Array(children)) = block.get_field("Children").cloned() else {
            continue;
        };
        let retained = children
            .into_iter()
            .filter(|child| !matches!(child, NifValue::Ref(id) if *id >= 0 && remove.contains(&(*id as usize))))
            .collect::<Vec<_>>();
        block.set_field("Num Children", NifValue::UInt(retained.len() as u64));
        block.set_field("Children", NifValue::Array(retained));
    }
    let ids = shape_owned_blocks(nif, remove.into_iter().collect());
    nif.remove_blocks(&ids);
}

fn strip_all_face_shapes(nif: &mut nif_core_native::model::NifFile) -> Result<usize, ConversionError> {
    use nif_core_native::model::NifValue;

    let face_node = find_face_node(nif)
        .ok_or_else(|| ConversionError::InvalidData("FaceGen template has no BSFaceGenNiNodeSkinned node".to_string()))?;
    let shape_ids = match nif.blocks[face_node].get_field("Children") {
        Some(NifValue::Array(children)) => children
            .iter()
            .filter_map(|child| match child {
                NifValue::Ref(id) if *id >= 0 => Some(*id as usize),
                _ => None,
            })
            .collect::<Vec<_>>(),
        _ => Vec::new(),
    };
    nif.blocks[face_node].set_field("Num Children", NifValue::UInt(0));
    nif.blocks[face_node].set_field("Children", NifValue::Array(Vec::new()));
    let owned = shape_owned_blocks(nif, shape_ids.clone());
    if !owned.is_empty() {
        nif.remove_blocks(&owned);
    }
    Ok(shape_ids.len())
}

/// The shapes plus the shader, texture set, alpha and skin blocks they own (sorted); orphans would still name the template NPC's textures.
fn shape_owned_blocks(nif: &nif_core_native::model::NifFile, shapes: Vec<usize>) -> Vec<usize> {
    let mut owned = HashSet::new();
    let mut pending = shapes;
    while let Some(id) = pending.pop() {
        if !owned.insert(id) {
            continue;
        }
        for (name, value) in &nif.blocks[id].fields {
            if !matches!(name.as_str(), "Bones" | "Skeleton Root") {
                collect_nif_refs(value, &mut pending);
            }
        }
    }
    let mut owned = owned.into_iter().collect::<Vec<_>>();
    owned.sort_unstable();
    owned
}

fn collect_nif_refs(value: &nif_core_native::model::NifValue, out: &mut Vec<usize>) {
    use nif_core_native::model::NifValue;
    match value {
        NifValue::Ref(id) if *id >= 0 => out.push(*id as usize),
        NifValue::Array(values) => values.iter().for_each(|value| collect_nif_refs(value, out)),
        NifValue::Struct(fields) => fields.values().for_each(|value| collect_nif_refs(value, out)),
        _ => {}
    }
}

fn preserved_face_shape_name(source_name: &str, race_class: RaceClass) -> String {
    let lower = source_name.trim_end_matches('\0').to_ascii_lowercase();
    if lower.contains("eyes") {
        return match race_class {
            RaceClass::HumanFemale => "FemaleEyesHumanHazelGreen",
            _ => "MaleEyesHumanBlue",
        }
        .to_string();
    }
    if lower.contains("mouth") {
        return match race_class {
            RaceClass::HumanFemale => "FemaleMouthHumanoidDefault",
            _ => "MaleMouthHumanoidDefault",
        }
        .to_string();
    }
    if is_skyrim_head_shape(source_name) {
        return race_class
            .primary_head_shape_name()
            .unwrap_or(source_name)
            .to_string();
    }
    source_name.trim_end_matches('\0').to_string()
}

/// A FaceGeom shape is named after its head part; `HumanBeardShort10_Headpart` and `..20_Headpart` are beard extras.
fn is_skyrim_head_shape(name: &str) -> bool {
    let lower = name.trim_end_matches('\0').to_ascii_lowercase();
    lower.contains("head") && !lower.contains("hair") && !lower.ends_with("_headpart")
}

fn find_face_node(nif: &nif_core_native::model::NifFile) -> Option<usize> {
    use nif_core_native::model::NifValue;

    nif.blocks.iter().find_map(|block| {
        matches!(block.get_field("Name"), Some(NifValue::String(name)) if name.trim_end_matches('\0').eq_ignore_ascii_case("BSFaceGenNiNodeSkinned"))
            .then_some(block.block_id)
    })
}

fn append_face_part_shape(
    target: &mut nif_core_native::model::NifFile,
    source: &nif_core_native::model::NifFile,
    source_shape_id: usize,
    target_parent_id: usize,
    shape_name: &str,
) -> Result<usize, ConversionError> {
    use nif_core_native::model::{NifFile, NifValue};

    let schema = nif_core_native::schema::NifSchema::from_generated();
    let mut target_nodes = HashMap::new();
    for block in &target.blocks {
        if schema.is_subtype_of(&block.type_name, "NiNode") {
            if let Some(NifValue::String(name)) = block.get_field("Name") {
                target_nodes.insert(
                    name.trim_end_matches('\0').to_ascii_lowercase(),
                    block.block_id,
                );
            }
        }
    }

    let mut id_map = HashMap::<i32, i32>::new();
    let mut copy_ids = Vec::new();
    let mut visited = HashSet::new();
    fn visit(
        source: &NifFile,
        source_id: usize,
        schema: &nif_core_native::schema::NifSchema,
        target_nodes: &HashMap<String, usize>,
        id_map: &mut HashMap<i32, i32>,
        copy_ids: &mut Vec<usize>,
        visited: &mut HashSet<usize>,
    ) -> Result<(), ConversionError> {
        if !visited.insert(source_id) {
            return Ok(());
        }
        let block = source
            .get_block(source_id)
            .ok_or_else(|| ConversionError::Missing(format!("missing source NIF block {source_id}")))?;
        if schema.is_subtype_of(&block.type_name, "NiNode") {
            if let Some(NifValue::String(name)) = block.get_field("Name") {
                if let Some(target_id) =
                    target_nodes.get(&name.trim_end_matches('\0').to_ascii_lowercase())
                {
                    id_map.insert(source_id as i32, *target_id as i32);
                    return Ok(());
                }
            }
            if source_id == 0 {
                id_map.insert(0, 0);
                return Ok(());
            }
            return Err(ConversionError::Missing(format!(
                "head part requires missing target bone block {source_id}"
            )));
        }
        for (field_name, refs) in block.get_all_ref_fields(schema) {
            if matches!(field_name.as_str(), "Target" | "Manager" | "Scene") {
                for source_ref in refs {
                    id_map.insert(source_ref, 0);
                }
                continue;
            }
            for source_ref in refs {
                if source_ref >= 0 {
                    visit(
                        source,
                        source_ref as usize,
                        schema,
                        target_nodes,
                        id_map,
                        copy_ids,
                        visited,
                    )?;
                }
            }
        }
        copy_ids.push(source_id);
        Ok(())
    }
    visit(
        source,
        source_shape_id,
        &schema,
        &target_nodes,
        &mut id_map,
        &mut copy_ids,
        &mut visited,
    )?;

    let first_new_id = target.blocks.len();
    for (offset, source_id) in copy_ids.iter().enumerate() {
        id_map.insert(*source_id as i32, (first_new_id + offset) as i32);
    }
    let mut copied = copy_ids
        .iter()
        .map(|source_id| source.blocks[*source_id].clone())
        .collect::<Vec<_>>();
    for (offset, block) in copied.iter_mut().enumerate() {
        block.block_id = first_new_id + offset;
    }
    let mut remap_file = NifFile::default();
    remap_file.blocks = copied;
    remap_file.remap_refs(&id_map);
    let copied_shape_id = *id_map
        .get(&(source_shape_id as i32))
        .ok_or_else(|| ConversionError::InvalidData("copied head part shape was not remapped".to_string()))?
        as usize;
    if let Some(shape) = remap_file
        .blocks
        .iter_mut()
        .find(|block| block.block_id == copied_shape_id)
    {
        shape.set_field("Name", NifValue::String(shape_name.to_string()));
    }
    target.blocks.extend(remap_file.blocks);
    target.rebuild_header();

    let parent = target
        .get_block(target_parent_id)
        .cloned()
        .ok_or_else(|| ConversionError::Missing(format!("missing FaceGen parent block {target_parent_id}")))?;
    let mut children = match parent.get_field("Children") {
        Some(NifValue::Array(children)) => children.clone(),
        _ => Vec::new(),
    };
    children.push(NifValue::Ref(copied_shape_id as i32));
    let parent = &mut target.blocks[target_parent_id];
    parent.set_field("Num Children", NifValue::UInt(children.len() as u64));
    parent.set_field("Children", NifValue::Array(children));
    Ok(copied_shape_id)
}

pub struct ConvertFacePhase;

/// The record from the first of `handles` that holds it: the run's source, then a user mod's base masters.
fn read_source_record(
    handles: &[u64],
    form_key: &str,
    schema: &conv_legacy_model::schema::AuthoringSchema,
    interner: &StringInterner,
) -> Result<Record, conv_legacy_model::errors::RecordReadError> {
    handles[1..].iter().fold(read_record(handles[0], form_key, schema, interner), |found, &handle| {
        found.or_else(|_| read_record(handle, form_key, schema, interner))
    })
}

#[derive(Default)]
struct TargetFaceAssets {
    male_head: Option<PathBuf>,
    female_head: Option<PathBuf>,
    ghoul_male_head: Option<PathBuf>,
    ghoul_female_head: Option<PathBuf>,
    child_male_head: Option<PathBuf>,
    child_female_head: Option<PathBuf>,
}

impl TargetFaceAssets {
    fn from_params(params: &JsonValue) -> Self {
        let path = |key: &str| {
            params
                .get(key)
                .and_then(JsonValue::as_str)
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
        };
        Self {
            male_head: path("target_base_head_male"),
            female_head: path("target_base_head_female"),
            ghoul_male_head: path("target_base_head_ghoul_male"),
            ghoul_female_head: path("target_base_head_ghoul_female"),
            child_male_head: path("target_base_head_child_male"),
            child_female_head: path("target_base_head_child_female"),
        }
    }

    fn head(&self, race_class: RaceClass) -> Option<&Path> {
        match race_class {
            RaceClass::HumanMale => self.male_head.as_deref(),
            RaceClass::HumanFemale => self.female_head.as_deref(),
            RaceClass::GhoulMale => self.ghoul_male_head.as_deref(),
            RaceClass::GhoulFemale => self.ghoul_female_head.as_deref(),
            RaceClass::ChildMale => self.child_male_head.as_deref(),
            RaceClass::ChildFemale => self.child_female_head.as_deref(),
            RaceClass::Unknown => None,
        }
    }
}

#[derive(Default)]
struct FaceResourcePaths {
    human_male_correspondence: Option<PathBuf>,
    human_female_correspondence: Option<PathBuf>,
    ghoul_male_correspondence: Option<PathBuf>,
    ghoul_female_correspondence: Option<PathBuf>,
    child_male_correspondence: Option<PathBuf>,
    child_female_correspondence: Option<PathBuf>,
}

impl FaceResourcePaths {
    fn from_params(params: &JsonValue) -> Self {
        let path = |key: &str| {
            params
                .get(key)
                .and_then(JsonValue::as_str)
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
        };
        Self {
            human_male_correspondence: path("correspondence_path_male"),
            human_female_correspondence: path("correspondence_path_female"),
            ghoul_male_correspondence: path("correspondence_path_ghoul_male"),
            ghoul_female_correspondence: path("correspondence_path_ghoul_female"),
            child_male_correspondence: path("correspondence_path_child_male"),
            child_female_correspondence: path("correspondence_path_child_female"),
        }
    }

    fn correspondence(&self, race_class: RaceClass) -> Option<&Path> {
        match race_class {
            RaceClass::HumanMale => self.human_male_correspondence.as_deref(),
            RaceClass::HumanFemale => self.human_female_correspondence.as_deref(),
            RaceClass::GhoulMale => self.ghoul_male_correspondence.as_deref(),
            RaceClass::GhoulFemale => self.ghoul_female_correspondence.as_deref(),
            RaceClass::ChildMale => self.child_male_correspondence.as_deref(),
            RaceClass::ChildFemale => self.child_female_correspondence.as_deref(),
            RaceClass::Unknown => None,
        }
    }

}

fn load_face_bake_profile(
    race_class: RaceClass,
    source_profile: SourceHeadProfile,
    source_face: &[legacy_parts::FaceModel],
    source_roots: &[&Path],
    target_extracted: &Path,
    target_face_assets: &TargetFaceAssets,
    face_resources: &FaceResourcePaths,
) -> Result<FaceBakeProfile, ConversionError> {
    use nif_core_native::model::{NifFile, NifValue};

    let target_base_head_nif = target_face_assets
        .head(race_class)
        .map(Path::to_path_buf)
        .or_else(|| find_target_base_head_nif(target_extracted, race_class))
        .ok_or_else(|| {
            ConversionError::Missing(format!(
                "target base head NIF not found for {race_class:?} in {}",
                target_extracted.display()
            ))
        })?;
    let target_facegeom_template = find_target_facegeom_template(target_extracted, race_class)
        .ok_or_else(|| {
            ConversionError::Missing(format!(
                "target FaceGen template not found for {race_class:?} in {}",
                target_extracted.display()
            ))
        })?;
    let fo4_head = load_fo4_head_mesh(&target_base_head_nif)?;
    let mut template = NifFile::load(target_facegeom_template.clone())
        .map_err(|e| ConversionError::context(format!("load FaceGen template NIF: {e}"), e))?;
    strip_variable_face_shapes(&mut template);

    // The frame only: the FNV/FO3/Oblivion head itself is the face.
    let mut facegen_origin = None;
    let frame = if let SourceHeadProfile::Tes4(_) = source_profile {
        let source_eyes = source_face
            .iter()
            .filter(|model| matches!(model.index, 6 | 7))
            .filter_map(|model| legacy_source_tri(source_roots, &model.model))
            .map(|tri| parse_tri_neutral_vertices(&tri))
            .collect::<Result<Vec<_>, _>>()?
            .concat();
        let fo4_eyes = template_face_part_shape(&template, "eyes")
            .and_then(|shape| nif_core_native::operations::access::vertex_positions(&template.blocks[shape]))
            .unwrap_or_default();
        eye_aligned_head_frame(&source_eyes, &fo4_eyes)
            .ok_or_else(|| ConversionError::InvalidData(format!("no eyeballs to set the Oblivion {race_class:?} head on FO4's")))?
    } else {
        let source_head_nif = find_source_head_nif(source_roots, race_class, source_profile).ok_or_else(|| {
            ConversionError::Missing(format!("source head NIF not found for {race_class:?} in {}", source_roots[0].display()))
        })?;
        let correspondence_path = face_resources
            .correspondence(race_class)
            .ok_or_else(|| ConversionError::InvalidData(format!("no correspondence path for {race_class:?}")))?;
        facegen_origin = NifFile::load(source_head_nif.clone()).ok().as_ref().and_then(legacy_parts::skin_translation);
        let fnv_neutral = parse_tri_neutral_vertices(&source_head_nif.with_extension("tri"))?;
        let correspondence = Correspondence::load(correspondence_path)?;
        if correspondence.sample_count != fo4_head.0.len() {
            return Err(ConversionError::InvalidData(format!(
                "correspondence output {} != FO4 neutral vertex count {} for {race_class:?}",
                correspondence.sample_count,
                fo4_head.0.len()
            )));
        }
        fit_head_frame(&correspondence.interpolate(&fnv_neutral)?, &fo4_head.0)
    };
    let expected_name = race_class
        .primary_head_shape_name()
        .ok_or_else(|| ConversionError::InvalidData("unknown race has no primary head shape".to_string()))?;
    let schema = nif_core_native::schema::NifSchema::from_generated();
    let shape_ids: Vec<usize> = (0..template.blocks.len())
        .filter(|&index| {
            template.get_block(index).is_some_and(|block| {
                schema.is_subtype_of(&block.type_name, "BSTriShape")
                    && matches!(block.get_field("Name"), Some(NifValue::String(name)) if name.trim_end_matches('\0').eq_ignore_ascii_case(expected_name))
                    && matches!(block.get_field("Vertex Data"), Some(NifValue::Array(_)))
            })
        })
        .collect();
    if shape_ids.len() != 1 {
        return Err(ConversionError::InvalidData(format!(
            "expected one {expected_name} shape in {}, got {}",
            target_facegeom_template.display(),
            shape_ids.len()
        )));
    }

    let head_skin_reference = load_head_skin_reference(&target_base_head_nif);
    let neck_seam = fo4_neck_seam(fo4_head, race_class, target_extracted);
    let head_rear_reference = race_class.head_rear_model().and_then(|rear| {
        NifFile::load(target_extracted.join(rear))
            .map_err(|error| eprintln!("[convert_face] WARN: rear head skin reference {rear}: {error}"))
            .ok()
    });
    let skin_tone_reference = template_skin_tone_reference(target_extracted, race_class, &template, shape_ids[0]);

    Ok(FaceBakeProfile {
        template,
        template_shape_id: shape_ids[0],
        frame,
        neck_seam,
        head_skin_reference,
        head_rear_reference,
        skin_tone_reference,
        facegen_origin,
    })
}

/// The neck opening of FO4's face and rear head: the seam vanilla bodies and welded outfit collars meet.
fn fo4_neck_seam(fo4_head: HeadMesh, race_class: RaceClass, target_extracted: &Path) -> Vec<[f32; 3]> {
    let rear = race_class.head_rear_model().and_then(|rear| {
        load_fo4_head_mesh(&target_extracted.join(rear))
            .map_err(|error| eprintln!("[convert_face] WARN: rear head for the neck seam: {error}"))
            .ok()
    });
    legacy_parts::neck_seam(&std::iter::once(fo4_head).chain(rear).collect::<Vec<_>>())
}

fn load_skyrim_face_bake_profile(
    race_class: RaceClass,
    target_extracted: &Path,
    target_face_assets: &TargetFaceAssets,
) -> Result<SkyrimFaceBakeProfile, ConversionError> {
    use nif_core_native::model::NifFile;

    if !matches!(race_class, RaceClass::HumanMale | RaceClass::HumanFemale) {
        return Err(ConversionError::Unsupported(format!("unsupported Skyrim face profile {race_class:?}")));
    }
    let target_facegeom_template = find_target_facegeom_template(target_extracted, race_class).ok_or_else(|| {
        ConversionError::Missing(format!("target FaceGen template not found for {race_class:?} in {}", target_extracted.display()))
    })?;
    let template = NifFile::load(target_facegeom_template)
        .map_err(|error| ConversionError::context(format!("load FaceGen template NIF: {error}"), error))?;
    let base_head = target_face_assets
        .head(race_class)
        .map(Path::to_path_buf)
        .or_else(|| find_target_base_head_nif(target_extracted, race_class))
        .ok_or_else(|| ConversionError::Missing(format!("target base head NIF not found for {race_class:?} in {}", target_extracted.display())))?;
    let head_skin_reference = load_head_skin_reference(&base_head);
    let schema = nif_core_native::schema::NifSchema::from_generated();
    let palette_references = legacy_parts::PALETTE_HAIR_REFERENCES
        .iter()
        .map(|path| {
            let nif = NifFile::load(target_extracted.join(path))
                .map_err(|error| ConversionError::context(format!("load hair material reference {path}: {error}"), error))?;
            let shape = nif
                .blocks
                .iter()
                .find(|block| schema.is_subtype_of(&block.type_name, "BSTriShape"))
                .map(|block| block.block_id)
                .ok_or_else(|| ConversionError::InvalidData(format!("hair material reference {path} has no shape")))?;
            Ok((nif, shape))
        })
        .collect::<Result<_, ConversionError>>()?;
    let neck_seam = fo4_neck_seam(load_fo4_head_mesh(&base_head)?, race_class, target_extracted);
    Ok(SkyrimFaceBakeProfile { race_class, template, head_skin_reference, palette_references, neck_seam })
}

fn run_skyrim_face_phase(ctx: &mut PhaseCtx<'_>) -> Result<PhaseReport, PhaseError> {
    let p = ctx.params;
    let auto_discover_npcs = p.get("npc_form_keys").is_none();
    let requested_npc_form_keys = p
        .get("npc_form_keys")
        .and_then(JsonValue::as_array)
        .map(|values| {
            values
                .iter()
                .filter_map(JsonValue::as_str)
                .map(str::to_string)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let source_extracted = p
        .get("source_extracted")
        .and_then(JsonValue::as_str)
        .map(PathBuf::from)
        .unwrap_or_else(|| ctx.source_extracted_dir.to_path_buf());
    let target_extracted = p
        .get("target_extracted")
        .and_then(JsonValue::as_str)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| ctx.target_extracted_dir.map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("/nonexistent"));
    let output_plugin_name = p
        .get("output_plugin_name")
        .and_then(JsonValue::as_str)
        .unwrap_or("Output.esp")
        .to_string();
    let target_face_assets = TargetFaceAssets::from_params(p);
    let translation_maps_dir = p
        .get("translation_maps_dir")
        .and_then(JsonValue::as_str)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from);

    let hair_table_yaml = if let Some(path) = p
        .get("hair_table_path")
        .and_then(JsonValue::as_str)
        .filter(|value| !value.is_empty())
    {
        source_vfs::read_to_string(path)
            .map_err(|error| PhaseError::BadParams(format!("hair_table_path: {error}")))?
    } else {
        EMBEDDED_HAIR_LOOKUP_YAML.to_string()
    };
    let hair_table = HairTable::load(&hair_table_yaml)
        .map_err(|error| PhaseError::Internal(format!("hair_table: {error}")))?;

    let source_handle_id = ctx.run.source_handle_id;
    let target_handle_id = ctx.run.target_handle_id;
    let schema_source = ctx.run.schema_source.clone();
    let schema_target = ctx.run.schema_target.clone();
    let source_to_target = ctx
        .run
        .mapper_state
        .as_ref()
        .map(|state| state.source_to_target.clone())
        .unwrap_or_default();
    let mut npc_form_keys = if auto_discover_npcs {
        iter_form_keys_of_sig(
            source_handle_id,
            SigCode::from_str("NPC_").expect("NPC_ signature"),
            &ctx.run.interner,
        )
        .map_err(|error| PhaseError::Internal(error.to_string()))?
    } else {
        requested_npc_form_keys
            .iter()
            .filter_map(|value| {
                parse_form_key_str(value, &ctx.run.interner).map(|(_, form_key)| form_key)
            })
            .collect()
    };
    npc_form_keys.retain(|form_key| source_to_target.contains_key(form_key));
    npc_form_keys.sort_by_key(|form_key| form_key.local);

    let total = npc_form_keys.len() as u32;
    let _ = ctx.run.event_tx.try_send(PhaseEvent::Progress {
        phase: "convert_face",
        current: 0,
        total,
        item: None,
    });

    let mut bake_jobs = Vec::new();
    let mut records_to_replace = Vec::new();
    let mut race_skins = HashMap::<(FormKey, FormKey), Option<FormKey>>::new();
    let mut race_skin_records = Vec::new();
    let mut source_face_kinds = HashMap::<FormKey, Option<SkyrimHumanoidFaceKind>>::new();
    let mut records_dropped = 0u32;
    let mut warnings = 0u32;
    let mut completed = 0u32;

    for source_form_key in npc_form_keys {
        ctx.check_cancel()?;
        let interner = &ctx.run.interner;
        let source_fk = form_key_to_read_str(&source_form_key, interner);
        let Some(target_form_key) = source_to_target.get(&source_form_key).copied() else {
            continue;
        };
        let target_fk = form_key_to_read_str(&target_form_key, interner);
        let source_record =
            match read_record(source_handle_id, &source_fk, &schema_source, interner) {
                Ok(record) => record,
                Err(error) => {
                    eprintln!("[convert_face] WARN: cannot read Skyrim NPC {source_fk}: {error}");
                    warnings += 1;
                    completed += 1;
                    continue;
                }
            };
        let mut target_record =
            match read_record(target_handle_id, &target_fk, &schema_target, interner) {
                Ok(record) => record,
                Err(_) => {
                    warnings += 1;
                    completed += 1;
                    continue;
                }
            };
        let eid = source_record
            .eid
            .and_then(|symbol| interner.resolve(symbol))
            .unwrap_or("")
            .to_string();
        let is_female = extract_is_female(&source_record);
        let Some(source_race) = extract_rnam_form_key(&source_record) else {
            completed += 1;
            continue;
        };
        let source_face_kind = *source_face_kinds.entry(source_race).or_insert_with(|| {
            let race_fk = form_key_to_read_str(&source_race, interner);
            read_record(source_handle_id, &race_fk, &schema_source, interner)
                .ok()
                .and_then(|race| race.eid)
                .and_then(|symbol| interner.resolve(symbol))
                .and_then(source_humanoid_face_kind)
        });
        let Some(source_face_kind) = source_face_kind else {
            completed += 1;
            continue;
        };
        let mapped_race = source_to_target.get(&source_race).copied();
        let race_class = classify_mapped_race(mapped_race, is_female);
        if !matches!(
            race_class,
            RaceClass::HumanMale
                | RaceClass::HumanFemale
                | RaceClass::ChildMale
                | RaceClass::ChildFemale
        ) {
            completed += 1;
            continue;
        }

        let mut beast_face = None;
        // Every adult keeps its own Skyrim head and head parts (see `BeastFaceParts`).
        let pnam_refs_target = if !matches!(source_face_kind, SkyrimHumanoidFaceKind::Child) {
            let part_type = |part: FormKey| {
                read_record(source_handle_id, &form_key_to_read_str(&part, interner), &schema_source, interner)
                    .ok()
                    .and_then(|record| skyrim_head_part_type(&record))
            };
            let source_part_refs = preserved_source_part_refs(&source_record, &part_type, &source_to_target, interner);
            let driven_parts = source_record
                .fields
                .iter()
                .filter(|entry| entry.sig.as_str() == "PNAM")
                .filter_map(|entry| match entry.value {
                    FieldValue::FormKey(part) => Some(part),
                    _ => None,
                })
                .filter(|part| source_to_target.contains_key(part) && matches!(part_type(*part), Some(4..=6)))
                .collect();
            let mut refs = target_preserved_face_part_refs(race_class);
            refs.extend(source_part_refs.iter().cloned());
            beast_face = Some(BeastFaceParts {
                eids: beast_face_part_eids(&eid, &format!("{:08X}", target_form_key.local)),
                source_part_refs,
                driven_parts,
            });
            refs
        } else {
            target_head_part_refs(race_class, &[])
        };
        let race_skin = matches!(
            source_face_kind,
            SkyrimHumanoidFaceKind::Argonian | SkyrimHumanoidFaceKind::Khajiit | SkyrimHumanoidFaceKind::PreservedHead
        )
        .then(|| {
            read_record(source_handle_id, &form_key_to_read_str(&source_race, interner), &schema_source, interner)
                .ok()
                .and_then(|race| field_form_key(&race, "WNAM"))
                .filter(|skin| !is_skyrim_human_skin(*skin, interner))
        })
        .flatten();
        let human_body = race_skin.is_none();
        if let Some(skin) = race_skin.map(|race_skin| field_form_key(&source_record, "WNAM").unwrap_or(race_skin)) {
            let target_skin = match race_skins.entry((skin, source_race)) {
                std::collections::hash_map::Entry::Occupied(known) => *known.get(),
                std::collections::hash_map::Entry::Vacant(slot) => {
                    let read_source = |key: FormKey| read_record(source_handle_id, &form_key_to_read_str(&key, interner), &schema_source, interner).ok();
                    let mut target_skin = source_to_target.get(&skin).copied();
                    let own_addons = read_source(skin).and_then(|record| own_race_addons(&record, source_race, read_source));
                    if let (Some(shared), Some(own_addons)) = (target_skin, own_addons) {
                        let record = read_record(target_handle_id, &form_key_to_read_str(&shared, interner), &schema_target, interner)
                            .map_err(|error| PhaseError::Internal(format!("read converted skin: {error}")))?;
                        let addons: Vec<FormKey> = own_addons.iter().filter_map(|addon| source_to_target.get(addon).copied()).collect();
                        let state = ctx.run.mapper_state.as_mut().ok_or_else(|| PhaseError::Internal("race skins require mapper state".into()))?;
                        let mut mapper = FormKeyMapper::from_state(state, interner);
                        let identity = |key: FormKey| form(interner.resolve(key.plugin).unwrap_or(""), key.local).to_string();
                        let key = allocate_head_part(&mut mapper, "ARMO.race_skin", format!("{}|{}", identity(skin), identity(source_race)))?;
                        let name = |sym: Option<Sym>| sym.and_then(|sym| interner.resolve(sym)).unwrap_or("").to_string();
                        let eid = format!("{}{}", name(record.eid), name(read_source(source_race).and_then(|race| race.eid)));
                        race_skin_records.push(race_skin_record(record, key, &eid, &addons, interner));
                        target_skin = Some(key);
                    }
                    *slot.insert(target_skin)
                }
            };
            if let Some(target_skin) = target_skin {
                apply_beast_race_skin(&mut target_record, target_skin);
            }
        }
        let body_weight = extract_skyrim_body_weight(&source_record);
        let source_hair_color = None;

        if matches!(race_class, RaceClass::ChildMale | RaceClass::ChildFemale) {
            apply_race_default_fields(
                &mut target_record,
                &hair_table,
                None,
                race_class,
                body_weight,
                source_hair_color,
                &pnam_refs_target,
                interner,
            );
            records_to_replace.push(target_record);
            records_dropped += 1;
            completed += 1;
            continue;
        }

        let source_plugin_name = interner
            .resolve(source_form_key.plugin)
            .unwrap_or("")
            .to_string();
        let source_formid_hex = format!("{:08X}", source_form_key.local);
        let Some(source_facegeom) =
            find_skyrim_facegeom_nif(&source_extracted, &source_plugin_name, &source_formid_hex)
        else {
            apply_race_default_fields(
                &mut target_record,
                &hair_table,
                None,
                race_class,
                body_weight,
                source_hair_color,
                &pnam_refs_target,
                interner,
            );
            records_to_replace.push(target_record);
            records_dropped += 1;
            completed += 1;
            continue;
        };

        bake_jobs.push(SkyrimFaceBakeJob {
            target_record,
            source_facegeom,
            source_face_kind,
            race_class,
            body_weight,
            source_hair_color,
            pnam_refs_target,
            human_body,
            beast_face,
            formid_hex: format!("{:08X}", target_form_key.local),
            source_npc: form(&source_plugin_name, source_form_key.local).to_string(),
            eid,
        });
    }

    let mut profiles = HashMap::new();
    for race_class in bake_jobs.iter().map(|job| job.race_class) {
        profiles.entry(race_class).or_insert_with(|| {
            load_skyrim_face_bake_profile(race_class, &target_extracted, &target_face_assets)
        });
    }
    let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
        phase: "convert_face",
        level: LogLevel::Info,
        message: format!(
            "convert_face: baking {} Skyrim NPC assets with {} worker(s)",
            bake_jobs.len(),
            rayon::current_num_threads()
        ),
    });

    let completed = AtomicU32::new(completed);
    let event_tx = ctx.run.event_tx.clone();
    let cancel = ctx.cancel;
    let mod_path = ctx.mod_path.to_path_buf();
    let bake_results = bake_jobs
        .par_iter()
        .map(|job| {
            let result = if cancel.load(Ordering::Relaxed) {
                Err(ConversionError::Cancelled)
            } else {
                match (profiles.get(&job.race_class), translation_maps_dir.as_deref()) {
                    (Some(Ok(profile)), Some(translation_maps_dir)) => attempt_preserved_skyrim_face_bake_cached(
                        &job.formid_hex,
                        &job.source_facegeom,
                        &mod_path,
                        &output_plugin_name,
                        profile,
                        job.source_face_kind,
                        job.beast_face.as_ref().map(|parts| &parts.eids),
                        translation_maps_dir,
                        job.human_body,
                    ),
                    (_, None) => Err(ConversionError::InvalidData("Skyrim FaceGeom requires translation_maps_dir".into())),
                    (Some(Err(error)), _) => Err(error.clone()),
                    (None, _) => Err(ConversionError::Missing(format!("missing cached profile for {:?}", job.race_class))),
                }
            };
            let current = completed.fetch_add(1, Ordering::Relaxed) + 1;
            let _ = event_tx.try_send(PhaseEvent::Progress {
                phase: "convert_face",
                current,
                total,
                item: Some(job.eid.clone()),
            });
            result
        })
        .collect::<Vec<_>>();

    ctx.check_cancel()?;
    let palette_failures = publish_skyrim_head_part_palettes(&source_extracted, &mod_path);
    for failure in palette_failures.iter().take(5) {
        eprintln!("[convert_face] WARN: Skyrim head-part palette diffuse: {failure}");
    }
    warnings += palette_failures.len() as u32;
    let mut records_changed = 0u32;
    let mut beast_face_part_records = Vec::new();
    let anim_tris = anim_tri::AnimTris::new(ctx.mod_path.join("data"), anim_tri::out_dir(&output_plugin_name));
    let mut retargeted_parts = HashSet::new();
    let interner = &ctx.run.interner;
    for (job, bake_result) in bake_jobs.into_iter().zip(bake_results) {
        let mut target_record = job.target_record;
        match bake_result {
            Ok(result) => {
                let mut pnam_refs = job.pnam_refs_target.clone();
                if let Some(beast_face) = &job.beast_face {
                    let state = ctx.run.mapper_state.as_mut().ok_or_else(|| {
                        PhaseError::Internal("beast head parts require mapper state".into())
                    })?;
                    let mut mapper = FormKeyMapper::from_state(state, interner);
                    let female = matches!(job.race_class, RaceClass::HumanFemale);
                    pnam_refs = beast_face.source_part_refs.clone();
                    let first = beast_face_part_records.len();
                    for slot in 0..3 {
                        let identity = format!("{}|{}", job.source_npc, BEAST_FACE_PART_SUFFIXES[slot]);
                        let key = allocate_head_part(&mut mapper, "HDPT.beast_slot", identity)?;
                        pnam_refs.insert(
                            slot,
                            (interner.resolve(key.plugin).unwrap_or("").to_string(), format!("{:06X}", key.local)),
                        );
                        beast_face_part_records.push(beast_face_part_record(
                            key,
                            &beast_face.eids[slot],
                            &beast_face_part_relpath(&output_plugin_name, &job.formid_hex, slot),
                            BEAST_FACE_PART_TYPES[slot],
                            female,
                            interner,
                        ));
                    }
                    let mut eye_parts_record = None;
                    if result.eye_parts.is_some() {
                        let key = allocate_head_part(&mut mapper, "HDPT.beast_slot", format!("{}|EyeParts", job.source_npc))?;
                        // Misc, an extra part of the eyes as FO4's lashes are (HDPT DATA 8: IsExtraPart).
                        let mut record = beast_face_part_record(
                            key,
                            &beast_eye_parts_eid(&beast_face.eids[1]),
                            &beast_eye_parts_relpath(&output_plugin_name, &job.formid_hex),
                            0,
                            female,
                            interner,
                        );
                        if let Some(FieldEntry { value: FieldValue::Uint(flags), .. }) = record.fields.iter_mut().find(|entry| entry.sig.as_str() == "DATA") {
                            *flags |= 8;
                        }
                        beast_face_part_records[first + 1]
                            .fields
                            .push(FieldEntry { sig: conv_legacy_model::ids::SubrecordSig(*b"HNAM"), value: FieldValue::FormKey(key) });
                        eye_parts_record = Some(beast_face_part_records.len());
                        beast_face_part_records.push(record);
                    }
                    // Facial animation: the source head and mouth HDPTs' tris, with FO4 morph names.
                    let source_tri = |slot: usize| {
                        let eid = result.face_part_sources[slot].as_deref()?;
                        let (_, json) = esp_authoring_core::plugin_runtime::plugin_handle_read_authoring_record_by_editor_id_and_signature_json(
                            source_handle_id, eid, "HDPT",
                        )
                        .ok()??;
                        anim_tri::hdpt_tri_filename(&json).map(|tri| source_extracted.join("meshes").join(tri.replace('\\', "/")))
                    };
                    if let Some(head_tri) = source_tri(0) {
                        let mouth_tri = source_tri(2);
                        let parts: Vec<&Path> = mouth_tri.iter().map(PathBuf::as_path).collect();
                        let fo4_head = anim_tri::fo4_head_tri(&target_extracted, female);
                        if let Some((head, mouth)) = anim_tris.get(&head_tri, &parts, &fo4_head, [1.0; 3]) {
                            anim_tri::add_tri_part(&mut beast_face_part_records[first], &head, interner);
                            if let Some(Some(mouth)) = mouth.first() {
                                anim_tri::add_tri_part(&mut beast_face_part_records[first + 2], mouth, interner);
                            }
                        }
                        // The lashes ride the lids: FO4 animates a worn extra part only through its own Tri.
                        if let (Some(index), Some(mesh)) = (eye_parts_record, &result.eye_parts)
                            && let Some(tri) = anim_tris.face_part(&head_tri, &fo4_head, [1.0; 3], &format!("{}_eyeparts", job.formid_hex), None, || Some(mesh.clone()))
                        {
                            anim_tri::add_tri_part(&mut beast_face_part_records[index], &tri, interner);
                        }
                        // Facial hair, scars and brows, with their extra parts, follow the face too.
                        // Their translated HDPTs are shared, so the first NPC wearing one decides.
                        let read_source = |part: FormKey| read_record(source_handle_id, &form_key_to_read_str(&part, interner), &schema_source, interner).ok();
                        for part in &beast_face.driven_parts {
                            let Some(source) = read_source(*part) else { continue };
                            let extras: Vec<_> = source
                                .fields
                                .iter()
                                .filter_map(|entry| match entry.value {
                                    FieldValue::FormKey(extra) if entry.sig.as_str() == "HNAM" => read_source(extra).map(|record| (extra, record)),
                                    _ => None,
                                })
                                .collect();
                            for (part, source) in std::iter::once((*part, source)).chain(extras) {
                                let (Some(target), Some(tri)) = (source_to_target.get(&part).copied(), anim_tri::tri_part_filename(&source, interner)) else { continue };
                                if !retargeted_parts.insert(target) {
                                    continue;
                                }
                                let tri = source_extracted.join("meshes").join(tri.replace('\\', "/"));
                                let stem = tri.file_stem().and_then(|stem| stem.to_str()).unwrap_or("part").to_ascii_lowercase();
                                let Some(anim) = anim_tris.face_part(&head_tri, &fo4_head, [1.0; 3], &stem, Some(&tri), || None) else { continue };
                                let Ok(mut record) = read_record(target_handle_id, &form_key_to_read_str(&target, interner), &schema_target, interner) else { continue };
                                anim_tri::add_tri_part(&mut record, &anim, interner);
                                records_to_replace.push(record);
                            }
                        }
                    }
                }
                replace_face_fields_in_record(
                    &mut target_record,
                    &pnam_refs,
                    job.body_weight,
                    job.source_hair_color,
                    job.race_class,
                    interner,
                );
                if let Some(color) = result.hair_color {
                    set_hair_color(&mut target_record, color, interner);
                }
                if let Some(tone) = result.skin_tone.filter(|_| job.human_body) {
                    set_skin_tone(&mut target_record, tone, job.race_class);
                }
                records_changed += 1;
            }
            Err(error) => {
                eprintln!(
                    "[convert_face] WARN [{}] Skyrim bake failed: {error}",
                    job.eid
                );
                apply_race_default_fields(
                    &mut target_record,
                    &hair_table,
                    None,
                    job.race_class,
                    job.body_weight,
                    job.source_hair_color,
                    &job.pnam_refs_target,
                    interner,
                );
                records_dropped += 1;
                warnings += 1;
            }
        }
        records_to_replace.push(target_record);
    }

    for record in race_skin_records {
        crate::target_write::add_record_native(target_handle_id, record, &schema_target, interner)
            .map_err(|error| PhaseError::Internal(format!("write race skin: {error}")))?;
    }
    for record in beast_face_part_records {
        crate::target_write::add_record_native(target_handle_id, record, &schema_target, interner)
            .map_err(|error| PhaseError::Internal(format!("write beast head part: {error}")))?;
    }
    replace_records_native(
        target_handle_id,
        records_to_replace,
        &schema_target,
        interner,
    )
    .map_err(|error| PhaseError::Internal(format!("batch write Skyrim NPC faces: {error}")))?;
    if let Some(translation_maps) = &translation_maps_dir {
        warnings += run_race_heads(ctx, &source_extracted, &target_extracted, &output_plugin_name, translation_maps, &source_to_target, &anim_tris)?;
    }
    let skinned_addons = skyrim_skin::name_addon_skins(ctx, &source_extracted, &output_plugin_name, &source_to_target)?;
    let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
        phase: "convert_face",
        level: LogLevel::Info,
        message: format!(
            "convert_face: {records_changed} Skyrim faces baked, {records_dropped} defaulted, {skinned_addons} armor addons given Skyrim's skin texture, {warnings} warnings"
        ),
    });
    Ok(PhaseReport {
        records_changed,
        records_dropped,
        warnings,
        ..Default::default()
    })
}

/// The player's race heads (`race_heads`) and their records; returns how many parts failed.
fn run_race_heads<S: std::hash::BuildHasher>(
    ctx: &mut PhaseCtx<'_>,
    source: &Path,
    target: &Path,
    plugin: &str,
    translation_maps: &Path,
    source_to_target: &HashMap<FormKey, FormKey, S>,
    tris: &anim_tri::AnimTris,
) -> Result<u32, PhaseError> {
    // A mod that edits one of the races converts on top of a base that has their heads.
    if ctx.run.config.user_mod {
        return Ok(0);
    }
    ctx.check_cancel()?;
    let run = &mut *ctx.run;
    let masters: Vec<(Sym, u64)> = run.target_master_handles().map(|(name, handle)| (run.interner.intern(name), handle)).collect();
    let interner = &run.interner;
    let internal = |error: String| PhaseError::Internal(format!("race heads: {error}"));
    let read = |handle: u64, schema, key: FormKey| read_record(handle, &form_key_to_read_str(&key, interner), schema, interner).ok();
    let keys = |handle: u64, sig: &str| {
        iter_form_keys_of_sig(handle, SigCode::from_str(sig).expect("signature"), interner).map_err(|error| internal(error.to_string()))
    };
    let mut fo4_parts = Vec::new();
    for (own, handle) in masters {
        fo4_parts.extend(keys(handle, "HDPT")?.into_iter().filter(|key| key.plugin == own));
    }
    let contexts = &run.target_master_record_contexts;
    let (target_handle, source_handle) = (run.target_handle_id, run.source_handle_id);
    let schema = &run.schema_target;
    let fo4 = |key: FormKey| crate::run::read_target_record_if_available(interner, plugin, target_handle, contexts, schema, key).ok().flatten();
    let skyrim = |key: FormKey| read(source_handle, &run.schema_source, key);
    let converted = |key: FormKey| read(target_handle, schema, source_to_target.get(&key).copied()?);
    let state = run.mapper_state.as_mut().ok_or_else(|| internal("no mapper state".into()))?;
    let mut mapper = FormKeyMapper::from_state(state, interner);
    let built = race_heads::Build {
        source,
        target,
        mod_path: ctx.mod_path,
        plugin,
        translation_maps,
        interner,
        tris,
        fo4: &fo4,
        fo4_parts,
        skyrim: &skyrim,
        skyrim_races: keys(source_handle, "RACE")?,
        skyrim_parts: keys(source_handle, "HDPT")?,
        converted: &converted,
        allocate: &mut |kind, identity| allocate_head_part(&mut mapper, kind, identity),
    }
    .run()?;
    for failure in &built.failures {
        eprintln!("[convert_face] WARN race heads: {failure}");
    }
    for record in built.records {
        crate::target_write::add_record_native(target_handle, record, schema, interner).map_err(|error| internal(error.to_string()))?;
    }
    run.race_looks = built.looks;
    Ok(built.failures.len() as u32)
}

impl Phase for ConvertFacePhase {
    fn name(&self) -> &'static str {
        "convert_face"
    }

    fn run(&self, ctx: &mut PhaseCtx<'_>) -> Result<PhaseReport, PhaseError> {
        if ctx.run.source == crate::game::Game::SkyrimSe {
            return run_skyrim_face_phase(ctx);
        }
        let p = ctx.params;

        let auto_discover_npcs = p.get("npc_form_keys").is_none();
        let requested_npc_form_keys: Vec<String> = p
            .get("npc_form_keys")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_default();

        let source_extracted = p
            .get("source_extracted")
            .and_then(|v| v.as_str())
            .map(PathBuf::from)
            .unwrap_or_else(|| ctx.source_extracted_dir.to_path_buf());

        let target_extracted: PathBuf = p
            .get("target_extracted")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .or_else(|| ctx.target_extracted_dir.map(|p| p.to_path_buf()))
            .unwrap_or_else(|| PathBuf::from("/nonexistent"));
        // A user mod's own head models and their tris are loose in its folder, not in the base game's archives.
        let additional_source_roots = ctx.run.config.additional_source_asset_roots.clone();
        let source_roots: Vec<&Path> =
            std::iter::once(source_extracted.as_path()).chain(additional_source_roots.iter().map(PathBuf::as_path)).collect();
        let target_face_assets = TargetFaceAssets::from_params(p);
        let face_resources = FaceResourcePaths::from_params(p);
        let fo4_morph_faces = p.get("fo4_morph_faces").and_then(|v| v.as_bool()).unwrap_or(false);
        let wear_fo4_hair = p.get("fo4_hair").and_then(|v| v.as_bool()).unwrap_or(false);
        // Per race: the chargen model, the FNV→FO4 correspondence and FNV's race head on FO4's (`fnv_race_head_offsets`).
        let mut morph_models = MorphModels::new();
        let mut morph_fits = Vec::<MorphFit>::new();
        let mut scalp_fits = HashMap::<(RaceClass, SourceHeadProfile), Option<Arc<legacy_parts::ScalpFit>>>::new();
        let mut face_fits = HashMap::<(RaceClass, SourceHeadProfile), Option<Arc<FaceFit>>>::new();
        // Face-morph NPCs waiting on their converted FNV hair and beards: (index in `records_to_replace`, part, FO4 fallback).
        let mut morph_parts = Vec::<(usize, LegacyPartKey, Option<HairRef>)>::new();
        let mut egms = HashMap::new();

        let output_plugin_name = p
            .get("output_plugin_name")
            .and_then(|v| v.as_str())
            .unwrap_or("Output.esp")
            .to_string();

        let hair_table_yaml = if let Some(path) = p
            .get("hair_table_path")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
        {
            source_vfs::read_to_string(path)
                .map_err(|e| PhaseError::BadParams(format!("hair_table_path: {e}")))?
        } else {
            EMBEDDED_HAIR_LOOKUP_YAML.to_string()
        };
        let hair_table = HairTable::load(&hair_table_yaml)
            .map_err(|e| PhaseError::Internal(format!("hair_table: {e}")))?;

        let source_handle_id = ctx.run.source_handle_id;
        let target_handle_id = ctx.run.target_handle_id;
        let schema_source = ctx.run.schema_source.clone();
        let schema_target = ctx.run.schema_target.clone();
        let mod_path = ctx.mod_path.to_path_buf();
        let oblivion = ctx.run.source == crate::game::Game::Oblivion;
        // A user mod's NPCs wear base-game races, eyes, hair and head parts its own plugin does not hold.
        let base_masters = ctx
            .run
            .config
            .user_mod_base_masters
            .iter()
            .rev()
            .map(|path| crate::run::OwnedPluginHandle::load_index(path, ctx.run.source.as_str()))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| PhaseError::Internal(format!("user mod base masters: {error}")))?;
        let source_handles: Vec<u64> =
            std::iter::once(source_handle_id).chain(base_masters.iter().map(crate::run::OwnedPluginHandle::id)).collect();
        let source_to_target = ctx
            .run
            .mapper_state
            .as_ref()
            .map(|state| state.source_to_target.clone())
            .unwrap_or_default();
        let mut npc_form_keys = if auto_discover_npcs {
            iter_form_keys_of_sig(
                source_handle_id,
                SigCode::from_str("NPC_").expect("NPC_ signature"),
                &ctx.run.interner,
            )
            .map_err(|error| PhaseError::Internal(error.to_string()))?
        } else {
            requested_npc_form_keys
                .iter()
                .filter_map(|value| {
                    parse_form_key_str(value, &ctx.run.interner).map(|(_, key)| key)
                })
                .collect()
        };
        npc_form_keys.retain(|key| source_to_target.contains_key(key));
        npc_form_keys.sort_by_key(|key| key.local);

        let mut records_changed: u32 = 0;
        let mut records_dropped: u32 = 0;
        let mut warnings: u32 = 0;
        let mut bake_jobs = Vec::new();
        let mut records_to_replace = Vec::new();
        let mut legacy_face_parts = HashMap::<LegacyPartKey, Option<Arc<FacePartAsset>>>::new();
        let mut profiles = HashMap::new();
        let mut generated_parts = Vec::<(usize, Record)>::new();
        let mut completed = 0u32;
        let mut pending = Vec::new();
        let mut part_tasks = Vec::new();
        // One BC7 encoder for the whole run; the GPU encoder errors instead of falling back mid-run.
        let mut inputs = legacy_parts::SharedFaceInputs::new(directxtex_native::gpu_available());
        inputs.spill = ctx.run.output_sink.clone().filter(|sink| sink.loose.enabled && sink.ba2.as_ref().is_some_and(|ba2| !ba2.is_stream_mode()));
        if inputs.spill.is_some() {
            // Duplicate target IDs can race the loose write against another job's spill stamp. Reconcile those files at pack time.
            let mut target_ids = HashSet::new();
            for source in &npc_form_keys {
                let target = source_to_target[source].local;
                if !target_ids.insert(target) {
                    let diffuse = facetint_relpath(&output_plugin_name, &format!("{target:08X}"));
                    for suffix in ["_d.dds", "_msn.dds", "_head_msn.dds", "_s.dds"] {
                        inputs.loose_only.insert(mod_path.join("data").join(diffuse.replace("_d.dds", suffix)));
                    }
                }
            }
        }
        let anim_tris = anim_tri::AnimTris::new(ctx.mod_path.join("data"), anim_tri::out_dir(&output_plugin_name));
        let bc7_encoder = if inputs.gpu_bc7 { "gpu" } else { "cpu_ispc" };
        let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
            phase: self.name(),
            level: LogLevel::Info,
            message: format!("convert_face: BC7 face textures encode on {bc7_encoder}"),
        });

        let total = npc_form_keys.len() as u32;

        let _ = ctx.run.event_tx.try_send(PhaseEvent::Progress {
            phase: self.name(),
            current: 0,
            total,
            item: None,
        });

        let npc_origins = legacy_npc_origins(&ctx.run.config.legacy_runtime_origins);
        for source_form_key in &npc_form_keys {
            ctx.check_cancel()?;

            let interner = &ctx.run.interner;
            let fk_str = form_key_to_read_str(source_form_key, interner);
            let Some(target_form_key) = source_to_target.get(source_form_key).copied() else {
                warnings += 1;
                continue;
            };
            let target_fk_str = form_key_to_read_str(&target_form_key, interner);

            let source_record =
                match read_record(source_handle_id, &fk_str, &schema_source, interner) {
                    Ok(r) => r,
                    Err(e) => {
                        eprintln!("[convert_face] WARN: cannot read source NPC {fk_str}: {e}");
                        warnings += 1;
                        completed += 1;
                        let _ = ctx.run.event_tx.try_send(PhaseEvent::Progress {
                            phase: self.name(),
                            current: completed,
                            total,
                            item: Some(fk_str),
                        });
                        continue;
                    }
                };

            let eid = source_record
                .eid
                .and_then(|sym| interner.resolve(sym))
                .unwrap_or("")
                .to_string();

            let is_female = extract_is_female(&source_record);
            let source_race = extract_rnam_form_key(&source_record);
            let read_source = |key: FormKey| {
                read_source_record(&source_handles, &form_key_to_read_str(&key, interner), &schema_source, interner).ok()
            };
            let source_race_record = source_race.and_then(read_source);
            let coefficients =
                npc_face_geometry_coefficients(&source_record, source_race_record.as_ref(), is_female).unwrap_or_default();
            let face_models = source_race_record
                .as_ref()
                .map(|race| legacy_parts::race_face_models(race, is_female, interner))
                .unwrap_or_default();
            let mapped_race = source_race.and_then(|race| source_to_target.get(&race).copied());
            let race_class = match classify_mapped_race(mapped_race, is_female) {
                // Every Oblivion NPC is FO4's HumanRace (`oblivion::actors`); its source RACE stays unmapped.
                RaceClass::Unknown if oblivion => if is_female { RaceClass::HumanFemale } else { RaceClass::HumanMale },
                RaceClass::Unknown => source_race
                    .map(|race| classify_source_race(&format!("{:06X}", race.local), is_female))
                    .unwrap_or(RaceClass::Unknown),
                class => class,
            };
            let source_head_profile = match face_models.iter().find(|model| model.index == 0) {
                Some(head) if oblivion => SourceHeadProfile::Tes4(interner.intern(&head.model.to_ascii_lowercase())),
                _ => classify_source_head_profile(source_race, race_class),
            };
            let old = !oblivion && is_old_race(source_race, race_class);
            let source_head_diffuse = face_models
                .iter()
                .find(|model| model.index == 0)
                .and_then(|head| head.icon.as_deref())
                .and_then(|texture| find_source_texture(&source_roots, texture));
            let eye_texture = field_form_key(&source_record, "ENAM")
                .and_then(read_source)
                .and_then(|eyes| field_strings(&eyes, "ICON", interner).next().map(str::to_string));

            let mut target_record =
                match read_record(target_handle_id, &target_fk_str, &schema_target, interner) {
                    Ok(r) => r,
                    Err(_) => {
                        warnings += 1;
                        completed += 1;
                        let _ = ctx.run.event_tx.try_send(PhaseEvent::Progress {
                            phase: self.name(),
                            current: completed,
                            total,
                            item: Some(eid),
                        });
                        continue;
                    }
                };

            apply_age_fields(&mut target_record, race_class, old, interner);
            let body_weight = extract_nam7_weight(&source_record);
            let source_hair_color = extract_hclr_rgb(&source_record, interner);
            let hair_ref_source = extract_hnam_ref(&source_record, interner);
            let mut part_keys = Vec::new();
            let head_frame = profiles
                .entry((race_class, source_head_profile))
                .or_insert_with(|| {
                    load_face_bake_profile(
                        race_class,
                        source_head_profile,
                        &face_models,
                        &source_roots,
                        &target_extracted,
                        &target_face_assets,
                        &face_resources,
                    )
                })
                .as_ref()
                .ok()
                .map(|profile| profile.frame);
            if fo4_morph_faces
                && matches!(race_class, RaceClass::HumanMale | RaceClass::HumanFemale | RaceClass::GhoulMale | RaceClass::GhoulFemale)
                && !matches!(source_head_profile, SourceHeadProfile::Tes4(_))
                && should_attempt_bake(race_class, &coefficients)
                && let Some(frame) = head_frame
            {
                let fitted = morph_models
                    .entry(race_class)
                    .or_insert_with(|| {
                        // The base head the correspondence lands on, as `load_face_bake_profile` finds it.
                        let head = target_face_assets
                            .head(race_class)
                            .map(Path::to_path_buf)
                            .or_else(|| find_target_base_head_nif(&target_extracted, race_class))
                            .ok_or_else(|| ConversionError::Missing(format!("target base head NIF for {race_class:?}")))?;
                        let mesh = load_fo4_head_mesh(&head)?;
                        let shipped = face_resources
                            .correspondence(race_class)
                            .ok_or_else(|| ConversionError::Missing(format!("correspondence for {race_class:?}")))
                            .and_then(Correspondence::load)?;
                        morph_fit_inputs(&target_extracted, &source_roots, race_class, &mesh, &shipped)
                    })
                    .as_ref()
                    .map_err(Clone::clone)
                    .and_then(|(model, correspondence, race_head)| {
                        let head = find_source_head_nif(&source_roots, race_class, source_head_profile)
                            .ok_or_else(|| ConversionError::Missing(format!("source head NIF for {race_class:?}")))?;
                        let (deviation, source) = fo4_morph_face_offsets(&head, &coefficients, &frame, correspondence, &mut egms)?;
                        if deviation.len() != model.vertex_count() {
                            return Err(ConversionError::InvalidData(format!(
                                "{} correspondence samples for a {}-vertex FO4 head",
                                deviation.len(),
                                model.vertex_count()
                            )));
                        }
                        let offsets: Vec<[f32; 3]> =
                            deviation.iter().zip(race_head).map(|(npc, race)| std::array::from_fn(|axis| npc[axis] + race[axis])).collect();
                        Ok((offsets, source))
                    });
                match fitted {
                    Ok((offsets, source)) => {
                        let mut parts = target_head_part_refs(race_class, &[]);
                        if let Some(eyes) = field_form_key(&source_record, "ENAM").and_then(read_source).and_then(|eyes| fo4_eyes(&eyes, race_class, interner)) {
                            let default = format!("{:06X}", if race_class.is_female() { FO4_FEMALE_DEFAULT_EYES } else { FO4_MALE_DEFAULT_EYES });
                            parts.iter_mut().filter(|part| part.1 == default).for_each(|part| part.1 = format!("{eyes:06X}"));
                        }
                        // The NPC's FNV hair as its own FO4 head part, one per style and head; the FO4 style named like it if that part fails or the run asks for FO4 hair.
                        // Ghouls keep theirs: FO4 has no ghoul hair.
                        let fo4_hair = hair_table.fo4_style(hair_ref_source.as_ref(), race_class);
                        let takes_fo4_hair = wear_fo4_hair && matches!(race_class, RaceClass::HumanMale | RaceClass::HumanFemale);
                        let fnv_hair = hair_ref_source.as_ref().filter(|_| !takes_fo4_hair).and_then(|hair| {
                            let local = u32::from_str_radix(hair.object_id.trim_start_matches("0x"), 16).ok()?;
                            let part = read_source(FormKey { plugin: interner.intern(&hair.plugin), local }).filter(|part| part.sig.0 == *b"HAIR")?;
                            let reference = hair_table.lookup(Some(hair), race_class).and_then(|fo4| target_hair_spec(&fo4))?;
                            Some((hair, part, reference))
                        });
                        match fnv_hair {
                            Some((hair, part, reference)) => {
                                let cache_key = LegacyPartKey {
                                    part_name: hair.normalize_key(),
                                    race_class,
                                    source_head_profile,
                                    npc: None,
                                    from_composite: false,
                                };
                                if !legacy_face_parts.contains_key(&cache_key) {
                                    let state = ctx.run.mapper_state.as_mut().ok_or_else(|| {
                                        PhaseError::Internal("head parts require mapper state".into())
                                    })?;
                                    let mut mapper = FormKeyMapper::from_state(state, interner);
                                    let (key, hat_key) = allocate_legacy_part(&mut mapper, &cache_key, true, interner)?;
                                    part_tasks.push(PartTask {
                                        cache_key: cache_key.clone(),
                                        repeat_type: false,
                                        part,
                                        key,
                                        hat_key,
                                        race_class,
                                        reference,
                                        head_frame,
                                        scalp: scalp_fits
                                            .entry((race_class, source_head_profile))
                                            .or_insert_with(|| {
                                                morph_scalp_fit(&source_roots, &target_extracted, &target_face_assets, race_class, source_head_profile, &frame)
                                                    .map_err(|error| eprintln!("[convert_face] WARN: {race_class:?} hair keeps its source head's scalp: {error}"))
                                                    .ok()
                                                    .map(Arc::new)
                                            })
                                            .clone(),
                                        face: None,
                                        extra_parts: hair_table
                                            .fo4_hairlines(fo4_hair.as_ref())
                                            .iter()
                                            .map(|&local| FormKey { plugin: interner.intern("Fallout4.esm"), local })
                                            .collect(),
                                        morph: None,
                                        head_tri: None,
                                        eid: eid.clone(),
                                    });
                                    legacy_face_parts.insert(cache_key.clone(), None);
                                }
                                morph_parts.push((records_to_replace.len(), cache_key, fo4_hair));
                            }
                            None => parts.extend(fo4_hair.map(|hair| (hair.plugin, hair.object_id))),
                        }
                        // The NPC's FNV beards as their own FO4 head parts, one per style and head like the hair, riding FO4's runtime head as vanilla beards do
                        // (`FaceFit`); the FO4 beard the bake skins them from if a part fails.
                        for (index, (key, part, from_composite, reference)) in morph_beards(&source_record, race_class, interner, &read_source).into_iter().enumerate() {
                            let beard_profile = beard_head_profile(&part, race_class, interner);
                            let Some(beard_frame) = profiles
                                .entry((race_class, beard_profile))
                                .or_insert_with(|| {
                                    load_face_bake_profile(race_class, beard_profile, &face_models, &source_roots, &target_extracted, &target_face_assets, &face_resources)
                                })
                                .as_ref()
                                .ok()
                                .map(|profile| profile.frame)
                            else {
                                parts.push((reference.plugin, format!("{:06X}", reference.local)));
                                continue;
                            };
                            let source = HairRef::from_key(key, interner);
                            let fallback = HairRef { plugin: reference.plugin.clone(), object_id: format!("{:06X}", reference.local) };
                            let face = face_fits
                                .entry((race_class, beard_profile))
                                .or_insert_with(|| {
                                    let Some(Ok((model, _, race_head))) = morph_models.get(&race_class) else { return None };
                                    morph_face_fit(&source_roots, &target_extracted, &target_face_assets, race_class, beard_profile, &beard_frame, model, race_head)
                                        .map_err(|error| eprintln!("[convert_face] WARN: {race_class:?} face-morph NPCs wear FO4 beards: {error}"))
                                        .ok()
                                        .map(Arc::new)
                                })
                                .clone();
                            let Some(face) = face else {
                                parts.push((fallback.plugin, fallback.object_id));
                                continue;
                            };
                            let repeat_type = index > 0;
                            let cache_key = LegacyPartKey {
                                // Apart from a bake NPC's unmorphed part of the same style, which rides its FNV head.
                                part_name: format!("{}|fo4head{}", source.normalize_key(), if repeat_type { "|misc" } else { "" }),
                                race_class,
                                source_head_profile: beard_profile,
                                npc: None,
                                from_composite,
                            };
                            if !legacy_face_parts.contains_key(&cache_key) {
                                if from_composite {
                                    inputs.collect_beard_textures(&part, &source_handles, &schema_source, interner);
                                }
                                let state = ctx.run.mapper_state.as_mut().ok_or_else(|| {
                                    PhaseError::Internal("head parts require mapper state".into())
                                })?;
                                let mut mapper = FormKeyMapper::from_state(state, interner);
                                let (key, _) = allocate_legacy_part(&mut mapper, &cache_key, false, interner)?;
                                part_tasks.push(PartTask {
                                    cache_key: cache_key.clone(),
                                    repeat_type,
                                    part,
                                    key,
                                    hat_key: None,
                                    race_class,
                                    reference,
                                    head_frame: Some(beard_frame),
                                    scalp: None,
                                    face: Some(face),
                                    extra_parts: Vec::new(),
                                    morph: None,
                                    head_tri: None,
                                    eid: eid.clone(),
                                });
                                legacy_face_parts.insert(cache_key.clone(), None);
                            }
                            morph_parts.push((records_to_replace.len(), cache_key, Some(fallback)));
                        }
                        apply_race_default_fields(
                            &mut target_record,
                            &hair_table,
                            hair_ref_source.as_ref(),
                            race_class,
                            body_weight,
                            source_hair_color,
                            &parts,
                            interner,
                        );
                        // The engine builds the head from the record only when no FaceGeom names it.
                        remove_baked_face_files(&ctx.mod_path.join("data"), &output_plugin_name, &format!("{:08X}", target_form_key.local));
                        records_to_replace.push(target_record);
                        morph_fits.push(MorphFit {
                            race_class,
                            old,
                            offsets,
                            source,
                            head_diffuse: source_head_diffuse,
                            source_npc: legacy_npc_origin(&npc_origins, *source_form_key, interner),
                            source_race: source_race.map(|race| race.local),
                        });
                        if morph_fits.len() == MORPH_FIT_BATCH {
                            finish_morph_faces(&mut records_to_replace, &mut morph_fits, &morph_models, &inputs, &source_roots);
                        }
                        records_changed += 1;
                        completed += 1;
                        let _ = ctx.run.event_tx.try_send(PhaseEvent::Progress { phase: self.name(), current: completed, total, item: Some(eid) });
                        continue;
                    }
                    Err(error) => {
                        eprintln!("[convert_face] WARN [{eid}] FO4 morph fit failed, keeping the FaceGen head: {error}");
                        warnings += 1;
                    }
                }
            }
            // Parts take the NPC's FaceGen through their own EGMs, so each NPC gets its own copy.
            let source_npc = form(interner.resolve(source_form_key.plugin).unwrap_or(""), source_form_key.local).to_string();
            let npc_morph = should_attempt_bake(race_class, &coefficients).then(|| source_npc.clone());
            let head_tri = face_models.iter().find(|model| model.index == 0).and_then(|head| legacy_source_tri(&source_roots, &head.model));
            let mut part_kinds = HashSet::new();
            let source_parts = source_bake_head_parts(&source_record, ctx.run.source == crate::game::Game::Fnv, interner, |key| {
                read_source_record(&source_handles, &form_key_to_read_str(&key, interner), &schema_source, interner)
                    .map_err(|error| error.to_string())
            });
            for SourceHeadPart { key, record: source_part, from_composite } in source_parts {
                let source = HairRef::from_key(key, interner);
                if from_composite && let Ok(part) = &source_part {
                    inputs.collect_beard_textures(part, &source_handles, &schema_source, interner);
                }
                let repeat_type = source_part
                    .as_ref()
                    .is_ok_and(|part| !part_kinds.insert(legacy_parts::part_kind(part, interner)));
                let part_name = if repeat_type { format!("{}|misc", source.normalize_key()) } else { source.normalize_key() };
                let cache_key = LegacyPartKey { part_name, race_class, source_head_profile, npc: npc_morph.clone(), from_composite };
                if !legacy_face_parts.contains_key(&cache_key) {
                    let reference = if source_part
                        .as_ref()
                        .is_ok_and(|part| part.sig.0 == *b"HAIR")
                    {
                        hair_table
                            .lookup(Some(&source), race_class)
                            .and_then(|hair| target_hair_spec(&hair))
                    } else if source_part.as_ref().is_ok_and(|part| legacy_parts::is_eyebrow(part, interner)) {
                        target_eyebrow_spec(race_class)
                    } else {
                        target_beard_spec(&source, race_class)
                    };
                    match (source_part, reference) {
                        (Ok(part), Some(reference)) => {
                            let state = ctx.run.mapper_state.as_mut().ok_or_else(|| {
                                PhaseError::Internal("head parts require mapper state".into())
                            })?;
                            let mut mapper = FormKeyMapper::from_state(state, interner);
                            let (key, hat_key) = allocate_legacy_part(&mut mapper, &cache_key, part.sig.0 == *b"HAIR" && !repeat_type, interner)?;
                            part_tasks.push(PartTask {
                                cache_key: cache_key.clone(),
                                repeat_type,
                                part,
                                key,
                                hat_key,
                                race_class,
                                reference,
                                head_frame,
                                scalp: None,
                                face: None,
                                extra_parts: Vec::new(),
                                morph: npc_morph.as_ref().map(|_| coefficients.clone()),
                                head_tri: head_tri.clone(),
                                eid: eid.clone(),
                            });
                        }
                        (Ok(_), None) => {}
                        (Err(error), _) => {
                            eprintln!("[convert_face] WARN [{eid}] {}", ConversionError::external(error));
                            warnings += 1;
                        }
                    }
                    legacy_face_parts.insert(cache_key.clone(), None);
                }
                part_keys.push(cache_key);
            }

            let source_origin = legacy_npc_origin(&npc_origins, *source_form_key, interner);
            pending.push((
                FaceBakeJob {
                    target_record,
                    coefficients,
                    race_class,
                    body_weight,
                    source_hair_color,
                    source_head_profile,
                    hair_ref_source,
                    pnam_refs_target: Vec::new(),
                    formid_hex: format!("{:08X}", target_form_key.local),
                    source_formid_hex: format!("{:08X}", source_origin.1),
                    source_plugin_name: source_origin.0,
                    source_race: source_race.map(|race| race.local),
                    source_npc,
                    source_head_diffuse,
                    eye_texture,
                    face_models,
                    eid,
                },
                part_keys,
            ));
        }

        finish_morph_faces(&mut records_to_replace, &mut morph_fits, &morph_models, &inputs, &source_roots);

        // Keys were allocated above in the serial (mapper) order. A morphed part belongs to one NPC: it converts inside that NPC's bake and is dropped
        // with it, so the parts never all sit in memory at once. Shared (unmorphed) parts convert up front.
        let mut owners = HashMap::<_, usize>::new();
        for (_, part_keys) in &pending {
            for key in part_keys.iter().filter(|key| key.npc.is_some()).collect::<HashSet<_>>() {
                *owners.entry(key.clone()).or_default() += 1;
            }
        }
        let worker_count = rayon::current_num_threads();
        let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
            phase: self.name(),
            level: LogLevel::Info,
            message: format!("convert_face: converting {} head parts with {worker_count} worker(s)", part_tasks.len()),
        });
        let part_names = legacy_part_names(part_tasks.iter().map(|task| &task.cache_key), &ctx.run.interner);
        let (owned, shared): (Vec<_>, Vec<_>) =
            part_tasks.into_iter().enumerate().partition(|(_, task)| owners.get(&task.cache_key) == Some(&1));
        let mut owned: HashMap<_, _> = owned.into_iter().map(|(index, task)| (task.cache_key.clone(), (index, task))).collect();
        let cancel = ctx.cancel;
        let interner = &ctx.run.interner;
        let head_parts_started = Instant::now();
        // Owned (morphed) parts convert inside their NPC's bake, so this row times the shared ones.
        let head_part_count = shared.len();
        let convert = |task: &PartTask| {
            if cancel.load(Ordering::Relaxed) {
                Err(ConversionError::Cancelled)
            } else {
                legacy_parts::convert_part(
                    &task.part,
                    &part_names[&task.cache_key],
                    task.key,
                    task.hat_key,
                    task.race_class,
                    &task.reference,
                    task.head_frame.as_ref(),
                    task.scalp.as_deref(),
                    task.face.as_deref(),
                    task.morph.as_deref(),
                    &source_roots,
                    &target_extracted,
                    &mod_path,
                    interner,
                    &inputs,
                    task.head_tri.as_deref().map(|head| (&anim_tris, head)),
                    task.cache_key.from_composite,
                )
                .map(|(asset, mut records)| {
                    if task.repeat_type {
                        legacy_parts::retype_as_misc(&mut records[0]);
                    }
                    legacy_parts::add_extra_parts(&mut records[0], &task.extra_parts);
                    if let Some(face) = &task.face {
                        face.add_tris(&mut records[0], &asset, &anim_tris, interner);
                    }
                    (asset, records)
                })
            }
        };
        let converted: Vec<_> = shared
            .into_par_iter()
            .map(|(index, task)| (index, task.cache_key.clone(), task.eid.clone(), convert(&task)))
            .collect();
        let parent = || ("parent".to_string(), serde_json::json!("convert_face"));
        ctx.run.event_tx.timing("convert_face:head_parts", head_parts_started.elapsed().as_secs_f64(),
            vec![parent(), ("parts".into(), serde_json::json!(head_part_count))]);
        ctx.check_cancel()?;
        for (index, cache_key, eid, result) in converted {
            match result {
                Ok((asset, records)) => {
                    generated_parts.extend(records.into_iter().map(|record| (index, record)));
                    legacy_face_parts.insert(cache_key, Some(Arc::new(asset)));
                }
                Err(error) => {
                    eprintln!("[convert_face] WARN [{eid}] {error}");
                    warnings += 1;
                }
            }
        }
        attach_morph_parts(&mut records_to_replace, morph_parts, &legacy_face_parts, interner);

        let interner = &ctx.run.interner;
        for (mut job, part_keys) in pending {
            if !job.race_class.is_bakeable() || !should_attempt_bake(job.race_class, &job.coefficients) {
                let parts = part_keys.iter().filter_map(|key| legacy_face_parts.get(key).cloned().flatten()).collect::<Vec<_>>();
                job.pnam_refs_target = target_head_part_refs(job.race_class, &parts);
                // Unbakeable race or zero coefficients: degrade to race defaults.
                records_dropped += 1;
                apply_race_default_fields(
                    &mut job.target_record,
                    &hair_table,
                    job.hair_ref_source.as_ref(),
                    job.race_class,
                    job.body_weight,
                    job.source_hair_color,
                    &job.pnam_refs_target,
                    interner,
                );
                records_to_replace.push(job.target_record);
                completed += 1;
                let _ = ctx.run.event_tx.try_send(PhaseEvent::Progress {
                    phase: self.name(),
                    current: completed,
                    total,
                    item: Some(job.eid),
                });
                continue;
            }
            let own_tasks = part_keys.iter().filter_map(|key| owned.remove(key)).collect::<Vec<_>>();
            bake_jobs.push((job, part_keys, own_tasks));
        }
        debug_assert!(owned.is_empty(), "every morphed part has a baked NPC");

        for (job, _, _) in &bake_jobs {
            profiles.entry((job.race_class, job.source_head_profile)).or_insert_with(|| {
                load_face_bake_profile(
                    job.race_class,
                    job.source_head_profile,
                    &job.face_models,
                    &source_roots,
                    &target_extracted,
                    &target_face_assets,
                    &face_resources,
                )
            });
        }

        let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
            phase: self.name(),
            level: LogLevel::Info,
            message: format!(
                "convert_face: baking {} NPC assets with {worker_count} worker(s)",
                bake_jobs.len()
            ),
        });

        let completed = AtomicU32::new(completed);
        let event_tx = ctx.run.event_tx.clone();
        let bake_started = Instant::now();
        let encode_before = FACE_ENCODE_NANOS.each_ref().map(|nanos| nanos.load(Ordering::Relaxed));
        let mut bake_results: Vec<_> = bake_jobs
            .par_iter()
            .map(|(job, part_keys, own_tasks)| {
                let baked = bake_legacy_job_with_parts(job, part_keys, own_tasks, &legacy_face_parts, &convert, |parts| {
                    if cancel.load(Ordering::Relaxed) {
                        return Err(ConversionError::Cancelled);
                    }
                    match profiles.get(&(job.race_class, job.source_head_profile)) {
                        Some(Ok(profile)) => attempt_legacy_face_bake(job, parts, profile, &source_roots, &mod_path, &output_plugin_name, &inputs),
                        Some(Err(error)) => Err(error.clone()),
                        None => Err(ConversionError::Missing(format!("missing cached profile for {:?}", job.race_class))),
                    }
                });
                let current = completed.fetch_add(1, Ordering::Relaxed) + 1;
                let _ = event_tx.try_send(PhaseEvent::Progress {
                    phase: "convert_face",
                    current,
                    total,
                    item: Some(job.eid.clone()),
                });
                baked
            })
            .collect();
        if let Some(error) = inputs.spill_error.get() {
            return Err(PhaseError::Internal(error.clone()));
        }
        let encode_seconds = |slot: usize| FACE_ENCODE_NANOS[slot].load(Ordering::Relaxed).saturating_sub(encode_before[slot]) as f64 / 1e9;
        let (bc7_encoded, bc7_reused) = inputs.bc7_counts();
        ctx.run.event_tx.timing("convert_face:bake", bake_started.elapsed().as_secs_f64(), vec![
            parent(),
            ("npcs".into(), serde_json::json!(bake_results.len())),
            ("bc5_encode_worker_seconds".into(), serde_json::json!(encode_seconds(0))),
            ("bc7_encode_worker_seconds".into(), serde_json::json!(encode_seconds(1))),
            ("bc7_encoder".into(), serde_json::json!(bc7_encoder)),
            ("bc7_encoded".into(), serde_json::json!(bc7_encoded)),
            ("bc7_reused".into(), serde_json::json!(bc7_reused)),
        ]);
        let records_started = Instant::now();

        ctx.check_cancel()?;
        for (index, result) in bake_results.iter_mut().flat_map(|baked| baked.part_records.drain(..)) {
            match result {
                Ok(record) => generated_parts.push((index, record)),
                Err(error) => {
                    eprintln!("[convert_face] WARN {error}");
                    warnings += 1;
                }
            }
        }
        generated_parts.sort_by_key(|(index, _)| *index);
        for (_, part) in generated_parts {
            crate::target_write::add_record_native(
                target_handle_id,
                part,
                &schema_target,
                &ctx.run.interner,
            )
            .map_err(|error| PhaseError::Internal(format!("write legacy head part: {error}")))?;
        }

        let interner = &ctx.run.interner;
        let mut runtime_face_part_records = Vec::new();
        let data_dir = ctx.mod_path.join("data");
        for ((job, _, _), baked) in bake_jobs.into_iter().zip(bake_results) {
            let mut target_record = job.target_record;
            match baked.result {
                Ok(result) => {
                    // The NPC's own face parts replace every vanilla FO4 face part.
                    let mut pnam_refs = baked.part_refs;
                    let state = ctx.run.mapper_state.as_mut().ok_or_else(|| {
                        PhaseError::Internal("runtime face head parts require mapper state".into())
                    })?;
                    let mut mapper = FormKeyMapper::from_state(state, interner);
                    let mut part_records = Vec::new();
                    for model in &job.face_models {
                        let Some(slot) = legacy_parts::face_slot(model.index) else { continue };
                        let identity = format!("{}|{}", job.source_npc, legacy_parts::FACE_SLOTS[slot].1);
                        let key = allocate_head_part(&mut mapper, "HDPT.face", identity)?;
                        part_records.push((model, runtime_face_part_records.len()));
                        runtime_face_part_records.push(beast_face_part_record(
                            key,
                            &legacy_parts::face_part_eid(&job.eid, &job.formid_hex, slot),
                            &legacy_parts::face_part_relpath(&output_plugin_name, &job.formid_hex, slot),
                            legacy_parts::FACE_SLOTS[slot].2,
                            job.race_class.is_female(),
                            interner,
                        ));
                        pnam_refs.push((interner.resolve(key.plugin).unwrap_or("").to_string(), format!("{:06X}", key.local)));
                    }
                    // Facial animation: the race head's FaceGen tri and its mouth, teeth and
                    // tongue tris (RACE INDX 0 head, 2-5 mouth parts), with FO4 morph names.
                    let source_tri = |model: &legacy_parts::FaceModel| legacy_source_tri(&source_roots, &model.model);
                    let head = part_records.iter().find(|(model, _)| model.index == 0);
                    let mouth_parts: Vec<_> = part_records
                        .iter()
                        .filter(|(model, _)| (2..=5).contains(&model.index))
                        .filter_map(|(model, record)| source_tri(model).map(|tri| (tri, *record)))
                        .collect();
                    if let (Some((head_model, head_record)), Some(Ok(profile))) =
                        (head, profiles.get(&(job.race_class, job.source_head_profile)))
                    {
                        let own_head_tri = source_tri(head_model);
                        // A mod head shipped without its tri takes the race class's vanilla head motion, fitted onto its own geometry like a beard's.
                        let head_tri = own_head_tri.clone().or_else(|| {
                            find_source_head_nif(&source_roots, job.race_class, job.source_head_profile)
                                .map(|nif| nif.with_extension("tri"))
                                .filter(|tri| source_vfs::is_file(&tri))
                        });
                        let parts: Vec<&Path> = mouth_parts.iter().map(|(tri, _)| tri.as_path()).collect();
                        let fo4_head = anim_tri::fo4_head_tri(&target_extracted, job.race_class.is_female());
                        let delta_scale = profile.frame.map(|axis| axis[0]);
                        if let Some(head_tri) = head_tri
                            && let Some((head, parts)) = anim_tris.get(&head_tri, &parts, &fo4_head, delta_scale)
                        {
                            let head = if own_head_tri.is_some() {
                                Some(head)
                            } else {
                                let model = legacy_parts::source_file(&source_roots, Path::new("Meshes").join(legacy_model_relative(&head_model.model)));
                                anim_tris.face_part(&head_tri, &fo4_head, delta_scale, &tri_stem(&head_model.model), None, || {
                                    legacy_parts::facegen_model_mesh(&model, profile.facegen_origin)
                                })
                            };
                            if let Some(head) = head {
                                anim_tri::add_tri_part(&mut runtime_face_part_records[*head_record], &head, interner);
                            }
                            for ((_, record), tri) in mouth_parts.iter().zip(parts) {
                                if let Some(tri) = tri {
                                    anim_tri::add_tri_part(&mut runtime_face_part_records[*record], &tri, interner);
                                }
                            }
                        }
                    }
                    replace_face_fields_in_record(
                        &mut target_record,
                        &pnam_refs,
                        job.body_weight,
                        job.source_hair_color,
                        job.race_class,
                        interner,
                    );
                    if let Some(tone) = result.skin_tone {
                        set_skin_tone(&mut target_record, tone, job.race_class);
                    }

                    records_to_replace.push(target_record);
                    records_changed += 1;
                }
                Err(e) => {
                    eprintln!("[convert_face] WARN [{}] bake failed: {e}", job.eid);
                    warnings += 1;
                    // A FaceGeom left by the failed bake or an earlier regen names head parts the
                    // degraded record no longer has, and the engine draws such a head black.
                    remove_baked_face_files(&data_dir, &output_plugin_name, &job.formid_hex);
                    apply_race_default_fields(
                        &mut target_record,
                        &hair_table,
                        job.hair_ref_source.as_ref(),
                        job.race_class,
                        job.body_weight,
                        job.source_hair_color,
                        &baked.pnam_refs_target,
                        interner,
                    );
                    records_to_replace.push(target_record);
                    records_dropped += 1;
                }
            }
        }

        for record in runtime_face_part_records {
            crate::target_write::add_record_native(target_handle_id, record, &schema_target, interner)
                .map_err(|error| PhaseError::Internal(format!("write runtime face head part: {error}")))?;
        }
        let clones = materialized_clone_faces(&mod_path, target_handle_id, &schema_target, interner, &records_to_replace);
        records_to_replace.extend(clones);
        replace_records_native(
            target_handle_id,
            records_to_replace,
            &schema_target,
            interner,
        )
        .map_err(|error| PhaseError::Internal(format!("batch write NPC faces: {error}")))?;

        let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
            phase: self.name(),
            level: LogLevel::Info,
            message: format!(
                "convert_face: {records_changed} baked, {records_dropped} degraded, {warnings} failed"
            ),
        });
        ctx.run.event_tx.timing("convert_face:records", records_started.elapsed().as_secs_f64(), vec![parent()]);

        Ok(PhaseReport {
            records_changed,
            records_dropped,
            warnings,
            ..Default::default()
        })
    }
}

/// Materialized template clones (`_MAT_` NPCs) are not source NPCs, so the bake never visits them: they
/// take the face fields of the NPC their Traits came from, whose FaceGen files `copy_materialized_facegen` aliases.
fn materialized_clone_faces(
    mod_path: &Path,
    target_handle_id: u64,
    schema: &conv_legacy_model::schema::AuthoringSchema,
    interner: &StringInterner,
    baked: &[Record],
) -> Vec<Record> {
    const CLONE_FACE_SIGS: &[&str] =
        &["BCLF", "PNAM", "HCLF", "MSDK", "MSDV", "MRSV", "FMRI", "FMRS", "FMIN", "MWGT", "NAM7", "FTST", "QNAM", "TETI", "TEND"];
    let Ok(bytes) = source_vfs::read(crate::materialized_npc_facegen::manifest_path(mod_path)) else { return Vec::new() };
    let Ok(manifest) = serde_json::from_slice::<crate::materialized_npc_facegen::FacegenAliasManifest>(&bytes) else { return Vec::new() };
    let mut out = Vec::new();
    for entry in &manifest.materializations {
        let Some(face) = baked.iter().find(|r| {
            r.form_key.local == entry.traits_source_local
                && interner.resolve(r.form_key.plugin).is_some_and(|p| p.eq_ignore_ascii_case(&entry.traits_source_plugin))
        }) else {
            continue;
        };
        let key = FormKey { plugin: face.form_key.plugin, local: entry.clone_local };
        let Ok(mut clone) = read_record(target_handle_id, &form_key_to_read_str(&key, interner), schema, interner) else { continue };
        clone.fields.retain(|f| !CLONE_FACE_SIGS.contains(&f.sig.as_str()));
        clone.fields.extend(face.fields.iter().filter(|f| CLONE_FACE_SIGS.contains(&f.sig.as_str())).cloned());
        out.push(clone);
    }
    out
}

fn remove_baked_face_files(data_dir: &Path, output_plugin_name: &str, formid_hex: &str) {
    let facetint = facetint_relpath(output_plugin_name, formid_hex);
    let stale = [facegeom_relpath(output_plugin_name, formid_hex), facetint.clone(), facetint.replace("_d.dds", "_msn.dds"), facetint.replace("_d.dds", "_s.dds")];
    for relative in stale {
        let _ = std::fs::remove_file(data_dir.join(relative.replace(['/', '\\'], std::path::MAIN_SEPARATOR_STR)));
    }
}

type MorphModels = HashMap<RaceClass, Result<(fo4_morphs::ChargenModel, Correspondence, Vec<[f32; 3]>), ConversionError>>;

/// The fits held at once: enough to keep the workers busy, without every NPC's offsets in memory.
const MORPH_FIT_BATCH: usize = 256;

/// A face-morph NPC whose record still lacks its fitted face and skin tone.
struct MorphFit {
    race_class: RaceClass,
    old: bool,
    offsets: Vec<[f32; 3]>,
    source: Vec<[f32; 3]>,
    head_diffuse: Option<PathBuf>,
    source_npc: (String, u32),
    source_race: Option<u32>,
}

/// Fits the last `fits.len()` records' faces, in the order they were pushed.
fn finish_morph_faces(records: &mut [Record], fits: &mut Vec<MorphFit>, models: &MorphModels, inputs: &legacy_parts::SharedFaceInputs, source_roots: &[&Path]) {
    let first = records.len() - fits.len();
    records[first..].par_iter_mut().zip(fits.par_drain(..)).for_each(|(record, fit)| {
        let Some(Ok((model, ..))) = models.get(&fit.race_class) else { return };
        let fitted = model.fit_face(&fit.offsets, &fit.source);
        let fitted = if fit.old { fitted.on_old_skin(fit.race_class.is_female()) } else { fitted };
        fo4_morphs::write_fields(record, &fitted);
        add_fo4_brow_tint(record, fit.race_class);
        add_fo4_old_age_tints(record, fit.race_class, fit.old);
        let detail = find_source_facetint_dds(source_roots, &fit.source_npc.0, &format!("{:08X}", fit.source_npc.1), fit.source_race);
        // The tone that gives FO4's face texture the FNV face's skin. FO4's head texture is darker and more saturated than its body, so a tone
        // matched on the neck would make faces darker and more orange than FNV's; the body takes the difference.
        if let (Some(fo4_face), Some(fnv_face)) = (
            fo4_face_mean(fit.race_class, fit.old),
            fit.head_diffuse.as_deref().and_then(|head| facegen_face_skin(inputs, head, detail.as_deref(), fit.race_class.is_female())),
        ) {
            set_skin_tone(record, soft_light_tint_matching(fo4_face, fnv_face), fit.race_class);
        }
    });
}

/// The NPC's FaceGen shape (race + NPC coefficients through the race head's EGM) as offsets on FO4's head
/// vertices and on the original topology. The latter retains profile extrema missed by the correspondence.
fn fo4_morph_face_offsets(
    head_nif: &Path,
    coefficients: &[f32],
    frame: &HeadFrame,
    correspondence: &Correspondence,
    egms: &mut HashMap<PathBuf, Option<(usize, usize, Vec<f32>)>>,
) -> Result<(Vec<[f32; 3]>, Vec<[f32; 3]>), ConversionError> {
    let egm_path = head_nif.with_extension("egm");
    let (count, verts, basis) = egms
        .entry(egm_path.clone())
        .or_insert_with(|| parse_egm_basis(&egm_path).ok())
        .as_ref()
        .ok_or_else(|| ConversionError::Missing(format!("FaceGen EGM {}", egm_path.display())))?;
    let mut deviation = reconstruct_fnv_face_from_basis(&vec![[0.0; 3]; *verts], *count, *verts, basis, coefficients)?;
    let mut mapped = correspondence.interpolate(&deviation)?;
    for offset in mapped.iter_mut().chain(&mut deviation) {
        *offset = std::array::from_fn(|axis| offset[axis] * frame[axis][0]);
    }
    Ok((mapped, deviation))
}

/// FNV's race head on FO4's head vertices minus FO4's, through the correspondence and the head frame. An NPC's FaceGen offsets alone keep FO4's proportions under every face, so this difference carries the broad shape (old NPCs take the young head too).
/// Smoothed over FO4's head (`RACE_HEAD_SMOOTHING`), since the correspondence maps FNV's closed lips and lids onto FO4's badly; the nose keeps the unsmoothed difference, and the lips are drawn in until FO4's mouth corners sit on FNV's ([`fo4_morphs::mouth_corners`]).
/// With the eyes and lips `aligned` ([`align_features`]) none of that is needed: the raw difference is used, made mirror-symmetric.
fn fnv_race_head_offsets(
    source_roots: &[&Path],
    race_class: RaceClass,
    (shipped, correspondence): (&Correspondence, &Correspondence),
    (fo4_neutral, fo4_triangles): &HeadMesh,
    model: &fo4_morphs::ChargenModel,
    aligned: bool,
) -> Result<Vec<[f32; 3]>, ConversionError> {
    if correspondence.sample_count != fo4_neutral.len() {
        return Err(ConversionError::InvalidData(format!(
            "{} correspondence samples for a {}-vertex FO4 {race_class:?} head",
            correspondence.sample_count,
            fo4_neutral.len()
        )));
    }
    let head = find_source_head_nif(source_roots, race_class, SourceHeadProfile::Standard)
        .ok_or_else(|| ConversionError::Missing(format!("source head NIF for {race_class:?}")))?;
    let tri = head.with_extension("tri");
    let source = parse_tri_neutral_vertices(&tri)?;
    let fnv = correspondence.interpolate(&source)?;
    let frame = fit_head_frame(&shipped.interpolate(&source)?, fo4_neutral);
    let offsets: Vec<[f32; 3]> = fnv
        .iter()
        .zip(fo4_neutral)
        .map(|(&vertex, fo4)| {
            let framed = apply_head_frame(&frame, vertex);
            std::array::from_fn(|axis| framed[axis] - fo4[axis])
        })
        .collect();
    if aligned {
        let mirrored: Vec<[f32; 3]> = fo4_neutral.iter().map(|&[x, y, z]| [-x, y, z]).collect();
        let mirror = fo4_morphs::nearest_vertices(&mirrored, fo4_neutral, "mirrored FO4 head")?;
        return Ok(offsets
            .iter()
            .zip(&mirror)
            .map(|(own, &twin)| [(own[0] - offsets[twin][0]) / 2.0, (own[1] + offsets[twin][1]) / 2.0, (own[2] + offsets[twin][2]) / 2.0])
            .collect());
    }
    let smoothed = smooth_over_mesh(&offsets, fo4_neutral, fo4_triangles, &model.hidden(fo4_neutral), RACE_HEAD_SMOOTHING);
    let mut race_head: Vec<[f32; 3]> = smoothed
        .iter()
        .zip(&offsets)
        .zip(model.nose_share())
        .map(|((smooth, raw), &share)| std::array::from_fn(|axis| smooth[axis] + share * (raw[axis] - smooth[axis])))
        .collect();
    let framed: Vec<[f32; 3]> = source.iter().map(|&vertex| apply_head_frame(&frame, vertex)).collect();
    let fnv_triangles = parse_tri_triangles(&tri)?;
    let fnv_corners = fo4_morphs::mouth_corners(&framed, &fnv_triangles, &fo4_morphs::hidden_from_the_front(&framed, &fnv_triangles));
    let fo4_corners = fo4_morphs::mouth_corners(fo4_neutral, fo4_triangles, &model.hidden(fo4_neutral));
    if let ([Some(fnv_left), Some(fnv_right)], [Some(fo4_left), Some(fo4_right)]) = (fnv_corners, fo4_corners) {
        let x = |race_head: &[[f32; 3]], vertex: usize| fo4_neutral[vertex][0] + race_head[vertex][0];
        let squeeze = [framed[fnv_left][0] / x(&race_head, fo4_left), framed[fnv_right][0] / x(&race_head, fo4_right)];
        let mouth = model.mouth_share();
        let corner = [mouth[fo4_left].max(1e-3), mouth[fo4_right].max(1e-3)];
        for (vertex, &share) in mouth.iter().enumerate() {
            let at = x(&race_head, vertex);
            let side = usize::from(at > 0.0);
            race_head[vertex][0] += (share / corner[side]).min(1.0) * (squeeze[side] - 1.0) * at;
        }
    }
    Ok(race_head)
}

/// The correspondence with FO4's nose sampled on FNV's nose: the shipped table lands FO4's nose tip on the side of FNV's, so noses came out short and flat.
/// Each vertex FO4's nose bones carry (`nose_share`, 0-1) moves its sample by that share toward where its normal meets FNV's surface (`NORMAL_REACH`;
/// else the nearest surface point), and the sample stays on FNV's surface. Along the normal, because from inside a pointed nose the nearest points lie on its sides.
fn resample_nose(
    correspondence: &Correspondence,
    source_roots: &[&Path],
    race_class: RaceClass,
    (fo4_neutral, fo4_triangles): &HeadMesh,
    model: &fo4_morphs::ChargenModel,
) -> Result<Correspondence, ConversionError> {
    let nose = model.nose_share();
    if correspondence.sample_count != fo4_neutral.len() || nose.len() != fo4_neutral.len() {
        return Err(ConversionError::InvalidData(format!(
            "{} correspondence samples and {} nose weights for a {}-vertex FO4 {race_class:?} head",
            correspondence.sample_count,
            nose.len(),
            fo4_neutral.len()
        )));
    }
    let tri = find_source_head_nif(source_roots, race_class, SourceHeadProfile::Standard)
        .ok_or_else(|| ConversionError::Missing(format!("source head NIF for {race_class:?}")))?
        .with_extension("tri");
    let fnv = parse_tri_neutral_vertices(&tri)?;
    let triangles = parse_tri_triangles(&tri)?;
    let sampled = correspondence.interpolate(&fnv)?;
    let frame = fit_head_frame(&sampled, fo4_neutral);
    let framed: Vec<[f32; 3]> = fnv.iter().map(|&vertex| apply_head_frame(&frame, vertex)).collect();
    let mut normals = vec![[0.0f32; 3]; fo4_neutral.len()];
    for &[a, b, c] in fo4_triangles {
        let face = cross(sub(fo4_neutral[b], fo4_neutral[a]), sub(fo4_neutral[c], fo4_neutral[a]));
        for corner in [a, b, c] {
            normals[corner] = std::array::from_fn(|axis| normals[corner][axis] + face[axis]);
        }
    }
    let nearest = |point: [f32; 3]| {
        triangles
            .iter()
            .map(|&triangle| {
                let weights = closest_on_triangle(point, triangle.map(|index| framed[index]));
                let at: [f32; 3] = std::array::from_fn(|axis| (0..3).map(|corner| framed[triangle[corner]][axis] * weights[corner]).sum());
                (triangle, weights, at)
            })
            .min_by(|a, b| distance_squared(a.2, point).total_cmp(&distance_squared(b.2, point)))
            .ok_or_else(|| ConversionError::InvalidData(format!("no triangles in {}", tri.display())))
    };
    let along = |point: [f32; 3], direction: [f32; 3], reach: f32| {
        triangles
            .iter()
            .filter_map(|&triangle| line_meets_triangle(point, direction, triangle.map(|index| framed[index])))
            .filter(|distance| distance.abs() <= reach)
            .min_by(|a, b| a.abs().total_cmp(&b.abs()))
            .map(|distance| std::array::from_fn::<f32, 3, _>(|axis| point[axis] + distance * direction[axis]))
    };
    let mut resampled = correspondence.clone();
    for (index, &share) in nose.iter().enumerate().filter(|(_, share)| **share > 0.0) {
        let point = fo4_neutral[index];
        let closest = nearest(point)?.2;
        let reach = NORMAL_REACH * length(sub(closest, point)) + 0.05;
        let surface = unit(normals[index]).and_then(|normal| along(point, normal, reach)).unwrap_or(closest);
        let sample = apply_head_frame(&frame, sampled[index]);
        let (triangle, weights, _) = nearest(std::array::from_fn(|axis| sample[axis] + share * (surface[axis] - sample[axis])))?;
        resampled.triangle_indices[index] = triangle.map(|corner| corner as i32);
        resampled.barycentrics[index] = weights;
    }
    Ok(resampled)
}

/// What every face-morph NPC of a race is fitted with: FO4's chargen model (once the eyes and lips are aligned, weighted
/// toward them and measured against FNV's surface, [`fo4_morphs::ChargenModel::emphasize`]), the correspondence its
/// FaceGen offsets go through, and FNV's race head on FO4's.
fn morph_fit_inputs(
    target_extracted: &Path,
    source_roots: &[&Path],
    race_class: RaceClass,
    mesh: &HeadMesh,
    shipped: &Correspondence,
) -> Result<(fo4_morphs::ChargenModel, Correspondence, Vec<[f32; 3]>), ConversionError> {
    let model = fo4_morphs::ChargenModel::load(target_extracted, race_class, &mesh.0)?;
    let correspondence = resample_nose(shipped, source_roots, race_class, mesh, &model)?;
    let (correspondence, features) = match align_features(shipped, &correspondence, source_roots, race_class, mesh, &model)? {
        Some((aligned, emphasis, eyes, source)) => (aligned, Some((emphasis, eyes, source))),
        None => (correspondence, None),
    };
    let race_head = fnv_race_head_offsets(source_roots, race_class, (shipped, &correspondence), mesh, &model, features.is_some())?;
    let model = match features {
        Some((emphasis, eyes, source)) => {
            let fnv_on_fo4: Vec<[f32; 3]> =
                mesh.0.iter().zip(&race_head).map(|(vertex, offset)| std::array::from_fn(|axis| vertex[axis] + offset[axis])).collect();
            // The landmarks and the skin around them fit point to point; the rest, the chin too, along FNV's surface.
            let normals: Vec<Option<[f32; 3]>> =
                outward_normals(&fnv_on_fo4, &mesh.1).into_iter().zip(&emphasis).map(|(normal, &weight)| (weight <= 1.0).then_some(normal)).collect();
            let weights: Vec<f32> =
                emphasis.iter().zip(&mesh.0).map(|(&weight, &vertex)| if weight <= 1.0 && in_chin(vertex) { CHIN_EMPHASIS } else { weight }).collect();
            model.emphasize(&weights, &normals, &eyes).with_profiles(source, mesh)?
        }
        None => model,
    };
    Ok((model, correspondence, race_head))
}

/// How much a landmark's fit error counts, and the skin within `NEAR_FEATURE` of one: the eyes and lips are few vertices and would lose a plain fit.
const FEATURE_EMPHASIS: f32 = 10.0;
const NEAR_FEATURE_EMPHASIS: f32 = 3.0;
const NEAR_FEATURE: f32 = 0.6;
/// The chin's weight: it is few vertices and loses to the rest of the face, even with the neck pin below.
const CHIN_EMPHASIS: f32 = 5.0;

/// FO4's chin (head space): in front, below the lips, above the jaw's underside.
fn in_chin(vertex: [f32; 3]) -> bool {
    vertex[0].abs() < 1.6 && (-6.6..-4.6).contains(&vertex[2]) && vertex[1] > 5.0
}
/// The skin re-solved around the features: within this of an eye's lid margin centre, and around the mouth.
const EYE_ZONE: f32 = 2.0;
/// How far above the upper lid edge the skin keeps its place over the lid ([`fo4_morphs::Eyes`]): through the fold to
/// the brow. Held only to the fold and in height alone, the eye preset that hoods the lid stays.
const LID_FOLD_REACH: f32 = 1.0;
const LIP_SEAM_COLUMNS: usize = 12;

/// FO4's eyelids and lips sampled on FNV's, with fit weights that hold them there: the shipped table leaves FO4's eyes in their own place and its lips on the hole behind FNV's. Landmarks:
/// - each lid margin (the ring around the vertex buried in FO4's eyeball) on FNV's eye hole rim, upper and lower lid by arc length from the inner corner to the outer;
/// - the mouth corners (skin FO4's mouth corner bones carry) on FNV's visible corners ([`fo4_morphs::mouth_corners`]), and the lip seam ([`lip_seam`]) on FNV's at the same place between them.
/// Around them each sample point is re-solved as a harmonic blend of the landmarks and the table outside, then laid back on FNV's surface.
/// Also returns each head vertex's fit weight and each eye's lid margin. `None` for a head with no eyeball-buried vertices (ghouls) or no mouth corner bones.
fn align_features(
    shipped: &Correspondence,
    correspondence: &Correspondence,
    source_roots: &[&Path],
    race_class: RaceClass,
    (fo4_neutral, fo4_triangles): &HeadMesh,
    model: &fo4_morphs::ChargenModel,
) -> Result<Option<(Correspondence, Vec<f32>, fo4_morphs::Eyes, HeadMesh)>, ConversionError> {
    let tri = find_source_head_nif(source_roots, race_class, SourceHeadProfile::Standard)
        .ok_or_else(|| ConversionError::Missing(format!("source head NIF for {race_class:?}")))?
        .with_extension("tri");
    let source = parse_tri_neutral_vertices(&tri)?;
    let fnv_triangles = parse_tri_triangles(&tri)?;
    let frame = fit_head_frame(&shipped.interpolate(&source)?, fo4_neutral);
    let fnv: Vec<[f32; 3]> = source.iter().map(|&vertex| apply_head_frame(&frame, vertex)).collect();
    let fnv_hidden = fo4_morphs::hidden_from_the_front(&fnv, &fnv_triangles);
    let fo4_hidden = model.hidden(fo4_neutral);
    let neighbours = welded_neighbours(fo4_neutral, fo4_triangles);
    let mut landmarks: Vec<(usize, [f32; 3])> = Vec::new();
    let mut eyes = fo4_morphs::Eyes::default();
    let mut zone = fo4_hidden.clone();

    let rims: Vec<Vec<usize>> = boundary_loops(&fnv_triangles)
        .into_iter()
        .filter(|rim| {
            let centre = centroid(&fnv, rim);
            centre[2] > 0.0 && (1.0..4.0).contains(&centre[0].abs())
        })
        .collect();
    for side in [-1.0f32, 1.0] {
        let fans: Vec<usize> = (0..fo4_neutral.len()).filter(|&v| fo4_hidden[v] && fo4_neutral[v][2] > 0.0 && fo4_neutral[v][0] * side > 0.0).collect();
        let mut ring: Vec<usize> = fans.iter().flat_map(|&fan| neighbours[fan].iter().copied()).filter(|&v| !fo4_hidden[v]).collect();
        ring.sort_unstable();
        ring.dedup();
        let Some(rim) = rims.iter().find(|rim| fnv[rim[0]][0] * side > 0.0) else { return Ok(None) };
        if ring.len() < 4 {
            return Ok(None);
        }
        for (fo4_lid, fnv_lid) in almond_lids(fo4_neutral, &ring).into_iter().zip(almond_lids(&fnv, rim)) {
            for (&vertex, t) in fo4_lid.iter().zip(arc_fractions(fo4_neutral, &fo4_lid)) {
                landmarks.push((vertex, point_along(&fnv, &fnv_lid, t)));
            }
        }
        let centre = centroid(fo4_neutral, &ring);
        for (vertex, in_zone) in zone.iter_mut().enumerate() {
            *in_zone |= length(sub(fo4_neutral[vertex], centre)) < EYE_ZONE;
        }
        eyes.folds.extend(upper_lid_skin(fo4_neutral, &fo4_hidden, &ring, centre));
        eyes.lids.push(ring);
    }

    let fnv_corners = match fo4_morphs::mouth_corners(&fnv, &fnv_triangles, &fnv_hidden) {
        [Some(left), Some(right)] => [fnv[left], fnv[right]],
        _ => return Ok(None),
    };
    let mut fo4_corners = [[0.0f32; 3]; 2];
    for (side, (fo4_corner, fnv_corner)) in [-1.0f32, 1.0].into_iter().zip(fo4_corners.iter_mut().zip(fnv_corners)) {
        let Some((corner, patch)) = fo4_mouth_corner(fo4_neutral, &fo4_hidden, model.mouth_corner_share(), side) else { return Ok(None) };
        *fo4_corner = corner;
        landmarks.extend(patch.iter().map(|&v| (v, std::array::from_fn(|axis| fnv_corner[axis] + fo4_neutral[v][axis] - fo4_corner[axis]))));
    }
    let fnv_seam: Vec<(f32, [f32; 3])> =
        lip_seam(&fnv, &outward_normals(&fnv, &fnv_triangles), &fnv_hidden, fnv_corners).into_iter().map(|(f, v)| (f, fnv[v])).collect();
    if fnv_seam.is_empty() {
        return Ok(None);
    }
    for (f, vertex) in lip_seam(fo4_neutral, &outward_normals(fo4_neutral, fo4_triangles), &fo4_hidden, fo4_corners) {
        let after = fnv_seam.iter().position(|&(g, _)| g >= f).unwrap_or(fnv_seam.len() - 1);
        let before = after.saturating_sub(1);
        let ((f0, p0), (f1, p1)) = (fnv_seam[before], fnv_seam[after]);
        let t = if f1 > f0 { ((f - f0) / (f1 - f0)).clamp(0.0, 1.0) } else { 0.0 };
        landmarks.push((vertex, std::array::from_fn(|axis| p0[axis] + t * (p1[axis] - p0[axis]))));
    }
    let [left, right] = fo4_corners;
    for (vertex, in_zone) in zone.iter_mut().enumerate() {
        let p = fo4_neutral[vertex];
        *in_zone |= p[0].abs() < left[0].abs().max(right[0].abs()) + 0.8 && (p[2] - left[2]).abs() < 1.45 && p[1] > left[1] - 2.2;
    }

    let sampled = correspondence.interpolate(&source)?;
    let mut offset: Vec<[f32; 3]> = sampled.iter().zip(fo4_neutral).map(|(&s, &p)| sub(apply_head_frame(&frame, s), p)).collect();
    let mut fixed = vec![false; fo4_neutral.len()];
    for &(vertex, target) in &landmarks {
        offset[vertex] = sub(target, fo4_neutral[vertex]);
        fixed[vertex] = true;
    }
    let free: Vec<usize> = (0..fo4_neutral.len()).filter(|&v| zone[v] && !fixed[v] && !neighbours[v].is_empty()).collect();
    for _ in 0..HARMONIC_PASSES {
        let previous = offset.clone();
        for &vertex in &free {
            let near = &neighbours[vertex];
            offset[vertex] = std::array::from_fn(|axis| near.iter().map(|&n| previous[n][axis]).sum::<f32>() / near.len() as f32);
        }
    }
    let mut aligned = correspondence.clone();
    for vertex in (0..fo4_neutral.len()).filter(|&v| (zone[v] || fixed[v]) && !fo4_hidden[v]) {
        let point: [f32; 3] = std::array::from_fn(|axis| fo4_neutral[vertex][axis] + offset[vertex][axis]);
        let (triangle, weights) = fnv_triangles
            .iter()
            .map(|&triangle| {
                let weights = closest_on_triangle(point, triangle.map(|index| fnv[index]));
                let at: [f32; 3] = std::array::from_fn(|axis| (0..3).map(|corner| fnv[triangle[corner]][axis] * weights[corner]).sum());
                (triangle, weights, distance_squared(at, point))
            })
            .min_by(|a, b| a.2.total_cmp(&b.2))
            .map(|(triangle, weights, _)| (triangle, weights))
            .ok_or_else(|| ConversionError::InvalidData(format!("no triangles in {}", tri.display())))?;
        aligned.triangle_indices[vertex] = triangle.map(|corner| corner as i32);
        aligned.barycentrics[vertex] = weights;
    }

    let mut emphasis = vec![1.0f32; fo4_neutral.len()];
    for (vertex, weight) in emphasis.iter_mut().enumerate() {
        if landmarks.iter().any(|&(landmark, _)| length(sub(fo4_neutral[vertex], fo4_neutral[landmark])) < NEAR_FEATURE) {
            *weight = NEAR_FEATURE_EMPHASIS;
        }
    }
    for &(vertex, _) in &landmarks {
        emphasis[vertex] = FEATURE_EMPHASIS;
    }
    Ok(Some((aligned, emphasis, eyes, (fnv, fnv_triangles))))
}

/// The skin above an upper lid, up to the brow (`LID_FOLD_REACH`, at most 0.8 further back), each vertex paired with
/// the upper lid margin vertex nearest it across the face (within 0.2).
fn upper_lid_skin(points: &[[f32; 3]], hidden: &[bool], ring: &[usize], centre: [f32; 3]) -> Vec<(usize, usize)> {
    let upper: Vec<usize> = ring.iter().copied().filter(|&v| points[v][2] > centre[2]).collect();
    let (lo, hi) = ring.iter().fold((f32::MAX, f32::MIN), |(lo, hi), &v| (lo.min(points[v][0]), hi.max(points[v][0])));
    (0..points.len())
        .filter(|&v| !hidden[v] && !ring.contains(&v) && lo < points[v][0] && points[v][0] < hi)
        .filter_map(|v| {
            let across = |edge: usize| (points[edge][0] - points[v][0]).abs();
            let edge = upper.iter().copied().min_by(|&a, &b| across(a).total_cmp(&across(b)))?;
            let rise = points[v][2] - points[edge][2];
            (across(edge) < 0.2 && rise > 0.0 && rise < LID_FOLD_REACH && points[v][1] > points[edge][1] - 0.8).then_some((v, edge))
        })
        .collect()
}

/// FO4's visible mouth corner on one `side` (sign of x) and the vertices that make it: the `CORNER_POINTS` visible vertices nearest the middle of the face that the mouth corner bones carry (at least 0.75).
/// The bones carry a patch from the corner out over the cheek, and on the male head into the mouth; pinning its frontmost vertex (cheek above the lips) on FNV's corner pulls the mouth into a frown.
fn fo4_mouth_corner(fo4_neutral: &[[f32; 3]], hidden: &[bool], corner_share: &[f32], side: f32) -> Option<([f32; 3], Vec<usize>)> {
    const CORNER_POINTS: usize = 4;
    let mut carried: Vec<usize> = (0..fo4_neutral.len()).filter(|&v| corner_share[v] >= 0.75 && !hidden[v] && fo4_neutral[v][0] * side > 0.0).collect();
    if carried.len() < CORNER_POINTS {
        return None;
    }
    carried.sort_by(|&a, &b| fo4_neutral[a][0].abs().total_cmp(&fo4_neutral[b][0].abs()).then(a.cmp(&b)));
    carried.truncate(CORNER_POINTS);
    Some((centroid(fo4_neutral, &carried), carried))
}

/// Jacobi passes of the harmonic blend: the zones are ~10 edges across.
const HARMONIC_PASSES: usize = 400;

fn centroid(points: &[[f32; 3]], indices: &[usize]) -> [f32; 3] {
    std::array::from_fn(|axis| indices.iter().map(|&index| points[index][axis]).sum::<f32>() / indices.len().max(1) as f32)
}

/// Each vertex's neighbours across the mesh, seam copies (same position) welded: a copy sees its twin's neighbours
/// and never itself or its twin.
fn welded_neighbours(points: &[[f32; 3]], triangles: &[[usize; 3]]) -> Vec<Vec<usize>> {
    let key = |vertex: [f32; 3]| vertex.map(|c| (c * 1000.0).round() as i64);
    let mut copies: HashMap<[i64; 3], Vec<usize>> = HashMap::new();
    for (index, &vertex) in points.iter().enumerate() {
        copies.entry(key(vertex)).or_default().push(index);
    }
    let mut neighbours: Vec<Vec<usize>> = vec![Vec::new(); points.len()];
    for &[a, b, c] in triangles {
        for (from, to) in [(a, b), (b, c), (c, a), (b, a), (c, b), (a, c)] {
            for &other in &copies[&key(points[to])] {
                for &this in &copies[&key(points[from])] {
                    if !neighbours[this].contains(&other) {
                        neighbours[this].push(other);
                    }
                }
            }
        }
    }
    for (index, near) in neighbours.iter_mut().enumerate() {
        near.retain(|&other| key(points[other]) != key(points[index]));
    }
    neighbours
}

/// The mesh's holes: closed loops of edges that only one triangle uses.
fn boundary_loops(triangles: &[[usize; 3]]) -> Vec<Vec<usize>> {
    let mut uses: HashMap<(usize, usize), usize> = HashMap::new();
    for &[a, b, c] in triangles {
        for (from, to) in [(a, b), (b, c), (c, a)] {
            *uses.entry((from.min(to), from.max(to))).or_default() += 1;
        }
    }
    let mut next: HashMap<usize, Vec<usize>> = HashMap::new();
    let mut edges: Vec<(usize, usize)> = uses.into_iter().filter(|&(_, count)| count == 1).map(|(edge, _)| edge).collect();
    edges.sort_unstable();
    for (a, b) in edges {
        next.entry(a).or_default().push(b);
        next.entry(b).or_default().push(a);
    }
    let mut starts: Vec<usize> = next.keys().copied().collect();
    starts.sort_unstable();
    let mut seen = std::collections::HashSet::new();
    let mut loops = Vec::new();
    for start in starts {
        let mut rim = Vec::new();
        let mut stack = vec![start];
        while let Some(vertex) = stack.pop() {
            if seen.insert(vertex) {
                rim.push(vertex);
                stack.extend(&next[&vertex]);
            }
        }
        if !rim.is_empty() {
            loops.push(rim);
        }
    }
    loops
}

/// An eye opening's `[upper lid, lower lid]`, each running from the inner corner (nearest the midline) to the outer, the
/// opening's points taken in order around their centre (front view).
fn almond_lids(points: &[[f32; 3]], opening: &[usize]) -> [Vec<usize>; 2] {
    let centre = centroid(points, opening);
    let mut around = opening.to_vec();
    around.sort_by(|&a, &b| {
        let angle = |v: usize| (points[v][2] - centre[2]).atan2(points[v][0] - centre[0]);
        angle(a).total_cmp(&angle(b))
    });
    let corner = |outer: bool| {
        (0..around.len())
            .max_by(|&a, &b| {
                let reach = |at: usize| if outer { points[around[at]][0].abs() } else { -points[around[at]][0].abs() };
                reach(a).total_cmp(&reach(b))
            })
            .unwrap_or(0)
    };
    let (inner, outer, n) = (corner(false), corner(true), around.len());
    let forward: Vec<usize> = (0..=(outer + n - inner) % n).map(|k| around[(inner + k) % n]).collect();
    let backward: Vec<usize> = (0..=(inner + n - outer) % n).map(|k| around[(inner + n - k) % n]).collect();
    let height = |lid: &[usize]| lid.iter().map(|&v| points[v][2]).sum::<f32>() / lid.len() as f32;
    if height(&forward) >= height(&backward) { [forward, backward] } else { [backward, forward] }
}

/// Each point's arc length along `chain` over the whole length, 0..1.
fn arc_fractions(points: &[[f32; 3]], chain: &[usize]) -> Vec<f32> {
    let mut lengths = vec![0.0f32];
    for pair in chain.windows(2) {
        lengths.push(lengths[lengths.len() - 1] + length(sub(points[pair[1]], points[pair[0]])));
    }
    let total = lengths[lengths.len() - 1].max(1e-6);
    lengths.into_iter().map(|at| at / total).collect()
}

fn point_along(points: &[[f32; 3]], chain: &[usize], t: f32) -> [f32; 3] {
    let fractions = arc_fractions(points, chain);
    let at = fractions.iter().position(|&f| f >= t).unwrap_or(chain.len() - 1).max(1);
    let (f0, f1) = (fractions[at - 1], fractions[at]);
    let s = if f1 > f0 { ((t - f0) / (f1 - f0)).clamp(0.0, 1.0) } else { 0.0 };
    let (p0, p1) = (points[chain[at - 1]], points[chain[at]]);
    std::array::from_fn(|axis| p0[axis] + s * (p1[axis] - p0[axis]))
}

/// Vertex normals, seam copies welded, turned away from the middle of the head.
fn outward_normals(points: &[[f32; 3]], triangles: &[[usize; 3]]) -> Vec<[f32; 3]> {
    let key = |vertex: [f32; 3]| vertex.map(|c| (c * 1000.0).round() as i64);
    let mut sums: HashMap<[i64; 3], [f32; 3]> = HashMap::new();
    for &[a, b, c] in triangles {
        let face = cross(sub(points[b], points[a]), sub(points[c], points[a]));
        for corner in [a, b, c] {
            let sum = sums.entry(key(points[corner])).or_default();
            *sum = std::array::from_fn(|axis| sum[axis] + face[axis]);
        }
    }
    const HEAD_MIDDLE: [f32; 3] = [0.0, 0.5, 1.0];
    points
        .iter()
        .map(|&point| {
            let normal = sums.get(&key(point)).and_then(|&sum| unit(sum)).unwrap_or([0.0; 3]);
            if dot(normal, sub(point, HEAD_MIDDLE)) < 0.0 { normal.map(|c| -c) } else { normal }
        })
        .collect()
}

/// The lips' seam at `LIP_SEAM_COLUMNS - 1` columns between the mouth corners `[left, right]`, as `(fraction of the way from left to right, vertex)`: in each column, the deepest front-facing visible vertex between the upper and lower lip fronts.
/// The same rule finds where FO4's lips meet and where FNV's close over the hole behind them.
fn lip_seam(points: &[[f32; 3]], normals: &[[f32; 3]], hidden: &[bool], [left, right]: [[f32; 3]; 2]) -> Vec<(f32, usize)> {
    let width = right[0] - left[0];
    let band = width / LIP_SEAM_COLUMNS as f32 * 0.5;
    (1..LIP_SEAM_COLUMNS)
        .filter_map(|k| {
            let f = k as f32 / LIP_SEAM_COLUMNS as f32;
            let (x, z) = (left[0] + f * width, left[2] + f * (right[2] - left[2]));
            let column: Vec<usize> = (0..points.len())
                .filter(|&v| !hidden[v] && (points[v][0] - x).abs() < band && (points[v][2] - z).abs() < 0.9 && normals[v][1] > 0.2)
                .collect();
            let front = column.iter().map(|&v| points[v][1]).fold(f32::MIN, f32::max);
            let lip = |upper: bool| column.iter().filter(move |&&v| (points[v][2] > z) == upper && points[v][1] > front - 0.25).map(|&v| points[v][2]);
            let (top, bottom) = (lip(true).fold(f32::MAX, f32::min), lip(false).fold(f32::MIN, f32::max));
            if top == f32::MAX || bottom == f32::MIN {
                return None;
            }
            column
                .iter()
                .copied()
                .filter(|&v| (bottom - 0.05..=top + 0.05).contains(&points[v][2]))
                .min_by(|&a, &b| points[a][1].total_cmp(&points[b][1]))
                .map(|v| (f, v))
        })
        .collect()
}

/// A normal meets FNV's nose only this many times as far off as the nearest FNV surface point: under the nose and on its wings FO4's normals point down or sideways,
/// and further out they meet FNV's lip and cheek.
const NORMAL_REACH: f32 = 2.0;

/// Signed distance along `direction` (a unit vector) from `origin` to where the line meets triangle `[a, b, c]`
/// (Moller-Trumbore).
fn line_meets_triangle(origin: [f32; 3], direction: [f32; 3], [a, b, c]: [[f32; 3]; 3]) -> Option<f32> {
    let (ab, ac) = (sub(b, a), sub(c, a));
    let p = cross(direction, ac);
    let det = dot(ab, p);
    if det.abs() < 1e-9 {
        return None;
    }
    let s = sub(origin, a);
    let u = dot(s, p) / det;
    let q = cross(s, ab);
    let v = dot(direction, q) / det;
    (u >= 0.0 && v >= 0.0 && u + v <= 1.0).then(|| dot(ac, q) / det)
}

fn distance_squared(a: [f32; 3], b: [f32; 3]) -> f32 {
    dot(sub(a, b), sub(a, b))
}

/// Barycentric weights of the point on triangle `[a, b, c]` nearest `p` (Ericson, Real-Time Collision Detection 5.1.5).
fn closest_on_triangle(p: [f32; 3], [a, b, c]: [[f32; 3]; 3]) -> [f32; 3] {
    let (ab, ac) = (sub(b, a), sub(c, a));
    let (d1, d2) = (dot(ab, sub(p, a)), dot(ac, sub(p, a)));
    if d1 <= 0.0 && d2 <= 0.0 {
        return [1.0, 0.0, 0.0];
    }
    let (d3, d4) = (dot(ab, sub(p, b)), dot(ac, sub(p, b)));
    if d3 >= 0.0 && d4 <= d3 {
        return [0.0, 1.0, 0.0];
    }
    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        let v = d1 / (d1 - d3);
        return [1.0 - v, v, 0.0];
    }
    let (d5, d6) = (dot(ab, sub(p, c)), dot(ac, sub(p, c)));
    if d6 >= 0.0 && d5 <= d6 {
        return [0.0, 0.0, 1.0];
    }
    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        let w = d2 / (d2 - d6);
        return [1.0 - w, 0.0, w];
    }
    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && d4 - d3 >= 0.0 && d5 - d6 >= 0.0 {
        let w = (d4 - d3) / ((d4 - d3) + (d5 - d6));
        return [0.0, 1.0 - w, w];
    }
    let scale = 1.0 / (va + vb + vc);
    [1.0 - (vb + vc) * scale, vb * scale, vc * scale]
}

/// Laplacian passes over the race-head difference: ~4 edges of spread, wider than a lip or lid, narrower than a cheek.
const RACE_HEAD_SMOOTHING: usize = 40;

/// Each pass moves a value halfway to its neighbours' mean, on vertices welded by position across UV seams. `hidden` vertices (inside the mouth, where the correspondence lands anywhere) take their neighbours' values and give none.
fn smooth_over_mesh(values: &[[f32; 3]], vertices: &[[f32; 3]], triangles: &[[usize; 3]], hidden: &[bool], passes: usize) -> Vec<[f32; 3]> {
    let mut welded: HashMap<[i64; 3], usize> = HashMap::new();
    let owner: Vec<usize> = vertices
        .iter()
        .enumerate()
        .map(|(index, vertex)| *welded.entry(vertex.map(|c| (c * 1000.0).round() as i64)).or_insert(index))
        .collect();
    let mut neighbours: Vec<Vec<usize>> = vec![Vec::new(); vertices.len()];
    for triangle in triangles {
        let [a, b, c] = triangle.map(|index| owner[index]);
        for (from, to) in [(a, b), (b, c), (c, a), (b, a), (c, b), (a, c)] {
            if from != to && !hidden[to] && !neighbours[from].contains(&to) {
                neighbours[from].push(to);
            }
        }
    }
    let mut values = values.to_vec();
    for _ in 0..passes {
        let previous = values.clone();
        for (index, near) in neighbours.iter().enumerate().filter(|(index, near)| owner[*index] == *index && !near.is_empty()) {
            let count = near.len() as f32;
            values[index] = std::array::from_fn(|axis| 0.5 * previous[index][axis] + 0.5 * near.iter().map(|&n| previous[n][axis]).sum::<f32>() / count);
        }
        for index in 0..values.len() {
            values[index] = values[owner[index]];
        }
    }
    values
}

const FO4_MALE_DEFAULT_EYES: u32 = 0x0014_108D;
const FO4_FEMALE_DEFAULT_EYES: u32 = 0x001E_55C4;

/// `(color, male eyes, female eyes)`: FO4's human eyes named like a FNV/FO3 eye color, first match first.
const FO4_EYES_BY_COLOR: [(&str, u32, u32); 7] = [
    ("blind", 0x0014_1094, 0x0014_EC24),
    ("darkbrown", 0x0002_09F4, 0x0014_EC28),
    ("brown", 0x001E_55B9, 0x001E_55C3),
    ("hazel", 0x0002_B891, 0x0004_D0EB),
    ("blue", 0x0014_108D, 0x0014_EC26),
    ("green", 0x0014_108C, 0x0014_EC2A),
    ("grey", 0x001E_55CB, 0x001E_55C2),
];

/// A face-morph human's FO4 eyes for its FNV/FO3 EYES record, by the color in its texture or name; `None` keeps the race's default eyes.
fn fo4_eyes(eyes: &Record, race_class: RaceClass, interner: &StringInterner) -> Option<u32> {
    if !matches!(race_class, RaceClass::HumanMale | RaceClass::HumanFemale) {
        return None;
    }
    let names: String = ["ICON", "FULL"].iter().flat_map(|sig| field_strings(eyes, sig, interner)).collect::<String>().to_ascii_lowercase().replace(' ', "");
    FO4_EYES_BY_COLOR.iter().find(|(color, ..)| names.contains(color)).map(|&(_, male, female)| if race_class.is_female() { female } else { male })
}

/// What sets a face-morph NPC's unmorphed source parts on FO4's runtime head ([`legacy_parts::ScalpFit`]): the
/// source head tri through the head frame against FO4's face and rear head.
fn morph_scalp_fit(
    source_roots: &[&Path],
    target_extracted: &Path,
    target_face_assets: &TargetFaceAssets,
    race_class: RaceClass,
    profile: SourceHeadProfile,
    frame: &HeadFrame,
) -> Result<legacy_parts::ScalpFit, ConversionError> {
    let head = find_source_head_nif(source_roots, race_class, profile)
        .ok_or_else(|| ConversionError::Missing(format!("source head NIF for {race_class:?}")))?;
    let tri = anim_tri::Tri::load(&head.with_extension("tri"))?;
    let framed: Vec<[f32; 3]> = tri.positions().iter().map(|p| apply_head_frame(frame, *p)).collect();
    let source = tri.triangle_faces().filter(|t| t.iter().all(|&i| i < framed.len())).map(|t| t.map(|i| framed[i])).collect();
    let fo4_head = target_face_assets
        .head(race_class)
        .map(Path::to_path_buf)
        .or_else(|| find_target_base_head_nif(target_extracted, race_class))
        .ok_or_else(|| ConversionError::Missing(format!("target base head NIF for {race_class:?}")))?;
    let rear = race_class.head_rear_model().ok_or_else(|| ConversionError::Missing(format!("rear head for {race_class:?}")))?;
    let mut target = Vec::new();
    for path in [fo4_head, target_extracted.join(rear)] {
        let (vertices, triangles) = load_fo4_head_mesh(&path)?;
        target.extend(triangles.iter().map(|t| t.map(|i| vertices[i])));
    }
    Ok(legacy_parts::ScalpFit::new(source, target))
}

/// A face-morph NPC's unmorphed FNV/FO3 beard on FO4's runtime head, which a vanilla beard follows three ways: its ChargenMorph tri (presets, sliders) and Tri (expressions) move each vertex like its nearest head vertices, and its `_faceBones` twin takes the face regions.
/// The beard starts on FO4's base head standing off it as it stood off its FNV head (`place`), and the fitted morphs carry it with the face.
/// Each vertex goes where the race head carries it (`fnv_race_head_offsets`), then along FO4's normal to its FNV gap: the race head alone leaves the beard off the fitted face (smoothing pulls it inside FNV's surface), and FNV's surface itself tears the moustache edge at the lip corners.
struct FaceFit {
    /// FO4's visible base head vertices moved by the race head, and that move.
    race_head: Vec<([f32; 3], [f32; 3])>,
    /// The source head (FNV/FO3 base head of the profile, framed) and FO4's visible base head.
    source: HeadSurface,
    target: HeadSurface,
    /// The runtime head's Tri and ChargenMorph tris.
    tri: PathBuf,
    chargen: Option<PathBuf>,
}

/// Beard this far off its FNV head keeps its gap on FO4's, then less, none past the second. Below the jaw a beard hangs over the neck, and FO4's normals
/// there turn from jaw to neck: keeping the gap kinks the beard edge.
const BEARD_GAP_REACH: [f32; 2] = [0.5, 1.5];
/// How far a placed beard's vertices, and the middles of its triangles, stay off FO4's skin. FNV/FO3 beards dip under their own heads,
/// and their flat triangles cut into FO4's rounder lips.
const BEARD_CLEARANCE: f32 = 0.04;
const BEARD_SAG_CLEARANCE: f32 = 0.02;
const BEARD_SAG_PASSES: usize = 8;

impl FaceFit {
    fn place(&self, vertex: [f32; 3]) -> [f32; 3] {
        let mut nearest = [(f32::MAX, [0.0f32; 3]); 4];
        for (point, offset) in &self.race_head {
            let distance = distance_squared(*point, vertex);
            if distance < nearest[3].0 {
                nearest[3] = (distance, *offset);
                nearest.sort_by(|a, b| a.0.total_cmp(&b.0));
            }
        }
        let weights = nearest.map(|(distance, _)| 1.0 / distance.sqrt().max(1e-4));
        let total: f32 = weights.iter().sum();
        let placed: [f32; 3] = std::array::from_fn(|axis| vertex[axis] - (0..4).map(|k| weights[k] * nearest[k].1[axis]).sum::<f32>() / total);
        let (gap, _) = self.source.standoff(vertex);
        let (on_fo4, normal) = self.target.standoff(placed);
        let [near, far] = BEARD_GAP_REACH;
        let share = ((far - gap.abs()) / (far - near)).clamp(0.0, 1.0);
        std::array::from_fn(|axis| placed[axis] + normal[axis] * (gap - on_fo4) * share)
    }

    /// A beard shape placed ([`Self::place`]) and lifted clear of FO4's skin. Seam copies of a vertex move as one.
    fn place_shell(&self, (vertices, triangles): &legacy_parts::Shell) -> Vec<[f32; 3]> {
        let mut first = HashMap::new();
        let weld: Vec<usize> = vertices.iter().enumerate().map(|(vertex, p)| *first.entry(p.map(f32::to_bits)).or_insert(vertex)).collect();
        let lift = |p: [f32; 3], normal: [f32; 3], by: f32| std::array::from_fn(|axis| p[axis] + normal[axis] * by);
        let mut placed: Vec<[f32; 3]> = vertices
            .iter()
            .map(|&vertex| {
                let p = self.place(vertex);
                let (gap, normal) = self.target.standoff(p);
                lift(p, normal, (BEARD_CLEARANCE - gap).max(0.0))
            })
            .collect();
        let mut dipping: Vec<[usize; 3]> = triangles.iter().copied().filter(|t| t.iter().all(|&i| i < vertices.len())).collect();
        for _ in 0..BEARD_SAG_PASSES {
            let mut lifts = vec![0.0f32; placed.len()];
            dipping.retain(|t| {
                let corners = t.map(|i| placed[i]);
                let longest = (0..3).map(|k| distance_squared(corners[k], corners[(k + 1) % 3])).fold(0.0, f32::max).sqrt();
                // The triangle's interior and edge points a quarter apart; a dip deeper than a quarter of it is a
                // triangle spanning the face, as in `ScalpFit::fit_shells`.
                let deficit = (0..=4)
                    .flat_map(|a| (0..=4 - a).map(move |b| [a, b, 4 - a - b]))
                    .filter(|weights| !weights.contains(&4))
                    .map(|weights| std::array::from_fn(|axis| (0..3).map(|k| corners[k][axis] * weights[k] as f32 / 4.0).sum()))
                    .map(|point| BEARD_SAG_CLEARANCE - self.target.standoff(point).0)
                    .fold(0.0, f32::max);
                if deficit <= 0.0 || deficit > longest / 4.0 {
                    return false;
                }
                for &i in t {
                    lifts[weld[i]] = lifts[weld[i]].max(deficit);
                }
                true
            });
            if dipping.is_empty() {
                break;
            }
            for vertex in 0..placed.len() {
                let by = lifts[weld[vertex]];
                if by > 0.0 {
                    placed[vertex] = lift(placed[vertex], self.target.standoff(placed[vertex]).1, by);
                }
            }
        }
        placed
    }

    /// The beard's Tri and ChargenMorph parts, from its first shape as written.
    fn add_tris(&self, record: &mut Record, part: &FacePartAsset, tris: &anim_tri::AnimTris, interner: &StringInterner) {
        use nif_core_native::operations::access::{triangle_indices, vertex_positions};
        let Some(shape) = part.shape_ids.first().map(|&shape| &part.nif.blocks[shape]) else { return };
        let triangles: Vec<[i32; 3]> = triangle_indices(shape).unwrap_or_default().iter().map(|t| t.map(|v| v as i32)).collect();
        let mesh = (vertex_positions(shape).unwrap_or_default(), triangles);
        if let Some(tri) = tris.fo4_head_part(&self.tri, &part.spec.shape_name, mesh.clone()) {
            anim_tri::add_tri_part(record, &tri, interner);
        }
        if let Some(chargen) = &self.chargen
            && let Some(tri) = tris.fo4_head_part(chargen, &part.spec.shape_name, mesh)
        {
            anim_tri::add_chargen_part(record, &tri, interner);
        }
    }
}

struct HeadSurface {
    triangles: Vec<[[f32; 3]; 3]>,
    normals: Vec<[f32; 3]>,
}

impl HeadSurface {
    /// Outward is away from the vertices' centroid on the whole: each head winds its own way.
    fn new(vertices: &[[f32; 3]], triangles: impl Iterator<Item = [usize; 3]>) -> Self {
        let triangles: Vec<[[f32; 3]; 3]> = triangles.map(|triangle| triangle.map(|index| vertices[index])).collect();
        let centre: [f32; 3] = std::array::from_fn(|axis| vertices.iter().map(|vertex| vertex[axis]).sum::<f32>() / vertices.len().max(1) as f32);
        let normals: Vec<[f32; 3]> = triangles.iter().map(|[a, b, c]| cross(sub(*b, *a), sub(*c, *a))).collect();
        let outward: f32 = triangles.iter().zip(&normals).map(|(corners, normal)| dot(*normal, sub(corners[0], centre))).sum();
        let normals = normals.into_iter().map(|normal| unit(normal).unwrap_or_default().map(|c| if outward < 0.0 { -c } else { c })).collect();
        HeadSurface { triangles, normals }
    }

    /// How far `point` stands off the surface (negative inside) and the outward normal there.
    fn standoff(&self, point: [f32; 3]) -> (f32, [f32; 3]) {
        let mut best = (f32::MAX, [0.0f32; 3], [0.0f32; 3]);
        for (corners, normal) in self.triangles.iter().zip(&self.normals) {
            let weights = closest_on_triangle(point, *corners);
            let closest = std::array::from_fn(|axis| (0..3).map(|k| weights[k] * corners[k][axis]).sum());
            let distance = distance_squared(point, closest);
            if distance < best.0 {
                best = (distance, closest, *normal);
            }
        }
        let (distance, closest, normal) = best;
        (distance.sqrt().copysign(dot(sub(point, closest), normal)), normal)
    }
}

/// [`FaceFit`] for a race's FO4 runtime head and a source head profile: FO4's base head moved by `race_head`, the profile's own head framed for FO4's,
/// and the runtime head's HDPT tris (ghouls fit no chargen morphs).
fn morph_face_fit(
    source_roots: &[&Path],
    target_extracted: &Path,
    target_face_assets: &TargetFaceAssets,
    race_class: RaceClass,
    profile: SourceHeadProfile,
    frame: &HeadFrame,
    model: &fo4_morphs::ChargenModel,
    race_head: &[[f32; 3]],
) -> Result<FaceFit, ConversionError> {
    let (tri, chargen) = match race_class {
        RaceClass::HumanMale => ("basemalehead.tri", Some("basemaleheadchargen.tri")),
        RaceClass::GhoulMale => ("humanoidhead.tri", None),
        _ => return Err(ConversionError::Missing(format!("FO4 beard head for {race_class:?}"))),
    };
    let head = target_face_assets
        .head(race_class)
        .map(Path::to_path_buf)
        .or_else(|| find_target_base_head_nif(target_extracted, race_class))
        .ok_or_else(|| ConversionError::Missing(format!("target base head NIF for {race_class:?}")))?;
    let (neutral, triangles) = load_fo4_head_mesh(&head)?;
    let source = find_source_head_nif(source_roots, race_class, profile)
        .ok_or_else(|| ConversionError::Missing(format!("source head NIF for {race_class:?}")))?
        .with_extension("tri");
    let source_head: Vec<[f32; 3]> = parse_tri_neutral_vertices(&source)?.into_iter().map(|vertex| apply_head_frame(frame, vertex)).collect();
    // FO4's inner mouth has no FNV counterpart (`hidden_from_the_front`): its race head lands anywhere, and the beard's
    // lip edge would stand off it instead of the lips.
    let hidden = model.hidden(&neutral);
    let race_head = neutral
        .iter()
        .zip(race_head)
        .zip(&hidden)
        .filter(|(_, hidden)| !**hidden)
        .map(|((vertex, race), _)| (std::array::from_fn(|axis| vertex[axis] + race[axis]), *race))
        .collect();
    let dir = target_extracted.join(TARGET_CHARACTER_ASSETS);
    Ok(FaceFit {
        race_head,
        source: HeadSurface::new(&source_head, parse_tri_triangles(&source)?.into_iter()),
        target: HeadSurface::new(&neutral, triangles.into_iter().filter(|triangle| triangle.iter().all(|&index| !hidden[index]))),
        tri: dir.join(tri),
        chargen: chargen.map(|chargen| dir.join(chargen)),
    })
}

/// FO4 draws brows as a face tint layer (HumanRace slot 23), not a head part: Brow1 / FemBrow1 at full strength.
fn add_fo4_brow_tint(record: &mut Record, race_class: RaceClass) {
    let index: u16 = match race_class {
        RaceClass::HumanMale => 1230,
        RaceClass::HumanFemale => 1238,
        _ => return,
    };
    add_fo4_tint(record, index, 100);
}

/// A face-morph head has no FNV age texture, so old-race NPCs also take two hollow-face layers from a vanilla old NPC past `apply_age_fields`' creases and gaunt eyes: `(male index, female index, value)`.
/// Splotches and blemishes are left out: splotches paint a fixed pale color over the toned face (no blend op), and blemishes are that NPC's own marks.
const FO4_OLD_AGE_LAYERS: [(u16, u16, u8); 2] = [
    (1565, 1751, 71), // Cheeks Gaunt
    (1256, 1717, 38), // Eye Socket Shade
];

fn add_fo4_old_age_tints(record: &mut Record, race_class: RaceClass, old: bool) {
    if !old || !matches!(race_class, RaceClass::HumanMale | RaceClass::HumanFemale) {
        return;
    }
    for (male, female, value) in FO4_OLD_AGE_LAYERS {
        add_fo4_tint(record, if race_class.is_female() { female } else { male }, value);
    }
}

fn add_fo4_tint(record: &mut Record, index: u16, value: u8) {
    let sig = |name: &str| conv_legacy_model::ids::SubrecordSig::from_str(name).expect("4-byte signature");
    let at = record
        .fields
        .iter()
        .position(|entry| ["MRSV", "FMRI", "FMRS", "FMIN"].contains(&entry.sig.as_str()))
        .unwrap_or(record.fields.len());
    let mut teti = smallvec::SmallVec::new();
    teti.extend_from_slice(&FO4_TINT_VALUE.to_le_bytes());
    teti.extend_from_slice(&index.to_le_bytes());
    record.fields.insert(at, FieldEntry { sig: sig("TETI"), value: FieldValue::Bytes(teti) });
    record.fields.insert(at + 1, FieldEntry { sig: sig("TEND"), value: FieldValue::Bytes(smallvec::smallvec![value]) });
}

/// Means (gamma 0-255) of `basemalehead_d.dds` / `basefemalehead_d.dds` over FO4's head UV forehead and both cheeks: plain skin, clear of brows, eyes, lips and stubble.
const FO4_MALE_FACE_MEAN: [f64; 3] = [84.7, 52.0, 36.0];
const FO4_FEMALE_FACE_MEAN: [f64; 3] = [92.4, 63.4, 46.9];
/// The same for `oldhumanmalehead_d.dds` / `oldhumanfemalehead_d.dds`, which old NPCs wear (`apply_age_fields`).
const FO4_OLD_MALE_FACE_MEAN: [f64; 3] = [87.7, 59.0, 41.6];
const FO4_OLD_FEMALE_FACE_MEAN: [f64; 3] = [95.8, 65.8, 47.6];

fn fo4_face_mean(race_class: RaceClass, old: bool) -> Option<[f64; 3]> {
    match (race_class, old) {
        (RaceClass::HumanMale, true) => Some(FO4_OLD_MALE_FACE_MEAN),
        (RaceClass::HumanFemale, true) => Some(FO4_OLD_FEMALE_FACE_MEAN),
        (RaceClass::HumanMale, false) => Some(FO4_MALE_FACE_MEAN),
        (RaceClass::HumanFemale, false) => Some(FO4_FEMALE_FACE_MEAN),
        _ => None,
    }
}

/// `(u0, v0, u1, v1)` of that forehead-and-cheeks region on the FNV/FO3 male and female heads (10th-90th percentile through the committed
/// `fnv_to_fo4_facetint_uv_lut_<sex>.npz`), `[male, female]`. The old heads share their young head's UVs.
const FNV_FACE_SKIN_UV: [[[f32; 4]; 3]; 2] = [
    [[0.414, 0.246, 0.580, 0.290], [0.261, 0.492, 0.341, 0.580], [0.655, 0.490, 0.736, 0.579]],
    [[0.415, 0.226, 0.578, 0.271], [0.253, 0.484, 0.342, 0.573], [0.652, 0.482, 0.743, 0.571]],
];

/// A face-morph NPC's skin: its FaceTint (the race head plus its own FaceGen detail map, `write_legacy_facetint`'s blend) over the forehead and cheeks.
/// The detail carries the skin color (the race head alone gives every NPC of a sex one tone); a whole-texture mean would take in brows, lips and unused texels.
fn facegen_face_skin(inputs: &legacy_parts::SharedFaceInputs, head: &Path, detail: Option<&Path>, female: bool) -> Option<[f64; 3]> {
    let head = inputs.image(head);
    let head = head.as_ref().as_ref()?;
    let detail = detail.and_then(|path| directxtex_native::read_dds_rgba_image(path).ok());
    let rgba = match &detail {
        Some(detail) => {
            std::borrow::Cow::Owned(add_legacy_facegen_detail_to_head(&head.rgba, head.width, head.height, &detail.rgba, detail.width, detail.height))
        }
        None => std::borrow::Cow::Borrowed(&head.rgba),
    };
    rgba_box_mean(&rgba, head.width, head.height, &FNV_FACE_SKIN_UV[usize::from(female)])
}

/// The mean RGB (0-255) over UV boxes `(u0, v0, u1, v1)`.
fn rgba_box_mean(rgba: &[u8], width: u32, height: u32, boxes: &[[f32; 4]]) -> Option<[f64; 3]> {
    let (mut sum, mut count) = ([0.0f64; 3], 0usize);
    for &[u0, v0, u1, v1] in boxes {
        let (x0, x1) = ((u0 * width as f32) as u32, ((u1 * width as f32).ceil() as u32).clamp(1, width));
        let (y0, y1) = ((v0 * height as f32) as u32, ((v1 * height as f32).ceil() as u32).clamp(1, height));
        for y in y0.min(y1 - 1)..y1 {
            for x in x0.min(x1 - 1)..x1 {
                let at = ((y * width + x) * 4) as usize;
                for (total, &value) in sum.iter_mut().zip(&rgba[at..at + 3]) {
                    *total += f64::from(value);
                }
                count += 1;
            }
        }
    }
    (count > 0).then(|| sum.map(|value| value / count as f64))
}

fn apply_race_default_fields(
    record: &mut Record,
    _hair_table: &HairTable,
    _source_hair: Option<&HairRef>,
    race_class: RaceClass,
    body_weight: f32,
    source_hair_color: Option<[u8; 3]>,
    pnam_refs: &[(String, String)],
    interner: &StringInterner,
) {
    const FACE_SIGS: &[&str] = &[
        "BCLF", "PNAM", "HCLF", "MSDK", "MSDV", "MRSV", "FMRI", "FMRS", "FMIN", "MWGT", "NAM7",
    ];
    record
        .fields
        .retain(|f| !FACE_SIGS.contains(&f.sig.as_str()));

    let fmin_sig = conv_legacy_model::ids::SubrecordSig::from_str("FMIN").expect("FMIN is 4 bytes");
    let fmin_bytes = smallvec::SmallVec::from_slice(&1.0f32.to_le_bytes());
    record.fields.push(FieldEntry {
        sig: fmin_sig,
        value: FieldValue::Bytes(fmin_bytes),
    });

    let mwgt_sig = conv_legacy_model::ids::SubrecordSig::from_str("MWGT").expect("MWGT is 4 bytes");
    record.fields.push(FieldEntry {
        sig: mwgt_sig,
        value: FieldValue::Bytes(fo4_body_morph_bytes(body_weight)),
    });

    for (plugin, object_id) in pnam_refs {
        let Ok(local) = u32::from_str_radix(object_id.trim_start_matches("0x"), 16) else {
            continue;
        };
        add_head_part(record, plugin, local, interner);
    }
    set_template_hair_color(record, source_hair_color, race_class, interner);
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
struct LegacyPartKey {
    part_name: String,
    race_class: RaceClass,
    source_head_profile: SourceHeadProfile,
    /// The source NPC (a converter-key FormKey) of a part morphed for it alone.
    npc: Option<String>,
    from_composite: bool,
}

impl LegacyPartKey {
    /// Source identities only (part, head, NPC), so the part's id and names repeat in every run.
    fn identity(&self, interner: &StringInterner) -> String {
        let head = match self.source_head_profile {
            SourceHeadProfile::Standard => "standard".to_string(),
            SourceHeadProfile::Old => "old".to_string(),
            SourceHeadProfile::Tes4(model) => interner.resolve(model).unwrap_or("").to_string(),
        };
        let npc = self.npc.as_deref().unwrap_or("shared");
        let origin = if self.from_composite { "composite" } else { "own" };
        format!("{}|{:?}|{head}|{npc}|{origin}", self.part_name, self.race_class)
    }

    /// The part's EditorID, which also names its NIF and FaceGeom shape (its Hat cut's name adds `_Hat`).
    fn editor_id(&self, interner: &StringInterner) -> String {
        let mut eid = String::from("B21_LegacyHeadPart_");
        for c in self.identity(interner).chars() {
            if c.is_ascii_alphanumeric() {
                eid.push(c);
            } else if !eid.ends_with('_') {
                eid.push('_');
            }
        }
        eid.trim_end_matches('_').to_string()
    }
}

/// Each part's run-unique EditorID (and NIF name): when cleaning folds identities into one name, the identities
/// after the first in sorted order take `_2`, `_3`, ... Names end in `_own`/`_composite`, so no suffix meets another.
fn legacy_part_names<'k>(parts: impl IntoIterator<Item = &'k LegacyPartKey>, interner: &StringInterner) -> HashMap<LegacyPartKey, String> {
    let mut by_name: BTreeMap<String, Vec<(String, &LegacyPartKey)>> = BTreeMap::new();
    for part in parts {
        by_name.entry(part.editor_id(interner)).or_default().push((part.identity(interner), part));
    }
    let mut names = HashMap::new();
    for (name, mut parts) in by_name {
        parts.sort_by(|left, right| left.0.cmp(&right.0));
        parts.dedup_by(|left, right| left.1 == right.1);
        for (index, (_, part)) in parts.into_iter().enumerate() {
            names.insert(part.clone(), if index == 0 { name.clone() } else { format!("{name}_{}", index + 1) });
        }
    }
    names
}

/// A converter-made head part's FormKey by its stable key, which is also its synthetic source.
fn allocate_head_part(mapper: &mut FormKeyMapper, kind: &str, identity: impl std::fmt::Display) -> Result<FormKey, PhaseError> {
    crate::fixups::allocate_keyed(mapper, kind, identity).map_err(|error| PhaseError::Internal(error.to_string()))
}

/// A legacy part's id, and its hair's Hat cut's when `hat`.
fn allocate_legacy_part(mapper: &mut FormKeyMapper, part: &LegacyPartKey, hat: bool, interner: &StringInterner) -> Result<(FormKey, Option<FormKey>), PhaseError> {
    let identity = part.identity(interner);
    let key = allocate_head_part(mapper, "HDPT.legacy_part", &identity)?;
    let hat_key = hat.then(|| allocate_head_part(mapper, "HDPT.legacy_part_hat", &identity)).transpose()?;
    Ok((key, hat_key))
}

struct LegacyJobBake {
    result: Result<BakeResult, ConversionError>,
    /// The NPC's parts as PNAM refs, and the race defaults plus those parts for a failed bake.
    part_refs: Vec<(String, String)>,
    pnam_refs_target: Vec<(String, String)>,
    /// `(part task index, record or warning)` for the parts this job converted.
    part_records: Vec<(usize, Result<Record, String>)>,
}

/// Converts the NPC's own parts, bakes with them and the shared ones, and drops its parts on return.
fn bake_legacy_job_with_parts(
    job: &FaceBakeJob,
    part_keys: &[LegacyPartKey],
    own_tasks: &[(usize, PartTask)],
    shared_parts: &HashMap<LegacyPartKey, Option<Arc<FacePartAsset>>>,
    convert: &(dyn Fn(&PartTask) -> Result<(FacePartAsset, Vec<Record>), ConversionError> + Sync),
    bake: impl FnOnce(&[Arc<FacePartAsset>]) -> Result<BakeResult, ConversionError>,
) -> LegacyJobBake {
    let (mut own, mut part_records) = (HashMap::new(), Vec::new());
    for (index, task) in own_tasks {
        match convert(task) {
            Ok((asset, records)) => {
                own.insert(&task.cache_key, Arc::new(asset));
                part_records.extend(records.into_iter().map(|record| (*index, Ok(record))));
            }
            Err(error) => part_records.push((*index, Err(format!("[{}] {error}", task.eid)))),
        }
    }
    let parts = part_keys
        .iter()
        .filter_map(|key| own.get(key).cloned().or_else(|| shared_parts.get(key).cloned().flatten()))
        .collect::<Vec<_>>();
    LegacyJobBake {
        result: bake(&parts),
        part_refs: parts.iter().map(|asset| (asset.spec.plugin.clone(), format!("{:06X}", asset.spec.local))).collect(),
        pnam_refs_target: target_head_part_refs(job.race_class, &parts),
        part_records,
    }
}

/// One FNV/FO3 NPC: its own FaceGen head and face parts (see `legacy_parts::legacy_face_shapes`) rigged to the FO4 face bones, with the vanilla FO4 face materials,
/// as the FaceGeom and as one runtime head part per shape (see `BeastFaceParts`).
fn attempt_legacy_face_bake(
    job: &FaceBakeJob,
    variable_parts: &[Arc<FacePartAsset>],
    profile: &FaceBakeProfile,
    source_roots: &[&Path],
    mod_path: &Path,
    output_plugin_name: &str,
    inputs: &legacy_parts::SharedFaceInputs,
) -> Result<BakeResult, ConversionError> {
    use nif_core_native::model::NifValue;

    let skin_reference = profile
        .head_skin_reference
        .as_ref()
        .ok_or_else(|| ConversionError::Missing(format!("missing FO4 face-bones skin reference for {:?}", job.race_class)))?;
    let namespace = Path::new(output_plugin_name).file_stem().and_then(|name| name.to_str()).unwrap_or(output_plugin_name);
    let shapes = legacy_parts::legacy_face_shapes(
        &job.face_models,
        job.eye_texture.as_deref(),
        &job.coefficients,
        &profile.frame,
        &profile.neck_seam,
        profile.facegen_origin,
        source_roots,
        mod_path,
        namespace,
        inputs,
    )?;

    let template = &profile.template;
    let template_shape = |role: &str| template_face_part_shape(template, role);
    let mut assembled = template.clone();
    strip_all_face_shapes(&mut assembled)?;
    let face_node = find_face_node(&assembled)
        .ok_or_else(|| ConversionError::InvalidData("FaceGen template has no BSFaceGenNiNodeSkinned node".to_string()))?;
    let (mut face_shapes, mut tangent_normal) = (Vec::new(), None);
    for shape in &shapes {
        let Some(slot) = legacy_parts::face_slot(shape.index) else { continue };
        // shortcut: one shape per FaceGen model, as every vanilla FNV/FO3 one has; a second would need its own part.
        if face_shapes.iter().any(|(taken, _)| *taken == slot) {
            continue;
        }
        if slot == 0 {
            tangent_normal = shape_texture_set(&shape.nif, shape.shape).and_then(|set| match shape.nif.blocks[set].get_field("Textures") {
                Some(NifValue::Array(textures)) => match textures.get(1) {
                    Some(NifValue::String(path)) if !path.is_empty() => Some(path.clone()),
                    _ => None,
                },
                _ => None,
            });
        }
        let copied = append_face_part_shape(
            &mut assembled,
            &shape.nif,
            shape.shape,
            face_node,
            &legacy_parts::face_part_eid(&job.eid, &job.formid_hex, slot),
        )?;
        let reference = match shape.index {
            // Oblivion's ears are head skin.
            0 | 1 => Some(profile.template_shape_id),
            6 | 7 => template_shape("eyes"),
            _ => template_shape("mouth"),
        };
        if let Some(reference) = reference {
            legacy_parts::mirror_reference_material(&mut assembled, copied, template, reference)?;
        }
        // No material name keeps the engine on the NIF textures.
        if let Some(NifValue::Ref(shader)) = assembled.blocks[copied].get_field("Shader Property").cloned()
            && shader >= 0
        {
            assembled.blocks[shader as usize].set_field("Name", NifValue::String(String::new()));
        }
        let references = std::iter::once(skin_reference).chain(profile.head_rear_reference.as_ref()).collect::<Vec<_>>();
        nif_core_native::skin::rig_facegen_shape_from_references(&mut assembled, copied, &references)?;
        face_shapes.push((slot, copied));
    }
    let head = face_shapes
        .iter()
        .find(|(slot, _)| *slot == 0)
        .map(|(_, shape)| *shape)
        .ok_or_else(|| ConversionError::InvalidData(format!("{:?} race has no FaceGen head model", job.race_class)))?;

    let mut copied_parts = Vec::new();
    for asset in variable_parts.iter().flat_map(|asset| std::iter::once(asset).chain(&asset.extra)) {
        for (shape_index, source_shape_id) in asset.shape_ids.iter().enumerate() {
            let shape_name = if shape_index == 0 {
                asset.spec.shape_name.as_str()
            } else {
                asset
                    .nif
                    .get_block(*source_shape_id)
                    .and_then(|block| block.get_field("Name"))
                    .and_then(|value| match value {
                        NifValue::String(name) => Some(name.as_str()),
                        _ => None,
                    })
                    .unwrap_or(asset.spec.shape_name.as_str())
            };
            let copied = append_face_part_shape(&mut assembled, &asset.nif, *source_shape_id, face_node, shape_name)?;
            copied_parts.push(copied);
            if let Some(reference) = asset.skin_reference.as_ref() {
                nif_core_native::skin::rig_facegen_shape_from_reference(&mut assembled, copied, reference)?;
            }
        }
    }
    nif_core_native::convert_file::finalize_assembled_facegeom_for_fo4(&mut assembled);
    if let Some(color_index) = target_hair_color(job.source_hair_color, job.race_class).and_then(hair_color_index) {
        for shape in copied_parts {
            legacy_parts::apply_hair_color_index(&mut assembled, shape, color_index);
        }
    }

    let data = mod_path.join("data");
    let data_path = |relative: &str| data.join(relative.replace(['/', '\\'], std::path::MAIN_SEPARATOR_STR));
    let facetint_rel = facetint_relpath(output_plugin_name, &job.formid_hex);
    let facetint_out = data_path(&facetint_rel);
    let detail = find_source_facetint_dds(source_roots, &job.source_plugin_name, &job.source_formid_hex, job.source_race);
    write_legacy_facetint(&facetint_out, job.source_head_diffuse.as_deref(), detail.as_deref(), deterministic_facetint_color(&job.formid_hex), inputs)?;
    let spec_rel = facetint_rel.replace("_d.dds", "_s.dds");
    let spec = LEGACY_HEAD_SPEC_DDS.as_ref().map_err(|error| ConversionError::InvalidData(error.clone()))?;
    inputs.write_dds(&data_path(&spec_rel), spec)
        .map_err(|error| ConversionError::InvalidData(format!("write {spec_rel}: {error}")))?;
    set_shape_texture(&mut assembled, head, 0, &facetint_texture_path(&facetint_rel));
    set_shape_texture(&mut assembled, head, 1, tangent_normal.as_deref().unwrap_or(""));
    set_shape_texture(&mut assembled, head, 6, "");
    set_shape_texture(&mut assembled, head, 7, &facetint_texture_path(&spec_rel));
    let skin_tone = profile.skin_tone_reference.as_ref().and_then(|reference| {
        let neck_ring = legacy_parts::neck_ring_uvs(&assembled, head);
        match fo4_body_diffuse_mean(job.race_class) {
            Some(body) => border_mean(&facetint_out, &neck_ring).map(|neck| soft_light_tint_matching(body, neck)),
            None => facetint_skin_tone(
                &facetint_out,
                &SkinToneReference {
                    border_uvs: neck_ring,
                    template_border: reference.template_border,
                    template_qnam: reference.template_qnam,
                },
            ),
        }
    });

    let facegeom_rel = facegeom_relpath(output_plugin_name, &job.formid_hex);
    let facegeom_out = data_path(&facegeom_rel);
    if let Some(parent) = facegeom_out.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| ConversionError::context(format!("create {}: {error}", parent.display()), error))?;
    }
    let mut facegeom = assembled.clone();
    use_fo4_face_technique(&mut facegeom, head);
    if let Some(tangent) = &tangent_normal {
        let facegen_normal = facetint_rel.replace("_d.dds", "_msn.dds");
        if inputs.spill.is_some() {
            let bytes = source_vfs::read(data_path(tangent)).map_err(ConversionError::external)?;
            inputs.write_dds(&data_path(&facegen_normal), &bytes).map_err(ConversionError::InvalidData)?;
        } else {
            source_vfs::copy(data_path(tangent), data_path(&facegen_normal))
                .map_err(|error| ConversionError::context(format!("write {facegen_normal}: {error}"), error))?;
        }
        set_shape_texture(&mut facegeom, head, 1, &facetint_texture_path(&facegen_normal));
    }
    facegeom
        .save(Some(facegeom_out.clone()))
        .map_err(|error| ConversionError::context(format!("write {}: {error}", facegeom_out.display()), error))?;

    let head_normal_rel = runtime_head_normal_relpath(&facetint_rel);
    if let Some(tangent) = &tangent_normal
        && legacy_parts::write_head_model_space_normal(&assembled, head, &data_path(tangent), &data_path(&head_normal_rel), inputs)?
    {
        set_shape_texture(&mut assembled, head, 1, &facetint_texture_path(&head_normal_rel));
    }
    for (slot, shape) in &face_shapes {
        let out = data_path(&format!("Meshes/{}", legacy_parts::face_part_relpath(output_plugin_name, &job.formid_hex, *slot)));
        write_beast_face_part_nif(&assembled, *shape, if *slot == 0 { BeastPartKind::Head } else { BeastPartKind::AsConverted }, &out)?;
    }

    Ok(BakeResult {
        facegeom_relpath: facegeom_rel,
        facetint_relpath: facetint_rel,
        skin_tone,
        face_part_sources: Default::default(),
        hair_color: None,
        neck: None,
        eye_parts: None,
    })
}

/// The template's iris; its Wet and Lashes shapes are decal overlays an opaque eyeball cannot use.
/// The template's lit shape for a face role. Lit shapes only: MouthShadowMale and the eye AO are effect-shader decals.
fn template_face_part_shape(template: &nif_core_native::model::NifFile, role: &str) -> Option<usize> {
    use nif_core_native::model::NifValue;
    let schema = nif_core_native::schema::NifSchema::from_generated();
    template
        .blocks
        .iter()
        .find(|block| {
            schema.is_subtype_of(&block.type_name, "BSTriShape")
                && matches!(block.get_field("Name"), Some(NifValue::String(name)) if is_template_face_part(name, role))
                && matches!(block.get_field("Shader Property"), Some(NifValue::Ref(shader)) if *shader >= 0
                    && template.blocks[*shader as usize].type_name == "BSLightingShaderProperty")
        })
        .map(|block| block.block_id)
}

fn is_template_face_part(shape_name: &str, role: &str) -> bool {
    let name = shape_name.to_ascii_lowercase();
    name.contains(role) && !(role == "eyes" && (name.contains("wet") || name.contains("lashes")))
}

/// `TESNPC::GetFaceCustomizationTextureFileName` binds `<id>_msn.dds` to a FaceGen head's normal slot whatever the NIF names, and the Facegen technique
/// reads it as tangent space, so the runtime head part's model-space map needs a name of its own.
fn runtime_head_normal_relpath(facetint_rel: &str) -> String {
    facetint_rel.replace("_d.dds", "_head_msn.dds")
}

/// The FNV race head diffuse under the NPC's FaceGen detail map (both in FNV UVs).
fn write_legacy_facetint(
    out: &Path,
    head: Option<&Path>,
    detail: Option<&Path>,
    fallback: [u8; 4],
    inputs: &legacy_parts::SharedFaceInputs,
) -> Result<(), ConversionError> {
    if let Some(parent) = out.parent() {
        std::fs::create_dir_all(parent).map_err(|error| ConversionError::context(format!("create {}: {error}", parent.display()), error))?;
    }
    let head = head.map(|path| inputs.image(path));
    let Some(head) = head.as_deref().and_then(Option::as_ref) else {
        // The solid 1024x1024 fallback of `write_fallback_facetint_dds`, on the run's BC7 encoder.
        return inputs
            .write_bc7(out, 1024, 1024, &fallback.repeat(1024 * 1024), false)
            .map_err(|error| ConversionError::InvalidData(format!("write {}: {error}", out.display())));
    };
    let (width, height, rgba) = match detail.and_then(|path| directxtex_native::read_dds_rgba_image(path).ok()) {
        Some(detail) => {
            // Oblivion's race heads are smaller than their detail map; sampling at head size would drop its texels.
            let (width, height) = (head.width.max(detail.width), head.height.max(detail.height));
            let base = if (width, height) == (head.width, head.height) {
                std::borrow::Cow::Borrowed(&head.rgba)
            } else {
                let resample = directxtex_native::texture_resize::Resample::Bilinear;
                let size = |value: u32| value as usize;
                std::borrow::Cow::Owned(directxtex_native::texture_resize::resize_rgba(&head.rgba, size(head.width), size(head.height), size(width), size(height), resample))
            };
            (width, height, add_legacy_facegen_detail_to_head(&base, width, height, &detail.rgba, detail.width, detail.height))
        }
        None => (head.width, head.height, head.rgba.clone()),
    };
    inputs
        .write_bc7(out, width, height, &rgba, true)
        .map_err(|error| ConversionError::InvalidData(format!("write {}: {error}", out.display())))
}

fn attempt_preserved_skyrim_face_bake_cached(
    formid_hex: &str,
    source_facegeom: &Path,
    mod_path: &Path,
    output_plugin_name: &str,
    profile: &SkyrimFaceBakeProfile,
    source_face_kind: SkyrimHumanoidFaceKind,
    beast_face_eids: Option<&[String; 3]>,
    translation_maps_dir: &Path,
    weld_neck: bool,
) -> Result<BakeResult, ConversionError> {
    use nif_core_native::convert_file::{ConvertFileOptions, convert_nif_file};
    use nif_core_native::model::{NifFile, NifValue};

    let skin_reference = profile
        .head_skin_reference
        .as_ref()
        .ok_or_else(|| ConversionError::Missing(format!("missing FO4 face-bones skin reference for {source_face_kind:?}")))?;
    let temporary = tempfile::Builder::new()
        .prefix("bacup-skyrim-facegeom-")
        .tempdir()
        .map_err(|error| ConversionError::context(format!("create temporary FaceGeom directory: {error}"), error))?;
    let converted_source_path = temporary.path().join("converted.nif");
    let materials_root = mod_path.join("data").join("Materials");
    let options = ConvertFileOptions {
        translation_maps_dir: Some(translation_maps_dir.to_path_buf()),
        ..ConvertFileOptions::default()
    };
    let report = convert_nif_file(
        source_facegeom,
        &converted_source_path,
        "skyrimse",
        "fo4",
        Some(&materials_root),
        &options,
    )
    .map_err(|error| ConversionError::context(format!("convert Skyrim {source_face_kind:?} FaceGeom: {error}"), error))?;
    if !report.supported || !report.errors.is_empty() {
        return Err(ConversionError::InvalidData(format!(
            "convert Skyrim {source_face_kind:?} FaceGeom: {}",
            report.errors.join("; ")
        )));
    }

    let mut source = NifFile::load(converted_source_path)
        .map_err(|error| ConversionError::context(format!("reopen converted Skyrim FaceGeom: {error}"), error))?;
    let schema = nif_core_native::schema::NifSchema::from_generated();
    let source_shape_ids = source
        .blocks
        .iter()
        .filter(|block| {
            schema.is_subtype_of(&block.type_name, "BSTriShape")
                && matches!(block.get_field("Vertex Data"), Some(NifValue::Array(vertices)) if !vertices.is_empty())
        })
        .map(|block| block.block_id)
        .collect::<Vec<_>>();
    if source_shape_ids.is_empty() {
        return Err(ConversionError::InvalidData(format!(
            "converted {source_face_kind:?} FaceGeom has no geometry"
        )));
    }
    for shape_id in &source_shape_ids {
        let shape = &mut source.blocks[*shape_id];
        shape.set_field("Skin", NifValue::Ref(-1));
        shape.set_field("Skin Instance", NifValue::Ref(-1));
        unbake_facegen_shape_translation(shape);
    }
    // FO4's body neck, which outfit collars are welded to as well, sits behind Skyrim's; the face's parts follow the weld, and the rig below gives the welded neck FO4's neck weights.
    let source_head = source_shape_ids
        .iter()
        .copied()
        .find(|shape| matches!(source.blocks[*shape].get_field("Name"), Some(NifValue::String(name)) if is_skyrim_head_shape(name)));
    if let (true, Some(head)) = (weld_neck, source_head) {
        let followers: Vec<usize> = source_shape_ids.iter().copied().filter(|shape| *shape != head).collect();
        legacy_parts::conform_neck_ring_with(&mut source, head, &followers, &profile.neck_seam);
    }

    let mut assembled = profile.template.clone();
    strip_all_face_shapes(&mut assembled)?;
    let face_node = find_face_node(&assembled)
        .ok_or_else(|| ConversionError::InvalidData("FaceGen template has no BSFaceGenNiNodeSkinned node".to_string()))?;
    let mut has_head = false;
    let mut has_eyes = false;
    let mut has_mouth = false;
    let mut head_shape = None;
    let mut face_part_shapes = [None; 3];
    let mut face_part_sources: [Option<String>; 3] = Default::default();
    for source_shape_id in source_shape_ids {
        let source_name = source.blocks[source_shape_id]
            .get_field("Name")
            .and_then(|value| match value {
                NifValue::String(name) => Some(name.as_str()),
                _ => None,
            })
            .unwrap_or("SkyrimFacePart");
        let lower = source_name.trim_end_matches('\0').to_ascii_lowercase();
        has_eyes |= lower.contains("eyes");
        has_mouth |= lower.contains("mouth");
        let is_head = is_skyrim_head_shape(source_name);
        has_head |= is_head;
        let slot = if is_head {
            Some(0)
        } else if lower.contains("eyes") {
            Some(1)
        } else if lower.contains("mouth") {
            Some(2)
        } else {
            None
        };
        let target_name = match (slot, beast_face_eids) {
            (Some(slot), Some(eids)) => eids[slot].clone(),
            _ => preserved_face_shape_name(source_name, profile.race_class),
        };
        let copied_shape_id = append_face_part_shape(
            &mut assembled,
            &source,
            source_shape_id,
            face_node,
            &target_name,
        )?;
        nif_core_native::skin::rig_facegen_shape_from_reference(
            &mut assembled,
            copied_shape_id,
            skin_reference,
        )?;
        if is_head {
            head_shape = Some(copied_shape_id);
        }
        if let Some(slot) = slot {
            face_part_shapes[slot].get_or_insert(copied_shape_id);
            face_part_sources[slot].get_or_insert_with(|| source_name.trim_end_matches('\0').to_string());
        }
    }
    if !has_head || !has_eyes || !has_mouth {
        return Err(ConversionError::InvalidData(format!(
            "converted {source_face_kind:?} FaceGeom is incomplete (head={has_head}, eyes={has_eyes}, mouth={has_mouth})"
        )));
    }

    nif_core_native::convert_file::finalize_assembled_facegeom_for_fo4(&mut assembled);
    let hair_color = match skyrim_facegeom_data_root(source_facegeom) {
        Some(root) => use_fo4_hair_palette(&mut assembled, &profile.palette_references, root, mod_path, nif_core_native::SKYRIM_HEAD_PART_NAMESPACE)?,
        None => None,
    };
    let facetint_rel = facetint_relpath(output_plugin_name, formid_hex);
    let facetint_out = mod_path
        .join("data")
        .join(facetint_rel.replace('/', std::path::MAIN_SEPARATOR_STR));
    let tinted = match head_shape {
        Some(shape) => write_skyrim_tinted_head_diffuse(&assembled, shape, source_facegeom, &facetint_out)?,
        None => false,
    };
    if let (true, Some(shape)) = (tinted, head_shape) {
        // FO4 facegen heads read an inline texture set whose diffuse is the per-NPC FaceCustomization map.
        let shader = match assembled.blocks[shape].get_field("Shader Property") {
            Some(NifValue::Ref(id)) if *id >= 0 => Some(*id as usize),
            _ => None,
        };
        if let Some(shader) = shader {
            adopt_bgsm_specular(&mut assembled.blocks[shader], &mod_path.join("data"));
            assembled.blocks[shader].set_field("Name", NifValue::String(String::new()));
        }
        set_shape_texture(&mut assembled, shape, 0, &facetint_texture_path(&facetint_rel));
        set_shape_texture(&mut assembled, shape, 6, "");
    } else {
        write_fallback_facetint_dds(&facetint_out, deterministic_facetint_color(formid_hex))?;
    }
    // FO4's human body under the Skin tone meets the face at its neck, fitted as FNV's own heads are. Without a
    // tone the body renders flat 0x808080, so an untinted face keeps the template NPC's.
    let neck = head_shape.filter(|_| tinted).and_then(|shape| border_mean(&facetint_out, &legacy_parts::neck_ring_uvs(&assembled, shape)));
    let skin_tone = neck
        .zip(fo4_body_diffuse_mean(profile.race_class))
        .map(|(neck, body)| soft_light_tint_matching(body, neck))
        .or_else(|| template_qnam(profile.race_class));
    let facegeom_rel = facegeom_relpath(output_plugin_name, formid_hex);
    let facegeom_out = mod_path
        .join("data")
        .join(facegeom_rel.replace('/', std::path::MAIN_SEPARATOR_STR));
    if let Some(parent) = facegeom_out.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| ConversionError::context(format!("create {}: {error}", parent.display()), error))?;
    }
    let mut facegeom = assembled.clone();
    if let Some(shape) = head_shape {
        let normal_rel = facetint_rel.replace("_d.dds", "_msn.dds");
        let normal_out = mod_path.join("data").join(normal_rel.replace('/', std::path::MAIN_SEPARATOR_STR));
        if write_skyrim_head_tangent_normal(&assembled, shape, source_facegeom, &normal_out)? {
            set_shape_texture(&mut facegeom, shape, 1, &facetint_texture_path(&normal_rel));
        }
        // Last: it removes the alpha block, which renumbers `shape`.
        use_fo4_face_technique(&mut facegeom, shape);
    }
    facegeom
        .save(Some(facegeom_out.clone()))
        .map_err(|error| ConversionError::context(format!("write {}: {error}", facegeom_out.display()), error))?;
    let mut eye_parts = None;
    if let Some(eids) = beast_face_eids {
        let part_out = |relpath: String| mod_path.join("data").join("Meshes").join(relpath.replace('/', std::path::MAIN_SEPARATOR_STR));
        let extras = match (face_part_shapes[1], find_face_node(&assembled)) {
            (Some(eyes), Some(face_node)) => split_skyrim_eye_shape(&mut assembled, eyes, face_node, &beast_eye_parts_eid(&eids[1]))?,
            _ => None,
        };
        for (slot, shape) in face_part_shapes.into_iter().enumerate() {
            let Some(shape) = shape else { continue };
            let kind = match slot {
                0 => BeastPartKind::Head,
                1 if extras.is_some() => BeastPartKind::Eyeball,
                _ => BeastPartKind::AsConverted,
            };
            write_beast_face_part_nif(&assembled, shape, kind, &part_out(beast_face_part_relpath(output_plugin_name, formid_hex, slot)))?;
        }
        if let Some(extras) = extras {
            write_beast_face_part_nif(&assembled, extras, BeastPartKind::EyeExtras, &part_out(beast_eye_parts_relpath(output_plugin_name, formid_hex)))?;
            let shape = &assembled.blocks[extras];
            let positions = nif_core_native::operations::access::vertex_positions(shape).unwrap_or_default();
            let triangles = nif_triangles(shape.get_field("Triangles")).into_iter().map(|t| t.map(|v| v as i32)).collect();
            eye_parts = Some((positions, triangles));
        }
    }

    Ok(BakeResult {
        facegeom_relpath: facegeom_rel,
        facetint_relpath: facetint_rel,
        skin_tone,
        face_part_sources,
        hair_color,
        neck,
        eye_parts,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inline_head_shader_takes_its_bgsm_specular() {
        use nif_core_native::model::{NifBlock, NifValue};
        let data = tempfile::tempdir().unwrap();
        let relative = r"Materials\Actors\Character\FaceGenData\FaceGeom\Skyrim.esm\00073FBF_15.bgsm";
        let path = data.path().join(relative.replace('\\', "/"));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut material = materials_native::bgsm::BgsmData { Smoothness: 0.5, SpecularMult: 2.0, SpecularColor: [1.0; 3], ..Default::default() };
        material.header.signature = materials_native::bgsm::BGSM_SIGNATURE;
        material.header.version = 2;
        std::fs::write(&path, materials_native::bgsm::write(&material)).unwrap();
        let mut shader = NifBlock::new(0, "BSLightingShaderProperty");
        shader.set_field("Name", NifValue::String(relative.into()));
        shader.set_field("Smoothness", NifValue::Float(1.0));
        shader.set_field("Specular Color", NifValue::Color3([0.63, 0.76, 1.0]));

        adopt_bgsm_specular(&mut shader, data.path());

        assert!(matches!(shader.get_field("Smoothness"), Some(NifValue::Float(value)) if *value == 0.5));
        assert!(matches!(shader.get_field("Specular Strength"), Some(NifValue::Float(value)) if *value == 2.0));
        assert!(matches!(shader.get_field("Specular Color"), Some(NifValue::Color3(color)) if *color == [1.0; 3]));
    }

    #[test]
    fn converter_made_head_parts_take_the_same_ids_and_names_every_run() {
        use conv_core::converter_ids::{ConverterIds, Registry};
        use conv_legacy_model::formkey_mapper::{MapperOptions, MapperState};
        use std::collections::BTreeMap;
        let interner = StringInterner::new();
        let part = |part_name: &str, race_class, source_head_profile, npc: Option<&str>, from_composite| LegacyPartKey {
            part_name: part_name.into(),
            race_class,
            source_head_profile,
            npc: npc.map(str::to_string),
            from_composite,
        };
        let parts = [
            part("falloutnv.esm:0a1b2c", RaceClass::HumanMale, SourceHeadProfile::Standard, None, false),
            part("falloutnv.esm:0a1b2c", RaceClass::HumanMale, SourceHeadProfile::Standard, Some("falloutnv.esm:00ABCD"), false),
            part("falloutnv.esm:0a1b2d|fo4head|misc", RaceClass::HumanFemale, SourceHeadProfile::Old, None, true),
            part("oblivion.esm:0a1b2d", RaceClass::HumanMale, SourceHeadProfile::Tes4(interner.intern(r"characters\head\headorc.nif")), None, false),
        ];
        let run = |registry: Option<&str>, extra_first: bool, order: &[usize]| {
            let mut state = MapperState::new([], MapperOptions { output_plugin_name: "Faces.esm".into(), ..Default::default() });
            if let Some(text) = registry {
                let registry = Arc::new(Registry::parse(text).unwrap());
                state.next_object_id = registry.cursor_start("Faces.esm");
                state.converter_ids = ConverterIds::new(registry);
            }
            let mut mapper = FormKeyMapper::from_state(&mut state, &interner);
            if extra_first {
                mapper.allocate_generated();
                allocate_head_part(&mut mapper, "HDPT.face", "falloutnv.esm:000ABC|Head").unwrap();
            }
            let mut ids = BTreeMap::new();
            for &index in order {
                let (key, hat) = allocate_legacy_part(&mut mapper, &parts[index], true, &interner).unwrap();
                let face = allocate_head_part(&mut mapper, "HDPT.face", format!("falloutnv.esm:{index:06X}|Head")).unwrap();
                ids.insert(index, (key.local, hat.map(|hat| hat.local), face.local, parts[index].editor_id(&interner)));
            }
            (ids, state.converter_ids.next_registry_text())
        };
        let (first, registry) = run(None, false, &[0, 1, 2, 3]);
        assert_eq!(run(None, false, &[0, 1, 2, 3]).0, first, "a second run");
        assert_eq!(run(Some(&registry), true, &[3, 2, 1, 0]).0, first, "an extra record ahead and another order, over the shipped registry");
        assert_eq!(first[&0].3, "B21_LegacyHeadPart_falloutnv_esm_0a1b2c_HumanMale_standard_shared_own");
        assert_eq!(first[&1].3, "B21_LegacyHeadPart_falloutnv_esm_0a1b2c_HumanMale_standard_falloutnv_esm_00ABCD_own");
        assert_eq!(first[&2].3, "B21_LegacyHeadPart_falloutnv_esm_0a1b2d_fo4head_misc_HumanFemale_old_shared_composite");
        assert_eq!(first[&3].3, "B21_LegacyHeadPart_oblivion_esm_0a1b2d_HumanMale_characters_head_headorc_nif_shared_own");
        for (key, hat, _, name) in first.values() {
            assert!(![*key, hat.unwrap()].iter().any(|id| name.to_ascii_uppercase().contains(&format!("{id:06X}"))), "{name} names its own id");
        }
    }

    #[test]
    fn legacy_parts_whose_names_clean_alike_take_numbered_names_by_identity() {
        let interner = StringInterner::new();
        let part = |part_name: &str| LegacyPartKey {
            part_name: part_name.into(),
            race_class: RaceClass::HumanMale,
            source_head_profile: SourceHeadProfile::Standard,
            npc: None,
            from_composite: false,
        };
        let parts = [part("falloutnv.esm:0a1b2c|a.b"), part("falloutnv.esm:0a1b2c|a b"), part("falloutnv.esm:0a1b2c|a-b"), part("falloutnv.esm:0a1b2d")];
        let base = "B21_LegacyHeadPart_falloutnv_esm_0a1b2c_a_b_HumanMale_standard_shared_own";
        for order in [[0, 1, 2, 3, 0], [3, 2, 1, 0, 2]] {
            let names = legacy_part_names(order.iter().map(|&index| &parts[index]), &interner);
            let named = |index: usize| names[&parts[index]].clone();
            assert_eq!((named(1), named(2), named(0)), (base.to_string(), format!("{base}_2"), format!("{base}_3")), "sorted by raw identity: ' ' < '-' < '.'");
            assert_eq!(named(3), parts[3].editor_id(&interner), "a name nobody shares stays bare");
        }
    }

    #[test]
    fn composite_beards_preserve_authored_order_and_identify_leaves_by_form_key() {
        let interner = StringInterner::new();
        let key = |local| FormKey { plugin: interner.intern("FalloutNV.esm"), local };
        let pnam = |local| FieldEntry { sig: conv_legacy_model::ids::SubrecordSig(*b"PNAM"), value: FieldValue::FormKey(key(local)) };
        let part = |local, children: &[u32], model| {
            let mut record = Record::new(SigCode(*b"HDPT"), key(local));
            record.fields.extend(children.iter().map(|&local| FieldEntry {
                sig: conv_legacy_model::ids::SubrecordSig(*b"HNAM"), value: FieldValue::FormKey(key(local)),
            }));
            if model {
                record.fields.push(FieldEntry {
                    sig: conv_legacy_model::ids::SubrecordSig(*b"MODL"),
                    value: FieldValue::String(interner.intern("Characters/Hair/BeardMustache.nif")),
                });
            }
            record
        };
        let records = [
            part(1, &[2, 3, 4], false), part(2, &[1, 4, 5], false),
            part(3, &[6], true), part(4, &[], true), part(5, &[], true), part(6, &[], false),
        ];
        let mut npc = Record::new(SigCode(*b"NPC_"), key(0));
        npc.fields.extend([4, 1, 3, 6, 7].map(pnam));
        let read = |key: FormKey| records.iter().find(|part| part.form_key == key).cloned().ok_or_else(|| "missing record".into());
        let parts = source_bake_head_parts(&npc, true, &interner, read);
        let successes: Vec<_> = parts.iter().filter(|p| p.record.is_ok()).map(|p| (p.key.local, p.from_composite)).collect();
        assert_eq!(successes, [(4, true), (5, true), (3, true), (6, false)]);
        let errors = parts.iter().filter_map(|part| part.record.as_ref().err()).collect::<Vec<_>>();
        assert_eq!(errors.len(), 2);
        assert!(errors[0].contains("cycle"));
        assert_eq!(errors[1], "missing record");
        let direct = source_bake_head_parts(&npc, false, &interner, read);
        assert_eq!(direct.iter().map(|p| p.key.local).collect::<Vec<_>>(), [4, 1, 3, 6, 7]);
    }

    #[test]
    fn a_legacy_head_tri_comes_from_the_first_source_root_that_ships_it() {
        let (base, user_mod) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let put = |root: &Path, relative: &str| {
            let path = root.join("Meshes").join(relative);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, b"tri").unwrap();
            path
        };
        let vanilla = put(base.path(), "characters/head/headhuman.tri");
        put(user_mod.path(), "characters/head/headhuman.tri");
        let own = put(user_mod.path(), "thefrontier/characters/nuska/headfemale_hispanic.tri");
        let roots = [base.path(), user_mod.path()];

        assert_eq!(legacy_source_tri(&roots, "thefrontier\\characters\\nuska\\headfemale_hispanic.nif"), Some(own));
        assert_eq!(legacy_source_tri(&roots, "Meshes\\characters\\head\\headhuman.nif"), Some(vanilla));
        assert_eq!(legacy_source_tri(&roots[..1], "thefrontier\\characters\\nuska\\headfemale_hispanic.nif"), None);
    }

    #[test]
    fn a_user_mod_npc_on_a_master_race_takes_its_face_models_from_the_base_master() {
        use conv_core::plugin::{Plugin, Rec, Sub};
        let rec = |sig: &[u8; 4], form_id: u32, subs: &[(&[u8; 4], &[u8])]| Rec {
            sig: *sig,
            form_id,
            flags: 0,
            version_control: 0,
            form_version: 0,
            version2: 0,
            subs: subs.iter().map(|(sig, data)| Sub { sig: **sig, data: data.to_vec() }).collect(),
        };
        let dir = tempfile::tempdir().unwrap();
        let race = rec(b"RACE", 0x19, &[
            (b"EDID", b"HumanRace\0"),
            (b"NAM0", b""),
            (b"MNAM", b""),
            (b"INDX", &0u32.to_le_bytes()),
            (b"MODL", b"Characters\\Head\\HeadHuman.NIF\0"),
            (b"ICON", b"Characters\\Male\\HeadHuman.dds\0"),
            (b"FNAM", b""),
            (b"INDX", &0u32.to_le_bytes()),
            (b"MODL", b"Characters\\Head\\HeadFemale.NIF\0"),
            (b"NAM1", b""),
        ]);
        let master = dir.path().join("FalloutNV.esm");
        std::fs::write(&master, Plugin::from_records("FalloutNV.esm", &[], &[race]).unwrap().bytes()).unwrap();
        let npc = rec(b"NPC_", 0x0100_0801, &[(b"EDID", b"ALHPToby\0"), (b"RNAM", &0x19u32.to_le_bytes())]);
        let user_mod = dir.path().join("Long15Reloaded.esm");
        std::fs::write(&user_mod, Plugin::from_records("Long15Reloaded.esm", &["FalloutNV.esm"], &[npc]).unwrap().bytes()).unwrap();

        let interner = StringInterner::new();
        let schema = conv_legacy_model::schema::AuthoringSchema::for_game("fnv").unwrap();
        let own = crate::run::OwnedPluginHandle::load(&user_mod, "fnv", None).unwrap();
        let base = crate::run::OwnedPluginHandle::load_index(&master, "fnv").unwrap();
        let npc = read_record(own.id(), "Long15Reloaded.esm:000801", &schema, &interner).unwrap();
        let race = form_key_to_read_str(&extract_rnam_form_key(&npc).unwrap(), &interner);
        assert!(read_record(own.id(), &race, &schema, &interner).is_err());

        let race = read_source_record(&[own.id(), base.id()], &race, &schema, &interner).unwrap();
        let head = legacy_parts::race_face_models(&race, false, &interner);
        assert_eq!(head.iter().map(|model| (model.index, model.model.as_str())).collect::<Vec<_>>(), [(0, "Characters\\Head\\HeadHuman.NIF")]);
        assert_eq!(head[0].icon.as_deref(), Some("Characters\\Male\\HeadHuman.dds"));
    }

    #[test]
    fn merged_npc_finds_its_own_facemods_detail() {
        let row = |merged: &str, plugin: &str, source: &str| crate::merge_sources::LegacyRuntimeOriginRow {
            signature: "NPC_".into(),
            merged_form_key: merged.into(),
            source_game: "fo3".into(),
            source_plugin: plugin.into(),
            source_form_key: source.into(),
            contributing_plugin: plugin.into(),
            source_parent_form_key: None,
            merged_parent_form_key: None,
            child_group_type: None,
        };
        let origins = legacy_npc_origins(&[row("18EAAF@FalloutNV.esm", "Fallout3.esm", "00000A60@Fallout3.esm"), row("003737@FalloutNV.esm", "OldWorldBlues.esm", "00003737@OldWorldBlues.esm")]);
        assert_eq!(origins.get(&0x18EAAF), Some(&("Fallout3.esm".to_string(), 0xA60)));
        let dir = tempfile::tempdir().unwrap();
        let facemods = dir.path().join("textures/characters/facemods");
        for (plugin, file) in [("fallout3.esm", "00000a60_0.dds"), ("fallout3.esm", "0018eaaf_0.dds"), ("falloutnv.esm", "00000a6a_0.dds"), ("fallout3.esm", "m000042c3_0002fdcf_0.dds")] {
            std::fs::create_dir_all(facemods.join(plugin)).unwrap();
            std::fs::write(facemods.join(plugin).join(file), b"x").unwrap();
        }
        let (plugin, local) = &origins[&0x18EAAF];
        assert_eq!(find_source_facetint_dds(&[dir.path()], plugin, &format!("{local:08X}"), Some(0x42C3)), Some(facemods.join("fallout3.esm/00000a60_0.dds")));
        assert_eq!(find_source_facetint_dds(&[dir.path()], "Fallout3.esm", "00000A6A", None), None, "FNV's 000A6A is another NPC's face");
        let dad = |race| find_source_facetint_dds(&[dir.path()], "Fallout3.esm", "0002FDCF", Some(race));
        assert_eq!(dad(0x42C3), Some(facemods.join("fallout3.esm/m000042c3_0002fdcf_0.dds")), "Dad's map of his own race");
        assert_eq!(dad(0x42C5), None);
    }

    #[test]
    fn fo4_morph_skin_tone_reads_the_npc_facegen_detail() {
        let dir = tempfile::tempdir().unwrap();
        let dds = |name: &str, rgb: [u8; 3]| {
            let path = dir.path().join(name);
            let rgba = [rgb[0], rgb[1], rgb[2], 255].repeat(4 * 4);
            directxtex_native::write_dds_rgba_image(&path, 4, 4, &rgba, "R8G8B8A8_UNORM", false).unwrap();
            path
        };
        let (head, dark) = (dds("head.dds", [200, 170, 150]), dds("detail.dds", [70, 60, 60]));
        let inputs = legacy_parts::SharedFaceInputs::default();
        assert_eq!(facegen_face_skin(&inputs, &head, Some(&dark), true), Some([85.0, 35.0, 15.0]));
        assert_eq!(facegen_face_skin(&inputs, &head, None, false), Some([200.0, 170.0, 150.0]));
    }

    #[test]
    fn mesh_smoothing_spreads_a_spike_and_keeps_seam_copies_together() {
        let vertices = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [-1.0, 0.0, 0.0], [0.0, -1.0, 0.0], [1.0, 0.0, 0.0]];
        let triangles = [[0, 1, 2], [0, 2, 3], [0, 3, 4], [0, 4, 5]];
        let mut spike = vec![[0.0f32; 3]; 6];
        spike[0] = [4.0, 0.0, 0.0];
        let smoothed = smooth_over_mesh(&spike, &vertices, &triangles, &[false; 6], 3);
        assert!(smoothed[0][0] < 4.0 && smoothed[0][0] > 0.0, "{smoothed:?}");
        assert!(smoothed[2][0] > 0.0, "the spike reaches its neighbours: {smoothed:?}");
        assert_eq!(smoothed[1], smoothed[5], "seam copies split apart");
        let total: f32 = smoothed[..5].iter().map(|v| v[0]).sum();
        assert!(total > 2.0, "smoothing moves the spike around, it does not drain it: {total}");
    }

    #[test]
    fn closest_triangle_points_cover_the_face_edges_and_corners() {
        let triangle = [[0.0, 0.0, 0.0], [2.0, 0.0, 0.0], [0.0, 2.0, 0.0]];
        let near = |p: [f32; 3]| closest_on_triangle(p, triangle).map(|w| (w * 100.0).round() / 100.0);
        assert_eq!(near([0.5, 0.5, 3.0]), [0.5, 0.25, 0.25], "above the face");
        assert_eq!(near([1.0, -1.0, 0.0]), [0.5, 0.5, 0.0], "beside edge ab");
        assert_eq!(near([2.0, 2.0, 0.0]), [0.0, 0.5, 0.5], "beside edge bc");
        assert_eq!(near([-1.0, -1.0, 1.0]), [1.0, 0.0, 0.0], "past corner a");
        assert_eq!(near([0.0, 5.0, 0.0]), [0.0, 0.0, 1.0], "past corner c");
    }

    fn morph_beard_sources(interner: &StringInterner, npc_parts: &[(&str, u32)], parts: &[(u32, &str, &str, &[u32])]) -> (Record, HashMap<FormKey, Record>) {
        let sig = |name: &str| conv_legacy_model::ids::SubrecordSig::from_str(name).unwrap();
        let key = |local| FormKey { plugin: interner.intern("Fallout3.esm"), local };
        let mut npc = Record::new(SigCode::from_str("NPC_").unwrap(), key(0xA60));
        npc.fields.extend(npc_parts.iter().map(|&(name, local)| FieldEntry { sig: sig(name), value: FieldValue::FormKey(key(local)) }));
        let records = parts
            .iter()
            .map(|&(local, record_sig, model, leaves)| {
                let mut record = Record::new(SigCode::from_str(record_sig).unwrap(), key(local));
                if !model.is_empty() {
                    record.fields.push(FieldEntry { sig: sig("MODL"), value: FieldValue::String(interner.intern(model)) });
                }
                record.fields.extend(leaves.iter().map(|&leaf| FieldEntry { sig: sig("HNAM"), value: FieldValue::FormKey(key(leaf)) }));
                (key(local), record)
            })
            .collect();
        (npc, records)
    }

    #[test]
    fn fo4_morph_npcs_wear_their_converted_beard_not_the_fo4_beard_its_formid_fell_to() {
        let interner = StringInterner::new();
        let (npc, records) = morph_beard_sources(
            &interner,
            &[("HNAM", 0x2B9E5), ("PNAM", 0x02E379), ("PNAM", 0x0B5BEA)],
            &[
                (0x2B9E5, "HAIR", r"Characters\Hair\HairBuzz.NIF", &[]),
                (0x02E379, "HDPT", r"Characters\Hair\BeardFull.NIF", &[]),
                (0x0B5BEA, "HDPT", r"Characters\Hair\EyebrowM.NIF", &[]),
            ],
        );
        let beards = morph_beards(&npc, RaceClass::HumanMale, &interner, |key| records.get(&key).cloned());
        let [(beard, _, from_composite, stand_in)] = &beards[..] else { panic!("one beard: {}", beards.len()) };
        assert_eq!((beard.local, *from_composite), (0x02E379, false));
        assert_eq!((stand_in.plugin.as_str(), stand_in.local), ("Fallout4.esm", 0x135A9A), "Beard06 skins it");
        assert!(morph_beards(&npc, RaceClass::HumanFemale, &interner, |key| records.get(&key).cloned()).is_empty());

        let key = LegacyPartKey {
            part_name: "fallout3.esm:02e379|fo4head".into(),
            race_class: RaceClass::HumanMale,
            source_head_profile: SourceHeadProfile::Standard,
            npc: None,
            from_composite: false,
        };
        let spec = HeadPartSpec { plugin: "FO3.esm".into(), local: 0x900200, model_path: String::new(), source_model_path: None, shape_name: String::new() };
        let converted = FacePartAsset { spec, nif: Default::default(), shape_ids: vec![], skin_reference: None, extra: None };
        let stand_in = Some(HairRef { plugin: stand_in.plugin.clone(), object_id: format!("{:06X}", stand_in.local) });
        let pnams = |parts: &HashMap<LegacyPartKey, Option<Arc<FacePartAsset>>>| {
            let mut records = vec![Record::new(SigCode::from_str("NPC_").unwrap(), FormKey { plugin: interner.intern("FO3.esm"), local: 0xA60 })];
            attach_morph_parts(&mut records, vec![(0, key.clone(), stand_in.clone())], parts, &interner);
            records[0].fields.iter().map(|field| field.value.clone()).collect::<Vec<_>>()
        };
        let fk = |plugin: &str, local| FieldValue::FormKey(FormKey { plugin: interner.intern(plugin), local });
        assert_eq!(pnams(&HashMap::from([(key.clone(), Some(Arc::new(converted)))])), [fk("FO3.esm", 0x900200)]);
        assert_eq!(pnams(&HashMap::from([(key.clone(), None)])), [fk("Fallout4.esm", 0x135A9A)]);
    }

    #[test]
    fn fo4_morph_composite_beards_become_their_converted_leaves() {
        let interner = StringInterner::new();
        let (npc, records) = morph_beard_sources(
            &interner,
            &[("PNAM", 0x066FD4), ("PNAM", 0x0B5BEA), ("PNAM", 0x0BCBFD)],
            &[
                (0x066FD4, "HDPT", r"Characters\Hair\BeardGoateeWide.nif", &[]),
                (0x0B5BEA, "HDPT", r"Characters\Hair\EyebrowM.NIF", &[]),
                (0x0BCBFD, "HDPT", "", &[0x0BCBED, 0x09F922]),
                (0x0BCBED, "HDPT", r"Characters\Hair\BeardSoulPatch.nif", &[]),
                (0x09F922, "HDPT", r"Characters\Hair\BeardMustache.nif", &[]),
            ],
        );
        let beards = morph_beards(&npc, RaceClass::HumanMale, &interner, |key| records.get(&key).cloned());
        let leaves: Vec<_> = beards.iter().map(|(key, part, from_composite, _)| (key.local, part.form_key.local, *from_composite)).collect();
        assert_eq!(leaves, [(0x066FD4, 0x066FD4, false), (0x0BCBED, 0x0BCBED, true), (0x09F922, 0x09F922, true)]);
        assert_eq!(morph_beards(&npc, RaceClass::GhoulMale, &interner, |key| records.get(&key).cloned()).len(), 3, "ghoul males keep their beards");
    }

    #[test]
    fn fo4_morph_beard_rides_the_fo4_face_with_the_heads_tris() {
        use nif_core_native::operations::access::vertex_positions;
        let root = std::env::var_os("B21_EXTRACTED").map(PathBuf::from).unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../extracted"));
        let (fnv, fo4) = (root.join("fnv"), root.join("fo4"));
        let head = fo4.join(TARGET_CHARACTER_ASSETS).join("basemalehead.nif");
        if !fnv.join("meshes/characters/hair/beardfull.nif").is_file() || !head.is_file() {
            return;
        }
        let race = RaceClass::HumanMale;
        let mesh = load_fo4_head_mesh(&head).unwrap();
        let shipped = Correspondence::load(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src/phase/resources/face/fnv_to_fo4_correspondence_male.npz")).unwrap();
        let (model, _, race_head) = morph_fit_inputs(&fo4, &[fnv.as_path()], race, &mesh, &shipped).unwrap();
        let fnv_tri = fnv.join("meshes/characters/head/headhuman.tri");
        let fnv_head = parse_tri_neutral_vertices(&fnv_tri).unwrap();
        let frame = fit_head_frame(&shipped.interpolate(&fnv_head).unwrap(), &mesh.0);
        let face = morph_face_fit(&[fnv.as_path()], &fo4, &TargetFaceAssets::default(), race, SourceHeadProfile::Standard, &frame, &model, &race_head).unwrap();

        let interner = StringInterner::new();
        let mut beard = Record::new(SigCode::from_str("HDPT").unwrap(), FormKey { plugin: interner.intern("FalloutNV.esm"), local: 0x02E379 });
        beard.fields.push(FieldEntry {
            sig: conv_legacy_model::ids::SubrecordSig::from_str("MODL").unwrap(),
            value: FieldValue::String(interner.intern(r"Characters\Hair\BeardFull.NIF")),
        });
        assert_eq!(beard_head_profile(&beard, race, &interner), SourceHeadProfile::Standard);
        let mut old_beard = beard.clone();
        old_beard.fields[0].value = FieldValue::String(interner.intern(r"Characters\Hair\BeardFullOld.NIF"));
        assert_eq!(beard_head_profile(&old_beard, race, &interner), SourceHeadProfile::Old);
        let reference = target_beard_spec(&HairRef::from_key(beard.form_key, &interner), race).unwrap();
        let out = tempfile::tempdir().unwrap();
        let key = FormKey { plugin: interner.intern("FNV.esm"), local: 0x900 };
        let inputs = legacy_parts::SharedFaceInputs::default();
        let convert = |face: Option<&FaceFit>| {
            legacy_parts::convert_part(&beard, "B21_LegacyHeadPart_Test", key, None, race, &reference, Some(&frame), None, face, None, &[fnv.as_path()], &fo4, out.path(), &interner, &inputs, None, false)
                .unwrap()
        };
        let (asset, mut records) = convert(Some(&face));
        face.add_tris(&mut records[0], &asset, &anim_tri::AnimTris::new(out.path().join("data"), anim_tri::out_dir("FNV.esm")), &interner);
        let record = &records[0];
        let field = |sig: &str| record.fields.iter().filter(|field| field.sig.as_str() == sig).map(|field| field.value.clone()).collect::<Vec<_>>();
        assert_eq!(field("PNAM"), [FieldValue::Uint(4)], "FacialHair");
        assert_eq!(field("NAM0"), [FieldValue::Uint(1), FieldValue::Uint(2)], "Tri, then ChargenMorph");
        let positions = vertex_positions(&asset.nif.blocks[asset.shape_ids[0]]).unwrap();
        let tris: Vec<anim_tri::Tri> = field("NAM1")
            .iter()
            .map(|path| match path {
                FieldValue::String(path) => anim_tri::Tri::load(&out.path().join("data/Meshes").join(interner.resolve(*path).unwrap().replace('\\', "/"))).unwrap(),
                other => panic!("{other:?}"),
            })
            .collect();
        let peak = |tri: &anim_tri::Tri, name: &str| {
            tri.morphs.iter().find(|(label, _)| label == name).map_or(0.0, |(_, delta)| delta.iter().map(|d| (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt()).fold(0.0, f32::max))
        };
        assert!(tris.iter().all(|tri| tri.vertex_count() == positions.len()), "the tris pair with the shape by index");
        assert!(peak(&tris[0], "JawOpen") > 2.0, "the jaw carries the chin: {}", peak(&tris[0], "JawOpen"));
        assert!(peak(&tris[1], "Underbite") > 0.3, "the chargen jaw slider moves it: {}", peak(&tris[1], "Underbite"));

        let under = positions.iter().filter(|&&p| face.target.standoff(p).0 < BEARD_CLEARANCE - 1e-3).count();
        assert_eq!(under, 0, "beard vertices under or on FO4's skin");

        let (unplaced, _) = convert(None);
        let unplaced = vertex_positions(&unplaced.nif.blocks[unplaced.shape_ids[0]]).unwrap();
        let fnv_head: Vec<[f32; 3]> = fnv_head.into_iter().map(|vertex| apply_head_frame(&frame, vertex)).collect();
        let (on_fnv, on_fo4) = (HeadSurface::new(&fnv_head, parse_tri_triangles(&fnv_tri).unwrap().into_iter()), HeadSurface::new(&mesh.0, mesh.1.iter().copied()));
        let mut drift: Vec<f32> = unplaced.iter().zip(&positions).map(|(&fnv, &fo4)| (on_fo4.standoff(fo4).0 - on_fnv.standoff(fnv).0).abs()).collect();
        drift.sort_by(f32::total_cmp);
        let (median, p90) = (drift[drift.len() / 2], drift[drift.len() * 9 / 10]);
        assert!(median < 0.02 && p90 < 0.1, "gap change per vertex: median {median:.3}, p90 {p90:.3}");
    }

    #[test]
    fn human_skin_tone_is_fitted_to_the_fo4_body_it_renders_on() {
        let soft_light = |b: f64, t: f64| {
            if t < 0.5 { 2.0 * b * t + (1.0 - 2.0 * t) * b * b } else { b.sqrt() * (2.0 * t - 1.0) + (1.0 - t) * 2.0 * b }
        };
        let male = fo4_body_diffuse_mean(RaceClass::HumanMale).unwrap();
        let female = fo4_body_diffuse_mean(RaceClass::HumanFemale).unwrap();
        // Vanilla neck-ring bytes of the `_d` and the NPC's QNAM: the fit must give back the QNAM the CK baked.
        for (npc, neck, qnam) in [
            ("MoeCronin", [142.0, 109.0, 93.0], [0.894, 0.812, 0.804]),
            ("MalcolmLatimer", [92.0, 76.0, 69.0], [0.494, 0.553, 0.612]),
            ("PastorClements", [64.0, 48.0, 43.0], [0.251, 0.259, 0.325]),
            ("DiamondCityResidentM02Market", [116.0, 90.0, 69.0], [0.675, 0.659, 0.616]),
        ] {
            let tint = soft_light_tint_matching(male, neck);
            for channel in 0..3 {
                assert!((f64::from(tint[channel]) - qnam[channel]).abs() < 0.07, "{npc} channel {channel}: {tint:?} vs {qnam:?}");
                let body = soft_light(male[channel] / 255.0, f64::from(tint[channel])) * 255.0;
                assert!((body - neck[channel]).abs() < 0.5, "{npc} channel {channel}: body {body} vs neck {neck:?}");
            }
        }
        for (npc, race, neck, qnam) in [
            ("DiamondCitySchoolChildM03", RaceClass::ChildMale, [104.6, 81.9, 69.0], [0.549, 0.576, 0.616]),
            ("PetePembroke", RaceClass::ChildMale, [145.9, 115.7, 99.8], [0.914, 0.855, 0.847]),
            ("NinaRodriguez", RaceClass::ChildFemale, [124.6, 89.5, 73.7], [0.749, 0.682, 0.667]),
            ("V81ChildF01", RaceClass::ChildFemale, [142.0, 107.8, 89.6], [0.906, 0.827, 0.796]),
        ] {
            let tint = soft_light_tint_matching(fo4_body_diffuse_mean(race).unwrap(), neck);
            assert!((0..3).all(|channel| (f64::from(tint[channel]) - qnam[channel]).abs() < 0.11), "{npc}: {tint:?} vs {qnam:?}");
            assert!(template_qnam(race).is_some() && skin_tone_tint_index(race).is_some(), "{npc}");
        }
        let micky = soft_light_tint_matching(male, [70.0, 38.0, 33.0]);
        assert!(micky.iter().all(|channel| *channel < 0.45), "{micky:?}");
        assert_eq!(soft_light_tint_matching(female, [250.0, 240.0, 230.0])[0], 1.0, "a pale neck stops at what FO4's body can reach");
        assert_eq!(fo4_body_diffuse_mean(RaceClass::GhoulMale), None, "ghouls keep the scaled template tone");
    }

    fn make_npy_f32(shape: &[usize], data: &[f32]) -> Vec<u8> {
        let total: usize = shape.iter().product();
        assert_eq!(data.len(), total);
        let shape_str = if shape.len() == 1 {
            format!("({},)", shape[0])
        } else {
            let parts: Vec<String> = shape.iter().map(|n| n.to_string()).collect();
            format!("({})", parts.join(", "))
        };
        let header = format!("{{'descr': '<f4', 'fortran_order': False, 'shape': {shape_str}, }}");
        let header_raw = header.as_bytes();
        let header_len_value = ((header_raw.len() + 1 + 63) / 64) * 64; // +1 for newline
        let mut padded_header = vec![b' '; header_len_value];
        padded_header[..header_raw.len()].copy_from_slice(header_raw);
        padded_header[header_len_value - 1] = b'\n';

        let mut out = vec![
            0x93, b'N', b'U', b'M', b'P', b'Y',
            1, 0,
        ];
        let len_u16 = header_len_value as u16;
        out.extend_from_slice(&len_u16.to_le_bytes());
        out.extend_from_slice(&padded_header);
        for &f in data {
            out.extend_from_slice(&f.to_le_bytes());
        }
        out
    }

    fn make_npy_i32(shape: &[usize], data: &[i32]) -> Vec<u8> {
        let total: usize = shape.iter().product();
        assert_eq!(data.len(), total);
        let shape_str = if shape.len() == 1 {
            format!("({},)", shape[0])
        } else {
            let parts: Vec<String> = shape.iter().map(|n| n.to_string()).collect();
            format!("({})", parts.join(", "))
        };
        let header = format!("{{'descr': '<i4', 'fortran_order': False, 'shape': {shape_str}, }}");
        let header_raw = header.as_bytes();
        let header_len_value = ((header_raw.len() + 1 + 63) / 64) * 64;
        let mut padded_header = vec![b' '; header_len_value];
        padded_header[..header_raw.len()].copy_from_slice(header_raw);
        padded_header[header_len_value - 1] = b'\n';

        let mut out = vec![0x93, b'N', b'U', b'M', b'P', b'Y', 1, 0];
        out.extend_from_slice(&(header_len_value as u16).to_le_bytes());
        out.extend_from_slice(&padded_header);
        for &i in data {
            out.extend_from_slice(&i.to_le_bytes());
        }
        out
    }

    #[test]
    fn parse_npy_f32_and_i32_roundtrip() {
        let data = [1.0f32, 2.0, 3.0, 4.0, 5.0, 6.0];
        let bytes = make_npy_f32(&[2, 3], &data);
        let (floats, shape) = parse_npy_f32(&bytes).unwrap();
        assert_eq!(shape, vec![2, 3]);
        assert_eq!(floats.len(), 6);
        for (a, &b) in floats.iter().zip(data.iter()) {
            assert!((a - b).abs() < 1e-6, "{a} != {b}");
        }

        let data = [0i32, 1, 2, 3, 4, 5];
        let bytes = make_npy_i32(&[3, 2], &data);
        let (ints, shape) = parse_npy_i32(&bytes).unwrap();
        assert_eq!(shape, vec![3, 2]);
        assert_eq!(ints, data.to_vec());
    }

    #[test]
    fn truncated_i32_npy_is_an_error_not_a_panic() {
        let bytes = make_npy_i32(&[3, 2], &[0, 1, 2, 3, 4, 5]);
        assert!(parse_npy_i32(&bytes[..bytes.len() - 1]).is_err());
        assert!(parse_npy_i32(&bytes[..12]).is_err());
        let mut long_header = bytes.clone();
        long_header[8..10].copy_from_slice(&u16::MAX.to_le_bytes());
        assert!(parse_npy_i32(&long_header).is_err());
        let mut v2_stub = bytes[..11].to_vec();
        v2_stub[6] = 2;
        assert!(parse_npy_i32(&v2_stub).is_err());
    }

    #[test]
    fn tri_neutral_includes_modifier_vertices_from_header_offset_44() {
        let mut bytes = vec![0u8; TRI_HEADER_SIZE + 5 * 12];
        bytes[..8].copy_from_slice(TRI_MAGIC);
        bytes[8..12].copy_from_slice(&2u32.to_le_bytes());
        bytes[36..40].copy_from_slice(&1u32.to_le_bytes());
        bytes[44..48].copy_from_slice(&3u32.to_le_bytes());
        for (index, chunk) in bytes[TRI_HEADER_SIZE..].chunks_exact_mut(12).enumerate() {
            chunk[..4].copy_from_slice(&(index as f32).to_le_bytes());
        }
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(file.path(), bytes).unwrap();

        let vertices = parse_tri_neutral_vertices(file.path()).unwrap();

        assert_eq!(vertices.len(), 5);
        assert_eq!(vertices[4][0], 4.0);
    }

    #[test]
    fn egm_parser_retains_symmetric_and_asymmetric_morphs_exactly() {
        let mut bytes = vec![0u8; EGM_HEADER_SIZE];
        bytes[..EGM_MAGIC.len()].copy_from_slice(EGM_MAGIC);
        bytes[8..12].copy_from_slice(&1u32.to_le_bytes());
        bytes[12..16].copy_from_slice(&1u32.to_le_bytes());
        bytes[16..20].copy_from_slice(&1u32.to_le_bytes());
        for (scale, values) in [(0.5f32, [2i16, 4, 6]), (0.25, [8, 12, 16])] {
            bytes.extend_from_slice(&scale.to_le_bytes());
            for value in values {
                bytes.extend_from_slice(&value.to_le_bytes());
            }
        }
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(file.path(), bytes).unwrap();

        let parsed = parse_egm_basis_full(file.path()).unwrap();
        assert_eq!(parsed.symmetric_count, 1);
        assert_eq!(parsed.asymmetric_count, 1);
        assert_eq!(parsed.vertex_count, 1);
        assert_eq!(parsed.basis, vec![1.0, 2.0, 3.0, 2.0, 3.0, 4.0]);
        let deformed = reconstruct_fnv_face_from_basis(
            &[[10.0, 20.0, 30.0]],
            2,
            1,
            &parsed.basis,
            &[1.0, 2.0],
        )
        .unwrap();
        assert_eq!(deformed, vec![[15.0, 28.0, 41.0]]);
        let (count, vertices, basis) = parse_egm_basis(file.path()).unwrap();
        assert_eq!((count, vertices), (2, 1));
        assert_eq!(basis, parsed.basis);
    }

    #[test]
    fn face_bake_extracts_geometry_coefficients_in_egm_order() {
        let interner = StringInterner::new();
        let mut record = Record::new(
            SigCode::from_str("NPC_").unwrap(),
            FormKey {
                plugin: interner.intern("Source.esm"),
                local: 0x800,
            },
        );
        for (sig, values) in [("FGGA", vec![0.25f32; 30]), ("FGGS", vec![0.0f32; 50])] {
            record.fields.push(FieldEntry {
                sig: conv_legacy_model::ids::SubrecordSig::from_str(sig).unwrap(),
                value: FieldValue::Bytes(
                    values
                        .iter()
                        .flat_map(|value| value.to_le_bytes())
                        .collect(),
                ),
            });
        }
        let coefficients = extract_facegen_geometry_coefficients(&record).unwrap();
        assert_eq!(&coefficients[..50], &[0.0; 50]);
        assert_eq!(&coefficients[50..], &[0.25; 30]);
        assert!(should_attempt_bake(RaceClass::HumanMale, &coefficients));
        record.fields.retain(|field| field.sig.0 != *b"FGGA");
        let neutral_asymmetry = extract_facegen_geometry_coefficients(&record).unwrap();
        assert_eq!(&neutral_asymmetry[50..], &[0.0; 30]);
    }

    #[test]
    fn strict_facegen_rejects_unknown_egm_bytes() {
        let mut bytes = vec![0u8; EGM_HEADER_SIZE];
        bytes[..EGM_MAGIC.len()].copy_from_slice(EGM_MAGIC);
        bytes.push(0);
        let egm = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(egm.path(), bytes).unwrap();
        assert!(
            parse_egm_basis_full(egm.path())
                .unwrap_err()
                .to_string().contains("payload length mismatch")
        );
    }

    #[test]
    fn checked_in_correspondence_loads_from_zip64_npz() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("src/phase/resources/face/fnv_to_fo4_correspondence_male.npz");

        let correspondence = Correspondence::load(&path).unwrap();

        assert_eq!(correspondence.sample_count, 1696);
        assert_eq!(correspondence.triangle_indices.len(), 1696);
        assert_eq!(correspondence.barycentrics.len(), 1696);
    }

    #[test]
    fn race_classification_uses_race_id_and_npc_sex() {
        for (oid, expected) in [
            ("000019", RaceClass::HumanMale),
            ("00f43d", RaceClass::HumanMale),
            ("00001a", RaceClass::HumanFemale),
            ("0038e9", RaceClass::HumanFemale),
            ("ffffff", RaceClass::Unknown),
        ] {
            assert_eq!(classify_race(oid), expected, "oid={oid}");
        }
        assert_eq!(classify_source_race("003b3e", false), RaceClass::GhoulMale);
        assert_eq!(classify_source_race("003b3e", true), RaceClass::GhoulFemale);
        assert_eq!(classify_source_race("0083d7", false), RaceClass::GhoulMale);
        for object_id in FNV_CHILD_IDS {
            assert_eq!(classify_source_race(object_id, false), RaceClass::ChildMale);
            assert_eq!(
                classify_source_race(object_id, true),
                RaceClass::ChildFemale
            );
        }

        let interner = StringInterner::new();
        for (local, male, female) in [
            (
                FO4_HUMAN_RACE_LOCAL,
                RaceClass::HumanMale,
                RaceClass::HumanFemale,
            ),
            (
                FO4_GHOUL_RACE_LOCAL,
                RaceClass::GhoulMale,
                RaceClass::GhoulFemale,
            ),
            (
                FO4_HUMAN_CHILD_RACE_LOCAL,
                RaceClass::ChildMale,
                RaceClass::ChildFemale,
            ),
        ] {
            let race = FormKey {
                local,
                plugin: interner.intern("Fallout4.esm"),
            };
            assert_eq!(classify_mapped_race(Some(race), false), male, "{local:06X}");
            assert_eq!(
                classify_mapped_race(Some(race), true),
                female,
                "{local:06X}"
            );
        }
        assert_eq!(
            RaceClass::GhoulMale.mandatory_head_parts(),
            FO4_GHOUL_MALE_HEAD_PARTS
        );
        assert_eq!(
            RaceClass::GhoulFemale.mandatory_head_parts(),
            FO4_GHOUL_FEMALE_HEAD_PARTS
        );
        assert_eq!(
            RaceClass::ChildMale.mandatory_head_parts(),
            FO4_CHILD_MALE_HEAD_PARTS
        );
        assert_eq!(
            RaceClass::ChildFemale.mandatory_head_parts(),
            FO4_CHILD_FEMALE_HEAD_PARTS
        );
    }

    #[test]
    fn legacy_facegen_detail_offsets_the_race_head() {
        let head = [141, 109, 89, 7];
        assert_eq!(add_legacy_facegen_detail_to_head(&head, 1, 1, &[85, 87, 93, 0], 1, 1), [56, 28, 20, 255]);
        assert_eq!(add_legacy_facegen_detail_to_head(&head, 1, 1, &[128, 128, 128, 0], 1, 1), [142, 110, 90, 255]);
        assert_eq!(add_legacy_facegen_detail_to_head(&head, 1, 1, &[0, 0, 0, 0], 1, 1), [0, 0, 0, 255]);
    }

    #[test]
    fn skyrim_facegen_tint_soft_lights_the_head_and_the_detail_map_ages_it() {
        let image = |width, height, rgba: Vec<u8>| directxtex_native::DdsRgbaImage { width, height, rgba, dxgi_format: 0 };
        let head = image(2, 2, [128, 128, 128, 7].repeat(4));
        let tint = image(2, 1, [[128, 128, 128, 255], [82, 61, 49, 255]].concat());

        let plain = skyrim_facegen_base_color(&head, &tint, None);

        assert_eq!(plain, [[128, 128, 128, 255], [105, 95, 89, 255]].concat().repeat(2), "b² + 2tb(1 - b), not 2tb");
        let blank = image(1, 1, vec![63, 64, 63, 255]);
        assert_eq!(skyrim_facegen_base_color(&head, &tint, Some(&blank)), plain, "BlankDetailmap is neutral");
        let aged = image(1, 1, vec![31, 32, 31, 255]);
        assert_eq!(&skyrim_facegen_base_color(&head, &tint, Some(&aged))[0..4], &[64, 64, 64, 255], "half the neutral detail halves the face");
    }

    #[test]
    fn only_hair_tinted_shaders_name_a_palette_diffuse() {
        use nif_core_native::model::{NifFile, NifValue};
        let mut nif = NifFile::new("skyrimse");
        for (shader_type, diffuse) in [(6, r"textures\actors\character\hair\HairLong.dds"), (0, r"textures\actors\character\hair\HairLongScalp.dds")] {
            let set = nif.add_block("BSShaderTextureSet", None);
            nif.blocks[set].set_field("Textures", NifValue::Array(vec![NifValue::String(diffuse.into())]));
            let shader = nif.add_block("BSLightingShaderProperty", None);
            nif.blocks[shader].set_field("Shader Type", NifValue::UInt(shader_type));
            nif.blocks[shader].set_field("Texture Set", NifValue::Ref(set as i32));
        }

        assert_eq!(hair_tint_diffuses(&nif), [r"textures\actors\character\hair\HairLong.dds"]);
    }

    #[test]
    fn skyrim_hair_tinted_parts_become_fo4_palette_hair_with_their_own_alpha() {
        use nif_core_native::model::{NifFile, NifValue};
        let source = tempfile::tempdir().unwrap();
        let mod_path = tempfile::tempdir().unwrap();
        let texture = source.path().join("textures/actors/character/hair/Test.dds");
        std::fs::create_dir_all(texture.parent().unwrap()).unwrap();
        directxtex_native::write_dds_rgba_image(&texture, 4, 4, &[120, 100, 90, 255].repeat(16), "R8G8B8A8_UNORM", false).unwrap();
        let material = r"Materials\actors\character\facegendata\facegeom\skyrim.esm\00000001_3.bgsm";
        let material_file = mod_path.path().join("data").join(material.replace('\\', "/"));
        std::fs::create_dir_all(material_file.parent().unwrap()).unwrap();
        std::fs::write(&material_file, b"BGSM").unwrap();
        let part = |nif: &mut NifFile, name: &str, shader_type: u64, slots: [&str; 8], flags: u64, alpha: (u64, u64)| {
            let set = nif.add_block("BSShaderTextureSet", None);
            nif.blocks[set].set_field("Textures", NifValue::Array(slots.map(|path| NifValue::String(path.into())).to_vec()));
            let shader = nif.add_block("BSLightingShaderProperty", None);
            for (key, value) in [("Shader Type", NifValue::UInt(shader_type)), ("Name", NifValue::String(material.into())), ("Shader Flags 1", NifValue::UInt(flags)), ("Shader Flags 2", NifValue::UInt(0)), ("Texture Set", NifValue::Ref(set as i32))] {
                nif.blocks[shader].set_field(key, value);
            }
            let alpha_property = nif.add_block("NiAlphaProperty", None);
            nif.blocks[alpha_property].set_field("Flags", NifValue::UInt(alpha.0));
            nif.blocks[alpha_property].set_field("Threshold", NifValue::UInt(alpha.1));
            let shape = nif.add_block("BSSubIndexTriShape", None);
            for (key, value) in [("Name", NifValue::String(name.into())), ("Shader Property", NifValue::Ref(shader as i32)), ("Alpha Property", NifValue::Ref(alpha_property as i32))] {
                nif.blocks[shape].set_field(key, value);
            }
            (shape, shader, set, alpha_property)
        };
        let references: Vec<_> = ["hair", "beard", "decal"]
            .into_iter()
            .map(|kind| {
                let mut reference = NifFile::new("fo4");
                let spec = format!("{kind}_s.dds");
                let (shape, ..) = part(&mut reference, kind, 0, ["d.dds", "n.dds", "f.dds", "HairColor_LGrad_d.dds", "", "", "", spec.as_str()], 0x8040_0213, (4844, 90));
                (reference, shape)
            })
            .collect();
        let mut nif = NifFile::new("fo4");
        let (_, hair_shader, hair_set, hair_alpha) = part(&mut nif, "HairMaleNord04", 6, [r"textures\actors\character\hair\Test.dds", "", "", "", "", "", "", ""], 0x8040_000B, (4844, 130));
        let vignar = NifValue::Struct([("r", 140.0), ("g", 150.0), ("b", 170.0)].into_iter().map(|(key, value)| (key.to_string(), NifValue::Float(value / 255.0))).collect());
        nif.blocks[hair_shader].set_field("Hair Tint Color", vignar);
        let (_, head_shader, ..) = part(&mut nif, "Head", 4, ["head_d.dds", "", "", "", "", "", "", ""], 0, (4844, 128));

        let color = use_fo4_hair_palette(&mut nif, &references, source.path(), mod_path.path(), "Skyrim").unwrap();

        assert_eq!(color, Some(0x0019_EE5C), "HairColor14Grey is FO4's Gray");
        let shader = &nif.blocks[hair_shader];
        assert_eq!(shader.get_field("Shader Type"), Some(&NifValue::UInt(0)));
        assert_eq!(shader.get_field("Name"), Some(&NifValue::String(String::new())), "no material name: the NIF fields render");
        assert!(!material_file.exists(), "the per-NPC BGSM it no longer names is gone");
        assert_eq!(shader.get_field("Grayscale to Palette Scale"), Some(&NifValue::Float(f64::from(0.738f32))));
        assert_eq!(shader.get_field("Shader Flags 1").map(NifValue::as_i64), Some(0x8040_021B), "the hair reference's flags plus Skyrim's vertex alpha");
        assert_eq!(shader.get_field("Shader Flags 2").map(NifValue::as_i64), Some(1 << 21), "anisotropic hair highlight");
        let Some(NifValue::Array(slots)) = nif.blocks[hair_set].get_field("Textures") else { panic!("no textures") };
        assert_eq!(slots[0], NifValue::String(r"textures\Skyrim\HeadParts\actors\character\hair\Test.dds".into()));
        assert_eq!((&slots[3], &slots[7]), (&NifValue::String("HairColor_LGrad_d.dds".into()), &NifValue::String("hair_s.dds".into())));
        let palette = directxtex_native::read_dds_rgba_image(&mod_path.path().join(r"data/Textures/Skyrim/HeadParts/actors/character/hair/Test.dds")).unwrap();
        // BC3 keeps color as 5:6:5, so a 150 grey reads back as 148/150/148.
        assert!(palette.rgba.chunks_exact(4).all(|texel| texel[..3].iter().all(|channel| channel.abs_diff(150) <= 3)), "greyscale at vanilla hair brightness: {:?}", &palette.rgba[..4]);
        assert_eq!(nif.blocks[hair_alpha].get_field("Threshold"), Some(&NifValue::UInt(130)), "Skyrim's own alpha test");
        assert_eq!(nif.blocks[head_shader].get_field("Shader Type"), Some(&NifValue::UInt(4)), "the head is no hair part");
    }

    #[test]
    fn head_frame_fit_recovers_per_axis_scale_and_offset() {
        let source = [[0.0, 0.0, 0.0], [1.0, 2.0, 3.0], [-2.0, 5.0, 10.0], [4.0, -1.0, 15.0]];
        let target = source.map(|v| [v[0] * 1.1 + 0.5, v[1] * 0.9 - 1.0, v[2] - 7.0]);
        let frame = fit_head_frame(&source, &target);
        for (s, t) in source.iter().zip(&target) {
            let mapped = apply_head_frame(&frame, *s);
            assert!(mapped.iter().zip(t).all(|(a, b)| (a - b).abs() < 1e-4), "{mapped:?} vs {t:?}");
        }
        assert_eq!(fit_head_frame(&[[1.0; 3]], &[[3.0; 3]]), [[1.0, 2.0]; 3]);
    }

    #[test]
    fn oblivion_head_is_set_on_fo4_by_the_fronts_of_its_eyes() {
        let eyes = |y: f32, z: f32| [[-3.0, y - 1.0, z], [-2.0, y, z + 0.5], [-1.0, y - 1.0, z], [1.0, y - 1.0, z], [2.0, y, z - 0.5], [3.0, y - 1.0, z]];
        let frame = eye_aligned_head_frame(&eyes(8.87, 6.04), &eyes(6.90, 2.84)).unwrap();
        assert!(frame.iter().all(|axis| axis[0] == 1.0), "translation only: {frame:?}");
        let moved = apply_head_frame(&frame, [0.0, 8.87, 6.04]);
        assert!(moved.iter().zip([0.0, 6.90, 2.84]).all(|(a, b)| (a - b).abs() < 1e-5), "{moved:?}");
        assert_eq!(eye_aligned_head_frame(&eyes(8.87, 6.04)[..3], &eyes(6.90, 2.84)), None, "one eye is no midpoint");
    }

    #[test]
    fn oblivion_race_coefficients_offset_both_sexes_and_fnv_keeps_its_female_set() {
        let interner = StringInterner::new();
        let coefficients = |value: f32, count: usize| FieldValue::Bytes(std::iter::repeat_n(value.to_le_bytes(), count).flatten().collect());
        let record = |sig: &[u8; 4], fields: Vec<(&[u8; 4], FieldValue)>| {
            let mut record = Record::new(SigCode(*sig), FormKey { plugin: interner.intern("Oblivion.esm"), local: 1 });
            record.fields = fields.into_iter().map(|(sig, value)| FieldEntry { sig: conv_legacy_model::ids::SubrecordSig(*sig), value }).collect();
            record
        };
        let npc = record(b"NPC_", vec![(b"FGGS", coefficients(0.5, 50)), (b"FGGA", coefficients(0.25, 30))]);
        let oblivion_race = record(b"RACE", vec![(b"FGGS", coefficients(2.0, 50)), (b"FGGA", coefficients(1.0, 30))]);
        for female in [false, true] {
            let face = npc_face_geometry_coefficients(&npc, Some(&oblivion_race), female).unwrap();
            assert_eq!((face[0], face[50]), (2.5, 1.25), "female {female}");
        }
        let fnv_race = record(b"RACE", vec![(b"FGGS", coefficients(2.0, 50)), (b"FGGS", coefficients(-2.0, 50))]);
        assert_eq!(npc_face_geometry_coefficients(&npc, Some(&fnv_race), true).unwrap()[0], -1.5);
        assert_eq!(npc_face_geometry_coefficients(&npc, Some(&fnv_race), false).unwrap()[0], 2.5);
    }

    #[test]
    fn skin_tone_replaces_qnam_before_the_morph_fields() {
        let interner = StringInterner::new();
        let field = |name: &str, value| FieldEntry { sig: conv_legacy_model::ids::SubrecordSig::from_str(name).unwrap(), value };
        let mut record = Record::new(SigCode(*b"NPC_"), FormKey { plugin: interner.intern("A.esp"), local: 0x800 });
        record.fields = vec![field("FTST", FieldValue::Uint(0)), field("QNAM", FieldValue::Uint(0)), field("TETI", FieldValue::Uint(0))].into();
        set_skin_tone(&mut record, [0.5, 0.25, 1.0], RaceClass::GhoulMale);
        let order = record.fields.iter().map(|entry| entry.sig.as_str().to_string()).collect::<Vec<_>>();
        assert_eq!(order, ["FTST", "QNAM", "TETI"]);
        let FieldValue::Bytes(bytes) = &record.fields[1].value else { panic!() };
        assert_eq!(&bytes[..4], &0.5f32.to_le_bytes());
        assert_eq!(&bytes[12..], &1.0f32.to_le_bytes());
    }

    #[test]
    fn human_skin_tone_also_writes_the_skin_tone_tint_entry_once() {
        let interner = StringInterner::new();
        let field = |name: &str, value| FieldEntry { sig: conv_legacy_model::ids::SubrecordSig::from_str(name).unwrap(), value };
        let mut record = Record::new(SigCode(*b"NPC_"), FormKey { plugin: interner.intern("A.esp"), local: 0x800 });
        record.fields = vec![
            field("FTST", FieldValue::Uint(0)),
            field("TETI", FieldValue::Bytes(smallvec::smallvec![2, 0, 0x1B, 0x06])),
            field("TEND", FieldValue::Bytes(smallvec::smallvec![100])),
            field("FMIN", FieldValue::Uint(0)),
        ]
        .into();
        for _ in 0..2 {
            set_skin_tone(&mut record, [0.894, 0.812, 0.804], RaceClass::HumanMale);
        }
        let order = record.fields.iter().map(|entry| entry.sig.as_str().to_string()).collect::<Vec<_>>();
        assert_eq!(order, ["FTST", "QNAM", "TETI", "TEND", "TETI", "TEND", "FMIN"]);
        assert_eq!(record.fields[2].value, FieldValue::Bytes(smallvec::smallvec![1, 0, 0x84, 0x04]));
        assert_eq!(record.fields[3].value, FieldValue::Bytes(smallvec::smallvec![100, 228, 207, 205, 0, 0xFF, 0xFF]));
    }

    #[test]
    fn source_hair_color_picks_the_fo4_palette_row_that_renders_it() {
        assert_eq!(target_hair_color(Some([191, 183, 183]), RaceClass::HumanMale), Some(0x0019_EE5B));
        assert_eq!(target_hair_color(Some([66, 28, 15]), RaceClass::HumanFemale), Some(0x0019_EE62));
        assert_eq!(target_hair_color(Some([75, 50, 25]), RaceClass::HumanMale), Some(0x0019_EE69));
        assert_eq!(target_hair_color(Some([30, 28, 28]), RaceClass::HumanMale), Some(0x0019_EE60));
        assert_eq!(target_hair_color(Some([100, 75, 55]), RaceClass::HumanMale), Some(0x0019_EE66));
        assert_eq!(target_hair_color(None, RaceClass::HumanMale), RaceClass::HumanMale.template_hair_color());
    }

    #[test]
    fn npc_face_coefficients_add_the_race_base_for_the_npc_sex() {
        let interner = StringInterner::new();
        let key = FormKey { plugin: interner.intern("FalloutNV.esm"), local: 0x38E5 };
        let floats = |n: usize, v: f32| FieldValue::Bytes(v.to_le_bytes().repeat(n).into_iter().collect());
        let entry = |sig: &str, value| FieldEntry { sig: conv_legacy_model::ids::SubrecordSig::from_str(sig).unwrap(), value };
        let mut npc = Record::new(SigCode::from_str("NPC_").unwrap(), key);
        npc.fields.push(entry("FGGS", floats(50, 1.0)));
        npc.fields.push(entry("FGGA", floats(30, 0.5)));
        let mut race = Record::new(SigCode::from_str("RACE").unwrap(), key);
        race.fields.extend([
            entry("FGGS", floats(50, 2.0)),
            entry("FGGA", floats(30, 0.25)),
            entry("FGGS", floats(50, -4.0)),
            entry("FGGA", floats(30, 1.0)),
        ]);

        let male = npc_face_geometry_coefficients(&npc, Some(&race), false).unwrap();
        assert_eq!((male[0], male[49], male[50], male[79]), (3.0, 3.0, 0.75, 0.75));
        let female = npc_face_geometry_coefficients(&npc, Some(&race), true).unwrap();
        assert_eq!((female[0], female[50]), (-3.0, 1.5));
        assert_eq!(npc_face_geometry_coefficients(&npc, None, true).unwrap(), extract_facegen_geometry_coefficients(&npc).unwrap());
        let no_base = Record::new(SigCode::from_str("RACE").unwrap(), key);
        assert_eq!(npc_face_geometry_coefficients(&npc, Some(&no_base), false).unwrap()[0], 1.0);
    }

    #[test]
    fn every_emitted_hair_color_has_a_palette_index() {
        let races = [
            RaceClass::HumanMale,
            RaceClass::HumanFemale,
            RaceClass::GhoulMale,
            RaceClass::GhoulFemale,
            RaceClass::ChildMale,
        ];
        for source in [None, Some([191, 183, 183]), Some([120, 118, 116]), Some([90, 40, 10])] {
            for race in races {
                let local = target_hair_color(source, race).unwrap();
                assert!(hair_color_index(local).is_some(), "{local:06X}");
            }
        }
        assert_eq!(hair_color_index(0x0A_042E), Some(0.895));
    }

    #[test]
    fn old_humans_get_the_old_head_texture_and_age_tints_in_npc_order() {
        let interner = StringInterner::new();
        let key = FormKey { plugin: interner.intern("FNV_FO3.esm"), local: 0x800 };
        let field = |name: &str, value| FieldEntry {
            sig: conv_legacy_model::ids::SubrecordSig::from_str(name).unwrap(),
            value,
        };
        let mut record = Record::new(SigCode(*b"NPC_"), key);
        record.fields = vec![
            field("HCLF", FieldValue::Uint(0)),
            field("FTST", FieldValue::Uint(0)),
            field("QNAM", FieldValue::Uint(0)),
            field("FMIN", FieldValue::Float(1.0)),
        ]
        .into();
        let young = record.clone();
        let mut standard = young.clone();
        apply_age_fields(&mut standard, RaceClass::HumanMale, false, &interner);
        assert_eq!(standard.fields.len(), young.fields.len());
        apply_age_fields(&mut record, RaceClass::HumanMale, true, &interner);
        let order = record.fields.iter().map(|entry| entry.sig.as_str().to_string()).collect::<Vec<_>>();
        assert_eq!(order, ["HCLF", "FTST", "QNAM", "TETI", "TEND", "TETI", "TEND", "FMIN"]);
        assert_eq!(
            record.fields[1].value,
            FieldValue::FormKey(FormKey { plugin: interner.intern("Fallout4.esm"), local: FO4_SKIN_HEAD_OLD_MALE })
        );
        assert_eq!(record.fields[3].value, FieldValue::Bytes(smallvec::smallvec![2, 0, 0x1B, 0x06]));
        assert_eq!(record.fields[4].value, FieldValue::Bytes(smallvec::smallvec![100]));

        let mut female = young.clone();
        apply_age_fields(&mut female, RaceClass::HumanFemale, true, &interner);
        let tints: Vec<_> = female.fields.iter().filter(|f| f.sig.as_str() == "TETI").map(|f| f.value.clone()).collect();
        assert_eq!(tints, [1750u16, 1752].map(|i| FieldValue::Bytes(smallvec::SmallVec::from_slice(&[[2, 0], i.to_le_bytes()].concat()))));
    }

    #[test]
    fn unmapped_source_hair_does_not_collapse_every_npc_to_one_style() {
        let table = HairTable::load(EMBEDDED_HAIR_LOOKUP_YAML).unwrap();
        let even = HairRef {
            plugin: "FalloutNV.esm".to_string(),
            object_id: "000100".to_string(),
        };
        let odd = HairRef {
            plugin: "FalloutNV.esm".to_string(),
            object_id: "000101".to_string(),
        };

        assert_ne!(
            table.lookup(Some(&even), RaceClass::HumanMale),
            table.lookup(Some(&odd), RaceClass::HumanMale)
        );
        assert_ne!(
            table.lookup(Some(&even), RaceClass::HumanFemale),
            table.lookup(Some(&odd), RaceClass::HumanFemale)
        );
    }

    #[test]
    fn converted_morph_hair_carries_its_fo4_styles_hairlines() {
        let table = HairTable::load(EMBEDDED_HAIR_LOOKUP_YAML).unwrap();
        let fo4 = |object_id: &str| HairRef { plugin: "Fallout4.esm".to_string(), object_id: object_id.to_string() };
        assert_eq!(table.fo4_hairlines(Some(&fo4("144A9B"))), [0x0014_4A9A]);
        assert_eq!(table.fo4_hairlines(Some(&fo4("1D98DB"))), [0x001D_98D8, 0x001D_98D9, 0x001D_98DA]);
        assert!(table.fo4_hairlines(Some(&fo4("094D04"))).is_empty(), "Tough Enough has no hairline");
        assert!(table.fo4_hairlines(None).is_empty());
        let styles: HashSet<&str> = table.fo4_styles.values().flatten().map(|hair| hair.object_id.as_str()).collect();
        assert!(table.fo4_hairlines.keys().all(|hair| styles.contains(hair.as_str())), "hairlines only for styles in use");

        let interner = StringInterner::default();
        let key = |local| FormKey { plugin: interner.intern("FNV.esm"), local };
        let mut record = Record::new(SigCode(*b"HDPT"), key(0x800));
        for (sig, value) in [(*b"PNAM", FieldValue::Uint(3)), (*b"HNAM", FieldValue::FormKey(key(0x801))), (*b"RNAM", FieldValue::Uint(0))] {
            record.fields.push(FieldEntry { sig: conv_legacy_model::ids::SubrecordSig(sig), value });
        }
        let hairline = FormKey { plugin: interner.intern("Fallout4.esm"), local: 0x0014_4A9A };
        legacy_parts::add_extra_parts(&mut record, &[hairline]);
        let order: Vec<&str> = record.fields.iter().map(|field| field.sig.as_str()).collect();
        assert_eq!(order, ["PNAM", "HNAM", "HNAM", "RNAM"]);
        assert_eq!(record.fields[2].value, FieldValue::FormKey(hairline));
    }

    #[test]
    fn known_source_beard_uses_the_matching_fo4_style_and_eyebrows_are_not_beards() {
        let source = HairRef {
            plugin: "FalloutNV.esm".to_string(),
            object_id: "066FD0".to_string(),
        };
        let target = target_beard_spec(&source, RaceClass::HumanMale).unwrap();

        assert_eq!(target.local, 0x0002_9671);
        assert_eq!(target.shape_name, "Beard20");
        for object_id in ["0B5BEA", "0B6DE4", "0B4016", "0B4019"] {
            let source = HairRef {
                plugin: "FalloutNV.esm".to_string(),
                object_id: object_id.to_string(),
            };
            assert!(
                target_beard_spec(&source, RaceClass::HumanMale).is_none(),
                "{object_id}"
            );
        }
    }

    #[test]
    fn body_weights_always_sum_to_one_and_average_is_the_triangle_centre() {
        for weight in [-1.0, -0.7, -0.2, 0.0, 0.2, 0.33, 0.7, 1.0] {
            let (thin, musc, fat) = fnv_weight_to_fo4_morphs(weight);
            assert!((thin + musc + fat - 1.0).abs() < 1e-6, "weight {weight}: {thin} + {musc} + {fat}");
            assert!([thin, musc, fat].iter().all(|w| (0.0..=1.0).contains(w)), "weight {weight}");
        }
        let (thin, musc, fat) = fnv_weight_to_fo4_morphs(0.0);
        assert!([thin, musc, fat].iter().all(|w| (w - 1.0 / 3.0).abs() < 1e-6));
        assert_eq!(fnv_weight_to_fo4_morphs(-1.0), (1.0, 0.0, 0.0));
    }

    #[test]
    fn skyrim_weight_maps_zero_to_thin_and_hundred_to_fat() {
        let nam7 = conv_legacy_model::ids::SubrecordSig::from_str("NAM7").unwrap();
        let record = |weight: f32| {
            let mut record = Record::new(
                SigCode::from_str("NPC_").unwrap(),
                FormKey {
                    local: 0x800,
                    plugin: StringInterner::new().intern("Skyrim.esm"),
                },
            );
            record.fields.push(FieldEntry {
                sig: nam7,
                value: FieldValue::Float(weight),
            });
            record
        };

        assert_eq!(extract_skyrim_body_weight(&record(0.0)), -1.0);
        assert_eq!(extract_skyrim_body_weight(&record(50.0)), 0.0);
        assert_eq!(extract_skyrim_body_weight(&record(100.0)), 1.0);
    }

    #[test]
    fn baked_face_fields_replace_stale_head_parts_and_hair_color() {
        use conv_legacy_model::record::RecordFlags;

        let interner = StringInterner::new();
        let mut record = Record {
            sig: SigCode::from_str("NPC_").unwrap(),
            form_key: FormKey {
                plugin: interner.intern("FalloutNV.esm"),
                local: 0x000A6E,
            },
            eid: None,
            flags: RecordFlags::empty(),
            fields: smallvec::smallvec![
                FieldEntry {
                    sig: conv_legacy_model::ids::SubrecordSig::from_str("PNAM").unwrap(),
                    value: FieldValue::FormKey(FormKey {
                        plugin: interner.intern("FalloutNV.esm"),
                        local: 0x066FD0,
                    }),
                },
                FieldEntry {
                    sig: conv_legacy_model::ids::SubrecordSig::from_str("HCLF").unwrap(),
                    value: FieldValue::FormKey(FormKey {
                        plugin: interner.intern("FalloutNV.esm"),
                        local: 0x000001,
                    }),
                },
            ],
            warnings: smallvec::SmallVec::new(),
        };
        let mut pnam_refs = FO4_HUMAN_MALE_HEAD_PARTS
            .iter()
            .map(|local| ("Fallout4.esm".to_string(), format!("{local:06X}")))
            .collect::<Vec<_>>();
        pnam_refs.push(("Fallout4.esm".to_string(), "094D04".to_string()));
        pnam_refs.push(("Fallout4.esm".to_string(), "029671".to_string()));

        replace_face_fields_in_record(
            &mut record,
            &pnam_refs,
            0.0,
            None,
            RaceClass::HumanMale,
            &interner,
        );

        let head_parts = record
            .fields
            .iter()
            .filter(|entry| entry.sig.as_str() == "PNAM")
            .collect::<Vec<_>>();
        assert_eq!(head_parts.len(), FO4_HUMAN_MALE_HEAD_PARTS.len() + 2);
        assert!(head_parts.iter().all(|entry| {
            matches!(&entry.value, FieldValue::FormKey(key) if interner.resolve(key.plugin) == Some("Fallout4.esm"))
        }));
        let hair_colors = record
            .fields
            .iter()
            .filter(|entry| entry.sig.as_str() == "HCLF")
            .collect::<Vec<_>>();
        assert_eq!(hair_colors.len(), 1);
        assert!(matches!(
            &hair_colors[0].value,
            FieldValue::FormKey(key)
                if key.local == RaceClass::HumanMale.template_hair_color().unwrap()
                    && interner.resolve(key.plugin) == Some("Fallout4.esm")
        ));
    }

    #[test]
    fn exact_fnv_slice_npcs_reopen_with_real_outfits_and_fo4_weight() {
        use conv_legacy_model::schema::AuthoringSchema;
        use crate::target_write::add_record_native;
        use esp_authoring_core::plugin_runtime::{
            plugin_handle_add_master_no_py, plugin_handle_close_native, plugin_handle_load_no_py,
            plugin_handle_new_native, plugin_handle_read_authoring_record_value_json,
            plugin_handle_save_preserving_identity_no_py,
        };

        let interner = StringInterner::new();
        let output_plugin = "FalloutNV.esm";
        let base_master = interner.intern("Fallout4.esm");
        let target_handle = plugin_handle_new_native(output_plugin, Some("fo4")).unwrap();
        plugin_handle_add_master_no_py(target_handle, "Fallout4.esm", None).unwrap();
        let schema = AuthoringSchema::for_game("fo4").unwrap();

        for npc_local in [0x123193, 0x1300F0] {
            let mut record = Record::new(
                SigCode::from_str("NPC_").unwrap(),
                FormKey {
                    local: npc_local,
                    plugin: interner.intern(output_plugin),
                },
            );
            record.fields.extend([
                FieldEntry {
                    sig: conv_legacy_model::ids::SubrecordSig::from_str("EDID").unwrap(),
                    value: FieldValue::String(interner.intern(&format!("Npc{npc_local:06X}"))),
                },
                FieldEntry {
                    sig: conv_legacy_model::ids::SubrecordSig::from_str("DOFT").unwrap(),
                    value: FieldValue::FormKey(FormKey {
                        plugin: base_master,
                        local: 0x1C269A,
                    }),
                },
                FieldEntry {
                    sig: conv_legacy_model::ids::SubrecordSig::from_str("SOFT").unwrap(),
                    value: FieldValue::FormKey(FormKey {
                        plugin: base_master,
                        local: 0x1C269A,
                    }),
                },
            ]);

            replace_face_fields_in_record(
                &mut record,
                &[],
                0.5,
                None,
                RaceClass::HumanMale,
                &interner,
            );
            assert!(
                record
                    .fields
                    .iter()
                    .any(|field| field.sig.as_str() == "DOFT")
            );
            assert!(
                record
                    .fields
                    .iter()
                    .any(|field| field.sig.as_str() == "SOFT")
            );
            assert!(
                record
                    .fields
                    .iter()
                    .any(|field| field.sig.as_str() == "MWGT")
            );
            assert!(
                !record
                    .fields
                    .iter()
                    .any(|field| field.sig.as_str() == "NAM7")
            );
            add_record_native(target_handle, record, &schema, &interner).unwrap();
        }

        let temp = tempfile::tempdir().unwrap();
        let saved_path = temp.path().join(output_plugin);
        plugin_handle_save_preserving_identity_no_py(target_handle, saved_path.to_str().unwrap())
            .unwrap();
        let reopened =
            plugin_handle_load_no_py(saved_path.to_str().unwrap(), Some("fo4"), None, None, true)
                .unwrap();

        for npc_local in [0x123193, 0x1300F0] {
            let record = plugin_handle_read_authoring_record_value_json(
                reopened,
                &format!("{output_plugin}:{npc_local:06X}"),
            )
            .unwrap()
            .unwrap_or_else(|| panic!("reopened NPC {npc_local:06X}"));
            let fields = record["fields"].as_array().unwrap();
            for outfit in ["DefaultOutfit", "SleepingOutfit"] {
                let reference = fields
                    .iter()
                    .find_map(|field| field.get(outfit))
                    .and_then(|outfit| outfit.get("reference"))
                    .unwrap_or_else(|| panic!("NPC {npc_local:06X} missing {outfit}"));
                assert_eq!(reference["plugin"], "Fallout4.esm");
                assert_eq!(reference["object_id"], "1C269A");
            }
            assert!(fields.iter().any(|field| field.get("Weight").is_some()));
            assert!(
                !fields.iter().any(|field| field.get("HeightMax").is_some()),
                "NPC {npc_local:06X} must not carry FNV NAM4 as FO4 HeightMax"
            );
        }

        plugin_handle_close_native(reopened);
        plugin_handle_close_native(target_handle);
    }
}

#[cfg(test)]
mod beast_face_tests {
    use super::*;

    fn key(interner: &StringInterner, local: u32, plugin: &str) -> FormKey {
        FormKey { local, plugin: interner.intern(plugin) }
    }

    fn entry(sig: &str, value: FieldValue) -> FieldEntry {
        FieldEntry { sig: conv_legacy_model::ids::SubrecordSig::from_str(sig).unwrap(), value }
    }

    fn npc(interner: &StringInterner, fields: Vec<FieldEntry>) -> Record {
        let mut record = Record::new(SigCode::from_str("NPC_").unwrap(), key(interner, 0x01B1DB, "Skyrim.esm"));
        record.fields.extend(fields);
        record
    }

    #[test]
    fn baked_facegen_head_translation_is_taken_back_out_of_the_vertices() {
        use nif_core_native::model::{NifBlock, NifValue};
        let vertex = |z: f32| {
            let mut fields = indexmap::IndexMap::new();
            fields.insert("Vertex".to_string(), NifValue::Vec3([1.0, -1.55, z]));
            NifValue::Struct(fields)
        };
        let mut shape = NifBlock::new(2, "BSTriShape");
        shape.set_field("Translation", NifValue::Vec3([0.0, -1.55, 120.0]));
        shape.set_field("Vertex Data", NifValue::Array(vec![vertex(108.0), vertex(134.0)]));
        unbake_facegen_shape_translation(&mut shape);

        let positions: Vec<[f32; 3]> = match shape.get_field("Vertex Data") {
            Some(NifValue::Array(vertices)) => vertices
                .iter()
                .map(|v| match v {
                    NifValue::Struct(fields) => nif_vec3(&fields["Vertex"]).unwrap(),
                    _ => unreachable!(),
                })
                .collect(),
            _ => unreachable!(),
        };
        assert_eq!(positions, vec![[1.0, 0.0, -12.0], [1.0, 0.0, 14.0]]);
        assert_eq!(shape.get_field("Translation"), Some(&NifValue::Vec3([0.0, 0.0, 0.0])));

        let mut eyes = NifBlock::new(3, "BSTriShape");
        eyes.set_field("Translation", NifValue::Vec3([0.0, 0.0, 0.0]));
        eyes.set_field("Vertex Data", NifValue::Array(vec![vertex(5.0)]));
        unbake_facegen_shape_translation(&mut eyes);
        assert_eq!(eyes.get_field("Vertex Data"), Some(&NifValue::Array(vec![vertex(5.0)])));
    }

    #[test]
    fn stripped_template_shape_takes_its_shader_and_skin_but_not_its_bones() {
        use nif_core_native::model::{NifFile, NifValue};
        let mut nif = NifFile::new("fo4");
        let bone = nif.add_block("NiNode", None);
        let texture_set = nif.add_block("BSShaderTextureSet", None);
        let shader = nif.add_block("BSLightingShaderProperty", None);
        nif.blocks[shader].set_field("Texture Set", NifValue::Ref(texture_set as i32));
        let bone_data = nif.add_block("BSSkin::BoneData", None);
        let skin = nif.add_block("BSSkin::Instance", None);
        nif.blocks[skin].set_field("Data", NifValue::Ref(bone_data as i32));
        nif.blocks[skin].set_field("Skeleton Root", NifValue::Ref(0));
        nif.blocks[skin].set_field("Bones", NifValue::Array(vec![NifValue::Ref(bone as i32)]));
        let shape = nif.add_block("BSTriShape", None);
        nif.blocks[shape].set_field("Shader Property", NifValue::Ref(shader as i32));
        nif.blocks[shape].set_field("Skin", NifValue::Ref(skin as i32));

        let mut expected = vec![texture_set, shader, bone_data, skin, shape];
        expected.sort_unstable();
        assert_eq!(shape_owned_blocks(&nif, vec![shape]), expected);
    }

    #[test]
    fn skyrim_eye_shape_splits_off_lashes_and_unmirrors_the_eyeballs() {
        use nif_core_native::model::{NifFile, NifValue};
        use nif_core_native::operations::access::{structure, triangle_value};
        let vertex = |p: [f32; 3], n: [f32; 3], u: f64| {
            structure([
                ("Vertex", NifValue::Vec3(p)),
                ("Normal", NifValue::Vec3(n)),
                ("UV", structure([("u", NifValue::Float(u)), ("v", NifValue::Float(0.75))])),
            ])
        };
        let (mut vertices, mut triangles) = (Vec::new(), Vec::new());
        // Two octahedron eyeballs; the right one's U rises with x, as Skyrim's does.
        for (centre, u_per_x) in [(-2.0f32, -0.2), (2.0, 0.2)] {
            let first = vertices.len() as i64;
            for axis in [[1.0, 0.0, 0.0], [-1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, -1.0, 0.0], [0.0, 0.0, 1.0], [0.0, 0.0, -1.0f32]] {
                vertices.push(vertex([centre + axis[0], axis[1], axis[2]], axis, 0.5 + u_per_x * f64::from(axis[0])));
            }
            for (a, b) in [(0, 2), (2, 1), (1, 3), (3, 0)] {
                triangles.push(triangle_value([first + a, first + b, first + 4]));
                triangles.push(triangle_value([first + b, first + a, first + 5]));
            }
        }
        // A flat lash card facing forward.
        let first = vertices.len() as i64;
        for p in [[-1.0, 1.5, 1.0], [1.0, 1.5, 1.0], [1.0, 1.5, 1.2], [-1.0, 1.5, 1.2f32]] {
            vertices.push(vertex(p, [0.0, 1.0, 0.0], 0.3));
        }
        triangles.push(triangle_value([first, first + 1, first + 2]));
        triangles.push(triangle_value([first, first + 2, first + 3]));

        let mut nif = NifFile::new("fo4");
        let bone = nif.add_block("NiNode", None);
        nif.blocks[bone].set_field("Name", NifValue::String("HEAD".into()));
        let face_node = nif.add_block("NiNode", None);
        let skin = nif.add_block("BSSkin::Instance", None);
        nif.blocks[skin].set_field("Bones", NifValue::Array(vec![NifValue::Ref(bone as i32)]));
        let eyes = nif.add_block("BSSubIndexTriShape", None);
        nif.blocks[eyes].set_field("Name", NifValue::String("TestFaceEyes".into()));
        nif.blocks[eyes].set_field("Skin", NifValue::Ref(skin as i32));
        nif.blocks[eyes].set_field("Vertex Data", NifValue::Array(vertices));
        nif.blocks[eyes].set_field("Triangles", NifValue::Array(triangles));
        nif.blocks[face_node].set_field("Children", NifValue::Array(vec![NifValue::Ref(eyes as i32)]));
        nif.blocks[0].set_field("Children", NifValue::Array(vec![NifValue::Ref(bone as i32), NifValue::Ref(face_node as i32)]));

        let extras = split_skyrim_eye_shape(&mut nif, eyes, face_node, "TestFaceEyesParts").unwrap().unwrap();

        let geometry = |shape: usize| {
            let Some(NifValue::Array(vertices)) = nif.blocks[shape].get_field("Vertex Data") else { panic!("no vertices") };
            let points: Vec<(f32, f64)> = vertices
                .iter()
                .map(|vertex| match vertex {
                    NifValue::Struct(fields) => match (fields.get("Vertex"), fields.get("UV")) {
                        (Some(NifValue::Vec3(p)), Some(NifValue::Struct(uv))) => match uv.get("u") {
                            Some(NifValue::Float(u)) => (p[0], *u),
                            _ => panic!("no u"),
                        },
                        _ => panic!("no position or UV"),
                    },
                    _ => panic!("vertex is not a struct"),
                })
                .collect();
            (points, nif_triangles(nif.blocks[shape].get_field("Triangles")).len())
        };
        let (eyeballs, eyeball_triangles) = geometry(eyes);
        assert_eq!((eyeballs.len(), eyeball_triangles), (12, 16));
        let pole = |x: f32| eyeballs.iter().find(|point| (point.0 - x).abs() < 1e-4).map(|point| point.1).unwrap();
        // FO4's U falls with x on both eyes; the right one turned about the pupil (its +x pole had U 0.7).
        assert!(pole(-1.0) < pole(-3.0));
        assert!(pole(3.0) < pole(1.0));
        assert!((pole(3.0) - (2.0 * SKYRIM_EYE_PUPIL_U - 0.7)).abs() < 1e-6);
        let (lashes, lash_triangles) = geometry(extras);
        assert_eq!((lashes.len(), lash_triangles), (4, 2));
        assert!(matches!(nif.blocks[extras].get_field("Name"), Some(NifValue::String(name)) if name == "TestFaceEyesParts"));
        assert!(matches!(nif.blocks[face_node].get_field("Children"), Some(NifValue::Array(kids)) if kids.contains(&NifValue::Ref(extras as i32))));
    }

    #[test]
    fn beast_face_shape_becomes_a_runtime_head_part_model() {
        use nif_core_native::model::{NifFile, NifValue};
        let name_of = |nif: &NifFile, id: usize| match nif.blocks[id].get_field("Name") {
            Some(NifValue::String(name)) => name.clone(),
            _ => String::new(),
        };
        let children = |nif: &NifFile, id: usize| match nif.blocks[id].get_field("Children") {
            Some(NifValue::Array(kids)) => kids
                .iter()
                .map(|kid| match kid {
                    NifValue::Ref(id) => *id as usize,
                    _ => unreachable!(),
                })
                .collect::<Vec<_>>(),
            _ => Vec::new(),
        };
        let mut nif = NifFile::new("fo4");
        let root = 0;
        let bone = nif.add_block("NiNode", None);
        nif.blocks[bone].set_field("Name", NifValue::String("HEAD".into()));
        let face_node = nif.add_block("NiNode", None);
        nif.blocks[face_node].set_field("Name", NifValue::String("BSFaceGenNiNodeSkinned".into()));
        let mut shapes = Vec::new();
        for name in ["RisaadFaceHead", "RisaadFaceEyes"] {
            let shader = nif.add_block("BSLightingShaderProperty", None);
            nif.blocks[shader].set_field("Shader Type", NifValue::UInt(4));
            // Specular | Skinned | Cast_Shadows | Face | Model_Space_Normals | Own_Emit | ZBuffer_Test
            nif.blocks[shader].set_field("Shader Flags 1", NifValue::UInt(0x8040_1603));
            let skin = nif.add_block("BSSkin::Instance", None);
            nif.blocks[skin].set_field("Skeleton Root", NifValue::Ref(face_node as i32));
            nif.blocks[skin].set_field("Bones", NifValue::Array(vec![NifValue::Ref(bone as i32)]));
            let shape = nif.add_block("BSSubIndexTriShape", None);
            nif.blocks[shape].set_field("Name", NifValue::String(name.into()));
            nif.blocks[shape].set_field("Shader Property", NifValue::Ref(shader as i32));
            nif.blocks[shape].set_field("Skin", NifValue::Ref(skin as i32));
            let alpha = nif.add_block("NiAlphaProperty", None);
            nif.blocks[shape].set_field("Alpha Property", NifValue::Ref(alpha as i32));
            shapes.push(shape);
        }
        nif.blocks[face_node].set_field("Children", NifValue::Array(shapes.iter().map(|id| NifValue::Ref(*id as i32)).collect()));
        nif.blocks[root].set_field("Children", NifValue::Array(vec![NifValue::Ref(bone as i32), NifValue::Ref(face_node as i32)]));

        let part = beast_face_part_nif(&nif, shapes[0], true).unwrap();

        // LoadModelMesh takes the first BSTriShape directly under the root.
        let root_children = children(&part, 0);
        assert_eq!(root_children.iter().map(|id| name_of(&part, *id)).collect::<Vec<_>>(), ["HEAD", "RisaadFaceHead"]);
        assert!(part.blocks.iter().all(|block| !matches!(block.get_field("Name"), Some(NifValue::String(name)) if name == "RisaadFaceEyes" || name == "BSFaceGenNiNodeSkinned")));
        let shape = root_children[1];
        let field_ref = |id: usize, field: &str| match part.blocks[id].get_field(field) {
            Some(NifValue::Ref(target)) => *target as usize,
            _ => unreachable!(),
        };
        assert_eq!(field_ref(field_ref(shape, "Skin"), "Skeleton Root"), 0);
        assert_eq!(part.blocks[field_ref(shape, "Shader Property")].get_field("Shader Type"), Some(&NifValue::UInt(0)));
        assert_eq!(part.blocks[field_ref(shape, "Shader Property")].get_field("Shader Flags 1"), Some(&NifValue::UInt(0x8000_1203)));
        assert_eq!(part.blocks[shape].get_field("Alpha Property"), Some(&NifValue::Ref(-1)));
        assert!(part.blocks.iter().all(|block| block.type_name != "NiAlphaProperty"));
        assert_eq!(part.blocks.len(), 5);

        let eyes = beast_face_part_nif(&nif, shapes[1], false).unwrap();
        let eyes_shape = children(&eyes, 0)[1];
        let shader = match eyes.blocks[eyes_shape].get_field("Shader Property") {
            Some(NifValue::Ref(id)) => *id as usize,
            _ => unreachable!(),
        };
        assert_eq!(eyes.blocks[shader].get_field("Shader Type"), Some(&NifValue::UInt(4)));
        assert_eq!(eyes.blocks[shader].get_field("Shader Flags 1"), Some(&NifValue::UInt(0x8040_1603)));

        assert_eq!(beast_face_part_eids("Risaad", "00000800"), ["RisaadFaceHead", "RisaadFaceEyes", "RisaadFaceMouth"]);
        assert_eq!(beast_face_part_relpath("Skyrim.esm", "0001B1DB", 2), "Actors/Character/FaceParts/Skyrim.esm/0001B1DB_Mouth.nif");
        let interner = StringInterner::new();
        let record = beast_face_part_record(key(&interner, 0x800, "Skyrim.esm"), "RisaadFaceHead", "Actors/Character/FaceParts/Skyrim.esm/0001B1DB_Head.nif", 1, false, &interner);
        let sigs = record.fields.iter().map(|entry| entry.sig.as_str().to_string()).collect::<Vec<_>>();
        assert_eq!(sigs, ["EDID", "MODL", "DATA", "PNAM"]);
        assert!(matches!(record.fields[1].value, FieldValue::String(model) if interner.resolve(model) == Some("Actors\\Character\\FaceParts\\Skyrim.esm\\0001B1DB_Head.nif")));
        assert_eq!(record.fields[3].value, FieldValue::Uint(1));

        let mut facegeom = nif.clone();
        let shader = match facegeom.blocks[shapes[0]].get_field("Shader Property") {
            Some(NifValue::Ref(id)) => *id as usize,
            _ => unreachable!(),
        };
        facegeom.blocks[shader].set_field("Shader Flags 1", NifValue::UInt(0x8040_1203));
        use_fo4_face_technique(&mut facegeom, shapes[0]);
        assert_eq!(facegeom.blocks[shader].get_field("Shader Flags 1"), Some(&NifValue::UInt(0x8040_0603)));
        assert_eq!(facegeom.blocks[shapes[0]].get_field("Alpha Property"), Some(&NifValue::Ref(-1)));
        assert_eq!(facegeom.blocks.iter().filter(|block| block.type_name == "NiAlphaProperty").count(), 1);
    }

    #[test]
    fn skyrim_model_space_head_normals_become_tangent_space() {
        let frame = |uv: [f32; 2]| TangentFrameVertex { uv, normal: [0.0, -1.0, 0.0], along_v: [0.0, 0.0, -1.0], along_u: [1.0, 0.0, 0.0] };
        let frames = [frame([0.0, 0.0]), frame([1.0, 0.0]), frame([1.0, 1.0]), frame([0.0, 1.0])];
        let triangles = [[0, 1, 2], [0, 2, 3]];
        // Skyrim encoding R=x, G=z, B=y: texel 0 holds the surface normal (-y), texel 1 leans to +x, texel 2 to -z.
        let mut msn = [128u8, 128, 0, 255].repeat(4);
        msn[4..8].copy_from_slice(&[255, 128, 128, 255]);
        msn[8..12].copy_from_slice(&[128, 0, 128, 255]);
        let out = model_to_tangent_normal_map(&msn, 2, 2, &frames, &triangles);
        let near = |got: &[u8], want: [u8; 3]| got.iter().zip(want).all(|(g, w)| g.abs_diff(w) <= 1);
        assert!(near(&out[0..3], [128, 128, 255]), "{:?}", &out[0..3]);
        assert!(near(&out[4..7], [255, 128, 128]), "{:?}", &out[4..7]);
        assert!(near(&out[8..11], [128, 255, 128]), "{:?}", &out[8..11]);
    }

    #[test]
    fn beast_head_part_gets_its_own_model_space_bgsm() {
        use nif_core_native::model::{NifFile, NifValue};
        let mut part = NifFile::new("fo4");
        let set = part.add_block("BSShaderTextureSet", None);
        let mut slots = vec![NifValue::String(String::new()); 10];
        slots[0] = NifValue::String(r"Actors\Character\FaceCustomization\X.esp\00000800_d.dds".into());
        slots[1] = NifValue::String(r"X\KhajiitMaleHead_msn.dds".into());
        slots[7] = NifValue::String(r"X\KhajiitMaleHead_s.dds".into());
        part.blocks[set].set_field("Textures", NifValue::Array(slots));
        let shader = part.add_block("BSLightingShaderProperty", None);
        part.blocks[shader].set_field("Texture Set", NifValue::Ref(set as i32));
        let shape = part.add_block("BSSubIndexTriShape", None);
        part.blocks[shape].set_field("Shader Property", NifValue::Ref(shader as i32));
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("data/Meshes/Actors/Character/FaceParts/X.esp/00000800_Head.nif");

        write_beast_head_material(&mut part, &out).unwrap();

        assert_eq!(
            part.blocks[shader].get_field("Name"),
            Some(&NifValue::String(r"Materials\Actors\Character\FaceParts\X.esp\00000800_Head.bgsm".into()))
        );
        let bytes = source_vfs::read(dir.path().join("data/Materials/Actors/Character/FaceParts/X.esp/00000800_Head.bgsm")).unwrap();
        let material = materials_native::bgsm::parse(&bytes).unwrap();
        assert_eq!(material.DiffuseTexture.trim_end_matches('\0'), r"Actors\Character\FaceCustomization\X.esp\00000800_d.dds");
        assert_eq!(material.SmoothSpecTexture.trim_end_matches('\0'), r"X\KhajiitMaleHead_s.dds");
        assert!(material.ModelSpaceNormals && !material.EmitEnabled && !material.header.alpha_test);
    }

    #[test]
    fn split_eyes_draw_an_opaque_eyeball_under_blended_lashes() {
        use nif_core_native::model::{NifFile, NifValue};
        let dir = tempfile::tempdir().unwrap();
        let shared = dir.path().join("data/Materials/Shared_44.bgsm");
        std::fs::create_dir_all(shared.parent().unwrap()).unwrap();
        let mut material = materials_native::bgsm::BgsmData {
            header: materials_native::base::BaseHeader {
                signature: materials_native::bgsm::BGSM_SIGNATURE,
                version: 2,
                alpha_test: true,
                env_mapping: Some(false),
                env_mapping_mask_scale: Some(1.0),
                ..Default::default()
            },
            BackLighting: Some(false),
            BackLightPower: Some(0.0),
            ..Default::default()
        };
        std::fs::write(&shared, materials_native::bgsm::write(&material)).unwrap();
        for (is_eyeball, file, blend, alpha_flags) in [(true, "1_Eyes", 0, 0), (false, "1_EyeParts", 1, 4333)] {
            let mut part = NifFile::new("fo4");
            let shader = part.add_block("BSLightingShaderProperty", None);
            part.blocks[shader].set_field("Name", NifValue::String(r"Materials\Shared_44.bgsm".into()));
            let alpha = part.add_block("NiAlphaProperty", None);
            let shape = part.add_block("BSSubIndexTriShape", None);
            part.blocks[shape].set_field("Shader Property", NifValue::Ref(shader as i32));
            part.blocks[shape].set_field("Alpha Property", NifValue::Ref(alpha as i32));

            write_split_eye_material(&mut part, is_eyeball, &dir.path().join(format!("data/Meshes/X/{file}.nif"))).unwrap();

            assert_eq!(part.blocks[shader].get_field("Name"), Some(&NifValue::String(format!(r"Materials\X\{file}.bgsm"))));
            assert_eq!(part.blocks[alpha].get_field("Flags"), Some(&NifValue::UInt(alpha_flags)));
            material = materials_native::bgsm::parse(&std::fs::read(dir.path().join(format!("data/Materials/X/{file}.bgsm"))).unwrap()).unwrap();
            assert_eq!((material.header.alpha_test, material.header.alpha_blend_mode0, material.header.decal), (false, blend, !is_eyeball));
        }
    }

    #[test]
    fn beast_npc_keeps_only_its_translated_hair_beard_scar_and_brow_parts() {
        let interner = StringInterner::new();
        let (hair, beard, eyes, unmapped) =
            (key(&interner, 0x0D3367, "Skyrim.esm"), key(&interner, 0x0D3378, "Skyrim.esm"), key(&interner, 0x0001, "Skyrim.esm"), key(&interner, 0x0002, "Skyrim.esm"));
        let source = npc(&interner, [hair, eyes, beard, unmapped].into_iter().map(|part| entry("PNAM", FieldValue::FormKey(part))).collect());
        let mut map = rustc_hash::FxHashMap::default();
        map.insert(hair, key(&interner, 0x000900, "Skyrim_Merged.esm"));
        map.insert(beard, key(&interner, 0x000901, "Skyrim_Merged.esm"));
        map.insert(eyes, key(&interner, 0x000902, "Skyrim_Merged.esm"));
        let part_type = |part: FormKey| Some(match part.local { 0x0D3367 => 3, 0x0D3378 => 4, 0x0001 => 2, _ => 5 });
        assert_eq!(
            preserved_source_part_refs(&source, part_type, &map, &interner),
            vec![("Skyrim_Merged.esm".to_string(), "000900".to_string()), ("Skyrim_Merged.esm".to_string(), "000901".to_string())]
        );
    }

    #[test]
    fn beast_npc_wears_only_its_own_races_addons() {
        let interner = StringInterner::new();
        let sky = |local| key(&interner, local, "Skyrim.esm");
        let out = |local| key(&interner, local, "Out.esm");
        let fk = |sig, key| entry(sig, FieldValue::FormKey(key));
        let (argonian, argonian_vampire, khajiit, dragon) = (sky(0x013740), sky(0x08883A), sky(0x013745), sky(0x012E82));
        let read = |addon: FormKey| {
            Some(npc(&interner, match addon.local {
                0x04E76F => vec![fk("RNAM", argonian), fk("MODL", argonian_vampire)],
                0x081BA3 => vec![fk("RNAM", khajiit)],
                0x012EB2 => vec![fk("RNAM", dragon)],
                _ => return None,
            }))
        };
        let skin = npc(&interner, [0x04E76F, 0x012EB2, 0x081BA3].map(|addon| fk("MODL", sky(addon))).to_vec());
        assert_eq!(own_race_addons(&skin, argonian, read), Some(vec![sky(0x04E76F)]));
        assert_eq!(own_race_addons(&skin, argonian_vampire, read), Some(vec![sky(0x04E76F)]));
        assert_eq!(own_race_addons(&skin, khajiit, read), Some(vec![sky(0x081BA3)]));
        assert_eq!(own_race_addons(&skin, sky(0x1), read), None, "a race with no addon there keeps the whole skin");
        assert_eq!(own_race_addons(&npc(&interner, vec![fk("MODL", sky(0x081BA3))]), khajiit, read), None, "nothing to split");

        let mut rows = vec![entry("EDID", FieldValue::String(interner.intern("SkinNakedBeast")))];
        for addon in [0x901, 0x902, 0x903] {
            rows.extend([entry("INDX", FieldValue::Uint(0)), fk("MODL", out(addon))]);
        }
        rows.push(entry("DATA", FieldValue::Uint(0)));
        let copy = race_skin_record(npc(&interner, rows), out(0x950), "SkinNakedBeastKhajiitRace", &[out(0x903)], &interner);
        assert_eq!(copy.form_key, out(0x950));
        assert_eq!(field_form_keys(&copy, *b"MODL").collect::<Vec<_>>(), [out(0x903)]);
        assert_eq!(copy.fields.iter().map(|field| field.sig.as_str()).collect::<Vec<_>>(), ["EDID", "INDX", "MODL", "DATA"]);

        let mut target = npc(&interner, vec![fk("WNAM", out(0x900))]);
        apply_beast_race_skin(&mut target, copy.form_key);
        assert_eq!(field_form_keys(&target, *b"WNAM").collect::<Vec<_>>(), [out(0x950)]);

        let race_skin = sky(0x069CE3);
        assert!(is_skyrim_human_skin(key(&interner, 0x000D64, "Skyrim.esm"), &interner));
        assert!(!is_skyrim_human_skin(race_skin, &interner));
        assert!(!is_skyrim_human_skin(key(&interner, 0x000D64, "SomeMod.esp"), &interner));
    }
}














