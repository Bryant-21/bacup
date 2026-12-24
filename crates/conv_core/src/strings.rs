//! A localized plugin's string tables (`<stem>_<lang>.STRINGS/.DLSTRINGS/.ILSTRINGS`) as the esp layer holds them in
//! memory: text decoded (UTF-8, else Windows-1252; CRLF -> LF), one map per language, and the table each id lives in.
//! Every id a rule allocates or sets is logged ([`StringTables::touched`]) so the pipeline writes back only those.

use std::collections::BTreeMap;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use rustc_hash::{FxHashMap, FxHashSet};

use crate::plugin::Sig;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Strings,
    DlStrings,
    IlStrings,
}

impl Kind {
    pub fn from_ext(ext: &str) -> Option<Self> {
        match ext.to_ascii_lowercase().as_str() {
            "strings" => Some(Self::Strings),
            "dlstrings" => Some(Self::DlStrings),
            "ilstrings" => Some(Self::IlStrings),
            _ => None,
        }
    }

    pub fn ext(self) -> &'static str {
        match self {
            Self::Strings => "STRINGS",
            Self::DlStrings => "DLSTRINGS",
            Self::IlStrings => "ILSTRINGS",
        }
    }

    pub fn for_field(record: &Sig, field: &Sig) -> Self {
        match (record, field) {
            (b"TERM", b"ITXT" | b"RNAM") | (b"MESG", b"DESC" | b"ITXT") | (b"LSCR", b"DESC") => Self::Strings,
            (b"BOOK" | b"QUST", b"CNAM") => Self::DlStrings,
            (_, b"DESC" | b"ITXT") => Self::DlStrings,
            (_, b"NAM1") => Self::IlStrings,
            _ => Self::Strings,
        }
    }
}

pub type TouchedString = (u32, Vec<(String, String)>, Option<Kind>);

#[derive(Clone, Debug, Default)]
pub struct StringTables {
    default_language: String,
    languages: BTreeMap<String, FxHashMap<u32, String>>,
    kinds: FxHashMap<u32, Kind>,
    /// Ids allocated or set since load, in order (duplicates possible).
    touched: Vec<u32>,
    /// No id below this is free (ids are never removed).
    free_from: u32,
    known_free_ids: Option<std::collections::VecDeque<u32>>,
    /// Default-language text → ids holding it, built on the first lookup.
    by_text: OnceLock<FxHashMap<String, Vec<u32>>>,
}

impl PartialEq for StringTables {
    fn eq(&self, other: &Self) -> bool {
        self.default_language == other.default_language && self.languages == other.languages && self.kinds == other.kinds
    }
}

impl StringTables {
    /// Supplies the free IDs from a complete table to a projection that cannot infer them.
    pub fn with_known_free_ids(mut self, ids: std::collections::VecDeque<u32>) -> Self {
        self.known_free_ids = Some(ids);
        self
    }

    pub fn new(
        default_language: &str,
        languages: impl IntoIterator<Item = (String, Vec<(u32, String)>)>,
        kinds: impl IntoIterator<Item = (u32, Kind)>,
    ) -> Self {
        Self {
            default_language: default_language.trim().to_string(),
            languages: languages.into_iter().map(|(lang, rows)| (lang, rows.into_iter().collect())).collect(),
            kinds: kinds.into_iter().collect(),
            free_from: 1,
            ..Self::default()
        }
    }

    /// Drops the `LOC_<id>` text the esp writer fills in for ids no table holds.
    pub fn load_dir(dir: &Path, stem: &str, only: Option<&str>) -> io::Result<Self> {
        let mut tables = Self::default();
        let prefix = format!("{}_", stem.to_ascii_lowercase());
        let mut paths: Vec<PathBuf> = source_vfs::read_dir(dir)?;
        paths.sort();
        for path in paths {
            let name = path.file_name().unwrap_or_default().to_string_lossy().to_ascii_lowercase();
            let Some((language, kind)) = table_name(&name, &prefix) else { continue };
            if only.is_some_and(|l| l != language) {
                continue;
            }
            tables.add_blob(&language, kind, &source_vfs::read(&path)?, &path)?;
        }
        tables.finish();
        Ok(tables)
    }

