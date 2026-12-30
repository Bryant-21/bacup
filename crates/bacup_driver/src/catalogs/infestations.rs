//! Tales Infestation catalog and dark-fog map art from the user's FO76 install. The site/faction/mutation catalog is `conversion_native::infestations`;
//! this module adds the MapCloud fog art (SWF bitmaps to BC7 DDS) and the Tales document layout.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};

use mk_core::plugin_catalog::{form_key, write_document};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use swf_native::parser::{SwfDocument, parse_swf};
use swf_native::tags::SwfTag;
use swf_native::types::{BitReader, Matrix};

use super::source::{CatalogError, Plugin, Result, invalid};

pub const FEATURE: &str = "Infestations";
pub const PLUGIN: &str = "SeventySix.esm";
const SCHEMA_VERSION: i64 = 1;
const OUTPUT: &str = "F4SE/Plugins/FusionMap/infestations";
const LEGACY_OUTPUT: &str = "PrismaUI_F4/views/B21_FullScreenMap/tales/infestations";
const MAP_MOVIE: &str = "interface/mapmenu.swf";
const FOG_SYMBOL: &str = "MapCloud";
const RADIUS_CLIP: &str = "RadiusCheck_mc";

fn sha256_hex(data: &[u8]) -> String {
    format!("{:x}", Sha256::digest(data))
}

fn png(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>> {
    fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], payload: &[u8]) {
        out.extend((payload.len() as u32).to_be_bytes());
        out.extend(kind);
        out.extend(payload);
        let mut crc = flate2::Crc::new();
        crc.update(kind);
        crc.update(payload);
        out.extend(crc.sum().to_be_bytes());
    }
    let stride = width as usize * 4;
    let mut rows = Vec::with_capacity((stride + 1) * height as usize);
    for y in 0..height as usize {
        rows.push(0);
        rows.extend(&rgba[y * stride..(y + 1) * stride]);
    }
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::new(9));
    encoder.write_all(&rows)?;
    let compressed = encoder.finish()?;
    let mut ihdr = Vec::new();
    ihdr.extend(width.to_be_bytes());
    ihdr.extend(height.to_be_bytes());
    ihdr.extend([8, 6, 0, 0, 0]);
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    chunk(&mut out, b"IHDR", &ihdr);
    chunk(&mut out, b"IDAT", &compressed);
    chunk(&mut out, b"IEND", &[]);
    Ok(out)
}

/// Decode a DefineBitsLossless2 32-bit bitmap (premultiplied ARGB) to straight-alpha RGBA.
fn lossless_rgba(payload: &[u8]) -> Result<(u32, u32, Vec<u8>)> {
    use std::io::Read;
    let character = u16::from_le_bytes([payload[0], payload[1]]);
    let kind = payload[2];
    let width = u16::from_le_bytes([payload[3], payload[4]]);
    let height = u16::from_le_bytes([payload[5], payload[6]]);
    if kind != 5 || width == 0 || height == 0 {
        return invalid(format!("Bitmap {character} uses unsupported lossless format {kind}"));
    }
    let mut pixels = Vec::new();
    flate2::read::ZlibDecoder::new(&payload[7..]).read_to_end(&mut pixels)?;
    if pixels.len() != usize::from(width) * usize::from(height) * 4 {
        return invalid(format!("Bitmap {character} has {} bytes for {width}x{height}", pixels.len()));
    }
    let mut out = vec![0u8; pixels.len()];
    for (source, target) in pixels.chunks_exact(4).zip(out.chunks_exact_mut(4)) {
        let alpha = u32::from(source[0]);
        target[3] = source[0];
        for (channel, value) in target[..3].iter_mut().enumerate() {
            if let Some(straight) = (u32::from(source[1 + channel]) * 255 + alpha / 2).checked_div(alpha) {
                *value = straight.min(255) as u8;
            }
        }
    }
    Ok((u32::from(width), u32::from(height), out))
}

