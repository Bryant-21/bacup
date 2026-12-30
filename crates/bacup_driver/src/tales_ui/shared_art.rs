use std::collections::{BTreeMap, BTreeSet};

use indexmap::IndexMap;
use serde_json::{Map, Value, json};
use swf_native::container::{Signature, assemble, decompress};
use swf_native::shapes::{ShapeRecord, parse_shape_records};
use swf_native::tag_edit::{rebuild, swf_tags, uncompressed, verify_script_only};
use swf_native::types::BitReader;

use super::common::{resource_bytes, resource_text};
use super::hud_source::{empty_hud_timeline, invalid, swf, u16_at};
use super::ui_contract::{render_as3_template, resolve_numbered_name};
use super::{Result, TalesUiError};
use crate::catalogs::source::Plugin;

pub const LIST: &str = "Shared.AS3.BSScrollingList";
const ICONS: &str = "shared/inventory_icons";

fn truncated() -> TalesUiError {
    TalesUiError::Invalid("truncated SWF tag".into())
}

fn u32_at(data: &[u8], at: usize) -> Result<u32> {
    data.get(at..at + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])).ok_or_else(truncated)
}

/// Outline commands of the requested glyphs in `$MAIN_Font`, normalised to the glyph height.
pub fn bonus_icons(fonts: &[u8], glyphs: &[(&str, &str)]) -> Result<Value> {
    let symbols = swf(swf_native::list_symbols(fonts))?;
    let Some(font_id) = symbols.iter().find(|(_, name)| name == "$MAIN_Font").map(|(id, _)| *id) else {
        return Ok(json!({}));
    };
    let mut font = None;
    for (code, payload) in swf(swf_tags(fonts))? {
        if matches!(code, 48 | 75) && u16_at(&payload, 0)? == font_id {
            font = Some(payload);
            break;
        }
    }
    let Some(font) = font else { return Ok(json!({})) };
    let flags = *font.get(2).ok_or_else(truncated)?;
    let count_at = 5 + *font.get(4).ok_or_else(truncated)? as usize;
    let count = u16_at(&font, count_at)? as usize;
    let start = count_at + 2;
    let wide_offsets = flags & 8 != 0;
    let step = if wide_offsets { 4 } else { 2 };
    let offset = |index: usize| -> Result<usize> {
        let at = start + index * step;
        Ok(if wide_offsets { u32_at(&font, at)? as usize } else { u16_at(&font, at)? as usize })
    };
    let codes_at = start + offset(count)?;
    let mut codes = Vec::with_capacity(count);
    for index in 0..count {
        codes.push(if flags & 4 != 0 {
            u16_at(&font, codes_at + index * 2)? as u32
        } else {
            *font.get(codes_at + index).ok_or_else(truncated)? as u32
        });
    }
    let mut result = Map::new();
    for (name, glyph) in glyphs {
        let mut chars = glyph.chars();
        let (Some(only), None) = (chars.next(), chars.next()) else { continue };
        let Some(index) = codes.iter().position(|code| *code == only as u32) else { continue };
        let shape = font.get(start + offset(index)?..start + offset(index + 1)?).ok_or_else(truncated)?;
        let mut reader = BitReader::new(shape);
        let fill_bits = swf(reader.read_ubits(4))? as u32;
        let line_bits = swf(reader.read_ubits(4))? as u32;
        let records = swf(parse_shape_records(&mut reader, fill_bits, line_bits, 1))?;
        let (mut x, mut y) = (0i64, 0i64);
        let mut commands: Vec<(i64, Vec<i64>)> = Vec::new();
        let mut points: Vec<(i64, i64)> = Vec::new();
        for record in &records {
            match record {
                ShapeRecord::Style(change) if change.has_move() => {
                    x = change.move_x.unwrap_or(0);
                    y = change.move_y.unwrap_or(0);
                    commands.push((0, vec![x, y]));
                    points.push((x, y));
                }
                ShapeRecord::Straight { dx, dy } => {
                    (x, y) = (x + dx, y + dy);
                    commands.push((1, vec![x, y]));
                    points.push((x, y));
                }
                ShapeRecord::Curved { cx, cy, ax, ay } => {
                    let (control_x, control_y) = (x + cx, y + cy);
                    (x, y) = (control_x + ax, control_y + ay);
                    commands.push((2, vec![control_x, control_y, x, y]));
                    points.extend([(control_x, control_y), (x, y)]);
                }
                _ => {}
            }
        }
        if points.is_empty() {
            continue;
        }
        let left = points.iter().map(|p| p.0).min().unwrap_or(0);
        let top = points.iter().map(|p| p.1).min().unwrap_or(0);
        let width = points.iter().map(|p| p.0).max().unwrap_or(0) - left;
        let height = points.iter().map(|p| p.1).max().unwrap_or(0) - top;
        if width == 0 || height == 0 {
            continue;
        }
        let rows: Vec<Value> = commands
            .into_iter()
            .map(|(kind, coordinates)| {
                let mut row = vec![Value::from(kind)];
                for pair in coordinates.chunks(2) {
                    row.push(Value::from((pair[0] - left) as f64 / height as f64));
                    row.push(Value::from((pair[1] - top) as f64 / height as f64));
                }
                Value::Array(row)
            })
            .collect();
        result.insert((*name).to_string(), json!({"width": width as f64 / height as f64, "commands": rows}));
    }
    Ok(Value::Object(result))
}

