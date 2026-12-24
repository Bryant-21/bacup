//! Decouples a Fallout 4 total conversion (Fallout: London) from `Fallout4.esm`, so it loads as one more world beside an unchanged Commonwealth.
//! Each override of a master record becomes the plugin's own record (a new FormID; references follow) or is dropped. New records keep
//! their FormIDs and the master list stays `[Fallout4.esm]`, so precombines, previs, navmesh and voice paths stay valid. Rules: `bacup/docs/folon-classification-2026-12-02.md`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

use bytes::Bytes;
use esp_authoring_core::plugin_api::{LoadOptions, Plugin};
use esp_authoring_core::plugin_runtime::{ParsedItem, ParsedRecord, ParsedSubrecord, effective_subrecords_for_record, plugin_handle_store_ref};

use conv_core::converter_ids::{ConverterIds, ConverterKey, form};

use crate::london_story;
use crate::window_ids::WindowIds;
use serde::Serialize;

pub const MASTER: &str = "Fallout4.esm";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fate {
    Clone,
    /// The vanilla record stays as it is; London's edit is not carried (or comes back at runtime).
    Drop,
}

/// Overrides that switch the Commonwealth off, change shared settings, or that only the engine's own form honours are dropped. Everything else is cloned.
pub fn fate(signature: &str, editor_id: &str) -> Fate {
    const DROP: [&str; 14] = [
        "WRLD", "CELL", "REFR", "ACHR", "NAVM", "NAVI", "SMQN", "SMBN",
        "GMST", "GLOB",
        "AVIF", "LCTN",
        // everyone keeps FO4's perks
        "PERK",
        // London only respells their names, and FO4's recipes take its own component records alone
        "CMPO",
    ];
    if DROP.contains(&signature) {
        return Fate::Drop;
    }
    match (signature, editor_id) {
        ("NPC_", "Player") => Fate::Drop,
        // the player is in the vanilla factions; London's factions already hold the other side of every relation it added
        ("FACT", "PlayerFaction" | "AnimalFriend01Faction" | "AnimalFriend02Faction") => Fate::Drop,
        // the engine pays, trades and picks locks with these two forms alone
        ("MISC", "Caps001" | "BobbyPin") => Fate::Drop,
        // Followers and WorkshopParent get London's additions at runtime; RE*/Workshop* are Commonwealth events.
        ("QUST", eid) if eid == "Followers" || eid.starts_with("RE") || eid.starts_with("Workshop") => Fate::Drop,
        _ => Fate::Clone,
    }
}

#[derive(Debug, Default, Serialize)]
pub struct DecoupleReport {
    pub cloned: BTreeMap<String, usize>,
    /// Records the plugin did not override but uses with assets that had to move (`injected` by the caller), cloned the same way.
    pub asset_cloned: BTreeMap<String, usize>,
    pub dropped: BTreeMap<String, usize>,
    /// `Fallout4.esm` FormKey → the clone's FormKey and EditorID, for later stages (scripts, runtime additions).
    pub clones: BTreeMap<String, (String, String)>,
    pub form_ids_rewritten: usize,
    /// Records removed, the drop set and everything in their child groups.
    pub records_removed: usize,
    /// The plugin's own records that sat under a dropped CELL/WRLD/DIAL and went with it.
    pub own_records_removed: Vec<String>,
    /// The plugin's NPCs moved onto a race clone, and its `GetIsRace` conditions that take the clone too.
    pub race_npcs: usize,
    pub race_conditions: usize,
    /// Records whose `GetIsRace` conditions were left alone: a CITC count would need updating with them.
    pub race_conditions_skipped: Vec<String>,
    /// Story Manager nodes made for the plugin's quests in dropped vanilla nodes, and the quests in each.
    pub story_nodes: BTreeMap<String, usize>,
}

fn key(raw: u32, plugin: &str) -> String {
    format!("{:06X}:{plugin}", raw & 0x00FF_FFFF)
}

/// A clone's EditorID: `prefix` + `eid`, with `_FO4` appended when the plugin's own records (`own`, lowercase) already use that one.
pub fn clone_editor_id(prefix: &str, eid: &str, own: &HashSet<String>) -> String {
    let name = format!("{prefix}{eid}");
    if own.contains(&name.to_ascii_lowercase()) { format!("{name}_FO4") } else { name }
}

