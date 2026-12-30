//! Mapper seeding for FO76 -> FO4: the XDI scene keyword, the target-preflight EditorID remap with FO76's
//! aliases and its creature-skin skips, the VOLI -> GDRY donors and the forced
//! keyword/race/base-object/location-ref-type substitutions. The preflight remap keeps an existing mapping;
//! every later table overwrites.

use conv_core::plugin::{Rec, Sig};
use conv_translate::driver::mapper::{allows_remap, MapperState};
use conv_translate::driver::policy::{is_fo76_decal_texture_set, is_static_marker_editor_id, FO76_MASTER};
use conv_translate::site::FormKey;
use conv_translate::world::World;
use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};

use super::dialogue::{XDI_MASTER_NAME, XDI_SCENE_KEYWORD_FORM_ID};
use super::places::god_ray_donor;
use crate::omod_weapons::FO76_FO4_FORCED_KEYWORD_SUBSTITUTIONS;

const FO4: &str = "Fallout4.esm";

const FORCED_RACES: &[(u32, &str, u32)] = &[
    (0x0079_CCE7, FO4, 0x000E_AFB6),            // GHL_PlayerGhoulRace -> GhoulRace
    (0x0077_2F32, "DLCRobot.esm", 0x0000_1129), // ProtectronFastRace -> DLC01RoboBrainRace
];
const FORCED_BASE_OBJECTS: &[(u32, u32)] = &[(0x003B_D4F4, 0x000C_1AEB)]; // WorkshopWorkbenchPublic -> WorkshopWorkbench
const FORCED_LOCATION_REF_TYPES: &[(u32, u32)] = &[(0x0000_3956, 0x0000_3956)]; // LocationClearActor -> Boss
/// AmmoSyringer: FO4 opens its syringe container for any weapon fed by this record, its default object. FO76's
/// syringers fire plain ammunition, so on FO4's record they can never be loaded.
const SYRINGER_AMMO: u32 = 0x18_506B;
/// RadStormSpell: FO4's asks for the Commonwealth's own rad storm, so another land's storm never gives radiation.
const RAD_STORM_SPELL: u32 = 0x1C_5E7B;
const HUMAN_RACE: u32 = 0x01_3746;
const POWER_ARMOR_RACE: u32 = 0x01_D31E;

pub type PreflightRow = (String, FormKey, Sig);

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Seeded {
    pub preflight: usize,
    pub creature_skin_skips: usize,
    pub material_swap_skips: usize,
    pub light_model_skips: usize,
    pub voli: usize,
    pub forced: usize,
}

fn source_entries(world: &World) -> Vec<(String, FormKey, Sig)> {
    let mut sigs: Vec<Sig> = world.source_defs.recs.keys().copied().collect();
    sigs.sort_unstable();
    let ids: Vec<(Sig, u32)> = sigs.iter().flat_map(|s| world.source.form_ids(s).iter().map(move |id| (*s, *id))).collect();
    ids.par_iter()
        .filter_map(|&(sig, raw)| {
            let rec = world.source.read(raw)?;
            let eid = conv_translate::default::zstring(rec.first(b"EDID")?);
            (!eid.is_empty()).then(|| Some((eid, world.source_key(raw)?, sig))).flatten()
        })
        .collect()
}

fn has_creature_weapon_prefix(eid: &str) -> bool {
    let mut c = eid.chars();
    c.next() == Some('c') && c.next() == Some('r') && c.next().is_some_and(char::is_uppercase)
}

fn alias(eid: &str, lower: &str, key: FormKey, sig: Sig, by_key: &FxHashMap<(String, Sig), FormKey>, by_local: &FxHashMap<(u32, Sig), FormKey>) -> Option<FormKey> {
    let named = match &sig {
        b"COLL" => (lower == "l_proj_no_collide_proj").then_some("l_spell"),
        b"VTYP" => lower.eq_ignore_ascii_case("CrSuperMutant01").then_some("crsupermutant"),
        _ => None,
    };
    if let Some(t) = named.and_then(|a| by_key.get(&(a.to_string(), sig))) {
        return Some(*t);
    }
    let mut weap: Vec<&str> = Vec::new();
    if has_creature_weapon_prefix(eid)
        && let Some(a) = lower.strip_prefix("cr").filter(|s| !s.is_empty())
    {
        weap.push(a);
    }
    if let Some(a) = lower.strip_prefix("zzz_").filter(|s| !s.is_empty()) {
        weap.push(a);
    }
    if let Some(t) = weap.iter().find_map(|a| by_key.get(&(a.to_string(), sig))) {
        return Some(*t);
    }
    let local_alias = &sig == b"WEAP" && (has_creature_weapon_prefix(eid) || lower.starts_with("zzz_"));
    local_alias.then(|| by_local.get(&(key.local, sig)).copied()).flatten()
}

