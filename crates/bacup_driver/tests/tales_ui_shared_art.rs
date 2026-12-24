//! Shared Tales UI artwork helpers against recorded goldens (`$MK_PARITY_DIR/b5/cases/shared_art`).
//! SWFs compare after decompression because the zlib container bytes differ between zlib 1.3.1 and zlib-ng.

mod tales_ui_replay_common;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use bacup_driver::tales_ui::shared_art;
use serde_json::Value;
use swf_native::tag_edit::uncompressed;

const SOURCE_PLUGIN: &str = r"C:\Games\Fallout76\Data\SeventySix.esm";

fn fo76_interface() -> PathBuf {
    PathBuf::from(std::env::var_os("FO76_EXTRACTED_DIR").unwrap_or_default()).join("interface")
}

fn fo4_interface() -> PathBuf {
    PathBuf::from(std::env::var_os("FO4_EXTRACTED_DIR").unwrap_or_default()).join("interface")
}

fn cases() -> Option<PathBuf> {
    if std::env::var_os("FO76_EXTRACTED_DIR").is_none() || std::env::var_os("FO4_EXTRACTED_DIR").is_none() {
        eprintln!("skipped tales_ui_shared_art: FO76_EXTRACTED_DIR or FO4_EXTRACTED_DIR is not set");
        return None;
    }
    tales_ui_replay_common::parity_root().map(|root| root.join("cases").join("shared_art"))
}

fn json(path: PathBuf) -> Value {
    serde_json::from_slice(&fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))).unwrap()
}

fn assert_swf_equal(actual: &[u8], golden: &Path) {
    let expected = fs::read(golden).unwrap_or_else(|e| panic!("{}: {e}", golden.display()));
    let actual = uncompressed(actual).unwrap();
    if actual != expected && std::env::var_os("MK_BLESS").is_some() {
        let backup = PathBuf::from(std::env::var_os("MK_BLESS_BACKUP").expect("MK_BLESS_BACKUP"));
        fs::create_dir_all(&backup).unwrap();
        fs::write(backup.join(golden.file_name().unwrap()), &expected).unwrap();
        fs::write(golden, &actual).unwrap();
        eprintln!("b5 bless: rewrote {}", golden.display());
        return;
    }
    assert!(actual == expected, "{}: decompressed SWF differs ({} vs {} bytes)", golden.display(), actual.len(), expected.len());
}

fn string_map(value: &Value) -> BTreeMap<String, String> {
    value.as_object().unwrap().iter().map(|(k, v)| (k.clone(), v.as_str().unwrap().to_string())).collect()
}

#[test]
fn bonus_icons_match_the_baseline() {
    let Some(cases) = cases() else { return };
    let fonts = fs::read(fo76_interface().join("fonts_en.swf")).unwrap();
    let glyphs = [("a", "A"), ("b", "B"), ("c", "1"), ("bad", "ab"), ("zz", "\u{e9}")];
    let actual = shared_art::bonus_icons(&fonts, &glyphs).unwrap();
    assert_eq!(actual, json(cases.join("bonus_icons.json")));
}

#[test]
fn icon_library_matches_the_baseline() {
    let Some(cases) = cases() else { return };
    assert_swf_equal(&shared_art::icon_library().unwrap(), &cases.join("icon_library.swf"));
}

#[test]
fn stock_inventory_menus_patch_like_the_baseline() {
    let Some(cases) = cases() else { return };
    for name in ["bartermenu", "containermenu", "pipboymenu", "pipboy_invpage"] {
        let stock = fs::read(fo4_interface().join(format!("{name}.swf"))).unwrap();
        let patched = shared_art::patch_inventory_list(&stock, None).unwrap();
        assert_swf_equal(&patched, &cases.join(format!("patched_{name}.swf")));
        assert!(shared_art::patch_inventory_list(&patched, None).is_err(), "{name}: second patch must be refused");
    }
}

