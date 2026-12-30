//! SPECIAL builds menu (`specialbuildsmenu.swf`): the loadout editor shipped with the Regular Perk UI.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde_json::{Value, json};
use swf_native::tag_edit::{RawTags, rebuild, remap_menu_fonts, replace_all, swf_tags, uncompressed, verify_script_only};

use super::common::{ClosureRules, ImportClosure, Newline, menu_translation_keys, read_translate_en, resource_text, write_manifest};
use super::hud_source::{invalid, sprite_tags, swf, tag, u16_at};
use super::shared_art::{embed_lettering_fonts, patch, rebindable_hints};
use super::{Result, TalesUiError};
use crate::catalogs::source::sha256_bytes;
use crate::model::translations::merge_ui_translations;

pub const MENU: &str = "specialbuildsmenu.swf";
const OUTPUT: &str = "Interface/B21/TalesFromAppalachia/SpecialBuilds";
const MENU_CLASS: &str = "SpecialBuilds.SpecialBuildsMenu";
const SHARED_CLASS: &str = "SpecialBuilds.SpecialBuildsShared";
const MODAL_CLASS: &str = "SpecialBuilds.EditSpecialModal";
const CLASS_ONLY_BUTTON_BAR: &str = "Shared.AS3.BSButtonHintBar";
const CLASS_ONLY_IMPORTER: &str = "PerkLibraryImporter";

const DEFINITION_CODES: [u16; 28] = [2, 6, 7, 10, 11, 14, 20, 21, 22, 32, 33, 34, 35, 36, 37, 39, 46, 48, 60, 62, 73, 75, 83, 84, 87, 88, 90, 91];
const TAG_SYMBOL_CLASS: u16 = 76;
const TAG_SPRITE: u16 = 39;
const TAG_PLACE_OBJECT: u16 = 70;
const TAG_EDIT_TEXT: u16 = 37;

const SHARED_KEYS: [&str; 17] = [
    "$UNLOCK", "$SET_ACTIVE", "$EDIT_ACTIVE_PERKS", "$RENAME", "$EDIT_SPECIAL", "$EXIT", "$ACCEPT", "$CANCEL", "$RESET",
    "$EDIT", "$STRENGTH", "$PERCEPTION", "$ENDURANCE", "$CHARISMA", "$INTELLIGENCE", "$AGILITY", "$LUCK",
];
const TRANSLATION_PREFIXES: [&str; 3] = ["$special", "$loadout", "$points_available"];

fn truncated() -> TalesUiError {
    TalesUiError::Invalid("truncated SWF tag".into())
}

/// Class-only placement (PlaceObject2 whose class name is in `symbols`) gets a character id, so
/// older Scaleform players instantiate it.
fn placement(body: &[u8], symbols: &[(&str, u16)]) -> Result<Vec<u8>> {
    let (Some(&first), Some(&flags)) = (body.first(), body.get(1)) else {
        return Err(truncated());
    };
    if flags & 8 == 0 || first & 2 != 0 {
        return Ok(body.to_vec());
    }
    let end = body
        .get(4..)
        .and_then(|rest| rest.iter().position(|&b| b == 0))
        .map(|at| at + 4)
        .ok_or_else(|| TalesUiError::Invalid("unterminated SPECIAL placement name".into()))?;
    let name = std::str::from_utf8(&body[4..end]).map_err(|e| TalesUiError::Invalid(e.to_string()))?;
    let Some((_, id)) = symbols.iter().find(|(symbol, _)| *symbol == name) else {
        return invalid(format!("Unexpected class-only SPECIAL component: {name}"));
    };
    let mut out = vec![first | 2, flags & !8];
    out.extend_from_slice(&body[2..4]);
    out.extend_from_slice(&id.to_le_bytes());
    out.extend_from_slice(&body[end + 1..]);
    Ok(out)
}

fn sprite(payload: &[u8], symbols: &[(&str, u16)]) -> Result<Vec<u8>> {
    let mut out = payload[..payload.len().min(4)].to_vec();
    for (code, body) in sprite_tags(payload)? {
        let body = if code == TAG_PLACE_OBJECT { placement(body, symbols)? } else { body.to_vec() };
        out.extend(tag(code, &body));
    }
    Ok(out)
}