pub fn inventory_icon_catalog() -> Result<Vec<Value>> {
    let catalog: Value = serde_json::from_str(&resource_text(&format!("{ICONS}/catalog.json"))?)
        .map_err(|e| TalesUiError::Invalid(format!("inventory icon catalog: {e}")))?;
    catalog["icons"]
        .as_array()
        .cloned()
        .ok_or_else(|| TalesUiError::Invalid("inventory icon catalog has no icons".into()))
}

fn icon_name(icon: &Value) -> Result<&str> {
    icon["name"].as_str().ok_or_else(|| TalesUiError::Invalid("inventory icon without a name".into()))
}

pub fn glyph_class(name: &str) -> String {
    if name == "powerarmor" {
        return "B21GlyphPowerArmor".into();
    }
    let mut chars = name.chars();
    let head: String = chars.next().map(|c| c.to_uppercase().collect()).unwrap_or_default();
    format!("B21Glyph{head}{}", chars.as_str())
}

/// The inventory glyph sprites as a stand-alone SWF (zlib container).
pub fn icon_library() -> Result<Vec<u8>> {
    let icons = inventory_icon_catalog()?;
    let directory = tempfile::tempdir()?;
    let mut shapes = Vec::new();
    let mut sprites = Vec::new();
    let mut exports = Vec::new();
    for (index, icon) in icons.iter().enumerate() {
        let name = icon_name(icon)?;
        crate::util::named_fs::write(directory.path().join(format!("{name}.svg")), resource_bytes(&format!("{ICONS}/{name}.svg"))?)?;
        shapes.push(json!({"id": 1 + index, "svg": format!("{name}.svg")}));
        sprites.push(json!({"id": 1001 + index, "frames": [{"place": [{"depth": 1, "character": 1 + index}]}]}));
        exports.push(json!({"character": 1001 + index, "class": glyph_class(name)}));
    }
    let project = json!({
        "canvas": [32, 32], "version": 14, "fps": 30, "background": "#000000",
        "shapes": shapes, "sprites": sprites, "exports": exports,
    });
    let document = swf(swf_native::project::build_document(&project, directory.path()))?;
    swf(swf_native::writer::write_swf(&document, None))
}

pub fn inject_inventory_icons(movie: &[u8]) -> Result<Vec<u8>> {
    let names = inventory_icon_catalog()?
        .iter()
        .map(|icon| icon_name(icon).map(glyph_class))
        .collect::<Result<Vec<_>>>()?;
    let library = icon_library()?;
    let injected = swf(uncompressed(&swf(swf_native::inject_symbols_into(&library, movie, &names))?))?;
    let mut tags = swf(swf_tags(&injected))?;
    let at = tags
        .iter()
        .position(|(code, _)| matches!(code, 76 | 82))
        .ok_or_else(|| TalesUiError::Invalid("injected movie has no script or symbol tag".into()))?;
    let scripts: Vec<_> = swf(swf_tags(&swf(uncompressed(&library))?))?
        .into_iter()
        .filter(|(code, _)| *code == 82)
        .collect();
    tags.splice(at..at, scripts);
    swf(rebuild(&injected, &tags))
}

