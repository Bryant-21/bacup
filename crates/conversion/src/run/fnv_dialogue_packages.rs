//! FNV/FO3 Dialogue packages (`PKDT` type 15) targeting a placed actor or talking activator: the actor walks to the target
//! and starts the package's topic. The lowering is a Travel, which ends on arrival, so the package fragment's End starts
//! the conversation ([`conv_fnv_scripting::package::DialogueStart`]). This pass picks those packages and allocates each
//! one's guard GLOB; force greets to the player belong to the packages lowering, and packages it cannot start are counted
//! by reason in one log line.

use super::*;
use conv_core::converter_ids::ConverterKey;
use conv_fnv_scripting::package::{DialogueStart, DIALOGUE_START_KEY, PKDT_MUST_COMPLETE, PKDT_ONCE_PER_DAY};
use esp_authoring_core::plugin_runtime as runtime;
use serde_json::Value;

const LEGACY_PLAYER_REF: u32 = 0x14;
const TARGET_SPECIFIC_REFERENCE: u32 = 0;

fn u32_at(row: &[u8], at: usize) -> u32 {
    row.get(at..at + 4).map_or(0, |bytes| u32::from_le_bytes(bytes.try_into().unwrap()))
}

enum Outcome {
    /// Not an NPC-target Dialogue package (not type 15, or it targets the player).
    NotApplicable,
    LeftOut(&'static str),
    Starts { target: FormKey, target_is_activator: bool, topic: FormKey, flags: u32, distance: i32 },
}

impl ConversionRun {
    pub(super) fn raw_source(&self, key: FormKey, signature: &str) -> Vec<Vec<u8>> {
        runtime::plugin_handle_read_raw_subrecords_no_py(self.source_handle_id, &crate::source_read::form_key_to_read_str(&key, &self.interner), signature).unwrap_or_default()
    }

    fn dialogue_outcome(&self, package: FormKey) -> Outcome {
        let first = |signature: &str| self.raw_source(package, signature).into_iter().next();
        let Some(pkdt) = first("PKDT").filter(|pkdt| pkdt.len() >= 8 && pkdt[4] == 15) else { return Outcome::NotApplicable };
        let Some(ptdt) = first("PTDT").filter(|ptdt| ptdt.len() >= 12) else { return Outcome::LeftOut("no target") };
        if u32_at(&ptdt, 0) != TARGET_SPECIFIC_REFERENCE {
            return Outcome::LeftOut("the target is not a specific reference");
        }
        let target_raw = u32_at(&ptdt, 4);
        if target_raw & 0x00FF_FFFF == LEGACY_PLAYER_REF {
            return Outcome::NotApplicable;
        }
        let Some(options) = self.mapper_state.as_ref().map(|state| &state.options) else { return Outcome::LeftOut("no mapper state") };
        let Some(target) = options.source_form_key_for_raw_formid(target_raw, &self.interner) else { return Outcome::LeftOut("the target reference is unresolved") };
        let signature = |key: &FormKey| crate::source_read::read_record_relayout_by_form_key(self.source_handle_id, key, &self.schema_source, &self.interner, None).map(|record| record.sig.as_str().to_string()).unwrap_or_default();
        let target_is_activator = match signature(&target).as_str() {
            "ACHR" | "ACRE" => false,
            "REFR" if self.raw_source(target, "NAME").first().and_then(|name| options.source_form_key_for_raw_formid(u32_at(name, 0), &self.interner)).is_some_and(|base| signature(&base) == "TACT") => true,
            _ => return Outcome::LeftOut("nobody to talk to at the target"),
        };
        let topic_raw = first("PKDD").filter(|pkdd| pkdd.len() >= 8).map_or(0, |pkdd| u32_at(&pkdd, 4));
        if topic_raw == 0 {
            return Outcome::LeftOut("no topic");
        }
        let Some(topic) = options.source_form_key_for_raw_formid(topic_raw, &self.interner) else { return Outcome::LeftOut("the topic is unresolved") };
        Outcome::Starts { target, target_is_activator, topic, flags: u32_at(&pkdt, 0), distance: ptdt.get(8..12).map_or(0, |bytes| i32::from_le_bytes(bytes.try_into().unwrap())) }
    }

