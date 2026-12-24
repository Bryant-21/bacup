use std::sync::Arc;

use conv_core::plugin::{Plugin, Rec, Sub};
use conv_translate::default::Decoder;
use conv_translate::driver::mapper::{EidIndex, MapperState};
use conv_translate::world::RunConfig;

use super::*;

fn rec(sig: &[u8; 4], id: u32, subs: &[(&[u8; 4], Vec<u8>)]) -> Rec {
    Rec { sig: *sig, form_id: id, flags: 0, version_control: 0, form_version: 15, version2: 0, subs: subs.iter().map(|(s, d)| Sub { sig: **s, data: d.clone() }).collect() }
}

fn z(text: &str) -> Vec<u8> {
    [text.as_bytes(), &[0]].concat()
}

fn world(game: &str, records: &[Rec]) -> World {
    let source = Plugin::from_records("Legacy.esm", &[], records).unwrap();
    let fo4 = Plugin::from_records("Fallout4.esm", &[], &[rec(b"RACE", 0x01_DB4A, &[(b"EDID", z("DeathclawRace"))]), rec(b"RACE", 0x01_3746, &[(b"EDID", z("HumanRace"))])]).unwrap();
    let config = RunConfig { source_game: game.into(), target_game: "fo4".into(), output_plugin: "Legacy.esm".into(), target_localized: true };
    World::new(config, Arc::new(source), false, Default::default(), Vec::new(), vec![Arc::new(fo4)]).unwrap()
}

fn cand(world: &World, raw: u32) -> Cand {
    let d = Decoder::new(world).decode(world, &world.source.read(raw).unwrap());
    let mut c = Cand::new(d.trec.key, d.trec, d.kinds);
    c.seen = true;
    c
}

fn crea(id: u32, eid: &str, model: &str) -> Rec {
    rec(b"CREA", id, &[(b"EDID", z(eid)), (b"MODL", z(model)), (b"RNAM", vec![0x4A])])
}

/// The fail-closed fences (the parity behaviour these tests pin).
fn run(world: &World, skip: &[Sig]) -> LegacyRun {
    let mut run = LegacyRun::for_world(world);
    run.skip.extend(skip.iter().copied());
    run.fail_closed = true;
    run
}

/// The widened run: the default of `LegacyRun::for_world`.
fn widened(world: &World) -> LegacyRun {
    LegacyRun::for_world(world)
}

fn state(w: &World) -> MapperState {
    MapperState::new(conv_translate::driver::mapper_options(w), Arc::new(EidIndex::default()))
}

#[test]
fn audited_crea_drops_attack_reach_and_names_the_fo4_race() {
    let w = world("fnv", &[crea(0x800, "DeathclawFixture", "Creatures\\Deathclaw\\deathclaw.nif")]);
    let r = run(&w, &[]);
    let mut c = cand(&w, 0x800);
    assert_eq!(apply_creature_race_policy(&w, Family::Fnv, &r, &mut c), Outcome::KEEP);
    let rnam: Vec<_> = view(&c).into_iter().filter(|e| e.is(b"RNAM")).collect();
    assert_eq!(rnam.len(), 1);
    let race = rnam[0].fk_key().unwrap();
    assert_eq!((w.names.name(race.plugin), race.local), ("Fallout4.esm", 0x01_DB4A));
    let event = c.note::<CreatureRaceEvent>().unwrap().clone();
    assert_eq!(event.decision.legacy_rnam, race::LegacyRnamPolicy::AttackReachMustDrop { raw: vec![0x4A] });

    // Pass A maps the donor to itself; the post-F check wants an NPC_ whose RNAM is a target RACE.
    let mut st = state(&w);
    let mut map = FxHashMap::default();
    map_creature_race(&w, &mut Mapper { state: &mut st, map: &mut map }, &mut c);
    assert_eq!(map.get(&race), Some(&race));
    assert!(race::validate_crea_derived_npc_race(&w, &c, &event, |k| target_race(&w, k)).unwrap_err().reason.contains("expected NPC_"));
    c.rec.sig = *b"NPC_";
    assert!(race::validate_crea_derived_npc_race(&w, &c, &event, |k| target_race(&w, k)).is_ok());
    assert!(race::validate_crea_derived_npc_race(&w, &c, &event, |_| false).unwrap_err().reason.contains("does not resolve to RACE"));
}

