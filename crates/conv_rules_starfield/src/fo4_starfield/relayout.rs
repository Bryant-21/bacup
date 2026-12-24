//! FO4 to Starfield struct relayouts for subrecords the translation map could only drop. Layouts come from the generated
//! schemas, cross-checked against decoded vanilla payloads; where a Starfield field has no FO4 source, the constant
//! written is the dominant vanilla Starfield value, cited at its definition.
//!
//! Struct-codec subrecords reach a pair hook as raw bytes (`Kind::Bytes`), so these functions read and write little-endian
//! bytes directly. A relaid payload is `Kind::Fitted`; `SCOL.ONAM` starts as a plain `formid` (`Kind::FormId`).
//!
//! A payload this module cannot interpret is removed: an FO4-shaped payload in a Starfield-schema record is the corruption
//! the map's `drop:` lists exist to prevent. `SCOL.DATA` is kept, since its layout is right and only its units are wrong.

use conv_rules_fo76::translate::fields::{edit, Entry};
use conv_translate::default::Kind;
use conv_translate::driver::Cand;
use conv_translate::site::SiteKind;

/// FO4 game units to Starfield metres (1 / 69.99125), duplicated from `phase::terrain_btd` so the translator does not
/// depend on the phase layer.
pub(super) const FO4_TO_SF_SPATIAL: f32 = 1.0 / 69.99125;

pub(super) fn f32_at(src: &[u8], off: usize) -> f32 {
    f32::from_le_bytes([src[off], src[off + 1], src[off + 2], src[off + 3]])
}

pub(super) fn u32_at(src: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([src[off], src[off + 1], src[off + 2], src[off + 3]])
}

fn i16_at(src: &[u8], off: usize) -> i16 {
    i16::from_le_bytes([src[off], src[off + 1]])
}

pub(super) fn push_f32(out: &mut Vec<u8>, value: f32) {
    out.extend_from_slice(&value.to_le_bytes());
}

pub(super) fn push_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

/// Both games ship trailing-truncated variants of these structs (FO4 `LIGH.DATA` is 64 or 60 bytes, `LGTM.DATA` 136,
/// 128 or 92, `WATR.DNAM` 201 or 188), so readers truncate or zero-pad to the full length first.
fn fit(raw: &[u8], len: usize) -> Vec<u8> {
    let mut out = vec![0u8; len];
    let take = raw.len().min(len);
    out[..take].copy_from_slice(&raw[..take]);
    out
}

const FO4_LIGH_DATA_LEN: usize = 64;
const SF_LIGH_DAT2_LEN: usize = 76;
/// Shortest payload that still carries time, radius, colour, flags, falloff and FOV; shorter ones are discarded.
const FO4_LIGH_DATA_MIN_LEN: usize = 24;

const FO4_LIGH_CAN_BE_CARRIED: u32 = 0x0000_0002;
const FO4_LIGH_FLICKER: u32 = 0x0000_0008;
const FO4_LIGH_OFF_BY_DEFAULT: u32 = 0x0000_0020;
const FO4_LIGH_PULSE: u32 = 0x0000_0080;
const FO4_LIGH_SHADOW_SPOTLIGHT: u32 = 0x0000_0400;
const FO4_LIGH_NONSHADOW_SPOTLIGHT: u32 = 0x0000_4000;
const FO4_LIGH_NON_SPECULAR: u32 = 0x0000_8000;

// Bit 0 is unnamed in the schema but set in 88% of 600 sampled vanilla Starfield lights and in every one of the 12
// remaining flag values, so it is treated as mandatory.
const SF_LIGH_UNKNOWN_0: u16 = 0x0001;
const SF_LIGH_CAN_BE_CARRIED: u16 = 0x0002;
const SF_LIGH_OFF_BY_DEFAULT: u16 = 0x0010;
const SF_LIGH_DISABLE_SPECULAR: u16 = 0x0020;

const SF_LIGHT_TYPE_OMNIDIRECTIONAL: u8 = 0;
const SF_LIGHT_TYPE_SHADOW_SPOTLIGHT: u8 = 1;
const SF_LIGHT_TYPE_NONSHADOW_SPOTLIGHT: u8 = 2;

const SF_FLICKER_NONE: u8 = 0;
const SF_FLICKER_FLICKER: u8 = 1;
const SF_FLICKER_PULSE: u8 = 2;

// Starfield-only DAT2 fields with no FO4 source. Values are the dominant vanilla `Starfield.esm` values over a
// 600-record sample: shadow_offset 0.0 (100%), inner_fov 0.0 (95%), adaptive-lighting enable 0 (71%) / Ec 0.0 (98%) /
// Ev100 min -4.0 (70%) / max 14.0 (71%), radius falloff exponent 4.0 (99%).
const SF_LIGH_SHADOW_OFFSET_DEFAULT: f32 = 0.0;
const SF_LIGH_INNER_FOV_DEFAULT: f32 = 0.0;
/// Raw `u32` bit pattern; 75% of vanilla lights carry this value in the "PBR - Light Temperature (K)" slot. Copied
/// verbatim.
const SF_LIGH_PBR_TEMPERATURE_DEFAULT: u32 = 0x4120_0000;
/// Median lumens of the vanilla lights of each type (omni 3000 over 444, shadow spot 8000 over 648, plain spot 3000 over
/// 457): the FO4 light's Fade Value scales it. Vanilla lumens do not follow the radius (exponent 0.2-0.3).
const SF_LIGH_LUMENS: [f32; 3] = [3000.0, 8000.0, 3000.0];
const SF_LIGH_ADAPTIVE_ENABLE_DEFAULT: u8 = 0;
const SF_LIGH_ADAPTIVE_UNKNOWN_DEFAULT: u8 = 0;
const SF_LIGH_ADAPTIVE_EC_DEFAULT: f32 = 0.0;
const SF_LIGH_ADAPTIVE_EV100_MIN_DEFAULT: f32 = -4.0;
const SF_LIGH_ADAPTIVE_EV100_MAX_DEFAULT: f32 = 14.0;
const SF_LIGH_RADIUS_FALLOFF_EXPONENT_DEFAULT: f32 = 4.0;

/// Only three FO4 bits have a same-meaning Starfield bit. FO4's flicker/pulse and shadow-type bits became the `light_type`
/// and `flicker_effect` enum bytes in Starfield; the other FO4 flags drop.
fn sf_light_flags(fo4_flags: u32) -> u16 {
    let mut flags = SF_LIGH_UNKNOWN_0;
    if fo4_flags & FO4_LIGH_CAN_BE_CARRIED != 0 {
        flags |= SF_LIGH_CAN_BE_CARRIED;
    }
    if fo4_flags & FO4_LIGH_OFF_BY_DEFAULT != 0 {
        flags |= SF_LIGH_OFF_BY_DEFAULT;
    }
    if fo4_flags & FO4_LIGH_NON_SPECULAR != 0 {
        flags |= SF_LIGH_DISABLE_SPECULAR;
    }
    flags
}

/// Starfield has no hemisphere or box light; both collapse to omnidirectional, as does FO4's Shadow OmniDirectional bit.
fn sf_light_type(fo4_flags: u32) -> u8 {
    if fo4_flags & FO4_LIGH_SHADOW_SPOTLIGHT != 0 {
        SF_LIGHT_TYPE_SHADOW_SPOTLIGHT
    } else if fo4_flags & FO4_LIGH_NONSHADOW_SPOTLIGHT != 0 {
        SF_LIGHT_TYPE_NONSHADOW_SPOTLIGHT
    } else {
        SF_LIGHT_TYPE_OMNIDIRECTIONAL
    }
}

