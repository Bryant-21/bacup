//! FO4 names a land texture's grasses on the texture; Starfield in a ground cover (`GCVR`) the texture and the world's
//! biome (`BIOM`) name.

use conv_core::converter_ids::{form, ConverterKey};
use conv_core::error::ConversionError;
use conv_core::plugin::Rec;
use conv_rules_fo76::translate::fields::{edit, put, Entry};
use conv_translate::driver::mapper::{Mapper, MapperState};
use conv_translate::driver::Cand;
use conv_translate::emit::Emitter;
use conv_translate::rec::TRec;
use conv_translate::site::{FormKey, SiteKind};
use conv_translate::world::{Outcome, World};
use rayon::prelude::*;
use rustc_hash::FxHashMap;

use super::creature::template;
use super::relayout::{f32_at, fitted, u32_at, FO4_TO_SF_SPATIAL, SF_FORM_VERSION};

const GROUND_COVERS: &str = "fo4_starfield/ground-covers";
const BIOMES: &str = "fo4_starfield/biomes";

/// Source land texture → its ground cover.
type GroundCovers = FxHashMap<FormKey, FormKey>;

struct Biome {
    key: FormKey,
    name: String,
    /// The world's grassy land textures, most ground first.
    textures: Vec<FormKey>,
}

/// `DesertSandyNoLifeEarth`, the biome of eleven vanilla hand-made worlds.
const BIOME_TEMPLATE: u32 = 0x0F_1169;
/// The subrecords every vanilla biome has; the rest seeds its flora, creatures, markers and music.
const BIOME_FIELDS: [&[u8; 4]; 14] =
    [b"MNAM", b"WNAM", b"YNAM", b"UNAM", b"NNAM", b"CNAM", b"BMC1", b"BMC2", b"BMC3", b"TNAM", b"BTPS", b"BDFS", b"NAM2", b"NAM3"];
const BIOME_FORMS: [&[u8; 4]; 4] = [b"NNAM", b"NAM2", b"NAM3", b"NAM4"];
/// One land texture per terrain mask in every vanilla biome.
const BIOME_ROWS: usize = 7;
/// Most common `GCVR.YNAM`: how strongly the texture must be painted before its grass grows.
const PAINTED_THRESHOLD: f32 = 0.44;
/// Ground cover `DNAM` that leaves the grass its own density.
const OWN_DENSITY: i16 = -1;

const FO4_GRAS_DATA_LEN: usize = 32;
/// FO4's median Density is 6, Starfield's 60; both run up to just under 100.
const DENSITY_SCALE: u8 = 10;
const MAX_DENSITY: u8 = 98;
/// The vanilla medians of what FO4 has no field for: Contrast, Cluster Scale, Coverage, Dirtiness.
const SF_CONTRAST: f32 = 70.0;
const SF_CLUSTER_SCALE: f32 = 0.72;
const SF_COVERAGE: f32 = 31.0;
const SF_DIRTINESS: u8 = 127;
/// Vertex Lighting, Uniform Scaling, Fit to Slope.
const FO4_FLAG_MASK: u8 = 0x07;
const APPLY_BETWEEN: u8 = 0x08;

/// Starfield's (above, below, between) water clamps in metres, `f32::MAX` for off.
fn water_clamps(units: u16, kind: u32) -> (f32, f32, bool) {
    let metres = f32::from(units) * FO4_TO_SF_SPATIAL;
    match kind {
        0 => (metres, f32::MAX, false),
        1 | 6 => (metres, f32::MAX, true),
        2 => (f32::MAX, metres, false),
        3 | 7 => (f32::MAX, metres, true),
        4 => (metres, metres, false),
        5 => (metres, metres, true),
        _ => (f32::MAX, f32::MAX, false),
    }
}

