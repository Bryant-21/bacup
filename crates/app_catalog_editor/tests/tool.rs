use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use app_catalog_editor::catalog_io::catalog_path;
use app_catalog_editor::forms::{FakeForms, FormSource, PluginRecords};
use app_catalog_editor::model::{Schemas, Status};
use app_catalog_editor::{CatalogEditorTool, FormsLoader, LoadedForms, SETTINGS_TAB};
use serde_json::{Value, json};
use tempfile::TempDir;
use ui_kit::dear_app::imgui::{Context, Ui};

static ONE_CONTEXT_AT_A_TIME: Mutex<()> = Mutex::new(());

fn schema_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../resource/catalog_schemas")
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

fn write_catalog(directory: &Path, feature: &str, plugin: &str, doc: Value) {
    let path = directory.join(catalog_path(feature, plugin));
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, doc.to_string()).unwrap();
}

fn pet(actor: &str, species: &str) -> Value {
    json!({"actor": actor, "home": "Base.esm:000100", "species": species})
}

struct World {
    _root: TempDir,
    data: PathBuf,
    plugin: PathBuf,
}

fn world() -> World {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    write_plugin(&data.join("Base.esm"), &[]);
    write_catalog(&data, "Pets", "Base.esm", json!({"version": 1, "pets": [pet("Base.esm:000801", "dog")]}));
    let plugin = write_plugin(&root.path().join("mod/My.esp"), &["Base.esm"]);
    World { _root: root, data, plugin }
}

fn tool_over(world: &World) -> CatalogEditorTool {
    let mut tool = CatalogEditorTool::new(schema_dir());
    let data = world.data.clone();
    tool.data_dir_provider = Some(Box::new(move || Some(data.clone())));
    tool.open_plugin(&world.plugin);
    assert!(tool.has_session(), "{}", tool.error_msg);
    tool.select_feature("Pets");
    tool.select_section("pets");
    tool
}

fn row_of(tool: &CatalogEditorTool, key: &str) -> app_catalog_editor::model::Row {
    tool.document("Pets").unwrap().rows("pets").unwrap().into_iter().find(|r| r.key == key).unwrap_or_else(|| panic!("no row {key}"))
}

const DOG: &str = "Base.esm:000801";

#[test]
fn remove_inherited_marks_removed_and_revert_restores() {
    let w = world();
    let mut tool = tool_over(&w);
    tool.remove_row("pets", &row_of(&tool, DOG));
    assert_eq!(row_of(&tool, DOG).status, Status::Removed);
    tool.revert_row("pets", &row_of(&tool, DOG));
    assert_eq!(row_of(&tool, DOG).status, Status::Inherited);
}

#[test]
fn new_entry_in_array_and_map_sections() {
    let w = world();
    let mut tool = tool_over(&w);
    let before = tool.document("Pets").unwrap().rows("pets").unwrap().len();
    let key = tool.new_entry("pets", "").expect("an array entry needs no name");
    assert_eq!(row_of(&tool, &key).status, Status::Added);
    assert_eq!(tool.document("Pets").unwrap().rows("pets").unwrap().len(), before + 1);

    tool.select_feature("CampVariants");
    assert_eq!(tool.new_entry("recipes", ""), None);
    assert!(tool.error_msg.contains("name"), "{}", tool.error_msg);
    assert_eq!(tool.new_entry("recipes", " Fire ").as_deref(), Some("Fire"));
    assert_eq!(tool.selected_key(), Some("Fire"));
}

fn break_pets(tool: &mut CatalogEditorTool) {
    tool.document_mut("Pets").unwrap().set_entry("pets", json!({"actor": "Mod.esp:000900", "home": 5, "species": "cat"}), None).unwrap();
}

#[test]
fn validate_checks_dirty_features_and_reports_problems() {
    let w = world();
    let mut tool = tool_over(&w);
    assert!(tool.validate().is_empty());
    assert_eq!(tool.result_msg, "No problems found.");
    break_pets(&mut tool);
    let problems = tool.validate();
    assert!(!problems.is_empty() && problems.iter().all(|p| p.feature == "Pets"));
    assert_eq!(tool.error_msg, format!("{} problem(s) found.", problems.iter().filter(|p| p.blocking).count()));
}

#[test]
fn save_refuses_with_problems_and_writes_nothing() {
    let w = world();
    let mut tool = tool_over(&w);
    break_pets(&mut tool);
    assert!(tool.save(false).is_empty());
    assert!(!tool.problems().is_empty() && tool.error_msg.starts_with("Not saved: "), "{}", tool.error_msg);
    let own = w.plugin.parent().unwrap().join(catalog_path("Pets", "My.esp"));
    assert!(!own.exists());
}

