//! Universal rewards menu (raid rewards): the SWF import closure with the bridge class and the menu's translations baked in.

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::{Value, json};
use swf_native::tag_edit::{rebuild, remap_menu_fonts, swf_tags, uncompressed, verify_script_only};

use super::common::{ClosureRules, ImportClosure, Newline, menu_translations, resource_text, write_manifest};
use super::{Result, TalesUiError};
use crate::catalogs::source::sha256_bytes;
use crate::model::translations::merge_ui_translations;

pub const MENU: &str = "universalrewardsmenu.swf";
const OUTPUT: &str = "Interface/B21/TalesFromAppalachia/Raids";
const BRIDGE: &str = "raid_rewards/UniversalRewardsMenu.as";
const ITEM_ENTRY: &str = "raid_rewards/ItemRewardListEntry.as";
const REWARD_STARS: &str = "shared/B21RewardStars.as";
const DO_ABC_DEFINE: u16 = 82;
// Item card labels are resolved inside the movie only: merging them would retitle every FO4 item card.
const MERGED_KEYS: [&str; 3] = ["$RAIDS REWARDS", "$ITEMS", "$CLOSE"];
const MOVIE_KEYS: [&str; 4] = ["$RAIDS REWARDS", "$ITEMS", "$CLOSE", "$wt"];

pub fn convert(source_root: &Path, output_data: &Path) -> Result<Value> {
    let interface = source_root.join("interface");
    let translations = menu_translations(&interface, &MOVIE_KEYS, "Raid rewards translations are missing")?;
    let closure = ImportClosure::walk(
        &interface,
        &[MENU],
        &ClosureRules {
            unsupported: "Unsupported raid rewards UI import",
            missing: "Missing raid rewards UI import",
            missing_shows_path: true,
            reject_colon: false,
        },
    )?;
    let source = &closure.movies[MENU];

    let translation_json = Value::Object(
        translations.iter().map(|(key, value)| (key.clone(), Value::from(value.as_str()))).collect(),
    )
    .to_string();
    let bridge = resource_text(BRIDGE)?.replace("__RAID_TRANSLATIONS__", &translation_json);
    let helper = swf_native::compile_as3_do_abc(&[resource_text(REWARD_STARS)?]).map_err(TalesUiError::Swf)?;
    let flat = uncompressed(source).map_err(TalesUiError::Swf)?;
    let mut tags = swf_tags(&flat).map_err(TalesUiError::Swf)?;
    let at = tags
        .iter()
        .position(|(code, _)| *code == DO_ABC_DEFINE)
        .ok_or_else(|| TalesUiError::Invalid("raid rewards menu has no DoABCDefine tag".into()))?;
    tags.insert(at, (DO_ABC_DEFINE, helper));
    let rebuilt = rebuild(&flat, &tags).map_err(TalesUiError::Swf)?;

    let dependencies: Vec<Vec<u8>> = closure.movies.values().cloned().collect();
    let converted = swf_native::replace_as3_classes(
        &rebuilt,
        &BTreeMap::from([("UniversalRewardsMenu".to_string(), bridge)]),
        &dependencies,
    )
    .map_err(TalesUiError::Swf)?;
    let converted = swf_native::augment_as3_classes(
        &converted,
        &BTreeMap::from([("ItemRewardListEntry".to_string(), resource_text(ITEM_ENTRY)?)]),
        &[],
    )
    .map_err(TalesUiError::Swf)?;
    let pattern = json!([
        ["getlocal", 0], ["getproperty", "RewardName_mc"], ["getproperty", "Name_tf"],
        ["getlocal", 1], ["getproperty", "name"], ["setproperty", "text"]
    ]);
    let replacement = json!([
        ["getlocal", 0], ["getlocal", 1], ["getproperty", "name"], ["callpropvoid", "B21SetRewardName", 1]
    ]);
    let converted = swf_native::patch_as3_method(
        &converted,
        "ItemRewardListEntry",
        "SetEntryText",
        &pattern.to_string(),
        &replacement.to_string(),
        1,
    )
    .map_err(TalesUiError::Swf)?;
    verify_script_only(source, &converted).map_err(TalesUiError::Swf)?;

    let output = output_data.join(OUTPUT);
    crate::util::named_fs::create_dir_all(&output)?;
    let mut entries: Vec<(&String, &Vec<u8>)> = closure.movies.iter().collect();
    entries.sort_by(|a, b| a.0.cmp(b.0));
    let mut files = Vec::with_capacity(entries.len());
    for (name, original) in entries {
        let input = if name.as_str() == MENU { &converted } else { original };
        let artifact = remap_menu_fonts(input).map_err(TalesUiError::Swf)?;
        crate::util::named_fs::write(output.join(name), &artifact)?;
        files.push(json!({
            "path": format!("{OUTPUT}/{name}"),
            "source_sha256": sha256_bytes(original),
            "sha256": sha256_bytes(&artifact),
        }));
    }
    let manifest = json!({
        "schema_version": 1,
        "bridge_sha256": bridge_sha256()?,
        "menu": format!("{OUTPUT}/{MENU}"),
        "code_object": "root1",
        "files": files,
    });
    write_manifest(&output.join("conversion.json"), &manifest, Newline::Crlf)?;

    let merged: Vec<String> = translations
        .iter()
        .filter(|(key, _)| MERGED_KEYS.contains(&key.as_str()))
        .map(|(key, value)| format!("{key}\t{value}"))
        .collect();
    merge_ui_translations(output_data, &merged)?;
    Ok(manifest)
}