fn disassemble(movie: &[u8], class: &str, method: Option<&str>) -> Result<Vec<Value>> {
    let text = swf(swf_native::abc_disassemble(movie, class, method))?;
    serde_json::from_str(&text).map_err(|e| TalesUiError::Invalid(format!("abc disassembly: {e}")))
}

pub(crate) fn patch(movie: &[u8], class: &str, method: &str, pattern: Value, replacement: Value, expected: usize) -> Result<Vec<u8>> {
    swf(swf_native::patch_as3_method(movie, class, method, &pattern.to_string(), &replacement.to_string(), expected))
}

fn augment(movie: &[u8], class: &str, source: String) -> Result<Vec<u8>> {
    swf(swf_native::augment_as3_classes(movie, &BTreeMap::from([(class.to_string(), source)]), &[]))
}

const HINT_DATA: &str = "Shared.AS3.BSButtonHintData";

/// Every FO76 button hint remembers its default key so the menu's `B21SetKeys` can show the player's Tales hotkeys.
pub fn rebindable_hints(movie: &[u8]) -> Result<Vec<u8>> {
    let movie = augment(movie, HINT_DATA, resource_text("shared/B21HintKeys.as")?)?;
    patch(
        &movie,
        HINT_DATA,
        "$constructor",
        json!([["initproperty", "_isWarning"]]),
        json!([["keep", 0], ["getlocal", 0], ["callpropvoid", "B21Track", 0]]),
        1,
    )
}

