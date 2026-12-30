//! Install-time Tales Config: the in-game TALES CONFIG settings, applied to the deployed TOML.
//!
//! `resources/tales_config/schema.json` and `resources/tales_template.toml.tmpl` are generated from Tales'
//! `TalesConfigRules.cpp` by the Tales config sync tool; do not edit them by hand. Values are typed by the
//! key's Hungarian prefix (`b` bool, `i` int, `f` float, anything else string), the types the plugin's typed
//! getters read.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use serde::Deserialize;
use toml_edit::{DocumentMut, Item, Table, Value};

pub const CONFIG_RELATIVE_PATH: &str = "F4SE/Plugins/B21_TalesFromAppalachia.toml";

const SCHEMA_JSON: &str = include_str!("../../resources/tales_config/schema.json");
const TEMPLATE: &str = include_str!("resources/tales_template.toml.tmpl");

const TRUE_WORDS: [&str; 4] = ["1", "true", "yes", "on"];
const FALSE_WORDS: [&str; 4] = ["0", "false", "no", "off"];

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Choice {
    pub value: String,
    pub label: String,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Setting {
    pub section: String,
    pub key: String,
    pub label: String,
    pub help: String,
    pub kind: String,
    pub default: String,
    pub min: f64,
    pub max: f64,
    pub step: f64,
    pub applies: String,
    #[serde(default)]
    pub choices: Vec<Choice>,
    /// `key=value` in the same section, written when the user edits this row (a color picking its mode).
    #[serde(default)]
    pub selects: String,
}

impl Setting {
    pub fn id(&self) -> String {
        format!("{}/{}", self.section, self.key)
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Group {
    pub title: String,
    pub settings: Vec<Setting>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Page {
    pub title: String,
    pub icon: String,
    pub groups: Vec<Group>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Schema {
    pub pages: Vec<Page>,
    /// Free-form tables (rows the player adds or removes) carried from the deployed file whole.
    #[serde(default)]
    pub tables: Vec<String>,
}

impl Schema {
    pub fn settings(&self) -> impl Iterator<Item = &Setting> {
        self.pages.iter().flat_map(|page| &page.groups).flat_map(|group| &group.settings)
    }
}

pub fn load_schema() -> &'static Schema {
    static SCHEMA: OnceLock<Schema> = OnceLock::new();
    SCHEMA.get_or_init(|| serde_json::from_str(SCHEMA_JSON).expect("bundled tales_config schema.json is valid"))
}

/// CRLF is normalised to LF whatever the checkout's line endings.
pub fn template_text() -> &'static str {
    static TEXT: OnceLock<String> = OnceLock::new();
    TEXT.get_or_init(|| TEMPLATE.replace("\r\n", "\n"))
}

/// Mirrors `TalesConfigRules.cpp` `MatchesSearch`: every word in the label, help, key, a choice or the titles.
pub fn matches_search(page: &Page, group: &Group, setting: &Setting, query: &str) -> bool {
    let fields: Vec<String> = [&setting.label, &setting.help, &setting.key, &page.title, &group.title]
        .into_iter()
        .chain(setting.choices.iter().map(|choice| &choice.label))
        .map(|field| field.to_lowercase())
        .collect();
    query.to_lowercase().split_whitespace().all(|word| fields.iter().any(|field| field.contains(word)))
}


pub type Config = DocumentMut;

/// A file that is not valid TOML reads as empty, so every setting shows its default.
pub fn parse_config(text: &str) -> Config {
    text.parse().unwrap_or_default()
}

fn find_table<'a>(root: &'a Table, section: &str) -> Option<&'a Table> {
    section.split('.').try_fold(root, |table, part| table.get(part)?.as_table())
}

fn table_mut<'a>(doc: &'a mut DocumentMut, section: &str) -> &'a mut Table {
    let mut table = doc.as_table_mut();
    for part in section.split('.') {
        let item = table.entry(part).or_insert_with(|| {
            let mut new = Table::new();
            new.set_implicit(true);
            Item::Table(new)
        });
        if !item.is_table() {
            *item = Item::Table(Table::new());
        }
        table = item.as_table_mut().expect("made a table above");
    }
    table
}