/// The bridge ships with CRLF line endings but the embedded copy is LF, so the hash is taken over the CRLF form.
fn bridge_sha256() -> Result<String> {
    Ok(sha256_bytes(resource_text(BRIDGE)?.replace('\n', "\r\n").as_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tales_ui::hud_source::tag;

    fn movie(imports: &[&str]) -> Vec<u8> {
        let mut body = vec![0x08, 0x00, 0x00, 0x1e, 0x01, 0x00];
        for name in imports {
            body.extend(tag(71, &[name.as_bytes(), &[0, 1, 0, 0, 0]].concat()));
        }
        body.extend(tag(2, b"artwork"));
        body.extend([0, 0]);
        let mut out = b"FWS\x11".to_vec();
        out.extend(((body.len() + 8) as u32).to_le_bytes());
        out.extend(body);
        out
    }

    fn interface_with(translation_keys: &[&str], menu_imports: &[&str]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let interface = dir.path().join("interface");
        std::fs::create_dir_all(&interface).unwrap();
        std::fs::write(interface.join(MENU), movie(menu_imports)).unwrap();
        let rows: String = translation_keys.iter().map(|key| format!("{key}\t{key} text\n")).collect();
        let mut bytes = vec![0xff, 0xfe];
        for unit in rows.encode_utf16() {
            bytes.extend(unit.to_le_bytes());
        }
        std::fs::write(interface.join("translate_en.txt"), bytes).unwrap();
        dir
    }

    #[test]
    fn missing_translation_key_is_rejected() {
        let dir = interface_with(&["$RAIDS REWARDS", "$ITEMS"], &[]);
        let error = convert(dir.path(), &dir.path().join("data")).unwrap_err();
        assert_eq!(error.to_string(), "Raid rewards translations are missing");
    }

    #[test]
    fn missing_import_is_rejected_before_any_native_work() {
        let dir = interface_with(&MOVIE_KEYS, &["fonts_en.swf"]);
        let error = convert(dir.path(), &dir.path().join("data")).unwrap_err();
        assert!(matches!(error, TalesUiError::NotFound(_)));
        assert!(error.to_string().starts_with("Missing raid rewards UI import: "));
        assert!(error.to_string().ends_with("fonts_en.swf"));
    }

    #[test]
    fn bridge_hash_covers_the_crlf_checkout_bytes() {
        assert_eq!(
            bridge_sha256().unwrap(),
            "f0a2bce825ad3de2382ac89ef1cfdb7467d2f6e364c0118690235a3ef556f84c"
        );
    }
}
