//! FO76 builds a perk popup from a `perkslibrary_small.swf` class (`getDefinitionByName` on the
//! space-stripped file name, then its `animated` frame). FO4's HUD instead loads `Interface/<path>.swf`
//! and plays its root timeline until the last frame, so each clip becomes a 550x400 movie whose root
//! runs as long as the art.

use std::collections::{BTreeSet, HashMap};
use std::io::Write;
use std::path::Path;

use flate2::Compression;
use flate2::write::ZlibEncoder;
use indexmap::IndexMap;
use serde_json::{Map, Value, json};
use swf_native::container::decompress;
use swf_native::shapes::{ShapeDef, ShapeRecord, StyleChange};
use swf_native::tag_edit::swf_tags;
use swf_native::tags::{DefineShapeTag, PlaceObject2};
use swf_native::types::{FillStyle, Matrix, Rgba};

use super::common::{Newline, resource_bytes, resource_text, write_manifest};
use super::hud_source::{
    SHAPES as SHAPE_TAGS, SPRITE, byte, invalid, placed_characters, sprite_tags, symbol_ids, tag, u16_at,
};
use super::{Result, TalesUiError};
use crate::catalogs::source::{OpenTarget, Plugin, Reader, Resolver, first, reference_id, sha256_bytes};

pub const LIBRARY: &str = "perkslibrary_small.swf";
const OUTPUT: &str = "Interface/Components/VaultBoys/Perks";
const CATALOG: &str = "F4SE/Plugins/B21_TalesFromAppalachia/perk_vaultboys.json";
const SCRIPT: &str = "perk_vaultboys/B21PerkVaultBoy.as";
const ROOT_CLASS: &str = "B21PerkVaultBoy";
const ART_NAME: &str = "Art_mc";
const STAGE: (i64, i64) = (550, 400);
// FO4 scales the clip by 128 / its frame-1 height; leave a margin inside the stage rectangle.
const FILL: f64 = 0.9;
const SAMPLES: u32 = 8;
// A one-frame clip would reach its last frame at once and be faded out immediately.
const STATIC_SECONDS: f64 = 2.0;

const BITMAPS: [u16; 6] = [6, 20, 21, 35, 36, 90];
const TEXT: [u16; 3] = [11, 33, 37];
const COMPANION: u16 = 78;

type Definitions<'a> = HashMap<u16, (u16, &'a [u8])>;

enum Fail {
    Skip(String),
    Hard(TalesUiError),
}

impl From<TalesUiError> for Fail {
    fn from(error: TalesUiError) -> Self {
        Fail::Hard(error)
    }
}

fn is_definition(code: u16) -> bool {
    SHAPE_TAGS.contains(&code) || BITMAPS.contains(&code) || TEXT.contains(&code) || code == SPRITE
}

fn definitions(tags: &[(u16, Vec<u8>)]) -> Result<Definitions<'_>> {
    let mut found = Definitions::new();
    for (code, payload) in tags {
        if is_definition(*code) {
            found.insert(u16_at(payload, 0)?, (*code, payload.as_slice()));
        }
    }
    Ok(found)
}

/// The sprite FO76 shows on the class's `animated` frame (the display list, not just new placements).
fn animated_clip(definitions: &Definitions, class_id: u16) -> Result<Option<u16>> {
    let Some(&(code, payload)) = definitions.get(&class_id) else { return Ok(None) };
    if code != SPRITE {
        return Ok(None);
    }
    let mut depths: IndexMap<u16, u16> = IndexMap::new();
    let mut labelled = false;
    for (code, body) in sprite_tags(payload)? {
        match code {
            43 => labelled = body.split(|&b| b == 0).next() == Some(b"animated"),
            26 if byte(body, 0)? & 0x02 != 0 => {
                depths.insert(u16_at(body, 1)?, u16_at(body, 3)?);
            }
            70 if byte(body, 0)? & 0x02 != 0 => {
                let at = if byte(body, 1)? & 0x18 != 0 {
                    body.get(4..)
                        .and_then(|rest| rest.iter().position(|&b| b == 0))
                        .map_or_else(|| invalid("subsection not found"), |end| Ok(4 + end + 1))?
                } else {
                    4
                };
                depths.insert(u16_at(body, 2)?, u16_at(body, at)?);
            }
            28 => {
                depths.shift_remove(&u16_at(body, 0)?);
            }
            1 if labelled => {
                let shown = depths.values().next().copied();
                return Ok(shown.filter(|id| depths.len() == 1 && definitions.get(id).is_some_and(|d| d.0 == SPRITE)));
            }
            _ => {}
        }
    }
    Ok(None)
}

