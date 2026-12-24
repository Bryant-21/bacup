//! Main-menu and loading-menu artwork: FO76 rows, banners, sliders and the vault numeral are grafted
//! into the FO4 host movies.

use std::collections::{BTreeSet, HashMap};

use indexmap::IndexMap;
use mk_core::py_json::dumps_indent2;
use serde_json::{Map, Value, json};
use swf_native::tag_edit::{remap_menu_fonts, swf_tags};
use swf_native::tags::{DefineShapeTag, PlaceObject2};
use swf_native::types::{BitReader, Matrix};

use crate::tales_ui::hud_source::{
    Frame, bitmap_dependencies, closure, first_frame_placements, inject_art, invalid as bad, placement, rect_len, replace_tags, select_children,
    sprite_tags, states, swf, symbol_ids, tag, transform, u16_at,
};
use crate::tales_ui::ui_contract::resolve_numbered_name;
use crate::tales_ui::Result;

pub const LIST_ENTRIES: [&str; 6] = [
    "MainMenuListEntry",
    "SaveLoadListEntry",
    "SettingsCategoryListEntry",
    "MainMenuHelpListEntry",
    "DLCListEntry",
    "MainMenuInstalledContentListEntry",
];
pub const OPTION_ENTRIES: [&str; 2] = ["SettingsOptionItem", "InputMappingListEntry"];
/// Share of MenuListEntryHover's width taken by its slanted end (measured in game: 95 of 641 px).
const BANNER_TAPER: f64 = 0.15;
const DEFINITIONS: [u16; 14] = [2, 22, 32, 83, 39, 37, 46, 84, 10, 48, 75, 91, 11, 33];

type Tags = Vec<(u16, Vec<u8>)>;
type Bounds = [f64; 4];

fn div(numerator: f64, denominator: f64) -> Result<f64> {
    if denominator == 0.0 { bad("float division by zero") } else { Ok(numerator / denominator) }
}

fn sprite_id(payload: &[u8]) -> Result<u16> {
    match payload.get(..2) {
        Some(b) => Ok(u16::from_le_bytes([b[0], b[1]])),
        None => bad("unpack_from requires a buffer of at least 2 bytes"),
    }
}

fn lookup(ids: &IndexMap<String, u16>, name: &str) -> Result<u16> {
    ids.get(name).copied().map_or_else(|| bad(format!("KeyError: {name}")), Ok)
}

fn pick<'a>(frame: &'a Frame, name: &str) -> Result<&'a PlaceObject2> {
    frame.get(name).map_or_else(|| bad(format!("KeyError: {name}")), Ok)
}

fn names(ids: &IndexMap<String, u16>) -> impl Iterator<Item = &str> {
    ids.keys().map(String::as_str)
}

fn sprite_payload(tags: &[(u16, Vec<u8>)], cid: u16) -> Result<&Vec<u8>> {
    for (code, payload) in tags {
        if *code == 39 && sprite_id(payload)? == cid {
            return Ok(payload);
        }
    }
    bad("StopIteration")
}

fn header(payload: &[u8]) -> &[u8] {
    payload.get(..4).unwrap_or(payload)
}

fn named<'a>(items: &'a [PlaceObject2], name: &str) -> Option<&'a PlaceObject2> {
    items.iter().rev().find(|item| item.name.as_deref() == Some(name))
}

pub fn source_layout(movie: &[u8], root: &str) -> Result<Frame> {
    let tags = swf(swf_tags(movie))?;
    let cid = lookup(&symbol_ids(&tags)?, root)?;
    let frames = if cid != 0 {
        states(sprite_tags(sprite_payload(&tags, cid)?)?)?
    } else {
        states(tags.iter().map(|(code, payload)| (*code, payload.as_slice())))?
    };
    frames.into_iter().next().map_or_else(|| bad("list index out of range"), Ok)
}

pub fn insert_script(movie: &[u8], sources: &[String]) -> Result<Vec<u8>> {
    let mut entries = swf(swf_tags(movie))?;
    let at = entries.iter().position(|(code, _)| *code == 76).map_or_else(|| bad("StopIteration"), Ok)?;
    entries.insert(at, (82, swf(swf_native::compile_as3_do_abc(sources))?));
    replace_tags(movie, &entries)
}

