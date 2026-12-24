//! Native UI string tables for XSE plugins. `fusionframework::translations::Text("$<Table>_Key", "English")`
//! calls in a mod's C++ become `<Table>_en.txt` plus a machine-translated `<Table>_<language>.txt` for every
//! other Fallout 4 language (UTF-16LE with BOM, CRLF, `key<TAB>text`).
//!
//! Only keys starting `$<Table>_` are the mod's own; any other key is one of FO4's, which the game already
//! carries in every language. A hand-edited language line is kept: the state file records what this tool
//! last wrote, so an edit shows up as a difference.
//!
//! Text keyed by its own English (`Text("English")`, `Format("English {}", ...)`, a registration's
//! `.settingsLabel = "..."` / `.settingsCategory = "..."`) gets [`key_of`]'s `$T_<hash>` key, the one
//! `translations::KeyOf` computes at run time. Labels that only arrive as data are listed by hand, one per line.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use walkdir::WalkDir;

use crate::translation::Translator;

/// Fallout 4 `sLanguage` code -> NLLB code. The game's "cn" is Traditional Chinese; "zhhans" (Simplified Chinese)
/// is no game language, only a choice in the Fusion Settings language picker.
pub const LANGUAGES: [(&str, &str); 12] = [
    ("cn", "zho_Hant"),
    ("de", "deu_Latn"),
    ("es", "spa_Latn"),
    ("esmx", "spa_Latn"),
    ("fr", "fra_Latn"),
    ("it", "ita_Latn"),
    ("ja", "jpn_Jpan"),
    ("ko", "kor_Hang"),
    ("pl", "pol_Latn"),
    ("ptbr", "por_Latn"),
    ("ru", "rus_Cyrl"),
    ("zhhans", "zho_Hans"),
];

static CALL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"\bText\(\s*"((?:[^"\\]|\\.)*)"\s*,\s*"((?:[^"\\]|\\.)*)"\s*\)"#).expect("call regex")
});
static ENGLISH_KEYED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"\bText\(\s*"((?:[^"\\]|\\.)*)"\s*\)|\bFormat\(\s*"((?:[^"\\]|\\.)*)"\s*,|\.settings(?:Label|Category)\s*=\s*"((?:[^"\\]|\\.)*)""#)
        .expect("english-keyed regex")
});

/// `fusionframework::translations::KeyOf`: FNV-1a 64 of the UTF-8 English.
pub fn key_of(english: &str) -> String {
    let hash = english.bytes().fold(0xcbf2_9ce4_8422_2325u64, |hash, byte| (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3));
    format!("$T_{hash:016X}")
}
// Format fields, key/pad tokens, markup and acronyms a model would translate or reshape.
static PROTECTED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\{[^}]*\}|\[[^\]]*\]|<[^>]*>|%[sd]|V\.A\.T\.S\.|PIP-BOY|Pip-Boy|S\.P\.E\.C\.I\.A\.L\.|SPECIAL|\bXP\b|\bHP\b|\bAP\b|\bHUD\b|\bMCM\b")
        .expect("protected regex")
});
static TOKEN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"Z\d+").expect("token regex"));

pub type Table = BTreeMap<String, String>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Written {
    pub en: String,
    pub text: String,
}

/// language -> key -> what this tool last wrote.
pub type State = BTreeMap<String, BTreeMap<String, Written>>;

#[derive(Debug, Default, PartialEq, Eq, Serialize)]
pub struct LanguageReport {
    pub language: String,
    pub translated: usize,
    pub kept: usize,
    /// Left out (the game falls back to English); the next run retries them.
    pub failed: Vec<String>,
}