fn symbol_class(payload: &[u8], symbols: &[(&str, u16)]) -> Result<Vec<u8>> {
    let count = u16_at(payload, 0)?
        .checked_add(symbols.len() as u16)
        .ok_or_else(|| TalesUiError::Invalid("SymbolClass count overflows".into()))?;
    let mut out = count.to_le_bytes().to_vec();
    out.extend_from_slice(&payload[2..]);
    for (name, id) in symbols {
        out.extend_from_slice(&id.to_le_bytes());
        out.extend_from_slice(name.as_bytes());
        out.push(0);
    }
    Ok(out)
}

/// Gives the two class-only components character ids (their timelines are emitted as sprite
/// definitions ahead of SymbolClass) and points the perk-slot edit text at the B21 loadout adapter.
fn bind_button_bars(movie: &[u8]) -> Result<Vec<u8>> {
    let movie = swf(uncompressed(movie))?;
    let tags = swf(swf_tags(&movie))?;
    let mut max_id = None;
    for (code, payload) in &tags {
        if DEFINITION_CODES.contains(code) {
            max_id = max_id.max(Some(u16_at(payload, 0)?));
        }
    }
    let next_id = max_id
        .ok_or_else(|| TalesUiError::Invalid("SPECIAL movie has no character definitions".into()))?
        .checked_add(1)
        .ok_or_else(|| TalesUiError::Invalid("SPECIAL character ids overflow".into()))?;
    let symbols = [(CLASS_ONLY_BUTTON_BAR, next_id), (CLASS_ONLY_IMPORTER, next_id + 1)];

    let mut converted: RawTags = Vec::new();
    for (code, payload) in tags {
        let payload = match code {
            TAG_SYMBOL_CLASS => {
                for (_, id) in &symbols {
                    let mut body = Vec::new();
                    for value in [*id, 1, 64, 0] {
                        body.extend_from_slice(&value.to_le_bytes());
                    }
                    converted.push((TAG_SPRITE, body));
                }
                symbol_class(&payload, &symbols)?
            }
            TAG_SPRITE => sprite(&payload, &symbols)?,
            TAG_PLACE_OBJECT => placement(&payload, &symbols)?,
            TAG_EDIT_TEXT => replace_all(&payload, b"$SPECIAL_LOADOUTS_SLOTPURCHASE", b"$B21_TFA_AddLoadout"),
            _ => payload,
        };
        converted.push((code, payload));
    }
    swf(rebuild(&movie, &converted))
}

fn patch_constructor(movie: &[u8]) -> Result<Vec<u8>> {
    let pattern = json!([["callpropvoid", "setTextAutoSize", 2]]);
    let replacement = json!([["keep", 0], ["getlocal", 0], ["callpropvoid", "B21Initialize", 0]]);
    patch(movie, MENU_CLASS, "$constructor", pattern, replacement, 1)
}

