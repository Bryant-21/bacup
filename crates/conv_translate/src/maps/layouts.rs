//! Record layouts rebuilt for Fallout 4 from each source family, on a [`Cand`]. Struct and list values need no
//! handling: the decoder gives these subrecords as bytes (`Kind::Bytes`/`Relaid`; strings are `Str`/`LStr`).

use conv_core::plugin::Sig;

use super::{insert, push, reorder, retain, text, zstr};
use crate::default::Kind;
use crate::driver::Cand;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SourceFamily {
    LegacyFallout,
    SkyrimSe,
    Starfield,
}

fn raw(c: &Cand, at: usize) -> Option<&[u8]> {
    c.kinds[at].is_bytes().then(|| c.rec.subs[at].data.as_slice())
}

fn set_raw(c: &mut Cand, at: usize, data: Vec<u8>) {
    c.rec.replace_data(at, data);
    c.kinds[at] = Kind::Bytes;
}

fn is_string(c: &Cand, at: usize) -> bool {
    matches!(c.kinds[at], Kind::Str | Kind::LStr)
}

fn set_str(c: &mut Cand, at: usize, text: &str) {
    c.rec.replace_data(at, zstr(text));
    c.kinds[at] = Kind::Str;
}

fn first_only(c: &mut Cand, sig: &Sig) {
    let mut seen = false;
    retain(c, |s| {
        if s.sig != *sig {
            return true;
        }
        !std::mem::replace(&mut seen, true)
    });
}

/// Any payload other than the 12-byte source prefix drops the XLOC: an unlocked ref is safer than a misread lock.
pub fn normalize_refr_xloc(c: &mut Cand) {
    if c.rec.sig != *b"REFR" {
        return;
    }
    for at in 0..c.rec.subs.len() {
        if c.rec.subs[at].sig != *b"XLOC" {
            continue;
        }
        match raw(c, at) {
            Some(d) if matches!(d.len(), 12 | 16 | 20) => {
                let mut target = vec![0u8; 16];
                target[..12].copy_from_slice(&d[..12]);
                set_raw(c, at, target);
            }
            _ => c.kinds[at] = Kind::None,
        }
    }
    while let Some(at) = (0..c.rec.subs.len()).find(|&i| c.rec.subs[i].sig == *b"XLOC" && c.kinds[i] == Kind::None) {
        c.rec.remove_sub(at);
        c.kinds.remove(at);
    }
}

const FO4_EFSH_DNAM_SIZE: usize = 157;

fn read_u32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}

fn normalize_efsh_enums(t: &mut [u8]) {
    if read_u32(t, 0) > 11 {
        t[0..4].copy_from_slice(&5u32.to_le_bytes());
    }
    if read_u32(t, 4) > 5 {
        t[4..8].copy_from_slice(&1u32.to_le_bytes());
    }
    if !matches!(read_u32(t, 8), 3 | 5 | 7 | 8) {
        t[8..12].copy_from_slice(&8u32.to_le_bytes());
    }
    if read_u32(t, 88) > 11 {
        t[88..92].copy_from_slice(&6u32.to_le_bytes());
    }
}

fn default_efsh_dnam() -> Vec<u8> {
    let mut t = vec![0u8; FO4_EFSH_DNAM_SIZE];
    t[0..4].copy_from_slice(&5u32.to_le_bytes()); // SourceAlpha
    t[4..8].copy_from_slice(&1u32.to_le_bytes()); // Add
    t[8..12].copy_from_slice(&8u32.to_le_bytes()); // AlwaysShow
    t[88..92].copy_from_slice(&6u32.to_le_bytes()); // InvSourceAlpha
    t
}

fn copy_if_present(s: &[u8], so: usize, t: &mut [u8], to: usize, len: usize) {
    if s.len() >= so + len {
        t[to..to + len].copy_from_slice(&s[so..so + len]);
    }
}

fn build_efsh_dnam_from_raw(s: &[u8], family: SourceFamily) -> Option<Vec<u8>> {
    let valid = match family {
        // Legacy DATA revisions share a 224-byte prefix and extend it up to 308.
        SourceFamily::LegacyFallout => (224..=308).contains(&s.len()),
        SourceFamily::SkyrimSe => s.len() == 400,
        // Starfield's EFSH layout is unmapped: the safe default, not reinterpreted bytes.
        SourceFamily::Starfield => false,
    };
    if !valid {
        return None;
    }
    let mut t = default_efsh_dnam();
    copy_if_present(s, 4, &mut t, 0, 12);
    copy_if_present(s, 16, &mut t, 12, 3);
    copy_if_present(s, 20, &mut t, 16, 36);
    copy_if_present(s, 56, &mut t, 52, 3);
    copy_if_present(s, 60, &mut t, 56, 36);
    copy_if_present(s, 248, &mut t, 92, 16);
    match family {
        SourceFamily::LegacyFallout => t[145..149].copy_from_slice(&u32::from(s[0]).to_le_bytes()),
        SourceFamily::SkyrimSe => {
            copy_if_present(s, 308, &mut t, 108, 4);
            copy_if_present(s, 312, &mut t, 112, 3);
            copy_if_present(s, 316, &mut t, 116, 3);
            copy_if_present(s, 320, &mut t, 121, 24);
            copy_if_present(s, 384, &mut t, 145, 4);
            copy_if_present(s, 388, &mut t, 149, 8);
        }
        SourceFamily::Starfield => {}
    }
    normalize_efsh_enums(&mut t);
    Some(t)
}

pub fn normalize_efsh(c: &mut Cand, family: SourceFamily) {
    if c.rec.sig != *b"EFSH" {
        return;
    }
    let dnam = c.rec.position(b"DATA").and_then(|at| raw(c, at)).and_then(|d| build_efsh_dnam_from_raw(d, family)).unwrap_or_else(default_efsh_dnam);
    let insert_at = c.rec.subs.iter().position(|s| matches!(&s.sig, b"DATA" | b"DNAM")).unwrap_or(c.rec.subs.len());
    retain(c, |s| !matches!(&s.sig, b"DATA" | b"DNAM"));
    let mut insert_at = insert_at.min(c.rec.subs.len());
    for sig in [*b"ICON", *b"NAM7", *b"NAM8"] {
        first_only(c, &sig);
        match c.rec.position(&sig) {
            None => {
                insert(c, insert_at, sig, zstr(""), Kind::Str);
                insert_at += 1;
            }
            Some(at) if !is_string(c, at) => set_str(c, at, ""),
            Some(_) => {}
        }
    }
    insert(c, insert_at, *b"DATA", Vec::new(), Kind::Bytes);
    insert(c, insert_at + 1, *b"DNAM", dnam, Kind::Bytes);
    reorder(c, |sig| match sig {
        b"EDID" => 0,
        b"ICON" => 1,
        b"ICO2" => 2,
        b"NAM7" => 3,
        b"NAM8" => 4,
        b"NAM9" => 5,
        b"DATA" => 6,
        b"DNAM" => 7,
        _ => 8,
    });
}

const FO4_WTHR_NAM0_SIZE: usize = 608;
const FO4_WTHR_NAM0_ROW: usize = 32;
const FO4_WTHR_NAM0_AMBIENT: usize = 96;
const FO4_WTHR_NAM0_SUN: usize = 5 * 32;
const FO4_WTHR_NAM0_SUN_GLARE: usize = 15 * 32;
/// `TESWeather::Load` reads NAM4 as `FogColorScales[4][8]`; zero blacks out the fog and every distant surface.
const FOG_COLOUR_SCALE_NEUTRAL: f32 = 1.0;
/// Legacy fog is uniform with height: FO4's height-fog FNAM floats get the CK default (mid 0, range 10000,
/// density 1.0).
const FOG_HEIGHT_RANGE: f32 = 10_000.0;
const FOG_HIGH_DENSITY_SCALE: f32 = 1.0;
/// FO3 stores four periods per weather colour, FNV six (Noon, Midnight have no FO4 slot).
const FO3_WEATHER_PERIODS: usize = 4;
const FNV_WEATHER_PERIODS: usize = 6;
const FNV_WTHR_NAM0_SIZE: usize = 240;
/// FO4 reads cloud layer speed as an offset from a still 127.
const CLOUD_SPEED_STILL: u8 = 127;
const FOG_MAX_DAY: f32 = 0.85;
const FOG_MAX_NIGHT: f32 = 0.95;
const LEGACY_CLOUD_LAYER_SIGS: [Sig; 4] = [*b"DNAM", *b"CNAM", *b"ANAM", *b"BNAM"];
// FO3/FNV dome, horizon and lower layers: tiled textures cannot use FO4 cloud cards 0 and 3 (clouds.nif).
const LEGACY_CLOUD_LAYER_TARGETS: [usize; 4] = [4, 1, 2, 5];
const CLOUD_ROWS: usize = 32;
pub const LEGACY_TO_FO4_WEATHER_PERIODS: [usize; 8] = [0, 1, 2, 3, 3, 0, 1, 2];
const FO4_GDRY_NONE: u32 = 0x001B_40E8;

