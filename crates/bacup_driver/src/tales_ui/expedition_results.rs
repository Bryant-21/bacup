use std::collections::BTreeMap;
use std::path::Path;

use serde_json::{Map, Value, json};
use swf_native::tag_edit::{remap_menu_fonts, verify_script_only};

use super::common::{ClosureRules, ImportClosure, Newline, menu_translations, resource_crlf_sha256, resource_text, write_manifest};
use super::{Result, TalesUiError};
use crate::catalogs::source::sha256_bytes;
use crate::model::translations::merge_ui_translations;

pub const MENU: &str = "expeditionspostmatchmenu.swf";
pub const OUTPUT: &str = "Interface/B21/TalesFromAppalachia/Expeditions";
const BRIDGE: &str = "expedition_results/ExpeditionsPostMatchMenu.as";
const BRIDGE_CLASS: &str = "ExpeditionsPostMatchMenu";
const TRANSLATIONS_SLOT: &str = "__EXPEDITION_TRANSLATIONS__";

pub const RESULT_TRANSLATION_KEYS: [&str; 25] = [
    "$EXIT",
    "$EXPSecondaryObjectives",
    "$Expedition",
    "$REWARDS",
    "$XP",
    "$XPD_Pitt01_MissionTitle",
    "$XPD_Pitt01_OptionalObjective1",
    "$XPD_Pitt01_OptionalObjective2",
    "$XPD_Pitt01_OptionalObjective3",
    "$XPD_Pitt02_MissionTitle",
    "$XPD_Pitt02_OptionalObjective1",
    "$XPD_Pitt02_OptionalObjective2",
    "$XPD_Pitt02_OptionalObjective3",
    "$XPD_AC01_MissionTitle",
    "$XPD_AC01_OptionalObjective1",
    "$XPD_AC01_OptionalObjective2",
    "$XPD_AC01_OptionalObjective3",
    "$XPD_AC02_MissionTitle",
    "$XPD_AC02_OptionalObjective1",
    "$XPD_AC02_OptionalObjective2",
    "$XPD_AC02_OptionalObjective3",
    "$XPD_AC03_MissionTitle",
    "$XPD_AC03_OptionalObjective1",
    "$XPD_AC03_OptionalObjective2",
    "$XPD_AC03_OptionalObjective3",
];

const CLOSURE: ClosureRules<'static> = ClosureRules {
    unsupported: "Unsupported Expedition results UI import",
    missing: "Missing Expedition results UI import",
    missing_shows_path: true,
    reject_colon: false,
};

pub fn convert(source_root: &Path, output_data: &Path) -> Result<Value> {
    convert_with(source_root, output_data, swf_native::replace_as3_classes)
}