pub fn convert(source_root: &Path, output_data: &Path) -> Result<Value> {
    let interface = source_root.join("interface");
    let closure = ImportClosure::walk(
        &interface,
        &[MENU],
        &ClosureRules {
            unsupported: "Unsupported SPECIAL UI import",
            missing: "Missing SPECIAL UI dependency",
            missing_shows_path: false,
            reject_colon: false,
        },
    )?;
    let menu = closure
        .get(MENU)
        .ok_or_else(|| TalesUiError::NotFound(format!("Missing SPECIAL UI dependency: {MENU}")))?;
    let dependencies: Vec<Vec<u8>> = closure.movies.values().cloned().collect();

    let shared = resource_text("special_builds/Shared.as")?;
    let movie = swf(swf_native::replace_as3_classes(
        menu,
        &BTreeMap::from([(SHARED_CLASS.to_string(), shared)]),
        &dependencies,
    ))?;
    let movie = swf(swf_native::augment_as3_classes(
        &movie,
        &BTreeMap::from([
            (MENU_CLASS.to_string(), resource_text("special_builds/Bridge.as")?),
            (MODAL_CLASS.to_string(), resource_text("special_builds/EditBridge.as")?),
        ]),
        &dependencies,
    ))?;
    let movie = rebindable_hints(&patch_constructor(&movie)?)?;
    swf(verify_script_only(menu, &movie))?;
    let movie = bind_button_bars(&movie)?;

    let output = output_data.join(OUTPUT);
    crate::util::named_fs::create_dir_all(&output)?;
    let mut names: Vec<&String> = closure.movies.keys().collect();
    names.sort();
    let mut files = Vec::new();
    for name in names {
        let source = &closure.movies[name];
        let input = if name.as_str() == MENU { &movie } else { source };
        let mut converted = swf(remap_menu_fonts(input))?;
        if let Some(fonts) = closure.get("fonts_en.swf") {
            converted = embed_lettering_fonts(&converted, fonts)?;
        }
        crate::util::named_fs::write(output.join(name), &converted)?;
        files.push(json!({
            "path": format!("{OUTPUT}/{name}"),
            "source_sha256": sha256_bytes(source),
            "sha256": sha256_bytes(&converted),
        }));
    }
    let manifest = json!({"schema_version": 1, "menu": format!("{OUTPUT}/{MENU}"), "files": files});
    write_manifest(&output.join("conversion.json"), &manifest, Newline::Crlf)?;

    let mut keys: BTreeSet<String> = SHARED_KEYS.iter().map(|key| key.to_lowercase()).collect();
    keys.extend(menu_translation_keys(&dependencies)?);
    let lines: Vec<String> = read_translate_en(&interface)?
        .into_iter()
        .filter(|line| {
            let lower = line.to_lowercase();
            let key = lower.split('\t').next().unwrap_or_default();
            keys.contains(key) || TRANSLATION_PREFIXES.iter().any(|prefix| lower.starts_with(*prefix))
        })
        .collect();
    merge_ui_translations(output_data, &lines)?;
    Ok(manifest)
}

#[cfg(test)]
mod tests {
    use super::*;
    use swf_native::container::{Signature, assemble};

    fn movie(tags: &[(u16, Vec<u8>)]) -> Vec<u8> {
        let mut body = b"\x08\x00\x00\x1e\x01\x00".to_vec();
        for (code, data) in tags {
            body.extend(tag(*code, data));
        }
        body.extend_from_slice(&[0, 0]);
        assemble(Signature::Zlib, 0x25, &body).unwrap()
    }

    fn contains(haystack: &[u8], needle: &[u8]) -> bool {
        haystack.windows(needle.len()).any(|window| window == needle)
    }

    #[test]
    fn class_only_components_receive_timelines_without_changing_placement() {
        let placement_body = b"\x24\x08\x04\x00Shared.AS3.BSButtonHintBar\0matrix-and-name".to_vec();
        let mut sprite_body = b"\x08\x00\x01\x00".to_vec();
        sprite_body.extend(tag(70, &placement_body));
        sprite_body.extend_from_slice(&[0, 0]);
        let source = movie(&[
            (2, b"\x07\x00art".to_vec()),
            (39, sprite_body),
            (37, b"\x06\x00<P>$SPECIAL_LOADOUTS_SLOTPURCHASE</P>\0".to_vec()),
            (76, b"\x01\x00\x00\x00SpecialBuilds.SpecialBuildsMenu\0".to_vec()),
        ]);

        let tags = swf_tags(&bind_button_bars(&source).unwrap()).unwrap();
        assert_eq!(tags[0], (2, b"\x07\x00art".to_vec()));
        let sprite = &tags.iter().find(|(code, _)| *code == 39).unwrap().1;
        let size = u32::from_le_bytes(sprite[6..10].try_into().unwrap()) as usize;
        assert_eq!(&sprite[10..10 + size], b"\x26\x00\x04\x00\x09\x00matrix-and-name");
        let edit = &tags.iter().find(|(code, _)| *code == 37).unwrap().1;
        assert_eq!(edit, b"\x06\x00<P>$B21_TFA_AddLoadout</P>\0");
        let symbols = &tags.iter().find(|(code, _)| *code == 76).unwrap().1;
        assert!(symbols.starts_with(b"\x03\x00\x00\x00SpecialBuilds.SpecialBuildsMenu\0"));
        assert!(contains(symbols, b"\x09\x00Shared.AS3.BSButtonHintBar\0"));
        assert!(contains(symbols, b"\x0a\x00PerkLibraryImporter\0"));
    }
}