/// The bytes a C++ compiler makes of the literal: `\xHH` escapes are raw UTF-8 bytes (`"\xE2\x80\xA6"` is "…"),
/// and the run-time key hashes those bytes.
fn unescape(literal: &str) -> String {
    let mut out = Vec::with_capacity(literal.len());
    let mut chars = literal.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes());
            continue;
        }
        match chars.next() {
            Some('n') => out.push(b'\n'),
            Some('t') => out.push(b'\t'),
            Some('x') => {
                let mut value = 0u32;
                while let Some(digit) = chars.peek().and_then(|d| d.to_digit(16)) {
                    value = value * 16 + digit;
                    chars.next();
                }
                out.push(value as u8);
            }
            Some(other) => out.extend_from_slice(other.encode_utf8(&mut [0; 4]).as_bytes()),
            None => {}
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The source as the compiler sees its strings: comments gone (a `Text("...")` in one is no call) and adjacent
/// string literals joined (`"Off keeps " "progress."` is one English text).
fn scannable(source: &str) -> String {
    let chars: Vec<char> = source.chars().collect();
    let mut out = String::with_capacity(source.len());
    let mut i = 0;
    let skip_gap = |mut i: usize| loop {
        match (chars.get(i), chars.get(i + 1)) {
            (Some(c), _) if c.is_whitespace() => i += 1,
            (Some('/'), Some('/')) => i = chars[i..].iter().position(|&c| c == '\n').map_or(chars.len(), |n| i + n),
            (Some('/'), Some('*')) => i = (i + 3..chars.len()).find(|&j| chars[j - 1] == '*' && chars[j] == '/').map_or(chars.len(), |j| j + 1),
            _ => break i,
        }
    };
    while i < chars.len() {
        let c = chars[i];
        let prev = i.checked_sub(1).map(|p| chars[p]);
        if c == '/' && matches!(chars.get(i + 1), Some('/' | '*')) {
            i = skip_gap(i);
            out.push(' ');
        } else if c == '"' && prev == Some('R') {
            let open = chars[i..].iter().position(|&c| c == '(').map_or(chars.len(), |n| i + n);
            let close: Vec<char> = [')'].into_iter().chain(chars[i + 1..open].iter().copied()).chain(['"']).collect();
            let end = (open..chars.len()).find(|&j| chars[j..].starts_with(&close)).map_or(chars.len(), |j| j + close.len());
            out.extend(&chars[i..end]);
            i = end;
        } else if c == '"' {
            out.push('"');
            i += 1;
            loop {
                match chars.get(i) {
                    None => break,
                    Some('\\') => {
                        out.extend(&chars[i..(i + 2).min(chars.len())]);
                        i += 2;
                    }
                    Some('"') => {
                        let next = skip_gap(i + 1);
                        if chars.get(next) == Some(&'"') && chars.get(next - 1) != Some(&'R') {
                            i = next + 1;
                        } else {
                            out.push('"');
                            i += 1;
                            break;
                        }
                    }
                    Some(&other) => {
                        out.push(other);
                        i += 1;
                    }
                }
            }
        } else if c == '\'' && !prev.is_some_and(|p| p.is_ascii_hexdigit()) {
            // A char literal ('"' is no string); after a digit it is a separator (1'000).
            let end = (i + 1..chars.len()).find(|&j| chars[j] == '\'' && chars[j - 1] != '\\' || chars[j] == '\n').map_or(chars.len(), |j| j + 1);
            out.extend(&chars[i..end]);
            i = end;
        } else {
            out.push(c);
            i += 1;
        }
    }
    out
}

/// The mod's own `Text` keys under `roots` (`*.cpp`, `*.h`, `*.hpp`, `*.inl`), key -> English.
/// The same key with two different English texts is an error.
pub fn collect(roots: &[PathBuf], table: &str) -> Result<Table, String> {
    let prefix = format!("${table}_");
    let mut found: Table = BTreeMap::new();
    for root in roots.iter().filter(|r| r.is_dir()) {
        for entry in WalkDir::new(root).into_iter().filter_map(Result::ok) {
            let path = entry.path();
            let source_file = matches!(path.extension().and_then(|e| e.to_str()), Some("cpp" | "h" | "hpp" | "inl"));
            if !entry.file_type().is_file() || !source_file {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(path) else { continue };
            let text = scannable(&text);
            let keyed = CALL.captures_iter(&text).map(|call| (unescape(&call[1]), unescape(&call[2])));
            let english_keyed = ENGLISH_KEYED.captures_iter(&text).filter_map(|call| {
                let english = unescape(call.get(1).or(call.get(2)).or(call.get(3))?.as_str());
                Some((key_of(&english), english))
            });
            for (key, english) in keyed.filter(|(key, _)| key.starts_with(&prefix)).chain(english_keyed) {
                if english.is_empty() {
                    continue;
                }
                if key.contains(['\t', '\n']) || english.contains(['\t', '\n', '\r']) {
                    return Err(format!("{}: {key}: tabs and line breaks cannot go in a table line", path.display()));
                }
                match found.get(&key) {
                    Some(previous) if *previous != english => {
                        return Err(format!("{key} has two English texts: {previous:?} and {english:?} ({})", path.display()));
                    }
                    _ => {
                        found.insert(key, english);
                    }
                }
            }
        }
    }
    Ok(found)
}

/// Labels that reach `Text` only as data (catalog names, other plugins' strings): one English text per line,
/// `#` comments and blank lines skipped.
pub fn labels(text: &str) -> Table {
    text.lines()
        .map(str::trim_end)
        .filter(|line| !line.trim().is_empty() && !line.starts_with('#'))
        .map(|line| (key_of(line), line.to_string()))
        .collect()
}

pub fn read_table(path: &Path) -> Result<Table, String> {
    let Ok(bytes) = std::fs::read(path) else { return Ok(BTreeMap::new()) };
    let text = if bytes.starts_with(&[0xFF, 0xFE]) {
        let units: Vec<u16> = bytes[2..].chunks_exact(2).map(|p| u16::from_le_bytes([p[0], p[1]])).collect();
        String::from_utf16(&units).map_err(|e| format!("{}: {e}", path.display()))?
    } else {
        String::from_utf8(bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&bytes).to_vec())
            .map_err(|e| format!("{}: {e}", path.display()))?
    };
    Ok(text.lines().filter_map(|line| line.split_once('\t')).map(|(k, v)| (k.to_string(), v.to_string())).collect())
}

pub fn write_table(path: &Path, table: &Table) -> Result<(), String> {
    let mut bytes = vec![0xFF, 0xFE];
    for (key, value) in table {
        for unit in format!("{key}\t{value}\r\n").encode_utf16() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    std::fs::write(path, bytes).map_err(|e| format!("{}: {e}", path.display()))
}

/// `text` with protected terms swapped for `Z<n>` tokens (passed through untouched) and all-caps input in
/// sentence case (it translates badly); `None` when nothing is left to translate.
pub fn mask(text: &str) -> Option<(String, Vec<String>, bool)> {
    let mut protected = Vec::new();
    let mut masked = PROTECTED
        .replace_all(text, |m: &regex::Captures| {
            protected.push(m[0].to_string());
            format!("Z{}", protected.len() - 1)
        })
        .into_owned();
    if TOKEN.replace_all(&masked, "").trim_matches(|c: char| c.is_whitespace() || ":/-+%.,0123456789".contains(c)).is_empty() {
        return None;
    }
    let shouting = text.chars().any(char::is_alphabetic) && text == text.to_uppercase();
    if shouting {
        let lower = masked.to_lowercase();
        let restored = Regex::new(r"z(\d+)").expect("token").replace_all(&lower, "Z$1").into_owned();
        let mut chars = restored.chars();
        masked = chars.next().map(|c| c.to_uppercase().chain(chars).collect()).unwrap_or_default();
    }
    Some((masked, protected, shouting))
}

static SPACED_PUNCTUATION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+([.,!?:;])").expect("punctuation regex"));

/// The model's answer with the protected terms back; `None` when a token was lost, duplicated or invented.
/// `source` is the English: NLLB ends short labels with a full stop they never had.
pub fn unmask(source: &str, translated: &str, protected: &[String], shouting: bool) -> Option<String> {
    let mut result = SPACED_PUNCTUATION.replace_all(translated.trim(), "$1").into_owned();
    if !source.ends_with('.') && !source.ends_with("...") {
        result = result.trim_end_matches(['.', '。']).to_string();
    }
    if shouting {
        result = result.to_uppercase();
    }
    let mut seen = vec![0usize; protected.len()];
    for token in TOKEN.find_iter(&result) {
        let index: usize = token.as_str()[1..].parse().ok()?;
        *seen.get_mut(index)? += 1;
    }
    if seen.iter().any(|&count| count != 1) {
        return None;
    }
    Some(TOKEN.replace_all(&result, |m: &regex::Captures| protected[m[0][1..].parse::<usize>().unwrap()].clone()).into_owned())
}

/// What must go to the model: masked source texts per NLLB code, for the lines that are new, changed in
/// English, or (with `retranslate`) machine-written.
pub fn pending(english: &Table, current: &BTreeMap<String, Table>, state: &State, retranslate: bool) -> BTreeSet<(String, String)> {
    let mut wanted = BTreeSet::new();
    for (language, code) in LANGUAGES {
        let empty = Table::new();
        let lines = current.get(language).unwrap_or(&empty);
        for (key, source) in english {
            if keep(lines.get(key), state.get(language).and_then(|s| s.get(key)), source, retranslate).is_some() {
                continue;
            }
            if let Some((masked, _, _)) = mask(source) {
                wanted.insert((masked, code.to_string()));
            }
        }
    }
    wanted
}

fn keep<'a>(existing: Option<&'a String>, record: Option<&Written>, source: &str, retranslate: bool) -> Option<&'a String> {
    let existing = existing?;
    let hand_edited = record.is_none_or(|r| *existing != r.text);
    (hand_edited || (record.is_some_and(|r| r.en == source) && !retranslate)).then_some(existing)
}

