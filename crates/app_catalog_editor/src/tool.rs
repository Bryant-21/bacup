//! Opening a plugin reads its header and resolves its masters on the UI thread. The slow record index behind the
//! FormKey pickers is built by the host's `FormsLoader` on a `BackgroundJob` and polled in.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use serde_json::{Map, Value, json};
use tool_window::ToolWindow;
use tool_window::chrome;
use tool_window::job::BackgroundJob;
use ui_kit::dear_app::imgui::{ChildFlags, ComboBoxHeight, ComboBoxOptions, MouseCursor, StyleColor, TabItemFlags, Ui, WindowFlags};
use ui_kit::dialogs::{pick_file, pick_folder};
use ui_kit::markdown::Markdown;
use ui_kit::widgets::{action_button, scaled, semantic_color};

use crate::asset_browser::AssetBrowser;
use crate::assets::AssetSource;
use crate::features::weapon_model_swaps::{self, World};
use crate::features::{ActionPick, ActionResult, SectionAction, extension_for};
use crate::forms::FormSource;
use crate::jsonview::json_text;
use crate::model::{CatalogSession, FeatureDocument, MasterInfo, Problem, Row, Schemas, SectionKind};
use crate::picker::{LoadedPlugins, Picker, SearchOverride};
use crate::render::{RenderContext, RenderState, draw_value};
use crate::schema_form::{Ctx, humanize};
use crate::workbench::{Env, Workbench};
use crate::workbench_logic::NARROW_WIDTH;

pub const TOOL_ID: &str = "catalog_editor";
pub const TOOL_TITLE: &str = "Tales Catalogs";
pub const SETTINGS_TAB: &str = "Settings";
const GUARD_POPUP: &str = "Unsaved changes##catalog_editor_guard";
const MASTERS_POPUP: &str = "Masters##catalog_editor_masters";
const SPLITTER_WIDTH: f32 = 6.0;
const MIN_TABLE: f64 = 0.2;
const PLUGIN_FILTERS: [(&str, &str); 1] = [("Plugins", "*.esm *.esp *.esl")];
const GUIDES: [(&str, &str); 1] = [("Backpack skins and flairs", include_str!("../guides/backpack_skins.md"))];

pub fn game_data_dir(root_dir: &str) -> Option<PathBuf> {
    let data = Path::new(root_dir).join("Data");
    (!root_dir.is_empty() && data.is_dir()).then_some(data)
}

#[derive(Debug, Clone)]
pub struct FormsRequest {
    pub plugin: PathBuf,
    pub data_dir: Option<PathBuf>,
    pub master_dirs: Vec<PathBuf>,
}

pub struct LoadedForms {
    pub forms: Box<dyn FormSource + Send>,
    pub weapon_world: Option<World>,
}

/// Builds the record index for a plugin; runs on a worker thread.
pub type FormsLoader = Arc<dyn Fn(&FormsRequest) -> Result<LoadedForms, String> + Send + Sync>;

pub type GuardedAction = Box<dyn FnOnce(&mut CatalogEditorTool)>;

/// The two draggable splitters as window fractions, persisted in the tool settings.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Panes {
    pub browser: f64,
    pub inspector: f64,
}

impl Panes {
    pub const DEFAULT: Panes = Panes { browser: 0.2, inspector: 0.38 };
    const MIN_BROWSER: f64 = 0.1;
    const MIN_INSPECTOR: f64 = 0.2;

    pub fn clamp(&mut self) {
        self.browser = self.browser.max(Self::MIN_BROWSER);
        self.inspector = self.inspector.max(Self::MIN_INSPECTOR);
        let over = self.browser + self.inspector - (1.0 - MIN_TABLE);
        if over > 0.0 {
            self.inspector = Self::MIN_INSPECTOR.max(self.inspector - over);
            self.browser = Self::MIN_BROWSER.max(1.0 - MIN_TABLE - self.inspector);
        }
    }

    /// `browser`: the bar between entry browser and table; anything else: between table and inspector.
    pub fn drag(&mut self, which: &str, delta_px: f64, usable_px: f64) {
        if usable_px <= 0.0 {
            return;
        }
        let fraction = delta_px / usable_px;
        if which == "browser" {
            self.browser += fraction;
        } else {
            self.inspector -= fraction;
        }
        self.clamp();
    }
}

enum GuardChoice {
    SaveAll,
    Discard,
    Cancel,
}

struct PendingPick {
    id: String,
    section: String,
}

pub struct CatalogEditorTool {
    schema_dir: PathBuf,
    schemas: Option<Rc<Schemas>>,
    session: Option<CatalogSession>,
    /// Kept here, not in `session.forms`, so the panes can borrow the document and the index together.
    forms: Option<Box<dyn FormSource>>,
    forms_job: Option<BackgroundJob<LoadedForms>>,
    forms_loader: Option<FormsLoader>,
    /// Where BACUP wrote its converted masters, searched after the plugin's folder and Data.
    pub bacup_output_dir_provider: Option<Box<dyn Fn() -> Option<PathBuf>>>,
    /// The Fallout 4 Data folder from Settings -> Paths (`game_data_dir`).
    pub data_dir_provider: Option<Box<dyn Fn() -> Option<PathBuf>>>,
    picker: Picker,
    picked: Rc<RefCell<Option<String>>>,
    pending_pick: Option<PendingPick>,
    assets: Option<AssetBrowser>,
    mesh_version: Option<usize>,
    loaded_plugins: Vec<String>,
    wb: Workbench,
    settings_state: RenderState,
    last_plugin: String,
    extra_master_dirs: Vec<PathBuf>,
    feature: String,
    section: String,
    new_key: String,
    problems: Vec<Problem>,
    guarded_action: Option<GuardedAction>,
    open_guard: bool,
    force_tab: bool,
    panes: Panes,
    about_open: bool,
    about: Option<(String, Markdown)>,
    guides_open: bool,
    guides: Vec<(&'static str, Markdown)>,
    pub error_msg: String,
    pub result_msg: String,
    status_msg: String,
}

fn feature_names(session: &CatalogSession) -> Vec<String> {
    session.features().into_iter().map(str::to_owned).collect()
}

/// The document's own problems plus its feature extension's (which may be non-blocking warnings).
fn problems_of(doc: &FeatureDocument, forms: Option<&dyn FormSource>) -> Vec<Problem> {
    let mut problems = doc.validate(forms);
    if let Some(extension) = extension_for(&doc.name) {
        problems.extend(extension.problems(doc, forms));
    }
    problems
}

fn about_paragraphs(schema: &Value) -> Vec<String> {
    let help = schema.get("x-help").and_then(Value::as_str).unwrap_or("");
    let description = schema.get("description").and_then(Value::as_str).unwrap_or("");
    std::iter::once(description).chain(help.split("\n\n")).map(str::trim).filter(|t| !t.is_empty()).map(str::to_owned).collect()
}

fn section_description(doc: &FeatureDocument, section: &str) -> String {
    let key = if section == SETTINGS_TAB { "settings" } else { section };
    doc.schema().get("properties").and_then(|p| p.get(key)).and_then(|n| n.get("description")).and_then(Value::as_str).unwrap_or("").to_owned()
}

impl CatalogEditorTool {
    pub fn new(schema_dir: impl Into<PathBuf>) -> Self {
        Self {
            schema_dir: schema_dir.into(),
            schemas: None,
            session: None,
            forms: None,
            forms_job: None,
            forms_loader: None,
            bacup_output_dir_provider: None,
            data_dir_provider: None,
            picker: Picker::new(),
            picked: Rc::default(),
            pending_pick: None,
            assets: None,
            mesh_version: None,
            loaded_plugins: Vec::new(),
            wb: Workbench::new(),
            settings_state: RenderState::default(),
            last_plugin: String::new(),
            extra_master_dirs: Vec::new(),
            feature: String::new(),
            section: String::new(),
            new_key: String::new(),
            problems: Vec::new(),
            guarded_action: None,
            open_guard: false,
            force_tab: true,
            panes: Panes::DEFAULT,
            about_open: false,
            about: None,
            guides_open: false,
            guides: GUIDES.iter().map(|(title, text)| (*title, Markdown::new(text))).collect(),
            error_msg: String::new(),
            result_msg: String::new(),
            status_msg: String::new(),
        }
    }

