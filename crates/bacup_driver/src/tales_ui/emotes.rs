//! Rebuilds the emote wheel's radial menu movie from `radialmenu.swf` and `emoteslibrary.swf`.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::sync::LazyLock;

use indexmap::IndexMap;
use regex::Regex;
use serde_json::{Map, Value, json};
use swf_native::tag_edit::{imports, rebuild, remap_menu_fonts, swf_tags, uncompressed};

use super::common::resource_text;
use super::hud_source::{
    empty_hud_timeline, fo4_stage, invalid, placement, sprite_children, sprite_tags, swf, tag, u16_at, walk_characters,
};
use super::ui_contract::resolve_numbered_name;
use super::{Result, TalesUiError};
use crate::catalogs::emote_support::{
    ClipConverter, HUMAN_GRAPH, POWER_ARMOR_GRAPH, POWER_ARMOR_SKELETON, consuming_route, english, fields,
    power_armor_route, reference, sha, skeleton_bones, source_clip, unpack_graph_xml,
};
use crate::catalogs::source::{Plugin, form_key, write_document};
use crate::model::translations::{merge_ui_translations, packaged_tales_lines};

pub const OUTPUT: &str = "Interface/B21/TalesFromAppalachia/Emotes";
pub const FEATURE: &str = "Emotes";
pub const PLUGIN: &str = "SeventySix.esm";
pub const SCHEMA_VERSION: u32 = 2;
pub const BRIDGE_VERSION: u32 = 3;
pub const EVENT: &str = "dyn_ActivationCullWeapons";
pub const SOURCE_EVENT: &str = "dyn_ActivationLoopCullWeapons";
pub const CATEGORY_LIST: &str = "5183FA";
pub const MISC_CATEGORY: &str = "006860";
const RING_SLOTS: usize = 12;
pub const ICON_FALLBACK: &str = "radialIconEmpty";
pub const ICON_ONLY_DURATION: f64 = 4.0;
pub const LAYOUT_INSTANCES: [&str; 5] = ["Background_mc", "CenterInfo_mc", "InnerRing", "OuterRing", "radialTab"];
pub const SHAPE_CODES: [u16; 4] = [2, 22, 32, 83];
pub const BITMAP_CODES: [u16; 6] = [6, 20, 21, 35, 36, 90];
const EXCLUDED_PREFIXES: [&str; 2] = ["DEBUG_", "TEMPLATE_"];
const HUMAN_CLIP_DIRS: [&str; 2] =
    ["meshes/actors/character/animations/common/emotes", "meshes/actors/character/animations/dynamicanims"];
const FEMALE_CLIP_DIR: &str = "meshes/actors/character/animations/common/emotes/female";
const POWER_ARMOR_CLIP_DIR: &str = "meshes/actors/powerarmor/animations/paired";
const HUMAN_OUTPUT: &str = "Actors\\Character\\Animations\\B21\\Emotes";
const POWER_ARMOR_OUTPUT: &str = "Actors\\PowerArmor\\Animations\\B21\\Emotes";
const MENU_FONTS_IMPORT: &str = "B21/TalesFromAppalachia/Emotes/fonts_en.swf";
const DEFINITION_CODES: [u16; 19] = [2, 22, 32, 83, 39, 46, 84, 6, 21, 35, 90, 20, 36, 10, 48, 75, 11, 33, 37];

static PET_EDITOR_ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)pets?_").unwrap());
static CLIP_STEM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^\$\(subgraph\)\\([^\\]+)\.hk[xt]$").unwrap());
static PUSH_VALUE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"Push(?:Byte|Short) \{ value: (\d+) \}").unwrap());
static FRAME_METHOD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(?:\w+\.)?frame(\d+)$").unwrap());
static OP_NUMBER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*\d+\s+").unwrap());

/// PlaceObject (code 4) is ignored.
fn placed_character(code: u16, body: &[u8]) -> Result<Option<u16>> {
    Ok(placement(code, body)?.and_then(|placed| placed.character_id))
}

/// Keep the source root's first frame: the named layout clips and the ring disk shape.
pub fn radial_layout(payload: &[u8], shapes: &BTreeSet<u16>) -> Result<Vec<u8>> {
    let mut placements = Vec::new();
    let mut found = BTreeSet::new();
    let mut disks = 0;
    for (code, body) in sprite_tags(payload)? {
        if code == 1 {
            break;
        }
        if code != 26 && code != 70 {
            continue;
        }
        let named = body.first().is_some_and(|flags| flags & 0x20 != 0);
        if !named && placed_character(code, body)?.is_some_and(|character| shapes.contains(&character)) {
            placements.push((code, body));
            disks += 1;
            continue;
        }
        for name in LAYOUT_INSTANCES {
            let needle = [name.as_bytes(), b"\0"].concat();
            if body.windows(needle.len()).any(|window| window == needle) {
                if !found.insert(name) {
                    return invalid(format!("Duplicate source radial placement: {name}"));
                }
                placements.push((code, body));
            }
        }
    }
    if found.len() != LAYOUT_INSTANCES.len() {
        return invalid(format!("Source radial layout changed: {found:?}"));
    }
    if !shapes.is_empty() && disks != 1 {
        return invalid(format!("Source radial ring disk changed: {disks} unnamed shapes"));
    }
    let mut out = payload[..2].to_vec();
    out.extend_from_slice(&1u16.to_le_bytes());
    for (code, body) in placements {
        out.extend(tag(code, body));
    }
    out.extend(tag(1, b""));
    out.extend(tag(0, b""));
    Ok(out)
}

