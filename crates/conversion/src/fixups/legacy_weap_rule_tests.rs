//! FNV/FO3 branches of the `synthesize_weap_data_blocks` rule on live handles: ammo list walk, first-person model, gun keywords, critical
//! baseline, melee sounds and DATA fields. No records-only capture of a legacy pair reaches the segment.

use esp_authoring_core::plugin_runtime::{plugin_handle_add_master_native, plugin_handle_close_native, plugin_handle_new_native};

use conv_legacy_model::formkey_mapper::{FormKeyMapper, MapperOptions, MapperState};
use conv_legacy_model::ids::{FormKey, SigCode, SubrecordSig};
use conv_legacy_model::record::{FieldEntry, FieldValue, Record};
use crate::session::open_session;
use conv_legacy_model::sym::StringInterner;

fn raw(record: &mut Record, sig: &[u8; 4], bytes: &[u8]) {
    record.fields.push(FieldEntry { sig: SubrecordSig(*sig), value: FieldValue::Bytes(smallvec::SmallVec::from_slice(bytes)) });
}

fn bytes_of(record: &Record, sig: &[u8; 4]) -> Vec<u8> {
    record
        .fields
        .iter()
        .find_map(|e| match &e.value {
            FieldValue::Bytes(b) if e.sig.0 == *sig => Some(b.to_vec()),
            _ => None,
        })
        .unwrap_or_default()
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}

fn f32_at(b: &[u8], at: usize) -> f32 {
    f32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}

