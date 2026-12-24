//! Raw-tag helpers shared by the Tales HUD converters.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::LazyLock;

use indexmap::IndexMap;
use regex::Regex;
use serde_json::{Map, Value, json};
use swf_native::container::decompress;
use swf_native::shapes::ShapeRecord;
use swf_native::tag_edit::{self, RawTags};
use swf_native::tags::{DefineShapeTag, PlaceObject2};

use super::ui_contract::resolve_numbered_name;
use super::{Result, TalesUiError};

pub const SHAPES: [u16; 6] = [2, 22, 32, 83, 46, 84];
pub const SPRITE: u16 = 39;
pub const EDIT_TEXT: u16 = 37;
/// CSMTextSettings and DefineScalingGrid: each starts with the character id it describes.
pub const COMPANIONS: [u16; 2] = [74, 78];
pub const SYMBOL_CLASS: u16 = 76;

pub type Tags = RawTags;
pub type SymbolIds = IndexMap<String, u16>;
pub type Frame = IndexMap<String, PlaceObject2>;

static VALUE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"value: (\d+)").unwrap());
static PAREN_COUNT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\((\d+)\)").unwrap());
static CALL_PROP_VOID: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^CallPropVoid (.*) \((\d+)\)$").unwrap());
static FRAME_METHOD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^HUDMenu_fla.frame(\d+)$").unwrap());

pub(crate) fn invalid<T>(message: impl Into<String>) -> Result<T> {
    Err(TalesUiError::Invalid(message.into()))
}

pub(crate) fn swf<T>(result: std::result::Result<T, String>) -> Result<T> {
    result.map_err(TalesUiError::Swf)
}

pub(crate) fn byte(buffer: &[u8], at: usize) -> Result<u8> {
    buffer.get(at).copied().map_or_else(|| invalid("index out of range"), Ok)
}

pub(crate) fn u16_at(buffer: &[u8], at: usize) -> Result<u16> {
    match buffer.get(at..at + 2) {
        Some(b) => Ok(u16::from_le_bytes([b[0], b[1]])),
        None => invalid("unpack requires a longer buffer"),
    }
}

pub(crate) fn nul_from(buffer: &[u8], from: usize) -> Result<usize> {
    buffer
        .get(from..)
        .and_then(|rest| rest.iter().position(|&b| b == 0))
        .map(|at| from + at)
        .map_or_else(|| invalid("subsection not found"), Ok)
}

pub(crate) fn tail(buffer: &[u8], from: usize) -> &[u8] {
    buffer.get(from..).unwrap_or(&[])
}

pub(crate) fn rect_len(body: &[u8]) -> Result<usize> {
    Ok((5 + 4 * (byte(body, 0)? >> 3) as usize).div_ceil(8))
}

pub(crate) fn frame_header_len(body: &[u8]) -> Result<usize> {
    Ok(rect_len(body)? + 4)
}

pub(crate) fn fws_movie(version_from: &[u8], body: &[u8]) -> Vec<u8> {
    let mut movie = b"FWS".to_vec();
    movie.push(version_from[3]);
    movie.extend_from_slice(&((body.len() + 8) as u32).to_le_bytes());
    movie.extend_from_slice(body);
    movie
}

pub(crate) fn frame_labels(payload: &[u8]) -> Result<Vec<(usize, String)>> {
    let (mut found, mut frame) = (Vec::new(), 0);
    for (code, body) in sprite_tags(payload)? {
        if code == 43 {
            let end = body.iter().position(|&b| b == 0).unwrap_or(body.len());
            found.push((frame, String::from_utf8_lossy(&body[..end]).into_owned()));
        } else if code == 1 {
            frame += 1;
        }
    }
    Ok(found)
}

pub(crate) fn walk_characters(
    roots: impl IntoIterator<Item = u16>,
    mut children: impl FnMut(u16) -> Result<Vec<u16>>,
) -> Result<BTreeSet<u16>> {
    let (mut seen, mut pending) = (BTreeSet::new(), roots.into_iter().collect::<Vec<_>>());
    while let Some(character) = pending.pop() {
        if seen.insert(character) {
            pending.extend(children(character)?);
        }
    }
    Ok(seen)
}

fn py_list<T: std::fmt::Display>(items: impl IntoIterator<Item = T>, quote: bool) -> String {
    let rows: Vec<String> = items
        .into_iter()
        .map(|item| if quote { format!("'{item}'") } else { item.to_string() })
        .collect();
    format!("[{}]", rows.join(", "))
}