/// Unplace text from every library sprite: symbol injection cannot carry fonts or text fields.
fn library_without_text(library: &[u8]) -> Result<(Vec<u8>, BTreeSet<u16>)> {
    let library = swf(uncompressed(library))?;
    let tags = swf(swf_tags(&library))?;
    let mut sprites = Vec::new();
    let mut textual = BTreeSet::new();
    for (code, payload) in &tags {
        match code {
            39 => sprites.push((u16_at(payload, 0)?, payload)),
            37 => {
                textual.insert(u16_at(payload, 0)?);
            }
            _ => {}
        }
    }
    let places_text = |payload: &[u8], textual: &BTreeSet<u16>| -> Result<bool> {
        for (code, body) in sprite_tags(payload)? {
            if placed_character(code, body)?.is_some_and(|c| textual.contains(&c)) {
                return Ok(true);
            }
        }
        Ok(false)
    };
    let mut changed = true;
    while changed {
        changed = false;
        for (id, payload) in &sprites {
            if !textual.contains(id) && places_text(payload, &textual)? {
                textual.insert(*id);
                changed = true;
            }
        }
    }
    let mut rebuilt = Vec::new();
    for (code, payload) in &tags {
        let mut payload = payload.clone();
        if *code == 39 {
            let all = sprite_tags(&payload)?;
            let mut kept = Vec::new();
            for (c, body) in &all {
                let drop = placed_character(*c, body)?.is_some_and(|id| textual.contains(&id));
                if !drop {
                    kept.push((*c, *body));
                }
            }
            if kept.len() != all.len() {
                let mut edited = payload[..4].to_vec();
                for (c, body) in kept {
                    edited.extend(tag(c, body));
                }
                payload = edited;
            }
        }
        rebuilt.push((*code, payload));
    }
    Ok((swf(rebuild(&library, &rebuilt))?, textual))
}

fn radial_closure(source: &[u8], names: &[String]) -> Result<Vec<u8>> {
    let symbols = swf(swf_native::list_symbols(source))?;
    let mut tags = swf(swf_tags(source))?;
    let mut shapes = BTreeSet::new();
    for (code, payload) in &tags {
        if SHAPE_CODES.contains(code) {
            shapes.insert(u16_at(payload, 0)?);
        }
    }
    let Some(root_id) = symbols.iter().find(|(_, name)| name == "RadialMenu").map(|(id, _)| *id) else {
        return invalid("RadialMenu symbol is missing");
    };
    for (code, payload) in tags.iter_mut() {
        if *code == 39 && u16_at(payload, 0)? == root_id {
            *payload = radial_layout(payload, &shapes)?;
        }
    }
    let mut definitions: HashMap<u16, (u16, &Vec<u8>)> = HashMap::new();
    for (code, payload) in &tags {
        if DEFINITION_CODES.contains(code) {
            definitions.insert(u16_at(payload, 0)?, (*code, payload));
        }
    }
    let roots = symbols.iter().filter(|(_, name)| names.contains(name)).map(|(id, _)| *id);
    let mut keep = walk_characters(roots, |id| match definitions.get(&id) {
        None => invalid(format!("KeyError: {id}")),
        Some((39, payload)) => Ok(sprite_children(payload)?.into_iter().collect()),
        Some(_) => Ok(Vec::new()),
    })?;
    // Shapes reference their bitmap fills by id rather than placement; the sector backers and
    // selection tiles are such bitmaps, so every source bitmap travels with the closure.
    for (code, payload) in &tags {
        if BITMAP_CODES.contains(code) {
            keep.insert(u16_at(payload, 0)?);
        }
    }
    let exports: Vec<&(u16, String)> = symbols.iter().filter(|(id, _)| keep.contains(id)).collect();
    let mut selected = Vec::new();
    for (code, payload) in &tags {
        let fonts_import = (*code == 57 || *code == 71)
            && payload.split(|&b| b == 0).next().is_some_and(|name| name.eq_ignore_ascii_case(b"fonts_en.swf"));
        let kept = *code == 69
            || *code == 8
            || fonts_import
            || [10, 48, 75, 13, 62, 73, 88].contains(code)
            || (DEFINITION_CODES.contains(code) && keep.contains(&u16_at(payload, 0)?));
        if kept {
            selected.push((*code, payload.clone()));
        }
    }
    let mut table = (exports.len() as u16).to_le_bytes().to_vec();
    for (id, name) in exports {
        table.extend_from_slice(&id.to_le_bytes());
        table.extend_from_slice(name.as_bytes());
        table.push(0);
    }
    selected.extend([(76, table), (1, Vec::new()), (0, Vec::new())]);
    fo4_stage(&swf(rebuild(&empty_hud_timeline(source)?, &selected))?)
}

