use std::path::Path;

use bacup_driver::PairId;
use mk_core::settings::ToolkitSettings;
use serde_json::Value;

pub use bacup_driver::services::format_release_label;

pub type ProjectId = &'static str;

pub const DEFAULT_PROJECT: ProjectId = "appalachia";

pub struct Profile {
    pub id: ProjectId,
    pub title: &'static str,
    pub icon: &'static str,
    pub source_label: &'static str,
    pub pair: PairId,
    /// Pairs converted after `pair` in the same run (`RunRequest::chain`), each to its own mod.
    pub chain: &'static [PairId],
    pub games: &'static [&'static str],
    pub source_games: &'static [&'static str],
    /// The mod folder each pair writes, in run order.
    pub generated_mod_names: &'static [&'static str],
    pub description: &'static str,
}

pub const PROFILES: [Profile; 7] = [
    Profile {
        id: "appalachia",
        title: "Tales From Appalachia",
        icon: "\u{f1bb}",
        source_label: "Fallout 76",
        pair: PairId::Fo76Fo4,
        chain: &[],
        games: &["fo4", "fo76"],
        source_games: &["fo76"],
        generated_mod_names: &["SeventySix"],
        description: "Convert Fallout 76's Appalachia into a Fallout 4 mod.",
    },
    Profile {
        id: "wasteland",
        title: "Legends of the Wasteland",
        icon: "\u{f7b9}",
        source_label: "Fallout: New Vegas + Fallout 3",
        pair: PairId::FnvFo4,
        chain: &[PairId::Fo3Fo4],
        games: &["fo4", "fnv", "fo3"],
        source_games: &["fnv", "fo3"],
        generated_mod_names: &["FNV", "FO3"],
        description: "Convert Fallout: New Vegas, then Fallout 3 on top of it, with their DLC into Fallout 4. Fallout 3 is optional.",
    },
    Profile {
        id: "north",
        title: "Fables of the North",
        icon: "\u{f6d5}",
        source_label: "Skyrim Special Edition",
        pair: PairId::SkyrimSeFo4,
        chain: &[],
        games: &["fo4", "skyrimse"],
        source_games: &["skyrimse"],
        generated_mod_names: &["Skyrim"],
        description: "Convert Skyrim Special Edition's northern lands into Fallout 4.",
    },
    Profile {
        id: "stars",
        title: "To The Stars",
        icon: "\u{f135}",
        source_label: "Starfield",
        pair: PairId::StarfieldFo4,
        chain: &[],
        games: &["fo4", "starfield"],
        source_games: &["starfield"],
        generated_mod_names: &["Starfield"],
        description: "Convert Starfield's settled-systems cities into Fallout 4.",
    },
    Profile {
        id: "imperialcity",
        title: "Imperial City",
        icon: "\u{f66f}",
        source_label: "Oblivion Remastered",
        pair: PairId::OblivionRemasteredFo4,
        chain: &[],
        games: &["fo4", "oblivionremastered"],
        source_games: &["oblivionremastered"],
        generated_mod_names: &["OblivionRemastered"],
        description: "Convert Oblivion Remastered's Cyrodiil into Fallout 4.",
    },
    Profile {
        id: "london",
        title: "London Immigration",
        icon: "\u{f207}",
        source_label: "Fallout: London",
        pair: PairId::FolonFo4,
        chain: &[],
        games: &["fo4", "folon"],
        // London is already a Fallout 4 game: nothing to extract
        source_games: &[],
        generated_mod_names: &["London"],
        description: "Bring Fallout: London into Fallout 4 as its own world beside the Commonwealth.",
    },
    Profile {
        id: "commonwealth",
        title: "Tales of the Commonwealth",
        icon: "\u{f135}",
        source_label: "Fallout 4",
        pair: PairId::Fo4Starfield,
        chain: &[],
        games: &["starfield", "fo4"],
        source_games: &["fo4"],
        generated_mod_names: &["Fallout4_SF"],
        description: "Convert Fallout 4's Commonwealth into a Starfield mod.",
    },
];