fn starfield_grass_data(d: &[u8]) -> Vec<u8> {
    let (above, below, between) = water_clamps(u16::from_le_bytes([d[4], d[5]]), u32_at(d, 8));
    let flags = d[28] & FO4_FLAG_MASK | if between { APPLY_BETWEEN } else { 0 };
    let floats = [SF_CONTRAST, SF_CLUSTER_SCALE, f32_at(d, 16), f32_at(d, 20), f32_at(d, 24), above, below];
    let mut out: Vec<u8> = floats.iter().flat_map(|v| v.to_le_bytes()).collect();
    out.extend([d[0].saturating_mul(DENSITY_SCALE).min(MAX_DENSITY), d[1], d[2], flags]);
    out.extend(SF_COVERAGE.to_le_bytes());
    out.extend([SF_DIRTINESS; 2]);
    out
}

/// `pre`: `GRAS.DATA` (32 bytes) → `DNAM` (38 bytes).
pub fn grass_data(_: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig == *b"GRAS" {
        edit(c, |entries| {
            for e in entries.iter_mut().filter(|e| e.is(b"DATA") && e.data.len() == FO4_GRAS_DATA_LEN) {
                *e = fitted(b"DNAM", starfield_grass_data(&e.data));
            }
        });
    }
    Outcome::KEEP
}

fn forms<'a>(world: &'a World, rec: &'a Rec, sig: &'a [u8; 4]) -> impl Iterator<Item = FormKey> + 'a {
    rec.subs.iter().filter(move |s| s.sig == *sig && s.data.len() >= 4).filter_map(|s| world.source_key(u32_at(&s.data, 0)))
}

/// How much of a `LAND` each texture (raw id) covers, in vertices.
fn painted(land: &Rec) -> Vec<(u32, f64)> {
    const QUADRANT_VERTICES: f64 = 289.0;
    let mut out = Vec::new();
    let mut layer = None;
    for s in &land.subs {
        match &s.sig {
            b"BTXT" if s.data.len() >= 4 => out.push((u32_at(&s.data, 0), QUADRANT_VERTICES)),
            b"ATXT" => layer = (s.data.len() >= 4).then(|| u32_at(&s.data, 0)),
            b"VTXT" => {
                if let Some(texture) = layer.take() {
                    out.push((texture, s.data.chunks_exact(8).map(|row| f64::from(f32_at(row, 4))).sum()));
                }
            }
            _ => {}
        }
    }
    out
}

/// Every world's textures with a ground cover, most ground first.
fn grassy_worlds(world: &World, covers: &GroundCovers) -> Vec<(u32, Vec<FormKey>)> {
    const WORLD_CHILDREN: i32 = 1;
    let lands: Vec<(u32, Vec<(u32, f64)>)> = world
        .source
        .form_ids(b"LAND")
        .par_iter()
        .filter_map(|raw| {
            let of = world.source.group_path(*raw).iter().find(|g| g.kind == WORLD_CHILDREN)?.label;
            Some((u32::from_le_bytes(of), painted(&world.source.read(*raw)?)))
        })
        .collect();
    let mut ground: FxHashMap<u32, FxHashMap<FormKey, f64>> = FxHashMap::default();
    for (of, textures) in lands {
        for (raw, area) in textures {
            if let Some(texture) = world.source_key(raw).filter(|t| covers.contains_key(t)) {
                *ground.entry(of).or_default().entry(texture).or_default() += area;
            }
        }
    }
    let ranked = |of: &u32| {
        let mut rows: Vec<(FormKey, f64)> = ground.get(of)?.iter().map(|(t, area)| (*t, *area)).collect();
        rows.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        Some((*of, rows.into_iter().map(|(t, _)| t).collect()))
    };
    world.source.form_ids(b"WRLD").iter().filter_map(ranked).collect()
}