    pub fn load_ba2(path: &Path, stem: &str, only: Option<&str>) -> io::Result<Self> {
        let mut tables = Self::default();
        let prefix = format!("{}_", stem.to_ascii_lowercase());
        for (name, bytes) in ba2_files(path, |name| {
            let name = name.to_ascii_lowercase().replace('\\', "/");
            let Some(file) = name.strip_prefix("strings/") else { return false };
            table_name(file, &prefix).is_some_and(|(l, _)| only.is_none_or(|o| o == l))
        })? {
            let name = name.to_ascii_lowercase().replace('\\', "/");
            let (language, kind) = table_name(&name["strings/".len()..], &prefix).expect("filtered above");
            tables.add_blob(&language, kind, &bytes, path)?;
        }
        tables.finish();
        Ok(tables)
    }

    /// A master's tables: loose `Strings/` beside it, then its sibling BA2s; earlier sources win.
    pub fn for_master(plugin: &Path, only: Option<&str>) -> io::Result<Self> {
        let parent = plugin.parent().unwrap_or(Path::new("."));
        let stem = plugin.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        let mut tables = Self::default();
        let loose = parent.join("Strings");
        if source_vfs::is_dir(&loose) {
            tables = Self::load_dir(&loose, &stem, only)?;
        }
        for suffix in [" - Main.ba2", " - Localization.ba2", " - Strings.ba2", ".ba2", " - Interface.ba2"] {
            let archive = parent.join(format!("{stem}{suffix}"));
            if source_vfs::is_file(&archive) {
                tables.merge_missing(Self::load_ba2(&archive, &stem, only)?);
            }
        }
        tables.finish();
        Ok(tables)
    }

