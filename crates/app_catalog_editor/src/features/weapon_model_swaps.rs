//! Mirrors Tales' `WeaponModelSwapRules.h`: a skin OMOD, while attached, makes every mesh the weapon loads that a pair lists
//! load its replacement instead. Paths compare lowercase, with backslashes and without a leading `Meshes\`.
//!
//! The host reads the weapons and weapon OMODs once per load and passes them in with `set_world`, and the mesh list with
//! `set_mesh_files`.

use std::collections::{HashMap, HashSet};
use std::sync::{LazyLock, Mutex, MutexGuard};

use serde_json::{Value, json};
use ui_kit::dear_app::imgui::{TableColumnFlags, TableFlags, TreeNodeFlags, Ui};
use ui_kit::widgets::{scaled, semantic_color};

use super::{ActionPick, ActionResult, EntryView, FeatureExtension, InspectorTab, RemoveWording, ResultView, SectionAction};
use crate::forms::FormSource;
use crate::model::{FeatureDocument, Problem, Status};
use crate::render::draw_value;

pub const FEATURE: &str = "WeaponModelSwaps";
pub const SECTION: &str = "skins";
pub const MAX_APPLIES_SHOWN: usize = 12;
/// What the host's record picker is limited to for "Add skin from OMOD...".
pub const PICK_SIGNATURES: [&str; 1] = ["OMOD"];
/// `SectionAction::id` prefix; the host appends `:<picked FormKey>` when it calls `run_section_action`.
pub const ADD_SKIN_ACTION: &str = "add_skin";

/// The spelling Tales compares meshes by.
pub fn normalize_mesh(path: &str) -> String {
    let text = path.replace('/', "\\").to_lowercase();
    let text = text.trim();
    text.strip_prefix("meshes\\").unwrap_or(text).to_owned()
}

fn as_pair(pair: &Value) -> Option<(&str, &str)> {
    match pair.as_array()?.as_slice() {
        [Value::String(a), Value::String(b)] => Some((a, b)),
        _ => None,
    }
}

/// Why Tales would skip some of a skin's pairs (it keeps the first pair for each original).
pub fn pair_issues(models: &[Value]) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for (index, pair) in models.iter().enumerate() {
        let index = index + 1;
        let Some((first, second)) = as_pair(pair) else {
            out.push(format!("swap {index}: not a pair of two mesh paths, Tales skips it"));
            continue;
        };
        let (original, replacement) = (normalize_mesh(first), normalize_mesh(second));
        if original.is_empty() || replacement.is_empty() {
            out.push(format!("swap {index}: a mesh path is empty, Tales skips it"));
        } else if original == replacement {
            out.push(format!("swap {index}: replaces a mesh with itself, Tales skips it"));
        } else if seen.contains(&original) {
            out.push(format!("swap {index}: {first} is already swapped by an earlier pair; only the first counts"));
        }
        seen.insert(original);
    }
    out
}