/// `fallout4` is the game's own plugin, for the Story Manager branches London's quests hang from.
pub fn decouple_plugin(source: &Path, fallout4: &Plugin, output: &Path, eid_prefix: &str, converter_ids: &mut ConverterIds) -> Result<DecoupleReport, String> {
    let mut plugin = load_source(source)?;
    let own_name = source.file_name().and_then(|n| n.to_str()).unwrap_or_default().to_owned();
    let story_nodes = london_story::add_nodes(&plugin, fallout4, &own_name, eid_prefix, converter_ids)?;
    let mut report = decouple(&plugin, &own_name, eid_prefix, &HashSet::new(), converter_ids)?;
    report.story_nodes = story_nodes;
    plugin.save(Some(output)).map_err(|e| format!("{}: {e}", output.display()))?;
    Ok(report)
}

/// `source` fully loaded, checked to master only `Fallout4.esm`.
pub fn load_source(source: &Path) -> Result<Plugin, String> {
    let options = LoadOptions { game: Some("fo4".into()), ..Default::default() };
    let plugin = Plugin::load(source, &options).map_err(|e| format!("{}: {e}", source.display()))?;
    let masters = plugin.masters().map_err(|e| e.to_string())?;
    if masters.len() != 1 || !masters[0].eq_ignore_ascii_case(MASTER) {
        return Err(format!("{}: expected masters [{MASTER}], found {masters:?}", source.display()));
    }
    Ok(plugin)
}

/// Decouples a [`load_source`] plugin in memory. `injected` are master records the caller copied in as overrides (raw FormIDs); they are always cloned.
/// A clone takes its id from `converter_ids` under key `<SIG>.folon_clone|fallout4.esm:ID`; the caller writes the registry files.
pub fn decouple(plugin: &Plugin, own_name: &str, eid_prefix: &str, injected: &HashSet<u32>, converter_ids: &mut ConverterIds) -> Result<DecoupleReport, String> {
    let mut overrides = Vec::new();
    let mut own_eids = HashSet::new();
    for record in plugin.records().map_err(|e| e.to_string())? {
        if record.form_id >> 24 == 0 {
            overrides.push(record);
        } else if let Some(eid) = record.editor_id {
            own_eids.insert(eid.to_ascii_lowercase());
        }
    }
    overrides.sort_by_key(|record| record.form_id);
    let moved_in = placed_in_own_cells(plugin)?;

    let mut ids = WindowIds::after_run(plugin.handle(), converter_ids, own_name)?;
    let mut report = DecoupleReport::default();
    let mut rekey = HashMap::new();
    let mut editor_ids = HashMap::new();
    let mut drop = HashSet::new();
    let mut races = Vec::new();
    // Records an earlier pass or stage left on Fallout 4's version of a clone, the injected ones above all, follow the clone.
    let mut earlier_races = Vec::new();
    for entry in converter_ids.resolved() {
        let Some((kind, id)) = entry.key.as_str().split_once("|fallout4.esm:") else { continue };
        let (Some(signature), Ok(old)) = (kind.strip_suffix(".folon_clone"), u32::from_str_radix(id, 16)) else { continue };
        let new = (1 << 24) | entry.object_id;
        if signature == "RACE" {
            earlier_races.push((old, new));
        } else {
            rekey.insert(old, new);
        }
    }
    for record in &overrides {
        let eid = record.editor_id.as_deref().unwrap_or_default();
        let asset_clone = injected.contains(&record.form_id);
        match if asset_clone || moved_in.contains(&record.form_id) { Fate::Clone } else { fate(&record.signature, eid) } {
            Fate::Clone => {
                let clone_key = ConverterKey::new(&format!("{}.folon_clone", record.signature), form(MASTER, record.form_id));
                // The asset stage re-injects vanilla records an earlier pass cloned: they follow that clone, or its id would hold two records.
                if let Some(held) = converter_ids.get(&clone_key) {
                    rekey.insert(record.form_id, (1 << 24) | held.object_id);
                    drop.insert(record.form_id);
                    continue;
                }
                let new = (1 << 24) | ids.take_keyed(converter_ids, &clone_key)?;
                // The player stays on the vanilla race: only the plugin's NPCs take the clone (see `clone_race`).
                if record.signature == "RACE" {
                    races.push((record.form_id, new));
                } else {
                    rekey.insert(record.form_id, new);
                }
                let name = if eid.is_empty() { String::new() } else { clone_editor_id(eid_prefix, eid, &own_eids) };
                if !name.is_empty() {
                    editor_ids.insert(new, name.clone());
                }
                report.clones.insert(key(record.form_id, MASTER), (key(new, own_name), name));
                let counts = if asset_clone { &mut report.asset_cloned } else { &mut report.cloned };
                *counts.entry(record.signature.clone()).or_default() += 1;
            }
            Fate::Drop => {
                drop.insert(record.form_id);
                *report.dropped.entry(record.signature.clone()).or_default() += 1;
            }
        }
    }

    let rekeyed = plugin.rekey_and_drop(&rekey, &drop, &editor_ids).map_err(|e| e.to_string())?;
    report.form_ids_rewritten = rekeyed.rewritten;
    report.records_removed = rekeyed.dropped;
    report.own_records_removed = rekeyed.dropped_own_children.iter().map(|raw| key(*raw, own_name)).collect();
    for (old, new) in races {
        let name = editor_ids.get(&new).cloned().unwrap_or_default();
        clone_race(plugin, old, new, &name, &mut report)?;
    }
    if !earlier_races.is_empty() {
        move_npcs(plugin, &earlier_races, &mut report)?;
    }
    Ok(report)
}

