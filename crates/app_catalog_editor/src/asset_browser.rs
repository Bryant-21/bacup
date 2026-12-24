use std::collections::BTreeMap;

use serde_json::Value;
use ui_kit::dear_app::imgui::{ChildFlags, MouseButton, SelectableFlags, TableColumnFlags, TableFlags, TableOptions, Ui};
use ui_kit::widgets::scaled;

use crate::assets::{AssetFile, AssetSource, FolderTree, filter_files, folder_tree, kind_extensions, normalize, to_full_path};
use crate::jsonview::size_modal;

pub const POPUP_ID: &str = "Pick a file##catalog_editor_assets";

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct BrowseConfig {
    pub kind: String,
    pub root: String,
    pub strip_root: bool,
}

impl BrowseConfig {
    /// Reads the `{kind, root, strip_root}` object a schema field carries.
    pub fn from_json(config: &Value) -> Self {
        let text = |key: &str| config.get(key).and_then(Value::as_str).unwrap_or("").to_string();
        Self {
            kind: if config.get("kind").is_some() { text("kind") } else { "any".to_string() },
            root: text("root"),
            strip_root: config.get("strip_root").and_then(Value::as_bool).unwrap_or(false),
        }
    }
}

pub struct AssetBrowser {
    pub source: AssetSource,
    landed: BTreeMap<String, String>,
    wants_open: bool,
    slot: String,
    config: BrowseConfig,
    folder: String,
    needle: String,
    typed: String,
    files: Vec<AssetFile>,
    tree: FolderTree,
    shown: Vec<AssetFile>,
    tree_key: Option<(usize, String, String)>,
    cache_key: Option<(usize, String, String, String, String)>,
}

impl AssetBrowser {
    pub fn new(source: AssetSource) -> Self {
        Self {
            source,
            landed: BTreeMap::new(),
            wants_open: false,
            slot: String::new(),
            config: BrowseConfig::default(),
            folder: String::new(),
            needle: String::new(),
            typed: String::new(),
            files: Vec::new(),
            tree: FolderTree::default(),
            shown: Vec::new(),
            tree_key: None,
            cache_key: None,
        }
    }

    pub fn request(&mut self, slot: &str, config: BrowseConfig, current: &str) {
        self.typed = if current.is_empty() { String::new() } else { to_full_path(current, &config.root, config.strip_root) };
        self.folder = config.root.clone();
        self.source.start(&config.root);
        self.slot = slot.to_string();
        self.config = config;
        self.needle.clear();
        self.tree_key = None;
        self.cache_key = None;
        self.wants_open = true;
    }

    pub fn take(&mut self, slot: &str) -> Option<String> {
        self.landed.remove(slot)
    }

    pub fn typed(&self) -> &str {
        &self.typed
    }

    pub fn shown(&self) -> &[AssetFile] {
        &self.shown
    }

    pub fn folders(&self) -> &FolderTree {
        &self.tree
    }

    pub fn finish(&mut self, path: &str) {
        self.landed.insert(self.slot.clone(), normalize(path));
    }

    pub fn set_filter(&mut self, folder: &str, needle: &str) {
        self.folder = folder.to_string();
        self.needle = needle.to_string();
    }

    pub fn refresh(&mut self) {
        let tree_key = (self.source.version(), self.config.kind.clone(), self.config.root.clone());
        if self.tree_key.as_ref() != Some(&tree_key) {
            self.files = self.source.snapshot(&self.config.kind, &self.config.root);
            self.tree = folder_tree(self.files.iter().map(|f| f.path.as_str()));
            self.tree_key = Some(tree_key.clone());
        }
        let key = (tree_key.0, tree_key.1, tree_key.2, self.folder.clone(), self.needle.clone());
        if self.cache_key.as_ref() != Some(&key) {
            self.shown = filter_files(&self.files, &self.folder, &self.needle).into_iter().cloned().collect();
            self.cache_key = Some(key);
        }
    }

