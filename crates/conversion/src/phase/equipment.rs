// Phases `convert_equipment` and `extract_atx`.
// convert_equipment params: weapon_form_keys, addon_index_start, mod_prefix. Counts the attachment-slot records that each WEAP with populated ModelMod1/2/3 fields would generate; it inserts nothing. records_added = 1 association keyword + 4 per slot; warnings = unreadable WEAPs.
// extract_atx params: atx_slugs, source_extracted (defaults to ctx.source_extracted_dir), mod_name. assets_written = ATX skin .bgsm files under `<source_extracted>/materials/atx/weapons/<slug>/`; warnings = slugs whose directory could not be read.

use std::path::Path;

use conv_legacy_model::ids::SigCode;
use crate::phase::{Phase, PhaseCtx, PhaseError, PhaseReport};
use crate::source_read::{form_key_to_read_str, iter_form_keys_of_sig, read_record};

pub struct ConvertEquipmentPhase;

impl Phase for ConvertEquipmentPhase {
    fn name(&self) -> &'static str {
        "convert_equipment"
    }

    fn run(&self, ctx: &mut PhaseCtx<'_>) -> Result<PhaseReport, PhaseError> {
        let p = ctx.params;

        let mut weapon_form_keys: Vec<String> = p
            .get("weapon_form_keys")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_default();
        if weapon_form_keys.is_empty() {
            let sig = SigCode::from_str("WEAP")
                .map_err(|e| PhaseError::Internal(format!("WEAP signature: {e}")))?;
            weapon_form_keys =
                iter_form_keys_of_sig(ctx.run.source_handle_id, sig, &ctx.run.interner)
                    .map_err(|e| PhaseError::Internal(format!("{e}")))?
                    .iter()
                    .map(|fk| form_key_to_read_str(fk, &ctx.run.interner))
                    .filter(|fk| !fk.is_empty())
                    .collect();
        }

        let _addon_index_start: u32 = p
            .get("addon_index_start")
            .and_then(|v| v.as_u64())
            .map(|n| n as u32)
            .unwrap_or(20000);

        let mod_prefix = p
            .get("mod_prefix")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();

        if weapon_form_keys.is_empty() {
            return Ok(PhaseReport::default());
        }
        if mod_prefix.is_empty() {
            return Err(PhaseError::BadParams("mod_prefix is required".into()));
        }

        let source_handle_id = ctx.run.source_handle_id;
        let schema = ctx.run.schema_source.clone();

        let mut records_added: u32 = 0;
        let mut warnings: u32 = 0;

        for form_key_str in &weapon_form_keys {
            ctx.check_cancel()?;

            let record =
                match read_record(source_handle_id, form_key_str, &schema, &ctx.run.interner) {
                    Ok(r) => r,
                    Err(e) => {
                        eprintln!("[convert_equipment] WARN: cannot read {form_key_str}: {e}");
                        warnings += 1;
                        continue;
                    }
                };

            let weap_eid = match record.eid.as_ref() {
                Some(eid) => match ctx.run.interner.resolve(*eid) {
                    Some(s) => s.to_string(),
                    None => {
                        warnings += 1;
                        continue;
                    }
                },
                None => {
                    warnings += 1;
                    continue;
                }
            };

            let populated_slots = weapon_populated_slots_from_record(&record, &ctx.run.interner);
            if populated_slots.is_empty() {
                continue;
            }

            let _assoc_eid = format!("{mod_prefix}_KW_{weap_eid}Association");
            records_added += 1;

            // AttachPoint KYWD + OMOD + MISC + COBJ per slot.
            records_added += 4 * populated_slots.len() as u32;
        }

        Ok(PhaseReport {
            records_added,
            warnings,
            ..Default::default()
        })
    }
}

/// Slot numbers (1, 2, 3) whose ModelMod field is populated. ModelMod1-3 are the WEAP MOD2/MOD3/MOD4 subrecords.
fn weapon_populated_slots_from_record(
    record: &conv_legacy_model::record::Record,
    interner: &conv_legacy_model::sym::StringInterner,
) -> Vec<u8> {
    let mut slots = Vec::new();
    // Populated = a non-empty string value, or a struct field whose key contains "filename".
    for field in &record.fields {
        let sig_str = field.sig.as_str();
        let slot = match sig_str {
            "MOD2" => 1u8,
            "MOD3" => 2u8,
            "MOD4" => 3u8,
            _ => continue,
        };
        let non_empty = match &field.value {
            conv_legacy_model::record::FieldValue::String(sym) => interner
                .resolve(*sym)
                .map(|s| !s.trim().is_empty())
                .unwrap_or(false),
            conv_legacy_model::record::FieldValue::Struct(fields) => fields.iter().any(|(k, v)| {
                let key = interner.resolve(*k).unwrap_or("");
                if key.to_ascii_lowercase().contains("filename") || key == "Filename" {
                    if let conv_legacy_model::record::FieldValue::String(s) = v {
                        return interner
                            .resolve(*s)
                            .map(|sv| !sv.trim().is_empty())
                            .unwrap_or(false);
                    }
                }
                false
            }),
            _ => false,
        };
        if non_empty && !slots.contains(&slot) {
            slots.push(slot);
        }
    }
    slots.sort_unstable();
    slots
}

pub struct ExtractAtxPhase;

