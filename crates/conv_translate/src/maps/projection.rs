//! Legacy FO4 target projections: the FO4-required subrecords a FNV/FO3/Skyrim record of a
//! `target_projection` route lacks, and the Skyrim HAZD/BPTD/IMAD lowerings.
//!
//! Struct values built by field name are written here laid out by the FO4 definition (`Kind::Fitted`).

use conv_core::plugin::{Sig, Sub};

use super::{push, text, zstr};
use crate::default::hand::{self, Leaf, Shape};
use crate::default::relayout::Relayout;
use crate::default::Kind;
use crate::driver::Cand;
use crate::plan::{Def, FieldDef};
use crate::site::Site;
use crate::slots::Hand;
use crate::world::{Warning, World};

type Blocker = &'static str;

fn has(c: &Cand, sig: &Sig) -> bool {
    c.rec.position(sig).is_some()
}

fn ensure(c: &mut Cand, sig: Sig, data: Vec<u8>, kind: Kind) {
    if !has(c, &sig) {
        push(c, sig, data, kind);
    }
}

fn ensure_empty_keywords(c: &mut Cand) {
    ensure(c, *b"KSIZ", vec![0; 4], Kind::Uint(4));
    ensure(c, *b"KWDA", Vec::new(), Kind::FormIds);
}

pub fn complete(world: &World, source: &str, c: &mut Cand) -> Result<(), Blocker> {
    let sig = c.rec.sig;
    let (fnv, fo3, sky) = (source == "fnv", source == "fo3", source == "skyrimse");
    let legacy = fnv || fo3;
    match &sig {
        b"AVIF" if legacy || sky => ensure(c, *b"NAM0", 0f32.to_le_bytes().to_vec(), Kind::Float),
        b"ASPC" if fo3 || sky => ensure(c, *b"WNAM", vec![0; 4], Kind::Uint(4)),
        b"CONT" | b"DOOR" | b"LIGH" if legacy || sky => ensure_empty_keywords(c),
        b"INGR" | b"TACT" if legacy => ensure_empty_keywords(c),
        b"TERM" if fo3 => ensure_empty_keywords(c),
        b"ARTO" | b"IDLM" | b"MSTT" if sky => ensure_empty_keywords(c),
        b"ENCH" | b"SPEL" if legacy => {
            ensure(c, *b"OBND", vec![0; 12], Kind::Bytes);
            if &sig == b"SPEL" {
                ensure_empty_keywords(c);
            }
        }
        b"LGTM" if legacy => lgtm_dalc(world, c)?,
        b"IMAD" if legacy && c.rec.warnings.iter().any(|w| w.kind == "fnv_creature_imagespace_curves_preserved") => {}
        b"IMAD" if legacy => neutral_imad(world, c)?,
        b"MISC" if legacy => legacy_misc_data(c)?,
        b"REGN" if legacy => {
            drop_regn_imposters(c);
            regn_lod_distance(c);
        }
        b"REGN" if sky || source == "oblivion" => regn_lod_distance(c),
        // Gamebryo TREE SNAM is the SpeedTree seed list; FO4's is the harvest sound.
        b"TREE" if legacy => super::retain(c, |s| s.sig != *b"SNAM"),
        b"IMAD" if sky => skyrim_imad(world, c)?,
        b"BPTD" if sky => skyrim_bptd(world, c)?,
        b"HAZD" if sky => skyrim_hazd(c)?,
        b"AACT" | b"KYWD" | b"LCRT" if sky => ensure(c, *b"TNAM", vec![0; 4], Kind::Uint(4)),
        b"EQUP" if sky => ensure(c, *b"ANAM", u32::MAX.to_le_bytes().to_vec(), Kind::Uint(4)),
        _ => {}
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum V {
    U(u64),
    F(f32),
}

/// One struct laid out by `fields` (each at its kind's width), values by field id.
fn fit(fields: &[FieldDef], value: impl Fn(&FieldDef) -> Result<V, Blocker>) -> Result<Vec<u8>, Blocker> {
    let mut out = Vec::new();
    for f in fields {
        let width = f.codec().and_then(crate::default::value::fixed_size).ok_or("fo4_struct_field_width_unknown")?;
        match value(f)? {
            V::U(v) => out.extend_from_slice(&v.to_le_bytes()[..width.min(8)]),
            V::F(v) => out.extend_from_slice(&v.to_le_bytes()[..width.min(4)]),
        }
    }
    Ok(out)
}

fn target_def<'w>(world: &'w World, rec: &Sig, sub: &Sig) -> Option<&'w Def> {
    let r = world.target_defs.rec(rec)?;
    Some(r.def(r.first(sub)?))
}