#[test]
fn legacy_weapons_rebuild_fo4_data_from_source_fields() {
    let interner = StringInterner::new();
    let source_plugin = interner.intern("FalloutNV.esm");
    let target_plugin = interner.intern("Converted.esp");
    let fallout4 = interner.intern("Fallout4.esm");
    let skey = |local| FormKey { local, plugin: source_plugin };
    let tkey = |local| FormKey { local, plugin: target_plugin };
    let source = plugin_handle_new_native("FalloutNV.esm", Some("fnv")).unwrap();
    let target = plugin_handle_new_native("Converted.esp", Some("fo4")).unwrap();
    plugin_handle_add_master_native(target, "Fallout4.esm", None).unwrap();
    {
        let mut session = open_session(source, None).unwrap();
        let schema = session.schema().unwrap();
        for (local, sig, members) in
            [(0x900, b"FLST", vec![0x901, 0x904]), (0x901, b"FLST", vec![0x900, 0x902, 0x903]), (0x902, b"AMMO", vec![]), (0x903, b"AMMO", vec![]), (0x904, b"AMMO", vec![])]
        {
            let mut record = Record::new(SigCode(*sig), skey(local));
            for member in members {
                record.fields.push(FieldEntry { sig: SubrecordSig(*b"LNAM"), value: FieldValue::FormKey(skey(member)) });
            }
            session.add_record(record, &schema, &interner).unwrap();
        }
        let mut model = Record::new(SigCode(*b"STAT"), skey(0x905));
        model.fields.push(FieldEntry { sig: SubrecordSig(*b"MODL"), value: FieldValue::String(interner.intern("weapons\\1handpistol\\1stperson9mm.nif")) });
        session.add_record(model, &schema, &interner).unwrap();

        let mut pistol = Record::new(SigCode(*b"WEAP"), skey(0x800));
        let mut data = Vec::new();
        data.extend(750i32.to_le_bytes());
        data.extend(100i32.to_le_bytes());
        data.extend(3.0f32.to_le_bytes());
        data.extend(22i16.to_le_bytes());
        data.push(12);
        raw(&mut pistol, b"DATA", &data);
        let mut dnam = vec![0u8; 136];
        dnam[0..4].copy_from_slice(&3u32.to_le_bytes());
        dnam[36..40].copy_from_slice(&0x02CD5Fu32.to_le_bytes());
        raw(&mut pistol, b"DNAM", &dnam);
        raw(&mut pistol, b"NAM0", &0x900u32.to_le_bytes());
        raw(&mut pistol, b"WNAM", &0x905u32.to_le_bytes());
        raw(&mut pistol, b"SNAM", &0x906u32.to_le_bytes());
        raw(&mut pistol, b"VNAM", &1u32.to_le_bytes());
        let mut critical = [0u8; 16];
        critical[0..2].copy_from_slice(&16u16.to_le_bytes());
        critical[4..8].copy_from_slice(&1.5f32.to_le_bytes());
        critical[8] = 1;
        critical[12..16].copy_from_slice(&0x907u32.to_le_bytes());
        raw(&mut pistol, b"CRDT", &critical);
        session.add_record(pistol, &schema, &interner).unwrap();

        // Melee (animation type 1): TNAM is the attack sound, not a gun fail sound.
        let mut melee = Record::new(SigCode(*b"WEAP"), skey(0x801));
        let mut dnam = vec![0u8; 136];
        dnam[0..4].copy_from_slice(&1u32.to_le_bytes());
        raw(&mut melee, b"DNAM", &dnam);
        raw(&mut melee, b"TNAM", &0x906u32.to_le_bytes());
        session.add_record(melee, &schema, &interner).unwrap();

        let mut binoculars = Record::new(SigCode(*b"WEAP"), skey(0x802));
        let mut dnam = vec![0u8; 136];
        dnam[0..4].copy_from_slice(&3u32.to_le_bytes());
        raw(&mut binoculars, b"DNAM", &dnam);
        session.add_record(binoculars, &schema, &interner).unwrap();

        let mut zoom_tool = Record::new(SigCode(*b"WEAP"), skey(0x803));
        let mut dnam = vec![0u8; 136];
        dnam[0..4].copy_from_slice(&3u32.to_le_bytes());
        dnam[12] = 0b110;
        raw(&mut zoom_tool, b"DNAM", &dnam);
        session.add_record(zoom_tool, &schema, &interner).unwrap();

        // Scope only with a mod attached: the stock weapon has none; the rifle takes the hunting-rifle zoom.
        let mut mod_scope = Record::new(SigCode(*b"WEAP"), skey(0x804));
        let mut dnam = vec![0u8; 136];
        dnam[0..4].copy_from_slice(&5u32.to_le_bytes());
        dnam[12] = 0b100;
        dnam[56..60].copy_from_slice(&(1u32 << 13).to_le_bytes());
        raw(&mut mod_scope, b"DNAM", &dnam);
        session.add_record(mod_scope, &schema, &interner).unwrap();

        let mut scoped = Record::new(SigCode(*b"WEAP"), skey(0x805));
        let mut dnam = vec![0u8; 136];
        dnam[0..4].copy_from_slice(&5u32.to_le_bytes());
        dnam[12] = 0b100;
        dnam[28..32].copy_from_slice(&25.0f32.to_le_bytes());
        raw(&mut scoped, b"DNAM", &dnam);
        raw(&mut scoped, b"NAM0", &0x903u32.to_le_bytes());
        session.add_record(scoped, &schema, &interner).unwrap();
    }
    let mut state = MapperState::new(std::iter::empty(), MapperOptions { output_plugin_name: "Converted.esp".into(), ..MapperOptions::default() });
    {
        let mut mapper = FormKeyMapper::from_state(&mut state, &interner);
        for local in [0x800, 0x801, 0x802, 0x803, 0x804, 0x805, 0x900, 0x901, 0x903, 0x904] {
            mapper.add_mapping(skey(local), tkey(local));
        }
        mapper.add_mapping(skey(0x905), tkey(0x905));
        mapper.add_mapping(skey(0x906), tkey(0x401));
        mapper.add_mapping(skey(0x907), FormKey { local: 0x123456, plugin: fallout4 });
    }
    {
        let mut session = open_session(target, Some(source)).unwrap();
        let schema = session.schema().unwrap();
        for (local, eid) in [(0x800, "Pistol"), (0x801, "Knife"), (0x802, "Binoculars"), (0x803, "ZoomTool"), (0x804, "ModScope"), (0x805, "Scoped")] {
            let mut weapon = Record::new(SigCode(*b"WEAP"), tkey(local));
            weapon.fields.push(FieldEntry { sig: SubrecordSig(*b"EDID"), value: FieldValue::String(interner.intern(eid)) });
            raw(&mut weapon, b"DNAM", &conv_rules_fo76::weap_data::fo4_default_dnam());
            weapon.fields.push(FieldEntry { sig: SubrecordSig(*b"ETYP"), value: FieldValue::FormKey(FormKey { local: 0x013F45, plugin: fallout4 }) });
            if local == 0x800 {
                // The translator copies FNV's MOD4, its ground model; the first-person STAT replaces it.
                weapon.fields.push(FieldEntry { sig: SubrecordSig(*b"MOD4"), value: FieldValue::String(interner.intern("fnv\\weapons\\1handpistol\\9mmGO.nif")) });
            }
            session.add_record(weapon, &schema, &interner).unwrap();
        }
        // The converted first-person STAT carries the run's asset namespace; MOD4 must take that path.
        let mut model = Record::new(SigCode(*b"STAT"), tkey(0x905));
        model.fields.push(FieldEntry { sig: SubrecordSig(*b"MODL"), value: FieldValue::String(interner.intern("fnv\\weapons\\1handpistol\\1stperson9mm.nif")) });
        session.add_record(model, &schema, &interner).unwrap();
    }
    let handles = crate::rules_bridge::RuleHandles {
        target,
        source: Some(source),
        masters: &[],
        source_game: "fnv",
        target_game: "fo4",
        source_extracted_dir: None,
        target_extracted_dir: None,
        mod_path: None,
        whole_plugin: true,
        root_sig: None,
        defer_placed_child_ref_class: false,
        nif_assets: false,
        frame_power_armor: false,
        unresolved_source_refs: &[],
        dropped_output_object_ids: &[],
        target_assets: None,
        converted_masters: Default::default(),
    };
    crate::rules_bridge::run_rule_set(conv_rules_fo76::weap_data::SYNTHESIZE_WEAP_DATA_BLOCKS, &mut Default::default(), &handles, &mut state, &interner)
        .unwrap()
        .unwrap();

    let mut session = open_session(target, None).unwrap();
    let schema = session.schema().unwrap();
    let pistol = session.record_decoded(&tkey(0x800), &schema, &interner).unwrap();
    let dnam = bytes_of(&pistol, b"DNAM");
    assert_eq!(dnam.len(), 132);
    assert_eq!(u32_at(&dnam, 0), 0x0100_0903, "first converted AMMO of the nested list");
    assert_eq!(u16::from_le_bytes([dnam[52], dnam[53]]), 12);
    assert_eq!(dnam[54], 9);
    assert_eq!(f32_at(&dnam, 59), 3.0);
    assert_eq!(u32_at(&dnam, 63), 750);
    assert_eq!(u16::from_le_bytes([dnam[67], dnam[68]]), 22);
    assert_eq!(u32_at(&dnam, 69), 1);
    assert_eq!(u32_at(&dnam, 73), 0x0100_0401, "SNAM is the attack sound");
    assert_eq!(u32_at(&dnam, 48) & 256, 256, "critical effect on death");
    assert_eq!(bytes_of(&pistol, b"FNAM").len(), 41);
    assert_eq!(bytes_of(&pistol, b"FNAM")[28], 1, "ammo supplies the projectile");
    let binoculars = session.record_decoded(&tkey(0x802), &schema, &interner).unwrap();
    assert_eq!(bytes_of(&binoculars, b"FNAM")[28], 0, "nothing to launch");
    let reference = |record: &Record, sig: &[u8; 4]| {
        record.fields.iter().find_map(|e| match &e.value {
            FieldValue::FormKey(key) if e.sig.0 == *sig => Some(*key),
            _ => None,
        })
    };
    let fo4_key = |local| Some(FormKey { local, plugin: fallout4 });
    assert_eq!(reference(&pistol, b"WAMD"), fo4_key(0x03A75D), "pistol takes the 10mm aim model");
    assert_eq!(reference(&pistol, b"WZMD"), fo4_key(0x04B246));
    assert_eq!(reference(&binoculars, b"WZMD"), fo4_key(0x04B246), "a no-scope tool keeps the default zoom");
    let zoom_tool = session.record_decoded(&tkey(0x803), &schema, &interner).unwrap();
    let flags = u32_at(&bytes_of(&zoom_tool, b"DNAM"), 48);
    assert_eq!((flags & (1 << 15), flags & (1 << 21), flags & (1 << 6)), (0, 1 << 21, 1 << 6), "tool: scope, no automatic fire, NPCs skip it");
    assert_eq!(bytes_of(&zoom_tool, b"FNAM")[28], 0);
    let tool_zoom = reference(&zoom_tool, b"WZMD").expect("tool zoom");
    assert_eq!(tool_zoom.plugin, target_plugin);
    let zoom = session.record_decoded(&tool_zoom, &schema, &interner).unwrap();
    let gnam = bytes_of(&zoom, b"GNAM");
    assert_eq!((f32_at(&gnam, 0), u32_at(&gnam, 4), gnam.len()), (6.0, 11, 24));
    let mod_scope = session.record_decoded(&tkey(0x804), &schema, &interner).unwrap();
    assert_eq!(u32_at(&bytes_of(&mod_scope, b"DNAM"), 48) & (1 << 21), 0, "ScopeFromMod stays iron sights");
    assert_eq!(reference(&mod_scope, b"WAMD"), fo4_key(0x05D4D4));
    assert_eq!(reference(&mod_scope, b"WZMD"), fo4_key(0x1EC01E));
    let scoped = session.record_decoded(&tkey(0x805), &schema, &interner).unwrap();
    assert_eq!(u32_at(&bytes_of(&scoped, b"DNAM"), 48) & (1 << 21), 1 << 21);
    assert_eq!(reference(&scoped, b"WZMD"), fo4_key(0x0AF2A9));
    let pistol_dnam = bytes_of(&pistol, b"DNAM");
    assert_eq!((f32_at(&pistol_dnam, 55), u32_at(&pistol_dnam, 124)), (6.0, 1), "gun bash: vanilla secondary damage, small stagger");
    assert_eq!(reference(&pistol, b"BIDS"), fo4_key(0x0183FF), "pistol bash impact: WPNMeleeImpactGunSmall");
    assert_eq!(reference(&scoped, b"BIDS"), fo4_key(0x123EE5), "rifle bash impact: WPNMeleeImpactGunMedium");
    let at = |sig: &[u8; 4]| pistol.fields.iter().position(|e| e.sig.0 == *sig).unwrap();
    assert!(at(b"ETYP") < at(b"BIDS") && at(b"BIDS") < at(b"KSIZ"), "BIDS in FO4 subrecord order");
    let crdt = bytes_of(&pistol, b"CRDT");
    assert_eq!((f32_at(&crdt, 0), f32_at(&crdt, 4), u32_at(&crdt, 8)), (2.0, 1.0, 0x0012_3456));
    let models: Vec<_> = pistol.fields.iter().filter(|e| e.sig.0 == *b"MOD4").map(|e| e.value.clone()).collect();
    assert_eq!(models, vec![FieldValue::String(interner.intern("fnv\\weapons\\1handpistol\\1stperson9mm.nif"))], "ground model replaced");
    assert!(pistol.fields.iter().any(|e| e.sig.0 == *b"ETYP" && e.value == FieldValue::FormKey(FormKey { local: 0x04334D, plugin: fallout4 })));
    let keywords = pistol.fields.iter().find(|e| e.sig.0 == *b"KWDA").unwrap();
    assert!(matches!(&keywords.value, FieldValue::List(values)
        if values.len() == 6 && values.contains(&FieldValue::FormKey(FormKey { local: 0x04C7EA, plugin: fallout4 }))));

    let melee = session.record_decoded(&tkey(0x801), &schema, &interner).unwrap();
    let dnam = bytes_of(&melee, b"DNAM");
    assert_eq!(u32_at(&dnam, 73), 0x0100_0401, "melee TNAM is the attack sound");
    assert_eq!(u32_at(&dnam, 85), 0, "no invented gun fail sound");
    assert_eq!((f32_at(&dnam, 55), u32_at(&dnam, 124)), (0.0, 1), "melee keeps its own damage path");
    drop(session);
    assert!(plugin_handle_close_native(target));
    assert!(plugin_handle_close_native(source));
}