pub fn tag(code: u16, payload: &[u8]) -> Vec<u8> {
    let mut out = ((code << 6) | 63).to_le_bytes().to_vec();
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(payload);
    out
}

pub(crate) fn symbol_class_entries(payload: &[u8]) -> Result<Vec<(u16, &[u8])>> {
    let (mut entries, mut offset) = (Vec::new(), 2);
    for _ in 0..u16_at(payload, 0)? {
        let character = u16_at(payload, offset)?;
        let end = nul_from(payload, offset + 2)?;
        entries.push((character, &payload[offset + 2..end]));
        offset = end + 1;
    }
    Ok(entries)
}

pub(crate) fn symbol_class_payload<'a>(entries: impl IntoIterator<Item = (u16, &'a [u8])>) -> Vec<u8> {
    let entries: Vec<_> = entries.into_iter().collect();
    let mut payload = (entries.len() as u16).to_le_bytes().to_vec();
    for (character, name) in entries {
        payload.extend_from_slice(&character.to_le_bytes());
        payload.extend_from_slice(name);
        payload.push(0);
    }
    payload
}

pub fn symbol_ids(tags: &[(u16, Vec<u8>)]) -> Result<SymbolIds> {
    let mut ids = SymbolIds::new();
    for (code, payload) in tags {
        if *code != SYMBOL_CLASS {
            continue;
        }
        for (character, name) in symbol_class_entries(payload)? {
            let name = String::from_utf8(name.to_vec()).map_err(|error| TalesUiError::Invalid(error.to_string()))?;
            ids.insert(name, character);
        }
    }
    Ok(ids)
}

pub fn sprite_tags(payload: &[u8]) -> Result<Vec<(u16, &[u8])>> {
    let mut entries = Vec::new();
    let mut offset = 4;
    while offset < payload.len() {
        let header = u16_at(payload, offset)?;
        offset += 2;
        let (code, mut size) = (header >> 6, (header & 63) as usize);
        if size == 63 {
            let long = payload.get(offset..offset + 4).map_or_else(|| invalid("unpack requires a longer buffer"), Ok)?;
            size = u32::from_le_bytes([long[0], long[1], long[2], long[3]]) as usize;
            offset += 4;
        }
        let start = offset.min(payload.len());
        entries.push((code, &payload[start..(offset + size).min(payload.len())]));
        offset += size;
    }
    Ok(entries)
}

pub fn placed_characters(sprite: &[u8]) -> Result<BTreeSet<u16>> {
    let mut characters = BTreeSet::new();
    for (code, body) in sprite_tags(sprite)? {
        match code {
            26 if byte(body, 0)? & 0x02 != 0 => {
                characters.insert(u16_at(body, 3)?);
            }
            70 if byte(body, 0)? & 0x02 != 0 => {
                let mut at = 4;
                if byte(body, 1)? & 0x18 != 0 {
                    at = nul_from(body, at)? + 1;
                }
                characters.insert(u16_at(body, at)?);
            }
            4 => {
                characters.insert(u16_at(body, 0)?);
            }
            _ => {}
        }
    }
    Ok(characters)
}

fn edit_text_embeds_font(payload: &[u8]) -> Result<bool> {
    let bounds = (5 + 4 * (byte(payload, 2)? >> 3) as usize).div_ceil(8);
    Ok(byte(payload, 2 + bounds)? & 0x01 != 0)
}

pub fn closure(tags: &[(u16, Vec<u8>)], root: u16, symbol: &str) -> Result<Tags> {
    let drawable = |code: u16| SHAPES.contains(&code) || code == SPRITE || code == EDIT_TEXT;
    let mut defines: HashMap<u16, (u16, &[u8])> = HashMap::new();
    for (code, payload) in tags {
        if drawable(*code) {
            defines.insert(u16_at(payload, 0)?, (*code, payload.as_slice()));
        }
    }
    let wanted = walk_characters([root], |character| {
        let Some(&(code, payload)) = defines.get(&character) else {
            return invalid(format!("{symbol} references unsupported character {character}"));
        };
        if code == SPRITE {
            return Ok(placed_characters(payload)?.into_iter().collect());
        } else if code == EDIT_TEXT && edit_text_embeds_font(payload)? {
            return invalid(format!("{symbol} text field {character} embeds a font"));
        }
        Ok(Vec::new())
    })?;
    let mut kept = Vec::new();
    for (code, payload) in tags {
        if (drawable(*code) || COMPANIONS.contains(code)) && wanted.contains(&u16_at(payload, 0)?) {
            kept.push((*code, payload.clone()));
        }
    }
    Ok(kept)
}