fn lgtm_dalc(world: &World, c: &mut Cand) -> Result<(), Blocker> {
    if has(c, b"DALC") {
        return Ok(());
    }
    // A raw DATA: ambient red/green/blue are its first three bytes.
    let at = c.rec.position(b"DATA").ok_or("lgtm_missing_ambient_color")?;
    let data = &c.rec.subs[at].data;
    if !c.kinds[at].is_bytes() || data.len() < 3 {
        return Err("lgtm_missing_ambient_color");
    }
    let rgb = [data[0], data[1], data[2]];
    let def = target_def(world, b"LGTM", b"DALC").ok_or("fo4_lgtm_dalc_schema_unavailable")?;
    let bytes = fit(&def.field_defs, |f| {
        Ok(if f.id.starts_with("ambient_colors_directional_") {
            let i = if f.id.contains("_red") {
                0
            } else if f.id.contains("_green") {
                1
            } else if f.id.contains("_blue") {
                2
            } else {
                return Err("fo4_lgtm_dalc_color_unregistered");
            };
            V::U(u64::from(rgb[i]))
        } else if f.id == "ambient_colors_fresnel_power" {
            V::F(1.0)
        } else {
            V::U(0)
        })
    })?;
    push(c, *b"DALC", bytes, Kind::Fitted);
    Ok(())
}

/// Two neutral rows (time 0 and 1) of a float `array_struct`.
fn neutral_imad_rows(def: &Def) -> Result<Vec<u8>, Blocker> {
    if !def.codec.as_deref().is_some_and(|c| c.starts_with("array_struct:")) || def.field_defs.is_empty() || def.field_defs.iter().any(|f| f.kind != "float32") {
        return Err("fo4_imad_array_shape_unregistered");
    }
    let mut out = Vec::new();
    for time in [0f32, 1.0] {
        out.extend(fit(&def.field_defs, |f| {
            Ok(V::F(if f.id.ends_with("_time") {
                time
            } else if f.id.contains("_mult_value") {
                1.0
            } else {
                0.0
            }))
        })?);
    }
    Ok(out)
}

const IMAD_COUNTS: [&str; 15] = [
    "tint_color",
    "blur_radius",
    "double_vision_strength",
    "radial_blur_strength",
    "radial_blur_ramp_up",
    "radial_blur_start",
    "dof_strength",
    "dof_distance",
    "dof_range",
    "radial_blur_ramp_down",
    "radial_blur_down_start",
    "fade_color",
    "motion_blur_strength",
    "vignette_radius",
    "vignette_strength",
];

fn neutral_imad_data(def: &Def) -> Result<Vec<u8>, Blocker> {
    fit(&def.field_defs, |f| {
        Ok(match (f.id.as_str(), f.kind.as_str()) {
            ("animatable", "uint32") => V::U(1),
            ("duration", "float32") => V::F(1.0),
            ("radial_blur_center_x" | "radial_blur_center_y", "float32") => V::F(0.5),
            (name, "uint32") if name.contains("_count") || IMAD_COUNTS.contains(&name) => V::U(2),
            (_, "uint32" | "uint8") => V::U(0),
            _ => return Err("fo4_imad_data_field_unregistered"),
        })
    })
}

