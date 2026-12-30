//! World-side rules of lane C: cells, worldspaces, map markers, regions, static collections, weathers, decals
//! and the workshop power keyword.

use conv_translate::default::Kind;
use conv_translate::slots::Hand;
use conv_translate::driver::Cand;
use conv_translate::site::{FormKey, SiteKind};
use conv_translate::world::{Outcome, World};

use super::fields::{edit, key, Entry, FO4_MASTER};
use super::lane_c::{eid, form_id_usable, raw, raw_mut, text, to_u16, to_u32};

const EMPTY_SCOL_STAT_FIELD_SIGS: &[[u8; 4]] = &[*b"EDID", *b"VMAD", *b"OBND", *b"PTRN", *b"MODL", *b"MODT", *b"MODC", *b"MODS", *b"MODF", *b"FULL"];
const CELL_INTERIOR_FLAG: u32 = 0x0001;
const FO4_CELL_FOG_INHERIT_MASK: u32 = 0x031C;
const FO4_CELL_AMBIENT_COLOR_INHERIT_BIT: u32 = 0x0001;
const FO4_CELL_AMBIENT_INHERIT_MASK: u32 = 0x0003;
const FO4_CELL_FOG_COLOR_INHERIT_BIT: u32 = 0x0004;
// FO76 and FO4 share the XCLL prefix up to `inherits`; FO76 only appends skybox bounds.
const XCLL_INHERITS_OFFSET: usize = 88;
const XCLL_MIN_LEN: usize = XCLL_INHERITS_OFFSET + 4;
const XCLL_LIGHT_COLOR_OFFSETS: [usize; 6] = [0, 1, 2, 4, 5, 6];
const XCLL_DIRECTIONAL_AMBIENT_RANGE: std::ops::Range<usize> = 40..64;
const XCLL_FOG_COLOR_SCALE_OFFSETS: [usize; 4] = [112, 116, 120, 124];
/// `DefaultLightingTemplate`'s ambient.
const FO4_DEFAULT_AMBIENT_COLOR: [u8; 3] = [0x28, 0x24, 0x17];
const IMGS_HDR_SKY_ILLUMINANCE_OFFSET: usize = 28;
const IMGS_HDR_FOG_SCALE_OFFSET: usize = 36;
/// F4FS's interior calibration (`kAdvancedInteriorEyeAdapt.laPerFo4Unit`), so baked fog agrees with its
/// exposure.
const FO76_LUMINANCE_PER_FO4_INTERIOR_UNIT: f32 = 41.1;
const FO4_FOG_COLOR_GAMMA: f32 = 2.2;
/// Below this brightest own light byte a cell renders only through FO76's GI: unlit in FO4.
const FO76_UNLIT_CELL_MAX_LIGHT_BYTE: u8 = 48;
/// Keyed to the FO76 file layout (MHDT is carried back, OFST/CLSZ are rebuilt later, RNAM stays dropped).
const WRLD_RUNTIME_TABLE_SIGS: &[[u8; 4]] = &[*b"RNAM", *b"MHDT", *b"OFST", *b"CLSZ"];
const FO4_GDRY_RFCT_CAMERA_MIST: u32 = 0x0002_AE7A;
const FO4_RFCT_CAMERA_DUST: u32 = 0x001E_B2D6;

pub fn normalize_workshop_power_connection_keyword(_: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"KYWD" || !eid(c).is_some_and(|e| e.eq_ignore_ascii_case("WorkshopPowerConnectionKW")) {
        return Outcome::KEEP;
    }
    edit(c, |f| {
        let value = Entry::str(b"EDID", "WorkshopPowerConnection");
        match f.iter_mut().find(|e| e.is(b"EDID")) {
            Some(e) => *e = value,
            None => f.insert(0, value),
        }
    });
    Outcome::KEEP
}

fn has_text(e: &Entry) -> bool {
    match text(e) {
        Some(t) => !t.trim_matches(['\0', ' ', '\t', '\r', '\n']).is_empty(),
        None => raw(e).is_some_and(|b| b.split(|x| *x == 0).next().is_some_and(|v| v.iter().any(|x| !x.is_ascii_whitespace()))),
    }
}

