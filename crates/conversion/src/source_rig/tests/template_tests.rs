use super::*;
use conv_legacy_model::formkey_mapper::{MapperOptions, MapperState};
use conv_legacy_model::schema::AuthoringSchema;
use crate::session::open_session;
use conv_legacy_model::sym::StringInterner;
use esp_authoring_core::plugin_runtime::{
    plugin_handle_add_master_native, plugin_handle_close_native, plugin_handle_new_native,
};

fn bind_recipe(mut recipe: SourceRigExecutableRecipe) -> SourceRigExecutableRecipe {
    recipe.field_receipts =
        SourceRigExecutableRecipe::required_field_receipts_from_source_for_intent(
            &recipe.rig,
            &recipe.graph,
            &recipe.projection,
            &recipe.key_plan,
            &recipe.batch_intent,
            None,
            "fallout_new_vegas",
        );
    SourceRigExecutableRecipe::from_json(&recipe.canonical_json().unwrap()).unwrap()
}

/// One FNV/FO3 creature as its own recipe: distinct keys, skin body, family id, stats and unarmed damage.
fn legacy_family_member(namespace: &str, plugin: &str, local: u32, base_local: u32, health: f32, height: f32, damage: u16) -> SourceRigExecutableRecipe {
    let mut recipe = executable_recipe_fixture("fnv", "FalloutNV.esm", "fallout_new_vegas");
    let target = recipe.projection.base.target_plugin.clone();
    let source = source_identity(namespace, plugin, local);
    let mut base = record_manifest(&format!("B21_Member{local:06X}"), &target, base_local);
    base.body_nif = format!("Actors\\B21_SkyrimWolf\\CharacterAssets\\Member{local:06X}.nif");
    recipe.projection.base = base.clone();
    recipe.projection.body_nif_parts.clear();
    recipe.projection.source_primary_identity = source.clone();
    recipe.projection.variants[0].source_identity = source.clone();
    recipe.projection.variants[0].form_key = base.form_keys.npc.clone();
    recipe.projection.variants[0].editor_id = base.editor_ids.npc.clone();
    recipe.projection.race_runtime.health = Some(health);
    recipe.projection.race_data.male_height = height;
    recipe.projection.race_data.female_height = height;
    recipe.key_plan.planned_source_identity = source.clone();
    recipe.key_plan.base = base.form_keys.clone();
    recipe.key_plan.armor_addons = vec![base.form_keys.armor_addon.clone()];
    recipe.key_plan.npc_variants[0].source_identity = source.clone();
    recipe.key_plan.npc_variants[0].form_key = base.form_keys.npc.clone();
    recipe.key_plan.melee_attacks[0].form_key = base.form_keys.unarmed_weapon.clone();
    if let CreatureAttackRecordProjection::MeleeUnarmed { weapon_form_key, weapon_editor_id, damage: own, .. } =
        &mut recipe.projection.attacks[0].projection
    {
        *weapon_form_key = base.form_keys.unarmed_weapon.clone();
        *weapon_editor_id = base.editor_ids.unarmed_weapon.clone();
        *own = damage;
    }
    recipe.batch_intent.family_id = format!("{namespace}-rig-member-{local:06x}");
    recipe.batch_intent.primary_mapping = CreaturePrimaryRecordMapping { source, target: base.form_keys.npc.clone() };
    recipe.batch_intent.required_target_records = projection_dependencies(&recipe.projection);
    bind_recipe(recipe)
}

fn record_count(families: &[CreatureRecordFamilyBatch], signature: &str) -> usize {
    families.iter().flat_map(|family| &family.closures).flat_map(|closure| &closure.closure.records)
        .filter(|record| record.sig.as_str() == signature).count()
}

#[test]
fn race_consolidation_leaves_non_legacy_creatures_untouched() {
    let interner = StringInterner::new();
    let recipe = executable_recipe_fixture("skyrimse", "Skyrim.esm", "skyrim_special_edition");
    let families = vec![recipe.rebuild_record_family_batch(&interner).unwrap(), recipe.rebuild_record_family_batch(&interner).unwrap()];
    let mut consolidated = families.clone();
    consolidate_legacy_creature_races(&mut consolidated, &interner);
    assert_eq!(format!("{consolidated:?}"), format!("{families:?}"));
}

