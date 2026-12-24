//! The FNV/FO3 seeds for the mapper state and the creature-plan reservations, run before the driver. [`seed_mapper`] runs the
//! preflight EditorID remap (existing mappings win), then the forced substitutions that overwrite it (legacy `SOUN` → the FO4
//! `SNDR` of the same EditorID, the humanoid `RACE`s, the embedded-ammo `AMMO`s), then generates one `EQUP` per embedded weapon
//! slot. [`reserve_creature_npcs`] makes the creature-dependency plan's `NPC_` reservations.

use conv_core::converter_ids::ConverterKey;
use conv_core::error::ConversionError;
use std::collections::BTreeSet;

use conv_core::plugin::{Sig, Sub};
use conv_translate::default::{zstring, Kind};
use conv_translate::driver::mapper::{allows_remap, Mapper, MapperState};
use conv_translate::rec::TRec;
use conv_translate::site::FormKey;
use conv_translate::world::World;
use rayon::prelude::*;
use rustc_hash::FxHashMap;

use super::lane_a::{embedded_slot_plugin, intern_embedded_weapon_slots, FO4_MASTER};

const FO4_HUMAN_RACE: u32 = 0x01_3746;
const FO4_HUMAN_CHILD_RACE: u32 = 0x11_D83F;
const FO4_GHOUL_RACE: u32 = 0x0E_AFB6;

pub const HUMANOID_RACES: &[(&str, u32)] = &[
    ("CaucasianOldAged", FO4_HUMAN_RACE),
    ("AfricanAmericanOldAged", FO4_HUMAN_RACE),
    ("AsianOldAged", FO4_HUMAN_RACE),
    ("HispanicOldAged", FO4_HUMAN_RACE),
    ("AfricanAmericanRaider", FO4_HUMAN_RACE),
    ("AsianRaider", FO4_HUMAN_RACE),
    ("HispanicRaider", FO4_HUMAN_RACE),
    ("CaucasianRaider", FO4_HUMAN_RACE),
    ("TestQACaucasian", FO4_HUMAN_RACE),
    ("HispanicOld", FO4_HUMAN_RACE),
    ("HispanicChild", FO4_HUMAN_CHILD_RACE),
    ("CaucasianOld", FO4_HUMAN_RACE),
    ("CaucasianChild", FO4_HUMAN_CHILD_RACE),
    ("AsianOld", FO4_HUMAN_RACE),
    ("AsianChild", FO4_HUMAN_CHILD_RACE),
    ("AfricanAmericanOld", FO4_HUMAN_RACE),
    ("AfricanAmericanChild", FO4_HUMAN_CHILD_RACE),
    ("AfricanAmerican", FO4_HUMAN_RACE),
    ("Ghoul", FO4_GHOUL_RACE),
    ("Asian", FO4_HUMAN_RACE),
    ("Hispanic", FO4_HUMAN_RACE),
    ("Caucasian", FO4_HUMAN_RACE),
    ("Christine", FO4_HUMAN_RACE),
    ("WhitelegsCacasians", FO4_HUMAN_RACE),
    ("WhiteLegsAfricanAmerican", FO4_HUMAN_RACE),
    ("DeadHorseCaucasian", FO4_HUMAN_RACE),
    ("DeadHorseAfricanAmerican", FO4_HUMAN_RACE),
    ("SorrowAfricanAmerican", FO4_HUMAN_RACE),
    ("SorrowCacasian", FO4_HUMAN_RACE),
    ("Lobotomites", FO4_HUMAN_RACE),
    ("MarkedMenGhoul", FO4_GHOUL_RACE),
    ("DLCPittHispanicMut", FO4_HUMAN_RACE),
    ("DLCPittAsianMut", FO4_HUMAN_RACE),
    ("DLCPittCaucasianMut", FO4_HUMAN_RACE),
    ("DLCPittAfricanAmericanMut", FO4_HUMAN_RACE),
    ("HispanicTribal", FO4_HUMAN_RACE),
    ("CaucasianTribal", FO4_HUMAN_RACE),
    ("AsianTribal", FO4_HUMAN_RACE),
    ("AfricanAmericanTribal", FO4_HUMAN_RACE),
];

