//! folon:fo4 FusionFramework catalogs: London's load screens show only in London
//! (`LoadScreens/<plugin>.json`) and London's combat music plays there (`BattleMusic/<plugin>.json`), with every other
//! Fallout 4 music type London refilled (dread, boss, legendary) swapped for its clone.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use esp_authoring_core::plugin_api::{LoadOptions, Plugin as EspPlugin};
use esp_authoring_core::plugin_runtime::{plugin_handle_record_form_ids_native, plugin_handle_record_subrecords_native};
use serde_json::{json, Map, Value};

use crate::api::{LogLevel, PairId};
use crate::catalogs::battle_music;
use crate::catalogs::source::Plugin;
use crate::model::source_pairs::get_pair;
use crate::regen::{RegenError, RegenPaths};
use crate::unified::Runner;

/// Read by the companion mod B21_LondonImmigration.
const FORM_LISTS: &str = "F4SE/Plugins/B21_LondonImmigration/FormLists";
const LOAD_SCREENS: &str = "F4SE/Plugins/FusionFramework/LoadScreens";
/// MUSzCombat, Fallout4.esm's battle music default object (DOBJ BTMS).
const FO4_BATTLE_MUSIC: &str = "01ED18:Fallout4.esm";
/// MUSSpecialDeath, Fallout4.esm's death music default object; it has no dungeon cleared music.
const FO4_DEATH_MUSIC: &str = "013686:Fallout4.esm";

/// `Fallout4.esm` key -> (clone key, EditorID), as `decouple_report.json` stores them.
type Clones = BTreeMap<String, (String, String)>;

#[derive(Debug, PartialEq)]
struct Catalogs {
    battle_music: Value,
    load_screens: Value,
    /// London's own load screens and the clones of Fallout 4 slots it refilled.
    own_screens: usize,
    cloned_screens: usize,
    /// Refilled types whose clone has no track: Fallout 4's keeps playing for them.
    silent: Vec<String>,
}

fn object_id(key: &str, plugin: &str) -> Option<u32> {
    let (id, owner) = key.split_once(':')?;
    owner.eq_ignore_ascii_case(plugin).then(|| u32::from_str_radix(id, 16).ok()).flatten()
}

/// `screens` / `source_screens`: object ids of the LSCRs the decoupled plugin and London's source plugin own.
/// `music`: the decoupled plugin's own music types, by object id, and whether each has tracks.
fn build(plugin: &str, clones: &Clones, screens: &BTreeSet<u32>, source_screens: &BTreeSet<u32>, music: &BTreeMap<u32, bool>) -> Result<Catalogs, String> {
    let cloned: BTreeMap<u32, &str> = clones.iter().filter_map(|(old, (new, _))| Some((object_id(new, plugin)?, old.as_str()))).collect();
    // The load screen catalog names no screens, so FusionFramework takes every one the plugin owns: check those are London's.
    if let Some(stray) = screens.iter().find(|id| !cloned.contains_key(*id) && !source_screens.contains(*id)) {
        return Err(format!("load screen {stray:06X}:{plugin} is neither London's own nor a clone of a Fallout 4 slot"));
    }
    if let Some(lost) = source_screens.difference(screens).next() {
        return Err(format!("London's load screen {lost:06X}:{plugin} is missing from the decoupled plugin"));
    }
    let key = |id: u32| format!("{id:06X}:{plugin}");
    let battle = clones.get(FO4_BATTLE_MUSIC).and_then(|(new, _)| object_id(new, plugin));
    let Some(battle) = battle.filter(|id| music.get(id) == Some(&true)) else {
        return Err(format!("no clone with tracks of Fallout 4's battle music {FO4_BATTLE_MUSIC}"));
    };
    let mut catalog = json!({ "music": key(battle) });
    let (mut swaps, mut silent) = (Map::new(), Vec::new());
    for (&id, &old) in cloned.iter().filter(|(id, _)| music.contains_key(*id) && **id != battle) {
        if !music[&id] {
            silent.push(old.to_string());
        } else if old == FO4_DEATH_MUSIC {
            catalog["death"] = json!(key(id));
        } else {
            swaps.insert(old.to_string(), json!(key(id)));
        }
    }
    if !swaps.is_empty() {
        catalog["swaps"] = Value::Object(swaps);
    }
    Ok(Catalogs {
        battle_music: catalog,
        load_screens: json!({}),
        own_screens: source_screens.len(),
        cloned_screens: screens.iter().filter(|id| cloned.contains_key(*id)).count(),
        silent,
    })
}

