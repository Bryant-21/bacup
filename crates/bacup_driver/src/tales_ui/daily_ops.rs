use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use serde_json::{Map, Value, json};
use swf_native::tag_edit::{remap_menu_fonts, swf_tags};

use crate::catalogs::source::{form_key, sha256_bytes as sha256, write_document};
use crate::model::translations::merge_ui_translations;
use crate::tales_ui::common::{
    ClosureRules, ImportClosure, Newline, read_translate_en, resource_crlf_sha256 as resource_sha256, resource_text,
    write_manifest,
};
use crate::tales_ui::hud_source::{
    bitmap_dependencies, closure as widget_closure, empty_hud_timeline, replace_classes, replace_tags,
    select_children, sprite_tags, swf, symbol_class_payload, symbol_ids,
};
use crate::tales_ui::{Result, TalesUiError};

pub const MENU: &str = "dailyopshud.swf";
const OUTPUT: &str = "Interface/B21/TalesFromAppalachia/DailyOps";
const HUD: &str = "dailyopsactive.swf";
const BRIDGE: &str = "daily_ops/Bridge.as";
const HUD_BRIDGE: &str = "daily_ops/HUDMenu.as";
const VOICE_BRIDGE: &str = "daily_ops/VOFlyoutManager.as";

const RECIPE: &str = "daily_ops/radio_topics.json";
const VOICE_OUTPUT: &str = "Sound/FX/B21/TalesFromAppalachia/DailyOps";
const FEATURE: &str = "DailyOps";
const PLUGIN: &str = "SeventySix.esm";
const SPEAKER: &str = "bs01_npcm_dailyops_dodge";

fn menu_translations(interface: &Path) -> Result<Vec<String>> {
    const SHARED: [&str; 5] = ["$VIEW_REWARDS", "$EXIT", "$REWARDS", "$CONTINUE", "$NONE"];
    let lines: Vec<String> = read_translate_en(interface)?
        .into_iter()
        .filter(|line| {
            ["$DO_", "$DailyOps", "$DAILYOPS", "$QuestTrackerState_"].iter().any(|prefix| line.starts_with(prefix))
                || SHARED.contains(&line.split('\t').next().unwrap_or(""))
        })
        .collect();
    if !lines.iter().any(|line| line.starts_with("$DO_TIME\t")) {
        return Err(TalesUiError::Invalid("Daily Ops time translation is missing".into()));
    }
    Ok(lines)
}

fn build_radio_movie(source: &[u8]) -> Result<Vec<u8>> {
    let mut entries = swf(swf_tags(source))?;
    let root = *symbol_ids(&entries)?
        .get("VOFlyoutManager")
        .ok_or_else(|| TalesUiError::Invalid("'VOFlyoutManager'".into()))?;
    for (code, payload) in entries.iter_mut() {
        if *code == 39 && u16::from_le_bytes([payload[0], payload[1]]) == root {
            *payload = select_children(payload, &["DOVOWaveForm_mc", "DOVOFlyoutGraphic_mc"], false)?;
        }
    }
    let mut selected: HashSet<(u16, Vec<u8>)> = widget_closure(&entries, root, "Daily Ops radio")?.into_iter().collect();
    let bitmaps = bitmap_dependencies(&entries, selected.iter())?;
    selected.extend(bitmaps);
    let art: Vec<(u16, Vec<u8>)> = entries.iter().filter(|entry| selected.contains(*entry)).cloned().collect();

    let mut classes: BTreeMap<u16, String> = BTreeMap::from([(root, "B21_DailyOpsRadio".to_string())]);
    let mut scripts = vec![resource_text(HUD_BRIDGE)?, resource_text(VOICE_BRIDGE)?];
    for (code, payload) in &art {
        let id = u16::from_le_bytes([payload[0], payload[1]]);
        if *code != 39 || id == root {
            continue;
        }
        let name = format!("B21_DailyOpsRadioArt{id}");
        let (mut frame, mut stops) = (0, Vec::new());
        for (c, body) in sprite_tags(payload)? {
            if c == 1 {
                frame += 1;
            } else if c == 43 && matches!(body.split(|&b| b == 0).next(), Some(b"off" | b"on")) {
                stops.push(frame.to_string());
                stops.push("stop".to_string());
            }
        }
        let initializer =
            if stops.is_empty() { String::new() } else { format!("addFrameScript({});", stops.join(",")) };
        scripts.push(format!(
            "package {{ import flash.display.MovieClip; public dynamic class {name} extends MovieClip {{\
             public function {name}() {{ {initializer} }} }} }}"
        ));
        classes.insert(id, name);
    }
    let mut exports = vec![(0u16, "B21_DailyOpsActive".to_string())];
    exports.extend(classes);
    let bindings = symbol_class_payload(exports.iter().map(|(id, name)| (*id, name.as_bytes())));
    let mut tags = vec![(69u16, 8u32.to_le_bytes().to_vec())];
    tags.extend(art);
    tags.push((82, swf(swf_native::compile_as3_do_abc(&scripts))?));
    tags.push((76, bindings));
    tags.push((1, Vec::new()));
    tags.push((0, Vec::new()));
    let movie = replace_tags(&empty_hud_timeline(source)?, &tags)?;
    if !swf(swf_native::unbacked_symbol_classes(&movie))?.is_empty() {
        return Err(TalesUiError::Invalid("Unbound Daily Ops radio artwork".into()));
    }
    swf(remap_menu_fonts(&movie))
}

