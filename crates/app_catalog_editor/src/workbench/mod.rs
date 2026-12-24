//! Draw methods take the document by shared reference and queue `Action`s;
//! the `draw_*` entry points apply them to the `&mut FeatureDocument` afterwards.

mod browser;
mod center;
mod inspector;
mod status;

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use serde_json::Value;
use ui_kit::dear_app::imgui::Ui;

use crate::asset_browser::AssetBrowser;
use crate::features::{EntryProblem, EntryView, FeatureExtension, RemoveWording, extension_for};
use crate::forms::FormSource;
use crate::jsonview::{CopyChoice, CopyNotice, JsonViewer, copy_notice_text};
use crate::model::{FeatureDocument, ModelError, Problem, Row, SectionKind, Status};
use crate::picker::Picker;
use crate::render::{RenderContext, RenderState};
use crate::schema_form::{Ctx, default_value};
use crate::workbench_logic::{DiffLine, Filter, default_entry_name, filter_rows, main_list_of, revert_line};

pub use inspector::{POPOUT_ID, Tab, TabKind};
pub use status::{counts_text, problems_text};

type RowsKey = (u64, usize);
type RowsCache = HashMap<(String, String), (RowsKey, Rc<Vec<Row>>)>;
type NameCache = (Option<(String, String, RowsKey, u64)>, HashMap<String, String>);

/// What the draw methods need from the tool that owns the session.
pub struct Env<'a> {
    pub forms: Option<&'a dyn FormSource>,
    pub envelope: &'a Value,
    pub picker: &'a mut Picker,
    pub assets: Option<&'a mut AssetBrowser>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Edit(Value),
    Remove,
    Revert,
    UndoLine(DiffLine),
}

pub struct PendingCopy {
    pub feature: String,
    pub section: String,
    pub key: String,
    pub entry: Value,
    pub notice: String,
}

struct Checked {
    own: Vec<Problem>,
    extra: Vec<Problem>,
    all: Rc<Vec<Problem>>,
}

pub struct Workbench {
    pub mode: Filter,
    pub search: String,
    pub selected_key: Option<String>,
    pub popped_out: bool,
    /// Bumped when the record index changes; problems and names depend on it.
    pub forms_generation: u64,
    pub json: JsonViewer,
    /// The last error an action hit; the tool shows and clears it.
    pub error: String,
    pub pending: Option<PendingCopy>,
    copy_notice: Option<CopyNotice>,
    items: HashMap<(String, String, String), Option<usize>>,
    focus_tab: Option<String>,
    state: RenderState,
    rows_cache: RowsCache,
    problem_cache: Option<((String, RowsKey, u64), Rc<Checked>)>,
    names: NameCache,
    visible: Vec<String>,
}

impl Default for Workbench {
    fn default() -> Self {
        Self {
            mode: Filter::All,
            search: String::new(),
            selected_key: None,
            popped_out: false,
            forms_generation: 0,
            json: JsonViewer::default(),
            error: String::new(),
            pending: None,
            copy_notice: None,
            items: HashMap::new(),
            focus_tab: None,
            state: RenderState::default(),
            rows_cache: HashMap::new(),
            problem_cache: None,
            names: (None, HashMap::new()),
            visible: Vec::new(),
        }
    }
}

fn revision(doc: &FeatureDocument) -> RowsKey {
    (doc.revision(), doc.edit_count())
}

impl Workbench {
    pub fn new() -> Self {
        Self::default()
    }

    /// Drops every per-plugin cache and selection (a new plugin's documents restart their revisions at 0), keeping the layout.
    pub fn reset_for_new_plugin(&mut self) {
        *self = Self { popped_out: self.popped_out, ..Self::default() };
    }