fn artwork_class_from(methods: &Value, name: &str) -> Result<String> {
    let (package, short) = name.rsplit_once('.').unwrap_or(("", name));
    let methods = methods.as_array().map(Vec::as_slice).unwrap_or(&[]);
    let code_of = |method: &Value| -> Vec<String> {
        method["code"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect()
    };
    let Some(constructor) = methods.iter().find(|m| m["method"] == "constructor").map(code_of) else {
        return invalid("constructor not found");
    };
    let mut registrations: HashMap<String, u32> = HashMap::new();
    for (index, op) in constructor.iter().enumerate() {
        if index < 2 {
            continue;
        }
        let Some((_, property)) = op.split_once("GetProperty ") else { continue };
        if let Some(frame) = PUSH_VALUE.captures(&constructor[index - 2]) {
            registrations.insert(property.to_owned(), frame[1].parse().unwrap_or(0));
        }
    }
    let stop = ["GetLocal { index: 0 }", "PushScope", "ReturnVoid"];
    let wait = ["GetLocal { index: 0 }", "PushScope", "FindPropStrict stop", "CallPropVoid stop (0)", "ReturnVoid"];
    // LuckyDice1's last frame tells FO76's HUD widget to hide; in the wheel the roll just holds.
    let hide = [
        "GetLocal { index: 0 }",
        "PushScope",
        "FindPropStrict dispatchEvent",
        "FindPropStrict flash.events.Event",
        "PushString \"AnimCompleteForceHide\"",
        "PushTrue",
        "PushTrue",
        "ConstructProp flash.events.Event (3)",
        "CallPropVoid dispatchEvent (1)",
        "ReturnVoid",
    ];
    let mut scripts = Vec::new();
    for method in methods {
        let method_name = method["method"].as_str().unwrap_or_default();
        if !FRAME_METHOD.is_match(method_name) {
            continue;
        }
        let code: Vec<String> = code_of(method).iter().map(|op| OP_NUMBER.replace(op, "").into_owned()).collect();
        if code == stop {
            continue;
        }
        if code != wait && code != hide {
            return invalid(format!("Source artwork requires a nontrivial frame adapter: {name}.{method_name}"));
        }
        let Some(frame) = registrations.get(method_name) else {
            return invalid(format!("Source artwork frame registration changed: {name}.{method_name}"));
        };
        scripts.extend([frame.to_string(), "stop".to_string()]);
    }
    let body = if scripts.is_empty() { String::new() } else { format!("addFrameScript({});", scripts.join(", ")) };
    Ok(format!(
        "package {package} {{ import flash.display.MovieClip; public dynamic class {short} extends MovieClip \
         {{ public function {short}() {{ super(); {body} }} }} }}"
    ))
}

fn artwork_class(movie: &[u8], name: &str) -> Result<String> {
    let listing = swf(swf_native::abc_disassemble(movie, name, None))?;
    let methods: Value = serde_json::from_str(&listing).map_err(|error| TalesUiError::Swf(error.to_string()))?;
    artwork_class_from(&methods, name)
}

fn convert_ui(source_root: &Path, icons: &[String]) -> Result<(Vec<u8>, Value, Vec<u8>)> {
    let interface = source_root.join("interface");
    let radial = crate::util::named_fs::source::read(interface.join("radialmenu.swf"))?;
    let library = crate::util::named_fs::source::read(interface.join("emoteslibrary.swf"))?;
    let symbols: HashSet<String> = swf(swf_native::list_symbols(&radial))?.into_iter().map(|(_, name)| name).collect();
    let names = || symbols.iter().map(String::as_str);
    let background = resolve_numbered_name(names(), "RadialMenu_fla.radialBackground_mc_", "emote background")?;
    let center = resolve_numbered_name(names(), "RadialMenu_fla.radialCenterGroup_mc_", "emote center")?;
    let tab = resolve_numbered_name(names(), "RadialMenu_fla.radialTab_", "emote corner tab")?;
    let selected: Vec<String> = [
        "RadialMenu",
        &background,
        &center,
        &tab,
        "RadialMenuRingInner",
        "RadialMenuRingOuter",
        ICON_FALLBACK,
    ]
    .iter()
    .map(|name| name.to_string())
    .collect();
    let movie = radial_closure(&radial, &selected)?;
    let (textless, textual) = library_without_text(&library)?;
    let stripped: Vec<String> = swf(swf_native::list_symbols(&library))?
        .into_iter()
        .filter(|(id, name)| icons.contains(name) && textual.contains(id))
        .map(|(_, name)| name)
        .collect();
    let injected: Vec<String> = icons.iter().filter(|icon| *icon != ICON_FALLBACK).cloned().collect();
    let movie = swf(swf_native::inject_symbols_into(&textless, &movie, &injected))?;
    let mut bridges: HashMap<&str, String> = HashMap::new();
    for name in ["RadialMenuRingInner", "RadialMenuRingOuter", "RadialMenuEntryInner", "RadialMenuEntryOuter"] {
        let template = if name.contains("Ring") { "Ring" } else { "Entry" };
        let inner = name.contains("Inner");
        let text = resource_text(&format!("emotes/{template}.as"))?
            .replace("CLASS_NAME", name)
            .replace("SELECTED_FRAME", if inner { "15" } else { "11" })
            .replace("IDLE_FRAME", if inner { "3" } else { "22" });
        bridges.insert(name, text);
    }
    let fonts = crate::util::named_fs::source::read(interface.join("fonts_en.swf"))?;
    let adapter =
        resource_text("emotes/B21EmoteMenu.as")?.replace("BACKGROUND_CLASS", &background).replace("CENTER_CLASS", &center);
    let mut classes = Vec::new();
    for (_, name) in swf(swf_native::list_symbols(&movie))? {
        classes.push(match bridges.get(name.as_str()) {
            Some(bridge) => bridge.clone(),
            None => artwork_class(if symbols.contains(&name) { &radial } else { &library }, &name)?,
        });
    }
    classes.push(resource_text("shared/B21ButtonHints.as")?);
    classes.push(adapter);
    let abc = swf(swf_native::compile_as3_do_abc(&classes))?;
    let (bindings, mut tags): (Vec<_>, Vec<_>) =
        swf(swf_tags(&movie))?.into_iter().filter(|(code, _)| *code != 0 && *code != 1).partition(|(code, _)| *code == 76);
    tags.push((82, abc));
    tags.extend(bindings);
    tags.push((76, [&[1, 0, 0, 0][..], b"B21EmoteMenu\0"].concat()));
    tags.extend([(1, Vec::new()), (0, Vec::new())]);
    let movie = swf(rebuild(&movie, &tags))?;
    let movie = swf(swf_native::rename_as3_classes(&movie, "B21Emotes", &[]))?;
    let movie = swf(remap_menu_fonts(&movie))?;
    let libraries = swf(imports(&movie))?;
    if libraries.iter().any(|name| name.to_lowercase() != "fonts_en.swf") {
        return invalid(format!("Unexpected emote imports: {libraries:?}"));
    }
    let renamed = swf(swf_tags(&movie))?
        .into_iter()
        .map(|(code, payload)| {
            if code == 57 || code == 71 {
                let end = payload.iter().position(|&b| b == 0).unwrap_or(payload.len());
                return (code, [MENU_FONTS_IMPORT.as_bytes(), &payload[end..]].concat());
            }
            (code, payload)
        })
        .collect::<Vec<_>>();
    let movie = swf(rebuild(&movie, &renamed))?;
    // A fill naming a non-bitmap draws with a null image and crashes FO4 (ImSelling1).
    let dangling = swf(swf_native::dangling_bitmap_fills(&movie))?;
    if !dangling.is_empty() {
        return invalid(format!("Emote shapes fill from non-bitmap characters (shape, id): {dangling:?}"));
    }
    let mut symbols_listed = selected.clone();
    symbols_listed.extend_from_slice(icons);
    let ui = json!({
        "bridge_version": BRIDGE_VERSION, "menu": format!("{OUTPUT}/menu.swf"),
        "radial_sha256": sha(&radial), "library_sha256": sha(&library),
        "symbols": symbols_listed, "classes": "B21Emotes",
        "layout_instances": LAYOUT_INSTANCES, "ring_disk": true, "corner_tab": tab,
        "icon_fallback": ICON_FALLBACK, "text_stripped_icons": stripped,
        "source_stage": [1920, 1080], "target_stage": [1280, 720], "ring_entries": [12, 16],
    });
    Ok((movie, ui, swf(remap_menu_fonts(&fonts))?))
}

fn clip_stem(animation_file: &str) -> Option<String> {
    CLIP_STEM.captures(animation_file).map(|found| found[1].to_owned())
}

fn text<'a>(map: &'a Map<String, Value>, key: &str) -> &'a str {
    map.get(key).and_then(Value::as_str).unwrap_or_default()
}