/// Every FNV/FO3 race is humanoid (creatures are `CREA`), so the ghoul head or the Child flag (`DATA` flags bit 1 at byte 32)
/// is all that picks the FO4 race.
fn fallback_humanoid_race(rec: &conv_core::plugin::Rec) -> u32 {
    const CHILD: u32 = 0x2;
    if rec.subs.iter().any(|s| s.sig == *b"MODL" && zstring(&s.data).to_ascii_lowercase().contains("headghoul")) {
        return FO4_GHOUL_RACE;
    }
    let flags = rec.first(b"DATA").and_then(|data| data.get(32..36)).map_or(0, |b| u32::from_le_bytes(b.try_into().unwrap()));
    if flags & CHILD != 0 { FO4_HUMAN_CHILD_RACE } else { FO4_HUMAN_RACE }
}

const AMMO_SUBSTITUTES: &[(&str, &str, u32)] = &[
    ("Ammo10mm", FO4_MASTER, 0x01_F276),
    ("Ammo4570", "DLCCoast.esm", 0x02_C8B1),
    ("Ammo5mm", FO4_MASTER, 0x01_F66C),
    ("Ammo308", FO4_MASTER, 0x01_F66B),
    ("Ammo44", FO4_MASTER, 0x09_221C),
    ("Ammo50MG", FO4_MASTER, 0x01_F279),
    ("Ammo556mm", FO4_MASTER, 0x01_F278),
    ("Ammo762mm", "DLCNukaWorld.esm", 0x03_7897),
    ("AmmoShotgunShell", FO4_MASTER, 0x01_F673),
];

pub struct PreflightRow {
    pub editor_id: String,
    pub target: FormKey,
    pub sig: Sig,
}

pub struct Generated {
    pub trec: TRec,
    pub kinds: Vec<Kind>,
}

fn source_editor_ids(world: &World) -> Vec<(FormKey, String, Sig)> {
    let ids: Vec<u32> = world.source.all_form_ids().collect();
    ids.par_iter()
        .filter_map(|&raw| {
            let rec = world.source.read(raw)?;
            let eid = zstring(rec.first(b"EDID")?);
            (!eid.is_empty()).then(|| Some((world.source_key(raw)?, eid, rec.sig))).flatten()
        })
        .collect()
}

pub const SEEDS: [&str; 7] = ["preflight", "sound_descriptors", "humanoid_races", "ammo", "embedded_slots", "creature_combat_styles", "engine_markers"];

/// Engine forms placed as REFR bases with no record in the master; FO4 has the same STATs at the same ids (0x17 PlaneMarker,
/// 0x20 PortalMarker).
const ENGINE_MARKERS: [u32; 2] = [0x17, 0x20];

/// The two engine items FO4 hardcodes at the same ids: Lockpick (0x0A, FO4 BobbyPin) and Caps001 (0x0F). Their source ids are
/// below the preserved range, so without this each would get a look-alike MISC that FO4 never counts as either.
const ENGINE_ITEMS: [u32; 2] = [0x0A, 0x0F];
const CAPS_LOCAL: u32 = 0x0F;

/// FNV's loose "Bottle Cap" MISC (1017C6) that leveled lists and containers hand out; its script adds Caps001 on pickup, so it
/// maps to FO4 caps.
const SUNSET_SARSAPARILLA_CAP: &str = "NVSSCap";

/// Source key plugin of the generated gun-creature combat styles: local 1 = ranged only, 2 = ranged + melee.
pub const CREATURE_COMBAT_STYLE_PLUGIN: &str = "B21_LegacyCreatureCombatStyle.esm";
pub const RANGED_CREATURE_COMBAT_STYLE: u32 = 1;
pub const RANGED_MELEE_CREATURE_COMBAT_STYLE: u32 = 2;