fn own_ids(plugin: &Plugin, signature: &str) -> Result<BTreeSet<u32>, RegenError> {
    let own = plugin.masters().map_err(native)?.len() as u32;
    Ok(plugin.index_rows(signature).map_err(native)?.into_iter().filter(|row| row.4 >> 24 == own).map(|row| row.3).collect())
}

fn native(error: impl ToString) -> RegenError {
    RegenError::Native(error.to_string())
}

fn write_json(path: &Path, value: &Value) -> Result<(), RegenError> {
    crate::util::named_fs::create_dir_all(path.parent().unwrap())?;
    crate::util::named_fs::write(path, format!("{value:#}\n"))?;
    Ok(())
}

/// Reads `debug/decouple_report.json`; writes the load screen and music catalogs into `F4SE/Plugins/FusionFramework/` under the output root.
pub fn write(paths: &RegenPaths, runner: &Runner) -> Result<(), RegenError> {
    let plugin = get_pair(PairId::FolonFo4).output_plugin_name();
    let report: Value = serde_json::from_slice(&crate::util::named_fs::read(paths.output_root.join("debug/decouple_report.json"))?)
        .map_err(|e| RegenError::Invalid(e.to_string()))?;
    let clones: Clones = serde_json::from_value(report["clones"].clone()).map_err(|e| RegenError::Invalid(e.to_string()))?;
    let output = Plugin::load(&paths.output_root.join("data").join(plugin), "fo4").map_err(native)?;
    let source = Plugin::load(&paths.source_data_dir.join(plugin), "fo4").map_err(native)?;
    let mut music = BTreeMap::new();
    for id in own_ids(&output, "MUSC")? {
        music.insert(id, battle_music::battle_tracks(&output, id).map_err(native)?.is_some());
    }
    let catalogs = build(plugin, &clones, &own_ids(&output, "LSCR")?, &own_ids(&source, "LSCR")?, &music).map_err(RegenError::Invalid)?;
    write_json(&paths.output_root.join(battle_music::ROOT).join(format!("{plugin}.json")), &catalogs.battle_music)?;
    write_json(&paths.output_root.join(LOAD_SCREENS).join(format!("{plugin}.json")), &catalogs.load_screens)?;
    let swaps = catalogs.battle_music["swaps"].as_object().map_or(0, Map::len);
    runner.emit_log(
        LogLevel::Info,
        &format!(
            "London catalogs: {} load screens ({} London's own, {} in refilled Fallout 4 slots) show only in London; battle music {}, {swaps} refilled music type(s) swapped",
            catalogs.own_screens + catalogs.cloned_screens,
            catalogs.own_screens,
            catalogs.cloned_screens,
            catalogs.battle_music["music"]
        ),
    );
    if !catalogs.silent.is_empty() {
        runner.emit_log(LogLevel::Warn, &format!("London catalogs: refilled music types without tracks keep Fallout 4's: {}", catalogs.silent.join(", ")));
    }
    Ok(())
}