/// Vanilla placed references London moved into cells of its own (raw FormIDs): their Commonwealth originals stay put.
fn placed_in_own_cells(plugin: &Plugin) -> Result<HashSet<u32>, String> {
    fn visit(items: &[ParsedItem], own_cell: bool, found: &mut HashSet<u32>) {
        for item in items {
            match item {
                ParsedItem::Record(record) if own_cell && record.form_id >> 24 == 0 && matches!(record.signature.as_str(), "REFR" | "ACHR") => {
                    found.insert(record.form_id);
                }
                ParsedItem::Record(_) => {}
                ParsedItem::Group(group) => {
                    let own = if matches!(group.group_type, 6 | 8 | 9) { u32::from_le_bytes(group.label) >> 24 != 0 } else { own_cell };
                    visit(&group.children, own, found);
                }
            }
        }
    }
    let store = plugin_handle_store_ref().lock().map_err(|_| "plugin handle store poisoned".to_string())?;
    let slot = store.get(&plugin.handle()).ok_or("the plugin handle is gone")?;
    let mut found = HashSet::new();
    visit(&slot.parsed.root_items, false, &mut found);
    Ok(found)
}

/// The plugin's NPCs still on the vanilla race of an earlier pass's race clone move onto that clone.
fn move_npcs(plugin: &Plugin, races: &[(u32, u32)], report: &mut DecoupleReport) -> Result<(), String> {
    let mut store = plugin_handle_store_ref().lock().map_err(|_| "plugin handle store poisoned".to_string())?;
    let slot = store.get_mut(&plugin.handle()).ok_or("the plugin handle is gone")?;
    walk_mut(&mut slot.parsed.root_items, &mut |record| {
        if record.signature != "NPC_" {
            return;
        }
        let mut subs = effective_subrecords_for_record(record).into_owned();
        for (old, new) in races {
            if let Some(race) = subs.iter_mut().find(|sub| sub.signature == "RNAM" && sub.data[..] == old.to_le_bytes()) {
                race.data = Bytes::copy_from_slice(&new.to_le_bytes());
                report.race_npcs += 1;
                record.subrecords = subs;
                record.raw_payload = None;
                return;
            }
        }
    });
    Ok(())
}

const GET_IS_RACE: u16 = 69;
const CONDITION_OR: u8 = 0x01;

