use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use app_catalog_editor::catalog_io::catalog_path;
use app_catalog_editor::forms::FormSource;
use app_catalog_editor::tool::{CatalogEditorTool, LoadedForms, game_data_dir};
pub use app_catalog_editor::tool::TOOL_ID as CATALOG_ID;
use app_texture_tools::texture_upgrader::{TextureUpgraderTool, fixture_report};
use dear_app::imgui::Ui;
use mk_core::paths::AppPaths;
use mk_core::settings::ToolkitSettings;
use serde_json::{Value, json};
use tool_window::{ToolHost, ToolWindow};

use crate::actions::Tool;
use crate::load_order_lod::{self, LoadOrderLodTool};
use crate::app::{App, Route};
use crate::settings_store::SettingsStore;

const TEXTURE_ID: &str = "texture_upgrader";

pub fn catalog_schema_dir() -> PathBuf {
    AppPaths::discover().resource_dir().join("catalog_schemas")
}

fn fo4_data_dir(settings: &ToolkitSettings) -> Option<PathBuf> {
    let game = settings.get_game_paths("fo4");
    game_data_dir(game.get("root_dir").and_then(Value::as_str).unwrap_or_default())
}

/// Lets ToolsHost keep a handle to the texture tool while ToolHost owns it as a ToolWindow.
struct SharedTexture(Rc<RefCell<TextureUpgraderTool>>);

impl ToolWindow for SharedTexture {
    fn id(&self) -> &'static str {
        self.0.borrow().id()
    }

    fn title(&self) -> &str {
        "Texture Upgrader"
    }

    fn default_size(&self) -> [f32; 2] {
        self.0.borrow().default_size()
    }

    fn draw_content(&mut self, ui: &Ui) {
        self.0.borrow_mut().draw_content(ui);
    }

    fn draw_footer(&mut self, ui: &Ui) {
        self.0.borrow_mut().draw_footer(ui);
    }

    fn settings(&self) -> Value {
        self.0.borrow().settings()
    }

    fn cleanup(&mut self) {
        self.0.borrow_mut().cleanup();
    }
}

/// Tools are built on first open, so a settings change before then is picked up.
pub struct ToolsHost {
    host: ToolHost,
    catalog_added: bool,
    texture: Option<Rc<RefCell<TextureUpgraderTool>>>,
    load_order_lod_added: bool,
    /// Settings read at startup; written back untouched when the editor was never opened.
    saved_catalog: Value,
    output_root: Rc<RefCell<Option<PathBuf>>>,
    data_dir: Rc<RefCell<Option<PathBuf>>>,
}

impl ToolsHost {
    pub fn new(settings: &ToolkitSettings, store: &SettingsStore) -> Self {
        let saved_catalog = store.get(settings, CATALOG_ID).unwrap_or_else(CatalogEditorTool::default_settings);
        Self {
            host: ToolHost::default(),
            catalog_added: false,
            texture: None,
            load_order_lod_added: false,
            saved_catalog,
            output_root: Rc::default(),
            data_dir: Rc::default(),
        }
    }

    pub fn open(&mut self, tool: Tool, settings: &ToolkitSettings) {
        match tool {
            Tool::TalesCatalogs => {
                // shortcut: Data folder refreshes on each Tools-menu open, not per frame; app.rs update_tools_output_root would need a matching call.
                *self.data_dir.borrow_mut() = fo4_data_dir(settings);
                if !self.catalog_added {
                    let mut editor = CatalogEditorTool::new(catalog_schema_dir());
                    editor.apply_settings(&self.saved_catalog);
                    editor.set_forms_loader(app_catalog_editor::forms_esp::esp_forms_loader());
                    let output_root = Rc::clone(&self.output_root);
                    editor.bacup_output_dir_provider = Some(Box::new(move || output_root.borrow().clone()));
                    let data_dir = Rc::clone(&self.data_dir);
                    editor.data_dir_provider = Some(Box::new(move || data_dir.borrow().clone()));
                    self.insert_catalog(editor);
                }
                self.host.set_visible(CATALOG_ID, true);
            }
            Tool::TextureUpgrader => {
                if self.texture.is_none() {
                    self.insert_texture(TextureUpgraderTool::new(Some(settings)));
                }
                if let Some(texture) = &self.texture {
                    texture.borrow_mut().fill_data_dir_if_empty(Some(settings));
                }
                self.host.set_visible(TEXTURE_ID, true);
            }
            Tool::LoadOrderLod => {
                if !self.load_order_lod_added {
                    self.host.add(Box::new(LoadOrderLodTool::default()));
                    self.load_order_lod_added = true;
                }
                self.host.set_visible(load_order_lod::TOOL_ID, true);
            }
        }
    }

