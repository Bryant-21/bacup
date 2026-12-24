//! Phase: `emit_backpack_ground_models` (FO76 -> FO4, run by Finalize before the MODT manifest).
//! Writes the ground model of every backpack (skin, layout) pair `conv_rules_fo76` plans into the FusionFramework `ModelSwaps` catalog; the ARMO loads it while that skin OMOD is attached.
//! A ground model is the converted skin mesh at its layout's `P-BackpackMod` with the layout's flair points, collision and the skin's material swap.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::Path;

use conv_core::plugin::{Rec, Sub};
use conv_legacy_model::ids::SigCode;
use conv_rules_fo76::omod_weapons::backpack_ground_models::{self, Ground};
use esp_authoring_core::plugin_runtime::effective_subrecords_for_record;
use mk_core::plugin_catalog;
use nif_core_native::ground_assembly::connect_point_ground_model;
use nif_core_native::model::{NifFile, NifValue};
use regen_core::{JobKey, JobKind, JobRef, SinkError};
use serde_json::{Value, json};

use crate::game::Game;
use crate::phase::copy_materialized_facegen::resolve_path_ci;
use crate::phase::{LogLevel, Phase, PhaseCtx, PhaseError, PhaseEvent, PhaseReport};
use crate::session::open_session;

pub struct BackpackGroundModelsPhase;

const NAME: &str = "emit_backpack_ground_models";
const SKIN_POINT: &str = "P-BackpackMod";

/// The catalog `emit_weapon_model_swaps` wrote, with this phase's earlier rows (forms in `owned`) replaced by `armor`, so a
/// rerun writes the same bytes. A missing or unreadable file starts a new document.
fn merge_armor_skins(existing: Option<&[u8]>, owned: &BTreeSet<(String, u32)>, armor: Vec<Value>) -> Value {
    let mut document = existing
        .and_then(|bytes| serde_json::from_slice::<Value>(bytes).ok())
        .filter(|document| document["version"] == 1 && document["skins"].is_array())
        .unwrap_or_else(|| json!({"version": 1, "skins": []}));
    let skins = document["skins"].as_array_mut().expect("checked above");
    skins.retain(|row| row["form"].as_str().and_then(plugin_catalog::parse_form_key).is_none_or(|key| !owned.contains(&key)));
    skins.extend(armor);
    document
}

fn error(message: impl Into<String>) -> PhaseError {
    PhaseError::Internal(format!("{NAME}: {}", message.into()))
}

/// Own records of `sig` as `conv_core` records keyed by their file FormIDs, with each one's EditorID.
fn records(scan: &crate::session::HandleRawScan<'_>, sig: &[u8; 4]) -> (Vec<Rec>, Vec<String>, usize) {
    let mut recs = Vec::new();
    let mut editor_ids = Vec::new();
    let mut masters = 0;
    for raw in scan.raw_form_ids_of_sig(SigCode(*sig)) {
        let found = scan.with_record_context(raw, |record, master_names, _| {
            masters = master_names.len();
            let subs: Vec<Sub> = effective_subrecords_for_record(record)
                .iter()
                .filter_map(|field| Some(Sub { sig: field.signature.as_bytes().try_into().ok()?, data: field.data.to_vec() }))
                .collect();
            let editor_id = subs
                .iter()
                .find(|s| s.sig == *b"EDID")
                .map(|s| String::from_utf8_lossy(&s.data).trim_end_matches('\0').to_owned())
                .unwrap_or_default();
            (Rec { sig: *sig, form_id: raw, flags: record.flags, version_control: 0, form_version: 0, version2: 0, subs }, editor_id)
        });
        if let Some((rec, editor_id)) = found {
            recs.push(rec);
            editor_ids.push(editor_id);
        }
    }
    (recs, editor_ids, masters)
}

/// Each `MSWP`'s (original, replacement) materials, originals in `material_key` form.
fn material_swaps(swaps: &[Rec]) -> BTreeMap<u32, Vec<(String, String)>> {
    let text = |data: &[u8]| String::from_utf8_lossy(data).trim_end_matches('\0').to_owned();
    swaps
        .iter()
        .map(|swap| {
            let mut pairs = Vec::new();
            let mut original = None;
            for sub in &swap.subs {
                match &sub.sig {
                    b"BNAM" => original = Some(material_key(&text(&sub.data))),
                    b"SNAM" => pairs.extend(original.take().map(|original| (original, text(&sub.data)))),
                    _ => {}
                }
            }
            (swap.form_id, pairs)
        })
        .collect()
}

