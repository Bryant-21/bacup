//! A user mod's edit of a base master's script replaces it on every form that uses it. The base conversion attached its
//! own class to those forms, so the output overrides each converted record without the base class and VMAD reconciliation
//! attaches the mod's.

use super::*;
use conv_legacy_model::record::FieldValue;
use serde_json::Value;

const SCRIPTED_SIGNATURES: [&str; 17] = [
    "NPC_", "CREA", "ACTI", "TACT", "CONT", "DOOR", "FURN", "LIGH", "MISC", "ALCH", "AMMO", "ARMO", "BOOK", "KEYM", "WEAP", "QUST", "STAT",
];

/// Returns whether the record's VMAD held the script `class`.
fn drop_script(record: &mut Value, class: &str) -> bool {
    let mut dropped = false;
    for field in record.get_mut("fields").and_then(Value::as_array_mut).into_iter().flatten() {
        for key in ["VirtualMachineAdapter", "VMAD"] {
            let Some(scripts) = field.get_mut(key).and_then(|vmad| vmad.get_mut("Scripts")).and_then(Value::as_array_mut) else { continue };
            let before = scripts.len();
            scripts.retain(|script| !script.get("ScriptName").and_then(Value::as_str).is_some_and(|name| name.eq_ignore_ascii_case(class)));
            dropped |= scripts.len() != before;
        }
    }
    dropped
}

impl ConversionRun {
    /// Overrides each converted base record carrying the base class of an edited script and queues the mod's class; returns receipts.
    pub(crate) fn override_base_script_users(&mut self, edited_scripts: &[String]) -> Result<Vec<String>, FnvScriptingError> {
        let mut receipts = Vec::new();
        if edited_scripts.is_empty() || !self.config.user_mod {
            return Ok(receipts);
        }
        let edited: FxHashSet<String> = edited_scripts.iter().map(|script| script.to_ascii_uppercase()).collect();
        let handles: Vec<OwnedPluginHandle> = self.config.user_mod_base_masters.iter()
            .filter_map(|path| OwnedPluginHandle::load_index(path, self.source.as_str()).ok()).collect();
        let mut seen = FxHashSet::default();
        let mut overridden = 0usize;
        for handle in &handles {
            for signature in SCRIPTED_SIGNATURES {
                let sig = SigCode::from_str(signature).map_err(|error| FnvScriptingError::Setup(error.to_string()))?;
                let keys = crate::source_read::iter_form_keys_of_sig(handle.id(), sig, &self.interner).map_err(|error| FnvScriptingError::Setup(error.to_string()))?;
                for key in keys {
                    let Ok(record) = crate::source_read::read_record_relayout_by_form_key(handle.id(), &key, &self.schema_source, &self.interner, None) else { continue };
                    let Some(script) = record.fields.iter().find(|field| field.sig.as_str() == "SCRI").and_then(|field| match field.value {
                        FieldValue::FormKey(script) => form_key_to_legacy_str(script, &self.interner),
                        _ => None,
                    }) else { continue };
                    let script = script.to_ascii_uppercase();
                    if !edited.contains(&script) || !seen.insert(key) {
                        continue;
                    }
                    match self.override_one_base_script_user(key, &script)? {
                        Ok(()) => overridden += 1,
                        Err(receipt) => receipts.push(receipt),
                    }
                }
            }
        }
        if overridden > 0 || !receipts.is_empty() {
            receipts.push(format!("fnv_base_script_overrides: {overridden} base records re-attached to the mod's edit of their script"));
        }
        Ok(receipts)
    }