/// `records` of a whole source plugin, translated and run through the rule: each `WEAP` by object id.
fn converted_weapons(game: crate::game::Game, plugin_name: &str, records: &[conv_core::plugin::Rec]) -> std::collections::HashMap<u32, (Vec<conv_core::plugin::Sub>, Vec<String>)> {
    use crate::run::OwnedPluginHandle;
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join(plugin_name);
    std::fs::write(&path, conv_core::plugin::Plugin::from_records(plugin_name, &[], records).unwrap().bytes()).unwrap();
    let source = OwnedPluginHandle::load(&path, game.as_str(), None).unwrap();
    let target = OwnedPluginHandle::new(plugin_name, "fo4");
    plugin_handle_add_master_native(target.id(), "Fallout4.esm", None).unwrap();
    let master = OwnedPluginHandle::new("Fallout4.esm", "fo4");
    let owned = crate::run::create_run(crate::run::RunParams {
        source: game, target: crate::game::Game::Fo4, source_handle_id: source.id(), target_handle_id: target.id(), master_handle_ids: vec![master.id()],
        config: crate::run::RunConfig {
            output_plugin_name: plugin_name.into(), target_master_names: vec!["Fallout4.esm".into()], preserve_source_ids: true, ..Default::default()
        },
    })
    .unwrap();
    owned.with(|run| {
        run.translate().unwrap();
        let handles = crate::rules_bridge::RuleHandles {
            target: target.id(), source: Some(source.id()), masters: &[], source_game: game.as_str(), target_game: "fo4", source_extracted_dir: None, target_extracted_dir: None,
            mod_path: None, whole_plugin: true, root_sig: None, defer_placed_child_ref_class: false, nif_assets: false, frame_power_armor: false, unresolved_source_refs: &[],
            dropped_output_object_ids: &[], target_assets: None, converted_masters: Default::default(),
        };
        let state = run.mapper_state.as_mut().unwrap();
        crate::rules_bridge::run_rule_set(conv_rules_fo76::weap_data::SYNTHESIZE_WEAP_DATA_BLOCKS, &mut Default::default(), &handles, state, &run.interner).unwrap().unwrap();
        Ok::<_, crate::run::RunError>(())
    })
    .unwrap();
    records
        .iter()
        .filter(|rec| rec.sig == *b"WEAP")
        .map(|rec| {
            let subs = esp_authoring_core::plugin_runtime::plugin_handle_record_subrecords_no_py(target.id(), 0x0100_0000 | rec.form_id).unwrap().expect("converted");
            let sigs = subs.iter().map(|(sig, ..)| sig.to_string()).collect();
            (rec.form_id, (subs.into_iter().map(|(sig, data, _)| conv_core::plugin::Sub { sig: sig.as_bytes().try_into().unwrap(), data }).collect(), sigs))
        })
        .collect()
}