pub fn seed_mapper(world: &mut World, state: &mut MapperState, preflight: &[PreflightRow]) -> Result<Vec<Generated>, ConversionError> {
    seed_mapper_without(world, state, preflight, &[])
}

pub fn seed_mapper_without(world: &mut World, state: &mut MapperState, preflight: &[PreflightRow], drop: &[String]) -> Result<Vec<Generated>, ConversionError> {
    let on = |seed: &str| !drop.iter().any(|d| d == seed);
    let weapons: BTreeSet<String> = intern_embedded_weapon_slots(world).into_iter().collect();
    let entries = source_editor_ids(world);
    let fo4 = |world: &World, local: u32| FormKey { plugin: world.names.get(FO4_MASTER).expect("Fallout4.esm is interned"), local };

    if on("preflight") && state.options.use_base_game_assets && !preflight.is_empty() {
        let mut targets: FxHashMap<(String, Sig), FormKey> = FxHashMap::default();
        for row in preflight.iter().filter(|r| !r.editor_id.is_empty()) {
            targets.entry((row.editor_id.to_ascii_lowercase(), row.sig)).or_insert(row.target);
        }
        for (source, eid, sig) in &entries {
            if state.options.blocked_sources.contains(source) || !allows_remap(&state.options, sig, eid) {
                continue;
            }
            let Some(&target) = targets.get(&(eid.to_ascii_lowercase(), *sig)) else { continue };
            let shared_dna = state.options.shared_dna_sigs.iter().any(|s| s.eq_ignore_ascii_case(sig));
            if !shared_dna || target.local & 0x00FF_FFFF == source.local & 0x00FF_FFFF {
                world.mapper.entry(*source).or_insert(target);
            }
        }
    }
    for (source, eid, sig) in &entries {
        if on("sound_descriptors")
            && sig == b"SOUN"
            && let Some(&(target, _)) = state.eids.matches(eid).and_then(|m| m.iter().find(|(_, s)| s == b"SNDR"))
        {
            world.mapper.insert(*source, target);
        }
    }
    let legacy_actors = matches!(world.config.source_game.as_str(), "fnv" | "fo3");
    for (source, eid, sig) in &entries {
        if !on("humanoid_races") || sig != b"RACE" {
            continue;
        }
        let local = match HUMANOID_RACES.iter().find(|(name, _)| name.eq_ignore_ascii_case(eid)) {
            Some((_, local)) => *local,
            // A mod's own race: emitted, it would be a RACE with no data (the RACE map drops every legacy field).
            None if legacy_actors && source.plugin == world.names.get(&world.source.name).expect("source is interned") => {
                let raw = (world.source.own_index() << 24) | source.local;
                world.source.read(raw).map_or(FO4_HUMAN_RACE, |rec| fallback_humanoid_race(&rec))
            }
            None => continue,
        };
        let target = fo4(world, local);
        world.mapper.insert(*source, target);
    }
    for (source, eid, sig) in &entries {
        if on("ammo")
            && sig == b"AMMO"
            && let Some((_, plugin, local)) = AMMO_SUBSTITUTES.iter().find(|(name, _, _)| name == eid)
        {
            let target = FormKey { plugin: world.names.intern(plugin), local: *local };
            world.mapper.insert(*source, target);
        }
    }
    if on("engine_markers") && matches!(world.config.source_game.as_str(), "fnv" | "fo3") {
        // Every plugin of the load order: a DLC or merged source names the base game's markers through any master index.
        for index in 0..=world.source.masters.len() as u32 {
            for local in ENGINE_MARKERS.into_iter().chain(ENGINE_ITEMS) {
                let source = world.source_key(index << 24 | local).expect("nonzero id");
                let target = fo4(world, local);
                world.mapper.entry(source).or_insert(target);
            }
        }
        for (source, eid, sig) in &entries {
            if sig == b"MISC" && eid == SUNSET_SARSAPARILLA_CAP {
                let target = fo4(world, CAPS_LOCAL);
                world.mapper.entry(*source).or_insert(target);
            }
        }
    }

    let mut mapper = Mapper { state, map: &mut world.mapper };
    let mut records = Vec::new();
    for weapon in weapons.into_iter().filter(|_| on("embedded_slots")) {
        let slot_plugin = embedded_slot_plugin(&weapon);
        let slot = FormKey { plugin: world.names.get(&slot_plugin).expect("interned above"), local: 1 };
        let key = ConverterKey::new("EQUP.embedded_slot", &slot_plugin);
        let target = mapper.allocate_keyed(slot, &key)?;
        records.push(equp(target));
    }
    if on("creature_combat_styles") {
        let plugin = world.names.intern(CREATURE_COMBAT_STYLE_PLUGIN);
        for (local, melee) in [(RANGED_CREATURE_COMBAT_STYLE, false), (RANGED_MELEE_CREATURE_COMBAT_STYLE, true)] {
            let key = ConverterKey::new("CSTY.singleton", format_args!("{CREATURE_COMBAT_STYLE_PLUGIN}|{local}"));
            let target = mapper.allocate_keyed(FormKey { plugin, local }, &key)?;
            records.push(ranged_creature_combat_style(target, melee));
        }
    }
    Ok(records)
}