/// Copies `wanted` characters and what they need from `source` into `host`, each bound to its class.
pub fn import_art(
    source: &[u8],
    host: &[u8],
    wanted: &IndexMap<u16, String>,
    prefix: &str,
    children: &HashMap<u16, Vec<&str>>,
) -> Result<Vec<u8>> {
    let mut tags = swf(swf_tags(source))?;
    for (code, payload) in &mut tags {
        if *code == 39
            && let Some(names) = children.get(&sprite_id(payload)?)
        {
            *payload = select_children(payload, names, false)?;
        }
    }
    let mut selected: BTreeSet<(u16, Vec<u8>)> = BTreeSet::new();
    for (cid, name) in wanted {
        selected.extend(closure(&tags, *cid, name)?);
    }
    let dependencies = bitmap_dependencies(&tags, selected.iter())?;
    selected.extend(dependencies);
    let art: Tags = tags.iter().filter(|entry| selected.contains(*entry)).cloned().collect();
    let mut classes = wanted.clone();
    for (code, payload) in &art {
        if *code == 39 {
            let cid = sprite_id(payload)?;
            classes.entry(cid).or_insert_with(|| format!("{prefix}{cid}"));
        }
    }
    let mut exports = (classes.len() as u16).to_le_bytes().to_vec();
    for (cid, name) in &classes {
        exports.extend(cid.to_le_bytes());
        exports.extend(name.as_bytes());
        exports.push(0);
    }
    let mut library: Tags = vec![(69, 8u32.to_le_bytes().to_vec())];
    library.extend(art);
    library.extend([(76, exports), (1, Vec::new()), (0, Vec::new())]);
    let library = swf(remap_menu_fonts(&replace_tags(source, &library)?))?;
    let pairs: Vec<(String, String)> = classes.values().map(|name| (name.clone(), name.clone())).collect();
    let result = inject_art(&library, host, &pairs)?;
    let scripts: Vec<String> = classes
        .values()
        .map(|name| {
            // Keep source selection tweens and their terminal stops; other art stays on its chosen frame.
            let stops: &[u32] = match name.as_str() {
                "B21_MainLarge" => &[0, 8, 9, 17],
                "B21_MainImage" => &[0, 8],
                _ => &[0],
            };
            let frame_scripts: Vec<String> = stops.iter().map(|frame| format!("{frame},halt")).collect();
            format!(
                "package {{ import flash.display.MovieClip; public dynamic class {name} extends MovieClip {{\
                 public function {name}() {{ addFrameScript({}); }} \
                 private function halt():void {{ stop(); }} }} }}",
                frame_scripts.join(",")
            )
        })
        .collect();
    insert_script(&result, &scripts)
}

fn definition(tags: &[(u16, Vec<u8>)], cid: u16) -> Result<(u16, &Vec<u8>)> {
    for (code, payload) in tags {
        if DEFINITIONS.contains(code) && sprite_id(payload)? == cid {
            return Ok((*code, payload));
        }
    }
    bad("StopIteration")
}

/// `[xmin, xmax, ymin, ymax]` in pixels of a shape, or the union of a sprite's first-frame children.
fn bounds(tags: &[(u16, Vec<u8>)], cid: u16) -> Result<Bounds> {
    let (code, payload) = definition(tags, cid)?;
    if code != 39 {
        let mut reader = BitReader::new(payload.get(2..).unwrap_or(&[]));
        let bits = swf(reader.read_ubits(5))? as u32;
        let mut edge = [0.0; 4];
        for value in &mut edge {
            *value = swf(reader.read_sbits(bits))? as f64 / 20.0;
        }
        return Ok(edge);
    }
    let mut boxes = Vec::new();
    for item in frame_children(tags, cid)? {
        let edge = bounds(tags, item.character_id.unwrap_or_default())?;
        let placement = if item.matrix.is_some() { transform(&item)? } else { [1.0, 0.0, 0.0, 1.0, 0.0, 0.0] };
        boxes.push(placed(edge, placement));
    }
    if boxes.is_empty() {
        return bad("min() iterable argument is empty");
    }
    let fold = |at: usize, op: fn(f64, f64) -> f64| boxes.iter().map(|b| b[at]).reduce(op).unwrap_or_default();
    Ok([fold(0, f64::min), fold(1, f64::max), fold(2, f64::min), fold(3, f64::max)])
}

fn frame_children(tags: &[(u16, Vec<u8>)], cid: u16) -> Result<Vec<PlaceObject2>> {
    let (code, payload) = definition(tags, cid)?;
    if code != 39 {
        return Ok(Vec::new());
    }
    Ok(first_frame_placements(payload)?.into_iter().filter(|item| item.character_id.is_some()).collect())
}

fn placed_box(tags: &[(u16, Vec<u8>)], item: &PlaceObject2) -> Result<Bounds> {
    let edge = bounds(tags, item.character_id.map_or_else(|| bad("None"), Ok)?)?;
    if item.matrix.is_none() {
        return bad("'NoneType' object has no attribute 'scale_x'");
    }
    Ok(placed(edge, transform(item)?))
}

/// Box of `edge` under a `transform` placement; rotate/skew are ignored here.
fn placed([x0, x1, y0, y1]: Bounds, [sx, _, _, sy, tx, ty]: [f64; 6]) -> Bounds {
    let (xs, ys) = ((x0 * sx + tx, x1 * sx + tx), (y0 * sy + ty, y1 * sy + ty));
    [xs.0.min(xs.1), xs.0.max(xs.1), ys.0.min(ys.1), ys.0.max(ys.1)]
}

fn py_round(value: f64) -> i64 {
    value.round_ties_even() as i64
}

fn fit(art: Bounds, target: Bounds) -> Result<Matrix> {
    let sx = div(target[1] - target[0], art[1] - art[0])?;
    let sy = div(target[3] - target[2], art[3] - art[2])?;
    Ok(Matrix {
        scale_x: sx,
        scale_y: sy,
        translate_x: py_round((target[0] - art[0] * sx) * 20.0),
        translate_y: py_round((target[2] - art[2] * sy) * 20.0),
        ..Matrix::default()
    })
}

fn collapsed() -> Matrix {
    Matrix { scale_x: 0.0, scale_y: 0.0, ..Matrix::default() }
}

fn place_matrix(depth: u16, cid: u16, matrix: Matrix) -> Vec<u8> {
    tag(26, &PlaceObject2 { depth, character_id: Some(cid), matrix: Some(matrix), ..PlaceObject2::default() }.to_bytes())
}

fn matrix_mut(item: &mut PlaceObject2) -> Result<&mut Matrix> {
    item.matrix.as_mut().map_or_else(|| bad("'NoneType' object has no attribute 'translate_x'"), Ok)
}