pub fn seed(world: &mut World, state: &mut MapperState) -> Result<(usize, usize), ConversionError> {
    let textures: Vec<FormKey> = world
        .source
        .form_ids(b"LTEX")
        .iter()
        .filter(|raw| world.source.read(**raw).is_some_and(|rec| forms(world, &rec, b"GNAM").next().is_some()))
        .filter_map(|raw| world.source_key(*raw))
        .collect();
    if textures.is_empty() {
        return Ok((0, 0));
    }
    // Generated ids must not take a source id the run preserves.
    state.reserved.extend(world.source.all_form_ids().map(|raw| raw & 0x00FF_FFFF));
    let scratch = FormKey { plugin: world.names.intern("__b21_scratch__"), local: 0 };
    let mut allocate = |world: &mut World, kind: &str, key: FormKey| {
        let id = ConverterKey::new(kind, form(world.names.name(key.plugin), key.local));
        let mut mapper = Mapper { state, map: &mut world.mapper };
        let made = mapper.allocate_keyed(scratch, &id);
        mapper.map.remove(&scratch);
        made
    };
    let mut covers = GroundCovers::default();
    for texture in textures {
        covers.insert(texture, allocate(world, "GCVR.land_texture", texture)?);
    }
    let mut biomes: FxHashMap<FormKey, Biome> = FxHashMap::default();
    for (raw, textures) in grassy_worlds(world, &covers) {
        let Some(of) = world.source_key(raw) else { continue };
        let name = world.source.read(raw).and_then(|r| editor_id(&r)).unwrap_or_else(|| format!("{:06X}", of.local));
        biomes.insert(of, Biome { key: allocate(world, "BIOM.world", of)?, name, textures });
    }
    let counts = (covers.len(), biomes.len());
    world.registries.insert(GROUND_COVERS, vec![covers]);
    world.registries.insert(BIOMES, vec![biomes]);
    Ok(counts)
}

fn editor_id(rec: &Rec) -> Option<String> {
    let id = rec.first(b"EDID")?.split(|b| *b == 0).next()?;
    (!id.is_empty()).then(|| String::from_utf8_lossy(id).into_owned())
}

/// `post`: the world's biome, or its parent's for a child world without land of its own.
pub fn world_biome(world: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"WRLD" {
        return Outcome::KEEP;
    }
    let Some(biomes) = world.registries.try_get::<FxHashMap<FormKey, Biome>>(BIOMES).and_then(|b| b.first()) else { return Outcome::KEEP };
    let parent = || forms(world, &world.source.read(super::location::source_raw(world, c.source)?)?, b"WNAM").next();
    if let Some(key) = biomes.get(&c.source).or_else(|| biomes.get(&parent()?)).map(|b| b.key) {
        edit(c, |entries| entries.push(Entry::fk(b"BNAM", key)));
    }
    Outcome::KEEP
}

fn biome_row(mask: u32, texture: FormKey, cover: FormKey) -> Entry {
    let mut row = Entry::bytes(b"LNAM", &[mask.to_le_bytes(), [0; 4], [0; 4]].concat());
    row.sites = vec![(4, SiteKind::FormRef(texture)), (8, SiteKind::FormRef(cover))];
    row
}

