//! FO76 reputation widget artwork for the native map: layout numbers plus one BC7 image per
//! faction tier, rendered from frozen frames of the source timelines.

use std::collections::HashMap;
use std::io::Cursor;
use std::path::Path;

use serde_json::{Value, json};
use swf_native::tag_edit::swf_tags;
use swf_native::tags::{DefineShapeTag, PlaceObject2};

use super::common::{Newline, write_manifest};
use super::fullscreen_map::PLUGIN_ASSETS_REL;
use super::hud_source::{
    Frame, SYMBOL_CLASS, SymbolIds, display_lists, inject_art, invalid, replace_tags, resolve_class_placements,
    select_children, sprite_tags, states, swf, symbol_ids, tag, transform, u16_at,
};
use super::image_ops::{Rgba, load_png, merge, write_ui_dds};
use super::ui_contract::resolve_numbered_name;
use super::{Result, TalesUiError};
use crate::catalogs::source::sha256_bytes;

const OUTPUT: &str = "reputation";
const SOURCES: [&str; 2] = ["socialreputationwidget.swf", "reputationlibrary.swf"];
const ENTRY: &str = "SocialReputationWidgetEntry";
const SCALE: f32 = 2.0;

pub type Assets = Vec<(String, Vec<u8>)>;
pub type Sources = Vec<(String, Vec<u8>)>;

/// Removes the source's cream tint from the blue channel; alpha and black outlines stay.
pub fn neutralize_emblem(data: &[u8]) -> Result<Vec<u8>> {
    let image = load_png(data)?;
    let mut lut = [0u8; 256];
    for (value, slot) in lut.iter_mut().enumerate() {
        *slot = (value as f64 * 255.0 / 203.0).round_ties_even().min(255.0) as u8;
    }
    let neutral = merge(&image.channel(0), &image.channel(1), &image.channel(2).point(&lut), &image.channel(3));
    encode_png(&neutral)
}

fn encode_png(image: &Rgba) -> Result<Vec<u8>> {
    let buffer = image::RgbaImage::from_raw(image.width as u32, image.height as u32, image.data.clone())
        .ok_or_else(|| TalesUiError::Invalid("PNG buffer size mismatch".into()))?;
    let mut out = Cursor::new(Vec::new());
    buffer
        .write_to(&mut out, image::ImageFormat::Png)
        .map_err(|error| TalesUiError::Invalid(format!("PNG encode failed: {error}")))?;
    Ok(out.into_inner())
}

/// Placements on stage after the `frame`th ShowFrame, `move` placements resolved against
/// whatever the depth held before.
pub fn frame_objects(payload: &[u8], frame: usize) -> Result<Vec<PlaceObject2>> {
    let lists = display_lists(sprite_tags(payload)?, true)?;
    frame
        .checked_sub(1)
        .and_then(|index| lists.into_iter().nth(index))
        .map_or_else(|| invalid(format!("Reputation sprite has no frame {frame}")), Ok)
}

pub fn freeze(payload: &[u8], frame: usize) -> Result<Vec<u8>> {
    let mut out = payload.get(..2).unwrap_or(payload).to_vec();
    out.extend_from_slice(&1u16.to_le_bytes());
    for item in frame_objects(payload, frame)? {
        out.extend(tag(26, &item.to_bytes()));
    }
    out.extend(tag(1, &[]));
    out.extend(tag(0, &[]));
    Ok(out)
}

fn symbol(symbols: &SymbolIds, name: &str) -> Result<u16> {
    symbols.get(name).copied().map_or_else(|| invalid(format!("Missing reputation symbol: {name}")), Ok)
}

fn sprite(sprites: &HashMap<u16, Vec<u8>>, id: Option<u16>) -> Result<&Vec<u8>> {
    id.and_then(|id| sprites.get(&id)).map_or_else(|| invalid("Missing reputation sprite"), Ok)
}

fn child<'a>(frame: &'a Frame, name: &str) -> Result<&'a PlaceObject2> {
    frame.get(name).map_or_else(|| invalid(format!("Missing reputation placement: {name}")), Ok)
}

fn first_frame(entries: Vec<(u16, &[u8])>) -> Result<Frame> {
    states(entries)?.into_iter().next().map_or_else(|| invalid("Reputation sprite has no frames"), Ok)
}

