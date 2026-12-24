//! Localized-string rewriting for a mod's authoring YAML (`yaml/plugin.yaml` + `yaml/records/<SIG>/*.yaml`).
//!
//! Literal strings in localized fields (`Name`, `Description`, ...) become `{TargetLanguage, Values}` blocks
//! with one row per language; ids and string tables stay the builder's job. Comments in the YAML are not
//! preserved when a file is rewritten.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};
use walkdir::WalkDir;

use crate::error::BuildError;
use crate::yaml_edit::{ItemEdit, restore_promoted, rewrite_field_items, set_header_flags};

const HEADER_FLAG_LOCALIZED: u64 = 0x80;

pub const LANGUAGE_ORDER: [&str; 11] = [
    "Chinese", "German", "English", "Spanish", "Spanish_Mexico", "French", "Italian", "Japanese", "Polish",
    "Portuguese_Brazil", "Russian",
];

const NLLB_LANG_MAP: [(&str, &str); 11] = [
    ("Chinese", "zho_Hans"),
    ("German", "deu_Latn"),
    ("English", "eng_Latn"),
    ("Spanish", "spa_Latn"),
    ("Spanish_Mexico", "spa_Latn"),
    ("French", "fra_Latn"),
    ("Italian", "ita_Latn"),
    ("Japanese", "jpn_Jpan"),
    ("Polish", "pol_Latn"),
    ("Portuguese_Brazil", "por_Latn"),
    ("Russian", "rus_Cyrl"),
];

const LOCALIZED_FIELDS: [&str; 10] =
    ["Name", "Description", "ShortName", "FULL", "DESC", "SHRT", "NNAM", "NAM1", "RNAM", "ITXT"];

pub const ENGLISH_NLLB: &str = "eng_Latn";

pub fn nllb_code(language: &str) -> Option<&'static str> {
    NLLB_LANG_MAP.iter().find(|(name, _)| *name == language).map(|(_, code)| *code)
}

/// Translates English `text` into the NLLB language `target` (e.g. `deu_Latn`).
pub trait Translator {
    fn translate(&self, text: &str, target: &str) -> Result<String, String>;
}

impl<F: Fn(&str, &str) -> Result<String, String>> Translator for F {
    fn translate(&self, text: &str, target: &str) -> Result<String, String> {
        self(text, target)
    }
}

/// String tables keyed by language display name (`German`), then string id.
pub type Tables = HashMap<String, HashMap<u32, String>>;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct TranslateReport {
    pub translated: usize,
    pub skipped: usize,
    pub errors: Vec<String>,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct RestoreReport {
    pub records: usize,
    pub fields: usize,
    pub unresolved: usize,
    pub languages: usize,
    pub strings_dir: Option<PathBuf>,
    pub errors: Vec<String>,
}

pub fn is_translatable_field(key: &str, value: &Value) -> bool {
    LOCALIZED_FIELDS.contains(&key) && value.as_str().is_some_and(|text| !text.trim().is_empty())
}

/// `{field_name: english_text}` for every literal localized field in a record document.
pub fn find_translatable_paths(doc: &Value) -> BTreeMap<String, String> {
    let mut found = BTreeMap::new();
    for (key, value) in single_key_entries(doc) {
        if is_translatable_field(key, value) {
            found.insert(key.clone(), value.as_str().unwrap_or_default().to_string());
        }
    }
    found
}

fn single_key_entries(doc: &Value) -> impl Iterator<Item = (&String, &Value)> {
    doc.get("fields")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_object)
        .filter(|entry| entry.len() == 1)
        .flat_map(|entry| entry.iter())
}

pub fn build_localized_field(translations: &HashMap<String, String>) -> Value {
    let rows: Vec<Value> = LANGUAGE_ORDER
        .iter()
        .filter_map(|language| {
            translations.get(*language).map(|text| json!({"Language": language, "String": text}))
        })
        .collect();
    json!({"TargetLanguage": "English", "Values": rows})
}

/// One entry per language; a failed language falls back to the English text so every record has a full set.
pub fn translate_to_all_languages(english: &str, translator: &dyn Translator) -> HashMap<String, String> {
    NLLB_LANG_MAP
        .iter()
        .map(|(language, code)| {
            let text = if *code == ENGLISH_NLLB {
                english.to_string()
            } else {
                translator.translate(english, code).unwrap_or_else(|_| english.to_string())
            };
            (language.to_string(), text)
        })
        .collect()
}

