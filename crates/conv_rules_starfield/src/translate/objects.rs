//! Leveled lists, vendors, moveable statics, keywords, `LIGH.DAT2`, `GRAS.DNAM`, and the WWise/reflection records whose
//! FO4 subrecords come from vanilla Fallout4.esm values.

use conv_rules_fo76::translate::fields::{edit, Entry, V};
use conv_translate::default::Kind;
use conv_translate::driver::mapper::Mapper;
use conv_translate::driver::Cand;
use conv_translate::world::{Decision, Outcome, World};

use super::util::{f32_at, u32_at, set_bytes, set_int, STARFIELD_METERS_TO_FO4_UNITS};
use super::weapons::{source_edid, COMPONENTS_DROPPED};

/// Calculate from all levels, for each item in count, use all.
const FO4_LEVELED_LIST_FLAGS: u64 = 0x07;
const VENV_LEN: usize = 12;
const MSTT_HIDDEN_FROM_LOCAL_MAP: u32 = 0x0000_0200;

pub fn normalize_leveled_and_faction(_: &World, c: &mut Cand) -> Outcome {
    let sig = c.rec.sig;
    let flags = c.rec.flags;
    match &sig {
        b"LVLI" | b"LVLN" | b"FACT" | b"MSTT" | b"KYWD" => {}
        _ => return Outcome::KEEP,
    }
    edit(c, |entries| match &sig {
        b"LVLI" | b"LVLN" => {
            for e in entries.iter_mut() {
                match (&e.sig, e.v()) {
                    (b"LVLD", V::Float(chance_none)) => *e = Entry::uint(b"LVLD", chance_none.round().clamp(0.0, 100.0) as u32),
                    (b"LVLF", V::Uint(f)) => set_int(e, f & FO4_LEVELED_LIST_FLAGS),
                    _ => {}
                }
            }
        }
        // Starfield's radius is a metre float where FO4 has a u16 and two unused bytes.
        b"FACT" => {
            for b in entries.iter_mut().filter(|e| e.is(b"VENV")).filter_map(|e| e.raw_mut()).filter(|b| b.len() == VENV_LEN) {
                let units = (f32_at(b, 4) * STARFIELD_METERS_TO_FO4_UNITS).round().clamp(0.0, u16::MAX as f32) as u16;
                b[4..6].copy_from_slice(&units.to_le_bytes());
                b[6..8].fill(0);
            }
        }
        // Starfield DATA is mass-override flags; FO4's is the On Local Map bool, which vanilla never
        // sets alongside the Hidden From Local Map header flag.
        b"MSTT" => {
            let on_local_map = u32::from(flags & MSTT_HIDDEN_FROM_LOCAL_MAP == 0);
            for e in entries.iter_mut().filter(|e| e.is(b"DATA")) {
                *e = Entry::uint(b"DATA", on_local_map);
            }
        }
        // FO4 reads DATA as an AORU too, but Starfield's rules are outside the record fence.
        _ => entries.retain(|e| !e.is(b"DATA")),
    });
    Outcome::KEEP
}

/// Starfield 12-byte (FormID, u32, 4 bytes) rows whose FO4 subrecord is 8-byte (FormID, u32) rows.
const KEYED_ROWS: &[(&[u8; 4], &[u8; 4])] = &[(b"LVLI", b"LLKC"), (b"MISC", b"CVPA")];
const STARFIELD_KEYED_ROW: usize = 12;

/// Runs after allocation: LVLI `LLKC` (filter keyword, chance) and MISC `CVPA` (component, count) in FO4's 8-byte rows,
/// the FormID resolved through the mapper (a `CVPA` row's Starfield `IRES` maps to its seeded CMPO,
/// [`super::resources`]). A row left unresolved goes (a `CVPA` one counted as [`COMPONENTS_DROPPED`]); a subrecord left
/// without rows goes.
pub fn fo4_keyed_rows(w: &World, mapper: &mut Mapper, c: &mut Cand) -> Outcome {
    let Some(&(_, sub)) = KEYED_ROWS.iter().find(|(rec, _)| **rec == c.rec.sig) else { return Outcome::KEEP };
    let components = sub == b"CVPA";
    let o = &mapper.state.options;
    let mut unmatched = Vec::new();
    let mut at = 0;
    while at < c.rec.subs.len() {
        if c.rec.subs[at].sig != *sub || !c.kinds[at].is_bytes() || !c.rec.subs[at].data.len().is_multiple_of(STARFIELD_KEYED_ROW) {
            at += 1;
            continue;
        }
        let rows: Vec<u8> = c.rec.subs[at]
            .data
            .chunks_exact(STARFIELD_KEYED_ROW)
            .filter_map(|row| {
                let source = o.source_key(u32::from_le_bytes(row[0..4].try_into().unwrap()))?;
                let target = mapper.lookup(source).or_else(|| o.target_masters.contains(&source.plugin).then_some(source));
                if target.is_none() && components {
                    let resource = source_edid(w, source);
                    unmatched.push(if resource.is_empty() { format!("{:06X}", source.local) } else { resource });
                }
                let target = target?;
                Some([o.target_raw(target)?.to_le_bytes(), row[4..8].try_into().unwrap()].concat())
            })
            .flatten()
            .collect();
        if rows.is_empty() {
            c.rec.remove_sub(at);
            c.kinds.remove(at);
            continue;
        }
        c.rec.replace_data(at, rows);
        c.kinds[at] = Kind::Fitted;
        at += 1;
    }
    if !unmatched.is_empty() {
        c.decisions.push(Decision { kind: COMPONENTS_DROPPED, message: unmatched.join(", ") });
    }
    Outcome::KEEP
}