/// FO4 `csSentryBot` (0B9D66) made to hold range, for creatures with guns: Offensive/Defensive 0.5 and RangeMult 0.5
/// (CombatAIFormulas::CalcOptimalRanges), short charges, no sprint-charge, and no cover search, waiting or crouching (a
/// creature rig has no cover graph). Melee/unarmed scoring drops to 0.1 when the creature has no melee attack.
fn ranged_creature_combat_style(key: FormKey, melee: bool) -> Generated {
    let floats = |values: &[f32]| values.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>();
    let (melee_score, unarmed_score) = if melee { (1.1, 1.0) } else { (0.1, 0.1) };
    // Dueling fallback 0.03 and RangeMult 0.5 (csSupermutantRangedAuto's): 1.0 / 1.0 backed the bridged sentry bot off to
    // 800-1200 u and drove it away facing off-target.
    let mut close_range = floats(&[0.0, 0.03, 0.12, 0.14, 0.2, 0.0, 0.0, 0.0, 0.0]);
    close_range.extend(0u32.to_le_bytes());
    close_range.extend(0.5f32.to_le_bytes());
    let editor_id = if melee { "B21_LegacyCreatureRangedMeleeCombatStyle" } else { "B21_LegacyCreatureRangedCombatStyle" };
    let mut edid = editor_id.as_bytes().to_vec();
    edid.push(0);
    let subs = vec![
        Sub { sig: *b"EDID", data: edid },
        Sub { sig: *b"CSGD", data: floats(&[0.5, 0.5, 1.0, melee_score, 1.0, 2.0, 1.0, unarmed_score, 1.0, 0.0, 0.0, 0.0]) },
        Sub { sig: *b"CSME", data: floats(&[10.0, 1.0, 1.0, 10.0, 1.0, 1.0, 1.0, 0.1, 1.0, 1.0]) },
        Sub { sig: *b"CSRA", data: floats(&[1.0]) },
        Sub { sig: *b"CSCR", data: close_range },
        Sub { sig: *b"CSLR", data: floats(&[1.0, 1.0, 0.0, 0.0, 0.5]) },
        Sub { sig: *b"CSCV", data: floats(&[0.0]) },
        Sub { sig: *b"CSFL", data: floats(&[0.5, 1.0, 0.5, 0.5, 0.5, 0.5, 0.5, 0.75]) },
        Sub { sig: *b"DATA", data: 0x11u32.to_le_bytes().to_vec() },
    ];
    let kinds = vec![Kind::Str, Kind::Bytes, Kind::Bytes, Kind::Bytes, Kind::Bytes, Kind::Bytes, Kind::Bytes, Kind::Bytes, Kind::Uint(4)];
    Generated {
        trec: TRec { sig: *b"CSTY", key, flags: 0, version_control: 0, form_version: 0, version2: 0, subs, sites: Vec::new(), warnings: Vec::new() },
        kinds,
    }
}