fn only_object(payload: &[u8], frame: usize) -> Result<PlaceObject2> {
    frame_objects(payload, frame)?.into_iter().next().map_or_else(|| invalid("Reputation frame is empty"), Ok)
}

fn pixels(item: &PlaceObject2) -> Result<(f64, f64)> {
    let matrix = item.matrix.map_or_else(|| invalid("Missing source transform"), Ok)?;
    Ok((matrix.translate_x as f64 / 20.0, matrix.translate_y as f64 / 20.0))
}

fn character(item: &PlaceObject2) -> Result<u16> {
    item.character_id.map_or_else(|| invalid("Reputation placement has no character"), Ok)
}

pub fn source_assets(source_root: &Path) -> Result<(Sources, Value, Assets)> {
    let sources: Sources = SOURCES
        .iter()
        .map(|name| Ok((name.to_string(), crate::util::named_fs::source::read(source_root.join("interface").join(name))?)))
        .collect::<Result<_>>()?;
    let library = &sources[1].1;
    let pairs: Vec<(String, String)> = swf(swf_native::list_symbols(library))?
        .into_iter()
        .filter(|(_, name)| name != "ReputationLibraryImporter")
        .map(|(_, name)| (name.clone(), name))
        .collect();
    let mut movie = inject_art(library, &sources[0].1, &pairs)?;
    let mut entries = swf(swf_tags(&movie))?;
    let symbols = symbol_ids(&entries)?;
    for (code, body) in entries.iter_mut() {
        if *code == 39 {
            *body = resolve_class_placements(body, &symbols)?;
        }
    }
    movie = replace_tags(&movie, &entries)?;
    let mut sprites: HashMap<u16, Vec<u8>> = HashMap::new();
    let mut shapes: HashMap<u16, swf_native::shapes::ShapeDef> = HashMap::new();
    for (code, body) in &entries {
        match *code {
            39 => {
                sprites.insert(u16_at(body, 0)?, body.clone());
            }
            2 | 22 | 32 | 83 => {
                shapes.insert(u16_at(body, 0)?, swf(DefineShapeTag::parse(body, *code))?.shape);
            }
            _ => {}
        }
    }
    let bounds = |id: u16| -> Result<[f64; 4]> {
        shapes.get(&id).map(|s| s.bounds_px()).map_or_else(|| invalid("Missing reputation shape"), Ok)
    };

    let root = first_frame(sprite_tags(sprite(&sprites, Some(symbol(&symbols, "SocialReputationWidget")?))?)?)?;
    let entry = resolve_class_placements(sprite(&sprites, Some(symbol(&symbols, ENTRY)?))?, &symbols)?;
    let children = first_frame(sprite_tags(&entry)?)?;
    let progress = child(&children, "Progress_mc")?;
    let meter = sprite(&sprites, progress.character_id)?;
    let fill = child(&first_frame(sprite_tags(meter)?)?, "Meter_mc")?.clone();
    let internal = sprite(&sprites, fill.character_id)?;
    if u16_at(internal, 2)? != 201 {
        return invalid("Reputation meter timeline changed; re-audit its progress mapping");
    }
    let mut meter_scales = vec![0.0];
    for frame in 2..202 {
        let items = frame_objects(internal, frame)?;
        if items.len() != 1 {
            return invalid("Reputation meter no longer has one scalable fill");
        }
        let matrix = transform(&items[0])?;
        if matrix[1..] != [0.0, 0.0, 1.0, 0.0, 0.0] {
            return invalid("Reputation fill transform changed");
        }
        meter_scales.push(matrix[0]);
    }

    let shape_asset = |id: u16, name: &str| -> Result<Vec<u8>> {
        let export = format!("B21ReputationMap_{name}");
        let mut binding = [1u16.to_le_bytes(), id.to_le_bytes()].concat();
        binding.extend_from_slice(export.as_bytes());
        binding.push(0);
        let mut tags = entries[..entries.len() - 1].to_vec();
        tags.push((SYMBOL_CLASS, binding));
        tags.push(entries[entries.len() - 1].clone());
        swf(swf_native::render_symbol_png(&replace_tags(&movie, &tags)?, &export, 1, SCALE))
    };

    let background = frame_objects(&entry, 1)?
        .iter()
        .find(|item| item.name.is_none())
        .map_or_else(|| invalid("Reputation row has no background"), character)?;
    let row_bounds = bounds(background)?;
    let sizer = character(&only_object(sprite(&sprites, child(&children, "Sizer_mc")?.character_id)?, 1)?)?;
    let header = child(&root, "Header_mc")?;
    let header_shape = frame_objects(sprite(&sprites, header.character_id)?, 1)?
        .iter()
        .filter_map(|item| item.character_id)
        .find(|id| shapes.contains_key(id))
        .map_or_else(|| invalid("Reputation header has no shape"), Ok)?;
    let header_bounds = bounds(header_shape)?;
    let fill_sprite = character(&only_object(internal, 201)?)?;
    let fill_shape = character(&only_object(sprite(&sprites, Some(fill_sprite))?, 1)?)?;
    let fill_bounds = bounds(fill_shape)?;
    let progress_pos = transform(progress)?;
    let fill_pos = transform(&fill)?;
    let icon_sprite = sprite(&sprites, Some(symbol(&symbols, "FactionIcon")?))?;
    let mut icon_bounds = Vec::new();
    for frame in [1, 2] {
        let items = frame_objects(icon_sprite, frame)?;
        if items.len() != 1 || transform(&items[0])? != [1.0, 0.0, 0.0, 1.0, 0.0, 0.0] {
            return invalid("Reputation emblem geometry changed");
        }
        icon_bounds.push(bounds(character(&items[0])?)?);
    }
    let fold = |index: usize, pick: fn(f64, f64) -> f64| icon_bounds.iter().map(|b| b[index]).reduce(pick).unwrap();
    let (left, top, right, bottom) = (fold(0, f64::min), fold(1, f64::min), fold(2, f64::max), fold(3, f64::max));
    let [icon_scale, _, _, icon_y_scale, icon_x, icon_y] = transform(child(&children, "Icon_mc")?)?;
    let name_pos = pixels(child(&children, "Name_tf")?)?;
    let status_pos = pixels(child(&children, "Status_tf")?)?;
    let header_pos = transform(header)?;
    let layout = json!({
        "width": header_bounds[2],
        "headerHeight": pixels(child(&root, "List_mc")?)?.1,
        "rowHeight": bounds(sizer)?[3],
        "headerRect": [header_pos[4], header_pos[5], header_bounds[2], header_bounds[3]],
        "rowRect": [row_bounds[0] + 1.0, row_bounds[1], row_bounds[2] - row_bounds[0], row_bounds[3] - row_bounds[1]],
        "name": [name_pos.0 + 1.0, name_pos.1, 32],
        "status": [status_pos.0 + 1.0, status_pos.1, 22],
        "title": [13.05, 2.0, 44],
        "fillRect": [progress_pos[4] + fill_pos[4] + fill_bounds[0] + 1.0,
                     progress_pos[5] + fill_pos[5] + fill_bounds[1],
                     fill_bounds[2] - fill_bounds[0], fill_bounds[3] - fill_bounds[1]],
        "meterScales": meter_scales,
        "emblemRect": [1.0 + icon_x + left * icon_scale, icon_y + top * icon_y_scale,
                       (right - left) * icon_scale, (bottom - top) * icon_y_scale],
    });

    let mut assets: Assets = vec![
        ("header".into(), shape_asset(header_shape, "header")?),
        ("fill".into(), shape_asset(fill_shape, "fill")?),
    ];
    let names = || symbols.keys().map(String::as_str);
    let plate = symbol(
        &symbols,
        &resolve_numbered_name(names(), "ReputationLibrary_fla.reputationWonkPlate_", "reputation plate")?,
    )?;
    let expressions = ["crater", "foundation"]
        .iter()
        .map(|faction| {
            let stem = format!("ReputationLibrary_fla.{faction}ExpressionContainer_");
            symbol(&symbols, &resolve_numbered_name(names(), &stem, "reputation face")?)
        })
        .collect::<Result<Vec<_>>>()?;
    let status_graphic = symbol(&symbols, "FactionStatusGraphic")?;
    let entry_id = symbol(&symbols, ENTRY)?;
    let progress_id = character(progress)?;
    let entry_children = select_children(&entry, &["Face_mc", "Progress_mc"], true)?;
    let meter_children = select_children(meter, &[], true)?;
    for (faction, icon_frame, face_frame) in [("Crater", 1u16, 3usize), ("Foundation", 2, 2)] {
        let emblem = swf(swf_native::render_symbol_png(&movie, "FactionIcon", icon_frame, SCALE))?;
        assets.push((format!("{faction}-emblem"), neutralize_emblem(&emblem)?));
        for tier in 0..7usize {
            let mut replacements: HashMap<u16, Vec<u8>> = HashMap::new();
            replacements.insert(entry_id, entry_children.clone());
            replacements.insert(progress_id, meter_children.clone());
            replacements.insert(status_graphic, freeze(sprite(&sprites, Some(status_graphic))?, face_frame)?);
            let plate_frame = if tier == 0 { 1 } else if tier == 6 { 7 } else { 3 };
            replacements.insert(plate, freeze(sprite(&sprites, Some(plate))?, plate_frame)?);
            for id in &expressions {
                replacements.insert(*id, freeze(sprite(&sprites, Some(*id))?, tier + 1)?);
            }
            let mut tags = Vec::with_capacity(entries.len());
            for (code, body) in &entries {
                let body = if *code == 39 { replacements.get(&u16_at(body, 0)?).unwrap_or(body) } else { body };
                tags.push((*code, body.clone()));
            }
            let rendered = swf(swf_native::render_symbol_png(&replace_tags(&movie, &tags)?, ENTRY, 1, SCALE))?;
            assets.push((format!("{faction}-{tier}"), rendered));
        }
    }
    // Localized UI text remains text in the native renderer, never baked into artwork.
    Ok((sources, layout, assets))
}

