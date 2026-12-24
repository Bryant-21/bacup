//! emit_starfield_runtime_data (starfield:fo4, after the translate phase): the B21_ToTheStars sidecars under `F4SE/Plugins/B21_ToTheStars/`
//! (formats: `conv_rules_starfield::runtime_data` and `::catalogs`), keyed by output `"Plugin|ObjectID"`: `WeaponData.json`, `StarfieldConditions.json`
//! and the Starfield systems FO4 has no records for (speech challenges, affinity, condition forms, research, mission board). The vehicle catalog
//! goes to B21_Vehicles (`starfield_vehicle_data`). Records: the legendary mods' rules in FO4's `LegendaryItemQuest` (`starfield_legendary`).

use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;

use conv_legacy_model::formkey_mapper::MapperState;
use conv_legacy_model::ids::{FormKey, SigCode};
use conv_legacy_model::sym::StringInterner;
use conv_rules_starfield::catalogs::{self, CatalogSource};
use conv_rules_starfield::runtime_data::{conditions_json, finite, mod_runtime_rows, weapon_runtime, ModProperty, WeaponRuntime};
use conv_rules_starfield::weapon_displays::{display_nodes, sequence_form, DisplayNode};
use esp_authoring_core::plugin_runtime::ParsedSubrecord;
use serde::Serialize;
use serde_json::json;

use crate::game::Game;
use crate::phase::{LogLevel, Phase, PhaseCtx, PhaseError, PhaseEvent, PhaseReport};
use crate::session::{open_session, HandleRawScan};

pub const SIDECAR_DIR: &str = "F4SE/Plugins/B21_ToTheStars";
pub const WEAPON_DATA_FILE: &str = "WeaponData.json";
pub const CONDITIONS_FILE: &str = "StarfieldConditions.json";

pub struct StarfieldRuntimeDataPhase;

fn internal(error: impl std::fmt::Display) -> PhaseError {
    PhaseError::Internal(error.to_string())
}

fn editor_id(fields: &[ParsedSubrecord]) -> String {
    let data = fields.iter().find(|f| f.signature == "EDID").map(|f| &f.data[..]).unwrap_or_default();
    String::from_utf8_lossy(data.split(|&b| b == 0).next().unwrap_or_default()).into_owned()
}

/// Output key → (EditorID, row).
type Rows<T> = BTreeMap<(String, u32), (String, T)>;

#[derive(Serialize)]
struct WeaponEntry<'a> {
    editor_id: &'a str,
    #[serde(flatten)]
    row: WeaponRuntime,
}

/// An EFSQ's display nodes and the output weapons that show them.
#[derive(Default)]
struct Display {
    weapons: Vec<(String, u32)>,
    nodes: Vec<DisplayNode>,
}

fn decode_refl(data: &[u8]) -> Option<serde_json::Value> {
    materials_native::bsrefl_tree::decode(data).ok()?.into_iter().next().map(|(_, root)| root)
}

fn effect_sequence(fields: &[ParsedSubrecord]) -> Option<u32> {
    let component = fields.iter().skip_while(|f| !(f.signature == "BFCB" && f.data.starts_with(b"BGSEffectSequenceComponent"))).take_while(|f| f.signature != "BFCE");
    sequence_form(&decode_refl(&component.into_iter().find(|f| f.signature == "REFL")?.data)?)
}

fn render_weapon_data(weapons: &Rows<WeaponRuntime>, mods: &Rows<Vec<ModProperty>>, displays: &BTreeMap<String, Display>) -> serde_json::Value {
    let key = |(plugin, local): &(String, u32)| format!("{plugin}|{local:06X}");
    let weapons: serde_json::Map<_, _> = weapons
        .iter()
        .map(|(k, (eid, w))| {
            let row = WeaponRuntime { burst_delay: finite(w.burst_delay), shots_per_second: finite(w.shots_per_second), oxygen_cost: finite(w.oxygen_cost), ..w.clone() };
            (key(k), serde_json::to_value(WeaponEntry { editor_id: eid, row }).unwrap())
        })
        .collect();
    let mods: serde_json::Map<_, _> = mods.iter().map(|(k, (eid, rows))| (key(k), json!({ "editor_id": eid, "properties": rows }))).collect();
    let displays: serde_json::Map<_, _> =
        displays.iter().map(|(eid, d)| (eid.clone(), json!({ "weapons": d.weapons.iter().map(key).collect::<Vec<_>>(), "nodes": d.nodes }))).collect();
    json!({ "version": 1, "weapons": weapons, "mods": mods, "displays": displays })
}

