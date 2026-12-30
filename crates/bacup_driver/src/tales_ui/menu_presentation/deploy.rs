//! `deploy_always_loose.json`: the startup hosts and menu music that must stay loose so the game can
//! load them before any plugin archive.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use crate::tales_ui::common::{Newline, write_manifest};
use crate::tales_ui::{Result, TalesUiError};

const CATALOG: &str = "F4SE/Plugins/B21_TalesFromAppalachia/menu-presentation.json";
const MUSIC: &str = "Music/B21/TalesFromAppalachia/Menu/";
const LEGACY_MUSIC: &str = "F4SE/Plugins/B21_TalesFromAppalachia/menu-media/Music/";
// shortcut: mk_build::layout::ALWAYS_LOOSE_NAME, inlined until bacup_driver depends on mk_build.
const ALWAYS_LOOSE_NAME: &str = "deploy_always_loose.json";

/// Windows `PurePath` ordering and equality: case-insensitive, component by component.
pub(super) fn sort_key(posix: &str) -> Vec<String> {
    posix.split(['/', '\\']).filter(|part| !part.is_empty() && *part != ".").map(str::to_lowercase).collect()
}

/// Data-relative target (posix) and absolute source of every file the game needs before archives load.
pub fn startup_assets(mod_dir: &Path) -> Result<Vec<(String, PathBuf)>> {
    let read_json = |path: &Path| -> Result<Value> {
        serde_json::from_slice(&crate::util::named_fs::source::read(path)?)
            .map_err(|error| TalesUiError::Invalid(format!("{}: {error}", path.display())))
    };
    let catalog = mod_dir.join(CATALOG);
    let data = if source_vfs::is_file(&catalog) { read_json(&catalog)? } else { Value::Null };
    let mut paths: BTreeMap<Vec<String>, (String, PathBuf)> = BTreeMap::new();
    let mut add = |relative: String, source: PathBuf| {
        paths.insert(sort_key(&relative), (relative, source));
    };
    let menus = data.get("menus").and_then(Value::as_object).cloned().unwrap_or_default();
    for family in ["OG", "NG", "AE"] {
        let name = format!("B21_TFAMainMenu_{family}");
        let expected = format!("Interface/{name}.swf");
        if menus.get(&name).and_then(Value::as_str) == Some(expected.as_str()) {
            add(expected.clone(), mod_dir.join("data").join(&expected));
        }
    }
    for pair in data.get("media_pairs").and_then(Value::as_array).into_iter().flatten() {
        let music = pair.get("music").and_then(Value::as_str).unwrap_or_default();
        let legacy = music.starts_with(LEGACY_MUSIC);
        if !legacy && !music.starts_with(MUSIC) {
            continue;
        }
        let filename = music.strip_prefix(if legacy { LEGACY_MUSIC } else { MUSIC }).unwrap_or_default();
        if filename.ends_with(".xwm") && !["..", ":", "\\", "/"].iter().any(|token| filename.contains(token)) {
            let source = if legacy { mod_dir.join(music) } else { mod_dir.join("data").join(music) };
            add(format!("{MUSIC}{filename}"), source);
        }
    }
    // A conversion's title music: `menu-media/<theme>/catalog.json` names it, `menu-media/<theme>/music.xwm` holds it
    // (`unified/post/menu_media.rs`), one folder per source game.
    for plugin in std::fs::read_dir(mod_dir.join("F4SE/Plugins")).into_iter().flatten() {
        for theme_dir in std::fs::read_dir(plugin?.path().join("menu-media")).into_iter().flatten() {
            let theme_dir = theme_dir?.path();
            let conversion_catalog = theme_dir.join("catalog.json");
            if !source_vfs::is_file(&conversion_catalog) {
                continue;
            }
            for theme in read_json(&conversion_catalog)?.get("themes").and_then(Value::as_array).into_iter().flatten() {
                if let Some(music) = theme.get("music").and_then(Value::as_str).filter(|music| music.starts_with("Music/B21/")) {
                    add(music.to_owned(), theme_dir.join("music.xwm"));
                }
            }
        }
    }
    // Converted videos (FNV/FO3 cinematics in `unified/post/legacy_video.rs`, London's in `regen/london.rs`): the engine
    // plays Bink from loose files only.
    // A user mod's JIP INI data (`unified/post/legacy_config.rs`): Fusion:JIP reads Data\config\ and Data\KEYWORDS\ from disk.
    // London's XDI plugin config (`regen/london.rs`): XDI reads Data\XDI\ from disk.
    let loose_dirs =
        [mod_dir.join("data/Video"), mod_dir.join("data/config"), mod_dir.join("data/KEYWORDS"), mod_dir.join("data/XDI")];
    for entry in loose_dirs.iter().flat_map(walkdir::WalkDir::new).flatten().filter(|entry| entry.file_type().is_file()) {
        if let Ok(inside) = entry.path().strip_prefix(mod_dir.join("data")) {
            add(inside.to_string_lossy().replace('\\', "/"), entry.path().to_path_buf());
        }
    }
    if paths.is_empty() {
        return Ok(Vec::new());
    }
    let root = mod_dir.canonicalize()?;
    let mut assets = Vec::new();
    for (relative, source) in paths.into_values() {
        let inside = source_vfs::is_file(&source) && source.canonicalize().is_ok_and(|resolved| resolved.starts_with(&root));
        if !inside {
            return Err(TalesUiError::NotFound(format!(
                "Converted startup asset unavailable: {}",
                relative.replace('/', "\\")
            )));
        }
        assets.push((relative, source));
    }
    Ok(assets)
}