/// A source ARMO whose EditorID names a target ARMO and contains "skin", worn by a race that is neither human
/// / power armor nor named like a target RACE, stays source-owned, and so do its addons (`MODL`).
fn creature_skin_skips(world: &World, entries: &[(String, FormKey, Sig)], preflight: &[PreflightRow]) -> FxHashSet<FormKey> {
    let target_eids = |sig: &Sig| -> FxHashSet<String> { preflight.iter().filter(|(_, _, s)| s == sig).map(|(e, _, _)| e.to_ascii_lowercase()).collect() };
    let (armors, races) = (target_eids(b"ARMO"), target_eids(b"RACE"));
    let race_eid: FxHashMap<FormKey, &str> = entries.iter().filter(|(_, _, s)| s == b"RACE").map(|(e, k, _)| (*k, e.as_str())).collect();
    let fo4 = world.names.get(FO4);
    let fo76 = world.names.get(FO76_MASTER);
    let raw_key = |data: &[u8]| data.get(..4).and_then(|d| world.source_key(u32::from_le_bytes(d.try_into().unwrap())));
    let mut blocked = FxHashSet::default();
    for (eid, key, _) in entries.iter().filter(|(_, _, s)| s == b"ARMO") {
        if !armors.contains(&eid.to_ascii_lowercase()) || !eid.to_ascii_lowercase().contains("skin") {
            continue;
        }
        let Some(rec) = world.source.read(raw_of(world, *key)) else { continue };
        let Some(race) = rec.first(b"RNAM").and_then(raw_key) else { continue };
        let human = (Some(race.plugin) == fo4 || Some(race.plugin) == fo76) && matches!(race.local, HUMAN_RACE | POWER_ARMOR_RACE);
        if human || race_eid.get(&race).is_some_and(|e| races.contains(&e.to_ascii_lowercase())) {
            continue;
        }
        blocked.insert(*key);
        blocked.extend(rec.subs.iter().filter(|s| s.sig == *b"MODL").filter_map(|s| raw_key(&s.data)));
    }
    blocked
}

/// A source MSWP whose EditorID names a target MSWP that substitutes differently stays source-owned. FO76
/// re-authored 230 of its 3334 FO4 namesakes for its own materials: `DLC01Robot_BaseWhite` swaps the Handy
/// legs to `HandyLegsWhite.BGSM` in FO76 but to Automatron's palette remap in DLCRobot.esm, so Whitespring's
/// white Mr. Gutsy came out yellow.
fn material_swap_skips(world: &World, entries: &[(String, FormKey, Sig)], preflight: &[PreflightRow]) -> FxHashSet<FormKey> {
    differing_namesakes(world, entries, preflight, b"MSWP", |source, target| substitutions(source) != substitutions(target))
}

/// A source LIGH with a model never takes a target namesake without one, nor the reverse. FO76's
/// `WorkshopStreetOilLampPost` is the bare light of add-on node 1078; DLCworkshop01.esm's is a placeable lamp
/// post whose mesh can hold node 1078 itself: a stack overflow.
fn light_model_skips(world: &World, entries: &[(String, FormKey, Sig)], preflight: &[PreflightRow]) -> FxHashSet<FormKey> {
    let has_model = |rec: &Rec| rec.first(b"MODL").is_some_and(|path| !conv_translate::default::zstring(path).is_empty());
    differing_namesakes(world, entries, preflight, b"LIGH", |source, target| has_model(source) != has_model(target))
}

