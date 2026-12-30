//! Hair, beards and brows of FNV/FO3 people in the exact hair colors of their games. The engine gives a hair part only the
//! row of its NPC's color record (`BSFaceGenUtils::PrepareHeadPartForShaders`); the palette is the one the part's own material names. So the run's hair
//! parts name a palette of the run's own, and the FO4 styles people wear are copies on it.
//! A color here is what the original shows, hair color times hair texture; a beard or a brow, whose texture is another, has its own (`set_part_color`).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

use conv_core::error::ConversionError;
use conv_legacy_model::formkey_mapper::FormKeyMapper;
use conv_legacy_model::ids::{FormKey, SigCode, SubrecordSig};
use conv_legacy_model::record::{FieldEntry, FieldValue, Record};
use conv_legacy_model::sym::StringInterner;
use nif_core_native::model::{NifFile, NifValue};
use rayon::prelude::*;

use super::legacy_parts::{HAIR_TEXTURE_MEAN, Memo, SharedFaceInputs, part_texture, whiten_vertex_colors};
use super::own_heads::{head_part, rename};
use super::race_heads::{move_vertices, nearby, positions, set_field};
use super::{
    GAMEBRYO_HAIR_MEAN, GAMEBRYO_HAIR_TINT_GAIN, PhaseError, RaceClass, allocate_head_part, distance_squared, field_strings, hair_color_index, target_hair_color,
};

/// The rows of `HairColor_LGrad_d`. The run's palette keeps their places and cuts each into finer rows, so a part left on FO4's palette shows the nearest
/// of FO4's colors.
const GROUPS: usize = 32;
const GROUP_ROWS: usize = 256;
const ROWS: usize = GROUPS * GROUP_ROWS;
const WIDTH: usize = 16;

/// The palette, under `textures/`.
pub(super) fn palette_file(plugin: &str) -> String {
    format!("Actors/Character/FaceParts/{plugin}/HairColors_d.dds")
}

/// The palette row of each source hair color.
fn palette_rows(colors: &BTreeSet<[u8; 3]>) -> BTreeMap<[u8; 3], usize> {
    let mut groups = BTreeMap::<usize, Vec<[u8; 3]>>::new();
    for color in colors {
        let nearest = target_hair_color(Some(*color), RaceClass::HumanMale).and_then(hair_color_index).unwrap_or_default();
        groups.entry((nearest * GROUPS as f32) as usize).or_default().push(*color);
    }
    let mut rows = BTreeMap::new();
    for (group, colors) in groups {
        // Past a row per color, those that are nearly the same share one.
        let shades = |step: u8| colors.iter().map(|color| color.map(|value| value / step)).collect::<BTreeSet<_>>();
        let step = (1..u8::MAX).find(|step| shades(*step).len() <= GROUP_ROWS).unwrap_or(u8::MAX);
        let shades: Vec<_> = shades(step).into_iter().collect();
        let first = group * GROUP_ROWS + (GROUP_ROWS - shades.len()) / 2;
        rows.extend(colors.iter().map(|color| (*color, first + shades.partition_point(|shade| *shade < color.map(|value| value / step)))));
    }
    rows
}

fn color_index(row: usize) -> f32 {
    (row as f32 + 0.5) / ROWS as f32
}

/// Each row shades its color the way Gamebryo does, by the hair texture times the color; the rows between colors repeat the next one.
fn palette_pixels(rows: &BTreeMap<[u8; 3], usize>) -> Vec<u8> {
    let mut rgba = vec![255u8; ROWS * WIDTH * 4];
    let colors: BTreeMap<usize, [u8; 3]> = rows.iter().map(|(color, row)| (*row, *color)).collect();
    for (row, pixels) in rgba.chunks_exact_mut(WIDTH * 4).enumerate() {
        let Some((_, color)) = colors.range(row..).next().or(colors.last_key_value()) else { continue };
        for (x, pixel) in pixels.chunks_exact_mut(4).enumerate() {
            let shade = (x as f32 + 0.5) / WIDTH as f32 / HAIR_TEXTURE_MEAN * GAMEBRYO_HAIR_TINT_GAIN;
            for (value, color) in pixel.iter_mut().zip(color) {
                *value = (f32::from(*color) * shade).round() as u8;
            }
        }
    }
    rgba
}