fn matrix_scale(matrix: &Matrix) -> f64 {
    matrix.scale_x.hypot(matrix.rotate_skew_0)
}

/// Depth, character and matrix of a PlaceObject3 the SWF parser leaves raw.
fn place_object3(data: &[u8]) -> Option<(u16, u16, Option<Matrix>)> {
    let mut reader = BitReader::new(data);
    let flags = reader.read_ui8().ok()?;
    let extra = reader.read_ui8().ok()?;
    let depth = reader.read_ui16().ok()? as u16;
    let (has_character, has_matrix) = (flags & 0x02 != 0, flags & 0x04 != 0);
    if extra & 0x08 != 0 || (extra & 0x10 != 0 && has_character) {
        reader.read_string().ok()?;
    }
    if !has_character {
        return None;
    }
    let character = reader.read_ui16().ok()? as u16;
    let matrix = if has_matrix { Some(Matrix::parse(&mut reader).ok()?) } else { None };
    Some((depth, character, matrix))
}

type Placements = BTreeMap<u16, (u16, Option<Matrix>)>;

/// First character placed at each depth anywhere in the sprite's loop.
fn placements(doc: &SwfDocument, sprite_id: u16) -> Placements {
    let mut found = Placements::new();
    for frame in &doc.sprites[&sprite_id].timeline.frames {
        for (depth, entry) in &frame.placements {
            found.entry(*depth).or_insert((entry.character_id, Some(entry.matrix)));
        }
    }
    for tag in &doc.tags {
        let SwfTag::DefineSprite(sprite) = tag else { continue };
        if sprite.sprite_id != sprite_id {
            continue;
        }
        for nested in &sprite.tags {
            if let SwfTag::Raw(raw) = nested
                && raw.tag_id == 70
                && let Some((depth, character, matrix)) = place_object3(&raw.data)
            {
                found.entry(depth).or_insert((character, matrix));
            }
        }
    }
    found
}

struct Layer {
    order: Vec<u16>,
    size: f64,
    frames: usize,
}

fn scale_of(matrix: &Option<Matrix>) -> f64 {
    matrix.as_ref().map_or(1.0, matrix_scale)
}

fn extent(doc: &SwfDocument, character: u16) -> Option<f64> {
    if let Some(shape) = doc.shapes.get(&character) {
        let [left, top, right, bottom] = shape.bounds_px();
        return Some((right - left).max(bottom - top));
    }
    let sprite = doc.sprites.get(&character)?;
    let first = sprite.timeline.frames.first()?;
    first
        .placements
        .values()
        .filter_map(|entry| extent(doc, entry.character_id))
        .filter(|size| *size != 0.0)
        .fold(None, |best: Option<f64>, size| Some(best.map_or(size, |best| best.max(size))))
}

fn walk(
    doc: &SwfDocument,
    bitmaps: &BTreeMap<u16, Vec<u8>>,
    layers: &mut Vec<(u16, Layer)>,
    character: u16,
    scale: f64,
    frames: usize,
    order: &[u16],
) {
    if let Some(shape) = doc.shapes.get(&character) {
        let [left, top, right, bottom] = shape.bounds_px();
        for fill in &shape.fill_styles {
            let Some(bitmap) = fill.bitmap_id.filter(|id| bitmaps.contains_key(id)) else { continue };
            let size = (right - left).max(bottom - top) * scale;
            let index = match layers.iter().position(|(id, _)| *id == bitmap) {
                Some(index) => index,
                None => {
                    layers.push((bitmap, Layer { order: order.to_vec(), size: 0.0, frames }));
                    layers.len() - 1
                }
            };
            let layer = &mut layers[index].1;
            layer.size = layer.size.max(size);
            layer.frames = layer.frames.max(frames);
        }
        return;
    }
    let Some(sprite) = doc.sprites.get(&character) else { return };
    if sprite.timeline.frames.is_empty() {
        return;
    }
    let count = sprite.timeline.frame_count();
    for (depth, (child, matrix)) in placements(doc, character) {
        let mut child_order = order.to_vec();
        child_order.push(depth);
        walk(doc, bitmaps, layers, child, scale * scale_of(&matrix), frames.max(count), &child_order);
    }
}

