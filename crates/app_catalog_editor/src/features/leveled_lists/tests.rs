//! The plugin-reading tests run over `FakePlugin`, which serves the raw subrecord bytes real plugins hold.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use serde_json::{Value, json};

use super::*;
use crate::catalog_io::{form_key, parse_form_key};
use crate::forms::FormSource;
use crate::model::{FeatureSource, Layer, Schemas};
use crate::widgets::conditions::new_condition;
use crate::widgets::functions::FUNCTIONS;

fn schemas() -> Rc<Schemas> {
    thread_local! {
        static SCHEMAS: Rc<Schemas> =
            Rc::new(Schemas::load(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../resource/catalog_schemas")).unwrap());
    }
    SCHEMAS.with(Rc::clone)
}

fn document_over(layers: Vec<Layer>) -> FeatureDocument {
    let source = FeatureSource {
        plugin: "Mod.esp".into(),
        author_path: PathBuf::from("Mod_LeveledLists.json"),
        layers,
        layer_problems: Vec::new(),
        author_doc: None,
        author_problems: Vec::new(),
    };
    FeatureDocument::new(FEATURE, schemas(), source).unwrap()
}

fn layer(plugin: &str, doc: Value) -> Layer {
    Layer { plugin: plugin.into(), path: PathBuf::new(), doc: doc.as_object().unwrap().clone() }
}

fn plugin_list(entries: Vec<PluginEntry>) -> PluginList {
    PluginList {
        target: "MyMod.esp:000800".into(),
        editor_id: "MyMod_LL_Loot".into(),
        signature: "LVLI".into(),
        flags: 0x01,
        entries,
        ..PluginList::default()
    }
}

fn example_row() -> Value {
    let mut row = list_from_plugin(&plugin_list(vec![
        PluginEntry::new("Fallout4.esm:023736", 1, 1, 0),
        PluginEntry::new("MyMod.esp:000820", 1, 1, 0),
    ]));
    let mut condition = new_condition(448);
    condition["run_on"] = json!("target");
    condition["params"] = json!([{"source": "MyMod.esp:000810", "form": "MyMod.esp:000810"}, null]);
    row["entries"][1]["conditions"].as_array_mut().unwrap().push(condition);
    row
}

fn example_document() -> Value {
    json!({"version": 1, "settings": {"source_plugin": "MyMod.esp"}, "lists": [example_row()]})
}

fn plain(key: &str) -> String {
    key.to_owned()
}

fn reasons(mutate: impl FnOnce(&mut Value, &mut Value)) -> Vec<String> {
    let mut document = example_document();
    let mut row = document["lists"][0].clone();
    mutate(&mut document, &mut row);
    fallback_reasons(&row, &document, None, &plain)
}

fn set_condition(field: &'static str, value: Value) -> impl FnOnce(&mut Value, &mut Value) {
    move |_, row| row["entries"][1]["conditions"][0][field] = value
}

#[test]
fn keys_are_plugin_then_one_to_eight_hex_digits() {
    assert_eq!(form_key("Fallout4.esm", 0x023736), "Fallout4.esm:023736");
    assert_eq!(parse_form_key("MyMod.esp:00a8F0"), Some(("mymod.esp".to_owned(), 0xA8F0)));
    assert_eq!(parse_form_key("MyMod.esp:A8F0"), Some(("mymod.esp".to_owned(), 0xA8F0)));
    assert_eq!(parse_form_key("MyMod.esp:123456789"), None);
    assert_eq!(parse_form_key("023736:Fallout4.esm"), None);
}

fn tales_dir() -> Option<PathBuf> {
    let configured = std::env::var_os("MK_TALES_DIR").map(PathBuf::from);
    configured.or_else(|| std::env::var_os("MK_REPO_ROOT").map(|root| PathBuf::from(root).join("mods/B21_TalesFromAppalachia"))).filter(|p| p.is_dir())
}

/// Python compares `1 == 1.0`; serde_json does not.
fn numbers_as_floats(value: Value) -> Value {
    match value {
        Value::Number(n) => json!(n.as_f64().unwrap()),
        Value::Array(items) => Value::Array(items.into_iter().map(numbers_as_floats).collect()),
        Value::Object(map) => Value::Object(map.into_iter().map(|(k, v)| (k, numbers_as_floats(v))).collect()),
        other => other,
    }
}

#[test]
fn the_tool_writes_the_example_the_tales_docs_and_tests_use() {
    let Some(path) = tales_dir().map(|t| t.join("docs/LEVELED_LISTS.md")).filter(|p| p.is_file()) else {
        eprintln!("Tales tree not present; skipping");
        return;
    };
    let doc = std::fs::read_to_string(path).unwrap().replace("\r\n", "\n");
    let section = doc.split("## Catalogs from other mods").nth(1).unwrap();
    let block = section.split("```json\n").nth(1).unwrap().split("```").next().unwrap();
    assert_eq!(numbers_as_floats(example_document()), numbers_as_floats(serde_json::from_str(block).unwrap()));
    let document = example_document();
    assert!(fallback_reasons(&document["lists"][0], &document, None, &plain).is_empty());
}

#[test]
fn the_function_table_is_exactly_what_tales_answers() {
    let Some(path) = tales_dir().map(|t| t.join("src/Fo76Conditions.h")).filter(|p| p.is_file()) else {
        eprintln!("Tales tree not present; skipping");
        return;
    };
    let source = std::fs::read_to_string(path).unwrap();
    let body = source.split("inline FunctionRule ClassifyFunction").nth(1).unwrap().split("\n}\n").next().unwrap();
    let mut tales: Vec<i64> =
        body.split("case ").skip(1).filter_map(|rest| rest.split(':').next()?.trim().parse().ok()).collect();
    tales.sort_unstable();
    tales.dedup();
    let mut ours: Vec<i64> = FUNCTIONS.iter().map(|f| f.id).collect();
    ours.sort_unstable();
    assert_eq!(ours, tales);
}

#[test]
fn a_plugin_entry_keeps_owner_rank_global_and_health() {
    let mut first = PluginEntry::new("A.esp:000801", 5, 2, 10);
    first.owner = "A.esp:000950".into();
    first.owner_is_faction = true;
    first.owner_data = 2;
    first.health = Some(0.5);
    let mut second = PluginEntry::new("A.esp:000802", 1, 1, 0);
    second.owner = "A.esp:000951".into();
    second.owner_global = "A.esp:000952".into();
    second.health = Some(1.0);
    let row = list_from_plugin(&PluginList {
        target: "A.esp:000800".into(),
        editor_id: "L".into(),
        signature: "LVLN".into(),
        flags: 0x07 | 0x80,
        chance_none: 25,
        max_count: 3,
        chance_global: "A.esp:000900".into(),
        entries: vec![first, second],
    });
    assert_eq!(row["flags"], 0x07);
    assert_eq!(row["chance_none"], json!({"value": 25, "global": "A.esp:000900"}));
    assert_eq!(row["max_count"], json!({"value": 3}));
    assert_eq!(row["entries"][0]["extra"], json!({"health": 0.5, "owner": "A.esp:000950", "rank": 2}));
    assert_eq!(row["entries"][1]["extra"], json!({"health": 1.0, "owner": "A.esp:000951", "global": "A.esp:000952"}));
}

#[test]
fn entry_differences_name_what_moved() {
    let document = example_document();
    let mut plugin =
        plugin_list(vec![PluginEntry::new("Fallout4.esm:023736", 1, 1, 0), PluginEntry::new("MyMod.esp:000821", 1, 2, 0)]);
    assert_eq!(
        entry_differences(&document["lists"][0], &plugin),
        ["entry 2: form MyMod.esp:000820 vs MyMod.esp:000821, count 1 vs 2"]
    );
    plugin.entries.pop();
    assert_eq!(entry_differences(&document["lists"][0], &plugin), ["2 catalog entries, 1 in the plugin"]);
}

#[test]
fn fallback_reasons_follow_tales_rules() {
    assert_eq!(
        reasons(set_condition("function", json!(105))),
        ["item 2 (MyMod.esp:000820), check 1 (function 105): Tales doesn't answer this function"]
    );
    assert!(reasons(set_condition("op", json!("=~")))[0].starts_with("item 2 (MyMod.esp:000820), check 1 (HasPerk, 448): operator"));
    assert_eq!(
        reasons(set_condition("run_on", json!("linked_ref"))),
        ["item 2 (MyMod.esp:000820), check 1 (HasPerk, 448): run on 'linked_ref' is not supported"]
    );
    assert_eq!(reasons(|_, row| row["flags"] = json!(0x400)), ["unknown flags 0x400"]);
    assert!(reasons(|_, row| row["flags"] = json!(0x10 | 0x20 | 0x100 | 0x200)).is_empty());
    assert_eq!(
        reasons(|_, row| row["entries"][0]["level"]["curve"] = json!("MyMod.esp:curve")),
        ["item 1 (Fallout4.esm:023736), level: curve MyMod.esp:curve is not in the file"]
    );
    assert_eq!(
        reasons(|_, row| {
            row["entries"][1]["conditions"][0]["run_on"] = json!("active_players");
            row["quest"] = json!("MyMod.esp:000990");
        }),
        ["item 2 (MyMod.esp:000820), check 1 (HasPerk, 448): a player-set run-on with a list quest is not supported"]
    );
    // An empty form parameter is answered as FO76's handler does.
    assert!(
        reasons(|_, row| {
            row["entries"][1]["conditions"][0]["function"] = json!(74);
            row["entries"][1]["conditions"][0]["params"] = json!([null, null]);
        })
        .is_empty()
    );
}

#[test]
fn condition_forms_resolve_and_cycles_fall_back() {
    let use_form = |source: &'static str, forms_key: &'static str| {
        move |document: &mut Value, row: &mut Value| {
            document["condition_forms"] = json!({ forms_key: [new_condition(77)] });
            let mut check = new_condition(875);
            check["params"] = json!([{"source": source}, null]);
            row["conditions"] = json!([check]);
        }
    };
    assert!(reasons(use_form("MyMod.esp:F00001", "MyMod.esp:F00001")).is_empty());
    assert!(reasons(use_form("MyMod.esp:F00001", "mymod.esp:00f00001")).is_empty());
    assert_eq!(
        reasons(|_, row| {
            let mut check = new_condition(875);
            check["params"] = json!([{"source": "MyMod.esp:F00009"}, null]);
            row["conditions"] = json!([check]);
        }),
        ["the list, check 1 (IsTrueForConditionForm, 875): its parameters don't fit what Tales needs"]
    );
    assert_eq!(
        reasons(|document, row| {
            let mut looped = new_condition(875);
            looped["params"] = json!([{"source": "MyMod.esp:F00001"}, null]);
            document["condition_forms"] = json!({"MyMod.esp:F00001": [looped.clone()]});
            row["conditions"] = json!([looped]);
        }),
        ["the list, check 1 (IsTrueForConditionForm, 875), condition form MyMod.esp:F00001, check 1 \
          (IsTrueForConditionForm, 875): condition form MyMod.esp:F00001 refers back to itself"]
    );
}

#[test]
fn missing_forms_are_reported_by_role() {
    let document = example_document();
    let mut row = document["lists"][0].clone();
    row["chance_none"]["global"] = json!("MyMod.esp:000900");
    let mut present: HashMap<&str, &str> = HashMap::from([
        ("MyMod.esp:000800", "LVLI"),
        ("Fallout4.esm:023736", "ALCH"),
        ("MyMod.esp:000820", "MISC"),
        ("MyMod.esp:000810", "PERK"),
        ("MyMod.esp:000900", "MISC"),
    ]);
    let check = |present: &HashMap<&str, &str>| {
        let loaded = |key: &str, role: &str| present.get(key).is_some_and(|signature| role_accepts(role, signature));
        fallback_reasons(&row, &document, Some(&loaded), &plain)
    };
    assert!(check(&present).is_empty());
    present.remove("MyMod.esp:000820");
    present.insert("MyMod.esp:000800", "MISC");
    assert_eq!(
        check(&present),
        [
            "form MyMod.esp:000800 not loaded or not a list",
            "item 2 (MyMod.esp:000820): form MyMod.esp:000820 not loaded or not a entry"
        ]
    );
}

#[test]
fn every_builder_check_makes_a_condition_tales_rolls_and_reads_back() {
    for template in templates::TEMPLATES {
        assert!(crate::widgets::functions::by_id(template.function).is_some(), "{}", template.id);
        for who in template.who {
            let mut condition = templates::build(template, Some(who));
            if *who == "reference" {
                condition["reference"] = json!("MyMod.esp:000830");
            }
            if template.picks_form() {
                templates::set_form(&mut condition, "MyMod.esp:000840");
            }
            assert_eq!(templates::matching(&condition).map(|t| t.id), Some(template.id), "{} {who}", template.id);
            let document = example_document();
            let mut row = document["lists"][0].clone();
            row["conditions"] = json!([condition.clone()]);
            assert!(fallback_reasons(&row, &document, None, &plain).is_empty(), "{} {who}", template.id);
            assert!(!templates::sentence(&condition, &|key| format!("Thing [MISC] {key}")).contains("(pick one)"));
        }
    }
}

#[derive(Default)]
struct FakePlugin {
    name: String,
    masters: Vec<String>,
    /// key -> (signature, editor id)
    known: HashMap<String, (String, String)>,
    owned: Vec<(u32, String, String)>,
    subrecords: HashMap<u32, Vec<(String, Vec<u8>)>>,
}

impl FakePlugin {
    fn add(&mut self, key: &str, signature: &str, editor_id: &str) {
        self.known.insert(key.to_owned(), (signature.to_owned(), editor_id.to_owned()));
    }
}

impl PluginRecords for FakePlugin {
    fn plugin_name(&self) -> String {
        self.name.clone()
    }
    fn key(&self, form_id: u32) -> String {
        let plugin = self.masters.get((form_id >> 24) as usize).unwrap_or(&self.name);
        format!("{plugin}:{:06X}", form_id & 0xFF_FFFF)
    }
    fn signature_of(&self, key: &str) -> Option<String> {
        self.known.get(key).map(|(signature, _)| signature.clone())
    }
    fn records(&self, signature: &str) -> Vec<(u32, String)> {
        self.owned.iter().filter(|(_, sig, _)| sig == signature).map(|(id, _, edid)| (*id, edid.clone())).collect()
    }
    fn subrecords(&self, form_id: u32) -> Vec<(String, Vec<u8>)> {
        self.subrecords.get(&form_id).cloned().unwrap_or_default()
    }
}

impl FormSource for FakePlugin {
    fn search(&self, text: &str, signatures: &[&str], limit: usize) -> Vec<(String, String)> {
        let mut found: Vec<_> = self
            .known
            .iter()
            .filter(|(_, (sig, edid))| (signatures.is_empty() || signatures.contains(&sig.as_str())) && edid.contains(text))
            .map(|(key, (sig, edid))| (key.clone(), format!("{edid} [{sig}] {key}")))
            .collect();
        found.sort();
        found.truncate(limit);
        found
    }
    fn describe(&self, key: &str) -> Option<String> {
        self.known.get(key).map(|(sig, edid)| format!("{edid} [{sig}] {key}"))
    }
    fn resolves(&self, key: &str) -> bool {
        self.known.contains_key(key)
    }
    fn plugin_records(&self) -> Option<&dyn PluginRecords> {
        Some(self)
    }
}

fn lvlo(level: u16, form: u32, count: u16, chance: u8) -> Vec<u8> {
    [level.to_le_bytes().as_slice(), &[0, 0], &form.to_le_bytes(), &count.to_le_bytes(), &[chance, 0]].concat()
}

fn coed(owner: u32, data: u32, health: f32) -> Vec<u8> {
    [owner.to_le_bytes().as_slice(), &data.to_le_bytes(), &health.to_le_bytes()].concat()
}

fn base_and_mod() -> FakePlugin {
    let mut plugin = FakePlugin { name: "Mod.esp".into(), masters: vec!["Base.esm".into()], ..FakePlugin::default() };
    plugin.add("Base.esm:000800", "MISC", "B21_Item");
    plugin.add("Base.esm:000801", "FACT", "B21_Faction");
    plugin.add("Base.esm:000802", "GLOB", "B21_Chance");
    plugin.add("Mod.esp:000900", "LVLI", "B21_LL");
    plugin.add("Mod.esp:000901", "MISC", "B21_Own");
    plugin.owned.push((0x0100_0900, "LVLI".into(), "B21_LL".into()));
    let sub = |sig: &str, bytes: Vec<u8>| (sig.to_owned(), bytes);
    plugin.subrecords.insert(
        0x0100_0900,
        vec![
            sub("EDID", b"B21_LL\0".to_vec()),
            sub("LVLD", vec![30]),
            sub("LVLM", vec![2]),
            sub("LVLF", vec![0x05]),
            sub("LVLG", 0x0000_0802u32.to_le_bytes().to_vec()),
            sub("LLCT", vec![2]),
            sub("LVLO", lvlo(4, 0x0000_0800, 3, 15)),
            sub("COED", coed(0x0000_0801, 2, 0.75)),
            sub("LVLO", lvlo(1, 0x0100_0901, 1, 0)),
        ],
    );
    plugin
}

#[test]
fn the_reader_turns_lvli_records_into_keys_values_and_extras() {
    let plugin = base_and_mod();
    let lists = read_plugin_lists(&plugin);
    assert_eq!(lists.len(), 1);
    let row = &lists[0];
    assert_eq!((row.target.as_str(), row.editor_id.as_str(), row.signature.as_str()), ("Mod.esp:000900", "B21_LL", "LVLI"));
    assert_eq!((row.chance_none, row.max_count, row.flags, row.chance_global.as_str()), (30, 2, 0x05, "Base.esm:000802"));
    let (first, second) = (&row.entries[0], &row.entries[1]);
    assert_eq!((first.form.as_str(), first.level, first.count, first.chance_none), ("Base.esm:000800", 4, 3, 15));
    assert_eq!(
        (first.owner.as_str(), first.owner_is_faction, first.owner_data, first.health),
        ("Base.esm:000801", true, 2, Some(0.75))
    );
    assert_eq!((second.form.as_str(), second.owner.as_str()), ("Mod.esp:000901", ""));
    assert!(forms_loaded(&plugin, "Base.esm:000802", "value_global"));
    assert!(forms_loaded(&plugin, "Mod.esp:000900", "list"));
    assert!(!forms_loaded(&plugin, "Base.esm:000800", "list"));
    assert!(!forms_loaded(&plugin, "Base.esm:000999", "entry"));
    assert_eq!(plugin.describe("Base.esm:000800").as_deref(), Some("B21_Item [MISC] Base.esm:000800"));
    assert!(plugin.search("Faction", &["FACT"], 10).contains(&("Base.esm:000801".into(), "B21_Faction [FACT] Base.esm:000801".into())));
}

#[test]
fn a_non_faction_owner_reads_its_global_and_a_negative_rank_survives() {
    let mut plugin = base_and_mod();
    let subs = plugin.subrecords.get_mut(&0x0100_0900).unwrap();
    subs.retain(|(sig, _)| sig != "COED");
    subs.push(("COED".into(), coed(0x0100_0901, 0x0000_0802, 1.0)));
    let second = &read_plugin_lists(&plugin)[0].entries[1];
    assert_eq!(
        (second.owner.as_str(), second.owner_is_faction, second.owner_global.as_str()),
        ("Mod.esp:000901", false, "Base.esm:000802")
    );

    let mut plugin = base_and_mod();
    let subs = plugin.subrecords.get_mut(&0x0100_0900).unwrap();
    subs.retain(|(sig, _)| sig != "COED");
    subs.insert(7, ("COED".into(), coed(0x0000_0801, (-2i32) as u32, 0.5)));
    assert_eq!(read_plugin_lists(&plugin)[0].entries[0].owner_data, -2);
}

#[test]
fn a_masters_catalog_shows_its_lists_inherited() {
    let master = layer(
        "Base.esm",
        json!({"version": 1, "lists": [example_row()], "condition_forms": {"Base.esm:F00001": [new_condition(77)]}}),
    );
    let doc = document_over(vec![master]);
    let rows = doc.rows("lists").unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!((rows[0].key.as_str(), rows[0].status, rows[0].source.as_str()), ("MyMod.esp:000800", Status::Inherited, "Base.esm"));
    assert_eq!(merged_view(&doc)["condition_forms"], json!({"Base.esm:F00001": [new_condition(77)]}));
}

#[test]
fn import_from_plugin_adds_the_list_as_the_plugin_rolls_it() {
    let plugin = base_and_mod();
    let ext = LeveledListsExtension::new();
    let mut doc = document_over(Vec::new());
    let target = "Mod.esp:000900";
    let action = &ext.section_actions(&doc, "lists")[0];
    assert_eq!(action.label, "Import from plugin...");
    assert!(doc.rows("lists").unwrap().is_empty() && !doc.dirty());

    assert_eq!(
        ext.import_candidates(&doc, Some(&plugin), "", 200),
        [(target.to_owned(), format!("B21_LL [LVLI] {target}  2 items"))]
    );
    assert_eq!(ext.import_list(&mut doc, Some(&plugin), target), Some(ImportOutcome::Added(target.to_owned())));
    let rows = doc.rows("lists").unwrap();
    assert_eq!((rows[0].key.as_str(), rows[0].status), (target, Status::Added));
    assert_eq!(rows[0].entry, list_from_plugin(&read_plugin_lists(&plugin)[0]));
    assert!(doc.dirty());

    let again = ext.import_list(&mut doc, Some(&plugin), target);
    let Some(ImportOutcome::AlreadyThere { key, message }) = again else { panic!("{again:?}") };
    assert_eq!(key, target);
    assert!(message.contains("already in the catalog"));
    assert_eq!(doc.rows("lists").unwrap().len(), 1);
    assert!(ext.import_candidates(&doc, Some(&plugin), "", 200)[0].1.starts_with("* "));

    let mut edited = rows[0].entry.clone();
    edited["flags"] = json!(edited["flags"].as_i64().unwrap() | 0x40);
    doc.set_entry("lists", edited, None).unwrap();
    assert_ne!(doc.author_document()["lists"][0]["flags"].as_i64().unwrap() & 0x40, 0);
}

#[test]
fn import_rejects_a_key_the_plugin_does_not_define() {
    let plugin = base_and_mod();
    let ext = LeveledListsExtension::new();
    let mut doc = document_over(Vec::new());
    let outcome = ext.import_list(&mut doc, Some(&plugin), "Base.esm:000800");
    let Some(ImportOutcome::NotAList(message)) = outcome else { panic!("{outcome:?}") };
    assert!(message.contains("not a list"));
    assert!(doc.rows("lists").unwrap().is_empty());
    assert_eq!(ext.import_list(&mut doc, Some(&plugin), ""), None);
}

#[test]
fn fallback_reasons_save_as_warnings_not_blockers() {
    let plugin = base_and_mod();
    let ext = LeveledListsExtension::new();
    let mut doc = document_over(Vec::new());
    let mut row = list_from_plugin(&read_plugin_lists(&plugin)[0]);
    row["entries"][0]["conditions"].as_array_mut().unwrap().push(new_condition(105));
    doc.set_entry("lists", row, None).unwrap();
    let problems = ext.problems(&doc, Some(&plugin));
    assert_eq!(problems.len(), 1);
    let problem = &problems[0];
    assert!(!problem.blocking);
    assert_eq!((problem.section.as_deref(), problem.key.as_deref()), (Some("lists"), Some("Mod.esp:000900")));
    assert!(problem.message.contains("Tales doesn't answer this function"));
    assert!(problem.message.starts_with("Tales would roll this list through Fallout 4: "));
}

#[test]
fn inherited_lists_are_not_warned_about() {
    let mut broken = example_row();
    broken["flags"] = json!(0x400);
    let doc = document_over(vec![layer("Base.esm", json!({"version": 1, "lists": [broken]}))]);
    assert_eq!(doc.rows("lists").unwrap()[0].status, Status::Inherited);
    assert!(LeveledListsExtension::new().problems(&doc, None).is_empty());
}

#[test]
fn the_condition_builder_checks_stay_answerable_after_editing_an_item() {
    let mut row = example_row();
    let mut perk = templates::build(templates::by_template_id("perk").unwrap(), None);
    templates::set_form(&mut perk, "Base.esm:000801");
    let level = templates::build(templates::by_template_id("level").unwrap(), None);
    let mut rows = vec![perk, level, templates::build(templates::by_template_id("night").unwrap(), None)];
    templates::set_chain_mode(&mut rows, "any");
    assert_eq!(templates::chain_mode(&rows), "any");
    row["entries"][1]["conditions"] = Value::Array(rows);
    let mut doc = document_over(Vec::new());
    doc.set_entry("lists", row, None).unwrap();
    let rows = doc.rows("lists").unwrap();
    let saved = &doc.author_document()["lists"][0]["entries"][1]["conditions"];
    assert_eq!(saved.as_array().unwrap().len(), 3);
    assert!(fallback_reasons(&rows[0].entry, &merged_view(&doc), None, &plain).is_empty());
}

#[test]
fn restoring_an_item_warns_when_it_would_make_the_list_fall_back() {
    use crate::features::EntryView;

    let mut row = list_from_plugin(&plugin_list(vec![
        PluginEntry::new("Base.esm:000801", 1, 1, 0),
        PluginEntry::new("Base.esm:000802", 1, 1, 0),
        PluginEntry::new("Base.esm:000803", 1, 1, 0),
    ]));
    let mut eighteen = new_condition(18);
    eighteen["run_on"] = json!("subject");
    row["entries"][2]["conditions"] = json!([eighteen]);
    let master_entries = row["entries"].as_array().unwrap().clone();
    let mut doc = document_over(vec![layer("Base.esm", json!({"version": 1, "lists": [row.clone()]}))]);
    let mut mine = row.clone();
    mine["entries"] = Value::Array(master_entries[..2].to_vec());
    doc.set_entry("lists", mine, None).unwrap();
    let rows = doc.rows("lists").unwrap();
    let view = EntryView::new(&doc, "lists", &rows[0], None, false, "Base.esm");
    let ext = LeveledListsExtension::new();
    let entries = rows[0].entry["entries"].as_array().unwrap().clone();
    let warning = ext.restore_warning(&view, &master_entries, &entries, 2);
    assert!(warning.starts_with("Restoring this item would hand the whole list to Fallout 4's roll"), "{warning}");
    assert_eq!(ext.restore_warning(&view, &master_entries, &entries, 1), "");
}

#[test]
fn the_banner_names_the_item_and_check_and_the_badge_turns_red() {
    use crate::features::EntryView;

    let mut row = example_row();
    let mut eighteen = new_condition(18);
    eighteen["run_on"] = json!("subject");
    row["entries"][1]["conditions"] = json!([eighteen]);
    let mut doc = document_over(Vec::new());
    doc.set_entry("lists", row, None).unwrap();
    let rows = doc.rows("lists").unwrap();
    let view = EntryView::new(&doc, "lists", &rows[0], None, false, "");
    let ext = LeveledListsExtension::new();
    let problems = ext.entry_problems(&view).unwrap();
    assert_eq!(problems.len(), 1);
    assert!(problems[0].whole && (problems[0].item, problems[0].check) == (Some(1), Some(0)));
    assert!(problems[0].message.contains("item 2 (MyMod.esp:000820), check 1 (function 18)"), "{}", problems[0].message);
    assert_eq!(ext.status_badge(&view).unwrap().role, "error");
}
