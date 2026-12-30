use conv_core::error::ConversionError;
// Saves ctx.run.target_handle_id to output_path and optionally exports the authoring YAML
// dir next to the plugin. Params: output_path, output_plugin_extension,
// emit_authoring_yaml, run_nvnm_validator.

use std::path::Path;

use crate::phase::{LogLevel, Phase, PhaseCtx, PhaseError, PhaseEvent, PhaseReport};

pub struct BuildEspPhase;

impl Phase for BuildEspPhase {
    fn name(&self) -> &'static str {
        "build_esp"
    }

    fn run(&self, ctx: &mut PhaseCtx<'_>) -> Result<PhaseReport, PhaseError> {
        let p = ctx.params;

        let output_path: String = if let Some(s) = p.get("output_path").and_then(|v| v.as_str()) {
            s.to_string()
        } else {
            let ext = p
                .get("output_plugin_extension")
                .and_then(|v| v.as_str())
                .unwrap_or(".esp");
            let plugin_name = ctx.run.config.output_plugin_name.clone();
            let esp_name = if plugin_name.is_empty() {
                format!(
                    "{}{}",
                    ctx.mod_path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("Output"),
                    ext
                )
            } else {
                plugin_name.clone()
            };
            ctx.mod_path.join(&esp_name).to_string_lossy().into_owned()
        };

        let emit_authoring_yaml = p
            .get("emit_authoring_yaml")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);

        // The NVNM validator clones the whole in-memory plugin. Whole-plugin runs reach
        // build_esp at peak memory, so callers pass run_nvnm_validator=false.
        let run_nvnm_validator = p
            .get("run_nvnm_validator")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);

        let target_handle_id = ctx.run.target_handle_id;

        ctx.check_cancel()?;

        let magic_runtime = if ctx.run.source_handle().is_some() {
            crate::skyrimse_fo4_runtime::magic_resources::prepare_magic_runtime_output(ctx.run)
                .map_err(|error| PhaseError::Internal(error.to_string()))?
        } else {
            None
        };
        let (_, fnv_radiation, fnv_imagespace) = if super::fnv_radiation_runtime::is_fnv_run(ctx.run) {
            super::fnv_radiation_runtime::fnv_runtime_catalogs(ctx.run, &[], |_| Ok(None::<()>))
                .map_err(|error| PhaseError::Internal(error.to_string()))?
        } else {
            (None, None, None)
        };

        crate::plugin_header::normalize_target_plugin_header(
            target_handle_id,
            ctx.run.target.as_str(),
        )
        .and_then(|()| {
            crate::plugin_header::list_quest_children_for_scripts(target_handle_id, ctx.run.target.as_str())
        })
        .map_err(|e| {
            PhaseError::Internal(format!("build_esp: header normalization failed: {e}"))
        })?;

        if let Some(parent) = Path::new(&output_path).parent() {
            if let Err(e) = std::fs::create_dir_all(parent) {
                let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
                    phase: self.name(),
                    level: LogLevel::Error,
                    message: format!("build_esp: mkdir failed for '{}': {e}", parent.display()),
                });
                return Ok(PhaseReport {
                    warnings: 1,
                    ..Default::default()
                });
            }
        }

        if let Err(e) = esp_authoring_core::plugin_runtime::plugin_handle_save_no_py(
            target_handle_id,
            &output_path,
        ) {
            let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
                phase: self.name(),
                level: LogLevel::Error,
                message: format!("build_esp: ESP save failed: {e}"),
            });
            return Ok(PhaseReport {
                warnings: 1,
                ..Default::default()
            });
        }

        let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
            phase: self.name(),
            level: LogLevel::Info,
            message: format!("build_esp: saved ESP to '{output_path}'"),
        });

        if let Some(output) = &magic_runtime {
            output.write(ctx.mod_path).map_err(|error| PhaseError::Internal(error.to_string()))?;
        }
        super::fnv_radiation_runtime::remove_stale_native_outputs(
            ctx.run, ctx.mod_path, fnv_radiation.is_some(), fnv_imagespace.is_some(),
        ).map_err(|error| PhaseError::Internal(error.to_string()))?;
        if let Some(output) = &fnv_radiation {
            output.write(ctx.mod_path).map_err(|error| PhaseError::Internal(error.to_string()))?;
        }
        if let Some(output) = &fnv_imagespace {
            output.write(ctx.mod_path).map_err(|error| PhaseError::Internal(error.to_string()))?;
        }

        ctx.check_cancel()?;

        if emit_authoring_yaml {
            let yaml_dir = ctx.mod_path.join("yaml");
            if let Err(e) =
                esp_authoring_core::plugin_runtime::export_authoring_dir_from_handle_no_py(
                    target_handle_id,
                    &yaml_dir,
                    "yaml",
                )
            {
                let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
                    phase: self.name(),
                    level: LogLevel::Warn,
                    message: format!("build_esp: authoring YAML export failed (non-fatal): {e}"),
                });
            } else {
                let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
                    phase: self.name(),
                    level: LogLevel::Info,
                    message: format!("build_esp: YAML exported to '{}'", yaml_dir.display()),
                });
            }
        }

        // Findings are logged as warnings and do not fail the build.
        let validator_warnings = if run_nvnm_validator {
            match emit_navmesh_validation_warnings(target_handle_id, self.name(), &ctx.run.event_tx)
            {
                Ok(n) => n,
                Err(e) => {
                    let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
                        phase: self.name(),
                        level: LogLevel::Warn,
                        message: format!("build_esp: NVNM validator failed to run: {e}"),
                    });
                    1
                }
            }
        } else {
            0
        };

        Ok(PhaseReport {
            records_changed: magic_runtime
                .as_ref()
                .map_or(0, |output| output.records_changed),
            assets_written: 1 + u32::from(magic_runtime.is_some())
                + u32::from(fnv_radiation.is_some()) + u32::from(fnv_imagespace.is_some()),
            warnings: validator_warnings,
            ..Default::default()
        })
    }
}