/// Makes the plugin's override of race `old` its own record `new`, armored as `old`, so vanilla and the plugin's armor addons (which keep naming `old`) fit it.
/// Only the plugin's NPCs move onto it; its `GetIsRace old` conditions accept either race.
fn clone_race(plugin: &Plugin, old: u32, new: u32, editor_id: &str, report: &mut DecoupleReport) -> Result<(), String> {
    let error = |e: esp_authoring_core::error::EspError| e.to_string();
    let mut race = plugin.read_authoring_record(old, false).map_err(error)?.ok_or_else(|| format!("race {old:08X} is gone"))?;
    let reference = |raw: u32| serde_json::json!({"reference": {"plugin": MASTER, "object_id": format!("{:06X}", raw & 0x00FF_FFFF)}});
    race["signature"] = "RACE".into();
    race["form_id"] = format!("{:06X}", new & 0x00FF_FFFF).into();
    race["eid"] = editor_id.into();
    let fields = race["fields"].as_array_mut().ok_or("a race without fields")?;
    if !fields.iter().any(|field| field.get("ArmorRace").is_some()) {
        fields.push(serde_json::json!({"ArmorRace": reference(old)}));
    }
    plugin.remove_record(old).map_err(error)?;
    plugin.upsert_authoring_record(&race).map_err(error)?;

    let mut store = plugin_handle_store_ref().lock().map_err(|_| "plugin handle store poisoned".to_string())?;
    let slot = store.get_mut(&plugin.handle()).ok_or("the plugin handle is gone")?;
    let (old_bytes, new_bytes) = (old.to_le_bytes(), new.to_le_bytes());
    walk_mut(&mut slot.parsed.root_items, &mut |record| {
        let subs = effective_subrecords_for_record(record);
        let npc_race = record.signature == "NPC_" && subs.iter().any(|sub| sub.signature == "RNAM" && sub.data[..] == old_bytes);
        let conditions = subs.iter().filter(|sub| is_race_check(sub, &old_bytes)).count();
        if !npc_race && conditions == 0 {
            return;
        }
        if conditions > 0 && subs.iter().any(|sub| sub.signature == "CITC") {
            report.race_conditions_skipped.push(format!("{} {:08X}", record.signature, record.form_id));
            if !npc_race {
                return;
            }
        }
        let mut edited = Vec::with_capacity(subs.len() + conditions);
        for sub in subs.iter() {
            if npc_race && sub.signature == "RNAM" && sub.data[..] == old_bytes {
                edited.push(ParsedSubrecord { data: Bytes::copy_from_slice(&new_bytes), ..sub.clone() });
                report.race_npcs += 1;
            } else if is_race_check(sub, &old_bytes) && !subs.iter().any(|sub| sub.signature == "CITC") {
                // OR binds tighter than AND: `old OR new` takes the place of `old` and keeps its own link to the next one.
                let mut either = sub.data.to_vec();
                either[0] |= CONDITION_OR;
                edited.push(ParsedSubrecord { data: Bytes::from(either), ..sub.clone() });
                let mut clone = sub.data.to_vec();
                clone[12..16].copy_from_slice(&new_bytes);
                edited.push(ParsedSubrecord { data: Bytes::from(clone), ..sub.clone() });
                report.race_conditions += 1;
            } else {
                edited.push(sub.clone());
            }
        }
        record.subrecords = edited;
        record.raw_payload = None;
    });
    Ok(())
}

fn is_race_check(sub: &ParsedSubrecord, race: &[u8; 4]) -> bool {
    sub.signature == "CTDA" && sub.data.len() >= 16 && sub.data[8..10] == GET_IS_RACE.to_le_bytes() && sub.data[12..16] == race[..]
}

