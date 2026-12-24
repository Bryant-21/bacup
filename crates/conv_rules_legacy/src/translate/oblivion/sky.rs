use conv_core::plugin::Sub;
use conv_translate::default::Kind;
use conv_translate::driver::mapper::{Mapper, MapperState};
use conv_translate::driver::Cand;
use conv_translate::maps::layouts;
use conv_translate::rec::TRec;
use conv_translate::site::FormKey;
use conv_translate::world::{Outcome, Warning, World};

use super::super::fields::{edit, Entry};
use super::super::seed::Generated;
use super::embedded_reference;
use super::progression::EDITOR_ID_PREFIX;

const FO4_RAIN: u32 = 0x1C_CE1F;
/// `CommonwealthClear`'s image spaces, FO4 period order (sunrise, day, sunset, night, early/late sunrise, early/late sunset).
pub const FO4_CLEAR_IMAGE_SPACES: [u32; 8] = [0x19_55D1, 0x21_6A9C, 0x19_55CF, 0x19_55D0, 0x1C_8576, 0x19_55D3, 0x19_55D4, 0x19_55D5];
pub(crate) const RAINY: u8 = 0x04;
const SNOW: u8 = 0x08;
/// FO4 `Rain Occlusion` and `HUD Rain Effects`, as `CommonwealthRain` sets them.
pub(crate) const FO4_RAIN_FLAGS: u8 = 0xC0;
/// Region sound chance is a fixed-point u32: 10,000,000 (TES4's most common value, on looping ambiences) is always.
const SOUND_CHANCE_ONE: f32 = 10_000_000.0;
const NAM0_ROW: usize = 16;
const SNOW_REGISTRY: &str = "oblivion/snow-precipitation";
/// Skyrim `SnowParticlesMed`'s settings in [`layouts::fo4_precipitation`] order: Oblivion's `Sky\Snow.NIF`
/// is not available to read (the Remastered data has no classic NIFs), and Skyrim's snow is its successor.
const SNOW_SETTINGS: [[u8; 4]; 12] = [
    100f32.to_le_bytes(), 100f32.to_le_bytes(), 1f32.to_le_bytes(), 1f32.to_le_bytes(), 50f32.to_le_bytes(), 185f32.to_le_bytes(),
    360f32.to_le_bytes(), 4u32.to_le_bytes(), 4u32.to_le_bytes(), 1u32.to_le_bytes(), 740u32.to_le_bytes(), 3f32.to_le_bytes(),
];

/// A WTHR whose snow falls: the Snow class with a precipitation mesh (`MODL`). Snow-class weathers
/// without one (SETestAsh, SEWaitingRoomWeather) show no particles in Oblivion either.
fn snow_falls(data: Option<&[u8]>, has_model: bool) -> bool {
    has_model && data.and_then(|d| d.get(11)).is_some_and(|class| class & SNOW != 0 && class & RAINY == 0)
}

pub fn seed_snow(world: &mut World, state: &mut MapperState) -> Vec<Generated> {
    let falls = world.source.form_ids(b"WTHR").iter().filter_map(|&raw| world.source.read(raw)).any(|r| snow_falls(r.first(b"DATA"), r.first(b"MODL").is_some()));
    if !falls {
        return Vec::new();
    }
    state.reserved.extend(world.source.all_form_ids().map(|raw| raw & 0x00ff_ffff));
    let mut mapper = Mapper { state, map: &mut world.mapper };
    let key = super::keyed(&mut world.names, &mut mapper, "SPGD.singleton", "snow").expect("converter id for the snow particles");
    world.registries.insert(SNOW_REGISTRY, vec![key]);
    let (data, material) = layouts::fo4_precipitation(SNOW_SETTINGS);
    let edid = format!("{EDITOR_ID_PREFIX}SnowParticles\0").into_bytes();
    let subs = vec![Sub { sig: *b"EDID", data: edid }, Sub { sig: *b"DATA", data }, Sub { sig: *b"MNAM", data: material }];
    let trec = TRec { sig: *b"SPGD", key, flags: 0, version_control: 0, form_version: 131, version2: 0, subs, sites: Vec::new(), warnings: Vec::new() };
    vec![Generated { trec, kinds: vec![Kind::Str, Kind::Bytes, Kind::Str] }]
}

