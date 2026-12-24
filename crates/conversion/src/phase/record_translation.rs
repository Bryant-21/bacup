//! `record_translation_maps` phase: validates the embedded YAML translation maps at run init; the translator reads them via `crate::embedded::PRIMARY_MAPS`.
//! Params: `translation_map_overrides_dir` (unused) and `validate_only` (only validate, skip signalling).

use conv_core::error::ConversionError;
use crate::embedded;
use crate::phase::{LogLevel, Phase, PhaseCtx, PhaseError, PhaseEvent, PhaseReport};

fn validate_yaml_is_mapping(label: &str, text: &str) -> Result<usize, ConversionError> {
    if text.trim().is_empty() {
        return Ok(0);
    }
    let value: serde_json::Value =
        serde_saphyr::from_str(text).map_err(|e| ConversionError::context(format!("{label}: parse error: {e}"), e))?;
    match &value {
        serde_json::Value::Object(map) => Ok(map.len()),
        serde_json::Value::Null => Ok(0),
        _ => Err(ConversionError::InvalidData(format!("{label}: expected a YAML mapping, got non-object"))),
    }
}

/// Returns one error string per failing file; empty when all parse.
pub fn validate_all_embedded() -> Vec<String> {
    embedded::ALL_YAMLS
        .iter()
        .filter_map(|(label, text)| validate_yaml_is_mapping(label, text).err().map(|error| error.to_string()))
        .collect()
}

pub struct RecordTranslationMapsPhase;

impl Phase for RecordTranslationMapsPhase {
    fn name(&self) -> &'static str {
        "record_translation_maps"
    }

    fn run(&self, ctx: &mut PhaseCtx<'_>) -> Result<PhaseReport, PhaseError> {
        let _validate_only = ctx
            .params
            .get("validate_only")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

        let errors = validate_all_embedded();
        if !errors.is_empty() {
            let msg = errors.join("\n");
            return Err(PhaseError::Internal(format!(
                "Embedded translation-map validation failed:\n{msg}"
            )));
        }

        let map_count = embedded::ALL_YAMLS.len() as u32;

        ctx.run
            .event_tx
            .try_send(PhaseEvent::Log {
                phase: self.name(),
                level: LogLevel::Info,
                message: format!(
                    "record_translation_maps: {map_count} embedded YAML files validated OK"
                ),
            })
            .ok();

        Ok(PhaseReport {
            records_changed: 0,
            records_added: 0,
            records_vanilla_remapped: 0,
            records_dropped: 0,
            records_deferred: 0,
            assets_written: 0,
            warnings: 0,
            elapsed_ms: 0,
            items_failed: 0,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fnv_to_fo4_map_routes_imod_to_misc() {
        let value: serde_json::Value =
            serde_saphyr::from_str(embedded::FNV_TO_FO4).expect("fnv_to_fo4 should parse");
        let obj = value.as_object().expect("fnv_to_fo4 should be a mapping");
        assert!(
            obj.contains_key("skip_records"),
            "fnv_to_fo4 should have a skip_records section"
        );
        let npc_drops = obj["NPC_"]["drop"]
            .as_array()
            .expect("NPC_ drop list")
            .iter()
            .filter_map(serde_json::Value::as_str)
            .collect::<Vec<_>>();
        assert!(!npc_drops.contains(&"CNTO"));
        assert!(!npc_drops.contains(&"COED"));

        // FNV IMOD DATA is 8 bytes; FO4 OMOD DATA needs at least 28. Routing IMOD to OMOD crashed BGSAttachParentArray::Load before the main menu.
        let skipped = obj["skip_records"]
            .as_array()
            .expect("skip_records list")
            .iter()
            .filter_map(serde_json::Value::as_str)
            .collect::<Vec<_>>();
        assert!(!skipped.contains(&"IMOD"), "IMOD converts to the loose-mod MISC");
        assert_eq!(obj["IMOD"]["target_record_type"], "MISC");
    }
}
