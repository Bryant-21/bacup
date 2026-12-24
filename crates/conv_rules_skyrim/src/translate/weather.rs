//! Skyrim `WTHR` → FO4's eight-period layout (pre hook), and the VOLI → GDRY donor table the mapper seeding uses.
//! Only the raw branches are handled: the decoder never builds `Struct`/`List` values for these subrecords (every
//! WTHR struct codec stays raw bytes).

use conv_rules_fo76::translate::fields::{edit, Entry};
use conv_translate::default::Kind;
use conv_translate::driver::Cand;
use conv_translate::maps::layouts::{blend_colour_periods, ensure_single_weather_multiplier, fo4_fog_distance, neutral_fog_colour_scales, BLENDED_PERIODS};
use conv_translate::world::World;

const PERIODS: [usize; 8] = [0, 1, 2, 3, 3, 0, 1, 2];
const GDRY_NONE: u32 = 0x001B_40E8;
const NAM0_SIZE: usize = 608;
const CLOUD_ROWS: usize = 32;
const FO4_INTERIOR_LIGHTING_SIZE: usize = 136;
/// Fresnel power, fog max, height range, high fog density, the four fog colour scales and the far height range.
const FO4_INTERIOR_LIGHTING_DEFAULTS: [(usize, f32); 9] =
    [(68, 1.0), (76, 1.0), (96, 10_000.0), (108, 1.0), (112, 1.0), (116, 1.0), (120, 1.0), (124, 1.0), (132, 10_000.0)];
/// The wind turbulence FO4 gives a weather whose `DATA` stops short of it.
const DEFAULT_WIND_TURBULENCE: u8 = 51;
const RAINY: u8 = 0x04;
/// FO4 `Rain Occlusion` and `HUD Rain Effects`, as `CommonwealthRain` sets them; Skyrim has neither bit.
const FO4_RAIN_FLAGS: u8 = 0xC0;
/// A DALC row is seven RGBA colours, then the fresnel power.
const DALC_COLOURS: usize = 28;

fn raw(e: &Entry) -> Option<&[u8]> {
    e.kind.is_bytes().then_some(e.data.as_slice())
}

fn set_raw(e: &mut Entry, data: Vec<u8>) {
    *e = Entry::bytes(&e.sig, &data);
}

fn expand_periods(source: &[u8], width: usize) -> Option<Vec<u8>> {
    if width == 0 || source.len() != width * 4 {
        return None;
    }
    let mut target = vec![0u8; width * 8];
    for (t, s) in PERIODS.iter().enumerate() {
        target[t * width..(t + 1) * width].copy_from_slice(&source[s * width..(s + 1) * width]);
    }
    Some(target)
}

fn expand_period_rows(e: &mut Entry, width: usize, already_target: bool, colours: bool) -> Option<usize> {
    let bytes = raw(e)?;
    let (source_row, target_row) = (width * 4, width * 8);
    if already_target {
        return (!bytes.is_empty() && bytes.len() % target_row == 0).then(|| bytes.len() / target_row);
    }
    if bytes.is_empty() || bytes.len() % source_row != 0 {
        return None;
    }
    let rows = bytes.len() / source_row;
    let mut target = Vec::with_capacity(rows * target_row);
    for row in bytes.chunks_exact(source_row) {
        target.extend(if colours { blend_colour_periods(row, 4)? } else { expand_periods(row, width)? });
    }
    set_raw(e, target);
    Some(rows)
}

fn resize_rows(e: &mut Entry, width: usize, rows: usize) -> bool {
    let Some(bytes) = raw(e) else { return false };
    if width == 0 || bytes.len() % width != 0 {
        return false;
    }
    let mut target = bytes[..bytes.len().min(width * rows)].to_vec();
    target.resize(width * rows, 0);
    set_raw(e, target);
    true
}