const STARFIELD_DAT2_LEN: usize = 76;
const SHARED_LIGHT_FLAGS: u16 = 0x0003;
const SF_OFF_BY_DEFAULT: u16 = 0x0010;
const SF_DISABLE_SPECULAR: u16 = 0x0020;
const SF_DISABLE_DISTANCE_ATTENUATION: u16 = 0x0040;
const SF_SHADOW_SPOTLIGHT: u8 = 1;
const SF_NON_SHADOW_SPOTLIGHT: u8 = 2;
/// `normalize_light_radii`'s ceiling; one vanilla shadow light exceeds 1024, the shadow-caster cap.
const FO4_MAX_RADIUS: f32 = 2048.0;
const FO4_MAX_SHADOW_CASTER_RADIUS: f32 = 1024.0;
/// The smallest near clip vanilla ships (174 of 801 lights); Starfield's 0.001 m starves shadow depth.
const FO4_MIN_NEAR_CLIP: f32 = 1.0;
const FO4_DEFAULT_SCALAR: f32 = 1.0;
const FO4_DEFAULT_EXPONENT: f32 = 2.0;
const FO4_DEFAULT_FADE: f32 = 1.0;

/// `LIGH.DAT2` (76 bytes, metres, lumens) as FO4's 64-byte `DATA` plus `FNAM` 1.0. The lumens stay in
/// FO4's item `Value` slot for `fixups::normalize_light_radii`, which derives the radius from them.

/// Starfield `LGTM.DATA` and CELL `XCLL` are FO4's 136-byte lighting without the 32-byte directional ambient block at
/// [`FO4_AMBIENT_BLOCK`], plus four trailing bytes FO4 has no slot for.
const STARFIELD_LIGHTING_LEN: usize = 108;
const FO4_LIGHTING_LEN: usize = 136;
const FO4_AMBIENT_BLOCK: std::ops::Range<usize> = 40..72;
/// FO4 offsets of fog near/far, fog clip, light fade begin/end, near height mid/range, far height mid/range: metres in Starfield.
const LIGHTING_DISTANCE_OFFSETS: [usize; 9] = [12, 16, 32, 80, 84, 92, 96, 128, 132];
const LIGHTING_INHERITS_OFFSET: usize = 88;
/// The inherit flags vanilla FO4 cells use; the height-fog bits above them are Starfield's.
const FO4_LIGHTING_INHERITS: u32 = 0x7FF;
/// Median light fade of vanilla FO4's lighting templates. Zero would fade every light out at the camera.
const FO4_LIGHT_FADE: (f32, f32) = (12_000.0, 13_000.0);
/// The height range of vanilla FO4 lighting that uses no height fog.
const FO4_UNUSED_HEIGHT_RANGE: f32 = 10_000.0;
/// Vanilla FO4 `DefaultLightingTemplate`: ambient colour, then +X -X +Y -Y +Z -Z.
const FO4_DEFAULT_AMBIENT: [u8; 3] = [0x28, 0x24, 0x17];
const FO4_DEFAULT_DIRECTIONAL_AMBIENT: [[u8; 3]; 6] = [[0x26, 0x24, 0x1E], [0x21, 0x20, 0x18], [0x24, 0x23, 0x1C], [0x24, 0x23, 0x1C], [0x11, 0x11, 0x0D], [0x36, 0x34, 0x29]];