pub fn placement(code: u16, payload: &[u8]) -> Result<Option<PlaceObject2>> {
    match code {
        26 => swf(PlaceObject2::parse(payload)).map(Some),
        70 => {
            let flags = byte(payload, 1)?;
            let end = if flags & 8 != 0 || (flags & 16 != 0 && byte(payload, 0)? & 2 != 0) {
                nul_from(payload, 4)? + 1
            } else {
                4
            };
            let mut trimmed = payload.get(..1).unwrap_or(&[]).to_vec();
            trimmed.extend_from_slice(payload.get(2..4).unwrap_or(&[]));
            trimmed.extend_from_slice(tail(payload, end));
            swf(PlaceObject2::parse(&trimmed)).map(Some)
        }
        _ => Ok(None),
    }
}

/// With `full`, a `move` placement inherits every field of what the depth held (and is stored as a
/// plain placement) and each frame is sorted by depth; otherwise it inherits only the character,
/// matrix and name.
pub(crate) fn display_lists<'a>(
    entries: impl IntoIterator<Item = (u16, &'a [u8])>,
    full: bool,
) -> Result<Vec<Vec<PlaceObject2>>> {
    let (mut active, mut frames): (IndexMap<u16, PlaceObject2>, Vec<Vec<PlaceObject2>>) =
        (IndexMap::new(), Vec::new());
    for (code, payload) in entries {
        if let Some(mut item) = placement(code, payload)? {
            if let Some(previous) = active.get(&item.depth).filter(|_| item.move_) {
                item.character_id = item.character_id.or(previous.character_id);
                item.matrix = item.matrix.take().or(previous.matrix);
                item.name = item.name.take().or_else(|| previous.name.clone());
                if full {
                    item.color_transform = item.color_transform.take().or_else(|| previous.color_transform.clone());
                    item.ratio = item.ratio.or(previous.ratio);
                    item.clip_depth = item.clip_depth.or(previous.clip_depth);
                }
            }
            if full {
                item.move_ = false;
            }
            active.insert(item.depth, item);
        } else if code == 28 {
            active.shift_remove(&u16_at(payload, 0)?);
        } else if code == 1 {
            let mut frame: Vec<PlaceObject2> = active.values().cloned().collect();
            if full {
                frame.sort_by_key(|item| item.depth);
            }
            frames.push(frame);
        }
    }
    Ok(frames)
}

pub fn states<'a>(entries: impl IntoIterator<Item = (u16, &'a [u8])>) -> Result<Vec<Frame>> {
    Ok(display_lists(entries, false)?
        .into_iter()
        .map(|frame| {
            frame
                .into_iter()
                .filter_map(|item| match &item.name {
                    Some(name) if !name.is_empty() => Some((name.clone(), item)),
                    _ => None,
                })
                .collect()
        })
        .collect())
}

pub(crate) fn first_frame_placements(payload: &[u8]) -> Result<Vec<PlaceObject2>> {
    let mut items = Vec::new();
    for (code, body) in sprite_tags(payload)? {
        if code == 1 {
            break;
        }
        items.extend(placement(code, body)?);
    }
    Ok(items)
}

pub fn select_children(payload: &[u8], names: &[&str], keep_unnamed: bool) -> Result<Vec<u8>> {
    let names: BTreeSet<&str> = names.iter().copied().collect();
    let entries = sprite_tags(payload)?;
    let mut found = BTreeSet::new();
    for (code, body) in &entries {
        if let Some(item) = placement(*code, body)?
            && let Some(name) = item.name
            && names.contains(name.as_str())
        {
            found.insert(name);
        }
    }
    if found.iter().map(String::as_str).collect::<BTreeSet<_>>() != names {
        let missing = names.iter().filter(|name| !found.contains(**name));
        return invalid(format!("Missing source HUD placements: {}", py_list(missing, true)));
    }
    let (mut kept, mut depths): (Vec<u8>, BTreeSet<u16>) = (Vec::new(), BTreeSet::new());
    for (code, body) in entries {
        if let Some(item) = placement(code, body)? {
            if item.name.is_some() || !item.move_ {
                let named = item.name.as_deref().is_some_and(|name| names.contains(name));
                if named || (keep_unnamed && item.name.is_none()) {
                    depths.insert(item.depth);
                } else if depths.remove(&item.depth) {
                    kept.extend(tag(28, &item.depth.to_le_bytes()));
                }
            }
            if !depths.contains(&item.depth) {
                continue;
            }
        }
        if code == 28 && !depths.remove(&u16_at(body, 0)?) {
            continue;
        }
        kept.extend(tag(code, body));
    }
    let mut out = payload.get(..4).unwrap_or(payload).to_vec();
    out.extend(kept);
    Ok(out)
}