/// Route a stock FO4 inventory list through the B21 adapter and add the glyph library.
pub fn patch_inventory_list(movie: &[u8], item_lock_source: Option<&[u8]>) -> Result<Vec<u8>> {
    if !swf(swf_native::abc_class_names(movie))?.iter().any(|name| name == LIST) {
        return Ok(movie.to_vec());
    }
    if disassemble(movie, LIST, None)?.iter().any(|row| row["method"] == "B21GetSource") {
        return invalid("Inventory adapter already present; rebuild from the stock movie");
    }
    let helpers = ["B21InventoryRules", "B21InventoryIcon", "B21InventoryControls"]
        .iter()
        .map(|name| resource_text(&format!("shared/{name}.as")))
        .collect::<Result<Vec<_>>>()?;
    let helper = swf(swf_native::compile_as3_do_abc(&helpers))?;
    let flat = swf(uncompressed(movie))?;
    let mut tags = swf(swf_tags(&flat))?;
    let first_script = tags
        .iter()
        .position(|(code, _)| *code == 82)
        .ok_or_else(|| TalesUiError::Invalid("inventory movie has no script tag".into()))?;
    tags.insert(first_script, (82, helper));
    let mut patched = augment(&swf(rebuild(&flat, &tags))?, LIST, resource_text("shared/B21InventoryList.as")?)?;
    if swf(swf_native::abc_class_names(&patched))?.iter().any(|name| name == "InvListEntry") {
        patched = augment(&patched, "InvListEntry", resource_text("shared/B21InventoryEntry.as")?)?;
    }
    patched = patch(&patched, LIST, "onItemPress",
        json!([["callpropvoid", "dispatchEvent", 1]]), json!([["callpropvoid", "B21DispatchPress", 1]]), 2)?;
    if swf(swf_native::abc_class_names(&patched))?.iter().any(|name| name == "ContainerMenu") {
        patched = patch(&patched, "ContainerMenu", "onAccept",
            json!([["callpropvoid", "dispatchEvent", 1]]), json!([["callpropvoid", "B21DispatchPress", 1]]), 1)?;
    }
    patched = patch(&patched, LIST, "get selectedIndex",
        json!([["getproperty", "iSelectedIndex"]]), json!([["callproperty", "B21GetSelectedIndex", 0]]), 1)?;
    patched = patch(&patched, LIST, "set selectedIndex",
        json!([["callpropvoid", "doSetSelectedIndex", 1]]), json!([["callpropvoid", "B21SelectEngineIndex", 1]]), 1)?;
    patched = patch(&patched, LIST, "get entryList",
        json!([["getproperty", "EntriesA"]]), json!([["callproperty", "B21GetSource", 0]]), 1)?;
    patched = patch(&patched, LIST, "set entryList",
        json!([["getlocal", 0], ["getlocal", 1]]),
        json!([["getlocal", 0], ["getlocal", 0], ["getlocal", 1], ["callproperty", "B21SetSource", 1]]), 1)?;
    patched = patch(&patched, LIST, "InvalidateData",
        json!([["getlocal", 0], ["getproperty", "_filterer"], ["getlocal", 0], ["getproperty", "EntriesA"], ["setproperty", "filterArray"]]),
        json!([["getlocal", 0], ["callpropvoid", "B21Reproject", 0], ["keep", 0], ["keep", 1], ["keep", 2], ["keep", 3], ["keep", 4]]), 1)?;
    patched = patch(&patched, LIST, "InvalidateData",
        json!([["getlocal", 0], ["callpropvoid", "UpdateList", 0]]),
        json!([["keep", 0], ["keep", 1], ["getlocal", 0], ["callpropvoid", "B21FinishProjection", 0]]), 1)?;
    for method in ["SetFocusUnderMouse", "moveSelectionUp", "moveSelectionDown"] {
        let bodies = disassemble(&patched, LIST, Some(method))?;
        for (operation, instruction) in [
            ("getproperty", "GetProperty selectedIndex"),
            ("setproperty", "SetProperty selectedIndex"),
            ("initproperty", "InitProperty selectedIndex"),
        ] {
            let count = bodies
                .iter()
                .flat_map(|body| body["code"].as_array().into_iter().flatten())
                .filter(|line| line.as_str().is_some_and(|line| line.contains(instruction)))
                .count();
            if count > 0 {
                patched = patch(&patched, LIST, method,
                    json!([[operation, "selectedIndex"]]), json!([[operation, "B21ViewIndex"]]), count)?;
            }
        }
    }
    if swf(swf_native::abc_class_names(&patched))?.iter().any(|name| name == "Pipboy_InvPage") {
        patched = patch(&patched, "Pipboy_InvPage", "onPipboyChangeEvent",
            json!([["getproperty", "filterer"], ["getlocal", 1], ["getproperty", "DataObj"], ["getproperty", "InvSelectedItems"]]),
            json!([["keep", 1], ["keep", 2], ["keep", 3]]), 1)?;
        patched = patch(&patched, "Pipboy_InvPage", "onPipboyChangeEvent",
            json!([["callproperty", "ClampIndex", 1]]), json!([["callproperty", "B21ClampNativeIndex", 1]]), 1)?;
    }
    swf(verify_script_only(movie, &patched))?;
    let patched = inject_inventory_icons(&patched)?;
    let Some(lock_source) = item_lock_source else { return Ok(patched) };
    if !swf(swf_native::abc_class_names(&patched))?.iter().any(|name| name == "InvListEntry") {
        return Ok(patched);
    }
    let symbols = swf(swf_native::list_symbols(lock_source))?;
    let symbol = resolve_numbered_name(
        symbols.iter().map(|(_, name)| name.as_str()),
        "NewPipboy_InvPage_fla.ItemLock_Icon_",
        "Pip-Boy item lock icon",
    )?;
    let injected = swf(swf_native::inject_symbols_renamed_into(
        lock_source,
        &patched,
        &[(symbol, "B21ItemLockIcon".to_string())],
    ))?;
    let flat = swf(uncompressed(&injected))?;
    let mut tags = swf(swf_tags(&flat))?;
    let at = tags
        .iter()
        .position(|(code, _)| matches!(code, 76 | 82))
        .ok_or_else(|| TalesUiError::Invalid("inventory movie has no script or symbol tag".into()))?;
    tags.insert(at, (82, swf(swf_native::build_movieclip_class_doabc(&["B21ItemLockIcon".to_string()]))?));
    swf(rebuild(&flat, &tags))
}

