use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use ui_kit::dear_app::imgui::{ChildFlags, MouseButton, SelectableFlags, Ui};
use ui_kit::widgets::{scaled, semantic_color};

use crate::catalog_io::parse_form_key;
use crate::forms::{FormSource, OFFICIAL_MASTERS};
use crate::jsonview::size_modal;

pub const POPUP_ID: &str = "Pick a record##catalog_editor";
const RESULT_LIMIT: usize = 200;
// `FormSource::search` cannot filter by plugin, so unchecked plugins are dropped after a wider fetch.
const FILTERED_FETCH_LIMIT: usize = 5000;
const NOT_A_FORM_KEY: &str = "Not a FormKey: use Plugin.esp:HEX (for example SeventySix.esm:35ADBA).";

pub type Apply = Box<dyn FnOnce(String)>;
/// Replaces the plugin record search for one pick: `(text, signatures, limit) -> (FormKey, label)`.
pub type SearchOverride = Box<dyn Fn(&str, &[String], usize) -> Vec<(String, String)>>;

/// Which plugins the open session has loaded, for the "Search in" filter tree.
#[derive(Debug, Default, Clone)]
pub struct LoadedPlugins {
    pub own: String,
    pub masters: Vec<String>,
    pub loaded: Vec<String>,
}

#[derive(Default)]
pub struct Picker {
    landed: Rc<RefCell<BTreeMap<String, String>>>,
    wants_open: bool,
    signatures: Vec<String>,
    apply: Option<Apply>,
    source: Option<SearchOverride>,
    text: String,
    key: String,
    error: String,
    results: Vec<(String, String)>,
    excluded: BTreeSet<String>,
    plugins: LoadedPlugins,
    stale: bool,
}

fn folded(name: &str) -> String {
    name.to_lowercase()
}

fn plugin_of(key: &str) -> &str {
    key.rsplit_once(':').map_or(key, |(plugin, _)| plugin)
}