pub fn resolve_class_placements(payload: &[u8], symbols: &SymbolIds) -> Result<Vec<u8>> {
    let mut output = payload.get(..4).unwrap_or(payload).to_vec();
    for (code, body) in sprite_tags(payload)? {
        let (mut code, mut body) = (code, body.to_vec());
        if code == 70 && byte(&body, 1)? & 8 != 0 {
            let end = nul_from(&body, 4)?;
            let name = String::from_utf8_lossy(&body[4..end]).into_owned();
            let Some(&character) = symbols.get(&name) else {
                return invalid(format!("Missing status HUD imported symbol: {name}"));
            };
            if body[0] & 2 != 0 {
                return invalid(format!("Unexpected named and numbered HUD placement: {name}"));
            }
            let mut placed = vec![body[0] | 2, body[1] & !8];
            placed.extend_from_slice(body.get(2..4).unwrap_or(&[]));
            placed.extend_from_slice(&character.to_le_bytes());
            placed.extend_from_slice(tail(&body, end + 1));
            body = placed;
            if body[1] == 0 {
                code = 26;
                body.remove(1);
            }
        }
        output.extend(tag(code, &body));
    }
    Ok(output)
}

/// `[a, b, c, d, tx, ty]` with the translation in pixels.
pub fn transform(item: &PlaceObject2) -> Result<[f64; 6]> {
    let Some(matrix) = &item.matrix else {
        return invalid(format!("Missing source transform: {}", item.name.as_deref().unwrap_or("None")));
    };
    Ok([
        matrix.scale_x,
        matrix.rotate_skew_0,
        matrix.rotate_skew_1,
        matrix.scale_y,
        matrix.translate_x as f64 / 20.0,
        matrix.translate_y as f64 / 20.0,
    ])
}

pub fn replace_tags(movie: &[u8], entries: &[(u16, Vec<u8>)]) -> Result<Vec<u8>> {
    swf(tag_edit::uncompressed(movie).and_then(|flat| tag_edit::rebuild(&flat, entries)))
}

pub fn inject_art(source: &[u8], destination: &[u8], pairs: &[(String, String)]) -> Result<Vec<u8>> {
    let (first_source, first_export) = pairs.first().map_or_else(|| invalid("no art pairs"), |pair| Ok((&pair.0, &pair.1)))?;
    let entries = swf(tag_edit::swf_tags(source))?;
    let texts: HashMap<u16, &Vec<u8>> = entries
        .iter()
        .filter(|(code, _)| *code == EDIT_TEXT)
        .map(|(_, payload)| u16_at(payload, 0).map(|cid| (cid, payload)))
        .collect::<Result<_>>()?;
    // The native marker splicer rejects text; placeholders let it remap the entire
    // character graph before we restore the source's external-font text records.
    let placeholders: Tags = entries
        .iter()
        .map(|(code, payload)| {
            if *code == EDIT_TEXT {
                let mut sprite = payload.get(..2).unwrap_or(&[]).to_vec();
                sprite.extend_from_slice(&1u16.to_le_bytes());
                sprite.extend(tag(1, b""));
                sprite.extend(tag(0, b""));
                (SPRITE, sprite)
            } else {
                (*code, payload.clone())
            }
        })
        .collect();
    let injected = swf(swf_native::inject_symbols_renamed_into(
        &replace_tags(source, &placeholders)?,
        destination,
        pairs,
    ))?;
    let injected_tags = swf(tag_edit::swf_tags(&injected))?;
    let lookup = |ids: &SymbolIds, name: &str| {
        ids.get(name).map_or_else(|| invalid(format!("KeyError: {name}")), |&cid| Ok(cid as i64))
    };
    let offset = lookup(&symbol_ids(&injected_tags)?, first_export)? - lookup(&symbol_ids(&entries)?, first_source)?;
    let mut output = Vec::with_capacity(injected_tags.len());
    for (code, payload) in injected_tags {
        let cid = if code == SPRITE { u16_at(&payload, 0)? as i64 } else { -1 };
        let original = u16::try_from(cid - offset).ok().and_then(|id| texts.get(&id));
        if let Some(text) = original {
            let mut restored = (cid as u16).to_le_bytes().to_vec();
            restored.extend_from_slice(&text[2..]);
            let at = 2 + (5 + 4 * (byte(&restored, 2)? >> 3) as usize).div_ceil(8);
            if byte(&restored, at)? & 1 != 0 {
                return invalid("Imported HUD text requires an embedded font");
            }
            output.push((EDIT_TEXT, restored));
        } else {
            output.push((code, payload));
        }
    }
    replace_tags(&injected, &output)
}

