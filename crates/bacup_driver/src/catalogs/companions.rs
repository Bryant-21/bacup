use std::path::{Path, PathBuf};

/// FusionFramework.dll hosts the Elder Scrolls magic/progression runtime, the animation bridge and karma and reputation
/// (FNV/FO3 scripts call `FusionFramework:FameInfamy` / `FusionFramework:Karma`); every conversion ships it.
pub const FUSION_FRAMEWORK_MOD: &str = "fusion-framework-fo4";
/// FusionPapyrus.dll's scripts: FNV/FO3 scripts call `Fusion:Geck`, Skyrim scripts `Fusion:Skyrim`, Starfield scripts
/// `Fusion:Starfield` (`data/Scripts/Fusion/*.pex`).
pub const FUSION_PAPYRUS_MOD: &str = "fusion-papyrus-fo4";

pub(crate) fn companion_for_source(source_game: &str) -> Option<&'static str> {
    match source_game.to_lowercase().as_str() {
        "fo76" => Some("B21_TalesFromAppalachia"),
        "fnv" | "fo3" => Some("B21_LegendsOfTheWasteland"),
        "skyrimse" => Some("B21_NorthernFables"),
        "oblivion" | "oblivionremastered" => Some("B21_ImperialCity"),
        "starfield" => Some("B21_ToTheStars"),
        "folon" => Some("B21_LondonImmigration"),
        _ => None,
    }
}

pub fn companion_mod(source_game: &str, target_game: &str) -> Option<&'static str> {
    if target_game.to_lowercase() != "fo4" {
        return None;
    }
    companion_for_source(source_game)
}

/// Every F4SE companion a pair's deploy installs: its main companion first, then shared ones.
pub fn runtime_companion_mods(source_game: &str, target_game: &str) -> Vec<&'static str> {
    let Some(main) = companion_mod(source_game, target_game) else {
        return Vec::new();
    };
    vec![main]
}

/// The mods whose Papyrus classes a pair's converted scripts are typed against: the main companion, Fusion Framework
/// for FNV/FO3, and FusionPapyrus for GECK/TES4 script sources and for Skyrim SE and Starfield.
pub fn script_companion_mods(source_game: &str, target_game: &str) -> Vec<&'static str> {
    let mut mods = runtime_companion_mods(source_game, target_game);
    let source = source_game.to_lowercase();
    if !mods.is_empty() && matches!(source.as_str(), "fnv" | "fo3") {
        mods.push(FUSION_FRAMEWORK_MOD);
    }
    if !mods.is_empty() && matches!(source.as_str(), "fnv" | "fo3" | "oblivion" | "oblivionremastered") {
        mods.push(FUSION_PAPYRUS_MOD);
    }
    if !mods.is_empty() && matches!(source.as_str(), "skyrimse" | "starfield") {
        mods.push(FUSION_PAPYRUS_MOD);
    }
    mods
}

/// `<ancestor>/mods/<name>/data/Scripts` for the first ancestor of `start` that has it: a release
/// ships companion payloads at `BACUP/mods/`, a checkout at the repo root (a Fusion repo as `<name>-private`).
pub fn companion_pex_root(start: &Path, name: &str) -> Option<PathBuf> {
    start.ancestors().find_map(|parent| {
        [name.to_owned(), format!("{name}-private")]
            .into_iter()
            .map(|dir| parent.join("mods").join(dir).join("data").join("Scripts"))
            .find(|payload| source_vfs::is_dir(&payload))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_source_game_gets_its_companion_mods() {
        assert_eq!(runtime_companion_mods("oblivionremastered", "fo4"), ["B21_ImperialCity"]);
        assert_eq!(runtime_companion_mods("oblivion", "fo4"), ["B21_ImperialCity"]);
        assert_eq!(runtime_companion_mods("SkyrimSE", "FO4"), ["B21_NorthernFables"]);
        assert!(runtime_companion_mods("oblivionremastered", "starfield").is_empty());
        assert_eq!(companion_mod("Starfield", "FO4"), Some("B21_ToTheStars"));
        assert_eq!(runtime_companion_mods("starfield", "fo4"), ["B21_ToTheStars"]);
        assert_eq!(script_companion_mods("starfield", "fo4"), ["B21_ToTheStars", "fusion-papyrus-fo4"]);
        assert!(companion_mod("starfield", "starfield").is_none());
        assert_eq!(runtime_companion_mods("folon", "fo4"), ["B21_LondonImmigration"]);
        assert_eq!(script_companion_mods("folon", "fo4"), ["B21_LondonImmigration"]);
        assert_eq!(
            script_companion_mods("fnv", "fo4"),
            ["B21_LegendsOfTheWasteland", "fusion-framework-fo4", "fusion-papyrus-fo4"]
        );
        assert_eq!(script_companion_mods("fo76", "fo4"), ["B21_TalesFromAppalachia"]);
        assert_eq!(script_companion_mods("SkyrimSE", "fo4"), ["B21_NorthernFables", "fusion-papyrus-fo4"]);
        assert_eq!(
            script_companion_mods("oblivionremastered", "fo4"),
            ["B21_ImperialCity", "fusion-papyrus-fo4"]
        );
        assert!(script_companion_mods("fnv", "starfield").is_empty());
    }

    #[test]
    fn matches_baseline_pairs() {
        let Some(dir) = parity::parity_dir() else {
            eprintln!("skipped: MK_PARITY_DIR is not set");
            return;
        };
        let golden: serde_json::Value =
            serde_json::from_str(&source_vfs::read_to_string(dir.join("b2").join("companions.json")).unwrap()).unwrap();
        let rows = golden["rows"].as_array().unwrap();
        assert!(!rows.is_empty());
        for row in rows {
            let (source, target) = (row["source"].as_str().unwrap(), row["target"].as_str().unwrap());
            // The golden rows lack To The Stars; starfield->fo4 is checked in each_source_game_gets_its_companion_mods.
            if source == "starfield" && target == "fo4" {
                continue;
            }
            assert_eq!(companion_mod(source, target), row["companion_mod"].as_str(), "{source}->{target}");
            let runtime: Vec<&str> = row["runtime"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap())
                .filter(|name| !matches!(*name, "B21_TES" | "B21_AnimationBridge"))
                .collect();
            assert_eq!(runtime_companion_mods(source, target), runtime, "{source}->{target}");
        }
    }
}
