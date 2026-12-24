//! London copies Fallout 4's generic dialogue (settler greetings, vendor and rumour lines, scavenger barks) with the same
//! conditions, but records it only for its own voice types. Beside the Commonwealth, a Commonwealth speaker then picks the
//! silent copy at random. A line any speaker can match keeps its conditions behind a guard: the speaker has one of London's
//! voices, is on London's human race, or has a vanilla voice that has a recording of the line.

use std::collections::{BTreeMap, HashMap, HashSet};

use bytes::Bytes;
use conv_core::converter_ids::{ConverterIds, ConverterKey};
use esp_authoring_core::plugin_api::Plugin;
use esp_authoring_core::plugin_runtime::{ParsedItem, ParsedSubrecord, effective_subrecords_for_record, plugin_handle_store_ref};
use serde::Serialize;
use serde_json::json;

use crate::window_ids::WindowIds;

pub const VOICE_LIST: &str = "FOLON_LondonVoices";

const GET_IS_RACE: u16 = 69;
const GET_IN_FACTION: u16 = 71;
const GET_IS_ID: u16 = 72;
const GET_IS_VOICE_TYPE: u16 = 426;
const HAS_KEYWORD: u16 = 560;
const GET_IS_ALIAS_REF: u16 = 566;
const PLAYER: u32 = 0x14;
const SCENE: u8 = 2;
const SHARED_INFO: u16 = 99;
/// Subrecords that follow an INFO's conditions; the guard goes before the first when the line has none.
const AFTER_CONDITIONS: [&str; 14] = ["TSCE", "INTV", "ALFA", "INCC", "ONAM", "GREE", "TIQS", "RNAM", "ANAM", "MODQ", "CIS1", "CIS2", "NAM0", "INAM"];

#[derive(Debug, Default, Serialize)]
pub struct VoiceGuard {
    pub list: u32,
    /// Guarded lines per quest EditorID (`<raw id>` for a quest of the master).
    pub guarded: BTreeMap<String, usize>,
}

struct Ctda<'a>(&'a [u8]);

impl Ctda<'_> {
    fn or(&self) -> bool {
        self.0[0] & 0x01 != 0
    }
    fn function(&self) -> u16 {
        u16::from_le_bytes([self.0[8], self.0[9]])
    }
    fn param(&self) -> u32 {
        u32::from_le_bytes(self.0[12..16].try_into().unwrap())
    }
    /// `== 1` (or `!= 0`) on the subject, against a value rather than a global.
    fn requires_true(&self) -> bool {
        let value = f32::from_le_bytes(self.0[4..8].try_into().unwrap());
        let on_subject = self.0[20..24] == [0; 4];
        on_subject && self.0[0] & 0x04 == 0 && matches!((self.0[0] >> 5, value), (0, 1.0) | (1, 0.0))
    }
}

fn conditions(subs: &[ParsedSubrecord]) -> Vec<Vec<u8>> {
    subs.iter().filter(|sub| sub.signature == "CTDA" && sub.data.len() >= 32).map(|sub| sub.data.to_vec()).collect()
}

fn u32_of(sub: Option<&ParsedSubrecord>) -> Option<u32> {
    Some(u32::from_le_bytes(sub?.data.get(..4)?.try_into().ok()?))
}

struct Quest {
    eid: String,
    conditions: Vec<Vec<u8>>,
    /// Aliases filled from a master quest's alias: they can hold a Commonwealth actor.
    external: HashSet<u32>,
}

struct Info {
    dial: u32,
    conditions: Vec<Vec<u8>>,
    group: Option<u32>,
    voice_of: Option<u32>,
}

struct Scan {
    own: u32,
    quests: HashMap<u32, Quest>,
    dials: HashMap<u32, (u32, u8, u16)>,
    infos: Vec<(u32, Info)>,
    lists: HashMap<u32, Vec<u32>>,
    voices: Vec<u32>,
}

impl Scan {
    fn is_own(&self, raw: u32) -> bool {
        raw >> 24 == self.own
    }

    /// A condition only a London actor (or the player) passes.
    fn london_only(&self, c: &Ctda, quest: Option<&Quest>) -> bool {
        if !c.requires_true() {
            return false;
        }
        let param = c.param();
        match c.function() {
            GET_IS_ID if param == PLAYER => true,
            GET_IS_ID | GET_IN_FACTION | GET_IS_RACE | HAS_KEYWORD => self.is_own(param) && !self.lists.contains_key(&param),
            GET_IS_VOICE_TYPE => match self.lists.get(&param) {
                Some(members) => members.iter().all(|voice| self.is_own(*voice)),
                None => self.is_own(param),
            },
            GET_IS_ALIAS_REF => quest.is_some_and(|quest| !quest.external.contains(&param)),
            _ => false,
        }
    }

