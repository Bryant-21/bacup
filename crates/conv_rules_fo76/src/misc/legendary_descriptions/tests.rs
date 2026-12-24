use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use conv_core::plugin::Sub;
use conv_core::world::FormKey;

use super::*;

fn rec(sig: &Sig, id: u32, subs: Vec<Sub>) -> Rec {
    Rec { sig: *sig, form_id: id, flags: 0, version_control: 0, form_version: 131, version2: 0, subs }
}

fn sub(sig: &Sig, data: &[u8]) -> Sub {
    Sub { sig: *sig, data: data.to_vec() }
}

fn word(value: u32) -> [u8; 4] {
    value.to_le_bytes()
}

fn property(property: u16, value_type: u8, value1: u32, value2: u32) -> Property {
    Property { value_type, unused1: [0; 3], function_type: 2, unused2: [0; 3], property, unused3: [0; 2], value1, value2, step: 0 }
}

fn omod(properties: Vec<Property>) -> Rec {
    let data = OmodData {
        unknown_bool1: 0,
        unknown_bool2: 0,
        target: OmodTarget::FormType(u32::from_le_bytes(*b"WEAP")),
        max_rank: 0,
        level_tier_scaled_offset: 0,
        attach_point: 0,
        attach_parent_slots: Vec::new(),
        items: Vec::new(),
        includes: Vec::new(),
        properties,
    };
    rec(b"OMOD", 0x900, vec![sub(b"DATA", &data.encode())])
}

fn globals() -> FxHashMap<String, f64> {
    FxHashMap::from_iter([("Quarter".to_string(), 0.25)])
}

fn english(text: &str) -> Localized {
    vec![text.to_string(); LANGUAGES.len()]
}

fn seconds() -> Localized {
    english(" seconds")
}

fn one(text: &str, values: &Magnitudes) -> Option<String> {
    resolve(&english(text), values, &globals(), &seconds()).map(|line| line[ENGLISH].clone())
}

#[test]
fn tokens_resolve_from_magnitudes_globals_durations_and_values() {
    let values = Magnitudes { magnitude: Some(25.0), duration: Some(10.0), value: Some(3.0), ..Magnitudes::default() };
    assert_eq!(one("Deals <+MAG>% for <DUR> seconds", &values).unwrap(), "Deals +25% for 10 seconds");
    assert_eq!(one("Lasts <DUR>.", &values).unwrap(), "Lasts 10 seconds.");
    assert_eq!(one("<GLOBAL.*100=Quarter>% of <VALUE>", &values).unwrap(), "25% of 3");
    assert_eq!(one("Up to <MAG.MAX>", &values).unwrap(), "Up to 25", "a fixed magnitude is its own maximum");
    assert_eq!(one("<MAG> <EFFECT_AV.NAME>", &Magnitudes::default()), None, "a token without a value leaves the line unresolved");
    assert_eq!(one("<GLOBAL=Missing>", &values), None);
}

#[test]
fn live_magnitudes_keep_their_maximum_only() {
    let live = Magnitudes { dynamic: true, maximum: Some(40.0), ..Magnitudes::default() };
    assert_eq!(one("Deals <+MAG.MAX>% more damage. Currently <+MAG>%.", &live).unwrap(), "Deals +40% more damage");
    assert_eq!(one("Up to <+MAG.MAX>% (currently <MAG>%)", &live).unwrap(), "Up to +40%");
    assert_eq!(one("Gain <MAG>% armor", &live).unwrap(), "Gain 40% armor");
    assert_eq!(one("Gain <MAG>% armor", &Magnitudes { dynamic: true, ..Magnitudes::default() }).unwrap(), "Gain armor");
}

#[test]
fn a_language_that_cannot_resolve_falls_back_to_english() {
    let mut text = english("Deals <MAG> damage");
    text[2] = "Verursacht <GLOBAL=Missing> Schaden".into();
    let line = resolve(&text, &Magnitudes { magnitude: Some(5.0), ..Magnitudes::default() }, &globals(), &seconds()).unwrap();
    assert_eq!(line[2], "Deals 5 damage");
    assert_eq!(line[ENGLISH], "Deals 5 damage");
}

const ENCH: u32 = 0x10;
const MGEF: u32 = 0x11;
const PERK: u32 = 0x12;
const AVIF: u32 = 0x13;