fn rebuild_nam0(e: &mut Entry) {
    let Some(source) = raw(e) else {
        set_raw(e, vec![0; NAM0_SIZE]);
        return;
    };
    if source.len() == NAM0_SIZE {
        return;
    }
    // Skyrim's form-version gates produce 13-, 14- or 17-row NAM0 blocks (208/224/272 bytes).
    if source.is_empty() || source.len() % 16 != 0 || source.len() > 272 {
        set_raw(e, vec![0; NAM0_SIZE]);
        return;
    }
    let mut target = vec![0u8; NAM0_SIZE];
    for (s, t) in source.chunks_exact(16).zip(target.chunks_exact_mut(32)) {
        t.copy_from_slice(&blend_colour_periods(s, 4).expect("four source weather colours"));
    }
    // Full-sized output must supply TESWeather::Load's legacy high-fog defaults.
    target.copy_within(32..64, 17 * 32);
    target.copy_within(12 * 32..13 * 32, 18 * 32);
    set_raw(e, target);
}

fn fixed_or_default(e: &mut Entry, len: usize) {
    if raw(e).is_some_and(|d| d.len() != len) {
        set_raw(e, vec![0; len]);
    }
}

fn byte_array_or_default(e: &mut Entry, len: usize) {
    if raw(e).is_some_and(|d| d.len() != len) || e.kind == Kind::None {
        set_raw(e, vec![0; len]);
    }
}

pub fn none_wgdr_bytes() -> Vec<u8> {
    GDRY_NONE.to_le_bytes().repeat(8)
}

fn rank(sig: &[u8; 4]) -> usize {
    match sig {
        b"EDID" => 0,
        s if s[2] == b'T' && s[3] == b'X' => 10,
        b"LNAM" => 100,
        b"MNAM" => 101,
        b"NNAM" => 102,
        b"RNAM" => 103,
        b"QNAM" => 104,
        b"PNAM" => 105,
        b"JNAM" => 106,
        b"NAM0" => 107,
        b"NAM4" => 108,
        b"FNAM" => 109,
        b"DATA" => 110,
        b"NAM1" => 111,
        b"SNAM" => 112,
        b"TNAM" => 113,
        b"IMSP" => 114,
        b"WGDR" => 115,
        b"DALC" => 116,
        b"MODL" => 117,
        b"MODT" => 118,
        b"MODC" => 119,
        b"MODS" => 120,
        b"MODF" => 121,
        b"GNAM" => 122,
        b"UNAM" => 123,
        b"VNAM" => 124,
        b"WNAM" => 125,
        _ => 200,
    }
}

fn ensure_single_required(es: &mut Vec<Entry>, sig: &[u8; 4], len: usize) {
    let mut seen = false;
    es.retain(|e| {
        if e.sig != *sig {
            return true;
        }
        !std::mem::replace(&mut seen, true)
    });
    match es.iter_mut().find(|e| e.sig == *sig) {
        Some(e) => fixed_or_default(e, len),
        None => es.push(Entry::bytes(sig, &vec![0; len])),
    }
}

/// One `WGDR` (a 32-byte one, else the expanded Skyrim `HNAM`, else "no god rays") where the first of them stood.
fn volumetric_lighting(es: &mut Vec<Entry>) {
    let insert_at = es.iter().position(|e| matches!(&e.sig, b"WGDR" | b"HNAM")).unwrap_or(es.len());
    let value = es
        .iter()
        .find(|e| e.sig == *b"WGDR" && raw(e).is_some_and(|d| d.len() == 32))
        .map(|e| e.data.clone())
        .or_else(|| es.iter().filter(|e| e.sig == *b"HNAM").find_map(|e| expand_periods(raw(e)?, 4)))
        .unwrap_or_else(none_wgdr_bytes);
    es.retain(|e| !matches!(&e.sig, b"WGDR" | b"HNAM"));
    es.insert(insert_at.min(es.len()), Entry::bytes(b"WGDR", &value));
}

