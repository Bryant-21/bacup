use conv_core::error::ConversionError;
use std::collections::{HashMap, HashSet};

use conv_legacy_model::ids::FormKey;
use conv_legacy_model::record::{FieldValue, Record};
use conv_legacy_model::sym::StringInterner;

use super::creature_candidate_adapter::{embedded_form_ids, resolve_embedded_form_id};
use super::raw::RawRecord;

#[cfg(test)]
pub(crate) fn actor_flags(record: &Record, interner: &StringInterner) -> Result<u32, ConversionError> {
    config_word(record, "flags", 0, 4, interner)
}

pub(crate) fn template_flags(record: &Record, interner: &StringInterner) -> Result<u16, ConversionError> {
    Ok(config_word(record, "templateflags", 18, 2, interner)? as u16)
}

#[cfg(test)]
pub(crate) fn bleedout_override(record: &Record, interner: &StringInterner) -> Result<u16, ConversionError> {
    Ok(config_word(record, "bleedoutoverride", 22, 2, interner)? as u16)
}

fn config_word(
    record: &Record,
    name: &str,
    offset: usize,
    width: usize,
    interner: &StringInterner,
) -> Result<u32, ConversionError> {
    let data = record
        .fields
        .iter()
        .find(|field| field.sig.0 == *b"ACBS")
        .ok_or(ConversionError::InvalidData("source NPC has no ACBS".into()))?;
    match &data.value {
        FieldValue::Bytes(bytes) if bytes.len() == 24 => {
            let mut word = [0; 4];
            word[..width].copy_from_slice(&bytes[offset..offset + width]);
            Ok(u32::from_le_bytes(word))
        }
        FieldValue::Struct(fields) => fields
            .iter()
            .find_map(|(key, value)| {
                let canonical = interner
                    .resolve(*key)?
                    .chars()
                    .filter(char::is_ascii_alphanumeric)
                    .flat_map(char::to_lowercase)
                    .collect::<String>();
                if canonical != name {
                    return None;
                }
                match value {
                    FieldValue::Uint(value) => u32::try_from(*value).ok(),
                    FieldValue::Int(value) => u32::try_from(*value).ok(),
                    _ => None,
                }
            })
            .ok_or_else(|| ConversionError::InvalidData(format!("source NPC ACBS has no numeric {name}"))),
        _ => Err(ConversionError::Unsupported("source NPC ACBS has an unsupported layout".into())),
    }
}

pub(crate) fn owners<'a>(
    record: &'a Record,
    category: u16,
    records: &HashMap<FormKey, &'a Record>,
    interner: &StringInterner,
) -> Result<Vec<&'a Record>, ConversionError> {
    fn visit<'a>(
        record: &'a Record,
        category: u16,
        records: &HashMap<FormKey, &'a Record>,
        interner: &StringInterner,
        path: &mut HashSet<FormKey>,
        output: &mut Vec<&'a Record>,
    ) -> Result<(), ConversionError> {
        if !path.insert(record.form_key) {
            return Err(ConversionError::InvalidData(format!(
                "NPC template cycle at {}",
                record.form_key.format(interner)
            )));
        }
        let mut targets = Vec::new();
        match &record.sig.0 {
            b"NPC_" if template_flags(record, interner)? & category == 0 => output.push(record),
            b"NPC_" => {
                let target = record
                    .fields
                    .iter()
                    .find(|field| field.sig.0 == *b"TPLT")
                    .and_then(|field| first_key(&field.value))
                    .ok_or(ConversionError::InvalidData("NPC inherits a template category without TPLT".into()))?;
                targets.push(target);
            }
            b"LVLN" => {
                for field in record.fields.iter().filter(|field| field.sig.0 == *b"LVLO") {
                    let previous_count = targets.len();
                    collect_keys(&field.value, &mut targets);
                    if targets.len() == previous_count {
                        for raw in embedded_form_ids(&field.value, 4, 12) {
                            targets.push(
                                resolve_embedded_form_id(record.form_key, raw, records)
                                    .ok_or_else(|| {
                                        ConversionError::InvalidData(format!("unresolved LVLN template entry {raw:08X}"))
                                    })?,
                            );
                        }
                    }
                }
                if targets.is_empty() {
                    return Err(ConversionError::InvalidData("LVLN template has no NPC entries".into()));
                }
            }
            _ => {
                return Err(ConversionError::InvalidData(format!(
                    "invalid NPC template target {}",
                    record.sig.as_str()
                )));
            }
        }
        for target in targets {
            let child = records
                .get(&target)
                .copied()
                .ok_or_else(|| ConversionError::Missing(format!("missing NPC template {}", target.format(interner))))?;
            visit(child, category, records, interner, path, output)?;
        }
        path.remove(&record.form_key);
        Ok(())
    }
    let mut output = Vec::new();
    visit(
        record,
        category,
        records,
        interner,
        &mut HashSet::new(),
        &mut output,
    )?;
    output.sort_by_key(|record| record.form_key.format(interner));
    output.dedup_by_key(|record| record.form_key);
    Ok(output)
}