/// No `EDID`: `add_record_native` writes fields only.
fn equp(key: FormKey) -> Generated {
    let subs = vec![Sub { sig: *b"DATA", data: vec![0; 4] }, Sub { sig: *b"ANAM", data: vec![0; 4] }];
    Generated {
        trec: TRec { sig: *b"EQUP", key, flags: 0, version_control: 0, form_version: 0, version2: 0, subs, sites: Vec::new(), warnings: Vec::new() },
        kinds: vec![Kind::Uint(4), Kind::Uint(4)],
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NpcReservation {
    pub source: FormKey,
    pub target: FormKey,
}

fn sorted(world: &World, sources: &[FormKey]) -> Vec<FormKey> {
    let mut sources = sources.to_vec();
    sources.sort_by_key(|s| (world.names.name(s.plugin).to_ascii_lowercase(), s.local));
    sources.dedup();
    sources
}

fn lease(state: &mut MapperState, ids: &[u32]) -> Result<(), u32> {
    let mut unique = rustc_hash::FxHashSet::default();
    if let Some(&id) = ids.iter().find(|&&id| id == 0 || !unique.insert(id) || !state.used.contains(&id) || state.reserved.contains(&id) || state.leased.contains(&id)) {
        return Err(id);
    }
    for &id in ids {
        state.used.remove(&id);
        state.reserved.insert(id);
        state.leased.insert(id);
    }
    Ok(())
}

fn reserve(map: &mut FxHashMap<FormKey, FormKey>, state: &mut MapperState, sources: &[FormKey], conflict: &str) -> Result<Vec<NpcReservation>, ConversionError> {
    if let Some(source) = sources.iter().find(|s| map.contains_key(s)) {
        return Err(ConversionError::Conflict(format!("{conflict}: {:06X}", source.local)));
    }
    let mut mapper = Mapper { state, map };
    let reservations: Vec<NpcReservation> = sources
        .iter()
        .map(|&source| {
            let key = ConverterKey::new("NPC_.creature", conv_core::converter_ids::form(mapper.state.options.plugin_name(source.plugin), source.local));
            let target = mapper.allocate_keyed(source, &key)?;
            Ok(NpcReservation { source, target })
        })
        .collect::<Result<_, ConversionError>>()?;
    let ids: Vec<u32> = reservations.iter().map(|r| r.target.local).collect();
    lease(state, &ids).map_err(|local| ConversionError::Conflict(format!("generated creature record {local:06X} was not freshly allocated")))?;
    Ok(reservations)
}

/// One generated `NPC_` id per primary `CREA`, then one per ancillary `NPC_`; every id is leased. On error nothing changes.
pub fn reserve_creature_npcs(
    world: &mut World,
    state: &mut MapperState,
    primary: &[FormKey],
    expected_candidates: usize,
    ancillary: &[FormKey],
) -> Result<(Vec<NpcReservation>, Vec<NpcReservation>), ConversionError> {
    let primary = sorted(world, primary);
    if primary.len() != expected_candidates {
        return Err(ConversionError::InvalidData(format!("legacy creature primary reservation accounting mismatch: expected={expected_candidates} candidate_crea={}", primary.len())));
    }
    let ancillary = sorted(world, ancillary);
    let (mut staged_state, mut staged_map) = (state.clone(), world.mapper.clone());
    let p = reserve(&mut staged_map, &mut staged_state, &primary, "legacy creature source already has a mapping before NPC reservation")?;
    let a = reserve(&mut staged_map, &mut staged_state, &ancillary, "legacy ancillary NPC source already has a mapping before reservation")?;
    *state = staged_state;
    world.mapper = staged_map;
    Ok((p, a))
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_translate::driver::mapper::{EidIndex, MapperOptions};
    use conv_translate::world::RunConfig;
    use std::sync::Arc;

    #[test]
    fn a_mods_own_races_map_to_the_fo4_human_child_or_ghoul_race() {
        let race = |local: u32, eid: &str, head: &str, flags: u32| {
            let mut data = vec![0; 36];
            data[32..].copy_from_slice(&flags.to_le_bytes());
            let sub = |sig: &[u8; 4], data: Vec<u8>| Sub { sig: *sig, data };
            let z = |text: &str| [text.as_bytes(), &[0]].concat();
            conv_core::plugin::Rec {
                sig: *b"RACE",
                form_id: 0x0100_0000 | local,
                flags: 0,
                version_control: 0,
                form_version: 15,
                version2: 0,
                subs: vec![sub(b"EDID", z(eid)), sub(b"DATA", data), sub(b"INDX", vec![0; 4]), sub(b"MODL", z(head))],
            }
        };
        let records = [
            race(0x800, "TFCaucasianEmaciated", "thefrontier\\characters\\headhuman.nif", 1),
            race(0x801, "TFCharlieRace", "Characters\\Head\\HeadGhoul.NIF", 1),
            race(0x802, "TFKidRace", "Characters\\Head\\HeadChild.NIF", 3),
            race(0x803, "Caucasian", "Characters\\Head\\HeadGhoul.NIF", 1),
        ];
        let source = conv_core::plugin::Plugin::from_records("The Frontier.esm", &["FalloutNV.esm"], &records).unwrap();
        let fo4 = conv_core::plugin::Plugin::from_records(FO4_MASTER, &[], &[]).unwrap();
        let config = RunConfig { source_game: "fnv".into(), target_game: "fo4".into(), output_plugin: "Out.esm".into(), target_localized: true };
        let mut world = World::new(config, Arc::new(source), false, Default::default(), Vec::new(), vec![Arc::new(fo4)]).unwrap();
        let mut state = MapperState::new(MapperOptions::default(), Arc::new(EidIndex::default()));
        seed_mapper(&mut world, &mut state, &[]).unwrap();
        let mapped = |local: u32| world.mapper[&world.source_key(0x0100_0000 | local).unwrap()].local;
        assert_eq!(
            [mapped(0x800), mapped(0x801), mapped(0x802), mapped(0x803)],
            [FO4_HUMAN_RACE, FO4_GHOUL_RACE, FO4_HUMAN_CHILD_RACE, FO4_HUMAN_RACE],
            "a listed EditorID wins over the head model"
        );
    }

    #[test]
    fn ranged_creature_combat_styles_have_fo4_layouts() {
        let f32_at = |data: &[u8], index: usize| f32::from_le_bytes(data[index * 4..index * 4 + 4].try_into().unwrap());
        for melee in [false, true] {
            let style = ranged_creature_combat_style(FormKey { plugin: Default::default(), local: 0x800 }, melee);
            let sub = |sig: &[u8; 4]| style.trec.subs.iter().find(|sub| &sub.sig == sig).unwrap().data.clone();
            let sizes = style.trec.subs.iter().map(|sub| (sub.sig, sub.data.len())).collect::<Vec<_>>();
            assert_eq!(&sizes[1..], &[(*b"CSGD", 48), (*b"CSME", 40), (*b"CSRA", 4), (*b"CSCR", 44), (*b"CSLR", 20), (*b"CSCV", 4), (*b"CSFL", 32), (*b"DATA", 4)]);
            assert_eq!(style.kinds.len(), style.trec.subs.len());
            let general = sub(b"CSGD");
            assert_eq!((f32_at(&general, 0), f32_at(&general, 1)), (0.5, 0.5));
            assert_eq!(f32_at(&general, 3), if melee { 1.1 } else { 0.1 });
            let long_range = sub(b"CSLR");
            assert_eq!((f32_at(&long_range, 2), f32_at(&long_range, 3), f32_at(&long_range, 4)), (0.0, 0.0, 0.5));
            assert_eq!(f32_at(&sub(b"CSCR"), 1), 0.03, "dueling fallback stays low, or gun creatures back away");
            assert_eq!(f32_at(&sub(b"CSCV"), 0), 0.0);
        }
    }
}