pub fn translate_tables(
    english: &Table,
    current: &BTreeMap<String, Table>,
    state: &mut State,
    retranslate: bool,
    translator: &dyn Translator,
) -> (BTreeMap<String, Table>, Vec<LanguageReport>) {
    let mut tables = BTreeMap::new();
    let mut reports = Vec::new();
    for (language, code) in LANGUAGES {
        let empty = Table::new();
        let lines = current.get(language).unwrap_or(&empty);
        let written = state.remove(language).unwrap_or_default();
        let mut table: Table = lines.iter().filter(|(key, _)| !english.contains_key(*key)).map(|(k, v)| (k.clone(), v.clone())).collect();
        let mut new_state = BTreeMap::new();
        let mut report = LanguageReport { language: language.to_string(), ..Default::default() };
        for (key, source) in english {
            let record = written.get(key);
            if let Some(existing) = keep(lines.get(key), record, source, retranslate) {
                table.insert(key.clone(), existing.clone());
                if let Some(record) = record {
                    new_state.insert(key.clone(), record.clone());
                }
                report.kept += 1;
                continue;
            }
            let result = match mask(source) {
                None => Some(source.clone()),
                Some((masked, protected, shouting)) => {
                    translator.translate(&masked, code).ok().and_then(|t| unmask(source, &t, &protected, shouting))
                }
            };
            match result {
                Some(text) => {
                    new_state.insert(key.clone(), Written { en: source.clone(), text: text.clone() });
                    table.insert(key.clone(), text);
                    report.translated += 1;
                }
                None => report.failed.push(key.clone()),
            }
        }
        state.insert(language.to_string(), new_state);
        tables.insert(language.to_string(), table);
        reports.push(report);
    }
    (tables, reports)
}

