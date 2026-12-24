//! `walk` phase: the native dependency-graph walker.
//!
//! # Params shape (JSON)
//! ```json
//! {
//!   "root_form_keys": ["MyPlugin.esp:000800", ...],
//!   "strict_unresolved_masters": false
//! }
//! ```
//! Both are optional; when `root_form_keys` is absent or empty the phase walks every record in the source plugin.
//!
//! # Phase output
//! The `WalkOutput` is stored in `ctx.run.dependency_graph`. In the `PhaseReport`, `records_changed` counts reached records,
//! `assets_written` asset references found, and `warnings` unresolved form-keys plus walk errors.

use conv_core::error::ConversionError;
use std::collections::HashSet;
use std::path::Path;

use serde_json::Value as JsonValue;

use esp_authoring_core::plugin_runtime::{WalkAsset, WalkOutput};

use crate::phase::lod_assets::{
    LOD_BASE_SIGS, LodAsset, append_lod_closures_for_modl_for_game, dedup_key,
};
use crate::phase::{Phase, PhaseCtx, PhaseError, PhaseReport};
use crate::game::Game;

// The bundled default policy is parsed at runtime: serde-saphyr deserialises YAML to JSON, so no serde_yaml dep.
const DEFAULT_POLICY_YAML: &str = include_str!("walk/policy.yaml");

fn policy_json_from_yaml(yaml_str: &str) -> Result<String, ConversionError> {
    let doc: JsonValue =
        serde_saphyr::from_str(yaml_str).map_err(|e| ConversionError::context(format!("policy.yaml parse error: {e}"), e))?;

    let follow_signatures = doc
        .get("follow_signatures")
        .cloned()
        .unwrap_or(JsonValue::Null);
    let asset_kinds = doc.get("asset_kinds").cloned().unwrap_or(JsonValue::Null);
    let reverse_passes = doc
        .get("reverse_passes")
        .and_then(|v| v.as_array())
        .map(|arr| {
            JsonValue::Array(
                arr.iter()
                    .filter_map(|e| e.as_str().map(|s| JsonValue::String(s.to_string())))
                    .collect(),
            )
        })
        .unwrap_or_else(|| JsonValue::Array(vec![]));
    let behavior_bundle = doc
        .get("behavior_bundle")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let character_assets = doc
        .get("character_assets")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let animation_lookup = doc
        .get("animation_lookup")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let max_depth = doc.get("max_depth").cloned().unwrap_or(JsonValue::Null);

    let payload = serde_json::json!({
        "follow_signatures": follow_signatures,
        "asset_kinds": asset_kinds,
        "reverse_passes": reverse_passes,
        "behavior_bundle": behavior_bundle,
        "character_assets": character_assets,
        "animation_lookup": animation_lookup,
        "max_depth": max_depth,
        "terminal_signatures": null,
    });

    serde_json::to_string(&payload).map_err(|e| ConversionError::context(format!("policy JSON serialise: {e}"), e))
}

pub struct WalkPhase;

impl Phase for WalkPhase {
    fn name(&self) -> &'static str {
        "walk"
    }

    fn run(&self, ctx: &mut PhaseCtx<'_>) -> Result<PhaseReport, PhaseError> {
        let params = ctx.params;
        for legacy_key in ["source_handle", "master_handles"] {
            if params.get(legacy_key).is_some() {
                return Err(PhaseError::BadParams(format!(
                    "walk: legacy parameter is not supported: {legacy_key}"
                )));
            }
        }

        let root_form_keys: Vec<String> = match params.get("root_form_keys") {
            Some(JsonValue::Array(arr)) => arr
                .iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect(),
            _ => vec![],
        };

        let source_handle_id = ctx
            .run
            .require_source_handle()
            .map_err(|error| PhaseError::BadParams(format!("walk: {error}")))?;
        let master_handle_ids = ctx.run.master_handle_ids.clone();

        let strict: bool = params
            .get("strict_unresolved_masters")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

        let policy_json = policy_json_from_yaml(DEFAULT_POLICY_YAML)
            .map_err(|e| PhaseError::Internal(format!("walk policy: {e}")))?;

        ctx.check_cancel()?;

        let mut output = esp_authoring_core::plugin_runtime::plugin_handle_walk_native_rs(
            vec![source_handle_id],
            master_handle_ids,
            root_form_keys,
            &policy_json,
            strict,
        )
        .map_err(|e| PhaseError::Internal(format!("walk_dependencies: {e}")))?;

        // FO76 ships `_lod.nif` meshes that no record field references. For each reached LOD-capable base, append its existing
        // `_lod[_N].nif` hits (via `lod_paths`) plus their closure, so the synthesized-MNAM object LOD does not render pink.
        append_lod_convention_assets(&mut output, ctx.source_extracted_dir, ctx.run.source);

        let n_records = output.reached_records.len() as u32;
        let n_assets = output.assets.len() as u32;
        let n_warnings = (output.errors.len() + output.unresolved_form_keys.len()) as u32;

        ctx.run.dependency_graph = Some(output);

        Ok(PhaseReport {
            records_changed: n_records,
            assets_written: n_assets,
            warnings: n_warnings,
            ..Default::default()
        })
    }
}

