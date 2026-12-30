use std::collections::BTreeMap;
use std::path::Path;

use serde_json::{Value, json};

use super::common::{ClosureRules, ImportClosure, Newline, read_translate_en, resource_crlf_sha256, resource_text, write_manifest};
use super::shared_art::rebindable_hints;
use super::{Result, TalesUiError};
use crate::catalogs::casino::build_casino_catalog;
use crate::catalogs::source::sha256_bytes;
use crate::model::translations::merge_ui_translations;

pub const MENU: &str = "casinomenu.swf";
const ROOT_MOVIES: [&str; 3] = [MENU, "casinohudwidget.swf", "casinofanfare.swf"];
pub const OUTPUT: &str = "Interface/B21/TalesFromAppalachia/Casino";
const BRIDGE: &str = "casino/CasinoModalManager.as";
const BRIDGE_CLASS: &str = "CasinoModalManager";
const SHARED_KEYS: [&str; 4] = ["$PLACE_BET", "$UNDO", "$BACK", "$TRYAGAIN"];
const RULES: ClosureRules<'static> = ClosureRules {
    unsupported: "Unsupported casino UI import",
    missing: "Missing casino UI dependency",
    missing_shows_path: false,
    reject_colon: false,
};

pub fn convert(source_root: &Path, output_data: &Path) -> Result<Value> {
    let interface = source_root.join("interface");
    let closure = ImportClosure::walk(&interface, &ROOT_MOVIES, &RULES)?;
    let source_menu = closure
        .get(MENU)
        .ok_or_else(|| TalesUiError::Invalid(format!("casino UI closure lacks {MENU}")))?;
    let dependencies: Vec<Vec<u8>> = closure.movies.values().cloned().collect();
    let bridge = BTreeMap::from([(BRIDGE_CLASS.to_string(), resource_text(BRIDGE)?)]);
    let augmented = swf_native::augment_as3_classes(source_menu, &bridge, &dependencies).map_err(TalesUiError::Swf)?;
    let movie = swf_native::patch_as3_method(
        &augmented,
        BRIDGE_CLASS,
        "$constructor",
        &json!([["getlocal", 0], ["getproperty", "LuckyDiceGame_mc"]]).to_string(),
        &json!([["keep", 0], ["keep", 1], ["getlocal", 0], ["callpropvoid", "B21Initialize", 0]]).to_string(),
        1,
    )
    .map_err(TalesUiError::Swf)?;
    let movie = rebindable_hints(&movie)?;
    swf_native::tag_edit::verify_script_only(source_menu, &movie).map_err(TalesUiError::Swf)?;

    let output = output_data.join(OUTPUT);
    crate::util::named_fs::create_dir_all(&output)?;
    let mut files = Vec::new();
    let sorted: BTreeMap<&String, &Vec<u8>> = closure.movies.iter().collect();
    for (name, source) in sorted {
        let input = if name.as_str() == MENU { movie.as_slice() } else { source.as_slice() };
        let converted = swf_native::tag_edit::remap_menu_fonts(input).map_err(TalesUiError::Swf)?;
        crate::util::named_fs::write(output.join(name), &converted)?;
        files.push(json!({
            "path": format!("{OUTPUT}/{name}"),
            "source_sha256": sha256_bytes(source),
            "sha256": sha256_bytes(&converted),
        }));
    }

    let catalog = build_casino_catalog(source_root)?;
    write_manifest(&output.join("casino_catalog.json"), &catalog, Newline::Crlf)?;
    let manifest = json!({
        "schema_version": 1,
        "bridge_sha256": resource_crlf_sha256(BRIDGE)?,
        "menu": format!("{OUTPUT}/{MENU}"),
        "files": files,
        "catalog": format!("{OUTPUT}/casino_catalog.json"),
    });
    write_manifest(&output.join("conversion.json"), &manifest, Newline::Crlf)?;

    let lines = casino_translation_lines(read_translate_en(&interface)?)?;
    merge_ui_translations(output_data, &lines)?;
    Ok(manifest)
}

fn casino_translation_lines(lines: Vec<String>) -> Result<Vec<String>> {
    let kept: Vec<String> = lines
        .into_iter()
        .filter(|line| {
            let key = line.split_once('\t').map_or(line.as_str(), |(key, _)| key);
            line.starts_with("$CASINO_") || SHARED_KEYS.contains(&key)
        })
        .collect();
    if !kept.iter().any(|line| line.starts_with("$CASINO_HEADER_ROULETTE\t")) {
        return Err(TalesUiError::Invalid("Source casino translations are missing".into()));
    }
    Ok(kept)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bridge_hash_is_the_windows_checkout_hash() {
        assert_eq!(
            resource_crlf_sha256(BRIDGE).unwrap(),
            "88e766023d7ce9413a8411be4e692a257b96c3b92b570902e07a334276151a79"
        );
    }

    #[test]
    fn translations_keep_casino_and_shared_keys_only_and_need_the_roulette_header() {
        let lines = vec![
            "$CASINO_HEADER_ROULETTE\tPICK A SPOT".to_string(),
            "$PLACE_BET\tPLACE BET".to_string(),
            "$HELLO\tHI".to_string(),
            "$CASINO_BLANK".to_string(),
        ];
        assert_eq!(
            casino_translation_lines(lines).unwrap(),
            vec!["$CASINO_HEADER_ROULETTE\tPICK A SPOT", "$PLACE_BET\tPLACE BET", "$CASINO_BLANK"]
        );
        let error = casino_translation_lines(vec!["$PLACE_BET\tPLACE BET".to_string()]).unwrap_err();
        assert_eq!(error.to_string(), "Source casino translations are missing");
    }
}