pub fn main_art(source_menu: &[u8], source_list: &[u8], host: &[u8]) -> Result<(Vec<u8>, Value)> {
    let list_tags = swf(swf_tags(source_list))?;
    let symbols = symbol_ids(&list_tags)?;
    let large = resolve_numbered_name(names(&symbols), "MenuListComponent_fla.MainMenuEntryLarge_", "main menu large row")?;
    let small = resolve_numbered_name(names(&symbols), "MenuListComponent_fla.MainMenuEntrySmall_", "main menu small row")?;
    let image = resolve_numbered_name(
        names(&symbols),
        "MenuListComponent_fla.MainMenuImageBody_",
        "main menu Vault Boy tween",
    )?;
    let large_id = lookup(&symbols, &large)?;
    let wanted: IndexMap<u16, String> = [
        (large_id, "B21_MainLarge".to_string()),
        (lookup(&symbols, &small)?, "B21_MainSmall".to_string()),
        (lookup(&symbols, &image)?, "B21_MainImage".to_string()),
    ]
    .into_iter()
    .collect();
    let children = HashMap::from([(large_id, vec!["Sizer_mc", "HitArea_mc", "Spinner_mc", "Text_mc", "Image_mc", "Backer_mc"])]);
    let host = import_art(source_list, host, &wanted, "B21_MainArt", &children)?;
    let menu_root = source_layout(source_menu, "SeventySixMenu")?;
    let main = transform(pick(&menu_root, "MainList")?)?;
    let component = transform(pick(&source_layout(source_menu, "SeventySixMenuMain")?, "MenuList_mc")?)?;
    let entry = transform(pick(&source_layout(source_list, "MainMenuEntry")?, "EntryInternal_mc")?)?;
    let sprite = sprite_payload(&list_tags, lookup(&symbols, "MainMenuEntry")?)?;
    let sprite_states = states(sprite_tags(sprite)?)?;
    let small_entry = transform(pick(
        sprite_states.get(1).map_or_else(|| bad("list index out of range"), Ok)?,
        "EntryInternal_mc",
    )?)?;
    let menu_tags = swf(swf_tags(source_menu))?;
    let menu_symbols = symbol_ids(&menu_tags)?;
    let sub_list = transform(pick(
        &source_layout(
            source_menu,
            &resolve_numbered_name(names(&menu_symbols), "SeventySixMenu_fla.SubListAnimation_", "settings category list")?,
        )?,
        "SubList",
    )?)?;
    let secondary = transform(pick(
        &source_layout(
            source_menu,
            &resolve_numbered_name(names(&menu_symbols), "SeventySixMenu_fla.SecondarySubListAnimation_", "secondary list")?,
        )?,
        "SecondarySubList",
    )?)?;
    let sum = |a: [f64; 6], b: [f64; 6]| json!([a[4] + b[4], a[5] + b[5]]);
    let tail = |name: &str| -> Result<Value> {
        let t = transform(pick(&menu_root, name)?)?;
        Ok(json!([t[4], t[5]]))
    };
    let mut panels = Map::new();
    panels.insert("categories".into(), sum(transform(pick(&menu_root, "SubListAnimation")?)?, sub_list));
    panels.insert("options".into(), tail("SettingsList_mc")?);
    panels.insert("controls".into(), tail("InputMappingList_mc")?);
    panels.insert("hints".into(), tail("ButtonHintBar_mc")?);
    panels.insert("saves".into(), sum(transform(pick(&menu_root, "SecondarySubListAnimation")?)?, secondary));
    let (x, y) = (main[4] + component[4], main[5] + component[5]);
    let (host, row_ratio) = entry_art(source_menu, source_list, &host)?;
    panels.insert("rowRatio".into(), json!(row_ratio));
    let layout = json!({
        "x": x,
        "y": y,
        "large": entry,
        "small": small_entry,
        "panels": panels,
        "source": {
            "menu": "seventysixmenu.swf",
            "rows": "menulistcomponent.swf",
            "large": large,
            "small": small,
            "image": image,
        },
    });
    Ok((host, layout))
}