    fn override_one_base_script_user(&mut self, source: FormKey, script: &str) -> Result<Result<(), String>, FnvScriptingError> {
        let skip = |reason: &str| Ok(Err(format!("fnv_base_script_override_skipped:{:06X}:{script}: {reason}", source.local)));
        let Some(target) = self.mapper_state.as_ref().and_then(|state| state.source_to_target.get(&source).copied()) else { return skip("the record has no converted target") };
        let Some(converted) = self.read_target_record_if_available(target).map_err(|error| FnvScriptingError::Setup(error.to_string()))? else { return skip("the converted record is unavailable") };
        let suffix = format!("_S_{:06X}", u32::from_str_radix(script.split(':').next().unwrap_or_default(), 16).unwrap_or_default());
        let base_class = converted.fields.iter().find(|field| field.sig.as_str() == "VMAD").and_then(|field| match &field.value {
            FieldValue::Bytes(bytes) => crate::script_references::vmad_script_names(bytes, "").into_iter().find(|name| name.to_ascii_uppercase().ends_with(&suffix)),
            _ => None,
        });
        // The base conversion attaches nothing for an unconverted script.
        let Some(base_class) = base_class else { return skip("the converted record carries no class of that script") };
        let target_text = form_key_to_legacy_str(target, &self.interner).ok_or_else(|| FnvScriptingError::Setup("base record target has no plugin identity".into()))?;
        let plugin = self.interner.resolve(target.plugin).unwrap_or_default().to_string();
        let canonical = format!("{plugin}:{:06X}", target.local);
        let held = esp_authoring_core::plugin_runtime::plugin_handle_read_authoring_record_value_json(self.target_handle_id, &canonical)
            .map_err(|error| FnvScriptingError::Setup(format!("read {canonical}: {error}")))?;
        // The user mod's own override of the record attaches its script through its SCRI.
        if held.is_some() {
            return skip("the user mod overrides the record itself");
        }
        let signature = converted.sig.as_str().to_string();
        crate::target_write::add_record_native(self.target_handle_id, converted, &self.schema_target, &self.interner)
            .map_err(|error| FnvScriptingError::Setup(format!("override {canonical}: {error}")))?;
        let Some(mut record) = esp_authoring_core::plugin_runtime::plugin_handle_read_authoring_record_value_json(self.target_handle_id, &canonical)
            .map_err(|error| FnvScriptingError::Setup(format!("read {canonical}: {error}")))? else { return skip("the override was not written") };
        if let Some(object) = record.as_object_mut() {
            object.entry("signature").or_insert(Value::String(signature));
        }
        drop_script(&mut record, &base_class);
        esp_authoring_core::plugin_runtime::plugin_handle_replace_authoring_record_values(self.target_handle_id, &[record])
            .map_err(|error| FnvScriptingError::Setup(format!("replace {canonical}: {error}")))?;
        self.legacy.fnv_pending_vmad_targets.push((target_text, script.to_string()));
        Ok(Ok(()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_base_record_of_an_edited_script_is_overridden_without_the_base_class() {
        use crate::game::Game;
        use crate::run::{create_run, OwnedPluginHandle, RunConfig, RunError, RunParams};
        use conv_core::plugin::{Plugin, Rec, Sub};
        use conv_legacy_model::formkey_mapper::{MapperOptions, MapperState};
        let temp = tempfile::tempdir().unwrap();
        let record = |sig: [u8; 4], id, fields: Vec<([u8; 4], Vec<u8>)>| Rec {
            sig, form_id: id, flags: 0, version_control: 0, form_version: 0, version2: 0,
            subs: fields.into_iter().map(|(sig, data)| Sub { sig, data }).collect(),
        };
        let z = |text: &str| format!("{text}\0").into_bytes();
        let schr = [&[0u8; 12][..], &0u32.to_le_bytes(), &0u16.to_le_bytes(), &0u16.to_le_bytes()].concat();
        let (script, other_script, npc, other_npc) = (0x13512Cu32, 0x13512Eu32, 0x13512Du32, 0x13512Fu32);
        let scpt = |id: u32, name: &str| record(*b"SCPT", id, vec![(*b"EDID", z(name)), (*b"SCHR", schr.clone()), (*b"SCTX", format!("scn {name}").into_bytes())]);
        let base = Plugin::from_records("FalloutNV.esm", &[], &[
            scpt(script, "NVCCLucullusSCRIPT"),
            scpt(other_script, "OtherScript"),
            record(*b"NPC_", npc, vec![(*b"EDID", z("NVCCLucullus")), (*b"SCRI", script.to_le_bytes().to_vec())]),
            record(*b"NPC_", other_npc, vec![(*b"EDID", z("Other")), (*b"SCRI", other_script.to_le_bytes().to_vec())]),
        ]).unwrap();
        let base_path = temp.path().join("FalloutNV.esm");
        std::fs::write(&base_path, base.bytes()).unwrap();
        let vmad = |class: &str| [&6u16.to_le_bytes()[..], &2u16.to_le_bytes(), &1u16.to_le_bytes(), &(class.len() as u16).to_le_bytes(), class.as_bytes(), &[0], &0u16.to_le_bytes()].concat();
        let converted = Plugin::from_records("FNV.esm", &[], &[
            record(*b"NPC_", npc, vec![(*b"EDID", z("NVCCLucullus")), (*b"VMAD", vmad("FNV_S_13512C"))]),
            record(*b"NPC_", other_npc, vec![(*b"EDID", z("Other")), (*b"VMAD", vmad("FNV_S_13512E"))]),
        ]).unwrap();
        let converted_path = temp.path().join("FNV.esm");
        std::fs::write(&converted_path, converted.bytes()).unwrap();
        let user_mod = Plugin::from_records("Mod.esp", &["FalloutNV.esm"], &[]).unwrap();
        let mod_path = temp.path().join("Mod.esp");
        std::fs::write(&mod_path, user_mod.bytes()).unwrap();
        let source = OwnedPluginHandle::load(&mod_path, "fnv", None).unwrap();
        let target = OwnedPluginHandle::new("Mod.esp", "fo4");
        esp_authoring_core::plugin_runtime::plugin_handle_add_master_no_py(target.id(), "FNV.esm", None).unwrap();
        let converted = OwnedPluginHandle::load(&converted_path, "fo4", None).unwrap();
        let owned = create_run(RunParams { source: Game::Fnv, target: Game::Fo4, source_handle_id: source.id(), target_handle_id: target.id(), master_handle_ids: vec![converted.id()],
            config: RunConfig { output_plugin_name: "Mod.esp".into(), user_mod: true, converted_masters: vec!["FNV.esm".into()], user_mod_base_masters: vec![base_path], ..Default::default() } }).unwrap();
        owned.with(|run| {
            let mut state = MapperState::new([], MapperOptions { output_plugin_name: "Mod.esp".into(), source_plugin_name: "Mod.esp".into(),
                source_master_names: vec!["FalloutNV.esm".into()], ..MapperOptions::default() });
            for local in [npc, other_npc] {
                state.source_to_target.insert(FormKey { local, plugin: run.interner.intern("FalloutNV.esm") }, FormKey { local, plugin: run.interner.intern("FNV.esm") });
            }
            run.mapper_state = Some(state);
            let receipts = run.override_base_script_users(&["13512C:FalloutNV.esm".to_string()]).unwrap();
            assert!(receipts.iter().any(|receipt| receipt.contains("1 base records")), "{receipts:?}");
            assert_eq!(run.legacy.fnv_pending_vmad_targets, vec![("13512D:FNV.esm".to_string(), "13512C:FALLOUTNV.ESM".to_string())]);
            let overridden = esp_authoring_core::plugin_runtime::plugin_handle_read_authoring_record_value_json(run.target_handle_id, "FNV.esm:13512D").unwrap().unwrap();
            assert!(!overridden.to_string().contains("FNV_S_13512C"), "{overridden}");
            assert!(esp_authoring_core::plugin_runtime::plugin_handle_read_authoring_record_value_json(run.target_handle_id, "FNV.esm:13512F").unwrap().is_none());
            Ok::<_, RunError>(())
        }).unwrap();
    }
}
