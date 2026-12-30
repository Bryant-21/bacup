use std::collections::HashMap;

use bytes::Bytes;
use esp_authoring_core::plugin_runtime::authoring::authoring_serialize::{
    rewrite_schema_form_ids_in_subrecord, rewrite_skyrim_nvmi_form_ids,
};
use conv_rules_legacy::translate::creatures::classify::package_union_formid_offset;
use conv_translate::default::skyrim_conditions::source_formid_offsets as skyrim_condition_formid_offsets;
use esp_authoring_core::plugin_runtime::{
    CompiledSchema, ParsedSubrecord, SchemaRecordJson, SchemaSubrecordJson, schema_record_spec,
    schema_subrecord_spec, schema_subrecord_spec_in_scope,
};

pub(crate) fn rewrite_merge_formids_in_subrecords(
    record_signature: &str,
    subrecords: &mut [ParsedSubrecord],
    schema: Option<&CompiledSchema>,
    rewrite: &mut dyn FnMut(&str, u32) -> Option<u32>,
) -> bool {
    let record_spec = schema.and_then(|schema| schema_record_spec(schema, record_signature));
    let skyrim_navi_v12 = is_skyrim_navi_v12(record_signature, subrecords);
    let voice_note = record_signature == "NOTE"
        && subrecords.iter().any(|subrecord| subrecord.signature == "DATA" && subrecord.data.as_ref() == [LEGACY_VOICE_NOTE]);
    let mut perk_parameter_type = None;
    let mut perk_entry = false;
    let mut occurrence_counts = HashMap::new();
    let mut changed = false;
    // Raw rewrites patch a copy of the subrecord: one buffer serves them all, and a new `Bytes` is made only for a subrecord that changed.
    let mut scratch = Vec::new();
    for subrecord in subrecords {
        let occurrence = {
            let count = occurrence_counts
                .entry(subrecord.signature.clone())
                .or_insert(0_usize);
            let current = *count;
            *count += 1;
            current
        };
        let single_formid = subrecord.semantic_type.as_deref() == Some("formid")
            || (record_signature == "LAND"
                && matches!(subrecord.signature.as_str(), "BTXT" | "ATXT"));
        if skyrim_navi_v12 && subrecord.signature.as_str() == "NVMI" {
            scratch.clear();
            scratch.extend_from_slice(&subrecord.data);
            let signature = subrecord.signature.as_str();
            let mut nvmi_rewrite = |raw| rewrite(signature, raw);
            if rewrite_skyrim_nvmi_form_ids(&mut scratch, &mut nvmi_rewrite) {
                subrecord.data = Bytes::copy_from_slice(&scratch);
                changed = true;
            }
            continue;
        }
        if single_formid && subrecord.data.len() >= 4 {
            changed |= rewrite_at(
                &mut subrecord.data,
                0,
                subrecord.signature.as_str(),
                rewrite,
            );
            continue;
        }
        if subrecord.semantic_type.as_deref() == Some("formid_array")
            && subrecord.data.len() % 4 == 0
        {
            let offsets = (0..subrecord.data.len()).step_by(4);
            changed |= rewrite_all_at(
                &mut subrecord.data,
                offsets,
                subrecord.signature.as_str(),
                rewrite,
            );
            continue;
        }
        if subrecord.signature.as_str() == "VMAD" {
            let offsets = vmad_offsets(record_signature, &subrecord.data);
            changed |= rewrite_all_at(&mut subrecord.data, offsets, "VMAD", rewrite);
            continue;
        }
        if matches!(
            subrecord.signature.as_str(),
            "MODS" | "MO2S" | "MO3S" | "MO4S"
        ) {
            changed |=
                rewrite_mods_formids(&mut subrecord.data, subrecord.signature.as_str(), rewrite);
            continue;
        }
        if let Some(offsets) = starfield_light_master_blob_offsets(record_signature, subrecord) {
            changed |= rewrite_all_at(
                &mut subrecord.data,
                offsets,
                subrecord.signature.as_str(),
                rewrite,
            );
            continue;
        }
        if let Some(offset) = legacy_package_union_offset(record_signature, record_spec, subrecord) {
            changed |= rewrite_at(&mut subrecord.data, offset, subrecord.signature.as_str(), rewrite);
            continue;
        }
        if record_signature == "PERK" && subrecord.signature.as_str() == "EPFT" {
            perk_parameter_type = subrecord.data.first().copied();
        }
        perk_entry |= record_signature == "PERK" && subrecord.signature.as_str() == "PRKE";
        let leveled_list_parameter = perk_parameter_type == Some(LEGACY_EPFT_LEVELED_LIST);
        if let Some(offsets) = untyped_formid_offsets(record_signature, voice_note, perk_entry, leveled_list_parameter, subrecord) {
            changed |= rewrite_all_at(&mut subrecord.data, offsets, subrecord.signature.as_str(), rewrite);
            continue;
        }
        if let (Some(schema), Some(record_spec)) = (schema, record_spec)
            && let Some(subrecord_spec) =
                merge_subrecord_spec(record_spec, subrecord.signature.as_str(), occurrence)
        {
            if is_raw_skyrim_ctda(subrecord_spec, &subrecord.data) {
                let offsets = skyrim_condition_formid_offsets(&subrecord.data);
                changed |= rewrite_all_at(&mut subrecord.data, offsets, "CTDA", rewrite);
                continue;
            }
            if is_raw_oblivion_condition(subrecord_spec, &subrecord.data) {
                changed |= rewrite_all_at(&mut subrecord.data, [12, 16], subrecord.signature.as_str(), rewrite);
                continue;
            }
            scratch.clear();
            scratch.extend_from_slice(&subrecord.data);
            let signature = subrecord.signature.as_str();
            let mut schema_rewrite = |raw| rewrite(signature, raw);
            if rewrite_schema_form_ids_in_subrecord(
                subrecord_spec,
                schema,
                &mut scratch,
                &mut schema_rewrite,
            ) {
                subrecord.data = Bytes::copy_from_slice(&scratch);
                changed = true;
            }
        }
    }
    changed
}

