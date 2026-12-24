use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{Map, Value};

use super::section::{Section, SectionKind, is_remove};
use super::types::{CatalogSaveError, Layer, ModelError, Problem, Row, Schemas, Setting, Status};
use crate::catalog_io::{ENVELOPE_VERSION, merge_section, merge_settings, parse_form_key, write_document};
use crate::forms::FormSource;
use crate::schema::{PathPart, schema_problems};

const NOT_SECTIONS: [&str; 2] = ["version", "settings"];

#[derive(Debug, Clone)]
struct Item {
    entry: Value,
    source: String,
    display: String,
}

#[derive(Default)]
struct Base {
    order: Vec<String>,
    items: HashMap<String, Item>,
}

#[derive(Debug, Clone)]
struct Authored {
    identity: Option<String>,
    display: String,
    map_key: Option<String>,
    entry: Value,
}

pub struct FeatureDocument {
    pub name: String,
    pub plugin: String,
    pub author_path: PathBuf,
    schemas: Rc<Schemas>,
    layers: Vec<Layer>,
    layer_problems: Vec<Problem>,
    author_problems: Vec<Problem>,
    sections: Vec<Section>,
    author: Vec<Vec<Authored>>,
    author_settings: Map<String, Value>,
    extra: Map<String, Value>,
    revision: u64,
    baseline: Map<String, Value>,
    baseline_generation: u64,
    base_cache: RefCell<HashMap<String, Rc<Base>>>,
    dirty_cache: RefCell<Option<((u64, u64), bool)>>,
}

pub struct FeatureSource {
    pub plugin: String,
    pub author_path: PathBuf,
    pub layers: Vec<Layer>,
    pub layer_problems: Vec<Problem>,
    pub author_doc: Option<Map<String, Value>>,
    pub author_problems: Vec<Problem>,
}

impl FeatureDocument {
    pub fn new(name: &str, schemas: Rc<Schemas>, source: FeatureSource) -> Result<Self, ModelError> {
        let FeatureSource { plugin, author_path, layers, layer_problems, author_doc, author_problems } = source;
        let schema = schemas.by_feature.get(name).ok_or_else(|| ModelError::NoSuchName(name.to_owned()))?;
        let sections = build_sections(&schemas, schema);
        let mut document = Self {
            name: name.to_owned(),
            plugin,
            author_path,
            schemas: Rc::clone(&schemas),
            layers,
            layer_problems,
            author_problems,
            author: vec![Vec::new(); sections.len()],
            sections,
            author_settings: Map::new(),
            extra: Map::new(),
            revision: 0,
            baseline: Map::new(),
            baseline_generation: 0,
            base_cache: RefCell::default(),
            dirty_cache: RefCell::default(),
        };
        document.load_author(&author_doc.unwrap_or_default());
        document.baseline = document.author_document();
        Ok(document)
    }