/// `asset_exists` answers "is this mesh in any loaded folder or archive"; `None` means it is not known yet.
pub fn skin_issues(entry: &Value, asset_exists: Option<&dyn Fn(&str) -> bool>) -> Vec<String> {
    let models: &[Value] = entry.get("models").and_then(Value::as_array).map_or(&[], Vec::as_slice);
    let mut out = if models.is_empty() { vec!["no mesh swaps; Tales ignores a skin without any".to_owned()] } else { Vec::new() };
    out.extend(pair_issues(models));
    if let Some(exists) = asset_exists {
        for pair in models {
            if let Some((_, replacement)) = as_pair(pair).filter(|(_, r)| !r.trim().is_empty()) {
                if !exists(replacement) {
                    out.push(format!("replacement mesh {replacement} was not found in any loaded folder or archive; the weapon keeps its own mesh"));
                }
            }
        }
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mod {
    pub key: String,
    pub editor_id: String,
    pub model: String,
    pub attach_point: String,
    pub keywords: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Weapon {
    pub key: String,
    pub editor_id: String,
    pub name: String,
    pub model: String,
    pub attach_points: HashSet<String>,
    pub keywords: HashSet<String>,
}

impl Weapon {
    fn label(&self) -> &str {
        if self.name.is_empty() { &self.editor_id } else { &self.name }
    }
}

/// Every WEAP and every weapon OMOD of the loaded plugins (overrides of a master's record left out).
#[derive(Debug, Clone, Default)]
pub struct World {
    pub weapons: Vec<Weapon>,
    pub mods: Vec<Mod>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SkinInfo {
    pub key: String,
    pub editor_id: String,
    pub signature: String,
    pub attach_point: String,
    pub weapons: Vec<Weapon>,
    pub mods_by_weapon: HashMap<String, Vec<Mod>>,
}

fn fits(weapon: &Weapon, skin: &Mod) -> bool {
    !skin.attach_point.is_empty()
        && weapon.attach_points.contains(&skin.attach_point)
        && (skin.keywords.is_empty() || skin.keywords.iter().any(|keyword| weapon.keywords.contains(keyword)))
}

/// `(signature, EditorID)` of a FormKey, read from a source's `"EditorID [SIG] Plugin:ID"` description.
pub fn resolve(forms: &dyn FormSource, key: &str) -> Option<(String, String)> {
    let described = forms.describe(key)?;
    let (editor_id, rest) = described.split_once(" [")?;
    let (signature, _) = rest.split_once(']')?;
    Some((signature.to_owned(), editor_id.to_owned()))
}

pub fn describe_skin(world: &World, key: &str, resolved: Option<(String, String)>) -> SkinInfo {
    let mut info = SkinInfo { key: key.to_owned(), ..SkinInfo::default() };
    let Some((signature, editor_id)) = resolved else { return info };
    (info.signature, info.editor_id) = (signature, editor_id);
    let Some(skin) = world.mods.iter().find(|m| m.key == key) else { return info };
    info.attach_point = skin.attach_point.clone();
    info.weapons = world.weapons.iter().filter(|weapon| fits(weapon, skin)).cloned().collect();
    for weapon in &info.weapons {
        let others = world.mods.iter().filter(|other| other.key != key && !other.model.is_empty() && fits(weapon, other)).cloned().collect();
        info.mods_by_weapon.insert(weapon.key.clone(), others);
    }
    info
}

/// `(label, mesh path)` the weapon can load: its own model and its attachments' models.
pub fn candidate_meshes(weapon: &Weapon, mods: &[Mod]) -> Vec<(String, String)> {
    let own = (!weapon.model.is_empty()).then(|| (format!("Weapon {}", weapon.editor_id), weapon.model.clone()));
    let attached = mods.iter().filter(|m| !m.model.is_empty()).map(|m| (format!("Mod {}", m.editor_id), m.model.clone()));
    let mut seen = HashSet::new();
    own.into_iter().chain(attached).filter(|(_, path)| seen.insert(normalize_mesh(path))).collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkinAdded {
    New(String),
    /// The skin was already in the catalog (the host tells the author).
    Existing(String),
}

pub fn add_skin(doc: &mut FeatureDocument, forms: Option<&dyn FormSource>, key: &str) -> Option<SkinAdded> {
    if key.is_empty() {
        return None;
    }
    let rows = doc.rows(SECTION).unwrap_or_default();
    if let Some(existing) = rows.iter().find(|row| row.key == key && row.status != Status::Removed) {
        return Some(SkinAdded::Existing(existing.key.clone()));
    }
    let editor_id = forms.and_then(|f| f.describe(key)).map(|d| d.split(" [").next().unwrap_or("").to_owned()).unwrap_or_default();
    let added = doc.set_entry(SECTION, json!({"form": key, "editor_id": editor_id, "models": []}), None).ok()?;
    Some(SkinAdded::New(added))
}

#[derive(Default)]
struct State {
    world: Option<World>,
    infos: HashMap<String, SkinInfo>,
    weapon_choice: HashMap<String, usize>,
    filter: String,
    /// Lowercase, backslashed full paths (`meshes\...`) of every mesh in the loaded folders and archives.
    mesh_files: Option<HashSet<String>>,
}

#[derive(Default)]
pub struct WeaponModelSwaps {
    state: Mutex<State>,
}

pub static EXTENSION: LazyLock<WeaponModelSwaps> = LazyLock::new(WeaponModelSwaps::default);

impl WeaponModelSwaps {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The loaded plugins' weapons and weapon OMODs; `None` when no plugin is open.
    pub fn set_world(&self, world: Option<World>) {
        let mut state = self.state();
        state.world = world;
        state.infos.clear();
    }

    /// Every mesh path (any case or slash style, with the `Meshes` root) in the editor's asset roots; `None` while they load.
    pub fn set_mesh_files<I: IntoIterator<Item = S>, S: AsRef<str>>(&self, files: Option<I>) {
        self.state().mesh_files = files.map(|files| files.into_iter().map(|f| f.as_ref().replace('/', "\\").to_lowercase()).collect());
    }

    fn mesh_exists(&self, path: &str) -> Option<bool> {
        let state = self.state();
        let files = state.mesh_files.as_ref().filter(|files| !files.is_empty())?;
        Some(files.contains(&format!("meshes\\{}", normalize_mesh(path))))
    }

    pub fn skin_info(&self, forms: Option<&dyn FormSource>, key: &str) -> Option<SkinInfo> {
        let mut state = self.state();
        if key.is_empty() || state.world.is_none() {
            return None;
        }
        if !state.infos.contains_key(key) {
            let resolved = forms.and_then(|f| resolve(f, key));
            let info = describe_skin(state.world.as_ref()?, key, resolved);
            state.infos.insert(key.to_owned(), info);
        }
        state.infos.get(key).cloned()
    }
}

fn entry_models(entry: &Value) -> &[Value] {
    entry.get("models").and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

/// A text value edited through the render dispatch (FormKey picker, asset Browse...); a plain input when the view has no render context.
fn edit_text(ui: &Ui, view: &EntryView, label: &str, id: &str, node: Option<&Value>, current: &str) -> Option<String> {
    if let Some(node) = node
        && let Some(drawn) = view.with_render(|ctx| draw_value(ui, label, node, &Value::String(current.to_owned()), ctx, id))
    {
        return drawn.and_then(|value| value.as_str().map(str::to_owned));
    }
    let mut text = current.to_owned();
    let label = if label.is_empty() { format!("##{id}") } else { label.to_owned() };
    ui.input_text(label, &mut text).build().then_some(text)
}

fn applies_to(ui: &Ui, info: &SkinInfo) {
    let names: Vec<&str> = info.weapons.iter().map(Weapon::label).collect();
    let more = if names.len() > MAX_APPLIES_SHOWN { format!(" and {} more", names.len() - MAX_APPLIES_SHOWN) } else { String::new() };
    ui.text_wrapped(format!("Applies to: {}{more}", names.iter().take(MAX_APPLIES_SHOWN).copied().collect::<Vec<_>>().join(", ")));
}

impl FeatureExtension for WeaponModelSwaps {
    fn section_actions(&self, _doc: &FeatureDocument, section: &str) -> Vec<SectionAction> {
        if section != SECTION {
            return Vec::new();
        }
        vec![SectionAction {
            id: ADD_SKIN_ACTION.into(),
            label: "Add skin from OMOD...".into(),
            tooltip: "Pick the weapon skin OMOD, then list the meshes it swaps.".into(),
            pick: ActionPick::Form(&PICK_SIGNATURES),
            needs_plugin_records: false,
        }]
    }

    fn run_section_action(&self, id: &str, doc: &mut FeatureDocument, section: &str, forms: Option<&dyn FormSource>) -> ActionResult {
        let key = id.strip_prefix(ADD_SKIN_ACTION).and_then(|rest| rest.strip_prefix(':'));
        match (section, key.and_then(|key| add_skin(doc, forms, key))) {
            (SECTION, Some(SkinAdded::New(key))) => ActionResult { select: Some(key), notice: None },
            (SECTION, Some(SkinAdded::Existing(key))) => {
                ActionResult { select: Some(key), notice: Some(("That skin is already in the catalog.".into(), false)) }
            }
            _ => ActionResult::default(),
        }
    }

    fn problems(&self, doc: &FeatureDocument, forms: Option<&dyn FormSource>) -> Vec<Problem> {
        if doc.name != FEATURE {
            return Vec::new();
        }
        let exists = |path: &str| self.mesh_exists(path).unwrap_or(true);
        let known = self.state().mesh_files.as_ref().is_some_and(|files| !files.is_empty());
        let mut out = Vec::new();
        for row in doc.rows(SECTION).unwrap_or_default() {
            if !matches!(row.status, Status::Added | Status::Overridden) || !row.entry.is_object() {
                continue;
            }
            let issues = skin_issues(&row.entry, known.then_some(&exists as &dyn Fn(&str) -> bool));
            out.extend(issues.into_iter().map(|m| Problem::new(&doc.name, Some(SECTION), Some(&row.key), m, false)));
            if let Some((signature, _)) = forms.and_then(|f| resolve(f, &row.key)).filter(|(signature, _)| signature != "OMOD") {
                out.push(Problem::new(&doc.name, Some(SECTION), Some(&row.key), format!("{} is a {signature} record; a skin must be an OMOD", row.key), false));
            }
        }
        out
    }

    fn custom_form(&self, doc: &FeatureDocument, section: &str) -> bool {
        doc.name == FEATURE && section == SECTION
    }

    fn draw_form(&self, ui: &Ui, view: &EntryView) -> Option<Value> {
        self.draw_skin_form(ui, view)
    }

    fn result_view(&self, doc: &FeatureDocument, section: &str) -> Option<ResultView> {
        (doc.name == FEATURE && section == SECTION).then_some(ResultView { title: "What this skin does", draw: draw_effect })
    }

    fn inspector_tabs(&self, view: &EntryView) -> Vec<InspectorTab> {
        if view.doc.name != FEATURE || view.section != SECTION {
            return Vec::new();
        }
        vec![InspectorTab { title: "Skin & swaps", draw: |ui, view| EXTENSION.draw_skin_form(ui, view) }]
    }

    fn sentence(&self, view: &EntryView) -> String {
        if view.section != SECTION || !view.entry().is_object() {
            return String::new();
        }
        match entry_models(view.entry()).len() {
            0 => "This skin swaps no meshes yet, so Tales ignores it.".into(),
            count => format!("While this skin is attached, the weapon loads {count} replacement mesh{} instead of its own.", if count == 1 { "" } else { "es" }),
        }
    }

    fn main_list(&self, _doc: &FeatureDocument, section: &str) -> Option<(&'static str, &'static str)> {
        (section == SECTION).then_some(("models", "swaps"))
    }

    fn describe_item(&self, _doc: &FeatureDocument, _section: &str, field: &str, item: &Value, _name_of: &dyn Fn(&str) -> String) -> Option<String> {
        if field != "models" {
            return None;
        }
        let pair = item.as_array().filter(|pair| pair.len() == 2)?;
        let shown = |value: &Value| match value {
            Value::String(s) if !s.is_empty() => s.clone(),
            Value::Null => "(none)".to_owned(),
            Value::String(_) => "(none)".to_owned(),
            other => other.to_string(),
        };
        Some(format!("{} -> {}", shown(&pair[0]), shown(&pair[1])))
    }

    fn remove_wording(&self, _doc: &FeatureDocument, section: &str) -> Option<RemoveWording> {
        (section == SECTION).then(|| RemoveWording {
            label: "Stop swapping meshes".into(),
            tooltip: "Your plugin removes this skin from the catalog, so weapons with it attached keep their own meshes.".into(),
            removed_note: "Removed: weapons with this skin keep their own meshes.".into(),
        })
    }
}

fn status_cell(ui: &Ui, extension: &WeaponModelSwaps, pair: &[Value]) {
    let issues = pair_issues(&[Value::Array(pair.to_vec())]);
    if let Some(first) = issues.first() {
        ui.text_colored(semantic_color(ui, "warning"), "ignored");
        ui.set_item_tooltip(first);
    } else if pair[1].as_str().is_some_and(|p| !p.is_empty()) && extension.mesh_exists(pair[1].as_str().unwrap_or("")) == Some(false) {
        ui.text_colored(semantic_color(ui, "warning"), "not found");
        ui.set_item_tooltip("The replacement mesh is not in any loaded folder or archive.");
    }
}

fn draw_effect(ui: &Ui, view: &EntryView) -> Option<Value> {
    let extension = &EXTENSION;
    let entry = view.entry();
    let form = entry.get("form").and_then(Value::as_str).unwrap_or("");
    match extension.skin_info(view.forms, form) {
        Some(info) if !info.weapons.is_empty() => applies_to(ui, &info),
        Some(info) if !info.signature.is_empty() => ui.text_disabled("No weapon in the loaded plugins takes this OMOD."),
        _ => {}
    }
    let models = entry_models(entry);
    if models.is_empty() {
        ui.text_disabled("No mesh swaps yet; Tales ignores a skin without any.");
        return None;
    }
    let flags = TableFlags::ROW_BG | TableFlags::BORDERS_INNER_H | TableFlags::RESIZABLE;
    let _table = ui.begin_table_with_flags("##effect", 3, flags)?;
    ui.table_setup_column_stretch_weight("The weapon loads", TableColumnFlags::NONE, 1.0);
    ui.table_setup_column_stretch_weight("Tales loads instead", TableColumnFlags::NONE, 1.0);
    ui.table_setup_column_fixed_width("##status", TableColumnFlags::NONE, ui.calc_text_size("not found__")[0]);
    ui.table_headers_row();
    for pair in models.iter().filter_map(Value::as_array).filter(|pair| pair.len() == 2) {
        let shown = |value: &Value| value.as_str().filter(|s| !s.is_empty()).unwrap_or("(none)").to_owned();
        ui.table_next_row();
        ui.table_next_column();
        ui.text_wrapped(shown(&pair[0]));
        ui.table_next_column();
        ui.text_wrapped(shown(&pair[1]));
        ui.table_next_column();
        status_cell(ui, extension, pair);
    }
    None
}

impl WeaponModelSwaps {
    fn draw_skin_form(&self, ui: &Ui, view: &EntryView) -> Option<Value> {
        let read_only = view.read_only;
        let mut entry = if view.entry().is_object() { view.entry().clone() } else { json!({"form": "", "models": []}) };
        if !entry.get("models").is_some_and(Value::is_array) {
            entry["models"] = json!([]);
        }
        let mut changed = false;

        let flags = if entry_models(&entry).is_empty() { TreeNodeFlags::DEFAULT_OPEN } else { TreeNodeFlags::NONE };
        if ui.collapsing_header("How a weapon skin works", flags) {
            ui.text_wrapped(
                "While this skin (an OMOD) is attached to a weapon, every mesh the weapon loads that is listed on the left below is loaded as the mesh on the right instead. That covers the weapon itself and its attachments. Meshes that are not listed load normally, and a replacement that cannot be found is ignored.",
            );
        }

        let _disabled = ui.begin_disabled_with_cond(read_only);
        let schema = view.doc.entry_schema(SECTION).unwrap_or(Value::Null);
        let mut form = entry.get("form").and_then(Value::as_str).unwrap_or("").to_owned();
        if let Some(picked) = edit_text(ui, view, "Skin (OMOD)", "skin_form", schema.pointer("/properties/form"), &form) {
            form = picked;
            let described = (!form.is_empty()).then(|| view.forms.and_then(|f| f.describe(&form))).flatten();
            if let Some(editor_id) = described.filter(|_| entry.get("editor_id").and_then(Value::as_str).unwrap_or("").is_empty()) {
                entry["editor_id"] = Value::String(editor_id.split(" [").next().unwrap_or("").to_owned());
            }
            entry["form"] = Value::String(form.clone());
            changed = true;
        }
        let info = self.skin_info(view.forms, &form);
        match &info {
            Some(info) if !info.signature.is_empty() => {
                ui.text(format!("{}  [{}]", if info.editor_id.is_empty() { &form } else { &info.editor_id }, info.signature));
                if info.signature != "OMOD" {
                    ui.text_colored(semantic_color(ui, "error"), "This is not an OMOD, so no weapon can ever have it attached.");
                } else if info.weapons.is_empty() {
                    ui.text_disabled("No weapon in the loaded plugins takes this OMOD (matching attach point and keywords).");
                } else {
                    applies_to(ui, info);
                }
            }
            _ if !form.is_empty() => ui.text_colored(semantic_color(ui, "warning"), "That record is not in the loaded plugins."),
            _ => {}
        }

        ui.separator();
        ui.text("Mesh swaps");
        let mut remove_at = None;
        if let Some(_table) = ui.begin_table_with_flags("swaps", 4, TableFlags::ROW_BG | TableFlags::RESIZABLE) {
            ui.table_setup_column_stretch_weight("Replace this mesh", TableColumnFlags::NONE, 1.0);
            ui.table_setup_column_stretch_weight("With this mesh", TableColumnFlags::NONE, 1.0);
            ui.table_setup_column_fixed_width("##status", TableColumnFlags::NONE, 90.0);
            ui.table_setup_column_fixed_width("##del", TableColumnFlags::NONE, 28.0);
            ui.table_headers_row();
            let models = entry["models"].as_array_mut().expect("models set above");
            for (index, pair) in models.iter_mut().enumerate() {
                let Some(cells) = pair.as_array_mut().filter(|cells| cells.len() == 2) else { continue };
                ui.table_next_row();
                let _id = ui.push_id(index as i32);
                for column in 0..2 {
                    ui.table_set_column_index(column);
                    let text = cells[column].as_str().unwrap_or("").to_owned();
                    ui.set_next_item_width(-1.0);
                    let node = schema.pointer(&format!("/properties/models/items/prefixItems/{column}"));
                    if let Some(text) = edit_text(ui, view, "", &format!("cell{column}"), node, &text) {
                        cells[column] = Value::String(text);
                        changed = true;
                    }
                }
                ui.table_set_column_index(2);
                status_cell(ui, self, cells);
                ui.table_set_column_index(3);
                if ui.small_button("x") {
                    remove_at = Some(index);
                }
            }
        }
        if let Some(index) = remove_at {
            entry["models"].as_array_mut().expect("models set above").remove(index);
            changed = true;
        }
        if ui.button("Add swap") {
            entry["models"].as_array_mut().expect("models set above").push(json!(["", ""]));
            changed = true;
        }

        changed |= self.draw_candidates(ui, &mut entry, info.as_ref());
        if view.doc.entry_schema(SECTION).ok().is_some_and(|schema| schema.get("properties").and_then(|p| p.get("editor_id")).is_some()) {
            let mut editor_id = entry.get("editor_id").and_then(Value::as_str).unwrap_or("").to_owned();
            if ui.input_text("Editor ID", &mut editor_id).build() {
                entry["editor_id"] = Value::String(editor_id);
                changed = true;
            }
        }
        changed.then_some(entry)
    }

    fn draw_candidates(&self, ui: &Ui, entry: &mut Value, info: Option<&SkinInfo>) -> bool {
        let Some(info) = info.filter(|info| !info.weapons.is_empty()) else { return false };
        if !ui.collapsing_header("Meshes this skin's weapons load (click to replace one)", TreeNodeFlags::NONE) {
            return false;
        }
        let names: Vec<&str> = info.weapons.iter().map(Weapon::label).collect();
        let (mut choice, mut filter) = {
            let state = self.state();
            (state.weapon_choice.get(&info.key).copied().unwrap_or(0).min(names.len() - 1), state.filter.clone())
        };
        ui.set_next_item_width(scaled(ui, 300.0));
        ui.combo_simple_string("Weapon", &mut choice, &names);
        ui.set_next_item_width(scaled(ui, 300.0));
        ui.input_text("Filter", &mut filter).build();
        {
            let mut state = self.state();
            state.weapon_choice.insert(info.key.clone(), choice);
            state.filter.clone_from(&filter);
        }
        let weapon = &info.weapons[choice];
        let taken: HashSet<String> = entry_models(entry).iter().filter_map(|pair| pair.get(0).and_then(Value::as_str)).map(normalize_mesh).collect();
        let others = info.mods_by_weapon.get(&weapon.key).map_or(&[][..], Vec::as_slice);
        let mut changed = false;
        for (label, path) in candidate_meshes(weapon, others) {
            if !filter.is_empty() && !format!("{label} {path}").to_lowercase().contains(&filter.to_lowercase()) {
                continue;
            }
            let listed = taken.contains(&normalize_mesh(&path));
            let id = format!("{label}|{path}");
            let _id = ui.push_id(id.as_str());
            {
                let _disabled = ui.begin_disabled_with_cond(listed);
                if ui.small_button("Replace this") {
                    entry["models"].as_array_mut().expect("models set by the form").push(json!([path, ""]));
                    changed = true;
                }
            }
            ui.same_line();
            ui.text_disabled(if listed { format!("{label} (listed): ") } else { format!("{label}: ") });
            ui.same_line();
            ui.text(&path);
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use super::*;
    use crate::forms::FakeForms;
    use crate::model::{FeatureSource, Schemas};

    fn word_set<const N: usize>(words: [&str; N]) -> HashSet<String> {
        words.into_iter().map(str::to_owned).collect()
    }

    fn mod_of(key: &str, editor_id: &str, attach: &str, keywords: &[&str], model: &str) -> Mod {
        Mod { key: key.into(), editor_id: editor_id.into(), model: model.into(), attach_point: attach.into(), keywords: keywords.iter().map(|k| (*k).into()).collect() }
    }

    /// A Base.esm / Mod.esp world.
    fn world() -> World {
        let weapon = |key: &str, editor_id: &str, model: &str, attach: &str| Weapon {
            key: key.into(),
            editor_id: editor_id.into(),
            name: String::new(),
            model: model.into(),
            attach_points: word_set([attach]),
            keywords: word_set(["Base.esm:000801"]),
        };
        World {
            weapons: vec![
                weapon("Base.esm:000810", "BaseballBat", "Weapons\\Bat\\Bat.nif", "Base.esm:000800"),
                weapon("Base.esm:000811", "HuntingRifle", "Weapons\\Rifle\\Rifle.nif", "Base.esm:000802"),
            ],
            mods: vec![
                mod_of("Base.esm:000820", "mod_Bat_Spikes", "Base.esm:000800", &["Base.esm:000801"], "Weapons\\Bat\\Spikes.nif"),
                mod_of("Base.esm:000821", "mod_Rifle_Scope", "Base.esm:000802", &["Base.esm:000801"], "Weapons\\Rifle\\Scope.nif"),
                mod_of("Mod.esp:000900", "mod_Bat_Skin", "Base.esm:000800", &["Base.esm:000801"], ""),
                mod_of("Mod.esp:000901", "mod_Armor_Paint", "Base.esm:000800", &[], ""),
            ],
        }
    }

    /// Describes records as `EditorID [SIG] Key`, like the plugin-backed source.
    struct Described(Vec<(&'static str, &'static str, &'static str)>);
    impl FormSource for Described {
        fn search(&self, _text: &str, _signatures: &[&str], _limit: usize) -> Vec<(String, String)> {
            Vec::new()
        }
        fn describe(&self, key: &str) -> Option<String> {
            self.0.iter().find(|(k, _, _)| *k == key).map(|(k, sig, editor)| format!("{editor} [{sig}] {k}"))
        }
        fn resolves(&self, key: &str) -> bool {
            self.describe(key).is_some()
        }
    }

    fn forms() -> Described {
        Described(vec![
            ("Mod.esp:000900", "OMOD", "mod_Bat_Skin"),
            ("Mod.esp:000901", "OMOD", "mod_Armor_Paint"),
            ("Base.esm:000800", "KYWD", "AP_Bat"),
        ])
    }

    fn document() -> FeatureDocument {
        let schema_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../resource/catalog_schemas");
        let source = FeatureSource {
            plugin: "Mod.esp".into(),
            author_path: "Mod_catalog.json".into(),
            layers: Vec::new(),
            layer_problems: Vec::new(),
            author_doc: None,
            author_problems: Vec::new(),
        };
        FeatureDocument::new(FEATURE, Rc::new(Schemas::load(&schema_dir).unwrap()), source).unwrap()
    }

    #[test]
    fn pair_problems_follow_the_reader() {
        let pairs = [json!(["a.nif", "b.nif"]), json!(["Meshes\\A.nif", "c.nif"]), json!(["x.nif", "X.nif"]), json!(["", "y.nif"]), json!(["z.nif", ""])];
        let messages = pair_issues(&pairs);
        assert_eq!(messages.len(), 4);
        assert!(messages[0].contains("earlier pair") && messages[1].contains("itself") && messages[2].contains("empty"));
        assert_eq!(skin_issues(&json!({"form": "F", "models": []}), None), ["no mesh swaps; Tales ignores a skin without any"]);
        let missing = skin_issues(&json!({"models": [["a.nif", "gone.nif"]]}), Some(&|path: &str| path != "gone.nif"));
        assert!(missing.len() == 1 && missing[0].contains("not found"));
        assert!(pair_issues(&[json!("one")])[0].contains("not a pair"));
    }

    #[test]
    fn the_skin_knows_which_weapons_take_it_and_their_meshes() {
        let forms = forms();
        let info = describe_skin(&world(), "Mod.esp:000900", resolve(&forms, "Mod.esp:000900"));
        assert_eq!((info.signature.as_str(), info.editor_id.as_str()), ("OMOD", "mod_Bat_Skin"));
        assert_eq!(info.weapons.iter().map(|w| w.editor_id.as_str()).collect::<Vec<_>>(), ["BaseballBat"]);
        let weapon = &info.weapons[0];
        assert_eq!(
            candidate_meshes(weapon, &info.mods_by_weapon[&weapon.key]),
            [("Weapon BaseballBat".to_owned(), "Weapons\\Bat\\Bat.nif".to_owned()), ("Mod mod_Bat_Spikes".to_owned(), "Weapons\\Bat\\Spikes.nif".to_owned())]
        );
    }

    #[test]
    fn a_non_weapon_omod_applies_to_nothing() {
        let mut world = world();
        world.mods.retain(|m| m.key != "Mod.esp:000901");
        let forms = forms();
        let info = describe_skin(&world, "Mod.esp:000901", resolve(&forms, "Mod.esp:000901"));
        assert!(info.signature == "OMOD" && info.weapons.is_empty());
    }

    #[test]
    fn warnings_for_an_empty_skin_and_a_wrong_record_type() {
        let mut doc = document();
        doc.set_entry(SECTION, json!({"form": "Base.esm:000800", "models": [["a.nif", "a.nif"]]}), None).unwrap();
        let found = EXTENSION.problems(&doc, Some(&forms()));
        assert!(found.iter().any(|p| p.message.contains("itself")) && found.iter().any(|p| p.message.contains("KYWD record")));
        assert!(found.iter().all(|p| !p.blocking));
        assert!(EXTENSION.problems(&doc, Some(&FakeForms::new(["Base.esm:000800"]))).iter().all(|p| !p.message.contains("record;")));
    }

    #[test]
    fn missing_replacement_meshes_are_reported_once_the_roots_are_listed() {
        let extension = WeaponModelSwaps::default();
        let mut doc = document();
        doc.set_entry(SECTION, json!({"form": "Mod.esp:000900", "models": [["a.nif", "atx\\gone.nif"], ["b.nif", "atx\\here.nif"]]}), None).unwrap();
        assert!(extension.problems(&doc, None).iter().all(|p| !p.message.contains("not found")));
        extension.set_mesh_files(Some(["Meshes/ATX/Here.nif"]));
        let found = extension.problems(&doc, None);
        assert_eq!(found.iter().filter(|p| p.message.contains("not found")).count(), 1);
    }

    #[test]
    fn add_skin_action_creates_a_labelled_row() {
        let mut doc = document();
        let forms = forms();
        let extension = WeaponModelSwaps::default();
        let (action,) = extension.section_actions(&doc, SECTION).try_into().map(|[a]: [SectionAction; 1]| (a,)).unwrap();
        assert_eq!(action.id, ADD_SKIN_ACTION);
        assert!(extension.section_actions(&doc, "other").is_empty());
        extension.run_section_action(&format!("{ADD_SKIN_ACTION}:Mod.esp:000900"), &mut doc, SECTION, Some(&forms));
        let rows = doc.rows(SECTION).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].status, Status::Added);
        assert_eq!(rows[0].entry, json!({"form": "Mod.esp:000900", "editor_id": "mod_Bat_Skin", "models": []}));
        assert_eq!(add_skin(&mut doc, Some(&forms), "Mod.esp:000900"), Some(SkinAdded::Existing("Mod.esp:000900".into())));
        assert_eq!(doc.rows(SECTION).unwrap().len(), 1);
    }
}
