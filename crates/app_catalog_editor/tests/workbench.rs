use std::path::{Path, PathBuf};
use std::rc::Rc;

use app_catalog_editor::features::EntryView;
use app_catalog_editor::model::{FeatureDocument, FeatureSource, Layer, Row, Schemas, Status};
use app_catalog_editor::schema::load_envelope;
use app_catalog_editor::workbench::{Action, Workbench};
use app_catalog_editor::workbench_logic::{DiffKind, Filter, diff_entry};
use serde_json::{Value, json};

fn schema_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../resource/catalog_schemas")
}

fn pet(actor: &str, species: &str) -> Value {
    json!({"actor": actor, "home": "Base.esm:000100", "species": species})
}

fn world() -> FeatureDocument {
    let schemas = Rc::new(Schemas::load(&schema_dir()).unwrap());
    let base = json!({"version": 1, "pets": [pet("Base.esm:000801", "dog"), pet("Base.esm:000802", "cat"), pet("Base.esm:000803", "bird")]});
    let layers = vec![Layer { plugin: "Base.esm".into(), path: "Base_Pets.json".into(), doc: base.as_object().unwrap().clone() }];
    let source = FeatureSource {
        plugin: "My.esp".into(),
        author_path: "My_Pets.json".into(),
        layers,
        layer_problems: Vec::new(),
        author_doc: None,
        author_problems: Vec::new(),
    };
    FeatureDocument::new("Pets", schemas, source).unwrap()
}

fn row(doc: &FeatureDocument, key: &str) -> Row {
    doc.rows("pets").unwrap().into_iter().find(|r| r.key == key).unwrap_or_else(|| panic!("no row {key}"))
}

fn view<'a>(doc: &'a FeatureDocument, row: &'a Row) -> EntryView<'a> {
    EntryView::new(doc, "pets", row, None, row.status == Status::Removed, &row.origin)
}

const DOG: &str = "Base.esm:000801";

fn change_species(row: &Row, species: &str) -> Value {
    let mut entry = row.entry.clone();
    entry["species"] = json!(species);
    entry
}

#[test]
fn changing_a_masters_entry_asks_first_and_names_the_master() {
    let mut doc = world();
    let mut wb = Workbench::new();
    let found = row(&doc, DOG);
    assert_eq!((found.status, found.origin.as_str()), (Status::Inherited, "Base.esm"));
    let mut actions = Vec::new();
    wb.request_edit(&view(&doc, &found), change_species(&found, "cat"), &mut actions);
    assert!(actions.is_empty());
    let pending = wb.pending.as_ref().unwrap();
    assert!(pending.notice.contains("belongs to Base.esm") && pending.notice.contains("won't reach you"));
    assert_eq!(row(&doc, DOG).status, Status::Inherited);

    wb.cancel_copy();
    assert!(wb.pending.is_none());
    wb.request_edit(&view(&doc, &found), change_species(&found, "cat"), &mut actions);
    wb.confirm_copy(&mut doc);
    let copy = row(&doc, DOG);
    assert_eq!((copy.status, copy.entry["species"].as_str()), (Status::Overridden, Some("cat")));
    assert_eq!(wb.selected_key.as_deref(), Some(DOG));
    assert!(wb.pending.is_none());
}

#[test]
fn edits_to_your_own_entries_apply_without_asking() {
    let mut doc = world();
    let mut wb = Workbench::new();
    let found = row(&doc, DOG);
    wb.override_row(&mut doc, "pets", &found).unwrap();
    let copy = row(&doc, DOG);
    assert_eq!(copy.status, Status::Overridden);
    let mut actions = Vec::new();
    wb.request_edit(&view(&doc, &copy), change_species(&copy, "bird"), &mut actions);
    assert_eq!(actions, vec![Action::Edit(change_species(&copy, "bird"))]);
    wb.run(&mut doc, "pets", &copy, actions);
    assert_eq!(row(&doc, DOG).entry["species"], "bird");
}

#[test]
fn a_removed_entry_cannot_be_edited() {
    let mut doc = world();
    let mut wb = Workbench::new();
    let target = row(&doc, DOG);
    wb.remove_row(&mut doc, "pets", &target).unwrap();
    let gone = row(&doc, DOG);
    assert_eq!(gone.status, Status::Removed);
    let mut actions = Vec::new();
    wb.request_edit(&view(&doc, &gone), change_species(&gone, "cat"), &mut actions);
    assert!(actions.is_empty() && wb.pending.is_none());
}

