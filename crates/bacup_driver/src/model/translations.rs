//! Merge Tales UI translations into the loose F4SE runtime table (UTF-16LE with BOM, CRLF).

use std::collections::{HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};

pub const TRANSLATIONS: &str = "F4SE/Plugins/B21_TalesFromAppalachia_en.txt";
pub const LEGACY_TRANSLATIONS: &str = "Interface/Translations/B21_TalesFromAppalachia_en.txt";
pub const TABLE_PREFIX: &str = "B21_TalesFromAppalachia_";

macro_rules! packaged {
    ($($lang:literal),*) => {
        [$(($lang, include_str!(concat!("../../resources/translations/B21_TalesFromAppalachia_", $lang, ".txt")))),*]
    };
}

const PACKAGED: [(&str, &str); 11] =
    packaged!("cn", "de", "en", "es", "esmx", "fr", "it", "ja", "pl", "ptbr", "ru");

/// `<output_data>/../F4SE/Plugins/B21_TalesFromAppalachia_<language>.txt`
pub fn translation_path(output_data: &Path, language: &str) -> PathBuf {
    let parent = output_data.parent().unwrap_or(Path::new(""));
    parent.join("F4SE/Plugins").join(format!("{TABLE_PREFIX}{language}.txt"))
}

pub fn merge_ui_translations(output_data: &Path, incoming: &[String]) -> io::Result<(usize, usize)> {
    let target = translation_path(output_data, "en");
    let legacy = output_data.join(LEGACY_TRANSLATIONS);
    if source_vfs::is_file(&legacy) {
        let existing = if source_vfs::is_file(&target) { read_table(&target)? } else { Vec::new() };
        write_table(&target, &merge_lines(&read_table(&legacy)?, &existing), "\r\n")?;
    }
    let result = merge_into(&target, incoming)?;
    // Removed only after the replacement is written so a partial run cannot strand keys.
    if source_vfs::is_file(&legacy) {
        crate::util::named_fs::remove_file(&legacy)?;
    }
    Ok(result)
}

/// Python `str.splitlines()` separators.
fn is_line_break(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\x0b' | '\x0c' | '\x1c' | '\x1d' | '\x1e' | '\u{85}' | '\u{2028}' | '\u{2029}')
}

pub fn parse_lines(text: &str) -> Vec<String> {
    let mut lines = Vec::new();
    let mut current = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if is_line_break(c) {
            if c == '\r' && chars.peek() == Some(&'\n') {
                chars.next();
            }
            if !current.is_empty() {
                lines.push(std::mem::take(&mut current));
            }
        } else {
            current.push(c);
        }
    }
    if !current.is_empty() {
        lines.push(current);
    }
    lines
}

fn key(line: &str) -> &str {
    line.split('\t').next().unwrap_or("")
}

/// Existing lines whose key is not incoming, then incoming (last value per key, first-seen order).
pub fn merge_lines(existing: &[String], incoming: &[String]) -> Vec<String> {
    let mut order: Vec<&str> = Vec::new();
    let mut by_key: HashMap<&str, &String> = HashMap::new();
    for line in incoming {
        if by_key.insert(key(line), line).is_none() {
            order.push(key(line));
        }
    }
    let mut merged: Vec<String> =
        existing.iter().filter(|line| !by_key.contains_key(key(line))).cloned().collect();
    merged.extend(order.into_iter().map(|k| by_key[k].clone()));
    merged
}

fn decode(data: &[u8]) -> io::Result<String> {
    let invalid = |e: &dyn std::fmt::Display| io::Error::new(io::ErrorKind::InvalidData, e.to_string());
    if data.starts_with(&[0xff, 0xfe]) || data.starts_with(&[0xfe, 0xff]) {
        let little = data[0] == 0xff;
        let units: Vec<u16> = data[2..]
            .chunks_exact(2)
            .map(|pair| if little { u16::from_le_bytes([pair[0], pair[1]]) } else { u16::from_be_bytes([pair[0], pair[1]]) })
            .collect();
        if !data.len().is_multiple_of(2) {
            return Err(invalid(&"truncated utf-16 data"));
        }
        return String::from_utf16(&units).map_err(|e| invalid(&e));
    }
    let body = data.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(data);
    String::from_utf8(body.to_vec()).map_err(|e| invalid(&e))
}

pub fn read_table(path: &Path) -> io::Result<Vec<String>> {
    Ok(parse_lines(&decode(&crate::util::named_fs::source::read(path)?)?))
}

pub fn write_table(path: &Path, lines: &[String], newline: &str) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        crate::util::named_fs::create_dir_all(parent)?;
    }
    let text: String = lines.iter().map(|line| format!("{line}{newline}")).collect();
    let mut bytes = vec![0xff, 0xfe];
    bytes.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
    std::fs::write(path, bytes)
}

/// Returns `(preserved, written)`.
pub fn merge_into(accumulator: &Path, incoming: &[String]) -> io::Result<(usize, usize)> {
    let (existing, newline) = if source_vfs::is_file(&accumulator) {
        let raw = decode(&crate::util::named_fs::source::read(accumulator)?)?;
        let newline = if raw.contains("\r\n") { "\r\n" } else { "\n" };
        (parse_lines(&raw), newline)
    } else {
        (Vec::new(), "\r\n")
    };
    let incoming_keys: HashSet<&str> = incoming.iter().map(|line| key(line)).collect();
    let preserved = existing.iter().filter(|line| !incoming_keys.contains(key(line))).count();
    write_table(accumulator, &merge_lines(&existing, incoming), newline)?;
    Ok((preserved, incoming_keys.len()))
}

pub fn merge_sources(accumulator: &Path, sources: &[PathBuf]) -> io::Result<(usize, usize)> {
    let mut incoming = Vec::new();
    for source in sources {
        incoming.extend(read_table(source)?);
    }
    merge_into(accumulator, &incoming)
}

pub fn packaged_tales_lines(language: &str) -> Option<Vec<String>> {
    PACKAGED.iter().find(|(lang, _)| *lang == language).map(|(_, text)| parse_lines(text))
}

pub fn packaged_overlay_languages() -> Vec<&'static str> {
    let mut languages: Vec<&str> = PACKAGED.iter().map(|(lang, _)| *lang).filter(|lang| *lang != "en").collect();
    languages.sort_unstable();
    languages
}

/// Tales loads `_en`, then overlays the `sLanguage` table, so an overlay holds only its translated keys.
pub fn merge_packaged_overlays(accumulator: &Path, languages: &[&str]) -> io::Result<()> {
    for language in languages {
        let lines = packaged_tales_lines(language).unwrap_or_default();
        merge_into(&accumulator.with_file_name(format!("{TABLE_PREFIX}{language}.txt")), &lines)?;
    }
    Ok(())
}

pub fn merge_packaged(accumulator: &Path) -> io::Result<(usize, usize)> {
    let result = merge_into(accumulator, &packaged_tales_lines("en").unwrap_or_default())?;
    merge_packaged_overlays(accumulator, &packaged_overlay_languages())?;
    Ok(result)
}