/// Logs each NVNM validator finding on every NAVM as a Warn event and returns the count.
pub(crate) fn emit_navmesh_validation_warnings(
    target_handle_id: u64,
    phase_name: &'static str,
    event_tx: &crate::phase::EventSender,
) -> Result<u32, ConversionError> {
    let report = {
        let store = esp_authoring_core::plugin_runtime::plugin_handle_store_ref()
            .lock()
            .map_err(|e| format!("plugin handle store lock poisoned: {e}"))?;
        let slot = store
            .get(&target_handle_id)
            .ok_or_else(|| format!("unknown plugin handle: {target_handle_id}"))?;
        esp_authoring_core::nvnm::validate_plugin_navmeshes(&slot.parsed)
    };
    if report.is_ok() {
        let _ = event_tx.try_send(PhaseEvent::Log {
            phase: phase_name,
            level: LogLevel::Info,
            message: "build_esp: NVNM validator clean (no structural findings)".to_string(),
        });
        return Ok(0);
    }
    for err in &report.errors {
        let _ = event_tx.try_send(PhaseEvent::Log {
            phase: phase_name,
            level: LogLevel::Warn,
            message: format!(
                "build_esp: NVNM validator [{}] {}: {}",
                err.kind.as_str(),
                err.mesh_form_key,
                err.detail
            ),
        });
    }
    Ok(report.errors.len() as u32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;

    use crate::run::{RunConfig, RunError, RunParams, create_run};
    use crate::game::Game;

    fn make_run(target_handle_id: u64) -> crate::run::OwnedRun {
        create_run(RunParams {
            source: Game::Fo4,
            target: Game::Fo4,
            source_handle_id: 9999,
            target_handle_id,
            master_handle_ids: vec![],
            config: RunConfig {
                output_plugin_name: "Output.esp".into(),
                ..Default::default()
            },
        })
        .unwrap()
    }

    #[test]
    fn missing_handle_returns_warning() {
        let tmp = tempfile::tempdir().unwrap();
        let mod_path = tmp.path().to_path_buf();
        let owned = make_run(88887);

        let report = owned.with(|run| -> Result<PhaseReport, RunError> {
            let cancel = Arc::new(AtomicBool::new(false));
            let params = serde_json::json!({
                "output_path": mod_path.join("Output.esp").to_string_lossy().as_ref(),
                "emit_authoring_yaml": false
            });
            let source_dir = mod_path.clone();
            let mut ctx = crate::phase::PhaseCtx {
                run,
                mod_path: &mod_path,
                source_extracted_dir: &source_dir,
                target_extracted_dir: None,
                target_data_dir: None,
                params: &params,
                cancel: &cancel,
            };
            BuildEspPhase
                .run(&mut ctx)
                .map_err(|e| RunError::InvalidConfig(e.to_string()))
        })
        .unwrap();

        assert_eq!(report.assets_written, 0);
        assert_eq!(report.warnings, 1);

        drop(owned);
    }

    #[test]
    fn nvnm_validator_emits_warn_events_for_downfacing_triangle() {
        use bytes::Bytes;
        use esp_authoring_core::nvnm::{
            NvnmGrid, NvnmParent, NvnmPayload, NvnmTriangle, NvnmVertex, write_nvnm,
        };
        use esp_authoring_core::plugin_runtime::{
            ParsedRecord, ParsedSubrecord, insert_parsed_record_in_slot,
            plugin_handle_close_native, plugin_handle_new_native, plugin_handle_store_ref,
        };
        use smol_str::SmolStr;

        let target_handle_id = plugin_handle_new_native("Validator.esp", Some("fo4"))
            .expect("plugin_handle_new_native");

        let downfacing_payload = NvnmPayload {
            version: 15,
            flags: 0,
            parent: NvnmParent::Interior { cell: 0x123 },
            vertices: vec![
                NvnmVertex {
                    x: 0.0,
                    y: 0.0,
                    z: 0.0,
                },
                NvnmVertex {
                    x: 1.0,
                    y: 0.0,
                    z: 0.0,
                },
                NvnmVertex {
                    x: 0.0,
                    y: -1.0,
                    z: 0.0,
                },
            ],
            triangles: vec![NvnmTriangle {
                vertices: [0, 1, 2],
                links: [-1; 3],
                cover_marker: [0; 9],
                flags: 0,
            }],
            edge_links: vec![],
            door_refs: vec![],
            cover_array: vec![],
            cover_triangle_mappings: vec![],
            waypoints: vec![],
            grid: NvnmGrid::default(),
        };
        let nvnm_bytes = write_nvnm(&downfacing_payload);

        {
            let mut store = plugin_handle_store_ref().lock().unwrap();
            let slot = store
                .get_mut(&target_handle_id)
                .expect("target handle present");
            insert_parsed_record_in_slot(
                slot,
                ParsedRecord {
                    signature: SmolStr::from("NAVM"),
                    form_id: 0x0100_0001,
                    flags: 0,
                    version_control: 0,
                    form_version: None,
                    version2: None,
                    subrecords: vec![ParsedSubrecord {
                        signature: SmolStr::from("NVNM"),
                        data: Bytes::from(nvnm_bytes),
                        semantic_type: None,
                    }],
                    raw_payload: None,
                    parse_error: None,
                },
            );
        }

        let tmp = tempfile::tempdir().unwrap();
        let mod_path = tmp.path().to_path_buf();
        let owned = make_run(target_handle_id);

        let report = owned.with(|run| -> Result<PhaseReport, RunError> {
            let cancel = Arc::new(AtomicBool::new(false));
            let params = serde_json::json!({
                "output_path": mod_path.join("Validator.esp").to_string_lossy().as_ref(),
                "emit_authoring_yaml": false
            });
            let source_dir = mod_path.clone();
            let mut ctx = crate::phase::PhaseCtx {
                run,
                mod_path: &mod_path,
                source_extracted_dir: &source_dir,
                target_extracted_dir: None,
                target_data_dir: None,
                params: &params,
                cancel: &cancel,
            };
            BuildEspPhase
                .run(&mut ctx)
                .map_err(|e| RunError::InvalidConfig(e.to_string()))
        })
        .unwrap();

        assert_eq!(report.assets_written, 1, "ESP should have been written");
        assert_eq!(
            report.warnings, 1,
            "expected exactly one validator finding (downfacing triangle)"
        );

        let events: Vec<_> = owned.with(|run| -> Result<Vec<PhaseEvent>, RunError> {
            let mut events = Vec::new();
            while let Ok(ev) = run.event_rx.try_recv() {
                events.push(ev);
            }
            Ok(events)
        })
        .unwrap();
        let downfacing_logs: Vec<_> = events
            .iter()
            .filter_map(|ev| match ev {
                PhaseEvent::Log {
                    level: LogLevel::Warn,
                    message,
                    ..
                } if message.contains("downfacing_normal") => Some(message.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(
            downfacing_logs.len(),
            1,
            "expected one Warn log mentioning downfacing_normal; got events {events:?}"
        );

        assert!(
            plugin_handle_store_ref()
                .lock()
                .unwrap()
                .contains_key(&target_handle_id)
        );
        drop(owned);
        // Raw RunParams runs do not own handles; path-owned lifecycle is covered in run.rs.
        assert!(plugin_handle_close_native(target_handle_id));
    }
}