#[test]
fn undoing_the_only_change_drops_the_copy() {
    let mut doc = world();
    let mut wb = Workbench::new();
    let found = row(&doc, DOG);
    wb.edit_entry(&mut doc, "pets", &found, change_species(&found, "cat")).unwrap();
    let copy = row(&doc, DOG);
    let master = copy.inherited.clone().unwrap();
    let lines: Vec<_> = diff_entry(&master, &copy.entry).into_iter().filter(|l| l.kind != DiffKind::Same).collect();
    assert_eq!(lines.len(), 1);
    wb.undo_line(&mut doc, "pets", &copy, &lines[0]).unwrap();
    assert_eq!(row(&doc, DOG).status, Status::Inherited);
}

#[test]
fn undoing_one_of_two_changes_keeps_the_copy() {
    let mut doc = world();
    let mut wb = Workbench::new();
    let found = row(&doc, DOG);
    let mut entry = change_species(&found, "cat");
    entry["home"] = json!("Base.esm:000999");
    wb.edit_entry(&mut doc, "pets", &found, entry).unwrap();
    let copy = row(&doc, DOG);
    let lines: Vec<_> = diff_entry(copy.inherited.as_ref().unwrap(), &copy.entry).into_iter().filter(|l| l.kind != DiffKind::Same).collect();
    assert_eq!(lines.len(), 2);
    let species = lines.iter().find(|l| l.field == "species").unwrap();
    wb.undo_line(&mut doc, "pets", &copy, species).unwrap();
    let left = row(&doc, DOG);
    assert_eq!((left.status, left.entry["species"].as_str(), left.entry["home"].as_str()), (Status::Overridden, Some("dog"), Some("Base.esm:000999")));
}

#[test]
fn remove_revert_and_delete_follow_the_layer_status() {
    let mut doc = world();
    let mut wb = Workbench::new();
    wb.select_row(DOG);
    let target = row(&doc, DOG);
    wb.remove_row(&mut doc, "pets", &target).unwrap();
    assert_eq!(row(&doc, DOG).status, Status::Removed);
    assert_eq!(wb.selected_key.as_deref(), Some(DOG), "removing a master's entry keeps it selected");
    let target = row(&doc, DOG);
    wb.apply(&mut doc, "pets", &target, Action::Revert);
    assert_eq!(row(&doc, DOG).status, Status::Inherited);

    let key = wb.new_entry(&mut doc, "pets", "", &load_envelope(&schema_dir()).unwrap()).unwrap();
    assert_eq!(wb.selected_key.as_deref(), Some(key.as_str()));
    assert_eq!(row(&doc, &key).status, Status::Added);
    let target = row(&doc, &key);
    wb.apply(&mut doc, "pets", &target, Action::Remove);
    assert!(wb.selected_key.is_none());
    assert!(doc.rows("pets").unwrap().iter().all(|r| r.key != key));
}

#[test]
fn renaming_an_added_entrys_key_moves_the_row_and_the_selection() {
    let mut doc = world();
    let mut wb = Workbench::new();
    let key = wb.new_entry(&mut doc, "pets", "", &load_envelope(&schema_dir()).unwrap()).unwrap();
    let added = row(&doc, &key);
    let mut entry = added.entry.clone();
    entry["actor"] = json!("My.esp:000900");
    wb.edit_entry(&mut doc, "pets", &added, entry).unwrap();
    assert_eq!(wb.selected_key.as_deref(), Some("My.esp:000900"));
    assert!(doc.rows("pets").unwrap().iter().all(|r| r.key != key));
}

#[test]
fn the_browser_filters_by_status_and_search() {
    let mut doc = world();
    let mut wb = Workbench::new();
    let (dog, cat) = (row(&doc, DOG), row(&doc, "Base.esm:000802"));
    wb.override_row(&mut doc, "pets", &dog).unwrap();
    wb.remove_row(&mut doc, "pets", &cat).unwrap();
    let keys = |wb: &mut Workbench, doc: &FeatureDocument| wb.visible_rows(doc, "pets", None).into_iter().map(|r| r.key).collect::<Vec<_>>();
    assert_eq!(keys(&mut wb, &doc).len(), 3);
    wb.mode = Filter::Mine;
    assert_eq!(keys(&mut wb, &doc), [DOG, "Base.esm:000802"]);
    wb.mode = Filter::Changed;
    assert_eq!(keys(&mut wb, &doc).len(), 2);
    wb.mode = Filter::All;
    wb.search = "0803".into();
    assert_eq!(keys(&mut wb, &doc), ["Base.esm:000803"]);
}