struct Weapon(Vec<conv_core::plugin::Sub>);

impl Weapon {
    fn bytes(&self, sig: &[u8; 4]) -> &[u8] {
        self.0.iter().find(|s| s.sig == *sig).map_or(&[], |s| &s.data)
    }
    fn link(&self, sig: &[u8; 4]) -> Option<u32> {
        self.bytes(sig).get(..4).map(|b| u32_at(b, 0))
    }
    /// speed, reach, animation type, on hit, attack seconds, action points, stagger, sound level, attack / equip / unequip sound.
    fn stats(&self) -> (f32, f32, u8, u32, f32, f32, u32, u32, [u32; 3]) {
        let d = self.bytes(b"DNAM");
        (f32_at(d, 4), f32_at(d, 12), d[54], u32_at(d, 36), f32_at(d, 106), f32_at(d, 112), u32_at(d, 124), u32_at(d, 69), [u32_at(d, 73), u32_at(d, 93), u32_at(d, 97)])
    }
    fn keywords(&self) -> Vec<u32> {
        let mut keywords: Vec<u32> = self.bytes(b"KWDA").chunks_exact(4).map(|b| u32_at(b, 0)).collect();
        assert_eq!(self.link(b"KSIZ"), Some(keywords.len() as u32));
        keywords.sort_unstable();
        keywords
    }
}