fn differing_namesakes(
    world: &World,
    entries: &[(String, FormKey, Sig)],
    preflight: &[PreflightRow],
    sig: &Sig,
    differs: impl Fn(&Rec, &Rec) -> bool,
) -> FxHashSet<FormKey> {
    let mut targets: FxHashMap<String, FormKey> = FxHashMap::default();
    for (eid, key, _) in preflight.iter().filter(|(_, _, s)| s == sig) {
        targets.entry(eid.to_ascii_lowercase()).or_insert(*key);
    }
    let target_record = |key: FormKey| {
        let master = world.masters.iter().find(|m| world.names.get(&m.name) == Some(key.plugin))?;
        master.read((master.own_index() << 24) | key.local)
    };
    entries
        .iter()
        .filter(|(_, _, s)| s == sig)
        .filter_map(|(eid, key, _)| {
            let target = target_record(*targets.get(&eid.to_ascii_lowercase())?)?;
            let source = world.source.read(raw_of(world, *key))?;
            differs(&source, &target).then_some(*key)
        })
        .collect()
}

fn substitutions(rec: &Rec) -> Vec<(String, String, Option<u32>)> {
    let path = |data: &[u8]| conv_translate::default::zstring(data).to_ascii_lowercase().replace('/', "\\");
    let mut rows: Vec<(String, String, Option<u32>)> = Vec::new();
    for sub in &rec.subs {
        match &sub.sig {
            b"BNAM" => rows.push((path(&sub.data), String::new(), None)),
            b"SNAM" => {
                if let Some(row) = rows.last_mut() {
                    row.1 = path(&sub.data);
                }
            }
            b"CNAM" => {
                if let Some(row) = rows.last_mut() {
                    row.2 = sub.data.get(..4).map(|d| u32::from_le_bytes(d.try_into().unwrap()));
                }
            }
            _ => {}
        }
    }
    rows.sort_unstable();
    rows
}

fn raw_of(world: &World, key: FormKey) -> u32 {
    let name = world.names.name(key.plugin);
    let index = world.source.masters.iter().position(|m| m.eq_ignore_ascii_case(name)).unwrap_or(world.source.masters.len());
    ((index as u32) << 24) | key.local
}

fn preflight_mappings(state: &MapperState, entries: &[(String, FormKey, Sig)], preflight: &[PreflightRow], skips: &FxHashSet<FormKey>) -> Vec<(FormKey, FormKey)> {
    let mut by_key: FxHashMap<(String, Sig), FormKey> = FxHashMap::default();
    let mut by_local: FxHashMap<(u32, Sig), FormKey> = FxHashMap::default();
    for (eid, key, sig) in preflight {
        by_key.entry((eid.to_ascii_lowercase(), *sig)).or_insert(*key);
        by_local.entry((key.local, *sig)).or_insert(*key);
    }
    let o = &state.options;
    let shared_dna = |sig: &Sig| o.shared_dna_sigs.iter().any(|s| s.eq_ignore_ascii_case(sig));
    let mut out = Vec::new();
    for (eid, key, sig) in entries {
        if skips.contains(key) || o.blocked_sources.contains(key) {
            continue;
        }
        // INFO identity depends on the parent DIAL, unknown here; decals stay source-owned.
        let allowed = !matches!(sig, b"CELL" | b"INFO") && !is_fo76_decal_texture_set(sig, eid) && (is_static_marker_editor_id(sig, eid) || allows_remap(o, sig, eid));
        if !allowed {
            continue;
        }
        let lower = eid.to_ascii_lowercase();
        if let Some(&t) = by_key.get(&(lower.clone(), *sig)) {
            if !shared_dna(sig) || t.local == key.local {
                out.push((*key, t));
            }
            continue;
        }
        if let Some(t) = alias(eid, &lower, *key, *sig, &by_key, &by_local) {
            out.push((*key, t));
        }
    }
    out
}

