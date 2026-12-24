use std::sync::Arc;

use conv_core::plugin::{Plugin, Rec, Sub};
use conv_translate::default::Decoder;
use conv_translate::world::RunConfig;

use super::*;

const PLUGIN: &str = "FalloutNV.esm";

fn z(s: &str) -> Vec<u8> {
    [s.as_bytes(), &[0]].concat()
}

fn rec(sig: &[u8; 4], local: u32, subs: Vec<(&[u8; 4], Vec<u8>)>) -> Rec {
    Rec { sig: *sig, form_id: local, flags: 0, version_control: 0, form_version: 15, version2: 0, subs: subs.into_iter().map(|(s, data)| Sub { sig: *s, data }).collect() }
}

fn eye(local: u32) -> Rec {
    rec(b"EYES", local, vec![(b"EDID", z("EyeBlue")), (b"FULL", z("Blue")), (b"ICON", z("Characters\\Eyes\\EyeBlue.dds")), (b"DATA", vec![1])])
}

fn hair(local: u32) -> Rec {
    rec(b"HAIR", local, vec![(b"EDID", z("HairWavy")), (b"FULL", z("Smooth Wave")), (b"MODL", z("Characters\\Hair\\HairWavy.nif")), (b"MODT", vec![0; 96]), (b"ICON", z("Characters\\Hair\\HairWavy.dds")), (b"DATA", vec![5])])
}

fn npc(local: u32, female: bool, template: Option<(u32, u16)>, eye: u32, hair: u32) -> Rec {
    let mut acbs = vec![0; LEGACY_NPC_ACBS_SIZE];
    acbs[..4].copy_from_slice(&u32::from(female).to_le_bytes());
    if let Some((_, flags)) = template {
        acbs[LEGACY_NPC_ACBS_TEMPLATE_FLAGS_OFFSET..LEGACY_NPC_ACBS_TEMPLATE_FLAGS_OFFSET + 2].copy_from_slice(&flags.to_le_bytes());
    }
    let mut subs = vec![(b"EDID", z(&format!("Npc{local:X}"))), (b"ACBS", acbs)];
    if let Some((template, _)) = template {
        subs.push((b"TPLT", template.to_le_bytes().to_vec()));
    }
    subs.extend([
        (b"RNAM", 0x19_u32.to_le_bytes().to_vec()),
        (b"ENAM", eye.to_le_bytes().to_vec()),
        (b"HNAM", hair.to_le_bytes().to_vec()),
        (b"PNAM", 0x900_u32.to_le_bytes().to_vec()),
        (b"HCLR", vec![1, 2, 3, 0]),
        (b"FGGS", vec![1; 200]),
        (b"FGGA", vec![2; 120]),
        (b"FGTS", vec![3; 200]),
    ]);
    rec(b"NPC_", local, subs)
}

fn world(recs: &[Rec]) -> (World, Vec<Cand>) {
    let source = Plugin::from_records(PLUGIN, &[], recs).unwrap();
    let fo4 = Plugin::from_records("Fallout4.esm", &[], &[]).unwrap();
    let config = RunConfig { source_game: "fnv".into(), target_game: "fo4".into(), output_plugin: "B21_Output.esp".into(), target_localized: true };
    let w = World::new(config, Arc::new(source), false, Default::default(), Vec::new(), vec![Arc::new(fo4)]).unwrap();
    let cands = recs
        .iter()
        .map(|r| {
            let d = Decoder::new(&w).decode(&w, &w.source.read(r.form_id).unwrap());
            Cand::new(d.trec.key, d.trec, d.kinds)
        })
        .collect();
    (w, cands)
}

fn key(local: u32) -> StableFormKey {
    StableFormKey { local, plugin: PLUGIN.to_string() }
}

fn records(cands: &[Cand]) -> LegacyRecords<'_> {
    cands.iter().map(|c| ((LegacyCreatureGame::Fnv, key(c.source.local)), c)).collect()
}

fn reservation(source: u32, target: u32) -> LegacyAncillaryNpcReservation {
    LegacyAncillaryNpcReservation { source: key(source), target: TargetFormKey::new(target, "B21_Output.esp") }
}

#[test]
fn exact_local_traits_are_decoded_without_a_donor() {
    let (w, cands) = world(&[npc(0x100, true, None, 0x200, 0x300), eye(0x200), hair(0x300)]);
    let evidence = build_legacy_npc_appearance_evidence(&w, LegacyCreatureGame::Fnv, &key(0x100), &records(&cands)).unwrap();
    assert_eq!(evidence.effective_traits_source, key(0x100));
    assert_eq!(evidence.sex, LegacyNpcSex::Female);
    assert_eq!(evidence.eye.unwrap().source, key(0x200));
    assert_eq!(evidence.hair.unwrap().source, key(0x300));
    assert_eq!(evidence.head_parts, [key(0x900)]);
    assert_eq!(evidence.hair_color, [1, 2, 3, 0]);
    assert_eq!(evidence.face_geometry, vec![2; 120]);
}