pub fn lower(world: &World, c: &mut Cand) -> Outcome {
    let sig = c.rec.sig;
    let result = match &sig {
        b"REGN" => edit(c, |e| region(world, e)).map(|()| Vec::new()),
        b"CLMT" => edit(c, |e| {
            e.retain(|x| !x.is(b"MODB"));
            e.iter_mut().filter(|x| x.is(b"WLST")).try_for_each(|x| widen_weather_rows(world, x))
        }).map(|()| Vec::new()),
        b"WTHR" => weather(world, c),
        b"WATR" => {
            for at in 0..c.rec.subs.len() {
                if c.rec.subs[at].sig == *b"DATA" && !c.kinds[at].is_bytes() {
                    return Outcome::fail(format!("oblivion WATR {:06X}: DATA is not raw", c.source.local));
                }
            }
            layouts::normalize_tes4_watr(c);
            Ok(Vec::new())
        }
        _ => return Outcome::KEEP,
    };
    match result {
        Ok(warnings) if sig == *b"WTHR" => Outcome { warnings, ..Outcome::KEEP },
        Ok(_) => Outcome::KEEP,
        Err(error) => Outcome::fail(format!("oblivion {} {:06X}: {error}", String::from_utf8_lossy(&sig), c.source.local)),
    }
}

fn widen_weather_rows(world: &World, entry: &mut Entry) -> Result<(), String> {
    if !entry.data.len().is_multiple_of(8) {
        return Err(format!("{} rows are not 8 bytes", String::from_utf8_lossy(&entry.sig)));
    }
    entry.data = entry.data.chunks_exact(8).flat_map(|row| [row, &[0; 4]].concat()).collect();
    entry.sites.clear();
    for row in 0..entry.data.len() / 12 {
        embedded_reference(world, entry, row * 12);
    }
    Ok(())
}

fn region(world: &World, entries: &mut Vec<Entry>) -> Result<(), String> {
    // ICON is TES4's record-level map icon; RDMD a music-type enum where FO4 names a MUSC (RDMO).
    entries.retain(|e| !e.is(b"ICON") && !e.is(b"RDMD"));
    for entry in entries.iter_mut() {
        if entry.is(b"RDWT") {
            widen_weather_rows(world, entry)?;
        } else if entry.is(b"RDSD") {
            region_sounds(world, entry)?;
        }
    }
    Ok(())
}

/// `RDSD` rows (sound, flags, fixed-point chance), the same from TES4 to FNV, as FO4 `RDSA` (chance 0 to 1). Rows of a
/// sound the source does not have go.
fn region_sounds(world: &World, entry: &mut Entry) -> Result<(), String> {
    if !entry.data.len().is_multiple_of(12) {
        return Err("RDSD rows are not 12 bytes".into());
    }
    let u32_at = |row: &[u8], at: usize| u32::from_le_bytes(row[at..at + 4].try_into().unwrap());
    let rows = entry.data.chunks_exact(12).filter(|row| world.source.read(u32_at(row, 0)).is_some_and(|rec| rec.sig == *b"SOUN"));
    entry.data = rows
        .flat_map(|row| {
            let chance = u32_at(row, 8) as f32 / SOUND_CHANCE_ONE;
            [&row[..4], &(u32_at(row, 4) & 0x0F).to_le_bytes(), &chance.clamp(0.0, 1.0).to_le_bytes()].concat()
        })
        .collect();
    entry.sig = *b"RDSA";
    entry.sites.clear();
    for row in 0..entry.data.len() / 12 {
        embedded_reference(world, entry, row * 12);
    }
    Ok(())
}

pub fn lower_legacy_region_sounds(world: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"REGN" {
        return Outcome::KEEP;
    }
    match edit(c, |entries| entries.iter_mut().filter(|e| e.is(b"RDSD")).try_for_each(|e| region_sounds(world, e))) {
        Ok(()) => Outcome::KEEP,
        Err(error) => Outcome::KEEP.warn(Warning::new("legacy_region_sounds", error)),
    }
}

