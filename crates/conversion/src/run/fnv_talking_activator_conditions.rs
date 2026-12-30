//! FNV/FO3 lines spoken through a talking activator: an INFO that names the speaking actor asks the activator FO4 judges
//! for its actor instead ([`speak_through_talking_activator`]), on the raw rows before the dialogue lowering. The actor's
//! placed reference comes from the source ACHRs and ACREs; an actor placed more than once, or whose reference is not
//! converted, keeps the rows and IsActorTalkingThroughActivator stays never-true.

use super::*;
use crate::fnv_legacy_scripting::fnv_conditions::{speak_for_running_quest, speak_through_talking_activator, LEGACY_CTDA_LEN};
use crate::fnv_legacy_scripting::from_run::fnv_read_error;
use serde_json::{json, Value};

const IS_ACTOR_TALKING_THROUGH_ACTIVATOR: u16 = 430;

fn condition_rows(fields: &[Value]) -> Vec<Vec<u8>> {
    fields.iter().filter_map(|field| field.get("CTDA")).map(|row| conv_fnv_scripting::quest_ir::raw_bytes(row).unwrap_or_default()).collect()
}

fn store_condition_rows(fields: &mut [Value], rows: Vec<Vec<u8>>) {
    for (field, row) in fields.iter_mut().filter_map(|field| field.get_mut("CTDA")).zip(rows) {
        *field = json!({ "encoding": "raw-bytes-hex", "hex": hex::encode_upper(row) });
    }
}

fn talks_through_activator(row: &[u8]) -> bool {
    row.len() == LEGACY_CTDA_LEN && u16::from_le_bytes([row[8], row[9]]) == IS_ACTOR_TALKING_THROUGH_ACTIVATOR
}

impl ConversionRun {
    /// Rewrites the INFO payloads' talking-activator rows. Returns (INFOs with an IsActorTalkingThroughActivator row, INFOs that ask the activator).
    pub(super) fn lower_fnv_talking_activator_conditions(&self, infos: &mut [crate::fnv_legacy_scripting::TranslatedRecordPayload]) -> Result<(usize, usize), FnvScriptingError> {
        if !matches!(self.source, Game::Fnv | Game::Fo3) {
            return Ok((0, 0));
        }
        let quest_actors = self.activator_actors_by_quest()?;
        let mut rewritten = 0;
        for fields in infos.iter_mut().filter(|payload| payload.signature == "INFO").filter_map(|payload| payload.translated_record.get_mut("fields").and_then(Value::as_array_mut)) {
            let mut rows = condition_rows(fields);
            if speak_for_running_quest(&mut rows, |quest, actor| quest_actors.get(&(quest, actor)).copied()) {
                store_condition_rows(fields, rows);
                rewritten += 1;
            }
        }
        let mut talking = infos.iter_mut().filter(|payload| payload.signature == "INFO")
            .filter_map(|payload| payload.translated_record.get_mut("fields").and_then(Value::as_array_mut))
            .filter(|fields| condition_rows(fields).iter().any(|row| talks_through_activator(row)))
            .collect::<Vec<_>>();
        if talking.is_empty() {
            return Ok((rewritten, rewritten));
        }
        let quest_lines = rewritten;
        let references = self.single_placed_actor_references()?;
        for fields in &mut talking {
            let mut rows = condition_rows(fields);
            if !speak_through_talking_activator(&mut rows, |actor| references.get(&actor).copied().flatten()) {
                continue;
            }
            store_condition_rows(fields, rows);
            rewritten += 1;
        }
        Ok((talking.len() + quest_lines, rewritten))
    }

    /// (quest, actor base) → the actor reference the quest's stage scripts name with SetTalkingActivatorActor (raw source FormIDs).
    fn activator_actors_by_quest(&self) -> Result<FxHashMap<(u32, u32), u32>, FnvScriptingError> {
        let mut actors = FxHashMap::default();
        let Some(state) = self.mapper_state.as_ref() else { return Ok(actors) };
        let id = |raw: &Vec<u8>| <[u8; 4]>::try_from(raw.as_slice()).ok().map(u32::from_le_bytes);
        for key in crate::source_read::iter_form_keys_of_sig(self.source_handle_id, SigCode(*b"QUST"), &self.interner).map_err(fnv_read_error)? {
            let scripts = self.raw_source(key, "SCTX").iter().map(|text| String::from_utf8_lossy(text).to_ascii_lowercase()).collect::<Vec<_>>();
            let named = scripts.iter().flat_map(|text| text.split("settalkingactivatoractor").skip(1)).filter_map(|rest| rest.trim_start().split(|c: char| !c.is_alphanumeric() && c != '_').next()).collect::<Vec<_>>();
            let Some(quest) = self.source_raw_formid(key).filter(|_| !named.is_empty()) else { continue };
            for raw in self.raw_source(key, "SCRO").iter().filter_map(id) {
                let Some(reference) = state.options.source_form_key_for_raw_formid(raw, &self.interner) else { continue };
                let name = self.raw_source(reference, "EDID").first().map(|name| String::from_utf8_lossy(name).trim_end_matches('\0').to_ascii_lowercase()).unwrap_or_default();
                if !named.contains(&name.as_str()) || !state.source_to_target.contains_key(&reference) {
                    continue;
                }
                if let Some(base) = self.raw_source(reference, "NAME").first().and_then(id) {
                    actors.insert((quest, base), raw);
                }
            }
        }
        Ok(actors)
    }