pub fn write_always_loose(mod_dir: &Path) -> Result<usize> {
    let assets = startup_assets(mod_dir)?;
    let listing = mod_dir.join(ALWAYS_LOOSE_NAME);
    if assets.is_empty() {
        match std::fs::remove_file(&listing) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error.into()),
            _ => return Ok(0),
        }
    }
    let root = mod_dir.canonicalize()?;
    let mut files = Map::new();
    for (relative, source) in &assets {
        let inside = source.canonicalize()?;
        let inside = inside.strip_prefix(&root).map_err(|error| TalesUiError::Invalid(error.to_string()))?;
        files.insert(relative.clone(), Value::from(inside.to_string_lossy().replace('\\', "/")));
    }
    write_manifest(&listing, &serde_json::json!({ "files": files }), Newline::Crlf)?;
    Ok(files.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn write(path: &Path, bytes: &[u8]) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }

    fn catalog(mod_dir: &Path, body: Value) {
        write(&mod_dir.join(CATALOG), body.to_string().as_bytes());
    }

    #[test]
    fn startup_hosts_and_music_are_listed_current_and_legacy() {
        for legacy in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let menus = json!({
                "B21_TFAMainMenu_OG": "Interface/B21_TFAMainMenu_OG.swf",
                "B21_TFAMainMenu_AE": "Interface/B21_TFAMainMenu_AE.swf",
            });
            let music = "Music/B21/TalesFromAppalachia/Menu/fo76_main.xwm";
            let loose = "F4SE/Plugins/B21_TalesFromAppalachia/menu-media/Music/fo76_main.xwm";
            catalog(dir.path(), json!({"menus": menus, "media_pairs": [{"music": if legacy { loose } else { music }}]}));
            for relative in ["Interface/B21_TFAMainMenu_OG.swf", "Interface/B21_TFAMainMenu_AE.swf", "Interface/B21_TFALoadingMenu.swf"] {
                write(&dir.path().join("data").join(relative), b"swf");
            }
            write(&dir.path().join(if legacy { loose.to_string() } else { format!("data/{music}") }), b"xwm");

            assert_eq!(write_always_loose(dir.path()).unwrap(), 3);
            let text = source_vfs::read_to_string(dir.path().join(ALWAYS_LOOSE_NAME)).unwrap();
            assert!(text.contains("\r\n"));
            let listing: Value = serde_json::from_str(&text).unwrap();
            let files = listing["files"].as_object().unwrap();
            assert_eq!(files.keys().collect::<Vec<_>>(), [
                "Interface/B21_TFAMainMenu_AE.swf",
                "Interface/B21_TFAMainMenu_OG.swf",
                music,
            ]);
            assert_eq!(files[music], if legacy { loose.to_string() } else { format!("data/{music}") });
            assert_eq!(files["Interface/B21_TFAMainMenu_OG.swf"], "data/Interface/B21_TFAMainMenu_OG.swf");
        }
    }

    #[test]
    fn converted_legacy_videos_and_mod_config_stay_loose() {
        let dir = tempfile::tempdir().unwrap();
        let video = "Video/B21Legacy/TheFrontier/TFChapter1.bk2";
        let config = "config/TheFrontier/TFDC/TFDCBuggy.ini";
        write(&dir.path().join("data").join(video), b"bik");
        write(&dir.path().join("data").join(config), b"[0]");
        assert_eq!(
            startup_assets(dir.path()).unwrap(),
            [(config.to_string(), dir.path().join("data").join(config)), (video.to_string(), dir.path().join("data").join(video))]
        );
    }

    #[test]
    fn conversion_title_music_deploys_from_each_game_folder_of_the_companion() {
        let dir = tempfile::tempdir().unwrap();
        let media = dir.path().join("F4SE/Plugins/B21_LegendsOfTheWasteland/menu-media");
        let fnv = "Music/B21/B21_LegendsOfTheWasteland/Menu/fnv.xwm";
        let fo3 = "Music/B21/B21_LegendsOfTheWasteland/Menu/fo3.xwm";
        write(&media.join("fnv/catalog.json"), json!({"themes": [{"id": "fnv", "music": fnv}]}).to_string().as_bytes());
        write(&media.join("fnv/music.xwm"), b"xwm");
        write(&media.join("fo3/catalog.json"), json!({"themes": [{"id": "fo3", "music": fo3}]}).to_string().as_bytes());
        write(&media.join("fo3/music.xwm"), b"xwm");
        write(&media.join("art_only/catalog.json"), json!({"themes": [{"id": "art_only", "background": "x.dds"}]}).to_string().as_bytes());

        assert_eq!(
            startup_assets(dir.path()).unwrap(),
            [(fnv.to_string(), media.join("fnv/music.xwm")), (fo3.to_string(), media.join("fo3/music.xwm"))]
        );
        assert_eq!(write_always_loose(dir.path()).unwrap(), 2);
        let listed = mk_build::layout::always_loose_files(dir.path()).unwrap();
        assert_eq!(listed.iter().map(|(target, _)| target.as_path()).collect::<Vec<_>>(), [Path::new(fnv), Path::new(fo3)]);
    }

    #[test]
    fn startup_manifest_cannot_deploy_unrelated_paths() {
        let dir = tempfile::tempdir().unwrap();
        catalog(dir.path(), json!({
            "menus": {"B21_TFAMainMenu_AE": "../other.swf"},
            "media_pairs": [{"music": "Music/Special/../../other.xwm"}],
        }));
        assert!(startup_assets(dir.path()).unwrap().is_empty());
        std::fs::write(dir.path().join(ALWAYS_LOOSE_NAME), b"{}").unwrap();
        assert_eq!(write_always_loose(dir.path()).unwrap(), 0);
        assert!(!dir.path().join(ALWAYS_LOOSE_NAME).exists());
    }

    #[test]
    fn missing_startup_asset_does_not_silently_skip_deployment() {
        let dir = tempfile::tempdir().unwrap();
        catalog(dir.path(), json!({"media_pairs": [{"music": "Music/B21/TalesFromAppalachia/Menu/missing.xwm"}]}));
        let error = startup_assets(dir.path()).unwrap_err();
        assert!(error.to_string().contains("Converted startup asset unavailable"));
    }
}