fn py_round(value: f64, digits: usize) -> f64 {
    format!("{value:.digits$}").parse().expect("formatted float parses")
}

struct FogLayer {
    bitmap: u16,
    scale: f64,
    period: f64,
}

/// Walk the MapCloud symbol to its bitmap-filled shapes, in stacking order.
fn fog_layers(doc: &SwfDocument, bitmaps: &BTreeMap<u16, Vec<u8>>) -> Result<Vec<FogLayer>> {
    let symbol = doc.symbols.iter().find(|(_, name)| name == FOG_SYMBOL).map(|(id, _)| *id);
    let Some(sprite) = symbol.and_then(|id| doc.sprites.get(&id)) else {
        return invalid(format!("{MAP_MOVIE} does not export {FOG_SYMBOL}"));
    };
    let mut radius = None;
    let mut layers: Vec<(u16, Layer)> = Vec::new();
    if let Some(first) = sprite.timeline.frames.first() {
        for (depth, entry) in &first.placements {
            if entry.name.as_deref() == Some(RADIUS_CLIP) {
                radius = extent(doc, entry.character_id)
                    .filter(|size| *size != 0.0)
                    .map(|size| size * matrix_scale(&entry.matrix) / 2.0);
            } else {
                walk(doc, bitmaps, &mut layers, entry.character_id, matrix_scale(&entry.matrix), 1, &[*depth]);
            }
        }
    }
    let radius = match radius {
        Some(radius) if radius != 0.0 && !layers.is_empty() => radius,
        _ => return invalid(format!("{FOG_SYMBOL} has no {RADIUS_CLIP} or no bitmap layers")),
    };
    layers.sort_by(|a, b| a.1.order.cmp(&b.1.order));
    let fps = if doc.header.fps != 0.0 { doc.header.fps } else { 30.0 };
    Ok(layers
        .into_iter()
        .map(|(bitmap, layer)| FogLayer {
            bitmap,
            scale: py_round(layer.size / (2.0 * radius), 4),
            period: py_round(layer.frames as f64 / fps, 3),
        })
        .collect())
}

struct FogImage {
    file: String,
    width: u32,
    height: u32,
    scale: f64,
    period: f64,
    png_sha256: String,
    rgba: Vec<u8>,
}

fn extract_fog(movie: &[u8]) -> Result<Vec<FogImage>> {
    let doc = parse_swf(movie).map_err(CatalogError::Invalid)?;
    let mut raw = BTreeMap::new();
    for tag in &doc.tags {
        if let SwfTag::Raw(tag) = tag
            && tag.tag_id == 36
            && tag.data.len() > 7
        {
            raw.insert(u16::from_le_bytes([tag.data[0], tag.data[1]]), tag.data.clone());
        }
    }
    let mut images = Vec::new();
    for (index, layer) in fog_layers(&doc, &raw)?.into_iter().enumerate() {
        let (width, height, rgba) = lossless_rgba(&raw[&layer.bitmap])?;
        let image = png(width, height, &rgba)?;
        images.push(FogImage {
            file: format!("fog{index}.png"),
            width,
            height,
            scale: layer.scale,
            period: layer.period,
            png_sha256: sha256_hex(&image),
            rgba,
        });
    }
    Ok(images)
}

fn data_version(source_root: &Path) -> String {
    let Ok(bytes) = source_vfs::read(source_root.join("buildinfo.txt")) else { return String::new() };
    for line in String::from_utf8_lossy(&bytes).lines() {
        if let Some((key, value)) = line.split_once('=')
            && key.trim() == "data_version"
        {
            return value.trim().to_owned();
        }
    }
    String::new()
}