/// The color `part` shows in the hair color `rgb`: Gamebryo multiplies it with the part's texture, of which the converted one keeps only the contrast.
/// `tints` are the textures' colors by part, which has other textures in a `composite` beard.
pub(super) fn shown_color(
    rgb: [u8; 3],
    (part, composite): (&Record, bool),
    tints: &mut HashMap<(FormKey, bool), [f32; 3]>,
    roots: &[&Path],
    inputs: &SharedFaceInputs,
    interner: &StringInterner,
) -> [u8; 3] {
    let tint = tints.entry((part.form_key, composite)).or_insert_with(|| {
        let image = part_texture(part, composite, roots, inputs, interner).map(|path| inputs.image(&path));
        image.ok().and_then(|image| texture_tint(&image.as_ref().as_ref()?.rgba)).unwrap_or([1.0; 3])
    });
    std::array::from_fn(|c| (f32::from(rgb[c]) * tint[c]).round() as u8)
}

/// A shown color as the end of a part's name, for a part people of different colors would share.
pub(super) fn name_suffix(color: Option<[u8; 3]>) -> String {
    color.map(|[r, g, b]| format!("|{r:02x}{g:02x}{b:02x}")).unwrap_or_default()
}

/// The mean color of a hair texture's opaque texels, over the brightness `GAMEBRYO_HAIR_TINT_GAIN` stands for.
fn texture_tint(rgba: &[u8]) -> Option<[f32; 3]> {
    let (mut sum, mut count) = ([0u64; 3], 0u64);
    for pixel in rgba.chunks_exact(4).filter(|pixel| pixel[3] > 90) {
        sum.iter_mut().zip(pixel).for_each(|(sum, value)| *sum += u64::from(*value));
        count += 1;
    }
    (count > 0).then(|| sum.map(|sum| sum as f32 / count as f32 / 255.0 / GAMEBRYO_HAIR_MEAN))
}

/// The color record of a shown hair color.
pub(super) fn color(rgb: [u8; 3], colors: &mut BTreeMap<[u8; 3], FormKey>, mapper: &mut FormKeyMapper) -> Result<FormKey, PhaseError> {
    if let Some(key) = colors.get(&rgb) {
        return Ok(*key);
    }
    let [r, g, b] = rgb;
    let key = crate::fixups::allocate_keyed(mapper, "CLFM.hair", format!("{r:02X}{g:02X}{b:02X}")).map_err(|error| PhaseError::Internal(error.to_string()))?;
    colors.insert(rgb, key);
    Ok(key)
}

/// The palette row of each color record, as a material names it.
pub(super) fn color_indices(colors: &BTreeMap<[u8; 3], FormKey>) -> HashMap<FormKey, f32> {
    let rows = palette_rows(&colors.keys().copied().collect());
    colors.iter().map(|(color, key)| (*key, color_index(rows[color]))).collect()
}

/// Writes the palette of `colors` and gives their color records.
pub(super) fn write_palette(
    colors: &BTreeMap<[u8; 3], FormKey>,
    plugin: &str,
    data: &Path,
    interner: &StringInterner,
    inputs: &SharedFaceInputs,
) -> Result<Vec<Record>, ConversionError> {
    const REMAPPING_INDEX: u64 = 2;
    let rows = palette_rows(&colors.keys().copied().collect());
    // No mips: a smaller one would mix the rows.
    let dds = directxtex_native::encode_dds_from_rgba8_chain(&[(WIDTH as u32, ROWS as u32, palette_pixels(&rows))], "R8G8B8A8_UNORM", false, None);
    let file = data.join("Textures").join(palette_file(plugin));
    dds.and_then(|bytes| inputs.write_dds(&file, &bytes)).map_err(|error| ConversionError::InvalidData(format!("write {}: {error}", file.display())))?;
    Ok(colors
        .iter()
        .map(|(color, key)| {
            let mut record = Record::new(SigCode(*b"CLFM"), *key);
            let [r, g, b] = color;
            rename(&mut record, *key, &format!("B21_HairColor_{r:02X}{g:02X}{b:02X}"), interner);
            set_field(&mut record, *b"CNAM", FieldValue::Uint(u64::from(color_index(rows[color]).to_bits())));
            set_field(&mut record, *b"FNAM", FieldValue::Uint(REMAPPING_INDEX));
            record
        })
        .collect())
}

