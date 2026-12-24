use conv_core::error::ConversionError;
use std::collections::BTreeMap;

use nif_core_native::skin::creature_parts::CreatureBodyPartSegment;
use serde::{Deserialize, Serialize};

use crate::record::{FieldValue, Record};
use crate::schema::AuthoringSchema;
use crate::struct_relayout::{StructRelayoutCtx, relayout_struct_bytes};
use crate::sym::StringInterner;

use super::{CreatureBodyPartProjection, CreatureTargetRecordReference, TargetFormKey};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreatureSourceBodyPart {
    pub name: String,
    pub node: String,
    pub vats_target: String,
    pub gore_target: String,
    pub limb_replacement: String,
    pub geometry_segment_index: u8,
    pub target_data: Vec<u8>,
    pub references: BTreeMap<String, CreatureTargetRecordReference>,
}

struct SourceRow<'a> {
    name: String,
    node: String,
    vats_target: String,
    gore_target: String,
    limb_replacement: String,
    data: &'a [u8],
}

fn source_rows<'a>(
    record: &'a Record,
    interner: &StringInterner,
) -> Result<Vec<SourceRow<'a>>, ConversionError> {
    let mut result = Vec::new();
    let mut name = String::new();
    let mut current: Option<SourceRow<'a>> = None;
    for field in &record.fields {
        let string = || match &field.value {
            FieldValue::String(value) => interner.resolve(*value).unwrap_or_default().to_string(),
            _ => String::new(),
        };
        match field.sig.as_str() {
            "BPTN" => name = string(),
            "BPNN" => {
                if let Some(row) = current.take() {
                    result.push(row);
                }
                current = Some(SourceRow {
                    name: std::mem::take(&mut name),
                    node: string(),
                    vats_target: String::new(),
                    gore_target: String::new(),
                    limb_replacement: String::new(),
                    data: &[],
                });
            }
            "BPNT" => {
                if let Some(row) = &mut current {
                    row.vats_target = string();
                }
            }
            "NAM4" => {
                if let Some(row) = &mut current {
                    row.gore_target = string();
                }
            }
            "NAM1" => {
                if let Some(row) = &mut current {
                    row.limb_replacement = string();
                }
            }
            "BPND" => {
                let FieldValue::Bytes(bytes) = &field.value else {
                    return Err(ConversionError::InvalidData("source BPTD row is not raw BPND".to_string()));
                };
                if bytes.len() != 84 {
                    return Err(ConversionError::InvalidData(format!(
                        "source BPTD row has {} bytes, expected 84",
                        bytes.len()
                    )));
                }
                current.as_mut().ok_or(ConversionError::InvalidData("BPND has no preceding BPNN".into()))?.data = bytes;
            }
            _ => {}
        }
    }
    if let Some(row) = current {
        result.push(row);
    }
    if result.is_empty()
        || result
            .iter()
            .any(|row| row.node.is_empty() || row.data.len() != 84)
    {
        return Err(ConversionError::Missing("source BPTD has missing nodes or data".to_string()));
    }
    Ok(result)
}

pub fn creature_body_part_segments(
    records: &[&Record],
    game: &str,
    interner: &StringInterner,
) -> Result<Vec<CreatureBodyPartSegment>, ConversionError> {
    let mut nodes = BTreeMap::<String, (String, Option<u16>)>::new();
    for record in records {
        for row in source_rows(record, interner)? {
            if game == "skyrimse" && row.data[5] == 5 {
                continue;
            }
            let partition = matches!(game, "fnv" | "fo3").then_some(u16::from(row.data[5]));
            let entry = nodes
                .entry(row.node.to_ascii_lowercase())
                .or_insert((row.node, partition));
            if entry.1 != partition {
                entry.1 = None;
            }
        }
    }
    if nodes.len() > 255 {
        return Err(ConversionError::InvalidData("creature body-part plan exceeds FO4 segment indices".to_string()));
    }
    Ok(nodes
        .into_values()
        .enumerate()
        .map(
            |(index, (node, source_partition))| CreatureBodyPartSegment {
                node,
                index: if index >= 32 {
                    (index + 1) as u8
                } else {
                    index as u8
                },
                source_partition,
            },
        )
        .collect())
}

pub fn creature_saddle_nodes(
    record: &Record,
    interner: &StringInterner,
) -> Result<Vec<String>, ConversionError> {
    Ok(source_rows(record, interner)?
        .into_iter()
        .filter(|row| row.data[5] == 5)
        .map(|row| row.node)
        .collect())
}