fn source_plugin() -> Plugin {
    let records = [
        rec(b"MGEF", MGEF, vec![sub(b"EDID", b"Effect\0"), sub(b"DNAM", &word(1)), sub(b"DATA", &[0; 16])]),
        rec(b"ENCH", ENCH, vec![sub(b"EFID", &word(MGEF)), sub(b"EFIT", &[word(0), 7.0f32.to_le_bytes(), word(0), word(0)].concat())]),
        rec(b"PERK", PERK, vec![sub(b"DESC", &word(2))]),
        rec(b"AVIF", AVIF, vec![sub(b"FULL", &word(3)), sub(b"DESC", &word(0)), sub(b"AVFL", &word(AVIF_PERCENTAGE))]),
    ];
    Plugin::from_records("SeventySix.esm", &[], &records).unwrap()
}

fn tables() -> StringTables {
    let rows = |de: bool| {
        vec![(1, if de { "Trifft für <MAG> Schaden" } else { "Hits for <MAG> damage" }.to_string()), (2, "Perk text".to_string()), (3, "Agility".to_string())]
    };
    StringTables::new("en", [("en".to_string(), rows(false)), ("de".to_string(), rows(true))], [])
}

#[test]
fn the_first_source_that_yields_text_wins() {
    let (source, strings) = (source_plugin(), tables());
    let data = Fo76Data::new(&source, &strings, Path::new("unused"));
    let enchantment = property(65, VALUE_FORM, ENCH, 0);
    let perk = property(116, 0, PERK, 0);
    let actor_value = property(94, VALUE_FORM_FLOAT, AVIF, 2.0f32.to_bits());
    let describe = |properties: Vec<Property>| data.describe(&omod(properties)).map(|(text, from)| (text[ENGLISH].clone(), text[2].clone(), from));

    let all = describe(vec![actor_value, perk, enchantment]).unwrap();
    assert_eq!(all, ("Hits for 7 damage".into(), "Trifft für 7 Schaden".into(), "enchantment"));
    let without_enchantment = describe(vec![actor_value, perk]).unwrap();
    assert_eq!((without_enchantment.0.as_str(), without_enchantment.2), ("Perk text", "perk"));
    let without_perk = describe(vec![actor_value]).unwrap();
    assert_eq!((without_perk.0.as_str(), without_perk.2), ("+2% Agility", "actor_value"));
    assert_eq!(describe(vec![]), None);
}

#[test]
fn every_source_writes_a_line_in_each_language() {
    let records = [
        rec(b"MGEF", MGEF, vec![sub(b"EDID", b"Effect\0"), sub(b"DNAM", &word(1)), sub(b"DATA", &[0; 16])]),
        rec(b"ENCH", ENCH, vec![sub(b"EFID", &word(MGEF)), sub(b"EFIT", &[word(0), 7.0f32.to_le_bytes(), word(0), word(0)].concat())]),
        rec(b"PERK", PERK, vec![sub(b"DESC", &word(2))]),
        rec(b"AVIF", AVIF, vec![sub(b"FULL", &word(3)), sub(b"DESC", &word(0)), sub(b"AVFL", &word(AVIF_PERCENTAGE))]),
        rec(b"GMST", 0x03_4D00, vec![sub(b"EDID", b"sPropModNameWeapfDamageBonusMultiplier\0"), sub(b"DATA", &word(4))]),
    ];
    let source = Plugin::from_records("SeventySix.esm", &[], &records).unwrap();
    let rows = |code: &str| {
        vec![(1, format!("{code} hits for <MAG> damage")), (2, format!("{code} perk")), (3, format!("{code} agility")), (4, format!("{code} damage"))]
    };
    let strings = StringTables::new("en", LANGUAGES.iter().map(|(_, code)| (code.to_string(), rows(code))), []);
    let data = Fo76Data::new(&source, &strings, Path::new("unused"));
    let (enchantment, perk) = (property(65, VALUE_FORM, ENCH, 0), property(116, 0, PERK, 0));
    let actor_value = property(94, VALUE_FORM_FLOAT, AVIF, 2.0f32.to_bits());
    let damage = property(106, VALUE_FLOAT, 0.75f32.to_bits(), 0);

    let expect = |properties: Vec<Property>, from: &str, line: &dyn Fn(&str) -> String| {
        let (text, source) = data.describe(&omod(properties)).unwrap();
        assert_eq!(source, from);
        assert_eq!(text.len(), LANGUAGES.len());
        for ((_, code), got) in LANGUAGES.iter().zip(&text) {
            assert_eq!(got, &line(code), "{from} {code}");
        }
    };
    expect(vec![actor_value, perk, enchantment], "enchantment", &|code| format!("{code} hits for 7 damage"));
    expect(vec![actor_value, perk], "perk", &|code| format!("{code} perk"));
    expect(vec![actor_value], "actor_value", &|code| format!("+2% {code} agility"));
    expect(vec![damage], "property", &|code| format!("+75% {code} damage"));
}