/// Gives a part a color of its own, which the engine takes before its NPC's hair color.
pub(super) fn set_part_color(record: &mut Record, color: FormKey) {
    let at = record.fields.iter().position(|field| field.sig.as_str() == "RNAM").unwrap_or(record.fields.len());
    record.fields.insert(at, FieldEntry { sig: SubrecordSig(*b"CNAM"), value: FieldValue::FormKey(color) });
}

/// FO4's hair parts people wear, by Fallout4.esm id and wearer's face, and the ids of their copies.
pub(super) type Fo4Hair = BTreeMap<(u32, usize), (Record, FormKey)>;

/// The copy of an FO4 hair part for a face, which `npc` names, with those of its extra parts.
pub(super) fn fo4_hair(
    part: (u32, usize),
    npc: &str,
    copies: &mut Fo4Hair,
    read: &dyn Fn(u32) -> Option<Record>,
    mapper: &mut FormKeyMapper,
) -> Result<Option<FormKey>, PhaseError> {
    let (local, face) = part;
    if let Some((_, key)) = copies.get(&part) {
        return Ok(Some(*key));
    }
    let Some(record) = read(local) else { return Ok(None) };
    let key = allocate_head_part(mapper, "HDPT.fo4_hair", format!("fallout4.esm:{local:06X}|{npc}"))?;
    for extra in extra_parts(&record) {
        fo4_hair((extra, face), npc, copies, read, mapper)?;
    }
    copies.insert(part, (record, key));
    Ok(Some(key))
}

fn extra_parts(record: &Record) -> Vec<u32> {
    let extra = |entry: &FieldEntry| match &entry.value {
        FieldValue::FormKey(extra) if entry.sig.as_str() == "HNAM" => Some(extra.local),
        _ => None,
    };
    record.fields.iter().filter_map(extra).collect()
}

/// FO4's head vertices and how a face moves them.
type SkinMoves = Vec<([f32; 3], [f32; 3])>;

/// Writes the copies, each on its face's `skin`, and gives their records. One whose model cannot be copied keeps FO4's model and colors.
pub(super) fn write_fo4_hair(
    copies: &Fo4Hair,
    skin: &(dyn Fn(usize) -> Option<SkinMoves> + Sync),
    plugin: &str,
    target_extracted: &Path,
    data: &Path,
    interner: &StringInterner,
) -> Vec<Record> {
    let materials = Memo::default();
    copies
        .par_iter()
        .map(|((_, face), (vanilla, key))| {
            let own = format!("{}_{:08X}", vanilla.eid.and_then(|eid| interner.resolve(eid)).unwrap_or("Hair"), key.local);
            let model = field_strings(vanilla, "MODL", interner).next().unwrap_or_default().replace('\\', "/");
            let file = copy_model(&own, &model, skin(*face).as_deref(), &materials, plugin, target_extracted, data).unwrap_or_else(|error| {
                eprintln!("[convert_face] WARN {own} keeps FO4's hair colors: {error}");
                model
            });
            let mut record = head_part(vanilla.clone(), *key, &format!("B21_{own}"), &file, interner);
            // Its conditions are character creation's.
            record.fields.retain(|entry| entry.sig.as_str() != "CTDA");
            for entry in record.fields.iter_mut().filter(|entry| entry.sig.as_str() == "HNAM") {
                if let FieldValue::FormKey(extra) = &mut entry.value
                    && let Some((_, copy)) = copies.get(&(extra.local, *face))
                {
                    *extra = *copy;
                }
            }
            record
        })
        .collect()
}