/// The value as the dialog's edit strings spell it: bools `1`/`0`, numbers and strings as text.
fn render(value: &Value) -> Option<String> {
    match value {
        Value::Boolean(b) => Some(if *b.value() { "1" } else { "0" }.to_owned()),
        Value::Integer(i) => Some(i.value().to_string()),
        Value::Float(f) => Some(f.value().to_string()),
        Value::String(s) => Some(s.value().clone()),
        _ => None,
    }
}

fn get(config: &Config, section: &str, key: &str) -> Option<String> {
    render(find_table(config.as_table(), section)?.get(key)?.as_value()?)
}

fn hungarian(key: &str) -> Option<char> {
    let mut chars = key.chars();
    let prefix = chars.next()?;
    (matches!(prefix, 'b' | 'i' | 'f') && chars.next()?.is_ascii_uppercase()).then_some(prefix)
}

/// `text` as the key's type: its Hungarian prefix, else the type already in the file, else a string.
/// `None` when the text is not a value of that type.
fn typed(key: &str, existing: Option<&Value>, text: &str) -> Option<Value> {
    let kind = hungarian(key).unwrap_or(match existing {
        Some(Value::Boolean(_)) => 'b',
        Some(Value::Integer(_)) => 'i',
        Some(Value::Float(_)) => 'f',
        _ => 's',
    });
    let trimmed = text.trim().to_lowercase();
    match kind {
        'b' if TRUE_WORDS.contains(&trimmed.as_str()) => Some(true.into()),
        'b' if FALSE_WORDS.contains(&trimmed.as_str()) => Some(false.into()),
        'b' => None,
        'i' => trimmed
            .parse::<i64>()
            .ok()
            .or_else(|| trimmed.parse::<f64>().ok().filter(|v| v.is_finite()).map(|v| v.round() as i64))
            .map(Value::from),
        'f' => trimmed.parse::<f64>().ok().filter(|v| v.is_finite()).map(Value::from),
        _ => Some(text.into()),
    }
}

/// Sets `key` in `[section]`, keeping the key's comments and the value's spacing.
fn set_in(doc: &mut DocumentMut, section: &str, key: &str, value: &str) {
    let table = table_mut(doc, section);
    match table.get_mut(key).and_then(Item::as_value_mut) {
        Some(existing) => {
            if let Some(mut new) = typed(key, Some(existing), value) {
                *new.decor_mut() = existing.decor().clone();
                *existing = new;
            }
        }
        None => {
            if let Some(new) = typed(key, None, value) {
                table.insert(key, Item::Value(new));
            }
        }
    }
}

pub fn set_value(text: &str, section: &str, key: &str, value: &str) -> String {
    let Ok(mut doc) = text.parse::<DocumentMut>() else { return text.to_owned() };
    set_in(&mut doc, section, key, value);
    doc.to_string()
}

fn walk(table: &Table, section: &str, visit: &mut dyn FnMut(&str, &str, &Value)) {
    for (key, item) in table.iter() {
        match item {
            Item::Table(child) => {
                let path = if section.is_empty() { key.to_owned() } else { format!("{section}.{key}") };
                walk(child, &path, visit);
            }
            Item::Value(value) if !section.is_empty() => visit(section, key, value),
            _ => {}
        }
    }
}

/// The shipped template holding every value an already-deployed file set. Schema `tables` (e.g. ConditionTiers) are
/// copied whole so rows the player removed stay removed; every other key is carried one by one, so new template keys
/// and comments arrive with each install. A deployed file that is not valid TOML is replaced by the template.
pub fn carry_forward(existing: Option<&str>, template: Option<&str>, schema: &Schema) -> String {
    let template = template.unwrap_or(template_text());
    let Some(existing) = existing.and_then(|text| text.parse::<DocumentMut>().ok()) else { return template.to_owned() };
    let Ok(mut out) = template.parse::<DocumentMut>() else { return template.to_owned() };
    for name in &schema.tables {
        let Some(source) = find_table(existing.as_table(), name) else { continue };
        let target = table_mut(&mut out, name);
        target.clear();
        for (key, _) in source.iter() {
            let (key, item) = source.get_key_value(key).expect("iterated key");
            target.insert_formatted(key, item.clone());
        }
    }
    walk(existing.as_table(), "", &mut |section, key, value| {
        if schema.tables.iter().any(|table| table == section) {
            return;
        }
        if let Some(text) = render(value) {
            set_in(&mut out, section, key, &text);
        }
    });
    out.to_string()
}


pub fn format_bool(on: bool) -> &'static str {
    if on { "1" } else { "0" }
}