/// Where a mod keeps its tables; the build stages them into `F4SE/Plugins`. Never `F4SE/` itself: the regen ship
/// (`devtools/ship/companion_mods.ps1`) deletes that folder before every build.
pub const TABLE_DIRS: [&str; 2] = ["assets/translations", "ui/assets/translations"];

/// The mod's UI tables (one per `translations/<Table>.state.json`) with the folder, relative to the mod, that holds
/// each one's `<Table>_en.txt`; a table not written yet goes to the first of [`TABLE_DIRS`].
pub fn mod_tables(mod_dir: &Path) -> Vec<(String, String)> {
    let Ok(entries) = std::fs::read_dir(mod_dir.join("translations")) else { return Vec::new() };
    let mut tables: Vec<(String, String)> = entries
        .filter_map(|entry| entry.ok()?.file_name().to_str()?.strip_suffix(".state.json").map(str::to_string))
        .map(|table| {
            let dir = TABLE_DIRS.into_iter().find(|dir| mod_dir.join(dir).join(format!("{table}_en.txt")).is_file());
            let dir = dir.unwrap_or(TABLE_DIRS[0]).to_string();
            (table, dir)
        })
        .collect();
    tables.sort();
    tables
}

struct Loaded {
    english: Table,
    english_on_disk: Table,
    current: BTreeMap<String, Table>,
    state: State,
    state_path: PathBuf,
}

fn table_path(mod_dir: &Path, table: &str, out: &str, language: &str) -> PathBuf {
    mod_dir.join(out).join(format!("{table}_{language}.txt"))
}