fn art_closure(tags: &[(u16, Vec<u8>)], definitions: &Definitions, root: u16) -> std::result::Result<Vec<(u16, Vec<u8>)>, Fail> {
    let bitmaps: BTreeSet<u16> = definitions.iter().filter(|(_, d)| BITMAPS.contains(&d.0)).map(|(id, _)| *id).collect();
    let mut wanted = BTreeSet::new();
    let mut pending = vec![root];
    while let Some(id) = pending.pop() {
        if wanted.contains(&id) {
            continue;
        }
        let Some(&(code, payload)) = definitions.get(&id) else {
            return Err(Fail::Skip(format!("character {id} is not a supported definition")));
        };
        if TEXT.contains(&code) {
            return Err(Fail::Skip(format!("character {id} is text, which needs FO76 fonts")));
        }
        wanted.insert(id);
        if code == SPRITE {
            pending.extend(placed_characters(payload)?);
        } else if SHAPE_TAGS.contains(&code) {
            // Bitmap fill styles are type 0x40-0x43 followed by the bitmap id; a false match only adds a bitmap.
            for window in payload.windows(3) {
                let bitmap = u16::from_le_bytes([window[1], window[2]]);
                if (0x40..=0x43).contains(&window[0]) && bitmaps.contains(&bitmap) {
                    pending.push(bitmap);
                }
            }
        }
    }
    let mut art = Vec::new();
    for (code, payload) in tags {
        if (is_definition(*code) || *code == COMPANION) && wanted.contains(&u16_at(payload, 0)?) {
            art.push((*code, payload.clone()));
        }
    }
    Ok(art)
}

fn rect(x_max: i64, y_max: i64) -> Vec<u8> {
    let bits = (64 - x_max.leading_zeros()).max(64 - y_max.leading_zeros()) + 1;
    let mut value = u128::from(bits);
    for item in [0, x_max, 0, y_max] {
        value = value << bits | item as u128;
    }
    let total = 5 + 4 * bits;
    let padding = (8 - total % 8) % 8;
    let length = total.div_ceil(8) as usize;
    (value << padding).to_be_bytes()[16 - length..].to_vec()
}

fn movie(version: u8, rate: &[u8], frames: u16, body: &[u8]) -> Result<Vec<u8>> {
    let mut header = rect(STAGE.0 * 20, STAGE.1 * 20);
    header.extend_from_slice(rate);
    header.extend_from_slice(&frames.to_le_bytes());
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::new(9));
    encoder.write_all(&header)?;
    encoder.write_all(body)?;
    let mut out = b"CWS".to_vec();
    out.push(version);
    out.extend_from_slice(&((8 + header.len() + body.len()) as u32).to_le_bytes());
    out.extend_from_slice(&encoder.finish()?);
    Ok(out)
}

fn file_attributes() -> Vec<u8> {
    tag(69, &0x08u32.to_le_bytes())
}

fn stage_shape(shape_id: u16) -> Result<Vec<u8>> {
    let (width, height) = (STAGE.0 * 20, STAGE.1 * 20);
    // A transparent stage-sized fill fixes FO4's 128 / height scale, whatever the art's first frame shows.
    let shape = ShapeDef {
        shape_id,
        bounds: [0, 0, width, height],
        fill_styles: vec![FillStyle { fill_type: 0, color: Some(Rgba::new(0, 0, 0, 0)), ..FillStyle::default() }],
        line_styles: vec![],
        records: vec![
            ShapeRecord::Style(StyleChange { move_x: Some(0), move_y: Some(0), fill1: Some(1), ..StyleChange::default() }),
            ShapeRecord::Straight { dx: width, dy: 0 },
            ShapeRecord::Straight { dx: 0, dy: height },
            ShapeRecord::Straight { dx: -width, dy: 0 },
            ShapeRecord::Straight { dx: 0, dy: -height },
            ShapeRecord::End,
        ],
        shape_version: 3,
        edge_bounds: None,
        shape_flags: 0,
    };
    DefineShapeTag { shape, tag_id: 32 }.to_bytes().map_err(TalesUiError::Swf)
}