/// The yellow menu banner for lists, the option-row bar over a dark row background for settings and controls.
/// The stock entry classes keep driving it (they show `border` only on the selected row and turn its text black).
/// Also returns the scale that makes a stock settings row as tall as FO76's.
pub fn entry_art(source_menu: &[u8], source_list: &[u8], host: &[u8]) -> Result<(Vec<u8>, f64)> {
    let list_tags = swf(swf_tags(source_list))?;
    let menu_tags = swf(swf_tags(source_menu))?;
    let list_symbols = symbol_ids(&list_tags)?;
    let hover = lookup(
        &list_symbols,
        &resolve_numbered_name(names(&list_symbols), "MenuListComponent_fla.MenuListEntryHover_", "menu list highlight")?,
    )?;
    let menu_symbols = symbol_ids(&menu_tags)?;
    let children = frame_children(&menu_tags, lookup(&menu_symbols, "SettingsOptionItem")?)?;
    let border = named(&children, "border").and_then(|item| item.character_id);
    let mut backing = Vec::new();
    for item in &children {
        let cid = item.character_id.unwrap_or_default();
        if frame_children(&menu_tags, cid)?.iter().any(|child| child.name.as_deref() == Some("EntryBG_mc")) {
            backing.push(cid);
        }
    }
    let (Some(border), &[backing]) = (border, backing.as_slice()) else { return bad("FO76 settings row art changed") };
    let list_banner = bounds(&list_tags, hover)?;
    let option_banner = bounds(&menu_tags, border)?;
    let option_row_bg = bounds(&menu_tags, backing)?;
    let none = HashMap::new();
    let one = |cid: u16, name: &str| IndexMap::from([(cid, name.to_string())]);
    let mut host = import_art(source_list, host, &one(hover, "B21_ListBanner"), "B21_ListArt", &none)?;
    let wanted: IndexMap<u16, String> =
        [(border, "B21_OptionBanner".to_string()), (backing, "B21_OptionRowBG".to_string())].into_iter().collect();
    host = import_art(source_menu, &host, &wanted, "B21_OptionArt", &none)?;
    let preview = |name: &str| {
        named(&children, name)
            .and_then(|item| item.character_id)
            .map_or_else(|| bad(format!("KeyError: '{name}'")), Ok)
    };
    let wanted: IndexMap<u16, String> =
        [(preview("ColorPreview_mc")?, "B21_ColorFace".to_string()), (preview("ColorPreviewBG_mc")?, "B21_ColorBG".to_string())]
            .into_iter()
            .collect();
    host = import_art(source_menu, &host, &wanted, "B21_ColorArt", &none)?;
    let slider_children = frame_children(&menu_tags, lookup(&menu_symbols, "Option_Scrollbar")?)?;
    let source_slider =
        |name: &str| named(&slider_children, name).map_or_else(|| bad(format!("KeyError: '{name}'")), Ok);
    let wanted: IndexMap<u16, String> = [
        (source_slider("Track_mc")?.character_id.unwrap_or_default(), "B21_SliderTrack".to_string()),
        (source_slider("Thumb_mc")?.character_id.unwrap_or_default(), "B21_SliderThumb".to_string()),
    ]
    .into_iter()
    .collect();
    host = import_art(source_menu, &host, &wanted, "B21_SliderArt", &none)?;
    let tags = swf(swf_tags(&host))?;
    let ids = symbol_ids(&tags)?;
    // OG has no Installed Content screen, so its host lacks that row class.
    let mut entries: IndexMap<u16, &str> = IndexMap::new();
    for name in LIST_ENTRIES.into_iter().chain(OPTION_ENTRIES) {
        if ids.contains_key(name) || name != "MainMenuInstalledContentListEntry" {
            entries.insert(lookup(&ids, name)?, name);
        }
    }
    for (code, payload) in &tags {
        if *code != 39 {
            continue;
        }
        let cid = sprite_id(payload)?;
        if !entries.contains_key(&cid) {
            for item in frame_children(&tags, cid)? {
                if let Some(name) = item.character_id.and_then(|id| entries.get(&id)) {
                    return bad(format!("{name} is placed on a timeline"));
                }
            }
        }
    }
    let mut rebuilt: IndexMap<u16, Vec<u8>> = IndexMap::new();
    let reference = source_layout(&host, "MainMenu")?;
    let reference = pick(&reference, "ColorReference_mc")?.character_id.map_or_else(|| bad("StopIteration"), Ok)?;
    let payload = definition(&tags, reference)?.1;
    let mut reference_tags = Vec::new();
    for (code, body) in sprite_tags(payload)? {
        match placement(code, body)? {
            Some(mut item) if item.name.as_deref() == Some("ColorSwatch_mc") => {
                // Preserve the native onPipboyColorUpdate target so the sample uses the actual game color.
                reference_tags.extend(place_matrix(item.depth, lookup(&ids, "B21_ColorBG")?, Matrix::default()));
                item.depth += 1;
                let face = lookup(&ids, "B21_ColorFace")?;
                item.character_id = Some(face);
                item.matrix = Some(fit(bounds(&tags, face)?, [18.0, 78.0, 10.0, 87.0])?);
                reference_tags.extend(tag(code, &item.to_bytes()));
            }
            Some(mut item) if item.name.as_deref() == Some("ColorText_tf") => {
                // The selection handler still writes to this field; retain the binding without drawing it.
                item.depth += 1;
                item.matrix = Some(collapsed());
                reference_tags.extend(tag(code, &item.to_bytes()));
            }
            _ => reference_tags.extend(tag(code, body)),
        }
    }
    rebuilt.insert(reference, [header(payload), &reference_tags].concat());
    let option_box = bounds(&tags, lookup(&ids, "SettingsOptionItem")?)?;
    let row_ratio = div(option_banner[3] - option_banner[2], option_box[3] - option_box[2])?;
    let category = source_layout(
        source_menu,
        &resolve_numbered_name(names(&menu_symbols), "SeventySixMenu_fla.SubListAnimation_", "settings category list")?,
    )?;
    let category_x = transform(pick(&source_layout(source_menu, "SeventySixMenu")?, "SubListAnimation")?)?[4]
        + transform(pick(&category, "SubList")?)?[4];
    let slider = lookup(&ids, "Option_Scrollbar")?;
    let payload = definition(&tags, slider)?.1;
    let mut slider_tags = Vec::new();
    for (code, body) in sprite_tags(payload)? {
        match placement(code, body)? {
            Some(mut item) if matches!(item.name.as_deref(), Some("Track_mc" | "Thumb_mc")) => {
                let track = item.name.as_deref() == Some("Track_mc");
                let current = placed_box(&tags, &item)?;
                let source_box = placed_box(&menu_tags, source_slider(if track { "Track_mc" } else { "Thumb_mc" })?)?;
                let height = div(source_box[3] - source_box[2], row_ratio)?;
                let middle = (current[2] + current[3]) / 2.0;
                let width = if track { current[1] - current[0] } else { div(source_box[1] - source_box[0], row_ratio)? };
                let cid = lookup(&ids, if track { "B21_SliderTrack" } else { "B21_SliderThumb" })?;
                item.character_id = Some(cid);
                item.matrix = Some(fit(
                    bounds(&tags, cid)?,
                    [current[0], current[0] + width, middle - height / 2.0, middle + height / 2.0],
                )?);
                slider_tags.extend(tag(code, &item.to_bytes()));
            }
            Some(mut item) if matches!(item.name.as_deref(), Some("LeftArrow_mc" | "RightArrow_mc")) => {
                item.matrix = Some(collapsed());
                slider_tags.extend(tag(code, &item.to_bytes()));
            }
            _ => slider_tags.extend(tag(code, body)),
        }
    }
    rebuilt.insert(slider, [header(payload), &slider_tags].concat());
    let (mut widths, mut heights): (HashMap<&str, f64>, HashMap<&str, f64>) = (HashMap::new(), HashMap::new());
    for (&cid, &name) in &entries {
        let payload = sprite_payload(&tags, cid)?;
        let kids = frame_children(&tags, cid)?;
        let border = kids.iter().find(|item| item.name.as_deref() == Some("border"));
        let border = border.map_or_else(|| bad("StopIteration"), Ok)?;
        let depths: BTreeSet<u16> = kids.iter().map(|item| item.depth).collect();
        let mut area = placed_box(&tags, border)?;
        let option = OPTION_ENTRIES.contains(&name);
        if option {
            let full = bounds(&tags, cid)?;
            area = [area[0], area[1], full[2], full[3]];
        }
        heights.insert(name, area[3] - area[2]);
        if option {
            // FO76's option rows are much wider. The stock control stays at the fixed x the class gives it,
            // so the row grows to the left, taking its label along.
            let width = div((area[3] - area[2]) * (option_banner[1] - option_banner[0]), option_banner[3] - option_banner[2])?
                - (area[1] - area[0]);
            widths.insert(name, width);
            area = [area[0] - width, area[1], area[2], area[3]];
        } else if name == "MainMenuListEntry" || name == "SettingsCategoryListEntry" {
            area = [div(-category_x, row_ratio)?, div(list_banner[1], row_ratio)?, area[2], area[3]];
        } else if name == "SaveLoadListEntry" {
            // The play time is right-aligned to the stock row, and FO76's banner tapers over its last
            // part, cutting the text; extend it until the full-height part reaches the row's end.
            area = [area[0], area[1] + (area[1] - area[0]) * BANNER_TAPER / (1.0 - BANNER_TAPER), area[2], area[3]];
        }
        let mut output = Vec::new();
        for (code, body) in sprite_tags(payload)? {
            match placement(code, body)? {
                Some(mut item) if option && item.name.as_deref() == Some("textField") => {
                    if code != 26 || item.matrix.is_none() {
                        return bad(format!("Unexpected {name} label placement"));
                    }
                    matrix_mut(&mut item)?.translate_x -= py_round(widths[name] * 20.0);
                    output.extend(tag(26, &item.to_bytes()));
                }
                Some(mut item) if item.name.as_deref() == Some("border") => {
                    if code != 26 || item.matrix.is_none() || (depths.contains(&(item.depth + 1)) && option) {
                        return bad(format!("Unexpected {name} border placement"));
                    }
                    let (banner, banner_art) =
                        if option { ("B21_OptionBanner", option_banner) } else { ("B21_ListBanner", list_banner) };
                    if option {
                        output.extend(place_matrix(item.depth, lookup(&ids, "B21_OptionRowBG")?, fit(option_row_bg, area)?));
                        item.depth += 1;
                    }
                    item.character_id = Some(lookup(&ids, banner)?);
                    item.matrix = Some(fit(banner_art, area)?);
                    output.extend(tag(26, &item.to_bytes()));
                }
                _ => output.extend(tag(code, body)),
            }
        }
        rebuilt.insert(cid, [header(payload), &output].concat());
    }
    let mut lists: HashMap<u16, Vec<u8>> = HashMap::new();
    for (list_name, entry) in [("OptionsList", "SettingsOptionItem"), ("InputMappingList", "InputMappingListEntry")] {
        let cid = lookup(&ids, list_name)?;
        let payload = sprite_payload(&tags, cid)?;
        let mut output = Vec::new();
        for (code, body) in sprite_tags(payload)? {
            match placement(code, body)? {
                Some(mut item) if matches!(item.name.as_deref(), Some("border" | "ScrollUp" | "ScrollDown")) => {
                    if code != 26 || item.matrix.is_none() {
                        return bad(format!("Unexpected {list_name} {} placement", item.name.as_deref().unwrap_or_default()));
                    }
                    let width = widths.get(entry).copied().map_or_else(|| bad(format!("KeyError: '{entry}'")), Ok)?;
                    if item.name.as_deref() == Some("border") {
                        let area = placed_box(&tags, &item)?;
                        let art = bounds(&tags, item.character_id.map_or_else(|| bad("None"), Ok)?)?;
                        item.matrix = Some(fit(art, [area[0] - width, area[1], area[2], area[3]])?);
                    } else {
                        matrix_mut(&mut item)?.translate_x -= py_round(width * 20.0);
                    }
                    output.extend(tag(26, &item.to_bytes()));
                }
                _ => output.extend(tag(code, body)),
            }
        }
        lists.insert(cid, [header(payload), &output].concat());
    }
    let mut kept: Tags = Vec::new();
    for (code, payload) in tags {
        if code != 39 {
            kept.push((code, payload));
            continue;
        }
        let cid = sprite_id(&payload)?;
        if !rebuilt.contains_key(&cid) {
            kept.push((code, lists.get(&cid).cloned().unwrap_or(payload)));
        }
    }
    // The rows place art defined after them, and definitions must precede use.
    let at = kept
        .iter()
        .rposition(|(code, _)| DEFINITIONS.contains(code))
        .map_or_else(|| bad("max() iterable argument is empty"), |at| Ok(at + 1))?;
    kept.splice(at..at, rebuilt.into_values().map(|payload| (39, payload)));
    let ratio = div(option_banner[3] - option_banner[2], heights["SettingsOptionItem"])?;
    // Panels scale so a stock row is as tall as FO76's, which is measured in its 1920x1080 layout.
    Ok((replace_tags(&host, &kept)?, ratio))
}