/// The actor flags a creature-path NPC takes from its Skyrim source: all FO4 shares, less Female, Opposite Gender Anims and PC Level Mult.
pub(crate) const RESTORED_ACTOR_FLAGS: u32 =
    conv_rules_skyrim::translate::items::SKYRIM_ACTOR_FLAGS_SHARED_WITH_FO4 & !(0x1 | 0x80 | 0x8_0000);
pub(crate) const BLEEDOUT_OVERRIDE: u32 = 0x4_0000;

/// Skyrim ACBS (24 bytes): actor flags at 0.
pub(crate) fn raw_actor_flags(record: &RawRecord) -> Result<u32, ConversionError> {
    raw_config_word(record, 0, 4)
}

/// Skyrim ACBS (24 bytes): bleedout override at 22.
pub(crate) fn raw_bleedout_override(record: &RawRecord) -> Result<u16, ConversionError> {
    Ok(raw_config_word(record, 22, 2)? as u16)
}

/// Skyrim ACBS (24 bytes): template flags at 18. Flags on an NPC without a TPLT inherit nothing, so they read as 0.
pub(crate) fn raw_template_flags(record: &RawRecord) -> Result<u16, ConversionError> {
    let flags = raw_config_word(record, 18, 2)? as u16;
    Ok(if record.form_of(b"TPLT").is_some_and(|key| key.local != 0) { flags } else { 0 })
}

fn raw_config_word(record: &RawRecord, offset: usize, width: usize) -> Result<u32, ConversionError> {
    let data = record.first(b"ACBS").ok_or(ConversionError::InvalidData("source NPC has no ACBS".into()))?;
    if data.len() != 24 {
        return Err(ConversionError::Unsupported("source NPC ACBS has an unsupported layout".into()));
    }
    let mut word = [0; 4];
    word[..width].copy_from_slice(&data[offset..offset + width]);
    Ok(u32::from_le_bytes(word))
}