pub fn write_assets(sources: &Sources, layout: Value, assets: &Assets, output_root: &Path) -> Result<Value> {
    let folder = output_root.join(PLUGIN_ASSETS_REL).join(OUTPUT);
    crate::util::named_fs::create_dir_all(&folder)?;
    let mut images = serde_json::Map::new();
    let mut files = Vec::new();
    for (name, data) in assets {
        let image = load_png(data)?;
        if image.alpha_bbox().is_none() {
            return invalid(format!("Empty reputation map artwork: {name}"));
        }
        let path = write_ui_dds(&image, &folder.join(format!("{name}.dds")), true)?;
        let padded = |size: usize| (size.div_ceil(4) * 4) as f64;
        images.insert(
            name.clone(),
            json!({"path": format!("{OUTPUT}/{name}.dds"),
                   "uv": [image.width as f64 / padded(image.width), image.height as f64 / padded(image.height)]}),
        );
        let relative = path.strip_prefix(output_root).unwrap_or(&path).to_string_lossy().replace('\\', "/");
        files.push(json!({"path": relative, "sha256": sha256_bytes(&crate::util::named_fs::source::read(&path)?),
                          "width": image.width, "height": image.height}));
    }
    let manifest = json!({
        "version": 2, "sourceWidget": "SocialReputationWidget", "layout": layout,
        "sources": sources.iter()
            .map(|(name, data)| json!({"path": format!("interface/{name}"), "sha256": sha256_bytes(data)}))
            .collect::<Vec<_>>(),
        "images": images, "files": files,
    });
    write_manifest(&folder.join("catalog.json"), &manifest, Newline::Crlf)?;
    Ok(manifest)
}