fn sf_flicker_effect(fo4_flags: u32) -> u8 {
    if fo4_flags & FO4_LIGH_FLICKER != 0 {
        SF_FLICKER_FLICKER
    } else if fo4_flags & FO4_LIGH_PULSE != 0 {
        SF_FLICKER_PULSE
    } else {
        SF_FLICKER_NONE
    }
}

/// FO4 `LIGH.DATA` member offsets (codec `i,I,B,B,B,B,I,f,f,f,f,f,f,f,f,f,f,I,f`).
mod fo4_ligh {
    pub(super) const TIME: usize = 0;
    pub(super) const RADIUS: usize = 4;
    pub(super) const COLOR: usize = 8; // 4 bytes RGBA
    pub(super) const FLAGS: usize = 12;
    pub(super) const FALLOFF_EXPONENT: usize = 16;
    pub(super) const FOV: usize = 20;
    pub(super) const NEAR_CLIP: usize = 24;
    pub(super) const FLICKER_BLOCK: usize = 28; // 3 × f32
}

pub(super) fn fo4_ligh_data_to_starfield_dat2(raw: &[u8], fade: f32) -> Option<Vec<u8>> {
    if raw.len() < FO4_LIGH_DATA_MIN_LEN {
        return None;
    }
    let src = fit(raw, FO4_LIGH_DATA_LEN);
    let fo4_flags = u32_at(&src, fo4_ligh::FLAGS);

    let mut out = Vec::with_capacity(SF_LIGH_DAT2_LEN);
    out.extend_from_slice(&src[fo4_ligh::TIME..][..4]);
    // Radius: FO4 uint32 game units -> Starfield float32 metres.
    push_f32(
        &mut out,
        u32_at(&src, fo4_ligh::RADIUS) as f32 * FO4_TO_SF_SPATIAL,
    );
    out.extend_from_slice(&src[fo4_ligh::COLOR..][..3]);
    out.push(0); // Colour byte 4: 0 in every vanilla Starfield light.
    out.extend_from_slice(&sf_light_flags(fo4_flags).to_le_bytes());
    out.push(0); // Unknown Byte 8: 0 in every vanilla light.
    out.push(0); // Unknown Byte 9: 0 in every vanilla light.
    out.extend_from_slice(&src[fo4_ligh::FALLOFF_EXPONENT..][..4]);
    out.extend_from_slice(&src[fo4_ligh::FOV..][..4]); // Degrees, not a distance.
    // Near Clip is a distance in game units.
    push_f32(
        &mut out,
        f32_at(&src, fo4_ligh::NEAR_CLIP) * FO4_TO_SF_SPATIAL,
    );
    // Flicker period / intensity amplitude / movement amplitude.
    out.extend_from_slice(&src[fo4_ligh::FLICKER_BLOCK..][..12]);
    push_f32(&mut out, SF_LIGH_SHADOW_OFFSET_DEFAULT);
    push_f32(&mut out, SF_LIGH_INNER_FOV_DEFAULT);
    push_u32(&mut out, SF_LIGH_PBR_TEMPERATURE_DEFAULT);
    let light_type = sf_light_type(fo4_flags);
    push_u32(&mut out, (SF_LIGH_LUMENS[usize::from(light_type)] * fade.max(0.0)).round() as u32);
    out.push(light_type);
    out.push(sf_flicker_effect(fo4_flags));
    out.push(SF_LIGH_ADAPTIVE_ENABLE_DEFAULT);
    out.push(SF_LIGH_ADAPTIVE_UNKNOWN_DEFAULT);
    push_f32(&mut out, SF_LIGH_ADAPTIVE_EC_DEFAULT);
    push_f32(&mut out, SF_LIGH_ADAPTIVE_EV100_MIN_DEFAULT);
    push_f32(&mut out, SF_LIGH_ADAPTIVE_EV100_MAX_DEFAULT);
    push_f32(&mut out, SF_LIGH_RADIUS_FALLOFF_EXPONENT_DEFAULT);
    debug_assert_eq!(out.len(), SF_LIGH_DAT2_LEN);
    Some(out)
}

/// The light's Fade Value (`FNAM`), 1 when absent.
pub(super) fn light_fade(fnam: Option<&[u8]>) -> f32 {
    fnam.filter(|d| d.len() >= 4).map(|d| f32_at(d, 0)).filter(|f| f.is_finite()).unwrap_or(1.0)
}

