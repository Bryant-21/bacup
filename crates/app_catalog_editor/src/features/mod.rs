//! An extension is registered under the feature's name (the schema file's stem). Every hook is optional;
//! a feature without one gets the workbench's generic views.

pub mod leveled_form;
pub mod leveled_lists;
pub mod simple_checks;
pub mod weapon_model_swaps;

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::sync::{Once, RwLock};

use serde_json::Value;
use ui_kit::dear_app::imgui::Ui;

use crate::forms::FormSource;
use crate::model::{FeatureDocument, Problem, Row};
use crate::render::RenderContext;

/// What the host does before it runs a section action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionPick {
    /// Run straight away.
    None,
    /// Open the record picker limited to these signatures; the picked FormKey follows the id after a `:`.
    Form(&'static [&'static str]),
    /// Open the picker over `FeatureExtension::action_candidates`; the picked key follows the id after a `:`.
    Candidates,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SectionAction {
    /// Passed back to `FeatureExtension::run_section_action`.
    pub id: String,
    pub label: String,
    pub tooltip: String,
    pub pick: ActionPick,
    /// Hidden unless the open load offers `FormSource::plugin_records`.
    pub needs_plugin_records: bool,
}

/// What a section action asks the host to show afterwards.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ActionResult {
    /// Row key to select.
    pub select: Option<String>,
    /// `(text, is_error)`.
    pub notice: Option<(String, bool)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Badge {
    pub text: String,
    /// A `semantic_color` role.
    pub role: String,
    pub tooltip: String,
}

impl Badge {
    pub fn new(text: impl Into<String>) -> Self {
        Self { text: text.into(), role: "muted".into(), tooltip: String::new() }
    }
}

/// A finding shown in the banner above the selected entry's table.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EntryProblem {
    pub message: String,
    /// It changes everything about the entry (a list handed to Fallout 4's roll).
    pub whole: bool,
    /// Index into the entry's main list, to link to.
    pub item: Option<usize>,
    /// Index into that item's checks.
    pub check: Option<usize>,
    pub blocking: bool,
}

/// How "remove" reads for a feature whose removal means "Fallout 4 / Tales' default takes over".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoveWording {
    pub label: String,
    pub tooltip: String,
    pub removed_note: String,
}

/// Everything a hook needs about the selected entry, built once per frame by the workbench.
pub struct EntryView<'a> {
    pub doc: &'a FeatureDocument,
    pub section: &'a str,
    pub row: &'a Row,
    pub forms: Option<&'a dyn FormSource>,
    pub read_only: bool,
    /// The master the inherited entry comes from, empty for an added entry.
    pub master: &'a str,
    /// The selected item of the entry's main list.
    pub item: Option<usize>,
    names: RefCell<HashMap<String, String>>,
    requested_item: Cell<Option<Option<usize>>>,
    requested_tab: RefCell<Option<String>>,
    ctx: RefCell<Option<RenderContext<'a>>>,
}

impl<'a> EntryView<'a> {
    pub fn new(doc: &'a FeatureDocument, section: &'a str, row: &'a Row, forms: Option<&'a dyn FormSource>, read_only: bool, master: &'a str) -> Self {
        Self {
            doc,
            section,
            row,
            forms,
            read_only,
            master,
            item: None,
            names: RefCell::default(),
            requested_item: Cell::new(None),
            requested_tab: RefCell::default(),
            ctx: RefCell::default(),
        }
    }

    /// Attaches the workbench's render context so a hook can draw editors with `draw_value`.
    pub fn with_ctx(self, ctx: RenderContext<'a>) -> Self {
        *self.ctx.borrow_mut() = Some(ctx);
        self
    }

    /// Runs `draw` with the render context; `None` when the view was built without one.
    pub fn with_render<R>(&self, draw: impl FnOnce(&mut RenderContext<'a>) -> R) -> Option<R> {
        self.ctx.borrow_mut().as_mut().map(draw)
    }

    pub fn entry(&self) -> &Value {
        &self.row.entry
    }

    /// A FormKey's EditorID when the load has it, else the key itself.
    pub fn name_of(&self, key: &str) -> String {
        if key.is_empty() {
            return String::new();
        }
        self.names
            .borrow_mut()
            .entry(key.to_owned())
            .or_insert_with(|| {
                let described = self.forms.and_then(|forms| forms.describe(key)).filter(|d| !d.is_empty());
                described.map_or_else(|| key.to_owned(), |d| d.split(" [").next().unwrap_or("").to_owned())
            })
            .clone()
    }

    pub fn select_item(&self, index: Option<usize>) {
        self.requested_item.set(Some(index));
    }

    pub fn focus_tab(&self, title: &str) {
        *self.requested_tab.borrow_mut() = Some(title.to_owned());
    }

    /// `Some(selection)` when a hook asked to change the selected item this frame.
    pub fn take_item_request(&self) -> Option<Option<usize>> {
        self.requested_item.take()
    }

    pub fn take_tab_request(&self) -> Option<String> {
        self.requested_tab.borrow_mut().take()
    }
}

/// Draws a result or inspector tab; returns the new entry when the user changed it.
pub type Draw = fn(&Ui, &EntryView) -> Option<Value>;

/// The centre table's first tab: what the entry does.
#[derive(Clone, Copy)]
pub struct ResultView {
    pub title: &'static str,
    pub draw: Draw,
}

#[derive(Clone, Copy)]
pub struct InspectorTab {
    pub title: &'static str,
    pub draw: Draw,
}

pub trait FeatureExtension: Send + Sync {
    /// Buttons drawn beside "New entry" on `section`'s toolbar.
    fn section_actions(&self, _doc: &FeatureDocument, _section: &str) -> Vec<SectionAction> {
        Vec::new()
    }