pub fn convert(source_root: &Path, output_mod: &Path) -> Result<Value> {
    let (sources, layout, assets) = source_assets(source_root)?;
    write_assets(&sources, layout, &assets, output_mod)
}

#[cfg(test)]
mod tests {
    use super::*;
    use swf_native::types::Matrix;

    fn place(depth: u16, character: Option<u16>, matrix: Option<Matrix>, name: Option<&str>, move_: bool) -> Vec<u8> {
        let item = PlaceObject2 {
            depth,
            character_id: character,
            matrix,
            color_transform: None,
            ratio: None,
            name: name.map(String::from),
            clip_depth: None,
            clip_actions: None,
            move_,
        };
        tag(26, &item.to_bytes())
    }

    fn scaled(scale: f64) -> Matrix {
        Matrix { scale_x: scale, scale_y: 1.0, ..Matrix::default() }
    }

    fn timeline(id: u16, frames: u16, tags: &[Vec<u8>]) -> Vec<u8> {
        let mut out = [id.to_le_bytes(), frames.to_le_bytes()].concat();
        tags.iter().for_each(|t| out.extend_from_slice(t));
        out.extend(tag(0, &[]));
        out
    }

    #[test]
    fn freezing_nested_timeline_retains_source_transform_and_replacement() {
        let show = || tag(1, &[]);
        let timeline = timeline(
            10,
            3,
            &[
                place(1, Some(20), Some(scaled(0.5)), Some("face"), false),
                show(),
                place(1, None, Some(scaled(1.0)), None, true),
                show(),
                place(1, Some(21), None, None, true),
                show(),
            ],
        );
        let frozen = freeze(&timeline, 3).unwrap();
        let row = &frame_objects(&frozen, 1).unwrap()[0];
        assert_eq!((row.character_id, row.name.as_deref(), row.move_), (Some(21), Some("face"), false));
        assert_eq!(row.matrix.unwrap().scale_x, 1.0);
        assert_eq!(frame_objects(&timeline, 1).unwrap()[0].matrix.unwrap().scale_x, 0.5);
        assert!(freeze(&timeline, 4).unwrap_err().to_string().contains("no frame"));
    }

