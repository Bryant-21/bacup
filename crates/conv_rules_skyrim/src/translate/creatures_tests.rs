use std::sync::Arc;

use conv_core::plugin::{Plugin, Rec, Sub};
use conv_translate::default::Decoder;
use conv_translate::driver::mapper::EidIndex;
use conv_translate::driver::{mapper_options, Pass};
use conv_translate::world::{RunConfig, Verdict};

use super::*;
use crate::translate::planner;

fn rec(sig: &[u8; 4], local: u32) -> Rec {
    Rec { sig: *sig, form_id: local, flags: 0, version_control: 0, form_version: 44, version2: 0, subs: vec![Sub { sig: *b"EDID", data: b"Test\0".to_vec() }] }
}

fn world() -> World {
    let recs = [rec(b"RACE", 0x800), rec(b"RACE", 0x801), rec(b"NPC_", 0x802), rec(b"ARMO", 0x803), rec(b"PACK", 0x804)];
    let source = Plugin::from_records("Skyrim.esm", &[], &recs).unwrap();
    let config = RunConfig { source_game: "skyrimse".into(), target_game: "fo4".into(), output_plugin: "Out.esm".into(), target_localized: true };
    World::new(config, Arc::new(source), false, FxHashMap::default(), Vec::new(), Vec::new()).unwrap()
}

fn state(world: &World) -> MapperState {
    MapperState::new(mapper_options(world), Arc::new(EidIndex::default()))
}

fn key(world: &World, local: u32) -> FormKey {
    world.source_key(local).unwrap()
}

fn owner(world: &World, race: u32) -> Owner {
    Owner { source_race: key(world, race), motion_family_id: "wolf".into(), normalized_project_path: "wolfproject".into() }
}

fn source(world: &World, local: u32, kind: ReservedKind, races: &[u32]) -> ReservationSource {
    ReservationSource { source: key(world, local), kind, owners: races.iter().map(|r| owner(world, *r)).collect() }
}

fn sources(world: &World) -> Vec<ReservationSource> {
    vec![
        source(world, 0x803, ReservedKind::Armor, &[0x801, 0x800]),
        source(world, 0x801, ReservedKind::Race, &[0x801]),
        source(world, 0x802, ReservedKind::Npc, &[0x800]),
        source(world, 0x800, ReservedKind::Race, &[0x800]),
        // Merged into the 0x803 row above.
        source(world, 0x803, ReservedKind::Armor, &[0x800]),
    ]
}

fn cand(world: &World, local: u32) -> Cand {
    let raw = world.source.read(local).unwrap();
    let d = Decoder::new(world).decode(world, &raw);
    Cand::new(key(world, local), d.trec, d.kinds)
}

#[test]
fn reservations_are_sorted_merged_and_leased_and_bad_ones_change_nothing() {
    let mut world = world();
    let mut state = state(&world);
    // A seeded mapping into a target master (the humanoid race map) is replaced.
    let fo4 = crate::translate::fo4(&world, 0x13746);
    world.mapper.insert(key(&world, 0x800), fo4);
    let reservations = { let s = sources(&world); reserve(&mut world, &mut state, s, 2) }.unwrap();
    let order: Vec<(u32, ReservedKind)> = reservations.iter().map(|r| (r.source.local, r.kind)).collect();
    assert_eq!(order, vec![(0x800, ReservedKind::Race), (0x801, ReservedKind::Race), (0x802, ReservedKind::Npc), (0x803, ReservedKind::Armor)]);
    let race = state.keyed(&ConverterKey::new("RACE.creature", "skyrim.esm:000800"));
    assert_eq!(race, Some(reservations[0].target), "a reservation's id is its source's key");
    for r in &reservations {
        assert_eq!(world.mapper.get(&r.source), Some(&r.target));
        assert_eq!(r.target.plugin, state.options.output);
        assert!(state.leased.contains(&r.target.local) && state.reserved.contains(&r.target.local) && !state.used.contains(&r.target.local));
    }
    assert_eq!(reservations[3].owners.iter().map(|o| o.source_race.local).collect::<Vec<_>>(), vec![0x800, 0x801]);
    {
        let mut world = self::world();
        let mut state = self::state(&world);
        let before = state.next_object_id;
        let err = { let s = sources(&world); reserve(&mut world, &mut state, s, 3) }.unwrap_err();
        assert_eq!((err).to_string(), "Skyrim creature reservation accounting mismatch: expected=3 candidate_race=2");
        let mut bad = sources(&world);
        bad[0].owners[0].normalized_project_path = "Actors/Wolf".into();
        assert!(reserve(&mut world, &mut state, bad, 2).unwrap_err().to_string().contains("non-canonical project path"));
        let output = FormKey { plugin: state.options.output, local: 0x900 };
        world.mapper.insert(key(&world, 0x802), output);
        assert_eq!(({ let s = sources(&world); reserve(&mut world, &mut state, s, 2) }.unwrap_err()).to_string(), "Skyrim creature source already has an output mapping before reservation: 000802->000900");
        assert_eq!(state.next_object_id, before);
        assert_eq!(world.mapper.len(), 1);
    }
}