pub fn convert_nif_backed_empty_scol_to_stat(_: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"SCOL" {
        return Outcome::KEEP;
    }
    let converted = edit(c, |f| {
        if f.iter().any(|e| e.is(b"ONAM") && form_id_usable(e)) || !f.iter().any(|e| e.is(b"MODL") && has_text(e)) {
            return false;
        }
        f.retain(|e| EMPTY_SCOL_STAT_FIELD_SIGS.contains(&e.sig));
        true
    });
    if converted {
        c.rec.sig = *b"STAT";
    }
    Outcome::KEEP
}

pub fn strip_wrld_runtime_tables(_: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig == *b"WRLD" {
        edit(c, |f| f.retain(|e| !WRLD_RUNTIME_TABLE_SIGS.contains(&e.sig)));
    }
    Outcome::KEEP
}

fn fo76_map_marker_type_to_fo4(t: u16) -> u8 {
    // Shared icon names shift at the FO4-only Diamond City, Bunker Hill, Faneuil Hall, Synth Head and
    // Prydwen enum slots.
    match t {
        0..=1 => t as u8,
        2..=15 => (t + 1) as u8,
        16..=22 => (t + 2) as u8,
        23..=44 => (t + 3) as u8,
        45..=54 => (t + 4) as u8,
        55..=63 => (t + 5) as u8,
        64 => 6,
        65 => 4,
        66 => 8,
        67..=70 => 15,
        71 => 74,
        72 => 22,
        73..=74 => 4,
        75 => 21,
        76 => 56,
        77 => 77,
        78 => 26,
        79..=80 => 18,
        81 => 37,
        82 => 8,
        83..=84 => 26,
        85 => 18,
        86 => 61,
        87 => 5,
        88 => 9,
        89 => 8,
        90 => 40,
        91 => 62,
        92 => 22,
        93 => 54,
        94 => 4,
        95 => 73,
        96 => 21,
        97 => 69,
        98 => 8,
        99 => 13,
        109 => 13,
        111 => 8,
        112 => 41,
        _ => 77,
    }
}

pub fn normalize_refr_map_marker_tnam(_: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"REFR" || !c.rec.subs.iter().any(|s| s.sig == *b"TNAM") {
        return Outcome::KEEP;
    }
    edit(c, |f| {
        for e in f.iter_mut().filter(|e| e.is(b"TNAM")) {
            if let Some(t) = to_u16(e) {
                *e = Entry::bytes(b"TNAM", &[fo76_map_marker_type_to_fo4(t), 0]);
            }
        }
    });
    Outcome::KEEP
}

fn interior_with_lighting_template(f: &[Entry]) -> bool {
    f.iter().any(|e| e.is(b"DATA") && to_u32(e).is_some_and(|flags| flags & CELL_INTERIOR_FLAG != 0)) && f.iter().any(|e| e.is(b"LTMP") && form_id_usable(e))
}

fn xcll(f: &mut [Entry]) -> Option<&mut Vec<u8>> {
    f.iter_mut().find(|e| e.is(b"XCLL")).and_then(raw_mut).filter(|b| b.len() >= XCLL_MIN_LEN)
}

fn inherits(x: &[u8]) -> u32 {
    u32::from_le_bytes(x[XCLL_INHERITS_OFFSET..XCLL_INHERITS_OFFSET + 4].try_into().unwrap())
}

fn or_inherits(x: &mut [u8], mask: u32) {
    let v = inherits(x) | mask;
    x[XCLL_INHERITS_OFFSET..XCLL_INHERITS_OFFSET + 4].copy_from_slice(&v.to_le_bytes());
}