pub fn convert(source_root: &Path, output_data: &Path) -> Result<Value> {
    let interface = source_root.join("interface");
    let translations = menu_translations(&interface)?;
    let rules = ClosureRules {
        unsupported: "Unsupported Daily Ops UI import",
        missing: "Missing Daily Ops UI import",
        missing_shows_path: false,
        reject_colon: false,
    };
    let mut closure = ImportClosure::walk(&interface, &[MENU, "vocharacteranim.swf"], &rules)?.movies;

    let dependencies: Vec<Vec<u8>> = closure.values().cloned().collect();
    let bridge = BTreeMap::from([("DailyOpsModalManager".to_string(), resource_text(BRIDGE)?)]);
    let movie = replace_classes(&closure[MENU], &bridge, &dependencies)?;
    let hud = build_radio_movie(&crate::util::named_fs::source::read(interface.join("hudmenu.swf"))?)?;

    let output = output_data.join(OUTPUT);
    crate::util::named_fs::create_dir_all(&output)?;
    let mut manifest = json!({
        "schema_version": 3,
        "bridge_sha256": resource_sha256(BRIDGE)?,
        "hud_bridge_sha256": resource_sha256(HUD_BRIDGE)?,
        "voice_bridge_sha256": resource_sha256(VOICE_BRIDGE)?,
        "source_classes": ["VOFlyoutManager"],
        "quest_owner": "StatusHUD",
        "menu": format!("{OUTPUT}/{MENU}"),
        "hud": format!("{OUTPUT}/{HUD}"),
        "code_object": "root1.DOModal_mc",
        "files": [],
    });
    let previous = output.join("conversion.json");
    if source_vfs::is_file(&previous) {
        let retained: HashSet<&str> = closure.keys().map(String::as_str).chain([HUD]).collect();
        let old: Value = serde_json::from_slice(&crate::util::named_fs::source::read(&previous)?)
            .map_err(|error| TalesUiError::Invalid(error.to_string()))?;
        for entry in old.get("files").and_then(Value::as_array).into_iter().flatten() {
            let Some(path) = entry.get("path").and_then(Value::as_str) else { continue };
            let candidate = output_data.join(path);
            let is_swf = candidate.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("swf"));
            let name = candidate.file_name().map(|name| name.to_string_lossy().to_lowercase());
            if candidate.parent() == Some(output.as_path())
                && is_swf
                && name.is_some_and(|name| !retained.contains(name.as_str()))
            {
                let _ = std::fs::remove_file(&candidate);
            }
        }
    }
    closure.insert(HUD.to_string(), hud);
    closure.sort_keys();
    let mut files = Vec::new();
    for (name, source) in &closure {
        let converted = swf(remap_menu_fonts(if name == MENU { &movie } else { source }))?;
        crate::util::named_fs::write(output.join(name), &converted)?;
        files.push(json!({
            "path": format!("{OUTPUT}/{name}"),
            "source_sha256": sha256(source),
            "sha256": sha256(&converted),
        }));
    }
    manifest["files"] = Value::Array(files);
    write_manifest(&previous, &manifest, Newline::Crlf)?;
    merge_ui_translations(output_data, &translations)?;
    Ok(manifest)
}

