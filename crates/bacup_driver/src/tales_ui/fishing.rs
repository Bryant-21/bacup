use std::collections::BTreeMap;
use std::path::Path;

use serde_json::{Value, json};
use swf_native::tag_edit::{remap_menu_fonts, verify_script_only};

use super::common::{ClosureRules, ImportClosure, Newline, read_translate_en, resource_crlf_sha256, resource_text, write_manifest};
use super::hud_source::swf;
use super::shared_art::patch;
use super::{Result, TalesUiError};
use crate::catalogs::source::sha256_bytes;
use crate::model::translations::merge_ui_translations;

const OUTPUT: &str = "Interface/B21/TalesFromAppalachia/Fishing";
const MENU: &str = "fishingmenu.swf";
const BRIDGE: &str = "fishing/Bridge.as";
const DIAL_BRIDGE: &str = "fishing/MinigameDial.as";
const SHARED_LABELS: [&str; 6] = ["$ROTATE", "$SELECT", "$EXIT", "$INSPECT", "$CONTINUE", "$WORKSHOPTOGGLEFREECAM"];

fn translations(interface: &Path) -> Result<Vec<String>> {
    let mut lines: Vec<String> = read_translate_en(interface)?
        .into_iter()
        .filter(|line| line.starts_with("$FISHING") || SHARED_LABELS.contains(&line.split('\t').next().unwrap_or_default()))
        .collect();
    if !lines.iter().any(|line| line.starts_with("$FISHING_CAST\t")) {
        return Err(TalesUiError::Invalid("Source fishing translations are missing".into()));
    }
    lines.push("$B21_FISHING_WAIT_FOR_BITE\tWAIT FOR A BITE".into());
    lines.push("$B21_FISHING_HOOK_NOW\tFISH BITING! REEL IN".into());
    Ok(lines)
}

pub fn convert(source_root: &Path, output_data: &Path) -> Result<Value> {
    let interface = source_root.join("interface");
    let translations = translations(&interface)?;
    let closure = ImportClosure::walk(
        &interface,
        &[MENU],
        &ClosureRules {
            unsupported: "Unsupported fishing UI import",
            missing: "Missing fishing UI import",
            missing_shows_path: false,
            reject_colon: false,
        },
    )?;
    let menu_source = closure.movies[MENU].as_slice();

    let sources = BTreeMap::from([
        ("FishingMenu".to_string(), resource_text(BRIDGE)?),
        ("MinigameDial".to_string(), resource_text(DIAL_BRIDGE)?),
    ]);
    let dependencies: Vec<Vec<u8>> = closure.movies.values().cloned().collect();
    let movie = swf(swf_native::augment_as3_classes(menu_source, &sources, &dependencies))?;
    let movie = patch(
        &movie,
        "FishingMenu",
        "$constructor",
        json!([["getlocal", 0], ["getlex", "GAME_STATE_WAITING"], ["callpropvoid", "setGameState", 1]]),
        json!([["getlocal", 0], ["callpropvoid", "B21Initialize", 0], ["keep", 0], ["keep", 1], ["keep", 2]]),
        1,
    )?;
    let movie = patch(
        &movie,
        "FishingMenu",
        "onBaitSelectionChanged",
        json!([
            ["getlocal", 0], ["getproperty", "ItemDataA"], ["getlocal", 0],
            ["getproperty", "FishingData"], ["getproperty", "selectedBaitIndex"],
            ["getproperty", "*"], ["iffalse", null]
        ]),
        json!([["getlocal", 0], ["callproperty", "B21HasSelectedBait", 0], ["keep", 6]]),
        1,
    )?;
    let movie = patch(
        &movie,
        "MinigameDial",
        "updateFishPosition",
        json!([["getlex", "Shared.GlobalFunc"], ["getproperty", "COLOR_TEXT_BODY"]]),
        json!([["getlocal", 0], ["callproperty", "B21SliceColor", 0]]),
        1,
    )?;
    swf(verify_script_only(menu_source, &movie))?;

    let output = output_data.join(OUTPUT);
    crate::util::named_fs::create_dir_all(&output)?;
    let mut names: Vec<&str> = closure.movies.keys().map(String::as_str).collect();
    names.sort_unstable();
    let mut files = Vec::with_capacity(names.len());
    for name in names {
        let source = closure.movies[name].as_slice();
        let converted = swf(remap_menu_fonts(if name == MENU { &movie } else { source }))?;
        crate::util::named_fs::write(output.join(name), &converted)?;
        files.push(json!({
            "path": format!("{OUTPUT}/{name}"),
            "source_sha256": sha256_bytes(source),
            "sha256": sha256_bytes(&converted),
        }));
    }

    let manifest = json!({
        "schema_version": 1,
        "bridge_sha256": resource_crlf_sha256(BRIDGE)?,
        "dial_bridge_sha256": resource_crlf_sha256(DIAL_BRIDGE)?,
        "menu": format!("{OUTPUT}/{MENU}"),
        "files": files,
    });
    write_manifest(&output.join("conversion.json"), &manifest, Newline::Crlf)?;
    merge_ui_translations(output_data, &translations)?;
    Ok(manifest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_cast_translation_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let interface = dir.path().join("interface");
        std::fs::create_dir_all(&interface).unwrap();
        std::fs::write(interface.join("translate_en.txt"), "$FISHING_BITE\tBITE\n").unwrap();
        let error = convert(dir.path(), dir.path()).unwrap_err();
        assert_eq!(error.to_string(), "Source fishing translations are missing");
    }
}