pub fn inherit_storm_cell_fog_from_fo4_template(_: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"CELL" || !eid(c).is_some_and(|e| e.get(..5).is_some_and(|p| p.eq_ignore_ascii_case("storm"))) {
        return Outcome::KEEP;
    }
    edit(c, |f| {
        if interior_with_lighting_template(f)
            && let Some(x) = xcll(f)
        {
            or_inherits(x, FO4_CELL_FOG_INHERIT_MASK);
        }
    });
    Outcome::KEEP
}

/// FO76 leaves the six-sided ambient of some interiors at its default white and lights them with the plain ambient colour. FO4
/// lights from the six sides, which made those interiors white all over.
fn light_unset_sides_with_ambient(x: &mut [u8], templated: bool) {
    let sides = &x[XCLL_DIRECTIONAL_AMBIENT_RANGE];
    if !sides.chunks_exact(4).all(|side| side[..3] == [0xFF; 3]) {
        return;
    }
    let ambient = if x[..3] == [0; 3] && !templated { FO4_DEFAULT_AMBIENT_COLOR } else { [x[0], x[1], x[2]] };
    for side in x[XCLL_DIRECTIONAL_AMBIENT_RANGE].chunks_exact_mut(4) {
        side[..3].copy_from_slice(&ambient);
    }
}

/// FO76 lights many interiors with GI and leaves the cell's own colours near black; where a lighting template
/// is attached, inherit its ambient (and so its `DALC`), as vanilla `SlocumsJoeHQOffice` does.
pub fn inherit_ambient_light_for_unlit_fo76_cells(_: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"CELL" {
        return Outcome::KEEP;
    }
    edit(c, |f| {
        let templated = interior_with_lighting_template(f);
        let Some(x) = xcll(f) else { return };
        light_unset_sides_with_ambient(x, templated);
        if !templated {
            return;
        }
        let brightest = XCLL_LIGHT_COLOR_OFFSETS.iter().copied().chain(XCLL_DIRECTIONAL_AMBIENT_RANGE.filter(|o| o % 4 != 3)).filter_map(|o| x.get(o).copied()).max().unwrap_or(0);
        if inherits(x) & FO4_CELL_AMBIENT_COLOR_INHERIT_BIT == 0 && brightest < FO76_UNLIT_CELL_MAX_LIGHT_BYTE {
            or_inherits(x, FO4_CELL_AMBIENT_INHERIT_MASK);
        }
    });
    Outcome::KEEP
}

/// The multiplier for a cell's fog colour scales, from its FO76 imagespace's HDR block. FO76 weights fog by
/// `fog scale * sky illuminance`; FO4 has no such term, and raises `colour * scale` to 2.2 itself.
fn imagespace_fog_color_scale(hdr: &[u8]) -> Option<f32> {
    let float = |o: usize| Some(f32::from_le_bytes(hdr.get(o..o + 4)?.try_into().unwrap()));
    let linear = float(IMGS_HDR_FOG_SCALE_OFFSET)? * float(IMGS_HDR_SKY_ILLUMINANCE_OFFSET)? / FO76_LUMINANCE_PER_FO4_INTERIOR_UNIT;
    (linear.is_finite() && linear < 1.0).then(|| linear.max(0.0).powf(1.0 / FO4_FOG_COLOR_GAMMA))
}

fn source_cell_imagespace_hdr(world: &World, cell_local: u32) -> Option<Vec<u8>> {
    let cell = world.source.read((world.source.own_index() << 24) | cell_local)?;
    let imagespace = u32::from_le_bytes(cell.first(b"XCIM")?.get(..4)?.try_into().ok()?);
    let rec = world.source.read(imagespace).filter(|r| r.flags & 0x20 == 0)?;
    rec.first(b"ENAM").or_else(|| rec.first(b"FNAM")).map(<[u8]>::to_vec)
}

fn scale_fog_colors(x: &mut [u8], scale: f32) {
    if x.len() <= XCLL_FOG_COLOR_SCALE_OFFSETS[3] + 3 || inherits(x) & FO4_CELL_FOG_COLOR_INHERIT_BIT != 0 {
        return;
    }
    for o in XCLL_FOG_COLOR_SCALE_OFFSETS {
        let value = f32::from_le_bytes(x[o..o + 4].try_into().unwrap()) * scale;
        x[o..o + 4].copy_from_slice(&value.to_le_bytes());
    }
}