#[test]
fn unsupported_crea_stops_the_run_at_the_race_gate_with_its_coverage() {
    let w = world("fnv", &[crea(0x800, "Dog", "Creatures/Dog/dog.nif"), crea(0x801, "VStreetCrBrahmin2", "Creatures/Brahmin/brahmin.nif")]);
    let r = Arc::new(run(&w, &[]));
    let cands: Vec<Cand> = [0x800, 0x801]
        .into_iter()
        .map(|raw| {
            let mut c = cand(&w, raw);
            let outcome = apply_creature_race_policy(&w, Family::Fnv, &r, &mut c);
            c.apply(outcome);
            c
        })
        .collect();
    assert_eq!(cands[1].disposition, Disposition::Dropped);
    assert!(cands[1].decisions.is_empty());
    assert!(!view(&cands[1]).iter().any(|e| e.is(b"RNAM")));
    let gate = gates(r.clone());
    // The preallocation sweep stops without counting coverage; pass P counts both records first.
    let error = gate(&w, Pass::Preallocate, &cands).unwrap_err();
    assert!(error.to_string().starts_with("legacy_creature_race_gate:{\"source_plugin\":\"Legacy.esm\",\"source_form_id\":\"000801\",\"editor_id\":\"VStreetCrBrahmin2\""), "{error}");
    assert!(error.to_string().contains(";legacy_creature_race_coverage:{\"candidates\":0,"), "{error}");
    let error = gate(&w, Pass::P, &cands).unwrap_err();
    assert!(error.to_string().contains("\"candidates\":2,\"audited_donors\":1,") && error.to_string().contains("\"unresolved_architecture\":1"), "{error}");
}

#[test]
fn excluded_crea_turns_the_policy_off_and_template_creatures_are_proxies() {
    let mut acbs = vec![0u8; 24];
    acbs[22] = 0x40; // Use Model/Animation only, as NVDLC01CrGhostTrapper.
    let w = world("fnv", &[crea(0x800, "Brahmin", "Creatures/Brahmin/brahmin.nif"), rec(b"CREA", 0x801, &[(b"EDID", z("Proxy")), (b"TPLT", 0x800u32.to_le_bytes().to_vec()), (b"ACBS", acbs)])]);
    let mut c = cand(&w, 0x800);
    let before = c.rec.subs.clone();
    assert_eq!(apply_creature_race_policy(&w, Family::Fnv, &run(&w, &[*b"CREA"]), &mut c), Outcome::KEEP);
    assert_eq!(c.rec.subs, before);
    let mut proxy = cand(&w, 0x801);
    assert_eq!(apply_creature_race_policy(&w, Family::Fnv, &run(&w, &[]), &mut proxy), Outcome::KEEP);
    assert!(matches!(proxy.note::<CreatureRaceEvent>().unwrap().decision.policy, race::CreatureRacePolicy::TemplateProxy { .. }));
    // FO4 takes the race from the template (Use Traits); a brahmin has no audited donor, so RNAM falls back to HumanRace.
    let acbs = view(&proxy).into_iter().find(|e| e.is(b"ACBS")).unwrap();
    assert_eq!(acbs.data[22], 0x41);
    assert_eq!(proxy_race(&w, &proxy), ("Fallout4.esm", 0x01_3746));
}

fn proxy_race(w: &World, c: &Cand) -> (&'static str, u32) {
    let rnam: Vec<_> = view(c).into_iter().filter(|e| e.is(b"RNAM")).collect();
    assert_eq!(rnam.len(), 1);
    let race = rnam[0].fk_key().unwrap();
    (if w.names.name(race.plugin) == "Fallout4.esm" { "Fallout4.esm" } else { "other" }, race.local)
}