pub fn seed(world: &mut World, state: &mut MapperState, preflight: &[PreflightRow]) -> Seeded {
    let mut seeded = Seeded::default();
    if world.masters.iter().any(|m| m.name.eq_ignore_ascii_case(XDI_MASTER_NAME)) {
        let xdi = FormKey { plugin: world.names.intern(XDI_MASTER_NAME), local: XDI_SCENE_KEYWORD_FORM_ID };
        world.mapper.insert(xdi, xdi);
    }
    let entries = source_entries(world);
    if state.options.use_base_game_assets && !preflight.is_empty() {
        let skips = creature_skin_skips(world, &entries, preflight);
        seeded.creature_skin_skips = skips.len();
        let swaps = material_swap_skips(world, &entries, preflight);
        seeded.material_swap_skips = swaps.len();
        let lights = light_model_skips(world, &entries, preflight);
        seeded.light_model_skips = lights.len();
        // Blocked, not just skipped: the translator's EditorID lookup would remap them later anyway.
        let plugin = world.names.intern(FO76_MASTER);
        let own = [SYRINGER_AMMO, RAD_STORM_SPELL].map(|local| FormKey { plugin, local });
        state.options.blocked_sources.extend(swaps.into_iter().chain(lights).chain(own));
        for (s, t) in preflight_mappings(state, &entries, preflight, &skips) {
            if let std::collections::hash_map::Entry::Vacant(v) = world.mapper.entry(s) {
                v.insert(t);
                seeded.preflight += 1;
            }
        }
    }
    let fo4 = world.names.intern(FO4);
    for (eid, key, _) in entries.iter().filter(|(_, _, s)| s == b"VOLI") {
        world.mapper.insert(*key, FormKey { plugin: fo4, local: god_ray_donor(eid) });
        seeded.voli += 1;
    }
    let fo76 = world.names.intern(FO76_MASTER);
    let mut forced: Vec<(u32, &str, u32)> = FO76_FO4_FORCED_KEYWORD_SUBSTITUTIONS.to_vec();
    forced.extend_from_slice(FORCED_RACES);
    forced.extend(FORCED_BASE_OBJECTS.iter().chain(FORCED_LOCATION_REF_TYPES).map(|&(s, t)| (s, FO4, t)));
    for (source, plugin, target) in forced {
        let plugin = world.names.intern(plugin);
        world.mapper.insert(FormKey { plugin: fo76, local: source }, FormKey { plugin, local: target });
        seeded.forced += 1;
    }
    seeded
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use conv_core::plugin::{Plugin, Rec, Sub};
    use conv_translate::driver::mapper::EidIndex;
    use conv_translate::driver::mapper_options;
    use conv_translate::world::RunConfig;

    use super::*;

    fn rec(sig: &[u8; 4], id: u32, subs: &[(&[u8; 4], Vec<u8>)]) -> Rec {
        Rec { sig: *sig, flags: 0, form_id: id, version_control: 0, form_version: 0, version2: 0, subs: subs.iter().map(|(s, d)| Sub { sig: **s, data: d.clone() }).collect() }
    }

    fn eid(text: &str) -> Vec<u8> {
        format!("{text}\0").into_bytes()
    }

    #[test]
    fn seeds_preflight_aliases_skips_voli_and_forced_tables_in_the_old_order() {
        let source = Plugin::from_records(
            "SeventySix.esm",
            &[],
            &[
                rec(b"KYWD", 0x001A_001E, &[(b"EDID", eid("ap_melee_Appearance"))]),
                rec(b"AMMO", SYRINGER_AMMO, &[(b"EDID", eid("AmmoSyringer"))]),
                rec(b"MISC", 0x0000_0900, &[(b"EDID", eid("Wrench"))]),
                rec(b"WEAP", 0x0000_0901, &[(b"EDID", eid("crDeathclawClaw"))]),
                rec(b"WEAP", 0x0000_0902, &[(b"EDID", eid("zzz_Unknown"))]),
                rec(b"COLL", 0x0000_0903, &[(b"EDID", eid("L_PROJ_NO_COLLIDE_PROJ"))]),
                rec(b"CELL", 0x0000_0904, &[(b"EDID", eid("Wrench"))]),
                rec(b"VOLI", 0x0000_0905, &[(b"EDID", eid("FogDay"))]),
                rec(b"RACE", 0x0000_0906, &[(b"EDID", eid("MolerateRace"))]),
                rec(b"ARMO", 0x0000_0907, &[(b"EDID", eid("SkinMolerat")), (b"RNAM", 0x906u32.to_le_bytes().to_vec()), (b"MODL", 0x908u32.to_le_bytes().to_vec())]),
            ],
        )
        .unwrap();
        let config = RunConfig { source_game: "fo76".into(), target_game: "fo4".into(), output_plugin: "SeventySix.esm".into(), target_localized: true };
        let mut world = World::new(config, Arc::new(source), true, Default::default(), Vec::new(), Vec::new()).unwrap();
        let mut state = MapperState::new(mapper_options(&world), Arc::new(EidIndex::default()));
        let fo4 = world.names.get(FO4).unwrap();
        let k = |local| FormKey { plugin: fo4, local };
        let rows: Vec<PreflightRow> = vec![
            ("AmmoSyringer".into(), k(SYRINGER_AMMO), *b"AMMO"),
            ("wrench".into(), k(0x10), *b"MISC"),
            ("DeathclawClaw".into(), k(0x11), *b"WEAP"),
            ("Something".into(), k(0x902), *b"WEAP"),
            ("L_Spell".into(), k(0x12), *b"COLL"),
            ("Wrench".into(), k(0x13), *b"CELL"),
            ("SkinMolerat".into(), k(0x14), *b"ARMO"),
        ];
        let seeded = seed(&mut world, &mut state, &rows);
        let src = |local| world.source_key(local).unwrap();
        assert_eq!(world.mapper.get(&src(0x900)), Some(&k(0x10)));
        assert_eq!(world.mapper.get(&src(0x901)), Some(&k(0x11)), "cr-prefixed creature weapon alias");
        assert_eq!(world.mapper.get(&src(0x902)), Some(&k(0x902)), "zzz_ WEAP falls back to the same object id");
        assert_eq!(world.mapper.get(&src(0x903)), Some(&k(0x12)), "collision layer alias");
        assert_eq!(world.mapper.get(&src(0x904)), None, "CELL never remaps in preflight");
        assert_eq!(world.mapper.get(&src(0x907)), None, "creature skin stays source-owned");
        assert_eq!(world.mapper.get(&src(0x905)), Some(&k(0x0021_8FA4)), "VOLI fog/day donor");
        assert_eq!(world.mapper.get(&src(0x001A_001E)), Some(&k(0x001A_001E)), "forced keyword wins");
        assert_eq!(
            seeded,
            Seeded { preflight: 4, creature_skin_skips: 2, material_swap_skips: 0, light_model_skips: 0, voli: 1, forced: FO76_FO4_FORCED_KEYWORD_SUBSTITUTIONS.len() + 4 }
        );
    }

    #[test]
    fn a_material_swap_namesake_that_substitutes_differently_stays_source_owned() {
        let swap = |id: u32, eid_text: &str, rows: &[(&str, &str, Option<f32>)]| {
            let mut subs: Vec<(&[u8; 4], Vec<u8>)> = vec![(b"EDID", eid(eid_text))];
            for (original, replacement, index) in rows {
                subs.push((b"BNAM", eid(original)));
                subs.push((b"SNAM", eid(replacement)));
                if let Some(index) = index {
                    subs.push((b"CNAM", index.to_le_bytes().to_vec()));
                }
            }
            rec(b"MSWP", id, &subs)
        };
        let source = Plugin::from_records(
            "SeventySix.esm",
            &[],
            &[
                swap(0x0010_F4C2, "DLC01Robot_BaseWhite", &[("Actors\\Robot\\HandyLegs.BGSM", "actors\\robot\\HandyLegsWhite.BGSM", None)]),
                swap(0x0010_F4C3, "DLC01Robot_BaseRed", &[("actors/robot/handylegs.bgsm", "DLC01\\Actors\\CreateABot\\DLC01HandyLegsRemap01_base.bgsm", Some(0.25))]),
            ],
        )
        .unwrap();
        let robot = Plugin::from_records(
            "DLCRobot.esm",
            &["Fallout4.esm"],
            &[
                swap(0x0100_AE29, "DLC01Robot_BaseWhite", &[("Actors\\Robot\\HandyLegs.BGSM", "DLC01\\Actors\\CreateABot\\DLC01HandyLegsRemap01_base.bgsm", Some(1.0))]),
                swap(0x0100_AE2A, "DLC01Robot_BaseRed", &[("Actors\\Robot\\HandyLegs.BGSM", "DLC01\\Actors\\CreateABot\\DLC01HandyLegsRemap01_base.bgsm", Some(0.25))]),
            ],
        )
        .unwrap();
        let config = RunConfig { source_game: "fo76".into(), target_game: "fo4".into(), output_plugin: "SeventySix.esm".into(), target_localized: true };
        let mut world = World::new(config, Arc::new(source), true, Default::default(), Vec::new(), vec![Arc::new(robot)]).unwrap();
        let mut state = MapperState::new(mapper_options(&world), Arc::new(EidIndex::default()));
        let dlc = world.names.get("DLCRobot.esm").unwrap();
        let k = |local| FormKey { plugin: dlc, local };
        let rows: Vec<PreflightRow> = vec![("DLC01Robot_BaseWhite".into(), k(0xAE29), *b"MSWP"), ("DLC01Robot_BaseRed".into(), k(0xAE2A), *b"MSWP")];
        let seeded = seed(&mut world, &mut state, &rows);
        let src = |local| world.source_key(local).unwrap();
        assert_eq!(world.mapper.get(&src(0x0010_F4C2)), None, "FO76's white swap is not Automatron's palette remap");
        assert_eq!(world.mapper.get(&src(0x0010_F4C3)), Some(&k(0xAE2A)), "same rows, case and slashes aside: still FO4's record");
        assert_eq!((seeded.preflight, seeded.material_swap_skips), (1, 1));
        assert!(state.options.blocked_sources.contains(&src(0x0010_F4C2)), "the later EditorID remap must not take it either");
        assert!(!state.options.blocked_sources.contains(&src(0x0010_F4C3)));
    }

    #[test]
    fn a_light_namesake_with_a_model_only_on_one_side_stays_source_owned() {
        let light = |id: u32, name: &str, model: Option<&str>| {
            let mut subs: Vec<(&[u8; 4], Vec<u8>)> = vec![(b"EDID", eid(name))];
            subs.extend(model.map(|path| (b"MODL", eid(path))));
            rec(b"LIGH", id, &subs)
        };
        let post = "DLC02\\SetDressing\\Workshop\\WorkshopOilLampPost.nif";
        let source = Plugin::from_records(
            "SeventySix.esm",
            &[],
            &[light(0x0011_01B6, "WorkshopStreetOilLampPost", None), light(0x900, "Lantern", Some("Lantern76.nif")), light(0x901, "Glow", None), light(0x902, "Torch", Some("Torch.nif"))],
        )
        .unwrap();
        let workshop = Plugin::from_records(
            "DLCworkshop01.esm",
            &["Fallout4.esm"],
            &[light(0x0100_0CCC, "WorkshopStreetOilLampPost", Some(post)), light(0x0100_0900, "Lantern", Some("Lantern.nif")), light(0x0100_0901, "Glow", None), light(0x0100_0902, "Torch", None)],
        )
        .unwrap();
        let config = RunConfig { source_game: "fo76".into(), target_game: "fo4".into(), output_plugin: "SeventySix.esm".into(), target_localized: true };
        let mut world = World::new(config, Arc::new(source), true, Default::default(), Vec::new(), vec![Arc::new(workshop)]).unwrap();
        let mut state = MapperState::new(mapper_options(&world), Arc::new(EidIndex::default()));
        let dlc = world.names.get("DLCworkshop01.esm").unwrap();
        let k = |local| FormKey { plugin: dlc, local };
        let rows: Vec<PreflightRow> =
            [("WorkshopStreetOilLampPost", 0xCCC), ("Lantern", 0x900), ("Glow", 0x901), ("Torch", 0x902)].map(|(name, local)| (name.into(), k(local), *b"LIGH")).to_vec();
        let seeded = seed(&mut world, &mut state, &rows);
        let src = |local| world.source_key(local).unwrap();
        for (own, shared) in [(0x0011_01B6, 0x900), (0x902, 0x901)] {
            assert_eq!(world.mapper.get(&src(own)), None);
            assert!(state.options.blocked_sources.contains(&src(own)), "the later EditorID remap must not take it either");
            assert_eq!(world.mapper.get(&src(shared)), Some(&k(shared)));
        }
        assert_eq!((seeded.preflight, seeded.light_model_skips), (2, 2));
    }
}