pub fn emit(world: &World, out: &mut conv_core::world::World, emitter: &mut Emitter) -> Result<(), ConversionError> {
    let Some(covers) = world.registries.try_get::<GroundCovers>(GROUND_COVERS).and_then(|f| f.first()) else { return Ok(()) };
    let mut write = |sig: &[u8; 4], key: FormKey, entries: Vec<Entry>| {
        let head = TRec { sig: *sig, key, flags: 0, version_control: 0, form_version: SF_FORM_VERSION, version2: 0, subs: Vec::new(), sites: Vec::new(), warnings: Vec::new() };
        let mut c = Cand::new(key, head, Vec::new());
        put(&mut c, entries);
        out.try_add(emitter.bind(&world.names, &c.rec, c.rec.subs.clone(), &c.rec.sites))
    };
    for raw in world.source.form_ids(b"LTEX") {
        let (Some(texture), Some(rec)) = (world.source_key(*raw), world.source.read(*raw)) else { continue };
        let (Some(key), Some(target)) = (covers.get(&texture), world.mapper.get(&texture)) else { continue };
        let name = editor_id(&rec).unwrap_or_else(|| format!("{:06X}", texture.local));
        let mut entries = vec![Entry::str(b"EDID", &format!("GC_{name}"))];
        for grass in forms(world, &rec, b"GNAM").filter_map(|g| world.mapper.get(&g)) {
            entries.extend([Entry::fk(b"GNAM", *grass), Entry::bytes(b"DNAM", &OWN_DENSITY.to_le_bytes())]);
        }
        entries.extend([Entry::fk(b"LNAM", *target), Entry::bytes(b"YNAM", &PAINTED_THRESHOLD.to_le_bytes())]);
        write(b"GCVR", *key, entries)?;
    }
    let Some(biomes) = world.registries.try_get::<FxHashMap<FormKey, Biome>>(BIOMES).and_then(|b| b.first()) else { return Ok(()) };
    let (Some(plugin), Some(vanilla)) = (world.names.get("Starfield.esm"), template(world, BIOME_TEMPLATE)) else {
        return Err(ConversionError::Missing(format!("Starfield.esm {BIOME_TEMPLATE:06X} is not master 0")));
    };
    let mut biomes: Vec<&Biome> = biomes.values().collect();
    biomes.sort_by_key(|b| b.key);
    for biome in biomes {
        let mut rows = biome.textures.iter().filter_map(|t| Some((*world.mapper.get(t)?, *covers.get(t)?))).take(BIOME_ROWS).zip(0..).map(|((texture, cover), mask)| biome_row(mask, texture, cover));
        let mut entries = vec![Entry::str(b"EDID", &format!("{}_FO4Biome", biome.name))];
        for s in &vanilla.subs {
            if s.sig == *b"BTPS" {
                entries.extend(&mut rows);
            }
            if BIOME_FORMS.contains(&&s.sig) {
                entries.push(Entry::fk(&s.sig, FormKey { plugin, local: u32_at(&s.data, 0) & 0x00FF_FFFF }));
            } else if BIOME_FIELDS.contains(&&s.sig) {
                entries.push(Entry::bytes(&s.sig, &s.data));
            }
        }
        write(b"BIOM", biome.key, entries)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grass_keeps_its_slope_water_rule_and_flags() {
        let mut fo4 = vec![6, 0, 40, 0];
        fo4.extend(140u16.to_le_bytes());
        fo4.extend([0, 0]);
        fo4.extend(7u32.to_le_bytes());
        fo4.extend([32.0f32, 0.3, 0.15, 75.0].iter().flat_map(|v| v.to_le_bytes()));
        fo4.extend([5, 0xCD, 0x90, 0x3D]);
        let sf = starfield_grass_data(&fo4);
        assert_eq!(sf.len(), 38);
        assert_eq!([f32_at(&sf, 8), f32_at(&sf, 12), f32_at(&sf, 16)], [0.3, 0.15, 75.0]);
        assert_eq!(f32_at(&sf, 20), f32::MAX);
        assert!((f32_at(&sf, 24) - 2.0).abs() < 0.01, "140 units is 2 m");
        assert_eq!(sf[28..32], [60, 0, 40, 5 | APPLY_BETWEEN]);
    }

    #[test]
    fn a_layer_weighs_its_opacity_against_its_base() {
        let sub = |sig: &[u8; 4], data: Vec<u8>| conv_core::plugin::Sub { sig: *sig, data };
        let row = |opacity: f32| [&[0; 4][..], &opacity.to_le_bytes()].concat();
        let land = Rec {
            sig: *b"LAND", form_id: 1, flags: 0, version_control: 0, form_version: 131, version2: 0,
            subs: vec![sub(b"BTXT", vec![7, 0, 0, 0, 0, 0, 0, 0]), sub(b"ATXT", vec![9, 0, 0, 0, 0, 0, 0, 0]), sub(b"VTXT", [row(0.5), row(1.0)].concat())],
        };
        assert_eq!(painted(&land), vec![(7, 289.0), (9, 1.5)]);
    }
}