    /// Some AND term (an OR run) that only London actors pass.
    fn tied(&self, conditions: &[Vec<u8>], quest: Option<&Quest>) -> bool {
        let mut run_tied = true;
        for data in conditions {
            let c = Ctda(data);
            run_tied &= self.london_only(&c, quest);
            if !c.or() {
                if run_tied {
                    return true;
                }
                run_tied = true;
            }
        }
        false
    }
}

fn scan(items: &[ParsedItem], topic: u32, out: &mut Scan) {
    for item in items {
        match item {
            ParsedItem::Group(group) => scan(&group.children, if group.group_type == 7 { u32::from_le_bytes(group.label) } else { topic }, out),
            ParsedItem::Record(record) => {
                let subs = effective_subrecords_for_record(record);
                let find = |sig: &str| subs.iter().find(|sub| sub.signature == sig);
                match record.signature.as_str() {
                    "QUST" => {
                        let eid = find("EDID").map(|sub| String::from_utf8_lossy(&sub.data).trim_end_matches('\0').to_owned()).unwrap_or_default();
                        let head = subs.iter().position(|sub| sub.signature == "NEXT").unwrap_or(subs.len());
                        let mut external = HashSet::new();
                        let mut alias = None;
                        for sub in subs.iter() {
                            match sub.signature.as_str() {
                                "ALST" | "ALLS" | "ALCS" => alias = u32_of(Some(sub)),
                                "ALEQ" if u32_of(Some(sub)).is_some_and(|quest| quest >> 24 != out.own) => external.extend(alias),
                                _ => {}
                            }
                        }
                        out.quests.insert(record.form_id, Quest { eid, conditions: conditions(&subs[..head]), external });
                    }
                    "DIAL" => {
                        let data = find("DATA").map(|sub| sub.data.clone()).unwrap_or_default();
                        if let (Some(quest), [_, category, a, b, ..]) = (u32_of(find("QNAM")), &data[..]) {
                            out.dials.insert(record.form_id, (quest, *category, u16::from_le_bytes([*a, *b])));
                        }
                    }
                    "INFO" => {
                        let shared = u32_of(find("DNAM"));
                        let voice_of = if shared.is_some() { shared } else { find("TRDA").map(|_| record.form_id) };
                        let info = Info { dial: topic, conditions: conditions(&subs), group: u32_of(find("GNAM")), voice_of };
                        out.infos.push((record.form_id, info));
                    }
                    "FLST" if record.form_id >> 24 == out.own => {
                        out.lists.insert(record.form_id, subs.iter().filter(|sub| sub.signature == "LNAM").filter_map(|sub| u32_of(Some(sub))).collect());
                    }
                    "VTYP" if record.form_id >> 24 == out.own => out.voices.push(record.form_id),
                    _ => {}
                }
            }
        }
    }
}

fn condition(function: u16, param: u32, or: bool) -> ParsedSubrecord {
    let mut data = vec![0u8; 32];
    data[0] = u8::from(or);
    data[4..8].copy_from_slice(&1.0f32.to_le_bytes());
    data[8..10].copy_from_slice(&function.to_le_bytes());
    data[12..16].copy_from_slice(&param.to_le_bytes());
    data[28..32].copy_from_slice(&u32::MAX.to_le_bytes());
    ParsedSubrecord { signature: "CTDA".into(), data: Bytes::from(data), semantic_type: None }
}