    pub fn schema(&self) -> &Value {
        &self.schemas.by_feature[&self.name]
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    fn index(&self, name: &str) -> Result<usize, ModelError> {
        self.sections.iter().position(|s| s.name == name).ok_or_else(|| ModelError::NoSuchName(format!("{}.{name}", self.name)))
    }

    fn editable(&self, name: &str) -> Result<usize, ModelError> {
        let index = self.index(name)?;
        if self.sections[index].kind == SectionKind::Opaque {
            return Err(ModelError::ReadOnly(format!("{}.{name}", self.name)));
        }
        Ok(index)
    }

    pub fn sections(&self) -> Vec<&str> {
        self.sections.iter().map(|s| s.name.as_str()).collect()
    }

    pub fn section_info(&self, section: &str) -> Result<&Section, ModelError> {
        Ok(&self.sections[self.index(section)?])
    }

    pub fn section_kind(&self, section: &str) -> Result<SectionKind, ModelError> {
        Ok(self.section_info(section)?.kind)
    }

    pub fn entry_schema(&self, section: &str) -> Result<Value, ModelError> {
        let info = self.section_info(section)?;
        let empty = Value::Object(Map::new());
        let node = match info.kind {
            SectionKind::Array => info.node.get("items").unwrap_or(&empty),
            SectionKind::Map => info.node.get("additionalProperties").filter(|n| n.is_object()).unwrap_or(&empty),
            SectionKind::Opaque => return Ok(info.node.clone()),
        };
        Ok(self.schemas.resolve(self.schema(), node))
    }

    pub fn settings_schema(&self) -> Value {
        let node = self.schema()["properties"].get("settings").cloned().unwrap_or(Value::Object(Map::new()));
        self.schemas.resolve(self.schema(), &node)
    }

    pub fn version(&self) -> Value {
        let node = &self.schema()["properties"]["version"];
        node.get("const").or_else(|| node.get("default")).cloned().unwrap_or(Value::from(ENVELOPE_VERSION))
    }

    pub fn set_layers(&mut self, layers: Vec<Layer>, problems: Vec<Problem>) {
        self.layers = layers;
        self.layer_problems = problems;
        self.base_cache.borrow_mut().clear();
        self.revision += 1;
    }

    fn base(&self, index: usize) -> Rc<Base> {
        let info = &self.sections[index];
        if let Some(cached) = self.base_cache.borrow().get(&info.name) {
            return Rc::clone(cached);
        }
        let mut merged = Map::new();
        let mut items: HashMap<String, Item> = HashMap::new();
        for layer in &self.layers {
            let Some(value) = layer.doc.get(&info.name).filter(|v| !v.is_null()) else { continue };
            let touched = RefCell::new(Vec::new());
            merge_section(&mut merged, value, |entry, map_key| {
                let key = info.key_of(entry, map_key)?;
                let identity = key.0.clone();
                touched.borrow_mut().push(key);
                Some(identity)
            });
            for (identity, display) in touched.into_inner() {
                match merged.get(&identity) {
                    Some(entry) => {
                        let display = items.get(&identity).map_or(display, |previous| previous.display.clone());
                        items.insert(identity, Item { entry: entry.clone(), source: layer.plugin.clone(), display });
                    }
                    None => {
                        items.remove(&identity);
                    }
                }
            }
        }
        let order = merged.keys().filter(|identity| items.contains_key(*identity)).cloned().collect();
        let base = Rc::new(Base { order, items });
        self.base_cache.borrow_mut().insert(info.name.clone(), Rc::clone(&base));
        base
    }

    fn opaque_rows(&self, name: &str) -> Vec<Row> {
        let own = self.extra.get(name);
        let from_layers = self.layers.iter().filter_map(|l| l.doc.get(name).filter(|v| !v.is_null()).map(|v| (v, l.plugin.as_str())));
        let holder = from_layers.chain(own.filter(|v| !v.is_null()).map(|v| (v, self.plugin.as_str()))).last();
        let Some((value, source)) = holder else { return Vec::new() };
        let pairs: Vec<(String, &Value)> = match value {
            Value::Object(map) => map.iter().map(|(k, v)| (k.clone(), v)).collect(),
            Value::Array(items) => items.iter().enumerate().map(|(i, v)| (i.to_string(), v)).collect(),
            _ => Vec::new(),
        };
        pairs
            .into_iter()
            .map(|(key, entry)| Row {
                key,
                entry: entry.clone(),
                source: source.to_owned(),
                status: Status::Inherited,
                inherited: Some(entry.clone()),
                origin: String::new(),
            })
            .collect()
    }

    /// The author's keyed entries by identity: first-seen order, last value wins.
    fn authored_index(&self, index: usize) -> (Vec<&Authored>, HashMap<&str, usize>) {
        let mut position: HashMap<&str, usize> = HashMap::new();
        let mut list: Vec<&Authored> = Vec::new();
        for authored in &self.author[index] {
            let Some(identity) = authored.identity.as_deref() else { continue };
            match position.get(identity) {
                Some(&at) => list[at] = authored,
                None => {
                    position.insert(identity, list.len());
                    list.push(authored);
                }
            }
        }
        (list, position)
    }

    pub fn rows(&self, section: &str) -> Result<Vec<Row>, ModelError> {
        let index = self.index(section)?;
        let info = &self.sections[index];
        if info.kind == SectionKind::Opaque {
            return Ok(self.opaque_rows(section));
        }
        let base = self.base(index);
        let (list, position) = self.authored_index(index);
        let mut rows = Vec::new();
        for identity in &base.order {
            let item = &base.items[identity];
            let row = |entry: &Value, source: &str, status| Row {
                key: item.display.clone(),
                entry: entry.clone(),
                source: source.to_owned(),
                status,
                inherited: Some(item.entry.clone()),
                origin: item.source.clone(),
            };
            rows.push(match position.get(identity.as_str()).map(|&at| list[at]) {
                None => row(&item.entry, &item.source, Status::Inherited),
                Some(authored) if is_remove(&authored.entry) => row(&item.entry, &self.plugin, Status::Removed),
                Some(authored) => row(&authored.entry, &self.plugin, Status::Overridden),
            });
        }
        for authored in list {
            let identity = authored.identity.as_deref().unwrap_or_default();
            if !base.items.contains_key(identity) && !is_remove(&authored.entry) {
                rows.push(Row {
                    key: authored.display.clone(),
                    entry: authored.entry.clone(),
                    source: self.plugin.clone(),
                    status: Status::Added,
                    inherited: None,
                    origin: String::new(),
                });
            }
        }
        if !info.ordered {
            rows.sort_by_cached_key(|row| row.key.to_lowercase());
        }
        Ok(rows)
    }

    pub fn section_keys(&self, section: &str) -> Result<Vec<String>, ModelError> {
        Ok(self.rows(section)?.into_iter().filter(|row| row.status != Status::Removed).map(|row| row.key).collect())
    }

    fn inherited_settings(&self) -> (Map<String, Value>, HashMap<String, String>) {
        let mut merged = Map::new();
        let mut sources = HashMap::new();
        for layer in &self.layers {
            let settings = layer.doc.get("settings").unwrap_or(&Value::Null);
            merge_settings(&mut merged, settings);
            if let Value::Object(map) = settings {
                sources.extend(map.keys().map(|name| (name.clone(), layer.plugin.clone())));
            }
        }
        (merged, sources)
    }

    /// Every schema-declared setting plus any other present one; unset ones carry the schema default and source "".
    pub fn settings(&self) -> Vec<Setting> {
        let (merged, sources) = self.inherited_settings();
        let settings_schema = self.settings_schema();
        let declared = settings_schema.get("properties").and_then(Value::as_object).cloned().unwrap_or_default();
        let mut seen = HashSet::new();
        let names = declared.keys().chain(merged.keys().chain(self.author_settings.keys()).filter(|n| !declared.contains_key(*n)));
        let mut out = Vec::new();
        for name in names.filter(|name| seen.insert(name.as_str())) {
            out.push(if let Some(value) = self.author_settings.get(name) {
                Setting { name: name.clone(), value: value.clone(), source: self.plugin.clone(), yours: true }
            } else if let Some(value) = merged.get(name) {
                Setting { name: name.clone(), value: value.clone(), source: sources[name].clone(), yours: false }
            } else {
                let node = self.schemas.resolve(self.schema(), declared.get(name).unwrap_or(&Value::Null));
                Setting { name: name.clone(), value: node.get("default").cloned().unwrap_or(Value::Null), source: String::new(), yours: false }
            });
        }
        out
    }

    pub fn set_setting(&mut self, name: &str, value: Value) {
        self.author_settings.insert(name.to_owned(), value);
        self.revision += 1;
    }

    pub fn revert_setting(&mut self, name: &str) {
        self.author_settings.shift_remove(name);
        self.revision += 1;
    }

    /// Adds or replaces the author's entry; returns its display key.
    pub fn set_entry(&mut self, section: &str, value: Value, map_key: Option<&str>) -> Result<String, ModelError> {
        let index = self.editable(section)?;
        let info = &self.sections[index];
        let (key, map_key) = if info.kind == SectionKind::Map {
            let map_key = map_key.filter(|k| !k.is_empty()).ok_or_else(|| ModelError::MapKeyRequired(format!("{}.{section}", self.name)))?;
            (info.key_of(&value, map_key), Some(map_key.to_owned()))
        } else {
            let key = info.key_of(&value, "").ok_or_else(|| ModelError::NeedsKey {
                section: format!("{}.{section}", self.name),
                fields: info.key_fields.clone(),
            })?;
            (Some(key), None)
        };
        let (identity, display) = key.expect("map key is non-empty");
        let base = self.base(index);
        let display = base.items.get(&identity).map_or(display, |item| item.display.clone());
        let entries = &mut self.author[index];
        let position = entries.iter().position(|a| a.identity.as_deref() == Some(identity.as_str()));
        entries.retain(|a| a.identity.as_deref() != Some(identity.as_str()));
        let at = position.map_or(entries.len(), |p| p.min(entries.len()));
        entries.insert(at, Authored { identity: Some(identity), display: display.clone(), map_key, entry: value });
        self.revision += 1;
        Ok(display)
    }

    fn locate(&self, section: &str, key: &str) -> Result<(usize, String), ModelError> {
        let index = self.editable(section)?;
        Ok((index, self.sections[index].identity_of_text(key)))
    }

    /// Drops the author's entry; when a master has one, writes a `remove` marker instead.
    pub fn remove(&mut self, section: &str, key: &str) -> Result<(), ModelError> {
        let (index, identity) = self.locate(section, key)?;
        let base_item = self.base(index).items.get(&identity).cloned();
        let info = &self.sections[index];
        let entries = &mut self.author[index];
        let matching = |a: &Authored| a.identity.as_deref() == Some(identity.as_str());
        let present = entries.iter().any(matching);
        let Some(base) = base_item else {
            if !present {
                return Err(ModelError::NoEntry { section: format!("{}.{section}", self.name), key: key.to_owned() });
            }
            entries.retain(|a| !matching(a));
            self.revision += 1;
            return Ok(());
        };
        if present && entries.iter().filter(|a| matching(a)).all(|a| is_remove(&a.entry)) {
            return Ok(());
        }
        let mut marker = Map::new();
        let mut map_key = None;
        if info.kind == SectionKind::Map {
            map_key = Some(base.display.clone());
        } else {
            for field in &info.key_fields {
                if let Some(value) = base.entry.get(field) {
                    marker.insert(field.clone(), value.clone());
                }
            }
        }
        marker.insert("remove".into(), Value::Bool(true));
        let position = entries.iter().position(matching).unwrap_or(entries.len());
        entries.retain(|a| !matching(a));
        let at = position.min(entries.len());
        entries.insert(at, Authored { identity: Some(identity.clone()), display: base.display, map_key, entry: Value::Object(marker) });
        self.revision += 1;
        Ok(())
    }

    pub fn revert(&mut self, section: &str, key: &str) -> Result<(), ModelError> {
        let (index, identity) = self.locate(section, key)?;
        self.author[index].retain(|a| a.identity.as_deref() != Some(identity.as_str()));
        self.revision += 1;
        Ok(())
    }

    fn load_author(&mut self, doc: &Map<String, Value>) {
        for (name, value) in doc {
            if NOT_SECTIONS.contains(&name.as_str()) {
                continue;
            }
            let Some(index) = self.sections.iter().position(|s| &s.name == name).filter(|&i| self.sections[i].kind != SectionKind::Opaque) else {
                self.extra.insert(name.clone(), value.clone());
                continue;
            };
            let info = &self.sections[index];
            let pairs: Vec<(String, &Value)> = match (value, info.kind) {
                (Value::Object(map), SectionKind::Map) => map.iter().map(|(k, v)| (k.clone(), v)).collect(),
                (Value::Array(items), SectionKind::Array) => items.iter().map(|v| (String::new(), v)).collect(),
                _ => {
                    self.extra.insert(name.clone(), value.clone());
                    continue;
                }
            };
            for (map_key, entry) in pairs {
                let (identity, display) = match info.key_of(entry, &map_key) {
                    Some((identity, display)) => (Some(identity), display),
                    None => (None, String::new()),
                };
                self.author[index].push(Authored { identity, display, map_key: (!map_key.is_empty()).then_some(map_key), entry: entry.clone() });
            }
        }
        match doc.get("settings") {
            Some(Value::Object(settings)) => self.author_settings = settings.clone(),
            Some(Value::Null) | None => {}
            Some(other) => {
                self.extra.insert("settings".into(), other.clone());
            }
        }
    }

    pub fn edit_count(&self) -> usize {
        self.author.iter().map(Vec::len).sum::<usize>() + self.author_settings.len()
    }

    /// Whether the author's catalog differs from what was loaded or last saved; cached per edit.
    pub fn dirty(&self) -> bool {
        let key = (self.revision, self.baseline_generation);
        if let Some((cached, dirty)) = *self.dirty_cache.borrow()
            && cached == key
        {
            return dirty;
        }
        let dirty = self.author_document() != self.baseline;
        *self.dirty_cache.borrow_mut() = Some((key, dirty));
        dirty
    }

    pub fn author_document(&self) -> Map<String, Value> {
        let mut doc = Map::new();
        doc.insert("version".into(), self.version());
        if !self.author_settings.is_empty() {
            doc.insert("settings".into(), Value::Object(self.author_settings.clone()));
        }
        for (info, entries) in self.sections.iter().zip(&self.author) {
            if entries.is_empty() {
                continue;
            }
            if info.kind == SectionKind::Map {
                let map = entries
                    .iter()
                    .map(|a| (a.map_key.clone().filter(|k| !k.is_empty()).unwrap_or_else(|| a.display.clone()), a.entry.clone()))
                    .collect::<Map<_, _>>();
                doc.insert(info.name.clone(), Value::Object(map));
            } else {
                doc.insert(info.name.clone(), Value::Array(entries.iter().map(|a| a.entry.clone()).collect()));
            }
        }
        for (name, value) in &self.extra {
            if !doc.contains_key(name) {
                doc.insert(name.clone(), value.clone());
            }
        }
        doc
    }

    pub fn validate(&self, forms: Option<&dyn FormSource>) -> Vec<Problem> {
        let mut problems: Vec<Problem> = self.layer_problems.iter().chain(&self.author_problems).cloned().collect();
        let doc = Value::Object(self.author_document());
        for (info, entries) in self.sections.iter().zip(&self.author) {
            let mut seen = HashSet::new();
            for entry in entries {
                match entry.identity.as_deref() {
                    None => problems.push(Problem::new(&self.name, Some(&info.name), None, "entry has no key".into(), true)),
                    Some(identity) if seen.contains(identity) => {
                        problems.push(Problem::new(&self.name, Some(&info.name), Some(&entry.display), "duplicate key".into(), true));
                    }
                    Some(_) => {}
                }
                seen.insert(entry.identity.as_deref().unwrap_or_default());
            }
        }
        problems.extend(self.schema_problems(&doc));
        if let Some(forms) = forms {
            problems.extend(self.unresolved(forms));
        }
        problems
    }

    fn schema_problems(&self, doc: &Value) -> Vec<Problem> {
        let issues = match schema_problems(self.schema(), &self.schemas.registry, doc) {
            Ok(issues) => issues,
            Err(error) => return vec![Problem::new(&self.name, None, None, error.to_string(), true)],
        };
        issues
            .iter()
            .map(|issue| {
                let section = match issue.path.first() {
                    Some(PathPart::Key(name)) => Some(name.as_str()),
                    _ => None,
                };
                let key = section.and_then(|name| self.key_at(name, issue.path.get(1)?));
                Problem::new(&self.name, section, key.as_deref(), issue.text(), true)
            })
            .collect()
    }

    fn key_at(&self, section: &str, part: &PathPart) -> Option<String> {
        let index = self.sections.iter().position(|s| s.name == section)?;
        if self.sections[index].kind == SectionKind::Map {
            return Some(part.to_string());
        }
        match part {
            PathPart::Index(at) => self.author[index].get(*at).map(|a| a.display.clone()),
            PathPart::Key(_) => None,
        }
    }

    fn unresolved(&self, forms: &dyn FormSource) -> Vec<Problem> {
        struct Check<'a> {
            forms: &'a dyn FormSource,
            feature: &'a str,
            checked: HashMap<String, bool>,
            problems: Vec<Problem>,
        }
        impl Check<'_> {
            fn text(&mut self, text: &str, section: &str, key: Option<&str>) {
                if parse_form_key(text).is_none() {
                    return;
                }
                let resolves = *self.checked.entry(text.to_owned()).or_insert_with(|| self.forms.resolves(text));
                // A warning: catalogs also name FO76 records FO4 has no type for, which never appear in the converted plugin.
                if !resolves {
                    self.problems.push(Problem::new(self.feature, Some(section), key, format!("FormKey {text} does not resolve"), false));
                }
            }

            fn walk(&mut self, value: &Value, section: &str, key: Option<&str>) {
                match value {
                    Value::String(text) => self.text(text, section, key),
                    Value::Array(items) => items.iter().for_each(|item| self.walk(item, section, key)),
                    Value::Object(map) if !is_remove(value) => map.values().for_each(|item| self.walk(item, section, key)),
                    _ => {}
                }
            }
        }
        let mut check = Check { forms, feature: &self.name, checked: HashMap::new(), problems: Vec::new() };
        for (info, entries) in self.sections.iter().zip(&self.author) {
            for entry in entries.iter().filter(|e| !is_remove(&e.entry)) {
                check.walk(&entry.entry, &info.name, Some(&entry.display));
                if let Some(map_key) = entry.map_key.as_deref().filter(|k| !k.is_empty()) {
                    check.text(map_key, &info.name, Some(&entry.display));
                }
            }
        }
        check.walk(&Value::Object(self.author_settings.clone()), "settings", None);
        check.problems
    }

    /// Validates, then writes the catalog atomically (`<name>.json.tmp` beside the target, renamed over it).
    /// `guard` may refuse the target path.
    pub fn save(
        &mut self,
        forms: Option<&dyn FormSource>,
        guard: &dyn Fn(&Path) -> Result<(), CatalogSaveError>,
    ) -> Result<PathBuf, CatalogSaveError> {
        let blocking: Vec<Problem> = self.validate(forms).into_iter().filter(|p| p.blocking).collect();
        if let Some(first) = blocking.first() {
            return Err(CatalogSaveError {
                message: format!("{}: {} problem(s), first: {}", self.name, blocking.len(), first.message),
                problems: blocking,
            });
        }
        guard(&self.author_path)?;
        let doc = self.author_document();
        write_atomically(&self.name, &self.plugin, &self.author_path, &doc).map_err(|e| CatalogSaveError::new(e.to_string()))?;
        self.baseline = doc;
        self.baseline_generation += 1;
        Ok(self.author_path.clone())
    }
}