    fn add_blob(&mut self, language: &str, kind: Kind, blob: &[u8], label: &Path) -> io::Result<()> {
        let bad = || io::Error::new(io::ErrorKind::InvalidData, format!("{}: bad string table", label.display()));
        let u32_at = |at: usize| blob.get(at..at + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap())).ok_or_else(bad);
        let count = u32_at(0)? as usize;
        let data = 8 + 8 * count;
        let table = self.languages.entry(language.to_string()).or_default();
        for i in 0..count {
            let id = u32_at(8 + 8 * i)?;
            let at = data + u32_at(12 + 8 * i)? as usize;
            let raw = if kind == Kind::Strings {
                let rest = blob.get(at..).ok_or_else(bad)?;
                &rest[..rest.iter().position(|b| *b == 0).unwrap_or(rest.len())]
            } else {
                let len = u32_at(at)? as usize;
                let bytes = blob.get(at + 4..at + 4 + len).ok_or_else(bad)?;
                bytes.strip_suffix(&[0]).unwrap_or(bytes)
            };
            let text = decode(raw);
            if text == placeholder(id) {
                continue;
            }
            table.entry(id).or_insert(text);
            self.kinds.entry(id).or_insert(kind);
        }
        Ok(())
    }

    fn merge_missing(&mut self, other: Self) {
        for (language, table) in other.languages {
            let mine = self.languages.entry(language).or_default();
            for (id, text) in table {
                mine.entry(id).or_insert(text);
            }
        }
        for (id, kind) in other.kinds {
            self.kinds.entry(id).or_insert(kind);
        }
    }

    fn finish(&mut self) {
        self.default_language =
            if self.languages.contains_key("en") { "en".into() } else { self.languages.keys().next().cloned().unwrap_or_default() };
        self.free_from = 1;
    }

    pub fn default_language(&self) -> &str {
        &self.default_language
    }

    pub fn is_empty(&self) -> bool {
        self.languages.values().all(FxHashMap::is_empty)
    }

    pub fn get(&self, language: &str, id: u32) -> Option<&str> {
        self.languages.get(language)?.get(&id).map(String::as_str)
    }

    pub fn kind(&self, id: u32) -> Option<Kind> {
        self.kinds.get(&id).copied()
    }

    /// The text a record field with string `id` decodes to: default language, then the others in order.
    pub fn resolve(&self, id: u32) -> Option<&str> {
        self.get(&self.default_language, id).or_else(|| self.languages.values().find_map(|t| t.get(&id).map(String::as_str)))
    }

    fn by_text(&self) -> &FxHashMap<String, Vec<u32>> {
        self.by_text.get_or_init(|| {
            let mut index: FxHashMap<String, Vec<u32>> = FxHashMap::default();
            for (id, text) in self.languages.get(&self.default_language).into_iter().flatten() {
                index.entry(text.clone()).or_default().push(*id);
            }
            index
        })
    }

    /// The lowest id whose default-language text is `text`, preferring one filed in `kind`.
    pub fn id_for_text(&self, text: &str, kind: Kind) -> Option<u32> {
        let ids = self.by_text().get(text)?;
        ids.iter().copied().filter(|id| self.kinds.get(id) == Some(&kind)).min().or_else(|| ids.iter().copied().min())
    }

    /// Does any language hold `id`, filed in `kind` (an unfiled id counts as `Strings`)?
    pub fn has_id(&self, id: u32, kind: Kind) -> bool {
        self.languages.values().any(|t| t.contains_key(&id))
            && match self.kinds.get(&id) {
                None => kind == Kind::Strings,
                Some(filed) => *filed == kind,
            }
    }

    fn is_used(&self, id: u32) -> bool {
        self.kinds.contains_key(&id) || self.languages.values().any(|t| t.contains_key(&id))
    }

    /// The lowest free id from 1, holding `text` in every language.
    pub fn allocate(&mut self, text: &str, kind: Kind) -> u32 {
        let id = if let Some(ids) = &mut self.known_free_ids {
            ids.pop_front().expect("a projected table needs one free ID per possible allocation")
        } else {
            let mut id = self.free_from.max(1);
            while self.is_used(id) {
                id += 1;
            }
            self.free_from = id + 1;
            id
        };
        if self.languages.is_empty() {
            self.languages.insert(self.default_language.clone(), FxHashMap::default());
        }
        let languages: Vec<String> = self.languages.keys().cloned().collect();
        for language in languages {
            self.set(&language, id, text.to_string());
        }
        self.kinds.entry(id).or_insert(kind);
        id
    }

    /// The id a master record's lstring `id` gets in this target, `text` being what the master's tables
    /// hold for it: the lowest id with that text (same table preferred) or a new one. An id the master
    /// lacks is kept when this target files it in the same table, else becomes the text `LOC_<id>`.
    pub fn intern_master_text(&mut self, id: u32, text: Option<&str>, kind: Kind) -> u32 {
        let text = match text {
            Some(text) => text.to_string(),
            None if self.has_id(id, kind) => return id,
            None => format!("LOC_{id:08X}"),
        };
        self.id_for_text(&text, kind).unwrap_or_else(|| self.allocate(&text, kind))
    }

    pub fn next_after_max(&self) -> u32 {
        self.languages.values().flat_map(|t| t.keys()).chain(self.kinds.keys()).copied().max().unwrap_or(0).saturating_add(1)
    }

    pub fn set(&mut self, language: &str, id: u32, text: String) {
        if language == self.default_language
            && let Some(index) = self.by_text.get_mut()
        {
            if let Some(old) = self.languages.get(language).and_then(|t| t.get(&id))
                && let Some(ids) = index.get_mut(old)
            {
                ids.retain(|i| *i != id);
            }
            index.entry(text.clone()).or_default().push(id);
        }
        self.languages.entry(language.to_string()).or_default().insert(id, text);
        self.touched.push(id);
    }

    pub fn set_kind(&mut self, id: u32, kind: Kind) {
        self.kinds.insert(id, kind);
        self.touched.push(id);
    }

    pub fn touched(&self) -> Vec<u32> {
        let mut seen = FxHashSet::default();
        self.touched.iter().copied().filter(|id| seen.insert(*id)).collect()
    }

    /// The touched ids from position `from` of the log on, with their current state; the log length.
    pub fn touched_since(&self, from: usize) -> (Vec<TouchedString>, usize) {
        let mut seen = FxHashSet::default();
        let rows = self.touched[from.min(self.touched.len())..]
            .iter()
            .filter(|id| seen.insert(**id))
            .map(|id| self.state_of(*id))
            .collect();
        (rows, self.touched.len())
    }

    fn state_of(&self, id: u32) -> TouchedString {
        let texts = self.languages.iter().filter_map(|(lang, t)| Some((lang.clone(), t.get(&id)?.clone()))).collect();
        (id, texts, self.kinds.get(&id).copied())
    }

    pub fn touched_state(&self) -> Vec<TouchedString> {
        self.touched().into_iter().map(|id| self.state_of(id)).collect()
    }

    pub fn into_languages(self) -> BTreeMap<String, FxHashMap<u32, String>> {
        self.languages
    }

    /// Languages, default first.
    pub fn language_order(&self) -> Vec<String> {
        let mut order: Vec<String> = self.languages.keys().cloned().collect();
        if let Some(at) = order.iter().position(|l| *l == self.default_language) {
            let default = order.remove(at);
            order.insert(0, default);
        }
        order
    }
}