fn key(plugin: &str, value: &Value) -> Value {
    match value.as_str() {
        Some(hex) if !hex.is_empty() => {
            u32::from_str_radix(hex, 16).map_or_else(|_| value.clone(), |id| json!(form_key(plugin, id)))
        }
        _ => value.clone(),
    }
}

fn keyed(plugin: &str, rows: &Value, fields: &[&str]) -> Vec<Map<String, Value>> {
    rows.as_array()
        .into_iter()
        .flatten()
        .map(|row| {
            let mut row = row.as_object().cloned().unwrap_or_default();
            for field in fields {
                if let Some(value) = row.get(*field).cloned() {
                    row.insert((*field).into(), key(plugin, &value));
                }
            }
            row
        })
        .collect()
}

/// Tales layout: tuning and form roles in `settings`; sites, factions, regions and boss mutations as
/// keyed sections. The native catalog's bare hex ids are relative to its plugin.
pub fn to_document(catalog: &Value) -> Value {
    let plugin = catalog.get("plugin").and_then(Value::as_str).unwrap_or(PLUGIN);
    let mut settings = Map::new();
    for name in ["plugin", "tuning", "fog_sha256", "skipped"] {
        if let Some(value) = catalog.get(name) {
            settings.insert(name.into(), value.clone());
        }
    }
    if let Some(source) = catalog.get("source") {
        let mut source = source.as_object().cloned().unwrap_or_default();
        if let Some(quest) = source.get("quest").cloned() {
            source.insert("quest".into(), key(plugin, &quest));
        }
        settings.insert("source".into(), Value::Object(source));
    }
    for name in ["forms", "reward"] {
        if let Some(map) = catalog.get(name).and_then(Value::as_object) {
            let keyed_map: Map<String, Value> =
                map.iter().map(|(field, value)| (field.clone(), key(plugin, value))).collect();
            settings.insert(name.into(), Value::Object(keyed_map));
        }
    }
    let mut document = Map::new();
    document.insert("version".into(), catalog["version"].clone());
    document.insert("settings".into(), Value::Object(settings));
    if let Some(sites) = catalog.get("sites") {
        let rows = keyed(plugin, sites, &["location", "region", "world", "marker"])
            .into_iter()
            .map(|mut row| {
                for list in ["clear", "boss"] {
                    let values: Vec<Value> =
                        row[list].as_array().into_iter().flatten().map(|value| key(plugin, value)).collect();
                    row.insert(list.into(), Value::Array(values));
                }
                Value::Object(row)
            })
            .collect();
        document.insert("sites".into(), Value::Array(rows));
    }
    if let Some(factions) = catalog.get("factions") {
        let rows = keyed(plugin, factions, &["keyword", "mob", "boss"]).into_iter().map(Value::Object).collect();
        document.insert("factions".into(), Value::Array(rows));
    }
    if let Some(regions) = catalog.get("regions") {
        let rows = keyed(plugin, regions, &["location", "toggle"]).into_iter().map(Value::Object).collect();
        document.insert("regions".into(), Value::Array(rows));
    }
    if let Some(mutations) = catalog.get("mutations") {
        let rows = mutations.as_array().into_iter().flatten().map(|value| json!({"form": key(plugin, value)})).collect();
        document.insert("mutations".into(), Value::Array(rows));
    }
    Value::Object(document)
}

const RESAMPLE_PRECISION_BITS: u32 = 22;

fn lanczos(x: f64) -> f64 {
    fn sinc(x: f64) -> f64 {
        if x == 0.0 { 1.0 } else { (x * std::f64::consts::PI).sin() / (x * std::f64::consts::PI) }
    }
    if (-3.0..3.0).contains(&x) { sinc(x) * sinc(x / 3.0) } else { 0.0 }
}

