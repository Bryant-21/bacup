//! FO76 main-menu and loading-screen presentation, plus the manifest the Tales plugin reads.

pub mod art;
pub mod deploy;
pub mod menu_videos;

use std::collections::BTreeSet;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use indexmap::IndexMap;
use regex::Regex;
use serde_json::{Map, Value, json};
use swf_native::tag_edit::{remap_menu_fonts, verify_script_only};

use self::art::{insert_script, layout_script, loading_logo, main_art, source_layout};
use self::deploy::{sort_key, write_always_loose};
use crate::catalogs::source::{file_name, sha256_bytes, sha256_file};
use crate::model::translations::{merge_ui_translations, read_table};
use crate::tales_ui::common::{Newline, resource_text, write_manifest};
use crate::tales_ui::hud_source::{invalid as bad, swf, transform};
use crate::tales_ui::{Result, TalesUiError};

pub const OUTPUT: &str = "Interface/B21/TalesFromAppalachia/MenuPresentation";
pub const LOOSE_MEDIA: &str = "F4SE/Plugins/B21_TalesFromAppalachia/menu-media";
pub const MENUS: &[&str] = &["seventysixmenu.swf", "menulistcomponent.swf", "loadingmenu.swf"];
pub const VIDEOS: [&str; 2] = ["MainMenuLoop.bk2", "Intro.bk2"];
/// Title art is drawn at most ~0.93x its authored size on the 1080p stage; 1.25x keeps ~100-frame sheets near
/// 20 MB of VRAM where 2x would cost ~50 MB each.
const TITLE_ART_SCALE: f32 = 1.25;

static MUSIC_SETTING: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?im)^\s*sMainMenuMusic\s*=\s*(.+?)\s*$").unwrap());

fn posix(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn stem(name: &str) -> &str {
    match name.rsplit_once('.') {
        Some((stem, _)) if !stem.is_empty() => stem,
        _ => name,
    }
}

/// `Data/Music/...` from `sMainMenuMusic`, as the components after `Data`.
fn read_music_path(ini: &Path) -> Result<Vec<String>> {
    let bytes = crate::util::named_fs::source::read(ini)?;
    let text = std::str::from_utf8(bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes))
        .map_err(|error| TalesUiError::Invalid(error.to_string()))?;
    let Some(found) = MUSIC_SETTING.captures(text) else {
        return bad("FO76 source does not declare sMainMenuMusic");
    };
    let value = found[1].replace('\\', "/");
    let parts: Vec<&str> = value.split('/').filter(|part| !part.is_empty() && *part != ".").collect();
    if !value.to_lowercase().starts_with("data/music/") || parts.contains(&"..") {
        return bad("FO76 main-menu music path escapes Data/Music");
    }
    Ok(parts[1..].iter().map(|part| part.to_string()).collect())
}

fn checked_file(path: &Path, header: &[u8]) -> Result<()> {
    let mut data = Vec::new();
    crate::util::named_fs::source::open(path)?.take(32).read_to_end(&mut data)?;
    let invalid = data.len() < 32 || !data.starts_with(header) || (header == b"RIFF" && &data[8..12] != b"XWMA");
    if invalid { bad(format!("Invalid FO76 media: {}", path.display())) } else { Ok(()) }
}

/// Players delete FO76 videos and music to save space; each missing file only drops itself.
fn present_media(path: &Path, header: &[u8], missing: &mut Vec<String>) -> Result<bool> {
    if !source_vfs::is_file(&path) {
        missing.push(posix(path));
        return Ok(false);
    }
    checked_file(path, header)?;
    Ok(true)
}

pub fn host_file(target_interface: &Path, name: &str, target_data_dir: Option<&Path>) -> PathBuf {
    let loose = target_data_dir.map(|dir| dir.join("Interface").join(name));
    loose.filter(|path| source_vfs::is_file(&path)).unwrap_or_else(|| target_interface.join(name))
}