/// Moves hair with the skin it lies on: these heads have their ears, temples and foreheads elsewhere.
fn follow_skin(nif: &mut NifFile, shape: usize, skin: &[([f32; 3], [f32; 3])]) {
    /// Hair this far off the skin stays.
    const REACH: f32 = 2.0;
    let follow = |at: [f32; 3]| {
        let gap = skin.iter().map(|(skin, _)| distance_squared(*skin, at)).fold(f32::MAX, f32::min).sqrt();
        let share = (1.0 - gap / REACH).max(0.0);
        nearby(skin, at).map(|by| by * share)
    };
    let moves: Vec<_> = positions(nif, shape).into_iter().map(follow).collect();
    if !moves.is_empty() {
        move_vertices(nif, shape, &moves);
    }
}

/// Copies FO4's hair model onto the run's palette and onto `skin`; its path under `meshes/`.
fn copy_model(
    own: &str, model: &str, skin: Option<&[([f32; 3], [f32; 3])]>, materials: &Memo<String, Result<String, ConversionError>>, plugin: &str, target_extracted: &Path,
    data: &Path,
) -> Result<String, ConversionError> {
    let folder = format!("Actors/Character/FaceParts/{plugin}");
    let stem = model.rsplit_once('.').map_or(model, |(stem, _)| stem);
    for twin in ["", "_faceBones"] {
        let from = target_extracted.join("Meshes").join(format!("{stem}{twin}.nif"));
        if !twin.is_empty() && !source_vfs::is_file(&from) {
            continue;
        }
        let mut nif = NifFile::load(from.clone()).map_err(|error| ConversionError::context(format!("load {}: {error}", from.display()), error))?;
        for block in 0..nif.blocks.len() {
            // The palette row is the color index times the vertex color.
            whiten_vertex_colors(&mut nif, block);
            if let Some(skin) = skin {
                follow_skin(&mut nif, block, skin);
            }
            if nif.blocks[block].type_name == "BSLightingShaderProperty" {
                let material = match nif.blocks[block].get_field("Name") {
                    Some(NifValue::String(name)) if !name.is_empty() => {
                        materials.get(name.clone(), || copy_material(name, &folder, plugin, target_extracted, data)).as_ref().clone()?
                    }
                    _ => return Err(ConversionError::InvalidData(format!("{} names no material", from.display()))),
                };
                nif.blocks[block].set_field("Name", NifValue::String(material));
            }
        }
        let out = data.join("Meshes").join(&folder).join(format!("{own}{twin}.nif"));
        std::fs::create_dir_all(data.join("Meshes").join(&folder)).map_err(ConversionError::external)?;
        nif.save(Some(out)).map_err(ConversionError::external)?;
    }
    Ok(format!("{folder}/{own}.nif"))
}