pub fn bitmap_dependencies<'a>(
    tags: &[(u16, Vec<u8>)],
    selected: impl IntoIterator<Item = &'a (u16, Vec<u8>)>,
) ->Result<BTreeSet<(u16, Vec<u8>)>> {
    let mut wanted = BTreeSet::new();
    for (code, payload) in selected {
        if ![2, 22, 32, 83].contains(code) {
            continue;
        }
        let shape = swf(DefineShapeTag::parse(payload, *code))?.shape;
        let mut fills: Vec<_> = shape.fill_styles.iter().collect();
        for record in &shape.records {
            if let ShapeRecord::Style(change) = record {
                fills.extend(change.new_fill_styles.iter().flatten());
            }
        }
        wanted.extend(fills.into_iter().filter_map(|fill| match fill.bitmap_id {
            Some(id) if (0x40..=0x43).contains(&fill.fill_type) && id != 0xffff => Some(id),
            _ => None,
        }));
    }
    let mut found = HashMap::new();
    for (code, payload) in tags {
        if [6, 20, 21, 35, 36, 90].contains(code) {
            found.insert(u16_at(payload, 0)?, (*code, payload.clone()));
        }
    }
    let missing: Vec<u16> = wanted.iter().copied().filter(|id| !found.contains_key(id)).collect();
    if !missing.is_empty() {
        return invalid(format!("Missing HUD bitmap dependencies: {}", py_list(missing, false)));
    }
    Ok(wanted.into_iter().map(|id| found[&id].clone()).collect())
}

/// Resolved FLA symbol name to the converted bridge class it becomes.
pub fn reward_symbols(symbols: &SymbolIds) -> Result<IndexMap<String, &'static str>> {
    [
        ("uniqueItemContainer_mc", "B21_StatusRewardItem"),
        ("questRewardContainer_mc", "B21_StatusRewardList"),
        ("questCompleteContainer_mc", "B21_StatusRewardQuest"),
        ("AnnounceActiveQuestNew", "B21_StatusRewardActive"),
        ("AnnounceLocationDiscovered", "B21_StatusRewardLocation"),
    ]
    .into_iter()
    .map(|(stem, name)| {
        let stem = format!("HUDMenu_fla.{stem}_");
        resolve_numbered_name(symbols.keys().map(String::as_str), &stem, "HUD reward").map(|resolved| (resolved, name))
    })
    .collect()
}

/// Entries popped off the end of the stack, with Python's `stack[-count:]` semantics.
fn take_tail(stack: &mut Vec<Value>, count: usize) -> Vec<Value> {
    let start = if count == 0 { 0 } else { stack.len().saturating_sub(count) };
    stack.split_off(start)
}

fn pop_text(stack: &mut Vec<Value>) -> Result<String> {
    match stack.pop() {
        Some(Value::String(text)) => Ok(text),
        Some(_) => invalid("Unsupported reward frame operand"),
        None => invalid("pop from empty list"),
    }
}

fn pushed_number(instruction: &str) -> Result<Value> {
    let digits = VALUE
        .captures(instruction)
        .map_or_else(|| invalid(format!("Unsupported reward frame instruction: {instruction}")), Ok)?;
    digits[1].parse::<i64>().map(Value::from).map_err(|error| TalesUiError::Invalid(error.to_string()))
}