pub(crate) fn walk_mut(items: &mut [ParsedItem], visit: &mut impl FnMut(&mut ParsedRecord)) {
    for item in items {
        match item {
            ParsedItem::Record(record) => visit(record),
            ParsedItem::Group(group) => walk_mut(&mut group.children, visit),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_record_an_earlier_pass_cloned_follows_that_clone() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("LondonWorldSpace.esm");
        let ball = serde_json::json!({"signature": "MISC", "form_id": "001234:Fallout4.esm", "form_version": 131, "eid": "Baseball",
            "fields": [{"Name": "Cricket Ball"}]});
        let list = |id: &str| serde_json::json!({"signature": "FLST", "form_id": id, "form_version": 131, "eid": format!("Balls{id}"),
            "fields": [{"FormID": {"reference": {"plugin": MASTER, "object_id": "001234"}}}]});
        let mut plugin = Plugin::new("LondonWorldSpace.esm", "fo4").unwrap();
        plugin.add_master(MASTER, 0).unwrap();
        plugin.upsert_authoring_record(&ball).unwrap();
        plugin.upsert_authoring_record(&list("000900")).unwrap();
        plugin.save(Some(&path)).unwrap();
        let mut plugin = load_source(&path).unwrap();
        let mut ids = ConverterIds::shipped("LondonWorldSpace.esm");
        decouple(&plugin, "LondonWorldSpace.esm", "FOLON_", &HashSet::new(), &mut ids).unwrap();
        plugin.upsert_authoring_record(&ball).unwrap();
        plugin.upsert_authoring_record(&list("000901")).unwrap();
        let second = decouple(&plugin, "LondonWorldSpace.esm", "FOLON_", &HashSet::from([0x0000_1234]), &mut ids).unwrap();
        assert!(second.clones.is_empty(), "{:?}", second.clones);
        plugin.save(None).unwrap();

        let plugin = load_source(&path).unwrap();
        let mut form_ids: Vec<u32> = plugin.records().unwrap().iter().map(|r| r.form_id).collect();
        form_ids.sort_unstable();
        assert_eq!(form_ids.len(), 3, "{form_ids:X?}");
        form_ids.dedup();
        assert_eq!(form_ids.len(), 3, "an id holds two records");
        let clone = ids.get(&ConverterKey::new("MISC.folon_clone", form(MASTER, 0x1234))).unwrap().object_id;
        let list = plugin.read_authoring_record(0x0100_0901, false).unwrap().unwrap().to_string();
        assert!(list.contains(&format!("{clone:06X}")) && !list.contains("001234"), "{list}");
    }

    #[test]
    fn londons_npcs_take_the_race_clone_and_everything_else_keeps_humanrace() {
        let human = serde_json::json!({"reference": {"plugin": MASTER, "object_id": "013746"}});
        let condition = serde_json::json!({"CTDA": {"Type": 0, "ComparisonValue": {"variant": "comparison_value_float", "value": 1.0},
            "Function": 69, "Parameter1": {"variant": "race", "value": human},
            "Parameter2": {"variant": "none", "value": {"NoneByte1": 0, "NoneByte2": 0, "NoneByte3": 0, "NoneByte4": 0}}, "RunOn": "Subject"}});
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("LondonWorldSpace.esm");
        let mut plugin = Plugin::new("LondonWorldSpace.esm", "fo4").unwrap();
        plugin.add_master(MASTER, 0).unwrap();
        for record in [
            serde_json::json!({"signature": "RACE", "form_id": "013746:Fallout4.esm", "form_version": 131, "eid": "HumanRace", "fields": [{"FULL": "Human"}]}),
            serde_json::json!({"signature": "NPC_", "form_id": "000800", "form_version": 131, "eid": "FOLON_Cockney", "fields": [{"Race": human}]}),
            serde_json::json!({"signature": "ARMA", "form_id": "000801", "form_version": 131, "eid": "FOLON_AACoat", "fields": [{"RNAM": human}]}),
            serde_json::json!({"signature": "COBJ", "form_id": "000802", "form_version": 131, "eid": "FOLON_co_Tea", "fields": [condition]}),
        ] {
            plugin.upsert_authoring_record(&record).unwrap();
        }
        plugin.save(Some(&path)).unwrap();
        let plugin = load_source(&path).unwrap();
        let mut ids = ConverterIds::shipped("LondonWorldSpace.esm");
        let report = decouple(&plugin, "LondonWorldSpace.esm", "FOLON_", &HashSet::new(), &mut ids).unwrap();
        assert_eq!((report.race_npcs, report.race_conditions), (1, 1), "{report:?}");
        let clone = ids.get(&ConverterKey::new("RACE.folon_clone", form(MASTER, 0x01_3746))).unwrap().object_id;
        let clone_id = format!("\"{clone:06X}\"");

        assert!(plugin.records().unwrap().iter().all(|r| r.form_id >> 24 != 0), "no override of Fallout4.esm left");
        let read = |raw: u32| plugin.read_authoring_record(raw, false).unwrap().unwrap();
        let race = read(0x0100_0000 | clone);
        assert_eq!(race["eid"], "FOLON_HumanRace");
        let race = race.to_string();
        assert!(race.contains("ArmorRace") && race.contains("\"013746\""), "armored as HumanRace: {race}");
        assert!(read(0x0100_0800).to_string().contains(&clone_id), "London's NPC is on the clone");
        let arma = read(0x0100_0801).to_string();
        assert!(arma.contains("\"013746\"") && !arma.contains(&clone_id), "London's armor addon keeps HumanRace: {arma}");
        let conditions: Vec<_> = read(0x0100_0802)["fields"].as_array().unwrap().iter().filter_map(|f| f.get("CTDA").cloned()).collect();
        assert_eq!(conditions.len(), 2, "{conditions:?}");
        assert!(conditions[0].to_string().contains("\"013746\"") && conditions[1].to_string().contains(&clone_id));
        assert_eq!(conditions[0]["Type"].as_u64().unwrap() & 1, 1, "HumanRace OR the clone");
        assert_eq!(conditions[1]["Type"].as_u64().unwrap_or(0) & 1, 0, "the pair keeps the original's link to what follows");
    }
}