/// `replace` is the ABC compiler; tests swap it for a stub.
fn convert_with(
    source_root: &Path,
    output_data: &Path,
    replace: impl FnOnce(&[u8], &BTreeMap<String, String>, &[Vec<u8>]) -> std::result::Result<Vec<u8>, String>,
) -> Result<Value> {
    let interface = source_root.join("interface");
    let translations = menu_translations(&interface, &RESULT_TRANSLATION_KEYS, "Expedition results translations are missing")?;
    let closure = ImportClosure::walk(&interface, &[MENU], &CLOSURE)?;
    let source = closure
        .get(MENU)
        .ok_or_else(|| TalesUiError::Invalid(format!("{MENU} missing from its own import closure")))?;

    let bridge_text = resource_text(BRIDGE)?;
    let bridge_sha = resource_crlf_sha256(BRIDGE)?;
    let compact: Map<String, Value> = translations.iter().map(|(key, value)| (key.clone(), Value::String(value.clone()))).collect();
    let bridge = bridge_text.replace(TRANSLATIONS_SLOT, &Value::Object(compact).to_string());
    let dependencies: Vec<Vec<u8>> = closure.movies.values().cloned().collect();
    let sources = BTreeMap::from([(BRIDGE_CLASS.to_string(), bridge)]);
    let replaced = replace(source, &sources, &dependencies).map_err(TalesUiError::Swf)?;
    let converted = verify_script_only(source, &replaced).map_err(TalesUiError::Swf)?;

    let output = output_data.join(OUTPUT);
    crate::util::named_fs::create_dir_all(&output)?;
    let mut names: Vec<(&String, &Vec<u8>)> = closure.movies.iter().collect();
    names.sort_by(|a, b| a.0.cmp(b.0));
    let mut files = Vec::with_capacity(names.len());
    for (name, original) in names {
        let body = if name.as_str() == MENU { converted.as_slice() } else { original.as_slice() };
        let artifact = remap_menu_fonts(body).map_err(TalesUiError::Swf)?;
        crate::util::named_fs::write(output.join(name), &artifact)?;
        files.push(json!({
            "path": format!("{OUTPUT}/{name}"),
            "source_sha256": sha256_bytes(original),
            "sha256": sha256_bytes(&artifact),
        }));
    }
    let manifest = json!({
        "schema_version": 1,
        "bridge_sha256": bridge_sha,
        "menu": format!("{OUTPUT}/{MENU}"),
        "code_object": "root1",
        "files": files,
    });
    write_manifest(&output.join("conversion.json"), &manifest, Newline::Crlf)?;
    let lines: Vec<String> = translations.iter().map(|(key, value)| format!("{key}\t{value}")).collect();
    merge_ui_translations(output_data, &lines)?;
    Ok(manifest)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::translations::{read_table, translation_path};
    use crate::tales_ui::hud_source::{fws_movie, tag};

    fn movie(imports: &[&str], action: &[u8], artwork: &[u8]) -> Vec<u8> {
        let mut body = b"\x08\x00\x00\x1e\x01\x00".to_vec();
        for name in imports {
            let mut payload = name.as_bytes().to_vec();
            payload.extend_from_slice(b"\0\x01\0\0\0");
            body.extend(tag(71, &payload));
        }
        body.extend(tag(82, action));
        body.extend(tag(2, artwork));
        body.extend_from_slice(b"\0\0");
        fws_movie(b"FWS\x11", &body)
    }

    fn setup_source(root: &Path) -> std::path::PathBuf {
        let interface = root.join("source/interface");
        std::fs::create_dir_all(&interface).unwrap();
        std::fs::write(interface.join(MENU), movie(&["BSButtonHintBar.swf", "fonts_en.swf"], b"stock", b"artwork")).unwrap();
        std::fs::write(interface.join("bsbuttonhintbar.swf"), movie(&[], b"stock", b"artwork")).unwrap();
        std::fs::write(interface.join("fonts_en.swf"), movie(&[], b"stock", b"artwork")).unwrap();
        let mut text: Vec<String> = RESULT_TRANSLATION_KEYS.iter().map(|key| format!("{key}\t{key} text")).collect();
        text.sort();
        text.push("$Unused\tNo".into());
        std::fs::write(interface.join("translate_en.txt"), text.join("\n") + "\n").unwrap();
        interface
    }

    #[test]
    fn converter_replaces_only_document_code_and_preserves_import_closure() {
        let temp = tempfile::tempdir().unwrap();
        let interface = setup_source(temp.path());
        let source_before = source_vfs::read(interface.join(MENU)).unwrap();
        let output_data = temp.path().join("converted/data");
        let converted = movie(&["BSButtonHintBar.swf", "fonts_en.swf"], b"bridge", b"artwork");

        let result = convert_with(temp.path().join("source").as_path(), &output_data, |data, sources, dependencies| {
            assert_eq!(data, source_before.as_slice());
            assert_eq!(sources.keys().map(String::as_str).collect::<Vec<_>>(), [BRIDGE_CLASS]);
            assert!(!dependencies.is_empty());
            assert!(sources[BRIDGE_CLASS].contains(r#""$XPD_AC01_MissionTitle":"$XPD_AC01_MissionTitle text""#));
            Ok(converted.clone())
        })
        .unwrap();

        assert_eq!(source_vfs::read(interface.join(MENU)).unwrap(), source_before);
        assert_eq!(result["code_object"], "root1");
        assert_eq!(result["files"].as_array().unwrap().len(), 3);
        let manifest_text = source_vfs::read_to_string(output_data.join(OUTPUT).join("conversion.json")).unwrap();
        assert_eq!(serde_json::from_str::<Value>(&manifest_text).unwrap(), result);
        let menu_bytes = source_vfs::read(output_data.join(OUTPUT).join(MENU)).unwrap();
        assert_eq!(result["files"][1]["sha256"], json!(sha256_bytes(&menu_bytes)));
        assert!(output_data.join(OUTPUT).join("bsbuttonhintbar.swf").is_file());
        let table = read_table(&translation_path(&output_data, "en")).unwrap();
        assert!(table.iter().all(|line| !line.starts_with("$Unused")));
        for key in RESULT_TRANSLATION_KEYS {
            assert!(table.iter().any(|line| line.split('\t').next() == Some(key)), "{key} missing");
        }
    }
}