fn strings_file(rows: &[(u32, &str)]) -> Vec<u8> {
    let (mut directory, mut data) = (Vec::new(), Vec::new());
    for (id, text) in rows {
        directory.extend_from_slice(&[word(*id), word(data.len() as u32)].concat());
        data.extend_from_slice(text.as_bytes());
        data.push(0);
    }
    [word(rows.len() as u32).as_slice(), &word(data.len() as u32), &directory, &data].concat()
}

/// The regen converts a copy of `SeventySix.esm` with no string tables beside it; the FO76 tables are the
/// extraction's loose `Strings/`.
#[test]
fn labels_come_from_the_extraction_when_the_source_is_a_bare_snapshot() {
    const TWO_SHOT: u32 = 0x4F_6D76;
    let dir = tempfile::tempdir().unwrap();
    let (snapshot, extracted) = (dir.path().join("source_plugins").join("SeventySix"), dir.path().join("extracted"));
    std::fs::create_dir_all(&snapshot).unwrap();
    std::fs::create_dir_all(extracted.join("Strings")).unwrap();
    let projectiles = property(51, 0, 1, 0);
    let damage = property(106, VALUE_FLOAT, 0.75f32.to_bits(), 0);
    let legendary = Rec { form_id: TWO_SHOT, flags: LEGENDARY_MOD, ..omod(vec![projectiles, damage]) };
    let records = [
        rec(b"GMST", 0x03_4D00, vec![sub(b"EDID", b"sPropModNameWeapcNumProjectiles\0"), sub(b"DATA", &word(0x6101_7726))]),
        rec(b"GMST", 0x03_4D01, vec![sub(b"EDID", b"sPropModNameWeapfDamageBonusMultiplier\0"), sub(b"DATA", &word(0x6101_7728))]),
        legendary,
    ];
    let source = Plugin::from_records("SeventySix.esm", &[], &records).unwrap();
    std::fs::write(snapshot.join("SeventySix.esm"), source.bytes()).unwrap();
    for (code, rows) in [("en", [(0x6101_7726, "Pellets"), (0x6101_7728, "Power")]), ("de", [(0x6101_7726, "Kugeln"), (0x6101_7728, "Kraft")])] {
        std::fs::write(extracted.join("Strings").join(format!("seventysix_{code}.strings")), strings_file(&rows)).unwrap();
    }

    let mut target = Plugin::from_records("SeventySix.esm", &[], &[rec(b"OMOD", TWO_SHOT, Vec::new())]).unwrap().bytes().to_vec();
    target[8] |= 0x80;
    let mut world = World::new(Plugin::from_bytes("SeventySix.esm", target).unwrap(), Vec::new(), Some(Arc::new(Plugin::open(&snapshot.join("SeventySix.esm")).unwrap())));
    let key = FormKey { plugin: world.intern("SeventySix.esm"), local: TWO_SHOT };
    world.add_mapping(key, key);
    let mut world = world.with_strings(|| Some(StringTables::new("en", [("en".to_string(), Vec::new()), ("de".to_string(), Vec::new())], [])));

    let tally = run(&mut world, &Ctx { source_extracted_dir: Some(extracted), ..Ctx::default() }).unwrap();
    let omod = tally.upserts.first().unwrap_or_else(|| panic!("nothing described: {:?} {:?}", tally.message, tally.warnings));
    let id = u32::from_le_bytes(omod.first(b"DESC").expect("DESC").try_into().unwrap());
    let table = world.strings().unwrap();
    assert_eq!(table.get("en", id), Some("+1 Pellets, +75% Power"));
    assert_eq!(table.get("de", id), Some("+1 Kugeln, +75% Kraft"));
}

#[derive(serde::Deserialize)]
struct Expected {
    source: String,
    text: BTreeMap<String, String>,
}

fn env_path(name: &str) -> Option<PathBuf> {
    std::env::var_os(name).map(PathBuf::from).filter(|p| p.exists())
}

fn expected() -> Option<BTreeMap<String, Expected>> {
    let path = env_path("FO76_LEGENDARY_BASELINE")?;
    Some(serde_json::from_slice(&std::fs::read(path).expect("read FO76_LEGENDARY_BASELINE")).expect("FO76_LEGENDARY_BASELINE JSON"))
}

fn fo76_install() -> Option<(PathBuf, PathBuf)> {
    let esm = env_path("FO76_DIR")?.join("Data").join("SeventySix.esm");
    Some((esm, env_path("FO76_EXTRACTED_DIR")?)).filter(|(esm, _)| esm.exists())
}