/// The neutral FO4 IMAD; also the FNV Nellis image-space hook's base.
pub fn neutral_imad(world: &World, c: &mut Cand) -> Result<(), Blocker> {
    let defs = world.target_defs.rec(b"IMAD").ok_or("fo4_imad_schema_unavailable")?;
    let mut subs = Vec::new();
    for def in defs.defs.iter().filter(|d| d.required) {
        let data = if &def.sig == b"DNAM" {
            neutral_imad_data(def)?
        } else if def.codec.as_deref().is_some_and(|c| c.starts_with("array_struct:")) {
            neutral_imad_rows(def)?
        } else {
            return Err("fo4_imad_required_default_unregistered");
        };
        subs.push((def.sig, data));
    }
    super::retain(c, |s| s.sig == *b"EDID");
    for (sig, data) in subs {
        ensure(c, sig, data, Kind::Fitted);
    }
    c.rec.warnings.push(Warning::new("legacy_imad_neutral_target_replacement", ""));
    Ok(())
}

/// A 4-byte value gains FO4's `weight` float.
pub fn legacy_misc_data(c: &mut Cand) -> Result<(), Blocker> {
    let Some(at) = c.rec.position(b"DATA") else { return Ok(()) };
    let data = &c.rec.subs[at].data;
    let value: [u8; 4] = match c.kinds[at] {
        k if k.is_bytes() && data.len() == 4 => data[..4].try_into().unwrap(),
        k if k.is_bytes() => return Ok(()),
        Kind::Int(_) | Kind::Uint(_) if !data.is_empty() => {
            let mut b = [0u8; 8];
            let n = data.len().min(8);
            b[..n].copy_from_slice(&data[..n]);
            if matches!(c.kinds[at], Kind::Int(_)) && n < 8 && data[n - 1] & 0x80 != 0 {
                b[n..].fill(0xFF);
            }
            b[..4].try_into().unwrap()
        }
        _ => return Err("legacy_misc_data_shape_unverified"),
    };
    let mut out = value.to_vec();
    out.extend_from_slice(&0f32.to_le_bytes());
    c.rec.replace_data(at, out);
    c.kinds[at] = Kind::Bytes;
    Ok(())
}

/// FNV/FO3 region data type 8 (Imposters) has no FO4 equivalent: the `RDAT` goes with every
/// subrecord up to the next one.
const LEGACY_RDAT_IMPOSTERS: u32 = 8;

fn drop_regn_imposters(c: &mut Cand) {
    let mut in_imposter = false;
    let keep: Vec<bool> = c
        .rec
        .subs
        .iter()
        .map(|s| {
            if s.sig == *b"RDAT" {
                in_imposter = s.data.get(..4).is_some_and(|t| u32::from_le_bytes(t.try_into().unwrap()) == LEGACY_RDAT_IMPOSTERS);
            }
            !in_imposter
        })
        .collect();
    for at in (0..keep.len()).rev().filter(|&at| !keep[at]) {
        c.rec.remove_sub(at);
        c.kinds.remove(at);
    }
}

/// A `RLDM` of 4096 closes every `RDAT` region that has none and no sounds (`RDSA` must not follow it).
fn regn_lod_distance(c: &mut Cand) {
    let mut inserts = Vec::new();
    let (mut region, mut has_lod) = (false, false);
    for (at, s) in c.rec.subs.iter().enumerate() {
        if s.sig == *b"RDAT" {
            if region && !has_lod {
                inserts.push(at);
            }
            (region, has_lod) = (true, false);
        } else if region && matches!(&s.sig, b"RLDM" | b"RDSA") {
            has_lod = true;
        }
    }
    if region && !has_lod {
        inserts.push(c.rec.subs.len());
    }
    for at in inserts.into_iter().rev() {
        c.rec.insert_sub(at, Sub { sig: *b"RLDM", data: 4096f32.to_le_bytes().to_vec() });
        c.kinds.insert(at, Kind::Float);
    }
}

fn hand_field(world: &World, c: &Cand, at: usize, name: &str) -> Option<hand::Field> {
    let Kind::Hand(h) = c.kinds[at] else { return None };
    let shape = hand::shape(&world.source_defs, &c.source_sig, &c.rec.subs[at].sig, h, &c.rec.subs[at].data)?;
    let Shape::Struct(fields) = shape else { return None };
    fields.into_iter().find(|f| f.name == name)
}