pub fn frame_actions(method: &Value) -> Result<Vec<Value>> {
    let (mut stack, mut actions): (Vec<Value>, Vec<Value>) = (Vec::new(), Vec::new());
    for line in method["code"].as_array().into_iter().flatten().filter_map(Value::as_str) {
        let Some((_, instruction)) = line.trim().split_once("  ") else {
            return invalid("not enough values to unpack");
        };
        if instruction.starts_with("Debug") || instruction.starts_with("PushScope") || instruction.starts_with("ReturnVoid") {
            if instruction == "PushScope" && stack.pop().is_none() {
                return invalid("pop from empty list");
            }
        } else if instruction == "GetLocal { index: 0 }" || instruction.starts_with("FindPropStrict ") {
            stack.push(json!("this"));
        } else if let Some(property) = instruction.strip_prefix("GetProperty ") {
            let owner = pop_text(&mut stack)?;
            stack.push(Value::String(format!("{owner}.{property}")));
        } else if let Some(text) = instruction.strip_prefix("PushString ") {
            stack.push(serde_json::from_str(text).map_err(|error| TalesUiError::Invalid(error.to_string()))?);
        } else if instruction == "PushTrue" || instruction == "PushFalse" {
            stack.push(Value::Bool(instruction == "PushTrue"));
        } else if instruction.starts_with("PushByte ") || instruction.starts_with("PushShort ") {
            stack.push(pushed_number(instruction)?);
        } else if instruction.starts_with("ConstructProp flash.events.Event ") {
            let count = PAREN_COUNT
                .captures(instruction)
                .map_or_else(|| invalid(format!("Unsupported reward frame instruction: {instruction}")), Ok)?[1]
                .parse::<usize>()
                .map_err(|error| TalesUiError::Invalid(error.to_string()))?;
            let values = take_tail(&mut stack, count);
            stack.pop();
            stack.push(values.into_iter().next().map_or_else(|| invalid("list index out of range"), Ok)?);
        } else if instruction.starts_with("CallPropVoid ") {
            let captures = CALL_PROP_VOID
                .captures(instruction)
                .map_or_else(|| invalid(format!("Unsupported reward frame instruction: {instruction}")), Ok)?;
            let call = &captures[1];
            let count: usize = captures[2].parse().map_err(|_| TalesUiError::Invalid("bad argument count".into()))?;
            let values = if count == 0 { Vec::new() } else { take_tail(&mut stack, count) };
            let owner = pop_text(&mut stack)?;
            let target = owner.strip_prefix("this").unwrap_or(&owner).trim_start_matches('.');
            let first = || values.first().cloned().map_or_else(|| invalid("list index out of range"), Ok);
            match call {
                "stop" => actions.push(json!(["stop", target])),
                "gotoAndPlay" | "gotoAndStop" => actions.push(json!(["goto", target, first()?, call == "gotoAndPlay"])),
                "dispatchEvent" => actions.push(json!(["event", first()?])),
                _ if call.starts_with("HUDMenu_fla.__setTab_") => {}
                _ => return invalid(format!("Unsupported reward frame action: {instruction}")),
            }
        } else {
            return invalid(format!("Unsupported reward frame instruction: {instruction}"));
        }
    }
    Ok(actions)
}

pub(crate) fn disassembly(source: &[u8], class: &str) -> Result<Vec<Value>> {
    let listing = swf(swf_native::abc_disassemble(source, class, None))?;
    match serde_json::from_str(&listing).map_err(|error| TalesUiError::Swf(error.to_string()))? {
        Value::Array(methods) => Ok(methods),
        _ => invalid("unexpected disassembly"),
    }
}

/// Last bytes of the previous instruction, Python-style (`code[index - 1]` wraps at 0).
fn previous_line(code: &[&str], index: usize) -> String {
    code[(index + code.len() - 1) % code.len()].trim().to_string()
}