fn write_atomic(directory: &Path, file: &str, value: &impl Serialize) -> Result<(), PhaseError> {
    let mut pending = tempfile::NamedTempFile::new_in(directory).map_err(internal)?;
    serde_json::to_writer_pretty(&mut pending, value).map_err(internal)?;
    pending.write_all(b"\n").map_err(internal)?;
    pending.persist(directory.join(file)).map_err(internal)?;
    Ok(())
}

/// The source handle read through the run's final mappings.
struct ScanSource<'a> {
    scan: &'a HandleRawScan<'a>,
    masters: &'a [String],
    plugin: &'a str,
    mapper: Option<&'a MapperState>,
    interner: &'a StringInterner,
}

impl ScanSource<'_> {
    fn owner(&self, raw: u32) -> &str {
        self.masters.get((raw >> 24) as usize).map_or(self.plugin, String::as_str)
    }
}

impl CatalogSource for ScanSource<'_> {
    fn ids(&self, sig: &[u8; 4]) -> Vec<u32> {
        std::str::from_utf8(sig).ok().and_then(|s| SigCode::from_str(s).ok()).map(|s| self.scan.raw_form_ids_of_sig(s)).unwrap_or_default()
    }

    fn each_sub(&self, raw: u32, f: &mut dyn FnMut(&[u8; 4], &[u8])) -> bool {
        self.scan
            .with_record_subrecords(raw, |fields| {
                for field in fields {
                    if let Ok(sig) = <[u8; 4]>::try_from(field.signature.as_bytes()) {
                        f(&sig, &field.data);
                    }
                }
            })
            .is_some()
    }

    fn key(&self, raw: u32) -> Option<String> {
        let source = FormKey { local: raw & 0xFF_FFFF, plugin: self.interner.get(self.owner(raw))? };
        let target = self.mapper?.source_to_target.get(&source)?;
        Some(format!("{}|{:06X}", self.interner.resolve(target.plugin)?, target.local))
    }

    fn source_key(&self, raw: u32) -> String {
        format!("{}|{:06X}", self.owner(raw), raw & 0xFF_FFFF)
    }

    fn masters(&self) -> usize {
        self.masters.len()
    }

    fn text(&self, data: &[u8]) -> Option<String> {
        self.scan.lstring(data)
    }
}