/// What London added to Fallout 4's form lists, for the companion mod to add in memory: its own records and clones in each
/// cloned list (`clones` of the finished plugin at `output`).
pub fn write_form_lists(paths: &RegenPaths, output: &Path, fallout4: &EspPlugin, clones: &Clones, runner: &Runner) -> Result<(), RegenError> {
    let plugin = get_pair(PairId::FolonFo4).output_plugin_name();
    let options = LoadOptions { game: Some("fo4".into()), lazy_index: true, ..Default::default() };
    let london = EspPlugin::load(output, &options).map_err(native)?;
    let entries = |of: &EspPlugin, raw: u32| -> Result<Vec<u32>, RegenError> {
        let record = plugin_handle_record_subrecords_native(of.handle(), raw).map_err(native)?.unwrap_or_default();
        Ok(record.iter().filter(|(sig, ..)| sig == "LNAM").filter_map(|(_, data, _)| Some(u32::from_le_bytes(data.as_slice().try_into().ok()?))).collect())
    };
    let lists = plugin_handle_record_form_ids_native(fallout4.handle(), Some(vec!["FLST".into()])).map_err(native)?;
    let mut additions = Map::new();
    for list in lists {
        let old = format!("{:06X}:{}", list & 0x00FF_FFFF, fallout4.name());
        let Some(clone) = clones.get(&old).and_then(|(new, _)| object_id(new, plugin)) else { continue };
        let own: Vec<Value> = entries(&london, 1 << 24 | clone)?.into_iter().filter(|raw| raw >> 24 == 1).map(|raw| json!(format!("{:06X}:{plugin}", raw & 0x00FF_FFFF))).collect();
        if !own.is_empty() {
            additions.insert(old, Value::Array(own));
        }
    }
    let forms: usize = additions.values().filter_map(Value::as_array).map(Vec::len).sum();
    runner.emit_log(LogLevel::Info, &format!("London catalogs: {forms} London forms for {} Fallout 4 form lists", additions.len()));
    write_json(&paths.output_root.join(FORM_LISTS).join(format!("{plugin}.json")), &json!({ "lists": additions }))
}

#[cfg(test)]
mod tests {
    use super::*;

    const LONDON: &str = "LondonWorldSpace.esm";

    fn clones(pairs: &[(&str, u32)]) -> Clones {
        pairs.iter().map(|(old, new)| (old.to_string(), (format!("{new:06X}:{LONDON}"), String::new()))).collect()
    }

    #[test]
    fn battle_music_swaps_every_other_refilled_type_and_screens_take_the_default() {
        let clones = clones(&[
            (FO4_BATTLE_MUSIC, 0x35099C),
            ("04DA92:Fallout4.esm", 0x350A8B),
            ("20EA7C:Fallout4.esm", 0x3514FF),
            ("0B3434:Fallout4.esm", 0x350C6D),
            ("000A3E:Fallout4.esm", 0x351400),
        ]);
        let screens = BTreeSet::from([0x0D7E1D, 0x351400]);
        let music = BTreeMap::from([(0x35099C, true), (0x350A8B, true), (0x3514FF, true), (0x350C6D, false), (0x00748B, true)]);
        let catalogs = build(LONDON, &clones, &screens, &BTreeSet::from([0x0D7E1D]), &music).unwrap();
        assert_eq!(
            catalogs.battle_music,
            json!({
                "music": "35099C:LondonWorldSpace.esm",
                "swaps": { "04DA92:Fallout4.esm": "350A8B:LondonWorldSpace.esm", "20EA7C:Fallout4.esm": "3514FF:LondonWorldSpace.esm" }
            })
        );
        assert_eq!(catalogs.load_screens, json!({}));
        assert_eq!((catalogs.own_screens, catalogs.cloned_screens), (1, 1));
        assert_eq!(catalogs.silent, ["0B3434:Fallout4.esm"]);
    }

    #[test]
    fn screens_that_are_not_londons_and_a_battle_music_without_tracks_are_errors() {
        let clones = clones(&[(FO4_BATTLE_MUSIC, 0x35099C)]);
        let music = BTreeMap::from([(0x35099C, true)]);
        let stray = build(LONDON, &clones, &BTreeSet::from([0x123456]), &BTreeSet::new(), &music).unwrap_err();
        assert!(stray.contains("123456:LondonWorldSpace.esm"), "{stray}");
        let lost = build(LONDON, &clones, &BTreeSet::new(), &BTreeSet::from([0x0D7E1D]), &music).unwrap_err();
        assert!(lost.contains("0D7E1D"), "{lost}");
        let silent = build(LONDON, &clones, &BTreeSet::new(), &BTreeSet::new(), &BTreeMap::from([(0x35099C, false)])).unwrap_err();
        assert!(silent.contains(FO4_BATTLE_MUSIC), "{silent}");
    }
}
