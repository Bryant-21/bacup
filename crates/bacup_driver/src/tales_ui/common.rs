use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;
use std::sync::LazyLock;

use indexmap::IndexMap;
use mk_core::py_json::dumps_indent2;
use regex::bytes::Regex;
use serde_json::Value;
use swf_native::tag_edit::{imports, swf_tags};

use super::resources::FILES;
use super::{Result, TalesUiError};

/// Python `write_text` line ending: CRLF is the Windows default, LF is `newline="\n"`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Newline {
    Lf,
    Crlf,
}

pub(crate) fn swf_err(error: String) -> TalesUiError {
    TalesUiError::Swf(error)
}

pub struct ClosureRules<'a> {
    /// `<prefix>: <name>` for a path-like or non-`.swf` import (e.g. `Unsupported casino UI import`).
    pub unsupported: &'a str,
    /// `<prefix>: <name or path>` when the import is not in the interface folder.
    pub missing: &'a str,
    pub missing_shows_path: bool,
    /// CAMP build also rejects `:` in the import name.
    pub reject_colon: bool,
}

/// Every movie reachable through ImportAssets tags, keyed by lowercase file name in visit order.
#[derive(Debug)]
pub struct ImportClosure {
    pub movies: IndexMap<String, Vec<u8>>,
}

impl ImportClosure {
    /// `roots` is a stack: the last root is visited first.
    pub fn walk<S: AsRef<str>>(
        interface: &Path,
        roots: &[S],
        rules: &ClosureRules,
    ) -> Result<Self> {
        let mut files: HashMap<String, std::path::PathBuf> = HashMap::new();
        for path in source_vfs::read_dir(interface)? {
            if source_vfs::is_file(&path) {
                files.insert(path.file_name().unwrap_or_default().to_string_lossy().to_lowercase(), path);
            }
        }
        let mut pending: Vec<String> = roots.iter().map(|root| root.as_ref().to_string()).collect();
        let mut movies: IndexMap<String, Vec<u8>> = IndexMap::new();
        while let Some(name) = pending.pop() {
            let name = name.to_lowercase();
            if movies.contains_key(&name) {
                continue;
            }
            if name.contains(['/', '\\'])
                || (rules.reject_colon && name.contains(':'))
                || !name.ends_with(".swf")
            {
                return Err(TalesUiError::Invalid(format!("{}: {name}", rules.unsupported)));
            }
            let Some(path) = files.get(&name) else {
                let shown = if rules.missing_shows_path {
                    interface.join(&name).display().to_string()
                } else {
                    name
                };
                return Err(TalesUiError::NotFound(format!("{}: {shown}", rules.missing)));
            };
            let data = crate::util::named_fs::source::read(path)?;
            pending.extend(imports(&data).map_err(swf_err)?);
            movies.insert(name, data);
        }
        Ok(Self { movies })
    }

    pub fn get(&self, name: &str) -> Option<&[u8]> {
        self.movies.get(name).map(Vec::as_slice)
    }
}

pub fn write_text(path: &Path, text: &str, newline: Newline) -> Result<()> {
    if let Some(parent) = path.parent() {
        crate::util::named_fs::create_dir_all(parent)?;
    }
    match newline {
        Newline::Lf => crate::util::named_fs::write(path, text)?,
        Newline::Crlf => crate::util::named_fs::write(path, text.replace('\n', "\r\n"))?,
    }
    Ok(())
}

pub fn write_manifest(path: &Path, value: &Value, newline: Newline) -> Result<()> {
    write_text(path, &(dumps_indent2(value) + "\n"), newline)
}

pub fn decode_translate(data: &[u8]) -> Result<String> {
    let invalid = |reason: &str| TalesUiError::Invalid(format!("translate_en.txt: {reason}"));
    if data.starts_with(&[0xff, 0xfe]) || data.starts_with(&[0xfe, 0xff]) {
        if !data.len().is_multiple_of(2) {
            return Err(invalid("truncated utf-16 data"));
        }
        let little = data[0] == 0xff;
        let units: Vec<u16> = data[2..]
            .chunks_exact(2)
            .map(|pair| {
                if little { u16::from_le_bytes([pair[0], pair[1]]) } else { u16::from_be_bytes([pair[0], pair[1]]) }
            })
            .collect();
        return String::from_utf16(&units).map_err(|e| invalid(&e.to_string()));
    }
    let body = data.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(data);
    String::from_utf8(body.to_vec()).map_err(|e| invalid(&e.to_string()))
}