/// Pillow's 8-bit resample coefficients (`precompute_coeffs` + `normalize_coeffs_8bpc`) for a
/// Lanczos filter: per output pixel, (first input index, fixed-point weights).
fn lanczos_weights(in_size: usize, out_size: usize) -> Vec<(usize, Vec<i64>)> {
    let scale = in_size as f64 / out_size as f64;
    let filter_scale = scale.max(1.0);
    let support = 3.0 * filter_scale;
    (0..out_size)
        .map(|index| {
            let center = (index as f64 + 0.5) * scale;
            let first = ((center - support + 0.5) as i64).max(0) as usize;
            let end = (((center + support + 0.5) as i64).max(0) as usize).min(in_size);
            let weights: Vec<f64> =
                (first..end).map(|x| lanczos((x as f64 - center + 0.5) * (1.0 / filter_scale))).collect();
            let total: f64 = weights.iter().sum();
            let fixed = weights
                .iter()
                .map(|weight| {
                    let weight = if total != 0.0 { weight / total } else { *weight };
                    let scaled = weight * (1u64 << RESAMPLE_PRECISION_BITS) as f64;
                    (if weight < 0.0 { scaled - 0.5 } else { scaled + 0.5 }) as i64
                })
                .collect();
            (first, fixed)
        })
        .collect()
}

fn resample_axis(pixels: &[u8], width: usize, height: usize, out: usize, vertical: bool) -> Vec<u8> {
    let (in_len, lines) = if vertical { (height, width) } else { (width, height) };
    let weights = lanczos_weights(in_len, out);
    let (out_width, out_height) = if vertical { (width, out) } else { (out, height) };
    let mut result = vec![0u8; out_width * out_height * 4];
    for (index, (first, taps)) in weights.iter().enumerate() {
        for line in 0..lines {
            for channel in 0..4 {
                let mut sum = 1i64 << (RESAMPLE_PRECISION_BITS - 1);
                for (offset, tap) in taps.iter().enumerate() {
                    let source = if vertical { ((first + offset) * width + line) * 4 } else { (line * width + first + offset) * 4 };
                    sum += i64::from(pixels[source + channel]) * tap;
                }
                let target = if vertical { (index * width + line) * 4 } else { (line * out_width + index) * 4 };
                result[target + channel] = (sum >> RESAMPLE_PRECISION_BITS).clamp(0, 255) as u8;
            }
        }
    }
    result
}

/// `align_to_blocks`: BC7 needs whole 4x4 blocks, so art is Lanczos-resized (premultiplied, as
/// Pillow does for RGBA) up to the next multiple of 4.
fn align_to_blocks(image: &mut FogImage) {
    let (width, height) = (image.width as usize, image.height as usize);
    let (new_width, new_height) = (width.div_ceil(4) * 4, height.div_ceil(4) * 4);
    if (new_width, new_height) == (width, height) {
        return;
    }
    let mut pixels: Vec<u8> = image
        .rgba
        .chunks_exact(4)
        .flat_map(|pixel| {
            let alpha = u32::from(pixel[3]);
            let premultiply = |value: u8| {
                let t = u32::from(value) * alpha + 128;
                (((t >> 8) + t) >> 8) as u8
            };
            [premultiply(pixel[0]), premultiply(pixel[1]), premultiply(pixel[2]), pixel[3]]
        })
        .collect();
    let (mut current_width, mut current_height) = (width, height);
    if new_width != width {
        pixels = resample_axis(&pixels, current_width, current_height, new_width, false);
        current_width = new_width;
    }
    if new_height != height {
        pixels = resample_axis(&pixels, current_width, current_height, new_height, true);
        current_height = new_height;
    }
    for pixel in pixels.chunks_exact_mut(4) {
        let alpha = u32::from(pixel[3]);
        if alpha != 0 && alpha != 255 {
            for value in &mut pixel[..3] {
                *value = ((255 * u32::from(*value)) / alpha).min(255) as u8;
            }
        }
    }
    image.rgba = pixels;
    image.width = current_width as u32;
    image.height = current_height as u32;
}