    pub fn set_forms_loader(&mut self, loader: FormsLoader) {
        self.forms_loader = Some(loader);
    }

    pub fn default_settings() -> Value {
        json!({"last_plugin": "", "extra_master_dirs": [], "panes": {"browser": Panes::DEFAULT.browser, "inspector": Panes::DEFAULT.inspector}, "editor_popped_out": false})
    }

    pub fn apply_settings(&mut self, settings: &Value) {
        self.last_plugin = settings.get("last_plugin").and_then(Value::as_str).unwrap_or("").to_owned();
        self.extra_master_dirs =
            settings.get("extra_master_dirs").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(PathBuf::from).collect();
        let saved = settings.get("panes");
        let fraction = |name: &str, default: f64| saved.and_then(|p| p.get(name)).and_then(Value::as_f64).unwrap_or(default);
        self.panes = Panes { browser: fraction("browser", Panes::DEFAULT.browser), inspector: fraction("inspector", Panes::DEFAULT.inspector) };
        self.panes.clamp();
        self.wb.popped_out = settings.get("editor_popped_out").and_then(Value::as_bool).unwrap_or(false);
    }

    pub fn collect_settings(&self) -> Value {
        json!({
            "last_plugin": self.last_plugin,
            "extra_master_dirs": self.extra_master_dirs.iter().map(|d| d.to_string_lossy()).collect::<Vec<_>>(),
            "panes": {"browser": self.panes.browser, "inspector": self.panes.inspector},
            "editor_popped_out": self.wb.popped_out,
        })
    }

    pub fn panes(&self) -> Panes {
        self.panes
    }

    pub fn drag_splitter(&mut self, which: &str, delta_px: f64, usable_px: f64) {
        self.panes.drag(which, delta_px, usable_px);
    }

    pub fn feature(&self) -> &str {
        &self.feature
    }

    pub fn section(&self) -> &str {
        &self.section
    }

    pub fn selected_key(&self) -> Option<&str> {
        self.wb.selected_key.as_deref()
    }

    pub fn select_row(&mut self, key: &str) {
        self.wb.select_row(key);
    }

    pub fn problems(&self) -> &[Problem] {
        &self.problems
    }

    pub fn has_session(&self) -> bool {
        self.session.is_some()
    }

    pub fn is_loading(&self) -> bool {
        self.forms_job.is_some()
    }

    pub fn forms(&self) -> Option<&dyn FormSource> {
        self.forms.as_deref()
    }

    pub fn session(&self) -> Option<&CatalogSession> {
        self.session.as_ref()
    }

    pub fn workbench_mut(&mut self) -> &mut Workbench {
        &mut self.wb
    }

    pub fn picker_mut(&mut self) -> &mut Picker {
        &mut self.picker
    }

    pub fn about_open(&self) -> bool {
        self.about_open
    }

    pub fn set_about_open(&mut self, open: bool) {
        self.about_open = open;
    }

    pub fn document(&self, feature: &str) -> Option<&FeatureDocument> {
        self.session.as_ref()?.loaded(feature)
    }

    pub fn document_mut(&mut self, feature: &str) -> Option<&mut FeatureDocument> {
        self.session.as_mut()?.feature(feature).ok()
    }

    fn current_doc(&self) -> Option<&FeatureDocument> {
        self.document(&self.feature)
    }

    pub fn notify(&mut self, message: &str, error: bool) {
        (self.error_msg, self.result_msg) = if error { (message.to_owned(), String::new()) } else { (String::new(), message.to_owned()) };
    }

    pub fn unsaved_features(&self) -> Vec<String> {
        self.session.as_ref().map(|s| s.dirty_features().into_iter().map(str::to_owned).collect()).unwrap_or_default()
    }

    /// Saves every changed feature; the error says why anything is still unsaved (e.g. blocking problems).
    pub fn save_everything(&mut self) -> Result<(), String> {
        if self.save_all_settled() { Ok(()) } else { Err(self.result_msg.clone()) }
    }

    pub fn has_unsaved_changes(&self) -> bool {
        self.session.as_ref().is_some_and(|s| !s.dirty_features().is_empty())
    }

    fn data_dir(&self) -> Option<PathBuf> {
        self.data_dir_provider.as_ref().and_then(|provider| provider())
    }

    fn bacup_output_dir(&self) -> Option<PathBuf> {
        self.bacup_output_dir_provider.as_ref().and_then(|provider| provider())
    }