#[test]
fn save_all_writes_only_changed_features() {
    let w = world();
    let mut tool = tool_over(&w);
    tool.document_mut("CampVariants").unwrap();
    tool.new_entry("pets", "").unwrap();
    let saved = tool.save(true);
    assert_eq!(saved.len(), 1);
    assert!(saved[0].ends_with(catalog_path("Pets", "My.esp")), "{saved:?}");
    assert!(!w.plugin.parent().unwrap().join(catalog_path("CampVariants", "My.esp")).exists());
    assert!(!tool.has_unsaved_changes());
    assert_eq!(tool.result_msg, "Saved My.esp.json");
    assert!(tool.save(true).is_empty());
    assert_eq!(tool.result_msg, "Nothing to save.");
}

#[test]
fn dirty_guard_defers_the_action_until_decided() {
    let w = world();
    let mut tool = tool_over(&w);
    let ran = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let log = ran.clone();
    tool.guarded(Box::new(move |_| log.borrow_mut().push(1)));
    assert_eq!(*ran.borrow(), [1]);
    tool.new_entry("pets", "").unwrap();
    let log = ran.clone();
    tool.guarded(Box::new(move |_| log.borrow_mut().push(2)));
    assert_eq!(*ran.borrow(), [1], "an unsaved edit holds the action back");
    headless(&mut tool, 3);
    assert_eq!(*ran.borrow(), [1]);
}

fn wait_for_load(tool: &mut CatalogEditorTool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while tool.is_loading() {
        assert!(Instant::now() < deadline, "the record index never finished loading");
        std::thread::sleep(Duration::from_millis(10));
        tool.poll();
    }
}

#[test]
fn open_plugin_loads_the_record_index_on_a_worker_and_polls_it_in() {
    let w = world();
    std::fs::remove_file(w.data.join("Base.esm")).unwrap();
    let seen = Arc::new(Mutex::new(None));
    let record = seen.clone();
    let loader: FormsLoader = Arc::new(move |request| {
        *record.lock().unwrap() = Some(request.clone());
        Ok(LoadedForms { forms: Box::new(FakeForms::new([DOG])), weapon_world: None })
    });
    let mut tool = CatalogEditorTool::new(schema_dir());
    tool.set_forms_loader(loader);
    let data = w.data.clone();
    tool.data_dir_provider = Some(Box::new(move || Some(data.clone())));
    let bacup = w.data.join("bacup");
    tool.bacup_output_dir_provider = Some(Box::new(move || Some(bacup.clone())));
    tool.add_master_folder(&w.data); // no session yet: ignored
    tool.apply_settings(&json!({"extra_master_dirs": ["D:/Masters"]}));
    tool.open_plugin(&w.plugin);
    assert!(tool.is_loading() && tool.forms().is_none());
    wait_for_load(&mut tool);
    assert!(tool.forms().is_some_and(|f| f.resolves(DOG)));
    let request = seen.lock().unwrap().clone().unwrap();
    assert_eq!(request.plugin, w.plugin);
    assert_eq!(request.data_dir.as_deref(), Some(w.data.as_path()));
    assert_eq!(tool.collect_settings()["last_plugin"], json!(w.plugin.to_string_lossy()));
    assert!(tool.result_msg.contains("1 master(s) not found"), "{}", tool.result_msg);
    assert!(tool.result_msg.starts_with("My.esp opened."));
}

#[test]
fn a_failed_open_keeps_the_error_and_a_failed_index_is_reported() {
    let mut tool = CatalogEditorTool::new(schema_dir());
    tool.open_plugin(Path::new("does/not/exist.esp"));
    assert!(!tool.has_session() && tool.error_msg.starts_with("Could not open the plugin"), "{}", tool.error_msg);
    let w = world();
    tool.set_forms_loader(Arc::new(|_| Err("no index".into())));
    tool.open_plugin(&w.plugin);
    wait_for_load(&mut tool);
    assert!(tool.has_session() && tool.error_msg.contains("no index"), "{}", tool.error_msg);
}

fn headless(tool: &mut CatalogEditorTool, frames: usize) {
    headless_with(frames, |ui| {
        ui.window("test").build(|| tool.draw(ui));
    });
}

fn headless_with(frames: usize, mut each: impl FnMut(&Ui)) {
    let _serial = ONE_CONTEXT_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let mut context = Context::create();
    context.set_ini_filename(None::<PathBuf>).unwrap();
    context.font_atlas().try_claim_legacy_renderer().expect("legacy font atlas").build();
    context.io_mut().set_display_size([1600.0, 1000.0]);
    context.io_mut().set_delta_time(1.0 / 60.0);
    for _ in 0..frames {
        each(context.frame());
        let _ = context.render_legacy();
    }
}