impl Profile {
    pub fn target_label(&self) -> &'static str {
        if self.pair == PairId::Fo4Starfield { "Starfield" } else { "Fallout 4" }
    }

    /// Listed, but the app cannot select or run it; `bacup-regen --pair` still can.
    pub fn coming_soon(&self) -> bool {
        matches!(self.pair, PairId::OblivionRemasteredFo4 | PairId::Fo4Starfield)
    }

    pub fn pairs(&self) -> Vec<PairId> {
        std::iter::once(self.pair).chain(self.chain.iter().copied()).collect()
    }
}

pub fn profile(id: &str) -> Option<&'static Profile> {
    PROFILES.iter().find(|profile| profile.id == id)
}

/// The wasteland project with Fallout 3 switched off. FO3.esm masters FNV.esm, so there is no Fallout 3 alone.
static NEW_VEGAS_ONLY: Profile = Profile {
    id: "wasteland",
    title: "Legends of the Wasteland",
    icon: "\u{f7b9}",
    source_label: "Fallout: New Vegas",
    pair: PairId::FnvFo4,
    chain: &[],
    games: &["fo4", "fnv"],
    source_games: &["fnv"],
    generated_mod_names: &["FNV"],
    description: "Convert Fallout: New Vegas with its DLC into Fallout 4.",
};

/// The project as the player set it up: `fallout3` changes only the wasteland project.
pub fn chosen_profile(id: &str, fallout3: bool) -> Option<&'static Profile> {
    if id == NEW_VEGAS_ONLY.id && !fallout3 { Some(&NEW_VEGAS_ONLY) } else { profile(id) }
}

/// The project that converts `pair`, alone or in its chain.
pub fn project_for_pair(pair: PairId) -> Option<&'static Profile> {
    PROFILES.iter().find(|profile| profile.pairs().contains(&pair))
}

pub fn games_needing_extraction(settings: &ToolkitSettings, project: &Profile, read_archives: bool) -> Vec<&'static str> {
    project
        .source_games
        .iter()
        .copied()
        .filter(|game| !(read_archives && archive_readable(game)))
        // A remaster's Unreal index is exported by the run when it is missing or stale, never by setup.
        .filter(|game| {
            let paths = settings.get_game_paths(game);
            let text = |key: &str| paths.get(key).and_then(Value::as_str).unwrap_or("").trim().to_owned();
            !text("root_dir").is_empty() && !has_extracted(&text("extracted_dir"))
        })
        .collect()
}

pub use bacup_driver::real_driver::request_map::archive_readable;

pub(crate) fn has_extracted(dir: &str) -> bool {
    !dir.is_empty() && Path::new(dir).read_dir().is_ok_and(|mut entries| entries.next().is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remaster_setup_never_asks_for_the_unreal_index() {
        let temp = tempfile::tempdir().unwrap();
        let extracted = temp.path().join("extracted");
        std::fs::create_dir(&extracted).unwrap();
        std::fs::write(extracted.join("Oblivion.esm"), b"fixture").unwrap();
        let mut settings = ToolkitSettings::from_path(temp.path().join("settings.json"), temp.path().join(".env"));
        settings.paths.insert("oblivionremastered".into(), serde_json::json!({
            "root_dir":temp.path().join("source"), "extracted_dir":extracted
        }));
        assert!(games_needing_extraction(&settings, profile("imperialcity").unwrap(), false).is_empty());
    }

    #[test]
    fn reading_archives_skips_extraction_for_ba2_and_bsa_games_and_remasters() {
        let temp = tempfile::tempdir().unwrap();
        let mut settings = ToolkitSettings::from_path(temp.path().join("settings.json"), temp.path().join(".env"));
        for game in ["fo76", "oblivionremastered"] {
            settings.paths.insert(game.into(), serde_json::json!({ "root_dir": temp.path().join(game) }));
        }
        assert_eq!(games_needing_extraction(&settings, profile("appalachia").unwrap(), false), ["fo76"]);
        assert!(games_needing_extraction(&settings, profile("appalachia").unwrap(), true).is_empty());
        assert_eq!(games_needing_extraction(&settings, profile("imperialcity").unwrap(), false), ["oblivionremastered"]);
        assert!(games_needing_extraction(&settings, profile("imperialcity").unwrap(), true).is_empty());
    }
}
