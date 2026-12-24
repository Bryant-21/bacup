//! Phase: `index_mod_connect_points` (FO76 -> FO4, run by Finalize before the MODT manifest). An FO76 OMOD's `INDX` n picks the attach point its model connects to,
//! and the engine renames the model's `|0` nodes to `|n`; FO4's workbench always attaches with 0. FO4 OMODs have no `INDX`, so each OMOD with n > 0 points at a copy
//! of its converted model already in the attached state for n. Params: `{ "source_plugin_path": "<FO76 SeventySix.esm>" }` when the run has no source handle.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use conv_legacy_model::ids::SigCode;
use conv_legacy_model::record::FieldValue;
use esp_authoring_core::plugin_runtime::{WriteEffect, effective_subrecords_for_record};
use nif_core_native::model::{NifFile, NifValue};
use regen_core::{JobKey, JobKind, JobRef, SinkError};

use crate::game::Game;
use crate::phase::copy_materialized_facegen::resolve_path_ci;
use crate::phase::{LogLevel, Phase, PhaseCtx, PhaseError, PhaseEvent, PhaseReport};
use crate::run::OwnedPluginHandle;
use crate::session::{SessionError, open_session};
use crate::target_write::{apply_parsed_content_replacements, encode_record_for_slot};

pub struct IndexModConnectPointsPhase;

const NAME: &str = "index_mod_connect_points";
const DELETED: u32 = 0x20;

fn error(message: impl Into<String>) -> PhaseError {
    PhaseError::Internal(format!("{NAME}: {}", message.into()))
}

/// The model in its attached state for index `n`; `false` when it has no child connect point.
pub(crate) fn index_connect_points(nif: &mut NifFile, n: u8) -> bool {
    let suffix = n.to_string();
    let mut indexed = false;
    let mut renamed = Vec::new();
    for block in &mut nif.blocks {
        if block.type_name == "BSConnectPoint::Children" {
            if let Some(NifValue::Array(points)) = block.get_field_mut("Point Name") {
                for point in points.iter_mut() {
                    if let NifValue::String(name) = point {
                        // `ConnectPointName::Init`: the suffix follows the first `,` or `|` after `C-`.
                        let base = name.get(2..).and_then(|rest| rest.find([',', '|'])).map_or(name.len(), |at| at + 2);
                        name.truncate(base);
                        name.push('|');
                        name.push_str(&suffix);
                        indexed = true;
                    }
                }
            }
        } else if let Some(NifValue::String(name)) = block.get_field_mut("Name") {
            // `BSConnectPoint::GetNewName`: a last `|` followed by `0` takes the suffix.
            if let Some(bar) = name.rfind('|').filter(|bar| name[bar + 1..].starts_with('0')) {
                let old = name.clone();
                name.truncate(bar + 1);
                name.push_str(&suffix);
                renamed.push((old, name.clone()));
            }
        }
    }
    rename_cloth_bones(nif, &renamed);
    indexed
}

/// Renames the cloth skeleton's bones with their nodes: FO4 binds each cloth bone to the node of exactly its name, so a flair whose
/// `|0` nodes became `|n` would hang rigid. Same-length renames only, so every offset in the Havok packfile stays valid.
fn rename_cloth_bones(nif: &mut NifFile, renamed: &[(String, String)]) {
    for block in nif.blocks.iter_mut().filter(|block| block.type_name == "BSClothExtraData") {
        let Some(mut blob) = block.get_field("Binary Data").and_then(|data| nif_core_native::cloth::byte_array_to_bytes(data).ok())
        else {
            continue;
        };
        let mut changed = false;
        for (old, new) in renamed.iter().filter(|(old, new)| old.len() == new.len()) {
            let (old, new) = ([old.as_bytes(), b"\0"].concat(), [new.as_bytes(), b"\0"].concat());
            let mut at = 0;
            while let Some(found) = blob[at..].windows(old.len()).position(|window| window == old.as_slice()) {
                let start = at + found;
                // A whole string: the previous byte ends another one (or starts the blob).
                if start == 0 || blob[start - 1] == 0 {
                    blob[start..start + new.len()].copy_from_slice(&new);
                    changed = true;
                }
                at = start + old.len();
            }
        }
        if changed {
            block.set_field("Binary Data", nif_core_native::cloth::bytes_to_byte_array(&blob));
            block.original_bytes = None;
        }
    }
}