fn art_bounds(version: u8, rate: &[u8], art: &[(u16, Vec<u8>)], clip: u16, frames: u16) -> std::result::Result<[f64; 4], Fail> {
    let mut body = file_attributes();
    for (code, payload) in art {
        body.extend(tag(*code, payload));
    }
    body.extend(tag(1, b""));
    body.extend(tag(0, b""));
    let samples: BTreeSet<u16> =
        (0..SAMPLES).map(|step| (1 + (u32::from(frames) - 1) * step / (SAMPLES - 1)) as u16).collect();
    let samples: Vec<u16> = samples.into_iter().collect();
    let boxes = swf_native::sprite_frame_bounds(&movie(version, rate, 1, &body)?, clip, &samples).map_err(TalesUiError::Swf)?;
    let boxes: Vec<[f32; 4]> = boxes.into_iter().flatten().collect();
    if boxes.is_empty() {
        return Err(Fail::Skip("clip draws nothing".into()));
    }
    let fold = |index: usize, pick: fn(f32, f32) -> f32| f64::from(boxes.iter().map(|b| b[index]).reduce(pick).expect("non-empty"));
    Ok([fold(0, f32::min), fold(1, f32::min), fold(2, f32::max), fold(3, f32::max)])
}

fn build_vaultboy(
    version: u8,
    rate: &[u8],
    tags: &[(u16, Vec<u8>)],
    definitions: &Definitions,
    clip: u16,
    abc: &[u8],
) -> std::result::Result<Vec<u8>, Fail> {
    let art = art_closure(tags, definitions, clip)?;
    let mut frames = u16_at(definitions[&clip].1, 2)?;
    let [x0, y0, x1, y1] = art_bounds(version, rate, &art, clip, frames)?;
    let scale = (STAGE.0 as f64 * FILL / (x1 - x0).max(1.0)).min(STAGE.1 as f64 * FILL / (y1 - y0).max(1.0));
    let matrix = Matrix {
        scale_x: scale,
        scale_y: scale,
        translate_x: ((STAGE.0 as f64 / 2.0 - scale * (x0 + x1) / 2.0) * 20.0).round_ties_even() as i64,
        translate_y: ((STAGE.1 as f64 / 2.0 - scale * (y0 + y1) / 2.0) * 20.0).round_ties_even() as i64,
        ..Matrix::default()
    };
    let stage_id = definitions.keys().max().map_or(0, |max| max + 1);
    if frames == 1 {
        let rate = u16::from_le_bytes([byte(rate, 0)?, byte(rate, 1)?]);
        frames = (STATIC_SECONDS * f64::from(rate) / 256.0).round_ties_even().max(1.0) as u16;
    }
    let mut exports = 1u16.to_le_bytes().to_vec();
    exports.extend_from_slice(&0u16.to_le_bytes());
    exports.extend_from_slice(ROOT_CLASS.as_bytes());
    exports.push(0);
    let mut timeline = file_attributes();
    for (code, payload) in &art {
        timeline.extend(tag(*code, payload));
    }
    timeline.extend(tag(32, &stage_shape(stage_id)?));
    timeline.extend(tag(82, abc));
    timeline.extend(tag(76, &exports));
    timeline.extend(tag(26, &PlaceObject2 { depth: 1, character_id: Some(stage_id), ..PlaceObject2::default() }.to_bytes()));
    let placement = PlaceObject2 {
        depth: 2,
        character_id: Some(clip),
        matrix: Some(matrix),
        name: Some(ART_NAME.into()),
        ..PlaceObject2::default()
    };
    timeline.extend(tag(26, &placement.to_bytes()));
    for _ in 0..frames {
        timeline.extend(tag(1, b""));
    }
    timeline.extend(tag(0, b""));
    Ok(movie(version, rate, frames, &timeline)?)
}