/// The blocks every vanilla `LIGH` carries besides `DAT2`, at their dominant values (barn doors, roundness, gobo, layer,
/// adaptive and volumetric light).
fn starfield_light_blocks() -> [Entry; 7] {
    let floats = |len: usize, at: &[(usize, f32)]| {
        let mut out = vec![0u8; len];
        for (offset, value) in at {
            out[*offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        }
        out
    };
    [
        fitted(b"FLLD", 1u32.to_le_bytes().to_vec()),
        fitted(b"FLBD", floats(24, &[(8, 1.0), (12, 1.0), (16, 100.0)])),
        fitted(b"FLRD", floats(20, &[(12, 1.0)])),
        fitted(b"FLGD", floats(88, &[(8, 0.5), (12, 0.5), (32, 1.0), (36, 1.0)])),
        fitted(b"LLLD", 0x0Fu32.to_le_bytes().to_vec()),
        fitted(b"FLAD", floats(16, &[(0, 1.0), (4, 1.0), (8, 1.0)])),
        fitted(b"FVLD", 1f32.to_le_bytes().to_vec()),
    ]
}

/// FO4 fields with no Starfield slot are dropped: Constant, Scalar, Exponent and God Rays - Near Clip (Starfield
/// drives god rays from `GDRY`/`VOLI`), plus Value and Weight (Starfield keeps no inventory stats on the light record).
pub(super) fn relayout_ligh_data_to_dat2(c: &mut Cand) {
    if c.rec.sig != *b"LIGH" {
        return;
    }
    edit(c, |entries| {
        let Some(index) = entries.iter().position(|e| e.is(b"DATA")) else { return };
        let fade = light_fade(entries.iter().find(|e| e.is(b"FNAM")).map(|e| e.data.as_slice()));
        match entries[index].raw().and_then(|raw| fo4_ligh_data_to_starfield_dat2(raw, fade)) {
            Some(payload) => {
                entries[index] = fitted(b"DAT2", payload);
                entries.extend(starfield_light_blocks());
            }
            None => {
                entries.remove(index);
            }
        }
    });
}

const SF_SCOL_ONAM_LEN: usize = 8;

/// All 83 vanilla `ONAM` rows have the four trailing bytes zeroed, so the FO4 part reference is zero-padded to the row
/// width. The `Static` member stays a FormRef site so the mapper remaps it.
fn sf_scol_onam_row(part: &[u8], site: Option<SiteKind>) -> Entry {
    let mut data = part.to_vec();
    data.extend_from_slice(&[0; 4]);
    Entry { sig: *b"ONAM", data, kind: Kind::Fitted, sites: site.map(|s| (0, s)).into_iter().collect() }
}

pub(super) fn relayout_scol_onam(c: &mut Cand) {
    if c.rec.sig != *b"SCOL" {
        return;
    }
    rewrite_entries(c, b"ONAM", |e| match (e.kind, e.data.len()) {
        (Kind::FormId, 4) => Relayout::Replace(sf_scol_onam_row(&e.data, e.sites.first().map(|(_, s)| s.clone()))),
        // A null part reference still has to occupy its 4-byte slot.
        (Kind::FormId | Kind::None, _) => Relayout::Replace(sf_scol_onam_row(&[0; 4], None)),
        // Already Starfield-shaped (re-run safety): leave untouched.
        _ if e.raw().is_some_and(|raw| raw.len() == SF_SCOL_ONAM_LEN) => Relayout::Keep,
        _ if e.raw().is_some_and(|raw| raw.len() == 4) => Relayout::Replace(sf_scol_onam_row(&e.data, None)),
        // Anything else is uninterpretable; drop the row rather than emit a malformed part.
        _ => Relayout::Remove,
    });
}

/// One `Placements` row: `wbVec3Pos` (3 x f32) + `wbVec3Rot` (3 x f32) + `wbFloat('Scale')`. Both games share this
/// layout; only the position units differ, which is why the map carries the subrecord raw and it is rescaled here.
const SCOL_PLACEMENT_ROW_LEN: usize = 28;
const SCOL_PLACEMENT_POSITION_AXES: usize = 3;

/// Rescales only the position vector. Rotation stays (both games store radians, only the wrap differs) and so does the
/// dimensionless per-part Scale.
///
/// Not idempotent: no length change marks a second pass, so this must run exactly once per record, from
/// `Fo4StarfieldHook::pre_translate` only.
pub(super) fn scale_scol_placements(raw: &[u8]) -> Option<Vec<u8>> {
    if raw.is_empty() || raw.len() % SCOL_PLACEMENT_ROW_LEN != 0 {
        return None;
    }
    let mut out = raw.to_vec();
    for row in out.chunks_exact_mut(SCOL_PLACEMENT_ROW_LEN) {
        for axis in 0..SCOL_PLACEMENT_POSITION_AXES {
            let offset = axis * 4;
            let metres = f32_at(row, offset) * FO4_TO_SF_SPATIAL;
            row[offset..offset + 4].copy_from_slice(&metres.to_le_bytes());
        }
    }
    Some(out)
}

/// A payload that is not a whole number of rows stays unscaled rather than dropped: `DATA` is `required: true` on both
/// schemas, and a mis-scaled placement is the lesser failure.
pub(super) fn rescale_scol_placements(c: &mut Cand) {
    if c.rec.sig != *b"SCOL" {
        return;
    }
    rewrite_entries(c, b"DATA", |e| match e.raw().and_then(scale_scol_placements) {
        Some(scaled) => Relayout::Replace(Entry { data: scaled, ..e.clone() }),
        None => Relayout::Keep,
    });
}

// OBND: FO4 12 B `i16 x6` game units -> Starfield 24 B `f32 x6` metres (min xyz, max xyz). The generated Starfield schema
// says 12 B, but vanilla `Starfield.esm` carries 24 B (RockJaggedLargeA 0011B0, CombatKnife 035A48), so the bytes win.
// The map's `scale_nested` OBND transforms are dead because OBND reaches the translator as raw bytes.

const FO4_OBND_LEN: usize = 12;
const OBND_AXES: usize = 6;

fn scale_object_bounds(raw: &[u8]) -> Option<Vec<u8>> {
    if raw.len() != FO4_OBND_LEN {
        return None;
    }
    Some((0..OBND_AXES).flat_map(|axis| (f32::from(i16_at(raw, axis * 2)) * FO4_TO_SF_SPATIAL).to_le_bytes()).collect())
}

/// Every record's OBND. Idempotent: a converted 24 B OBND is left alone.
pub(super) fn rescale_object_bounds(c: &mut Cand) {
    rewrite_entries(c, b"OBND", |e| match e.raw().and_then(scale_object_bounds) {
        // The emitter would cut plain bytes to the schema's 12.
        Some(scaled) => Relayout::Replace(fitted(b"OBND", scaled)),
        None => Relayout::Keep,
    });
}

const SF_DSTD_LEN: usize = 24;

/// A destruction stage: Starfield adds the delay before the damaged model shows.
pub(super) fn destruction_stages(c: &mut Cand) {
    rewrite_entries(c, b"DSTD", |e| {
        let mut data = e.data.clone();
        data.resize(SF_DSTD_LEN, 0);
        Relayout::Replace(Entry { data, kind: Kind::Fitted, ..e.clone() })
    });
}

pub(super) const SF_FORM_VERSION: u16 = 581;

/// Records whose every vanilla row carries `FLLD` 1; the ones rebuilt on a template bring their own.
const MODEL_FLAG_SIGS: [&[u8; 4]; 13] =
    [b"STAT", b"SCOL", b"MSTT", b"ACTI", b"ADDN", b"ARTO", b"EXPL", b"HAZD", b"IPCT", b"MATT", b"CAMS", b"EFSH", b"GRAS"];
/// Degrees around an activator the player can use it from.
const ACTIVATION_ANGLE: u16 = 360;
const SF_CAMS_DATA_LEN: usize = 64;
/// `CAMS.DATA`'s Near Target Distance and rotation-free offsets end FO4's 52 bytes; only the distance is in units.
const CAMS_NEAR_DISTANCE: usize = 40;

/// Subrecords every vanilla record of a type carries, with the value (nearly) all of them have.
const VANILLA_FIELDS: &[(&[u8; 4], &[u8; 4], &[u8])] = &[
    (b"AACT", b"TNAM", &[0; 4]),
    (b"AACT", b"FNAM", &[0; 4]),
    (b"FLOR", b"STOP", &[]),
    (b"FLST", b"ANAM", &[0; 4]),
    (b"IDLE", b"FNAM", &[0]),
    (b"LAYR", b"LODB", &[0; 4]),
    (b"LAYR", b"XCLP", &[0; 4]),
    (b"LCRT", b"FNAM", &[0; 4]),
    (b"LCTN", b"TNAM", &[0; 4]),
    (b"MESG", b"BNAM", &[0xFF; 4]),
    (b"MUSC", b"UNAM", &[0; 8]),
    (b"MUSC", b"VNAM", &[0; 8]),
    (b"PKIN", b"MOLM", &[0; 2]),
    (b"SOUN", b"DEVT", &[0; 8]),
    (b"TRNS", b"BNAM", &[0]),
    (b"TRNS", b"ENAM", &[0; 4]),
];

/// `pre`: a class's `PRPS` rows (actor value, value) gain a curve table.
pub(super) fn class_values(world: &conv_translate::world::World, c: &mut Cand) -> conv_translate::world::Outcome {
    if c.source_sig == *b"CLAS" {
        edit(c, |entries| {
            for e in entries.iter_mut().filter(|e| e.is(b"PRPS")) {
                let rows: Vec<u8> = e.data.as_chunks::<8>().0.iter().flat_map(|row| [&row[..], &[0; 4]].concat()).collect();
                let count = rows.len() / 12;
                *e = fitted(b"PRPS", rows);
                (0..count).for_each(|i| link_at(world, e, 12 * i));
            }
        });
    }
    conv_translate::world::Outcome::KEEP
}

/// `post`, last: what every vanilla record of a type carries and FO4 has no field for or a shorter one.
pub(super) fn vanilla_constants(c: &mut Cand) {
    let sig = c.rec.sig;
    let has = |sig: &[u8; 4]| c.rec.subs.iter().any(|s| s.sig == *sig);
    let mut add: Vec<Entry> = Vec::new();
    if has(b"OBND") && !has(b"ODTY") {
        add.push(fitted(b"ODTY", vec![0; 4]));
    }
    if MODEL_FLAG_SIGS.contains(&&sig) && !has(b"FLLD") {
        add.push(fitted(b"FLLD", 1u32.to_le_bytes().to_vec()));
    }
    if sig == *b"STAT" && !has(b"DNAM") {
        add.push(fitted(b"DNAM", [1f32, 1.0].iter().flat_map(|v| v.to_le_bytes()).collect()));
    }
    if sig == *b"ACTI" && !has(b"JNAM") {
        add.push(fitted(b"JNAM", ACTIVATION_ANGLE.to_le_bytes().to_vec()));
    }
    if sig == *b"KYWD" && !has(b"FNAM") {
        add.push(fitted(b"FNAM", vec![0; 4]));
    }
    if sig == *b"VTYP" && !has(b"PNAM") {
        add.push(fitted(b"PNAM", vec![0]));
    }
    if sig == *b"LTEX" && !has(b"QNAM") {
        add.push(fitted(b"QNAM", vec![0; 4]));
    }
    add.extend(VANILLA_FIELDS.iter().filter(|(record, field, _)| **record == sig && !has(field)).map(|(_, field, value)| fitted(field, value.to_vec())));
    let damaged = has(b"DMDL");
    if add.is_empty() && !damaged && !matches!(&sig, b"ARTO" | b"CAMS" | b"CONT" | b"EQUP" | b"TRNS" | b"WATR") {
        return;
    }
    edit(c, |entries| {
        for e in entries.iter_mut() {
            let len = match (&sig, &e.sig) {
                (b"ARTO", b"DNAM") => 8,
                (b"CAMS", b"DATA") => SF_CAMS_DATA_LEN,
                // The flags; Starfield containers have no weight.
                (b"CONT", b"DATA") => 1,
                // The default pass writes a null link as no bytes.
                (b"EQUP", b"ANAM") if e.data.iter().all(|b| *b == 0) => 4,
                (b"TRNS", b"DATA") => 36,
                (b"WATR", b"NAM1") => 12,
                _ => continue,
            };
            let mut data = std::mem::take(&mut e.data);
            data.resize(len, 0);
            if sig == *b"CAMS" {
                let near = f32_at(&data, CAMS_NEAR_DISTANCE) * FO4_TO_SF_SPATIAL;
                data[CAMS_NEAR_DISTANCE..CAMS_NEAR_DISTANCE + 4].copy_from_slice(&near.to_le_bytes());
            }
            *e = fitted(&e.sig, data);
        }
        if damaged {
            let flags = || fitted(b"FLLD", 1u32.to_le_bytes().to_vec());
            *entries = std::mem::take(entries).into_iter().flat_map(|e| { let model = e.is(b"DMDL"); [Some(e), model.then(flags)] }).flatten().collect();
        }
        entries.extend(add);
    });
}

const FO4_WATR_DNAM_LEN: usize = 201;
const SF_WATR_DNAM_LEN: usize = 152;
/// The shortest vanilla FO4 variant (188 B) ends after the noise-falloff block, the last field this mapping reads.
const FO4_WATR_DNAM_MIN_LEN: usize = 188;

// Starfield-only WATR fields, read off vanilla `WaterClear` (000018): the three colour-absorption ranges are identical in
// 14 of 15 vanilla WATR records, and flowmap scale is 1.0 in all 15.
const SF_WATR_ABSORPTION_RED: f32 = 0.165_580_00;
const SF_WATR_ABSORPTION_GREEN: f32 = 0.096_239_00;
const SF_WATR_ABSORPTION_BLUE: f32 = 0.076_271_00;
const SF_WATR_CONCENTRATION_PHYTOPLANKTON: f32 = 8.84;
const SF_WATR_CONCENTRATION_SEDIMENT: f32 = 6.594;
const SF_WATR_CONCENTRATION_YELLOW_MATTER: f32 = 4.71;
const SF_WATR_CONCENTRATION_OCEANNESS: f32 = 0.5145;
const SF_WATR_FLOWMAP_SCALE: f32 = 1.0;
const SF_WATR_ROUGHNESS: f32 = 0.08;

/// FO4 `WATR.DNAM` field offsets, from the codec `f,B×8,f×6,B×4,f×14,B×4,f×23,B×8,B`.
mod fo4_watr {
    pub(super) const DEPTH_AMOUNT: usize = 0;
    pub(super) const UNDERWATER_COLOR: usize = 36; // 4 bytes RGBA
    pub(super) const UNDERWATER_FOG_AMOUNT: usize = 40;
    pub(super) const UNDERWATER_NEAR_FOG: usize = 44;
    pub(super) const UNDERWATER_FAR_FOG: usize = 48;
    pub(super) const NORMAL_MAGNITUDE: usize = 52;
    pub(super) const SHALLOW_NORMAL_FALLOFF: usize = 56;
    pub(super) const DEEP_NORMAL_FALLOFF: usize = 60;
    pub(super) const SURFACE_EFFECT_FALLOFF: usize = 72;
    pub(super) const DISPLACEMENT_BLOCK: usize = 76; // 5 × f32
    pub(super) const NOISE_WIND_DIRECTION: usize = 128; // 3 × f32
    pub(super) const NOISE_WIND_SPEED: usize = 140; // 3 × f32
    pub(super) const NOISE_AMPLITUDE_SCALE: usize = 152; // 3 × f32
    pub(super) const NOISE_UV_SCALE: usize = 164; // 3 × f32
    pub(super) const NOISE_FALLOFF: usize = 176; // 3 × f32
}

/// Dropped, with no Starfield destination or no defensible conversion: the shallow/deep fog colours and ranges (Starfield
/// uses per-channel absorption ranges), Reflectivity, Fresnel, Reflection Colour, the Specular block, silt (Starfield's
/// Sediment Concentration is on a different scale, vanilla 5.9-19.3 vs FO4's 0.0/1.0, so it keeps the vanilla default)
/// and the Screen Space Reflections flag.
pub(super) fn fo4_watr_dnam_to_starfield(raw: &[u8]) -> Option<Vec<u8>> {
    if raw.len() < FO4_WATR_DNAM_MIN_LEN {
        return None;
    }
    let src = fit(raw, FO4_WATR_DNAM_LEN);
    let mut out = Vec::with_capacity(SF_WATR_DNAM_LEN);

    // Depth Amount is a distance in game units.
    push_f32(
        &mut out,
        f32_at(&src, fo4_watr::DEPTH_AMOUNT) * FO4_TO_SF_SPATIAL,
    );
    push_f32(&mut out, SF_WATR_ABSORPTION_RED);
    push_f32(&mut out, SF_WATR_ABSORPTION_GREEN);
    push_f32(&mut out, SF_WATR_ABSORPTION_BLUE);
    push_f32(&mut out, SF_WATR_CONCENTRATION_PHYTOPLANKTON);
    push_f32(&mut out, SF_WATR_CONCENTRATION_SEDIMENT);
    push_f32(&mut out, SF_WATR_CONCENTRATION_YELLOW_MATTER);
    push_f32(&mut out, SF_WATR_CONCENTRATION_OCEANNESS);

    let uw = fo4_watr::UNDERWATER_COLOR;
    out.extend_from_slice(&src[uw..uw + 4]);
    out.extend_from_slice(&src[fo4_watr::UNDERWATER_FOG_AMOUNT..][..4]);
    // Near/far underwater fog are distances.
    push_f32(
        &mut out,
        f32_at(&src, fo4_watr::UNDERWATER_NEAR_FOG) * FO4_TO_SF_SPATIAL,
    );
    push_f32(
        &mut out,
        f32_at(&src, fo4_watr::UNDERWATER_FAR_FOG) * FO4_TO_SF_SPATIAL,
    );

    out.extend_from_slice(&src[fo4_watr::NORMAL_MAGNITUDE..][..4]);
    out.extend_from_slice(&src[fo4_watr::SHALLOW_NORMAL_FALLOFF..][..4]);
    out.extend_from_slice(&src[fo4_watr::DEEP_NORMAL_FALLOFF..][..4]);
    out.extend_from_slice(&src[fo4_watr::SURFACE_EFFECT_FALLOFF..][..4]);
    // Displacement simulator: the same five fields in the same order and units in both games.
    out.extend_from_slice(&src[fo4_watr::DISPLACEMENT_BLOCK..][..20]);

    // Noise layers 1-3: direction (degrees) and speed (rate) carry raw;
    // amplitude scale is a ratio; UV scale and falloff are world distances.
    out.extend_from_slice(&src[fo4_watr::NOISE_WIND_DIRECTION..][..12]);
    out.extend_from_slice(&src[fo4_watr::NOISE_WIND_SPEED..][..12]);
    out.extend_from_slice(&src[fo4_watr::NOISE_AMPLITUDE_SCALE..][..12]);
    for layer in 0..3 {
        push_f32(
            &mut out,
            f32_at(&src, fo4_watr::NOISE_UV_SCALE + layer * 4) * FO4_TO_SF_SPATIAL,
        );
    }
    for layer in 0..3 {
        push_f32(
            &mut out,
            f32_at(&src, fo4_watr::NOISE_FALLOFF + layer * 4) * FO4_TO_SF_SPATIAL,
        );
    }

    push_f32(&mut out, SF_WATR_FLOWMAP_SCALE);
    push_f32(&mut out, SF_WATR_ROUGHNESS);
    debug_assert_eq!(out.len(), SF_WATR_DNAM_LEN);
    Some(out)
}

pub(super) fn relayout_watr_dnam(c: &mut Cand) {
    if c.rec.sig != *b"WATR" {
        return;
    }
    replace_or_remove(c, b"DNAM", SF_WATR_DNAM_LEN, fo4_watr_dnam_to_starfield);
}

const FO4_LGTM_DATA_LEN: usize = 136;
const SF_LGTM_DATA_LEN: usize = 108;
/// The shortest vanilla FO4 variant (92 B) ends after the inherit flags.
const FO4_LGTM_DATA_MIN_LEN: usize = 92;
const FO4_LGTM_DALC_LEN: usize = 32;
const SF_LGTM_DALC_LEN: usize = 24;
const FO4_LGTM_DALC_MIN_LEN: usize = 24;

/// FO4 cell lighting (`CELL.XCLL`, `LGTM.DATA`) → Starfield's, which drops FO4's 32-byte ambient block (offset 40), keeps
/// every later member and adds a trailing interior type. FO4's Directional Fade slot (28) is Starfield's gravity scale:
/// 1.0 in 11,935 of 11,985 vanilla cells, 0 in the zero-g ones.
const FO4_LIGHTING_AMBIENT: std::ops::Range<usize> = 40..72;
const LIGHTING_GRAVITY_SCALE: usize = 28;
const LIGHTING_INTERIOR_TYPE: usize = 104;
const FO4_LIGHTING_FOG_COLOR_NEAR: usize = 8;
const FO4_LIGHTING_FOG_COLOR_FAR: usize = 72;
/// Starfield offsets of the world distances.
const LIGHTING_DISTANCES: [usize; 9] = [
    12, // Fog Near
    16, // Fog Far
    32, // Fog Clip Distance
    48, // Light Fade Begin
    52, // Light Fade End
    60, // Near Height Mid
    64, // Near Height Range
    96, // Far Height Mid
    100, // Far Height Range
];

/// The members a 92 B or 128 B FO4 payload stops short of, as FO4 defaults them: both heights 0 with a 10000-unit
/// range, the fog colours again for the high ones, every scale 1.
fn full_fo4_lighting(raw: &[u8]) -> Vec<u8> {
    let color = |at: usize| u32::from_le_bytes(raw[at..at + 4].try_into().unwrap());
    let mut tail = Vec::with_capacity(FO4_LGTM_DATA_LEN - FO4_LGTM_DATA_MIN_LEN);
    push_f32(&mut tail, 0.0);
    push_f32(&mut tail, 10000.0);
    push_u32(&mut tail, color(FO4_LIGHTING_FOG_COLOR_NEAR));
    push_u32(&mut tail, color(FO4_LIGHTING_FOG_COLOR_FAR));
    for _ in 0..5 {
        push_f32(&mut tail, 1.0);
    }
    push_f32(&mut tail, 0.0);
    push_f32(&mut tail, 10000.0);
    let mut out = raw[..raw.len().min(FO4_LGTM_DATA_LEN)].to_vec();
    out.extend_from_slice(&tail[out.len() - FO4_LGTM_DATA_MIN_LEN..]);
    out
}

fn fo4_lighting_to_starfield(raw: &[u8], interior_type: u8) -> Option<Vec<u8>> {
    if raw.len() < FO4_LGTM_DATA_MIN_LEN {
        return None;
    }
    let mut out = full_fo4_lighting(raw);
    out.drain(FO4_LIGHTING_AMBIENT);
    out[LIGHTING_GRAVITY_SCALE..LIGHTING_GRAVITY_SCALE + 4].copy_from_slice(&1f32.to_le_bytes());
    for offset in LIGHTING_DISTANCES {
        let scaled = f32_at(&out, offset) * FO4_TO_SF_SPATIAL;
        out[offset..offset + 4].copy_from_slice(&scaled.to_le_bytes());
    }
    debug_assert_eq!(out.len(), LIGHTING_INTERIOR_TYPE);
    out.extend_from_slice(&[interior_type, 0, 0, 0]);
    Some(out)
}

pub(super) fn fo4_lgtm_data_to_starfield(raw: &[u8]) -> Option<Vec<u8>> {
    fo4_lighting_to_starfield(raw, 0)
}

/// 3 is the interior type of nearly every vanilla cell.
pub(super) fn fo4_xcll_to_starfield(raw: &[u8]) -> Option<Vec<u8>> {
    fo4_lighting_to_starfield(raw, 3)
}

pub(super) fn relayout_cell_xcll(c: &mut Cand) {
    if c.rec.sig == *b"CELL" {
        replace_or_remove(c, b"XCLL", SF_LGTM_DATA_LEN, fo4_xcll_to_starfield);
    }
}

/// Starfield's `DALC` keeps only the six directional ambient colours; FO4 adds a Specular colour and a Fresnel Power
/// float after them. Truncation is the whole conversion.
pub(super) fn fo4_lgtm_dalc_to_starfield(raw: &[u8]) -> Option<Vec<u8>> {
    if raw.len() < FO4_LGTM_DALC_MIN_LEN {
        return None;
    }
    Some(fit(&fit(raw, FO4_LGTM_DALC_LEN), SF_LGTM_DALC_LEN))
}

pub(super) fn relayout_lgtm_data(c: &mut Cand) {
    if c.rec.sig != *b"LGTM" {
        return;
    }
    replace_or_remove(c, b"DATA", SF_LGTM_DATA_LEN, fo4_lgtm_data_to_starfield);
}

pub(super) fn relayout_lgtm_dalc(c: &mut Cand) {
    if c.rec.sig != *b"LGTM" {
        return;
    }
    replace_or_remove(c, b"DALC", SF_LGTM_DALC_LEN, fo4_lgtm_dalc_to_starfield);
}

enum Relayout {
    Keep,
    Replace(Entry),
    Remove,
}

pub(super) fn fitted(sig: &[u8; 4], data: Vec<u8>) -> Entry {
    Entry { sig: *sig, data, kind: Kind::Fitted, sites: Vec::new() }
}

/// `pre`: a struct's FormID at `at` as a site for the mapper, which sees none in struct payloads.
pub(super) fn link_at(world: &conv_translate::world::World, e: &mut Entry, at: usize) {
    e.kind = Kind::Fitted;
    e.sites.retain(|(off, _)| *off as usize != at);
    let raw = e.data.get(at..at + 4).map_or(0, |d| u32::from_le_bytes(d.try_into().unwrap()));
    if let Some(key) = world.source_key(raw).filter(|_| !matches!(raw, 0 | u32::MAX)) {
        e.sites.push((at as u32, SiteKind::FormRef(key)));
        e.sites.sort_by_key(|(off, _)| *off);
    }
}

/// Order matters for `SCOL`, whose repeated `ONAM`/`DATA` pairs are one part each.
fn rewrite_entries(c: &mut Cand, sig: &[u8; 4], decide: impl Fn(&Entry) -> Relayout) {
    edit(c, |entries| {
        for e in std::mem::take(entries) {
            if !e.is(sig) {
                entries.push(e);
                continue;
            }
            match decide(&e) {
                Relayout::Keep => entries.push(e),
                Relayout::Replace(n) => entries.push(n),
                Relayout::Remove => {}
            }
        }
    });
}

/// A payload already at the Starfield length is left alone, so a second pass cannot re-truncate or re-scale it.
fn replace_or_remove(c: &mut Cand, sig: &[u8; 4], target_len: usize, convert: fn(&[u8]) -> Option<Vec<u8>>) {
    rewrite_entries(c, sig, |e| match e.raw() {
        Some(raw) if raw.len() == target_len => Relayout::Keep,
        Some(raw) => match convert(raw) {
            Some(payload) => Relayout::Replace(fitted(sig, payload)),
            None => Relayout::Remove,
        },
        None => Relayout::Remove,
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::translate::records::tests::cand;
    use conv_translate::site::FormKey;

    fn new_record(sig: &str) -> Cand {
        cand(sig.as_bytes().try_into().unwrap(), Vec::new())
    }

    fn push_bytes(c: &mut Cand, sig: &str, payload: Vec<u8>) {
        edit(c, |entries| entries.push(Entry::bytes(sig.as_bytes().try_into().unwrap(), &payload)));
    }

    fn find<'a>(c: &'a Cand, sig: &str) -> Option<&'a conv_core::plugin::Sub> {
        c.rec.subs.iter().find(|s| s.sig == sig.as_bytes())
    }

    fn raw_of<'a>(c: &'a Cand, sig: &str) -> &'a [u8] {
        &find(c, sig).expect("subrecord present").data
    }

    fn f32s(raw: &[u8]) -> Vec<f32> {
        raw.chunks_exact(4)
            .map(|c| f32::from_le_bytes(c.try_into().unwrap()))
            .collect()
    }

    /// Vanilla `Fallout4.esm` shape: Time -1, Radius 256 units (64% of sampled lights), warm white, flags 0x0009, falloff
    /// 1.0, FOV 90, near clip 7.2174 (48%), flicker 1.0/0.1/0.0, the four god-ray floats, Value and Weight.
    fn vanilla_fo4_light_data() -> Vec<u8> {
        let mut d = Vec::new();
        d.extend_from_slice(&(-1i32).to_le_bytes());
        d.extend_from_slice(&256u32.to_le_bytes());
        d.extend_from_slice(&[255, 214, 170, 0]);
        d.extend_from_slice(&0x0000_0009u32.to_le_bytes());
        for v in [1.0f32, 90.0, 7.2174, 1.0, 0.1, 0.0, 0.0, 1.0, 2.0, 10.0] {
            d.extend_from_slice(&v.to_le_bytes());
        }
        d.extend_from_slice(&0u32.to_le_bytes());
        d.extend_from_slice(&0.0f32.to_le_bytes());
        assert_eq!(d.len(), FO4_LIGH_DATA_LEN);
        d
    }

    #[test]
    fn ligh_data_becomes_starfield_dat2() {
                let mut rec = new_record("LIGH");
        push_bytes(&mut rec, "DATA", vanilla_fo4_light_data());
        push_bytes(&mut rec, "FNAM", 2.0f32.to_le_bytes().to_vec());

        relayout_ligh_data_to_dat2(&mut rec);

        assert!(find(&rec, "DATA").is_none(), "FO4 DATA must not survive");
        let out = raw_of(&rec, "DAT2");
        assert_eq!(out.len(), SF_LIGH_DAT2_LEN);

        let mut expected = Vec::new();
        expected.extend_from_slice(&(-1i32).to_le_bytes());
        expected.extend_from_slice(&(256.0f32 * FO4_TO_SF_SPATIAL).to_le_bytes());
        expected.extend_from_slice(&[255, 214, 170, 0]);
        // FO4 0x0009 = Unknown 0 | Flicker. Flicker is not a Starfield flag
        // bit, so only Unknown 0 survives as 0x0001.
        expected.extend_from_slice(&0x0001u16.to_le_bytes());
        expected.extend_from_slice(&[0, 0]);
        expected.extend_from_slice(&1.0f32.to_le_bytes()); // falloff
        expected.extend_from_slice(&90.0f32.to_le_bytes()); // fov
        expected.extend_from_slice(&(7.2174f32 * FO4_TO_SF_SPATIAL).to_le_bytes());
        for v in [1.0f32, 0.1, 0.0] {
            expected.extend_from_slice(&v.to_le_bytes());
        }
        expected.extend_from_slice(&0.0f32.to_le_bytes()); // shadow offset
        expected.extend_from_slice(&0.0f32.to_le_bytes()); // inner FOV
        expected.extend_from_slice(&SF_LIGH_PBR_TEMPERATURE_DEFAULT.to_le_bytes());
        expected.extend_from_slice(&6000u32.to_le_bytes()); // lumens: the omni median at Fade Value 2
        expected.extend_from_slice(&[SF_LIGHT_TYPE_OMNIDIRECTIONAL, SF_FLICKER_FLICKER, 0, 0]);
        expected.extend_from_slice(&0.0f32.to_le_bytes());
        expected.extend_from_slice(&(-4.0f32).to_le_bytes());
        expected.extend_from_slice(&14.0f32.to_le_bytes());
        expected.extend_from_slice(&4.0f32.to_le_bytes());
        assert_eq!(out, expected.as_slice());

        // 256 units -> 3.66 m and 7.2174 -> 0.103 m, against vanilla Starfield
        // radii of 3-10 m and a dominant near clip of 0.15 m.
        let out = fo4_ligh_data_to_starfield_dat2(&vanilla_fo4_light_data(), 1.0).unwrap();
        let radius = f32::from_le_bytes(out[4..8].try_into().unwrap());
        let near_clip = f32::from_le_bytes(out[24..28].try_into().unwrap());
        assert!((3.0..11.0).contains(&radius), "radius {radius}");
        assert!((0.05..0.30).contains(&near_clip), "near clip {near_clip}");
        {
            let mut data = vanilla_fo4_light_data();
            let flags = FO4_LIGH_SHADOW_SPOTLIGHT
                | FO4_LIGH_PULSE
                | FO4_LIGH_CAN_BE_CARRIED
                | FO4_LIGH_OFF_BY_DEFAULT
                | FO4_LIGH_NON_SPECULAR;
            data[fo4_ligh::FLAGS..fo4_ligh::FLAGS + 4].copy_from_slice(&flags.to_le_bytes());

            let out = fo4_ligh_data_to_starfield_dat2(&data, 1.0).unwrap();

            assert_eq!(
                u16::from_le_bytes(out[12..14].try_into().unwrap()),
                SF_LIGH_UNKNOWN_0
                    | SF_LIGH_CAN_BE_CARRIED
                    | SF_LIGH_OFF_BY_DEFAULT
                    | SF_LIGH_DISABLE_SPECULAR
            );
            assert_eq!(out[56], SF_LIGHT_TYPE_SHADOW_SPOTLIGHT);
            assert_eq!(out[57], SF_FLICKER_PULSE);
        }
        {
            // 60-byte DATA is 18% of vanilla Fallout4.esm lights.
            let mut data = vanilla_fo4_light_data();
            data.truncate(60);
            let out = fo4_ligh_data_to_starfield_dat2(&data, 1.0).unwrap();
            assert_eq!(out.len(), SF_LIGH_DAT2_LEN);

                    let mut rec = new_record("LIGH");
            push_bytes(&mut rec, "DATA", vec![1, 2, 3, 4]);

            relayout_ligh_data_to_dat2(&mut rec);

            assert!(rec.rec.subs.is_empty());
        }
    }

    #[test]
    fn scol_onam_and_placements_relayout() {
        let part = FormKey { plugin: 1, local: 0x0247C1 };
        let mut rec = cand(b"SCOL", vec![Entry::fk(b"ONAM", part)]);

        relayout_scol_onam(&mut rec);

        // The part reference stays a FormRef site so the mapper remaps it.
        assert_eq!(raw_of(&rec, "ONAM"), &[0xC1, 0x47, 0x02, 0, 0, 0, 0, 0]);
        assert_eq!(rec.kinds, vec![Kind::Fitted]);
        assert_eq!(rec.rec.sites.len(), 1);
        assert_eq!((rec.rec.sites[0].off, &rec.rec.sites[0].kind), (0, &SiteKind::FormRef(part)));

        let mut entries = Vec::new();
        for local in [0x0247C1, 0x0247C4] {
            entries.push(Entry::fk(b"ONAM", FormKey { plugin: 1, local }));
            entries.push(Entry::bytes(b"DATA", &[0u8; 28]));
        }
        let mut rec = cand(b"SCOL", entries);

        relayout_scol_onam(&mut rec);

        let order: Vec<&[u8; 4]> = rec.rec.subs.iter().map(|s| &s.sig).collect();
        assert_eq!(order, vec![b"ONAM", b"DATA", b"ONAM", b"DATA"]);

        let mut rec = new_record("SCOL");
        push_bytes(&mut rec, "ONAM", vec![1, 2, 3, 4, 0, 0, 0, 0]);

        relayout_scol_onam(&mut rec);

        assert_eq!(raw_of(&rec, "ONAM"), &[1, 2, 3, 4, 0, 0, 0, 0]);

        let mut rec = cand(b"SCOL", vec![Entry::none(b"ONAM")]);
        relayout_scol_onam(&mut rec);
        assert_eq!(raw_of(&rec, "ONAM"), &[0; 8], "a null part keeps its slot");
        {
            // Magnitudes taken from the vanilla Fallout4.esm SCOL corpus (median
            // |position| 142 units, p90 844).
            let src = fo4_placement_row([256.0, -512.0, 128.0], [0.5, -1.25, 3.0], 2.0);

            let out = scale_scol_placements(&src).unwrap();

            let mut expected = Vec::new();
            for v in [256.0f32, -512.0, 128.0] {
                expected.extend_from_slice(&(v * FO4_TO_SF_SPATIAL).to_le_bytes());
            }
            // Rotation (radians) and per-part Scale (dimensionless) carry verbatim.
            expected.extend_from_slice(&src[12..28]);
            assert_eq!(out, expected);
            assert_eq!(out.len(), SCOL_PLACEMENT_ROW_LEN);

            let mut src = fo4_placement_row([100.0, 200.0, 300.0], [0.0, 0.0, 0.0], 1.0);
            src.extend(fo4_placement_row([-400.0, 0.0, 50.0], [1.0, 2.0, 3.0], 0.5));

            let out = scale_scol_placements(&src).unwrap();

            let v = f32s(&out);
            assert_eq!(v.len(), 14);
            assert_eq!(
                &v[0..3],
                &[
                    100.0 * FO4_TO_SF_SPATIAL,
                    200.0 * FO4_TO_SF_SPATIAL,
                    300.0 * FO4_TO_SF_SPATIAL
                ]
            );
            assert_eq!(&v[3..7], &[0.0, 0.0, 0.0, 1.0]);
            assert_eq!(
                &v[7..10],
                &[-400.0 * FO4_TO_SF_SPATIAL, 0.0, 50.0 * FO4_TO_SF_SPATIAL]
            );
            assert_eq!(&v[10..14], &[1.0, 2.0, 3.0, 0.5]);

            // Vanilla Starfield SCOL placements measure |pos| p50 0.19 m, p90 2.58 m, max 11.58 m across 200 rows. The FO4 p90
            // of 844 units must land in metres, not stay at 844.
            let out = scale_scol_placements(&fo4_placement_row(
                [844.0, 142.0, 0.0],
                [0.0, 0.0, 0.0],
                1.0,
            ))
            .unwrap();
            let v = f32s(&out);
            assert!((10.0..14.0).contains(&v[0]), "p90 offset {} m", v[0]);
            assert!((1.0..3.0).contains(&v[1]), "median offset {} m", v[1]);
        }
        {
                    let mut rec = new_record("SCOL");
            push_bytes(
                &mut rec,
                "DATA",
                fo4_placement_row([700.0, 0.0, 0.0], [0.0, 0.0, 0.0], 1.0),
            );

            rescale_scol_placements(&mut rec);

            let v = f32s(raw_of(&rec, "DATA"));
            assert_eq!(v[0], 700.0 * FO4_TO_SF_SPATIAL);

                    let mut rec = new_record("SCOL");
            let ragged = vec![9u8; SCOL_PLACEMENT_ROW_LEN + 3];
            push_bytes(&mut rec, "DATA", ragged.clone());

            rescale_scol_placements(&mut rec);

            // DATA is required:true on both schemas, so a malformed row count must not cost the record its placements.
            assert_eq!(raw_of(&rec, "DATA"), ragged.as_slice());

                    let mut rec = new_record("STAT");
            let row = fo4_placement_row([256.0, 0.0, 0.0], [0.0, 0.0, 0.0], 1.0);
            push_bytes(&mut rec, "DATA", row.clone());

            rescale_scol_placements(&mut rec);

            assert_eq!(raw_of(&rec, "DATA"), row.as_slice());
        }
    }

    fn fo4_placement_row(pos: [f32; 3], rot: [f32; 3], scale: f32) -> Vec<u8> {
        let mut row = Vec::with_capacity(SCOL_PLACEMENT_ROW_LEN);
        for v in pos.iter().chain(rot.iter()).chain(std::iter::once(&scale)) {
            row.extend_from_slice(&v.to_le_bytes());
        }
        assert_eq!(row.len(), SCOL_PLACEMENT_ROW_LEN);
        row
    }

    fn obnd_row(bounds: [i16; 6]) -> Vec<u8> {
        let mut row = Vec::new();
        for v in bounds {
            row.extend_from_slice(&v.to_le_bytes());
        }
        row
    }

    #[test]
    fn obnd_becomes_six_f32_metres() {
        let out = scale_object_bounds(&obnd_row([-700, -70, 0, 700, 70, 1400])).unwrap();
        assert_eq!(out.len(), 24, "Starfield OBND is 6 x f32");
        let expected = [-700.0, -70.0, 0.0, 700.0, 70.0, 1400.0].map(|v: f32| v * FO4_TO_SF_SPATIAL);
        for (got, want) in f32s(&out).iter().zip(expected) {
            assert!((got - want).abs() < 1e-5, "{got} vs {want}");
        }
        assert!(scale_object_bounds(&[0u8; 10]).is_none());
        assert!(scale_object_bounds(&[0u8; 24]).is_none(), "already converted");
        {
            for sig in ["STAT", "SCOL", "WEAP", "NPC_", "ARMO", "WATR"] {
                let mut rec = new_record(sig);
                push_bytes(&mut rec, "OBND", obnd_row([-70, -70, 0, 70, 70, 140]));
                rescale_object_bounds(&mut rec);
                let once = raw_of(&rec, "OBND").to_vec();
                assert_eq!(once.len(), 24, "sig {sig}");
                rescale_object_bounds(&mut rec);
                assert_eq!(raw_of(&rec, "OBND"), once.as_slice(), "sig {sig}: second pass is a no-op");
            }
        }
    }

    /// A synthetic FO4 `WATR.DNAM` whose every f32 slot holds its own field
    /// index, so a mis-mapped offset shows up as the wrong number.
    fn indexed_fo4_water_dnam() -> Vec<u8> {
        let mut d = vec![0u8; FO4_WATR_DNAM_LEN];
        let float_offsets = [0usize, 12, 16, 20, 24, 28, 32]
            .into_iter()
            .chain((40..96).step_by(4))
            .chain((100..192).step_by(4));
        for offset in float_offsets {
            d[offset..offset + 4].copy_from_slice(&(offset as f32).to_le_bytes());
        }
        d[36..40].copy_from_slice(&[11, 22, 33, 44]);
        d
    }

    #[test]
    fn watr_dnam_maps_underwater_surface_and_noise_blocks() {
        let src = indexed_fo4_water_dnam();
        let out = fo4_watr_dnam_to_starfield(&src).unwrap();
        assert_eq!(out.len(), SF_WATR_DNAM_LEN);
        let v = f32s(&out);

        assert_eq!(v[0], 0.0 * FO4_TO_SF_SPATIAL); // depth amount (fo4 +0)
        assert_eq!(v[1], SF_WATR_ABSORPTION_RED);
        assert_eq!(v[2], SF_WATR_ABSORPTION_GREEN);
        assert_eq!(v[3], SF_WATR_ABSORPTION_BLUE);
        assert_eq!(v[4], SF_WATR_CONCENTRATION_PHYTOPLANKTON);
        assert_eq!(v[7], SF_WATR_CONCENTRATION_OCEANNESS);
        assert_eq!(&out[32..36], &[11, 22, 33, 44]); // underwater colour
        assert_eq!(v[9], 40.0); // underwater fog amount (fo4 +40), unscaled
        assert_eq!(v[10], 44.0 * FO4_TO_SF_SPATIAL); // near fog (fo4 +44)
        assert_eq!(v[11], 48.0 * FO4_TO_SF_SPATIAL); // far fog (fo4 +48)
        assert_eq!(v[12], 52.0); // normal magnitude (fo4 +52)
        assert_eq!(v[13], 56.0); // shallow normal falloff (fo4 +56)
        assert_eq!(v[14], 60.0); // deep normal falloff (fo4 +60)
        assert_eq!(v[15], 72.0); // surface effect falloff (fo4 +72)
        assert_eq!(&v[16..21], &[76.0, 80.0, 84.0, 88.0, 92.0]); // displacement
        assert_eq!(&v[21..24], &[128.0, 132.0, 136.0]); // noise wind direction
        assert_eq!(&v[24..27], &[140.0, 144.0, 148.0]); // noise wind speed
        assert_eq!(&v[27..30], &[152.0, 156.0, 160.0]); // noise amplitude
        assert_eq!(
            &v[30..33],
            &[
                164.0 * FO4_TO_SF_SPATIAL,
                168.0 * FO4_TO_SF_SPATIAL,
                172.0 * FO4_TO_SF_SPATIAL
            ]
        );
        assert_eq!(
            &v[33..36],
            &[
                176.0 * FO4_TO_SF_SPATIAL,
                180.0 * FO4_TO_SF_SPATIAL,
                184.0 * FO4_TO_SF_SPATIAL
            ]
        );
        assert_eq!(v[36], SF_WATR_FLOWMAP_SCALE);
        assert_eq!(v[37], SF_WATR_ROUGHNESS);

        let mut src = indexed_fo4_water_dnam();
        src.truncate(188);
        let out = fo4_watr_dnam_to_starfield(&src).unwrap();
        assert_eq!(out.len(), SF_WATR_DNAM_LEN);
        {
                    let mut rec = new_record("WATR");
            push_bytes(&mut rec, "DNAM", indexed_fo4_water_dnam());

            relayout_watr_dnam(&mut rec);

            assert_eq!(raw_of(&rec, "DNAM").len(), SF_WATR_DNAM_LEN);

                    let mut rec = new_record("WATR");
            push_bytes(&mut rec, "DNAM", vec![0u8; 100]);

            relayout_watr_dnam(&mut rec);

            assert!(rec.rec.subs.is_empty());
        }
    }

    fn indexed_fo4_lgtm_data() -> Vec<u8> {
        let mut d = vec![0u8; FO4_LGTM_DATA_LEN];
        for offset in (0..FO4_LGTM_DATA_LEN).step_by(4) {
            d[offset..offset + 4].copy_from_slice(&(offset as f32).to_le_bytes());
        }
        d[0..12].copy_from_slice(&[1, 2, 3, 0, 4, 5, 6, 0, 7, 8, 9, 0]);
        d[20..28].copy_from_slice(&[0, 0, 0, 0, 90, 0, 0, 0]); // rotations XY, Z
        d
    }

    #[test]
    fn lighting_loses_the_ambient_block_and_rescales_distances() {
        let src = indexed_fo4_lgtm_data();
        let out = fo4_lgtm_data_to_starfield(&src).unwrap();
        assert_eq!(out.len(), SF_LGTM_DATA_LEN);
        assert_eq!(&out[..12], &src[..12]);
        assert_eq!(&out[20..28], &src[20..28], "rotations");
        assert_eq!(f32_at(&out, 28), 1.0, "a FO4 Directional Fade of 0 is not zero gravity");
        for (sf, fo4) in [(12, 12), (16, 16), (32, 32), (48, 80), (52, 84), (60, 92), (64, 96), (96, 128), (100, 132)] {
            assert_eq!(f32_at(&out, sf), fo4 as f32 * FO4_TO_SF_SPATIAL, "distance {sf} from FO4 {fo4}");
        }
        for (sf, fo4) in [(36, 36), (40, 72), (44, 76), (56, 88), (68, 100), (72, 104), (76, 108), (92, 124)] {
            assert_eq!(&out[sf..sf + 4], &src[fo4..fo4 + 4], "{sf} is FO4 {fo4}");
        }
        assert_eq!(&fo4_xcll_to_starfield(&src).unwrap()[104..], &[3, 0, 0, 0]);

        let short = fo4_lgtm_data_to_starfield(&src[..92]).unwrap();
        assert_eq!(&short[68..76], &[&src[8..12], &src[72..76]].concat()[..], "high fog takes the fog colours");
        assert_eq!((f32_at(&short, 76), f32_at(&short, 64)), (1.0, 10000.0 * FO4_TO_SF_SPATIAL));
        {
            let mut src = vec![0u8; FO4_LGTM_DALC_LEN];
            for (i, byte) in src.iter_mut().enumerate() {
                *byte = i as u8;
            }
            let out = fo4_lgtm_dalc_to_starfield(&src).unwrap();
            assert_eq!(out.len(), SF_LGTM_DALC_LEN);
            assert_eq!(out.as_slice(), &src[..SF_LGTM_DALC_LEN]);

                    let mut rec = new_record("LGTM");
            push_bytes(&mut rec, "DATA", indexed_fo4_lgtm_data());
            push_bytes(&mut rec, "DALC", vec![7u8; FO4_LGTM_DALC_LEN]);

            relayout_lgtm_data(&mut rec);
            relayout_lgtm_dalc(&mut rec);

            assert_eq!(raw_of(&rec, "DATA").len(), SF_LGTM_DATA_LEN);
            assert_eq!(raw_of(&rec, "DALC").len(), SF_LGTM_DALC_LEN);

                    let mut rec = new_record("LGTM");
            push_bytes(&mut rec, "DATA", indexed_fo4_lgtm_data());
            push_bytes(&mut rec, "DALC", vec![7u8; FO4_LGTM_DALC_LEN]);

            relayout_lgtm_data(&mut rec);
            relayout_lgtm_dalc(&mut rec);
            let first_data = raw_of(&rec, "DATA").to_vec();
            let first_dalc = raw_of(&rec, "DALC").to_vec();

            relayout_lgtm_data(&mut rec);
            relayout_lgtm_dalc(&mut rec);

            assert_eq!(raw_of(&rec, "DATA"), first_data.as_slice());
            assert_eq!(raw_of(&rec, "DALC"), first_dalc.as_slice());
        }
    }
}