/// A Starfield lighting struct in FO4's layout. Starfield lights a room's ambient from probes, so its own ambient is
/// often black (and its templates' `DALC` plain white); FO4's default stands in for a black one.
fn fo4_lighting(source: &[u8]) -> Vec<u8> {
    let cut = FO4_AMBIENT_BLOCK.start;
    let mut d = vec![0u8; FO4_LIGHTING_LEN];
    d[..cut].copy_from_slice(&source[..cut]);
    d[FO4_AMBIENT_BLOCK.end..].copy_from_slice(&source[cut..cut + FO4_LIGHTING_LEN - FO4_AMBIENT_BLOCK.end]);
    let mut put = |at: usize, v: &[u8]| d[at..at + v.len()].copy_from_slice(v);
    let ambient: [u8; 3] = source[..3].try_into().unwrap();
    let directional = if ambient == [0; 3] {
        put(0, &FO4_DEFAULT_AMBIENT);
        FO4_DEFAULT_DIRECTIONAL_AMBIENT
    } else {
        [ambient; 6]
    };
    for (i, color) in directional.iter().enumerate() {
        put(cut + i * 4, color);
    }
    put(cut + 28, &1.0f32.to_le_bytes());
    let source_f32 = |fo4_offset: usize| f32_at(source, if fo4_offset < cut { fo4_offset } else { fo4_offset - FO4_AMBIENT_BLOCK.len() });
    for at in LIGHTING_DISTANCE_OFFSETS {
        put(at, &(source_f32(at) * STARFIELD_METERS_TO_FO4_UNITS).to_le_bytes());
    }
    if source_f32(84) <= 0.0 {
        put(80, &FO4_LIGHT_FADE.0.to_le_bytes());
        put(84, &FO4_LIGHT_FADE.1.to_le_bytes());
    }
    if source_f32(96) <= 0.0 {
        // No height fog: the upper band repeats the fog itself.
        put(100, &source[8..12]);
        put(104, &source[cut..cut + 4]);
        for at in [108, 112, 116, 120, 124] {
            put(at, &1.0f32.to_le_bytes());
        }
        for (mid, range) in [(92, 96), (128, 132)] {
            put(mid, &0.0f32.to_le_bytes());
            put(range, &FO4_UNUSED_HEIGHT_RANGE.to_le_bytes());
        }
    }
    d
}

fn normalize_lighting(sig: &[u8; 4], entries: &mut Vec<Entry>) {
    let field = if sig == b"LGTM" { b"DATA" } else { b"XCLL" };
    let Some(at) = entries.iter().position(|e| e.is(field) && e.raw().is_some_and(|b| b.len() == STARFIELD_LIGHTING_LEN)) else { return };
    let mut d = fo4_lighting(&entries[at].data);
    if sig == b"LGTM" {
        d[LIGHTING_INHERITS_OFFSET..LIGHTING_INHERITS_OFFSET + 4].fill(0);
        entries.retain(|e| !e.is(b"DALC"));
        let at = entries.iter().position(|e| e.is(field)).unwrap();
        entries.insert(at + 1, Entry { kind: Kind::Fitted, ..Entry::bytes(b"DALC", &d[FO4_AMBIENT_BLOCK]) });
        entries[at] = Entry { kind: Kind::Fitted, ..Entry::bytes(field, &d) };
        return;
    }
    let has_template = entries.iter().any(|e| e.is(b"LTMP") && e.data.iter().any(|b| *b != 0));
    let inherits = if has_template { u32_at(&d, LIGHTING_INHERITS_OFFSET) & FO4_LIGHTING_INHERITS } else { 0 };
    d[LIGHTING_INHERITS_OFFSET..LIGHTING_INHERITS_OFFSET + 4].copy_from_slice(&inherits.to_le_bytes());
    entries[at] = Entry { kind: Kind::Fitted, ..Entry::bytes(field, &d) };
}

pub fn normalize_light(_: &World, c: &mut Cand) -> Outcome {
    if matches!(&c.rec.sig, b"LGTM" | b"CELL") {
        let sig = c.rec.sig;
        edit(c, |entries| normalize_lighting(&sig, entries));
        return Outcome::KEEP;
    }
    if c.rec.sig != *b"LIGH" {
        return Outcome::KEEP;
    }
    edit(c, |entries| {
        let Some(at) = entries.iter().position(|e| e.is(b"DAT2")) else { return };
        let Some(dat2) = entries[at].raw().filter(|b| b.len() == STARFIELD_DAT2_LEN) else { return };
        entries[at] = Entry::bytes(b"DATA", &fo4_light_data(dat2));
        entries.insert(at + 1, Entry { sig: *b"FNAM", data: FO4_DEFAULT_FADE.to_le_bytes().to_vec(), kind: Kind::Float, sites: Vec::new() });
    });
    Outcome::KEEP
}