impl Picker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_plugins(&mut self, plugins: LoadedPlugins) {
        self.plugins = plugins;
        self.stale = true;
    }

    pub fn open(&mut self, signatures: &[&str], apply: Apply, current: &str, source: Option<SearchOverride>) {
        self.wants_open = true;
        self.signatures = signatures.iter().map(|s| s.to_string()).collect();
        self.source = source;
        self.apply = Some(apply);
        self.key = current.to_string();
        self.error.clear();
        self.stale = true;
    }

    /// Asks for a pick that lands under `slot` for `take` / `take_landed`.
    pub fn request(&mut self, slot: &str, signatures: &[&str], current: &str) {
        let (landed, slot) = (self.landed.clone(), slot.to_string());
        self.open(signatures, Box::new(move |picked| drop(landed.borrow_mut().insert(slot, picked))), current, None);
    }

    pub fn take(&mut self, slot: &str) -> Option<String> {
        self.landed.borrow_mut().remove(slot)
    }

    /// Drains the picks whose slot starts with `prefix`, as (slot, picked key).
    pub fn take_landed(&mut self, prefix: &str) -> Vec<(String, String)> {
        let mut landed = self.landed.borrow_mut();
        let slots: Vec<String> = landed.keys().filter(|slot| slot.starts_with(prefix)).cloned().collect();
        slots.into_iter().filter_map(|slot| landed.remove(&slot).map(|picked| (slot, picked))).collect()
    }

    pub fn wants_open(&self) -> bool {
        self.wants_open
    }

    pub fn signatures(&self) -> &[String] {
        &self.signatures
    }

    pub fn results(&self) -> &[(String, String)] {
        &self.results
    }

    pub fn error(&self) -> &str {
        &self.error
    }

    /// Loaded plugins for the filter tree: the open plugin, its masters, Bethesda's, then the rest.
    pub fn plugin_groups(&self) -> Vec<(&'static str, Vec<String>)> {
        let own = folded(&self.plugins.own);
        let masters: BTreeSet<String> = self.plugins.masters.iter().map(|m| folded(m)).collect();
        let official: BTreeSet<String> = OFFICIAL_MASTERS.iter().map(|m| folded(m)).collect();
        let mut groups: [(&'static str, Vec<String>); 4] =
            [("Your plugin", vec![]), ("Masters", vec![]), ("Fallout 4 & DLC", vec![]), ("Other loaded", vec![])];
        for name in &self.plugins.loaded {
            let f = folded(name);
            let slot = if f == own {
                0
            } else if official.contains(&f) {
                2
            } else if masters.contains(&f) {
                1
            } else {
                3
            };
            groups[slot].1.push(name.clone());
        }
        groups.into_iter().filter(|(_, members)| !members.is_empty()).collect()
    }

    pub fn set_plugin_enabled(&mut self, name: &str, enabled: bool) {
        if enabled {
            self.excluded.remove(&folded(name));
        } else {
            self.excluded.insert(folded(name));
        }
        self.stale = true;
    }

    /// Plugin names to search, or None for all of them.
    pub fn enabled_plugins(&self) -> Option<Vec<String>> {
        if self.excluded.is_empty() || self.plugins.loaded.is_empty() {
            return None;
        }
        Some(self.plugins.loaded.iter().filter(|name| !self.excluded.contains(&folded(name))).cloned().collect())
    }

    pub fn refresh(&mut self, forms: Option<&dyn FormSource>) {
        self.stale = false;
        if let Some(source) = &self.source {
            self.results = source(&self.text, &self.signatures, RESULT_LIMIT);
            return;
        }
        let Some(forms) = forms else {
            self.results.clear();
            return;
        };
        let signatures: Vec<&str> = self.signatures.iter().map(String::as_str).collect();
        self.results = match self.enabled_plugins() {
            None => forms.search(&self.text, &signatures, RESULT_LIMIT),
            Some(enabled) => {
                let allowed: BTreeSet<String> = enabled.iter().map(|n| folded(n)).collect();
                let mut found = forms.search(&self.text, &signatures, FILTERED_FETCH_LIMIT);
                found.retain(|(key, _)| allowed.contains(&folded(plugin_of(key))));
                found.truncate(RESULT_LIMIT);
                found
            }
        };
    }

    pub fn pick(&mut self, key: &str) {
        if let Some(apply) = self.apply.take() {
            apply(key.to_string());
        }
    }

    pub fn use_typed(&mut self) -> bool {
        let text = self.key.trim().to_string();
        if parse_form_key(&text).is_none() {
            self.error = NOT_A_FORM_KEY.to_string();
            return false;
        }
        self.pick(&text);
        true
    }

    fn draw_plugin_tree(&mut self, ui: &Ui) {
        ui.text("Search in");
        for (title, members) in self.plugin_groups() {
            let all_on = members.iter().all(|name| !self.excluded.contains(&folded(name)));
            let node = ui.tree_node_config(format!("##group_{title}")).default_open(true).allow_item_overlap(true).push();
            ui.same_line();
            let mut value = all_on;
            if ui.checkbox(format!("{title}##check_{title}"), &mut value) {
                for name in &members {
                    self.set_plugin_enabled(name, value);
                }
            }
            if node.is_some() {
                for name in &members {
                    let mut on = !self.excluded.contains(&folded(name));
                    if ui.checkbox(format!("{name}##plugin_{name}"), &mut on) {
                        self.set_plugin_enabled(name, on);
                    }
                }
            }
        }
    }

    pub fn draw(&mut self, ui: &Ui, forms: Option<&dyn FormSource>) {
        if std::mem::take(&mut self.wants_open) {
            ui.open_popup(POPUP_ID);
        }
        size_modal(ui, [1000.0, 640.0]);
        let Some(_popup) = ui.begin_modal_popup(POPUP_ID) else { return };
        let signatures = if self.signatures.is_empty() { "any".to_string() } else { self.signatures.join(", ") };
        ui.text(format!("Record type: {signatures}"));
        if forms.is_none() {
            ui.text_disabled("No plugin is open: type a FormKey below.");
        }
        if self.stale {
            self.refresh(forms);
        }
        let footer = scaled(ui, 80.0);
        if self.source.is_none() && !self.plugin_groups().is_empty() {
            ui.child_window("##plugins").size([scaled(ui, 260.0), -footer]).child_flags(ChildFlags::BORDERS).build(ui, || {
                self.draw_plugin_tree(ui);
            });
            ui.same_line();
        }
        let mut chosen: Option<(String, bool)> = None;
        ui.group(|| {
            ui.set_next_item_width(-1.0);
            if ui.is_window_appearing() {
                ui.set_keyboard_focus_here();
            }
            if ui.input_text("##search", &mut self.text).hint("Type part of an EditorID or name").build() {
                self.stale = true;
            }
            ui.child_window("##results").size([0.0, -footer]).child_flags(ChildFlags::BORDERS).build(ui, || {
                if self.results.is_empty() && self.enabled_plugins().is_some_and(|enabled| enabled.is_empty()) {
                    ui.text_disabled("Every plugin is unchecked on the left.");
                }
                for (key, label) in &self.results {
                    let clicked = ui
                        .selectable_config(format!("{label}##{key}"))
                        .selected(*key == self.key)
                        .flags(SelectableFlags::ALLOW_DOUBLE_CLICK)
                        .build();
                    if clicked {
                        chosen = Some((key.clone(), ui.is_mouse_double_clicked(MouseButton::Left)));
                    }
                }
            });
        });
        if let Some((key, finish)) = chosen {
            self.key = key.clone();
            if finish {
                ui.close_current_popup();
                self.pick(&key);
                return;
            }
        }
        ui.set_next_item_width(scaled(ui, 300.0));
        ui.input_text("##key", &mut self.key).hint("or type Plugin.esp:000000").build();
        ui.same_line();
        if ui.button("Use") && self.use_typed() {
            ui.close_current_popup();
        }
        ui.same_line();
        if ui.button("Clear") {
            ui.close_current_popup();
            self.pick("");
        }
        ui.same_line();
        if ui.button("Cancel") {
            self.apply = None;
            ui.close_current_popup();
        }
        if !self.error.is_empty() {
            ui.text_colored(semantic_color(ui, "error"), &self.error);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::forms::FakeForms;

    fn plugins() -> LoadedPlugins {
        LoadedPlugins {
            own: "Mod.esp".into(),
            masters: vec!["Base.esm".into()],
            loaded: vec!["Mod.esp".into(), "Base.esm".into(), "Fallout4.esm".into(), "Other.esp".into()],
        }
    }

    fn forms() -> FakeForms {
        FakeForms::new(["Base.esm:000800", "Mod.esp:000900", "Fallout4.esm:000001"])
    }

    #[test]
    fn take_landed_returns_each_matching_slot_once() {
        let mut picker = Picker::new();
        picker.request("a#form:0", &[], "");
        picker.pick("X.esp:000001");
        picker.request("b#form:0", &[], "");
        picker.pick("Y.esp:000002");
        assert_eq!(picker.take_landed("a#"), vec![("a#form:0".to_string(), "X.esp:000001".to_string())]);
        assert!(picker.take_landed("a#").is_empty());
        assert_eq!(picker.take("b#form:0").as_deref(), Some("Y.esp:000002"));
    }

    #[test]
    fn plugin_groups_order_yours_masters_bethesda_then_the_rest() {
        let mut picker = Picker::new();
        picker.set_plugins(plugins());
        let groups = picker.plugin_groups();
        let titles: Vec<&str> = groups.iter().map(|(title, _)| *title).collect();
        assert_eq!(titles, ["Your plugin", "Masters", "Fallout 4 & DLC", "Other loaded"]);
        assert_eq!(groups[1].1, ["Base.esm"]);
    }

    #[test]
    fn unchecked_plugins_drop_out_of_search_and_all_unchecked_is_empty() {
        let mut picker = Picker::new();
        picker.set_plugins(plugins());
        picker.open(&[], Box::new(|_| {}), "", None);
        picker.refresh(Some(&forms()));
        assert_eq!(picker.results().len(), 3);
        picker.set_plugin_enabled("base.ESM", false);
        assert_eq!(picker.enabled_plugins().unwrap(), ["Mod.esp", "Fallout4.esm", "Other.esp"]);
        picker.refresh(Some(&forms()));
        let found: BTreeSet<&str> = picker.results().iter().map(|(key, _)| plugin_of(key)).collect();
        assert_eq!(found, BTreeSet::from(["Mod.esp", "Fallout4.esm"]));
        for name in ["Mod.esp", "Fallout4.esm", "Other.esp"] {
            picker.set_plugin_enabled(name, false);
        }
        picker.refresh(Some(&forms()));
        assert!(picker.results().is_empty() && picker.enabled_plugins().unwrap().is_empty());
        for name in ["Base.esm", "Mod.esp", "Fallout4.esm", "Other.esp"] {
            picker.set_plugin_enabled(name, true);
        }
        assert_eq!(picker.enabled_plugins(), None);
    }

    #[test]
    fn a_source_override_replaces_the_plugin_search() {
        let mut picker = Picker::new();
        let source: SearchOverride = Box::new(|text, _, _| vec![("Mod.esp:000900".into(), format!("hit {text}"))]);
        picker.open(&["LVLI"], Box::new(|_| {}), "", Some(source));
        picker.refresh(None);
        assert_eq!(picker.results(), [("Mod.esp:000900".to_string(), "hit ".to_string())]);
    }

    #[test]
    fn typed_keys_must_parse_and_cancel_drops_the_pick() {
        let mut picker = Picker::new();
        picker.request("s", &[], "not a key");
        assert!(!picker.use_typed() && picker.error().starts_with("Not a FormKey"));
        assert_eq!(picker.take("s"), None);
        picker.key = "  Base.esm:000800 ".into();
        assert!(picker.use_typed());
        assert_eq!(picker.take("s").as_deref(), Some("Base.esm:000800"));
        picker.request("s", &[], "");
        picker.pick("");
        assert_eq!(picker.take("s").as_deref(), Some(""));
    }
}