fn skyrim_imad(world: &World, c: &mut Cand) -> Result<(), Blocker> {
    let mut dnams = (0..c.rec.subs.len()).filter(|&i| c.rec.subs[i].sig == *b"DNAM");
    let at = dnams.next().ok_or("skyrim_imad_dnam_missing")?;
    if dnams.next().is_some() {
        return Err("skyrim_imad_dnam_duplicate");
    }
    // A `Fitted` DNAM is one the pair's pre rule already wrote at the FO4 layout, vignette counts set
    // (conv_rules_skyrim `widen-imad`).
    let fitted = c.kinds[at] == Kind::Fitted;
    if !fitted && !matches!(c.kinds[at], Kind::Hand(_)) {
        return Err("skyrim_imad_dnam_shape_unverified");
    }
    for name in ["vignette_radius", "vignette_strength"].into_iter().filter(|_| !fitted) {
        let f = hand_field(world, c, at, name).ok_or("skyrim_imad_dnam_count_missing")?;
        if !matches!(f.leaf, Leaf::Uint | Leaf::Int) {
            return Err("skyrim_imad_dnam_count_shape_unverified");
        }
        let data = &mut c.rec.subs[at].data;
        data[f.off..f.off + f.width].copy_from_slice(&2u64.to_le_bytes()[..f.width]);
    }
    let defs = world.target_defs.rec(b"IMAD").ok_or("fo4_imad_schema_unavailable")?;
    for sig in [*b"NAM5", *b"NAM6"] {
        let def = defs.def(defs.first(&sig).ok_or("fo4_imad_array_schema_unavailable")?);
        let rows = neutral_imad_rows(def)?;
        ensure(c, sig, rows, Kind::Fitted);
    }
    Ok(())
}

fn skyrim_hazd(c: &mut Cand) -> Result<(), Blocker> {
    let at = c.rec.position(b"DATA").ok_or("skyrim_hazd_missing_data")?;
    c.rec.subs[at].sig = *b"DNAM";
    // The Skyrim fields are FO4's first ten, in order; FO4 appends three taper floats (0.0).
    match c.kinds[at] {
        Kind::Hand(Hand::HazdData) => c.kinds[at] = Kind::Fitted,
        // Laid out for FO4 once extended, so pass E keeps its FormRef sites (the Skyrim rules add them).
        k if k.is_bytes() && c.rec.subs[at].data.len() == 40 => c.kinds[at] = Kind::Fitted,
        _ => return Err("skyrim_hazd_data_shape_unverified"),
    }
    c.rec.subs[at].data.extend_from_slice(&[0; 12]);
    Ok(())
}

fn skyrim_bpnd(world: &World, c: &Cand, at: usize) -> Result<Vec<u8>, Blocker> {
    if !c.kinds[at].is_bytes() {
        return Err("skyrim_bptd_bpnd_shape_unverified");
    }
    let relayout = Relayout::legacy_bptd(&world.config.source_game, &world.config.target_game).ok_or("skyrim_bptd_target_schema_unavailable")?;
    let mut out = relayout.apply_at("BPTD", "BPND", &c.rec.subs[at].data, None).ok_or("skyrim_bptd_bpnd_shape_unverified")?;
    let (off, width) = relayout.target_field("BPTD", "BPND", "actor_value").ok_or("fo4_bptd_actor_value_layout_unavailable")?;
    out[off..off + width].fill(0);
    Ok(out)
}