#[test]
fn use_traits_follows_the_exact_template_chain() {
    let (w, cands) = world(&[
        npc(0x100, true, Some((0x101, LEGACY_NPC_TEMPLATE_USE_TRAITS)), 0x200, 0x300),
        npc(0x101, false, None, 0x201, 0x301),
        eye(0x200),
        eye(0x201),
        hair(0x300),
        hair(0x301),
    ]);
    let evidence = build_legacy_npc_appearance_evidence(&w, LegacyCreatureGame::Fnv, &key(0x100), &records(&cands)).unwrap();
    assert_eq!(evidence.effective_traits_source, key(0x101));
    assert_eq!(evidence.sex, LegacyNpcSex::Male);
    assert_eq!(evidence.eye.unwrap().source, key(0x201));
    assert_eq!(evidence.hair.unwrap().source, key(0x301));
    assert_eq!(evidence.template_hops.len(), 1);
    assert!(evidence.template_hops[0].inherits_traits);

    let (w, cands) = world(&[
        npc(0x100, false, Some((0x101, LEGACY_NPC_TEMPLATE_USE_TRAITS)), 0x200, 0x300),
        npc(0x101, false, Some((0x100, LEGACY_NPC_TEMPLATE_USE_TRAITS)), 0x200, 0x300),
    ]);
    let error = build_legacy_npc_appearance_evidence(&w, LegacyCreatureGame::Fnv, &key(0x100), &records(&cands)).unwrap_err();
    assert_eq!(error.reason_code, "legacy_npc_appearance_template_cycle");
    {
        let (w, cands) = world(&[
            npc(0x100, true, Some((0x400, LEGACY_NPC_TEMPLATE_USE_TRAITS)), 0x200, 0x300),
            rec(b"LVLN", 0x400, vec![(b"EDID", z("LvlSorrow")), (b"LVLD", vec![0])]),
            eye(0x200),
            hair(0x300),
        ]);
        let evidence = build_legacy_npc_appearance_evidence(&w, LegacyCreatureGame::Fnv, &key(0x100), &records(&cands)).unwrap();
        assert_eq!(evidence.effective_traits_source, key(0x100));
        assert_eq!(evidence.race, key(0x19));
        assert_eq!(evidence.template_hops.len(), 1);
        assert_eq!(evidence.template_hops[0].template, key(0x400));
        assert!(evidence.template_hops[0].inherits_traits);
    }
}

#[test]
fn a_leveled_list_wrapper_needs_no_facegen_but_any_other_npc_does() {
    let without_facegen = |mut record: Rec| {
        record.subs.retain(|s| !matches!(&s.sig, b"FGGS" | b"FGGA" | b"FGTS"));
        record
    };
    let list = rec(b"LVLN", 0x400, vec![(b"EDID", z("LvlScavenger")), (b"LVLD", vec![0])]);
    let (w, cands) = world(&[
        npc(0x101, false, Some((0x100, LEGACY_NPC_TEMPLATE_USE_TRAITS)), 0x200, 0x300),
        without_facegen(npc(0x100, false, Some((0x400, LEGACY_NPC_TEMPLATE_USE_TRAITS)), 0x200, 0x300)),
        list,
        eye(0x200),
        hair(0x300),
    ]);
    let evidence = build_legacy_npc_appearance_evidence(&w, LegacyCreatureGame::Fnv, &key(0x101), &records(&cands)).unwrap();
    assert_eq!(evidence.effective_traits_source, key(0x100));
    assert_eq!(evidence.race, key(0x19));
    assert!(evidence.face_geometry.is_empty());

    let (w, cands) = world(&[without_facegen(npc(0x100, false, None, 0x200, 0x300)), eye(0x200), hair(0x300)]);
    let error = build_legacy_npc_appearance_evidence(&w, LegacyCreatureGame::Fnv, &key(0x100), &records(&cands)).unwrap_err();
    assert_eq!(error.reason_code, "legacy_npc_appearance_field_multiplicity_unverified");
}

#[test]
fn shape_drift_is_a_named_evidence_error() {
    let mut short = npc(0x100, false, None, 0x200, 0x300);
    short.subs.iter_mut().find(|s| s.sig == *b"FGGA").unwrap().data.truncate(119);
    let (w, cands) = world(&[short, eye(0x200), hair(0x300)]);
    let error = build_legacy_npc_appearance_evidence(&w, LegacyCreatureGame::Fnv, &key(0x100), &records(&cands)).unwrap_err();
    assert_eq!(error.reason_code, "legacy_npc_appearance_byte_field_width_unverified");

    let (w, cands) = world(&[npc(0x100, false, None, 0x200, 0x300), eye(0x200)]);
    let error = build_legacy_npc_appearance_evidence(&w, LegacyCreatureGame::Fnv, &key(0x100), &records(&cands)).unwrap_err();
    assert_eq!(error.reason_code, "legacy_npc_appearance_part_source_missing");
}

#[test]
fn ancillary_reservations_bind_exact_source_game_and_target_npc() {
    let (w, cands) = world(&[npc(0x100, false, None, 0x200, 0x300), eye(0x200), hair(0x300)]);
    let preparations = build_legacy_ancillary_npc_appearance_preparations(&w, &[reservation(0x100, 0x800)], &records(&cands)).unwrap();
    assert_eq!(preparations.len(), 1);
    assert_eq!(preparations[0].game, LegacyCreatureGame::Fnv);
    assert_eq!(preparations[0].source, key(0x100));
    assert_eq!(preparations[0].target_npc, TargetFormKey::new(0x800, "B21_Output.esp"));
    assert!(preparations[0].evidence.is_ok());

    let (w, cands) = world(&[npc(0x100, false, None, 0x200, 0x300), npc(0x101, false, None, 0x200, 0x300), eye(0x200), hair(0x300)]);
    let error = build_legacy_ancillary_npc_appearance_preparations(&w, &[reservation(0x101, 0x801), reservation(0x100, 0x800)], &records(&cands)).unwrap_err();
    assert_eq!((error).to_string(), "legacy ancillary NPC reservations are not canonical and unique");
}
