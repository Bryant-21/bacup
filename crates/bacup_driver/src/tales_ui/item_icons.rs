use std::path::{Path, PathBuf};

use ::item_icons::Request;
use conversion_native::game::Game;
use serde_json::Value;

use crate::tales_ui::{Result, TalesUiError};

pub use ::item_icons::FO4_MASTERS;
pub use ::item_icons::assets::GameData;

/// FusionHUD's reserved catalog name for the converted FO76 items.
pub const CATALOG: &str = "F4SE/Plugins/FusionHUD/icons/fo76.json";

/// Every conversion into FO4 renders its items; FO4's own items come with FusionHUD (fo4.json).
pub fn renders_icons(source: Game, target: Game) -> bool {
    target == Game::Fo4 && source != Game::Fo4
}

/// The run's converted masters (fo3:fo4's FNV.esm, a user mod's converted base) as files, in master order.
pub fn converted_masters(target_master_paths: &[PathBuf], converted: &[String]) -> Vec<PathBuf> {
    target_master_paths
        .iter()
        .filter(|path| {
            source_vfs::is_file(&path)
                && path.file_name().is_some_and(|name| converted.iter().any(|c| c.eq_ignore_ascii_case(&name.to_string_lossy())))
        })
        .cloned()
        .collect()
}

/// FusionHUD ranks a catalog named after its plugin by that plugin's load order, so FNV.esm and FO3.esm
/// can share one Data folder; SeventySix.esm keeps its reserved name.
pub fn catalog_path(plugin: &str) -> String {
    if plugin.eq_ignore_ascii_case("SeventySix.esm") {
        CATALOG.to_owned()
    } else {
        format!("F4SE/Plugins/FusionHUD/icons/{plugin}.json")
    }
}

fn invalid(error: ::item_icons::Error) -> TalesUiError {
    TalesUiError::Invalid(error.to_string())
}

/// Copies each plugin's English string tables to `directory`; FO4 keeps its masters' tables in their BA2s.
pub fn master_strings(data: &GameData, masters: &[PathBuf], directory: &Path) -> Result<PathBuf> {
    ::item_icons::master_strings(data, masters, directory).map_err(invalid)
}

/// Every plugin is read (masters for overrides and armor addons); only `only_plugin`'s own forms are emitted.
pub fn request(
    plugins: &[(PathBuf, Option<PathBuf>)],
    data: &GameData,
    mod_root: &Path,
    only_plugin: &str,
    workers: Option<usize>,
) -> Request {
    Request {
        plugins: plugins
            .iter()
            .map(|(plugin, strings)| {
                (plugin.to_string_lossy().into_owned(), strings.as_ref().map(|s| s.to_string_lossy().into_owned()))
            })
            .collect(),
        data: GameData {
            directories: data.directories.clone(),
            archive_directories: data.archive_directories.clone(),
        },
        output: mod_root.join(catalog_path(only_plugin)),
        workers,
        report: None,
        only_plugins: Some(vec![only_plugin.to_owned()]),
    }
}

pub fn generate(
    plugins: &[(PathBuf, Option<PathBuf>)],
    data: &GameData,
    mod_root: &Path,
    only_plugin: &str,
    workers: Option<usize>,
) -> Result<Value> {
    let result = ::item_icons::generate(request(plugins, data, mod_root, only_plugin, workers)).map_err(invalid)?;
    log::info!(
        "Generated {} item icons for {} primary and {} fallback forms of {}",
        result["icons"],
        result["primary_forms"],
        result["fallback_forms"],
        result["eligible_forms"]
    );
    log::info!("[item_icon_timing] {}", mk_core::py_json::dumps(&result["timings"], &mk_core::py_json::DEFAULT_SORTED));
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn master_strings_copies_only_existing_loose_tables() {
        let dir = tempfile::tempdir().unwrap();
        let strings = dir.path().join("data/strings");
        std::fs::create_dir_all(&strings).unwrap();
        std::fs::write(strings.join("Mod_en.strings"), b"s").unwrap();
        std::fs::write(strings.join("Mod_fr.strings"), b"x").unwrap();
        let data = GameData { directories: vec![dir.path().join("data").to_string_lossy().into()], archive_directories: vec![] };
        let out = dir.path().join("out");
        master_strings(&data, &[PathBuf::from("X/Mod.esm")], &out).unwrap();
        let names: Vec<_> = std::fs::read_dir(&out).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(names, vec![std::ffi::OsString::from("Mod_en.strings")]);
    }

    #[test]
    fn request_reads_every_plugin_but_emits_only_the_converted_one() {
        let data = GameData { directories: vec!["a".into()], archive_directories: vec!["b".into()] };
        let plugins = [(PathBuf::from("p.esm"), Some(PathBuf::from("s"))), (PathBuf::from("q.esm"), None)];
        let r = request(&plugins, &data, Path::new("m"), "SeventySix.esm", Some(8));
        assert_eq!(r.plugins, vec![("p.esm".to_string(), Some("s".to_string())), ("q.esm".to_string(), None)]);
        assert_eq!((r.workers, r.report.is_none(), r.data.archive_directories), (Some(8), true, vec!["b".to_string()]));
        assert_eq!(r.output, Path::new("m").join("F4SE/Plugins/FusionHUD/icons/fo76.json"));
        assert_eq!(r.only_plugins, Some(vec!["SeventySix.esm".to_string()]));
        let fo3 = request(&plugins, &data, Path::new("m"), "FO3.esm", None);
        assert_eq!(fo3.output, Path::new("m").join("F4SE/Plugins/FusionHUD/icons/FO3.esm.json"));
    }

    #[test]
    fn converted_masters_are_the_listed_converted_plugin_files() {
        let dir = tempfile::tempdir().unwrap();
        let fnv = dir.path().join("FNV/FNV.esm");
        std::fs::create_dir_all(fnv.parent().unwrap()).unwrap();
        std::fs::write(&fnv, b"").unwrap();
        let fo4 = dir.path().join("Fallout4.esm");
        std::fs::write(&fo4, b"").unwrap();
        let paths = [dir.path().to_path_buf(), fo4, fnv.clone(), dir.path().join("Missing.esm")];
        let names = ["fnv.esm".to_string(), "Missing.esm".to_string()];
        assert_eq!(converted_masters(&paths, &names), [fnv]);
    }

    #[test]
    fn every_pair_into_fo4_renders_icons_under_its_own_catalog() {
        for source in [Game::Fo76, Game::Fnv, Game::Fo3, Game::SkyrimSe, Game::Starfield, Game::Oblivion] {
            assert!(renders_icons(source, Game::Fo4), "{source:?}");
        }
        assert!(!renders_icons(Game::Fo4, Game::Fo4));
        assert!(!renders_icons(Game::Fo4, Game::Starfield));
        let names: Vec<_> = ["SeventySix.esm", "FNV.esm", "FO3.esm", "Skyrim.esm", "Starfield.esm", "Oblivion.esm", "MyMod.esp"]
            .map(catalog_path)
            .into();
        assert_eq!(names[0], CATALOG);
        assert_eq!(names[1], "F4SE/Plugins/FusionHUD/icons/FNV.esm.json");
        // A "convert your own" run (a FO76 one too) names its catalog after its own plugin.
        assert_eq!(names[6], "F4SE/Plugins/FusionHUD/icons/MyMod.esp.json");
        assert_eq!(names.iter().collect::<std::collections::BTreeSet<_>>().len(), names.len());
    }
}