    /// Each placed actor base (raw source FormID; NPC_ placed as ACHR, CREA as ACRE) → its converted reference's raw
    /// source FormID, `None` when the base is placed more than once.
    fn single_placed_actor_references(&self) -> Result<FxHashMap<u32, Option<u32>>, FnvScriptingError> {
        let Some(state) = self.mapper_state.as_ref() else { return Ok(FxHashMap::default()) };
        let mut references = FxHashMap::default();
        for signature in ["ACHR", "ACRE"] {
            let sig = SigCode::from_str(signature).map_err(|error| FnvScriptingError::Setup(error.to_string()))?;
            for key in crate::source_read::iter_form_keys_of_sig(self.source_handle_id, sig, &self.interner).map_err(fnv_read_error)? {
                let Some(base) = self.raw_source(key, "NAME").first().and_then(|name| <[u8; 4]>::try_from(name.as_slice()).ok()).map(u32::from_le_bytes) else { continue };
                let reference = self.source_raw_formid(key).filter(|_| state.source_to_target.contains_key(&key));
                references.entry(base).and_modify(|single: &mut Option<u32>| *single = None).or_insert(reference);
            }
        }
        Ok(references)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_intercom_line_asks_the_talking_activator_for_its_actor() {
        use conv_core::plugin::{Plugin, Rec, Sub};
        let temp = tempfile::tempdir().unwrap();
        let rec = |sig: [u8; 4], id: u32, fields: Vec<(&[u8; 4], Vec<u8>)>| Rec {
            sig, form_id: id, flags: 0, version_control: 0, form_version: 0, version2: 0,
            subs: fields.into_iter().map(|(sig, data)| Sub { sig: *sig, data }).collect(),
        };
        let z = |text: &str| format!("{text}\0").into_bytes();
        let id = |raw: u32| raw.to_le_bytes().to_vec();
        let ctda = |function: u16, param1: u32| [&[0, 0, 0, 0][..], &1.0_f32.to_le_bytes(), &function.to_le_bytes(), &[0, 0], &param1.to_le_bytes(), &[0; 12]].concat();
        let (gustavo, twins, house, battle, gustavo_placed) = (0x01E379, 0x01E380, 0x01E390, 0x01E392, 0x020680);
        let info = |form_id: u32, actor: u32| rec(*b"INFO", form_id, vec![
            (b"DATA", vec![0, 0, 0, 0]), (b"QSTI", id(0x3126)), (b"TRDT", vec![0u8; 24]), (b"NAM1", z("You are trespassing.")),
            (b"CTDA", ctda(72, actor)), (b"CTDA", ctda(430, 0)),
        ]);
        let panel = rec(*b"INFO", 0x016ED6, vec![
            (b"DATA", vec![0, 0, 0, 0]), (b"QSTI", id(0x3126)), (b"TRDT", vec![0u8; 24]), (b"NAM1", z("I knew you'd make it.")),
            (b"CTDA", ctda(72, house)), (b"CTDA", ctda(56, battle)),
        ]);
        let plugin = Plugin::from_records("Fallout3.esm", &[], &[
            rec(*b"QUST", 0x3126, vec![(b"EDID", z("DialogueTenpennyIntercom")), (b"DATA", vec![0x11, 50, 0, 0, 0, 0, 0, 0])]),
            rec(*b"QUST", battle, vec![(b"EDID", z("Battle")), (b"DATA", vec![0x11, 50, 0, 0, 0, 0, 0, 0]), (b"INDX", vec![10, 0]), (b"QSDT", vec![0]),
                (b"SCTX", z("PanelRef.SetTalkingActivatorActor HouseRef")), (b"SCRO", id(gustavo_placed)), (b"SCRO", id(0x01E391))]),
            rec(*b"ACHR", gustavo_placed, vec![(b"EDID", z("ChiefGustavoRef")), (b"NAME", id(gustavo))]),
            rec(*b"ACHR", 0x01E391, vec![(b"EDID", z("HouseRef")), (b"NAME", id(house))]),
            rec(*b"ACHR", 0x01E381, vec![(b"EDID", z("TwinRefA")), (b"NAME", id(twins))]),
            rec(*b"ACHR", 0x01E382, vec![(b"EDID", z("TwinRefB")), (b"NAME", id(twins))]),
        ]).unwrap();
        let record_bytes = |rec: &Rec| {
            let payload = rec.subs.iter().flat_map(|sub| [&sub.sig[..], &(sub.data.len() as u16).to_le_bytes(), &sub.data].concat()).collect::<Vec<_>>();
            [&rec.sig[..], &(payload.len() as u32).to_le_bytes(), &0u32.to_le_bytes(), &rec.form_id.to_le_bytes(), &[0; 8], &payload].concat()
        };
        let group = |label: [u8; 4], kind: u32, body: Vec<u8>| [&b"GRUP"[..], &((body.len() + 24) as u32).to_le_bytes(), &label, &kind.to_le_bytes(), &[0; 8], &body].concat();
        let topic = rec(*b"DIAL", 0x016E20, vec![(b"EDID", z("TenpennyIntercomTopic")), (b"QSTI", id(0x3126)), (b"FULL", z("Intercom")), (b"DATA", vec![0, 0])]);
        let infos = [info(0x016ED4, gustavo), info(0x016ED5, twins), panel].iter().flat_map(record_bytes).collect::<Vec<_>>();
        let dials = [record_bytes(&topic), group(0x016E20u32.to_le_bytes(), 7, infos)].concat();
        let path = temp.path().join("Fallout3.esm");
        std::fs::write(&path, [plugin.bytes().to_vec(), group(*b"DIAL", 0, dials)].concat()).unwrap();
        let source = OwnedPluginHandle::load(&path, "fo3", None).unwrap();
        let target = OwnedPluginHandle::new("FO3.esm", "fo4");
        let master = OwnedPluginHandle::new("Fallout4.esm", "fo4");
        esp_authoring_core::plugin_runtime::plugin_handle_add_master_native(target.id(), "Fallout4.esm", None).unwrap();
        esp_authoring_core::plugin_runtime::plugin_handle_add_master_native(target.id(), "XDI.esm", None).unwrap();
        let xdi = OwnedPluginHandle::new("XDI.esm", "fo4");
        let owned = create_run(RunParams { source: Game::Fo3, target: Game::Fo4, source_handle_id: source.id(),
            target_handle_id: target.id(), master_handle_ids: vec![master.id(), xdi.id()], config: RunConfig {
                output_plugin_name: "FO3.esm".into(), target_master_names: vec!["Fallout4.esm".into(), "XDI.esm".into()], preserve_source_ids: true, ..Default::default()
            } }).unwrap();
        owned.with(|run| {
            run.translate().unwrap();
            run.run_fnv_legacy_scripting_from_deferred("B21", "Fallout3.esm", temp.path().to_str().unwrap()).unwrap();
            let warnings = run.warnings.iter().filter_map(|warning| run.interner.resolve(*warning)).collect::<Vec<_>>();
            assert!(warnings.iter().any(|warning| warning.starts_with("fnv_talking_activator_conditions: 2 of 3 INFOs")), "{warnings:?}");
            let rows = |local: u32| esp_authoring_core::plugin_runtime::plugin_handle_read_raw_subrecords_no_py(target.id(), &format!("FO3.esm:{local:06X}"), "CTDA").unwrap();
            let placed = |key: &str| run.mapper_state.as_ref().unwrap().source_to_target.get(&parse_legacy_form_key_text(key, &run.interner).unwrap()).unwrap().local;
            let gustavo_ref = placed("020680:Fallout3.esm");
            let asks = rows(0x016ED4);
            assert_eq!((u16::from_le_bytes([asks[0][8], asks[0][9]]), u32::from_le_bytes(asks[0][12..16].try_into().unwrap()) & 0x00FF_FFFF), (370, gustavo_ref));
            let said = rows(0x016ED6);
            assert_eq!((u16::from_le_bytes([said[0][8], said[0][9]]), u32::from_le_bytes(said[0][12..16].try_into().unwrap()) & 0x00FF_FFFF), (370, placed("01E391:Fallout3.esm")));
            assert_eq!(asks[1], crate::fnv_legacy_scripting::fnv_conditions::constant_row(0, true));
            Ok::<_, RunError>(())
        }).unwrap();
    }
}
