//! Runner quest for a converted user mod's xNVSE script runner files (`nvse/plugins/scripts/gr_*.txt`, `ln_*.txt`): one
//! start-game quest `B21_<tag>_Runner` whose script runs them ([`conv_fnv_scripting::runner`] has the order and the
//! lowering). Form names bind to converted masters' records by EditorID; the mod's own records win.

use super::*;
use super::fnv_condition_state::{quest_vmad, vmad_object};
use crate::fnv_legacy_scripting::runner;
use conv_codecs::vmad::Value as VmadValue;
use conv_core::converter_ids::ConverterKey;
use serde_json::{json, Map, Value};

fn zstring(text: &str) -> Vec<u8> {
    text.bytes().chain([0]).collect()
}

fn legacy_text(rendered: &str) -> Option<String> {
    let (plugin, local) = rendered.rsplit_once(':')?;
    Some(format!("{local}:{plugin}"))
}

/// Sets the NW/SE cell coordinates in a WRLD's `MNAM`; false without that struct.
fn set_map_bounds(record: &mut Record, bounds: &runner::MapBounds, interner: &StringInterner) -> bool {
    let Some(FieldValue::Struct(members)) = record.fields.iter_mut().find(|entry| entry.sig.as_str() == "MNAM").map(|entry| &mut entry.value) else { return false };
    let mut set = 0;
    for (name, value) in members.iter_mut() {
        let new = match interner.resolve(*name) {
            Some(name) if name.ends_with("nw_cell_x") => bounds.nw.0,
            Some(name) if name.ends_with("nw_cell_y") => bounds.nw.1,
            Some(name) if name.ends_with("se_cell_x") => bounds.se.0,
            Some(name) if name.ends_with("se_cell_y") => bounds.se.1,
            _ => continue,
        };
        *value = FieldValue::Int(i64::from(new));
        set += 1;
    }
    set == 4
}

impl ConversionRun {
    /// Symbols (SCRO-style payload) for the `wanted` names that a converted master or the mod's own records define.
    pub(super) fn runner_symbols(&mut self, wanted: &std::collections::BTreeSet<String>) -> Result<Value, FnvScriptingError> {
        let mut symbols = Map::new();
        let mut mapped = Map::new();
        let masters: Vec<u64> = self.target_master_handles().map(|(_, handle)| handle).collect();
        for handle in masters {
            let index = esp_authoring_core::plugin_runtime::plugin_handle_record_eid_index_native(handle).unwrap_or_default();
            for name in wanted {
                if symbols.contains_key(name) {
                    continue;
                }
                let Some(text) = index.get(name).and_then(|keys| keys.first()).and_then(|key| legacy_text(key)) else { continue };
                let Ok(key) = parse_legacy_form_key_text(&text, &self.interner) else { continue };
                let Some(record) = self.read_target_record_if_available(key).ok().flatten() else { continue };
                symbols.insert(name.clone(), json!({"form_key": text, "signature": record.sig.as_str()}));
                mapped.insert(text.clone(), Value::String(text));
            }
        }
        let own = crate::source_read::collect_eid_index(self.source_handle_id, &self.schema_source, &self.interner)
            .map_err(crate::fnv_legacy_scripting::from_run::fnv_read_error)?;
        for (eid, key, signature) in own {
            let Some(name) = self.interner.resolve(eid).map(str::to_ascii_lowercase).filter(|name| wanted.contains(name)) else { continue };
            let Some(target) = self.mapper_state.as_ref().and_then(|state| state.source_to_target.get(&key).copied()) else { continue };
            let (Some(source_text), Some(target_text)) = (form_key_to_legacy_str(key, &self.interner), form_key_to_legacy_str(target, &self.interner)) else { continue };
            symbols.insert(name, json!({"form_key": source_text, "signature": signature.as_str()}));
            mapped.insert(source_text, Value::String(target_text));
        }
        Ok(json!({"eid": "Runner", "fields": [], "__source_form_symbols": symbols, "__mapped_form_keys": mapped}))
    }

    /// Writes `bounds` into the MNAM of the converted WRLD the name binds to (an override when a master owns it).
    /// False when the name is no WRLD the run can read, so the call stays a run-time Fusion:hNVSE one.
    fn bake_map_bounds(&mut self, context: &Value, bounds: &runner::MapBounds) -> bool {
        let symbol = &context["__source_form_symbols"][bounds.world.to_ascii_lowercase()];
        if symbol["signature"].as_str() != Some("WRLD") {
            return false;
        }
        let Some(source_text) = symbol["form_key"].as_str() else { return false };
        let Some(target_text) = context["__mapped_form_keys"][source_text].as_str() else { return false };
        let Ok(key) = parse_legacy_form_key_text(target_text, &self.interner) else { return false };
        let Some(mut record) = self.read_target_record_if_available(key).ok().flatten() else { return false };
        if !set_map_bounds(&mut record, bounds, &self.interner) {
            return false;
        }
        let own = self.interner.resolve(key.plugin).is_some_and(|plugin| plugin.eq_ignore_ascii_case(&self.config.output_plugin_name));
        let written = if own {
            crate::target_write::replace_record_native(self.target_handle_id, record, &self.schema_target, &self.interner)
        } else {
            crate::target_write::add_record_native(self.target_handle_id, record, &self.schema_target, &self.interner)
        };
        written.is_ok()
    }