/// Also returns the id of the shape that was swapped.
pub fn loading_logo(source: &[u8], numeral_svg: &str) -> Result<(Vec<u8>, u16)> {
    let tags = swf(swf_tags(source))?;
    let logo = pick(&source_layout(source, "LoadingMenu")?, "VaultTecLogo_mc")?.character_id;
    let logo = logo.map_or_else(|| bad("StopIteration"), Ok)?;
    let spinner = frame_children(&tags, logo)?
        .first()
        .and_then(|item| item.character_id)
        .map_or_else(|| bad("list index out of range"), Ok)?;
    let timeline = definition(&tags, spinner)?.1;
    let mut updates = BTreeSet::new();
    for (code, body) in sprite_tags(timeline)? {
        if let Some(item) = placement(code, body)?
            && item.character_id.is_none()
        {
            updates.insert(item.depth);
        }
    }
    let fixed: Vec<PlaceObject2> =
        frame_children(&tags, spinner)?.into_iter().filter(|item| !updates.contains(&item.depth)).collect();
    let [fixed] = fixed.as_slice() else { return bad("FO76 vault logo must have one stationary numeral") };
    let children = frame_children(&tags, fixed.character_id.unwrap_or_default())?;
    let [child] = children.as_slice() else { return bad("FO76 vault numeral must contain one vector shape") };
    let shape_id = child.character_id.unwrap_or_default();
    let (code, original) = definition(&tags, shape_id)?;
    let old = swf(DefineShapeTag::parse(original, code))?.shape;
    let mut shape = swf(swf_native::svg_io::svg_to_shapes(numeral_svg))?
        .into_iter()
        .next()
        .map_or_else(|| bad("list index out of range"), Ok)?;
    shape.shape_id = shape_id;
    shape.shape_version = old.shape_version;
    shape.edge_bounds = old.edge_bounds.map(|_| shape.bounds);
    let replacement = swf(DefineShapeTag { shape, tag_id: code }.to_bytes())?;
    let swapped: Tags = tags
        .iter()
        .map(|(c, p)| (*c, if *c == code && p == original { replacement.clone() } else { p.clone() }))
        .collect();
    Ok((replace_tags(source, &swapped)?, shape_id))
}

