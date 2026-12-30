//! Regular perk card menu: `perksmenu.swf` and its import closure with the bridge classes grafted in.

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::{Value, json};
use swf_native::tag_edit::{imports, remap_menu_fonts, verify_script_only};

use super::common::{
    ClosureRules, ImportClosure, Newline, menu_translation_keys, read_translate_en, resource_text, swf_err,
    write_manifest,
};
use super::shared_art::{embed_lettering_fonts, patch, rebindable_hints};
use super::{Result, TalesUiError};
use crate::catalogs::source::sha256_bytes;
use crate::model::translations::merge_ui_translations;

pub const MENU: &str = "perksmenu.swf";
const OUTPUT: &str = "Interface/B21/TalesFromAppalachia/PerkCards";
const BRIDGE: &str = "perk_cards/Bridge.as";
const RANK_BRIDGE: &str = "perk_cards/RankBridge.as";
const FILTER_BRIDGE: &str = "perk_cards/FilteredCarousel.as";
const PACK_PROMPT: &str = "perk_cards/PackPrompt.as";
const MESSAGE_BOX: &str = "messageboxmenu.swf";
const FONTS: &str = "fonts_en.swf";
const SHARED_KEYS: [&str; 35] = [
    "$SELECT", "$EXIT", "$INSPECT", "$CONTINUE", "$CANCEL", "$ACCEPT", "$YES", "$NO", "$RANKS", "$RANK_UP",
    "$EQUIP", "$SHARE", "$SCRAP", "$ALLPERKS", "$CHANGEVIEW", "$TAG FOR SEARCH", "$CLEAR", "$CONFIRM", "$BOOST",
    "$BACK", "$UNEQUIP", "$Choose", "$NEW", "$GHOUL", "$TAGGED", "$OWNED", "$UNOWNED", "$My Perks", "$STRENGTH",
    "$PERCEPTION", "$ENDURANCE", "$CHARISMA", "$INTELLIGENCE", "$AGILITY", "$LUCK",
];
const PREFIXES: [&str; 8] =
    ["$perks_", "$perkcard", "$perkjoke", "$special", "$legendaryperk", "$filter", "$type_", "$pickaperk"];

fn pack_prompt_movie(source: &[u8]) -> Result<Vec<u8>> {
    if imports(source).map_err(swf_err)?.iter().any(|name| name.to_lowercase() != FONTS) {
        return Err(TalesUiError::Invalid("Unexpected perk-pack prompt dependency".into()));
    }
    let sources = BTreeMap::from([("MessageBoxMenu".to_string(), resource_text(PACK_PROMPT)?)]);
    let movie = swf_native::augment_as3_classes(source, &sources, &[]).map_err(swf_err)?;
    let movie = patch(
        &movie,
        "MessageBoxMenu",
        "$constructor",
        json!([["getlex", "Shared.AS3.Styles.MessageBoxButtonListStyle"]]),
        json!([["getlocal", 0], ["callproperty", "B21ListStyle", 0]]),
        1,
    )?;
    verify_script_only(source, &movie).map_err(swf_err)?;
    swf_native::rename_as3_classes(&movie, "B21PerkPackPrompt", &["scaleform.gfx".to_string()]).map_err(swf_err)
}

type Edit = (&'static str, &'static str, Value, Value);

fn menu_edits() -> Vec<Edit> {
    let mut edits: Vec<Edit> = vec![
        (
            "PerksMenu",
            "$constructor",
            json!([["getlocal", 0], ["callpropvoid", "addEvents", 0]]),
            json!([["getlocal", 0], ["callpropvoid", "B21Initialize", 0], ["keep", 0], ["keep", 1]]),
        ),
        (
            "PerksMenu",
            "onRespecPicked",
            json!([["callpropvoid", "dispatchEvent", 1]]),
            json!([["keep", 0], ["getlocal", 0], ["callpropvoid", "B21FreeRespec", 0]]),
        ),
        (
            "PerksMenu",
            "SetButtons",
            json!([["getproperty", "_AllowEditsToCardsAndDecks"]]),
            json!([["callproperty", "B21SetButtons", 0]]),
        ),
    ];
    for method in
        ["HandleShowingInitialElements", "SetStageFocus", "onPerkPickAnimFinished", "onCancelPress", "onLevelUpButtonPressed"]
    {
        edits.push((
            "PerksMenu",
            method,
            json!([["getproperty", "shouldShowPickSpecial"]]),
            json!([["callproperty", "B21PickPerkOnly", 0]]),
        ));
    }
    edits.extend([
        (
            "PerksMenu",
            "$constructor",
            json!([["getproperty", "onBoostPress"]]),
            json!([["callproperty", "B21SPECIALHandler", 0]]),
        ),
        (
            "PerksMenu",
            "$constructor",
            json!([["getproperty", "onLevelUpButtonPressed"]]),
            json!([["callproperty", "B21PerksHandler", 0]]),
        ),
        (
            "PerksMenu",
            "ProcessUserEvent",
            json!([["callpropvoid", "onLevelUpButtonPressed", 0]]),
            json!([["callpropvoid", "B21OpenPerks", 0]]),
        ),
        (
            "PerksMenu",
            "ProcessUserEvent",
            json!([["callpropvoid", "onBoostPress", 0]]),
            json!([["callpropvoid", "B21OpenSPECIAL", 0]]),
        ),
        (
            "PerksMenu",
            "onSpecialPicked",
            json!([["getproperty", "_CharacterInfoData"]]),
            json!([["callproperty", "B21AllocationValues", 0]]),
        ),
        (
            "PerksMenu",
            "onSpecialPicked",
            json!([["getproperty", "_NumLevelUpPoints"]]),
            json!([["callproperty", "B21PicksAfterSpecial", 0]]),
        ),
        (
            "FilteredCarousel",
            "GetFilterText",
            json!([["getlocal", 1]]),
            json!([["getlocal", 0], ["keep", 0], ["callproperty", "B21FilterText", 1]]),
        ),
    ]);
    for method in ["onPerkPickAnimFinished", "CanCardBeRankedUp", "onRankUpPress", "ShowRankUpForAquiringCard"] {
        edits.push((
            "PerksMenu",
            method,
            json!([["callproperty", "GetCardsAvailableForRankUp", 1]]),
            json!([["callproperty", "B21RankCandidates", 1]]),
        ));
    }
    for method in ["onRankUpPress", "ShowRankUpForAquiringCard"] {
        edits.push((
            "PerksMenu",
            method,
            json!([["callpropvoid", "SetData", 2]]),
            json!([["callpropvoid", "B21SetData", 2]]),
        ));
    }
    edits
}