    fn draw_folder(&mut self, ui: &Ui, name: &str, children: &FolderTree, prefix: &str) {
        let full = if prefix.is_empty() { name.to_string() } else { format!("{prefix}\\{name}") };
        let selected = self.folder.to_lowercase() == full.to_lowercase();
        let node = ui
            .tree_node_config(format!("{name}##{full}"))
            .open_on_arrow(true)
            .span_avail_width(true)
            .leaf(children.children.is_empty())
            .selected(selected)
            .push();
        if ui.is_item_clicked() {
            self.folder = full.clone();
        }
        if node.is_some() {
            let mut names: Vec<&String> = children.children.keys().collect();
            names.sort_by_key(|child| child.to_lowercase());
            for child in names {
                self.draw_folder(ui, child, &children.children[child], &full);
            }
        }
    }

    pub fn draw(&mut self, ui: &Ui) {
        if std::mem::take(&mut self.wants_open) {
            ui.open_popup(POPUP_ID);
        }
        size_modal(ui, [1000.0, 640.0]);
        let Some(_popup) = ui.begin_modal_popup(POPUP_ID) else { return };
        self.refresh();
        let extensions = kind_extensions(&self.config.kind).join(", ");
        ui.text(format!("Pick a file ({})", if extensions.is_empty() { "any file" } else { &extensions }));
        if self.source.loading() {
            ui.same_line();
            ui.text_disabled("still reading folders and archives...");
        }
        let footer = scaled(ui, 80.0);
        let tree = std::mem::take(&mut self.tree);
        ui.child_window("##folders").size([scaled(ui, 260.0), -footer]).child_flags(ChildFlags::BORDERS).build(ui, || {
            if ui.selectable_config("(all folders)").selected(self.folder == self.config.root).build() {
                self.folder = self.config.root.clone();
            }
            let mut names: Vec<&String> = tree.children.keys().collect();
            names.sort_by_key(|name| name.to_lowercase());
            for name in names {
                self.draw_folder(ui, name, &tree.children[name], "");
            }
        });
        self.tree = tree;
        ui.same_line();
        let mut finished: Option<String> = None;
        ui.group(|| {
            ui.set_next_item_width(-1.0);
            if ui.is_window_appearing() {
                ui.set_keyboard_focus_here();
            }
            ui.input_text("##search", &mut self.needle).hint("Type part of a file name").build();
            let options = TableOptions::new().flags(TableFlags::ROW_BG | TableFlags::SCROLL_Y | TableFlags::RESIZABLE);
            let Some(_table) = ui.begin_table_with_sizing("##files", 2, options, [0.0, -footer], 0.0) else { return };
            ui.table_setup_scroll_freeze(0, 1);
            ui.table_setup_column_stretch_weight("File", TableColumnFlags::NONE, 4.0);
            ui.table_setup_column_stretch_weight("Source", TableColumnFlags::NONE, 1.0);
            ui.table_headers_row();
            let mut clipper = ui_kit::dear_app::imgui::ListClipper::new(self.shown.len()).begin(ui);
            while clipper.step() {
                for index in clipper.display_range() {
                    let item = &self.shown[index];
                    ui.table_next_row();
                    ui.table_next_column();
                    let chosen = item.path.to_lowercase() == self.typed.to_lowercase();
                    let flags = SelectableFlags::SPAN_ALL_COLUMNS | SelectableFlags::ALLOW_DOUBLE_CLICK;
                    if ui.selectable_config(format!("{}##{index}", item.path)).selected(chosen).flags(flags).build() {
                        self.typed = item.path.clone();
                        if ui.is_mouse_double_clicked(MouseButton::Left) {
                            finished = Some(item.path.clone());
                        }
                    }
                    ui.table_next_column();
                    ui.text_disabled(&item.source);
                }
            }
        });
        if let Some(path) = finished {
            self.finish(&path);
            ui.close_current_popup();
            return;
        }
        ui.set_next_item_width(scaled(ui, 500.0));
        ui.input_text("##typed", &mut self.typed).hint("or type a path (relative to the Data folder)").build();
        ui.same_line();
        if ui.button("Use") && !self.typed.trim().is_empty() {
            let path = self.typed.trim().to_string();
            self.finish(&path);
            ui.close_current_popup();
        }
        ui.same_line();
        if ui.button("Clear") {
            self.finish("");
            ui.close_current_popup();
        }
        ui.same_line();
        if ui.button("Cancel") {
            ui.close_current_popup();
        }
    }
}