pub fn cloud_layer_sig(layer: usize) -> Sig {
    [b'0' + layer as u8, b'0', b'T', b'X']
}

pub fn cloud_layer(sig: &Sig) -> Option<usize> {
    let layer = usize::from(sig[0].checked_sub(b'0')?);
    (layer < CLOUD_ROWS && sig[1..] == *b"0TX").then_some(layer)
}

pub fn neutral_fog_colour_scales() -> Vec<u8> {
    std::iter::repeat_n(FOG_COLOUR_SCALE_NEUTRAL.to_le_bytes(), 4 * 8).flatten().collect()
}

pub fn fo4_fog_distance(legacy: &[u8]) -> Vec<u8> {
    let mut t = vec![0u8; 72];
    write_f32(&mut t, 24, FOG_MAX_DAY);
    write_f32(&mut t, 28, FOG_MAX_NIGHT);
    t[..legacy.len()].copy_from_slice(legacy);
    for o in [36, 44, 60, 68] {
        write_f32(&mut t, o, FOG_HEIGHT_RANGE);
    }
    write_f32(&mut t, 48, FOG_HIGH_DENSITY_SCALE);
    write_f32(&mut t, 52, FOG_HIGH_DENSITY_SCALE);
    t
}

fn expand_periods(source: &[u8], width: usize, periods: usize) -> Option<Vec<u8>> {
    if width == 0 || source.len() != width * periods {
        return None;
    }
    let mut t = vec![0u8; width * 8];
    for (tp, sp) in LEGACY_TO_FO4_WEATHER_PERIODS.iter().enumerate() {
        t[tp * width..(tp + 1) * width].copy_from_slice(&source[sp * width..(sp + 1) * width]);
    }
    Some(t)
}

/// FO4's in-between periods: the byte mean of two neighbouring legacy periods, as `TESWeather::Load` derives them.
pub const BLENDED_PERIODS: [(usize, usize); 4] = [(3, 0), (0, 1), (1, 2), (2, 3)];

pub fn blend_colour_periods(source: &[u8], periods: usize) -> Option<Vec<u8>> {
    let mut t = expand_periods(source, 4, periods)?;
    for (slot, (a, b)) in BLENDED_PERIODS.iter().enumerate() {
        for byte in 0..4 {
            t[(4 + slot) * 4 + byte] = ((u16::from(t[a * 4 + byte]) + u16::from(t[b * 4 + byte])) / 2) as u8;
        }
    }
    Some(t)
}

fn expand_period_rows(c: &mut Cand, at: usize, width: usize, target_layout: bool, periods: usize, colours: bool) -> Option<usize> {
    let d = raw(c, at)?;
    let (source_row, target_row) = (width * periods, width * 8);
    if target_layout {
        return (!d.is_empty() && d.len().is_multiple_of(target_row)).then(|| d.len() / target_row);
    }
    if d.is_empty() || !d.len().is_multiple_of(source_row) {
        return None;
    }
    let rows = d.len() / source_row;
    let mut t = Vec::with_capacity(rows * target_row);
    for s in d.chunks_exact(source_row) {
        t.extend(if colours && width == 4 { blend_colour_periods(s, periods)? } else { expand_periods(s, width, periods)? });
    }
    set_raw(c, at, t);
    Some(rows)
}

fn resize_rows(c: &mut Cand, at: usize, row: usize, rows: usize) -> bool {
    let Some(d) = raw(c, at) else { return false };
    if row == 0 || !d.len().is_multiple_of(row) {
        return false;
    }
    let mut t = d[..d.len().min(row * rows)].to_vec();
    t.resize(row * rows, 0);
    set_raw(c, at, t);
    true
}

fn rebuild_nam0(c: &mut Cand, at: usize, periods: usize) {
    let Some(source) = raw(c, at) else {
        return set_raw(c, at, vec![0; FO4_WTHR_NAM0_SIZE]);
    };
    if source.len() == FO4_WTHR_NAM0_SIZE {
        return;
    }
    let source_row = periods * 4;
    if source.is_empty() || !source.len().is_multiple_of(source_row) {
        return set_raw(c, at, vec![0; FO4_WTHR_NAM0_SIZE]);
    }
    let mut t = vec![0u8; FO4_WTHR_NAM0_SIZE];
    for (s, d) in source.chunks_exact(source_row).zip(t.chunks_exact_mut(FO4_WTHR_NAM0_ROW)) {
        d.copy_from_slice(&blend_colour_periods(s, periods).expect("source weather colour periods"));
    }
    // A full-sized NAM0 bypasses TESWeather::Load's legacy fog defaults. A legacy weather has one fog colour,
    // and a zero far fog colour fades distant surfaces toward black.
    t.copy_within(32..64, 12 * 32);
    t.copy_within(32..64, 17 * 32);
    t.copy_within(12 * 32..13 * 32, 18 * 32);
    // Legacy sun glare is DATA strength on the sun's colour; FO4 tints it by its own row, and black is no glare.
    t.copy_within(FO4_WTHR_NAM0_SUN..FO4_WTHR_NAM0_SUN + FO4_WTHR_NAM0_ROW, FO4_WTHR_NAM0_SUN_GLARE);
    set_raw(c, at, t);
}

fn carry_cloud_textures(c: &mut Cand, layers: &[usize; 4]) {
    for (layer, legacy) in LEGACY_CLOUD_LAYER_SIGS.iter().enumerate() {
        let target = cloud_layer_sig(layers[layer]);
        if c.rec.position(&target).is_some() {
            continue;
        }
        if let Some(at) = (0..c.rec.subs.len()).find(|&i| c.rec.subs[i].sig == *legacy && c.kinds[i] != Kind::None) {
            c.rec.subs[at].sig = target;
            // The source schemas lack these layers, so they decode as bytes; record path rooting reads strings.
            c.kinds[at] = Kind::Str;
        }
    }
    retain(c, |s| !LEGACY_CLOUD_LAYER_SIGS.contains(&s.sig));
}

fn remap_legacy_cloud_rows(c: &mut Cand) {
    // ONAM is one speed per legacy layer; FO4 scrolls its upper-layer weathers along QNAM by the same scale.
    let speeds = c.rec.position(b"ONAM").and_then(|at| raw(c, at)).filter(|d| d.len() == 4).map(<[u8]>::to_vec);
    for at in 0..c.rec.subs.len() {
        if c.rec.subs[at].sig == *b"LNAM" {
            set_raw(c, at, 16u32.to_le_bytes().to_vec());
            continue;
        }
        let stride = match &c.rec.subs[at].sig {
            b"RNAM" | b"QNAM" => 1,
            b"NAM4" => 4,
            b"PNAM" | b"JNAM" => 32,
            _ => continue,
        };
        if c.kinds[at].is_bytes() && c.rec.subs[at].data.len() == CLOUD_ROWS * stride {
            let original = c.rec.subs[at].data.clone();
            for (source, target) in LEGACY_CLOUD_LAYER_TARGETS.iter().copied().enumerate() {
                c.rec.subs[at].data[target * stride..(target + 1) * stride].copy_from_slice(&original[source * stride..(source + 1) * stride]);
                if c.rec.subs[at].sig == *b"QNAM"
                    && let Some(speeds) = &speeds
                {
                    c.rec.subs[at].data[target] = CLOUD_SPEED_STILL.saturating_add(speeds[source]);
                }
            }
        }
    }
}