fn placeholder(id: u32) -> String {
    format!("LOC_{id:08X}")
}

/// `<stem>_<lang>.<ext>` (lowercase) -> (language, kind).
fn table_name(name: &str, prefix: &str) -> Option<(String, Kind)> {
    let (stem, ext) = name.rsplit_once('.')?;
    Some((stem.strip_prefix(prefix)?.to_string(), Kind::from_ext(ext)?))
}

const CP1252_HIGH: [char; 32] = [
    '\u{20AC}', '\u{81}', '\u{201A}', '\u{192}', '\u{201E}', '\u{2026}', '\u{2020}', '\u{2021}', '\u{2C6}', '\u{2030}', '\u{160}',
    '\u{2039}', '\u{152}', '\u{8D}', '\u{17D}', '\u{8F}', '\u{90}', '\u{2018}', '\u{2019}', '\u{201C}', '\u{201D}', '\u{2022}',
    '\u{2013}', '\u{2014}', '\u{2DC}', '\u{2122}', '\u{161}', '\u{203A}', '\u{153}', '\u{9D}', '\u{17E}', '\u{178}',
];

pub fn decode(raw: &[u8]) -> String {
    let text = match std::str::from_utf8(raw) {
        Ok(s) => s.to_string(),
        Err(_) => raw.iter().map(|&b| if (0x80..0xA0).contains(&b) { CP1252_HIGH[(b - 0x80) as usize] } else { char::from(b) }).collect(),
    };
    text.replace("\r\n", "\n")
}

fn ba2_files(path: &Path, want: impl Fn(&str) -> bool) -> io::Result<Vec<(String, Vec<u8>)>> {
    let bytes = source_vfs::read(path)?;
    let bad = |what: &str| io::Error::new(io::ErrorKind::InvalidData, format!("{}: {what}", path.display()));
    let u32_at = |at: usize| bytes.get(at..at + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap())).ok_or_else(|| bad("truncated"));
    if bytes.get(..4) != Some(b"BTDX") || bytes.get(8..12) != Some(b"GNRL") {
        return Ok(Vec::new());
    }
    let count = u32_at(12)? as usize;
    let names_at = u32_at(16)? as usize | (u32_at(20)? as usize) << 32;
    let header = match u32_at(4)? {
        2 | 3 => 32,
        _ => 24,
    };
    let mut names = Vec::with_capacity(count);
    let mut at = names_at;
    for _ in 0..count {
        let len = bytes.get(at..at + 2).map(|b| u16::from_le_bytes([b[0], b[1]]) as usize).ok_or_else(|| bad("names"))?;
        names.push(String::from_utf8_lossy(bytes.get(at + 2..at + 2 + len).ok_or_else(|| bad("names"))?).into_owned());
        at += 2 + len;
    }
    let mut out = Vec::new();
    for (i, name) in names.into_iter().enumerate() {
        if !want(&name) {
            continue;
        }
        let entry = header + 36 * i;
        let offset = u32_at(entry + 16)? as usize | (u32_at(entry + 20)? as usize) << 32;
        let (packed, unpacked) = (u32_at(entry + 24)? as usize, u32_at(entry + 28)? as usize);
        let data = if packed == 0 {
            bytes.get(offset..offset + unpacked).ok_or_else(|| bad("data"))?.to_vec()
        } else {
            let mut out = Vec::with_capacity(unpacked);
            flate2::read::ZlibDecoder::new(bytes.get(offset..offset + packed).ok_or_else(|| bad("data"))?).read_to_end(&mut out)?;
            out
        };
        out.push((name, data));
    }
    Ok(out)
}

