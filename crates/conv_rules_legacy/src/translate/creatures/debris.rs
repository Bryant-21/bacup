use conv_core::error::ConversionError;
use std::collections::BTreeSet;

use conv_legacy_model::record::{FieldValue, Record};
use conv_legacy_model::sym::StringInterner;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LegacyDebrisModelRow {
    pub percentage: u8,
    pub source_model_filename: String,
    pub target_model_filename: String,
    pub has_collision: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LegacyDebrisSupport {
    pub reason_codes: Vec<String>,
}

impl LegacyDebrisSupport {
    pub fn is_ready(&self) -> bool {
        self.reason_codes.is_empty()
    }
}

pub fn classify_legacy_debris(record: &Record) -> LegacyDebrisSupport {
    let mut reasons = BTreeSet::new();
    if record.sig.as_str() != "DEBR" {
        reasons.insert("legacy_debris_wrong_signature".to_string());
    }

    let mut editor_ids = 0usize;
    let mut data_rows = 0usize;
    let mut model_info_rows = 0usize;
    for field in &record.fields {
        match field.sig.as_str() {
            "EDID" if matches!(field.value, FieldValue::String(_)) => editor_ids += 1,
            "DATA" => {
                data_rows += 1;
                match &field.value {
                    FieldValue::Bytes(bytes) if decode_legacy_debris_data(bytes).is_some() => {}
                    _ => {
                        reasons.insert("legacy_debris_data_shape_unverified".to_string());
                    }
                }
            }
            "MODT" if matches!(field.value, FieldValue::Bytes(_)) => model_info_rows += 1,
            "EDID" | "MODT" => {
                reasons.insert("legacy_debris_subrecord_shape_unverified".to_string());
            }
            _ => {
                reasons.insert("legacy_debris_subrecord_unverified".to_string());
            }
        }
    }

    if editor_ids != 1 || data_rows == 0 || model_info_rows > data_rows {
        reasons.insert("legacy_debris_row_multiplicity_unverified".to_string());
    }

    LegacyDebrisSupport {
        reason_codes: reasons.into_iter().collect(),
    }
}

pub fn lower_legacy_debris(
    record: &mut Record,
    source_game: &str,
    interner: &StringInterner,
) -> Result<bool, ConversionError> {
    if record.sig.as_str() != "DEBR" {
        return Ok(false);
    }
    let namespace = legacy_debris_runtime_namespace(source_game, record, interner)?;
    for field in &mut record.fields {
        if field.sig.as_str() != "DATA" {
            continue;
        }
        let FieldValue::Bytes(bytes) = &field.value else {
            continue;
        };
        let Some((percentage, source_model_filename, has_collision)) =
            decode_legacy_debris_data(bytes)
        else {
            continue;
        };
        let target_model_filename =
            legacy_debris_target_model_filename(&namespace, source_model_filename);
        field.value = FieldValue::Bytes(
            [percentage]
                .into_iter()
                .chain(target_model_filename.bytes())
                .chain([0, u8::from(has_collision)])
                .collect::<Vec<_>>()
                .into(),
        );
    }
    record.fields.retain(|field| field.sig.as_str() != "MODT");
    Ok(true)
}

pub fn legacy_debris_model_rows(
    record: &Record,
    source_game: &str,
    interner: &StringInterner,
) -> Result<Vec<LegacyDebrisModelRow>, ConversionError> {
    if record.sig.as_str() != "DEBR" {
        return Ok(Vec::new());
    }
    let namespace = legacy_debris_runtime_namespace(source_game, record, interner)?;
    Ok(record
        .fields
        .iter()
        .filter(|field| field.sig.as_str() == "DATA")
        .filter_map(|field| match &field.value {
            FieldValue::Bytes(bytes) => decode_legacy_debris_data(bytes).map(
                |(percentage, source_model_filename, has_collision)| LegacyDebrisModelRow {
                    percentage,
                    source_model_filename: source_model_filename.to_string(),
                    target_model_filename: legacy_debris_target_model_filename(
                        &namespace,
                        source_model_filename,
                    ),
                    has_collision,
                },
            ),
            _ => None,
        })
        .collect())
}

fn legacy_debris_runtime_namespace(
    source_game: &str,
    record: &Record,
    interner: &StringInterner,
) -> Result<String, ConversionError> {
    let source_game = source_game.trim().to_ascii_lowercase();
    if !matches!(source_game.as_str(), "fnv" | "fo3") {
        return Err(ConversionError::Unsupported(format!(
            "unsupported legacy debris source game {source_game:?}"
        )));
    }
    let plugin = interner
        .resolve(record.form_key.plugin)
        .ok_or_else(|| ConversionError::InvalidData("legacy debris source plugin is unresolved".to_string()))?;
    let identity = format!(
        "{source_game}|{}|{:06x}",
        plugin.to_ascii_lowercase(),
        record.form_key.local
    );
    Ok(format!(
        "b21_fnvfo3_debr_{}",
        &blake3::hash(identity.as_bytes()).to_hex().as_str()[..16]
    ))
}

fn legacy_debris_target_model_filename(namespace: &str, source_model_filename: &str) -> String {
    format!(
        "{namespace}\\{}",
        source_model_filename.trim().replace('/', "\\")
    )
}

fn decode_legacy_debris_data(bytes: &[u8]) -> Option<(u8, &str, bool)> {
    if bytes.len() < 3 || bytes[0] > 100 {
        return None;
    }
    let terminator = bytes[1..].iter().position(|byte| *byte == 0)? + 1;
    if terminator + 2 != bytes.len() || !matches!(bytes[terminator + 1], 0 | 1) {
        return None;
    }
    let path = std::str::from_utf8(&bytes[1..terminator]).ok()?;
    let normalized = path.replace('/', "\\");
    if path.is_empty()
        || path.contains(':')
        || normalized.starts_with('\\')
        || !normalized.to_ascii_lowercase().ends_with(".nif")
    {
        return None;
    }
    Some((bytes[0], path, bytes[terminator + 1] != 0))
}