fn load(mod_dir: &Path, table: &str, out: &str) -> Result<Loaded, String> {
    let english_on_disk = read_table(&table_path(mod_dir, table, out, "en"))?;
    // A key the scan cannot see (Flash scripts, data files, labels in variables, contributed lines) may still be in use.
    let mut english = english_on_disk.clone();
    english.extend(collect(&["src", "ui", "include"].map(|d| mod_dir.join(d)), table)?);
    if let Ok(text) = std::fs::read_to_string(mod_dir.join("translations").join(format!("{table}.labels.txt"))) {
        english.extend(labels(&text));
    }
    let state_path = mod_dir.join("translations").join(format!("{table}.state.json"));
    let state: State = match std::fs::read_to_string(&state_path) {
        Ok(text) => serde_json::from_str(&text).map_err(|e| format!("{}: {e}", state_path.display()))?,
        Err(_) => State::new(),
    };
    let mut current = BTreeMap::new();
    for (language, _) in LANGUAGES {
        current.insert(language.to_string(), read_table(&table_path(mod_dir, table, out, language))?);
    }
    Ok(Loaded { english, english_on_disk, current, state, state_path })
}

/// How far the table on disk is behind the sources: English lines added or changed, plus lines a language
/// table lacks or must translate again. 0 means every language is current.
pub fn missing_lines(mod_dir: &Path, table: &str, out: &str) -> Result<usize, String> {
    let Loaded { english, english_on_disk, current, state, .. } = load(mod_dir, table, out)?;
    let english_changes = english.iter().filter(|(key, text)| english_on_disk.get(*key) != Some(*text)).count();
    let untranslated = LANGUAGES
        .iter()
        .map(|(language, _)| {
            let empty = Table::new();
            let lines = current.get(*language).unwrap_or(&empty);
            let written = state.get(*language);
            english.iter().filter(|(key, source)| keep(lines.get(*key), written.and_then(|w| w.get(*key)), source, false).is_none()).count()
        })
        .sum::<usize>();
    Ok(english_changes + untranslated)
}

pub fn table_files(table: &str, out: &str) -> Vec<String> {
    let mut files: Vec<String> = std::iter::once("en").chain(LANGUAGES.iter().map(|(language, _)| *language)).map(|language| format!("{out}/{table}_{language}.txt")).collect();
    files.push(format!("translations/{table}.state.json"));
    files
}