#[test]
fn headless_frames_draw_every_section_kind() {
    let w = world();
    let mut tool = tool_over(&w);
    headless(&mut tool, 3);
    tool.override_row("pets", &row_of(&tool, DOG));
    for section in ["pets", SETTINGS_TAB] {
        tool.select_section(section);
        headless(&mut tool, 3);
    }
    tool.select_feature("NpcStats");
    let opaque = tool.document("NpcStats").unwrap().sections().into_iter().find(|s| tool.document("NpcStats").unwrap().section_kind(s).unwrap().as_str() == "opaque").map(str::to_owned);
    for section in tool.document("NpcStats").unwrap().sections().into_iter().map(str::to_owned).collect::<Vec<_>>() {
        tool.select_section(&section);
        headless(&mut tool, 2);
    }
    assert!(opaque.is_some(), "NpcStats has an opaque section");
    tool.select_feature("Pets");
    break_pets(&mut tool);
    tool.validate();
    assert!(!tool.problems().is_empty());
    headless(&mut tool, 3);
}

#[test]
fn splitter_widths_persist_in_the_tool_settings() {
    let mut tool = CatalogEditorTool::new(schema_dir());
    let defaults = tool.panes();
    assert!(defaults.inspector >= 0.35);
    tool.drag_splitter("inspector", -100.0, 1000.0);
    tool.drag_splitter("browser", 20.0, 1000.0);
    let saved = tool.collect_settings();
    assert!((saved["panes"]["inspector"].as_f64().unwrap() - (defaults.inspector + 0.1)).abs() < 1e-9);
    assert!((saved["panes"]["browser"].as_f64().unwrap() - (defaults.browser + 0.02)).abs() < 1e-9);
    let mut fresh = CatalogEditorTool::new(schema_dir());
    fresh.apply_settings(&saved);
    assert_eq!(fresh.collect_settings()["panes"], saved["panes"]);
}

#[derive(Default)]
struct Plugin {
    known: HashMap<String, (String, String)>,
}