/// [`owners`] on raw records: the NPCs that own `category` through TPLT and LVLN (LVLO at 4) templates, sorted by FormKey text.
pub(crate) fn raw_owners<'a>(
    record: &'a RawRecord,
    category: u16,
    records: &'a HashMap<FormKey, RawRecord>,
    interner: &StringInterner,
) -> Result<Vec<&'a RawRecord>, ConversionError> {
    fn visit<'a>(
        record: &'a RawRecord,
        category: u16,
        records: &'a HashMap<FormKey, RawRecord>,
        interner: &StringInterner,
        path: &mut HashSet<FormKey>,
        output: &mut Vec<&'a RawRecord>,
    ) -> Result<(), ConversionError> {
        if !path.insert(record.key) {
            return Err(ConversionError::InvalidData(format!("NPC template cycle at {}", record.key.format(interner))));
        }
        let mut targets = Vec::new();
        match &record.sig {
            b"NPC_" if raw_template_flags(record)? & category == 0 => output.push(record),
            b"NPC_" => targets.push(
                record
                    .form_of(b"TPLT")
                    .filter(|key| key.local != 0)
                    .ok_or(ConversionError::InvalidData("NPC inherits a template category without TPLT".into()))?,
            ),
            b"LVLN" => {
                for data in record.all(b"LVLO") {
                    let raw = super::raw::u32_at(data, 4).unwrap_or(0);
                    if raw == 0 {
                        continue;
                    }
                    targets.push(
                        record
                            .form(raw)
                            .filter(|key| key.local != 0)
                            .ok_or_else(|| ConversionError::InvalidData(format!("unresolved LVLN template entry {raw:08X}")))?,
                    );
                }
                if targets.is_empty() {
                    return Err(ConversionError::InvalidData("LVLN template has no NPC entries".into()));
                }
            }
            sig => {
                return Err(ConversionError::InvalidData(format!(
                    "invalid NPC template target {}",
                    String::from_utf8_lossy(sig)
                )));
            }
        }
        for target in targets {
            let child = records
                .get(&target)
                .ok_or_else(|| ConversionError::Missing(format!("missing NPC template {}", target.format(interner))))?;
            visit(child, category, records, interner, path, output)?;
        }
        path.remove(&record.key);
        Ok(())
    }
    let mut output = Vec::new();
    visit(record, category, records, interner, &mut HashSet::new(), &mut output)?;
    output.sort_by_key(|record| record.key.format(interner));
    output.dedup_by_key(|record| record.key);
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_legacy_model::ids::{SigCode, SubrecordSig};
    use conv_legacy_model::record::FieldEntry;

    fn npc(interner: &StringInterner, local: u32, flags: u16, template: Option<FormKey>) -> Record {
        let mut record = Record::new(
            SigCode(*b"NPC_"),
            FormKey {
                local,
                plugin: interner.intern("Skyrim.esm"),
            },
        );
        let mut config = vec![0; 24];
        config[18..20].copy_from_slice(&flags.to_le_bytes());
        record.fields.push(FieldEntry {
            sig: SubrecordSig(*b"ACBS"),
            value: FieldValue::Bytes(config.into_iter().collect()),
        });
        if let Some(template) = template {
            record.fields.push(FieldEntry {
                sig: SubrecordSig(*b"TPLT"),
                value: FieldValue::FormKey(template),
            });
        }
        record
    }

    #[test]
    fn leveled_templates_keep_distinct_category_owners_and_reject_cycles() {
        let interner = StringInterner::new();
        let first = npc(&interner, 0x800, 0, None);
        let second = npc(&interner, 0x801, 0x2, Some(first.form_key));
        let mut list = Record::new(
            SigCode(*b"LVLN"),
            FormKey {
                local: 0x900,
                plugin: first.form_key.plugin,
            },
        );
        for key in [first.form_key, second.form_key] {
            let mut bytes = vec![0; 12];
            bytes[4..8].copy_from_slice(&key.local.to_le_bytes());
            list.fields.push(FieldEntry {
                sig: SubrecordSig(*b"LVLO"),
                value: FieldValue::Bytes(bytes.into_iter().collect()),
            });
        }
        let child = npc(&interner, 0x802, 0xA, Some(list.form_key));
        let records = [&first, &second, &list, &child]
            .into_iter()
            .map(|record| (record.form_key, record))
            .collect();
        assert_eq!(
            owners(&child, 0x8, &records, &interner)
                .unwrap()
                .iter()
                .map(|record| record.form_key)
                .collect::<Vec<_>>(),
            [first.form_key, second.form_key]
        );
        assert_eq!(
            owners(&child, 0x2, &records, &interner)
                .unwrap()
                .iter()
                .map(|record| record.form_key)
                .collect::<Vec<_>>(),
            [first.form_key]
        );
        assert_eq!(
            owners(&child, 0x100, &records, &interner).unwrap()[0].form_key,
            child.form_key
        );
        let cycle = npc(&interner, first.form_key.local, 0x8, Some(child.form_key));
        let records = [&cycle, &second, &list, &child]
            .into_iter()
            .map(|record| (record.form_key, record))
            .collect();
        assert!(
            owners(&child, 0x8, &records, &interner)
                .unwrap_err()
                .to_string().contains("cycle")
        );
    }

    #[test]
    fn raw_template_flags_without_a_template_inherit_nothing() {
        let interner = StringInterner::new();
        let skyrim = interner.intern("Skyrim.esm");
        let key = |local| FormKey { local, plugin: skyrim };
        let mut config = vec![0; 24];
        config[18..20].copy_from_slice(&0xC6Au16.to_le_bytes());
        let orphan = RawRecord::new(b"NPC_", key(0x14BFC), vec![(b"ACBS", config.clone())], &[skyrim]);
        assert_eq!(raw_template_flags(&orphan).unwrap(), 0);
        let records = HashMap::from([(orphan.key, orphan.clone())]);
        assert_eq!(raw_owners(&orphan, 0x2, &records, &interner).unwrap().len(), 1);
        let templated = RawRecord::new(
            b"NPC_",
            key(0x801),
            vec![(b"ACBS", config), (b"TPLT", 0x14BFCu32.to_le_bytes().to_vec())],
            &[skyrim],
        );
        assert_eq!(raw_template_flags(&templated).unwrap(), 0xC6A);
    }
}

pub(crate) fn first_key(value: &FieldValue) -> Option<FormKey> {
    match value {
        FieldValue::FormKey(key) if key.local != 0 => Some(*key),
        FieldValue::List(values) => values.iter().find_map(first_key),
        FieldValue::Struct(fields) => fields.iter().find_map(|(_, value)| first_key(value)),
        _ => None,
    }
}

fn collect_keys(value: &FieldValue, output: &mut Vec<FormKey>) {
    match value {
        FieldValue::FormKey(key) if key.local != 0 => output.push(*key),
        FieldValue::List(values) => values.iter().for_each(|value| collect_keys(value, output)),
        FieldValue::Struct(fields) => fields
            .iter()
            .for_each(|(_, value)| collect_keys(value, output)),
        _ => {}
    }
}