pub fn main_host_family(movie: &[u8]) -> Result<&'static str> {
    let outline: Value = serde_json::from_str(&swf(swf_native::abc_class_outline(movie, "MainMenu"))?)
        .map_err(|error| TalesUiError::Invalid(error.to_string()))?;
    let has = |name: &str| {
        outline["instance_traits"].as_array().into_iter().flatten().any(|t| t["name"].as_str() == Some(name))
    };
    Ok(if has("INSTALLED_CONTENT_INDEX") {
        "AE"
    } else if has("PS5TRANSFERSAVE_INDEX") {
        "NG"
    } else {
        "OG"
    })
}

fn unbacked_check(movie: &[u8], what: &str) -> Result<()> {
    if swf(swf_native::unbacked_symbol_classes(movie))?.is_empty() {
        Ok(())
    } else {
        bad(format!("Unbacked converted {what} classes"))
    }
}

pub fn build_loading_host(source_interface: &Path) -> Result<(Vec<u8>, Value)> {
    let source = crate::util::named_fs::source::read(source_interface.join("loadingmenu.swf"))?;
    let (source, numeral) = loading_logo(&source, &resource_text("menu_presentation/Vault4.svg")?)?;
    let mut layout = Map::new();
    for (name, item) in source_layout(&source, "LoadingMenu")? {
        layout.insert(name, json!(transform(&item)?));
    }
    layout.insert("source".into(), json!("loadingmenu.swf"));
    layout.insert("vault_number_shape".into(), json!(numeral));
    let layout = Value::Object(layout);
    let bridge = [("LoadingMenu".to_string(), resource_text("menu_presentation/LoadingMenu.as")?)].into();
    let converted = swf(swf_native::replace_as3_classes(&source, &bridge, &[]))?;
    let movie = swf(verify_script_only(&source, &converted))?;
    let movie = insert_script(&movie, &[layout_script(&json!({}), &layout)])?;
    let movie = swf(swf_native::rename_as3_classes(&movie, "B21_Loading", &["scaleform.gfx".to_string()]))?;
    let movie = swf(remap_menu_fonts(&movie))?;
    unbacked_check(&movie, "FO76 loading")?;
    Ok((movie, layout))
}

pub fn build_hosts(
    source_interface: &Path,
    target_interface: &Path,
    target_data_dir: Option<&Path>,
    extra_hosts: &[PathBuf],
) -> Result<(IndexMap<String, Vec<u8>>, Value)> {
    let mut hosts: IndexMap<String, Vec<u8>> = IndexMap::new();
    // Other installs sharing this converted mod (e.g. a downgraded OG beside AE) need a host of their
    // own family; the target install's movies come last so they define its family.
    let installed = [target_interface.join("mainmenu.swf"), host_file(target_interface, "mainmenu.swf", target_data_dir)];
    for path in extra_hosts.iter().chain(&installed) {
        let movie = crate::util::named_fs::source::read(path)?;
        hosts.insert(format!("MainMenu_{}", main_host_family(&movie)?), movie);
    }
    let (loading, loading_layout) = build_loading_host(source_interface)?;
    let mut outputs = IndexMap::from([("Interface/B21_TFALoadingMenu.swf".to_string(), loading)]);
    let mut main_layout = json!({});
    for (host_name, original) in &hosts {
        let (movie, layout) = main_art(
            &crate::util::named_fs::source::read(source_interface.join("seventysixmenu.swf"))?,
            &crate::util::named_fs::source::read(source_interface.join("menulistcomponent.swf"))?,
            original,
        )?;
        main_layout = layout;
        let scripts = [layout_script(&main_layout, &loading_layout), resource_text("menu_presentation/B21_MainRows.as")?];
        let movie = insert_script(&movie, &scripts)?;
        let family = host_name.strip_prefix("MainMenu_").unwrap_or(host_name);
        let bridge = resource_text("menu_presentation/MainMenu.as")?.replace("__B21_HOST_FAMILY__", family);
        let mut movie = swf(swf_native::augment_as3_classes(&movie, &[("MainMenu".to_string(), bridge)].into(), &[]))?;
        for (method, pattern, replacement) in [
            (
                "InitList",
                json!([["callpropvoid", "InvalidateData", 0]]),
                json!([["keep", 0], ["getlocal", 0], ["callpropvoid", "B21InstallPhotoEntry", 0]]),
            ),
            (
                "onListItemPress",
                json!([["callpropvoid", "onMainListItemPress", 0]]),
                json!([["callpropvoid", "B21MainPress", 0]]),
            ),
            (
                "RequestOptions",
                json!([["callpropvoid", "RequestDisplayOptions", 1]]),
                json!([["keep", 0], ["getlocal", 0], ["getlocal", 2], ["callpropvoid", "B21AppendDisplayOptions", 1]]),
            ),
            (
                "ResetSettingsToDefaults",
                json!([["callpropvoid", "onPipboyColorUpdate", 0]]),
                json!([["keep", 0], ["getlocal", 0], ["callpropvoid", "B21ResetFeatureSettings", 0]]),
            ),
        ] {
            movie = swf(swf_native::patch_as3_method(
                &movie,
                "MainMenu",
                method,
                &pattern.to_string(),
                &replacement.to_string(),
                1,
            ))?;
        }
        unbacked_check(&movie, "MainMenu")?;
        outputs.insert(format!("Interface/B21_TFA{host_name}.swf"), movie);
    }
    let target_hosts: Map<String, Value> =
        hosts.iter().map(|(name, movie)| (name.clone(), json!(sha256_bytes(movie)))).collect();
    Ok((outputs, json!({"main": main_layout, "loading": loading_layout, "target_hosts": target_hosts})))
}