/// One FO76 title-menu Vault Boy rasterized for the native menu as a sprite sheet. Boxes are `[x, y, width, height]`
/// in 1920x1080 stage pixels, x from the large row's label left edge and y from the top of its banner.
pub struct TitleArt {
    /// The frame label FO76's rows pick the art by (`play`, `character`, `friends` ...).
    pub label: String,
    /// `frames` equal cells, row-major in `columns` columns; each cell covers the union of every frame's bounds.
    pub png: Vec<u8>,
    /// Where the art's union box sits on the selected row; unselected rows show none.
    pub selected: [f64; 4],
    pub frames: usize,
    pub columns: usize,
    pub fps: f64,
    /// False when the clip's last frame calls `stop()`.
    pub looping: bool,
}

const SHEET_LIMIT: u32 = 8192;

/// `(columns, rows, cell [w, h], scale)`, shrunk so neither edge passes [`SHEET_LIMIT`].
fn sheet_layout(frames: usize, size: [f32; 2], scale: f32) -> (usize, usize, [u32; 2], f32) {
    let columns = (frames as f64).sqrt().ceil().max(1.0) as usize;
    let rows = frames.div_ceil(columns).max(1);
    // A cell of floor(limit / n) - 1 scaled px still fits after ceil.
    let fit = |count: usize, edge: f32| ((SHEET_LIMIT / count as u32) as f32 - 1.0) / edge;
    let scale = scale.min(fit(columns, size[0])).min(fit(rows, size[1]));
    (columns, rows, size.map(|edge| (edge * scale).ceil() as u32), scale)
}

fn frame_origin(index: usize, columns: usize, cell: [u32; 2], union: [f32; 4], frame: [f32; 4], scale: f32) -> [i64; 2] {
    let cell_at = [(index % columns) as u32 * cell[0], (index / columns) as u32 * cell[1]];
    [0, 1].map(|axis| i64::from(cell_at[axis]) + ((frame[axis] - union[axis]) * scale).floor() as i64)
}

fn movie_fps(source: &[u8]) -> Result<f64> {
    let body = swf(swf_native::container::decompress(source))?.body;
    Ok(f64::from(u16_at(&body, rect_len(&body)?)?) / 256.0)
}

