//! Conversion rules over raw records.

pub mod converter_ids;
pub mod defs;
pub mod engine;
pub mod error;
pub mod fo4;
pub mod host;
pub mod legacy_assets;
pub mod legacy_text;
pub mod mapper;
pub mod plugin;
pub mod rules;
pub mod schema;
pub mod strings;
pub mod world;
pub mod world_state;

/// The FNV/FO3 ALCH EditorIDs that stay FO4's records; every other namesake consumable converts from the
/// source (FO4's Nuka-Cola, water and food differ in look, effects and value).
pub const LEGACY_FO4_REUSED_CHEMS: [&str; 9] = ["Stimpak", "RadAway", "RadX", "Buffout", "Jet", "Mentats", "Psycho", "StealthBoy", "BloodPack"];

/// Exempt from the FNV/FO3 ALCH block. A no-op elsewhere: no other pair blocks ALCH.
pub fn is_legacy_fo4_reused_chem(sig: &[u8], editor_id: &str) -> bool {
    sig == b"ALCH" && LEGACY_FO4_REUSED_CHEMS.iter().any(|chem| chem.eq_ignore_ascii_case(editor_id))
}
