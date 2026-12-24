use std::sync::Arc;

use conv_core::plugin::{Plugin, Sub};
use conv_translate::default::Decoder;
use conv_translate::driver::Cand;
use conv_translate::world::RunConfig;

use super::*;
use crate::translate::creatures::catalog::CreatureProvenance;

fn z(s: &str) -> Vec<u8> {
    [s.as_bytes(), &[0]].concat()
}

fn race_subs() -> Vec<([u8; 4], Vec<u8>)> {
    let mut subs = vec![(*b"EDID", z("TestRace")), (*b"NAM0", Vec::new())];
    for (marker, prefix) in [(*b"MNAM", "Male"), (*b"FNAM", "Female")] {
        subs.push((marker, Vec::new()));
        for index in LEGACY_FACE_PART_INDICES {
            subs.push((*b"INDX", index.to_le_bytes().to_vec()));
            if index != 1 {
                subs.push((*b"MODL", z(&format!("Characters\\Head\\{prefix}{index}.nif"))));
                subs.push((*b"MODT", vec![index as u8; 4]));
            }
            if index <= 5 {
                subs.push((*b"ICON", z(&format!("Characters\\Head\\{prefix}{index}.dds"))));
            }
        }
    }
    subs.push((*b"NAM1", Vec::new()));
    for (marker, path) in [(*b"MNAM", "Characters\\_Male\\UpperBodyHumanMale.egt"), (*b"FNAM", "Characters\\_Male\\UpperBodyHumanFemale.egt")] {
        subs.push((marker, Vec::new()));
        subs.push((*b"INDX", 3_u32.to_le_bytes().to_vec()));
        subs.push((*b"MODL", z(path)));
    }
    subs
}

fn world(subs: &[([u8; 4], Vec<u8>)]) -> World {
    let rec = Rec { sig: *b"RACE", form_id: 0x19, flags: 0, version_control: 0, form_version: 15, version2: 0, subs: subs.iter().map(|(s, d)| Sub { sig: *s, data: d.clone() }).collect() };
    let source = Plugin::from_records("FalloutNV.esm", &[], &[rec]).unwrap();
    let fo4 = Plugin::from_records("Fallout4.esm", &[], &[]).unwrap();
    let config = RunConfig { source_game: "fnv".into(), target_game: "fo4".into(), output_plugin: "Out.esm".into(), target_localized: true };
    World::new(config, Arc::new(source), false, Default::default(), Vec::new(), vec![Arc::new(fo4)]).unwrap()
}

fn cand(w: &World) -> Cand {
    let d = Decoder::new(w).decode(w, &w.source.read(0x19).unwrap());
    Cand::new(d.trec.key, d.trec, d.kinds)
}

fn source() -> StableFormKey {
    StableFormKey { local: 0x19, plugin: "FalloutNV.esm".to_string() }
}

#[test]
fn exact_male_and_female_face_rows_are_preserved_in_source_order() {
    let w = world(&race_subs());
    let evidence = decode_legacy_race_face_assets(&w, LegacyCreatureGame::Fnv, &source(), &view(&cand(&w))).unwrap();
    assert_eq!(evidence.male.rows.iter().map(|r| r.index).collect::<Vec<_>>(), LEGACY_FACE_PART_INDICES);
    assert_eq!(evidence.female.rows[0].model.as_deref(), Some("Characters\\Head\\Female0.nif"));
    assert_eq!(evidence.male.rows[2].model_information.as_deref(), Some(&[2u8; 4][..]));
    assert_eq!(evidence.male.texture_basis_model, "Characters\\_Male\\UpperBodyHumanMale.egt");
    assert_eq!(evidence.source_projection_blake3.len(), 64);
    {
        let subs: Vec<_> = race_subs().into_iter().filter(|(s, _)| s != b"FNAM").collect();
        let w = world(&subs);
        assert_eq!(decode_legacy_race_face_assets(&w, LegacyCreatureGame::Fnv, &source(), &view(&cand(&w))).unwrap_err().reason_code, "legacy_race_appearance_head_sections_missing");

        let mut subs = race_subs();
        subs.iter_mut().find(|(s, _)| s == b"INDX").unwrap().1 = 8_u32.to_le_bytes().to_vec();
        let w = world(&subs);
        assert_eq!(decode_legacy_race_face_assets(&w, LegacyCreatureGame::Fnv, &source(), &view(&cand(&w))).unwrap_err().reason_code, "legacy_race_appearance_face_part_indices");
    }
}