    pub fn extension(&self, doc: &FeatureDocument) -> Option<&'static dyn FeatureExtension> {
        extension_for(&doc.name)
    }

    pub fn rows(&mut self, doc: &FeatureDocument, section: &str) -> Rc<Vec<Row>> {
        let key = (doc.name.clone(), section.to_owned());
        let now = revision(doc);
        if let Some((at, rows)) = self.rows_cache.get(&key)
            && *at == now
        {
            return Rc::clone(rows);
        }
        let rows = Rc::new(doc.rows(section).unwrap_or_default());
        self.rows_cache.insert(key, (now, Rc::clone(&rows)));
        rows
    }

    pub fn selected_row(&mut self, doc: &FeatureDocument, section: &str) -> Option<Row> {
        let key = self.selected_key.clone()?;
        self.rows(doc, section).iter().find(|row| row.key == key).cloned()
    }

    fn checked(&mut self, doc: &FeatureDocument, forms: Option<&dyn FormSource>) -> Rc<Checked> {
        let key = (doc.name.clone(), revision(doc), self.forms_generation);
        if let Some((at, checked)) = &self.problem_cache
            && *at == key
        {
            return Rc::clone(checked);
        }
        let own = doc.validate(forms);
        let extra = self.extension(doc).map(|e| e.problems(doc, forms)).unwrap_or_default();
        let all = Rc::new(own.iter().chain(&extra).cloned().collect());
        let checked = Rc::new(Checked { own, extra, all });
        self.problem_cache = Some((key, Rc::clone(&checked)));
        checked
    }

    /// The document's own problems, then its extension's; recomputed after an edit.
    pub fn problems(&mut self, doc: &FeatureDocument, forms: Option<&dyn FormSource>) -> Rc<Vec<Problem>> {
        Rc::clone(&self.checked(doc, forms).all)
    }

    pub fn problem_keys(&mut self, doc: &FeatureDocument, section: &str, forms: Option<&dyn FormSource>) -> HashSet<String> {
        self.problems(doc, forms).iter().filter(|p| p.section.as_deref() == Some(section)).filter_map(|p| p.key.clone()).collect()
    }

    pub fn entry_name(&mut self, doc: &FeatureDocument, section: &str, row: &Row, forms: Option<&dyn FormSource>) -> String {
        let page = (doc.name.clone(), section.to_owned(), revision(doc), self.forms_generation);
        if self.names.0.as_ref() != Some(&page) {
            self.names = (Some(page), HashMap::new());
        }
        if let Some(name) = self.names.1.get(&row.key) {
            return name.clone();
        }
        let named = self.extension(doc).and_then(|e| e.entry_name(doc, section, row, forms)).filter(|n| !n.is_empty());
        let describe = |key: &str| forms.and_then(|f| f.describe(key));
        let name = named.unwrap_or_else(|| default_entry_name(row, Some(&describe)));
        self.names.1.insert(row.key.clone(), name.clone());
        name
    }

    pub fn visible_rows(&mut self, doc: &FeatureDocument, section: &str, forms: Option<&dyn FormSource>) -> Vec<Row> {
        let problem_keys = if self.mode == Filter::Problems { self.problem_keys(doc, section, forms) } else { HashSet::new() };
        let rows = self.rows(doc, section);
        let names: HashMap<String, String> = rows.iter().map(|row| (row.key.clone(), self.entry_name(doc, section, row, forms))).collect();
        let found: Vec<Row> = filter_rows(&rows, self.mode, &self.search, &|row| names[&row.key].clone(), &problem_keys).into_iter().cloned().collect();
        self.visible = found.iter().map(|row| row.key.clone()).collect();
        found
    }

    pub fn remove_wording(&self, doc: &FeatureDocument, section: &str) -> RemoveWording {
        self.extension(doc).and_then(|e| e.remove_wording(doc, section)).unwrap_or_else(|| RemoveWording {
            label: "Remove from the catalog".into(),
            tooltip: "Your plugin marks this entry removed: Tales then behaves as if no catalog listed it.".into(),
            removed_note: "Removed: Tales behaves as if no catalog listed it.".into(),
        })
    }

    pub fn main_list(&self, view: &EntryView) -> Option<(String, String)> {
        let preferred = self.extension(view.doc).and_then(|e| e.main_list(view.doc, view.section));
        let entry = if view.row.status == Status::Removed { view.row.inherited.as_ref().unwrap_or(&Value::Null) } else { view.entry() };
        main_list_of(entry, preferred)
    }

    pub fn entry_problems(&mut self, view: &EntryView) -> Vec<EntryProblem> {
        let checked = self.checked(view.doc, view.forms);
        let found = self.extension(view.doc).and_then(|e| e.entry_problems(view));
        let pool: Vec<&Problem> = if found.is_some() { checked.own.iter().collect() } else { checked.own.iter().chain(&checked.extra).collect() };
        let mine = pool.into_iter().filter(|p| p.section.as_deref() == Some(view.section) && p.key.as_deref() == Some(view.row.key.as_str()));
        mine.map(|p| EntryProblem { message: p.message.clone(), blocking: p.blocking, ..EntryProblem::default() }).chain(found.into_iter().flatten()).collect()
    }

    pub fn select_row(&mut self, key: &str) {
        self.selected_key = Some(key.to_owned());
    }

    /// A section or feature changed: nothing is selected and no list item is picked.
    pub fn reset_selection(&mut self) {
        self.selected_key = None;
        self.items.clear();
    }

    pub fn selected_item(&self, doc: &FeatureDocument, section: &str, key: &str) -> Option<usize> {
        self.items.get(&(doc.name.clone(), section.to_owned(), key.to_owned())).copied().flatten()
    }

    pub fn set_item(&mut self, doc: &FeatureDocument, section: &str, key: &str, index: Option<usize>) {
        self.items.insert((doc.name.clone(), section.to_owned(), key.to_owned()), index);
    }

    pub fn take_focus_tab(&mut self) -> Option<String> {
        self.focus_tab.take()
    }

    /// Queues an edit; the first change to an inherited entry asks first, because it copies the whole entry.
    pub fn request_edit(&mut self, view: &EntryView, new_entry: Value, actions: &mut Vec<Action>) {
        if view.read_only {
            return;
        }
        if view.row.status != Status::Inherited {
            actions.push(Action::Edit(new_entry));
            return;
        }
        let notice = self.extension(view.doc).and_then(|e| e.copy_notice(view, &new_entry));
        let master = if view.master.is_empty() { "a master" } else { view.master };
        let notice = notice.unwrap_or_else(|| copy_notice_text(master, "entry", ""));
        self.pending = Some(PendingCopy {
            feature: view.doc.name.clone(),
            section: view.section.to_owned(),
            key: view.row.key.clone(),
            entry: new_entry,
            notice: notice.clone(),
        });
        self.copy_notice = Some(CopyNotice::new(notice));
    }

    pub fn apply(&mut self, doc: &mut FeatureDocument, section: &str, row: &Row, action: Action) {
        let outcome = match action {
            Action::Edit(entry) => self.edit_entry(doc, section, row, entry),
            Action::Remove => self.remove_row(doc, section, row),
            Action::Revert => doc.revert(section, &row.key),
            Action::UndoLine(line) => self.undo_line(doc, section, row, &line),
        };
        if let Err(error) = outcome {
            self.error = error.to_string();
        }
    }

    pub fn edit_entry(&mut self, doc: &mut FeatureDocument, section: &str, row: &Row, new_entry: Value) -> Result<(), ModelError> {
        let map_key = (doc.section_kind(section)? == SectionKind::Map).then_some(row.key.as_str());
        let key = doc.set_entry(section, new_entry, map_key)?;
        if key != row.key {
            if row.status == Status::Added {
                doc.remove(section, &row.key)?;
            }
            self.selected_key = Some(key);
        }
        Ok(())
    }

    pub fn override_row(&mut self, doc: &mut FeatureDocument, section: &str, row: &Row) -> Result<(), ModelError> {
        let map_key = (doc.section_kind(section)? == SectionKind::Map).then_some(row.key.as_str());
        doc.set_entry(section, row.entry.clone(), map_key)?;
        self.selected_key = Some(row.key.clone());
        Ok(())
    }

    pub fn remove_row(&mut self, doc: &mut FeatureDocument, section: &str, row: &Row) -> Result<(), ModelError> {
        doc.remove(section, &row.key)?;
        if self.selected_key.as_deref() == Some(row.key.as_str()) && row.status == Status::Added {
            self.selected_key = None;
        }
        Ok(())
    }

    /// Puts one diff line back the way the master has it; when that leaves nothing changed, the copy is dropped.
    pub fn undo_line(&mut self, doc: &mut FeatureDocument, section: &str, row: &Row, line: &DiffLine) -> Result<(), ModelError> {
        let master = row.inherited.clone().unwrap_or(Value::Null);
        let reverted = revert_line(&row.entry, &master, line);
        if reverted == master { doc.revert(section, &row.key) } else { self.edit_entry(doc, section, row, reverted) }
    }

    pub fn confirm_copy(&mut self, doc: &mut FeatureDocument) {
        self.copy_notice = None;
        let Some(pending) = self.pending.take() else { return };
        if doc.name != pending.feature {
            return;
        }
        let Some(row) = doc.rows(&pending.section).unwrap_or_default().into_iter().find(|r| r.key == pending.key) else { return };
        if row.status != Status::Removed {
            match self.edit_entry(doc, &pending.section, &row, pending.entry) {
                Ok(()) => self.selected_key = Some(row.key),
                Err(error) => self.error = error.to_string(),
            }
        }
    }

    pub fn cancel_copy(&mut self) {
        self.pending = None;
        self.copy_notice = None;
    }

    /// A new entry with the schema's defaults, selected; map sections need a name.
    pub fn new_entry(&mut self, doc: &mut FeatureDocument, section: &str, map_key: &str, envelope: &Value) -> Option<String> {
        let map = doc.section_kind(section).ok()? == SectionKind::Map;
        if map && map_key.trim().is_empty() {
            self.error = "Type a name for the new entry first.".into();
            return None;
        }
        let schema = doc.entry_schema(section).ok()?;
        let value = default_value(Ctx { schema: doc.schema(), envelope }, &schema, &[]);
        let name = map_key.trim();
        match doc.set_entry(section, value, (!name.is_empty()).then_some(name)) {
            Ok(key) => {
                self.selected_key = Some(key.clone());
                Some(key)
            }
            Err(error) => {
                self.error = format!("Could not add an entry: {error}");
                None
            }
        }
    }

    pub(crate) fn with_view<R>(
        &mut self,
        doc: &FeatureDocument,
        section: &str,
        row: &Row,
        env: &mut Env,
        draw: impl FnOnce(&mut Self, &EntryView) -> R,
    ) -> R {
        let read_only = row.status == Status::Removed;
        let master = if !row.origin.is_empty() {
            row.origin.as_str()
        } else if row.status != Status::Added {
            row.source.as_str()
        } else {
            ""
        };
        let key = (doc.name.clone(), section.to_owned(), row.key.clone());
        let mut state = std::mem::take(&mut self.state);
        let section_keys = |name: &str| doc.section_keys(name).unwrap_or_default();
        let ctx = RenderContext {
            cx: Ctx { schema: doc.schema(), envelope: env.envelope },
            forms: env.forms,
            picker: &mut *env.picker,
            assets: env.assets.as_deref_mut(),
            section_keys: &section_keys,
            read_only,
            state: &mut state,
        };
        let mut view = EntryView::new(doc, section, row, env.forms, read_only, master).with_ctx(ctx);
        view.item = self.items.get(&key).copied().flatten();
        let out = draw(self, &view);
        if let Some(index) = view.take_item_request() {
            self.items.insert(key, index);
        }
        if let Some(title) = view.take_tab_request() {
            self.focus_tab = Some(title);
        }
        drop(view);
        self.state = state;
        out
    }

    pub fn run(&mut self, doc: &mut FeatureDocument, section: &str, row: &Row, actions: Vec<Action>) {
        for action in actions {
            self.apply(doc, section, row, action);
        }
    }

    /// The copy confirmation and the JSON viewer; call once per frame, outside the panes.
    pub fn draw_popups(&mut self, ui: &Ui, doc: Option<&mut FeatureDocument>) {
        self.json.draw(ui);
        let Some(notice) = self.copy_notice.as_mut() else { return };
        match notice.draw(ui) {
            Some(CopyChoice::MakeCopy) => match doc {
                Some(doc) => self.confirm_copy(doc),
                None => self.cancel_copy(),
            },
            Some(CopyChoice::Cancel) => self.cancel_copy(),
            None => {}
        }
    }
}