    fn run_section_action(&self, _id: &str, _doc: &mut FeatureDocument, _section: &str, _forms: Option<&dyn FormSource>) -> ActionResult {
        ActionResult::default()
    }
    /// The picker rows `(key, label)` of an `ActionPick::Candidates` action, for the typed `text`.
    fn action_candidates(&self, _id: &str, _doc: &FeatureDocument, _forms: Option<&dyn FormSource>, _text: &str, _limit: usize) -> Vec<(String, String)> {
        Vec::new()
    }

    /// Extra findings for the validation panel; `blocking: false` for warnings that must not stop a save.
    fn problems(&self, _doc: &FeatureDocument, _forms: Option<&dyn FormSource>) -> Vec<Problem> {
        Vec::new()
    }

    /// Slow reads of the loaded plugins, run off the UI thread while a plugin opens.
    fn warm(&self, _forms: &dyn FormSource) {}

    fn draw_detail(&self, _ui: &Ui, _view: &EntryView) {}
    /// True when `draw_detail` draws something; the generic inspector shows the "In game" tab only then.
    fn has_detail(&self) -> bool {
        false
    }

    /// True when `draw_form` replaces the generic entry form for `section`.
    fn custom_form(&self, _doc: &FeatureDocument, _section: &str) -> bool {
        false
    }

    /// The entry form; only called when `custom_form` is true. Returns the new entry when changed.
    fn draw_form(&self, _ui: &Ui, _view: &EntryView) -> Option<Value> {
        None
    }

    /// The readable name the browser and header show; `None` uses the EditorID of the key or entry.
    fn entry_name(&self, _doc: &FeatureDocument, _section: &str, _row: &Row, _forms: Option<&dyn FormSource>) -> Option<String> {
        None
    }

    fn browser_badges(&self, _doc: &FeatureDocument, _section: &str, _row: &Row, _forms: Option<&dyn FormSource>) -> Vec<Badge> {
        Vec::new()
    }

    /// The header's verdict for the entry; `None` shows its layer status.
    fn status_badge(&self, _view: &EntryView) -> Option<Badge> {
        None
    }

    fn remove_wording(&self, _doc: &FeatureDocument, _section: &str) -> Option<RemoveWording> {
        None
    }

    /// (field, noun) of the list the layer strip counts; `None` picks the first list field.
    fn main_list(&self, _doc: &FeatureDocument, _section: &str) -> Option<(&'static str, &'static str)> {
        None
    }

    /// The confirmation shown before the author's first change to an inherited entry; `None`: the generic text.
    fn copy_notice(&self, _view: &EntryView, _new_entry: &Value) -> Option<String> {
        None
    }

    fn has_situation(&self, _doc: &FeatureDocument, _section: &str) -> bool {
        false
    }

    /// The situation bar above the result table; only called when `has_situation` is true.
    fn draw_situation(&self, _ui: &Ui, _view: &EntryView) {}

    fn result_view(&self, _doc: &FeatureDocument, _section: &str) -> Option<ResultView> {
        None
    }

    /// Tabs that replace the inspector's generic "Fields" tab.
    fn inspector_tabs(&self, _view: &EntryView) -> Vec<InspectorTab> {
        Vec::new()
    }

    fn sentence(&self, _view: &EntryView) -> String {
        String::new()
    }

    /// The banner's findings for the entry; `None` takes them from `problems` by key.
    fn entry_problems(&self, _view: &EntryView) -> Option<Vec<EntryProblem>> {
        None
    }

    /// One line for an item of a list field in the diff views; `None` uses the generic text.
    fn describe_item(&self, _doc: &FeatureDocument, _section: &str, _field: &str, _item: &Value, _name_of: &dyn Fn(&str) -> String) -> Option<String> {
        None
    }
}

static REGISTRY: RwLock<BTreeMap<String, &'static dyn FeatureExtension>> = RwLock::new(BTreeMap::new());
static BUILTIN: Once = Once::new();

pub fn register(feature: &str, extension: &'static dyn FeatureExtension) {
    REGISTRY.write().unwrap_or_else(|e| e.into_inner()).insert(feature.to_owned(), extension);
}

fn register_builtin() {
    leveled_lists::register_extension();
    use simple_checks::{camp_emotes_reputation as camp, diseases, food_spoilage, gold_bullion, npc_stats, perk_cards};

    register("NpcStats", &npc_stats::NpcStats);
    register("PerkCards", &perk_cards::PerkCards);
    register("Diseases", &diseases::Diseases);
    register("GoldBullion", &gold_bullion::GoldBullion);
    register("FoodSpoilage", &food_spoilage::FoodSpoilage);
    register("CampWallpapers", &camp::CampWallpapers);
    register("Emotes", &camp::Emotes);
    register("Reputation", &camp::Reputation);
    register(weapon_model_swaps::FEATURE, &*weapon_model_swaps::EXTENSION);
}

pub fn extension_for(feature: &str) -> Option<&'static dyn FeatureExtension> {
    BUILTIN.call_once(register_builtin);
    REGISTRY.read().unwrap_or_else(|e| e.into_inner()).get(feature).copied()
}