pub fn convert(source_root: &Path, output_data: &Path) -> Result<Value> {
    let source = crate::util::named_fs::source::read(source_root.join("interface").join(LIBRARY))?;
    let body = decompress(&source).map_err(TalesUiError::Swf)?.body;
    let rate_at = (5 + 4 * (byte(&body, 0)? >> 3) as usize).div_ceil(8);
    let rate = body.get(rate_at..rate_at + 2).unwrap_or(&[]).to_vec();
    drop(body);
    let tags = swf_tags(&source).map_err(TalesUiError::Swf)?;
    let defs = definitions(&tags)?;
    let abc = swf_native::compile_as3_do_abc(&[resource_text(SCRIPT)?]).map_err(TalesUiError::Swf)?;
    let output = output_data.join(OUTPUT);
    crate::util::named_fs::create_dir_all(&output)?;
    let mut files = Vec::new();
    let mut skipped = Map::new();
    let mut names: Vec<(String, u16)> = symbol_ids(&tags)?.into_iter().collect();
    names.sort();
    for (name, class_id) in names {
        if name.contains('.') {
            continue;
        }
        let Some(clip) = animated_clip(&defs, class_id)? else { continue };
        let movie = match build_vaultboy(byte(&source, 3)?, &rate, &tags, &defs, clip, &abc) {
            Ok(movie) => movie,
            Err(Fail::Skip(reason)) => {
                skipped.insert(name, Value::from(reason));
                continue;
            }
            Err(Fail::Hard(error)) => return Err(error),
        };
        // FO76 resolves the class from the space-stripped file name; a stale loose copy of the same name is replaced.
        crate::util::named_fs::write(output.join(format!("{name}.swf")), &movie)?;
        files.push(json!({"path": format!("{OUTPUT}/{name}.swf"), "class": name, "sha256": sha256_bytes(&movie)}));
    }
    // The recorded hash is over the CRLF form of the script.
    let script_crlf: Vec<u8> = resource_bytes(SCRIPT)?
        .iter()
        .flat_map(|&b| if b == b'\n' { vec![b'\r', b] } else { vec![b] })
        .collect();
    let manifest = json!({
        "schema_version": 1, "source": LIBRARY, "source_sha256": sha256_bytes(&source),
        "script_sha256": sha256_bytes(&script_crlf), "files": files, "skipped": skipped,
    });
    write_manifest(&output.join("conversion.json"), &manifest, Newline::Crlf)?;
    Ok(manifest)
}

/// FO76's HUD takes the file stem of a perk icon path, or a bare class name, without spaces.
fn clip_name(icon: &str) -> String {
    let normalised = icon.replace('\\', "/");
    let stem = normalised.rsplit('/').next().unwrap_or("");
    let stem = if stem.to_lowercase().ends_with(".swf") { &stem[..stem.len() - 4] } else { stem };
    stem.replace(' ', "")
}

/// Space-stripped, lower-case clip name -> file name; a generated class file wins over a spaced loose copy.
fn available_clips(output_data: &Path) -> IndexMap<String, String> {
    let mut names: Vec<String> = match std::fs::read_dir(output_data.join(OUTPUT)) {
        Ok(entries) => entries
            .filter_map(|entry| entry.ok())
            .filter(|entry| source_vfs::is_file(&entry.path()))
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.to_lowercase().ends_with(".swf"))
            .collect(),
        Err(_) => Vec::new(),
    };
    names.sort_by_key(|name| name.contains(' '));
    let mut clips = IndexMap::new();
    for name in names {
        clips.entry(clip_name(&name).to_lowercase()).or_insert(name);
    }
    clips
}

struct Clip {
    path: String,
    sound: Option<String>,
    cooldown: Option<f64>,
}