pub fn key_code(value: &str) -> u32 {
    let number = value.trim().split(',').next().unwrap_or("");
    if number.is_empty() || !number.chars().all(|c| c.is_ascii_digit()) {
        return 0;
    }
    number.parse::<u32>().ok().filter(|code| *code <= 255).unwrap_or(0)
}

pub fn format_key(vk: i64) -> String {
    format!("{},0", if 0 < vk && vk < 256 { vk } else { 0 })
}

pub fn format_number(value: f64, step: f64) -> String {
    let mut decimals = 0;
    let mut scaled = step;
    while decimals < 4 && (scaled - scaled.round()).abs() > 1e-6 {
        decimals += 1;
        scaled *= 10.0;
    }
    if decimals == 0 && step >= 1.0 {
        return format!("{}", (value.abs() + 0.5).floor().copysign(value) as i64);
    }
    let mut text = format!("{value:.*}", decimals.max(1));
    while text.len() > 1 && text.ends_with('0') && text.as_bytes()[text.len() - 2] != b'.' {
        text.pop();
    }
    text
}

pub fn read_bool(value: Option<&str>, fallback: bool) -> bool {
    let lowered = value.unwrap_or("").to_lowercase();
    if TRUE_WORDS.contains(&lowered.as_str()) {
        true
    } else if FALSE_WORDS.contains(&lowered.as_str()) {
        false
    } else {
        fallback
    }
}

pub fn read(config: &Config, setting: &Setting) -> String {
    match get(config, &setting.section, &setting.key) {
        Some(value) if setting.kind == "text" || !value.trim().is_empty() => value,
        _ => setting.default.clone(),
    }
}

pub fn read_toggle(config: &Config, setting: &Setting) -> bool {
    read_bool(get(config, &setting.section, &setting.key).as_deref(), setting.default == "1")
}

pub fn read_number(config: &Config, setting: &Setting) -> f64 {
    let fallback = setting.default.trim().parse::<f64>().unwrap_or(0.0);
    let raw = get(config, &setting.section, &setting.key).unwrap_or_default();
    let raw = raw.trim();
    let parsed = if setting.kind == "int" { raw.parse::<i64>().ok().map(|v| v as f64) } else { raw.parse::<f64>().ok() };
    let value = parsed.filter(|v| v.is_finite()).unwrap_or(fallback);
    value.max(setting.min).min(setting.max)
}

/// `RRGGBB` (optionally `#`-prefixed) as `0xRRGGBB`; malformed text is 0, as in `ParseColor`.
pub fn parse_color(text: &str) -> u32 {
    let text = text.trim();
    let text = text.strip_prefix('#').unwrap_or(text);
    if text.len() != 6 || !text.chars().all(|c| c.is_ascii_hexdigit()) {
        return 0;
    }
    u32::from_str_radix(text, 16).unwrap_or(0)
}

pub fn format_color(rgb: u32) -> String {
    format!("{:06X}", rgb & 0xFF_FFFF)
}

/// A color row's 0-255 channels in `<key>R/G/B`; each missing one takes the default's channel.
pub fn read_color(config: &Config, setting: &Setting) -> u32 {
    let fallback = parse_color(&setting.default);
    let mut rgb = 0;
    for (index, channel) in ["R", "G", "B"].into_iter().enumerate() {
        let shift = 16 - 8 * index as u32;
        let raw = get(config, &setting.section, &format!("{}{channel}", setting.key));
        let value = raw
            .and_then(|raw| raw.trim().parse::<i64>().ok())
            .unwrap_or(i64::from(fallback >> shift & 0xFF));
        rgb |= (value.clamp(0, 255) as u32) << shift;
    }
    rgb
}

pub fn set_color(text: &str, setting: &Setting, rgb: u32) -> String {
    let mut text = text.to_owned();
    for (index, channel) in ["R", "G", "B"].into_iter().enumerate() {
        let value = rgb >> (16 - 8 * index as u32) & 0xFF;
        text = set_value(&text, &setting.section, &format!("{}{channel}", setting.key), &value.to_string());
    }
    text
}

