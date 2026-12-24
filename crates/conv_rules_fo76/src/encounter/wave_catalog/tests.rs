use conv_codecs::vmad::Object;

use super::*;

const SOURCE: u32 = 0;
const SCORCHED_A: u32 = 0x31B1FF;
const SCORCHED_B: u32 = 0x08E624;
const FERAL_GHOUL: u32 = 0x075337;
const LIBERATOR: u32 = 0x9000A0;
const UNEMITTED_SPAWN: u32 = 0x9000FF;

fn key(local: u32) -> FormKey {
    FormKey { plugin: SOURCE, local }
}

fn source_plugin() -> Plugin {
    let mut bytes = b"TES4".to_vec();
    bytes.extend_from_slice(&18u32.to_le_bytes());
    bytes.extend_from_slice(&[0; 16]);
    bytes.extend_from_slice(b"HEDR");
    bytes.extend_from_slice(&12u16.to_le_bytes());
    bytes.extend_from_slice(&[0; 12]);
    Plugin::from_bytes("SeventySix.esm", bytes).unwrap()
}

fn with_source(test: impl FnOnce(&Source<'_>)) {
    let plugin = source_plugin();
    test(&Source { plugin: &plugin, id: SOURCE, master_ids: Vec::new() });
}

fn object(local: u32) -> Value {
    Value::Object(Object { form_id: local, alias: -1, unused: 0 })
}

fn script(name: &str, properties: Vec<Property>) -> Script {
    vmad::script(name, properties)
}

fn vmad_of(scripts: Vec<Script>) -> Vmad {
    Vmad { game: conv_codecs::Game::Fo76, version: 6, object_format: 2, scripts, tail: conv_codecs::vmad::Tail::None }
}

#[test]
fn variants_stay_dense_when_a_wave_record_loses_every_spawn() {
    let row = |wave_index, source_variant, spawn_slot, spawn| SourceRow { wave_index, keyword: None, source_variant, spawn_slot, spawn: key(spawn) };
    let rows = [row(0, 0, 0, UNEMITTED_SPAWN), row(0, 1, 2, SCORCHED_A), row(1, 0, 0, SCORCHED_B)];
    let (mapped, dropped) = map_catalog_rows(&rows, |spawn| (spawn.local != UNEMITTED_SPAWN).then_some(spawn));
    assert_eq!(dropped, 1);
    assert_eq!(
        mapped,
        vec![
            CatalogRow { wave_index: 0, keyword: None, variant: 0, spawn_slot: 2, form: key(SCORCHED_A) },
            CatalogRow { wave_index: 1, keyword: None, variant: 0, spawn_slot: 0, form: key(SCORCHED_B) },
        ]
    );
}

#[test]
fn keyword_pool_rows_number_variants_per_keyword_and_drop_unemitted_keywords() {
    let mut index = WaveIndex::default();
    index.insert(key(0x529DF0), &[key(0x0067D1)], vec![WaveEntry { spawn_slot: 0, spawn: key(SCORCHED_A) }]);
    index.insert(
        key(0x5307EF),
        &[key(0x0067D1)],
        vec![WaveEntry { spawn_slot: 0, spawn: key(SCORCHED_B) }, WaveEntry { spawn_slot: 1, spawn: key(SCORCHED_A) }],
    );
    index.insert(key(0x4F60B0), &[key(0x0581DD)], vec![WaveEntry { spawn_slot: 0, spawn: key(FERAL_GHOUL) }]);
    index.insert(key(0x9000B0), &[key(0x9000B1)], vec![WaveEntry { spawn_slot: 0, spawn: key(LIBERATOR) }]);
    index.sort_keyword_matches();

    let pool = [key(0x0581DD), key(0x0067D1), key(0x0581DD), key(0x9000B1), key(0x9000C0)];
    let rows = resolve_keyword_pool_rows(&pool, &index);
    assert_eq!(rows.len(), 5, "duplicates and keywords without a WAVE add nothing");
    assert!(rows.iter().all(|row| row.wave_index == KEYWORD_POOL_WAVE_INDEX));

    let (mapped, dropped) = map_catalog_rows(&rows, |form| (form.local != 0x9000B1).then_some(form));
    assert_eq!(dropped, 1, "an unemitted keyword drops its rows");
    let pool_row = |keyword, variant, spawn_slot, form| CatalogRow {
        wave_index: KEYWORD_POOL_WAVE_INDEX,
        keyword: Some(key(keyword)),
        variant,
        spawn_slot,
        form: key(form),
    };
    assert_eq!(
        mapped,
        vec![
            pool_row(0x0581DD, 0, 0, FERAL_GHOUL),
            pool_row(0x0067D1, 0, 0, SCORCHED_A),
            pool_row(0x0067D1, 1, 0, SCORCHED_B),
            pool_row(0x0067D1, 1, 1, SCORCHED_A),
        ]
    );
}

#[test]
fn roaming_scripts_choose_their_keyword_pool() {
    with_source(|source| {
        let boss = vmad_of(vec![
            script("defaultquestencounterwavescript", Vec::new()),
            script(
                "GQ_WanderingBossScript",
                vec![vmad::property(
                    "LocEncKeywords",
                    Value::ObjectArray(vec![Object { form_id: 0x0581DD, alias: -1, unused: 0 }, Object { form_id: 0x0067D1, alias: -1, unused: 0 }]),
                )],
            ),
        ]);
        assert_eq!(keyword_pool(&boss, source), KeywordPool::Keywords(vec![key(0x0581DD), key(0x0067D1)]));
        for name in ["GQ_HordeQuestScript", "gq_swarmscript"] {
            assert_eq!(keyword_pool(&vmad_of(vec![script(name, Vec::new())]), source), KeywordPool::MainAxis, "{name}");
        }
        let trigger = vmad_of(vec![script("defaulttriggerencounterwavequestscript", Vec::new())]);
        assert_eq!(keyword_pool(&trigger, source), KeywordPool::TriggerVolumes);
        let other = vmad_of(vec![script("defaultquestencounterwavescript", Vec::new())]);
        assert_eq!(keyword_pool(&other, source), KeywordPool::None);
    });
}

#[test]
fn encounter_wave_selectors_follow_the_default_script() {
    with_source(|source| {
        let member = |name: &str, value| Member { name: name.as_bytes().to_vec(), flags: 1, value };
        let waves = Value::StructArray(vec![
            vec![member("EncounterTypeKeyword", object(0x0067D1)), member("StoredEncounterWave", object(0x529DF0))],
            vec![member("encountertypekeyword", object(0x0581DD))],
            vec![member("IDString", Value::String(b"x".to_vec()))],
        ]);
        let parent = script("EncounterWaveParentScript", vec![vmad::property("EncounterWaves", Value::IntArray(vec![1]))]);
        let default = script(SOURCE_SCRIPT_NAME, vec![vmad::property("encounterwaves", waves)]);
        let selectors = encounter_wave_selectors(&vmad_of(vec![parent.clone(), default]), source).unwrap();
        assert_eq!(selectors, [WaveSelector::Stored(key(0x529DF0)), WaveSelector::Keyword(key(0x0581DD)), WaveSelector::Unresolved]);
        assert_eq!(encounter_wave_selectors(&vmad_of(vec![parent]), source).unwrap(), [WaveSelector::Unresolved]);
        let scalar = script(SOURCE_SCRIPT_NAME, vec![vmad::property("EncounterWaves", Value::Int(1))]);
        assert_eq!(encounter_wave_selectors(&vmad_of(vec![scalar]), source), None);
    });
}