pub fn source_body_part_form_references(
    record: &Record,
    game: &str,
    plugin_name: &str,
    masters: &[String],
    interner: &StringInterner,
) -> Result<Vec<(String, crate::ids::FormKey)>, ConversionError> {
    if record.sig.as_str() != "BPTD" {
        return Ok(Vec::new());
    }
    let schema = AuthoringSchema::for_game(game)?;
    let layout = schema.struct_field_layout_versioned(
        "BPTD",
        "BPND",
        Some(if game == "skyrimse" { 44 } else { 15 }),
    );
    let mut output = Vec::new();
    for (index, field) in record
        .fields
        .iter()
        .enumerate()
        .filter(|(_, field)| field.sig.as_str() == "BPND")
    {
        let FieldValue::Bytes(bytes) = &field.value else {
            continue;
        };
        for member in layout
            .iter()
            .filter(|member| !member.formlink_targets.is_empty())
        {
            let bytes = bytes
                .get(member.offset..member.offset + 4)
                .ok_or(ConversionError::InvalidData("truncated BPND reference".into()))?;
            let raw = u32::from_le_bytes(bytes.try_into().unwrap());
            let local = raw & 0x00ff_ffff;
            if local == 0 {
                continue;
            }
            let owner_index = (raw >> 24) as usize;
            let owner = if owner_index == masters.len() {
                plugin_name
            } else {
                masters
                    .get(owner_index)
                    .map(String::as_str)
                    .ok_or(ConversionError::InvalidData("BPND reference has invalid source master index".into()))?
            };
            output.push((
                format!("BPND[{index}].{}", member.field_id),
                crate::ids::FormKey {
                    local,
                    plugin: interner.intern(owner),
                },
            ));
        }
    }
    Ok(output)
}

pub fn creature_body_part_replacement_models(
    records: &[&Record],
    interner: &StringInterner,
) -> Vec<String> {
    records
        .iter()
        .flat_map(|record| &record.fields)
        .filter(|field| field.sig.as_str() == "NAM1")
        .filter_map(|field| match &field.value {
            FieldValue::String(value) => interner
                .resolve(*value)
                .map(|value| value.trim().replace('\\', "/").to_ascii_lowercase()),
            _ => None,
        })
        .filter(|value| !value.is_empty())
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect()
}

/// The record signature a legacy `BPND` link field names (the first of its schema targets).
pub fn source_body_part_link_signature(game: &str, field_id: &str) -> Result<String, ConversionError> {
    AuthoringSchema::for_game(game)?
        .struct_field_layout_versioned("BPTD", "BPND", Some(15))
        .into_iter()
        .find(|field| field.field_id == field_id)
        .and_then(|field| field.formlink_targets.first().cloned())
        .ok_or_else(|| ConversionError::InvalidData(format!("{game} BPND field {field_id} names no record type")))
}

pub fn project_source_body_parts(
    record: &Record,
    game: &str,
    root_node: &str,
    segments: &[CreatureBodyPartSegment],
    interner: &StringInterner,
    mut reference: impl FnMut(usize, &str, u32) -> Result<CreatureTargetRecordReference, ConversionError>,
    mut model: impl FnMut(&str) -> Result<String, ConversionError>,
) -> Result<CreatureBodyPartProjection, ConversionError> {
    let source_schema = AuthoringSchema::for_game(game)?;
    let target_schema = AuthoringSchema::for_game("fo4")?;
    let source_layout = source_schema.struct_field_layout_versioned(
        "BPTD",
        "BPND",
        Some(if game == "skyrimse" { 44 } else { 15 }),
    );
    let target_layout = target_schema.struct_field_layout_versioned("BPTD", "BPND", Some(131));
    let offset = |name: &str| {
        target_layout
            .iter()
            .find(|field| field.field_id == name)
            .map(|field| field.offset)
            .ok_or_else(|| ConversionError::InvalidData(format!("FO4 BPND lacks {name}")))
    };
    let mut parts = Vec::new();
    for (index, row) in source_rows(record, interner)?.into_iter().enumerate() {
        if game == "skyrimse" && row.data[5] == 5 {
            continue;
        }
        let segment = segments
            .iter()
            .find(|segment| segment.node.eq_ignore_ascii_case(&row.node))
            .ok_or(ConversionError::InvalidData("BPTD node absent from family segment plan".into()))?;
        let mut target_data = relayout_struct_bytes(
            "BPTD",
            "BPND",
            row.data,
            &source_schema,
            Some(if game == "skyrimse" { 44 } else { 15 }),
            &StructRelayoutCtx {
                target_schema: &target_schema,
                target_form_version: 131,
                legacy_bptd_only: game != "skyrimse",
            },
        )
        .ok_or(ConversionError::InvalidData("source BPTD layout cannot be converted".into()))?;
        target_data[offset("flags")?] = row.data[4] & 0x49;
        if matches!(game, "fnv" | "fo3") && row.data[4] & 0x09 != 0 {
            // FO4's old segmented-limb path selects the authored 100/101 meatcap subsegments.
            target_data[offset("flags")?] |= 0x10;
        }
        if game == "skyrimse" {
            if row.data[5] > 4 {
                return Err(ConversionError::InvalidData(format!(
                    "Skyrim body-part type {} has no FO4 runtime equivalent",
                    row.data[5]
                )));
            }
            if row.data[7] != 0xff {
                return Err(ConversionError::InvalidData(format!(
                    "Skyrim body-part actor value {} has no verified FO4 mapping",
                    row.data[7]
                )));
            }
            target_data[offset("actor_value")?..offset("actor_value")? + 4].fill(0);
            target_data[offset("explodable_limb_replacement_scale")?
                ..offset("explodable_limb_replacement_scale")? + 4]
                .copy_from_slice(&row.data[80..84]);
        }
        target_data[offset("geometry_segment_index")?] = segment.index;
        let mut references = BTreeMap::new();
        for field in &source_layout {
            if field.formlink_targets.is_empty() {
                continue;
            }
            let raw =
                u32::from_le_bytes(row.data[field.offset..field.offset + 4].try_into().unwrap());
            if raw & 0x00ff_ffff != 0 {
                references.insert(
                    field.field_id.to_string(),
                    reference(index, field.field_id, raw)?,
                );
            }
        }
        if matches!(game, "fnv" | "fo3") && (25..=31).contains(&row.data[7]) {
            references.insert(
                "actor_value".to_string(),
                CreatureTargetRecordReference::new(
                    "AVIF",
                    TargetFormKey::new(0x36c + u32::from(row.data[7] - 25), "Fallout4.esm"),
                ),
            );
        }
        parts.push(CreatureSourceBodyPart {
            name: if row.name.is_empty() {
                row.node.clone()
            } else {
                row.name
            },
            node: row.node,
            vats_target: row.vats_target,
            gore_target: row.gore_target,
            limb_replacement: if row.limb_replacement.is_empty() {
                String::new()
            } else {
                model(&row.limb_replacement)?
            },
            geometry_segment_index: segment.index,
            target_data,
            references,
        });
    }
    Ok(CreatureBodyPartProjection::SourceParts {
        root_node: root_node.to_string(),
        parts,
    })
}