// Inventory lists UI: presses route through B21DispatchPress; quest rows paint fills.
#[test]
fn stock_inventory_menus_route_presses_and_paint_quest_items() {
    if std::env::var_os("FO4_EXTRACTED_DIR").is_none() {
        eprintln!("skipped: FO4_EXTRACTED_DIR is not set");
        return;
    }
    let code = |movie: &[u8], class: &str, method: &str| -> String {
        let rows: Value = serde_json::from_str(&swf_native::abc_disassemble(movie, class, Some(method)).unwrap()).unwrap();
        rows.as_array().unwrap().iter().flat_map(|row| row["code"].as_array().unwrap().iter())
            .map(|line| line.as_str().unwrap().to_string()).collect::<Vec<_>>().join("
")
    };
    let lock_source = fs::read(PathBuf::from(std::env::var_os("FO76_EXTRACTED_DIR").unwrap_or_default()).join("interface/newpipboy_invpage.swf")).ok();
    for name in ["bartermenu", "containermenu", "pipboymenu", "pipboy_invpage"] {
        let stock = fs::read(fo4_interface().join(format!("{name}.swf"))).unwrap();
        let movie = shared_art::patch_inventory_list(&stock, lock_source.as_deref()).unwrap();
        let list = "Shared.AS3.BSScrollingList";
        assert!(!code(&movie, list, "B21EnableKeyring").is_empty(), "{name}");
        assert_eq!(code(&movie, list, "onItemPress").matches("CallPropVoid B21DispatchPress (1)").count(), 2, "{name}");
        if matches!(name, "bartermenu" | "containermenu") {
            assert!(code(&movie, "ContainerMenu", "onAccept").contains("CallPropVoid B21DispatchPress (1)"), "{name}");
        }
        if name == "pipboy_invpage" {
            let paint = code(&movie, "InvListEntry", "B21PaintQuest");
            assert!(paint.contains("B21QuestItem") && paint.contains("B21IsKeyring"));
            assert!(paint.contains("beginFill") && paint.contains("lineTo"));
            assert!(!paint.contains("lineStyle") && !paint.contains("GraphicsPath"));
            if lock_source.is_some() {
                let lock = code(&movie, "InvListEntry", "B21PaintLock");
                assert!(lock.contains("isEquipped") && lock.contains("isUnequipped") && lock.contains("B21Locked"));
                assert!(lock.contains("ColorTransform") && lock.contains("getBounds"));
                let symbols = swf_native::list_symbols(&movie).unwrap();
                assert!(symbols.iter().any(|(_, symbol)| symbol == "B21ItemLockIcon"));
                assert!(swf_native::abc_class_names(&movie).unwrap().iter().any(|class| class == "B21ItemLockIcon"));
                assert!(!swf_native::unbacked_symbol_classes(&movie).unwrap().iter().any(|class| class == "B21ItemLockIcon"));
            }
        }
    }
}

#[test]
fn art_library_matches_the_baseline() {
    let Some(cases) = cases() else { return };
    let source = fs::read(fo76_interface().join("workshopnewlibrary.swf")).unwrap();
    let (library, names) = shared_art::art_library(&source, None).unwrap();
    assert_swf_equal(&library, &cases.join("art_library.swf"));
    let expected = json(cases.join("art_library_names.json"));
    assert_eq!(names.into_iter().collect::<Vec<_>>(), expected.as_object().unwrap().iter().map(|(k, v)| (k.clone(), v.as_str().unwrap().to_string())).collect::<Vec<_>>());
}

#[test]
fn lettering_fonts_embed_like_the_baseline() {
    let Some(cases) = cases() else { return };
    let fonts = fs::read(fo76_interface().join("fonts_en.swf")).unwrap();
    for name in json(cases.join("embed_inputs.json")).as_array().unwrap() {
        let stem = name.as_str().unwrap().trim_end_matches(".swf");
        let movie = fs::read(fo76_interface().join(format!("{stem}.swf"))).unwrap();
        let embedded = shared_art::embed_lettering_fonts(&movie, &fonts).unwrap();
        assert_swf_equal(&embedded, &cases.join(format!("embed_{stem}.swf")));
    }
}

#[test]
fn favorites_icon_keywords_match_the_baseline() {
    let Some(cases) = cases() else { return };
    let keywords = shared_art::read_icon_keywords(&bacup_driver::catalogs::source::Plugin::load(Path::new(SOURCE_PLUGIN), "fo76").unwrap()).unwrap();
    assert_eq!(keywords, string_map(&json(cases.join("icon_keywords.json"))));

    let symbols: BTreeSet<String> =
        json(cases.join("resolved_symbols.json")).as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_string()).collect();
    let resolved = shared_art::resolve_icon_keywords(&keywords, &symbols);
    assert_eq!(resolved, string_map(&json(cases.join("resolved.json"))));

    let template = shared_art_resource("favorites/RadialMenu.as");
    let rendered = shared_art::render_icon_resolver(&template, &resolved).unwrap();
    let expected = fs::read_to_string(cases.join("render_icon_resolver.as")).unwrap();
    assert!(rendered == expected, "rendered resolver differs from the goldens");
}

fn shared_art_resource(path: &str) -> String {
    bacup_driver::tales_ui::common::resource_text(path).unwrap()
}