    pub fn insert_catalog(&mut self, editor: CatalogEditorTool) {
        self.host.add(Box::new(editor));
        self.catalog_added = true;
    }

    pub fn insert_texture(&mut self, tool: TextureUpgraderTool) {
        let tool = Rc::new(RefCell::new(tool));
        self.host.add(Box::new(SharedTexture(Rc::clone(&tool))));
        self.texture = Some(tool);
    }

    pub fn set_output_root(&self, root: Option<PathBuf>) {
        *self.output_root.borrow_mut() = root;
    }

    pub fn wants_output_root(&self) -> bool {
        self.catalog_added
    }

    pub fn draw(&mut self, ui: &Ui) {
        self.host.draw(ui);
    }

    pub fn catalog_settings(&self) -> Value {
        if self.catalog_added {
            self.host.collect_settings().get(CATALOG_ID).cloned().unwrap_or_default()
        } else {
            self.saved_catalog.clone()
        }
    }

    pub fn cleanup(&mut self) {
        self.host.cleanup();
    }
}

struct Names;

impl FormSource for Names {
    fn search(&self, _: &str, _: &[&str], _: usize) -> Vec<(String, String)> {
        Vec::new()
    }
    fn describe(&self, key: &str) -> Option<String> {
        let name = match key {
            "Base.esm:000801" => "Dogmeat [NPC_]",
            "Base.esm:000802" => "Cat_Stray [NPC_]",
            "Base.esm:000803" => "Parrot [NPC_]",
            "Mod.esp:000900" => "B21_Hound [NPC_]",
            "Base.esm:000100" => "Doghouse [FURN]",
            _ => return None,
        };
        Some(format!("{name} {key}"))
    }
    fn resolves(&self, key: &str) -> bool {
        self.describe(key).is_some()
    }
}

fn write_plugin(path: &Path, masters: &[&str]) {
    let sub = |tag: &[u8], data: &[u8]| [tag, &(data.len() as u16).to_le_bytes(), data].concat();
    let mut payload = sub(b"HEDR", &[1.0f32.to_le_bytes().as_slice(), &0u32.to_le_bytes(), &0x800u32.to_le_bytes()].concat());
    for master in masters {
        payload.extend(sub(b"MAST", &[master.as_bytes(), &[0]].concat()));
        payload.extend(sub(b"DATA", &[0; 8]));
    }
    std::fs::create_dir_all(path.parent().expect("plugin has a folder")).expect("fixture folder");
    let header = [&(payload.len() as u32).to_le_bytes()[..], &[0; 12], &131u16.to_le_bytes(), &0u16.to_le_bytes()].concat();
    std::fs::write(path, [b"TES4".as_slice(), &header, &payload].concat()).expect("fixture plugin");
}

fn pet(actor: &str, species: &str) -> Value {
    json!({"actor": actor, "home": "Base.esm:000100", "species": species})
}