fn by_code(text: &Localized) -> BTreeMap<String, String> {
    LANGUAGES.iter().zip(text).map(|((_, code), t)| ((*code).to_string(), t.clone())).collect()
}

/// `FO76_DIR` and `FO76_EXTRACTED_DIR` name the user's install and extraction; `FO76_LEGENDARY_BASELINE` the
/// text recorded for every legendary OMOD with an empty converted description.
#[test]
#[ignore = "needs the FO76 install, its extraction and a recorded baseline (FO76_DIR, FO76_EXTRACTED_DIR, FO76_LEGENDARY_BASELINE)"]
fn every_legendary_description_matches_the_recorded_baseline() {
    let (Some((esm, extracted)), Some(expected)) = (fo76_install(), expected()) else {
        return eprintln!("skipped: FO76_DIR / FO76_EXTRACTED_DIR / FO76_LEGENDARY_BASELINE not set");
    };
    let source = Plugin::open(&esm).unwrap();
    let strings = StringTables::for_master(&esm, None).unwrap();
    let started = Instant::now();
    let data = Fo76Data::new(&source, &strings, &extracted);
    let setup = started.elapsed();
    let (mut matched, mut languages) = (0, 0);
    let started = Instant::now();
    for (id, want) in &expected {
        let raw = u32::from_str_radix(&id, 16).unwrap();
        let (text, from) = data.describe(&source.read(raw).unwrap()).unwrap_or_else(|| panic!("{id}: no description"));
        assert_eq!(from, want.source, "{id}: source");
        let got = by_code(&text);
        assert_eq!(got.keys().collect::<Vec<_>>(), want.text.keys().collect::<Vec<_>>(), "{id}: languages");
        for (code, line) in &want.text {
            assert_eq!(&got[code], line, "{id} {code}");
            languages += 1;
        }
        matched += 1;
    }
    eprintln!("baseline: {matched} OMODs, {languages} language lines identical; setup {setup:?}, describe {:?}", started.elapsed());
    assert_eq!(matched, expected.len());
}

#[test]
#[ignore = "needs the FO76 install, its extraction, the converted master and a recorded baseline (FO76_DIR, FO76_EXTRACTED_DIR, FO76_CONVERTED_ESM, FO76_LEGENDARY_BASELINE)"]
fn the_rule_writes_the_baseline_text_into_the_converted_master() {
    let (Some((esm, extracted)), Some(converted), Some(want)) = (fo76_install(), env_path("FO76_CONVERTED_ESM"), expected()) else {
        return eprintln!("skipped: FO76_DIR / FO76_EXTRACTED_DIR / FO76_CONVERTED_ESM / FO76_LEGENDARY_BASELINE not set");
    };
    let source = Arc::new(Plugin::open(&esm).unwrap());
    let target = Plugin::open(&converted).unwrap();
    let omods: Vec<u32> = target.form_ids(b"OMOD").to_vec();
    let mut world = World::new(target, Vec::new(), Some(source.clone()));
    for raw in &omods {
        let key = FormKey { plugin: world.intern("SeventySix.esm"), local: raw & 0xFF_FFFF };
        world.add_mapping(key, key);
    }
    let strings_of = converted.clone();
    let mut world = world.with_strings(move || StringTables::for_master(&strings_of, None).ok());
    let ctx = Ctx { source_extracted_dir: Some(extracted), ..Ctx::default() };

    let started = Instant::now();
    world.strings().expect("target strings");
    eprintln!("target strings loaded in {:?} (the pipeline has them already)", started.elapsed());
    let started = Instant::now();
    let tally = run(&mut world, &ctx).unwrap();
    let elapsed = started.elapsed();
    eprintln!("rule: {:?} in {elapsed:?}", tally.message);

    let table = world.strings().expect("target strings");
    let mut written: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    for omod in &tally.upserts {
        let id = u32::from_le_bytes(omod.first(b"DESC").expect("DESC").try_into().unwrap());
        let text = LANGUAGES.iter().map(|(_, code)| (code.to_string(), table.get(code, id).unwrap_or_default().to_string())).collect();
        written.insert(format!("{:06X}", omod.form_id & 0xFF_FFFF), text);
    }
    let missing: Vec<_> = want.keys().filter(|k| !written.contains_key(*k)).collect();
    let extra: Vec<_> = written.keys().filter(|k| !want.contains_key(*k)).collect();
    assert!(missing.is_empty() && extra.is_empty(), "missing {missing:?}; extra {extra:?}");
    let mut lines = 0;
    for (id, text) in &written {
        assert_eq!(text, &want[id].text, "{id}");
        lines += text.len();
    }
    eprintln!("baseline: {} OMODs, {lines} language lines identical", written.len());
}