#[test]
fn egt_header_binds_exact_texture_mode_payload() {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"FREGT003");
    bytes.extend_from_slice(&32_u32.to_le_bytes());
    bytes.extend_from_slice(&32_u32.to_le_bytes());
    bytes.extend_from_slice(&50_u32.to_le_bytes());
    bytes.extend_from_slice(&0_u32.to_le_bytes());
    bytes.extend_from_slice(&2_u32.to_le_bytes());
    bytes.extend_from_slice(&[0; 36]);
    bytes.resize(64 + 50 * (4 + 32 * 32 * 3), 0);
    let header = decode_legacy_egt_texture_basis_header(&bytes).unwrap();
    assert_eq!((header.symmetric_modes, header.asymmetric_modes), (50, 0));
    bytes.pop();
    assert!(decode_legacy_egt_texture_basis_header(&bytes).unwrap_err().to_string().contains("byte length"));
}

#[test]
fn alternate_textures_read_the_array_struct() {
    let mut subs = race_subs();
    let mut mods = 1_u32.to_le_bytes().to_vec();
    mods.extend(4_u32.to_le_bytes());
    mods.extend(b"Head");
    mods.extend(0x0123_u32.to_le_bytes());
    mods.extend((-1_i32).to_le_bytes());
    let at = subs.iter().position(|(s, d)| s == b"MODL" && d.starts_with(b"Characters\\Head\\Male0")).unwrap();
    subs.insert(at + 1, (*b"MODS", mods));
    let w = world(&subs);
    let evidence = decode_legacy_race_face_assets(&w, LegacyCreatureGame::Fnv, &source(), &view(&cand(&w))).unwrap();
    assert_eq!(evidence.male.rows[0].alternate_textures, [LegacyRaceAlternateTextureEvidence { node_name: "Head".into(), texture_set: StableFormKey { local: 0x123, plugin: "FalloutNV.esm".into() }, node_index: -1 }]);
}

#[test]
fn ancillary_race_slice_must_exactly_match_effective_rnam_set() {
    let w = world(&race_subs());
    let c = cand(&w);
    let source_record = LegacyRecordSource { record: &c, provenance: CreatureProvenance { game: LegacyCreatureGame::Fnv, source_plugin: "FalloutNV.esm".to_string(), precedence: 0 } };
    let expected = BTreeSet::from([(LegacyCreatureGame::Fnv, source())]);
    let prepared = build_legacy_ancillary_race_face_assets(&w, &expected, &[source_record.clone()]).unwrap();
    assert_eq!(prepared.len(), 1);
    assert!(prepared[0].evidence.is_ok());
    assert!(build_legacy_ancillary_race_face_assets(&w, &BTreeSet::new(), &[source_record]).unwrap_err().to_string().contains("extra"));
}

#[test]
fn mapped_target_appearance_closure_is_exact_and_hash_bound() {
    let id = |local: u32| local;
    let rec = |sig: &[u8; 4], local: u32, subs: Vec<(&[u8; 4], u32)>| Rec {
        sig: *sig,
        form_id: id(local),
        flags: 0,
        version_control: 0,
        form_version: 131,
        version2: 0,
        subs: subs.into_iter().map(|(s, v)| Sub { sig: *s, data: v.to_le_bytes().to_vec() }).collect(),
    };
    let race = rec(b"RACE", 0x100, vec![(b"HEAD", 0x200), (b"DFTM", 0x300)]);
    let head = rec(b"HDPT", 0x200, vec![(b"TNAM", 0x300), (b"RNAM", 0x400)]);
    let texture = rec(b"TXST", 0x300, vec![]);
    let races = rec(b"FLST", 0x400, vec![]);
    let out = Out::new(Plugin::from_records("B21_Output.esp", &[], &[race.clone(), head.clone(), texture.clone(), races.clone()]).unwrap(), Vec::new(), None);
    let root = StableFormKey { local: 0x100, plugin: "B21_Output.esp".to_string() };
    let evidence = validate_legacy_target_appearance_closure(&out, &BTreeSet::from([root]), &[race.clone(), head.clone(), texture, races.clone()]).unwrap();
    assert_eq!(evidence.records.len(), 4);
    assert_eq!(evidence.closure_blake3.len(), 64);
    assert!(validate_legacy_target_appearance_closure(&out, &evidence.race_roots.into_iter().collect(), &[race, head, races]).unwrap_err().to_string().contains("misses TXST"));
}