impl Phase for ExtractAtxPhase {
    fn name(&self) -> &'static str {
        "extract_atx"
    }

    fn run(&self, ctx: &mut PhaseCtx<'_>) -> Result<PhaseReport, PhaseError> {
        let p = ctx.params;

        let atx_slugs: Vec<String> = p
            .get("atx_slugs")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_default();

        let source_extracted: String = p
            .get("source_extracted")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
            .unwrap_or_else(|| ctx.source_extracted_dir.to_string_lossy().into_owned());

        let _mod_name = p
            .get("mod_name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();

        if atx_slugs.is_empty() || source_extracted.is_empty() {
            return Ok(PhaseReport::default());
        }

        let extracted_root = Path::new(&source_extracted);
        if !source_vfs::is_dir(&extracted_root) {
            return Ok(PhaseReport::default());
        }

        let mut assets_written: u32 = 0;
        let mut warnings: u32 = 0;

        for slug in &atx_slugs {
            ctx.check_cancel()?;

            let atx_dir = extracted_root
                .join("materials")
                .join("atx")
                .join("weapons")
                .join(slug);

            if !source_vfs::is_dir(&atx_dir) {
                continue;
            }

            let entries = match source_vfs::read_dir(&atx_dir) {
                Ok(e) => e,
                Err(e) => {
                    eprintln!("[extract_atx] WARN: cannot read {}: {e}", atx_dir.display());
                    warnings += 1;
                    continue;
                }
            };

            for path in entries {
                let ext = path
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|e| e.to_ascii_lowercase());
                if ext.as_deref() == Some("bgsm") {
                    assets_written += 1;
                }
            }
        }

        Ok(PhaseReport {
            assets_written,
            warnings,
            ..Default::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    fn make_run() -> (crate::run::OwnedRun, crate::run::RunConfig) {
        use crate::run::{RunConfig, RunParams, create_run};
        use crate::game::Game;
        let config = RunConfig {
            output_plugin_name: "Output.esp".into(),
            ..Default::default()
        };
        let owned = create_run(RunParams {
            source: Game::Fnv,
            target: Game::Fo4,
            source_handle_id: 9999,
            target_handle_id: 9998,
            master_handle_ids: vec![],
            config: config.clone(),
        })
        .unwrap();
        (owned, config)
    }

    #[test]
    fn extract_atx_handles_empty_slugs_missing_dir_and_counts_bgsm() {
        let (owned, _) = make_run();
        let report = owned.with(|run| {
            let cancel = std::sync::Arc::new(AtomicBool::new(false));
            let params = serde_json::json!({
                "atx_slugs": [],
                "source_extracted": "/nonexistent",
                "mod_name": "Test"
            });
            let src = std::path::PathBuf::from("/nonexistent");
            let mod_dir = std::path::PathBuf::from("/nonexistent");
            let mut ctx = PhaseCtx {
                run,
                mod_path: &mod_dir,
                source_extracted_dir: &src,
                target_extracted_dir: None,
                target_data_dir: None,
                params: &params,
                cancel: &cancel,
            };
            ExtractAtxPhase
                .run(&mut ctx)
                .map_err(|e| crate::run::RunError::InvalidConfig(e.to_string()))
        })
        .unwrap();
        assert_eq!(report.assets_written, 0);
        assert_eq!(report.warnings, 0);
        drop(owned);

        let (owned, _) = make_run();
        let report = owned.with(|run| {
            let cancel = std::sync::Arc::new(AtomicBool::new(false));
            let params = serde_json::json!({
                "atx_slugs": ["gausspistol"],
                "source_extracted": "/nonexistent/path/extracted",
                "mod_name": "B21_GaussPistol"
            });
            let src = std::path::PathBuf::from("/nonexistent");
            let mod_dir = std::path::PathBuf::from("/nonexistent");
            let mut ctx = PhaseCtx {
                run,
                mod_path: &mod_dir,
                source_extracted_dir: &src,
                target_extracted_dir: None,
                target_data_dir: None,
                params: &params,
                cancel: &cancel,
            };
            ExtractAtxPhase
                .run(&mut ctx)
                .map_err(|e| crate::run::RunError::InvalidConfig(e.to_string()))
        })
        .unwrap();
        assert_eq!(report.assets_written, 0);
        drop(owned);

        let tmp = std::env::temp_dir().join("extract_atx_test_bgsms");
        let atx_dir = tmp
            .join("materials")
            .join("atx")
            .join("weapons")
            .join("gausspistol");
        std::fs::create_dir_all(&atx_dir).unwrap();
        std::fs::write(
            atx_dir.join("atx_gausspistol_body_matteblack.bgsm"),
            b"BGSM",
        )
        .unwrap();
        std::fs::write(
            atx_dir.join("atx_gausspistol_barrel_matteblack.bgsm"),
            b"BGSM",
        )
        .unwrap();
        std::fs::write(atx_dir.join("unrelated.dds"), b"DDS").unwrap();

        let (owned, _) = make_run();
        let report = owned.with(|run| {
            let cancel = std::sync::Arc::new(AtomicBool::new(false));
            let params = serde_json::json!({
                "atx_slugs": ["gausspistol"],
                "source_extracted": tmp.to_string_lossy(),
                "mod_name": "B21_GaussPistol"
            });
            let mod_dir = std::path::PathBuf::from("/nonexistent");
            let mut ctx = PhaseCtx {
                run,
                mod_path: &mod_dir,
                source_extracted_dir: &tmp,
                target_extracted_dir: None,
                target_data_dir: None,
                params: &params,
                cancel: &cancel,
            };
            ExtractAtxPhase
                .run(&mut ctx)
                .map_err(|e| crate::run::RunError::InvalidConfig(e.to_string()))
        })
        .unwrap();
        assert_eq!(report.assets_written, 2);
        assert_eq!(report.warnings, 0);
        drop(owned);

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
