//! Text in pre-FO4 plugins (FO3, FNV) is in the install's ANSI code page (Russian editions Windows-1251,
//! Polish/Czech Windows-1250); FO4 reads UTF-8. The regen sets the page once per run, before reading sources.

use std::borrow::Cow;
use std::io::Read;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};

use encoding_rs::{Encoding, WINDOWS_1250, WINDOWS_1251, WINDOWS_1252};

const PAGES: [&Encoding; 3] = [WINDOWS_1252, WINDOWS_1251, WINDOWS_1250];

static PAGE: AtomicUsize = AtomicUsize::new(0);

/// Sets the run's legacy code page; anything but 1251/1250 means Windows-1252.
pub fn set_code_page(page: &'static Encoding) {
    PAGE.store(PAGES.iter().position(|known| *known == page).unwrap_or(0), Ordering::Relaxed);
}

pub fn code_page() -> &'static Encoding {
    PAGES[PAGE.load(Ordering::Relaxed)]
}

/// The run's page for a Bethesda INI `sLanguage` value; `None` for a language that uses Windows-1252.
pub fn code_page_for_language(s_language: &str) -> Option<&'static Encoding> {
    match s_language.trim().to_ascii_uppercase().as_str() {
        "RUSSIAN" | "UKRAINIAN" => Some(WINDOWS_1251),
        "POLISH" | "CZECH" | "HUNGARIAN" => Some(WINDOWS_1250),
        _ => None,
    }
}

/// The page of a FO3/FNV install (`Data` folder, master file name); Windows-1252 for every other game.
/// `sLanguage` in `Fallout_default.ini` first, then Cyrillic in the master's names: fan translations
/// keep `ENGLISH` in the INI.
pub fn detect(source_game: &str, data_dir: &Path, master: &str) -> &'static Encoding {
    if !matches!(source_game, "fnv" | "fo3") {
        return WINDOWS_1252;
    }
    let language = data_dir.parent().and_then(|root| std::fs::read(root.join("Fallout_default.ini")).ok()).and_then(|ini| {
        String::from_utf8_lossy(&ini).lines().find_map(|line| {
            let (key, value) = line.split_once('=')?;
            key.trim().eq_ignore_ascii_case("sLanguage").then(|| value.trim().to_owned())
        })
    });
    if let Some(page) = language.as_deref().and_then(code_page_for_language) {
        return page;
    }
    let mut head = Vec::new();
    // Names are in the first groups (GMST..WEAP); 16 MB holds thousands of them.
    let read = std::fs::File::open(data_dir.join(master)).and_then(|file| file.take(16 << 20).read_to_end(&mut head));
    if read.is_ok() && names_are_cyrillic(&head) { WINDOWS_1251 } else { WINDOWS_1252 }
}

/// Whether the non-UTF-8 FULL names in uncompressed records are mostly bytes 0xC0..=0xFF, which are
/// Cyrillic letters in Windows-1251 and only occasional accents in Western text.
fn names_are_cyrillic(plugin: &[u8]) -> bool {
    let (mut high, mut ascii) = (0usize, 0usize);
    for at in plugin.windows(4).enumerate().filter(|(_, sig)| *sig == b"FULL").map(|(at, _)| at) {
        let Some(len) = plugin.get(at + 4..at + 6).map(|n| usize::from(u16::from_le_bytes([n[0], n[1]]))) else { continue };
        let Some(text) = plugin.get(at + 6..at + 6 + len).and_then(|data| data.strip_suffix(&[0])) else { continue };
        if !(1..=255).contains(&text.len()) || text.contains(&0) || std::str::from_utf8(text).is_ok() {
            continue;
        }
        high += text.iter().filter(|&&b| b >= 0xC0).count();
        ascii += text.iter().filter(|b| b.is_ascii_alphabetic()).count();
    }
    high >= 64 && high > 3 * ascii
}

/// UTF-8 when valid, else the run's code page.
pub fn decode(bytes: &[u8]) -> Cow<'_, str> {
    match std::str::from_utf8(bytes) {
        Ok(text) => Cow::Borrowed(text),
        Err(_) => code_page().decode_without_bom_handling(bytes).0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_1251_text_decodes_to_utf8_cyrillic() {
        // "Пистолет 10мм" as the Russian FalloutNV.esm stores it.
        let cp1251 = b"\xCF\xE8\xF1\xF2\xEE\xEB\xE5\xF2 10\xEC\xEC";
        set_code_page(WINDOWS_1251);
        let text = decode(cp1251).into_owned();
        set_code_page(WINDOWS_1252);
        assert_eq!(text, "Пистолет 10мм");
        assert_eq!(decode(b"\x92s").as_ref(), "\u{2019}s");
        assert_eq!(decode("ж".as_bytes()).as_ref(), "ж");
    }

    #[test]
    fn detect_reads_the_ini_then_the_master_names() {
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("Data");
        std::fs::create_dir(&data).unwrap();
        let full = |text: &[u8]| [b"FULL".as_slice(), &(text.len() as u16 + 1).to_le_bytes(), text, &[0]].concat();
        let russian: Vec<u8> = (0..20).flat_map(|_| full(b"\xCF\xE8\xF1\xF2\xEE\xEB\xE5\xF2")).collect();
        let german: Vec<u8> = (0..20).flat_map(|_| full(b"Sch\xFCtzenpanzer \xC4rmel")).collect();
        std::fs::write(data.join("FalloutNV.esm"), &russian).unwrap();
        assert_eq!(detect("fnv", &data, "FalloutNV.esm"), WINDOWS_1251);
        assert_eq!(detect("skyrimse", &data, "FalloutNV.esm"), WINDOWS_1252);
        std::fs::write(data.join("FalloutNV.esm"), &german).unwrap();
        assert_eq!(detect("fnv", &data, "FalloutNV.esm"), WINDOWS_1252);
        std::fs::write(root.path().join("Fallout_default.ini"), "[General]\r\nsLanguage=POLISH\r\n").unwrap();
        assert_eq!(detect("fo3", &data, "FalloutNV.esm"), WINDOWS_1250);
    }
}