/// Python `str.splitlines()`: unlike `translations::parse_lines` it keeps empty lines.
pub fn split_lines(text: &str) -> Vec<String> {
    let mut lines = Vec::new();
    let mut current = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if matches!(c, '\n' | '\r' | '\x0b' | '\x0c' | '\x1c' | '\x1d' | '\x1e' | '\u{85}' | '\u{2028}' | '\u{2029}') {
            if c == '\r' && chars.peek() == Some(&'\n') {
                chars.next();
            }
            lines.push(std::mem::take(&mut current));
        } else {
            current.push(c);
        }
    }
    if !current.is_empty() {
        lines.push(current);
    }
    lines
}

/// `interface/translate_en.txt` as lines; UTF-16 when it starts with a BOM, else UTF-8 (BOM stripped).
pub fn read_translate_en(interface: &Path) -> Result<Vec<String>> {
    let data = crate::util::named_fs::source::read(interface.join("translate_en.txt"))?;
    Ok(split_lines(&decode_translate(&data)?))
}

/// `key -> value` rows in file order. Errors with `missing` unless every key is present.
pub fn menu_translations(interface: &Path, keys: &[&str], missing: &str) -> Result<IndexMap<String, String>> {
    let mut found = IndexMap::new();
    for line in read_translate_en(interface)? {
        if let Some((key, value)) = line.split_once('\t')
            && keys.contains(&key)
        {
            found.insert(key.to_string(), value.to_string());
        }
    }
    if keys.iter().any(|key| !found.contains_key(*key)) {
        return Err(TalesUiError::Invalid(missing.to_string()));
    }
    Ok(found)
}

pub fn pick_translations(interface: &Path, keys: &[&str], description: &str) -> Result<Vec<String>> {
    let mut rows: HashMap<String, String> = HashMap::new();
    for line in read_translate_en(interface)? {
        if let Some((key, value)) = line.split_once('\t')
            && keys.contains(&key)
        {
            rows.insert(key.to_string(), value.to_string());
        }
    }
    let missing: Vec<&str> = keys.iter().copied().filter(|key| !rows.contains_key(*key)).collect();
    if !missing.is_empty() {
        return Err(TalesUiError::Invalid(format!(
            "{description} translations are missing: {}",
            missing.join(", ")
        )));
    }
    Ok(keys.iter().map(|key| format!("{key}\t{}", rows[*key])).collect())
}

pub const REPUTATION_TRANSLATION_KEYS: [&str; 14] = [
    "$Crater",
    "$CraterReputation",
    "$Foundation",
    "$FoundationReputation",
    "$REPUTATION",
    "$REPUTATIONINCREASED",
    "$ReputationCurrentStanding",
    "$ReputationStatus0",
    "$ReputationStatus1",
    "$ReputationStatus2",
    "$ReputationStatus3",
    "$ReputationStatus4",
    "$ReputationStatus5",
    "$ReputationStatus6",
];

pub fn reputation_translations(interface: &Path) -> Result<Vec<String>> {
    let mut found: BTreeMap<String, String> = BTreeMap::new();
    for line in read_translate_en(interface)? {
        let key = line.split('\t').next().unwrap_or("");
        if REPUTATION_TRANSLATION_KEYS.contains(&key) {
            found.insert(key.to_string(), line);
        }
    }
    let missing: Vec<&str> =
        REPUTATION_TRANSLATION_KEYS.iter().copied().filter(|key| !found.contains_key(*key)).collect();
    if !missing.is_empty() {
        return Err(TalesUiError::Invalid(format!(
            "Reputation translations are missing: {}",
            missing.join(", ")
        )));
    }
    Ok(found.into_values().collect())
}