fn fo4_light_data(s: &[u8]) -> Vec<u8> {
    let float = |off: usize| f32_at(s, off);
    let flags = u16::from_le_bytes([s[12], s[13]]);
    let lumens = u32::from_le_bytes(s[52..56].try_into().unwrap());
    let light_type = s[56];
    let max_radius = if light_type == SF_SHADOW_SPOTLIGHT { FO4_MAX_SHADOW_CASTER_RADIUS } else { FO4_MAX_RADIUS };
    // Without distance attenuation a light already stays bright to its radius, like every FO4 light.
    let reach_lumens = if flags & SF_DISABLE_DISTANCE_ATTENUATION == 0 { lumens } else { 0 };
    let mut d = Vec::with_capacity(64);
    d.extend_from_slice(&s[0..4]);
    d.extend_from_slice(&((float(4) * STARFIELD_METERS_TO_FO4_UNITS).min(max_radius).round() as u32).to_le_bytes());
    d.extend_from_slice(&s[8..11]);
    d.push(0);
    d.extend_from_slice(&fo4_light_flags(flags, light_type, s[57]).to_le_bytes());
    // Falloff exponent and FOV.
    d.extend_from_slice(&s[16..24]);
    d.extend_from_slice(&(float(24) * STARFIELD_METERS_TO_FO4_UNITS).max(FO4_MIN_NEAR_CLIP).to_le_bytes());
    // Flicker period and intensity amplitude; movement is a distance.
    d.extend_from_slice(&s[28..36]);
    for v in [float(36) * STARFIELD_METERS_TO_FO4_UNITS, 0.0, FO4_DEFAULT_SCALAR, FO4_DEFAULT_EXPONENT, 0.0] {
        d.extend_from_slice(&v.to_le_bytes());
    }
    d.extend_from_slice(&reach_lumens.to_le_bytes());
    d.extend_from_slice(&0f32.to_le_bytes());
    d
}

/// Starfield-only bits are dropped; omni lights cast no shadow in Starfield.
fn fo4_light_flags(flags: u16, light_type: u8, flicker_effect: u8) -> u32 {
    let mut fo4 = u32::from(flags & SHARED_LIGHT_FLAGS);
    if flags & SF_OFF_BY_DEFAULT != 0 {
        fo4 |= 0x0020;
    }
    if flags & SF_DISABLE_SPECULAR != 0 {
        fo4 |= 0x8000;
    }
    fo4 |= match light_type {
        SF_SHADOW_SPOTLIGHT => 0x0400,
        SF_NON_SHADOW_SPOTLIGHT => 0x4000,
        _ => 0,
    };
    fo4 |= match flicker_effect {
        1 => 0x0008,
        2 => 0x0080,
        _ => 0,
    };
    fo4
}

const STARFIELD_GRAS_DNAM_LEN: usize = 38;
/// Vertex Lighting, Uniform Scaling, Fit to Slope; Starfield adds Apply Between.
const GRAS_FO4_FLAG_MASK: u8 = 0x07;
const APPLY_BETWEEN: u8 = 0x08;
/// Fallout4.esm GRAS split 10/10 between 16 and 32; 32 is the CK default.
const FO4_POSITION_RANGE: f32 = 32.0;

/// `GRAS.DNAM` (38 bytes) → FO4 `DATA` (32 bytes).
pub fn normalize_grass(_: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"GRAS" {
        return Outcome::KEEP;
    }
    edit(c, |entries| {
        for e in entries.iter_mut().filter(|e| e.is(b"DNAM")) {
            let Some(data) = e.raw().filter(|b| b.len() == STARFIELD_GRAS_DNAM_LEN).map(fo4_grass_data) else { continue };
            e.sig = *b"DATA";
            set_bytes(e, data);
        }
    });
    Outcome::KEEP
}

fn fo4_grass_data(dnam: &[u8]) -> Vec<u8> {
    let (max_density, min_slope, max_slope, flags) = (dnam[28], dnam[29], dnam[30], dnam[31]);
    let (units, kind) = units_from_water(f32_at(dnam, 20), f32_at(dnam, 24), flags & APPLY_BETWEEN != 0);
    let mut d = vec![max_density, min_slope, max_slope, 0];
    d.extend_from_slice(&units.to_le_bytes());
    d.extend_from_slice(&[0, 0]);
    d.extend_from_slice(&kind.to_le_bytes());
    // FO4's Wave Period (waves per minute) is Starfield's Wind Frequency; both default to 10.
    for v in [FO4_POSITION_RANGE, f32_at(dnam, 8), f32_at(dnam, 12), f32_at(dnam, 16)] {
        d.extend_from_slice(&v.to_le_bytes());
    }
    d.extend_from_slice(&[flags & GRAS_FO4_FLAG_MASK, 0, 0, 0]);
    d
}