impl FormSource for Plugin {
    fn search(&self, _: &str, _: &[&str], _: usize) -> Vec<(String, String)> {
        Vec::new()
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

impl PluginRecords for Plugin {
    fn plugin_name(&self) -> String {
        "My.esp".into()
    }
    fn key(&self, form_id: u32) -> String {
        format!("My.esp:{:06X}", form_id & 0xFF_FFFF)
    }
    fn signature_of(&self, key: &str) -> Option<String> {
        self.known.get(key).map(|(sig, _)| sig.clone())
    }
    fn records(&self, signature: &str) -> Vec<(u32, String)> {
        if signature == "LVLI" { vec![(0x900, "B21_LL".into())] } else { Vec::new() }
    }
    fn subrecords(&self, _: u32) -> Vec<(String, Vec<u8>)> {
        vec![("EDID".into(), b"B21_LL\0".to_vec())]
    }
}

fn tool_with_plugin_records(w: &World) -> CatalogEditorTool {
    let mut tool = CatalogEditorTool::new(schema_dir());
    let mut plugin = Plugin::default();
    plugin.known.insert("My.esp:000900".into(), ("LVLI".into(), "B21_LL".into()));
    plugin.known.insert("My.esp:000A00".into(), ("OMOD".into(), "mod_Bat_Skin".into()));
    let plugin = Mutex::new(Some(plugin));
    tool.set_forms_loader(Arc::new(move |_| Ok(LoadedForms { forms: Box::new(plugin.lock().unwrap().take().expect("loaded once")), weapon_world: None })));
    tool.open_plugin(&w.plugin);
    wait_for_load(&mut tool);
    tool
}

#[test]
fn a_picker_pick_runs_the_section_action_and_selects_the_row() {
    let w = world();
    let mut tool = tool_with_plugin_records(&w);
    tool.select_feature("WeaponModelSwaps");
    tool.select_section("skins");
    tool.start_action("add_skin", "skins");
    assert!(tool.picker_mut().wants_open() && tool.picker_mut().signatures() == ["OMOD"]);
    tool.picker_mut().pick("My.esp:000A00");
    tool.poll();
    assert_eq!(tool.selected_key(), Some("My.esp:000A00"));
    let doc = tool.document("WeaponModelSwaps").unwrap();
    assert_eq!(doc.rows("skins").unwrap()[0].entry["editor_id"], "mod_Bat_Skin");

    tool.start_action("add_skin", "skins");
    tool.picker_mut().pick("My.esp:000A00");
    tool.poll();
    assert_eq!(tool.result_msg, "That skin is already in the catalog.");
    assert_eq!(tool.document("WeaponModelSwaps").unwrap().rows("skins").unwrap().len(), 1);
}

#[test]
fn importing_a_plugin_list_goes_through_the_picker_rows() {
    let w = world();
    let mut tool = tool_with_plugin_records(&w);
    tool.select_feature("LeveledLists");
    tool.select_section("lists");
    tool.start_action("import", "lists");
    assert!(tool.picker_mut().wants_open());
    tool.picker_mut().refresh(None);
    assert_eq!(tool.picker_mut().results().len(), 1);
    assert!(tool.picker_mut().results()[0].1.starts_with("B21_LL [LVLI] My.esp:000900"));
    tool.picker_mut().pick("My.esp:000900");
    tool.poll();
    assert_eq!(tool.selected_key(), Some("My.esp:000900"));
    assert_eq!(tool.document("LeveledLists").unwrap().rows("lists").unwrap().len(), 1);

    tool.start_action("import", "lists");
    tool.picker_mut().pick("My.esp:000900");
    tool.poll();
    assert!(tool.result_msg.contains("already in the catalog"), "{}", tool.result_msg);

    tool.run_section_action("import", "lists", Some("My.esp:000A00"));
    assert!(tool.error_msg.contains("not a list"), "{}", tool.error_msg);
}

/// Replays the recorded ops through the tool and compares the bytes the tool saves. Skips unless `MK_PARITY_DIR` is set.
#[test]
fn golden_save_through_the_tool_equals_the_baseline_bytes() {
    let Ok(parity) = std::env::var("MK_PARITY_DIR") else {
        eprintln!("MK_PARITY_DIR not set; skipping");
        return;
    };
    let catalog = Path::new(&parity).join("u5/catalog");
    let schemas = Schemas::load(&schema_dir()).unwrap();
    let mut failed = Vec::new();
    for feature in schemas.by_feature.keys() {
        let work = tempfile::tempdir().unwrap();
        copy_tree(&catalog.join("world"), work.path());
        let mut tool = CatalogEditorTool::new(schema_dir());
        let data = work.path().join("data");
        tool.data_dir_provider = Some(Box::new(move || Some(data.clone())));
        tool.set_forms_loader(Arc::new(|_| Ok(LoadedForms { forms: Box::new(EvenForms), weapon_world: None })));
        tool.open_plugin(&work.path().join("mod/My.esp"));
        wait_for_load(&mut tool);
        tool.select_feature(feature);
        let ops: Value = serde_json::from_slice(&std::fs::read(catalog.join(format!("ops/{feature}.json"))).unwrap()).unwrap();
        let mut saved = Vec::new();
        for op in ops.as_array().unwrap() {
            let text = |field: &str| op[field].as_str().unwrap();
            if text("op") == "save" {
                saved = tool.save(false);
                continue;
            }
            let doc = tool.document_mut(feature).unwrap();
            match text("op") {
                "set_entry" => drop(doc.set_entry(text("section"), op["value"].clone(), op["map_key"].as_str()).unwrap()),
                "remove" => doc.remove(text("section"), text("key")).unwrap(),
                "revert" => doc.revert(text("section"), text("key")).unwrap(),
                "set_setting" => doc.set_setting(text("name"), op["value"].clone()),
                "revert_setting" => doc.revert_setting(text("name")),
                other => panic!("unknown op {other}"),
            }
        }
        let expected = std::fs::read(catalog.join(format!("expected/{feature}.json"))).unwrap();
        match saved.first().map(std::fs::read) {
            Some(Ok(bytes)) if bytes == expected && !tool.has_unsaved_changes() => eprintln!("PASS {feature}"),
            other => {
                eprintln!("FAIL {feature}: {} saved file(s), {:?}, {}", saved.len(), other.map(|r| r.map(|b| b.len())), tool.error_msg);
                failed.push(feature.clone());
            }
        }
    }
    assert!(failed.is_empty(), "features whose saved bytes differ: {failed:?}");
}

struct EvenForms;

impl FormSource for EvenForms {
    fn search(&self, _: &str, _: &[&str], _: usize) -> Vec<(String, String)> {
        Vec::new()
    }
    fn describe(&self, key: &str) -> Option<String> {
        self.resolves(key).then(|| key.to_owned())
    }
    fn resolves(&self, key: &str) -> bool {
        app_catalog_editor::catalog_io::parse_form_key(key).is_some_and(|(_, id)| id % 2 == 0)
    }
}

fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap().flatten() {
        let target = to.join(entry.file_name());
        if entry.path().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}