fn write_bundle(output_mod: &Path, catalog: &Value, images: &mut [FogImage]) -> Result<Value> {
    let bundle = output_mod.join(OUTPUT);
    crate::util::named_fs::create_dir_all(&bundle)?;
    let mut layers = Vec::new();
    let mut files = Vec::new();
    for image in images {
        align_to_blocks(image);
        let name = image.file.replace(".png", ".dds");
        let destination = bundle.join(&name);
        directxtex_native::dds_io::save_dds_rgba(
            &destination,
            image.width,
            image.height,
            &image.rgba,
            "BC7_UNORM",
            false,
            true,
            true,
        )
        .map_err(CatalogError::Invalid)?;
        let digest = sha256_hex(&crate::util::named_fs::source::read(&destination)?);
        layers.push(json!({"file": name, "width": image.width, "height": image.height, "scale": image.scale,
                           "period": image.period, "sha256": digest}));
        files.push(json!({"path": format!("{OUTPUT}/{name}"), "sha256": digest}));
    }
    let manifest = json!({"version": SCHEMA_VERSION, "fog": {"symbol": FOG_SYMBOL, "layers": layers}, "files": files});
    crate::util::named_fs::write(bundle.join("presentation.json"), mk_core::py_json::dumps_indent2(&manifest) + "\n")?;
    let Value::Object(document) = to_document(catalog) else { unreachable!("to_document builds an object") };
    write_document(FEATURE, PLUGIN, &document, output_mod)?;
    remove_legacy_bundle(output_mod);
    Ok(manifest)
}

pub(crate) fn remove_legacy_bundle(output_mod: &Path) {
    let legacy = output_mod.join(LEGACY_OUTPUT);
    for name in ["fog0.png", "fog1.png", "fog2.png", "presentation.json", "map-extension.js"] {
        let _ = std::fs::remove_file(legacy.join(name));
    }
    let mut directory: PathBuf = legacy;
    // Stop at the first directory that is not empty, or at the output root.
    while directory != output_mod && std::fs::remove_dir(&directory).is_ok() {
        if !directory.pop() {
            break;
        }
    }
}