/// Guards every line of `plugin` that a speaker outside London can match (see the module docs). `recorded(id)` names the voice
/// folders holding a recording of the plugin's INFO `id` (raw); `vanilla_voices` maps a master voice type's folder name
/// (lowercase EditorID) to its raw id. Adds [`VOICE_LIST`], keyed `FLST.singleton|FOLON_LondonVoices`.
pub fn guard(
    plugin: &Plugin,
    recorded: &dyn Fn(u32) -> Vec<String>,
    vanilla_voices: &HashMap<String, u32>,
    human_race: Option<u32>,
    converter_ids: &mut ConverterIds,
) -> Result<VoiceGuard, String> {
    let error = |e: esp_authoring_core::error::EspError| e.to_string();
    let own = plugin.masters().map_err(error)?.len() as u32;
    let mut found = Scan { own, quests: HashMap::new(), dials: HashMap::new(), infos: Vec::new(), lists: HashMap::new(), voices: Vec::new() };
    {
        let store = plugin_handle_store_ref().lock().map_err(|_| "plugin handle store poisoned".to_string())?;
        let slot = store.get(&plugin.handle()).ok_or("the plugin handle is gone")?;
        scan(&slot.parsed.root_items, 0, &mut found);
    }
    let groups: HashMap<u32, &Info> = found.infos.iter().map(|(id, info)| (*id, info)).collect();
    let mut report = VoiceGuard::default();
    let mut guarded: HashMap<u32, Vec<u32>> = HashMap::new();
    for (id, info) in &found.infos {
        let Some(&(quest_id, category, subtype)) = found.dials.get(&info.dial) else { continue };
        let Some(voice_of) = info.voice_of else { continue };
        if category == SCENE || subtype == SHARED_INFO || !found.is_own(voice_of) {
            continue;
        }
        let quest = found.quests.get(&quest_id);
        let group = info.group.and_then(|group| groups.get(&group));
        if [Some(&info.conditions), quest.map(|quest| &quest.conditions), group.map(|group| &group.conditions)]
            .into_iter()
            .flatten()
            .any(|conditions| found.tied(conditions, quest))
        {
            continue;
        }
        let mut voices: Vec<u32> = recorded(voice_of).iter().filter_map(|folder| vanilla_voices.get(folder).copied()).collect();
        voices.sort_unstable();
        voices.dedup();
        guarded.insert(*id, voices);
        *report.guarded.entry(quest.map_or_else(|| format!("{quest_id:08X}"), |quest| quest.eid.clone())).or_default() += 1;
    }
    if guarded.is_empty() {
        return Ok(report);
    }

    let mut ids = WindowIds::after_run(plugin.handle(), converter_ids, plugin.name())?;
    report.list = ids.take_keyed(converter_ids, &ConverterKey::new("FLST.singleton", VOICE_LIST))?;
    let list = (own << 24) | report.list;
    let reference = |raw: u32| json!({"reference": {"plugin": plugin.name(), "object_id": format!("{:06X}", raw & 0x00FF_FFFF)}});
    let members: Vec<_> = found.voices.iter().map(|voice| json!({"FormID": reference(*voice)})).collect();
    let record = json!({"signature": "FLST", "form_id": format!("{:06X}", report.list), "form_version": 131, "eid": VOICE_LIST, "fields": members});
    plugin.upsert_authoring_record(&record).map_err(error)?;

    let mut store = plugin_handle_store_ref().lock().map_err(|_| "plugin handle store poisoned".to_string())?;
    let slot = store.get_mut(&plugin.handle()).ok_or("the plugin handle is gone")?;
    crate::decouple::walk_mut(&mut slot.parsed.root_items, &mut |record| {
        let Some(voices) = (record.signature == "INFO").then(|| guarded.get(&record.form_id)).flatten() else { return };
        let mut guard = vec![condition(GET_IS_VOICE_TYPE, list, true)];
        guard.extend(voices.iter().map(|voice| condition(GET_IS_VOICE_TYPE, *voice, true)));
        guard.extend(human_race.map(|race| condition(GET_IS_RACE, (own << 24) | race, true)));
        guard.last_mut().unwrap().data = {
            let mut data = guard.last().unwrap().data.to_vec();
            data[0] &= !0x01;
            Bytes::from(data)
        };
        let mut subs = effective_subrecords_for_record(record).into_owned();
        let at = subs
            .iter()
            .position(|sub| sub.signature == "CTDA")
            .or_else(|| subs.iter().position(|sub| AFTER_CONDITIONS.contains(&sub.signature.as_str())))
            .unwrap_or(subs.len());
        subs.splice(at..at, guard);
        record.subrecords = subs;
        record.raw_payload = None;
    });
    Ok(report)
}