    /// UDF scripts the runner files run through `CompileScript`: `(FNVUDF:<name>, source)`; a file that does not lower is a warning.
    pub(super) fn prepare_fnv_udfs(&mut self, mod_prefix: &str, source_plugin: &str) -> Result<Vec<(String, String)>, FnvScriptingError> {
        if self.config.fnv_udf_files.is_empty() || !matches!(self.source, Game::Fnv | Game::Fo3) {
            return Ok(Vec::new());
        }
        let files = self.config.fnv_udf_files.clone();
        let context = self.runner_symbols(&runner::identifiers_in(files.iter().map(|file| file.text.as_str())))?;
        let owner = format!("000800:{source_plugin}");
        let mut scripts = Vec::new();
        for file in &files {
            match crate::fnv_legacy_scripting::script_synthesizer::translate_udf_text(&file.text, &context, mod_prefix, &owner, &file.class_name) {
                Ok(script) => {
                    let summary = format!("fnv_udf: {} converted, {} bound form(s), {} statement(s) unconverted", file.class_name, script.properties.len(), script.losses);
                    self.warnings.push(self.interner.intern(&summary));
                    scripts.push((file.class_name.clone(), script.body));
                }
                Err(error) => {
                    let summary = format!("fnv_udf: {} was not converted: {error}", file.class_name);
                    self.warnings.push(self.interner.intern(&summary));
                }
            }
        }
        Ok(scripts)
    }

    pub(super) fn prepare_fnv_runner(&mut self, mod_prefix: &str, source_plugin: &str) -> Result<Option<(String, String)>, FnvScriptingError> {
        if self.config.fnv_runner_files.is_empty() || !matches!(self.source, Game::Fnv | Game::Fo3) {
            return Ok(None);
        }
        let mut files = self.config.fnv_runner_files.clone();
        let class = format!("B21_{}_Runner", self.legacy_name_tag());
        let setup = |error: String| FnvScriptingError::Setup(format!("{class}: {error}"));
        let context = self.runner_symbols(&runner::identifiers(&files))?;
        let baked = runner::take_map_bounds(&mut files, |bounds| self.bake_map_bounds(&context, bounds));
        if !baked.is_empty() {
            let summary = format!("fnv_runner: {} SetWorldspaceMapBounds call(s) baked into their WRLD map data", baked.len());
            self.warnings.push(self.interner.intern(&summary));
        }
        let eyes = runner::take_race_eyes(&mut files, |call| self.bake_race_eyes(&context, call));
        if !eyes.is_empty() {
            let summary = format!("fnv_runner: {} GenericAddForm race-eyes call(s) baked into head parts", eyes.len());
            self.warnings.push(self.interner.intern(&summary));
        }
        let owner = format!("000800:{source_plugin}");
        let Some(script) = runner::translate(&files, &context, mod_prefix, &class, &owner) else { return Ok(None) };
        let mut properties = Vec::new();
        for property in &script.properties {
            let Some(text) = property.target_form_key.as_deref() else { continue };
            let Ok(key) = parse_legacy_form_key_text(text, &self.interner) else { continue };
            if let Ok(raw) = encode_form_key_for_handle(self.target_handle_id, key, &self.interner) {
                properties.push((property.papyrus_name.clone(), VmadValue::Object(vmad_object(raw))));
            }
        }
        let bound = properties.len();
        let key = self.allocate_keyed(&ConverterKey::new("QUST.singleton", "runner")).map_err(setup)?;
        let raw = encode_form_key_for_handle(self.target_handle_id, key, &self.interner).map_err(|error| setup(error.to_string()))?;
        // DNAM: Start Game Enabled + Starts Enabled, as vanilla start-game quests write.
        let mut dnam = 0x0011u16.to_le_bytes().to_vec();
        dnam.extend([0, 0]);
        dnam.extend(0f32.to_le_bytes());
        dnam.extend([0; 4]);
        crate::target_write::add_placed_raw_records_native(
            self.target_handle_id,
            vec![crate::target_write::PlacedRawRecord {
                signature: "QUST".into(),
                form_id: raw,
                subrecords: vec![("EDID".into(), zstring(&class)), ("VMAD".into(), quest_vmad(&class, properties)), ("DNAM".into(), dnam), ("NEXT".into(), Vec::new()), ("ANAM".into(), 0u32.to_le_bytes().to_vec())],
                placement: ExistingAuthoringRecordPlacement::TopLevel,
            }],
        )
        .map_err(|error| setup(format!("add record: {error}")))?;
        let summary = format!("fnv_runner: {} file(s) in {class}, {bound} bound form(s), {} statement(s) unconverted", files.len(), script.losses);
        self.warnings.push(self.interner.intern(&summary));
        Ok(Some((class, script.psc)))
    }
}