fn int_of(value: Option<&Value>) -> i64 {
    match value {
        Some(Value::Number(n)) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)).unwrap_or(0),
        Some(Value::String(s)) => s.parse().unwrap_or(0),
        _ => 0,
    }
}

/// The menu's inner ring has `RING_SLOTS` category tabs: past that, Misc stays and the last extras fold into it.
fn fit_ring(categories: &mut Vec<Map<String, Value>>) {
    let mut others = RING_SLOTS - 1;
    categories.retain(|row| {
        text(row, "id") == MISC_CATEGORY || others.checked_sub(1).map(|left| others = left).is_some()
    });
}

fn classify(editor_id: &str, data: &Map<String, Value>) -> &'static str {
    if PET_EDITOR_ID.is_match(editor_id) {
        "pet"
    } else if data.contains_key("Animation") {
        "human"
    } else {
        "icon"
    }
}

fn form_of(value: &Value) -> Value {
    match value.as_str() {
        Some(local) if !local.is_empty() => {
            json!(form_key(PLUGIN, u32::from_str_radix(local, 16).unwrap_or_default()))
        }
        _ => value.clone(),
    }
}

fn with_form(row: &Value, keys: &[&str]) -> Value {
    let mut row = row.clone();
    for key in keys {
        if let Some(value) = row.get(*key).cloned() {
            row[*key] = form_of(&value);
        }
    }
    row
}