fn build_sections(schemas: &Schemas, schema: &Value) -> Vec<Section> {
    let Some(properties) = schema.get("properties").and_then(Value::as_object) else { return Vec::new() };
    properties
        .iter()
        .filter(|(name, _)| !NOT_SECTIONS.contains(&name.as_str()))
        .map(|(name, node)| {
            let node = schemas.resolve(schema, node);
            let key = node.get("x-key");
            let (kind, key_fields) = if node.get("x-opaque").is_some_and(|v| v.as_bool().unwrap_or(!v.is_null())) {
                (SectionKind::Opaque, Vec::new())
            } else if key.and_then(Value::as_str) == Some("map") {
                (SectionKind::Map, Vec::new())
            } else {
                let fields = key.and_then(Value::as_array).into_iter().flatten().filter_map(|f| f.as_str().map(str::to_owned)).collect();
                (SectionKind::Array, fields)
            };
            let ordered = node.get("x-order").and_then(Value::as_str) == Some("entries");
            Section { name: name.clone(), kind, key_fields, ordered, node }
        })
        .collect()
}

static SCRATCH: AtomicU64 = AtomicU64::new(0);

fn write_atomically(feature: &str, plugin: &str, target: &Path, doc: &Map<String, Value>) -> std::io::Result<()> {
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let scratch = std::env::temp_dir().join(format!("catalog_save_{}_{}", std::process::id(), SCRATCH.fetch_add(1, Ordering::Relaxed)));
    let result = write_document(feature, plugin, doc, &scratch).and_then(|written| {
        let mut staged = target.as_os_str().to_owned();
        staged.push(".tmp");
        std::fs::copy(written, &staged)?;
        std::fs::rename(staged, target)
    });
    let _ = std::fs::remove_dir_all(&scratch);
    result
}