    fn asset_roots(&self) -> Vec<PathBuf> {
        let mut roots = Vec::new();
        if let Some(session) = &self.session {
            roots.extend(session.plugin_path.parent().map(Path::to_path_buf));
            roots.extend(session.masters.iter().filter_map(|m| m.path.as_ref()?.parent().map(Path::to_path_buf)));
        }
        roots.extend(self.data_dir());
        roots.extend(self.bacup_output_dir());
        roots.extend(self.extra_master_dirs.iter().cloned());
        roots
    }

    fn refresh_assets(&mut self) {
        let roots = self.asset_roots();
        match &mut self.assets {
            Some(assets) => assets.source.set_roots(roots),
            None => self.assets = Some(AssetBrowser::new(AssetSource::new(roots))),
        }
        if let Some(assets) = &self.assets {
            assets.source.start("Meshes");
        }
    }

    /// Feeds the weapon-skin check the mesh list once the asset roots finish listing.
    fn sync_mesh_files(&mut self) {
        let Some(assets) = &self.assets else { return };
        if assets.source.loading() {
            if self.mesh_version.take().is_some() {
                weapon_model_swaps::EXTENSION.set_mesh_files(None::<Vec<String>>);
            }
            return;
        }
        let version = assets.source.version();
        if self.mesh_version == Some(version) {
            return;
        }
        self.mesh_version = Some(version);
        let files: Vec<String> = assets.source.snapshot("nif", "Meshes").into_iter().map(|f| f.path).collect();
        weapon_model_swaps::EXTENSION.set_mesh_files(Some(files));
    }

    pub fn guarded(&mut self, action: GuardedAction) {
        if self.has_unsaved_changes() {
            self.guarded_action = Some(action);
            self.open_guard = true;
        } else {
            action(self);
        }
    }

    pub fn request_open(&mut self) {
        self.guarded(Box::new(|tool| tool.choose_plugin()));
    }

    fn choose_plugin(&mut self) {
        let default = Path::new(&self.last_plugin).parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
        if let Some(path) = pick_file("Open plugin", &PLUGIN_FILTERS, &default) {
            self.open_plugin(&path);
        }
    }

    fn ensure_schemas(&mut self) -> Result<Rc<Schemas>, String> {
        if let Some(schemas) = &self.schemas {
            return Ok(Rc::clone(schemas));
        }
        let schemas = Rc::new(Schemas::load(&self.schema_dir).map_err(|e| format!("Could not load the catalog schemas: {e}"))?);
        self.schemas = Some(Rc::clone(&schemas));
        Ok(schemas)
    }

    pub fn open_plugin(&mut self, path: &Path) {
        self.last_plugin = path.to_string_lossy().into_owned();
        self.error_msg.clear();
        self.result_msg.clear();
        let schemas = match self.ensure_schemas() {
            Ok(schemas) => schemas,
            Err(message) => return self.notify(&message, true),
        };
        let (data_dir, bacup_dir) = (self.data_dir(), self.bacup_output_dir());
        let opened = CatalogSession::open(path, data_dir.as_deref(), bacup_dir.as_deref(), &self.extra_master_dirs, None, schemas);
        let session = match opened {
            Ok(session) => session,
            Err(error) => return self.notify(&format!("Could not open the plugin: {error}"), true),
        };
        let plugin = session.plugin.clone();
        let missing = session.missing_masters().len();
        self.loaded_plugins = std::iter::once(plugin.clone()).chain(session.masters.iter().filter(|m| m.path.is_some()).map(|m| m.name.clone())).collect();
        self.feature = feature_names(&session).into_iter().next().unwrap_or_default();
        self.session = Some(session);
        self.wb.reset_for_new_plugin();
        self.load_feature();
        self.forms = None;
        self.forms_job = None;
        self.picker = Picker::new();
        self.sync_picker_plugins();
        self.pending_pick = None;
        self.problems.clear();
        weapon_model_swaps::EXTENSION.set_world(None);
        self.mesh_version = None;
        weapon_model_swaps::EXTENSION.set_mesh_files(None::<Vec<String>>);
        self.refresh_assets();
        self.select_section("");
        self.result_msg = format!("{plugin} opened.");
        if missing > 0 {
            self.result_msg += &format!(" {missing} master(s) not found; use Masters -> Add folder.");
        }
        self.start_forms_load();
    }

    fn sync_picker_plugins(&mut self) {
        let Some(session) = &self.session else { return };
        self.picker.set_plugins(LoadedPlugins {
            own: session.plugin.clone(),
            masters: session.masters.iter().map(|m| m.name.clone()).collect(),
            loaded: self.loaded_plugins.clone(),
        });
    }

    fn start_forms_load(&mut self) {
        let (Some(loader), Some(session)) = (self.forms_loader.clone(), &self.session) else { return };
        let mut master_dirs: Vec<PathBuf> = Vec::new();
        for dir in session.masters.iter().filter_map(|m| m.path.as_ref()?.parent()) {
            if !master_dirs.iter().any(|known| known == dir) {
                master_dirs.push(dir.to_path_buf());
            }
        }
        let request = FormsRequest { plugin: session.plugin_path.clone(), data_dir: self.data_dir(), master_dirs };
        let features = feature_names(session);
        self.status_msg = format!("Loading records of {}...", session.plugin);
        self.forms_job = Some(BackgroundJob::spawn("Record search", move |_| {
            let loaded = loader(&request)?;
            // Masters load lazily and the first lookup in each takes seconds; pay that here, off the UI thread.
            for extension in features.iter().filter_map(|f| extension_for(f)) {
                extension.warm(&*loaded.forms);
            }
            Ok(loaded)
        }));
    }

    /// Saves everything; true only if nothing is left unsaved (a partial save must not let the guarded action discard the rest).
    fn save_all_settled(&mut self) -> bool {
        self.save(true);
        !self.has_unsaved_changes()
    }

    /// Takes in the finished record index and the section action the picker answered.
    pub fn poll(&mut self) {
        if self.forms_job.as_ref().is_some_and(|job| !job.is_running())
            && let Some(mut job) = self.forms_job.take()
            && let Some(result) = job.take_result()
        {
            match result {
                Ok(loaded) => {
                    self.forms = Some(loaded.forms);
                    self.wb.forms_generation += 1;
                    weapon_model_swaps::EXTENSION.set_world(loaded.weapon_world);
                }
                Err(message) => self.notify(&format!("Record search unavailable: {message}"), true),
            }
        }
        self.sync_mesh_files();
        let picked = self.picked.borrow_mut().take();
        if let (Some(key), Some(pending)) = (picked.filter(|k| !k.is_empty()), self.pending_pick.take()) {
            self.run_section_action(&pending.id, &pending.section, Some(&key));
        }
    }