/// Four Skyrim periods → FO4's eight (more than four rows: the first eight).
fn rebuild_dalc(es: &mut Vec<Entry>) {
    let insert_at = es.iter().position(|e| e.sig == *b"DALC").unwrap_or(es.len());
    let mut rows: Vec<Vec<u8>> = es.iter().filter(|e| e.sig == *b"DALC").map(|e| raw(e).filter(|d| d.len() == 32).map_or_else(|| vec![0; 32], <[u8]>::to_vec)).collect();
    es.retain(|e| e.sig != *b"DALC");
    let target: Vec<Vec<u8>> = if rows.len() <= 4 {
        rows.resize(4, vec![0; 32]);
        let mut target: Vec<Vec<u8>> = PERIODS.iter().map(|s| rows[*s].clone()).collect();
        for (slot, (a, b)) in BLENDED_PERIODS.iter().enumerate() {
            for byte in 0..DALC_COLOURS {
                target[4 + slot][byte] = ((u16::from(rows[*a][byte]) + u16::from(rows[*b][byte])) / 2) as u8;
            }
        }
        target
    } else {
        rows.truncate(8);
        rows.resize(8, vec![0; 32]);
        rows
    };
    for (offset, row) in target.into_iter().enumerate() {
        es.insert((insert_at + offset).min(es.len()), Entry::bytes(b"DALC", &row));
    }
}

pub fn normalize_skyrim_weather(c: &mut Cand) {
    if c.rec.sig != *b"WTHR" {
        return;
    }
    edit(c, |es| {
        let already_target = es.iter().any(|e| (e.sig == *b"NAM0" && raw(e).is_some_and(|d| d.len() == NAM0_SIZE)) || (e.sig == *b"IMSP" && raw(e).is_some_and(|d| d.len() == 32)));
        volumetric_lighting(es);
        es.retain(|e| e.sig != *b"DNAM");
        for e in es.iter_mut() {
            match &e.sig {
                b"LNAM" | b"MNAM" | b"NNAM" | b"NAM1" | b"VNAM" | b"WNAM" => fixed_or_default(e, 4),
                b"RNAM" | b"QNAM" => byte_array_or_default(e, CLOUD_ROWS),
                b"DATA" => match raw(e) {
                    Some(d) if matches!(d.len(), 15 | 19 | 20) => {
                        let mut t = vec![0u8; 20];
                        t[19] = DEFAULT_WIND_TURBULENCE;
                        t[..d.len()].copy_from_slice(d);
                        if t[11] & RAINY != 0 {
                            t[11] |= FO4_RAIN_FLAGS;
                        }
                        set_raw(e, t);
                    }
                    _ => set_raw(e, vec![0; 20]),
                },
                b"PNAM" | b"JNAM" => {
                    if raw(e).is_some() && (expand_period_rows(e, 4, already_target, e.sig == *b"PNAM").is_none() || !resize_rows(e, 32, CLOUD_ROWS)) {
                        set_raw(e, vec![0; CLOUD_ROWS * 32]);
                    }
                }
                b"NAM0" => rebuild_nam0(e),
                b"NAM4" => {
                    if raw(e).is_some() && !resize_rows(e, 4, CLOUD_ROWS) {
                        set_raw(e, vec![0; CLOUD_ROWS * 4]);
                    }
                }
                b"FNAM" => match raw(e) {
                    Some(d) if d.len() == 72 => {}
                    Some(d) if d.len() == 32 => {
                        let t = fo4_fog_distance(d);
                        set_raw(e, t);
                    }
                    _ => set_raw(e, vec![0; 72]),
                },
                b"IMSP" => {
                    if raw(e).is_some() && expand_period_rows(e, 4, already_target, false).is_none() {
                        set_raw(e, vec![0; 32]);
                    }
                }
                b"UNAM" => fixed_or_default(e, 24),
                _ => {}
            }
        }
        for (sig, len) in [(b"PNAM", CLOUD_ROWS * 32), (b"JNAM", CLOUD_ROWS * 32), (b"FNAM", 72), (b"IMSP", 32)] {
            if !es.iter().any(|e| e.sig == *sig) {
                es.push(Entry::bytes(sig, &vec![0; len]));
            }
        }
        // Skyrim has no fog colour scales.
        if !es.iter().any(|e| e.sig == *b"NAM4") {
            es.push(Entry::bytes(b"NAM4", &neutral_fog_colour_scales()));
        }
        rebuild_dalc(es);
        for (sig, len) in [
            (b"LNAM", 4),
            (b"MNAM", 4),
            (b"NNAM", 4),
            (b"RNAM", CLOUD_ROWS),
            (b"QNAM", CLOUD_ROWS),
            (b"PNAM", CLOUD_ROWS * 32),
            (b"JNAM", CLOUD_ROWS * 32),
            (b"NAM0", NAM0_SIZE),
            (b"NAM4", CLOUD_ROWS * 4),
            (b"FNAM", 72),
            (b"DATA", 20),
            (b"NAM1", 4),
            (b"IMSP", 32),
            (b"WGDR", 32),
            (b"UNAM", 24),
        ] {
            ensure_single_required(es, sig, len);
        }
    });
    ensure_single_weather_multiplier(c, *b"VNAM");
    ensure_single_weather_multiplier(c, *b"WNAM");
    edit(c, |es| es.sort_by_key(|e| rank(&e.sig)));
}