/// Starfield clamps above and/or below the water line (FLT_MAX = off), Apply Between keeps the band
/// between them; FO4 has one distance and a direction, so a two-sided band keeps the enclosing rule.
fn units_from_water(above: f32, below: f32, apply_between: bool) -> (u16, u32) {
    let clamp = |m: f32| (m < f32::MAX).then(|| (m * STARFIELD_METERS_TO_FO4_UNITS).round().clamp(0.0, f32::from(u16::MAX)) as u16);
    match (clamp(above), clamp(below), apply_between) {
        (None, None, _) => (u16::MAX, 7),
        (Some(a), None, false) => (a, 0),
        (Some(a), None, true) => (a, 6),
        (None, Some(b), false) => (b, 2),
        (None, Some(b), true) => (b, 7),
        (Some(a), Some(b), false) => (a.min(b), 4),
        (Some(a), Some(b), true) => (a.max(b), 5),
    }
}

/// Fallout4.esm IMGS 0016C4 `DefaultImageSpaceF4`.
const FO4_DEFAULT_HDR: [f32; 9] = [10.0, 0.02, 0.33, 0.1, 10.0, 0.5, 1.0, 1.0, 0.18];
const FO4_DEFAULT_CINEMATIC: [f32; 3] = [1.0, 1.0, 1.0];
const FO4_DEFAULT_TINT: [f32; 4] = [0.0, 1.0, 1.0, 1.0];
/// Strength, distance, range; 62.0 is the unused bytes and sky/blur radius word as read in the
/// 16-byte form; zero vignette radius and strength complete FO4's 24 bytes.
const FO4_DEFAULT_DEPTH_OF_FIELD: [f32; 6] = [1.0, 500.0, 3500.0, 62.0, 0.0, 0.0];

fn floats(values: &[f32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_le_bytes()).collect()
}

/// Starfield RADR (frequency, volume, starts active, no signal static); FO4's leads with a sound-model
/// FormID Starfield has no counterpart for.
const STARFIELD_RADR_LEN: usize = 10;

/// ACTI/TACT `RADR`: a null sound model in front of the Starfield fields, which keep their FO4 order.
pub fn radio_receiver(_: &World, c: &mut Cand) -> Outcome {
    if !matches!(&c.rec.sig, b"ACTI" | b"TACT") {
        return Outcome::KEEP;
    }
    for (sub, kind) in c.rec.subs.iter_mut().zip(&c.kinds) {
        if sub.sig == *b"RADR" && kind.is_bytes() && sub.data.len() == STARFIELD_RADR_LEN {
            sub.data.splice(0..0, [0; 4]);
        }
    }
    Outcome::KEEP
}

/// Appends the FO4 subrecords these records carry as WWise references and reflection blobs.
pub fn normalize_sound_and_image_space(world: &World, c: &mut Cand) -> Outcome {
    let push = |c: &mut Cand, e: Entry| edit(c, |entries| entries.push(e));
    match &c.rec.sig {
        b"REVB" => {
            let data = fo4_reverb_data(&editor_id(c).unwrap_or_default());
            push(c, Entry::bytes(b"DATA", &data));
        }
        // Keywords map to a WWise event; FO4 requires DNAM (an SNDR) and no record names a KSSM, so the
        // `starfield_sounds` phase builds each KSSM once its SNDRs exist.
        b"KSSM" => return Outcome::drop("starfield_kssm_wwise_only", "keyword sound map plays a WWise event; starfield_sounds rebuilds it with its SNDRs"),
        // A Starfield IMAD is one REFL blob with none of FO4's required curves, so the kernel would
        // drop it and leave every CAMS, MGEF, EXPL, HAZD and DFOB reference dangling.
        b"IMAD" => {
            if let Err(blocker) = conv_translate::maps::projection::neutral_imad(world, c) {
                return Outcome { warnings: vec![super::util::warning(blocker)], ..Outcome::KEEP };
            }
        }
        b"IMGS" => {
            for (sig, values) in [(b"HNAM", &FO4_DEFAULT_HDR[..]), (b"CNAM", &FO4_DEFAULT_CINEMATIC[..]), (b"TNAM", &FO4_DEFAULT_TINT[..]), (b"DNAM", &FO4_DEFAULT_DEPTH_OF_FIELD[..])] {
                push(c, Entry::bytes(sig, &floats(values)));
            }
        }
        _ => {}
    }
    Outcome::KEEP
}

pub fn editor_id(c: &Cand) -> Option<String> {
    let d = c.rec.first(b"EDID")?;
    Some(String::from_utf8_lossy(d.split(|&b| b == 0).next().unwrap_or(&[])).into_owned())
}