/// `1.0` in the file and `"1"` as the default are the same value.
pub fn is_default(config: &Config, setting: &Setting) -> bool {
    match setting.kind.as_str() {
        "toggle" => read_toggle(config, setting) == (setting.default == "1"),
        "int" | "float" => {
            (read_number(config, setting) - setting.default.trim().parse::<f64>().unwrap_or(0.0)).abs() < 1e-6
        }
        "key" => key_code(&read(config, setting)) == key_code(&setting.default),
        "color" => read_color(config, setting) == parse_color(&setting.default),
        _ => read(config, setting) == setting.default,
    }
}


/// One row's value; a color's `RRGGBB` value fills its three channel keys.
pub fn write_setting(text: &str, setting: &Setting, value: &str) -> String {
    if setting.kind == "color" {
        return set_color(text, setting, parse_color(value));
    }
    set_value(text, &setting.section, &setting.key, value)
}

/// Write the dialog's pending `("Section/key", value)` edits into `text`; unknown ids are ignored.
pub fn apply_edits(text: &str, edits: &[(String, String)], schema: &Schema) -> String {
    let mut text = text.to_owned();
    for (setting_id, value) in edits {
        if let Some(setting) = schema.settings().find(|s| s.id() == *setting_id) {
            text = write_setting(&text, setting, value);
        }
    }
    text
}

fn read_deployed_at(data_dir: Option<&Path>, relative: &str) -> Option<String> {
    let bytes = source_vfs::read(data_dir?.join(relative)).ok()?;
    let body = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes);
    String::from_utf8(body.to_vec()).ok()
}

pub fn read_deployed(data_dir: Option<&Path>) -> Option<String> {
    read_deployed_at(data_dir, CONFIG_RELATIVE_PATH)
}

// Fusion HUD: the companion HUD plugin's own config, shown after Tales' pages.

pub const FUSION_HUD_CONFIG_RELATIVE_PATH: &str = "F4SE/Plugins/FusionHUD.toml";
/// Pending Fusion HUD edits share the project's edits map under this prefix on the `Section/key` id.
pub const FUSION_HUD_EDIT_PREFIX: &str = "fusion_hud:";

const FUSION_HUD_SCHEMA_JSON: &str = include_str!("../../resources/fusion_hud_config/schema.json");
const FUSION_HUD_TEMPLATE: &str = include_str!("../../resources/fusion_hud_config/FusionHUD.toml");

pub fn load_fusion_hud_schema() -> &'static Schema {
    static SCHEMA: OnceLock<Schema> = OnceLock::new();
    SCHEMA.get_or_init(|| serde_json::from_str(FUSION_HUD_SCHEMA_JSON).expect("bundled fusion_hud_config schema.json is valid"))
}

pub fn fusion_hud_template_text() -> &'static str {
    static TEXT: OnceLock<String> = OnceLock::new();
    TEXT.get_or_init(|| FUSION_HUD_TEMPLATE.replace("\r\n", "\n"))
}

pub fn read_fusion_hud_deployed(data_dir: Option<&Path>) -> Option<String> {
    read_deployed_at(data_dir, FUSION_HUD_CONFIG_RELATIVE_PATH)
}

pub fn write_fusion_hud_install_config(
    data_dir: &Path,
    existing: Option<&str>,
    edits: &[(String, String)],
) -> io::Result<PathBuf> {
    let path = data_dir.join(FUSION_HUD_CONFIG_RELATIVE_PATH);
    if let Some(parent) = path.parent() {
        crate::util::named_fs::create_dir_all(parent)?;
    }
    let schema = load_fusion_hud_schema();
    let text = apply_edits(&carry_forward(existing, Some(fusion_hud_template_text()), schema), edits, schema);
    crate::util::named_fs::write(&path, text)?;
    Ok(path)
}

/// What the file will hold after the next install: shipped template, then deployed file, then edits.
pub fn effective_text(data_dir: Option<&Path>, edits: &[(String, String)]) -> String {
    let schema = load_schema();
    apply_edits(&carry_forward(read_deployed(data_dir).as_deref(), None, schema), edits, schema)
}

pub fn write_install_config(data_dir: &Path, existing: Option<&str>, edits: &[(String, String)]) -> io::Result<PathBuf> {
    let path = data_dir.join(CONFIG_RELATIVE_PATH);
    if let Some(parent) = path.parent() {
        crate::util::named_fs::create_dir_all(parent)?;
    }
    let schema = load_schema();
    crate::util::named_fs::write(&path, apply_edits(&carry_forward(existing, None, schema), edits, schema))?;
    Ok(path)
}