/// `dir\stem.nif` -> `dir\stem_slot<n>.nif`.
fn slot_path(model: &str, n: u8) -> String {
    let (stem, extension) = model.rsplit_once('.').unwrap_or((model, "nif"));
    format!("{stem}_slot{n}.{extension}")
}

/// Own source OMODs with `INDX` > 0 and a model: local object id -> (EditorID, index).
fn source_indices(ctx: &PhaseCtx<'_>) -> Result<BTreeMap<u32, (String, u8)>, PhaseError> {
    let opened;
    let handle = match ctx.run.source_handle() {
        Some(handle) => handle,
        None => {
            let path = ctx
                .params
                .get("source_plugin_path")
                .and_then(|value| value.as_str())
                .filter(|value| !value.trim().is_empty())
                .ok_or_else(|| PhaseError::BadParams(format!("{NAME} requires source_plugin_path")))?;
            opened = OwnedPluginHandle::load_projection(Path::new(path), ctx.run.source.as_str(), &[*b"OMOD"])
                .map_err(|e| PhaseError::BadParams(format!("{NAME} source plugin: {e}")))?;
            opened.id()
        }
    };
    let mut session = open_session(ctx.run.target_handle_id, Some(handle)).map_err(|e| error(e.to_string()))?;
    let scan = session.handle_raw_scan(handle).map_err(|e| error(e.to_string()))?;
    let mut indices = BTreeMap::new();
    for raw in scan.raw_form_ids_of_sig(SigCode(*b"OMOD")) {
        let found = scan.with_record_context(raw, |record, masters, _| {
            if raw >> 24 != masters.len() as u32 || record.flags & DELETED != 0 {
                return None;
            }
            let fields = effective_subrecords_for_record(record);
            let field = |sig: &str| fields.iter().find(|field| field.signature == sig).map(|field| &field.data[..]);
            let n = field("INDX").and_then(|data| data.first().copied()).filter(|n| *n > 0)?;
            field("MODL").filter(|model| model.iter().any(|b| *b != 0))?;
            let editor_id = String::from_utf8_lossy(field("EDID")?).trim_end_matches('\0').to_owned();
            Some((editor_id, n))
        });
        if let Some(Some(entry)) = found {
            indices.insert(raw & 0x00FF_FFFF, entry);
        }
    }
    Ok(indices)
}