/// TES4 `WTHR` as the FO3 layout [`layouts::normalize_legacy_wthr`] rebuilds: cloud colours out of `NAM0`
/// into per-layer `PNAM`, the two cloud speeds into `ONAM`, the 16-byte fog into FO3's 24, then FO4
/// precipitation and image spaces.
fn weather(world: &World, c: &mut Cand) -> Result<Vec<Warning>, String> {
    let fo4 = |local| FormKey { plugin: world.names.get("Fallout4.esm").expect("Fallout4.esm is interned"), local };
    let warnings = edit(c, |entries| -> Result<Vec<Warning>, String> {
        let mut warnings = Vec::new();
        let one = |entries: &mut Vec<Entry>, sig: &[u8; 4], len: usize| -> Result<usize, String> {
            match entries.iter().position(|e| e.is(sig)) {
                Some(at) if entries[at].data.len() == len && entries[at].kind.is_bytes() => Ok(at),
                _ => Err(format!("requires a raw {len}-byte {}", String::from_utf8_lossy(sig))),
            }
        };
        let data = one(entries, b"DATA", 15)?;
        let nam0 = one(entries, b"NAM0", 160)?;
        let fnam = one(entries, b"FNAM", 16)?;
        let snow = snow_falls(Some(&entries[data].data), entries.iter().any(|e| e.is(b"MODL")));
        let d = &mut entries[data].data;
        let (lower, upper, class) = (d[1], d[2], d[11] & 0x0F);
        d[1] = 0;
        d[2] = 0;
        d[11] = class | if class & RAINY != 0 { FO4_RAIN_FLAGS } else { 0 };
        // TES4 NAM0 rows: sky upper, fog, clouds lower, ambient, sunlight, sun, stars, sky lower, horizon, clouds upper.
        let colours = entries[nam0].data.clone();
        let row = |i: usize| &colours[i * NAM0_ROW..(i + 1) * NAM0_ROW];
        // FO3's layers 0 and 1 are DNAM and CNAM: TES4's upper and lower clouds.
        let clouds = [row(9), row(2), &[0; NAM0_ROW], &[0; NAM0_ROW]].concat();
        // FO4's tenth row is effect lighting, not a cloud colour.
        entries[nam0].data[9 * NAM0_ROW..10 * NAM0_ROW].copy_from_slice(&colours[4 * NAM0_ROW..5 * NAM0_ROW]);
        entries[fnam].data.extend([1f32.to_le_bytes(), 1f32.to_le_bytes()].concat());
        // HNAM is TES4's HDR; MODL the precipitation mesh, where FO4's WTHR MODL is the aurora.
        entries.retain(|e| !matches!(&e.sig, b"HNAM" | b"MODL" | b"MODB" | b"PNAM" | b"ONAM" | b"IMSP"));
        for entry in entries.iter_mut().filter(|e| e.is(b"SNAM")) {
            super::size(entry, 8)?;
            embedded_reference(world, entry, 0);
        }
        entries.push(Entry::bytes(b"PNAM", &clouds));
        entries.push(Entry::bytes(b"ONAM", &[upper, lower, 0, 0]));
        if class & RAINY != 0 {
            entries.push(Entry::fk(b"MNAM", fo4(FO4_RAIN)));
        } else if snow {
            match world.registries.try_get::<FormKey>(SNOW_REGISTRY).and_then(|keys| keys.first()) {
                Some(key) => entries.push(Entry::fk(b"MNAM", *key)),
                None => warnings.push(Warning::new("oblivion_weather_snow", "the snow precipitation was not seeded; the weather keeps its sky, fog and sounds")),
            }
        }
        let images: Vec<(u32, FormKey)> = FO4_CLEAR_IMAGE_SPACES.iter().enumerate().map(|(i, local)| (i as u32 * 4, fo4(*local))).collect();
        let imsp = FO4_CLEAR_IMAGE_SPACES.iter().flat_map(|local| local.to_le_bytes()).collect();
        entries.push(Entry::fitted(b"IMSP", imsp, &images));
        Ok(warnings)
    })?;
    layouts::normalize_legacy_wthr(c);
    Ok(warnings)
}