#[test]
fn template_proxies_take_the_race_their_creature_or_leveled_template_resolves_to() {
    let lvlo = |target: u32| [1u16.to_le_bytes().to_vec(), vec![0, 0], target.to_le_bytes().to_vec(), 1u16.to_le_bytes().to_vec(), vec![0, 0]].concat();
    let tplt = |target: u32| (b"TPLT", target.to_le_bytes().to_vec());
    let w = world(
        "fnv",
        &[
            crea(0x800, "Deathclaw", "Creatures/Deathclaw/deathclaw.nif"),
            crea(0x801, "Brahmin", "Creatures/Brahmin/brahmin.nif"),
            rec(b"CREA", 0x802, &[(b"EDID", z("DeathclawProxy")), tplt(0x800)]),
            // The brahmin entry resolves to nothing, the nested list and proxy chain reach the deathclaw.
            rec(b"LVLC", 0x803, &[(b"EDID", z("Inner")), (b"LVLO", lvlo(0x802))]),
            rec(b"LVLC", 0x804, &[(b"EDID", z("Outer")), (b"LVLO", lvlo(0x801)), (b"LVLO", lvlo(0x804)), (b"LVLO", lvlo(0x803))]),
            rec(b"CREA", 0x805, &[(b"EDID", z("LeveledProxy")), tplt(0x804)]),
            // A template cycle resolves to nothing and falls back.
            rec(b"CREA", 0x806, &[(b"EDID", z("CycleA")), tplt(0x807)]),
            rec(b"CREA", 0x807, &[(b"EDID", z("CycleB")), tplt(0x806)]),
        ],
    );
    let r = run(&w, &[]);
    for (raw, expected) in [(0x802, 0x01_DB4A), (0x805, 0x01_DB4A), (0x806, 0x01_3746)] {
        let mut c = cand(&w, raw);
        assert_eq!(apply_creature_race_policy(&w, Family::Fnv, &r, &mut c), Outcome::KEEP);
        assert_eq!(proxy_race(&w, &c), ("Fallout4.esm", expected), "{raw:X}");
        let event = c.note::<CreatureRaceEvent>().unwrap().clone();
        assert!(matches!(event.decision.policy, race::CreatureRacePolicy::TemplateProxy { .. }));
        let mut st = state(&w);
        let mut map = FxHashMap::default();
        map_creature_race(&w, &mut Mapper { state: &mut st, map: &mut map }, &mut c);
        assert_eq!(map.len(), 1);
        c.rec.sig = *b"NPC_";
        assert!(race::validate_crea_derived_npc_race(&w, &c, &event, |k| target_race(&w, k)).is_ok());
        super::super::fields::edit(&mut c, |e| e.retain(|e| !e.is(b"RNAM")));
        assert!(race::validate_crea_derived_npc_race(&w, &c, &event, |k| target_race(&w, k)).unwrap_err().reason.contains("0 RNAM fields"));
    }
}