/// A symbol library of `source`'s sprites under `aliases` (or `B21_WorkshopArt_<id>`), and the
/// source-name to export-name map.
pub fn art_library(source: &[u8], aliases: Option<&BTreeMap<String, String>>) -> Result<(Vec<u8>, IndexMap<String, String>)> {
    let symbols: Vec<_> = swf(swf_native::list_symbols(source))?.into_iter().filter(|(character, _)| *character != 0).collect();
    let mut names: IndexMap<String, String> = IndexMap::new();
    for (character, name) in &symbols {
        let alias = aliases.and_then(|map| map.get(name)).cloned().unwrap_or_else(|| format!("B21_WorkshopArt_{character}"));
        names.insert(name.clone(), alias);
    }
    let empty = empty_hud_timeline(source)?;
    let mut tags: Vec<_> = swf(swf_tags(&empty))?
        .into_iter()
        .filter(|(code, _)| !matches!(code, 0 | 1 | 72 | 76 | 82))
        .collect();
    let export_names: Vec<String> = names.values().cloned().collect();
    let mut symbol_class = (names.len() as u16).to_le_bytes().to_vec();
    for (character, name) in &symbols {
        symbol_class.extend_from_slice(&character.to_le_bytes());
        symbol_class.extend_from_slice(names[name].as_bytes());
        symbol_class.push(0);
    }
    tags.push((82, swf(swf_native::build_movieclip_class_doabc(&export_names))?));
    tags.push((76, symbol_class));
    tags.push((1, Vec::new()));
    tags.push((0, Vec::new()));
    Ok((swf(rebuild(&empty, &tags))?, names))
}

/// Embeds `$KiddieCocktails`, `$BRODY` and `$Futura_bold` from `fonts` and binds the movie's text fields by id.
pub fn embed_lettering_fonts(movie: &[u8], fonts: &[u8]) -> Result<Vec<u8>> {
    const ALIASES: [(&[u8], &[u8]); 3] = [
        (b"$KiddieCocktails", b"Kiddie Cocktails"),
        (b"$BRODY", b"Brody"),
        (b"$Futura_bold", b"Futura-CondensedBold"),
    ];
    let tags = swf(swf_tags(movie))?;
    let mut definitions: BTreeMap<Vec<u8>, Vec<u8>> = BTreeMap::new();
    for (code, payload) in swf(swf_tags(fonts))? {
        if code == 75 {
            let length = *payload.get(4).ok_or_else(truncated)? as usize;
            let name = payload.get(5..5 + length).ok_or_else(truncated)?;
            let end = name.iter().rposition(|b| *b != 0).map_or(0, |at| at + 1);
            definitions.insert(name[..end].to_vec(), payload);
        }
    }
    let mut used: BTreeSet<u16> =
        tags.iter().filter(|(_, p)| p.len() >= 2).map(|(_, p)| u16::from_le_bytes([p[0], p[1]])).collect();
    let mut embedded: BTreeMap<&[u8], u16> = BTreeMap::new();
    let mut converted: Vec<(u16, Vec<u8>)> = Vec::new();
    for (code, mut payload) in tags {
        if code == 37 {
            let rect_bits = *payload.get(2).ok_or_else(truncated)? >> 3;
            let offset = 2 + (5 + 4 * rect_bits as usize).div_ceil(8);
            let flags = u16_at(&payload, offset)?;
            let start = offset + 2 + if flags & 1 != 0 { 2 } else { 0 };
            let end = if flags & 0x8000 != 0 {
                start
                    + payload
                        .get(start..)
                        .and_then(|rest| rest.iter().position(|b| *b == 0))
                        .ok_or_else(|| TalesUiError::Invalid("unterminated text field".into()))?
            } else {
                start
            };
            let alias = payload.get(start..end).ok_or_else(truncated)?;
            if let Some((key, font_name)) = ALIASES.iter().find(|(key, _)| *key == alias) {
                if !embedded.contains_key(key) {
                    let font = definitions.get(*font_name).ok_or_else(|| {
                        TalesUiError::Invalid(format!("Missing lettering font {}", String::from_utf8_lossy(font_name)))
                    })?;
                    let font_id = (1..=65535u16)
                        .rev()
                        .find(|value| !used.contains(value))
                        .ok_or_else(|| TalesUiError::Invalid("no free character id".into()))?;
                    used.insert(font_id);
                    embedded.insert(key, font_id);
                    let mut definition = font_id.to_le_bytes().to_vec();
                    definition.extend_from_slice(&font[2..]);
                    converted.push((75, definition));
                }
                // FO4 has no mapping for these aliases. Bind the source glyphs by ID.
                let mut bound = payload[..offset].to_vec();
                bound.extend_from_slice(&((flags & !0x8000) | 0x101).to_le_bytes());
                bound.extend_from_slice(&embedded[key].to_le_bytes());
                bound.extend_from_slice(&payload[end + 1..]);
                payload = bound;
            }
        }
        converted.push((code, payload));
    }
    if embedded.is_empty() {
        return Ok(movie.to_vec());
    }
    let rebuilt = swf(rebuild(&swf(uncompressed(movie))?, &converted))?;
    if movie.starts_with(b"CWS") {
        let flat = swf(decompress(&rebuilt))?;
        return swf(assemble(Signature::Zlib, flat.version, &flat.body));
    }
    Ok(rebuilt)
}