    pub fn add_master_folder(&mut self, path: &Path) {
        let Some(session) = self.session.as_mut() else { return };
        if path.as_os_str().is_empty() {
            return;
        }
        session.add_master_folder(path);
        if !self.extra_master_dirs.iter().any(|known| known == path) {
            self.extra_master_dirs.push(path.to_path_buf());
        }
        self.refresh_assets();
        self.start_forms_load();
    }

    pub fn load_plugin_for_picking(&mut self, path: &Path) {
        if path.as_os_str().is_empty() {
            return;
        }
        let file = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let Some(forms) = self.forms.as_mut() else { return };
        match forms.load_more(path) {
            Some(name) => {
                if !self.loaded_plugins.iter().any(|known| known.eq_ignore_ascii_case(&name)) {
                    self.loaded_plugins.push(name.clone());
                }
                self.sync_picker_plugins();
                self.wb.forms_generation += 1;
                self.notify(&format!("{name} loaded: its records can be picked now."), false);
            }
            None => self.notify(&format!("Could not load {file}: this record source cannot load more plugins."), true),
        }
    }

    pub fn select_feature(&mut self, name: &str) {
        self.feature = name.to_owned();
        self.load_feature();
        self.select_section("");
    }

    fn load_feature(&mut self) {
        if let Some(session) = self.session.as_mut()
            && !self.feature.is_empty()
            && let Err(error) = session.feature(&self.feature)
        {
            self.error_msg = error.to_string();
        }
    }

    pub fn select_section(&mut self, section: &str) {
        self.section = section.to_owned();
        self.wb.reset_selection();
        self.new_key.clear();
        self.force_tab = true;
    }

    pub fn goto_problem(&mut self, problem: &Problem) {
        self.select_feature(&problem.feature);
        self.select_section(problem.section.as_deref().unwrap_or(""));
        if let Some(key) = &problem.key {
            self.wb.select_row(key);
        }
    }

    fn take_workbench_error(&mut self) {
        if !self.wb.error.is_empty() {
            self.error_msg = std::mem::take(&mut self.wb.error);
        }
    }

    fn report<T>(&mut self, outcome: Result<T, impl std::fmt::Display>) {
        if let Err(error) = outcome {
            self.error_msg = error.to_string();
        }
    }

    pub fn override_row(&mut self, section: &str, row: &Row) {
        let Some(doc) = self.session.as_mut().and_then(|s| s.feature(&self.feature).ok()) else { return };
        let outcome = self.wb.override_row(doc, section, row);
        self.report(outcome);
    }

    pub fn remove_row(&mut self, section: &str, row: &Row) {
        let Some(doc) = self.session.as_mut().and_then(|s| s.feature(&self.feature).ok()) else { return };
        let outcome = self.wb.remove_row(doc, section, row);
        self.report(outcome);
    }

    pub fn revert_row(&mut self, section: &str, row: &Row) {
        let Some(doc) = self.session.as_mut().and_then(|s| s.feature(&self.feature).ok()) else { return };
        let outcome = doc.revert(section, &row.key);
        self.report(outcome);
    }

    pub fn edit_entry(&mut self, section: &str, row: &Row, new_entry: Value) {
        let Some(doc) = self.session.as_mut().and_then(|s| s.feature(&self.feature).ok()) else { return };
        let outcome = self.wb.edit_entry(doc, section, row, new_entry);
        self.report(outcome);
    }

    pub fn new_entry(&mut self, section: &str, map_key: &str) -> Option<String> {
        let envelope = self.schemas.as_ref()?.envelope.clone();
        let doc = self.session.as_mut()?.feature(&self.feature).ok()?;
        let key = self.wb.new_entry(doc, section, map_key, &envelope);
        self.take_workbench_error();
        key
    }

    pub fn validate(&mut self) -> Vec<Problem> {
        let Some(session) = self.session.as_mut() else { return Vec::new() };
        let mut targets: Vec<String> = session.dirty_features().into_iter().map(str::to_owned).collect();
        if targets.is_empty() && !self.feature.is_empty() {
            targets.push(self.feature.clone());
        }
        let forms = self.forms.as_deref();
        let mut found = Vec::new();
        for name in &targets {
            if let Ok(doc) = session.feature(name) {
                found.extend(problems_of(doc, forms));
            }
        }
        let blocking = found.iter().filter(|p| p.blocking).count();
        if blocking > 0 {
            self.error_msg = format!("{blocking} problem(s) found.");
        } else {
            self.error_msg.clear();
            self.result_msg =
                if found.is_empty() { "No problems found.".to_owned() } else { format!("No problems found; {} warning(s).", found.len()) };
        }
        self.problems = found.clone();
        found
    }