/// Starfield kept these Fallout4.esm REVB object ids, renamed for the same room: each takes the
/// parameters of the FO4 record with its id (cited per arm).
fn fo4_reverb_data(editor_id: &str) -> [u8; 14] {
    match editor_id {
        // 0C5B6C IntRoomStoneMediumReverb
        "Reverb_C_IntRoomStoneMedium" => reverb(933, 5000, -6, -4, -5, 2, 100, 29, 35, 50, 75),
        // 0E322E, 22D145, 2313D8, 239B34
        "Reverb_B_IntRoomStoneNarrow" | "Reverb_B_IntIndustrialMedium" | "Reverb_B_IntHighTechMedium" | "Reverb_C_IntIndustrialMedium" => reverb(285, 1600, -4, -3, 0, 3, 100, 20, 26, 13, 60),
        // 0E3246, 1E4F32, 2313D7, 238BD6, 23AB4D
        "Reverb_D_IntRoomStoneLarge" | "Reverb_B_IntStoneCaveTunnels" | "Reverb_C_IntHighTechMedium" | "Reverb_D_IntIndustrialLarge" | "Reverb_D_IntHighTechLarge" => reverb(2877, 2994, -3, -4, -7, 0, 100, 35, 47, 83, 83),
        // 1FFC21, 1FFC22
        "Reverb_B_IntGenericMedium" | "Reverb_C_IntGenericMedium" => reverb(1396, 5000, -4, -10, -5, 3, 100, 44, 0, 10, 100),
        // 238A9B IntCaveLargeExtraReverb
        "Reverb_E_IntStoneCaveLarge" => reverb(3710, 2994, -1, -2, -4, 0, 100, 45, 63, 83, 83),
        // 238CD4 IntGenericCReverb
        "Reverb_D_IntGenericLarge" => reverb(2044, 5000, -3, -10, -5, 3, 100, 44, 0, 10, 100),
        // 239E57, 239E62, 239E65
        "Reverb_B_IntFakeBrickMedium" | "Reverb_B_IntFakeMetalMedium" | "Reverb_B_IntFakeWoodMedium" => reverb(100, 1972, -1, -1, 4, 7, 100, 0, 10, 25, 47),
        // 239E58, 239E61, 239E64
        "Reverb_C_IntFakeBrickMedium" | "Reverb_C_IntFakeMetalMedium" | "Reverb_C_IntFakeWoodMedium" => reverb(933, 5000, -3, -1, 1, 0, 64, 14, 16, 100, 100),
        // 239E60 IntFakeMetalLarge
        "Reverb_D_IntFakeMetalLarge" => reverb(1766, 5000, -6, -6, -100, 5, 83, 40, 61, 29, 92),
        // 0C5B6E DefaultReverb (every level -100).
        _ => reverb(100, 20, -100, -100, -100, -100, 10, 0, 0, 100, 100),
    }
}