    /// Attaches [`DIALOGUE_START_KEY`] to each package payload that can start its conversation and writes its guard GLOB.
    pub(super) fn attach_dialogue_starts(&mut self, packages: &mut [(Value, String)]) -> Result<(), FnvScriptingError> {
        let tag = self.legacy_name_tag();
        let (mut records, mut started) = (Vec::new(), 0usize);
        let mut left_out = BTreeMap::<&'static str, usize>::new();
        for (payload, key) in packages.iter_mut() {
            let Ok(source) = parse_legacy_form_key_text(key, &self.interner) else { continue };
            let (target, target_is_activator, topic, flags, distance) = match self.dialogue_outcome(source) {
                Outcome::NotApplicable => continue,
                Outcome::LeftOut(reason) => {
                    *left_out.entry(reason).or_default() += 1;
                    continue;
                }
                Outcome::Starts { target, target_is_activator, topic, flags, distance } => (target, target_is_activator, topic, flags, distance),
            };
            let (Some(target), Some(topic)) = (form_key_to_legacy_str(target, &self.interner), form_key_to_legacy_str(topic, &self.interner)) else {
                *left_out.entry("the target or topic has no legacy key").or_default() += 1;
                continue;
            };
            let key = ConverterKey::new("GLOB.dlg_start", self.source_form(source));
            self.new_global(&format!("B21_{tag}_DlgStart_{:06X}", source.local), false, &key, &mut records)?;
            let guard = form_key_to_legacy_str(super::fnv_condition_state::keyed_source(&key, &self.interner), &self.interner).unwrap_or_default();
            let start = DialogueStart {
                target, target_is_activator, topic, guard,
                once_per_day: flags & PKDT_ONCE_PER_DAY != 0, must_complete: flags & PKDT_MUST_COMPLETE != 0, distance,
            };
            payload[DIALOGUE_START_KEY] = start.to_json();
            started += 1;
        }
        if !records.is_empty() {
            crate::target_write::add_placed_raw_records_native(self.target_handle_id, records)
                .map_err(|error| FnvScriptingError::Setup(format!("dialogue start guards: add records: {error}")))?;
        }
        let left: usize = left_out.values().sum();
        let reasons = left_out.iter().map(|(reason, count)| format!("{count} {reason}")).collect::<Vec<_>>().join(", ");
        let line = format!("fnv_dialogue_packages: {started} NPC-target Dialogue packages start their conversation; {left} left out{}", if left == 0 { String::new() } else { format!(" ({reasons})") });
        let symbol = self.interner.intern(&line);
        self.warnings.push(symbol);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_fo3_npc_target_dialogue_package_with_a_tclt_chain_starts_its_conversation() {
        use conv_core::plugin::{Plugin, Rec, Sub};
        let temp = tempfile::tempdir().unwrap();
        let rec = |sig: [u8; 4], id: u32, fields: Vec<(&[u8; 4], Vec<u8>)>| Rec {
            sig, form_id: id, flags: 0, version_control: 0, form_version: 0, version2: 0,
            subs: fields.into_iter().map(|(sig, data)| Sub { sig: *sig, data }).collect(),
        };
        let z = |text: &str| format!("{text}\0").into_bytes();
        let id = |raw: u32| raw.to_le_bytes().to_vec();
        let pack = |form_id: u32, name: &str, pkdt: &str, target: u32, topic: u32| rec(*b"PACK", form_id, vec![
            (b"EDID", z(name)), (b"PKDT", hex::decode(pkdt).unwrap()),
            (b"PTDT", [0u32.to_le_bytes(), target.to_le_bytes(), 50u32.to_le_bytes(), [0; 4]].concat()),
            (b"PKDD", [&[0, 0, 0xC8, 0x42][..], &topic.to_le_bytes(), &[0, 0, 1, 0, 0, 0], &[0; 10]].concat()),
        ]);
        let info = |form_id: u32, tclt: Option<u32>| {
            let mut fields = vec![(b"DATA", vec![1, 0, 8, 0]), (b"QSTI", id(0x14E85)), (b"TRDT", vec![0u8; 24]), (b"NAM1", z("Get out of my way."))];
            fields.extend(tclt.map(|topic| (b"TCLT", id(topic))));
            rec(*b"INFO", form_id, fields)
        };
        let plugin = Plugin::from_records("Fallout3.esm", &[], &[
            rec(*b"QUST", 0x14E85, vec![(b"EDID", z("CG03")), (b"DATA", vec![0x11, 50, 0, 0, 0, 0, 0, 0])]),
            rec(*b"ACHR", 0x01CE27, vec![(b"EDID", z("CG03ButchREF")), (b"NAME", id(0x1CE20))]),
            rec(*b"TACT", 0x031D47, vec![(b"EDID", z("CG02DinerIntercom"))]),
            rec(*b"REFR", 0x031D48, vec![(b"EDID", z("CG02DinerIntercomREF")), (b"NAME", id(0x031D47))]),
            rec(*b"STAT", 0x031D50, vec![(b"EDID", z("Wall"))]),
            rec(*b"REFR", 0x031D51, vec![(b"EDID", z("WallREF")), (b"NAME", id(0x031D50))]),
            pack(0x0854FD, "CG03AmataButchConv", "041400000f89000000007630", 0x01CE27, 0x0854F6),
            pack(0x0854FE, "CG03AmataButchNoTopic", "041400000f89000000007630", 0x01CE27, 0),
            pack(0x031D49, "CG02DadTalkToJonasOnIntercom", "041000000f89000000007630", 0x031D48, 0x0854F6),
            pack(0x031D52, "TalksToAWall", "041000000f89000000007630", 0x031D51, 0x0854F6),
            pack(0x0854FF, "CG03AmataGreetsPlayer", "041400000f89000000007630", 0x14, 0x0854F6),
        ]).unwrap();
        let record_bytes = |rec: &Rec| {
            let payload = rec.subs.iter().flat_map(|sub| [&sub.sig[..], &(sub.data.len() as u16).to_le_bytes(), &sub.data].concat()).collect::<Vec<_>>();
            [&rec.sig[..], &(payload.len() as u32).to_le_bytes(), &0u32.to_le_bytes(), &rec.form_id.to_le_bytes(), &[0; 8], &payload].concat()
        };
        let group = |label: [u8; 4], kind: u32, body: Vec<u8>| [&b"GRUP"[..], &((body.len() + 24) as u32).to_le_bytes(), &label, &kind.to_le_bytes(), &[0; 8], &body].concat();
        let topic = rec(*b"DIAL", 0x0854F6, vec![(b"EDID", z("CG03BullyIntroConv")), (b"QSTI", id(0x14E85)), (b"FULL", z("CG03BullyIntroConv")), (b"DATA", vec![1, 0])]);
        let infos = [info(0x0854F7, Some(0x0854F6)), info(0x0854F8, Some(0x0854F6)), info(0x0854FA, None)].iter().flat_map(record_bytes).collect::<Vec<_>>();
        let dials = [record_bytes(&topic), group(0x0854F6u32.to_le_bytes(), 7, infos)].concat();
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
            assert!(warnings.contains(&"fnv_dialogue_packages: 2 NPC-target Dialogue packages start their conversation; 2 left out (1 no topic, 1 nobody to talk to at the target)"), "{warnings:?}");
            let psc = source_vfs::read_to_string(temp.path().join("Scripts/Source/User/PF_B21_0854FD.psc")).expect("the package fragment is written");
            assert!(psc.contains("Fusion:Geck.StartConversation(akActor, DialogueTarget_01CE27, Topic_0854F6)"), "{psc}");
            let intercom = source_vfs::read_to_string(temp.path().join("Scripts/Source/User/PF_B21_031D49.psc")).expect("the intercom's fragment is written");
            assert!(intercom.contains("ObjectReference Property DialogueTarget_031D48 Auto Const") && intercom.contains("Fusion:Geck.SayToActor(akActor, Topic_0854F6, DialogueTarget_031D48)"), "{intercom}");
            assert!(psc.contains("Fragment_End") && !psc.contains("WatchConversationEnd"), "{psc}");
            assert!(psc.contains("GlobalVariable Property DialogueGuard Auto Const") && psc.contains("DialogueGuard.GetValue()") && !psc.contains("GetFormFromFile"), "{psc}");
            let guard = esp_authoring_core::plugin_runtime::plugin_handle_find_record_object_id_by_editor_id_no_py(target.id(), "GLOB", "B21_FO3_DlgStart_0854FD").unwrap().expect("the guard GLOB");
            let key = ConverterKey::new("GLOB.dlg_start", "fallout3.esm:0854FD");
            let state = run.mapper_state.as_ref().unwrap();
            assert_eq!(state.converter_ids.get(&key).map(|entry| entry.object_id), Some(guard));
            let source = super::super::fnv_condition_state::keyed_source(&key, &run.interner);
            assert_eq!(state.source_to_target.get(&parse_legacy_form_key_text(&form_key_to_legacy_str(source, &run.interner).unwrap(), &run.interner).unwrap()).map(|target| target.local), Some(guard));
            assert!(!temp.path().join("Scripts/Source/User/PF_B21_0854FE.psc").exists() && !temp.path().join("Scripts/Source/User/PF_B21_0854FF.psc").exists());
            Ok::<_, RunError>(())
        }).unwrap();
    }
}