pub fn scale_cell_fog_color_by_source_imagespace(world: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"CELL" {
        return Outcome::KEEP;
    }
    let cell_local = c.source.local;
    edit(c, |f| {
        if !interior_with_lighting_template(f) {
            return;
        }
        let scale = source_cell_imagespace_hdr(world, cell_local).as_deref().and_then(imagespace_fog_color_scale);
        if let (Some(x), Some(scale)) = (xcll(f), scale) {
            scale_fog_colors(x, scale);
        }
    });
    Outcome::KEEP
}

pub fn convert_txst_decal_data_to_fo4_layout(_: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"TXST" {
        return Outcome::KEEP;
    }
    edit(c, |f| {
        let Some(s) = f.iter_mut().find(|e| e.is(b"DODT")).and_then(raw_mut).filter(|b| b.len() == 28) else { return };
        *s = fo4_decal_data(s);
    });
    Outcome::KEEP
}

/// FO76 decal flags share FO4's low four and are kept as authored: a decal without
/// No Subtextures (0x08) draws one quadrant of a 2x2 sheet (DecalPipeArrow01: four arrows when forced).
fn fo4_decal_data(s: &[u8]) -> Vec<u8> {
    let mut t = vec![0u8; 36];
    t[..20].copy_from_slice(&s[..20]);
    t[20..24].copy_from_slice(&1.0f32.to_le_bytes());
    t[24..28].copy_from_slice(&s[20..24]);
    t[28] = s[26];
    // FO76's Multiplicative Blending (0x10) draws its terrain decals (LandscapeDirtGravel01_DLC04) dark and unblended in FO4.
    t[29] = s[24] & 0x0F;
    t[30..32].copy_from_slice(&127u16.to_le_bytes());
    t[32..35].fill(255);
    t
}

pub fn convert_or_drop_cell_combined_reference_index(_: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"CELL" || !c.rec.subs.iter().any(|s| s.sig == *b"XCRI") {
        return Outcome::KEEP;
    }
    edit(c, |f| {
        f.retain_mut(|e| {
            if !e.is(b"XCRI") {
                return true;
            }
            match raw(e).and_then(esp_authoring_core::xcri::decode_fo76).and_then(|t| esp_authoring_core::xcri::encode_fo4(&t)) {
                Some(data) => {
                    *e = Entry::bytes(b"XCRI", &data);
                    true
                }
                None => false,
            }
        });
    });
    Outcome::KEEP
}