fn source_record(sig: &[u8; 4], form_id: u32, subs: Vec<(&[u8; 4], Vec<u8>)>) -> conv_core::plugin::Rec {
    conv_core::plugin::Rec {
        sig: *sig, form_id, flags: 0, version_control: 0, form_version: 44, version2: 0,
        subs: subs.into_iter().map(|(sig, data)| conv_core::plugin::Sub { sig: *sig, data }).collect(),
    }
}

fn zstring(text: &str) -> Vec<u8> {
    format!("{text}\0").into_bytes()
}

fn id(raw: u32) -> Vec<u8> {
    raw.to_le_bytes().to_vec()
}

const OWN: u32 = 0x0100_0000;

#[test]
fn skyrim_melee_weapons_keep_their_own_data() {
    // IDs in the test plugin: impact sets 0x810, block sets 0x811/0x812, sounds 0x820.., keyword 0x830, enchantment 0x840.
    let weapon = |form_id: u32, eid: &str, animation_type: u8, speed: f32, reach: f32, stagger: f32, extra: Vec<(&'static [u8; 4], Vec<u8>)>| {
        let mut dnam = vec![0u8; 100];
        dnam[0] = animation_type;
        dnam[4..8].copy_from_slice(&speed.to_le_bytes());
        dnam[8..12].copy_from_slice(&reach.to_le_bytes());
        dnam[36] = 1;
        dnam[96..100].copy_from_slice(&stagger.to_le_bytes());
        let mut subs = vec![(b"EDID", zstring(eid)), (b"MODL", zstring(&format!("Weapons\\{eid}.nif")))];
        subs.extend(extra);
        subs.extend([
            (b"BAMT", id(0x812)), (b"KSIZ", id(1)), (b"KWDA", id(0x830)), (b"INAM", id(0x810)), (b"WNAM", id(0x850)), (b"TNAM", id(0x820)), (b"NAM9", id(0x821)), (b"NAM8", id(0x822)),
            (b"DATA", [id(65), 13f32.to_le_bytes().to_vec(), 9u16.to_le_bytes().to_vec()].concat()), (b"DNAM", dnam), (b"CRDT", vec![0; 24]), (b"VNAM", id(1)),
        ]);
        source_record(b"WEAP", form_id, subs)
    };
    let form = |sig: &[u8; 4], form_id: u32| source_record(sig, form_id, vec![(b"EDID", zstring(&format!("Form{form_id:X}")))]);
    let slot = |form_id: u32, eid: &str| source_record(b"EQUP", form_id, vec![(b"EDID", zstring(eid)), (b"DATA", id(0))]);
    let records = [
        slot(0x01_3F42, "RightHand"), slot(0x01_3F45, "BothHands"),
        form(b"KYWD", 0x830), form(b"ENCH", 0x840), form(b"IPDS", 0x810), form(b"IPDS", 0x811), form(b"MATT", 0x812),
        form(b"SNDR", 0x820), form(b"SNDR", 0x821), form(b"SNDR", 0x822),
        source_record(b"STAT", 0x850, vec![(b"EDID", zstring("1stPerson")), (b"MODL", zstring("Weapons\\1stPerson.nif"))]),
        weapon(0x900, "Mace", 4, 0.8, 1.0, 1.0, vec![(b"ETYP", id(0x013F42)), (b"BIDS", id(0x811))]),
        // Enchanted, and its block set only on the mace it is built from.
        weapon(0x901, "EnchMace", 4, 0.8, 1.0, 1.0, vec![(b"EITM", id(0x840)), (b"EAMT", 1500u16.to_le_bytes().to_vec()), (b"ETYP", id(0x013F42)), (b"CNAM", id(0x900))]),
        weapon(0x902, "Dagger", 2, 1.3, 0.7, 0.0, vec![(b"ETYP", id(0x013F42)), (b"BIDS", id(0x811))]),
        weapon(0x903, "Greatsword", 5, 0.7, 1.3, 1.1, vec![(b"ETYP", id(0x013F45)), (b"BIDS", id(0x811))]),
    ];
    let weapons = converted_weapons(crate::game::Game::SkyrimSe, "Test.esm", &records);
    let weapon = |form_id: u32| Weapon(weapons[&form_id].0.clone());
    let sounds = [OWN | 0x820, OWN | 0x821, OWN | 0x822];

    let mace = weapon(0x901);
    assert_eq!(mace.stats(), (0.8, 1.0, 4, 1, 1.117_955, 30.0, 1, 1, sounds));
    assert_eq!((mace.link(b"EITM"), mace.bytes(b"EAMT"), mace.link(b"CNAM")), (Some(OWN | 0x840), &1500u16.to_le_bytes()[..], Some(OWN | 0x900)));
    assert_eq!((mace.link(b"BIDS"), mace.link(b"BAMT"), mace.link(b"INAM")), (Some(OWN | 0x811), Some(OWN | 0x812), Some(OWN | 0x810)), "the block set comes from the template");
    assert_eq!(mace.keywords(), [0x02_3465, 0x04_A0A4, 0x0F_4AEA, 0x10_C89B, OWN | 0x830]);
    assert!(mace.bytes(b"FNAM").is_empty(), "vanilla FO4 melee has none");
    assert_eq!(mace.link(b"PTRN"), Some(0x02_0D51), "xTranMelee");
    assert!(mace.bytes(b"MOD4").ends_with(b"1stPerson.nif\0"));

    let dagger = weapon(0x902);
    assert_eq!(dagger.stats(), (1.3, 0.7, 2, 1, 1.117_955, 30.0, 0, 1, sounds));
    assert!(dagger.keywords().contains(&0x0C_F6B7), "blades stab");
    assert!(dagger.bytes(b"EITM").is_empty());

    let greatsword = weapon(0x903);
    assert_eq!(greatsword.stats(), (0.7, 1.3, 5, 1, 1.764_111_9, 20.0, 2, 1, sounds));
    assert_eq!((greatsword.link(b"ETYP"), greatsword.keywords()), (Some(0x01_3F45), vec![0x04_A0A5, 0x0E_B4A2, 0x0F_4AEA, 0x10_C89B, OWN | 0x830]));
}