/// `{keyword editor id: icon name}` of every FO76 `UIIconLinkageName` keyword, sorted by editor id.
pub fn read_icon_keywords(plugin: &Plugin) -> Result<BTreeMap<String, String>> {
    let mut icons = BTreeMap::new();
    for row in plugin.index_rows("KYWD")? {
        let record = plugin.authoring_record(row.4)?.unwrap_or(Value::Null);
        let mut fields = Map::new();
        for field in record["fields"].as_array().into_iter().flatten().filter_map(Value::as_object) {
            fields.extend(field.iter().map(|(key, value)| (key.clone(), value.clone())));
        }
        if let (Some("UIIconLinkageName"), Some(icon), Some(editor_id)) = (
            fields.get("Type").and_then(Value::as_str),
            fields.get("IconName").and_then(Value::as_str),
            record["eid"].as_str(),
        ) && !icon.is_empty()
        {
            icons.insert(editor_id.to_string(), icon.to_string());
        }
    }
    if icons.is_empty() {
        return invalid(format!("No favorites icon-link keywords found in {}", plugin.path.display()));
    }
    Ok(icons)
}

/// Keep the keywords whose icon the radial artwork exports (`symbols`), renaming FO76's `NukaMineIcon`.
pub fn resolve_icon_keywords(
    source_keywords: &BTreeMap<String, String>,
    symbols: &BTreeSet<String>,
) -> BTreeMap<String, String> {
    source_keywords
        .iter()
        .map(|(name, icon)| (name.clone(), if icon == "NukaMineIcon" { "NukeMineIcon".to_string() } else { icon.clone() }))
        .filter(|(_, icon)| symbols.contains(icon))
        .collect()
}

pub fn render_icon_resolver(script: &str, icon_keywords: &BTreeMap<String, String>) -> Result<String> {
    // shortcut: keywords and icons are ASCII identifiers, so serde_json's escaping equals json.dumps.
    let table = icon_keywords
        .iter()
        .map(|(name, icon)| format!("{}: {}", Value::from(name.as_str()), Value::from(icon.as_str())))
        .collect::<Vec<_>>()
        .join(", ");
    let resolver = resource_text("favorites/ResolveIcon.as")?;
    render_as3_template(
        script,
        &[("/* BACUP_ICON_KEYWORDS */", &table), ("/* BACUP_ICON_RESOLVER */", &resolver)],
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nuka_mine_alias_resolves_only_exported_icons() {
        let keywords = BTreeMap::from([
            ("A".to_string(), "NukaMineIcon".to_string()),
            ("B".to_string(), "Other".to_string()),
        ]);
        let symbols = BTreeSet::from(["NukeMineIcon".to_string()]);
        assert_eq!(
            resolve_icon_keywords(&keywords, &symbols),
            BTreeMap::from([("A".to_string(), "NukeMineIcon".to_string())])
        );
    }
}