fn abc_strings(movie: &[u8]) -> Result<impl Iterator<Item = String>> {
    Ok(swf_native::abc_string_pools(movie)
        .map_err(swf_err)?
        .into_iter()
        .flat_map(|pool| pool.6))
}

static PERK_EDIT_TEXT_KEY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\$[A-Za-z][A-Za-z0-9_]*(?: [A-Za-z][A-Za-z0-9_]*)*").expect("static pattern")
});
static CHARACTER_EDIT_TEXT_KEY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\$[A-Za-z_][A-Za-z0-9_]*").expect("static pattern"));

pub fn menu_translation_keys<M: AsRef<[u8]>>(movies: &[M]) -> Result<BTreeSet<String>> {
    let mut keys = BTreeSet::new();
    for movie in movies {
        let movie = movie.as_ref();
        keys.extend(abc_strings(movie)?.filter(|value| value.starts_with('$')).map(|v| v.to_lowercase()));
        for (code, payload) in swf_tags(movie).map_err(swf_err)? {
            if code == 37 {
                keys.extend(
                    PERK_EDIT_TEXT_KEY
                        .find_iter(&payload)
                        .map(|found| String::from_utf8_lossy(found.as_bytes()).to_lowercase()),
                );
            }
        }
    }
    Ok(keys)
}

pub fn character_translation_keys(data: &[u8]) -> Result<BTreeSet<String>> {
    let mut keys: BTreeSet<String> = abc_strings(data)?.filter(|value| value.starts_with('$')).collect();
    let mut pending = swf_tags(data).map_err(swf_err)?;
    while let Some((code, payload)) = pending.pop() {
        if code == 39 {
            pending.extend(super::hud_source::sprite_tags(&payload)?.into_iter().map(|(code, body)| (code, body.to_vec())));
        } else if code == 37 {
            keys.extend(
                CHARACTER_EDIT_TEXT_KEY
                    .find_iter(edit_text_field(&payload)?)
                    .map(|found| String::from_utf8_lossy(found.as_bytes()).into_owned()),
            );
        }
    }
    Ok(keys)
}

/// A DefineEditText payload's initial text: the payload ends with its variable name and that text.
pub(crate) fn edit_text_field(payload: &[u8]) -> Result<&[u8]> {
    let parts: Vec<&[u8]> = payload.split(|&b| b == 0).collect();
    parts
        .len()
        .checked_sub(2)
        .map(|index| parts[index])
        .ok_or_else(|| TalesUiError::Invalid("DefineEditText has no text field".into()))
}

pub fn resource_bytes(path: &str) -> Result<&'static [u8]> {
    let wanted = path.replace('\\', "/");
    FILES
        .iter()
        .find(|(name, _)| *name == wanted)
        .map(|(_, data)| *data)
        .ok_or_else(|| TalesUiError::NotFound(format!("Missing Tales UI resource: {wanted}")))
}

/// The resource with every LF written as CRLF: the bytes the bridge hashes are computed over.
pub fn resource_crlf_bytes(path: &str) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut previous = 0u8;
    for &b in resource_bytes(path)? {
        if b == b'\n' && previous != b'\r' {
            out.push(b'\r');
        }
        out.push(b);
        previous = b;
    }
    Ok(out)
}

pub fn resource_crlf_sha256(path: &str) -> Result<String> {
    Ok(crate::catalogs::source::sha256_bytes(&resource_crlf_bytes(path)?))
}