#[test]
fn batch_owned_records_translate_and_admissions_ignore_the_skip_list_and_the_runtime_drop() {
    let mut world = world();
    let mut state = state(&world);
    let reservations = { let s = sources(&world); reserve(&mut world, &mut state, s, 2) }.unwrap();
    let pack = Admission { key: key(&world, 0x804), sig: *b"PACK", owner_family_ids: vec!["b".into(), "A".into(), "a".into()] };
    let run = CreatureRun::new(vec![pack], reservations).unwrap();
    assert_eq!(run.admissions[&key(&world, 0x804)].owner_family_ids, vec!["A".to_string(), "b".to_string()]);
    // RACE and NPC_ reservations are the batch's; ARMO is reserved but translated.
    for (local, owned) in [(0x800, true), (0x801, true), (0x802, true), (0x803, false), (0x804, false)] {
        assert_eq!(run.batch_owned(key(&world, local)), owned, "{local:X}");
    }
    // A blocked family's fallback: the reserved NPC_ goes through the pair's pipeline at its reserved id.
    let mut npc = cand(&world, 0x802);
    assert!(run.admit(&mut npc).is_none() && !npc.ignore_skip);
    let mut pack = cand(&world, 0x804);
    assert!(run.admit(&mut pack).is_none() && pack.ignore_skip);
    // The runtime preflight refuses every PACK; the admission keeps it, without the quest-runtime defer.
    let plan = planner::Plan {
        by_record: [(key(&world, 0x804), planner::Disposition { component_ids: vec!["c".into()], supported: false, reason: None })].into_iter().collect(),
        skip: FxHashSet::default(),
    };
    assert_eq!(plan.admit(&mut cand(&world, 0x804), true).verdict, Verdict::Keep);
    assert!(matches!(plan.admit(&mut cand(&world, 0x804), false).verdict, Verdict::Drop(_)));
    let mut armo = cand(&world, 0x803);
    assert!(run.admit(&mut armo).is_none() && !armo.ignore_skip);
    assert!(CreatureRun::new(vec![Admission { key: key(&world, 0x804), sig: *b"PACK", owner_family_ids: Vec::new() }], Vec::new()).err().unwrap().to_string().contains("has no owning family"));
}