fn catalog_editor_fixture(app: &mut App) {
    let root = std::env::temp_dir().join(format!("bacup_tools_fixture_{}", std::process::id()));
    let data = root.join("data");
    write_plugin(&data.join("Base.esm"), &[]);
    let base = json!({"version": 1, "pets": [pet("Base.esm:000801", "dog"), pet("Base.esm:000802", "cat"), pet("Base.esm:000803", "bird")]});
    let catalog = data.join(catalog_path("Pets", "Base.esm"));
    std::fs::create_dir_all(catalog.parent().expect("catalog folder")).expect("fixture folder");
    std::fs::write(catalog, base.to_string()).expect("fixture catalog");
    let plugin = root.join("mod/My.esp");
    write_plugin(&plugin, &["Base.esm", "Gone.esm"]);

    let mut tool = CatalogEditorTool::new(catalog_schema_dir());
    tool.data_dir_provider = Some(Box::new(move || Some(data.clone())));
    tool.set_forms_loader(Arc::new(|_| Ok(LoadedForms { forms: Box::new(Names), weapon_world: None })));
    tool.open_plugin(&plugin);
    let deadline = Instant::now() + Duration::from_secs(10);
    while tool.is_loading() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
        tool.poll();
    }
    tool.select_feature("Pets");
    tool.select_section("pets");
    let rows = tool.document("Pets").expect("Pets document").rows("pets").expect("pets rows");
    let mut changed = rows[0].entry.clone();
    changed["species"] = json!("wolf");
    tool.edit_entry("pets", &rows[0], changed);
    tool.select_row(&rows[0].key);
    tool.set_about_open(false);
    app.tools.insert_catalog(tool);
    app.tools.host.set_visible(CATALOG_ID, true);
}

fn texture_upgrader_fixture(app: &mut App) {
    let mut tool = TextureUpgraderTool::new(None);
    tool.mod_dir = "C:/Mods/Cool".into();
    tool.data_dir = "C:/Games/Fallout 4/Data".into();
    tool.show_report(fixture_report());
    app.tools.insert_texture(tool);
    app.tools.host.set_visible(TEXTURE_ID, true);
}

pub fn fixture(name: &str) -> Option<App> {
    let build: fn(&mut App) = match name {
        "catalog-editor-open" => catalog_editor_fixture,
        "texture-upgrader-result" => texture_upgrader_fixture,
        _ => return None,
    };
    let mut app = App::for_fixture(Route::Main);
    build(&mut app);
    Some(app)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host() -> (ToolsHost, ToolkitSettings) {
        let dir = tempfile::tempdir().unwrap().keep();
        let settings = ToolkitSettings::from_path(dir.join("t.json"), dir.join("e.json"));
        (ToolsHost::new(&settings, &SettingsStore), settings)
    }

    #[test]
    fn unopened_editor_keeps_its_saved_settings() {
        let (tools, mut settings) = host();
        assert_eq!(tools.catalog_settings(), CatalogEditorTool::default_settings());
        SettingsStore.set(&mut settings, CATALOG_ID, json!({"last_plugin": "X.esp"}));
        let tools = ToolsHost::new(&settings, &SettingsStore);
        assert_eq!(tools.catalog_settings()["last_plugin"], "X.esp");
    }

    #[test]
    fn open_builds_once_and_shows_the_windows() {
        let (mut tools, settings) = host();
        tools.open(Tool::TalesCatalogs, &settings);
        tools.open(Tool::TextureUpgrader, &settings);
        tools.open(Tool::TalesCatalogs, &settings);
        assert!(tools.host.is_visible(CATALOG_ID) && tools.host.is_visible(TEXTURE_ID));
        assert_eq!(tools.catalog_settings(), CatalogEditorTool::default_settings());
        assert_eq!(tools.host.collect_settings().as_object().unwrap().len(), 2);
        tools.cleanup();
    }

    #[test]
    fn output_root_is_shared_with_the_editor_provider() {
        let (mut tools, settings) = host();
        assert!(!tools.wants_output_root());
        tools.open(Tool::TalesCatalogs, &settings);
        assert!(tools.wants_output_root());
        tools.set_output_root(Some("C:/out".into()));
        assert_eq!(tools.output_root.borrow().as_deref(), Some(Path::new("C:/out")));
    }

    #[test]
    fn catalog_data_dir_comes_from_the_fo4_root() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Fallout 4");
        std::fs::create_dir_all(root.join("Data")).unwrap();
        let mut settings = ToolkitSettings::from_path(dir.path().join("s.json"), dir.path().join("e.json"));
        let mut tools = ToolsHost::new(&settings, &SettingsStore);
        tools.open(Tool::TalesCatalogs, &settings);
        assert_eq!(*tools.data_dir.borrow(), None);
        settings.set_game_root_dir("fo4", root.to_str().unwrap()).unwrap();
        tools.open(Tool::TalesCatalogs, &settings);
        assert_eq!(tools.data_dir.borrow().as_deref(), Some(root.join("Data").as_path()));
        tools.cleanup();
    }
}