fn legacy_dalc(c: &Cand, at: usize) -> Vec<u8> {
    match raw(c, at) {
        Some(d) if d.len() == 32 => d.to_vec(),
        Some(d) if d.len() == 24 => {
            let mut t = vec![0u8; 32];
            t[..24].copy_from_slice(d);
            t
        }
        _ => vec![0; 32],
    }
}

/// FNV authors sunrise, sunset and night ambient at about twice its day value; these are ceilings relative to that weather's day.
const LEGACY_AMBIENT_CEILING: [f32; 4] = [0.9, 1.0, 0.9, 0.4];
/// DALC X+ X- Y+ Y- bottom top, relative to the top (sky) term of CommonwealthClear's day.
const DALC_AXIS_SCALE: [f32; 6] = [0.75, 0.65, 0.65, 0.75, 0.4, 1.0];
const LEGACY_DAY_PERIOD: usize = 1;

fn colour_mean(rgb: &[u8]) -> f32 {
    rgb[..3].iter().map(|c| f32::from(*c)).sum::<f32>() / 3.0
}

/// A flat blue ambient lit undersides and folds and, as the specular colour, put a sky sheen on every dark material.
fn legacy_ambient_dalc_rows(ambient: &[u8]) -> Vec<Vec<u8>> {
    let day = colour_mean(&ambient[LEGACY_DAY_PERIOD * 4..]);
    ambient
        .chunks_exact(4)
        .zip(LEGACY_TO_FO4_WEATHER_PERIODS)
        .map(|(period, source_period)| {
            let mean = colour_mean(period);
            let ceiling = LEGACY_AMBIENT_CEILING[source_period] * day;
            let scale = if mean > ceiling { ceiling / mean } else { 1.0 };
            let mut dalc = vec![0u8; 32];
            for (axis, axis_scale) in DALC_AXIS_SCALE.iter().enumerate() {
                for channel in 0..3 {
                    dalc[axis * 4 + channel] = (f32::from(period[channel]) * scale * axis_scale).round() as u8;
                }
            }
            // Vanilla weathers leave specular black outside the day periods.
            if source_period == LEGACY_DAY_PERIOD {
                dalc[24..27].fill((mean * scale).round() as u8);
            }
            dalc[28..32].copy_from_slice(&1f32.to_le_bytes());
            dalc
        })
        .collect()
}

fn rebuild_wthr_dalc(c: &mut Cand) {
    let insert_at = c.rec.position(b"DALC").unwrap_or(c.rec.subs.len());
    let mut rows: Vec<Vec<u8>> = (0..c.rec.subs.len()).filter(|&i| c.rec.subs[i].sig == *b"DALC").map(|i| legacy_dalc(c, i)).collect();
    retain(c, |s| s.sig != *b"DALC");
    if rows.is_empty()
        && let Some(ambient) = c.rec.position(b"NAM0").and_then(|at| raw(c, at)).and_then(|d| d.get(FO4_WTHR_NAM0_AMBIENT..FO4_WTHR_NAM0_AMBIENT + FO4_WTHR_NAM0_ROW))
    {
        rows = legacy_ambient_dalc_rows(ambient);
    }
    let target: Vec<Vec<u8>> = if rows.len() <= 4 {
        rows.resize(4, vec![0; 32]);
        LEGACY_TO_FO4_WEATHER_PERIODS.iter().map(|p| rows[*p].clone()).collect()
    } else {
        rows.truncate(8);
        rows.resize(8, vec![0; 32]);
        rows
    };
    for (i, data) in target.into_iter().enumerate() {
        let at = (insert_at + i).min(c.rec.subs.len());
        insert(c, at, *b"DALC", data, Kind::Bytes);
    }
}

fn god_rays(editor_id: &str) -> Vec<u8> {
    let e = editor_id.to_ascii_lowercase();
    let any = |needles: &[&str]| needles.iter().any(|n| e.contains(n));
    let periods = if any(&["interior", "cave", "sewer", "inverted", "nolighting", "off"]) {
        [FO4_GDRY_NONE; 4]
    } else if any(&["radstorm", "nuke", "nuked", "fallout", "decay"]) {
        [0x001F_495D, 0x0022_4A94, 0x0022_4591, 0x0022_458F]
    } else if any(&["dust", "desert", "sand"]) {
        [0x001F_61AB, 0x001F_61AD, 0x001F_61AE, 0x001F_61AC]
    } else if any(&["rain", "thunder"]) {
        [0x0021_15D0, 0x001C_D09F, 0x0021_15D1, 0x001C_C192]
    } else if any(&["fog", "hazy", "toxic", "smoke"]) {
        [0x0021_8FA0, 0x0021_8FA4, 0x0021_8FA1, 0x001C_C192]
    } else if e.contains("clear") {
        [0x0021_6A93, 0x0021_6A92, 0x0021_6A94, FO4_GDRY_NONE]
    } else if any(&["overcast", "cloudy", "storm"]) {
        [0x001C_855C, 0x001C_855D, 0x001C_855E, FO4_GDRY_NONE]
    } else {
        [FO4_GDRY_NONE; 4]
    };
    LEGACY_TO_FO4_WEATHER_PERIODS.iter().flat_map(|p| periods[*p].to_le_bytes()).collect()
}

fn rebuild_wthr_god_rays(c: &mut Cand) {
    let existing = (0..c.rec.subs.len()).find_map(|i| (c.rec.subs[i].sig == *b"WGDR").then(|| raw(c, i)).flatten().filter(|d| d.len() == 32).map(<[u8]>::to_vec));
    let editor_id = crate::driver::collision::editor_id(&c.rec).unwrap_or_default();
    let value = existing.unwrap_or_else(|| god_rays(&editor_id));
    retain(c, |s| s.sig != *b"WGDR");
    push(c, *b"WGDR", value, Kind::Bytes);
}

fn fixed_or_default(c: &mut Cand, at: usize, len: usize) {
    if raw(c, at).is_some_and(|d| d.len() != len) {
        set_raw(c, at, vec![0; len]);
    }
}

fn byte_array_or_default(c: &mut Cand, at: usize, len: usize) {
    match c.kinds[at] {
        k if k.is_bytes() && c.rec.subs[at].data.len() <= len => {
            let mut d = c.rec.subs[at].data.clone();
            d.resize(len, CLOUD_SPEED_STILL);
            set_raw(c, at, d);
        }
        k if k.is_bytes() || k == Kind::None => set_raw(c, at, vec![CLOUD_SPEED_STILL; len]),
        _ => {}
    }
}

fn ensure_single_required(c: &mut Cand, sig: Sig, len: usize) {
    first_only(c, &sig);
    match c.rec.position(&sig) {
        Some(at) => fixed_or_default(c, at, len),
        None => {
            push(c, sig, vec![0; len], Kind::Bytes);
        }
    }
}

pub fn ensure_single_weather_multiplier(c: &mut Cand, sig: Sig) {
    first_only(c, &sig);
    match c.rec.position(&sig) {
        Some(at) if (raw(c, at).is_some_and(|d| d.len() == 4)) || c.kinds[at] == Kind::Float => {}
        Some(at) => set_raw(c, at, 1f32.to_le_bytes().to_vec()),
        None => {
            push(c, sig, 1f32.to_le_bytes().to_vec(), Kind::Bytes);
        }
    }
}

fn wthr_rank(sig: &Sig) -> usize {
    match sig {
        b"EDID" => 0,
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
        // Texture layers (`00TX`…) come before LNAM.
        s if s[2] == b'T' && s[3] == b'X' => 10,
        _ => 200,
    }
}