fn quest_image_sizing(method: &Value, loader: &mut Map<String, Value>) -> Result<()> {
    let name = method["method"].as_str().unwrap_or_default();
    let code: Vec<&str> = method["code"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    for (marker, kind) in [
        ("__setProp_ClipContainer_mc_questAnimCatcher_mc", "quest"),
        ("__setProp_QuestVaultBoy_mc_AnnounceActiveQuestNew", "active"),
    ] {
        if !name.contains(marker) {
            continue;
        }
        let Value::Object(sizing) = loader.entry(kind).or_insert_with(|| Value::Object(Map::new())) else {
            continue;
        };
        for (index, line) in code.iter().enumerate() {
            let field = line.trim().rsplit("SetProperty ").next().unwrap_or_default().to_string();
            let previous = previous_line(&code, index);
            if ["maxClipHeight", "questAnimStageHeight", "questAnimStageWidth"].contains(&field.as_str()) {
                sizing.insert(field, pushed_number(&previous)?);
            } else if field == "bUseFixedQuestStageSize" {
                sizing.insert(field, Value::Bool(previous.ends_with("PushTrue")));
            }
        }
    }
    Ok(())
}

pub(crate) fn multiply(root: &[f64; 6], child: &[f64; 6]) -> [f64; 6] {
    let [a, b, c, d, x, y] = *root;
    let [e, f, g, h, u, v] = *child;
    [a * e + c * f, b * e + d * f, a * g + c * h, b * g + d * h, a * u + c * v + x, b * u + d * v + y]
}

pub fn reward_contract(
    source: &[u8],
    tags: &[(u16, Vec<u8>)],
    symbols: &SymbolIds,
    wanted: &[&str],
) -> Result<(BTreeSet<u16>, Value)> {
    let sprites: HashMap<u16, &Vec<u8>> = tags
        .iter()
        .filter(|(code, _)| *code == SPRITE)
        .map(|(_, payload)| u16_at(payload, 0).map(|cid| (cid, payload)))
        .collect::<Result<_>>()?;
    let symbol = |name: &str| symbols.get(name).copied().map_or_else(|| invalid(format!("KeyError: {name}")), Ok);
    let mut ids = BTreeSet::new();
    for name in wanted {
        for (code, payload) in closure(tags, symbol(name)?, name)? {
            if code == SPRITE {
                ids.insert(u16_at(&payload, 0)?);
            }
        }
    }
    let names: HashMap<u16, &str> = symbols.iter().map(|(name, &cid)| (cid, name.as_str())).collect();
    let (mut timelines, mut loader) = (Map::new(), Map::new());
    for &cid in &ids {
        let labels: Map<String, Value> =
            frame_labels(sprites[&cid])?.into_iter().map(|(frame, label)| (label, json!(frame + 1))).collect();
        let mut actions = Map::new();
        if let Some(name) = names.get(&cid) {
            for method in disassembly(source, name)? {
                if let Some(captures) = FRAME_METHOD.captures(method["method"].as_str().unwrap_or_default()) {
                    actions.insert(captures[1].to_string(), Value::Array(frame_actions(&method)?));
                }
                // FO76's VaultBoyImageLoader inspectables: the completion banner's catcher and the started
                // banner's own loader size the quest image differently.
                quest_image_sizing(&method, &mut loader)?;
            }
        }
        timelines.insert(cid.to_string(), json!({"labels": labels, "actions": actions}));
    }

    let top = states(tags.iter().map(|(code, payload)| (*code, payload.as_slice())))?;
    let root = match top.first().and_then(|frame| frame.get("AnnounceEventWidget_mc")) {
        Some(root) => transform(root)?,
        None => return invalid("KeyError: AnnounceEventWidget_mc"),
    };
    let widget = sprites.get(&symbol("HUDAnnounceEventWidget")?).map_or_else(|| invalid("KeyError: HUDAnnounceEventWidget"), Ok)?;
    let children = states(sprite_tags(widget)?)?;
    let children = children.first().map_or_else(|| invalid("list index out of range"), Ok)?;
    let mut layout = Map::new();
    for (key, child) in [
        ("item", "UniqueItemContainer_mc"),
        ("list", "QuestRewardContainer_mc"),
        ("quest", "QuestCompleteContainer_mc"),
        ("active", "AnnounceActiveQuest_mc"),
        ("location", "AnnounceLocationDiscovered_mc"),
    ] {
        let placed = children.get(child).map_or_else(|| invalid(format!("KeyError: {child}")), Ok)?;
        layout.insert(key.to_string(), json!(multiply(&root, &transform(placed)?)));
    }
    let complete = |sizing: &Value| {
        sizing.as_object().is_some_and(|fields| {
            ["maxClipHeight", "questAnimStageHeight", "questAnimStageWidth", "bUseFixedQuestStageSize"]
                .iter()
                .all(|field| fields.contains_key(*field))
                && fields.len() == 4
        })
    };
    if loader.len() != 2 || !loader.contains_key("quest") || !loader.contains_key("active") || !loader.values().all(complete) {
        return invalid("Missing source reward quest-image sizing");
    }
    Ok((ids, json!({"timelines": timelines, "layout": layout, "fps": 30, "loader": loader})))
}

/// Drops every stage tag so the full FO76 HUD is never constructed; the symbol library stays.
pub fn empty_hud_timeline(data: &[u8]) -> Result<Vec<u8>> {
    const CONTROLS: [u16; 12] = [0, 1, 4, 5, 9, 12, 26, 28, 43, 59, 70, 94];
    let body = swf(decompress(data))?.body;
    let size = frame_header_len(&body)?;
    let mut out = body[..size - 2].to_vec();
    out.extend_from_slice(&1u16.to_le_bytes());
    for (code, payload) in swf(tag_edit::swf_tags(data))? {
        if !CONTROLS.contains(&code) {
            out.extend(tag(code, &payload));
        }
    }
    out.extend(tag(1, b""));
    out.extend(tag(0, b""));
    Ok(fws_movie(data, &out))
}

/// Refuses any non-script change.
pub fn replace_classes(
    source: &[u8],
    replacements: &BTreeMap<String, String>,
    dependencies: &[Vec<u8>],
) -> Result<Vec<u8>> {
    let converted = swf(swf_native::replace_as3_classes(source, replacements, dependencies))?;
    swf(tag_edit::verify_script_only(source, &converted))
}

/// The card is its own movie view in game, so FO76's 1920x1080 frame would scale every position by 2/3.
pub fn fo4_stage(movie: &[u8]) -> Result<Vec<u8>> {
    if movie.get(..3) != Some(b"FWS") || movie.len() < 9 {
        return invalid("Expected an uncompressed movie");
    }
    let body = &movie[8..];
    let size = (5 + 4 * (body[0] >> 3) as usize).div_ceil(8);
    // Nbits = 16, then Xmin Xmax Ymin Ymax, then three bits of padding.
    let mut bits: u128 = 0b10000;
    for twips in [0u128, 1280 * 20, 0, 720 * 20] {
        bits = bits << 16 | twips;
    }
    bits <<= 3;
    let mut out = bits.to_be_bytes()[7..].to_vec();
    out.extend_from_slice(tail(body, size));
    let mut stage = movie[..4].to_vec();
    stage.extend_from_slice(&((out.len() + 8) as u32).to_le_bytes());
    stage.extend(out);
    Ok(stage)
}

/// `libraries` must be lower-case.
pub fn keep_imports(data: &[u8], libraries: &[&str]) -> Result<Vec<u8>> {
    let mut kept = Vec::new();
    for (code, payload) in swf(tag_edit::swf_tags(data))? {
        if code == 57 || code == 71 {
            let end = payload.iter().position(|&b| b == 0).unwrap_or(payload.len());
            let library = String::from_utf8(payload[..end].to_vec()).map_err(|error| TalesUiError::Invalid(error.to_string()))?;
            if !libraries.contains(&library.to_lowercase().as_str()) {
                continue;
            }
        }
        kept.push((code, payload));
    }
    swf(tag_edit::rebuild(data, &kept))
}

pub fn sprite_children(payload: &[u8]) -> Result<BTreeSet<u16>> {
    let mut children = BTreeSet::new();
    for (code, body) in sprite_tags(payload)? {
        if (code == 26 || code == 70) && byte(body, 0)? & 2 != 0 {
            let mut start = if code == 26 { 3 } else { 4 };
            if code == 70 && byte(body, 1)? & 8 != 0 {
                start = nul_from(body, start)? + 1;
            }
            children.insert(u16_at(body, start)?);
        }
    }
    Ok(children)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn place(flags: u8, depth: u16, character: u16) -> Vec<u8> {
        let mut body = vec![flags];
        body.extend(depth.to_le_bytes());
        if flags & 2 != 0 {
            body.extend(character.to_le_bytes());
        }
        body
    }

    #[test]
    fn display_lists_resolve_moves_and_removals() {
        let (first, moved, show, remove) = (place(2, 1, 7), place(1, 1, 0), vec![], 1u16.to_le_bytes().to_vec());
        let entries = [(26, first.as_slice()), (1, &show), (26, &moved), (1, &show), (28, &remove), (1, &show)];
        let frames = display_lists(entries, true).unwrap();
        assert_eq!(frames.iter().map(Vec::len).collect::<Vec<_>>(), [1, 1, 0]);
        assert_eq!(frames[1][0].character_id, Some(7));
        assert!(!frames[1][0].move_);
        assert!(states(entries).unwrap().iter().all(|frame| frame.is_empty()));
    }

    #[test]
    fn character_walk_visits_each_once() {
        let seen = walk_characters([1], |id| Ok(if id < 3 { vec![id + 1, 1] } else { vec![] })).unwrap();
        assert_eq!(seen.into_iter().collect::<Vec<_>>(), [1, 2, 3]);
    }

    #[test]
    fn symbol_class_round_trips_and_movie_framing_counts_itself() {
        let payload = symbol_class_payload([(3, b"A".as_slice()), (0, b"BC".as_slice())]);
        assert_eq!(symbol_class_entries(&payload).unwrap(), [(3, b"A".as_slice()), (0, b"BC".as_slice())]);
        let movie = fws_movie(b"FWS\x0b", &[9, 9]);
        assert_eq!((movie[3], u32::from_le_bytes(movie[4..8].try_into().unwrap()), &movie[8..]), (11, 10, &[9, 9][..]));
    }
}