const LEGACY_VOICE_NOTE: u8 = 3;
const LEGACY_EPFT_LEVELED_LIST: u8 = 3;

/// FormIDs the schemas leave raw, or type by a sibling subrecord the walk does not read: a voice note's topic (`TNAM` is
/// text in other notes), a perk's ability (its other effect `DATA` are 3 and 8 bytes, and the
/// perk's own `DATA` before the first effect is 4 bytes in Chemist and 10 others), a perk's leveled list (`EPFD` is
/// a float after other `EPFT` types), a casino's currency and winnings quest, a patrol point's topic (a map
/// marker's `TNAM` is 2 bytes) and region sounds (sound, flags, chance rows).
fn untyped_formid_offsets(record_signature: &str, voice_note: bool, perk_entry: bool, leveled_list_parameter: bool, subrecord: &ParsedSubrecord) -> Option<std::iter::StepBy<std::ops::Range<usize>>> {
    let len = subrecord.data.len();
    match (record_signature, subrecord.signature.as_str()) {
        ("NOTE", "TNAM") if voice_note => Some((0..4).step_by(4)),
        ("PERK", "DATA") if perk_entry && len == 4 => Some((0..4).step_by(4)),
        ("REFR", "TNAM") if len == 4 => Some((0..4).step_by(4)),
        ("PERK", "EPFD") if leveled_list_parameter && len == 4 => Some((0..4).step_by(4)),
        ("CSNO", "DATA") if len >= 52 => Some((44..52).step_by(4)),
        ("REGN", "RDSD") if len.is_multiple_of(12) => Some((0..len).step_by(12)),
        _ => None,
    }
}

/// The FormID in a pre-Skyrim `PACK` location/target union, which the schemas type as a plain integer. `PTDT`
/// exists only in those games' `PACK` layout.
fn legacy_package_union_offset(
    record_signature: &str,
    record_spec: Option<&SchemaRecordJson>,
    subrecord: &ParsedSubrecord,
) -> Option<usize> {
    if record_signature != "PACK" {
        return None;
    }
    schema_subrecord_spec(record_spec?, "PTDT", 0)?;
    let signature = <[u8; 4]>::try_from(subrecord.signature.as_bytes()).ok()?;
    package_union_formid_offset(&signature, &subrecord.data)
}

/// Starfield's schema lists component-scope definitions (`INFO` `GNAM` raw, `DNAM` text, `IPDS` `PNAM`
/// int) before the record's own FormID definition of the same signature; the record's own wins.
// shortcut: a subrecord really inside a component block with a top-level namesake is read as the top-level
// def, none seen in Starfield's INFO/IPDS; track BFCB/BFCE here if another record needs it.
fn merge_subrecord_spec<'a>(
    record_spec: &'a SchemaRecordJson,
    signature: &str,
    occurrence: usize,
) -> Option<&'a SchemaSubrecordJson> {
    let spec = schema_subrecord_spec(record_spec, signature, occurrence)?;
    if spec.scope_id.as_deref() != Some("base_form_components") {
        return Some(spec);
    }
    schema_subrecord_spec_in_scope(record_spec, signature, None, occurrence).or(Some(spec))
}