/// A master's voice types: folder name (lowercase EditorID) -> raw id.
pub fn master_voices(master: &Plugin) -> Result<HashMap<String, u32>, String> {
    let rows = master.record_index_rows(Some(&["VTYP"]), None).map_err(|e| e.to_string())?;
    Ok(rows.into_iter().filter(|(_, eid, ..)| !eid.is_empty()).map(|(_, eid, _, _, raw)| (eid.to_ascii_lowercase(), raw)).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decouple::{MASTER, load_source};
    use esp_authoring_core::plugin_runtime::{ParsedGroup, ParsedRecord};

    const LONDON_VOICE: u32 = 0x0100_0800;
    const LONDON_NPC: u32 = 0x0100_0801;
    const PROTECTRON: u32 = 0x0002_FF00;

    fn sub(signature: &str, data: Vec<u8>) -> ParsedSubrecord {
        ParsedSubrecord { signature: signature.into(), data: Bytes::from(data), semantic_type: None }
    }

    fn record(signature: &str, form_id: u32, subrecords: Vec<ParsedSubrecord>) -> ParsedItem {
        ParsedItem::Record(ParsedRecord {
            signature: signature.into(),
            form_id,
            flags: 0,
            version_control: 0,
            form_version: Some(131),
            version2: Some(0),
            subrecords,
            raw_payload: None,
            parse_error: None,
        })
    }

    fn group(label: [u8; 4], group_type: i32, children: Vec<ParsedItem>) -> ParsedItem {
        ParsedItem::Group(ParsedGroup { label, group_type, tail: Bytes::new(), children })
    }

    fn line(form_id: u32, conditions: Vec<ParsedSubrecord>) -> ParsedItem {
        let mut subs = vec![sub("ENAM", vec![0; 4]), sub("TRDA", vec![0; 20]), sub("NAM1", b"Looking to buy?\0".to_vec())];
        subs.extend(conditions);
        subs.extend([sub("NAM0", vec![0]), sub("INAM", vec![0; 4])]);
        record("INFO", form_id, subs)
    }

    #[test]
    fn a_line_any_speaker_matches_needs_a_voice_with_its_recording_and_londons_own_lines_stay() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("LondonWorldSpace.esm");
        let mut plugin = Plugin::new("LondonWorldSpace.esm", "fo4").unwrap();
        plugin.add_master(MASTER, 0).unwrap();
        let (quest, topic) = (0x0100_0900u32, 0x0100_0901u32);
        let (generic, faction_line, london_only) = (0x0100_0A00u32, 0x0100_0A01u32, 0x0100_0A02u32);
        let workshop_faction = condition(GET_IN_FACTION, 0x000C_8608, false);
        {
            let mut store = plugin_handle_store_ref().lock().unwrap();
            let items = &mut store.get_mut(&plugin.handle()).unwrap().parsed.root_items;
            items.push(group(*b"VTYP", 0, vec![record("VTYP", LONDON_VOICE, vec![sub("EDID", b"FOLON_MaleCockneyVT\0".to_vec())])]));
            items.push(group(*b"QUST", 0, vec![record("QUST", quest, vec![sub("EDID", b"Folon_WorkshopVenGtGen\0".to_vec())])]));
            let dial = record("DIAL", topic, vec![sub("QNAM", quest.to_le_bytes().to_vec()), sub("DATA", vec![0, 7, 118, 0])]);
            let infos = vec![
                line(generic, Vec::new()),
                line(faction_line, vec![workshop_faction.clone()]),
                line(london_only, vec![condition(GET_IS_ID, LONDON_NPC, false)]),
            ];
            items.push(group(*b"DIAL", 0, vec![dial, group(topic.to_le_bytes(), 7, infos)]));
        }
        plugin.save(Some(&path)).unwrap();

        let mut plugin = load_source(&path).unwrap();
        let recorded = |id: u32| if id == generic { vec!["folon_malecockneyvt".to_owned(), "robotprotectron".to_owned()] } else { Vec::new() };
        let voices = HashMap::from([("robotprotectron".to_owned(), PROTECTRON), ("maleeventoned".to_owned(), 0x0002_F7A1)]);
        let mut ids = ConverterIds::shipped("LondonWorldSpace.esm");
        let report = guard(&plugin, &recorded, &voices, Some(0x0000_0B00), &mut ids).unwrap();
        assert_eq!(report.guarded.get("Folon_WorkshopVenGtGen"), Some(&2), "{report:?}");
        plugin.save(None).unwrap();

        let plugin = load_source(&path).unwrap();
        let list = 0x0100_0000 | report.list;
        let fields = plugin.read_authoring_record(list, false).unwrap().unwrap().to_string();
        assert!(fields.contains("\"000800\"") && fields.contains(VOICE_LIST), "the list holds London's voice types: {fields}");
        let conditions = |id: u32| -> Vec<Vec<u8>> {
            let store = plugin_handle_store_ref().lock().unwrap();
            let mut found = Vec::new();
            crate::decouple::walk_mut(&mut store.get(&plugin.handle()).unwrap().parsed.root_items.clone(), &mut |record| {
                if record.form_id == id {
                    found = conditions(&effective_subrecords_for_record(record));
                }
            });
            found
        };
        let terms = |c: &[Vec<u8>]| c.iter().map(|data| (Ctda(data).function(), Ctda(data).param(), Ctda(data).or())).collect::<Vec<_>>();
        // London voices OR the protectron (it has this line's recording) OR London's human race, AND the line's own conditions
        assert_eq!(terms(&conditions(generic)), [(GET_IS_VOICE_TYPE, list, true), (GET_IS_VOICE_TYPE, PROTECTRON, true), (GET_IS_RACE, 0x0100_0B00, false)]);
        let faction = conditions(faction_line);
        assert_eq!(terms(&faction[..2]), [(GET_IS_VOICE_TYPE, list, true), (GET_IS_RACE, 0x0100_0B00, false)]);
        assert_eq!(faction[2], workshop_faction.data.to_vec(), "the line's own condition follows the guard");
        assert_eq!(terms(&conditions(london_only)), [(GET_IS_ID, LONDON_NPC, false)], "a line only a London NPC says is left alone");
    }
}