pub fn normalize_legacy_wthr(c: &mut Cand) {
    // The wind turbulence FO4 gives a weather whose `DATA` stops short of it.
    const DEFAULT_WIND_TURBULENCE: u8 = 51;
    if c.rec.sig != *b"WTHR" {
        return;
    }
    let len_of = |c: &Cand, sig: &Sig| (0..c.rec.subs.len()).any(|i| c.rec.subs[i].sig == *sig && raw(c, i).is_some_and(|d| d.len() == if sig == b"NAM0" { FO4_WTHR_NAM0_SIZE } else { 32 }));
    let target_layout = len_of(c, b"NAM0") || len_of(c, b"IMSP");
    // Probed before NAM0 is reshaped: its length tells FO3 (4 periods) from FNV (6).
    let periods = match c.rec.position(b"NAM0").and_then(|at| raw(c, at)) {
        Some(d) if d.len() == FNV_WTHR_NAM0_SIZE => FNV_WEATHER_PERIODS,
        _ => FO3_WEATHER_PERIODS,
    };
    let remap_clouds = !target_layout && c.rec.subs.iter().any(|s| LEGACY_CLOUD_LAYER_SIGS.contains(&s.sig));
    carry_cloud_textures(c, if remap_clouds { &LEGACY_CLOUD_LAYER_TARGETS } else { &[0, 1, 2, 3] });
    for at in 0..c.rec.subs.len() {
        match &c.rec.subs[at].sig {
            b"LNAM" | b"MNAM" | b"NNAM" | b"NAM1" | b"VNAM" | b"WNAM" => fixed_or_default(c, at, 4),
            b"UNAM" => fixed_or_default(c, at, 24),
            b"RNAM" | b"QNAM" => byte_array_or_default(c, at, CLOUD_ROWS),
            b"DATA" => match raw(c, at) {
                Some(d) if matches!(d.len(), 15 | 19 | 20) => {
                    let mut t = vec![0u8; 20];
                    t[19] = DEFAULT_WIND_TURBULENCE;
                    t[..d.len()].copy_from_slice(d);
                    set_raw(c, at, t);
                }
                _ => set_raw(c, at, vec![0; 20]),
            },
            b"PNAM" | b"JNAM" => {
                let colours = c.rec.subs[at].sig == *b"PNAM";
                if raw(c, at).is_some() && (expand_period_rows(c, at, 4, target_layout, periods, colours).is_none() || !resize_rows(c, at, 32, CLOUD_ROWS)) {
                    set_raw(c, at, vec![0; CLOUD_ROWS * 32]);
                }
            }
            b"NAM0" => rebuild_nam0(c, at, periods),
            b"NAM4" => {
                if raw(c, at).is_some() && !resize_rows(c, at, 4, CLOUD_ROWS) {
                    set_raw(c, at, vec![0; CLOUD_ROWS * 4]);
                }
            }
            b"FNAM" => match raw(c, at) {
                Some(d) if d.len() == 72 => {}
                Some(d) if d.len() == 24 => {
                    let t = fo4_fog_distance(d);
                    set_raw(c, at, t);
                }
                _ => set_raw(c, at, vec![0; 72]),
            },
            b"IMSP" => {
                if raw(c, at).is_some() && expand_period_rows(c, at, 4, target_layout, periods, false).is_none() {
                    set_raw(c, at, vec![0; 32]);
                }
            }
            _ => {}
        }
    }
    if c.rec.position(b"PNAM").is_none() {
        push(c, *b"PNAM", vec![0; CLOUD_ROWS * 32], Kind::Bytes);
    }
    if c.rec.position(b"JNAM").is_none() {
        // No source stores per-layer cloud alpha; zero would hide every layer.
        push(c, *b"JNAM", std::iter::repeat_n(1f32.to_le_bytes(), CLOUD_ROWS * 8).flatten().collect(), Kind::Bytes);
    }
    if c.rec.position(b"NAM4").is_none() {
        push(c, *b"NAM4", neutral_fog_colour_scales(), Kind::Bytes);
    }
    for sig in [*b"RNAM", *b"QNAM"] {
        if c.rec.position(&sig).is_none() {
            push(c, sig, vec![CLOUD_SPEED_STILL; CLOUD_ROWS], Kind::Bytes);
        }
    }
    if c.rec.position(b"FNAM").is_none() {
        push(c, *b"FNAM", vec![0; 72], Kind::Bytes);
    }
    if c.rec.position(b"IMSP").is_none() {
        push(c, *b"IMSP", vec![0; 32], Kind::Bytes);
    }
    if remap_clouds {
        remap_legacy_cloud_rows(c);
        retain(c, |s| s.sig != *b"NAM1");
    }
    // FO4 walks all 32 cloud layers: mask off the ones with no texture.
    if c.rec.position(b"NAM1").is_none() {
        let disabled = (0..CLOUD_ROWS).fold(0u32, |mask, layer| if c.rec.position(&cloud_layer_sig(layer)).is_some() { mask } else { mask | 1 << layer });
        push(c, *b"NAM1", disabled.to_le_bytes().to_vec(), Kind::Bytes);
    }
    rebuild_wthr_god_rays(c);
    rebuild_wthr_dalc(c);
    for (sig, len) in [
        (*b"LNAM", 4),
        (*b"MNAM", 4),
        (*b"NNAM", 4),
        (*b"RNAM", CLOUD_ROWS),
        (*b"QNAM", CLOUD_ROWS),
        (*b"PNAM", CLOUD_ROWS * 32),
        (*b"JNAM", CLOUD_ROWS * 32),
        (*b"NAM0", FO4_WTHR_NAM0_SIZE),
        (*b"NAM4", CLOUD_ROWS * 4),
        (*b"FNAM", 72),
        (*b"DATA", 20),
        (*b"NAM1", 4),
        (*b"IMSP", 32),
        (*b"WGDR", 32),
        (*b"UNAM", 24),
    ] {
        ensure_single_required(c, sig, len);
    }
    ensure_single_weather_multiplier(c, *b"VNAM");
    ensure_single_weather_multiplier(c, *b"WNAM");
    reorder(c, wthr_rank);
}

pub fn normalize_skyrim_proj(c: &mut Cand) {
    if c.rec.sig != *b"PROJ" {
        return;
    }
    let source = (0..c.rec.subs.len()).find_map(|i| (c.rec.subs[i].sig == *b"DATA").then(|| raw(c, i)).flatten().filter(|d| d.len() == 92).map(<[u8]>::to_vec));
    let mut t = vec![0u8; 93];
    t[2..4].copy_from_slice(&1u16.to_le_bytes());
    if let Some(s) = source {
        // Flags by semantic name: 0x0010 and 0x0800 mean different things across the games.
        let flags = u16::from_le_bytes([s[0], s[1]]) & 0x07ef;
        t[0..2].copy_from_slice(&flags.to_le_bytes());
        let ty = u16::from_le_bytes([s[2], s[3]]);
        let ty = if matches!(ty, 1 | 2 | 4 | 8 | 16 | 32 | 64) { ty } else { 1 };
        t[2..4].copy_from_slice(&ty.to_le_bytes());
        for (so, to) in [(4, 4), (8, 8), (12, 12), (16, 16), (20, 20), (28, 24), (32, 28), (36, 32), (40, 36), (44, 40), (48, 44), (52, 48), (56, 52), (60, 56), (64, 60), (68, 64), (72, 68), (76, 72), (80, 76), (84, 80), (88, 84)] {
            t[to..to + 4].copy_from_slice(&s[so..so + 4]);
        }
        if ty == 4 {
            // Skyrim draws every beam. FO4 draws one shot in this many and loads no model at 0.
            t[88] = 1;
            // A held beam (Sparks) has no lifetime in Skyrim. FO4 fades a beam out over the end of its lifetime and
            // then removes it, so it needs one that lasts until the next relaunch has replaced it.
            let f32_at = |at: usize| f32::from_le_bytes(t[at..at + 4].try_into().unwrap());
            if f32_at(72) == 0.0 {
                let lifetime = f32_at(76) + f32_at(44);
                t[72..76].copy_from_slice(&lifetime.to_le_bytes());
            }
        }
    }
    let insert_at = c.rec.subs.iter().position(|s| matches!(&s.sig, b"DATA" | b"DNAM" | b"NAM2")).unwrap_or(c.rec.subs.len());
    retain(c, |s| !matches!(&s.sig, b"DATA" | b"DNAM" | b"NAM2"));
    let insert_at = insert_at.min(c.rec.subs.len());
    insert(c, insert_at, *b"DATA", Vec::new(), Kind::Bytes);
    insert(c, insert_at + 1, *b"DNAM", t, Kind::Bytes);
}