/// Skyrim's schema is the only one that leaves the 32-byte `CTDA` raw (its parameters are typed by
/// function), so the condition table names its FormIDs.
fn is_raw_skyrim_ctda(spec: &SchemaSubrecordJson, data: &[u8]) -> bool {
    spec.id == "CTDA" && spec.kind == "raw" && data.len() == 32
}

/// Oblivion's schema leaves its conditions raw too. Both parameters can name a record, and one that does not (an actor
/// value, a stage) is too small to carry a plugin slot.
fn is_raw_oblivion_condition(spec: &SchemaSubrecordJson, data: &[u8]) -> bool {
    spec.kind == "raw" && matches!((spec.id.as_str(), data.len()), ("CTDA", 24) | ("CTDT", 20))
}

fn is_skyrim_navi_v12(record_signature: &str, subrecords: &[ParsedSubrecord]) -> bool {
    record_signature == "NAVI"
        && subrecords.iter().any(|subrecord| {
            subrecord.signature.as_str() == "NVER"
                && subrecord.data.get(0..4) == Some(12u32.to_le_bytes().as_slice())
        })
}

fn rewrite_mods_formids(
    data: &mut Bytes,
    subrecord_signature: &str,
    rewrite: &mut dyn FnMut(&str, u32) -> Option<u32>,
) -> bool {
    let offsets = mods_formid_offsets(data);
    rewrite_all_at(data, offsets, subrecord_signature, rewrite)
}

/// Where each `MODS` entry keeps its FormID: a count, then per entry a length-prefixed name and 8 bytes that start
/// with the FormID. The FormIDs never overlap the lengths, so rewriting them cannot move a later entry.
fn mods_formid_offsets(data: &[u8]) -> Vec<usize> {
    let mut offsets = Vec::new();
    if data.len() < 4 {
        return offsets;
    }
    let count = u32::from_le_bytes(data[0..4].try_into().unwrap()) as usize;
    let mut offset = 4_usize;
    for _ in 0..count {
        let Some(length_bytes) = data.get(offset..offset + 4) else {
            return offsets;
        };
        let name_length = u32::from_le_bytes(length_bytes.try_into().unwrap()) as usize;
        offset = offset.saturating_add(4).saturating_add(name_length);
        if data.len() < offset + 8 {
            return offsets;
        }
        offsets.push(offset);
        offset += 8;
    }
    offsets
}

/// Script property objects carry raw FormIDs the schema does not describe.
fn vmad_offsets(record_signature: &str, data: &[u8]) -> Vec<usize> {
    let Ok(signature) = <[u8; 4]>::try_from(record_signature.as_bytes()) else {
        return Vec::new();
    };
    conv_translate::driver::mapper::vmad_object_offsets(data, &signature)
}

/// FormIDs a Starfield light master keeps inside raw blobs the schema cannot type: reflection form pointers (`REFL`/`PTCL`)
/// and the vehicle `VMRT` dust forms. Base-game ids (index 0) never move, so only other masters' and the plugin's own are
/// offered: `0xFE`/`0xFD` as Starfield numbers small and medium files, and a low index once the merge has renumbered them.
fn starfield_light_master_blob_offsets(record_signature: &str, subrecord: &ParsedSubrecord) -> Option<Vec<usize>> {
    use conv_rules_starfield::vehicle_data::{decode_vmrt, refl_form_offsets};
    let offsets = match subrecord.signature.as_str() {
        "REFL" | "PTCL" => refl_form_offsets(&subrecord.data),
        "VMRT" if record_signature == "FURN" => decode_vmrt(&subrecord.data)?.dust_offsets,
        _ => return None,
    };
    Some(offsets.into_iter().filter(|at| matches!(subrecord.data[at + 3], 0x01..=0x0F | 0xFD | 0xFE)).collect())
}

fn rewrite_at(
    data: &mut Bytes,
    offset: usize,
    subrecord_signature: &str,
    rewrite: &mut dyn FnMut(&str, u32) -> Option<u32>,
) -> bool {
    rewrite_all_at(data, [offset], subrecord_signature, rewrite)
}