/// The masters' tables, loaded on first use and shared by every world of a run (master files never change).
#[derive(Default)]
pub struct MasterStrings {
    paths: Vec<PathBuf>,
    tables: Vec<OnceLock<Option<StringTables>>>,
}

impl MasterStrings {
    /// `paths` in the target's master order; an empty path means the master has no file.
    pub fn new(paths: Vec<PathBuf>) -> Self {
        Self { tables: paths.iter().map(|_| OnceLock::new()).collect(), paths }
    }

    /// Master `index`'s tables in its default language (what a master record's lstring decodes against);
    /// `None` when `localized` is false or the master has no file.
    pub fn get(&self, index: usize, localized: bool) -> Option<&StringTables> {
        self.tables
            .get(index)?
            .get_or_init(|| {
                let path = self.paths.get(index).filter(|p| localized && source_vfs::is_file(&p))?;
                Some(StringTables::for_master(path, Some("en")).unwrap_or_else(|e| panic!("{}: {e}", path.display())))
            })
            .as_ref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allocate_takes_lowest_free_id_and_text_lookup_prefers_kind() {
        let mut tables = StringTables::new("en", [("en".into(), vec![]), ("de".into(), vec![])], []);
        for (id, kind) in [(1, Kind::Strings), (2, Kind::IlStrings), (4, Kind::Strings)] {
            tables.set("en", id, "a".into());
            tables.set("de", id, "a".into());
            tables.set_kind(id, kind);
        }
        assert_eq!(tables.id_for_text("a", Kind::IlStrings), Some(2));
        assert_eq!(tables.id_for_text("a", Kind::DlStrings), Some(1));
        assert_eq!(tables.allocate("b", Kind::IlStrings), 3);
        assert_eq!((tables.get("de", 3), tables.kind(3)), (Some("b"), Some(Kind::IlStrings)));
        assert_eq!(tables.id_for_text("b", Kind::Strings), Some(3));
        assert_eq!(tables.allocate("c", Kind::Strings), 5);
        tables.set("en", 3, "c".into());
        assert_eq!(tables.id_for_text("c", Kind::Strings), Some(5));
        assert_eq!(tables.id_for_text("c", Kind::IlStrings), Some(3));
        assert_eq!(tables.id_for_text("b", Kind::Strings), None);
        assert_eq!(tables.touched(), vec![1, 2, 4, 3, 5]);
        assert_eq!(decode(b"x\x92y\r\n"), "x\u{2019}y\n");
    }

    #[test]
    fn master_text_reuses_its_target_id_and_a_missing_one_is_kept_or_named() {
        let mut tables = StringTables::new("en", [("en".into(), vec![(5, "Hello".to_string())])], [(5, Kind::Strings)]);
        assert_eq!(tables.intern_master_text(99, Some("Hello"), Kind::Strings), 5);
        let new = tables.intern_master_text(99, Some("Other"), Kind::Strings);
        assert_eq!((tables.resolve(new), tables.kind(new)), (Some("Other"), Some(Kind::Strings)));
        assert_eq!(tables.intern_master_text(5, None, Kind::Strings), 5);
        let placeholder = tables.intern_master_text(5, None, Kind::DlStrings);
        assert_eq!(tables.resolve(placeholder), Some("LOC_00000005"));
    }
}