/// Tales layout: contract and diagnostics in `settings`; categories (key id) and entries (key form) as sections.
pub fn to_document(manifest: &Map<String, Value>) -> Result<Map<String, Value>> {
    let rows = |name: &str| manifest.get(name).and_then(Value::as_array).cloned().unwrap_or_default();
    let categories: Vec<Value> = rows("categories").iter().map(|row| with_form(row, &["id"])).collect();
    let mut entries = Vec::new();
    for row in rows("entries") {
        let mut row = with_form(&row, &["category_id", "idle_id"]);
        if let Some(ids) = row.get("sound_ids").and_then(Value::as_array) {
            row["sound_ids"] = Value::Array(ids.iter().map(form_of).collect());
        }
        let mut entry = Map::new();
        entry.insert("form".into(), form_of(&row["source_id"]));
        for (key, value) in row.as_object().into_iter().flatten().filter(|(key, _)| *key != "source_id") {
            entry.insert(key.clone(), value.clone());
        }
        entries.push(Value::Object(entry));
    }
    let mut settings = Map::new();
    for name in [
        "event_name",
        "source_plugin",
        "source_plugin_sha256",
        "playback_route",
        "ui",
        "power_armor_dropped_tracks",
        "files",
    ] {
        let Some(value) = manifest.get(name) else { return invalid(format!("KeyError: '{name}'")) };
        settings.insert(name.into(), value.clone());
    }
    settings.insert("skipped".into(), rows("skipped").iter().map(|row| with_form(row, &["source_id"])).collect());
    settings.insert("excluded".into(), rows("excluded").iter().map(|row| with_form(row, &["source_id"])).collect());
    let mut document = Map::new();
    document.insert("version".into(), json!(1));
    document.insert("settings".into(), Value::Object(settings));
    document.insert("categories".into(), Value::Array(categories));
    document.insert("entries".into(), Value::Array(entries));
    Ok(document)
}

struct Output {
    path: String,
    data: Vec<u8>,
    source: String,
    original: Vec<u8>,
}

/// Python's Windows `Path` keys: equal ignoring case; the first spelling is kept.
struct Files(IndexMap<String, Output>);

impl Files {
    fn put(&mut self, path: String, data: Vec<u8>, source: String, original: Vec<u8>) {
        match self.0.get_mut(&path.to_lowercase()) {
            Some(slot) => (slot.data, slot.source, slot.original) = (data, source, original),
            None => {
                self.0.insert(path.to_lowercase(), Output { path, data, source, original });
            }
        }
    }
}

fn skipped_row(form_id: &str, editor_id: &str, clip: &str, reason: &str) -> Value {
    json!({"source_id": form_id, "editor_id": editor_id, "clip": clip, "reason": reason})
}