// LOD-by-convention discovery delegates to `lod_assets`, shared with the regen whole-plugin path and `synthesize_object_lod`
// so the three stay byte-consistent.

/// Appends LOD-convention assets (`_lod.nif` + material/texture closure) to `output.assets`; returns how many.
fn append_lod_convention_assets(
    output: &mut WalkOutput,
    source_dir: &Path,
    source_game: Game,
) -> usize {
    let mut seen: HashSet<String> = output
        .assets
        .iter()
        .map(|a| dedup_key(&a.asset_kind, &a.source_path))
        .collect();

    // Snapshot LOD-capable base model assets so `output` is not borrowed while it is mutated.
    let bases: Vec<(String, String, String, u32)> = output
        .assets
        .iter()
        .filter(|a| {
            a.asset_kind == "nif" && LOD_BASE_SIGS.contains(&a.source_record_signature.as_str())
        })
        .map(|a| {
            (
                a.source_path.clone(),
                a.source_record_signature.clone(),
                a.source_form_key.clone(),
                a.walk_depth,
            )
        })
        .collect();

    let mut added = 0usize;
    for (modl, sig, fk, depth) in bases {
        let mut closures: Vec<LodAsset> = Vec::new();
        append_lod_closures_for_modl_for_game(
            &modl,
            source_dir,
            source_game,
            &mut seen,
            &mut closures,
        );
        for a in closures {
            output.assets.push(WalkAsset {
                asset_kind: a.kind,
                source_path: a.source_path,
                source_form_key: fk.clone(),
                source_record_signature: sig.clone(),
                source_subrecord_sig: "MNAM".to_string(),
                walk_depth: depth,
                walker_pass: "lod_convention".to_string(),
            });
            added += 1;
        }
    }
    added
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lod_convention_appends_existing_and_skips_absent_lod() {
        let dir_guard = tempfile::tempdir().unwrap();
        let dir = dir_guard.path().to_path_buf();
        let lod = dir
            .join("meshes")
            .join("lod")
            .join("architecture")
            .join("foo");
        std::fs::create_dir_all(&lod).unwrap();
        std::fs::write(lod.join("bar01_lod.nif"), b"nif").unwrap();

        let mut output = WalkOutput::default();
        output.assets.push(WalkAsset {
            asset_kind: "nif".into(),
            source_path: "Meshes\\Architecture\\Foo\\Bar01.nif".into(),
            source_form_key: "001234:Test.esm".into(),
            source_record_signature: "STAT".into(),
            source_subrecord_sig: "MODL".into(),
            walk_depth: 1,
            walker_pass: "main".into(),
        });

        let added = append_lod_convention_assets(&mut output, &dir, Game::Fo76);
        assert!(added >= 1, "expected the LOD nif to be appended");
        assert!(
            output.assets.iter().any(|a| a.asset_kind == "nif"
                && a.walker_pass == "lod_convention"
                && a.source_path
                    .to_ascii_lowercase()
                    .contains("lod\\architecture\\foo\\bar01_lod.nif")),
            "appended LOD nif missing; assets={:?}",
            output
                .assets
                .iter()
                .map(|a| &a.source_path)
                .collect::<Vec<_>>()
        );
        let _ = std::fs::remove_dir_all(&dir);

        let dir_guard = tempfile::tempdir().unwrap();
        let dir = dir_guard.path().to_path_buf();
        std::fs::create_dir_all(&dir).unwrap();

        let mut output = WalkOutput::default();
        output.assets.push(WalkAsset {
            asset_kind: "nif".into(),
            source_path: "Meshes\\Architecture\\Foo\\NoLod01.nif".into(),
            source_form_key: "001234:Test.esm".into(),
            source_record_signature: "STAT".into(),
            source_subrecord_sig: "MODL".into(),
            walk_depth: 1,
            walker_pass: "main".into(),
        });

        let added = append_lod_convention_assets(&mut output, &dir, Game::Fo76);
        assert_eq!(added, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn walk_phase_returns_error_on_missing_handle() {
        use crate::run::{RunConfig, RunParams, create_run};
        use crate::game::Game;
        use std::sync::atomic::AtomicBool;

        let owned = create_run(RunParams {
            source: Game::Fo4,
            target: Game::Fo4,
            source_handle_id: 9999,
            target_handle_id: 9998,
            master_handle_ids: vec![],
            config: RunConfig {
                output_plugin_name: "Output.esp".into(),
                ..Default::default()
            },
        })
        .expect("create_run");

        let cancel = std::sync::Arc::new(AtomicBool::new(false));

        let result = {
            let mut run = owned.run.lock().expect("run lock");
            let params = serde_json::json!({
                "root_form_keys": ["Output.esp:000800"],
                "strict_unresolved_masters": false
            });
            let mut ctx = PhaseCtx {
                run: &mut run,
                mod_path: std::path::Path::new("/fake/mod"),
                source_extracted_dir: std::path::Path::new("/fake/extracted"),
                target_extracted_dir: None,
                target_data_dir: None,
                params: &params,
                cancel: &cancel,
            };
            WalkPhase.run(&mut ctx)
        };

        drop(owned);

        assert!(
            result.is_err(),
            "expected PhaseError for unknown handle but got Ok"
        );
    }
}