    #[test]
    fn empty_frame_and_removal_are_preserved() {
        let show = || tag(1, &[]);
        let timeline = timeline(
            1,
            3,
            &[show(), place(2, Some(3), None, None, false), show(), tag(28, &2u16.to_le_bytes()), show()],
        );
        let count = |frame| frame_objects(&freeze(&timeline, frame).unwrap(), 1).unwrap().len();
        assert_eq!((count(1), count(2), count(3)), (0, 1, 0));
    }

    #[test]
    fn loose_bc7_assets_keep_alpha_and_uv_without_stretching() {
        let dir = tempfile::tempdir().unwrap();
        let assets = vec![("header".to_string(), encode_png(&Rgba::new(9, 7, [30, 70, 90, 204])).unwrap())];
        let sources = vec![("socialreputationwidget.swf".to_string(), b"local source".to_vec())];
        let layout = || json!({"rowHeight": 119});
        let result = write_assets(&sources, layout(), &assets, dir.path()).unwrap();
        assert_eq!(result, write_assets(&sources, layout(), &assets, dir.path()).unwrap());
        assert_eq!(result["images"]["header"]["uv"], json!([9.0 / 12.0, 7.0 / 8.0]));
        let path = dir.path().join(result["files"][0]["path"].as_str().unwrap());
        assert!(path.starts_with(dir.path().join(PLUGIN_ASSETS_REL).join(OUTPUT)));
        let decoded = crate::tales_ui::image_ops::load_dds(&path).unwrap();
        assert_eq!((decoded.width, decoded.height), (12, 8));
        assert!(decoded.data[(2 * 12 + 2) * 4 + 3].abs_diff(204) <= 1);
        assert!(decoded.data[(7 * 12 + 11) * 4 + 3] <= 1);
        let mut extensions: Vec<_> = walkdir::WalkDir::new(dir.path())
            .into_iter()
            .filter_map(std::result::Result::ok)
            .filter(|e| e.file_type().is_file())
            .map(|e| e.path().extension().unwrap().to_string_lossy().into_owned())
            .collect();
        extensions.sort();
        assert_eq!(extensions, ["dds", "json"]);
    }

    #[test]
    fn emblem_removes_source_cream_without_changing_alpha_or_black_outlines() {
        let image = Rgba { width: 3, height: 1, data: vec![255, 255, 203, 173, 0, 0, 0, 255, 128, 128, 102, 0] };
        let neutral = load_png(&neutralize_emblem(&encode_png(&image).unwrap()).unwrap()).unwrap();
        assert_eq!(neutral.data, [255, 255, 255, 173, 0, 0, 0, 255, 128, 128, 128, 0]);
    }
}