/// A Skyrim limb chain root and its FO4 part type (LeftArm1 6, RightArm1 8, LeftLeg1 10, RightLeg1 13).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkyrimLimb {
    pub node: String,
    pub part_type: u8,
}

/// Skyrim creature BPTDs carry only Head and Torso rows, so nothing can sever. The limb chains come from the skeleton:
/// the topmost upper-arm (`NPC L UpperArm`, dragon `NPC LUpArm1`, bear `NPC LArm1`) and thigh (`NPC L Thigh`, `NPC
/// LLegThigh`, bear `NPC LLeg1`) bone per side. `bones` are (name, parent name). A side/kind found twice is skipped.
pub fn skyrim_limb_roots(bones: &[(String, Option<String>)]) -> Vec<SkyrimLimb> {
    let classify = |name: &str| -> Option<(bool, u8)> {
        let mut side = None;
        let mut words = Vec::new();
        for word in name.split('[').next().unwrap_or(name).split(|c: char| c.is_whitespace() || c == '_').filter(|w| !w.is_empty()) {
            let mut chars = word.chars();
            let (first, second) = (chars.next(), chars.next());
            let lower = word.to_ascii_lowercase();
            match lower.as_str() {
                "l" | "left" => side = Some(true),
                "r" | "right" => side = Some(false),
                _ if matches!(first, Some('L' | 'R')) && second.is_some_and(|c| c.is_ascii_uppercase()) => {
                    side = Some(first == Some('L'));
                    words.push(lower[1..].to_string());
                }
                _ => words.push(lower),
            }
        }
        let text = words.join(" ");
        if ["twist", "jiggle", "collarbone", "clavicle", "nub"].iter().any(|skip| text.contains(skip)) {
            return None;
        }
        let left = side?;
        let arm = text.contains("upperarm") || text.contains("uparm") || words.iter().any(|w| w == "arm1" || w == "frontleg1");
        let leg = text.contains("thigh") || words.iter().any(|w| w == "leg1" || w == "backleg1");
        match (arm, leg, left) {
            (true, false, true) => Some((true, 6)),
            (true, false, false) => Some((false, 8)),
            (false, true, true) => Some((true, 10)),
            (false, true, false) => Some((false, 13)),
            _ => None,
        }
    };
    let parent = bones.iter().map(|(name, parent)| (name.to_ascii_lowercase(), parent.as_deref().map(str::to_ascii_lowercase))).collect::<BTreeMap<_, _>>();
    let mut found = BTreeMap::<u8, Vec<&str>>::new();
    for (name, _) in bones {
        let Some((_, part_type)) = classify(name) else { continue };
        let mut ancestor = parent.get(&name.to_ascii_lowercase()).cloned().flatten();
        let mut nested = false;
        while let Some(current) = ancestor {
            let original = bones.iter().find(|(bone, _)| bone.eq_ignore_ascii_case(&current)).map(|(bone, _)| bone.as_str()).unwrap_or(&current);
            nested |= classify(original).is_some_and(|(_, kind)| kind == part_type);
            ancestor = parent.get(&current).cloned().flatten();
        }
        if !nested {
            found.entry(part_type).or_default().push(name);
        }
    }
    found
        .into_iter()
        .filter_map(|(part_type, nodes)| match nodes.as_slice() {
            [node] => Some(SkyrimLimb { node: node.to_string(), part_type }),
            _ => None,
        })
        .collect()
}