#[test]
fn legacy_creatures_of_one_family_share_one_race_and_keep_their_own_npc_values() {
    use conv_legacy_model::record::{FieldValue, Record};
    let recipes = vec![
        legacy_family_member("fnv", "FalloutNV.esm", 0x01CF9A, 0xD00, 400.0, 1.0, 125),
        legacy_family_member("fnv", "FalloutNV.esm", 0x01CF9B, 0xE00, 600.0, 1.25, 187),
        legacy_family_member("fo3", "Fallout3.esm", 0x01CF83, 0xF00, 300.0, 0.8, 40),
    ];
    let interner = StringInterner::new();
    let schema = AuthoringSchema::for_game("fo4").unwrap();
    let mut families = recipes.iter().map(|recipe| recipe.rebuild_record_family_batch(&interner).unwrap()).collect::<Vec<_>>();
    // The real emitter points each RACE at its own game's converted skeleton; the fixture rig is a Skyrim wolf.
    for family in &mut families {
        let game = family.closures[0].source_primary_identity.namespace.clone();
        let skeleton = format!("Actors\\FnvFo3Creature_{}\\Creatures\\Deathclaw\\skeleton.nif", &blake3::hash(game.as_bytes()).to_hex()[..16]);
        for race in family.closures[0].closure.records.iter_mut().filter(|record| record.sig.as_str() == "RACE") {
            for entry in race.fields.iter_mut().filter(|entry| entry.sig.as_str() == "ANAM") {
                entry.value = FieldValue::String(interner.intern(&skeleton));
            }
        }
    }
    let counts = |families: &[CreatureRecordFamilyBatch]| ["RACE", "BPTD", "ARMO", "NPC_"].map(|sig| record_count(families, sig));
    assert_eq!(counts(&families), [3, 3, 3, 3]);

    let mut families = merge_creature_record_family_batches(families).unwrap();
    consolidate_legacy_creature_races(&mut families, &interner);
    assert_eq!(counts(&families), [1, 1, 3, 3]);

    let records = families.iter().flat_map(|family| &family.closures).flat_map(|closure| &closure.closure.records).collect::<Vec<_>>();
    let race = *records.iter().find(|record| record.sig.as_str() == "RACE").unwrap();
    assert_eq!(interner.resolve(race.eid.unwrap()), Some("B21_Creature_deathclaw_Race"));
    let form = |record: &Record, sig: &str| record.fields.iter().find(|entry| entry.sig.as_str() == sig)
        .and_then(|entry| match entry.value { FieldValue::FormKey(key) => Some(key.local), _ => None });
    let float = |record: &Record, sig: &str| record.fields.iter().find(|entry| entry.sig.as_str() == sig)
        .and_then(|entry| match entry.value { FieldValue::Float(value) => Some(value), _ => None });
    let properties = |record: &Record| match &record.fields.iter().find(|entry| entry.sig.as_str() == "PRPS").unwrap().value {
        FieldValue::List(rows) => rows.iter().map(|row| match row {
            FieldValue::Struct(members) => match (&members[0].1, &members[1].1) {
                (FieldValue::FormKey(actor_value), FieldValue::Float(value)) => (actor_value.local, *value),
                _ => panic!("PRPS row"),
            },
            _ => panic!("PRPS row"),
        }).collect::<Vec<_>>(),
        _ => panic!("PRPS"),
    };
    let mut npcs = records.iter().filter(|record| record.sig.as_str() == "NPC_").map(|npc| {
        assert_eq!(form(npc, "RNAM"), Some(race.form_key.local));
        assert_eq!(form(npc, "ATKR"), Some(race.form_key.local));
        (npc.form_key.local, form(npc, "WNAM").unwrap(), properties(npc), float(npc, "NAM6"))
    }).collect::<Vec<_>>();
    npcs.sort_by_key(|npc| npc.0);
    assert_eq!(npcs, vec![
        (0xD01, 0xD02, vec![(0x2D4, 400.0), (0x2DF, 125.0)], None),
        (0xE01, 0xE02, vec![(0x2D4, 600.0), (0x2DF, 187.0)], Some(1.25)),
        (0xF01, 0xF02, vec![(0x2D4, 300.0), (0x2DF, 40.0)], Some(0.8)),
    ]);
    let shared_weapon = records.iter().find(|record| Some(record.form_key.local) == form(race, "UNWP")).unwrap();
    let FieldValue::Struct(weapon_data) = &shared_weapon.fields.iter().find(|entry| entry.sig.as_str() == "DNAM").unwrap().value else { panic!("DNAM") };
    assert_eq!(weapon_data.iter().find(|(name, _)| interner.resolve(*name) == Some("damage_base")).unwrap().1, FieldValue::Bytes([0, 0].into_iter().collect()));
    for skin in records.iter().filter(|record| matches!(record.sig.as_str(), "ARMA" | "ARMO")) {
        assert_eq!(form(skin, "RNAM"), Some(race.form_key.local), "{} points at the family race", skin.sig.as_str());
    }

    let plugin = recipes[0].projection.base.target_plugin.clone();
    let handle = plugin_handle_new_native(&plugin, Some("fo4")).unwrap();
    plugin_handle_add_master_native(handle, "Fallout4.esm", None).unwrap();
    let mut mapper = MapperState::new(std::iter::empty(), MapperOptions { output_plugin_name: plugin.clone(), ..Default::default() });
    {
        let mut session = open_session(handle, None).unwrap();
        let prepared = prepare_creature_record_families_batch(&mut session, &mut mapper, families, &schema, &interner).unwrap();
        let receipt = prepared.commit();
        assert_eq!(receipt.families.iter().map(|family| family.races.len()).sum::<usize>(), 1);
        assert_eq!(receipt.mapping_count, 3);
    }
    plugin_handle_close_native(handle);
}