    /// Nothing is written while any problem is blocking.
    pub fn save(&mut self, everything: bool) -> Vec<PathBuf> {
        let Some(session) = self.session.as_mut() else { return Vec::new() };
        let targets: Vec<String> = if everything {
            session.dirty_features().into_iter().map(str::to_owned).collect()
        } else {
            session.loaded(&self.feature).filter(|doc| doc.dirty()).map(|doc| doc.name.clone()).into_iter().collect()
        };
        if targets.is_empty() {
            self.result_msg = "Nothing to save.".into();
            return Vec::new();
        }
        let forms = self.forms.as_deref();
        let found: Vec<Problem> = targets.iter().filter_map(|name| session.loaded(name)).flat_map(|doc| problems_of(doc, forms)).collect();
        let blocking = found.iter().filter(|p| p.blocking).count();
        self.problems = found;
        if blocking > 0 {
            self.error_msg = format!("Not saved: {blocking} problem(s) to fix first.");
            return Vec::new();
        }
        // `CatalogSession::save` validates and guards with the session's own index.
        session.forms = self.forms.take();
        let mut saved = Vec::new();
        let mut failure = None;
        for name in &targets {
            match session.save(name) {
                Ok(path) => saved.push(path),
                Err(error) => {
                    failure = Some(format!("Could not save {name}: {error}"));
                    break;
                }
            }
        }
        self.forms = session.forms.take();
        if let Some(message) = failure {
            self.error_msg = message;
            return saved;
        }
        self.error_msg.clear();
        let names: Vec<String> = saved.iter().filter_map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned())).collect();
        self.result_msg = if saved.is_empty() { "Nothing to save.".into() } else { format!("Saved {}", names.join(", ")) };
        saved
    }

    /// Runs a section action; `picked` is the FormKey the picker returned for an `ActionPick` action.
    pub fn run_section_action(&mut self, id: &str, section: &str, picked: Option<&str>) {
        let Some(extension) = extension_for(&self.feature) else { return };
        let full = picked.map_or_else(|| id.to_owned(), |key| format!("{id}:{key}"));
        let Some(doc) = self.session.as_mut().and_then(|s| s.feature(&self.feature).ok()) else { return };
        let ActionResult { select, notice } = extension.run_section_action(&full, doc, section, self.forms.as_deref());
        if let Some(key) = select {
            self.wb.select_row(&key);
        }
        if let Some((message, error)) = notice {
            self.notify(&message, error);
        }
    }

    pub fn start_action(&mut self, id: &str, section: &str) {
        let action = self.current_doc().and_then(|doc| extension_for(&doc.name)?.section_actions(doc, section).into_iter().find(|a| a.id == id));
        if let Some(action) = action {
            self.start_section_action(&action, section);
        }
    }

    fn start_section_action(&mut self, action: &SectionAction, section: &str) {
        let (Some(extension), Some(doc)) = (extension_for(&self.feature), self.current_doc()) else { return };
        let (signatures, source): (&[&str], Option<SearchOverride>) = match action.pick {
            ActionPick::None => return self.run_section_action(&action.id, section, None),
            ActionPick::Form(signatures) => (signatures, None),
            ActionPick::Candidates => {
                let rows = extension.action_candidates(&action.id, doc, self.forms.as_deref(), "", usize::MAX);
                // The picker's search box filters on the key and the EditorID in front of " [".
                let source: SearchOverride = Box::new(move |text, _, limit| {
                    let needle = text.to_lowercase();
                    let matches = |key: &str, label: &str| {
                        let name = label.trim_start_matches("* ").split(" [").next().unwrap_or("");
                        needle.is_empty() || name.to_lowercase().contains(&needle) || key.to_lowercase().contains(&needle)
                    };
                    rows.iter().filter(|(key, label)| matches(key, label)).take(limit).cloned().collect()
                });
                (&[], Some(source))
            }
        };
        let slot = Rc::clone(&self.picked);
        self.pending_pick = Some(PendingPick { id: action.id.clone(), section: section.to_owned() });
        self.picker.open(signatures, Box::new(move |key| *slot.borrow_mut() = Some(key)), "", source);
    }

    fn draw_footer_lines(&mut self, ui: &Ui) {
        chrome::draw_footer(ui, &mut self.error_msg, &self.result_msg, None::<&BackgroundJob<()>>);
    }

    pub fn draw(&mut self, ui: &Ui) {
        self.poll();
        self.draw_top_bar(ui);
        ui.separator();
        self.draw_guides(ui);
        if self.session.is_none() {
            if self.forms_job.is_none() {
                ui.text_wrapped(
                    "Open your plugin to edit its Tales catalogs. Entries from its masters are shown merged with yours; only your plugin's own layer is saved.",
                );
            }
            self.draw_guard(ui);
            return;
        }
        self.load_feature();
        self.draw_about(ui);
        if self.current_doc().is_some() {
            self.draw_sections(ui);
            let section = self.section.clone();
            let kind = self.current_doc().and_then(|doc| doc.section_kind(&section).ok());
            if section == SETTINGS_TAB {
                self.draw_settings(ui);
            } else if kind == Some(SectionKind::Opaque) {
                self.draw_opaque(ui, &section);
            } else {
                self.draw_toolbar(ui, &section);
                self.draw_workbench(ui, &section);
            }
            self.draw_popout(ui, &section);
        }
        self.draw_overlays(ui);
        self.take_workbench_error();
    }

    fn draw_top_bar(&mut self, ui: &Ui) {
        if action_button(ui, "Open plugin...", false, 0.0, 0.0, "", true) {
            self.request_open();
        }
        ui.same_line();
        ui.text(self.session.as_ref().map_or("no plugin", |s| s.plugin.as_str()));
        if self.forms_job.is_some() {
            ui.same_line();
            ui.text_disabled(&self.status_msg);
        }
        ui.same_line();
        let highlight = self.guides_open.then(|| ui.push_style_color(StyleColor::Button, ui.style_color(StyleColor::ButtonActive)));
        if ui.button("Guides##catalog_guides_toggle") {
            self.guides_open = !self.guides_open;
        }
        drop(highlight);
        ui.set_item_tooltip("How to make your own content for the converted mods, such as backpack skins and flairs.");
        let Some(session) = &self.session else { return };
        let masters: Vec<MasterInfo> = session.masters.clone();
        let missing = masters.iter().filter(|m| m.path.is_none()).count();
        ui.same_line();
        if ui.button(format!("Masters ({}/{})##catalog_masters", masters.len() - missing, masters.len())) {
            ui.open_popup(MASTERS_POPUP);
        }
        if missing > 0 {
            ui.same_line();
            ui.text_colored(semantic_color(ui, "warning"), format!("{missing} missing"));
        }
        self.draw_masters_popup(ui, &masters);
        ui.same_line();
        self.draw_feature_combo(ui);
        self.draw_about_button(ui);
        ui.same_line();
        if ui.button("Validate") {
            self.validate();
        }
        ui.same_line();
        let dirty = self.current_doc().is_some_and(|doc| doc.dirty());
        if action_button(ui, "Save", true, 0.0, 0.0, "", dirty) {
            self.save(false);
        }
        ui.same_line();
        if action_button(ui, "Save all", false, 0.0, 0.0, "", self.has_unsaved_changes()) {
            self.save(true);
        }
    }

    fn feature_label(&self, name: &str) -> String {
        match self.document(name).map(|doc| (doc.edit_count(), doc.dirty())) {
            Some((count, dirty)) if count > 0 => format!("{name}  ({}{count})", if dirty { "* " } else { "" }),
            _ => name.to_owned(),
        }
    }

    fn draw_feature_combo(&mut self, ui: &Ui) {
        ui.text("Feature");
        ui.same_line();
        ui.set_next_item_width(scaled(ui, 260.0));
        let names = self.session.as_ref().map(feature_names).unwrap_or_default();
        let options = ComboBoxOptions::default().height(ComboBoxHeight::Large);
        let mut chosen = None;
        if let Some(_combo) = ui.begin_combo_with_flags("##catalog_feature", self.feature_label(&self.feature), options) {
            for name in &names {
                if ui.selectable_config(format!("{}##feature_{name}", self.feature_label(name))).selected(*name == self.feature).build() && *name != self.feature {
                    chosen = Some(name.clone());
                }
            }
        }
        if let Some(name) = chosen {
            self.select_feature(&name);
        }
    }

    fn draw_masters_popup(&mut self, ui: &Ui, masters: &[MasterInfo]) {
        let Some(_popup) = ui.begin_popup(MASTERS_POPUP) else { return };
        for master in masters {
            match &master.path {
                Some(path) => {
                    ui.text(&master.name);
                    ui.same_line();
                    ui.text_disabled(path.to_string_lossy());
                }
                None => ui.text_colored(semantic_color(ui, "error"), format!("{}  (not found)", master.name)),
            }
        }
        ui.separator();
        if ui.button("Add folder...")
            && let Some(folder) = pick_folder("Folder with master plugins", "")
        {
            self.add_master_folder(&folder);
        }
        if self.forms.is_some() {
            ui.same_line();
            if ui.button("Load plugin for picking...") {
                let default = self.data_dir().map(|d| d.to_string_lossy().into_owned()).unwrap_or_default();
                if let Some(path) = pick_file("Load another plugin for picking records", &PLUGIN_FILTERS, &default) {
                    self.load_plugin_for_picking(&path);
                }
            }
            ui.set_item_tooltip("Add any other plugin (SeventySix.esm, another mod) so its records can be picked.");
        }
    }

    fn draw_about_button(&mut self, ui: &Ui) {
        let paragraphs = self.current_doc().map(|doc| about_paragraphs(doc.schema())).unwrap_or_default();
        if paragraphs.is_empty() {
            return;
        }
        ui.same_line();
        let label = format!("About {}##catalog_about_toggle", self.feature);
        let highlight = self.about_open.then(|| ui.push_style_color(StyleColor::Button, ui.style_color(StyleColor::ButtonActive)));
        if ui.button(label) {
            self.about_open = !self.about_open;
        }
        drop(highlight);
        ui.set_item_tooltip("What this feature does in game and how its entries work.");
        if self.about.as_ref().is_none_or(|(feature, _)| *feature != self.feature) {
            self.about = Some((self.feature.clone(), Markdown::new(&paragraphs.join("\n\n"))));
        }
    }

    fn draw_about(&mut self, ui: &Ui) {
        let Some((feature, markdown)) = &self.about else { return };
        if !self.about_open || *feature != self.feature {
            return;
        }
        ui.child_window("##catalog_about").size([0.0, scaled(ui, 170.0)]).child_flags(ChildFlags::BORDERS).build(ui, || {
            markdown.draw(ui);
        });
    }

    fn draw_guides(&self, ui: &Ui) {
        if !self.guides_open {
            return;
        }
        ui.child_window("##catalog_guides").size([0.0, scaled(ui, 420.0)]).child_flags(ChildFlags::BORDERS).build(ui, || {
            if let Some(_bar) = ui.tab_bar("##catalog_guide_tabs") {
                for (title, markdown) in &self.guides {
                    if let Some(_tab) = ui.tab_item(title) {
                        markdown.draw(ui);
                    }
                }
            }
        });
    }

    fn draw_sections(&mut self, ui: &Ui) {
        let Some(doc) = self.current_doc() else { return };
        let mut names: Vec<String> = doc.sections().iter().map(|s| (*s).to_owned()).collect();
        names.push(SETTINGS_TAB.to_owned());
        if !names.contains(&self.section) {
            self.section = names[0].clone();
        }
        let mut clicked = None;
        if let Some(_bar) = ui.tab_bar("##catalog_sections") {
            for name in &names {
                let flags = if *name == self.section && self.force_tab { TabItemFlags::SET_SELECTED } else { TabItemFlags::NONE };
                if ui.tab_item_with_flags(format!("{name}##tab"), None, flags).is_some() && *name != self.section {
                    clicked = Some(name.clone());
                }
            }
        }
        if let Some(name) = clicked {
            self.select_section(&name);
        }
        self.force_tab = false;
        let description = self.current_doc().map(|doc| section_description(doc, &self.section)).unwrap_or_default();
        if !description.is_empty() {
            ui.text_wrapped(description);
        }
    }

    fn draw_opaque(&self, ui: &Ui, section: &str) {
        ui.text_disabled("This section has no editable shape here; shown read-only.");
        let entries: Vec<Value> = self.current_doc().and_then(|doc| doc.rows(section).ok()).unwrap_or_default().into_iter().map(|row| row.entry).collect();
        ui.text_wrapped(json_text(&Value::Array(entries)));
    }

    fn draw_toolbar(&mut self, ui: &Ui, section: &str) {
        let Some(doc) = self.current_doc() else { return };
        let is_map = doc.section_kind(section).ok() == Some(SectionKind::Map);
        let has_records = self.forms.as_deref().and_then(|f| f.plugin_records()).is_some();
        let actions: Vec<SectionAction> = extension_for(&doc.name)
            .map(|e| e.section_actions(doc, section))
            .unwrap_or_default()
            .into_iter()
            .filter(|a| has_records || !a.needs_plugin_records)
            .collect();
        if is_map {
            ui.set_next_item_width(scaled(ui, 180.0));
            ui.input_text("##catalog_new_key", &mut self.new_key).hint("name of the new entry").build();
            ui.same_line();
        }
        if ui.button("New entry") {
            let name = self.new_key.clone();
            if self.new_entry(section, &name).is_some() {
                self.new_key.clear();
            }
        }
        for action in &actions {
            ui.same_line();
            if ui.button(format!("{}##action_{}", action.label, action.id)) {
                self.start_section_action(action, section);
            }
            if !action.tooltip.is_empty() {
                ui.set_item_tooltip(&action.tooltip);
            }
        }
    }

    fn draw_workbench(&mut self, ui: &Ui, section: &str) {
        let Self { session, wb, forms, picker, assets, panes, problems, feature, .. } = self;
        let Some(session) = session.as_mut() else { return };
        let schemas = Rc::clone(session.schemas());
        let Ok(doc) = session.feature(feature) else { return };
        let forms = forms.as_deref();
        let mut env = Env { forms, envelope: &schemas.envelope, picker, assets: assets.as_mut() };

        let avail = ui.content_region_avail();
        let line = ui.frame_height_with_spacing();
        let problems_height = if problems.is_empty() { 0.0 } else { scaled(ui, 130.0) };
        let mut height = (avail[1] - line - problems_height).max(scaled(ui, 120.0));
        let narrow = avail[0] < scaled(ui, NARROW_WIDTH);
        let spacing = ui.clone_style().item_spacing()[0];
        let docked = !wb.popped_out;
        let bars = f32::from(u8::from(!narrow)) + f32::from(u8::from(docked));
        let usable = (avail[0] - bars * (scaled(ui, SPLITTER_WIDTH) + 2.0 * spacing)).max(1.0);
        let left = if narrow { 0.0 } else { usable * panes.browser as f32 };
        let right = if docked { usable * panes.inspector as f32 } else { 0.0 };
        if narrow {
            wb.draw_browser_combo(ui, doc, section, forms);
            height -= line;
        } else {
            ui.child_window("##catalog_browser").size([left, height]).child_flags(ChildFlags::BORDERS).build(ui, || {
                wb.draw_browser(ui, doc, section, forms, 0.0);
            });
            splitter(ui, panes, "browser", height, usable);
        }
        let middle = if docked { (usable - left - right).max(1.0) } else { ui.content_region_avail()[0] };
        ui.child_window("##catalog_centre").size([middle, height]).child_flags(ChildFlags::BORDERS).build(ui, || {
            wb.draw_centre(ui, doc, section, &mut env);
        });
        if docked {
            splitter(ui, panes, "inspector", height, usable);
            ui.child_window("##catalog_inspector").size([0.0, height]).child_flags(ChildFlags::BORDERS).build(ui, || {
                wb.draw_inspector(ui, doc, section, &mut env);
            });
        }
        wb.draw_status_bar(ui, doc, section, forms);
        if problems.is_empty() {
            return;
        }
        let mut goto = None;
        ui.child_window("##catalog_problems").size([0.0, problems_height]).child_flags(ChildFlags::BORDERS).build(ui, || {
            goto = draw_problems(ui, problems);
        });
        if let Some(problem) = goto {
            self.goto_problem(&problem);
        }
    }

    fn draw_popout(&mut self, ui: &Ui, section: &str) {
        let Self { session, wb, forms, picker, assets, feature, .. } = self;
        if !wb.popped_out {
            return;
        }
        let Some(session) = session.as_mut() else { return };
        let schemas = Rc::clone(session.schemas());
        let doc = session.feature(feature).ok();
        let mut env = Env { forms: forms.as_deref(), envelope: &schemas.envelope, picker, assets: assets.as_mut() };
        wb.draw_popout_window(ui, doc, section, &mut env);
    }

    fn draw_settings(&mut self, ui: &Ui) {
        let Self { session, wb, forms, picker, assets, settings_state, feature, .. } = self;
        let Some(session) = session.as_mut() else { return };
        let schemas = Rc::clone(session.schemas());
        let Ok(doc) = session.feature(feature) else { return };
        let settings_schema = doc.settings_schema();
        let properties = settings_schema.get("properties").and_then(Value::as_object).cloned().unwrap_or_default();
        let entries = doc.settings();
        if ui.button("View JSON##settings") {
            let all: Map<String, Value> = entries.iter().map(|s| (s.name.clone(), s.value.clone())).collect();
            wb.json.show(&format!("{} settings", doc.name), &Value::Object(all));
        }
        let mut changes: Vec<(String, Value)> = Vec::new();
        let mut reverts: Vec<String> = Vec::new();
        {
            let section_keys = |name: &str| doc.section_keys(name).unwrap_or_default();
            let mut ctx = RenderContext {
                cx: Ctx { schema: doc.schema(), envelope: &schemas.envelope },
                forms: forms.as_deref(),
                picker,
                assets: assets.as_mut(),
                section_keys: &section_keys,
                read_only: false,
                state: settings_state,
            };
            let empty = json!({});
            for setting in &entries {
                let _id = ui.push_id(setting.name.as_str());
                let _muted = (!setting.yours).then(|| ui.push_style_color(StyleColor::Text, semantic_color(ui, "muted")));
                let node = properties.get(&setting.name).unwrap_or(&empty);
                let label = node.get("title").and_then(Value::as_str).filter(|t| !t.is_empty()).map_or_else(|| humanize(&setting.name), str::to_owned);
                let drawn = draw_value(ui, &label, node, &setting.value, &mut ctx, &format!("setting.{}", setting.name));
                drop(_muted);
                if let Some(new) = drawn {
                    changes.push((setting.name.clone(), new));
                }
                ui.same_line();
                ui.text_disabled(if setting.yours { "yours".to_owned() } else { format!("from {}", setting.source) });
                if setting.yours {
                    ui.same_line();
                    if ui.small_button("Revert") {
                        reverts.push(setting.name.clone());
                    }
                }
            }
        }
        for (name, value) in changes {
            doc.set_setting(&name, value);
        }
        for name in reverts {
            doc.revert_setting(&name);
        }
    }

    fn draw_overlays(&mut self, ui: &Ui) {
        let Self { session, wb, forms, picker, assets, feature, .. } = self;
        picker.draw(ui, forms.as_deref());
        if let Some(assets) = assets {
            assets.draw(ui);
        }
        let doc = session.as_mut().and_then(|s| s.feature(feature).ok());
        wb.draw_popups(ui, doc);
        self.draw_guard(ui);
    }

    fn draw_guard(&mut self, ui: &Ui) {
        if std::mem::take(&mut self.open_guard) {
            ui.open_popup(GUARD_POPUP);
        }
        let Some(_popup) = ui.begin_modal_popup_config(GUARD_POPUP).flags(WindowFlags::ALWAYS_AUTO_RESIZE).begin() else { return };
        ui.text("You have unsaved catalog changes.");
        let mut choice = None;
        if ui.button("Save all and continue") {
            choice = Some(GuardChoice::SaveAll);
        }
        ui.same_line();
        if ui.button("Discard and continue") {
            choice = Some(GuardChoice::Discard);
        }
        ui.same_line();
        if ui.button("Cancel") {
            choice = Some(GuardChoice::Cancel);
        }
        let Some(choice) = choice else { return };
        let proceed = match choice {
            GuardChoice::SaveAll => self.save_all_settled(),
            GuardChoice::Discard => true,
            GuardChoice::Cancel => false,
        };
        if proceed || matches!(choice, GuardChoice::Cancel) {
            let action = self.guarded_action.take();
            ui.close_current_popup();
            if let Some(action) = action.filter(|_| proceed) {
                action(self);
            }
        }
    }
}