/// Appends a segment per limb root (indices after the existing ones, 32 skipped), so the body is split by skin weight.
pub fn add_skyrim_limb_segments(segments: &mut Vec<CreatureBodyPartSegment>, limbs: &[SkyrimLimb]) {
    for limb in limbs {
        if segments.iter().any(|segment| segment.node.eq_ignore_ascii_case(&limb.node)) {
            continue;
        }
        let next = segments.iter().map(|segment| segment.index).max().map_or(0, |index| index + 1);
        segments.push(CreatureBodyPartSegment { node: limb.node.clone(), index: if next == 32 { 33 } else { next }, source_partition: None });
    }
}

/// FO4 dismemberment on a projected Skyrim BPTD: the head and a new row per limb become Severable + HitReaction +
/// Explodable + CutMeatCapSever (0x10 hides the segment and shows its caps instead of the cut path, which needs segment
/// cut offsets converted bodies lack), with FO4 SuperMutantBodyPartData-like chances, the FO4 condition actor values
/// and a red gore explosion. Limb rows copy the torso row's impact data sets.
pub fn add_skyrim_dismemberment(
    projection: &mut CreatureBodyPartProjection,
    limbs: &[SkyrimLimb],
    segments: &[CreatureBodyPartSegment],
) -> Result<(), ConversionError> {
    let CreatureBodyPartProjection::SourceParts { parts, .. } = projection else {
        return Ok(());
    };
    let schema = AuthoringSchema::for_game("fo4")?;
    let layout = schema.struct_field_layout_versioned("BPTD", "BPND", Some(131));
    let offset = |name: &str| {
        layout.iter().find(|field| field.field_id == name).map(|field| field.offset)
            .ok_or_else(|| ConversionError::InvalidData(format!("FO4 BPND lacks {name}")))
    };
    let fo4 = |signature: &str, local: u32| CreatureTargetRecordReference::new(signature, TargetFormKey::new(local, "Fallout4.esm"));
    let profile = |part: &mut CreatureSourceBodyPart, part_type: u8, health: u8, to_hit: u8, damage: f32| -> Result<(), ConversionError> {
        let data = &mut part.target_data;
        data[offset("flags")?] = SEVERABLE_LIMB_FLAGS;
        data[offset("part_type")?] = part_type;
        data[offset("health_percent")?] = health;
        data[offset("to_hit_chance")?] = to_hit;
        data[offset("explodable_explosion_chance")?] = 50;
        data[offset("damage_mult")?..offset("damage_mult")? + 4].copy_from_slice(&damage.to_le_bytes());
        let condition = match part_type {
            1 => 0x36C,
            6 => 0x36E,
            8 => 0x36F,
            10 => 0x370,
            _ => 0x371,
        };
        part.references.insert("actor_value".into(), fo4("AVIF", condition));
        part.references.insert("explodable_explosion".into(), fo4("EXPL", GORE_EXPLOSION_RED));
        Ok(())
    };
    let part_type_at = offset("part_type")?;
    let template = parts
        .iter()
        .find(|part| part.target_data[part_type_at] == 0)
        .or(parts.first())
        .cloned()
        .ok_or(ConversionError::InvalidData("Skyrim BPTD has no rows".into()))?;
    for part in parts.iter_mut().filter(|part| part.target_data[part_type_at] == 1) {
        profile(part, 1, 20, 30, 2.0)?;
    }
    for limb in limbs {
        let segment = segments
            .iter()
            .find(|segment| segment.node.eq_ignore_ascii_case(&limb.node))
            .ok_or_else(|| ConversionError::InvalidData(format!("limb {} has no body segment", limb.node)))?;
        let mut part = template.clone();
        part.name = match limb.part_type { 6 => "Left Arm", 8 => "Right Arm", 10 => "Left Leg", _ => "Right Leg" }.to_string();
        part.node = limb.node.clone();
        part.vats_target = limb.node.clone();
        part.gore_target = limb.node.clone();
        part.limb_replacement = String::new();
        part.geometry_segment_index = segment.index;
        part.target_data[offset("geometry_segment_index")?] = segment.index;
        let leg = limb.part_type >= 10;
        profile(&mut part, limb.part_type, if leg { 35 } else { 30 }, if leg { 50 } else { 45 }, 1.0)?;
        parts.push(part);
    }
    Ok(())
}