impl Phase for IndexModConnectPointsPhase {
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
        let indices = source_indices(ctx)?;
        let meshes = ctx.mod_path.join("data").join("Meshes");
        let jobs = crate::phase::nifs::outputs::job_core(ctx);
        let by = JobRef { kind: JobKind::Stage, key: JobKey::new(JobKind::Stage, NAME.as_bytes(), &[]) };
        let mut session = open_session(ctx.run.target_handle_id, None).map_err(|e| error(e.to_string()))?;
        let output_plugin = ctx.run.interner.intern(&session.target_slot().parsed.plugin_name);
        let mut variants: HashMap<(String, u8), Option<String>> = HashMap::new();
        let mut report = PhaseReport::default();
        let mut missing = Vec::new();
        let mut replacements = Vec::with_capacity(indices.len());
        let keys = session.form_keys_of_sig(SigCode(*b"OMOD"), &ctx.run.interner).map_err(|e| error(e.to_string()))?;
        let result = keys.into_iter().try_for_each(|key| -> Result<(), PhaseError> {
            ctx.check_cancel()?;
            let Some(&(ref editor_id, n)) = indices.get(&key.local).filter(|_| key.plugin == output_plugin) else { return Ok(()) };
            let mut record = session.record_decoded(&key, &ctx.run.schema_target, &ctx.run.interner).map_err(|e| error(e.to_string()))?;
            if record.eid.and_then(|eid| ctx.run.interner.resolve(eid)) != Some(editor_id.as_str()) {
                return Ok(());
            }
            let Some(model) = record.fields.iter_mut().find(|entry| &entry.sig.0 == b"MODL").map(|entry| &mut entry.value) else { return Ok(()) };
            let FieldValue::String(path) = *model else { return Ok(()) };
            let path = ctx.run.interner.resolve(path).unwrap_or_default().trim_end_matches('\0').to_owned();
            let cache_key = (path.to_ascii_lowercase(), n);
            let variant = match variants.get(&cache_key) {
                Some(variant) => variant.clone(),
                None => {
                    let variant = slot_path(&path, n);
                    let written = match resolve_path_ci(&meshes, Path::new(&path.replace('\\', "/"))) {
                        None => {
                            missing.push(path.clone());
                            false
                        }
                        Some(input) => {
                            let mut nif = NifFile::load_lean(&input).map_err(|e| error(format!("read {}: {e}", input.display())))?;
                            let indexed = index_connect_points(&mut nif, n);
                            if indexed {
                                let output = input.with_file_name(Path::new(&variant.replace('\\', "/")).file_name().expect("model file name"));
                                let at = crate::phase::nifs::outputs::data_path(&jobs.sink, &output)
                                    .ok_or_else(|| error(format!("outside the data root: {}", output.display())))?
                                    .map_err(|e| error(e.to_string()))?;
                                let bytes = nif.to_bytes().map_err(|e| error(format!("write {}: {e}", output.display())))?;
                                match jobs.sink.put(&at, &bytes, by) {
                                    Ok(_) | Err(SinkError::Duplicate { .. }) => report.assets_written += 1,
                                    Err(e) => return Err(error(e.to_string())),
                                }
                            }
                            indexed
                        }
                    };
                    let variant = written.then_some(variant);
                    variants.insert(cache_key, variant.clone());
                    variant
                }
            };
            let Some(variant) = variant else { return Ok(()) };
            *model = FieldValue::String(ctx.run.interner.intern(&variant));
            if let Some(parsed) = encode_record_for_slot(session.target_slot_mut(), record, &ctx.run.schema_target, &ctx.run.interner)
                .map_err(|e| error(SessionError::Other(e.to_string()).to_string()))?
            {
                replacements.push(parsed);
            }
            Ok(())
        });
        // A failed mesh or record still leaves earlier OMODs applied, in their original encoding order.
        let applied = apply_parsed_content_replacements(session.target_slot_mut(), replacements);
        report.records_changed = applied.len() as u32;
        if !applied.is_empty() {
            session.record_effect(WriteEffect::RecordContents { form_ids: applied });
        }
        result?;
        regen_core::sink::store_receipts(ctx.mod_path, &jobs.sink.receipts()).map_err(|e| error(format!("receipt store: {e}")))?;
        missing.sort();
        missing.dedup();
        report.warnings = missing.len() as u32;
        if !missing.is_empty() {
            let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
                phase: NAME,
                level: LogLevel::Warn,
                message: format!("{NAME}: {} indexed mod model(s) not in the output: {}", missing.len(), missing.join(", ")),
            });
        }
        let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
            phase: NAME,
            level: LogLevel::Info,
            message: format!(
                "{NAME}: {} OMOD(s) on {} indexed model copy(ies) of {} FO76 OMOD(s) with INDX > 0",
                report.records_changed, report.assets_written, indices.len()
            ),
        });
        Ok(report)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use indexmap::IndexMap;

    fn block(nif: &mut NifFile, type_name: &str, fields: &[(&str, NifValue)]) {
        let fields: IndexMap<String, NifValue> = fields.iter().map(|(k, v)| ((*k).to_owned(), v.clone())).collect();
        nif.add_block(type_name, Some(fields));
    }

    #[test]
    fn indexed_omod_bytes_match_sequential_replacements_including_a_failed_prefix() {
        use crate::api::run::{CreateRunParams, RunTarget, create_run_from_paths, run_phase};
        use crate::phase::{DispatchParams, PhaseId};
        use crate::run::RunConfig;
        use conv_core::plugin::{Plugin, Rec, Sub};
        use conv_legacy_model::{schema::AuthoringSchema, sym::StringInterner};
        use esp_authoring_core::plugin_runtime::plugin_handle_to_bytes_native;

        let models = ["Shared.nif", "Shared.nif", "Third.nif", "Last.nif"];
        let mut records: Vec<_> = models.iter().enumerate().map(|(i, model)| Rec {
            sig: *b"OMOD", form_id: 0x800 + i as u32, flags: 0, version_control: 0, form_version: 131, version2: 0,
            subs: vec![Sub { sig: *b"EDID", data: format!("Mod{i}\0").into_bytes() },
                       Sub { sig: *b"MODL", data: format!("{model}\0").into_bytes() }],
        }).collect();
        let mut source = records.clone();
        for record in &mut source {
            record.subs.push(Sub { sig: *b"INDX", data: vec![1] });
        }
        let mut nif = NifFile::new("fo4");
        block(&mut nif, "BSConnectPoint::Children", &[
            ("Num Points", NifValue::UInt(1)),
            ("Point Name", NifValue::Array(vec![NifValue::String("C-Flair".into())])),
        ]);
        let input = nif.to_bytes().unwrap();

        for fail_third in [false, true] {
            if fail_third {
                // The prefix must update the same physical copy as the sequential writer.
                records.insert(1, records[0].clone());
            }
            let temp = tempfile::tempdir().unwrap();
            let meshes = temp.path().join("data/Meshes");
            std::fs::create_dir_all(&meshes).unwrap();
            for name in models {
                std::fs::write(meshes.join(name), &input).unwrap();
            }
            if fail_third {
                std::fs::create_dir(meshes.join("Third_slot1.nif")).unwrap();
            }
            let output = temp.path().join("Out.esm");
            let src = temp.path().join("Source.esm");
            std::fs::write(&output, Plugin::from_records("Out.esm", &[], &records).unwrap().bytes()).unwrap();
            std::fs::write(&src, Plugin::from_records("Source.esm", &[], &source).unwrap().bytes()).unwrap();
            let serial = OwnedPluginHandle::load(&output, "fo4", None).unwrap();
            let schema = AuthoringSchema::for_game("fo4").unwrap();
            let interner = StringInterner::new();
            let mut session = open_session(serial.id(), None).unwrap();
            let mut changed = 0;
            for key in session.form_keys_of_sig(SigCode(*b"OMOD"), &interner).unwrap() {
                if fail_third && key.local == 0x802 { break; }
                let mut record = session.record_decoded(&key, &schema, &interner).unwrap();
                let entry = record.fields.iter_mut().find(|field| field.sig.0 == *b"MODL").unwrap();
                entry.value = FieldValue::String(interner.intern(&slot_path(models[(key.local - 0x800) as usize], 1)));
                changed += u32::from(session.replace_record_contents(record, &schema, &interner).unwrap());
            }
            drop(session);
            let target = OwnedPluginHandle::load(&output, "fo4", None).unwrap();
            let id = target.id();
            let owned = create_run_from_paths(CreateRunParams {
                source: Game::Fo76, target: Game::Fo4, source_plugin_path: None, source_strings_dir: None, master_plugin_paths: vec![],
                target_plugin: RunTarget::Held { handle: target, path: output },
                config: RunConfig { output_plugin_name: "Out.esm".into(), conversion_workers: Some(1), ..Default::default() },
            }).unwrap();
            let result = run_phase(&owned, PhaseId::IndexModConnectPoints, DispatchParams {
                mod_path: temp.path().to_owned(), source_extracted_dir: temp.path().to_owned(),
                target_extracted_dir: None, target_data_dir: None, params: serde_json::json!({"source_plugin_path":src}),
            });
            if fail_third {
                assert!(result.unwrap_err().to_string().contains("Third_slot1.nif"));
                assert_eq!(changed, 2);
            } else {
                let report = result.unwrap();
                assert_eq!((report.records_changed, report.assets_written, report.warnings), (4, 3, 0));
            }
            assert_eq!(plugin_handle_to_bytes_native(id).unwrap(), plugin_handle_to_bytes_native(serial.id()).unwrap());
            assert!(meshes.join("Shared_slot1.nif").exists());
            assert_eq!(meshes.join("Last_slot1.nif").exists(), !fail_third);
        }
    }

    fn names(nif: &NifFile) -> Vec<String> {
        nif.blocks
            .iter()
            .filter_map(|block| match block.get_field("Name") {
                Some(NifValue::String(name)) => Some(name.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn right_flair_copy_connects_to_point_two_with_its_own_bones() {
        let mut nif = NifFile::new("fo4");
        nif.blocks[0].set_field("Name", NifValue::String("ATX_ArmorAce_PA_Flair.nif".into()));
        let points = NifValue::Array(vec![NifValue::String("C-BP_Flair".into())]);
        block(&mut nif, "BSConnectPoint::Children", &[("Name", NifValue::String("CPT".into())), ("Point Name", points)]);
        for bone in ["Backpack_Flair_Root", "Cloth_Flair_Base|0", "Cloth_Flair_01|0"] {
            block(&mut nif, "NiNode", &[("Name", NifValue::String(bone.into()))]);
        }

        assert!(index_connect_points(&mut nif, 2));
        let cpt = nif.blocks.iter().find(|b| b.type_name == "BSConnectPoint::Children").unwrap();
        assert_eq!(cpt.get_field("Point Name"), Some(&NifValue::Array(vec![NifValue::String("C-BP_Flair|2".into())])));
        assert_eq!(names(&nif), ["ATX_ArmorAce_PA_Flair.nif", "CPT", "Backpack_Flair_Root", "Cloth_Flair_Base|2", "Cloth_Flair_01|2"]);
        assert_eq!(slot_path(r"atx\backpack_flair\Flair_ArmorAce_PA\ATX_ArmorAce_PA_Flair.nif", 2), r"atx\backpack_flair\Flair_ArmorAce_PA\ATX_ArmorAce_PA_Flair_slot2.nif");
    }

    #[test]
    fn cloth_bones_take_the_suffix_with_their_nodes() {
        let mut nif = NifFile::new("fo4");
        let points = NifValue::Array(vec![NifValue::String("C-BP_Flair".into())]);
        block(&mut nif, "BSConnectPoint::Children", &[("Name", NifValue::String("CPT".into())), ("Point Name", points)]);
        block(&mut nif, "NiNode", &[("Name", NifValue::String("Cloth_Flair_Base|0".into()))]);
        let mut blob = vec![0x12, 0, 0, 0];
        blob.extend(b"Cloth_Flair_Base|0\0\0\0xCloth_Flair_Base|0\0\0\0\0Backpack_Flair_Root\0");
        block(&mut nif, "BSClothExtraData", &[("Binary Data", nif_core_native::cloth::bytes_to_byte_array(&blob))]);

        assert!(index_connect_points(&mut nif, 2));
        let cloth = nif.blocks.iter().find(|b| b.type_name == "BSClothExtraData").unwrap();
        let renamed = nif_core_native::cloth::byte_array_to_bytes(cloth.get_field("Binary Data").unwrap()).unwrap();
        let mut expected = vec![0x12, 0, 0, 0];
        expected.extend(b"Cloth_Flair_Base|2\0\0\0xCloth_Flair_Base|0\0\0\0\0Backpack_Flair_Root\0");
        assert_eq!(renamed, expected);
    }
}