/// Rewrites the FormID at each offset in turn. The subrecord's shared bytes are copied once, at the first change; later offsets read the patched copy.
fn rewrite_all_at(
    data: &mut Bytes,
    offsets: impl IntoIterator<Item = usize>,
    subrecord_signature: &str,
    rewrite: &mut dyn FnMut(&str, u32) -> Option<u32>,
) -> bool {
    let mut owned: Option<Vec<u8>> = None;
    for offset in offsets {
        let current = owned.as_deref().unwrap_or(data);
        if current.len() < offset + 4 {
            continue;
        }
        let raw = u32::from_le_bytes(current[offset..offset + 4].try_into().unwrap());
        let Some(mapped) = rewrite(subrecord_signature, raw) else {
            continue;
        };
        if mapped == raw {
            continue;
        }
        owned.get_or_insert_with(|| data.to_vec())[offset..offset + 4]
            .copy_from_slice(&mapped.to_le_bytes());
    }
    let Some(owned) = owned else {
        return false;
    };
    *data = Bytes::from(owned);
    true
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use bytes::Bytes;
    use esp_authoring_core::plugin_runtime::{ParsedRecord, ParsedSubrecord, compiled_schema_for_game_str};
    use rustc_hash::FxHashMap;

    use super::*;
    use crate::merge_sources::test_util::{formid_sub, rec};

    fn value(subrecord: &ParsedSubrecord, offset: usize) -> u32 {
        u32::from_le_bytes(subrecord.data[offset..offset + 4].try_into().unwrap())
    }

    /// Remapped and dangling (`OWNER:ownerid:SUB:raw`) references of one `repoint_record_with_schema` pass.
    #[derive(Debug, Default)]
    struct RepointStats {
        remapped: u64,
        dangling: Vec<String>,
    }

    fn repoint_record(record: &mut ParsedRecord, remap: &FxHashMap<u32, u32>, primary_ids: &HashSet<u32>, stats: &mut RepointStats) {
        repoint_record_with_schema(record, remap, primary_ids, stats, None);
    }

    fn repoint_record_with_schema(
        record: &mut ParsedRecord,
        remap: &FxHashMap<u32, u32>,
        primary_ids: &HashSet<u32>,
        stats: &mut RepointStats,
        schema: Option<&CompiledSchema>,
    ) {
        let signature = record.signature.to_string();
        let owner_form_id = record.form_id;
        let mut rewrite = |subrecord_signature: &str, raw: u32| {
            if raw == 0 || raw < 0x800 || raw >= 0xFF00_0000 {
                return None;
            }
            if let Some(&mapped) = remap.get(&raw) {
                if mapped != raw {
                    stats.remapped += 1;
                    return Some(mapped);
                }
            } else if !primary_ids.contains(&raw) {
                stats.dangling.push(format!("{signature}:{owner_form_id:08X}:{subrecord_signature}:{raw:08X}"));
            }
            None
        };
        if rewrite_merge_formids_in_subrecords(&signature, &mut record.subrecords, schema, &mut rewrite) {
            record.raw_payload = None;
        }
    }

    #[test]
    fn formid_fields_and_arrays_are_repointed() {
        {
            let mut record = rec("ACTI", 0xA000, "Item");
            record.subrecords.push(formid_sub("SCRI", 0x9900));
            let mut stats = RepointStats::default();
            repoint_record(
                &mut record,
                &FxHashMap::from_iter([(0x9900, 0x1200)]),
                &HashSet::new(),
                &mut stats,
            );
            assert_eq!(value(record.subrecords.last().unwrap(), 0), 0x1200);
            assert_eq!(stats.remapped, 1);
        }
        {
            let mut record = rec("FLST", 0xA000, "List");
            let mut data = Vec::new();
            for id in [0x9900_u32, 0x9A00, 0x14] {
                data.extend_from_slice(&id.to_le_bytes());
            }
            record.subrecords.push(ParsedSubrecord {
                signature: "LNAM".into(),
                data: data.into(),
                semantic_type: Some("formid_array".to_string()),
            });
            let mut stats = RepointStats::default();
            repoint_record(
                &mut record,
                &FxHashMap::from_iter([(0x9900, 0x1200), (0x9A00, 0x1300)]),
                &HashSet::new(),
                &mut stats,
            );
            let subrecord = record.subrecords.last().unwrap();
            assert_eq!(value(subrecord, 0), 0x1200);
            assert_eq!(value(subrecord, 4), 0x1300);
            assert_eq!(value(subrecord, 8), 0x14);
            assert_eq!(stats.remapped, 2);
        }
    }

    #[test]
    fn reserved_runtime_and_primary_ids_pass_and_unknown_ids_dangle() {
        {
            for id in [0_u32, 0x14, 0xFF00_0001] {
                let mut record = rec("XXXX", 0xA000, "Record");
                record.subrecords.push(formid_sub("DATA", id));
                let mut stats = RepointStats::default();
                repoint_record(
                    &mut record,
                    &FxHashMap::default(),
                    &HashSet::new(),
                    &mut stats,
                );
                assert_eq!(value(record.subrecords.last().unwrap(), 0), id);
                assert!(stats.dangling.is_empty());
            }
        }
        {
            let mut record = rec("XXXX", 0xA000, "Record");
            record.subrecords.push(formid_sub("DATA", 0xBEEF));
            let mut stats = RepointStats::default();
            repoint_record(
                &mut record,
                &FxHashMap::default(),
                &HashSet::new(),
                &mut stats,
            );
            assert_eq!(stats.dangling[0], "XXXX:0000A000:DATA:0000BEEF");
        }
        {
            let mut record = rec("XXXX", 0xA000, "Record");
            record.subrecords.push(formid_sub("DATA", 0xBEEF));
            let mut stats = RepointStats::default();
            repoint_record(
                &mut record,
                &FxHashMap::default(),
                &HashSet::from([0xBEEF]),
                &mut stats,
            );
            assert!(stats.dangling.is_empty());
        }
    }

    #[test]
    fn formids_the_legacy_schemas_leave_untyped_are_repointed() {
        let (old, new) = (0x0100_1337_u32, 0x0050_1337_u32);
        let id = old.to_le_bytes();
        let raw = |signature: &str, data: &[u8]| ParsedSubrecord { signature: signature.into(), data: Bytes::copy_from_slice(data), semantic_type: None };
        let schema = compiled_schema_for_game_str("fo3").unwrap();
        let repointed = |signature: &str, subrecords: Vec<ParsedSubrecord>| {
            let mut record = rec(signature, 0xA000, "Item");
            let at = record.subrecords.len();
            record.subrecords.extend(subrecords);
            repoint_record_with_schema(&mut record, &FxHashMap::from_iter([(old, new)]), &HashSet::new(), &mut RepointStats::default(), Some(&schema));
            record.subrecords.split_off(at)
        };
        assert_eq!(value(&repointed("NOTE", vec![raw("DATA", &[3]), raw("TNAM", &id)])[1], 0), new, "a voice note's topic");
        assert_eq!(value(&repointed("NOTE", vec![raw("DATA", &[1]), raw("TNAM", &id)])[1], 0), old, "a text note's text");
        assert_eq!(value(&repointed("PERK", vec![raw("DATA", &[0, 2, 1, 1, 0]), raw("PRKE", &[1, 0, 0]), raw("DATA", &id)])[2], 0), new, "a perk's ability");
        assert_eq!(value(&repointed("PERK", vec![raw("DATA", &id)])[0], 0), old, "a perk's own 4-byte DATA");
        assert_eq!(value(&repointed("PERK", vec![raw("EPFT", &[3]), raw("EPFD", &id)])[1], 0), new, "a perk's leveled list");
        assert_eq!(value(&repointed("PERK", vec![raw("EPFT", &[1]), raw("EPFD", &id)])[1], 0), old, "a perk's float");
        let casino = &repointed("CSNO", vec![raw("DATA", &[&[0; 44][..], &id, &id, &[0; 4]].concat())])[0];
        assert_eq!((value(casino, 44), value(casino, 48)), (new, new), "a casino's currency and winnings quest");
        assert_eq!(value(&repointed("REFR", vec![raw("TNAM", &id)])[0], 0), new, "a patrol point's topic");
        let sounds = [&id[..], &[0; 8], &id, &[0; 8]].concat();
        let sounds = &repointed("REGN", vec![raw("RDSD", &sounds)])[0];
        assert_eq!((value(sounds, 0), value(sounds, 12)), (new, new), "region sounds");
    }

    #[test]
    fn vmad_object_properties_are_repointed() {
        // version 5, object format 2, one script "S" with one Object property "P" -> 0x0200F37F
        let mut vmad = vec![5, 0, 2, 0, 1, 0, 1, 0, b'S', 0, 1, 0, 1, 0, b'P', 1, 1, 0, 0, 0xFF, 0xFF];
        vmad.extend_from_slice(&0x0200_F37F_u32.to_le_bytes());
        let mut record = rec("MGEF", 0xA000, "Effect");
        record.subrecords.push(ParsedSubrecord { signature: "VMAD".into(), data: Bytes::from(vmad), semantic_type: None });
        let mut stats = RepointStats::default();
        repoint_record(&mut record, &FxHashMap::from_iter([(0x0200_F37F, 0x0000_1234)]), &HashSet::new(), &mut stats);
        let data = &record.subrecords.last().unwrap().data;
        assert_eq!(u32::from_le_bytes(data[data.len() - 4..].try_into().unwrap()), 0x1234);
        assert_eq!(stats.remapped, 1);
    }

    #[test]
    fn schema_float_with_contextual_signature_is_not_treated_as_formid() {
        let mut record = rec("FACT", 0xA000, "Faction");
        record.subrecords.push(ParsedSubrecord {
            signature: "CNAM".into(),
            data: Bytes::copy_from_slice(&1.0_f32.to_le_bytes()),
            semantic_type: None,
        });
        let schema = compiled_schema_for_game_str("fnv").unwrap();
        let mut stats = RepointStats::default();
        repoint_record_with_schema(
            &mut record,
            &FxHashMap::default(),
            &HashSet::new(),
            &mut stats,
            Some(&schema),
        );
        assert!(stats.dangling.is_empty());
        assert_eq!(value(record.subrecords.last().unwrap(), 0), 0x3F80_0000);
    }

    #[test]
    fn fo3_condition_quest_and_worldspace_parameters_are_repointed() {
        // FO3 CTDA: type, unused x3, comparison, function u16 + pad, parameter 1, parameter 2, run on, reference.
        let ctda = |function: u16, p1: u32, p2: u32| {
            let mut d = vec![0, 0, 0, 0];
            d.extend(1.0_f32.to_le_bytes());
            d.extend(function.to_le_bytes());
            d.extend([0, 0]);
            d.extend(p1.to_le_bytes());
            d.extend(p2.to_le_bytes());
            d.extend(0_u32.to_le_bytes());
            d.extend(0_u32.to_le_bytes());
            ParsedSubrecord { signature: "CTDA".into(), data: Bytes::from(d), semantic_type: None }
        };
        let mut record = rec("PACK", 0xA000, "CG02AndyPatrol");
        record.subrecords.push(ctda(59, 0x0001_4E84, 16)); // GetStageDone CG02 16
        record.subrecords.push(ctda(310, 0x0001_A25E, 0)); // GetInWorldspace
        let schema = compiled_schema_for_game_str("fo3").unwrap();
        let remap = FxHashMap::from_iter([(0x0001_4E84, 0x51_C000), (0x0001_A25E, 0x51_C001)]);
        let mut stats = RepointStats::default();
        repoint_record_with_schema(&mut record, &remap, &HashSet::new(), &mut stats, Some(&schema));
        let s: Vec<_> = record.subrecords.iter().filter(|s| s.signature.as_str() == "CTDA").collect();
        assert_eq!((value(&s[0], 12), value(&s[0], 16)), (0x51_C000, 16));
        assert_eq!(value(&s[1], 12), 0x51_C001);
        assert!(stats.dangling.is_empty(), "{:?}", stats.dangling);
    }

    #[test]
    fn legacy_package_location_and_target_formids_follow_the_merge() {
        let sub = |sig: &str, d: Vec<u8>| ParsedSubrecord { signature: sig.into(), data: Bytes::from(d), semantic_type: None };
        let row = |kind: u32, raw: u32, tail: &[u8]| [&kind.to_le_bytes()[..], &raw.to_le_bytes(), tail].concat();
        let remap = FxHashMap::from_iter([(0x0100_1306, 0x1306), (0x0100_2000, 0x2000)]);
        for game in ["fnv", "fo3"] {
            let schema = compiled_schema_for_game_str(game).unwrap();
            let mut stats = RepointStats::default();
            let mut pack = rec("PACK", 0x5D1B, "");
            let at = pack.subrecords.len();
            pack.subrecords.extend([
                sub("PTDT", row(0, 0x0100_1306, &[0xF4, 1, 0, 0, 0, 0, 0, 0])),
                sub("PTD2", row(2, 0x0100_1306, &[0; 8])),
                sub("PLDT", row(1, 0x0100_2000, &[0; 4])),
                sub("PLD2", row(2, 0x0100_2000, &[0; 4])),
            ]);
            repoint_record_with_schema(&mut pack, &remap, &HashSet::new(), &mut stats, Some(&schema));
            assert_eq!(value(&pack.subrecords[at], 4), 0x1306, "{game} SpecificReference target moves");
            assert_eq!(value(&pack.subrecords[at + 1], 4), 0x0100_1306, "{game} ObjectType target is not a FormID");
            assert_eq!(value(&pack.subrecords[at + 2], 4), 0x2000, "{game} InCell location moves");
            assert_eq!(value(&pack.subrecords[at + 3], 4), 0x0100_2000, "{game} current-location radius value is not a FormID");
        }
    }

    #[test]
    fn starfield_record_level_formids_win_over_component_scope_decoys() {
        let sub = |sig: &str, d: Vec<u8>| ParsedSubrecord { signature: sig.into(), data: Bytes::from(d), semantic_type: None };
        let schema = compiled_schema_for_game_str("starfield").unwrap();
        let remap = FxHashMap::from_iter([(0xFE00_0061, 0x3F_FDEB), (0xFE00_029A, 0x3F_F29A), (0xFE00_0123, 0x3F_F123)]);
        let mut stats = RepointStats::default();
        let mut info = rec("INFO", 0xA000, "");
        info.subrecords.push(sub("GNAM", 0xFE00_0061_u32.to_le_bytes().to_vec()));
        repoint_record_with_schema(&mut info, &remap, &HashSet::new(), &mut stats, Some(&schema));
        assert_eq!(value(&info.subrecords[info.subrecords.len() - 1], 0), 0x3F_FDEB);

        let mut ipds = rec("IPDS", 0xA001, "");
        ipds.subrecords.push(sub("PNAM", [0xFE00_0123_u32.to_le_bytes(), 0xFE00_029A_u32.to_le_bytes()].concat()));
        repoint_record_with_schema(&mut ipds, &remap, &HashSet::new(), &mut stats, Some(&schema));
        let pnam = &ipds.subrecords[ipds.subrecords.len() - 1];
        assert_eq!((value(pnam, 0), value(pnam, 4)), (0x3F_F123, 0x3F_F29A));

        // FURN SNAM behind the `Star System ID` int32 decoy.
        let mut furn = rec("FURN", 0xA002, "");
        let marker = [[0u8; 16].as_slice(), &0xFE00_0123_u32.to_le_bytes(), &[0u8; 8]].concat();
        furn.subrecords.push(sub("SNAM", [marker.clone(), marker].concat()));
        repoint_record_with_schema(&mut furn, &remap, &HashSet::new(), &mut stats, Some(&schema));
        let snam = &furn.subrecords[furn.subrecords.len() - 1];
        assert_eq!((value(snam, 16), value(snam, 44)), (0x3F_F123, 0x3F_F123));
    }

    #[test]
    fn skyrim_condition_formids_are_repointed_by_function() {
        // (flags, comparison, function, parameter 1, run on, reference)
        let ctda = |flags: u8, comparison: u32, function: u16, p1: u32, run_on: u32, reference: u32| {
            let mut d = vec![flags, 0, 0, 0];
            d.extend(comparison.to_le_bytes());
            d.extend(function.to_le_bytes());
            d.extend([0, 0]);
            d.extend(p1.to_le_bytes());
            d.extend(0_u32.to_le_bytes());
            d.extend(run_on.to_le_bytes());
            d.extend(reference.to_le_bytes());
            d.extend((-1_i32).to_le_bytes());
            ParsedSubrecord { signature: "CTDA".into(), data: Bytes::from(d), semantic_type: None }
        };
        let mut record = rec("INFO", 0xA000, "Info");
        record.subrecords.push(ctda(0, 0x3F80_0000, 72, 0x0201_7934, 2, 0x0203_9FDC)); // GetIsID on a ref
        record.subrecords.push(ctda(0x04, 0x0100_09DB, 579, 0x0201_7934, 0, 0)); // global vs GetEquippedShout
        record.subrecords.push(ctda(0, 0, 77, 0x0201_7934, 0, 0)); // GetRandomPercent: no FormID
        let schema = compiled_schema_for_game_str("skyrimse").unwrap();
        let remap = FxHashMap::from_iter([(0x0201_7934, 0x2D_0001), (0x0203_9FDC, 0x2D_0002), (0x0100_09DB, 0x2D_0003)]);
        let mut stats = RepointStats::default();
        repoint_record_with_schema(&mut record, &remap, &HashSet::new(), &mut stats, Some(&schema));
        let s: Vec<_> = record.subrecords.iter().filter(|s| s.signature.as_str() == "CTDA").collect();
        assert_eq!((value(&s[0], 12), value(&s[0], 24)), (0x2D_0001, 0x2D_0002));
        assert_eq!((value(&s[1], 4), value(&s[1], 12)), (0x2D_0003, 0x2D_0001));
        assert_eq!(value(&s[2], 12), 0x0201_7934);
        assert_eq!(stats.remapped, 4);
    }

    /// Reference implementation: copies the subrecord for every changed FormID.
    fn rewrite_at_copying(
        data: &mut Bytes,
        offset: usize,
        signature: &str,
        rewrite: &mut dyn FnMut(&str, u32) -> Option<u32>,
    ) -> bool {
        if data.len() < offset + 4 {
            return false;
        }
        let raw = u32::from_le_bytes(data[offset..offset + 4].try_into().unwrap());
        let Some(mapped) = rewrite(signature, raw) else {
            return false;
        };
        if mapped == raw {
            return false;
        }
        let mut owned = data.to_vec();
        owned[offset..offset + 4].copy_from_slice(&mapped.to_le_bytes());
        *data = Bytes::from(owned);
        true
    }

    #[test]
    fn one_copy_rewrite_matches_copying_per_formid() {
        // A chain (0x10 -> 0x11 -> 0x12) at a repeated offset shows later offsets read the patched bytes.
        let remap = FxHashMap::from_iter([
            (0x10_u32, 0x11_u32),
            (0x11, 0x12),
            (0x20, 0x20),
            (0x30, 0x31),
        ]);
        let ids = [0x10_u32, 0x20, 0x99, 0x30, 0x40];
        let data: Bytes = ids
            .iter()
            .flat_map(|id| id.to_le_bytes())
            .collect::<Vec<_>>()
            .into();
        let offset_lists: [&[usize]; 6] = [
            &[],
            &[4],
            &[8],
            &[0, 4, 8, 12, 16],
            &[0, 0, 12, 18, 20, 400, 4],
            &[16, 12, 8, 4, 0],
        ];
        for offsets in offset_lists {
            let mut calls = (Vec::new(), Vec::new());
            let (mut copied, mut patched) = (data.clone(), data.clone());
            let mut changed = false;
            for &offset in offsets {
                changed |= rewrite_at_copying(&mut copied, offset, "KWDA", &mut |sig, raw| {
                    calls.0.push((sig.to_string(), raw));
                    remap.get(&raw).copied()
                });
            }
            let patched_changed = rewrite_all_at(
                &mut patched,
                offsets.iter().copied(),
                "KWDA",
                &mut |sig, raw| {
                    calls.1.push((sig.to_string(), raw));
                    remap.get(&raw).copied()
                },
            );
            assert_eq!(patched, copied, "{offsets:?}");
            assert_eq!(patched_changed, changed, "{offsets:?}");
            assert_eq!(calls.1, calls.0, "{offsets:?}");
            if !changed {
                assert_eq!(
                    patched.as_ptr(),
                    data.as_ptr(),
                    "an unchanged subrecord keeps its shared bytes"
                );
            }
        }
    }

    #[test]
    fn one_scratch_buffer_serves_subrecords_of_every_size() {
        let sub = |sig: &str, d: Vec<u8>| ParsedSubrecord {
            signature: sig.into(),
            data: Bytes::from(d),
            semantic_type: None,
        };
        let schema = compiled_schema_for_game_str("starfield").unwrap();
        let remap = FxHashMap::from_iter([(0xFE00_0123, 0x3F_F123), (0xFE00_029A, 0x3F_F29A)]);
        let marker = [
            [0u8; 16].as_slice(),
            &0xFE00_0123_u32.to_le_bytes(),
            &[0u8; 8],
        ]
        .concat();
        let mut furn = rec("FURN", 0xA002, "");
        let at = furn.subrecords.len();
        furn.subrecords
            .push(sub("SNAM", [marker.clone(), marker.clone()].concat()));
        furn.subrecords
            .push(sub("KSIZ", 1_u32.to_le_bytes().to_vec()));
        furn.subrecords
            .push(sub("KWDA", 0xFE00_029A_u32.to_le_bytes().to_vec()));
        let mut stats = RepointStats::default();
        repoint_record_with_schema(
            &mut furn,
            &remap,
            &HashSet::new(),
            &mut stats,
            Some(&schema),
        );
        let snam = &furn.subrecords[at];
        assert_eq!(
            (snam.data.len(), value(snam, 16), value(snam, 44)),
            (56, 0x3F_F123, 0x3F_F123)
        );
        assert_eq!(furn.subrecords[at + 1].data.as_ref(), 1_u32.to_le_bytes());
        assert_eq!(
            furn.subrecords[at + 2].data.as_ref(),
            0x3F_F29A_u32.to_le_bytes(),
            "no bytes left over from SNAM"
        );
    }
}
