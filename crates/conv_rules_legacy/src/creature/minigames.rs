//! `Minigames/<plugin>.json` and its art: FNV's casinos (CSNO), Caravan cards (CCRD) and NPC Caravan decks (CDCK) for
//! B21_LegendsOfTheWasteland's `B21_LotW_Minigames` natives and Fusion HUD's tables. FO4 has none of these records:
//! the pair map turns CCRD into a MISC and CSNO / CDCK into empty FormLists scripts can pass; everything they carried
//! is here. CSNO DATA: decks % before shuffle (f32), blackjack payout (f32), 7 reel stops, decks, max winnings,
//! currency (CHIP), winnings quest, flags (1 = dealer stays on soft 17); then 8 chip / table MODLs, MOD2-4, 7 reel
//! symbol ICONs (Symbol 1-6, W) and 4 deck-back ICO2s. The card faces of a casino's deck sit beside its back
//! (`cardg_back.dds` -> `cardg_h01.dds` .. `cardg_c13.dds`). The art ships under the Legends folder, never at a
//! vanilla FO4 path.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use conv_core::error::ConversionError;
use conv_core::world::World as Out;
use conv_translate::default::zstring;
use serde_json::{Value, json};

use super::{catalog_key, LEGENDS_RUNTIME_DIR};

const CSNO_DATA_LEN: usize = 56;
const ART_DIR: &str = "Minigames/art";
const SUITS: [char; 4] = ['h', 's', 'd', 'c'];

pub struct MinigamesOutput {
    pub catalog: Value,
    pub art: BTreeSet<String>,
    plugin: String,
}

fn texture(path: &str) -> String {
    let path = path.replace('\\', "/").to_lowercase();
    path.trim_start_matches('/').trim_start_matches("textures/").to_string()
}

fn shipped(texture: &str) -> String {
    format!("{LEGENDS_RUNTIME_DIR}/{ART_DIR}/{texture}")
}

fn u32_at(data: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(data[at..at + 4].try_into().unwrap())
}

fn f32_at(data: &[u8], at: usize) -> f32 {
    f32::from_le_bytes(data[at..at + 4].try_into().unwrap())
}

impl MinigamesOutput {
    pub fn path(mod_path: &Path, plugin: &str) -> PathBuf {
        mod_path.join(LEGENDS_RUNTIME_DIR).join("Minigames").join(format!("{plugin}.json"))
    }

    /// Writes the catalog and copies the art from the first root (`<root>/textures/...`) that has each file; a
    /// missing file is returned, not an error (the table draws a plain card).
    pub fn write(&self, mod_path: &Path, roots: &[PathBuf]) -> Result<Vec<String>, ConversionError> {
        let path = Self::path(mod_path, &self.plugin);
        std::fs::create_dir_all(path.parent().unwrap()).map_err(ConversionError::external)?;
        std::fs::write(&path, serde_json::to_vec_pretty(&self.catalog).map_err(ConversionError::external)?).map_err(ConversionError::external)?;
        let mut missing = Vec::new();
        for art in &self.art {
            let Some(source) = roots.iter().map(|root| root.join("textures").join(art)).find(|file| source_vfs::is_file(&file)) else {
                missing.push(art.clone());
                continue;
            };
            let target = mod_path.join(shipped(art));
            std::fs::create_dir_all(target.parent().unwrap()).map_err(ConversionError::external)?;
            source_vfs::copy(&source, &target).map_err(ConversionError::external)?;
        }
        Ok(missing)
    }
}

/// The GLOB a casino's converted conditions read its winnings level from, by EditorID.
pub fn winnings_global(tag: &str, casino: &str) -> String {
    format!("B21_{tag}_{}", winnings_name(casino))
}

fn winnings_name(casino: &str) -> String {
    format!("CasinoWinnings_{casino}")
}