/// Case-insensitive glob of the files directly in `dir`; `matches` sees the lowercase name.
fn glob_files(dir: &Path, matches: impl Fn(&str) -> bool) -> Vec<PathBuf> {
    let Ok(read) = source_vfs::read_dir(dir) else { return Vec::new() };
    read.into_iter()
        .filter(|path| source_vfs::is_file(path) && matches(&path.file_name().unwrap_or_default().to_string_lossy().to_lowercase()))
        .collect()
}

pub fn convert(
    source_root: &Path,
    source_game: &str,
    output_data: &Path,
    target_root: Option<&Path>,
    target_data: Option<&Path>,
    menu_video: Option<&Path>,
) -> Result<Value> {
    let source_game = Path::new(source_game);
    let source_interface = source_root.join("interface");
    let mut closure = IndexMap::new();
    for name in MENUS {
        closure.insert(*name, crate::util::named_fs::source::read(source_interface.join(name))?);
    }
    for (name, class_name) in [
        ("seventysixmenu.swf", "SeventySixMenu"),
        ("menulistcomponent.swf", "MainMenuEntry"),
        ("loadingmenu.swf", "LoadingMenu"),
    ] {
        if !swf(swf_native::abc_class_names(&closure[name]))?.iter().any(|found| found == class_name) {
            return bad(format!("FO76 {name} document class is missing"));
        }
    }

    let music = read_music_path(&source_game.join("Fallout76.ini"))?;
    let mut source_music = source_root.to_path_buf();
    source_music.extend(music.iter().map(|part| part.to_lowercase()));
    if !source_vfs::is_file(&source_music) {
        source_music = music.iter().fold(source_game.join("Data"), |path, part| path.join(part));
    }
    let mut music_sources = vec![source_music];
    for path in glob_files(&source_root.join("music/special"), |name| name.ends_with(".xwm")) {
        if stem(&file_name(&path)).to_lowercase().contains("main") {
            music_sources.push(path);
        }
    }
    let mut seen = BTreeSet::new();
    music_sources.retain(|path| seen.insert(posix(path).to_lowercase()));
    music_sources.sort_by_key(|path| file_name(path).to_lowercase());

    let mut media: IndexMap<String, PathBuf> = IndexMap::new();
    let mut missing_media = Vec::new();
    let mut tracks = Vec::new();
    for track in &music_sources {
        let target = format!("{LOOSE_MEDIA}/Music/{}", file_name(track));
        if !present_media(track, b"RIFF", &mut missing_media)? {
            continue;
        }
        media.insert(target.clone(), track.clone());
        tracks.push((stem(&file_name(track)).to_lowercase(), target));
    }
    for video in VIDEOS {
        let target = format!("{LOOSE_MEDIA}/Video/{video}");
        // A main-menu video the player picked (an older season's, downloaded by BACUP) replaces the installed one.
        if let Some(chosen) = menu_video.filter(|_| video == VIDEOS[0]) {
            if !source_vfs::is_file(chosen) {
                return bad(format!("Chosen FO76 main-menu video is missing: {}", chosen.display()));
            }
            checked_file(chosen, b"KB2")?;
            media.insert(target, chosen.to_path_buf());
            continue;
        }
        let source_video = source_game.join("Data").join("Video").join(video);
        if present_media(&source_video, b"KB2", &mut missing_media)? {
            media.insert(target, source_video);
        }
    }
    // FO76 videos are KB2j, which FO4's older Bink runtime cannot decode; Tales plays them with this one.
    let bink = source_game.join("bink2w64.dll");
    if present_media(&bink, b"MZ", &mut missing_media)? {
        media.insert(format!("{LOOSE_MEDIA}/Video/bink2w64_fo76.dll"), bink);
    }

    // The title menu draws before plugin archives load, so its art stays loose beside the menu media.
    let (title_art, title_art_skipped) = match art::title_art(&closure["menulistcomponent.swf"], TITLE_ART_SCALE) {
        Ok(found) => found,
        Err(error) => (Vec::new(), vec![error.to_string()]),
    };
    let title_art: Vec<(String, art::TitleArt)> =
        title_art.into_iter().map(|art| (format!("{LOOSE_MEDIA}/TitleArt/{}.png", art.label), art)).collect();
    let (outputs, layout) = match target_root {
        Some(root) => build_hosts(&source_interface, &root.join("interface"), target_data, &[])?,
        None => (IndexMap::new(), json!({})),
    };
    let pairs: Vec<Value> = tracks
        .iter()
        .map(|(id, path)| {
            json!({
                "id": id,
                "loop": format!("{LOOSE_MEDIA}/Video/MainMenuLoop.bk2"),
                "music": path,
                "source_music": format!("Data/Music/Special/{}", path.rsplit('/').next().unwrap_or_default()),
            })
        })
        .collect();
    let menus: Map<String, Value> =
        outputs.keys().map(|path| (stem(path.rsplit('/').next().unwrap_or_default()).to_string(), json!(path))).collect();
    let mut loading_backgrounds: Vec<String> =
        glob_files(&source_root.join("textures/interface/loadingmenubackgrounds"), |name| {
            name.starts_with("ls_") && name.ends_with(".dds") && name.len() >= 7
        })
        .iter()
        .map(|path| format!("Textures/interface/loadingmenubackgrounds/{}", file_name(path).to_lowercase()))
        .collect();
    loading_backgrounds.sort();
    let mut sorted_outputs: Vec<(&String, &Vec<u8>)> = outputs.iter().collect();
    sorted_outputs.sort_by_key(|(path, _)| sort_key(path));
    let mut sorted_media: Vec<(&String, &PathBuf)> = media.iter().collect();
    sorted_media.sort_by_key(|(path, _)| sort_key(path));
    let mut files: Vec<Value> = sorted_outputs
        .iter()
        .map(|(path, data)| json!({"path": format!("data/{path}"), "sha256": sha256_bytes(data)}))
        .collect();
    for (path, source) in &sorted_media {
        files.push(json!({"path": path, "sha256": sha256_file(source)?}));
    }
    for (path, art) in &title_art {
        files.push(json!({"path": path, "sha256": sha256_bytes(&art.png)}));
    }
    let title_art_catalog: Vec<Value> = title_art
        .iter()
        .map(|(path, art)| {
            json!({
                "label": art.label,
                "path": path,
                "selected": art.selected,
                "frames": art.frames,
                "columns": art.columns,
                "fps": art.fps,
                "loop": art.looping,
            })
        })
        .collect();
    let manifest = json!({
        "schema_version": 1,
        "host_version": 2,
        "menus": menus,
        "source_layout": layout,
        "sources": closure.iter().map(|(name, data)| (name.to_string(), json!(sha256_bytes(data)))).collect::<Map<_, _>>(),
        "media_pairs": pairs,
        "missing_media": missing_media,
        // Appalachia art only: expedition (expd_) and Nuclear Winter (nw_) screens are left out.
        "loading_backgrounds": loading_backgrounds,
        // Boxes are [x, y, width, height] in 1920x1080 stage pixels from the large row's label left and banner top.
        // Each png is a sheet of `frames` equal cells, row-major in `columns` columns, played at `fps`.
        "title_art": title_art_catalog,
        "title_art_skipped": title_art_skipped,
        "files": files,
    });
    let translations: Vec<String> = read_table(&source_interface.join("translate_en.txt"))?
        .into_iter()
        .filter(|line| {
            let key = line.split('\t').next().unwrap_or_default();
            ["$MainMenu", "$Loading", "$LOADING", "$VDSG"].iter().any(|prefix| key.starts_with(prefix))
        })
        .collect();

    remove_stale_hosts(output_data, &outputs)?;
    for (path, data) in &outputs {
        let target = output_data.join(path);
        crate::util::named_fs::create_dir_all(target.parent().unwrap_or(output_data))?;
        crate::util::named_fs::write(target, data)?;
    }
    let mod_dir = output_data.parent().unwrap_or(output_data);
    for (path, source) in &media {
        let target = mod_dir.join(path);
        crate::util::named_fs::create_dir_all(target.parent().unwrap_or(mod_dir))?;
        crate::util::named_fs::source::copy(source, target)?;
    }
    for (path, art) in &title_art {
        let target = mod_dir.join(path);
        crate::util::named_fs::create_dir_all(target.parent().unwrap_or(mod_dir))?;
        crate::util::named_fs::write(target, &art.png)?;
    }
    write_manifest(&output_data.join(OUTPUT).join("conversion.json"), &manifest, Newline::Crlf)?;
    let loose_manifest = mod_dir.join(LOOSE_MEDIA).with_file_name("menu-presentation.json");
    write_manifest(&loose_manifest, &manifest, Newline::Crlf)?;
    merge_ui_translations(output_data, &translations)?;
    write_always_loose(mod_dir)?;
    Ok(manifest)
}