pub fn convert(source_root: &Path, output_mod: &Path, plugin: &Plugin, source_sha256: &str, target_root: &Path) -> Result<Value> {
    let mut route = consuming_route(&unpack_graph_xml(&target_root.join(HUMAN_GRAPH))?, EVENT)?;
    route["graph"] = json!(HUMAN_GRAPH);
    let armor = unpack_graph_xml(&target_root.join(POWER_ARMOR_GRAPH)).and_then(|xml| power_armor_route(&xml, &route));
    route["power_armor"] = armor.unwrap_or(Value::Null);
    let has_power_armor = !route["power_armor"].is_null();
    let mut clips = ClipConverter::new(source_root, target_root)?;
    let armor_bones = skeleton_bones(&crate::util::named_fs::source::read(target_root.join(POWER_ARMOR_SKELETON))?)?;
    let source_bones = skeleton_bones(&crate::util::named_fs::source::read(source_root.join(POWER_ARMOR_SKELETON))?)?;
    let dropped_tracks = source_bones[armor_bones.len()..].to_vec();
    let library_symbols: HashSet<String> =
        swf(swf_native::list_symbols(&crate::util::named_fs::source::read(source_root.join("interface/emoteslibrary.swf"))?))?
            .into_iter()
            .map(|(_, name)| name)
            .collect();

    let mut files = Files(IndexMap::new());
    let mut categories: Vec<Map<String, Value>> = Vec::new();
    let mut entries: Vec<Map<String, Value>> = Vec::new();
    let (mut skipped, mut excluded) = (Vec::<Value>::new(), Vec::<Value>::new());
    let record = |raw: u32| -> Result<Value> {
        plugin.authoring_record(raw)?.ok_or_else(|| TalesUiError::Invalid(format!("Missing source record {raw:08X}")))
    };
    let order = record(u32::from_str_radix(CATEGORY_LIST, 16).unwrap())?;
    if order["eid"] != "EmoteCategoriesSorted" {
        return invalid(format!("Source emote category list changed: {}", order["eid"]));
    }
    for row in order["fields"].as_array().into_iter().flatten() {
        let category_id = reference(&row["FormID"])?;
        let category = record(u32::from_str_radix(&category_id, 16).unwrap_or_default())?;
        let data = fields(&category);
        let Some(name) = data.get("Name") else { return invalid("KeyError: 'Name'") };
        let Value::Object(entry) = json!({
            "id": category_id, "editor_id": category["eid"], "name": english(name)?, "icon": "",
            "icon_source": data.get("SWFClassName").cloned().unwrap_or(json!("")), "icon_fallback": false,
        }) else {
            unreachable!("object literal")
        };
        categories.push(entry);
    }
    if !categories.iter().any(|row| text(row, "id") == MISC_CATEGORY) {
        return invalid(format!(
            "Source emote category list lost Misc {MISC_CATEGORY}: {:?}",
            categories.iter().map(|row| text(row, "id")).collect::<Vec<_>>()
        ));
    }
    fit_ring(&mut categories);
    // Emotes in any other category (unlisted like EmoteCategory_Pet, or folded by fit_ring) fall back to Misc below.
    let known: HashSet<String> = categories.iter().map(|row| text(row, "id").to_owned()).collect();
    let sounds: HashMap<String, u32> = plugin.index_rows("SNDR")?.into_iter().map(|row| (row.1, row.4)).collect();
    for index in plugin.index_rows("EMOT")? {
        let emote = record(index.4)?;
        let editor_id = emote["eid"].as_str().unwrap_or_default().to_owned();
        let form_id = emote["form_id"].as_str().unwrap_or_default().to_owned();
        if EXCLUDED_PREFIXES.iter().any(|prefix| editor_id.starts_with(prefix)) {
            excluded.push(json!({"source_id": form_id, "editor_id": editor_id}));
            continue;
        }
        let data = fields(&emote);
        let kind = classify(&editor_id, &data);
        let mut category_id = match data.get("Category") {
            Some(value) => reference(value)?,
            None => String::new(),
        };
        if kind != "pet" && !known.contains(&category_id) {
            category_id = MISC_CATEGORY.to_owned();
        }
        let icon_source = text(&data, "SwfClassName").to_owned();
        let faces = int_of(data.get("NumberOfPossibleAnimations"));
        let in_library = library_symbols.contains(&icon_source);
        let name = match data.get("Name") {
            Some(value) => english(value)?,
            None => editor_id.clone(),
        };
        let idle_id = match data.get("Animation") {
            Some(value) => reference(value)?,
            None => String::new(),
        };
        let Value::Object(mut entry) = json!({
            "source_id": form_id, "editor_id": editor_id, "name": name, "category_id": category_id, "kind": kind,
            "icon": if in_library { icon_source.as_str() } else { ICON_FALLBACK }, "icon_source": icon_source,
            "icon_fallback": !in_library, "idle_id": idle_id, "animation": "", "animation_female": "",
            "animation_power_armor": "", "power_armor_only": false, "duration": ICON_ONLY_DURATION,
            "dice_faces": if faces > 1 { faces } else { 0 }, "sound_ids": [],
        }) else {
            unreachable!("object literal")
        };
        if kind != "human" {
            entries.push(entry);
            continue;
        }
        let idle = fields(&record(u32::from_str_radix(&idle_id, 16).unwrap_or_default())?);
        let stem = clip_stem(text(&idle, "AnimationFile"));
        let Some(stem) = stem.filter(|_| idle.get("AnimationEvent").and_then(Value::as_str) == Some(SOURCE_EVENT)) else {
            let event = idle.get("AnimationEvent").and_then(Value::as_str).map_or("None".to_owned(), str::to_owned);
            skipped.push(skipped_row(
                &form_id,
                &editor_id,
                text(&idle, "AnimationFile"),
                &format!("source IDLE route {event} is not a human emote route"),
            ));
            entry["kind"] = json!("icon");
            entries.push(entry);
            continue;
        };
        entry["power_armor_only"] = json!(text(&idle, "BehaviorGraph").to_lowercase().contains("powerarmor"));
        let (mut annotations, mut durations) = (Vec::<String>::new(), Vec::<Value>::new());
        let mut variants = vec![
            ("animation", HUMAN_CLIP_DIRS.to_vec(), HUMAN_OUTPUT.to_owned(), false),
            ("animation_female", vec![FEMALE_CLIP_DIR], format!("{HUMAN_OUTPUT}\\Female"), false),
        ];
        if has_power_armor {
            variants.push(("animation_power_armor", vec![POWER_ARMOR_CLIP_DIR], POWER_ARMOR_OUTPUT.to_owned(), true));
        }
        for (key, directories, output, power_armor) in variants {
            let Some(source) = source_clip(source_root, &directories, &stem) else { continue };
            let (original, converted, metadata) = match clips.convert(&source, power_armor) {
                Ok(done) => done,
                Err(error) => {
                    skipped.push(skipped_row(&form_id, &editor_id, &source, &error.to_string()));
                    continue;
                }
            };
            let relative = format!("{output}\\{stem}.hkx");
            files.put(format!("Meshes/{}", relative.replace('\\', "/")), converted, source, original);
            entry[key] = json!(relative);
            durations.push(metadata["duration"].clone());
            let listed = metadata["annotations"].as_array().into_iter().flatten().filter_map(Value::as_str);
            annotations.extend(listed.map(str::to_owned));
        }
        if let Some(first) = durations.first() {
            entry["duration"] = first.clone();
        }
        let [human, female, armor] =
            ["animation", "animation_female", "animation_power_armor"].map(|key| !text(&entry, key).is_empty());
        if armor && !(human || female) {
            entry["power_armor_only"] = json!(true);
            skipped.push(skipped_row(
                &form_id,
                &editor_id,
                text(&idle, "AnimationFile"),
                "no human clip in the extracted source data; playable in power armor only",
            ));
        }
        if !(human || female || armor) {
            entry["kind"] = json!("icon");
            entries.push(entry);
            continue;
        }
        let mut seen = HashSet::new();
        for annotation in annotations.iter().filter(|a| seen.insert(a.as_str())) {
            let Some(sound_name) = annotation.strip_prefix("SoundPlay.").and(annotation.split_once('.')).map(|(_, rest)| rest.trim())
            else {
                continue;
            };
            if sound_name.is_empty() {
                continue;
            }
            let loaded = (|| -> std::result::Result<(String, String, Vec<u8>), String> {
                let raw = *sounds.get(sound_name).ok_or_else(|| format!("'{sound_name}'"))?;
                let sound_record = record(raw).map_err(|error| error.to_string())?;
                let raw_path = fields(&sound_record).get("Sound").and_then(Value::as_str).ok_or("'Sound'")?.replace('\\', "/");
                let lowered = raw_path.to_lowercase();
                let mut path = lowered.strip_prefix("data/").unwrap_or(&lowered).to_owned();
                let xwm = Path::new(&path).with_extension("xwm").to_string_lossy().replace('\\', "/");
                if !source_vfs::is_file(&source_root.join(&path)) && source_vfs::is_file(&source_root.join(&xwm)) {
                    path = xwm;
                }
                let bytes = crate::util::named_fs::source::read(source_root.join(&path)).map_err(|error| error.to_string())?;
                Ok((sound_record["form_id"].as_str().unwrap_or_default().to_owned(), path, bytes))
            })();
            match loaded {
                Err(error) => {
                    skipped.push(skipped_row(&form_id, &editor_id, annotation, &format!("sound unavailable: {error}")))
                }
                Ok((sound_id, path, bytes)) => {
                    let ids = entry["sound_ids"].as_array_mut().expect("sound_ids list");
                    if !ids.iter().any(|id| id == &json!(sound_id)) {
                        ids.push(json!(sound_id));
                    }
                    files.put(path.clone(), bytes.clone(), path, bytes);
                }
            }
        }
        entries.push(entry);
    }

    let rank: HashMap<String, usize> =
        categories.iter().enumerate().map(|(i, row)| (text(row, "id").to_owned(), i)).collect();
    entries.sort_by_cached_key(|e| {
        (text(e, "kind") == "pet", rank.get(text(e, "category_id")).copied().unwrap_or(rank.len()), text(e, "source_id").to_owned())
    });
    for category in &mut categories {
        let id = text(category, "id").to_owned();
        let source = text(category, "icon_source").to_owned();
        if library_symbols.contains(&source) {
            category.insert("icon".into(), json!(source));
        } else {
            // FO76 ships no Category* icon classes; the category's first own emote icon stands in.
            let stand_in = entries
                .iter()
                .find(|e| text(e, "category_id") == id && text(e, "kind") != "pet" && e["icon_fallback"] == false)
                .map_or(ICON_FALLBACK, |e| text(e, "icon"));
            category.insert("icon".into(), json!(stand_in));
            category.insert("icon_fallback".into(), json!(true));
        }
    }
    let mut icons: Vec<String> = Vec::new();
    for icon in categories.iter().map(|row| text(row, "icon")).chain(entries.iter().map(|e| text(e, "icon"))) {
        if !icons.iter().any(|known| known == icon) {
            icons.push(icon.to_owned());
        }
    }
    let (movie, ui, fonts) = convert_ui(source_root, &icons)?;
    let interface = source_root.join("interface");
    let combined = [crate::util::named_fs::source::read(interface.join("radialmenu.swf"))?, crate::util::named_fs::source::read(interface.join("emoteslibrary.swf"))?].concat();
    files.put(format!("{OUTPUT}/menu.swf"), movie, "interface/radialmenu.swf + emoteslibrary.swf".to_owned(), combined);
    files.put(
        format!("{OUTPUT}/fonts_en.swf"),
        fonts,
        "interface/fonts_en.swf".to_owned(),
        crate::util::named_fs::source::read(interface.join("fonts_en.swf"))?,
    );

    let mut written = Vec::new();
    for output in files.0.values() {
        let target = output_mod.join("data").join(&output.path);
        if let Some(parent) = target.parent() {
            crate::util::named_fs::create_dir_all(parent)?;
        }
        crate::util::named_fs::write(&target, &output.data)?;
        written.push(json!({
            "path": output.path, "sha256": sha(&output.data), "source": output.source,
            "source_sha256": if output.original.is_empty() { Value::Null } else { json!(sha(&output.original)) },
        }));
    }
    let Value::Object(manifest) = json!({
        "schema_version": SCHEMA_VERSION, "event_name": "B21EmoteV1", "source_plugin": plugin.file_name,
        "source_plugin_sha256": source_sha256, "playback_route": route, "ui": ui,
        "categories": categories, "entries": entries, "power_armor_dropped_tracks": dropped_tracks,
        "skipped": skipped, "excluded": excluded, "files": written,
    }) else {
        unreachable!("object literal")
    };
    write_document(FEATURE, PLUGIN, &to_document(&manifest)?, output_mod)?;
    let lines: Vec<String> = packaged_tales_lines("en")
        .unwrap_or_default()
        .into_iter()
        .filter(|line| line.starts_with("$B21_TFA_Emote") || line.starts_with("$B21_TFA_PromptSelect\t"))
        .collect();
    merge_ui_translations(&output_mod.join("data"), &lines)?;
    Ok(Value::Object(manifest))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_ring_keeps_misc_and_folds_extras() {
        let row = |id: &str| json!({"id": id}).as_object().unwrap().clone();
        let mut categories: Vec<_> = (0..14).map(|i| row(&format!("{i:06X}"))).collect();
        categories.insert(13, row(MISC_CATEGORY));
        fit_ring(&mut categories);
        let ids: Vec<&str> = categories.iter().map(|row| text(row, "id")).collect();
        assert_eq!(ids.len(), RING_SLOTS);
        assert_eq!(ids[..11], (0..11).map(|i| format!("{i:06X}")).collect::<Vec<_>>());
        assert_eq!(ids[11], MISC_CATEGORY);
        let mut fits: Vec<_> = (0..5).map(|i| row(&format!("{i:06X}"))).collect();
        fit_ring(&mut fits);
        assert_eq!(fits.len(), 5);
    }

    fn place(name: Option<&str>, depth: u16, character: u16) -> (u16, Vec<u8>) {
        let mut body = vec![2 | if name.is_some() { 0x20 } else { 0 }];
        body.extend_from_slice(&depth.to_le_bytes());
        body.extend_from_slice(&character.to_le_bytes());
        if let Some(name) = name {
            body.extend_from_slice(name.as_bytes());
            body.push(0);
        }
        (26, body)
    }

    fn sprite(rows: &[(Option<&str>, u16)]) -> Vec<u8> {
        let mut out = [1u16.to_le_bytes(), 1u16.to_le_bytes()].concat();
        let mut tags: Vec<(u16, Vec<u8>)> =
            rows.iter().enumerate().map(|(i, (name, character))| place(*name, i as u16 + 1, *character)).collect();
        tags.extend([(1, Vec::new()), (0, Vec::new())]);
        for (code, body) in tags {
            out.extend(tag(code, &body));
        }
        out
    }

    fn named() -> Vec<(Option<&'static str>, u16)> {
        LAYOUT_INSTANCES.iter().enumerate().map(|(i, name)| (Some(*name), 10 + i as u16)).collect()
    }

    fn contains(haystack: &[u8], needle: &[u8]) -> bool {
        haystack.windows(needle.len()).any(|window| window == needle)
    }

    #[test]
    fn layout_keeps_named_clips_and_the_single_disk_shape() {
        let shapes = BTreeSet::from([5]);
        let mut rows = vec![(None, 5)];
        rows.extend(named());
        rows.extend([(Some("UnrelatedInventory_mc"), 40), (None, 41)]);
        let layout = radial_layout(&sprite(&rows), &shapes).unwrap();
        assert!(!contains(&layout, b"UnrelatedInventory_mc"));
        assert!(contains(&layout, &[1, 0, 5, 0]));
        assert!(!contains(&layout, &[8, 0, 41, 0]));

        let short = named()[..4].to_vec();
        assert!(radial_layout(&sprite(&short), &BTreeSet::new()).unwrap_err().to_string().contains("layout changed"));
        let mut twice = named();
        twice.push(named()[0]);
        assert!(radial_layout(&sprite(&twice), &BTreeSet::new()).unwrap_err().to_string().contains("Duplicate"));
        assert!(radial_layout(&sprite(&named()), &shapes).unwrap_err().to_string().contains("ring disk"));
    }

    #[test]
    fn artwork_adapter_keeps_stop_frames_and_holds_dice_roll() {
        let stop = ["0 GetLocal { index: 0 }", "1 PushScope", "2 FindPropStrict stop", "5 CallPropVoid stop (0)", "9 ReturnVoid"];
        let hide = [
            "0 GetLocal { index: 0 }",
            "1 PushScope",
            "2 FindPropStrict dispatchEvent",
            "4 FindPropStrict flash.events.Event",
            "6 PushString \"AnimCompleteForceHide\"",
            "9 PushTrue",
            "10 PushTrue",
            "11 ConstructProp flash.events.Event (3)",
            "14 CallPropVoid dispatchEvent (1)",
            "17 ReturnVoid",
        ];
        let methods = json!([
            {"method": "constructor", "code": ["0 PushByte { value: 2 }", "2 GetLocal { index: 0 }", "3 GetProperty frame9",
                "5 PushShort { value: 204 }", "8 GetLocal { index: 0 }", "9 GetProperty frame205"]},
            {"method": "frame9", "code": stop}, {"method": "frame205", "code": hide},
        ]);
        assert!(artwork_class_from(&methods, "Fixture").unwrap().contains("addFrameScript(2, stop, 204, stop)"));
        let bad = json!([{"method": "constructor", "code": []},
            {"method": "frame3", "code": ["0 GetLocal { index: 0 }", "1 Nop"]}]);
        assert!(artwork_class_from(&bad, "Fixture").unwrap_err().to_string().contains("nontrivial"));
    }

    #[test]
    fn document_uses_formkeys() {
        let Value::Object(manifest) = json!({
            "event_name": "B21EmoteV1", "source_plugin": "SeventySix.esm", "source_plugin_sha256": "x",
            "playback_route": {"event": "e"}, "ui": {"bridge_version": 3}, "power_armor_dropped_tracks": [], "files": [],
            "skipped": [{"source_id": "5CA061", "editor_id": "A", "reason": "r"}], "excluded": [],
            "categories": [{"id": "005741", "editor_id": "C", "name": "Hello", "icon": "Wave1"}],
            "entries": [{"source_id": "11016C", "editor_id": "Emote_Wave1", "name": "Wave", "category_id": "005741",
                "kind": "human", "icon": "Wave1", "idle_id": "3AC5F1", "animation": "", "duration": 4.9,
                "dice_faces": 0, "sound_ids": ["37D1D3"]}],
        }) else {
            unreachable!()
        };
        let document = to_document(&manifest).unwrap();
        let entry = &document["entries"][0];
        assert_eq!(entry["form"], "SeventySix.esm:11016C");
        assert!(entry.get("source_id").is_none());
        assert_eq!(entry["sound_ids"][0], "SeventySix.esm:37D1D3");
        assert_eq!(document["categories"][0]["id"], "SeventySix.esm:005741");
        assert_eq!(document["settings"]["skipped"][0]["source_id"], "SeventySix.esm:5CA061");
    }
}
