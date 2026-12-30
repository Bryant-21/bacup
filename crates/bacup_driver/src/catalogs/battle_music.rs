//! Battle swap catalog, `F4SE/Plugins/FusionFramework/BattleMusic/<plugin>.json`: the converted game's battle music
//! type, which FusionFramework plays in the plugin's own cells instead of FO4's battle music.
//! No conversion overrides FO4's battle music records.

use std::fs;
use std::path::{Path, PathBuf};

use conversion_native::game::Game;
use serde_json::json;

use super::source::{Plugin, Result};

pub const ROOT: &str = "F4SE/Plugins/FusionFramework/BattleMusic";

/// A music type of the converted plugin: the source object id conversions keep, or the EditorID of one the
/// conversion makes (Oblivion has no music types; `synthesize_legacy_music` makes them).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Music {
    Id(u32),
    Made(&'static str),
}

impl Music {
    /// The object id in `converted`; None when a made type is not there.
    pub fn object_id(self, converted: &Plugin) -> Result<Option<u32>> {
        match self {
            Music::Id(id) => Ok(Some(id)),
            Music::Made(editor_id) => {
                let own = converted.masters()?.len() as u32;
                Ok(converted.index_rows("MUSC")?.into_iter().find(|row| row.1 == editor_id && row.4 >> 24 == own).map(|row| row.3))
            }
        }
    }
}

pub fn battle_music(game: Game) -> Option<Music> {
    match game {
        // MUS76Combat, trimmed to the tracks FO4 can gate by `trim_fo76_combat_music`.
        Game::Fo76 => Some(Music::Id(0x05_2E1F)),
        // DefaultBattle, DOBJ battle_music in FalloutNV.esm and Fallout3.esm.
        Game::Fnv | Game::Fo3 => Some(Music::Id(0x08_957D)),
        // MUSCombat.
        Game::SkyrimSe => Some(Music::Id(0x03_418E)),
        // MUSGenesisCombat, DOBJ BTMS in Starfield.esm; starfield_sounds already ships its tracks' audio.
        Game::Starfield => Some(Music::Id(0x01_3D5F)),
        Game::Oblivion => Some(Music::Made("OblivionMusicBattle")),
        _ => None,
    }
}

/// The source game's music types that stand in for FO4's death and dungeon cleared music, by catalog key.
pub fn stings(game: Game) -> &'static [(&'static str, Music)] {
    match game {
        // MUSSpecialDeath, MUSDungeonCleared.
        Game::SkyrimSe => &[("death", Music::Id(0x01_3686)), ("dungeonCleared", Music::Id(0x10_963F))],
        // MUSGenesisSpecialDeath; Starfield has no dungeon cleared music.
        Game::Starfield => &[("death", Music::Id(0x01_3686))],
        Game::Oblivion => &[("death", Music::Made("OblivionMusicDeath"))],
        _ => &[],
    }
}

fn catalog_path(mod_path: &Path, plugin: &str) -> PathBuf {
    mod_path.join(ROOT).join(format!("{plugin}.json"))
}

pub fn remove(mod_path: &Path, plugin: &str) {
    let _ = fs::remove_file(catalog_path(mod_path, plugin));
}

/// Every cell of the plugin counts, so the catalog lists no worldspaces.
pub fn write(mod_path: &Path, plugin: &str, object_id: u32, stings: &[(&str, u32)]) -> Result<PathBuf> {
    let path = catalog_path(mod_path, plugin);
    crate::util::named_fs::create_dir_all(path.parent().unwrap())?;
    let mut catalog = json!({ "music": format!("{object_id:06X}:{plugin}") });
    for (key, id) in stings {
        catalog[*key] = json!(format!("{id:06X}:{plugin}"));
    }
    crate::util::named_fs::write(&path, format!("{catalog:#}\n"))?;
    Ok(path)
}

fn own_id(converted: &Plugin, object_id: u32) -> Result<u32> {
    Ok(((converted.masters()?.len() as u32) << 24) | object_id)
}

/// The track ids (raw, as TNAM stores them) of the music type `object_id`; None unless it is a MUSC with tracks.
pub fn battle_tracks(converted: &Plugin, object_id: u32) -> Result<Option<Vec<u32>>> {
    let raw = own_id(converted, object_id)?;
    if converted.inspect(raw)?.is_none_or(|record| record["signature"] != "MUSC") {
        return Ok(None);
    }
    let tracks: Vec<u32> = converted
        .subrecords(raw)?
        .into_iter()
        .filter(|(sig, _)| sig == "TNAM")
        .flat_map(|(_, data)| data.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect::<Vec<_>>())
        .filter(|id| *id != 0)
        .collect();
    Ok((!tracks.is_empty()).then_some(tracks))
}

/// `\Data\Music\Combat\MUS_Combat_01.wav` -> `Music\Combat\MUS_Combat_01.xwm`: FO4 plays the `.xwm` of a track's path.
fn data_relative_audio(path: &str) -> Option<String> {
    let path = path.trim().trim_end_matches('\0').trim_start_matches(['\\', '/']).replace('/', "\\");
    let relative = path.get(..5).filter(|head| head.eq_ignore_ascii_case("data\\")).map_or(path.as_str(), |_| &path[5..]);
    match relative.rsplit_once('.') {
        _ if relative.is_empty() => None,
        Some((stem, extension)) if extension.eq_ignore_ascii_case("wav") => Some(format!("{stem}.xwm")),
        _ => Some(relative.to_string()),
    }
}

