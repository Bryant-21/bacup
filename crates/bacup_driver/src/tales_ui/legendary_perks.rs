//! Legendary perk menu: the menu SWF with the native bridge class swapped in and font aliases remapped.

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::{Value, json};
use swf_native::tag_edit::{remap_menu_fonts, verify_script_only};

use super::common::{ClosureRules, ImportClosure, Newline, read_translate_en, resource_crlf_sha256, resource_text, write_manifest};
use super::{Result, TalesUiError};
use crate::catalogs::source::sha256_bytes;
use crate::model::translations::{merge_ui_translations, parse_lines};

pub const MENU: &str = "legendaryperksmenu.swf";
const OUTPUT: &str = "Interface/B21/TalesFromAppalachia/LegendaryPerks";
const BRIDGE: &str = "legendary_perks/MainTimeline.as";
const BRIDGE_CLASS: &str = "LegendaryPerksMenu_fla.MainTimeline";
const TRANSLATION_PREFIXES: [&str; 9] = [
    "$LegendaryPerk",
    "$Perks_Rank\t",
    "$Perks_Cost\t",
    "$Perks_MaxRank\t",
    "$Perks_OwnedCount\t",
    "$Perks_Inspection_DuplicateCountFormat\t",
    "$RANKS\t",
    "$FILTER",
    "$TYPE_",
];
const RULES: ClosureRules<'static> = ClosureRules {
    unsupported: "Unsupported legendary UI import",
    missing: "Missing legendary UI dependency",
    missing_shows_path: true,
    reject_colon: false,
};

fn translation_table(interface: &Path) -> Result<String> {
    let rows: Vec<String> = read_translate_en(interface)?
        .into_iter()
        .filter(|line| TRANSLATION_PREFIXES.iter().any(|prefix| line.starts_with(*prefix)))
        .collect();
    if !rows.iter().any(|line| line.starts_with("$LegendaryPerks\t")) {
        return Err(TalesUiError::Invalid("Source legendary perk translations are missing".into()));
    }
    Ok(rows.join("\n") + "\n")
}

pub fn convert(source_root: &Path, output_data: &Path) -> Result<Value> {
    let interface = source_root.join("interface");
    let translations = translation_table(&interface)?;
    let closure = ImportClosure::walk(&interface, &[MENU], &RULES)?;
    let menu = closure
        .get(MENU)
        .ok_or_else(|| TalesUiError::NotFound(format!("Missing legendary UI menu: {MENU}")))?;
    let dependencies: Vec<Vec<u8>> = closure.movies.values().cloned().collect();

    let bridge = BTreeMap::from([(BRIDGE_CLASS.to_string(), resource_text(BRIDGE)?)]);
    let replaced = swf_native::replace_as3_classes(menu, &bridge, &dependencies).map_err(TalesUiError::Swf)?;
    let patched = swf_native::patch_as3_method(
        &replaced,
        "LegendaryPerksMenu",
        "populateUpgradeModal",
        &json!([
            ["getlex", "Shared.GlobalFunc"],
            ["getscopeobject", null],
            ["getslot", null],
            ["callproperty", "CloneObject", 1]
        ])
        .to_string(),
        &json!([
            ["getlex", BRIDGE_CLASS],
            ["keep", 1],
            ["keep", 2],
            ["callproperty", "B21CopyCard", 1]
        ])
        .to_string(),
        1,
    )
    .map_err(TalesUiError::Swf)?;
    verify_script_only(menu, &patched).map_err(TalesUiError::Swf)?;

    let output = output_data.join(OUTPUT);
    crate::util::named_fs::create_dir_all(&output)?;
    let mut sorted: Vec<(&String, &Vec<u8>)> = closure.movies.iter().collect();
    sorted.sort_by(|a, b| a.0.cmp(b.0));
    let mut files = Vec::with_capacity(sorted.len());
    for (name, source) in sorted {
        let input: &[u8] = if name.as_str() == MENU { &patched } else { source };
        let converted = remap_menu_fonts(input).map_err(TalesUiError::Swf)?;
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
        "menu": format!("{OUTPUT}/{MENU}"),
        "files": files,
    });
    write_manifest(&output.join("conversion.json"), &manifest, Newline::Crlf)?;
    merge_ui_translations(output_data, &parse_lines(&translations))?;
    Ok(manifest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn translation_table_keeps_menu_rows_in_file_order_and_requires_the_menu_title_row() {
        let dir = tempfile::tempdir().unwrap();
        let text = "$Other\tx\n$LegendaryPerks\tLegendary perks\n$FILTER_ALL\tAll\n$TYPE_A\tA\n$RANKS\tRanks\n$Perks_Rank\t?\n";
        std::fs::write(dir.path().join("translate_en.txt"), text).unwrap();
        assert_eq!(
            translation_table(dir.path()).unwrap(),
            "$LegendaryPerks\tLegendary perks\n$FILTER_ALL\tAll\n$TYPE_A\tA\n$RANKS\tRanks\n$Perks_Rank\t?\n"
        );
        std::fs::write(dir.path().join("translate_en.txt"), "$FILTER_ALL\tAll\n").unwrap();
        let error = translation_table(dir.path()).unwrap_err();
        assert_eq!(error.to_string(), "Source legendary perk translations are missing");
    }
}