/// FO4's hair material on the run's palette; its path as a NIF names it.
fn copy_material(name: &str, folder: &str, plugin: &str, target_extracted: &Path, data: &Path) -> Result<String, ConversionError> {
    let relative = name.trim_end_matches('\0').replace('\\', "/");
    let relative = if relative.to_ascii_lowercase().starts_with("materials/") { &relative["materials/".len()..] } else { &relative };
    let path = target_extracted.join("Materials").join(relative);
    let failed = |error: String| ConversionError::InvalidData(format!("{}: {error}", path.display()));
    let mut material = materials_native::bgsm::parse(&source_vfs::read(&path).map_err(|error| failed(error.to_string()))?).map_err(|error| failed(error.to_string()))?;
    material.GreyscaleTexture = palette_file(plugin);
    let file = format!("{folder}/{}", relative.rsplit('/').next().unwrap_or(relative));
    regen_core::sink::write_creating_parent(&data.join("Materials").join(&file), &materials_native::bgsm::write(&material)).map_err(|error| failed(error.to_string()))?;
    Ok(format!("Materials/{file}").replace('/', "\\"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_hair_color_gets_its_own_shade_next_to_the_nearest_fo4_color() {
        // Browns, more than one row's share of one FO4 color, and a grey.
        let mut colors: BTreeSet<[u8; 3]> = (0..300u16).map(|i| [60 + (i % 20) as u8, 45 + (i / 20) as u8, 30]).collect();
        colors.insert([191, 183, 183]);
        let rows = palette_rows(&colors);
        assert_eq!(rows.len(), colors.len());
        for (color, row) in &rows {
            let vanilla = hair_color_index(target_hair_color(Some(*color), RaceClass::HumanMale).unwrap()).unwrap();
            assert_eq!((color_index(*row) * GROUPS as f32) as usize, (vanilla * GROUPS as f32) as usize, "the same row of FO4's palette");
            assert_eq!((color_index(*row) * ROWS as f32) as usize, *row);
            let sharing = rows.iter().filter(|(_, other)| *other == row);
            assert!(sharing.flat_map(|(other, _)| (0..3).map(|c| other[c].abs_diff(color[c]))).all(|step| step <= 1), "{color:?} shares its row with another color");
        }

        let few: BTreeSet<[u8; 3]> = [[75, 50, 25], [77, 50, 25], [30, 28, 28]].into();
        let rows = palette_rows(&few);
        let pixels = palette_pixels(&rows);
        for (color, row) in &rows {
            let at = |x: usize| &pixels[(row * WIDTH + x) * 4..][..4];
            // The column a converted hair texture is on average.
            let mean = (HAIR_TEXTURE_MEAN * WIDTH as f32) as usize;
            let shade = (mean as f32 + 0.5) / WIDTH as f32 / HAIR_TEXTURE_MEAN * GAMEBRYO_HAIR_TINT_GAIN;
            assert_eq!(at(mean)[..3], color.map(|c| (f32::from(c) * shade).round() as u8));
            assert!(at(0)[0] < at(WIDTH - 1)[0]);
        }
    }

    #[test]
    fn a_hair_texture_tints_the_hair_color() {
        // Half the bun's brightness and brown, beside a see-through texel that does not count.
        let mean = GAMEBRYO_HAIR_MEAN * 255.0;
        let texel = [mean * 0.6, mean * 0.5, mean * 0.4].map(|value| value.round() as u8);
        let rgba = [texel[0], texel[1], texel[2], 255, 255, 255, 255, 40];
        let tint = texture_tint(&rgba).unwrap();
        assert!(tint.iter().zip([0.6, 0.5, 0.4]).all(|(tint, wanted)| (tint - wanted).abs() < 0.01), "{tint:?}");
        assert_eq!(texture_tint(&[9, 9, 9, 0]), None);
    }

    #[test]
    fn hair_and_brows_of_one_color_show_it_on_their_own_textures() {
        let interner = StringInterner::default();
        let game = tempfile::tempdir().unwrap();
        // A brown hair texture as bright as Gamebryo's gain expects, and one half as bright.
        let mean = GAMEBRYO_HAIR_MEAN * 255.0;
        let part = |local, share: f32| {
            let name = format!("characters\\hair\\{local}.dds");
            let texel = [1.0, 0.8, 0.6].map(|tint| (mean * share * tint).round() as u8);
            let pixels = [texel[0], texel[1], texel[2], 255].repeat(16);
            let file = game.path().join("Textures").join(name.replace('\\', "/"));
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(&file, directxtex_native::encode_dds_from_rgba8_chain(&[(4, 4, pixels)], "R8G8B8A8_UNORM", false, None).unwrap()).unwrap();
            let mut part = Record::new(SigCode(*b"HAIR"), FormKey { plugin: interner.intern("FalloutNV.esm"), local });
            set_field(&mut part, *b"ICON", FieldValue::String(interner.intern(&name)));
            part
        };
        let (bright, dark, mut untextured) = (part(1, 1.0), part(2, 0.5), part(3, 1.0));
        set_field(&mut untextured, *b"ICON", FieldValue::String(interner.intern("nowhere.dds")));
        let (inputs, mut tints) = (SharedFaceInputs::new(false), HashMap::new());
        let mut shown = |part| shown_color([200, 100, 50], (part, false), &mut tints, &[game.path()], &inputs, &interner);
        for (part, wanted) in [(&bright, [200, 80, 30]), (&dark, [100, 40, 15]), (&untextured, [200, 100, 50])] {
            let color = shown(part);
            assert!(color.iter().zip(wanted).all(|(shown, wanted)| shown.abs_diff(wanted) <= 1), "{color:?}, wanted {wanted:?}");
        }
        assert_ne!(name_suffix(Some(shown(&bright))), name_suffix(Some(shown(&dark))));
        assert_eq!((name_suffix(Some([1, 2, 255])).as_str(), name_suffix(None).as_str()), ("|0102ff", ""));
    }

    #[test]
    fn color_records_name_their_palette_row() {
        let interner = StringInterner::default();
        let form = |local, plugin: &str| FormKey { plugin: interner.intern(plugin), local };
        let out = tempfile::tempdir().unwrap();
        let colors: BTreeMap<_, _> = [([75, 50, 25], form(0x900, "Test.esm")), ([200, 190, 180], form(0x901, "Test.esm"))].into();
        let records = write_palette(&colors, "Test.esm", out.path(), &interner, &SharedFaceInputs::new(false)).unwrap();
        let palette = directxtex_native::read_dds_rgba_image(&out.path().join("Textures").join(palette_file("Test.esm"))).unwrap();
        assert_eq!((palette.width as usize, palette.height as usize), (WIDTH, ROWS));
        assert_eq!(records.len(), 2);
        let indices = color_indices(&colors);
        for (record, key) in records.iter().zip(colors.values()) {
            assert_eq!(record.form_key, *key);
            assert_eq!(record.fields.iter().map(|field| field.sig.as_str().to_string()).collect::<Vec<_>>(), ["EDID", "CNAM", "FNAM"]);
            let FieldValue::Uint(bits) = record.fields[1].value else { panic!("{:?}", record.fields[1].value) };
            assert!((0.3..1.0).contains(&f32::from_bits(bits as u32)));
            assert_eq!(indices[key], f32::from_bits(bits as u32), "the FaceGeom names the record's row");
        }
    }

    #[test]
    fn fo4_hair_is_copied_once_with_its_extra_parts() {
        let interner = StringInterner::default();
        let form = |local| FormKey { plugin: interner.intern("Fallout4.esm"), local };
        let read = |local: u32| {
            let mut part = Record::new(SigCode(*b"HDPT"), form(local));
            part.eid = Some(interner.intern(&format!("Hair{local:X}")));
            set_field(&mut part, *b"MODL", FieldValue::String(interner.intern("Hair\\None.nif")));
            if local == 0x10 {
                set_field(&mut part, *b"HNAM", FieldValue::FormKey(form(0x11)));
            }
            (local < 0x20).then_some(part)
        };
        let copy = |local| FormKey { plugin: interner.intern("Test.esm"), local };
        let copies: Fo4Hair = [((0x10, 0), (read(0x10).unwrap(), copy(0x900))), ((0x11, 0), (read(0x11).unwrap(), copy(0x901))), ((0x11, 1), (read(0x11).unwrap(), copy(0x902)))].into();
        assert_eq!(extra_parts(&copies[&(0x10, 0)].0), [0x11]);
        let nowhere = tempfile::tempdir().unwrap();
        let records = write_fo4_hair(&copies, &|_| None, "Test.esm", nowhere.path(), nowhere.path(), &interner);
        assert_eq!(extra_parts(&records[0]), [0x901]);
        let FieldValue::FormKey(extra) = records[0].fields.iter().find(|field| field.sig.as_str() == "HNAM").unwrap().value else { panic!() };
        assert_eq!(extra, copy(0x901));
        assert_eq!(field_strings(&records[0], "MODL", &interner).next(), Some("Hair\\None.nif"), "FO4's model when it cannot be read");
    }
}