/// Data-relative audio of single tracks: the main file (ANAM) and, when set, the finale (BNAM).
pub fn track_audio(converted: &Plugin, tracks: &[u32]) -> Result<Vec<(String, Option<String>)>> {
    let mut files = Vec::new();
    for &track in tracks {
        let subs = converted.subrecords(track)?;
        let path = |sig: &str| subs.iter().find(|(name, _)| name == sig).and_then(|(_, data)| data_relative_audio(&String::from_utf8_lossy(data)));
        if let Some(main) = path("ANAM") {
            files.push((main, path("BNAM")));
        }
    }
    Ok(files)
}

pub fn own_tracks(converted: &Plugin) -> Result<Vec<u32>> {
    let own = converted.masters()?.len() as u32;
    Ok(converted.index_rows("MUST")?.into_iter().map(|row| row.4).filter(|raw| raw >> 24 == own).collect())
}

/// Skyrim tracks name their audio from the game folder (`Music\Explore\...`), which no conversion stage ships. Copies
/// each main and finale file from the first source root that has it into `data/`, except a file FO4 ships (`ships`):
/// that track plays FO4's file, which is never replaced. Returns the main files no root has.
pub fn stage_audio(
    files: &[(String, Option<String>)],
    mod_path: &Path,
    roots: &[PathBuf],
    ships: &dyn Fn(&str) -> bool,
) -> Result<Vec<String>> {
    let find = |relative: &str| roots.iter().map(|root| root.join(relative)).find(|path| source_vfs::is_file(&path));
    let mut staged = std::collections::HashSet::new();
    let mut missing = Vec::new();
    for (main, finale) in files {
        for relative in std::iter::once(main).chain(finale) {
            if ships(relative) || !staged.insert(relative.to_ascii_lowercase()) {
                continue;
            }
            match find(relative) {
                Some(source) => {
                    let destination = mod_path.join("data").join(relative);
                    crate::util::named_fs::create_dir_all(destination.parent().unwrap())?;
                    crate::util::named_fs::source::copy(&source, &destination)?;
                }
                None if relative == main => missing.push(main.clone()),
                None => {}
            }
        }
    }
    Ok(missing)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn track_paths_become_data_relative_xwm() {
        assert_eq!(data_relative_audio("\\Data\\Music\\Combat\\MUS_Combat_01.wav\0").as_deref(), Some("Music\\Combat\\MUS_Combat_01.xwm"));
        assert_eq!(data_relative_audio("Data/Music/Combat/MUS_Combat_06_Finale.WAV").as_deref(), Some("Music\\Combat\\MUS_Combat_06_Finale.xwm"));
        assert_eq!(data_relative_audio("Music\\x.xwm").as_deref(), Some("Music\\x.xwm"));
        assert_eq!(data_relative_audio("\\Data\\"), None);
    }

    #[test]
    fn catalog_names_the_music_object_id_first() {
        let dir = tempfile::tempdir().unwrap();
        let path = write(dir.path(), "FNV.esm", 0x08_957D, &[]).unwrap();
        let catalog: serde_json::Value = serde_json::from_str(&source_vfs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(catalog, json!({ "music": "08957D:FNV.esm" }));
        assert!(path.ends_with("F4SE/Plugins/FusionFramework/BattleMusic/FNV.esm.json"));
        remove(dir.path(), "FNV.esm");
        assert!(!path.exists());
        let path = write(dir.path(), "Skyrim.esm", 0x03_418E, &[("death", 0x01_3686), ("dungeonCleared", 0x10_963F)]).unwrap();
        let catalog: serde_json::Value = serde_json::from_str(&source_vfs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(catalog, json!({ "music": "03418E:Skyrim.esm", "death": "013686:Skyrim.esm", "dungeonCleared": "10963F:Skyrim.esm" }));
    }

    #[test]
    fn audio_is_copied_from_the_first_root_that_has_it_and_fo4_files_stay_fo4s() {
        let dir = tempfile::tempdir().unwrap();
        let (first, second, out) = (dir.path().join("a"), dir.path().join("b"), dir.path().join("out"));
        for (root, name) in [
            (&first, "Combat/mus_combat_01.xwm"),
            (&second, "Combat/mus_combat_01_finale.xwm"),
            (&second, "Explore/mus_explore_day_01.xwm"),
            (&second, "Reward/mus_reward_01.xwm"),
        ] {
            let path = root.join("Music").join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, name).unwrap();
        }
        let roots = [first, second];
        let track = |main: &str, finale: Option<&str>| (format!("Music\\{main}"), finale.map(|f| format!("Music\\{f}")));
        let files = [
            track("Combat\\mus_combat_01.xwm", Some("Combat\\mus_combat_01_finale.xwm")),
            track("Explore\\mus_explore_day_01.xwm", Some("Explore\\absent_finale.xwm")),
            track("Explore\\MUS_Explore_Day_01.xwm", None),
            track("Reward\\mus_reward_01.xwm", None),
            track("Town\\mus_town_day_01.xwm", None),
        ];
        let ships = |relative: &str| relative.to_ascii_lowercase().starts_with("music\\reward\\");
        let missing = stage_audio(&files, &out, &roots, &ships).unwrap();
        assert_eq!(missing, ["Music\\Town\\mus_town_day_01.xwm"]);
        for name in ["Combat/mus_combat_01.xwm", "Combat/mus_combat_01_finale.xwm", "Explore/mus_explore_day_01.xwm"] {
            assert_eq!(source_vfs::read_to_string(out.join("data/Music").join(name)).unwrap(), name);
        }
        assert!(!out.join("data/Music/Reward").exists(), "a file FO4 ships is never replaced");
    }
}