/// FO4 stores an attack's hit effect on the attack, and creatures of one family share the RACE that holds the attacks.
#[test]
fn creatures_of_one_family_apply_only_their_own_hit_effect() {
    use conv_legacy_model::record::{FieldValue, Record};
    let recipes = [(0x01CF9A, 0xD00, Some(0xA01)), (0x01CF9B, 0xE00, Some(0xA02)), (0x01CF9C, 0xF00, None)].map(|(local, base, spell)| {
        let mut recipe = legacy_family_member("fnv", "FalloutNV.esm", local, base, 400.0, 1.0, 125);
        let plugin = recipe.projection.base.target_plugin.clone();
        recipe.projection.attacks[0].target_data.contact_spell = spell.map(|local| CreatureTargetRecordReference::new("SPEL", TargetFormKey::new(local, &plugin)));
        recipe.batch_intent.required_target_records = projection_dependencies(&recipe.projection);
        bind_recipe(recipe)
    });
    let interner = StringInterner::new();
    let mut families = recipes.iter().map(|recipe| recipe.rebuild_record_family_batch(&interner).unwrap()).collect::<Vec<_>>();
    let skeleton = format!("Actors\\FnvFo3Creature_{}\\Creatures\\Radscorpion\\skeleton.nif", &blake3::hash(b"fnv").to_hex()[..16]);
    for race in families.iter_mut().flat_map(|family| family.closures[0].closure.records.iter_mut()).filter(|record| record.sig.as_str() == "RACE") {
        for entry in race.fields.iter_mut().filter(|entry| entry.sig.as_str() == "ANAM") {
            entry.value = FieldValue::String(interner.intern(&skeleton));
        }
    }
    let attacks = |record: &Record| record.fields.iter().filter(|entry| entry.sig.as_str() == "ATKD").map(|entry| {
        let FieldValue::Struct(members) = &entry.value else { panic!("ATKD") };
        members.iter().find(|(name, _)| interner.resolve(*name) == Some("attack_spell")).unwrap().1.clone()
    }).collect::<Vec<_>>();
    let no_spell = attacks(families[2].closures[0].closure.records.iter().find(|record| record.sig.as_str() == "RACE").unwrap());

    let mut families = merge_creature_record_family_batches(families).unwrap();
    consolidate_legacy_creature_races(&mut families, &interner);

    let records = families.iter().flat_map(|family| &family.closures).flat_map(|closure| &closure.closure.records).collect::<Vec<_>>();
    let races = records.iter().filter(|record| record.sig.as_str() == "RACE").collect::<Vec<_>>();
    assert_eq!(races.len(), 1);
    assert_eq!(attacks(races[0]), no_spell, "the shared RACE gives no creature an effect");
    let mut npcs = records.iter().filter(|record| record.sig.as_str() == "NPC_").map(|npc| {
        let spells = attacks(npc).iter().map(|spell| match spell { FieldValue::FormKey(key) => key.local, other => panic!("{other:?}") }).collect::<Vec<_>>();
        let order = npc.fields.iter().map(|entry| entry.sig.as_str().to_string()).filter(|sig| matches!(sig.as_str(), "ATKR" | "ATKD" | "ATKE" | "PRPS")).collect::<Vec<_>>().join(" ");
        (npc.form_key.local, spells, order)
    }).collect::<Vec<_>>();
    npcs.sort();
    assert_eq!(npcs, [
        (0xD01, vec![0xA01], "ATKR ATKD ATKE PRPS".to_string()),
        (0xE01, vec![0xA02], "ATKR ATKD ATKE PRPS".to_string()),
        (0xF01, vec![], "ATKR PRPS".to_string()),
    ]);

    let schema = AuthoringSchema::for_game("fo4").unwrap();
    let plugin = recipes[0].projection.base.target_plugin.clone();
    let handle = plugin_handle_new_native(&plugin, Some("fo4")).unwrap();
    plugin_handle_add_master_native(handle, "Fallout4.esm", None).unwrap();
    for local in [0xA01, 0xA02] {
        let spell = Record::new(conv_legacy_model::ids::SigCode::from_str("SPEL").unwrap(), conv_legacy_model::ids::FormKey { local, plugin: interner.intern(&plugin) });
        crate::target_write::add_record_native(handle, spell, &schema, &interner).unwrap();
    }
    let mut mapper = MapperState::new(std::iter::empty(), MapperOptions { output_plugin_name: plugin.clone(), ..Default::default() });
    {
        let mut session = open_session(handle, None).unwrap();
        prepare_creature_record_families_batch(&mut session, &mut mapper, families, &schema, &interner).unwrap().commit();
    }
    for (npc, spells) in [(0xD01, vec![0xA01_u32]), (0xE01, vec![0xA02]), (0xF01, vec![])] {
        let rows = esp_authoring_core::plugin_runtime::plugin_handle_read_raw_subrecords_no_py(handle, &format!("{plugin}:{npc:06X}"), "ATKD").unwrap();
        assert_eq!(rows.iter().map(|row| u32::from_le_bytes(row[8..12].try_into().unwrap()) & 0x00FF_FFFF).collect::<Vec<_>>(), spells);
    }
    plugin_handle_close_native(handle);
}