/// Updates `<out>/<table>_<language>.txt` from the mod's C++ `Text` calls (plus `translations/<table>.labels.txt`),
/// translating only new or changed lines with the NLLB tool in `nllb_dir`. Returns the number of keys and one
/// report per language.
pub fn update_mod_table(mod_dir: &Path, table: &str, out: &str, retranslate: bool, nllb_dir: &Path) -> Result<(usize, Vec<LanguageReport>), String> {
    use crate::nllb::BatchTranslator;
    let Loaded { english, current, mut state, state_path, .. } = load(mod_dir, table, out)?;
    write_table(&table_path(mod_dir, table, out, "en"), &english)?;
    let pending = pending(&english, &current, &state, retranslate);
    let strings: Vec<String> = pending.iter().map(|(text, _)| text.clone()).collect::<BTreeSet<_>>().into_iter().collect();
    let codes: Vec<&str> = pending.iter().map(|(_, code)| code.as_str()).collect::<BTreeSet<_>>().into_iter().collect();
    let translator =
        if strings.is_empty() { BatchTranslator::from_response(&[], "{}") } else { BatchTranslator::run(nllb_dir, &strings, &codes) }?;
    let (tables, reports) = translate_tables(&english, &current, &mut state, retranslate, &translator);
    for (language, lines) in &tables {
        write_table(&table_path(mod_dir, table, out, language), lines)?;
    }
    std::fs::create_dir_all(state_path.parent().unwrap_or(mod_dir)).map_err(|e| e.to_string())?;
    let json_state = serde_json::to_string_pretty(&state).map_err(|e| e.to_string())?;
    std::fs::write(&state_path, json_state + "\n").map_err(|e| format!("{}: {e}", state_path.display()))?;
    Ok((english.len(), reports))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collects_own_keys_and_skips_fo4_keys() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("a.cpp"),
            r#"auto a = translations::Text("$FusionHUD_TakeAll", "Take All");
               auto b = Text( "$WEAPONS",
                              "WEAPONS");
               auto c = Text("$FusionHUD_Quote", "Say \"hi\"");"#,
        )
        .unwrap();
        let found = collect(&[dir.path().to_path_buf()], "FusionHUD").unwrap();
        assert_eq!(found.len(), 2);
        assert_eq!(found["$FusionHUD_TakeAll"], "Take All");
        assert_eq!(found["$FusionHUD_Quote"], "Say \"hi\"");
    }

    #[test]
    fn hex_escapes_become_the_compiled_utf8_bytes() {
        assert_eq!(unescape(r"Checking\xE2\x80\xA6"), "Checking…");
        assert_eq!(unescape(r"\xE2\x80\x94 not enough caps"), "— not enough caps");
        assert_eq!(unescape(r#"Say \"hi\"\n"#), "Say \"hi\"\n");
    }

    #[test]
    fn collects_english_keyed_text_format_and_settings_labels() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("a.cpp"),
            r#"w::Title(localization::Text("Engine Fixes"));
               auto s = localization::Format("{} bindings", count);
               auto skip = Text(label);
               Register(page, { .settingsLabel = "Features", .settingsCategory = "Fusion" });"#,
        )
        .unwrap();
        let found = collect(&[dir.path().to_path_buf()], "T").unwrap();
        let english: BTreeSet<&str> = found.values().map(String::as_str).collect();
        assert_eq!(english, ["Engine Fixes", "{} bindings", "Features", "Fusion"].into());
        assert_eq!(found[&key_of("Engine Fixes")], "Engine Fixes");
    }

    #[test]
    fn joins_adjacent_literals_and_skips_comments() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("a.cpp"),
            "// Keys come from Text(\"...\") calls.\n\
             /* Text(\"Block\") */\n\
             w::Muted(i18n::Text(\"Off keeps \"\n    \"progress.\"));\n\
             auto q = '\"'; auto n = 1'000; auto u = Text(\"http://example\");\n\
             auto r = Text(R\"(raw \"x\")\");",
        )
        .unwrap();
        let found = collect(&[dir.path().to_path_buf()], "T").unwrap();
        let english: BTreeSet<&str> = found.values().map(String::as_str).collect();
        assert_eq!(english, ["Off keeps progress.", "http://example"].into());
    }

    #[test]
    fn key_of_matches_the_runtime_fnv1a() {
        assert_eq!(key_of(""), "$T_CBF29CE484222325");
        assert_eq!(key_of("a"), "$T_AF63DC4C8601EC8C");
        assert_eq!(labels("# crosshairs\nDot\n\nScope: Fine \n"), [(key_of("Dot"), "Dot".into()), (key_of("Scope: Fine"), "Scope: Fine".into())].into());
    }

    #[test]
    fn table_round_trips_as_utf16() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("T_ru.txt");
        let table: Table = [("$T_A".to_string(), "Взять всё".to_string())].into();
        write_table(&path, &table).unwrap();
        assert_eq!(&std::fs::read(&path).unwrap()[..2], &[0xFF, 0xFE]);
        assert_eq!(read_table(&path).unwrap(), table);
    }

    #[test]
    fn masking_keeps_placeholders_and_shouting() {
        let (masked, protected, shouting) = mask("LEVEL {}").unwrap();
        assert_eq!((masked.as_str(), shouting), ("Level Z0", true));
        assert_eq!(unmask("LEVEL {}", "Уровень Z0", &protected, shouting).as_deref(), Some("УРОВЕНЬ {}"));
        assert_eq!(unmask("LEVEL {}", "Уровень", &protected, shouting), None);
        assert_eq!(unmask("LEVEL {}", "Z0 Z0", &protected, shouting), None);
        assert_eq!(unmask("LEVEL {}", "排名第Z0的", &protected, false).as_deref(), Some("排名第{}的"));
        assert_eq!(unmask("Take all", "Возьми все .", &[], false).as_deref(), Some("Возьми все"));
        assert_eq!(unmask("Wait.", "Подождите .", &[], false).as_deref(), Some("Подождите."));
        assert!(mask("{} / {}").is_none());
    }

    #[test]
    fn hand_edits_survive_and_changed_english_retranslates() {
        let english: Table = [("$T_A".into(), "Take".into()), ("$T_B".into(), "Drop all".into())].into();
        let mut state = State::new();
        state.insert(
            "ru".into(),
            [
                ("$T_A".into(), Written { en: "Take".into(), text: "Взять".into() }),
                ("$T_B".into(), Written { en: "Drop".into(), text: "Бросить".into() }),
            ]
            .into(),
        );
        let current: BTreeMap<String, Table> =
            [("ru".to_string(), [("$T_A".into(), "Забрать".into()), ("$T_B".into(), "Бросить".into())].into())].into();
        let translator = |text: &str, code: &str| Ok(format!("<{code}>{text}"));
        let (tables, reports) = translate_tables(&english, &current, &mut state, false, &translator);
        assert_eq!(tables["ru"]["$T_A"], "Забрать");
        assert_eq!(tables["ru"]["$T_B"], "<rus_Cyrl>Drop all");
        assert_eq!(tables["de"]["$T_A"], "<deu_Latn>Take");
        let ru = reports.iter().find(|r| r.language == "ru").unwrap();
        assert_eq!((ru.kept, ru.translated), (1, 1));
        assert!(pending(&english, &tables, &state, false).is_empty());
    }

    #[test]
    fn mod_tables_are_found_beside_their_english_and_update_without_the_model_when_nothing_changed() {
        let dir = tempfile::tempdir().unwrap();
        let m = dir.path();
        std::fs::create_dir_all(m.join("src")).unwrap();
        std::fs::create_dir_all(m.join("translations")).unwrap();
        std::fs::write(m.join("src/a.cpp"), r#"Text("$X_A", "Take")"#).unwrap();
        let mut state = State::new();
        write_table(&m.join("ui/assets/translations/X_en.txt"), &[("$X_A".into(), "Take".into())].into()).unwrap();
        for (language, _) in LANGUAGES {
            write_table(&m.join(format!("ui/assets/translations/X_{language}.txt")), &[("$X_A".into(), format!("t-{language}"))].into())
                .unwrap();
            state.insert(language.into(), [("$X_A".into(), Written { en: "Take".into(), text: format!("t-{language}") })].into());
        }
        std::fs::write(m.join("translations/X.state.json"), serde_json::to_string(&state).unwrap()).unwrap();
        std::fs::write(m.join("translations/New.state.json"), "{}").unwrap();
        assert_eq!(
            mod_tables(m),
            [("New".to_string(), "assets/translations".to_string()), ("X".to_string(), "ui/assets/translations".to_string())]
        );
        let (keys, reports) = update_mod_table(m, "X", "ui/assets/translations", false, &m.join("no-tool")).unwrap();
        assert_eq!(keys, 1);
        assert!(reports.iter().all(|r| r.kept == 1 && r.translated == 0));
        assert_eq!(read_table(&m.join("ui/assets/translations/X_en.txt")).unwrap()["$X_A"], "Take");
        assert_eq!(read_table(&m.join("ui/assets/translations/X_ru.txt")).unwrap()["$X_A"], "t-ru");
        assert_eq!(missing_lines(m, "X", "ui/assets/translations").unwrap(), 0);
        std::fs::write(m.join("src/a.cpp"), r#"Text("$X_A", "Take all") Text("$X_B", "Drop")"#).unwrap();
        // English: A changed, B added; every language must translate both.
        assert_eq!(missing_lines(m, "X", "ui/assets/translations").unwrap(), 2 + 2 * LANGUAGES.len());
        assert_eq!(table_files("X", "out").len(), LANGUAGES.len() + 2);

        std::fs::write(m.join("src/a.cpp"), "").unwrap();
        assert_eq!(missing_lines(m, "X", "ui/assets/translations").unwrap(), 0);
        update_mod_table(m, "X", "ui/assets/translations", false, &m.join("no-tool")).unwrap();
        assert_eq!(read_table(&m.join("ui/assets/translations/X_en.txt")).unwrap()["$X_A"], "Take", "a key no C++ names stays");
        assert_eq!(read_table(&m.join("ui/assets/translations/X_ru.txt")).unwrap()["$X_A"], "t-ru");
    }
}