pub fn prepare(out: &Out) -> Option<MinigamesOutput> {
    let source = out.source.as_ref()?;
    let target_of = |raw: u32, sig: &[u8; 4]| {
        out.map_source(out.source_key(raw))
            .filter(|t| out.is_target_plugin(*t) && out.target_raw(*t).and_then(|r| out.target_record(r)).is_some_and(|r| r.sig == *sig))
    };
    let mut art = BTreeSet::new();
    let mut ship = |path: &str| -> String {
        if path.is_empty() {
            return String::new();
        }
        let texture = texture(path);
        art.insert(texture.clone());
        shipped(&texture)
    };

    let mut cards = Vec::new();
    for &raw in source.form_ids(b"CCRD") {
        let (Some(rec), Some(target)) = (source.read(raw), target_of(raw, b"MISC")) else { continue };
        let ints: Vec<u32> = rec.subs.iter().filter(|s| s.sig == *b"INTV" && s.data.len() >= 4).map(|s| u32_at(&s.data, 0)).collect();
        let [suit, rank, ..] = ints[..] else { continue };
        let face = rec.first(b"TX00").map(zstring).unwrap_or_default();
        let back = rec.first(b"TX01").map(zstring).unwrap_or_default();
        cards.push(json!({"form": catalog_key(out, target), "suit": suit, "rank": rank, "face": ship(&face), "back": ship(&back)}));
    }

    let mut decks = Vec::new();
    for &raw in source.form_ids(b"CDCK") {
        let (Some(rec), Some(target)) = (source.read(raw), target_of(raw, b"FLST")) else { continue };
        let members: Vec<String> = rec.subs.iter().filter(|s| s.sig == *b"CARD" && s.data.len() >= 4)
            .filter_map(|s| target_of(u32_at(&s.data, 0), b"MISC")).map(|t| catalog_key(out, t)).collect();
        if !members.is_empty() {
            decks.push(json!({"form": catalog_key(out, target), "cards": members}));
        }
    }

    let globals: Vec<(String, u32)> = out.target_form_ids(b"GLOB").into_iter().filter_map(|raw| Some((zstring(out.target_record(raw)?.first(b"EDID")?), raw))).collect();
    let mut casinos = Vec::new();
    for &raw in source.form_ids(b"CSNO") {
        let (Some(rec), Some(target)) = (source.read(raw), target_of(raw, b"FLST")) else { continue };
        let Some(data) = rec.first(b"DATA").filter(|d| d.len() >= CSNO_DATA_LEN) else { continue };
        let Some(currency) = target_of(u32_at(data, 44), b"MISC") else { continue };
        let reel_stops: Vec<u32> = (0..7).map(|i| u32_at(data, 8 + 4 * i)).collect();
        let symbols: Vec<String> = rec.subs.iter().filter(|s| s.sig == *b"ICON").map(|s| ship(&zstring(&s.data))).collect();
        let back = rec.first(b"ICO2").map(zstring).unwrap_or_default();
        let mut faces = String::new();
        if let Some(prefix) = texture(&back).strip_suffix("back.dds").map(str::to_string) {
            for suit in SUITS {
                for rank in 1..=13 {
                    ship(&format!("{prefix}{suit}{rank:02}.dds"));
                }
            }
            faces = shipped(&prefix);
        }
        let name = winnings_name(&rec.first(b"EDID").map(zstring).unwrap_or_default());
        let mut casino = json!({
            "form": catalog_key(out, target),
            "name": rec.first(b"FULL").map(zstring).unwrap_or_default(),
            "currency": catalog_key(out, currency),
            "shufflePercent": f32_at(data, 0),
            "blackjackPayout": f32_at(data, 4),
            "reelStops": reel_stops,
            "decks": u32_at(data, 36),
            "maxWinnings": u32_at(data, 40),
            "dealerStandsSoft17": u32_at(data, 52) & 1 != 0,
            "reelSymbols": symbols,
            "cardBack": ship(&back),
            "cardFaces": faces,
        });
        // The game starts this quest at each new winnings level; its script hands out the reward and stops it.
        if let Some(quest) = target_of(u32_at(data, 48), b"QUST") {
            casino["winningsQuest"] = json!(catalog_key(out, quest));
        }
        if let Some(&(_, raw)) = globals.iter().find(|(global, _)| global.starts_with("B21_") && global.ends_with(&name)) {
            casino["winningsGlobal"] = json!(catalog_key(out, out.target_key(raw)));
        }
        casinos.push(casino);
    }
    if cards.is_empty() && decks.is_empty() && casinos.is_empty() {
        return None;
    }
    Some(MinigamesOutput {
        catalog: json!({"version": 1, "casinos": casinos, "cards": cards, "decks": decks}),
        art,
        plugin: out.target.name.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_casino_data() {
        let mut data = vec![0u8; CSNO_DATA_LEN];
        let mut put = |at: usize, bytes: [u8; 4]| data[at..at + 4].copy_from_slice(&bytes);
        put(0, 0.2f32.to_le_bytes());
        put(4, 1.5f32.to_le_bytes());
        put(36, 3u32.to_le_bytes());
        put(40, 9000u32.to_le_bytes());
        put(44, 0x0801u32.to_le_bytes());
        put(48, 0x0802u32.to_le_bytes());
        assert!((f32_at(&data, 0) - 0.2).abs() < 1e-6);
        assert_eq!(f32_at(&data, 4), 1.5);
        assert_eq!(u32_at(&data, 36), 3);
        assert_eq!(u32_at(&data, 40), 9000);
        assert_eq!(u32_at(&data, 44), 0x0801);
        assert_eq!(u32_at(&data, 48), 0x0802);
        assert_eq!(u32_at(&data, 52) & 1, 0);
    }
}