fn smooth_spec_path(normal: &str) -> Option<String> {
    let trimmed = normal.trim().trim_matches('\0');
    let (stem, ext) = trimmed.split_at(trimmed.rfind('.')?);
    let index = stem.to_ascii_lowercase().rfind("_n")?;
    Some(format!("{}_s{ext}", &stem[..index]))
}

fn is_env_mask(path: &str) -> bool {
    let path = path.to_ascii_lowercase();
    path.ends_with("_m.dds") || path.ends_with("_em.dds")
}

fn string_field(c: &Cand, sig: &Sig) -> Option<String> {
    let at = c.rec.position(sig)?;
    let t = text(c, at)?;
    let t = t.trim().trim_matches('\0');
    (!t.is_empty()).then(|| t.to_string())
}

/// Fills an empty `TX07` (FO4's smooth/spec slot) with the `_s` map derived from `TX01`. Legacy `TX02` env
/// masks are dropped; the texture engine folds them into `_s`.
pub fn normalize_txst_smooth_spec(c: &mut Cand, family: SourceFamily) {
    if c.rec.sig != *b"TXST" {
        return;
    }
    match family {
        SourceFamily::LegacyFallout => retain(c, |s| s.sig != *b"TX02"),
        // Skyrim's `_sk` skin tint shares the slot and ships.
        SourceFamily::SkyrimSe if string_field(c, b"TX02").is_some_and(|path| is_env_mask(&path)) => retain(c, |s| s.sig != *b"TX02"),
        _ => {}
    }
    if string_field(c, b"TX07").is_some() {
        return;
    }
    let Some(spec) = string_field(c, b"TX01").and_then(|n| smooth_spec_path(&n)) else { return };
    retain(c, |s| s.sig != *b"TX07");
    push(c, *b"TX07", zstr(&spec), Kind::Str);
}

pub fn apply_fo4_landscape_txst_shape(c: &mut Cand) {
    if c.rec.sig != *b"TXST" {
        return;
    }
    // FO4 OBND: six int16 (x1, y1, z1, x2, y2, z2), as every vanilla landscape texture set.
    let bounds: Vec<u8> = [-8i16, -30, -20, 7, 30, 20].iter().flat_map(|v| v.to_le_bytes()).collect();
    match c.rec.position(b"OBND") {
        Some(at) => {
            c.rec.replace_data(at, bounds);
            c.kinds[at] = Kind::Fitted;
        }
        None => insert(c, 0, *b"OBND", bounds, Kind::Fitted),
    }
    const NO_SPECULAR_MAP: u16 = 0x0001;
    match c.rec.position(b"DNAM") {
        Some(at) => {
            let d = &c.rec.subs[at].data;
            let flags = match c.kinds[at] {
                Kind::Int(_) | Kind::Uint(_) if !d.is_empty() => u16::from_le_bytes([d[0], d.get(1).copied().unwrap_or(0)]),
                _ => 0,
            };
            c.rec.replace_data(at, (flags | NO_SPECULAR_MAP).to_le_bytes().to_vec());
            c.kinds[at] = Kind::Uint(2);
        }
        None => {
            push(c, *b"DNAM", NO_SPECULAR_MAP.to_le_bytes().to_vec(), Kind::Uint(2));
        }
    }
}

const LEGACY_WATR_DNAM_MIN_SIZE: usize = 184;
const LEGACY_WATR_DNAM_SIZE: usize = 196;
const FO4_WATR_DNAM_SIZE: usize = 201;

/// FO4-only `WATR.DNAM` fields seeded from vanilla `Fallout4.esm:0C8633 ExtLakeWater`.
fn default_fo4_watr_dnam() -> Vec<u8> {
    let mut out = vec![0u8; FO4_WATR_DNAM_SIZE];
    for (off, v) in [
        (0usize, 1_412.999_9f32),
        (12, 1.0),
        (16, 0.869_850_1),
        (20, 0.0),
        (24, 1.0),
        (28, 1.0),
        (32, 0.891_994_83),
        (52, 0.402_199_98),
        (56, 1.0),
        (60, 0.997_394),
        (64, 0.206_5),
        (68, 0.061_6),
        (72, 0.996_331_3),
        (100, 2430.0),
        (104, 4.858_999_7),
        (108, 10000.0),
        (112, 3.626_999_9),
        (116, 10000.0),
        (120, 10.0),
        (124, 211.0),
        (164, 2572.0),
        (168, 1232.0),
        (172, 398.999_97),
        (176, 2_433.843),
        (180, 4_066.508_8),
        (184, 3_324.313_5),
        (188, 1.0),
    ] {
        out[off..off + 4].copy_from_slice(&v.to_le_bytes());
    }
    out[96..99].copy_from_slice(&[64, 85, 79]);
    out[192..195].copy_from_slice(&[106, 82, 64]);
    out[196..199].copy_from_slice(&[53, 49, 36]);
    out[200] = 1;
    out
}

const LEGACY_TO_FO4_WATR_FLOATS: &[(usize, usize)] = &[
    (140, 40),
    (148, 48),
    (20, 64),
    (24, 68),
    (76, 76),
    (80, 80),
    (84, 84),
    (88, 88),
    (72, 92),
    (16, 100),
    (164, 116),
    (168, 120),
    (100, 128),
    (104, 132),
    (108, 136),
    (112, 140),
    (116, 144),
    (120, 148),
    (184, 152),
    (188, 156),
    (192, 160),
];

fn read_f32(s: &[u8], o: usize) -> Option<f32> {
    s.get(o..o + 4).map(|b| f32::from_le_bytes(b.try_into().unwrap()))
}

fn write_f32(t: &mut [u8], o: usize, v: f32) {
    t[o..o + 4].copy_from_slice(&v.to_le_bytes());
}

fn copy_rgb(s: &[u8], so: usize, t: &mut [u8], to: usize) {
    if let Some(rgb) = s.get(so..so + 3) {
        t[to..to + 3].copy_from_slice(rgb);
    }
}

fn build_fo4_watr_dnam(source: Option<&[u8]>) -> Vec<u8> {
    let mut t = default_fo4_watr_dnam();
    let Some(s) = source.filter(|d| (LEGACY_WATR_DNAM_MIN_SIZE..=LEGACY_WATR_DNAM_SIZE).contains(&d.len())) else {
        return t;
    };
    for &(so, to) in LEGACY_TO_FO4_WATR_FLOATS {
        if let Some(v) = read_f32(s, so) {
            write_f32(&mut t, to, v);
        }
    }
    copy_rgb(s, 40, &mut t, 4);
    copy_rgb(s, 44, &mut t, 8);
    copy_rgb(s, 48, &mut t, 96);
    // FO4's under-water tint, seeded from the legacy deep colour to keep each water's identity.
    copy_rgb(s, 44, &mut t, 36);
    if let Some(far) = read_f32(s, 36).filter(|v| *v > 0.0) {
        write_f32(&mut t, 0, far);
    }
    // Vanilla FO4 keeps the near fog plane at or below zero.
    if let Some(near) = read_f32(s, 144) {
        write_f32(&mut t, 44, near.min(0.0));
    }
    t
}

const FO4_WATR_NOISE_TEXTURES: [(&Sig, &str); 3] = [
    (b"NAM2", "data\\Textures\\Water\\DefaultWater.dds"),
    (b"NAM3", "data\\Textures\\Water\\ChurningWaterTile.dds"),
    (b"NAM4", "data\\Textures\\Water\\DefaultWater.dds"),
];

pub fn normalize_legacy_imgs(c: &mut Cand) {
    let Some(subs) = c.rec.position(b"DNAM").and_then(|at| raw(c, at)).and_then(build_fo4_imgs) else { return };
    retain(c, |s| !matches!(&s.sig, b"DNAM" | b"HNAM" | b"CNAM" | b"TNAM" | b"ENAM"));
    for (sig, data) in subs {
        push(c, sig, data, Kind::Bytes);
    }
}