#[test]
fn scri_is_captured_before_lane_a_drops_it_and_linked_in_pass_a() {
    let w = world(
        "fnv",
        &[
            rec(b"ACTI", 0x800, &[(b"EDID", z("A")), (b"SCRI", 0x900u32.to_le_bytes().to_vec())]),
            rec(b"ACTI", 0x801, &[(b"EDID", z("B")), (b"SCRI", 0x900u32.to_le_bytes().to_vec()), (b"SCRI", 0x901u32.to_le_bytes().to_vec())]),
            rec(b"SCPT", 0x900, &[(b"EDID", z("S"))]),
        ],
    );
    let mut c = cand(&w, 0x800);
    capture_fnv_scri_target(&w, &mut c);
    assert_eq!(c.note::<ScriTarget>().map(|t| t.0.as_str()), Some("000900:Legacy.esm"));
    c.rec.key = FormKey { plugin: w.names.get("Legacy.esm").unwrap(), local: 0x5000 };
    append_fnv_scri_link(&w, &mut c);
    let links: Vec<&FnvScriLink> = c.reports.iter().filter_map(|x| x.downcast_ref()).collect();
    assert_eq!(links, [&FnvScriLink { target_form_key: "005000:Legacy.esm".into(), source_scpt_form_key: "000900:Legacy.esm".into() }]);
    assert!(c.note::<ScriTarget>().is_none());

    let mut two = cand(&w, 0x801);
    assert_eq!(capture_fnv_scri_target(&w, &mut two), Outcome::KEEP);
    assert_eq!(two.warnings, ["fnv_scri:ACTI 000801 has multiple SCRI fields"]);

    let mut d = cand(&w, 0x800);
    capture_fnv_scri_target(&w, &mut d);
    let mut st = state(&w);
    let mut map = FxHashMap::default();
    append_deferred_fnv_scri_link(&w, &mut Mapper { state: &mut st, map: &mut map }, &mut d);
    assert_eq!(d.fatal.as_deref(), Some("deferred FNV SCRI owner 000800 has no preallocated identity"));
}

#[test]
fn script_effect_mgef_links_its_associated_script() {
    // FO3 EnclaveBroadcastEffect: archetype 1 (Script), associated item EnclaveBroadcastEffectSCRIPT.
    let data = |archetype: u32| {
        let mut b = vec![0u8; 72];
        b[8..12].copy_from_slice(&0x900u32.to_le_bytes());
        b[64..68].copy_from_slice(&archetype.to_le_bytes());
        b
    };
    let w = world(
        "fo3",
        &[
            rec(b"MGEF", 0x800, &[(b"EDID", z("EnclaveBroadcastEffect")), (b"DATA", data(1))]),
            rec(b"MGEF", 0x801, &[(b"EDID", z("ValueModifier")), (b"DATA", data(0))]),
            rec(b"SCPT", 0x900, &[(b"EDID", z("EnclaveBroadcastEffectSCRIPT"))]),
        ],
    );
    let mut c = cand(&w, 0x800);
    capture_fnv_scri_target(&w, &mut c);
    assert_eq!(c.note::<ScriTarget>().map(|t| t.0.as_str()), Some("000900:Legacy.esm"));
    let mut other = cand(&w, 0x801);
    capture_fnv_scri_target(&w, &mut other);
    assert!(other.note::<ScriTarget>().is_none());
}

#[test]
fn acre_is_lowered_then_needs_its_converted_base() {
    let w = world("fnv", &[rec(b"ACRE", 0x801, &[(b"NAME", 0x800u32.to_le_bytes().to_vec())]), crea(0x800, "Dog", "Creatures/Dog/dog.nif")]);
    let mut c = cand(&w, 0x801);
    assert_eq!(lower_acre_signature(&w, &run(&w, &[]), &mut c), Outcome::KEEP);
    assert_eq!(&c.rec.sig, b"ACHR");
    let out = w.names.get("Legacy.esm").unwrap();
    c.rec.key = FormKey { plugin: out, local: 0x801 };
    let mut st = state(&w);
    let mut map = FxHashMap::default();
    let mut failing = Cand::new(c.source, c.rec.clone(), c.kinds.clone());
    failing.notes.push(Box::new(LoweredAcre));
    finalize_lowered_acre(&run(&w, &[]), &mut Mapper { state: &mut st, map: &mut map }, &mut failing);
    assert_eq!(failing.fatal.as_deref(), Some("legacy_acre:ACRE 000801 base 000800 has no converted NPC_ mapping"));

    let mut dropped = Cand::new(c.source, c.rec.clone(), c.kinds.clone());
    dropped.notes.push(Box::new(LoweredAcre));
    let outcome = finalize_lowered_acre(&widened(&w), &mut Mapper { state: &mut st, map: &mut map }, &mut dropped);
    assert_eq!(outcome, Outcome::drop(WIDEN_ACRE, "ACRE 000801 base 000800 has no converted NPC_ mapping"));
    assert!(dropped.fatal.is_none());

    let base = FormKey { plugin: out, local: 0x800 };
    let npc = FormKey { plugin: out, local: 0x6000 };
    map.insert(base, npc);
    map.insert(c.source, c.rec.key);
    // A source record that owns the NPC's local under the shared plugin name, relocated: the walk must not reach it.
    map.insert(npc, FormKey { plugin: out, local: 0x7000 });
    finalize_lowered_acre(&run(&w, &[]), &mut Mapper { state: &mut st, map: &mut map }, &mut c);
    assert!(c.fatal.is_none());
    Mapper { state: &mut st, map: &mut map }.walk(&mut c.rec).unwrap();
    assert_eq!(base_site(&c).map(|(_, k)| k), Some(npc));
    let alias: Vec<&PlacedActorAliasTarget> = c.reports.iter().filter_map(|x| x.downcast_ref()).collect();
    assert_eq!(alias, [&PlacedActorAliasTarget { source_placed: c.source, target_placed: c.rec.key, source_base: base, target_base: npc }]);

    let mut kept = cand(&w, 0x801);
    lower_acre_signature(&w, &run(&w, &[*b"ACRE"]), &mut kept);
    assert_eq!(&kept.rec.sig, b"ACRE");
}