pub fn translate_weather_volumetric_lighting(_: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"WTHR" {
        return Outcome::KEEP;
    }
    if c.rec.subs.iter().any(|s| s.sig == *b"WGDR") {
        edit(c, |f| f.retain(|e| !e.is(b"HNAM")));
    } else if let Some(s) = c.rec.subs.iter_mut().find(|s| s.sig == *b"HNAM") {
        s.sig = *b"WGDR";
    }
    Outcome::KEEP
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum GodRayProfile {
    None,
    Clear,
    Fog,
    Misty,
    Rain,
    Overcast,
    Radstorm,
    Dusty,
}

fn god_ray_profile(eid: &str) -> GodRayProfile {
    let any = |needles: &[&str]| needles.iter().any(|n| eid.contains(n));
    if eid.contains("off") {
        GodRayProfile::None
    } else if any(&["radstorm", "nuke", "nukastorm", "corrupt"]) {
        GodRayProfile::Radstorm
    } else if any(&["ash", "desert", "sand", "outwaste"]) {
        GodRayProfile::Dusty
    } else if any(&["mistyrainy", "rain", "thunderstorm"]) {
        GodRayProfile::Rain
    } else if any(&["fog", "flooded"]) {
        GodRayProfile::Fog
    } else if any(&["misty", "pollen", "mothman"]) {
        GodRayProfile::Misty
    } else if any(&["clear", "fireworks", "fallfoliage", "bigbloom", "aurora"]) {
        GodRayProfile::Clear
    } else if any(&["overcast", "storm", "snow"]) {
        GodRayProfile::Overcast
    } else {
        GodRayProfile::None
    }
}

pub fn god_ray_donor(eid: &str) -> u32 {
    const NONE: u32 = 0x001B_40E8;
    let eid = eid.to_ascii_lowercase();
    let any = |needles: &[&str]| needles.iter().any(|n| eid.contains(n));
    let time = if eid.contains("night") {
        3
    } else if any(&["dawn", "sunrise"]) {
        0
    } else if any(&["dusk", "sunset", "dim"]) {
        2
    } else {
        1
    };
    let row: [u32; 4] = match god_ray_profile(&eid) {
        GodRayProfile::None => [NONE; 4],
        // FO4's clear rays wash a wide grey lobe over the sunward view; FO76's clear rays hug the sun disc (phase 0.985+).
        GodRayProfile::Clear if eid.contains("clear") => [0x001C_855C, 0x001C_855D, 0x001C_855E, NONE],
        GodRayProfile::Clear => [0x0021_6A93, 0x0021_6A92, 0x0021_6A94, NONE],
        GodRayProfile::Fog => [0x0021_8FA0, 0x0021_8FA4, 0x0021_8FA1, 0x001C_C192],
        GodRayProfile::Misty => [0x0021_6A88, 0x0021_6A84, 0x001C_C191, 0x001C_C192],
        GodRayProfile::Rain => [0x0021_15D0, 0x001C_D09F, 0x0021_15D1, 0x001C_C192],
        GodRayProfile::Overcast => [0x001C_855C, 0x001C_855D, 0x001C_855E, NONE],
        GodRayProfile::Radstorm => [0x001F_495D, 0x0022_4A94, 0x0022_4591, 0x0022_458F],
        GodRayProfile::Dusty => [0x001F_61AB, 0x001F_61AD, 0x001F_61AE, 0x001F_61AC],
    };
    row[time]
}

fn weather_visual_effect_donor(eid: &str) -> Option<u32> {
    match god_ray_profile(&eid.to_ascii_lowercase()) {
        GodRayProfile::Clear | GodRayProfile::Fog | GodRayProfile::Misty | GodRayProfile::Rain => Some(FO4_GDRY_RFCT_CAMERA_MIST),
        GodRayProfile::Dusty => Some(FO4_RFCT_CAMERA_DUST),
        GodRayProfile::None | GodRayProfile::Overcast | GodRayProfile::Radstorm => None,
    }
}

pub fn translate_weather_visual_effect(world: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"WTHR" {
        return Outcome::KEEP;
    }
    let Some(donor) = eid(c).as_deref().and_then(weather_visual_effect_donor) else { return Outcome::KEEP };
    let effect = Entry::fk(b"NNAM", key(world, FO4_MASTER, donor));
    edit(c, |f| {
        if let Some(e) = f.iter_mut().find(|e| e.is(b"NNAM")) {
            if e.kind == Kind::None {
                *e = effect;
            }
            return;
        }
        let at = f.iter().position(|e| e.is(b"MNAM")).map_or(f.len(), |i| i + 1);
        f.insert(at, effect);
    });
    Outcome::KEEP
}

const RDOT_ROW: usize = 74;
const FO4_RDOT_ROW: usize = 52;

/// FO76 `RDOT` (74-byte object rows + optional 2-byte trailing unknowns, the decoder's `Hand`) becomes FO4's
/// 52-byte rows, written `Fitted`; rows without an object FO4 can place (FO76 regions mostly list PKIN) and
/// anything not hand-decoded drop, and an emptied `RDOT` takes its `RDAT` header with it.
pub fn convert_or_drop_region_objects(world: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"REGN" || !c.rec.subs.iter().any(|s| s.sig == *b"RDOT") {
        return Outcome::KEEP;
    }
    let placeable = |k: FormKey| world.sig_of(k).is_some_and(|s| FO4_RDOT_OBJECT_SIGS.contains(&s));
    edit(c, |f| fit_region_objects(f, placeable));
    Outcome::KEEP
}

const FO4_RDOT_OBJECT_SIGS: &[[u8; 4]] = &[*b"FLOR", *b"LTEX", *b"MSTT", *b"SCOL", *b"STAT", *b"TREE"];

fn fit_region_objects(f: &mut Vec<Entry>, placeable: impl Fn(FormKey) -> bool) {
    let mut out: Vec<Entry> = Vec::with_capacity(f.len());
    for e in f.drain(..) {
        if !e.is(b"RDOT") {
            out.push(e);
            continue;
        }
        match (e.kind == Kind::Hand(Hand::RegnRdot)).then(|| fo4_rdot(&e, &placeable)).flatten() {
            Some(fitted) => out.push(fitted),
            None if out.last().is_some_and(|p| p.is(b"RDAT")) => {
                out.pop();
            }
            None => {}
        }
    }
    *f = out;
}

fn fo4_rdot(e: &Entry, placeable: &impl Fn(FormKey) -> bool) -> Option<Entry> {
    let d = &e.data;
    let (count, trailing) = if d.len().is_multiple_of(RDOT_ROW) {
        (d.len() / RDOT_ROW, None)
    } else if d.len().is_multiple_of(RDOT_ROW + 2) {
        (d.len() / (RDOT_ROW + 2), Some(d.len() / (RDOT_ROW + 2) * RDOT_ROW))
    } else {
        return None;
    };
    let mut out = Entry { sig: e.sig, data: Vec::with_capacity(count * FO4_RDOT_ROW), kind: Kind::Fitted, sites: Vec::new() };
    for r in 0..count {
        let row = &d[r * RDOT_ROW..(r + 1) * RDOT_ROW];
        let object = e.sites.iter().find_map(|(off, s)| match s {
            SiteKind::FormRef(k) if *off as usize == r * RDOT_ROW + 68 && k.local != 0 && placeable(*k) => Some(*k),
            _ => None,
        });
        let Some(object) = object else { continue };
        let radius = f32::from_le_bytes(row[44..48].try_into().unwrap());
        let radius = if radius.is_finite() { radius.round().clamp(0.0, u16::MAX as f32) as u16 } else { 0 }.to_le_bytes();
        let unknown_2 = trailing.map_or([0, 0], |s| [d[s + r * 2], d[s + r * 2 + 1]]);
        out.sites.push((out.data.len() as u32, SiteKind::FormRef(object)));
        out.data.extend_from_slice(&(object.local & 0x00FF_FFFF).to_le_bytes());
        for part in [&row[72..74], &unknown_2[..], &row[12..16], &row[64..68], &radius[..], &radius[..], &row[48..56], &row[4..12], &row[16..20], &row[56..64], &row[0..4]] {
            out.data.extend_from_slice(part);
        }
    }
    (!out.data.is_empty()).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_translate::site::FormKey;

    fn hdr(fog_scale: f32, sky_illuminance: f32) -> Vec<u8> {
        let mut d = vec![0u8; 52];
        d[IMGS_HDR_SKY_ILLUMINANCE_OFFSET..IMGS_HDR_SKY_ILLUMINANCE_OFFSET + 4].copy_from_slice(&sky_illuminance.to_le_bytes());
        d[IMGS_HDR_FOG_SCALE_OFFSET..IMGS_HDR_FOG_SCALE_OFFSET + 4].copy_from_slice(&fog_scale.to_le_bytes());
        d
    }

    fn xcll_with_inherits(inherit: u32) -> Vec<u8> {
        let mut x = vec![0u8; 136];
        x[XCLL_INHERITS_OFFSET..XCLL_INHERITS_OFFSET + 4].copy_from_slice(&inherit.to_le_bytes());
        for o in XCLL_FOG_COLOR_SCALE_OFFSETS {
            x[o..o + 4].copy_from_slice(&1.0f32.to_le_bytes());
        }
        x
    }

    fn fog_scale_at(x: &[u8], o: usize) -> f32 {
        f32::from_le_bytes(x[o..o + 4].try_into().unwrap())
    }

    #[test]
    fn imagespace_fog_scale_dims_fog_colour_but_never_brightens_it() {
        let dim = imagespace_fog_color_scale(&hdr(0.01, 100.0)).unwrap();
        assert!((dim - 0.1847).abs() < 0.001, "{dim}");
        assert_eq!(imagespace_fog_color_scale(&hdr(1.0, 100.0)), None);
        assert_eq!(imagespace_fog_color_scale(&hdr(0.0, 100.0)), Some(0.0));
        assert_eq!(imagespace_fog_color_scale(&hdr(f32::NAN, 100.0)), None);
        assert_eq!(imagespace_fog_color_scale(&[0; 8]), None);
    }

    #[test]
    fn unset_ambient_sides_take_the_ambient_colour() {
        let cell = |ambient: [u8; 3], side: [u8; 4], templated: bool| {
            let mut x = xcll_with_inherits(0);
            x[..3].copy_from_slice(&ambient);
            x[XCLL_DIRECTIONAL_AMBIENT_RANGE].chunks_exact_mut(4).for_each(|s| s.copy_from_slice(&side));
            light_unset_sides_with_ambient(&mut x, templated);
            x[XCLL_DIRECTIONAL_AMBIENT_RANGE].to_vec()
        };
        assert_eq!(cell([0x1E, 0x27, 0x2D], [0xFF, 0xFF, 0xFF, 0], false), [0x1E, 0x27, 0x2D, 0].repeat(6), "a university hall");
        assert_eq!(cell([0; 3], [0xFF, 0xFF, 0xFF, 0], false), [0x28, 0x24, 0x17, 0].repeat(6), "no ambient either");
        assert_eq!(cell([0; 3], [0xFF, 0xFF, 0xFF, 0], true), [0; 24], "dark enough to take the template's");
        assert_eq!(cell([0x1E, 0x27, 0x2D], [9, 8, 7, 0], false), [9, 8, 7, 0].repeat(6), "authored sides");
    }

    #[test]
    fn fog_scale_writes_every_colour_scale_and_spares_inherited_colour() {
        let mut own = xcll_with_inherits(0);
        scale_fog_colors(&mut own, 0.5);
        assert!(XCLL_FOG_COLOR_SCALE_OFFSETS.iter().all(|o| fog_scale_at(&own, *o) == 0.5));

        let mut inherited = xcll_with_inherits(FO4_CELL_FOG_COLOR_INHERIT_BIT);
        scale_fog_colors(&mut inherited, 0.5);
        assert_eq!(fog_scale_at(&inherited, XCLL_FOG_COLOR_SCALE_OFFSETS[0]), 1.0);

        let mut short = vec![0u8; 92];
        scale_fog_colors(&mut short, 0.5);
        assert_eq!(short, vec![0u8; 92]);
    }

    #[test]
    fn a_cell_reads_its_imagespace_hdr_from_enam_or_fnam() {
        use conv_core::plugin::{Plugin, Rec, Sub};
        use conv_translate::world::RunConfig;
        let rec = |sig: &[u8; 4], id: u32, field: &[u8; 4], data: Vec<u8>| Rec { sig: *sig, form_id: id, flags: 0, version_control: 0, form_version: 0, version2: 0, subs: vec![Sub { sig: *field, data }] };
        let source = Plugin::from_records(
            "SeventySix.esm",
            &[],
            &[
                rec(b"IMGS", 0x900, b"ENAM", hdr(0.01, 100.0)),
                rec(b"IMGS", 0x901, b"FNAM", hdr(0.09, 100.0)),
                rec(b"CELL", 0xA00, b"XCIM", 0x900u32.to_le_bytes().to_vec()),
                rec(b"CELL", 0xA01, b"XCIM", 0x901u32.to_le_bytes().to_vec()),
                rec(b"CELL", 0xA02, b"DATA", vec![1]),
            ],
        )
        .unwrap();
        let config = RunConfig { source_game: "fo76".into(), target_game: "fo4".into(), output_plugin: "SeventySix.esm".into(), target_localized: true };
        let world = World::new(config, std::sync::Arc::new(source), false, Default::default(), Vec::new(), Vec::new()).unwrap();
        assert_eq!(source_cell_imagespace_hdr(&world, 0xA00), Some(hdr(0.01, 100.0)));
        assert_eq!(source_cell_imagespace_hdr(&world, 0xA01), Some(hdr(0.09, 100.0)));
        assert_eq!(source_cell_imagespace_hdr(&world, 0xA02), None);
    }

    #[test]
    fn decal_flags_keep_subtextures_unless_fo76_sets_no_subtextures() {
        let mut s = vec![0u8; 28];
        s[20..24].copy_from_slice(&1.0f32.to_le_bytes());
        s[24] = 0xF0;
        s[26] = 72;
        let t = fo4_decal_data(&s);
        assert_eq!((t.len(), t[28], t[29]), (36, 72, 0));
        s[24] = 0xFA;
        assert_eq!(fo4_decal_data(&s)[29], 0x0A);
    }

    #[test]
    fn rdot_rows_become_fo4_rows_and_null_objects_drop() {
        let mut d = vec![0u8; 2 * (RDOT_ROW + 2)];
        d[44..48].copy_from_slice(&50.4f32.to_le_bytes());
        d[64..68].copy_from_slice(&[1, 2, 3, 4]);
        d[72..74].copy_from_slice(&[0xFF, 0xFF]);
        d[2 * RDOT_ROW..2 * RDOT_ROW + 2].copy_from_slice(&[7, 8]);
        let key = FormKey { plugin: 0, local: 0x15638 };
        let e = Entry { sig: *b"RDOT", data: d, kind: Kind::Hand(Hand::RegnRdot), sites: vec![(68, SiteKind::FormRef(key))] };
        let out = fo4_rdot(&e, &|_| true).unwrap();
        assert_eq!(out.data.len(), FO4_RDOT_ROW);
        assert_eq!(out.sites, vec![(0, SiteKind::FormRef(key))]);
        assert_eq!(&out.data[4..8], &[0xFF, 0xFF, 7, 8]);
        assert_eq!(&out.data[12..20], &[1, 2, 3, 4, 50, 0, 50, 0]);
        assert_eq!(fo76_map_marker_type_to_fo4(2), 3);
    }

    #[test]
    fn unplaceable_rdot_rows_drop_and_an_empty_rdot_takes_its_rdat() {
        let (stat, pkin) = (FormKey { plugin: 0, local: 0x100 }, FormKey { plugin: 0, local: 0x200 });
        let rdot = |keys: &[FormKey]| Entry {
            sig: *b"RDOT",
            data: vec![0u8; keys.len() * RDOT_ROW],
            kind: Kind::Hand(Hand::RegnRdot),
            sites: keys.iter().enumerate().map(|(r, k)| ((r * RDOT_ROW + 68) as u32, SiteKind::FormRef(*k))).collect(),
        };
        let plain = |sig: &[u8; 4]| Entry { sig: *sig, data: vec![2, 0, 0, 0], kind: Kind::Bytes, sites: Vec::new() };
        let mut f = vec![plain(b"EDID"), plain(b"RDAT"), rdot(&[pkin, stat]), plain(b"RDAT"), rdot(&[pkin]), plain(b"RDAT"), plain(b"RDMO")];
        fit_region_objects(&mut f, |k| k == stat);
        assert_eq!(f.iter().map(|e| e.sig).collect::<Vec<_>>(), [*b"EDID", *b"RDAT", *b"RDOT", *b"RDAT", *b"RDMO"]);
        assert_eq!(f[2].data.len(), FO4_RDOT_ROW);
        assert_eq!(f[2].sites, vec![(0, SiteKind::FormRef(stat))]);
    }
}