fn field_edits(doc: &Value, translator: &dyn Translator) -> Vec<ItemEdit> {
    let fields = doc.get("fields").and_then(Value::as_array).into_iter().flatten();
    fields
        .enumerate()
        .filter_map(|(index, entry)| {
            let map = entry.as_object().filter(|map| map.len() == 1)?;
            let (key, value) = map.iter().next()?;
            is_translatable_field(key, value).then(|| {
                let english = value.as_str().unwrap_or_default().to_string();
                let block = build_localized_field(&translate_to_all_languages(&english, translator));
                ItemEdit { index, key: key.clone(), english, block }
            })
        })
        .collect()
}

fn read_yaml(path: &Path) -> Result<Value, String> {
    let text = source_vfs::read_to_string(path).map_err(|err| err.to_string())?;
    serde_saphyr::from_str(text.strip_prefix('\u{feff}').unwrap_or(&text)).map_err(|err| err.to_string())
}

fn write_text(path: &Path, text: &str) -> Result<(), String> {
    std::fs::write(path, text).map_err(|err| err.to_string())
}

fn io_error(path: &Path, message: String) -> BuildError {
    BuildError::Message(format!("{}: {message}", path.display()))
}

fn plugin_name(yaml_dir: &Path) -> Option<String> {
    let doc = read_yaml(&yaml_dir.join("plugin.yaml")).ok()?;
    doc.get("plugin").and_then(Value::as_str).filter(|name| !name.is_empty()).map(str::to_string)
}

/// ORs the Localized bit into `header.flags` of `plugin.yaml`; idempotent.
pub fn set_localized_flag(yaml_dir: &Path) -> Result<(), BuildError> {
    let path = yaml_dir.join("plugin.yaml");
    if !source_vfs::is_file(&path) {
        return Ok(());
    }
    let doc = read_yaml(&path).map_err(|err| io_error(&path, err))?;
    let Some(header) = doc.get("header").and_then(Value::as_object) else { return Ok(()) };
    let flags = match header.get("flags") {
        Some(Value::Number(number)) => number.as_u64().unwrap_or(0),
        Some(Value::String(text)) => parse_flag_text(text),
        _ => 0,
    };
    let updated = flags | HEADER_FLAG_LOCALIZED;
    if updated == flags {
        return Ok(());
    }
    let text = source_vfs::read_to_string(&path).map_err(|err| io_error(&path, err.to_string()))?;
    let edited = set_header_flags(&text, updated).map_err(|err| io_error(&path, err))?;
    write_text(&path, &edited).map_err(|err| io_error(&path, err))
}

fn parse_flag_text(text: &str) -> u64 {
    let trimmed = text.trim();
    if !trimmed.is_empty() && trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return trimmed.parse().unwrap_or(0);
    }
    let hex = trimmed.trim_start_matches("0x").trim_start_matches("0X");
    u64::from_str_radix(hex, 16).unwrap_or(0)
}

fn record_files(records_root: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut sig_dirs: Vec<PathBuf> = std::fs::read_dir(records_root)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| source_vfs::is_dir(&path))
        .collect();
    sig_dirs.sort();
    for dir in sig_dirs {
        let mut names: Vec<PathBuf> = std::fs::read_dir(&dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "yaml"))
            .collect();
        names.sort();
        files.extend(names);
    }
    files
}

fn validated_roots(mod_dir: &Path) -> Result<(PathBuf, PathBuf), BuildError> {
    let yaml_dir = mod_dir.join("yaml");
    if !source_vfs::is_dir(&yaml_dir) {
        return Err(BuildError::Message(format!("No yaml/ directory found in {}", mod_dir.display())));
    }
    if plugin_name(&yaml_dir).is_none() {
        return Err(BuildError::Message(format!(
            "No plugin.yaml (with a 'plugin:' field) found in {}",
            yaml_dir.display()
        )));
    }
    let records_root = yaml_dir.join("records");
    if !source_vfs::is_dir(&records_root) {
        return Err(BuildError::Message(format!("No records/ directory found in {}", yaml_dir.display())));
    }
    Ok((yaml_dir, records_root))
}