fn splitter(ui: &Ui, panes: &mut Panes, which: &str, height: f32, usable: f32) {
    ui.same_line();
    let start = ui.cursor_screen_pos();
    let width = scaled(ui, SPLITTER_WIDTH);
    ui.invisible_button(format!("##split_{which}"), [width, height]);
    let active = ui.is_item_active();
    if active || ui.is_item_hovered() {
        ui.set_mouse_cursor(Some(MouseCursor::ResizeEW));
    }
    let color = ui.style_color(if active { StyleColor::SeparatorActive } else { StyleColor::Separator });
    let middle = start[0] + width / 2.0;
    ui.get_window_draw_list().add_line([middle, start[1]], [middle, start[1] + height], color).thickness(2.0).build();
    if active {
        panes.drag(which, f64::from(ui.io().mouse_delta()[0]), f64::from(usable));
    }
    ui.same_line();
}

/// Returns the problem the author clicked.
fn draw_problems(ui: &Ui, problems: &mut Vec<Problem>) -> Option<Problem> {
    ui.text_colored(semantic_color(ui, "error"), format!("{} problem(s)", problems.len()));
    ui.same_line();
    if ui.small_button("Clear") {
        problems.clear();
        return None;
    }
    let mut goto = None;
    for (index, problem) in problems.iter().enumerate() {
        let parts = [Some(problem.feature.as_str()), problem.section.as_deref(), problem.key.as_deref()];
        let place = parts.into_iter().flatten().filter(|p| !p.is_empty()).collect::<Vec<_>>().join(" / ");
        let warning = if problem.blocking { "" } else { "(warning) " };
        if ui.selectable(format!("{warning}{place}: {}##problem{index}", problem.message)) {
            goto = Some(problem.clone());
        }
    }
    goto
}