impl Phase for StarfieldRuntimeDataPhase {
    fn name(&self) -> &'static str {
        "emit_starfield_runtime_data"
    }

    fn run(&self, ctx: &mut PhaseCtx<'_>) -> Result<PhaseReport, PhaseError> {
        if ctx.run.source != Game::Starfield || ctx.run.target != Game::Fo4 {
            return Ok(PhaseReport::default());
        }
        if ctx.mod_path.as_os_str().is_empty() {
            return Err(PhaseError::BadParams("starfield runtime data requires mod_path".into()));
        }
        let mut session = open_session(ctx.run.target_handle_id, Some(ctx.run.source_handle_id)).map_err(internal)?;
        let (masters, plugin) =
            session.handle_load_order(ctx.run.source_handle_id).map(|(m, p)| (m.to_vec(), p.to_string())).map_err(internal)?;
        let scan = session.handle_raw_scan(ctx.run.source_handle_id).map_err(internal)?;
        let source = ScanSource { scan: &scan, masters: &masters, plugin: &plugin, mapper: ctx.run.mapper_state.as_ref(), interner: &ctx.run.interner };
        let mut weapons = Vec::new();
        let mut mods = Vec::new();
        let mut sequences: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
        for raw in scan.raw_form_ids_of_sig(SigCode::from_str("WEAP").unwrap()) {
            ctx.check_cancel()?;
            if let Some(sequence) = scan.with_record_subrecords(raw, effect_sequence).flatten() {
                sequences.entry(sequence).or_default().push(raw);
            }
            let row = scan.with_record_subrecords(raw, |fields| {
                let field = |sig: &str| fields.iter().find(|f| f.signature == sig).map(|f| &f.data[..]);
                weapon_runtime(field("WFIR")?, field("WGEN").unwrap_or_default()).map(|w| (editor_id(fields), w))
            });
            weapons.extend(row.flatten().map(|row| (raw, row)));
        }
        for raw in scan.raw_form_ids_of_sig(SigCode::from_str("OMOD").unwrap()) {
            ctx.check_cancel()?;
            let row = scan.with_record_subrecords(raw, |fields| {
                let rows = mod_runtime_rows(fields.iter().find(|f| f.signature == "DATA").map(|f| &f.data[..])?);
                (!rows.is_empty()).then(|| (editor_id(fields), rows))
            });
            mods.extend(row.flatten().map(|row| (raw, row)));
        }
        let extracted = Some(ctx.source_extracted_dir).filter(|p| !p.as_os_str().is_empty());
        let materials_db = extracted.map(|root| root.join("materials").join("materialsbeta.cdb"));
        let mut grid = |material: &str| materials_native::cdb_to_bgsm::starfield_material_flipbook(materials_db.as_deref()?, material);
        let sequences: Vec<(String, Vec<DisplayNode>, Vec<u32>)> = sequences
            .into_iter()
            .filter_map(|(sequence, weapons)| {
                let (eid, form) = scan.with_record_subrecords(sequence, |fields| Some((editor_id(fields), decode_refl(&fields.iter().find(|f| f.signature == "REFL")?.data)?))).flatten()?;
                Some((eid, display_nodes(&form, &mut grid), weapons))
            })
            .filter(|(_, nodes, _)| !nodes.is_empty())
            .collect();
        let vehicles = super::starfield_vehicle_data::collect(&scan, extracted);
        let barks = super::starfield_vehicle_data::collect_barks(&scan);
        let mut skipped = 0;
        let mut target = |raw: u32| -> Option<(String, u32)> {
            let found = source.key(raw);
            if found.is_none() {
                skipped += 1;
            }
            let found = found?;
            let (plugin, local) = found.rsplit_once('|')?;
            Some((plugin.to_string(), u32::from_str_radix(local, 16).ok()?))
        };
        let weapons: Rows<WeaponRuntime> = weapons.into_iter().filter_map(|(raw, row)| Some((target(raw)?, row))).collect();
        let mods: Rows<Vec<ModProperty>> = mods.into_iter().filter_map(|(raw, row)| Some((target(raw)?, row))).collect();
        let displays: BTreeMap<String, Display> =
            sequences.into_iter().map(|(eid, nodes, raws)| (eid, Display { weapons: raws.into_iter().filter_map(&mut target).collect(), nodes })).collect();
        ctx.check_cancel()?;
        let speech = catalogs::speech::build(&source);
        let affinity = catalogs::affinity::build(&source);
        let mut condition_forms = catalogs::condition_forms::build(&source);
        let rewards = catalogs::quest_rewards::build(&source, &mut condition_forms);
        let research = catalogs::research::build(&source);
        let missions = catalogs::missions::build(&source);
        let legendary = super::starfield_legendary::resolve(&source, &conv_rules_starfield::legendary::rules(&source));
        let directory = ctx.mod_path.join(SIDECAR_DIR);
        std::fs::create_dir_all(&directory).map_err(internal)?;
        // Removes sidecars of earlier layouts (the vehicle catalog lives under B21_Vehicles).
        for stale in ["WeaponData.toml", "StarfieldConditions.toml", "WeaponParts.toml", "VehicleData.json"] {
            let _ = std::fs::remove_file(directory.join(stale));
        }
        write_atomic(&directory, WEAPON_DATA_FILE, &render_weapon_data(&weapons, &mods, &displays))?;
        write_atomic(&directory, CONDITIONS_FILE, &conditions_json())?;
        write_atomic(&directory, catalogs::speech::FILE, &speech)?;
        write_atomic(&directory, catalogs::affinity::FILE, &affinity)?;
        write_atomic(&directory, catalogs::condition_forms::FILE, &condition_forms)?;
        write_atomic(&directory, catalogs::research::FILE, &research)?;
        write_atomic(&directory, catalogs::missions::FILE, &missions)?;
        write_atomic(&directory, catalogs::quest_rewards::FILE, &rewards)?;
        let sndr = |event: &str| {
            let target = ctx.run.mapper_state.as_ref()?.source_to_target.get(ctx.run.starfield_sidecar_sndrs.get(event)?)?;
            Some(format!("{}|{:06X}", ctx.run.interner.resolve(target.plugin)?, target.local))
        };
        let keys = super::starfield_vehicle_data::Keys { form: &mut target, sndr: &sndr };
        let vehicles = super::starfield_vehicle_data::write(ctx.mod_path, &vehicles, &barks, keys)?;
        drop(scan);
        drop(session);
        let (legendary_lists, legendary_rules) = super::starfield_legendary::write(ctx, &legendary)?;
        let lossy = condition_forms.forms.iter().filter(|f| f.lossy).count();
        let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
            phase: self.name(),
            level: LogLevel::Info,
            message: format!(
                "B21_ToTheStars catalogs: {} ammo displays on {} weapons, {} speech challenges ({} scenes), {} affinity events, {} condition forms ({lossy} lossy), {} research projects, {} mission board quests, {} quests with rewards; LegendaryItemQuest: {legendary_rules} Starfield legendary rules over {legendary_lists} keyword lists",
                displays.len(),
                displays.values().map(|d| d.weapons.len()).sum::<usize>(),
                speech.challenges.len(),
                speech.scenes.len(),
                affinity.events.len(),
                condition_forms.forms.len(),
                research.projects.len(),
                missions.quests.len(),
                rewards.quests.len()
            ),
        });
        Ok(PhaseReport {
            assets_written: 8 + u32::from(vehicles > 0),
            records_added: (legendary_lists + usize::from(legendary_rules > 0)) as u32,
            records_changed: (weapons.len() + mods.len() + vehicles) as u32,
            warnings: skipped,
            ..PhaseReport::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_rules_starfield::weapon_displays::Input;

    #[test]
    fn weapon_data_json_keys_by_output_form() {
        let weapons = Rows::from([(
            ("Starfield.esm".to_string(), 0x01_2345),
            ("Beowulf".to_string(), WeaponRuntime { firing_type: 1, burst_count: 3, burst_delay: 0.25, override_rate_of_fire: true, shots_per_second: 9.0, oxygen_cost: f32::NAN }),
        )]);
        let mods = Rows::from([(
            ("Starfield.esm".to_string(), 0x00_0ABC),
            ("mod_Beowulf_Burst".to_string(), vec![ModProperty { code: "FBUR".into(), op: "add", value: json!(1), value2: None }]),
        )]);
        let node = DisplayNode { name: "AmmoCountTens:0".into(), input: Input::Count, last: 99, digit: Some(10), visible: vec![(0, false), (10, true)], uv: Vec::new(), color: Vec::new() };
        let displays = BTreeMap::from([("Counter".to_string(), Display { weapons: vec![("Starfield.esm".into(), 0x01_2345)], nodes: vec![node] })]);
        let text = serde_json::to_string_pretty(&render_weapon_data(&weapons, &mods, &displays)).unwrap();
        let doc: serde_json::Value = serde_json::from_str(&text).unwrap();
        let w = &doc["weapons"]["Starfield.esm|012345"];
        assert_eq!(w["editor_id"], "Beowulf");
        assert_eq!((w["firing_type"].as_u64(), w["burst_count"].as_u64()), (Some(1), Some(3)));
        assert_eq!((w["burst_delay"].as_f64(), w["shots_per_second"].as_f64(), w["oxygen_cost"].as_f64()), (Some(0.25), Some(9.0), Some(0.0)), "NaN is written as 0");
        assert_eq!(w["override_rate_of_fire"], true);
        let m = &doc["mods"]["Starfield.esm|000ABC"]["properties"][0];
        assert_eq!((m["code"].as_str(), m["op"].as_str(), m["value"].as_i64(), m.get("value2")), (Some("FBUR"), Some("add"), Some(1), None));
        assert_eq!(
            doc["displays"]["Counter"],
            json!({ "weapons": ["Starfield.esm|012345"], "nodes": [{ "name": "AmmoCountTens:0", "input": "count", "last": 99, "digit": 10, "visible": [[0, false], [10, true]] }] })
        );
        assert_eq!(doc["version"], 1);
        assert_eq!(conditions_json()["functions"]["858"][0], "BodyHasKeyword");
    }
}