fn remove_stale_hosts(output_data: &Path, outputs: &IndexMap<String, Vec<u8>>) -> Result<()> {
    let previous = output_data.join(OUTPUT).join("conversion.json");
    if !source_vfs::is_file(&previous) {
        return Ok(());
    }
    let previous: Value = serde_json::from_slice(&crate::util::named_fs::source::read(&previous)?)
        .map_err(|error| TalesUiError::Invalid(error.to_string()))?;
    let current: BTreeSet<Vec<String>> = outputs.keys().map(|path| sort_key(path)).collect();
    let output_root = output_data.join(OUTPUT).canonicalize().ok();
    let main_host = output_data.join("Interface/B21_TFAMainMenu.swf").canonicalize().ok();
    for entry in previous.get("files").and_then(Value::as_array).into_iter().flatten() {
        let Some(path) = entry.get("path").and_then(Value::as_str) else { return bad("KeyError: 'path'") };
        let mut parts: Vec<&str> = path.split(['/', '\\']).filter(|part| !part.is_empty()).collect();
        if parts.first() == Some(&"data") {
            parts.remove(0);
        }
        let relative = parts.join("/");
        if current.contains(&sort_key(&relative)) || !relative.to_lowercase().ends_with(".swf") {
            continue;
        }
        let Ok(target) = output_data.join(&relative).canonicalize() else { continue };
        if output_root.as_ref().is_some_and(|root| target.starts_with(root)) || main_host.as_ref() == Some(&target) {
            crate::util::named_fs::remove_file(target)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use swf_native::container::{Signature, assemble, write_tag_header};

    fn movie(class: &str) -> Vec<u8> {
        let abc = swf_native::compile_as3_do_abc(&[format!("package {{ public class {class} {{}} }}")]).unwrap();
        let mut body = vec![0x00, 0x00, 0x1E, 0x01, 0x00];
        for (code, payload) in [(82, abc), (0, Vec::new())] {
            body.extend(write_tag_header(code, payload.len(), false));
            body.extend(payload);
        }
        assemble(Signature::Uncompressed, 17, &body).unwrap()
    }

    fn write(path: &Path, bytes: &[u8]) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }

    fn source(root: &Path) -> (PathBuf, PathBuf) {
        let (extracted, installed) = (root.join("extracted"), root.join("installed"));
        for (name, class) in [
            ("seventysixmenu.swf", "SeventySixMenu"),
            ("menulistcomponent.swf", "MainMenuEntry"),
            ("loadingmenu.swf", "LoadingMenu"),
        ] {
            write(&extracted.join("interface").join(name), &movie(class));
        }
        write(
            &installed.join("Fallout76.ini"),
            b"[General]\nsMainMenuMusic = Data/Music/Special/MUS_Special_MainMenu_Takeovers.xwm\n",
        );
        write(
            &extracted.join("interface/translate_en.txt"),
            b"$MainMenuPhotoGallery\tPHOTO GALLERY\n$Loading\tLoading\n$LOADING\tLOADING\n$Unrelated\tNo\n",
        );
        write(
            &extracted.join("music/special/mus_special_mainmenu_takeovers.xwm"),
            &[b"RIFF".as_slice(), &[0; 4], b"XWMA", &[0; 24]].concat(),
        );
        for video in VIDEOS {
            write(&installed.join("Data/Video").join(video), &[b"KB2j".as_slice(), &[0; 32]].concat());
        }
        write(&installed.join("bink2w64.dll"), &[b"MZ".as_slice(), &[0; 62]].concat());
        for name in ["LS_Field.dds", "nw_morgantown.dds"] {
            write(&extracted.join("textures/interface/loadingmenubackgrounds").join(name), b"DDS ");
        }
        (extracted, installed)
    }

    #[test]
    fn converts_only_source_owned_menu_and_media_closure() {
        let dir = tempfile::tempdir().unwrap();
        let (extracted, installed) = source(dir.path());
        let output = dir.path().join("output/data");
        let result = convert(&extracted, installed.to_str().unwrap(), &output, None, None, None).unwrap();

        assert_eq!(result["media_pairs"].as_array().unwrap().len(), 1);
        let pair = &result["media_pairs"][0];
        assert!(pair["music"].as_str().unwrap().to_lowercase().ends_with("mus_special_mainmenu_takeovers.xwm"));
        assert_eq!(result["files"].as_array().unwrap().len(), 4);
        // A source without FO76's title rows converts without art; Tales then keeps its placeholder.
        assert_eq!(result["title_art"], json!([]));
        assert!(result["title_art_skipped"][0].as_str().unwrap().contains("main menu large row"));
        assert_eq!(result["loading_backgrounds"], json!(["Textures/interface/loadingmenubackgrounds/ls_field.dds"]));
        let mod_dir = output.parent().unwrap();
        assert!(source_vfs::read(mod_dir.join(LOOSE_MEDIA).join("Video/Intro.bk2")).unwrap().starts_with(b"KB2"));
        assert!(source_vfs::read(mod_dir.join(pair["loop"].as_str().unwrap())).unwrap().starts_with(b"KB2"));
        assert!(source_vfs::read(mod_dir.join(LOOSE_MEDIA).join("Video/bink2w64_fo76.dll")).unwrap().starts_with(b"MZ"));
        assert!(mod_dir.join("F4SE/Plugins/B21_TalesFromAppalachia/menu-presentation.json").is_file());
        let keys: Vec<&String> = result["sources"].as_object().unwrap().keys().collect();
        assert_eq!(keys, MENUS);
        assert!(walkdir::WalkDir::new(&output).into_iter().flatten().all(|e| e.path().extension().is_none_or(|x| x != "swf")));
        let table = read_table(&mod_dir.join("F4SE/Plugins/B21_TalesFromAppalachia_en.txt")).unwrap();
        assert!(table.contains(&"$MainMenuPhotoGallery\tPHOTO GALLERY".to_string()));
        // loadingmenu.swf authors its LoadingArea_tf as the upper-case key, and FO4's lookup is case-sensitive.
        assert!(table.contains(&"$LOADING\tLOADING".to_string()));
        assert!(!table.iter().any(|line| line.starts_with("$Unrelated")));
    }

    #[test]
    fn deleted_intro_video_skips_only_that_file() {
        let dir = tempfile::tempdir().unwrap();
        let (extracted, installed) = source(dir.path());
        std::fs::remove_file(installed.join("Data/Video/Intro.bk2")).unwrap();
        let output = dir.path().join("output/data");
        let result = convert(&extracted, installed.to_str().unwrap(), &output, None, None, None).unwrap();

        assert_eq!(result["missing_media"], json!([posix(&installed.join("Data/Video/Intro.bk2"))]));
        let mod_dir = output.parent().unwrap();
        assert!(!mod_dir.join(LOOSE_MEDIA).join("Video/Intro.bk2").exists());
        assert!(mod_dir.join(LOOSE_MEDIA).join("Video/MainMenuLoop.bk2").is_file());
        assert_eq!(result["media_pairs"].as_array().unwrap().len(), 1);
        assert_eq!(result["files"].as_array().unwrap().len(), 3);
    }

    #[test]
    fn chosen_menu_video_replaces_the_installed_loop() {
        let dir = tempfile::tempdir().unwrap();
        let (extracted, installed) = source(dir.path());
        let chosen = dir.path().join("cache/4920367627857187076/MainMenuLoop.bk2");
        write(&chosen, &[b"KB2j".as_slice(), b"older season", &[0; 32]].concat());
        let output = dir.path().join("output/data");
        let result = convert(&extracted, installed.to_str().unwrap(), &output, None, None, Some(&chosen)).unwrap();

        let mod_dir = output.parent().unwrap();
        let loop_video = source_vfs::read(mod_dir.join(LOOSE_MEDIA).join("Video/MainMenuLoop.bk2")).unwrap();
        assert_eq!(loop_video, source_vfs::read(&chosen).unwrap());
        assert!(source_vfs::read(mod_dir.join(LOOSE_MEDIA).join("Video/Intro.bk2")).unwrap().starts_with(b"KB2j "));
        let loop_entry = result["files"].as_array().unwrap().iter().find(|f| f["path"].as_str().unwrap().ends_with("MainMenuLoop.bk2"));
        assert_eq!(loop_entry.unwrap()["sha256"], json!(sha256_file(&chosen).unwrap()));

        // Even with the installed loop deleted, the chosen one ships.
        std::fs::remove_file(installed.join("Data/Video/MainMenuLoop.bk2")).unwrap();
        let result = convert(&extracted, installed.to_str().unwrap(), &output, None, None, Some(&chosen)).unwrap();
        assert_eq!(result["missing_media"], json!([]));
    }

    #[test]
    fn missing_or_invalid_chosen_menu_video_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let (extracted, installed) = source(dir.path());
        let output = dir.path().join("output/data");
        let chosen = dir.path().join("cache/gone/MainMenuLoop.bk2");
        let error = convert(&extracted, installed.to_str().unwrap(), &output, None, None, Some(&chosen)).unwrap_err();
        assert!(error.to_string().contains("Chosen FO76 main-menu video is missing"), "{error}");
        write(&chosen, &[0; 64]);
        let error = convert(&extracted, installed.to_str().unwrap(), &output, None, None, Some(&chosen)).unwrap_err();
        assert!(error.to_string().starts_with("Invalid FO76 media"), "{error}");
    }

    #[test]
    fn music_setting_must_stay_inside_data_music() {
        let dir = tempfile::tempdir().unwrap();
        let ini = dir.path().join("Fallout76.ini");
        std::fs::write(&ini, "\u{feff}[General]\r\nsMainMenuMusic = Data\\Music\\Special\\x.xwm \r\n").unwrap();
        assert_eq!(read_music_path(&ini).unwrap(), ["Music", "Special", "x.xwm"]);
        std::fs::write(&ini, "sMainMenuMusic = Data/Music/../../x.xwm\n").unwrap();
        assert!(read_music_path(&ini).unwrap_err().to_string().contains("escapes"));
        std::fs::write(&ini, "[General]\n").unwrap();
        assert!(read_music_path(&ini).unwrap_err().to_string().contains("does not declare"));
    }

    #[test]
    fn media_headers_are_checked() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.xwm");
        std::fs::write(&path, [b"RIFF".as_slice(), &[0; 4], b"WAVE", &[0; 24]].concat()).unwrap();
        assert!(checked_file(&path, b"RIFF").unwrap_err().to_string().starts_with("Invalid FO76 media"));
        std::fs::write(&path, b"MZ").unwrap();
        assert!(checked_file(&path, b"MZ").is_err());
    }
}
