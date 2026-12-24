//! The face-asset evidence of the `RACE`s ancillary creature NPCs use (source head data, decoded raw records) and the exact
//! closure check of the mapped FO4 appearance records (`RACE`/`HDPT`/`TXST`/`FLST`, raw target records). The receipts'
//! BLAKE3 values hash a canonical form of these raw records (subrecord bytes, FormKeys by plugin name); the run keeps only
//! pass/fail.

use conv_core::error::ConversionError;
use std::collections::{BTreeMap, BTreeSet};

use conv_core::plugin::Rec;
use conv_core::world::{FormKey as OutKey, World as Out};
use conv_translate::site::SiteKind;
use conv_translate::world::World;
use serde::Serialize;

use crate::translate::creatures::catalog::{LegacyCreatureGame, LegacyRecordSource, StableFormKey};
use crate::translate::fields::{view, Entry, V};
use crate::translate::lane_a::raw_key;

pub const LEGACY_FACE_PART_INDICES: [u32; 8] = [0, 1, 2, 3, 4, 5, 6, 7];

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct LegacyRaceAlternateTextureEvidence {
    pub node_name: String,
    pub texture_set: StableFormKey,
    pub node_index: i32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct LegacyRaceFaceAssetRow {
    pub index: u32,
    pub model: Option<String>,
    pub model_information: Option<Vec<u8>>,
    pub model_bound: Option<Vec<u8>>,
    pub alternate_textures: Vec<LegacyRaceAlternateTextureEvidence>,
    pub model_flags: Option<u8>,
    pub icon: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct LegacyRaceSexFaceAssets {
    pub rows: Vec<LegacyRaceFaceAssetRow>,
    pub texture_basis_model: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct LegacyEgtTextureBasisHeader {
    pub rows: u32,
    pub columns: u32,
    pub symmetric_modes: u32,
    pub asymmetric_modes: u32,
    pub texture_basis_version: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct LegacyRaceFaceAssetEvidence {
    pub game: LegacyCreatureGame,
    pub source: StableFormKey,
    pub male: LegacyRaceSexFaceAssets,
    pub female: LegacyRaceSexFaceAssets,
    pub source_projection_blake3: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LegacyRaceFaceAssetError {
    pub source: StableFormKey,
    pub reason_code: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LegacyRaceFaceAssetPreparation {
    pub game: LegacyCreatureGame,
    pub source: StableFormKey,
    pub evidence: Result<LegacyRaceFaceAssetEvidence, LegacyRaceFaceAssetError>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct LegacyTargetAppearanceRecordReceipt {
    pub target: StableFormKey,
    pub signature: String,
    pub record_blake3: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct LegacyTargetAppearanceClosureEvidence {
    pub race_roots: Vec<StableFormKey>,
    pub records: Vec<LegacyTargetAppearanceRecordReceipt>,
    pub closure_blake3: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FaceSection {
    Male,
    Female,
}

/// `sources` must be exactly the `expected` RACEs.
pub fn build_legacy_ancillary_race_face_assets(world: &World, expected: &BTreeSet<(LegacyCreatureGame, StableFormKey)>, sources: &[LegacyRecordSource<'_>]) -> Result<Vec<LegacyRaceFaceAssetPreparation>, ConversionError> {
    let mut records = BTreeMap::new();
    for source in sources {
        if source.record.rec.sig != *b"RACE" {
            return Err(ConversionError::InvalidData(format!("ancillary NPC race input contains {} instead of RACE", String::from_utf8_lossy(&source.record.rec.sig))));
        }
        let key = (source.provenance.game, StableFormKey::of(world, source.record.source));
        if records.insert(key.clone(), source.record).is_some() {
            return Err(ConversionError::Conflict(format!("ancillary NPC race input duplicates {:?} {}", key.0, key.1)));
        }
    }
    let actual = records.keys().cloned().collect::<BTreeSet<_>>();
    if &actual != expected {
        let missing = expected.difference(&actual).cloned().collect::<Vec<_>>();
        let extra = actual.difference(expected).cloned().collect::<Vec<_>>();
        return Err(ConversionError::Missing(format!("ancillary NPC race input is not the exact effective RNAM set: missing={missing:?} extra={extra:?}")));
    }
    Ok(records
        .into_iter()
        .map(|((game, source), record)| LegacyRaceFaceAssetPreparation {
            game,
            evidence: decode_legacy_race_face_assets(world, game, &source, &view(record)),
            source,
        })
        .collect())
}

pub fn validate_legacy_target_appearance_closure(out: &Out, expected_race_roots: &BTreeSet<StableFormKey>, records: &[Rec]) -> Result<LegacyTargetAppearanceClosureEvidence, ConversionError> {
    if expected_race_roots.is_empty() {
        return Err(ConversionError::InvalidData("ancillary target appearance RACE roots are empty".to_string()));
    }
    let stable = |k: OutKey| StableFormKey { local: k.local, plugin: out.name(k).to_string() };
    let mut record_by_key = BTreeMap::new();
    for record in records {
        if !matches!(&record.sig, b"RACE" | b"HDPT" | b"TXST" | b"FLST") {
            return Err(ConversionError::Unsupported(format!("ancillary target appearance closure contains unsupported {}", String::from_utf8_lossy(&record.sig))));
        }
        let key = stable(out.target_key(record.form_id));
        if record_by_key.insert(key.clone(), record).is_some() {
            return Err(ConversionError::Conflict(format!("ancillary target appearance closure duplicates {key}")));
        }
    }
    let actual_roots = record_by_key.iter().filter_map(|(k, r)| (r.sig == *b"RACE").then_some(k.clone())).collect::<BTreeSet<_>>();
    if &actual_roots != expected_race_roots {
        return Err(ConversionError::InvalidData(format!("ancillary target appearance roots are not exact: expected={expected_race_roots:?} actual={actual_roots:?}")));
    }

    let mut edges = BTreeMap::<StableFormKey, Vec<StableFormKey>>::new();
    for (owner, record) in &record_by_key {
        let specifications: &[(&[u8; 4], &[u8; 4])] = match &record.sig {
            b"RACE" => &[(b"HEAD", b"HDPT"), (b"FTSM", b"TXST"), (b"DFTM", b"TXST"), (b"FTSF", b"TXST"), (b"DFTF", b"TXST"), (b"CNAM", b"TXST"), (b"NAM2", b"TXST")],
            b"HDPT" => &[(b"HNAM", b"HDPT"), (b"TNAM", b"TXST"), (b"RNAM", b"FLST")],
            _ => &[],
        };
        let mut targets = Vec::new();
        for (field, target_sig) in specifications {
            // These FO4 subrecords are single FormIDs.
            for raw in record.subs.iter().filter(|s| s.sig == **field && s.data.len() == 4).map(|s| u32::from_le_bytes(s.data[..4].try_into().unwrap())) {
                if raw & 0x00FF_FFFF == 0 {
                    continue;
                }
                let target = stable(out.target_key(raw));
                let target_record = record_by_key.get(&target).ok_or_else(|| {
                    ConversionError::InvalidData(format!("ancillary target appearance {owner} {} misses {} {target}", String::from_utf8_lossy(*field), String::from_utf8_lossy(*target_sig)))
                })?;
                if target_record.sig != **target_sig {
                    return Err(ConversionError::InvalidData(format!(
                        "ancillary target appearance {owner} {} expected {}, got {} at {target}",
                        String::from_utf8_lossy(*field),
                        String::from_utf8_lossy(*target_sig),
                        String::from_utf8_lossy(&target_record.sig)
                    )));
                }
                targets.push(target);
            }
        }
        targets.sort();
        targets.dedup();
        edges.insert(owner.clone(), targets);
    }

    let mut visited = BTreeSet::new();
    let mut pending = expected_race_roots.iter().cloned().collect::<Vec<_>>();
    while let Some(key) = pending.pop() {
        if visited.insert(key.clone()) {
            pending.extend(edges.get(&key).into_iter().flatten().cloned());
        }
    }
    let actual = record_by_key.keys().cloned().collect::<BTreeSet<_>>();
    if visited != actual {
        return Err(ConversionError::Missing(format!("ancillary target appearance closure has unreachable or missing records: visited={visited:?} actual={actual:?}")));
    }

    let mut receipts = Vec::with_capacity(record_by_key.len());
    for (target, record) in record_by_key {
        let fields: Vec<serde_json::Value> = record.subs.iter().map(|s| serde_json::json!({"signature": String::from_utf8_lossy(&s.sig), "bytes": hex(&s.data)})).collect();
        let canonical = serde_json::to_vec(&serde_json::json!({"target": target, "signature": String::from_utf8_lossy(&record.sig), "flags": record.flags, "fields": fields}))
            .map_err(|e| ConversionError::context(format!("serialize target appearance record {target}: {e}"), e))?;
        receipts.push(LegacyTargetAppearanceRecordReceipt { target, signature: String::from_utf8_lossy(&record.sig).into_owned(), record_blake3: blake3::hash(&canonical).to_hex().to_string() });
    }
    let race_roots = expected_race_roots.iter().cloned().collect::<Vec<_>>();
    let canonical = serde_json::to_vec(&(&race_roots, &receipts)).map_err(|e| ConversionError::context(format!("serialize target appearance closure: {e}"), e))?;
    Ok(LegacyTargetAppearanceClosureEvidence { race_roots, records: receipts, closure_blake3: blake3::hash(&canonical).to_hex().to_string() })
}

fn hex(data: &[u8]) -> String {
    data.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn decode_legacy_race_face_assets(world: &World, game: LegacyCreatureGame, source: &StableFormKey, es: &[Entry]) -> Result<LegacyRaceFaceAssetEvidence, LegacyRaceFaceAssetError> {
    let mut in_head_data = false;
    let mut saw_head_data = false;
    let mut section = None;
    let mut current = None;
    let mut male = Vec::new();
    let mut female = Vec::new();
    for e in es {
        if !in_head_data {
            if e.sig == *b"NAM0" {
                require_marker(e, source)?;
                if saw_head_data {
                    return race_error(source, "legacy_race_appearance_duplicate_head_marker");
                }
                saw_head_data = true;
                in_head_data = true;
            }
            continue;
        }
        if e.sig == *b"NAM1" {
            require_marker(e, source)?;
            finish_row(source, section, &mut current, &mut male, &mut female)?;
            in_head_data = false;
            break;
        }
        match &e.sig {
            b"MNAM" => {
                require_marker(e, source)?;
                finish_row(source, section, &mut current, &mut male, &mut female)?;
                if section.is_some() {
                    return race_error(source, "legacy_race_appearance_sex_marker_order");
                }
                section = Some(FaceSection::Male);
            }
            b"FNAM" => {
                require_marker(e, source)?;
                finish_row(source, section, &mut current, &mut male, &mut female)?;
                if section != Some(FaceSection::Male) {
                    return race_error(source, "legacy_race_appearance_sex_marker_order");
                }
                section = Some(FaceSection::Female);
            }
            b"INDX" => {
                finish_row(source, section, &mut current, &mut male, &mut female)?;
                if section.is_none() {
                    return race_error(source, "legacy_race_appearance_row_before_sex_marker");
                }
                current = Some(LegacyRaceFaceAssetRow { index: exact_u32(e, source)?, model: None, model_information: None, model_bound: None, alternate_textures: Vec::new(), model_flags: None, icon: None });
            }
            b"MODL" => set_once(&mut required_row(source, &mut current)?.model, exact_string(e, source)?, source)?,
            b"MODT" => set_once(&mut required_row(source, &mut current)?.model_information, exact_bytes(e, source)?, source)?,
            b"MODB" => set_once(&mut required_row(source, &mut current)?.model_bound, exact_bytes(e, source)?, source)?,
            b"MODS" => {
                let rows = decode_alternate_textures(world, e, source)?;
                let target = &mut required_row(source, &mut current)?.alternate_textures;
                if !target.is_empty() {
                    return race_error(source, "legacy_race_appearance_duplicate_row_field");
                }
                *target = rows;
            }
            b"MODD" => set_once(&mut required_row(source, &mut current)?.model_flags, exact_u8(e, source)?, source)?,
            b"ICON" => set_once(&mut required_row(source, &mut current)?.icon, exact_string(e, source)?, source)?,
            _ => return race_error(source, "legacy_race_appearance_head_subrecord_shape"),
        }
    }
    if in_head_data {
        finish_row(source, section, &mut current, &mut male, &mut female)?;
    }
    if !saw_head_data || section != Some(FaceSection::Female) {
        return race_error(source, "legacy_race_appearance_head_sections_missing");
    }
    validate_rows(source, &male)?;
    validate_rows(source, &female)?;
    let (male_basis, female_basis) = decode_legacy_race_texture_basis_models(es, source)?;
    let male = LegacyRaceSexFaceAssets { rows: male, texture_basis_model: male_basis };
    let female = LegacyRaceSexFaceAssets { rows: female, texture_basis_model: female_basis };
    let canonical = serde_json::to_vec(&(game, source, &male, &female)).map_err(|_| value_error(source, "legacy_race_appearance_receipt_serialization"))?;
    Ok(LegacyRaceFaceAssetEvidence { game, source: source.clone(), male, female, source_projection_blake3: blake3::hash(&canonical).to_hex().to_string() })
}

/// A test-only check of the `.egt` header.
pub fn decode_legacy_egt_texture_basis_header(bytes: &[u8]) -> Result<LegacyEgtTextureBasisHeader, ConversionError> {
    const HEADER_LEN: usize = 64;
    if bytes.len() < HEADER_LEN || &bytes[..8] != b"FREGT003" {
        return Err(ConversionError::InvalidData("legacy EGT has no FREGT003 header".to_string()));
    }
    let read_u32 = |o: usize| u32::from_le_bytes(bytes[o..o + 4].try_into().expect("header width"));
    let header = LegacyEgtTextureBasisHeader { rows: read_u32(8), columns: read_u32(12), symmetric_modes: read_u32(16), asymmetric_modes: read_u32(20), texture_basis_version: read_u32(24) };
    if header.rows == 0 || header.columns == 0 {
        return Err(ConversionError::InvalidData("legacy EGT has an empty image basis".to_string()));
    }
    if bytes[28..HEADER_LEN].iter().any(|b| *b != 0) {
        return Err(ConversionError::InvalidData("legacy EGT reserved header bytes are nonzero".to_string()));
    }
    let pixels = u64::from(header.rows).checked_mul(u64::from(header.columns)).ok_or_else(|| ConversionError::InvalidData("legacy EGT dimensions overflow".to_string()))?;
    let mode_len = 4_u64.checked_add(pixels.checked_mul(3).ok_or_else(|| ConversionError::InvalidData("legacy EGT image width overflows".to_string()))?).ok_or_else(|| ConversionError::InvalidData("legacy EGT mode width overflows".to_string()))?;
    let modes = u64::from(header.symmetric_modes).checked_add(u64::from(header.asymmetric_modes)).ok_or_else(|| ConversionError::InvalidData("legacy EGT mode count overflows".to_string()))?;
    let expected_len = 64_u64.checked_add(modes.checked_mul(mode_len).ok_or_else(|| ConversionError::InvalidData("legacy EGT payload width overflows".to_string()))?).ok_or_else(|| ConversionError::InvalidData("legacy EGT file width overflows".to_string()))?;
    if bytes.len() as u64 != expected_len {
        return Err(ConversionError::InvalidData(format!("legacy EGT byte length {} does not match header {expected_len}", bytes.len())));
    }
    Ok(header)
}

fn decode_legacy_race_texture_basis_models(es: &[Entry], source: &StableFormKey) -> Result<(String, String), LegacyRaceFaceAssetError> {
    let mut after_head = false;
    let mut section = None;
    let mut index = None;
    let mut male = None;
    let mut female = None;
    for e in es {
        match &e.sig {
            b"NAM1" => {
                after_head = true;
                section = None;
                index = None;
            }
            _ if !after_head => {}
            b"MNAM" if male.is_none() => {
                section = Some(FaceSection::Male);
                index = None;
            }
            b"FNAM" if male.is_some() && female.is_none() => {
                section = Some(FaceSection::Female);
                index = None;
            }
            b"INDX" => index = Some(exact_u32(e, source)?),
            b"MODL" if index == Some(3) => {
                let path = exact_string(e, source)?;
                if !path.to_ascii_lowercase().ends_with(".egt") {
                    continue;
                }
                let target = match section {
                    Some(FaceSection::Male) => &mut male,
                    Some(FaceSection::Female) => &mut female,
                    None => return race_error(source, "legacy_race_appearance_texture_basis_before_sex_marker"),
                };
                if target.replace(path).is_some() {
                    return race_error(source, "legacy_race_appearance_duplicate_texture_basis");
                }
                if male.is_some() && female.is_some() {
                    break;
                }
            }
            _ => {}
        }
    }
    match (male, female) {
        (Some(male), Some(female)) => Ok((male, female)),
        _ => race_error(source, "legacy_race_appearance_texture_basis_missing"),
    }
}

fn finish_row(source: &StableFormKey, section: Option<FaceSection>, current: &mut Option<LegacyRaceFaceAssetRow>, male: &mut Vec<LegacyRaceFaceAssetRow>, female: &mut Vec<LegacyRaceFaceAssetRow>) -> Result<(), LegacyRaceFaceAssetError> {
    let Some(row) = current.take() else { return Ok(()) };
    match section {
        Some(FaceSection::Male) => male.push(row),
        Some(FaceSection::Female) => female.push(row),
        None => return race_error(source, "legacy_race_appearance_row_before_sex_marker"),
    }
    Ok(())
}

fn validate_rows(source: &StableFormKey, rows: &[LegacyRaceFaceAssetRow]) -> Result<(), LegacyRaceFaceAssetError> {
    if rows.iter().map(|r| r.index).collect::<Vec<_>>() != LEGACY_FACE_PART_INDICES {
        return race_error(source, "legacy_race_appearance_face_part_indices");
    }
    if [0, 2, 3, 4, 5, 6, 7].iter().any(|&i| rows[i].model.is_none()) {
        return race_error(source, "legacy_race_appearance_required_model_missing");
    }
    Ok(())
}

fn required_row<'a>(source: &StableFormKey, current: &'a mut Option<LegacyRaceFaceAssetRow>) -> Result<&'a mut LegacyRaceFaceAssetRow, LegacyRaceFaceAssetError> {
    current.as_mut().ok_or_else(|| value_error(source, "legacy_race_appearance_row_field_before_index"))
}

fn set_once<T>(target: &mut Option<T>, value: T, source: &StableFormKey) -> Result<(), LegacyRaceFaceAssetError> {
    if target.replace(value).is_some() {
        return race_error(source, "legacy_race_appearance_duplicate_row_field");
    }
    Ok(())
}

/// An `empty`-codec subrecord has no bytes.
fn require_marker(e: &Entry, source: &StableFormKey) -> Result<(), LegacyRaceFaceAssetError> {
    if e.data.is_empty() || matches!(e.v(), V::None) { Ok(()) } else { race_error(source, "legacy_race_appearance_marker_shape") }
}

fn exact_u32(e: &Entry, source: &StableFormKey) -> Result<u32, LegacyRaceFaceAssetError> {
    match e.v() {
        V::Uint(v) => u32::try_from(v).map_err(|_| value_error(source, "legacy_race_appearance_uint_width")),
        V::Bytes(b) if b.len() == 4 => Ok(u32::from_le_bytes(b.try_into().unwrap())),
        _ => race_error(source, "legacy_race_appearance_uint_shape"),
    }
}

fn exact_u8(e: &Entry, source: &StableFormKey) -> Result<u8, LegacyRaceFaceAssetError> {
    match e.v() {
        V::Uint(v) => u8::try_from(v).map_err(|_| value_error(source, "legacy_race_appearance_uint_width")),
        V::Bytes(b) if b.len() == 1 => Ok(b[0]),
        _ => race_error(source, "legacy_race_appearance_uint_shape"),
    }
}

fn exact_string(e: &Entry, source: &StableFormKey) -> Result<String, LegacyRaceFaceAssetError> {
    let Some(text) = e.text() else { return race_error(source, "legacy_race_appearance_string_shape") };
    if text.trim().is_empty() {
        return race_error(source, "legacy_race_appearance_string_unresolved");
    }
    Ok(text)
}

fn exact_bytes(e: &Entry, source: &StableFormKey) -> Result<Vec<u8>, LegacyRaceFaceAssetError> {
    e.raw().map(<[u8]>::to_vec).ok_or_else(|| value_error(source, "legacy_race_appearance_bytes_shape"))
}

/// `MODS` (`array_struct:I,i` with a `uint32` count: per row a `lenstring32` node name, a `TXST` FormID, an `int32` node
/// index), read from its bytes; the FormID is the decoder's site, else resolved from the raw id.
fn decode_alternate_textures(world: &World, e: &Entry, source: &StableFormKey) -> Result<Vec<LegacyRaceAlternateTextureEvidence>, LegacyRaceFaceAssetError> {
    let shape = || value_error(source, "legacy_race_appearance_alternate_texture_shape");
    let d = e.data.as_slice();
    let u32_at = |o: usize| d.get(o..o + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()));
    let count = u32_at(0).ok_or_else(shape)? as usize;
    let mut at = 4;
    let mut rows = Vec::with_capacity(count.min(64));
    for _ in 0..count {
        let len = u32_at(at).ok_or_else(shape)? as usize;
        let name = d.get(at + 4..at + 4 + len).ok_or_else(shape)?;
        at += 4 + len;
        let node_name = String::from_utf8_lossy(name).trim_end_matches('\0').to_string();
        if node_name.trim().is_empty() {
            return race_error(source, "legacy_race_appearance_string_unresolved");
        }
        let raw = u32_at(at).ok_or_else(shape)?;
        let site = e.sites.iter().find_map(|(off, s)| match s {
            SiteKind::FormRef(k) if *off as usize == at => Some(*k),
            _ => None,
        });
        let key = site.or_else(|| raw_key(world, raw)).ok_or_else(|| value_error(source, "legacy_race_appearance_alternate_texture_form_key"))?;
        let node_index = u32_at(at + 4).ok_or_else(shape)? as i32;
        at += 8;
        rows.push(LegacyRaceAlternateTextureEvidence { node_name, texture_set: StableFormKey::of(world, key), node_index });
    }
    if at != d.len() {
        return Err(shape());
    }
    Ok(rows)
}

fn value_error(source: &StableFormKey, reason_code: &str) -> LegacyRaceFaceAssetError {
    LegacyRaceFaceAssetError { source: source.clone(), reason_code: reason_code.to_string() }
}

fn race_error<T>(source: &StableFormKey, reason_code: &str) -> Result<T, LegacyRaceFaceAssetError> {
    Err(value_error(source, reason_code))
}

#[cfg(test)]
#[path = "race_appearance_tests.rs"]
mod tests;