/// Fallout3.esm `DemoDeadAnt1` (026135, record flags 00080000) and its placement ACRE 026137 (no header flags).
#[test]
fn a_placement_of_a_starts_dead_base_gets_the_fo4_reference_flag() {
    let dead_ant = Rec { flags: 0x0008_0000, ..crea(0x026135, "DemoDeadAnt1", "Creatures\\GiantAnt\\skeleton.nif") };
    let live_ant = crea(0x01CF81, "CrGiantAnt", "Creatures\\GiantAnt\\skeleton.nif");
    let dead_npc = Rec { flags: 0x0008_0000, ..rec(b"NPC_", 0x020AEF, &[(b"EDID", z("MQ01JenningsDead"))]) };
    let placed = |sig: &[u8; 4], id: u32, base: u32| rec(sig, id, &[(b"NAME", base.to_le_bytes().to_vec()), (b"XRGD", vec![0; 28])]);
    let w = world("fo3", &[dead_ant, live_ant, dead_npc, placed(b"ACRE", 0x026137, 0x026135), placed(b"ACRE", 0x026138, 0x01CF81), placed(b"ACHR", 0x026139, 0x020AEF)]);
    let starts_dead = |raw: u32| {
        let mut c = cand(&w, raw);
        assert_eq!(lower_acre_signature(&w, &run(&w, &[]), &mut c), Outcome::KEEP);
        assert_eq!(&c.rec.sig, b"ACHR");
        assert_eq!(carry_base_starts_dead(&w, &mut c), Outcome::KEEP);
        c.rec.flags & 0x200 != 0
    };
    assert!(starts_dead(0x026137), "ACRE of a CREA with the base Starts Dead flag");
    assert!(!starts_dead(0x026138), "a live creature stays live");
    assert!(starts_dead(0x026139), "ACHR of an NPC_ with the base Starts Dead flag");
}