#[test]
fn legacy_fallout_melee_weapons_keep_their_own_data() {
    for (game, plugin, width) in [(crate::game::Game::Fnv, "FalloutNV.esm", 204), (crate::game::Game::Fo3, "Fallout3.esm", 136)] {
        let weapon = |form_id: u32, eid: &str, animation_type: u32, flags_1: u8, extra: Vec<(&'static [u8; 4], Vec<u8>)>| {
            let mut dnam = vec![0u8; width];
            dnam[0..4].copy_from_slice(&animation_type.to_le_bytes());
            dnam[4..8].copy_from_slice(&1.1f32.to_le_bytes());
            dnam[8..12].copy_from_slice(&0.5f32.to_le_bytes());
            dnam[12] = flags_1;
            dnam[52] = 1;
            dnam[56] = 8; // overrides the action points
            dnam[68..72].copy_from_slice(&28f32.to_le_bytes());
            let mut critical = vec![0u8; 16];
            critical[8] = 1;
            let mut subs = vec![(b"EDID", zstring(eid))];
            subs.extend(extra);
            subs.extend([(b"DATA", [id(50), id(100), 2f32.to_le_bytes().to_vec(), vec![11, 0, 0]].concat()), (b"DNAM", dnam), (b"CRDT", critical), (b"VNAM", id(2))]);
            source_record(b"WEAP", form_id, subs)
        };
        let form = |sig: &[u8; 4], form_id: u32| source_record(sig, form_id, vec![(b"EDID", zstring(&format!("Form{form_id:X}")))]);
        let model = || (b"MODL", zstring("Weapons\\Blade.nif"));
        let records = [
            form(b"ENCH", 0x840), form(b"IPDS", 0x810), form(b"SOUN", 0x820), form(b"SOUN", 0x821), form(b"SOUN", 0x822),
            weapon(0x900, "Machete", 1, 0, vec![model(), (b"EITM", id(0x840)), (b"ETYP", id(3)), (b"INAM", id(0x810)), (b"TNAM", id(0x820)), (b"NAM9", id(0x821)), (b"NAM8", id(0x822))]),
            weapon(0x901, "Sledge", 2, 0, vec![model(), (b"ETYP", id(3))]),
            weapon(0x902, "Ripper", 1, 2, vec![model(), (b"ETYP", id(3))]),
            weapon(0x903, "PowerFist", 0, 0, vec![model(), (b"ETYP", id(4))]),
            weapon(0x904, "Fists", 0, 0, vec![(b"ETYP", id(4))]),
        ];
        let weapons = converted_weapons(game, plugin, &records);
        let weapon = |form_id: u32| Weapon(weapons[&form_id].0.clone());

        let machete = weapon(0x900);
        let (speed, reach, animation_type, on_hit, attack_seconds, action_points, stagger, sound_level, sounds) = machete.stats();
        assert_eq!((speed, reach, animation_type, on_hit, attack_seconds, action_points, stagger, sound_level), (1.1, 0.5, 1, 1, 1.117_955, 28.0, 1, 2), "{plugin}");
        assert!(sounds.iter().all(|sound| sound & 0x00FF_FFFF != 0 && sound >> 24 == 1), "{plugin}: its own sounds {sounds:08X?}");
        assert_eq!((machete.link(b"EITM"), machete.link(b"INAM"), machete.link(b"ETYP")), (Some(OWN | 0x840), Some(OWN | 0x810), Some(0x01_3F42)), "{plugin}");
        assert_eq!((machete.link(b"BIDS"), machete.link(b"BAMT")), (Some(0x0A_726B), Some(0x0A_726C)), "{plugin}: no source block data");
        assert_eq!(machete.keywords(), [0x02_3465, 0x04_A0A4, 0x0C_F6B7, 0x0F_4AEA, 0x10_C89B], "{plugin}");
        assert_eq!((u32_at(machete.bytes(b"DNAM"), 48) & 0x100, machete.bytes(b"FNAM").len()), (0x100, 0), "{plugin}");
        assert_eq!(machete.bytes(b"MOD4"), machete.bytes(b"MODL"), "{plugin}: no first-person STAT");

        let sledge = weapon(0x901).stats();
        assert_eq!((sledge.2, sledge.4, sledge.6), (5, 1.764_111_9, 2), "{plugin}");
        assert_eq!(sledge.8[0], 0x09_4307, "{plugin}: FO4's swing, as it names none");
        let ripper = weapon(0x902);
        assert!(ripper.keywords().contains(&0x11_FB88) && u32_at(ripper.bytes(b"DNAM"), 48) & 0x8000 != 0, "{plugin}: automatic melee");
        let fist = weapon(0x903);
        assert!(fist.keywords().contains(&0x12_3880) && fist.link(b"ETYP") == Some(0x04_334D), "{plugin}");
        assert_eq!([&machete, &ripper, &fist].map(|weapon| weapon.link(b"PTRN")), [Some(0x02_0D51), Some(0x10_A2C3), Some(0x24_8AB2)], "{plugin}");
        let fists = weapon(0x904);
        assert_eq!((fists.keywords(), u32_at(fists.bytes(b"DNAM"), 48) & 0x12_0000), (vec![0x02_405E, 0x05_240E, 0x23_0326], 0x12_0000), "{plugin}: nothing to drop or list");
    }
}