/// Every distinct literal localized string in the mod, in first-seen order. Feed these to a batch backend
/// before [`translate_mod`].
pub fn collect_translatable_strings(mod_dir: &Path) -> Result<Vec<String>, BuildError> {
    let (_, records_root) = validated_roots(mod_dir)?;
    let mut seen = Vec::new();
    for file in record_files(&records_root) {
        let Ok(doc) = read_yaml(&file) else { continue };
        for (key, value) in single_key_entries(&doc) {
            if is_translatable_field(key, value) {
                let text = value.as_str().unwrap_or_default().to_string();
                if !seen.contains(&text) {
                    seen.push(text);
                }
            }
        }
    }
    Ok(seen)
}

/// Rewrites every literal localized string under `mod_dir/yaml/records` into a `Values` block for all
/// languages, then sets the Localized flag when no file failed.
pub fn translate_mod(
    mod_dir: &Path,
    translator: &dyn Translator,
    progress: &mut dyn FnMut(&str),
) -> Result<TranslateReport, BuildError> {
    let (yaml_dir, records_root) = validated_roots(mod_dir)?;
    let files = record_files(&records_root);
    progress(&format!("Scanning {} record YAML file(s)...", files.len()));

    let mut report = TranslateReport::default();
    for file in files {
        let name = file.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let outcome = (|| -> Result<usize, String> {
            let doc = read_yaml(&file)?;
            if !doc.is_object() {
                return Ok(0);
            }
            let edits = field_edits(&doc, translator);
            if !edits.is_empty() {
                progress(&format!("  Rewriting {name} ({} field(s))...", edits.len()));
                let text = source_vfs::read_to_string(&file).map_err(|err| err.to_string())?;
                write_text(&file, &rewrite_field_items(&text, &edits)?)?;
            }
            Ok(edits.len())
        })();
        match outcome {
            Ok(0) => report.skipped += 1,
            Ok(count) => report.translated += count,
            Err(err) => {
                let message = format!("Failed to process {name}: {err}");
                progress(&format!("  Warning: {message}"));
                report.errors.push(message);
                report.skipped += 1;
            }
        }
    }

    if report.errors.is_empty() {
        set_localized_flag(&yaml_dir)?;
        progress("Set Localized flag in plugin.yaml.");
    }
    progress(&format!(
        "Translation complete — {} field(s) translated, {} file(s) skipped, {} error(s).",
        report.translated,
        report.skipped,
        report.errors.len()
    ));
    Ok(report)
}

fn decode_raw_hex(raw_hex: &Value) -> Option<u32> {
    let cleaned = raw_hex.as_str()?.trim();
    let head = cleaned.get(..8)?;
    let mut bytes = [0u8; 4];
    for (slot, pair) in bytes.iter_mut().zip(head.as_bytes().chunks(2)) {
        *slot = u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()?;
    }
    Some(u32::from_le_bytes(bytes))
}

/// Both keys are required: an unparsed subrecord blob carries `raw_hex` alone.
fn is_promoted_string(value: &Value) -> bool {
    value.as_object().is_some_and(|map| map.contains_key("raw_hex") && map.contains_key("TargetLanguage"))
}

/// The `Values` block for a promoted field, or `None` when its id is 0 or resolves to nothing, so an
/// unreadable table leaves the record's text untouched.
fn restored_field(value: &Value, tables: &Tables) -> Option<Value> {
    let id = decode_raw_hex(value.get("raw_hex")?).filter(|id| *id != 0)?;
    let translations: HashMap<String, String> = LANGUAGE_ORDER
        .iter()
        .filter_map(|language| {
            tables.get(*language)?.get(&id).map(|text| (language.to_string(), text.clone()))
        })
        .collect();
    (!translations.is_empty()).then(|| build_localized_field(&translations))
}

/// Restores every promoted string under `node`, nested ones included. Returns (restored, unresolved).
fn restore_node(node: &mut Value, tables: &Tables) -> (usize, usize) {
    let (mut restored, mut unresolved) = (0, 0);
    match node {
        Value::Object(map) => restore_map(map, tables, &mut restored, &mut unresolved),
        Value::Array(items) => {
            for item in items {
                let (r, u) = restore_node(item, tables);
                restored += r;
                unresolved += u;
            }
        }
        _ => {}
    }
    (restored, unresolved)
}

fn restore_map(map: &mut Map<String, Value>, tables: &Tables, restored: &mut usize, unresolved: &mut usize) {
    for value in map.values_mut() {
        if is_promoted_string(value) {
            match restored_field(value, tables) {
                Some(block) => {
                    *value = block;
                    *restored += 1;
                }
                None => *unresolved += 1,
            }
        } else {
            let (r, u) = restore_node(value, tables);
            *restored += r;
            *unresolved += u;
        }
    }
}