/// A material path as shader properties and `MSWP`s spell it, compared without case, slash style or `Materials\`.
fn material_key(path: &str) -> String {
    let path = path.trim().replace('/', "\\").to_ascii_lowercase();
    path.strip_prefix("materials\\").map(str::to_owned).unwrap_or(path)
}

fn apply_material_swap(nif: &mut NifFile, pairs: &[(String, String)]) -> usize {
    let mut swapped = 0;
    for block in nif.blocks.iter_mut().filter(|b| b.type_name.ends_with("ShaderProperty")) {
        let Some(NifValue::String(name)) = block.get_field("Name") else { continue };
        let key = material_key(name);
        let Some((_, replacement)) = pairs.iter().find(|(original, _)| *original == key) else { continue };
        block.set_field("Name", NifValue::String(replacement.clone()));
        block.original_bytes = None;
        swapped += 1;
    }
    if swapped > 0 {
        nif.rebuild_header();
    }
    swapped
}

fn load(meshes: &Path, path: &str) -> Result<(std::path::PathBuf, NifFile), String> {
    let input = resolve_path_ci(meshes, Path::new(&path.replace('\\', "/"))).ok_or_else(|| format!("{path} is not in the output"))?;
    let nif = NifFile::load_lean(&input).map_err(|e| format!("read {}: {e}", input.display()))?;
    Ok((input, nif))
}