#[test]
fn admissions_bypass_skips_and_must_reach_a_terminal() {
    let mut w = world("fnv", &[crea(0x800, "Dog", "Creatures/Dog/dog.nif"), rec(b"IDLE", 0x801, &[(b"EDID", z("I"))])]);
    let key = w.source_key(0x801).unwrap();
    assert_eq!(
        LegacyRun::for_world(&w).with_admissions(vec![Admission { key, sig: *b"IDLE", owner_family_ids: vec![], legacy_idle: None }]).err().map(|error| error.to_string()).as_deref(),
        Some("creature dependency IDLE 000801 has no owning family")
    );
    let admission = Admission { key, sig: *b"IDLE", owner_family_ids: vec!["b".into(), "A".into(), "a".into()], legacy_idle: None };
    assert!(LegacyRun::for_world(&w).with_admissions(vec![admission.clone(), admission.clone()]).is_err());
    let installed = LegacyRun::for_world(&w).with_admissions(vec![admission]).unwrap();
    install(&mut w, installed);
    let r = run_of(&w);
    let mut c = cand(&w, 0x801);
    admit_creature_dependency(&r, &mut c);
    assert!(c.ignore_skip);
    let mut other = cand(&w, 0x800);
    admit_creature_dependency(&r, &mut other);
    assert!(!other.ignore_skip);
    let mut skipping = LegacyRun::for_world(&w).with_admissions(vec![Admission { key, sig: *b"IDLE", owner_family_ids: vec!["a".into()], legacy_idle: None }]).unwrap();
    skipping.skip.insert(*b"IDLE");
    let binding = crate::translate::idles::IdleBinding { source_kf: "a.kf".into(), previous: None, behavior_path: "b.hkx".into(), event: "e".into(), dynamic_clip: None, on_command: false };
    let bound = LegacyRun::for_world(&w).with_admissions(vec![Admission { key, sig: *b"IDLE", owner_family_ids: vec!["a".into()], legacy_idle: Some(binding.clone()) }]).unwrap();
    let mut idle = cand(&w, 0x801);
    admit_creature_dependency(&bound, &mut idle);
    assert_eq!(idle.note::<crate::translate::idles::IdleBinding>(), Some(&binding));
    assert!(c.note::<crate::translate::idles::IdleBinding>().is_none());
    assert!(!skipping.excludes(b"IDLE", key) && skipping.excludes(b"IDLE", w.source_key(0x800).unwrap()));

    let gate = gates(r);
    c.disposition = Disposition::Dropped;
    assert_eq!((gate(&w, Pass::P, std::slice::from_ref(&c)).unwrap_err()).to_string(), "creature_dependency_terminal:IDLE:000801:dropped:owners=A,b");
    assert_eq!((gate(&w, Pass::F, std::slice::from_ref(&c)).unwrap_err()).to_string(), "creature_dependency_terminal:IDLE:000801:post_translate_dropped:owners=A,b");
    assert_eq!((finish(&w).unwrap_err()).to_string(), "creature_dependency_terminal:IDLE:000801:missing_from_translation_enumeration:owners=A,b");
    c.disposition = Disposition::Translated;
    gate(&w, Pass::E, std::slice::from_ref(&c)).unwrap();
    assert!(finish(&w).unwrap().starts_with("legacy_creature_race_coverage:{\"candidates\":0,"));
}

#[test]
fn widened_run_drops_an_unsupported_crea_and_keeps_going() {
    let w = world("fnv", &[crea(0x800, "Dog", "Creatures/Dog/dog.nif"), crea(0x801, "VStreetCrBrahmin2", "Creatures/Brahmin/brahmin.nif")]);
    let r = Arc::new(widened(&w));
    let cands: Vec<Cand> = [0x800, 0x801]
        .into_iter()
        .map(|raw| {
            let mut c = cand(&w, raw);
            let outcome = apply_creature_race_policy(&w, Family::Fnv, &r, &mut c);
            c.apply(outcome);
            c
        })
        .collect();
    assert_eq!(cands[0].disposition, Disposition::Translated);
    assert_eq!(cands[1].disposition, Disposition::Dropped);
    assert_eq!(cands[1].decisions.len(), 1);
    assert_eq!(cands[1].decisions[0].kind, WIDEN_RACE);
    assert!(cands[1].decisions[0].message.starts_with("legacy_creature_race_gate:{"), "{}", cands[1].decisions[0].message);
    let gate = gates(r.clone());
    gate(&w, Pass::Preallocate, &cands).unwrap();
    gate(&w, Pass::P, &cands).unwrap();
    let line = finish_with(&w, &r).unwrap();
    assert!(line.starts_with("legacy_creature_race_coverage:") && line.contains("\"unresolved_architecture\":1"), "{line}");
}