fn patch_perks_menu(closure: &ImportClosure) -> Result<Vec<u8>> {
    let sources = BTreeMap::from([
        ("PerksMenu".to_string(), resource_text(BRIDGE)?),
        ("PerkCardRankConfirmation".to_string(), resource_text(RANK_BRIDGE)?),
        ("FilteredCarousel".to_string(), resource_text(FILTER_BRIDGE)?),
    ]);
    let dependencies: Vec<Vec<u8>> = closure.movies.values().cloned().collect();
    let mut movie = swf_native::augment_as3_classes(&closure.movies[MENU], &sources, &dependencies).map_err(swf_err)?;
    for (class, method, pattern, replacement) in menu_edits() {
        movie = patch(&movie, class, method, pattern, replacement, 1)?;
    }
    let movie = rebindable_hints(&movie)?;
    verify_script_only(&closure.movies[MENU], &movie).map_err(swf_err)?;
    Ok(movie)
}

/// The bridges ship with CRLF line endings but the embedded copies are LF, so the hash is taken over the CRLF form.
fn bridge_sha256(path: &str) -> Result<String> {
    Ok(sha256_bytes(resource_text(path)?.replace('\n', "\r\n").as_bytes()))
}

pub fn convert(source_root: &Path, output_data: &Path) -> Result<Value> {
    let interface = source_root.join("interface");
    let lines = read_translate_en(&interface)?;
    let key_of = |line: &str| line.split('\t').next().unwrap_or("").to_lowercase();
    let shared: Vec<String> = SHARED_KEYS.iter().map(|key| key.to_lowercase()).collect();
    let mut translations: Vec<String> = lines
        .iter()
        .filter(|line| {
            let lower = line.to_lowercase();
            PREFIXES.iter().any(|prefix| lower.starts_with(prefix)) || shared.contains(&key_of(line))
        })
        .cloned()
        .collect();
    if !translations.iter().any(|line| line.starts_with("$Perks_Rank\t")) {
        return Err(TalesUiError::Invalid("Source regular perk translations are missing".into()));
    }
    let closure = ImportClosure::walk(
        &interface,
        &[MENU, "perkcardpacks.swf", MESSAGE_BOX],
        &ClosureRules {
            unsupported: "Unsupported regular perk UI import",
            missing: "Missing regular perk UI dependency",
            missing_shows_path: false,
            reject_colon: false,
        },
    )?;
    let menu = patch_perks_menu(&closure)?;

    let output = output_data.join(OUTPUT);
    crate::util::named_fs::create_dir_all(&output)?;
    let mut entries: Vec<(&String, &Vec<u8>)> = closure.movies.iter().collect();
    entries.sort_by(|a, b| a.0.cmp(b.0));
    let fonts = closure.movies.get(FONTS);
    let mut files = Vec::with_capacity(entries.len());
    for (name, source) in entries {
        let converted = match name.as_str() {
            MESSAGE_BOX => pack_prompt_movie(source)?,
            MENU => menu.clone(),
            _ => source.clone(),
        };
        let mut converted = remap_menu_fonts(&converted).map_err(swf_err)?;
        let name = if name == MESSAGE_BOX { "packprompt.swf" } else { name.as_str() };
        if let Some(fonts) = fonts {
            converted = embed_lettering_fonts(&converted, fonts)?;
        }
        crate::util::named_fs::write(output.join(name), &converted)?;
        files.push(json!({
            "path": format!("{OUTPUT}/{name}"),
            "source_sha256": sha256_bytes(source),
            "sha256": sha256_bytes(&converted),
        }));
    }
    let manifest = json!({
        "schema_version": 1,
        "bridge_sha256": bridge_sha256(BRIDGE)?,
        "rank_bridge_sha256": bridge_sha256(RANK_BRIDGE)?,
        "filter_bridge_sha256": bridge_sha256(FILTER_BRIDGE)?,
        "menu": format!("{OUTPUT}/{MENU}"),
        "files": files,
    });
    write_manifest(&output.join("conversion.json"), &manifest, Newline::Crlf)?;

    let keys = menu_translation_keys(&closure.movies.values().collect::<Vec<_>>())?;
    translations.extend(lines.iter().filter(|line| keys.contains(&key_of(line))).cloned());
    merge_ui_translations(output_data, &translations)?;
    Ok(manifest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_rank_translation_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let interface = dir.path().join("interface");
        std::fs::create_dir_all(&interface).unwrap();
        std::fs::write(interface.join("translate_en.txt"), "$OTHER\tx\n").unwrap();
        let error = convert(dir.path(), &dir.path().join("data")).unwrap_err();
        assert!(error.to_string().contains("Source regular perk translations are missing"));
    }
}