impl Phase for BackpackGroundModelsPhase {
    fn name(&self) -> &'static str {
        NAME
    }

    fn requires_source_plugin(&self) -> bool {
        false
    }

    fn run(&self, ctx: &mut PhaseCtx<'_>) -> Result<PhaseReport, PhaseError> {
        if ctx.run.source != Game::Fo76 || ctx.run.target != Game::Fo4 {
            return Ok(PhaseReport::default());
        }
        let mut session = open_session(ctx.run.target_handle_id, None).map_err(|e| error(e.to_string()))?;
        let plugin = session.target_slot().parsed.plugin_name.clone();
        let (plan, swaps, omod_ids, omod_editor_ids, masters) = {
            let scan = session.handle_raw_scan(ctx.run.target_handle_id).map_err(|e| error(e.to_string()))?;
            let (armors, _, _) = records(&scan, b"ARMO");
            let (omods, omod_editor_ids, masters) = records(&scan, b"OMOD");
            let (armas, _, _) = records(&scan, b"ARMA");
            let (swaps, _, _) = records(&scan, b"MSWP");
            let omod_ids: Vec<u32> = omods.iter().map(|r| r.form_id).collect();
            (backpack_ground_models::plan(&armors, &omods, &armas), material_swaps(&swaps), omod_ids, omod_editor_ids, masters)
        };
        drop(session);

        let meshes = ctx.mod_path.join("data").join("Meshes");
        let jobs = crate::phase::nifs::outputs::job_core(ctx);
        let by = JobRef { kind: JobKind::Stage, key: JobKey::new(JobKind::Stage, NAME.as_bytes(), &[]) };
        let mut report = PhaseReport::default();
        let mut written = BTreeSet::new();
        let mut failures = Vec::new();
        for Ground { path, skin_model, layout_model, material_swap } in &plan.grounds {
            ctx.check_cancel()?;
            let built = load(&meshes, skin_model).and_then(|(input, skin)| {
                let (_, layout) = load(&meshes, layout_model)?;
                let file_name = path.rsplit('\\').next().unwrap_or(path);
                let name = file_name.strip_suffix(".nif").unwrap_or(file_name);
                let mut ground = connect_point_ground_model(&skin, &layout, SKIN_POINT, name)?;
                if let Some(swap) = material_swap {
                    let pairs = swaps.get(swap).ok_or_else(|| format!("material swap {swap:08X} is not in the output"))?;
                    if apply_material_swap(&mut ground, pairs) == 0 {
                        return Err(format!("material swap {swap:08X} names none of the skin's materials"));
                    }
                }
                Ok((input.with_file_name(file_name), ground))
            });
            match built {
                Ok((output, mut ground)) => {
                    let at = crate::phase::nifs::outputs::data_path(&jobs.sink, &output)
                        .ok_or_else(|| error(format!("outside the data root: {}", output.display())))?
                        .map_err(|e| error(e.to_string()))?;
                    let bytes = ground.to_bytes().map_err(|e| error(format!("write {}: {e}", output.display())))?;
                    match jobs.sink.put(&at, &bytes, by) {
                        Ok(_) | Err(SinkError::Duplicate { .. }) => report.assets_written += 1,
                        Err(e) => return Err(error(e.to_string())),
                    }
                    written.insert(path.to_ascii_lowercase());
                }
                Err(message) => failures.push(format!("{path}: {message}")),
            }
        }
        regen_core::sink::store_receipts(ctx.mod_path, &jobs.sink.receipts()).map_err(|e| error(format!("receipt store: {e}")))?;

        let missing_world_models = plan.world_models.iter().filter(|(_, path)| !written.contains(&path.to_ascii_lowercase())).count();
        let own_swaps: Vec<_> = plan.swaps.iter().filter(|swap| swap.omod >> 24 == masters as u32).collect();
        let owned: BTreeSet<_> =
            own_swaps.iter().filter_map(|swap| plugin_catalog::parse_form_key(&plugin_catalog::form_key(&plugin, swap.omod & 0x00FF_FFFF))).collect();
        let skins: Vec<_> = own_swaps
            .iter()
            .filter_map(|swap| {
                let pairs: Vec<_> = swap
                    .pairs
                    .iter()
                    .filter(|(base, ground)| written.contains(&base.to_ascii_lowercase()) && written.contains(&ground.to_ascii_lowercase()))
                    .collect();
                let editor_id = omod_ids.iter().position(|id| *id == swap.omod).map(|at| omod_editor_ids[at].as_str()).unwrap_or("");
                (!pairs.is_empty()).then(|| {
                    json!({
                        "form": plugin_catalog::form_key(&plugin, swap.omod & 0x00FF_FFFF),
                        "editor_id": editor_id,
                        "models": pairs,
                    })
                })
            })
            .collect();
        report.records_changed = skins.len() as u32;
        let destination = ctx.mod_path.join(crate::phase::weapon_model_swaps::catalog_path(&plugin));
        let directory = destination.parent().expect("catalog directory").to_path_buf();
        std::fs::create_dir_all(&directory).map_err(|e| error(e.to_string()))?;
        let existing = std::fs::read(&destination).ok();
        let data = serde_json::to_vec(&merge_armor_skins(existing.as_deref(), &owned, skins)).map_err(|e| error(e.to_string()))?;
        let mut pending = tempfile::NamedTempFile::new_in(&directory).map_err(|e| error(e.to_string()))?;
        pending.write_all(&data).map_err(|e| error(e.to_string()))?;
        pending.persist(&destination).map_err(|e| error(e.to_string()))?;

        report.warnings = failures.len() as u32;
        for failure in &failures {
            let _ = ctx.run.event_tx.try_send(PhaseEvent::Log { phase: NAME, level: LogLevel::Warn, message: format!("{NAME}: {failure}") });
        }
        let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
            phase: NAME,
            level: if missing_world_models > 0 { LogLevel::Warn } else { LogLevel::Info },
            message: format!(
                "{NAME}: {} of {} ground model(s) written, {} skin swap(s); {} backpack world model(s) without their ground model",
                report.assets_written,
                plan.grounds.len(),
                report.records_changed,
                missing_world_models
            ),
        });
        Ok(report)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn armor_skins_join_the_weapon_catalog_and_a_rerun_writes_the_same_bytes() {
        let weapons = json!({"version": 1, "settings": {"source_plugin": "SeventySix.esm"}, "skins": [
            {"form": "SeventySix.esm:6C50EB", "editor_id": "bat", "models": [["a.nif", "b.nif"]]}]});
        let owned = BTreeSet::from([("seventysix.esm".to_owned(), 0x12_3456)]);
        let armor = || vec![json!({"form": "SeventySix.esm:123456", "editor_id": "pack", "models": [["c.nif", "d.nif"]]})];
        let first = serde_json::to_vec(&merge_armor_skins(Some(&serde_json::to_vec(&weapons).unwrap()), &owned, armor())).unwrap();
        let merged: Value = serde_json::from_slice(&first).unwrap();
        assert_eq!(merged["skins"].as_array().unwrap().len(), 2);
        assert_eq!(merged["settings"]["source_plugin"], "SeventySix.esm");
        assert_eq!(serde_json::to_vec(&merge_armor_skins(Some(&first), &owned, armor())).unwrap(), first);
    }

    #[test]
    fn a_missing_weapon_catalog_starts_a_new_document() {
        let merged = merge_armor_skins(None, &BTreeSet::new(), vec![json!({"form": "SeventySix.esm:123456"})]);
        assert_eq!(merged, json!({"version": 1, "skins": [{"form": "SeventySix.esm:123456"}]}));
    }
}