#[test]
fn admitted_records_must_reach_a_terminal() {
    let world = world();
    let k = key(&world, 0x804);
    let pack = |sig: &[u8; 4]| Admission { key: k, sig: *sig, owner_family_ids: vec!["wolf".into()] };
    let run = Arc::new(CreatureRun::new(vec![pack(b"PACK")], Vec::new()).unwrap());
    let gate = gates(run.clone());
    let mut c = cand(&world, 0x804);
    c.disposition = Disposition::Dropped;
    assert_eq!((gate(&world, Pass::P, std::slice::from_ref(&c)).unwrap_err()).to_string(), "creature_dependency_terminal:PACK:000804:dropped:owners=wolf");
    c.disposition = Disposition::Failed;
    assert_eq!((gate(&world, Pass::F, std::slice::from_ref(&c)).unwrap_err()).to_string(), "creature_dependency_terminal:PACK:000804:post_translate_failed:owners=wolf");
    let mut w = world;
    install(&mut w, CreatureRun::new(vec![pack(b"PACK")], Vec::new()).unwrap());
    assert_eq!((finish(&w).unwrap_err()).to_string(), "creature_dependency_terminal:PACK:000804:missing_from_translation_enumeration:owners=wolf");
    let run = run_of(&w).unwrap();
    c.disposition = Disposition::Translated;
    gates(run)(&w, Pass::E, std::slice::from_ref(&c)).unwrap();
    finish(&w).unwrap();
}

#[test]
fn a_mod_actor_on_a_base_race_follows_the_seed_and_a_null_seed_drops_it_without_failing_the_plan() {
    let with = |sig: &[u8; 4], local: u32, link: &[u8; 4], target: u32| {
        let mut record = rec(sig, local);
        record.subs.push(Sub { sig: *link, data: target.to_le_bytes().to_vec() });
        record
    };
    let recs = [
        with(b"NPC_", 0x0100_0802, b"RNAM", 0x01_3746),
        with(b"ACHR", 0x0100_0803, b"NAME", 0x0100_0802),
        with(b"NPC_", 0x0100_0804, b"RNAM", 0x01_3747),
        with(b"ACHR", 0x0100_0805, b"NAME", 0x0100_0804),
    ];
    let source = Plugin::from_records("Mod.esp", &["Skyrim.esm"], &recs).unwrap();
    let config = RunConfig { source_game: "skyrimse".into(), target_game: "fo4".into(), output_plugin: "Mod.esp".into(), target_localized: true };
    let mut world = World::new(config, Arc::new(source), false, FxHashMap::default(), Vec::new(), Vec::new()).unwrap();
    let plan = |world: &World| planner::plan(world, &Decoder::new(world), FxHashSet::default(), true);
    // Without the seed a race outside the source is a broken plugin.
    assert!(plan(&world).is_err());
    let (converted, absent) = (key(&world, 0x01_3746), key(&world, 0x01_3747));
    let base = FormKey { plugin: world.names.intern("Skyrim.esm"), local: 0x01_3746 };
    world.mapper.insert(converted, base);
    world.mapper.insert(absent, FormKey { plugin: world.names.intern("__null__"), local: 0 });
    let plan = plan(&world).unwrap();
    let supported = |local: u32| plan.by_record[&key(&world, local)].supported;
    assert!(supported(0x0100_0802) && supported(0x0100_0803));
    assert!(!supported(0x0100_0804) && !supported(0x0100_0805));
}

/// A second run over the first's registry gives every reservation the same id although another record took an id first.
#[test]
fn reservations_keep_their_ids_from_run_to_run() {
    use conv_core::converter_ids::{ConverterIds, Registry};
    let run = |ids: Option<ConverterIds>| {
        let mut world = world();
        let mut state = state(&world);
        if let Some(ids) = ids {
            state.next_object_id = ids.cursor_start("Out.esm");
            state.converter_ids = ids;
            let ahead = FormKey { plugin: world.names.intern("__test__"), local: 1 };
            Mapper { state: &mut state, map: &mut world.mapper }.allocate_keyed(ahead, &ConverterKey::new("GLOB.test", "ahead")).unwrap();
        }
        let reservations = { let s = sources(&world); reserve(&mut world, &mut state, s, 2) }.unwrap();
        (reservations.iter().map(|r| r.target).collect::<Vec<_>>(), state.converter_ids)
    };
    let (first, ids) = run(None);
    let registry = Registry::from_entries(ids.resolved().to_vec()).unwrap();
    let (second, _) = run(Some(ConverterIds::new(Arc::new(registry))));
    assert_eq!(second, first);
}