impl ToolWindow for CatalogEditorTool {
    fn id(&self) -> &'static str {
        TOOL_ID
    }

    fn title(&self) -> &str {
        TOOL_TITLE
    }

    fn default_size(&self) -> [f32; 2] {
        [1500.0, 860.0]
    }

    fn draw_content(&mut self, ui: &Ui) {
        self.draw(ui);
    }

    fn settings(&self) -> Value {
        self.collect_settings()
    }

    fn cleanup(&mut self) {
        self.forms_job = None;
        self.assets = None;
    }

    fn draw_footer(&mut self, ui: &Ui) {
        self.draw_footer_lines(ui);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_plugin(path: &Path) {
        let mut bytes = b"TES4".to_vec();
        bytes.extend([0u8; 20]);
        std::fs::write(path, bytes).unwrap();
    }

    fn open_tool(dir: &Path, names: &[&str]) -> CatalogEditorTool {
        let mut tool = CatalogEditorTool::new(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../resource/catalog_schemas"));
        for name in names {
            write_plugin(&dir.join(name));
            tool.open_plugin(&dir.join(name));
        }
        tool
    }

    fn rows_of(tool: &mut CatalogEditorTool, section: &str) -> Rc<Vec<Row>> {
        let doc = tool.session.as_ref().unwrap().loaded(&tool.feature).unwrap();
        tool.wb.rows(doc, section)
    }

    #[test]
    fn opening_a_second_plugin_does_not_reuse_the_first_ones_rows() {
        let dir = tempfile::tempdir().unwrap();
        let mut tool = open_tool(dir.path(), &["A.esp"]);
        let section = tool.session.as_ref().unwrap().loaded(&tool.feature).unwrap().sections()[0].to_owned();
        let first = rows_of(&mut tool, &section);
        write_plugin(&dir.path().join("B.esp"));
        tool.open_plugin(&dir.path().join("B.esp"));
        let second = rows_of(&mut tool, &section);
        assert!(!Rc::ptr_eq(&first, &second));
    }

    #[test]
    fn record_index_arrival_invalidates_problems_and_names() {
        let dir = tempfile::tempdir().unwrap();
        let mut tool = open_tool(dir.path(), &["A.esp"]);
        let doc = tool.session.as_ref().unwrap().loaded(&tool.feature).unwrap();
        let before = tool.wb.problems(doc, None);
        assert!(Rc::ptr_eq(&before, &tool.wb.problems(doc, None)));
        tool.wb.forms_generation += 1;
        assert!(!Rc::ptr_eq(&before, &tool.wb.problems(doc, None)));
    }

    #[test]
    fn failed_open_keeps_the_old_session_and_its_label() {
        let dir = tempfile::tempdir().unwrap();
        let mut tool = open_tool(dir.path(), &["A.esp"]);
        tool.open_plugin(&dir.path().join("Missing.esp"));
        assert_eq!(tool.session.as_ref().unwrap().plugin, "A.esp");
    }

    #[test]
    fn save_all_guard_proceeds_only_when_nothing_is_left_unsaved() {
        let dir = tempfile::tempdir().unwrap();
        let mut tool = open_tool(dir.path(), &["A.esp"]);
        assert!(tool.save_all_settled());
        let broken = json!({"actor": "Mod.esp:000900", "home": 5, "species": "cat"});
        tool.session.as_mut().unwrap().feature("Pets").unwrap().set_entry("pets", broken, None).unwrap();
        assert!(tool.has_unsaved_changes());
        assert!(!tool.save_all_settled(), "a blocked save leaves changes, so the guard must not proceed");
    }

    #[test]
    fn splitters_cannot_squeeze_the_table_away() {
        let mut panes = Panes::DEFAULT;
        panes.drag("inspector", -10_000.0, 1000.0);
        panes.drag("browser", 10_000.0, 1000.0);
        assert!(panes.browser + panes.inspector <= 0.81);
        assert!(panes.inspector >= 0.2);
    }

    #[test]
    fn game_data_dir_needs_an_existing_data_folder() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_string_lossy().into_owned();
        assert_eq!(game_data_dir(&root), None);
        std::fs::create_dir(dir.path().join("Data")).unwrap();
        assert_eq!(game_data_dir(&root), Some(dir.path().join("Data")));
        assert_eq!(game_data_dir(""), None);
    }
}