fn fuz_audio(data: &[u8]) -> Result<&[u8]> {
    let invalid = |text: &str| Err(TalesUiError::Invalid(text.into()));
    if data.len() < 12 || &data[..4] != b"FUZE" {
        return invalid("Invalid Daily Ops FUZ header");
    }
    let version = u32::from_le_bytes(data[4..8].try_into().unwrap());
    let lip_size = u32::from_le_bytes(data[8..12].try_into().unwrap()) as usize;
    let audio = data.get(12 + lip_size..).unwrap_or(&[]);
    if version != 1 || audio.len() < 12 || &audio[..4] != b"RIFF" || !matches!(&audio[8..12], b"WAVE" | b"XWMA") {
        return invalid("Daily Ops FUZ has no valid XWM payload");
    }
    if u32::from_le_bytes(audio[4..8].try_into().unwrap()) as usize + 8 != audio.len() {
        return invalid("Daily Ops XWM payload is truncated");
    }
    Ok(audio)
}

pub fn convert_voice(source_root: &Path, output_mod: &Path) -> Result<Value> {
    let invalid = |text: &str| TalesUiError::Invalid(format!("Daily Ops recipe: {text}"));
    let recipe: Value = serde_json::from_str(&resource_text(RECIPE)?).map_err(|e| invalid(&e.to_string()))?;
    let mut topics = Map::new();
    let mut files: Vec<(String, Vec<u8>)> = Vec::new();
    for (topic, variants) in recipe.as_object().ok_or_else(|| invalid("not an object"))? {
        let mut converted = Vec::new();
        for variant in variants.as_array().ok_or_else(|| invalid("variants"))? {
            let info = variant["info"].as_u64().ok_or_else(|| invalid("info"))?;
            let mut clips = Vec::new();
            for number in variant["responses"].as_array().ok_or_else(|| invalid("responses"))? {
                let name = format!("{info:08x}_{number}");
                let raw = crate::util::named_fs::source::read(source_root.join(format!("sound/voice/seventysix.esm/{SPEAKER}/{name}.fuz")))?;
                let path = format!("{VOICE_OUTPUT}/{name}.xwm");
                let audio = fuz_audio(&raw)?.to_vec();
                clips.push(json!({"path": path, "source_sha256": sha256(&raw), "sha256": sha256(&audio)}));
                files.push((path, audio));
            }
            converted.push(json!({"info": info, "clips": clips}));
        }
        topics.insert(topic.clone(), Value::Array(converted));
    }
    let recipe_sha256 = resource_sha256(RECIPE)?;
    let mut voice = Map::new();
    for (topic, variants) in &topics {
        let id: u32 = topic.parse().map_err(|_| invalid("topic id"))?;
        let variants: Vec<Value> = variants
            .as_array()
            .into_iter()
            .flatten()
            .map(|v| json!({"info": form_key(PLUGIN, v["info"].as_u64().unwrap() as u32), "clips": v["clips"]}))
            .collect();
        voice.insert(form_key(PLUGIN, id), json!({"variants": variants}));
    }
    let Value::Object(document) = json!({
        "version": 1,
        "settings": {"speaker": SPEAKER, "recipe_sha256": recipe_sha256},
        "voice": voice,
    }) else {
        unreachable!()
    };
    for (path, data) in &files {
        let target = output_mod.join("data").join(path);
        crate::util::named_fs::create_dir_all(target.parent().unwrap())?;
        crate::util::named_fs::write(target, data)?;
    }
    write_document(FEATURE, PLUGIN, &document, output_mod)?;
    Ok(json!({"version": 1, "speaker": SPEAKER, "topics": topics, "recipe_sha256": recipe_sha256}))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fuz(kind: &[u8; 4]) -> Vec<u8> {
        let mut audio = b"RIFF".to_vec();
        audio.extend_from_slice(&8u32.to_le_bytes());
        audio.extend_from_slice(kind);
        audio.extend_from_slice(b"data");
        let mut out = b"FUZE".to_vec();
        out.extend_from_slice(&1u32.to_le_bytes());
        out.extend_from_slice(&3u32.to_le_bytes());
        out.extend_from_slice(b"lip");
        out.extend(audio);
        out
    }

    #[test]
    fn fuz_payload_is_kept_exactly_and_bad_fuz_is_rejected() {
        for kind in [b"XWMA", b"WAVE"] {
            let data = fuz(kind);
            assert_eq!(fuz_audio(&data).unwrap(), &data[15..]);
        }
        let good = fuz(b"XWMA");
        for data in [&b""[..], &good[..14], &good[..good.len() - 1], &fuz(b"FAIL")[..]] {
            assert!(fuz_audio(data).is_err());
        }
    }
}