fn default_strings_dirs(mod_dir: &Path) -> [PathBuf; 3] {
    [mod_dir.join("data").join("Strings"), mod_dir.join("yaml").join("Strings"), mod_dir.join("Strings")]
}

pub type TableLoader<'a> = &'a dyn Fn(&str, &Path) -> Result<Tables, String>;

/// Migrates `{TargetLanguage, raw_hex}` fields back to `Values` blocks using the mod's shipped string tables.
/// Ids missing from every table are counted under `unresolved` and left alone.
pub fn restore_localized_values(
    mod_dir: &Path,
    strings_dir: Option<&Path>,
    load_tables: TableLoader,
    progress: &mut dyn FnMut(&str),
) -> RestoreReport {
    let failed = |strings_dir: Option<PathBuf>, error: String| RestoreReport {
        strings_dir,
        errors: vec![error],
        ..RestoreReport::default()
    };
    let yaml_dir = mod_dir.join("yaml");
    let Some(plugin) = plugin_name(&yaml_dir) else { return failed(None, "no readable plugin.yaml".into()) };

    let candidates: Vec<PathBuf> =
        strings_dir.map_or_else(|| default_strings_dirs(mod_dir).to_vec(), |dir| vec![dir.to_path_buf()]);
    let Some(source) = candidates.into_iter().find(|dir| source_vfs::is_dir(&dir)) else {
        return failed(None, format!("no string tables found for {plugin}"));
    };
    let tables = match load_tables(&plugin, &source) {
        Ok(tables) => tables,
        Err(err) => return failed(Some(source), format!("could not read tables: {err}")),
    };

    let languages = LANGUAGE_ORDER.iter().filter(|lang| tables.get(**lang).is_some_and(|t| !t.is_empty())).count();
    progress(&format!("loaded {languages} language table(s) from {}", source.display()));

    let mut report = RestoreReport { languages, strings_dir: Some(source), ..RestoreReport::default() };
    let walker = WalkDir::new(yaml_dir.join("records")).sort_by_file_name().into_iter().flatten();
    for entry in walker.filter(|e| e.file_type().is_file()) {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !(name.ends_with(".yaml") || name.ends_with(".yml")) {
            continue;
        }
        let doc = match read_yaml(entry.path()) {
            Ok(doc) => doc,
            Err(err) => {
                report.errors.push(format!("{name}: {err}"));
                continue;
            }
        };
        if !doc.is_object() {
            continue;
        }
        let (changed, missed) = count_restorable(&doc, &tables);
        report.unresolved += missed;
        if changed == 0 {
            continue;
        }
        let edited = source_vfs::read_to_string(entry.path())
            .map_err(|err| err.to_string())
            .and_then(|text| restore_promoted(&text, &|block| restored_field(block, &tables)))
            .and_then(|(text, replaced)| {
                if replaced == changed { Ok(text) } else { Err("could not place every field in the text".to_string()) }
            })
            .and_then(|text| write_text(entry.path(), &text));
        match edited {
            Ok(()) => {
                report.records += 1;
                report.fields += changed;
            }
            Err(err) => report.errors.push(format!("{name}: {err}")),
        }
    }
    progress(&format!(
        "restored {} field(s) across {} record(s); {} unresolved",
        report.fields, report.records, report.unresolved
    ));
    report
}

/// The shipped-table loader: reads `<plugin>_<lang>.*STRINGS` under `strings_dir` through the esp crate.
#[cfg(feature = "native-hooks")]
pub fn load_tables_native(plugin: &str, strings_dir: &Path) -> Result<Tables, String> {
    use esp_authoring_core::languages::language_code;
    use esp_authoring_core::plugin_runtime::strings::load_all_string_tables_native;

    let (rows, _types) =
        load_all_string_tables_native(plugin, strings_dir.to_str()).map_err(|err| format!("{err:?}"))?;
    let mut tables = Tables::new();
    for language in LANGUAGE_ORDER {
        let code = language_code(Some(language));
        let table: HashMap<u32, String> =
            rows.iter().filter(|(lang, _, _)| *lang == code).map(|(_, id, text)| (*id, text.clone())).collect();
        tables.insert(language.to_string(), table);
    }
    Ok(tables)
}

fn count_restorable(doc: &Value, tables: &Tables) -> (usize, usize) {
    restore_node(&mut doc.clone(), tables)
}