fn build_fo4_imgs(source: &[u8]) -> Option<[(Sig, Vec<u8>); 4]> {
    // 132 = form version < 10; 148 adds 16 trailing bytes (v11-13); 152 inserts Skin Dimmer at 56 (v14+).
    let cinematic = match source.len() {
        132 | 148 => 96,
        152 => 100,
        _ => return None,
    };
    let v = |o: usize| f32::from_le_bytes(source[o..o + 4].try_into().unwrap());
    // FNV's dim interiors pin auto exposure at its max, and 10 blows skin out at the tonemap.
    let hdr = [v(0), 0.02, 0.33, 0.1, 5.0, 0.5, v(44), 1.0, 0.18];
    let cinema = [v(cinematic), v(cinematic + 12), v(cinematic + 8)];
    let tint = [v(cinematic + 28), v(cinematic + 16), v(cinematic + 20), v(cinematic + 24)];
    let floats = |vs: &[f32]| vs.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>();
    // Legacy IMGS has no depth of field, and DefaultImageSpaceF4's 1.0/500/3500 is an interior focus that
    // fully blurs an exterior past 50 m. 2.0's upper half is 0x4000, Radius 0, as in vanilla DefaultImageSpace.
    Some([
        (*b"HNAM", floats(&hdr)),
        (*b"CNAM", floats(&cinema)),
        (*b"TNAM", floats(&tint)),
        (*b"DNAM", floats(&[0.0, 0.0, 0.0, 2.0, 0.0, 0.0])),
    ])
}

#[cfg(test)]
mod imgs_tests {
    use super::{build_fo4_imgs, colour_mean, legacy_ambient_dalc_rows, LEGACY_TO_FO4_WEATHER_PERIODS};

    fn floats(b: &[u8]) -> Vec<f32> {
        b.chunks(4).map(|c| f32::from_le_bytes(c.try_into().unwrap())).collect()
    }

    fn legacy_dnam(len: usize, cinematic: usize) -> Vec<u8> {
        let mut s = vec![0u8; len];
        let mut put = |o: usize, x: f32| s[o..o + 4].copy_from_slice(&x.to_le_bytes());
        put(0, 0.9);
        put(44, 1.3);
        for (i, x) in [0.85, 0.125, 1.2, 0.9, 0.6, 0.5, 0.4, 0.7].into_iter().enumerate() {
            put(cinematic + i * 4, x);
        }
        s
    }

    #[test]
    fn legacy_flat_ambient_becomes_directional_with_neutral_day_specular() {
        // NVWastelandClear: sunrise, day, sunset, night.
        let source: [[u8; 4]; 4] = [[173, 173, 209, 0], [87, 105, 138, 0], [183, 183, 242, 0], [172, 170, 215, 0]];
        let ambient = LEGACY_TO_FO4_WEATHER_PERIODS.iter().flat_map(|p| source[*p]).collect::<Vec<_>>();
        let rows = legacy_ambient_dalc_rows(&ambient);
        assert_eq!(rows.len(), 8);
        let day = &rows[1];
        assert_eq!(&day[20..23], &[87, 105, 138], "sky term keeps the authored day colour");
        assert!(day[16] < day[0] && day[0] < day[20], "bottom < side < sky");
        assert_eq!((day[24], day[25], day[26]), (110, 110, 110), "neutral specular");
        assert_eq!(&rows[3][24..27], &[0, 0, 0], "no specular at night");
        let mean = |row: &Vec<u8>| colour_mean(&row[20..]);
        assert!(mean(&rows[3]) <= 0.4 * mean(day) + 0.5, "night no longer outshines day");
        assert!(mean(&rows[5]) <= 0.9 * mean(day) + 0.5, "late sunrise capped");
        assert_eq!(f32::from_le_bytes(rows[0][28..32].try_into().unwrap()), 1.0);
    }

    #[test]
    fn every_legacy_dnam_size_maps_cinematic_tint_and_no_depth_of_field() {
        for (len, cinematic) in [(132, 96), (148, 96), (152, 100)] {
            let [hnam, cnam, tnam, dnam] = build_fo4_imgs(&legacy_dnam(len, cinematic)).unwrap();
            assert_eq!(&hnam.0, b"HNAM");
            let hdr = floats(&hnam.1);
            assert_eq!((hdr.len(), hdr[0], hdr[6]), (9, 0.9, 1.3), "{len}");
            assert_eq!((hdr[4], hdr[5]), (5.0, 0.5), "auto exposure max, min: {len}");
            assert_eq!(floats(&cnam.1), [0.85, 0.9, 1.2], "{len}");
            assert_eq!(floats(&tnam.1), [0.7, 0.6, 0.5, 0.4], "{len}");
            assert_eq!(dnam.1.len(), 24);
            assert_eq!(floats(&dnam.1[..12]), [0.0, 0.0, 0.0], "strength, distance, range: {len}");
            assert_eq!(u16::from_le_bytes([dnam.1[14], dnam.1[15]]), 16384, "Radius 0: {len}");
        }
        assert!(build_fo4_imgs(&[0; 24]).is_none());
    }
}

/// The legacy noise map and `MNAM` have no FO4 slot.
pub fn normalize_legacy_watr(c: &mut Cand) {
    if c.rec.sig != *b"WATR" {
        return;
    }
    if (0..c.rec.subs.len()).any(|i| c.rec.subs[i].sig == *b"DNAM" && raw(c, i).is_some_and(|d| d.len() == FO4_WATR_DNAM_SIZE)) {
        return;
    }
    let source = c.rec.position(b"DNAM").and_then(|at| raw(c, at)).map(<[u8]>::to_vec);
    write_fo4_watr(c, build_fo4_watr_dnam(source.as_deref()));
}

/// `ActualRain`'s material: an 8×2 raindrop atlas, FO4's only precipitation material.
pub const FO4_PRECIPITATION_MATERIAL: &str = "effects\\FXWeatherRaindrops.BGEM";
/// Folder of the materials the driver writes for Skyrim's other particles; the rest of the path is the texture's.
pub const SKYRIM_PRECIPITATION_MATERIALS: &str = "Precipitation\\";
const SKYRIM_RAINDROPS: &str = "Effects\\FXRaindrops";
/// `ActualRain`'s drop size and density. FO4 stretches a drop along its fall, so Skyrim's 0.35×2 is a hairline there,
/// and its density of 1 (2 in storms) a seventh of FO4's rain.
const FO4_RAINDROP_SIZE: [f32; 2] = [1.5, 0.35];
const FO4_RAIN_DENSITY: f32 = 7.0;

/// FO4 `SPGD` `DATA` and `MNAM` from the twelve settings in Skyrim's order (gravity velocity, rotation
/// velocity, particle size X/Y, centre offset min/max, initial rotation range, subtextures X/Y, type, box
/// size, density). FO4 follows each 4-byte setting with 4 unused bytes.
/// shortcut: Oblivion's and Starfield's snow also draws with the raindrop material (FO4 ships no other), so the
/// atlas is its 8×2; ship a snowflake texture for them to upgrade.
pub fn fo4_precipitation(mut settings: [[u8; 4]; 12]) -> (Vec<u8>, Vec<u8>) {
    settings[7] = 8u32.to_le_bytes();
    settings[8] = 2u32.to_le_bytes();
    (padded_precipitation(settings), zstr(FO4_PRECIPITATION_MATERIAL))
}

fn padded_precipitation(settings: [[u8; 4]; 12]) -> Vec<u8> {
    settings.iter().flat_map(|v| [*v, [0; 4]]).flatten().collect()
}