fn build_catalog(
    source: &Reader,
    resolver: &Resolver,
    base: Option<&Resolver>,
    clips: &IndexMap<String, String>,
    source_name: &str,
) -> Result<Value> {
    let form = |signature: &str, editor_id: &str| resolver.resolve_or(base, signature, editor_id);
    let sound = |reference: &Value| -> Result<Option<String>> {
        let Some(object_id) = reference_id(reference) else { return Ok(None) };
        let (signature, editor_id, _) = source.fields(object_id)?;
        if signature == "SNDR" && !editor_id.is_empty() { Ok(form("SNDR", &editor_id)?) } else { Ok(None) }
    };
    let mut entries: IndexMap<String, Clip> = clips
        .iter()
        .map(|(name, file)| {
            let path = format!("{}/{file}", OUTPUT.strip_prefix("Interface/").expect("output under Interface"));
            (name.clone(), Clip { path, sound: None, cooldown: None })
        })
        .collect();
    let mut perks = Vec::new();
    let mut missing = BTreeSet::new();
    for row in source.rows("PERK", "*")? {
        let fields = source.fields(row.raw_id)?.2;
        let icon = match first(&fields, "PerkActivationIcon") {
            Value::String(icon) if !icon.is_empty() => icon.as_str(),
            _ => continue,
        };
        if row.editor_id.is_empty() {
            continue;
        }
        let name = clip_name(icon).to_lowercase();
        if !entries.contains_key(&name) {
            missing.insert(clip_name(icon));
            continue;
        }
        let activation = sound(first(&fields, "PerkActivationSound"))?;
        // Tales' perk-card catalogs name ranks by their FO76 source form, so keep that key beside the converted one.
        perks.push(json!({
            "perk": form("PERK", &row.editor_id)?,
            "source_perk": format!("{:06X}:{source_name}", row.raw_id & 0xFF_FFFF),
            "editor_id": row.editor_id, "clip": name, "sound": activation,
        }));
        let entry = &mut entries[&name];
        entry.sound = entry.sound.take().or(activation);
    }
    // Script-driven popups (VaultBoyHUDEffectScript) carry their own sound and repeat cooldown.
    for row in source.rows("MGEF", "*")? {
        let fields = source.fields(row.raw_id)?.2;
        let adapters = fields.get("VirtualMachineAdapter").and_then(Value::as_array).into_iter().flatten();
        for script in adapters.filter_map(|adapter| adapter.get("Scripts")?.as_array()).flatten() {
            if script.get("ScriptName").and_then(Value::as_str) != Some("VaultBoyHUDEffectScript") {
                continue;
            }
            let mut values: HashMap<&str, &Value> = HashMap::new();
            for item in script.get("Properties").and_then(Value::as_array).into_iter().flatten() {
                if let Some(key) = item.get("propertyName").and_then(Value::as_str) {
                    values.insert(key, item.get("Value").unwrap_or(&Value::Null));
                }
            }
            let Some(Value::String(icon)) = values.get("VaultBoySwfName") else { continue };
            let name = clip_name(icon.trim_matches('"')).to_lowercase();
            if !entries.contains_key(&name) {
                continue;
            }
            let reference = values.get("VaultBoySound").and_then(|value| value.get("FormID")).unwrap_or(&Value::Null);
            let scripted = sound(reference)?;
            let entry = &mut entries[&name];
            entry.sound = entry.sound.take().or(scripted);
            if let Some(cooldown) = values.get("Cooldown").and_then(|value| value.as_f64()).filter(|c| *c > 0.0) {
                entry.cooldown = Some(cooldown.max(entry.cooldown.unwrap_or(0.0)));
            }
        }
    }
    let (generic, _) = source.lookup("SNDR", "UIPerkActivateGeneric")?;
    let default_sound = form("SNDR", &source.fields(generic)?.1)?;
    entries.sort_keys();
    let clips: Map<String, Value> = entries
        .into_iter()
        .map(|(name, clip)| (name, json!({"path": clip.path, "sound": clip.sound, "cooldown": clip.cooldown})))
        .collect();
    perks.sort_by(|a, b| a["editor_id"].as_str().cmp(&b["editor_id"].as_str()));
    Ok(json!({
        "schema_version": 1, "default_sound": default_sound, "clips": clips, "perks": perks,
        "missing_clips": missing,
    }))
}

pub fn emit(
    source: &Plugin,
    converted: &Plugin,
    output_mod: &Path,
    target_data: Option<&Path>,
    open_target: OpenTarget,
) -> Result<Value> {
    let clips = available_clips(&output_mod.join("data"));
    if clips.is_empty() {
        return Err(TalesUiError::NotFound("No converted perk Vault Boy clips; run convert_perk_vaultboys first".into()));
    }
    let base_path = target_data.or_else(|| converted.path.parent()).unwrap_or(Path::new("")).join("Fallout4.esm");
    let base = if source_vfs::is_file(&base_path) { Some(open_target(&base_path)?) } else { None };
    let base_resolver = base.as_deref().map(Resolver::new).transpose()?;
    let catalog = build_catalog(
        &Reader::new(source),
        &Resolver::new(converted)?,
        base_resolver.as_ref(),
        &clips,
        &source.file_name,
    )?;
    write_manifest(&output_mod.join(CATALOG), &catalog, Newline::Crlf)?;
    Ok(catalog)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spaced_loose_copy_loses_to_the_generated_class_file() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join(OUTPUT);
        std::fs::create_dir_all(&folder).unwrap();
        for name in ["Action Boy.swf", "ActionBoy.swf", "notes.txt"] {
            std::fs::write(folder.join(name), b"").unwrap();
        }
        let clips = available_clips(dir.path());
        assert_eq!(clips.len(), 1);
        assert_eq!(clips["actionboy"], "ActionBoy.swf");
    }
}
