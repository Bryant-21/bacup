use std::path::{Path, PathBuf};
use std::rc::Rc;

use serde_json::{Value, json};
use tempfile::TempDir;

use super::*;
use crate::catalog_io::catalog_path;
use crate::forms::FakeForms;

const FORM: &str = "SeventySix.esm:000801";

fn schemas() -> Rc<Schemas> {
    thread_local! {
        static SCHEMAS: Rc<Schemas> = Rc::new(Schemas::load(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../resource/catalog_schemas")).unwrap());
    }
    SCHEMAS.with(Rc::clone)
}

fn write_plugin(path: &Path, masters: &[&str]) -> PathBuf {
    let sub = |tag: &[u8], data: &[u8]| [tag, &(data.len() as u16).to_le_bytes(), data].concat();
    let mut payload = sub(b"HEDR", &[1.0f32.to_le_bytes().as_slice(), &0u32.to_le_bytes(), &0x800u32.to_le_bytes()].concat());
    for master in masters {
        payload.extend(sub(b"MAST", &[master.as_bytes(), &[0]].concat()));
        payload.extend(sub(b"DATA", &[0; 8]));
    }
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let header = [&(payload.len() as u32).to_le_bytes()[..], &[0; 12], &131u16.to_le_bytes(), &0u16.to_le_bytes()].concat();
    std::fs::write(path, [b"TES4".as_slice(), &header, &payload].concat()).unwrap();
    path.to_path_buf()
}

fn write_catalog(directory: &Path, feature: &str, plugin: &str, doc: Value) -> PathBuf {
    let path = directory.join(catalog_path(feature, plugin));
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, doc.to_string()).unwrap();
    path
}

fn pet(actor: &str, species: &str) -> Value {
    json!({"actor": actor, "home": "Fallout4.esm:000100", "species": species})
}

struct World {
    root: TempDir,
    data: PathBuf,
    mod_dir: PathBuf,
    plugin: PathBuf,
}

fn world() -> World {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    write_plugin(&data.join("Base.esm"), &[]);
    write_plugin(&data.join("Mid.esm"), &["Base.esm"]);
    let mod_dir = root.path().join("mod");
    let plugin = write_plugin(&mod_dir.join("My.esp"), &["Base.esm", "Mid.esm"]);
    World { root, data, mod_dir, plugin }
}

impl World {
    fn open(&self, forms: Option<Box<dyn crate::forms::FormSource>>) -> CatalogSession {
        CatalogSession::open(&self.plugin, Some(&self.data), None, &[], forms, schemas()).unwrap()
    }
}

fn statuses(document: &FeatureDocument, section: &str) -> Vec<(String, &'static str)> {
    document.rows(section).unwrap().into_iter().map(|r| (r.key, r.status.as_str())).collect()
}

fn keys(document: &FeatureDocument, section: &str) -> Vec<String> {
    document.rows(section).unwrap().into_iter().map(|r| r.key).collect()
}

fn doc(value: Value) -> Map {
    value.as_object().unwrap().clone()
}

type Map = serde_json::Map<String, Value>;

#[test]
fn masters_come_from_the_header_in_order_and_missing_ones_are_listed() {
    let w = world();
    let session = CatalogSession::open(&w.plugin, None, None, &[], None, schemas()).unwrap();
    assert_eq!(session.masters.iter().map(|m| m.name.as_str()).collect::<Vec<_>>(), ["Base.esm", "Mid.esm"]);
    assert_eq!(session.missing_masters(), ["Base.esm", "Mid.esm"]);
    let session = w.open(None);
    assert!(session.missing_masters().is_empty());
    assert_eq!(session.masters[0].path.as_deref(), Some(w.data.join("Base.esm").as_path()));
}

#[test]
fn master_search_order_first_hit_wins_case_insensitive() {
    let w = world();
    let in_plugin_folder = write_plugin(&w.mod_dir.join("base.ESM"), &[]);
    let bacup = w.root.path().join("bacup");
    write_plugin(&bacup.join("Base.esm"), &[]);
    let open = || CatalogSession::open(&w.plugin, Some(&w.data), Some(&bacup), &[], None, schemas()).unwrap();
    let found = open().masters[0].path.clone().unwrap();
    assert_eq!(found.to_string_lossy().to_lowercase(), in_plugin_folder.to_string_lossy().to_lowercase());
    std::fs::remove_file(&in_plugin_folder).unwrap();
    assert_eq!(open().masters[0].path, Some(w.data.join("Base.esm")));
    std::fs::remove_file(w.data.join("Base.esm")).unwrap();
    assert_eq!(open().masters[0].path, Some(bacup.join("Base.esm")));
}

#[test]
fn extra_master_dirs_are_searched_last() {
    let w = world();
    let extra = w.root.path().join("extra");
    write_plugin(&extra.join("Base.esm"), &[]);
    std::fs::remove_file(w.data.join("Base.esm")).unwrap();
    let session = CatalogSession::open(&w.plugin, Some(&w.data), None, std::slice::from_ref(&extra), None, schemas()).unwrap();
    assert_eq!(session.masters[0].path, Some(extra.join("Base.esm")));
}

#[test]
fn a_file_without_a_tes4_header_is_not_a_plugin() {
    let w = world();
    let bogus = w.root.path().join("bogus.esp");
    std::fs::write(&bogus, b"not a plugin at all, just text").unwrap();
    assert!(matches!(CatalogSession::open(&bogus, None, None, &[], None, schemas()), Err(ModelError::NotAPlugin(_))));
}

#[test]
fn add_master_folder_resolves_missing_masters_and_layers() {
    let w = world();
    let extra = w.root.path().join("extra");
    write_plugin(&extra.join("Base.esm"), &[]);
    write_plugin(&extra.join("Mid.esm"), &["Base.esm"]);
    write_catalog(&extra, "Pets", "Base.esm", json!({"version": 1, "pets": [pet("Base.esm:000801", "dog")]}));
    let mut session = CatalogSession::open(&w.plugin, None, None, &[], None, schemas()).unwrap();
    assert!(keys(session.feature("Pets").unwrap(), "pets").is_empty());
    session.add_master_folder(&extra);
    assert!(session.missing_masters().is_empty());
    assert_eq!(keys(session.loaded("Pets").unwrap(), "pets"), ["Base.esm:000801"]);
}

#[test]
fn layers_merge_in_header_order_with_provenance() {
    let w = world();
    write_catalog(
        &w.data,
        "Pets",
        "Base.esm",
        json!({"version": 1, "pets": [pet("Base.esm:000801", "dog"), pet("Base.esm:000802", "dog")], "settings": {"xp_per_second": 1.0, "xp_thresholds": [1, 2]}}),
    );
    write_catalog(
        &w.data,
        "Pets",
        "Mid.esm",
        json!({"version": 1, "pets": [pet("Base.esm:000801", "cat"), pet("Mid.esm:000803", "dog"), {"actor": "Base.esm:000802", "remove": true}], "settings": {"xp_per_second": 2.0}}),
    );
    let mut session = w.open(None);
    let document = session.feature("Pets").unwrap();
    let rows = document.rows("pets").unwrap();
    assert_eq!(rows.iter().map(|r| r.key.as_str()).collect::<Vec<_>>(), ["Base.esm:000801", "Mid.esm:000803"]);
    assert_eq!(rows[0].entry["species"], "cat");
    assert_eq!((rows[0].source.as_str(), rows[0].status), ("Mid.esm", Status::Inherited));
    let settings: Vec<_> = document.settings().into_iter().map(|s| (s.name, s.value, s.source, s.yours)).collect();
    let of = |name: &str| settings.iter().find(|s| s.0 == name).map(|s| (s.1.clone(), s.2.clone(), s.3)).unwrap();
    assert_eq!(of("xp_per_second"), (json!(2.0), "Mid.esm".into(), false));
    assert_eq!(of("xp_thresholds"), (json!([1, 2]), "Base.esm".into(), false));
    assert_eq!(of("progression"), (Value::Null, String::new(), false));
}

#[test]
fn unknown_version_skips_the_layer_with_a_non_blocking_problem() {
    let w = world();
    write_catalog(&w.data, "Pets", "Base.esm", json!({"version": 99, "pets": [pet("Base.esm:000801", "dog")]}));
    write_catalog(&w.data, "Pets", "Mid.esm", json!({"version": 1, "pets": [pet("Mid.esm:000803", "dog")]}));
    let mut session = w.open(None);
    let document = session.feature("Pets").unwrap();
    assert_eq!(keys(document, "pets"), ["Mid.esm:000803"]);
    let problems = document.validate(None);
    assert!(problems.len() == 1 && !problems[0].blocking && problems[0].message.contains("99"), "{problems:?}");
}

#[test]
fn a_utf8_bom_is_accepted_and_a_non_object_is_a_problem() {
    let w = world();
    let bom = write_catalog(&w.data, "Pets", "Base.esm", json!({"version": 1, "pets": [pet("Base.esm:000801", "dog")]}));
    std::fs::write(&bom, [b"\xEF\xBB\xBF".as_slice(), &std::fs::read(&bom).unwrap()].concat()).unwrap();
    write_catalog(&w.data, "Pets", "Mid.esm", json!([1, 2]));
    let mut session = w.open(None);
    let document = session.feature("Pets").unwrap();
    assert_eq!(keys(document, "pets"), ["Base.esm:000801"]);
    let problems = document.validate(None);
    assert!(problems.len() == 1 && !problems[0].blocking && problems[0].message.contains("not a JSON object"), "{problems:?}");
}

#[test]
fn identity_ignores_formkey_case_and_leading_zeros_but_keeps_original_strings() {
    let w = world();
    write_catalog(&w.data, "Pets", "Base.esm", json!({"version": 1, "pets": [pet("SeventySix.esm:00ABCD", "dog")]}));
    let mut session = w.open(None);
    let document = session.feature("Pets").unwrap();
    assert_eq!(document.rows("pets").unwrap()[0].key, "SeventySix.esm:00ABCD");
    document.set_entry("pets", pet("seventysix.esm:abcd", "cat"), None).unwrap();
    let rows = document.rows("pets").unwrap();
    assert_eq!(statuses(document, "pets"), [("SeventySix.esm:00ABCD".to_owned(), "overridden")]);
    assert_eq!(rows[0].entry["actor"], "seventysix.esm:abcd");
    assert_eq!(rows[0].inherited.as_ref().unwrap()["species"], "dog");
}

#[test]
fn override_remove_revert_and_added_status() {
    let w = world();
    write_catalog(&w.data, "Pets", "Base.esm", json!({"version": 1, "pets": [pet("Base.esm:000801", "dog"), pet("Base.esm:000802", "dog")]}));
    let mut session = w.open(None);
    let document = session.feature("Pets").unwrap();
    assert!(!document.dirty() && document.edit_count() == 0);
    assert_eq!(document.set_entry("pets", pet("Base.esm:000801", "cat"), None).unwrap(), "Base.esm:000801");
    document.remove("pets", "Base.esm:000802").unwrap();
    let added = document.set_entry("pets", pet("My.esp:000800", "dog"), None).unwrap();
    let status: std::collections::BTreeMap<_, _> = statuses(document, "pets").into_iter().collect();
    assert_eq!(
        status,
        [("Base.esm:000801".to_owned(), "overridden"), ("Base.esm:000802".to_owned(), "removed"), ("My.esp:000800".to_owned(), "added")].into_iter().collect()
    );
    let rows = document.rows("pets").unwrap();
    let removed = rows.iter().find(|r| r.status == Status::Removed).unwrap();
    assert!(Some(&removed.entry) == removed.inherited.as_ref() && removed.source == "My.esp");
    assert_eq!(document.section_keys("pets").unwrap(), ["Base.esm:000801", "My.esp:000800"]);
    assert!(document.dirty() && document.edit_count() == 3);
    document.revert("pets", "Base.esm:000801").unwrap();
    document.revert("pets", "Base.esm:000802").unwrap();
    document.remove("pets", &added).unwrap();
    assert_eq!(statuses(document, "pets").iter().map(|s| s.1).collect::<Vec<_>>(), ["inherited", "inherited"]);
    assert!(!document.dirty() && document.edit_count() == 0);
    assert!(matches!(document.remove("pets", "Nothing.esm:000001"), Err(ModelError::NoEntry { .. })));
}

#[test]
fn x_order_keeps_first_appearance_and_unordered_sections_sort() {
    let w = world();
    let entry = |field: &str, key: &str| json!({field: key});
    let order = |feature: &str, section: &str, field: &str| {
        let items: Vec<Value> = ["Base.esm:000803", "Base.esm:000801"].iter().map(|k| entry(field, k)).collect();
        write_catalog(&w.data, feature, "Base.esm", json!({"version": 1, section: items}));
        let mut session = w.open(None);
        keys(session.feature(feature).unwrap(), section)
    };
    assert_eq!(order("Pets", "pets", "actor"), ["Base.esm:000803", "Base.esm:000801"]);
    assert_eq!(order("FoodSpoilage", "foods", "form"), ["Base.esm:000801", "Base.esm:000803"]);
}

#[test]
fn map_sections_and_remove_marker() {
    let w = world();
    write_catalog(&w.data, "LegendaryPerks", "Base.esm", json!({"version": 1, "bindings": {"B21_A": FORM, "B21_B": FORM}}));
    let mut session = w.open(None);
    let document = session.feature("LegendaryPerks").unwrap();
    assert_eq!(document.section_kind("bindings").unwrap(), SectionKind::Map);
    document.set_entry("bindings", json!("SeventySix.esm:000802"), Some("B21_A")).unwrap();
    document.remove("bindings", "B21_B").unwrap();
    assert_eq!(
        document.author_document(),
        doc(json!({"version": 1, "bindings": {"B21_A": "SeventySix.esm:000802", "B21_B": {"remove": true}}}))
    );
    assert!(matches!(document.set_entry("bindings", json!(FORM), None), Err(ModelError::MapKeyRequired(_))));
}

#[test]
fn settings_override_revert_and_minimal_document() {
    let w = world();
    write_catalog(&w.data, "Pets", "Base.esm", json!({"version": 1, "settings": {"xp_per_second": 1.0}}));
    let mut session = w.open(None);
    let document = session.feature("Pets").unwrap();
    assert_eq!(document.author_document(), doc(json!({"version": 1})));
    document.set_setting("xp_per_second", json!(5.0));
    let setting = document.settings().into_iter().find(|s| s.name == "xp_per_second").unwrap();
    assert_eq!((setting.value, setting.source.as_str(), setting.yours), (json!(5.0), "My.esp", true));
    assert_eq!(document.author_document(), doc(json!({"version": 1, "settings": {"xp_per_second": 5.0}})));
    assert!(document.dirty() && document.edit_count() == 1);
    document.revert_setting("xp_per_second");
    assert!(!document.dirty());
}

#[test]
fn nested_edits_do_not_alias() {
    let w = world();
    write_catalog(&w.data, "Pets", "Base.esm", json!({"version": 1, "pets": [pet("Base.esm:000801", "dog")]}));
    let mut session = w.open(None);
    let document = session.feature("Pets").unwrap();
    let mut value = pet("Base.esm:000801", "cat");
    document.set_entry("pets", value.clone(), None).unwrap();
    value["species"] = json!("dog");
    assert_eq!(document.author_document(), doc(json!({"version": 1, "pets": [pet("Base.esm:000801", "cat")]})));
}

#[test]
fn opaque_sections_are_read_only_rows() {
    let w = world();
    write_catalog(&w.data, "LeveledLists", "Base.esm", json!({"version": 1, "ess": {"a": 1, "b": 2}}));
    write_catalog(&w.data, "LeveledLists", "Mid.esm", json!({"version": 1, "ess": {"c": 3}}));
    let mut session = w.open(None);
    let document = session.feature("LeveledLists").unwrap();
    assert_eq!(document.section_kind("ess").unwrap(), SectionKind::Opaque);
    let rows: Vec<_> = document.rows("ess").unwrap().into_iter().map(|r| (r.key, r.entry, r.source)).collect();
    assert_eq!(rows, [("c".to_owned(), json!(3), "Mid.esm".to_owned())]);
    assert!(matches!(document.set_entry("ess", json!({"x": 1}), Some("x")), Err(ModelError::ReadOnly(_))));
    assert!(matches!(document.remove("ess", "c"), Err(ModelError::ReadOnly(_))));
}

#[test]
fn validate_reports_schema_errors_unresolved_forms_and_duplicates() {
    let w = world();
    write_catalog(&w.mod_dir, "Pets", "My.esp", json!({"version": 1, "pets": [pet("My.esp:000800", "dog"), pet("my.esp:800", "dog")]}));
    let known = ["Fallout4.esm:000100", "My.esp:000800", "my.esp:800"];
    let mut session = w.open(Some(Box::new(FakeForms::new(known))));
    let validate = |session: &mut CatalogSession| session.validate("Pets").unwrap();
    assert_eq!(validate(&mut session).iter().map(|p| p.message.as_str()).collect::<Vec<_>>(), ["duplicate key"]);
    session.feature("Pets").unwrap().set_entry("pets", pet("My.esp:000800", "dog"), None).unwrap();
    assert!(validate(&mut session).is_empty());

    let dragon = json!({"actor": "My.esp:000800", "home": "Fallout4.esm:000100", "species": "dragon"});
    let document = session.feature("Pets").unwrap();
    document.set_entry("pets", dragon, None).unwrap();
    let problems = document.validate(None);
    assert!(problems.len() == 1 && problems[0].section.as_deref() == Some("pets"), "{problems:?}");
    assert_eq!(problems[0].key.as_deref(), Some("My.esp:000800"));
    assert!(problems[0].message.contains("dragon"));

    document.set_entry("pets", pet("My.esp:000800", "dog"), None).unwrap();
    document.set_entry("pets", json!({"actor": "My.esp:000802", "home": "Gone.esm:000001", "species": "dog"}), None).unwrap();
    let problems = validate(&mut session);
    let pairs: Vec<_> = problems.iter().map(|p| (p.key.as_deref().unwrap(), p.message.as_str())).collect();
    assert_eq!(
        pairs,
        [("My.esp:000802", "FormKey My.esp:000802 does not resolve"), ("My.esp:000802", "FormKey Gone.esm:000001 does not resolve")]
    );
    assert!(!problems.iter().any(|p| p.blocking));
}

#[test]
fn validate_checks_settings_and_ignores_remove_markers() {
    let w = world();
    write_catalog(&w.data, "Pets", "Base.esm", json!({"version": 1, "pets": [pet("Base.esm:000801", "dog")]}));
    let mut session = w.open(Some(Box::new(FakeForms::new(Vec::<String>::new()))));
    session.feature("Pets").unwrap().remove("pets", "Base.esm:000801").unwrap();
    assert!(session.validate("Pets").unwrap().is_empty());
    let document = session.feature("Pets").unwrap();
    document.set_setting("xp_per_second", json!("fast"));
    assert!(document.validate(None).iter().any(|p| p.section.as_deref() == Some("settings")));
}

#[test]
fn save_writes_only_the_author_layer_and_round_trips() {
    let w = world();
    write_catalog(
        &w.data,
        "Pets",
        "Base.esm",
        json!({"version": 1, "pets": [pet("Base.esm:000801", "dog"), pet("Base.esm:000802", "dog")], "settings": {"xp_per_second": 1.0}}),
    );
    let mut session = w.open(None);
    let document = session.feature("Pets").unwrap();
    document.set_entry("pets", pet("Base.esm:000801", "cat"), None).unwrap();
    document.remove("pets", "Base.esm:000802").unwrap();
    document.set_entry("pets", pet("My.esp:000800", "dog"), None).unwrap();
    document.set_setting("xp_per_second", json!(3.0));
    assert_eq!(session.dirty_features(), ["Pets"]);
    let path = session.save("Pets").unwrap();
    assert_eq!(path, w.mod_dir.join(catalog_path("Pets", "My.esp")));
    assert!(!session.loaded("Pets").unwrap().dirty() && session.dirty_features().is_empty());
    let written: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(written["pets"][1], json!({"actor": "Base.esm:000802", "remove": true}));
    assert_eq!(written.as_object().unwrap().keys().collect::<Vec<_>>(), ["version", "settings", "pets"]);
    assert!(std::fs::read_dir(path.parent().unwrap()).unwrap().all(|e| e.unwrap().path().extension().is_none_or(|x| x != "tmp")));

    let mut again = w.open(None);
    let document = again.feature("Pets").unwrap();
    assert!(!document.dirty() && document.edit_count() == 4);
    assert_eq!(
        statuses(document, "pets"),
        [("Base.esm:000801".to_owned(), "overridden"), ("Base.esm:000802".to_owned(), "removed"), ("My.esp:000800".to_owned(), "added")]
    );
}

#[test]
fn save_preserves_unknown_fields_and_extra_sections() {
    let w = world();
    let own = json!({"version": 1, "future": {"a": 1}, "pets": [{"actor": "My.esp:000800", "home": "Fallout4.esm:000100", "species": "dog", "extra_field": [1, 2]}]});
    write_catalog(&w.mod_dir, "Pets", "My.esp", own);
    let mut session = w.open(None);
    session.feature("Pets").unwrap().set_setting("xp_per_second", json!(1.0));
    let path = session.save("Pets").unwrap();
    let written: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    assert_eq!(written["future"], json!({"a": 1}));
    assert_eq!(written["pets"][0]["extra_field"], json!([1, 2]));
}

#[test]
fn save_refuses_a_problem() {
    let w = world();
    let mut session = w.open(None);
    session.feature("Pets").unwrap().set_entry("pets", json!({"actor": "My.esp:000800", "home": "Fallout4.esm:000100", "species": "dragon"}), None).unwrap();
    let error = session.save("Pets").unwrap_err();
    assert!(!error.problems.is_empty() && error.message.starts_with("Pets: 1 problem(s), first: "), "{error}");
    assert!(!w.mod_dir.join(catalog_path("Pets", "My.esp")).exists());
}

#[test]
fn save_refuses_a_plugin_that_is_its_own_master() {
    let w = world();
    let same_name = write_plugin(&w.data.join("Mid.esm"), &["Base.esm", "Mid.esm"]);
    let mut session = CatalogSession::open(&same_name, Some(&w.data), None, &[], None, schemas()).unwrap();
    session.feature("Pets").unwrap().set_entry("pets", pet("Mid.esm:000800", "dog"), None).unwrap();
    assert!(session.save("Pets").unwrap_err().message.contains("masters"));
}

#[test]
fn save_refuses_a_masters_catalog() {
    let w = world();
    write_plugin(&w.mod_dir.join("Base.esm"), &[]);
    let master_catalog = write_catalog(&w.mod_dir, "Pets", "Base.esm", json!({"version": 1}));
    let mut session = CatalogSession::open(&w.plugin, Some(&w.mod_dir), None, &[], None, schemas()).unwrap();
    let document = session.feature("Pets").unwrap();
    document.author_path = master_catalog;
    document.set_entry("pets", pet("My.esp:000800", "dog"), None).unwrap();
    assert!(session.save("Pets").unwrap_err().message.contains("catalog of master"));
}

#[test]
fn unreadable_author_file_blocks_save() {
    let w = world();
    let path = write_catalog(&w.mod_dir, "Pets", "My.esp", json!({"version": 7}));
    let mut session = w.open(None);
    session.feature("Pets").unwrap().set_entry("pets", pet("My.esp:000800", "dog"), None).unwrap();
    assert!(session.save("Pets").is_err());
    assert_eq!(serde_json::from_str::<Value>(&std::fs::read_to_string(path).unwrap()).unwrap(), json!({"version": 7}));
}