pub fn convert_infestations(
    source_root: &Path,
    output_mod: &Path,
    source: &Plugin,
    converted: &Plugin,
) -> Result<Value> {
    let movie = source_root.join(MAP_MOVIE);
    if !source_vfs::is_file(&movie) {
        return invalid(format!("Infestation fog requires the extracted FO76 map movie: {}", movie.display()));
    }
    let mut images = extract_fog(&crate::util::named_fs::source::read(&movie)?)?;
    let mut catalog =
        conversion_native::infestations::build(source.id(), converted.id(), &data_version(source_root))
            .map_err(|error| CatalogError::Invalid(error.to_string()))?;
    catalog["fog_sha256"] = images.iter().map(|image| json!(image.png_sha256)).collect();
    let presentation = write_bundle(output_mod, &catalog, &mut images)?;
    Ok(json!({"catalog": catalog, "presentation": presentation}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn horizontal_resample_is_the_transpose_of_vertical() {
        let (width, height) = (5usize, 6usize);
        let pixels: Vec<u8> = (0..width * height * 4).map(|index| (index * 37 % 251) as u8).collect();
        let transposed: Vec<u8> = (0..width * height)
            .flat_map(|index| {
                let (x, y) = (index % height, index / height);
                pixels[(x * width + y) * 4..][..4].to_vec()
            })
            .collect();
        let vertical = resample_axis(&pixels, width, height, 8, true);
        let horizontal = resample_axis(&transposed, height, width, 8, false);
        for y in 0..8 {
            for x in 0..width {
                assert_eq!(vertical[(y * width + x) * 4..][..4], horizontal[(x * 8 + y) * 4..][..4]);
            }
        }
    }

    #[test]
    fn premultiplied_argb_becomes_straight_rgba() {
        let mut payload = vec![7, 0, 5, 1, 0, 1, 0];
        let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(&[128, 64, 32, 16]).unwrap();
        payload.extend(encoder.finish().unwrap());
        let (width, height, rgba) = lossless_rgba(&payload).unwrap();
        assert_eq!((width, height), (1, 1));
        assert_eq!(rgba, vec![128, 64, 32, 128]);
    }

    #[test]
    fn matches_baseline_on_fo76_source() {
        let dir = parity::skip_unless_parity!();
        let source = PathBuf::from(std::env::var_os("MK_CATALOG_FO76_ESM").unwrap_or_else(|| r"C:\Games\Fallout76\Data\SeventySix.esm".into()));
        let converted = PathBuf::from(std::env::var_os("MK_REPO_ROOT").unwrap_or_default()).join("mods/SeventySix/SeventySix.esm");
        let extracted = PathBuf::from(std::env::var_os("FO76_EXTRACTED_DIR").unwrap_or_default());
        let golden_path = dir.join("b2").join("infestations.json");
        let files_path = dir.join("b2").join("infestations.files.json");
        if ![&source, &converted, &golden_path, &files_path].iter().all(|path| source_vfs::is_file(&path)) || !source_vfs::is_dir(&extracted) {
            eprintln!("skipped: FO76 data or goldens not available");
            return;
        }
        let work = tempfile::tempdir().unwrap();
        let (source, converted) = (Plugin::load(&source, "fo76").unwrap(), Plugin::load(&converted, "fo4").unwrap());
        let result = convert_infestations(&extracted, work.path(), &source, &converted).unwrap();
        let load = |path: &Path| -> Value { serde_json::from_str(&source_vfs::read_to_string(path).unwrap()).unwrap() };
        let golden = load(&golden_path);
        let first = |diff: Vec<String>| diff.into_iter().take(20).collect::<Vec<_>>();
        // `fog_sha256` fingerprints a PNG that is never written, deflated at level 9 by CPython's
        // zlib. The workspace builds flate2 on zlib-ng, which emits different bytes, so only its
        // shape is compared; every other field, the DDS bytes and presentation.json match.
        let shape_only = |value: &mut Value, path: &[&str]| {
            let mut node = value;
            for key in path {
                node = &mut node[*key];
            }
            let hashes = node["fog_sha256"].take();
            assert!(hashes.as_array().is_some_and(|list| list.len() == 3
                && list.iter().all(|hash| hash.as_str().is_some_and(|text| text.len() == 64))));
        };
        let (mut expected_catalog, mut actual_catalog) = (golden["catalog"].clone(), result["catalog"].clone());
        shape_only(&mut expected_catalog, &[]);
        shape_only(&mut actual_catalog, &[]);
        assert_eq!(first(parity::json_diff(&expected_catalog, &actual_catalog)), Vec::<String>::new());
        assert_eq!(first(parity::json_diff(&golden["presentation"], &result["presentation"])), Vec::<String>::new());
        let mut written = load(&work.path().join(mk_core::plugin_catalog::catalog_path(FEATURE, PLUGIN)));
        let mut expected_document = golden["document"].clone();
        shape_only(&mut expected_document, &["settings"]);
        shape_only(&mut written, &["settings"]);
        assert_eq!(first(parity::json_diff(&expected_document, &written)), Vec::<String>::new());
        let hashes = load(&files_path);
        let bundle = work.path().join(OUTPUT);
        for (name, expected) in hashes.as_object().unwrap() {
            let mut bytes = source_vfs::read(bundle.join(name)).unwrap();
            if name.ends_with(".json") {
                // The bundled JSON uses CRLF line ends, which the checked-in goldens carry.
                bytes = String::from_utf8(bytes).unwrap().replace('\n', "\r\n").into_bytes();
            }
            let actual = sha256_hex(&bytes);
            assert_eq!(expected.as_str().unwrap(), actual, "{name}");
        }
    }
}