/// `None` when a frame cannot be drawn.
fn render_sheet(source: &[u8], cid: u16, frames: usize, scale: f32) -> Option<(Vec<u8>, usize, [f32; 4])> {
    let numbers: Vec<u16> = (1..=frames as u16).collect();
    let bounds: Vec<[f32; 4]> =
        swf_native::stage_render::sprite_frame_bounds(source, cid, &numbers).ok()?.into_iter().collect::<Option<_>>()?;
    let union = bounds.iter().fold(bounds[0], |u, b| [u[0].min(b[0]), u[1].min(b[1]), u[2].max(b[2]), u[3].max(b[3])]);
    let (columns, rows, cell, scale) = sheet_layout(frames, [union[2] - union[0], union[3] - union[1]], scale);
    let mut sheet = image::RgbaImage::new(columns as u32 * cell[0], rows as u32 * cell[1]);
    for (index, &number) in numbers.iter().enumerate() {
        let frame = swf_native::stage_render::render_scaled(source, number, cid, &[], scale).ok()?;
        let pixels = image::load_from_memory_with_format(&frame.png, image::ImageFormat::Png).ok()?.into_rgba8();
        let [x, y] = frame_origin(index, columns, cell, union, frame.bounds, scale);
        image::imageops::replace(&mut sheet, &pixels, x, y);
    }
    let mut png = Vec::new();
    sheet.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).ok()?;
    Some((png, columns, union))
}

fn loops(source: &[u8], symbols: &IndexMap<String, u16>, cid: u16, frames: usize) -> bool {
    let Some(class) = symbols.iter().find(|(_, id)| **id == cid).map(|(name, _)| name) else { return true };
    // Frame methods sit in the movie's internal namespace, which `decompile_method` labels can't name.
    let Ok(text) = swf_native::decompile::decompile_class(source, class) else { return true };
    let Some((_, script)) = text.split_once(&format!("function frame{frames}(")) else { return true };
    !script.split("function ").next().unwrap_or_default().contains("stop()")
}

fn frame_labels(payload: &[u8]) -> Result<Vec<(String, usize)>> {
    let mut labels = Vec::new();
    let mut frame = 0;
    for (code, body) in sprite_tags(payload)? {
        match code {
            1 => frame += 1,
            43 => {
                let name = body.split(|byte| *byte == 0).next().unwrap_or_default();
                labels.push((String::from_utf8_lossy(name).into_owned(), frame));
            }
            _ => {}
        }
    }
    Ok(labels)
}

/// `art` is authored `[left, top, right, bottom]`; rotation is ignored as `placed` does.
fn nested_box(outer: [f64; 6], inner: [f64; 6], art: [f32; 4]) -> [f64; 4] {
    let [l, t, r, b] = art.map(f64::from);
    let (sx, sy) = (outer[0] * inner[0], outer[3] * inner[3]);
    [outer[4] + outer[0] * (inner[4] + inner[0] * l), outer[5] + outer[3] * (inner[5] + inner[3] * t), sx * (r - l), sy * (b - t)]
}

/// One image per frame label of the large rows' image clip, rasterized at `scale` times its authored size.
/// Art the renderer cannot draw (unsupported masks) is left out and named in the second list.
pub fn title_art(source_list: &[u8], scale: f32) -> Result<(Vec<TitleArt>, Vec<String>)> {
    let tags = swf(swf_tags(source_list))?;
    let symbols = symbol_ids(&tags)?;
    let large = resolve_numbered_name(names(&symbols), "MenuListComponent_fla.MainMenuEntryLarge_", "main menu large row")?;
    let row = states(sprite_tags(sprite_payload(&tags, lookup(&symbols, &large)?)?)?)?;
    let (off_row, on_row) = match row.as_slice() {
        [off, on, ..] => (off, on),
        _ => return bad("FO76 large title row lost its rollOn frame"),
    };
    let text = pick(off_row, "Text_mc")?;
    let label_left = transform(text)?[4] + bounds(&tags, text.character_id.map_or_else(|| bad("None"), Ok)?)?[0];
    let banner_top = placed_box(&tags, pick(on_row, "Backer_mc")?)?[2];
    let image = pick(off_row, "Image_mc")?;
    let image_cid = image.character_id.map_or_else(|| bad("None"), Ok)?;
    let image_frames = states(sprite_tags(sprite_payload(&tags, image_cid)?)?)?;
    let (Some(first), Some(last)) = (image_frames.first(), image_frames.last()) else { return bad("FO76 title image has no frames") };
    let body = pick(first, "ImageBody_mc")?;
    let (row_image, on_body) = (transform(image)?, transform(pick(last, "ImageBody_mc")?)?);
    let compose = |outer: [f64; 6]| {
        let mut m = outer;
        m[4] = row_image[4] + row_image[0] * outer[4];
        m[5] = row_image[5] + row_image[3] * outer[5];
        m[0] *= row_image[0];
        m[3] *= row_image[3];
        m
    };
    let on_body = compose(on_body);
    let vault_boys = body.character_id.map_or_else(|| bad("None"), Ok)?;
    let payload = sprite_payload(&tags, vault_boys)?;
    let frames = states(sprite_tags(payload)?)?;
    let fps = movie_fps(source_list)?;
    let (mut art, mut skipped) = (Vec::new(), Vec::new());
    for (label, frame) in frame_labels(payload)? {
        let Some(item) = frames.get(frame).and_then(|placed| placed.values().find(|item| item.character_id.is_some())) else {
            skipped.push(label);
            continue;
        };
        let inner = transform(item)?;
        let cid = item.character_id.unwrap_or_default();
        let count = sprite_tags(sprite_payload(&tags, cid)?)?.iter().filter(|(code, _)| *code == 1).count().max(1);
        match render_sheet(source_list, cid, count, scale) {
            Some((png, columns, union)) => {
                let relative = |[x, y, w, h]: [f64; 4]| [x - label_left, y - banner_top, w, h];
                art.push(TitleArt {
                    selected: relative(nested_box(on_body, inner, union)),
                    looping: loops(source_list, &symbols, cid, count),
                    label,
                    png,
                    frames: count,
                    columns,
                    fps,
                });
            }
            None => skipped.push(label),
        }
    }
    Ok((art, skipped))
}