/// FNV/FO3 natural attacks key their WEAP by value: one family zeroing the shared record must not change another's unarmed damage.
#[test]
fn creatures_of_two_families_share_one_unarmed_weapon_and_keep_their_damage() {
    use conv_legacy_model::record::FieldValue;
    let deathclaw = legacy_family_member("fnv", "FalloutNV.esm", 0x01CF9A, 0xD00, 400.0, 1.0, 125);
    let mut dog = legacy_family_member("fnv", "FalloutNV.esm", 0x01CF9B, 0xE00, 600.0, 1.0, 125);
    let (weapon, editor_id) = (deathclaw.projection.base.form_keys.unarmed_weapon.clone(), deathclaw.projection.base.editor_ids.unarmed_weapon.clone());
    dog.projection.base.form_keys.unarmed_weapon = weapon.clone();
    dog.projection.base.editor_ids.unarmed_weapon = editor_id.clone();
    dog.key_plan.base.unarmed_weapon = weapon.clone();
    dog.key_plan.melee_attacks[0].form_key = weapon.clone();
    if let CreatureAttackRecordProjection::MeleeUnarmed { weapon_form_key, weapon_editor_id, .. } = &mut dog.projection.attacks[0].projection {
        *weapon_form_key = weapon.clone();
        *weapon_editor_id = editor_id;
    }
    let dog = bind_recipe(dog);
    let interner = StringInterner::new();
    let mut families = [(&deathclaw, "Deathclaw"), (&dog, "Dog")].map(|(recipe, folder)| {
        let mut family = recipe.rebuild_record_family_batch(&interner).unwrap();
        let skeleton = format!("Actors\\FnvFo3Creature_{}\\Creatures\\{folder}\\skeleton.nif", &blake3::hash(b"fnv").to_hex()[..16]);
        for race in family.closures[0].closure.records.iter_mut().filter(|record| record.sig.as_str() == "RACE") {
            for entry in race.fields.iter_mut().filter(|entry| entry.sig.as_str() == "ANAM") {
                entry.value = FieldValue::String(interner.intern(&skeleton));
            }
        }
        family
    }).to_vec();
    assert_eq!(record_count(&families, "WEAP"), 2, "each closure emits the weapon its attack names");
    families = merge_creature_record_family_batches(families).unwrap();
    consolidate_legacy_creature_races(&mut families, &interner);

    let records = families.iter().flat_map(|family| &family.closures).flat_map(|closure| &closure.closure.records).collect::<Vec<_>>();
    let field = |record: &conv_legacy_model::record::Record, sig: &str| record.fields.iter().find(|entry| entry.sig.as_str() == sig).map(|entry| entry.value.clone());
    assert_eq!(records.iter().filter(|record| record.sig.as_str() == "WEAP").map(|record| record.form_key.local).collect::<Vec<_>>(), [weapon.local]);
    let races = records.iter().filter(|record| record.sig.as_str() == "RACE").collect::<Vec<_>>();
    assert_eq!(races.len(), 2);
    for race in races {
        assert!(matches!(field(race, "UNWP"), Some(FieldValue::FormKey(key)) if key.local == weapon.local), "both families keep the shared primary weapon");
    }
    let unarmed_damage = |npc: &conv_legacy_model::record::Record| match field(npc, "PRPS") {
        Some(FieldValue::List(rows)) => rows.iter().find_map(|row| match row {
            FieldValue::Struct(members) => match (&members[0].1, &members[1].1) {
                (FieldValue::FormKey(actor_value), FieldValue::Float(value)) if actor_value.local == 0x2DF => Some(*value),
                _ => None,
            },
            _ => None,
        }),
        _ => None,
    };
    let mut npcs = records.iter().filter(|record| record.sig.as_str() == "NPC_").map(|npc| (npc.form_key.local, unarmed_damage(npc))).collect::<Vec<_>>();
    npcs.sort_by_key(|npc| npc.0);
    assert_eq!(npcs, [(0xD01, Some(125.0)), (0xE01, Some(125.0))]);

    let schema = AuthoringSchema::for_game("fo4").unwrap();
    let plugin = deathclaw.projection.base.target_plugin.clone();
    let handle = plugin_handle_new_native(&plugin, Some("fo4")).unwrap();
    plugin_handle_add_master_native(handle, "Fallout4.esm", None).unwrap();
    let mut mapper = MapperState::new(std::iter::empty(), MapperOptions { output_plugin_name: plugin.clone(), ..Default::default() });
    {
        let mut session = open_session(handle, None).unwrap();
        prepare_creature_record_families_batch(&mut session, &mut mapper, families, &schema, &interner).unwrap();
    }
    plugin_handle_close_native(handle);
}