/// Skyrim's 64-, 72- or 92-byte interior lighting (CELL `XCLL`, LGTM `DATA`) → FO4's 136 bytes. The members Skyrim lacks
/// keep what `INTERIOR_DATA`'s constructor sets; zeroes there scale every interior fog colour to black.
pub fn widen_interior_lighting(c: &mut Cand) {
    let sig = match &c.rec.sig {
        b"CELL" => *b"XCLL",
        b"LGTM" => *b"DATA",
        _ => return,
    };
    edit(c, |es| {
        for e in es.iter_mut().filter(|e| e.sig == sig) {
            let Some(source) = raw(e).filter(|d| matches!(d.len(), 64 | 72 | 92)) else { continue };
            let mut target = vec![0u8; FO4_INTERIOR_LIGHTING_SIZE];
            for (offset, value) in FO4_INTERIOR_LIGHTING_DEFAULTS {
                target[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
            }
            // The two short layouts have no specular colour and fresnel power (64..72) ahead of the far fog colour.
            let (head, far_fog) = source.split_at(if source.len() == 92 { 92 } else { 64 });
            target[..head.len()].copy_from_slice(head);
            target[72..72 + far_fog.len()].copy_from_slice(far_fog);
            set_raw(e, target);
        }
    });
}

/// A Skyrim `WTHR` `SNAM` sound may name a SOUN, or nothing. FO4 loads it as a sound descriptor, so either
/// leaves a null sound in the weather's list, and the sky update (AL 2226933) dereferences it while a previous
/// weather's sound still plays (CTD). A SOUN's row takes the SOUN's own descriptor (`SDSC`); a row naming
/// nothing, or a SOUN without one, goes.
pub fn retarget_weather_sounds(world: &World, c: &mut Cand) {
    if c.rec.sig != *b"WTHR" {
        return;
    }
    edit(c, |es| {
        es.retain_mut(|e| {
            if e.sig != *b"SNAM" || e.data.len() < 4 {
                return true;
            }
            let raw = u32::from_le_bytes(e.data[..4].try_into().unwrap());
            // Dawnguard's SoulCairnAurora names Update.esm:007011, which no plugin defines; a later sweep nulls it.
            let Some(record) = world.source.read(raw) else {
                return world.source_key(raw).is_some_and(|key| !world.names.name(key.plugin).eq_ignore_ascii_case(&world.source.name));
            };
            if record.sig != *b"SOUN" {
                return true;
            }
            let Some(descriptor) = record.first(b"SDSC").filter(|d| d.len() == 4).map(|d| u32::from_le_bytes(d.try_into().unwrap())).filter(|d| *d != 0) else { return false };
            e.data[..4].copy_from_slice(&descriptor.to_le_bytes());
            true
        })
    });
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Profile {
    None,
    Clear,
    Fog,
    Misty,
    Rain,
    Overcast,
    Radstorm,
    Dusty,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Time {
    Dawn,
    Day,
    Dusk,
    Night,
}

fn any(v: &str, needles: &[&str]) -> bool {
    needles.iter().any(|n| v.contains(n))
}

/// The FO4 GDRY a Skyrim VOLI stands for, by its EditorID.
pub fn god_ray_donor(editor_id: &str) -> u32 {
    let e = editor_id.to_ascii_lowercase();
    let profile = if e.contains("off") {
        Profile::None
    } else if any(&e, &["radstorm", "nuke", "nukastorm", "corrupt"]) {
        Profile::Radstorm
    } else if any(&e, &["ash", "desert", "sand", "outwaste"]) {
        Profile::Dusty
    } else if any(&e, &["mistyrainy", "rain", "thunderstorm"]) {
        Profile::Rain
    } else if any(&e, &["fog", "flooded"]) {
        Profile::Fog
    } else if any(&e, &["misty", "pollen", "mothman"]) {
        Profile::Misty
    } else if any(&e, &["clear", "fireworks", "fallfoliage", "bigbloom", "aurora"]) {
        Profile::Clear
    } else if any(&e, &["overcast", "cloudy", "storm", "snow"]) {
        Profile::Overcast
    } else {
        Profile::None
    };
    let time = if e.contains("night") {
        Time::Night
    } else if any(&e, &["dawn", "sunrise"]) {
        Time::Dawn
    } else if any(&e, &["dusk", "sunset", "dim"]) {
        Time::Dusk
    } else {
        Time::Day
    };
    use {Profile as P, Time as T};
    match (profile, time) {
        (P::None, _) | (P::Clear | P::Overcast, T::Night) => GDRY_NONE,
        (P::Clear, T::Dawn) => 0x0021_6A93,
        (P::Clear, T::Day) => 0x0021_6A92,
        (P::Clear, T::Dusk) => 0x0021_6A94,
        (P::Fog, T::Dawn) => 0x0021_8FA0,
        (P::Fog, T::Day) => 0x0021_8FA4,
        (P::Fog, T::Dusk) => 0x0021_8FA1,
        (P::Fog | P::Misty | P::Rain, T::Night) => 0x001C_C192,
        (P::Misty, T::Dawn) => 0x0021_6A88,
        (P::Misty, T::Day) => 0x0021_6A84,
        (P::Misty, T::Dusk) => 0x001C_C191,
        (P::Rain, T::Dawn) => 0x0021_15D0,
        (P::Rain, T::Day) => 0x001C_D09F,
        (P::Rain, T::Dusk) => 0x0021_15D1,
        (P::Overcast, T::Dawn) => 0x001C_855C,
        (P::Overcast, T::Day) => 0x001C_855D,
        (P::Overcast, T::Dusk) => 0x001C_855E,
        (P::Radstorm, T::Dawn) => 0x001F_495D,
        (P::Radstorm, T::Day) => 0x0022_4A94,
        (P::Radstorm, T::Dusk) => 0x0022_4591,
        (P::Radstorm, T::Night) => 0x0022_458F,
        (P::Dusty, T::Dawn) => 0x001F_61AB,
        (P::Dusty, T::Day) => 0x001F_61AD,
        (P::Dusty, T::Dusk) => 0x001F_61AE,
        (P::Dusty, T::Night) => 0x001F_61AC,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weather_sounds_name_a_sound_descriptor_or_go() {
        use conv_core::plugin::{Plugin, Rec, Sub};
        use conv_translate::{default::Decoder, world::RunConfig};
        use std::sync::Arc;
        let rec = |sig: &[u8; 4], form_id: u32, subs: Vec<Sub>| Rec { sig: *sig, form_id, flags: 0, version_control: 0, form_version: 44, version2: 0, subs };
        let snam = |id: u32| Sub { sig: *b"SNAM", data: [id.to_le_bytes(), 1u32.to_le_bytes()].concat() };
        // Skyrim 048C14 / 02E7AB name SOUN 012EA2 AMBWindLightLP; a DLC weather names nothing.
        // Dawnguard's SoulCairnAurora (0x804 here) and DLC1Eclipse / DLC2ApocryphaWeatherNew (a DLC-index id)
        // name sounds no plugin defines.
        let wthr = rec(b"WTHR", 0x900, vec![snam(0x801), snam(0x802), snam(0), snam(0x803), snam(0x804), snam(0x0201_DF89)]);
        let records = [
            wthr.clone(),
            rec(b"SNDR", 0x801, vec![]),
            rec(b"SOUN", 0x802, vec![Sub { sig: *b"SDSC", data: 0x801u32.to_le_bytes().to_vec() }]),
            rec(b"SOUN", 0x803, vec![]),
        ];
        let source = Plugin::from_records("Skyrim.esm", &[], &records).unwrap();
        let world = World::new(RunConfig { source_game: "skyrimse".into(), target_game: "fo4".into(), output_plugin: "Out.esm".into(), target_localized: false },
            Arc::new(source), false, Default::default(), vec![], vec![]).unwrap();
        let decoded = Decoder::new(&world).decode(&world, &wthr);
        let mut cand = Cand::new(decoded.trec.key, decoded.trec, decoded.kinds);
        retarget_weather_sounds(&world, &mut cand);
        let rows: Vec<u32> = cand.rec.subs.iter().filter(|s| s.sig == *b"SNAM").map(|s| u32::from_le_bytes(s.data[..4].try_into().unwrap())).collect();
        assert_eq!(rows, [0x801, 0x801], "the SOUN row names its descriptor; the empty and descriptor-less rows go");
    }

    #[test]
    fn interior_fog_keeps_its_colour_in_fo4s_longer_layout() {
        use conv_core::plugin::{Plugin, Rec, Sub};
        use conv_translate::{default::Decoder, world::RunConfig};
        use std::sync::Arc;
        let far_fog = [[91, 111, 119, 0], 0.6f32.to_le_bytes()].concat();
        let lighting = |len: usize| {
            let mut d = vec![7u8; len];
            let at = if len == 92 { 72 } else { 64 };
            if len > 64 {
                d[at..at + 8].copy_from_slice(&far_fog);
            }
            d
        };
        for (sig, field, len) in [(b"CELL", b"XCLL", 92usize), (b"LGTM", b"DATA", 92), (b"LGTM", b"DATA", 72), (b"LGTM", b"DATA", 64)] {
            let rec = Rec { sig: *sig, form_id: 0x800, flags: 0, version_control: 0, form_version: 44, version2: 0, subs: vec![Sub { sig: *field, data: lighting(len) }] };
            let source = Plugin::from_records("Skyrim.esm", &[], std::slice::from_ref(&rec)).unwrap();
            let world = World::new(RunConfig { source_game: "skyrimse".into(), target_game: "fo4".into(), output_plugin: "Out.esm".into(), target_localized: false },
                Arc::new(source), false, Default::default(), vec![], vec![]).unwrap();
            let decoded = Decoder::new(&world).decode(&world, &rec);
            let mut cand = Cand::new(decoded.trec.key, decoded.trec, decoded.kinds);
            widen_interior_lighting(&mut cand);
            let d = &cand.rec.subs.iter().find(|s| s.sig == *field).unwrap().data;
            let f = |at: usize| f32::from_le_bytes(d[at..at + 4].try_into().unwrap());
            assert_eq!(d.len(), 136, "{len}");
            assert_eq!([96, 108, 112, 116, 120, 124, 132].map(f), [10_000.0, 1.0, 1.0, 1.0, 1.0, 1.0, 10_000.0], "height fog and colour scales: {len}");
            if len > 64 {
                assert_eq!(d[72..80], far_fog, "far fog colour and fog max: {len}");
            }
        }
    }

    /// SkyrimClear's sky in brief: an upper dome (layer 0 and its east piece 1), CDUpper_01 (3, disabled here),
    /// its east piece 4, a horizon band (15) and the fog ring (28); no NAM4 and a 32-byte FNAM.
    #[test]
    fn weather_fog_is_lit_and_cloud_layers_keep_skyrim_numbering() {
        use conv_core::plugin::{Plugin, Rec, Sub};
        use conv_translate::maps::layouts::{cloud_layer, cloud_layer_sig};
        use conv_translate::{default::Decoder, world::RunConfig};
        use std::sync::Arc;
        let sub = |sig: &[u8; 4], data: Vec<u8>| Sub { sig: *sig, data };
        let texture = |layer: usize| sub(&cloud_layer_sig(layer), format!("Sky\\Layer{layer}.dds\0").into_bytes());
        let tagged = |width: usize| (0..CLOUD_ROWS).flat_map(|layer| vec![layer as u8 + 1; width]).collect::<Vec<u8>>();
        let enabled = [0usize, 1, 4, 15, 28].iter().fold(0u32, |mask, layer| mask | 1 << layer);
        let fog: Vec<u8> = [0.0f32, 80000.0, 0.0, 40000.0, 0.4, 0.4, 0.85, 0.85].iter().flat_map(|v| v.to_le_bytes()).collect();
        let mut subs: Vec<Sub> = [0, 1, 3, 4, 15, 28].into_iter().map(texture).collect();
        subs.extend([
            sub(b"LNAM", 29u32.to_le_bytes().to_vec()),
            sub(b"RNAM", tagged(1)),
            sub(b"QNAM", tagged(1)),
            sub(b"PNAM", tagged(16)),
            sub(b"JNAM", tagged(16)),
            sub(b"NAM0", [50u8, 0, 0, 100].into_iter().flat_map(|c| [c; 4]).chain([0; 256]).collect()),
            sub(b"FNAM", fog),
            sub(b"DATA", (0..19).map(|i| if i == 11 { 0x04 } else { i }).collect()),
            sub(b"NAM1", (!enabled).to_le_bytes().to_vec()),
            sub(b"IMSP", vec![0; 16]),
        ]);
        subs.extend([50u8, 0, 0, 100].map(|c| sub(b"DALC", vec![c; 32])));
        let wthr = Rec { sig: *b"WTHR", form_id: 0x81A, flags: 0, version_control: 0, form_version: 44, version2: 0, subs };
        let source = Plugin::from_records("Skyrim.esm", &[], std::slice::from_ref(&wthr)).unwrap();
        let world = World::new(RunConfig { source_game: "skyrimse".into(), target_game: "fo4".into(), output_plugin: "Out.esm".into(), target_localized: false },
            Arc::new(source), false, Default::default(), vec![], vec![]).unwrap();
        let decoded = Decoder::new(&world).decode(&world, &wthr);
        let mut cand = Cand::new(decoded.trec.key, decoded.trec, decoded.kinds);
        normalize_skyrim_weather(&mut cand);
        let data = |sig: &[u8; 4]| cand.rec.subs.iter().find(|s| s.sig == *sig).map(|s| s.data.clone()).unwrap();
        let floats = |sig: &[u8; 4]| data(sig).chunks_exact(4).map(|c| f32::from_le_bytes(c.try_into().unwrap())).collect::<Vec<f32>>();

        assert_eq!(floats(b"NAM4"), [1.0; 32], "TESWeather::FogColorScales: zero turned the fog, and the LOD under it, black");
        let fnam = floats(b"FNAM");
        assert_eq!(fnam[..8], [0.0, 80000.0, 0.0, 40000.0, 0.4, 0.4, 0.85, 0.85], "Skyrim's own fog max stays");
        assert_eq!([fnam[9], fnam[11], fnam[15], fnam[17], fnam[12], fnam[13]], [10000.0, 10000.0, 10000.0, 10000.0, 1.0, 1.0], "uniform height fog");

        let settings = data(b"DATA");
        assert_eq!((settings.len(), settings[10], settings[11], settings[18]), (20, 10, 0xC4, 18), "rain stops at roofs and wets the HUD");
        assert_eq!(settings[19], 51, "the wind turbulence FO4 gives 19-byte weathers");

        let layers: Vec<(usize, Vec<u8>)> = cand.rec.subs.iter().filter_map(|s| Some((cloud_layer(&s.sig)?, s.data.clone()))).collect();
        let named = |layer: usize| format!("Sky\\Layer{layer}.dds\0").into_bytes();
        // FusionFramework draws Skyrim's weathers on Skyrim's own Clouds.nif (catalog Clouds/Skyrim.esm.json).
        assert_eq!(layers, [0, 1, 3, 4, 15, 28].map(|layer| (layer, named(layer))), "layer i stays layer i");
        assert_eq!(data(b"NAM1"), (!enabled).to_le_bytes());
        assert_eq!(data(b"LNAM"), 29u32.to_le_bytes());
        assert_eq!(data(b"QNAM")[15], 16, "speeds stay with their layer");

        // FO4 reaches early sunrise a quarter into dawn, where Skyrim is half night and half sunrise.
        assert_eq!([0, 3, 4, 5].map(|slot| data(b"NAM0")[slot * 4]), [50, 100, 75, 25], "sky colours blend");
        let ambient: Vec<u8> = cand.rec.subs.iter().filter(|s| s.sig == *b"DALC").map(|s| s.data[0]).collect();
        assert_eq!(ambient, [50, 0, 0, 100, 75, 25, 0, 50], "ambient blends");
    }

    /// RiverWaterFlowNE's flow (Skyrim.esm 0E717C): a straight truncation into FO4's layout read its fog
    /// floats as wind speeds (-1400, 2000) and the river raced the wrong way.
    #[test]
    fn skyrim_water_flow_lands_on_fo4_wind_fields() {
        use conv_core::plugin::{Plugin, Rec, Sub};
        use conv_translate::{default::Decoder, maps::layouts::normalize_skyrim_watr, world::RunConfig};
        use std::sync::Arc;
        let floats = |d: &[u8], at: usize, n: usize| (0..n).map(|i| f32::from_le_bytes(d[at + i * 4..][..4].try_into().unwrap())).collect::<Vec<f32>>();
        for len in [228usize, 232] {
            let mut dnam = vec![0u8; len];
            let mut put = |at: usize, vs: &[f32]| vs.iter().enumerate().for_each(|(i, v)| dnam[at + i * 4..][..4].copy_from_slice(&v.to_le_bytes()));
            put(0, &[0.1, 90.0]);
            put(100, &[233.0, 267.0, 252.0, 0.09, 0.04, 0.3]);
            put(140, &[0.9, -1400.0, 2000.0]);
            put(172, &[1667.0, 4855.0, 580.0, 0.9, 0.92, 0.65]);
            put(200, &[2.89, 4.65]);
            put(224, &[3521.0]);
            let watr = Rec { sig: *b"WATR", form_id: 0x800, flags: 0, version_control: 0, form_version: 44, version2: 0, subs: vec![Sub { sig: *b"DNAM", data: dnam }] };
            let source = Plugin::from_records("Skyrim.esm", &[], std::slice::from_ref(&watr)).unwrap();
            let world = World::new(RunConfig { source_game: "skyrimse".into(), target_game: "fo4".into(), output_plugin: "Out.esm".into(), target_localized: false },
                Arc::new(source), false, Default::default(), vec![], vec![]).unwrap();
            let decoded = Decoder::new(&world).decode(&world, &watr);
            let mut cand = Cand::new(decoded.trec.key, decoded.trec, decoded.kinds);
            normalize_skyrim_watr(&mut cand);
            let d = &cand.rec.subs.iter().find(|s| s.sig == *b"DNAM").unwrap().data;
            assert_eq!(d.len(), 201, "{len}");
            assert_eq!(floats(d, 128, 6), [233.0, 267.0, 252.0, 0.09, 0.04, 0.3], "wind direction and speed per layer: {len}");
            assert_eq!(floats(d, 152, 6), [0.9, 0.92, 0.65, 1667.0, 4855.0, 580.0], "amplitude and UV scale per layer: {len}");
            assert_eq!(floats(d, 104, 3), [4.65, 3521.0, 2.89], "sun specular magnitude, sparkle power and magnitude: {len}");
            assert_eq!(floats(d, 40, 3), [0.9, -1400.0, 2000.0], "under-water fog amount, near and far: {len}");
        }
    }
}