/// `json.dumps(value)` with CPython's default separators; the indented form is line-structural
/// because string contents never carry a raw newline.
fn dumps(value: &Value) -> String {
    let mut out = String::new();
    for (index, line) in dumps_indent2(value).split('\n').enumerate() {
        if index > 0 && out.ends_with(',') {
            out.push(' ');
        }
        out.push_str(line.trim_start_matches(' '));
    }
    out
}

pub fn layout_script(main: &Value, loading: &Value) -> String {
    format!(
        "package {{ public class B21_MenuLayout {{ public static var main:Object = {}; \
         public static var loading:Object = {}; }} }}",
        dumps(main),
        dumps(loading)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_script_uses_default_json_separators() {
        let main = json!({"x": 1.0, "rows": [1.5, 2.0], "empty": {}, "text": "a, b"});
        assert_eq!(
            layout_script(&main, &json!({})),
            "package { public class B21_MenuLayout { public static var main:Object = \
             {\"x\": 1.0, \"rows\": [1.5, 2.0], \"empty\": {}, \"text\": \"a, b\"}; \
             public static var loading:Object = {}; } }"
        );
    }

    #[test]
    fn frame_labels_count_show_frames() {
        let mut payload = vec![1, 0, 3, 0];
        for (code, body) in [(43u16, b"play\0".as_slice()), (1, b""), (1, b""), (43, b"character\0\x01"), (1, b""), (0, b"")] {
            payload.extend(tag(code, body));
        }
        assert_eq!(frame_labels(&payload).unwrap(), [("play".to_string(), 0), ("character".to_string(), 2)]);
    }

    #[test]
    fn nested_box_composes_scale_and_offsets() {
        let row = [0.5, 0.0, 0.0, 0.5, -100.0, 10.0];
        let image = [1.0, 0.0, 0.0, 1.0, 4.0, -2.0];
        assert_eq!(nested_box(row, image, [-10.0, -20.0, 30.0, 40.0]), [-103.0, -1.0, 20.0, 30.0]);
    }

    #[test]
    fn title_art_reads_fo76_rows() {
        let movie = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../extracted/fo76/interface/menulistcomponent.swf");
        let Ok(movie) = source_vfs::read(&movie) else {
            eprintln!("skipped: extracted FO76 menulistcomponent.swf missing");
            return;
        };
        let (art, _) = title_art(&movie, 1.25).unwrap();
        let play = art.iter().find(|art| art.label == "play").unwrap();
        assert!(art.iter().any(|art| art.label == "character"));
        assert_eq!((play.frames, play.columns, play.looping), (98, 10, true));
        assert!(art.iter().any(|art| art.label == "store" && art.frames == 44 && !art.looping));
        let sheet = image::load_from_memory(&play.png).unwrap();
        assert!(sheet.width() % 10 == 0 && sheet.height() % 10 == 0 && sheet.width().max(sheet.height()) <= SHEET_LIMIT);
        // Measured on FO76's 1080p title menu: frame 1 spans x 24-264, y 238-374 with the label at 223 and the banner
        // top at 310; the union of all frames holds it.
        let [x, y, w, h] = play.selected;
        assert!(x <= 24.0 - 223.0 + 4.0 && y <= 238.0 - 310.0 + 4.0, "{:?}", play.selected);
        assert!(x + w >= 264.0 - 223.0 - 4.0 && y + h >= 374.0 - 310.0 - 4.0, "{:?}", play.selected);
    }

    #[test]
    fn sheet_layout_packs_square_grid_under_limit() {
        assert_eq!(sheet_layout(98, [240.0, 138.0], 1.25), (10, 10, [300, 173], 1.25));
        assert_eq!(sheet_layout(1, [10.0, 10.0], 2.0), (1, 1, [20, 20], 2.0));
        let (columns, rows, cell, _) = sheet_layout(98, [2000.0, 500.0], 2.0);
        assert!(columns as u32 * cell[0] <= SHEET_LIMIT && rows as u32 * cell[1] <= SHEET_LIMIT, "{cell:?}");
        // Frame 12 is row 1, column 1; its bounds start 3 px right and 2 px below the union at 2x.
        assert_eq!(frame_origin(11, 10, [300, 173], [-10.0, -20.0, 0.0, 0.0], [-7.0, -18.0, 0.0, 0.0], 2.0), [306, 177]);
    }

    #[test]
    fn fit_maps_art_onto_the_box() {
        let matrix = fit([0.0, 10.0, 0.0, 20.0], [5.0, 25.0, 10.0, 20.0]).unwrap();
        assert_eq!((matrix.scale_x, matrix.scale_y, matrix.translate_x, matrix.translate_y), (2.0, 0.5, 100, 200));
        assert!(fit([1.0, 1.0, 0.0, 1.0], [0.0, 1.0, 0.0, 1.0]).is_err());
    }
}