/// Every body-part row is checked for scope, `BPND` relaid, and FO4's required row tail (`ENAM`…`DNAM`) appended after each `NAM5`.
fn skyrim_bptd(world: &World, c: &mut Cand) -> Result<(), Blocker> {
    let (mut bptn, mut node, mut vats, mut bpnd, mut nam1, mut nam4) = (false, None::<String>, None::<String>, false, false, false);
    let mut rows = 0;
    let mut out: Vec<(Sub, Kind, Vec<Site>)> = Vec::new();
    for at in 0..c.rec.subs.len() {
        let mut sub = c.rec.subs[at].clone();
        let mut kind = c.kinds[at];
        let mut sites: Vec<Site> = c.rec.sites_in(at).cloned().collect();
        match &sub.sig {
            b"BPTN" => {
                if bptn || node.is_some() || vats.is_some() || bpnd || nam1 || nam4 {
                    return Err("skyrim_bptd_bptn_duplicate_or_prior_scope_incomplete");
                }
                text(c, at).ok_or("skyrim_bptd_bptn_shape_unverified")?;
                bptn = true;
            }
            b"BPNN" => {
                if !bptn || node.is_some() || vats.is_some() || bpnd || nam1 || nam4 {
                    return Err("skyrim_bptd_incomplete_or_duplicate_row");
                }
                node = Some(text(c, at).ok_or("skyrim_bptd_bpnn_shape_unverified")?);
            }
            b"BPNT" => {
                if !bptn || node.is_none() || vats.is_some() || bpnd || nam1 || nam4 {
                    return Err("skyrim_bptd_bpnt_out_of_scope_or_duplicate");
                }
                vats = Some(text(c, at).ok_or("skyrim_bptd_bpnt_shape_unverified")?);
            }
            b"BPND" => {
                if !bptn || node.is_none() || vats.is_none() || bpnd || nam1 || nam4 {
                    return Err("skyrim_bptd_bpnd_missing_scoped_names_or_duplicate");
                }
                sub.data = skyrim_bpnd(world, c, at)?;
                sites.clear();
                kind = Kind::Bytes;
                bpnd = true;
            }
            b"NAM1" => {
                if !bptn || !bpnd || nam1 || nam4 {
                    return Err("skyrim_bptd_nam1_out_of_scope_or_duplicate");
                }
                text(c, at).ok_or("skyrim_bptd_nam1_shape_unverified")?;
                nam1 = true;
            }
            b"NAM4" => {
                if !bptn || !bpnd || !nam1 || nam4 {
                    return Err("skyrim_bptd_nam4_out_of_scope_or_duplicate");
                }
                text(c, at).ok_or("skyrim_bptd_nam4_shape_unverified")?;
                nam4 = true;
            }
            b"NAM5" => {
                if !bptn || !bpnd || !nam1 || !nam4 {
                    return Err("skyrim_bptd_nam5_out_of_scope_or_incomplete_tail");
                }
                match (kind.is_bytes(), text(c, at)) {
                    (true, _) if sub.data.is_empty() => {}
                    (false, Some(t)) if t.is_empty() => {
                        sub.data.clear();
                        sites.clear();
                        kind = Kind::Bytes;
                    }
                    (true, _) | (false, Some(_)) => return Err("skyrim_bptd_nam5_nonempty_payload"),
                    _ => return Err("skyrim_bptd_nam5_shape_unverified"),
                }
            }
            _ => {}
        }
        let tail = sub.sig == *b"NAM5";
        out.push((sub, kind, sites));
        if tail {
            let n = node.take().unwrap_or_default();
            let v = vats.take().unwrap_or_else(|| n.clone());
            let null = || (vec![0u8; 4], Kind::Uint(4));
            for (sig, (data, kind)) in [
                (*b"ENAM", (zstr(&n), Kind::Str)),
                (*b"FNAM", (zstr(&v), Kind::Str)),
                (*b"BNAM", null()),
                (*b"INAM", null()),
                (*b"JNAM", null()),
                (*b"CNAM", null()),
                (*b"NAM2", null()),
                (*b"DNAM", (zstr(""), Kind::Str)),
            ] {
                out.push((Sub { sig, data }, kind, Vec::new()));
            }
            rows += 1;
            (bptn, bpnd, nam1, nam4) = (false, false, false, false);
        }
    }
    if rows == 0 || bptn || node.is_some() || vats.is_some() || bpnd || nam1 || nam4 {
        return Err("skyrim_bptd_missing_or_incomplete_rows");
    }
    c.rec.subs.clear();
    c.rec.sites.clear();
    c.kinds.clear();
    for (i, (sub, kind, sites)) in out.into_iter().enumerate() {
        c.rec.subs.push(sub);
        c.kinds.push(kind);
        c.rec.sites.extend(sites.into_iter().map(|s| Site { sub: i as u32, ..s }));
    }
    c.rec.warnings.push(Warning::new("skyrim_bptd_target_tail_degraded", ""));
    Ok(())
}