#[allow(clippy::too_many_arguments)]
fn reverb(decay_ms: u16, hf_ref_hz: u16, room_filter: i8, room_hf_filter: i8, reflections: i8, reverb_amp: i8, decay_hf_ratio: u8, reflect_delay: u8, reverb_delay: u8, diffusion: u8, density: u8) -> [u8; 14] {
    let [d0, d1] = decay_ms.to_le_bytes();
    let [h0, h1] = hf_ref_hz.to_le_bytes();
    [d0, d1, h0, h1, room_filter as u8, room_hf_filter as u8, reflections as u8, reverb_amp as u8, decay_hf_ratio, reflect_delay, reverb_delay, diffusion, density, 0]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::translate::records::tests::cand;

    #[test]
    fn object_records_take_fo4_layouts() {
        let w = crate::translate::tests::world();
        let mut c = cand(b"LVLI", vec![Entry { sig: *b"LVLD", data: 37.6f32.to_le_bytes().to_vec(), kind: Kind::Float, sites: vec![] }, Entry { sig: *b"LVLF", data: vec![0xFF], kind: Kind::Uint(1), sites: vec![] }]);
        normalize_leveled_and_faction(&w, &mut c);
        assert_eq!((c.rec.subs[0].data.clone(), c.kinds[0], c.rec.subs[1].data.clone()), (vec![38, 0, 0, 0], Kind::Uint(4), vec![7]));
        let mut c = cand(b"MSTT", vec![Entry::bytes(b"DATA", &[3])]);
        c.rec.flags = MSTT_HIDDEN_FROM_LOCAL_MAP;
        normalize_leveled_and_faction(&w, &mut c);
        assert_eq!(c.rec.subs[0].data, vec![0, 0, 0, 0]);
        let mut c = cand(b"KYWD", vec![Entry::bytes(b"DATA", &[1; 4]), Entry::bytes(b"CNAM", &[1; 4])]);
        normalize_leveled_and_faction(&w, &mut c);
        assert_eq!(c.rec.subs.len(), 1);
        {
            let w = crate::translate::tests::world();
            let mut radr = [floats(&[96.5, 0.75]), vec![1, 0]].concat();
            let mut c = cand(b"ACTI", vec![Entry::bytes(b"RADR", &radr)]);
            radio_receiver(&w, &mut c);
            radr.splice(0..0, [0; 4]);
            assert_eq!(c.rec.subs[0].data, radr);
        }
        {
            assert_eq!(units_from_water(f32::MAX, f32::MAX, false), (u16::MAX, 7));
            assert_eq!(units_from_water(1.0, f32::MAX, true), (70, 6));
            assert_eq!(units_from_water(1.0, 2.0, false), (70, 4));
            assert_eq!(units_from_water(1.0, 2.0, true), (140, 5));
        }
        {
            let w = crate::translate::tests::world();
            let mut c = cand(b"REVB", vec![Entry::str(b"EDID", "Reverb_D_IntGenericLarge")]);
            normalize_sound_and_image_space(&w, &mut c);
            assert_eq!(c.rec.subs[1].data, reverb(2044, 5000, -3, -10, -5, 3, 100, 44, 0, 10, 100).to_vec());
            let mut c = cand(b"IMAD", vec![Entry::bytes(b"EDID", b"ENV_Hazard_FireImod "), Entry::bytes(b"REFL", &[1; 16])]);
            normalize_sound_and_image_space(&w, &mut c);
            assert!(c.rec.position(b"REFL").is_none());
            assert!(c.rec.position(b"DNAM").is_some(), "FO4's required curves are written");
            let mut c = cand(b"IMGS", vec![]);
            normalize_sound_and_image_space(&w, &mut c);
            assert_eq!(c.rec.subs.iter().map(|s| (s.sig, s.data.len())).collect::<Vec<_>>(), vec![(*b"HNAM", 36), (*b"CNAM", 12), (*b"TNAM", 16), (*b"DNAM", 24)]);
            let mut c = cand(b"KSSM", vec![]);
            assert!(matches!(normalize_sound_and_image_space(&w, &mut c).verdict, conv_translate::world::Verdict::Drop(_)), "a WWise-only KSSM has no FO4 DNAM");
        }
    }

    #[test]
    fn light_dat2_becomes_fo4_data_and_fade() {
        let w = crate::translate::tests::world();
        let mut s = vec![0u8; 76];
        s[4..8].copy_from_slice(&100.0f32.to_le_bytes());
        s[12] = 0x31;
        s[56] = SF_SHADOW_SPOTLIGHT;
        s[52..56].copy_from_slice(&800u32.to_le_bytes());
        let mut c = cand(b"LIGH", vec![Entry::bytes(b"DAT2", &s)]);
        normalize_light(&w, &mut c);
        assert_eq!(c.rec.subs.iter().map(|s| (s.sig, s.data.len())).collect::<Vec<_>>(), vec![(*b"DATA", 64), (*b"FNAM", 4)]);
        let d = &c.rec.subs[0].data;
        assert_eq!(u32::from_le_bytes(d[4..8].try_into().unwrap()), 1024);
        assert_eq!(u32::from_le_bytes(d[12..16].try_into().unwrap()), 0x8000 | 0x0400 | 0x0020 | 1);
        assert_eq!(u32::from_le_bytes(d[56..60].try_into().unwrap()), 800);
    }

    fn starfield_lighting(set: &[(usize, [u8; 4])]) -> Vec<u8> {
        let mut data = vec![0u8; STARFIELD_LIGHTING_LEN];
        for (at, value) in set {
            data[*at..*at + 4].copy_from_slice(value);
        }
        data
    }

    #[test]
    fn lighting_templates_take_the_fo4_layout() {
        let w = crate::translate::tests::world();
        let data = starfield_lighting(&[(8, [1, 2, 3, 0]), (12, 10.0f32.to_le_bytes()), (40, [4, 5, 6, 0]), (44, 0.75f32.to_le_bytes())]);
        let mut c = cand(b"LGTM", vec![Entry::bytes(b"DATA", &data), Entry::bytes(b"DALC", &[255; 24])]);
        normalize_light(&w, &mut c);
        let (d, dalc) = (&c.rec.subs[0].data, &c.rec.subs[1].data);
        assert_eq!((d.len(), f32_at(d, 12), &d[72..76], f32_at(d, 76)), (136, 10.0 * STARFIELD_METERS_TO_FO4_UNITS, &[4u8, 5, 6, 0][..], 0.75));
        assert_eq!((f32_at(d, 80), f32_at(d, 84)), FO4_LIGHT_FADE);
        assert_eq!((&d[100..104], f32_at(d, 112), f32_at(d, 132)), (&[1u8, 2, 3, 0][..], 1.0, FO4_UNUSED_HEIGHT_RANGE));
        assert_eq!((dalc.len(), &dalc[..3], f32_at(dalc, 28)), (32, &FO4_DEFAULT_DIRECTIONAL_AMBIENT[0][..], 1.0), "Starfield's white cube would flood the room");
        assert_eq!(c.kinds, [Kind::Fitted, Kind::Fitted]);
    }

    #[test]
    fn cell_lighting_keeps_its_own_values_and_inherits_only_from_a_template() {
        let w = crate::translate::tests::world();
        let own = starfield_lighting(&[(0, [9, 8, 7, 0]), (56, 0xA_1113u32.to_le_bytes()), (60, 2.0f32.to_le_bytes()), (64, 3.0f32.to_le_bytes()), (68, [7, 7, 7, 0])]);
        let lit = |ltmp: Entry| {
            let mut c = cand(b"CELL", vec![Entry::bytes(b"XCLL", &own), ltmp]);
            normalize_light(&w, &mut c);
            c.rec.subs[0].data.clone()
        };
        let d = lit(Entry::fk(b"LTMP", conv_translate::site::FormKey { plugin: 0, local: 5 }));
        assert_eq!((d.len(), &d[..3], &d[60..63], u32_at(&d, 88)), (136, &[9u8, 8, 7][..], &[9u8, 8, 7][..], 0x113));
        assert_eq!((f32_at(&d, 92), f32_at(&d, 96), &d[100..104]), (2.0 * STARFIELD_METERS_TO_FO4_UNITS, 3.0 * STARFIELD_METERS_TO_FO4_UNITS, &[7u8, 7, 7, 0][..]));
        assert_eq!(u32_at(&lit(Entry::bytes(b"LTMP", &[0; 4])), 88), 0);
    }

    #[test]
    fn keyed_rows_take_fo4_widths_and_lose_unconverted_forms() {
        use conv_translate::driver::mapper::{EidIndex, MapperState};
        use std::sync::Arc;
        let w = crate::translate::tests::world();
        let mut state = MapperState::new(conv_translate::driver::mapper_options(&w), Arc::new(EidIndex::default()));
        let mut map = rustc_hash::FxHashMap::default();
        let fo4 = w.names.get("Fallout4.esm").unwrap();
        state.options.target_masters = vec![fo4];
        map.insert(w.source_key(0xBF54).unwrap(), conv_translate::site::FormKey { plugin: fo4, local: 0x1234 });
        let mut mapper = Mapper { state: &mut state, map: &mut map };
        let row = |form: u32, n: u32| [form.to_le_bytes(), n.to_le_bytes(), [0; 4]].concat();
        let mut c = cand(b"LVLI", vec![Entry::bytes(b"LLKC", &[row(0xBF54, 100), row(0x7782F, 5)].concat())]);
        fo4_keyed_rows(&w, &mut mapper, &mut c);
        assert_eq!((c.rec.subs[0].data.clone(), c.kinds[0]), ([0x1234u32.to_le_bytes(), 100u32.to_le_bytes()].concat(), Kind::Fitted), "the unmapped row goes");
        let mut c = cand(b"MISC", vec![Entry::str(b"EDID", "Alkanes"), Entry::bytes(b"CVPA", &row(0x7782F, 1))]);
        fo4_keyed_rows(&w, &mut mapper, &mut c);
        assert_eq!(c.rec.subs.iter().map(|s| s.sig).collect::<Vec<_>>(), vec![*b"EDID"], "no row left, no CVPA");
        assert_eq!(c.decisions.iter().map(|d| (d.kind, d.message.as_str())).collect::<Vec<_>>(), [(COMPONENTS_DROPPED, "07782F")]);
    }

    /// Source and output are both `Starfield.esm`: a resource row lands on the IRES's own seeded CMPO
    /// (a fresh id, never the IRES's, which another record may take); an unseeded IRES row goes.
    #[test]
    fn misc_resource_rows_land_on_the_seeded_component() {
        use crate::translate::resources::tests::row;
        use conv_translate::driver::mapper::{EidIndex, MapperState};
        use std::sync::Arc;
        let mut w = crate::translate::resources::tests::world();
        let mut state = MapperState::new(conv_translate::driver::mapper_options(&w), Arc::new(EidIndex::default()));
        assert_eq!(state.options.output, state.options.source, "the aliasing this test covers");
        crate::translate::resources::seed(&mut w, &mut state);
        let lead = w.mapper[&w.source_key(0x0057C1).unwrap()];
        let mut map = std::mem::take(&mut w.mapper);
        let mut mapper = Mapper { state: &mut state, map: &mut map };
        let mut c = cand(b"MISC", vec![Entry::bytes(b"CVPA", &[row(0x0057C1, 2), row(0x0057C7, 1)].concat())]);
        fo4_keyed_rows(&w, &mut mapper, &mut c);
        assert_eq!((c.rec.subs[0].data.clone(), c.kinds[0]), ([(0x0100_0000 | lead.local).to_le_bytes(), 2u32.to_le_bytes()].concat(), Kind::Fitted));
        assert_eq!(c.decisions.iter().map(|d| (d.kind, d.message.as_str())).collect::<Vec<_>>(), [(COMPONENTS_DROPPED, "ResTest")]);
    }
}