/// Skyrim `SPGD`: `DATA` packs the settings (48 bytes; older records stop after ten), FO4 pads each one, and
/// FO4 draws a material (`MNAM`) where Skyrim names a texture (`ICON`).
pub fn normalize_skyrim_spgd(c: &mut Cand) {
    if c.rec.sig != *b"SPGD" {
        return;
    }
    let Some(at) = c.rec.position(b"DATA") else { return };
    let Some(s) = raw(c, at).filter(|d| d.len() <= 48 && d.len().is_multiple_of(4)) else { return };
    let mut settings = [[0u8; 4]; 12];
    for (slot, value) in settings.iter_mut().zip(s.chunks_exact(4)) {
        slot.copy_from_slice(value);
    }
    let texture = c.rec.first(b"ICON").map(|t| String::from_utf8_lossy(t).trim_end_matches('\0').replace('/', "\\"));
    let (data, material) = match texture.as_deref().and_then(|t| t.rsplit_once('.')).map(|(stem, _)| stem) {
        Some(stem) if stem.eq_ignore_ascii_case(SKYRIM_RAINDROPS) => {
            settings[2..4].copy_from_slice(&FO4_RAINDROP_SIZE.map(f32::to_le_bytes));
            settings[11] = (f32::from_le_bytes(settings[11]) * FO4_RAIN_DENSITY).to_le_bytes();
            fo4_precipitation(settings)
        }
        Some(stem) => {
            // FO4 picks a random cell modulo the atlas, so an empty one divides by zero.
            for cells in &mut settings[7..9] {
                *cells = u32::from_le_bytes(*cells).max(1).to_le_bytes();
            }
            (padded_precipitation(settings), zstr(&format!("{SKYRIM_PRECIPITATION_MATERIALS}{stem}.BGEM")))
        }
        None => fo4_precipitation(settings),
    };
    set_raw(c, at, data);
    retain(c, |s| s.sig != *b"ICON" && s.sig != *b"MNAM");
    push(c, *b"MNAM", material, Kind::Str);
}

/// Skyrim `WATR.DNAM`: FNV/FO3's 196-byte layout plus a tail; 232 adds the flowmap scale.
const SKYRIM_WATR_DNAM_SIZES: [usize; 2] = [228, 232];

/// `(Skyrim offset, FO4 offset)` beyond the legacy table: noise UV scales (wind speeds scroll in UV units and
/// keep their authored world speed only with these), sun sparkle magnitude and power, sun specular magnitude.
const SKYRIM_TO_FO4_WATR_FLOATS: &[(usize, usize)] = &[(172, 164), (176, 168), (180, 172), (200, 112), (204, 104), (224, 108)];

pub fn normalize_skyrim_watr(c: &mut Cand) {
    if c.rec.sig != *b"WATR" {
        return;
    }
    let Some(at) = c.rec.position(b"DNAM") else { return };
    let Some(s) = raw(c, at).filter(|d| SKYRIM_WATR_DNAM_SIZES.contains(&d.len())) else { return };
    let mut t = build_fo4_watr_dnam(Some(&s[..LEGACY_WATR_DNAM_SIZE]));
    for &(so, to) in SKYRIM_TO_FO4_WATR_FLOATS {
        write_f32(&mut t, to, read_f32(s, so).unwrap());
    }
    set_raw(c, at, t);
}

const TES4_TO_FO4_WATR_FLOATS: &[(usize, usize)] = &[(16, 100), (20, 64), (24, 68), (80, 76), (84, 80), (88, 84), (92, 88), (96, 92)];

fn build_fo4_watr_dnam_from_tes4(data: &[u8]) -> Vec<u8> {
    let mut t = default_fo4_watr_dnam();
    // Every TES4 DATA size (102, 86, 62, 42, 2 in Oblivion.esm) ends with the damage u16 after a field prefix.
    let s = &data[..data.len().saturating_sub(2)];
    for &(so, to) in TES4_TO_FO4_WATR_FLOATS {
        if let Some(v) = read_f32(s, so) {
            write_f32(&mut t, to, v);
        }
    }
    copy_rgb(s, 44, &mut t, 4);
    copy_rgb(s, 48, &mut t, 8);
    copy_rgb(s, 48, &mut t, 36);
    copy_rgb(s, 52, &mut t, 96);
    if let Some(far) = read_f32(s, 40).filter(|v| *v > 0.0) {
        write_f32(&mut t, 0, far);
    }
    t
}

/// TES4 `WATR` → FO4's contract: `DATA`'s visual fields into `DNAM`; the texture path (`TNAM`, a FormID in
/// FO4) and material id have no FO4 slot.
pub fn normalize_tes4_watr(c: &mut Cand) {
    if c.rec.sig != *b"WATR" {
        return;
    }
    let source = c.rec.position(b"DATA").and_then(|at| raw(c, at)).map(<[u8]>::to_vec).unwrap_or_default();
    retain(c, |s| s.sig != *b"TNAM");
    write_fo4_watr(c, build_fo4_watr_dnam_from_tes4(&source));
}

fn write_fo4_watr(c: &mut Cand, dnam: Vec<u8>) {
    retain(c, |s| !matches!(&s.sig, b"DATA" | b"DNAM" | b"NNAM" | b"MNAM" | b"NAM0" | b"NAM1" | b"NAM2" | b"NAM3" | b"NAM4"));
    let at = c.rec.position(b"GNAM").unwrap_or(c.rec.subs.len());
    insert(c, at, *b"DATA", Vec::new(), Kind::Bytes);
    insert(c, at + 1, *b"DNAM", dnam, Kind::Bytes);
    push(c, *b"NAM0", vec![0; 12], Kind::Bytes);
    push(c, *b"NAM1", vec![0; 12], Kind::Bytes);
    for (sig, path) in FO4_WATR_NOISE_TEXTURES {
        push(c, *sig, zstr(path), Kind::Str);
    }
}

const FO76_WATR_DNAM_SIZE: usize = 148;

/// `(FO76 offset, FO4 offset)` of floats with the same meaning in both. FO76's offset 0 (Max Depth,
/// 86 everywhere) only fades the surface shader at the shore; it is not FO4's fog depth.
const FO76_TO_FO4_WATR_FLOATS: &[(usize, usize)] = &[
    (36, 40),
    (40, 44),
    (44, 48),
    (48, 52),
    (52, 56),
    (56, 60),
    (60, 72),
    (64, 76),
    (68, 80),
    (72, 84),
    (76, 88),
    (80, 92),
    (84, 128),
    (88, 132),
    (92, 136),
    (96, 140),
    (100, 144),
    (104, 148),
    (108, 152),
    (112, 156),
    (116, 160),
    (120, 164),
    (124, 168),
    (128, 172),
    (132, 176),
    (136, 180),
    (140, 184),
];

fn build_fo4_watr_dnam_from_fo76(source: Option<&[u8]>) -> Vec<u8> {
    let mut t = default_fo4_watr_dnam();
    let Some(s) = source.filter(|d| d.len() == FO76_WATR_DNAM_SIZE) else { return t };
    for &(so, to) in FO76_TO_FO4_WATR_FLOATS {
        if let Some(v) = read_f32(s, so) {
            write_f32(&mut t, to, v);
        }
    }
    copy_rgb(s, 32, &mut t, 36);
    // FO76 has no reflection colour; its under-water colour stands in.
    copy_rgb(s, 32, &mut t, 96);
    if let Some(fog) = fo76_water_fog(s) {
        write_f32(&mut t, 0, fog.depth_units);
        t[4..7].copy_from_slice(&fog.shallow);
        t[8..11].copy_from_slice(&fog.deep);
    }
    t
}

const UNITS_PER_METRE: f32 = 70.0;

/// FO4's stock outdoor waters keep this share of the colour below for their surface, at the same under-water colour.
const FO4_BODY_SHARE: f32 = 0.4;

struct Fo4WaterFog {
    depth_units: f32,
    shallow: [u8; 3],
    deep: [u8; 3],
}

fn srgb_to_linear(c: u8) -> f32 {
    let c = c as f32 / 255.0;
    if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}

fn linear_to_srgb(c: f32) -> u8 {
    let c = c.clamp(0.0, 1.0);
    let s = if c <= 0.003_130_8 { 12.92 * c } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 };
    (s * 255.0).round() as u8
}