pub fn resource_text(path: &str) -> Result<String> {
    let text = std::str::from_utf8(resource_bytes(path)?)
        .map_err(|e| TalesUiError::Invalid(format!("Tales UI resource {path} is not UTF-8: {e}")))?;
    Ok(text.replace("\r\n", "\n").replace('\r', "\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tag(code: u16, payload: &[u8]) -> Vec<u8> {
        let mut out = ((code << 6) | 63).to_le_bytes().to_vec();
        out.extend((payload.len() as u32).to_le_bytes());
        out.extend(payload);
        out
    }

    fn movie(tags: &[Vec<u8>]) -> Vec<u8> {
        let mut body = vec![0x08, 0x00, 0x00, 0x18, 0x01, 0x00];
        body.extend(tags.concat());
        body.extend(tag(0, b""));
        let mut out = b"FWS\x0a".to_vec();
        out.extend(((body.len() + 8) as u32).to_le_bytes());
        out.extend(body);
        out
    }

    fn import_tag(name: &str) -> Vec<u8> {
        tag(71, &[name.as_bytes(), b"\0\x01\0\0\0"].concat())
    }

    fn utf16(text: &str) -> Vec<u8> {
        let mut out = vec![0xff, 0xfe];
        out.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
        out
    }

    fn interface_with(table: &[u8]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("translate_en.txt"), table).unwrap();
        dir
    }

    const RULES: ClosureRules<'static> = ClosureRules {
        unsupported: "Unsupported test UI import",
        missing: "Missing test UI import",
        missing_shows_path: false,
        reject_colon: false,
    };

    #[test]
    fn character_keys_include_html_edit_text_and_nested_sprites() {
        let text = b"\x01\x00\x08\x00\x80\x02\x00<p><b>$BODY_MUSCULAR</b></p>\x00";
        let nested = [&[2, 0, 1, 0][..], &tag(37, text), &tag(0, b"")].concat();
        let data = movie(&[tag(39, &nested), tag(1, b"")]);
        assert!(character_translation_keys(&data).unwrap().contains("$BODY_MUSCULAR"));
    }

    #[test]
    fn perk_keys_are_lowercased_and_span_words() {
        let data = movie(&[tag(37, b"\x01\x00 $Perks_Rank Foo\0")]);
        let keys = menu_translation_keys(&[data]).unwrap();
        assert_eq!(keys, BTreeSet::from(["$perks_rank foo".to_string()]));
    }

    #[test]
    fn pick_translations_reads_utf16_crlf_in_key_order_and_translate_en_sniffs_utf8_sig() {
        let table = utf16("$B\tbee\r\n$A\tay\r\n$Use\tUSE\r\n");
        let dir = interface_with(&table);
        assert_eq!(pick_translations(dir.path(), &["$A", "$B"], "Test").unwrap(), ["$A\tay", "$B\tbee"]);
        let error = pick_translations(dir.path(), &["$A", "$Z"], "Test").unwrap_err();
        assert_eq!(error.to_string(), "Test translations are missing: $Z");

        let dir = interface_with(b"\xef\xbb\xbf$A\ta\n\n$B\tb");
        assert_eq!(read_translate_en(dir.path()).unwrap(), ["$A\ta", "", "$B\tb"]);
    }

    #[test]
    fn menu_translations_needs_every_key() {
        let dir = interface_with(&utf16("$X\t1\n$Y\t2\n$Other\t3\n"));
        let found = menu_translations(dir.path(), &["$X", "$Y"], "Menu translations are missing").unwrap();
        assert_eq!(found.into_iter().collect::<Vec<_>>(), [("$X".into(), "1".into()), ("$Y".into(), "2".into())]);
        let error = menu_translations(dir.path(), &["$X", "$Q"], "Menu translations are missing").unwrap_err();
        assert_eq!(error.to_string(), "Menu translations are missing");
    }

    #[test]
    fn reputation_translations_are_sorted_source_lines() {
        let mut lines: Vec<String> =
            REPUTATION_TRANSLATION_KEYS.iter().rev().map(|key| format!("{key}\t{}", &key[1..])).collect();
        lines.push("$Unused\tUnused".into());
        let dir = interface_with(&utf16(&(lines.join("\n") + "\n")));
        let found = reputation_translations(dir.path()).unwrap();
        let mut expected: Vec<String> =
            REPUTATION_TRANSLATION_KEYS.iter().map(|key| format!("{key}\t{}", &key[1..])).collect();
        expected.sort();
        assert_eq!(found, expected);

        let partial = interface_with(&utf16("$Crater\tCrater\n"));
        let error = reputation_translations(partial.path()).unwrap_err().to_string();
        assert!(error.starts_with("Reputation translations are missing: $CraterReputation"));
    }

    #[test]
    fn closure_follows_imports_case_insensitively_in_visit_order() {
        let dir = tempfile::tempdir().unwrap();
        let write = |name: &str, tags: &[Vec<u8>]| std::fs::write(dir.path().join(name), movie(tags)).unwrap();
        write("Menu.swf", &[import_tag("fonts_en.swf"), import_tag("LIB.swf")]);
        write("fonts_en.swf", &[]);
        write("lib.swf", &[import_tag("fonts_en.swf")]);
        let closure = ImportClosure::walk(dir.path(), &["menu.swf"], &RULES).unwrap();
        assert_eq!(closure.movies.keys().collect::<Vec<_>>(), ["menu.swf", "lib.swf", "fonts_en.swf"]);
        assert!(closure.get("lib.swf").is_some());
    }

    #[test]
    fn closure_rejects_paths_and_reports_missing_imports() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.swf"), movie(&[import_tag("sub/b.swf")])).unwrap();
        let error = ImportClosure::walk(dir.path(), &["a.swf"], &RULES).unwrap_err();
        assert_eq!(error.to_string(), "Unsupported test UI import: sub/b.swf");

        std::fs::write(dir.path().join("a.swf"), movie(&[import_tag("gone.swf")])).unwrap();
        let error = ImportClosure::walk(dir.path(), &["a.swf"], &RULES).unwrap_err();
        assert!(matches!(&error, TalesUiError::NotFound(m) if m == "Missing test UI import: gone.swf"));

        let rules = ClosureRules { missing_shows_path: true, ..RULES };
        let shown = ImportClosure::walk(dir.path(), &["a.swf"], &rules).unwrap_err().to_string();
        assert!(shown.starts_with("Missing test UI import: ") && shown.ends_with("gone.swf") && shown.len() > 40);

        let colon = ClosureRules { reject_colon: true, ..RULES };
        std::fs::write(dir.path().join("a.swf"), movie(&[import_tag("c:b.swf")])).unwrap();
        assert!(ImportClosure::walk(dir.path(), &["a.swf"], &colon).unwrap_err().to_string().contains("c:b.swf"));
    }

    #[test]
    fn manifest_keeps_each_call_sites_line_endings() {
        let dir = tempfile::tempdir().unwrap();
        let value = json!({"name": "caf\u{e9}", "files": [1, 2]});
        let lf = dir.path().join("lf.json");
        let crlf = dir.path().join("sub/crlf.json");
        write_manifest(&lf, &value, Newline::Lf).unwrap();
        write_manifest(&crlf, &value, Newline::Crlf).unwrap();
        let text = "{\n  \"name\": \"caf\\u00e9\",\n  \"files\": [\n    1,\n    2\n  ]\n}\n";
        assert_eq!(source_vfs::read_to_string(&lf).unwrap(), text);
        assert_eq!(source_vfs::read_to_string(&crlf).unwrap(), text.replace('\n', "\r\n"));
    }

    #[test]
    fn resources_come_from_the_embedded_table_and_the_crlf_rendition_matches_a_windows_checkout() {
        let bytes = resource_bytes("daily_ops/radio_topics.json").unwrap();
        assert!(!bytes.is_empty());
        assert_eq!(resource_bytes("daily_ops\\radio_topics.json").unwrap(), bytes);
        assert!(!resource_text("daily_ops/Bridge.as").unwrap().contains('\r'));
        assert!(matches!(resource_bytes("nope/x.as"), Err(TalesUiError::NotFound(_))));

        let lf = resource_bytes("daily_ops/Bridge.as").unwrap();
        let crlf = resource_crlf_bytes("daily_ops/Bridge.as").unwrap();
        assert_eq!(crlf, String::from_utf8_lossy(lf).replace('\n', "\r\n").into_bytes());
        assert_eq!(resource_crlf_sha256("daily_ops/Bridge.as").unwrap(), crate::catalogs::source::sha256_bytes(&crlf));
    }
}