const SEVERABLE_LIMB_FLAGS: u8 = 0x01 | 0x02 | 0x08 | 0x10;
/// Fallout4.esm GoreHeadExplosionRed.
const GORE_EXPLOSION_RED: u32 = 0x05_4A73;

pub fn body_part_data_value(
    part: &CreatureSourceBodyPart,
    interner: &StringInterner,
) -> Result<FieldValue, ConversionError> {
    let schema = AuthoringSchema::for_game("fo4")?;
    let definition = schema
        .record_def("BPTD")
        .and_then(|record| record.subrecord_def("BPND"))
        .ok_or(ConversionError::Missing("FO4 BPND schema missing".into()))?;
    let layout = schema.struct_field_layout_versioned("BPTD", "BPND", Some(131));
    let mut fields = Vec::new();
    for item in layout {
        let bytes = part
            .target_data
            .get(item.offset..item.offset + item.width)
            .ok_or(ConversionError::InvalidData("FO4 body-part data truncated".into()))?;
        let value = if let Some(reference) = part.references.get(item.field_id) {
            FieldValue::FormKey(reference.form_key.intern(interner))
        } else if !item.formlink_targets.is_empty() {
            FieldValue::Uint(0)
        } else if definition
            .fields
            .iter()
            .any(|field| field.id == item.field_id && field.kind == "float32")
        {
            FieldValue::Float(f32::from_le_bytes(
                bytes.try_into().map_err(|_| ConversionError::InvalidData("bad float width".into()))?,
            ))
        } else {
            let mut wide = [0u8; 8];
            wide[..bytes.len()].copy_from_slice(bytes);
            FieldValue::Uint(u64::from_le_bytes(wide))
        };
        fields.push((interner.intern(item.field_id), value));
    }
    Ok(FieldValue::Struct(fields))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::{FormKey, SigCode, SubrecordSig};
    use crate::record::FieldEntry;

    fn fixture(interner: &StringInterner, game: &str) -> Record {
        let mut record = Record::new(
            SigCode(*b"BPTD"),
            FormKey {
                local: 0x800,
                plugin: interner.intern("Source.esm"),
            },
        );
        let mut data = vec![0; 84];
        data[0..4].copy_from_slice(&2.5f32.to_le_bytes());
        data[4] = 0x59;
        data[5] = if game == "skyrimse" { 1 } else { 3 };
        data[6] = 45;
        data[7] = if game == "skyrimse" { 255 } else { 27 };
        data[8] = 75;
        data[12..16].copy_from_slice(&0x1234u32.to_le_bytes());
        data[80..84].copy_from_slice(&1.75f32.to_le_bytes());
        for (sig, value) in [
            ("BPTN", FieldValue::String(interner.intern("Arm"))),
            ("BPNN", FieldValue::String(interner.intern("ArmUpper"))),
            ("BPNT", FieldValue::String(interner.intern("ArmLower"))),
            ("BPND", FieldValue::Bytes(data.into())),
            ("NAM1", FieldValue::String(interner.intern("Gore\\arm.nif"))),
            ("NAM4", FieldValue::String(interner.intern("ArmLower"))),
        ] {
            record.fields.push(FieldEntry {
                sig: SubrecordSig::from_str(sig).unwrap(),
                value,
            });
        }
        record
    }

    #[test]
    fn source_limb_damage_vats_conditions_and_gore_close_over_segments() {
        for game in ["fnv", "fo3", "skyrimse"] {
            let interner = StringInterner::new();
            let source = fixture(&interner, game);
            let plan = creature_body_part_segments(&[&source], game, &interner).unwrap();
            let projected = project_source_body_parts(
                &source,
                game,
                "Root",
                &plan,
                &interner,
                |row, field, raw| {
                    assert_eq!((row, field, raw), (0, "explodable_debris", 0x1234));
                    Ok(CreatureTargetRecordReference::new(
                        "DEBR",
                        TargetFormKey::new(0x900, "Target.esm"),
                    ))
                },
                |path| Ok(format!("Actors\\Converted\\{path}")),
            )
            .unwrap();
            let CreatureBodyPartProjection::SourceParts { parts, .. } = projected else {
                panic!("source parts")
            };
            assert_eq!(parts.len(), 1);
            let part = &parts[0];
            assert_eq!(part.vats_target, "ArmLower");
            assert_eq!(part.geometry_segment_index, plan[0].index);
            assert_eq!(part.limb_replacement, "Actors\\Converted\\Gore\\arm.nif");
            let FieldValue::Struct(values) = body_part_data_value(part, &interner).unwrap() else {
                panic!("BPND")
            };
            let values = values
                .into_iter()
                .map(|(key, value)| (interner.resolve(key).unwrap().to_string(), value))
                .collect::<BTreeMap<_, _>>();
            assert_eq!(values["damage_mult"], FieldValue::Float(2.5));
            assert_eq!(values["health_percent"], FieldValue::Uint(45));
            assert_eq!(values["to_hit_chance"], FieldValue::Uint(75));
            assert_eq!(
                values["flags"],
                FieldValue::Uint(if game == "skyrimse" { 0x49 } else { 0x59 })
            );
            assert_eq!(
                values["explodable_limb_replacement_scale"],
                FieldValue::Float(1.75)
            );
            assert_eq!(
                values["part_type"],
                FieldValue::Uint(if game == "skyrimse" { 1 } else { 6 })
            );
            assert_eq!(
                values["explodable_debris"],
                FieldValue::FormKey(FormKey {
                    local: 0x900,
                    plugin: interner.intern("Target.esm")
                })
            );
            assert_eq!(
                values["actor_value"],
                if game == "skyrimse" {
                    FieldValue::Uint(0)
                } else {
                    FieldValue::FormKey(FormKey {
                        local: 0x36e,
                        plugin: interner.intern("Fallout4.esm"),
                    })
                }
            );
        }
    }

    #[test]
    fn tumbleweed_torso_retains_absolute_explosion_and_source_payload() {
        let interner = StringInterner::new();
        let mut source = fixture(&interner, "fnv");
        source.form_key = FormKey {
            local: 0x163cf3,
            plugin: interner.intern("FalloutNV.esm"),
        };
        source
            .fields
            .retain(|field| matches!(field.sig.as_str(), "BPNN" | "BPND"));
        source.fields[0].value = FieldValue::String(interner.intern("Bip01 Root"));
        source.fields[1].value = FieldValue::Bytes(hex::decode(
            "0000803F4800051A6464000000000000BA820100000000000000803F0000000000000000000000000000803F0000000000000000000000000000000000000000000000000000000000000000000000000000803F"
        ).unwrap().into());
        let plan = creature_body_part_segments(&[&source], "fnv", &interner).unwrap();
        let projection = project_source_body_parts(
            &source,
            "fnv",
            "Bip01 Root",
            &plan,
            &interner,
            |row, field, raw| {
                assert_eq!((row, field, raw), (0, "explodable_explosion", 0x182ba));
                Ok(CreatureTargetRecordReference::new(
                    "EXPL",
                    TargetFormKey::new(0x900, "Target.esm"),
                ))
            },
            |_| panic!("Tumbleweed has no replacement model"),
        )
        .unwrap();
        let CreatureBodyPartProjection::SourceParts { parts, .. } = projection else {
            panic!("source parts")
        };
        let FieldValue::Struct(values) = body_part_data_value(&parts[0], &interner).unwrap() else {
            panic!("BPND")
        };
        let values = values
            .into_iter()
            .map(|(key, value)| (interner.resolve(key).unwrap().to_string(), value))
            .collect::<BTreeMap<_, _>>();
        assert_eq!(values["part_type"], FieldValue::Uint(0));
        assert_eq!(values["flags"], FieldValue::Uint(0x58));
        assert_eq!(values["explodable_explosion_chance"], FieldValue::Uint(100));
        assert_eq!(
            values["actor_value"],
            FieldValue::FormKey(FormKey {
                local: 0x36d,
                plugin: interner.intern("Fallout4.esm")
            })
        );
        assert_eq!(
            parts[0].references["explodable_explosion"].form_key,
            TargetFormKey::new(0x900, "Target.esm")
        );
    }

    #[test]
    #[ignore = "requires installed source game plugins and a B21_CREATURE_BODY_PART_PLUGINS JSON manifest"]
    fn real_source_body_part_corpus() {
        use esp_authoring_core::plugin_runtime::{
            plugin_handle_close_native, plugin_handle_load_lazy_records_no_py,
        };
        let manifest_path =
            std::path::PathBuf::from(std::env::var("B21_CREATURE_BODY_PART_PLUGINS").unwrap());
        let entries: Vec<serde_json::Value> =
            serde_json::from_slice(&source_vfs::read(&manifest_path).unwrap()).unwrap();
        let mut report = Vec::new();
        for entry in entries {
            let game = entry["game"].as_str().unwrap();
            let path = entry["path"].as_str().unwrap();
            let handle =
                plugin_handle_load_lazy_records_no_py(path, game, None, &[*b"BPTD"]).unwrap();
            let keys = {
                let mut session = conversion_native::session::open_session(handle, None).unwrap();
                session
                    .handle_raw_scan(handle)
                    .unwrap()
                    .form_keys_of_signature("BPTD")
            };
            let interner = StringInterner::new();
            let schema = AuthoringSchema::for_game(game).unwrap();
            for key in keys {
                let source =
                    conversion_native::source_read::read_record(handle, &key, &schema, &interner).unwrap();
                let result =
                    creature_body_part_segments(&[&source], game, &interner).and_then(|plan| {
                        project_source_body_parts(
                            &source,
                            game,
                            "Root",
                            &plan,
                            &interner,
                            |_, field, raw| {
                                Ok(CreatureTargetRecordReference::new(
                                    if field.ends_with("debris") {
                                        "DEBR"
                                    } else if field.ends_with("explosion") {
                                        "EXPL"
                                    } else {
                                        "IPDS"
                                    },
                                    TargetFormKey::new(raw & 0x00ff_ffff, "Target.esm"),
                                ))
                            },
                            |path| Ok(path.to_string()),
                        )
                        .map(|projection| (projection, plan))
                    });
                let skeleton = source
                    .fields
                    .iter()
                    .find(|field| field.sig.as_str() == "MODL")
                    .and_then(|field| match &field.value {
                        FieldValue::String(value) => {
                            interner.resolve(*value).map(|value| value.to_string())
                        }
                        _ => None,
                    });
                match result {
                    Ok((CreatureBodyPartProjection::SourceParts{parts,..},plan)) => {
                        for part in &parts { body_part_data_value(part,&interner).unwrap(); }
                        report.push(serde_json::json!({"game":game,"source":key,"skeleton":skeleton,"parts":parts,"segments":plan}));
                    }
                    Ok(_) => panic!("source parts expected"),
                    Err(error) => report.push(serde_json::json!({"game":game,"source":key,"skeleton":skeleton,"error":error})),
                }
            }
            assert!(plugin_handle_close_native(handle));
        }
        let output = manifest_path.with_file_name("creature_body_part_audit.json");
        std::fs::write(&output, serde_json::to_vec_pretty(&report).unwrap()).unwrap();
        println!(
            "body-part source records={}, projected={}, report={}",
            report.len(),
            report
                .iter()
                .filter(|row| row.get("error").is_none())
                .count(),
            output.display()
        );
        assert!(!report.is_empty());
        let failures = report
            .iter()
            .filter(|row| row.get("error").is_some())
            .collect::<Vec<_>>();
        assert!(
            failures.is_empty(),
            "{}",
            serde_json::to_string_pretty(&failures).unwrap()
        );
    }

    #[test]
    fn body_part_references_resolve_master_slots_without_local_id_aliases() {
        let interner = StringInterner::new();
        let mut source = fixture(&interner, "skyrimse");
        let FieldValue::Bytes(data) = &mut source.fields[3].value else {
            panic!("BPND");
        };
        let mut bytes = data.to_vec();
        bytes[12..16].copy_from_slice(&0x00001234u32.to_le_bytes());
        bytes[16..20].copy_from_slice(&0x01001234u32.to_le_bytes());
        *data = bytes.into();
        let masters = ["Skyrim.esm".to_string()];
        let refs = source_body_part_form_references(
            &source,
            "skyrimse",
            "Dawnguard.esm",
            &masters,
            &interner,
        )
        .unwrap();
        assert_eq!(refs.len(), 2);
        assert_eq!(
            refs[0],
            (
                "BPND[3].explodable_debris".to_string(),
                FormKey {
                    local: 0x1234,
                    plugin: interner.intern("Skyrim.esm")
                }
            )
        );
        assert_eq!(
            refs[1],
            (
                "BPND[3].explodable_explosion".to_string(),
                FormKey {
                    local: 0x1234,
                    plugin: interner.intern("Dawnguard.esm")
                }
            )
        );
        assert!(
            source_body_part_form_references(&source, "skyrimse", "Skyrim.esm", &[], &interner)
                .unwrap_err()
                .to_string().contains("master index")
        );
    }

    fn chain(names: &[&str]) -> Vec<(String, Option<String>)> {
        names.iter().enumerate().map(|(index, name)| (name.to_string(), index.checked_sub(1).map(|parent| names[parent].to_string()))).collect()
    }

    #[test]
    fn skyrim_limb_roots_from_troll_dragon_and_bear_skeletons() {
        let mut troll = chain(&["NPC Root [Root]", "NPC Spine2 [Spn2]", "NPC L Clavicle [LClv]", "NPC L UpperArm [LUar]", "NPC L UpperarmTwist1 [LUt1]"]);
        troll.extend(chain(&["NPC Spine2 [Spn2]", "NPC R UpperArm [RUar]", "NPC R Forearm [RLar]"]).into_iter().skip(1));
        troll.extend(chain(&["NPC Root [Root]", "NPC L Thigh [LThg]", "NPC L Calf [LClf]"]).into_iter().skip(1));
        troll.extend(chain(&["NPC Root [Root]", "NPC R Thigh [RThg]"]).into_iter().skip(1));
        let roots = |bones: &[(String, Option<String>)]| skyrim_limb_roots(bones).into_iter().map(|limb| (limb.node, limb.part_type)).collect::<Vec<_>>();
        assert_eq!(roots(&troll), [
            ("NPC L UpperArm [LUar]".to_string(), 6),
            ("NPC R UpperArm [RUar]".to_string(), 8),
            ("NPC L Thigh [LThg]".to_string(), 10),
            ("NPC R Thigh [RThg]".to_string(), 13),
        ]);
        let dragon = chain(&["NPC COM", "NPC LCollarbone", "NPC LUpArm1", "NPC LUpArm2", "NPC LForearm1"]);
        assert_eq!(roots(&dragon), [("NPC LUpArm1".to_string(), 6)]);
        let mut bear = chain(&["NPC Pelvis", "NPC RLeg1", "NPC RLeg2", "NPC RThighJiggle"]);
        bear.extend(chain(&["NPC Pelvis", "NPC LArmCollarbone", "NPC LArm1", "NPC LArm1 UpperArmTwist1"]).into_iter().skip(1));
        assert_eq!(roots(&bear), [("NPC LArm1".to_string(), 6), ("NPC RLeg1".to_string(), 13)]);
        let mut wolf = chain(&["Canine_Pelvis", "Canine_LBackLeg1", "Canine_LBackLeg2"]);
        wolf.extend(chain(&["Canine_Pelvis", "Canine_RFrontLegShoulderblade", "Canine_RFrontLeg1"]).into_iter().skip(1));
        assert_eq!(roots(&wolf), [("Canine_RFrontLeg1".to_string(), 8), ("Canine_LBackLeg1".to_string(), 10)]);
    }

    #[test]
    fn skyrim_dismemberment_makes_head_and_limbs_severable_on_their_segments() {
        let interner = StringInterner::new();
        let mut source = fixture(&interner, "skyrimse");
        let FieldValue::Bytes(data) = &mut source.fields[3].value else { panic!("BPND") };
        let mut bytes = data.to_vec();
        bytes[4] = 0;
        bytes[5] = 1;
        bytes[12..16].fill(0);
        *data = bytes.into();
        let mut plan = creature_body_part_segments(&[&source], "skyrimse", &interner).unwrap();
        let limbs = [SkyrimLimb { node: "NPC L Thigh".into(), part_type: 10 }];
        add_skyrim_limb_segments(&mut plan, &limbs);
        assert_eq!(plan.iter().map(|segment| segment.index).collect::<Vec<_>>(), [0, 1]);
        let mut projection = project_source_body_parts(&source, "skyrimse", "Root", &plan, &interner,
            |_, _, _| panic!("no references"), |path| Ok(path.to_string())).unwrap();
        add_skyrim_dismemberment(&mut projection, &limbs, &plan).unwrap();
        let CreatureBodyPartProjection::SourceParts { parts, .. } = projection else { panic!("source parts") };
        assert_eq!(parts.len(), 2);
        let value = |part: &CreatureSourceBodyPart, name: &str| {
            let FieldValue::Struct(values) = body_part_data_value(part, &interner).unwrap() else { panic!("BPND") };
            values.into_iter().find(|(key, _)| interner.resolve(*key) == Some(name)).unwrap().1
        };
        for part in &parts {
            assert_eq!(value(part, "flags"), FieldValue::Uint(0x1B), "{}", part.node);
            assert_eq!(part.references["explodable_explosion"].form_key, TargetFormKey::new(0x05_4A73, "Fallout4.esm"));
        }
        assert_eq!((value(&parts[1], "part_type"), value(&parts[1], "geometry_segment_index")), (FieldValue::Uint(10), FieldValue::Uint(1)));
        assert_eq!(parts[1].references["actor_value"].form_key, TargetFormKey::new(0x370, "Fallout4.esm"));
    }

    #[test]
    fn skyrim_saddle_attachment_is_not_emitted_as_fo4_head_two() {
        let interner = StringInterner::new();
        let mut source = fixture(&interner, "skyrimse");
        let FieldValue::Bytes(data) = &mut source.fields[3].value else {
            panic!("BPND");
        };
        let mut bytes = data.to_vec();
        bytes[5] = 5;
        *data = bytes.into();
        assert_eq!(
            creature_saddle_nodes(&source, &interner).unwrap(),
            ["ArmUpper"]
        );
        let plan = creature_body_part_segments(&[&source], "skyrimse", &interner).unwrap();
        assert!(plan.is_empty());
        let projection = project_source_body_parts(
            &source,
            "skyrimse",
            "Root",
            &plan,
            &interner,
            |_, _, _| panic!("saddle has no combat dependencies"),
            |_| panic!("saddle has no replacement mesh"),
        )
        .unwrap();
        assert!(
            matches!(projection, CreatureBodyPartProjection::SourceParts { parts, .. } if parts.is_empty())
        );
    }
}