/// FO76 water is physical: absorption RGB at 4, scattering RGB at 16, turbidity at 28, all per metre. Looking
/// down, the extinction is `turbidity + 2 * absorption`. FO4 fades to a lit colour over Depth Amount instead:
/// the deep colour is the in-scatter the under-water colour carries, scaled to its share of that extinction,
/// and the shallow colour is the bed's tint after one optical depth. The under-water colour is the fog a swimmer
/// sees, too light for the surface, so both are darkened unless the scattering itself is that bright.
fn fo76_water_fog(s: &[u8]) -> Option<Fo4WaterFog> {
    let absorption: [f32; 3] = std::array::from_fn(|ch| read_f32(s, 4 + ch * 4).unwrap_or(0.0).max(0.0));
    let turbidity = read_f32(s, 28)?.max(0.0);
    let extinction = turbidity + 2.0 * absorption.iter().sum::<f32>() / 3.0;
    if !extinction.is_finite() || extinction <= 0.0 {
        return None;
    }
    let inscatter: [f32; 3] = std::array::from_fn(|ch| srgb_to_linear(s[32 + ch]));
    let share = turbidity / extinction;
    let scattered: f32 = (0..3)
        .map(|ch| read_f32(s, 16 + ch * 4).unwrap_or(0.0).max(0.0) * turbidity / (turbidity + 2.0 * absorption[ch]).max(f32::EPSILON))
        .sum();
    let fogged = inscatter.iter().sum::<f32>() * share;
    let body = (scattered / fogged.max(f32::EPSILON)).clamp(FO4_BODY_SHARE, 1.0);
    let tint = absorption.map(|a| (-2.0 * a / extinction).exp());
    let brightest = tint.iter().cloned().fold(0.0f32, f32::max).max(f32::EPSILON);
    let level = inscatter.iter().cloned().fold(0.0f32, f32::max);
    Some(Fo4WaterFog {
        // 95% opaque after three optical depths.
        depth_units: 3.0 / extinction * UNITS_PER_METRE,
        shallow: tint.map(|v| linear_to_srgb(v / brightest * level * body)),
        deep: inscatter.map(|v| linear_to_srgb(v * share * body)),
    })
}

#[cfg(test)]
mod txst_tests {
    use super::*;
    use crate::rec::TRec;
    use crate::site::FormKey;
    use conv_core::plugin::Sub;

    #[test]
    fn skyrim_env_mask_slot_is_dropped_and_a_skin_tint_stays() {
        let kept = |mask: &str| {
            let subs = [(*b"TX00", "a.dds"), (*b"TX01", "a_n.dds"), (*b"TX02", mask)].map(|(sig, path)| Sub { sig, data: zstr(path) }).to_vec();
            let kinds = vec![Kind::Str; subs.len()];
            let key = FormKey { plugin: 0, local: 1 };
            let rec = TRec { sig: *b"TXST", key, flags: 0, version_control: 0, form_version: 0, version2: 0, subs, sites: Vec::new(), warnings: Vec::new() };
            let mut c = Cand::new(key, rec, kinds);
            normalize_txst_smooth_spec(&mut c, SourceFamily::SkyrimSe);
            assert_eq!(string_field(&c, b"TX07").as_deref(), Some("a_s.dds"));
            string_field(&c, b"TX02")
        };
        assert_eq!(kept("a_m.dds"), None);
        assert_eq!(kept("a_EM.dds"), None);
        assert_eq!(kept("a_sk.dds").as_deref(), Some("a_sk.dds"));
    }
}

#[cfg(test)]
mod fo76_watr_tests {
    use super::build_fo4_watr_dnam_from_fo76;

    fn fo76_dnam(absorption: [f32; 3], turbidity: f32, under_water: [u8; 3]) -> Vec<u8> {
        let mut dnam = vec![0u8; 148];
        for (i, value) in absorption.iter().enumerate() {
            dnam[4 + i * 4..8 + i * 4].copy_from_slice(&value.to_le_bytes());
        }
        dnam[28..32].copy_from_slice(&turbidity.to_le_bytes());
        dnam[32..35].copy_from_slice(&under_water);
        dnam
    }

    #[test]
    fn murky_water_fog_comes_from_absorption_and_turbidity_not_raw_coefficients() {
        // Guards against a pink shallow colour and a large max depth leaking into FO4's fog depth.
        let s = fo76_dnam([0.7, 0.475, 0.5], 8.0, [60, 90, 70]);
        let t = build_fo4_watr_dnam_from_fo76(Some(&s));
        let depth = f32::from_le_bytes(t[0..4].try_into().unwrap());
        let expected = 3.0 / (8.0 + 2.0 * (0.7 + 0.475 + 0.5) / 3.0) * 70.0;
        assert!((depth - expected).abs() < 0.05, "3 optical depths at turbidity 8 + 2 * mean absorption: {depth} vs {expected}");
        let spread = |c: &[u8]| c.iter().max().unwrap() - c.iter().min().unwrap();
        assert!(spread(&t[4..7]) <= 12, "shallow: the near-neutral absorption tint, not the raw coefficients: {:?}", &t[4..7]);
        assert!(t[4..7].iter().all(|&v| v > 40), "shallow is light: {:?}", &t[4..7]);
        assert!(t[8..11].iter().zip([60u8, 90, 70]).all(|(deep, authored)| deep <= &authored), "deep: the authored under-water colour scaled by its in-scatter share");
        assert_eq!(&t[36..39], &[60, 90, 70]);
    }

    #[test]
    fn surface_is_darker_than_the_under_water_fog_unless_the_water_scatters_that_brightly() {
        let with_scattering = |scattering: [f32; 3]| {
            let mut s = fo76_dnam([0.1, 0.1, 0.1], 2.0, [80, 84, 63]);
            for (i, value) in scattering.iter().enumerate() {
                s[16 + i * 4..20 + i * 4].copy_from_slice(&value.to_le_bytes());
            }
            build_fo4_watr_dnam_from_fo76(Some(&s))
        };
        let (dim, bright) = (with_scattering([0.0085, 0.005, 0.0012]), with_scattering([0.27, 0.52, 0.2]));
        // FO4's own water with this under-water colour has the deep colour [43, 51, 50].
        assert!((46..=56).contains(&dim[9]), "deep green: {:?}", &dim[8..11]);
        assert!(bright[9] > 75, "a brightly scattering water keeps its colour: {:?}", &bright[8..11]);
        assert_eq!(&dim[36..39], &bright[36..39]);
    }
}

/// FO4's stock water noise maps; FO76's two-channel `_n` maps have no Z.
const FO4_STOCK_WATER_NOISE_MAPS: [&str; 3] = ["DefaultWater", "DefaultWaterTile", "ChurningWaterTile"];

fn fo4_water_noise_path(source: &str) -> String {
    let file = source.rsplit(['\\', '/']).next().unwrap_or(source);
    let stem = file.rsplit_once('.').map_or(file, |(stem, _)| stem);
    let stem = stem.strip_suffix("_n").or_else(|| stem.strip_suffix("_N")).unwrap_or(stem);
    let name = FO4_STOCK_WATER_NOISE_MAPS.iter().find(|n| n.eq_ignore_ascii_case(stem)).unwrap_or(&FO4_STOCK_WATER_NOISE_MAPS[0]);
    format!("data\\Textures\\Water\\{name}.dds")
}

pub fn normalize_fo76_watr(c: &mut Cand) {
    if c.rec.sig != *b"WATR" {
        return;
    }
    if let Some(at) = c.rec.position(b"DNAM")
        && !raw(c, at).is_some_and(|d| d.len() == FO4_WATR_DNAM_SIZE)
    {
        let dnam = build_fo4_watr_dnam_from_fo76(raw(c, at));
        set_raw(c, at, dnam);
    }
    for at in 0..c.rec.subs.len() {
        if !matches!(&c.rec.subs[at].sig, b"NAM2" | b"NAM3" | b"NAM4") {
            continue;
        }
        let source = match c.kinds[at] {
            k if k.is_bytes() => std::str::from_utf8(&c.rec.subs[at].data).ok().map(str::to_string),
            _ => text(c, at),
        };
        if let Some(source) = source {
            set_str(c, at, &fo4_water_noise_path(source.trim_matches('\0')));
        }
    }
}
