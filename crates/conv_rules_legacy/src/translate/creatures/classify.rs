//! The per-signature readiness checks, embedded references and fallback warnings the creature dependency planner reads.
//! Raw FormIDs resolve against the world's source. On the legacy schemas a `struct:` codec decodes to bytes, so struct
//! entries only occur for hand-decoded subrecords (`LVLC.LVLO`, `IDLE.ANAM`, `IMAD.DNAM`).

use conv_core::error::ConversionError;
use std::collections::BTreeSet;

use conv_translate::default::Kind;
use conv_translate::site::{FormKey, SiteKind};
use conv_translate::world::World;

use crate::translate::fields::{Entry, V};
use crate::translate::lane_a::raw_key;

pub type Refs = Vec<(FormKey, String)>;

fn u16_at(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes(b[o..o + 2].try_into().unwrap())
}

fn u32_at(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}

fn f32_at(b: &[u8], o: usize) -> f32 {
    f32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}

fn lower(sig: &[u8; 4]) -> String {
    String::from_utf8_lossy(sig).to_ascii_lowercase()
}

pub fn is_string(e: &Entry) -> bool {
    matches!(e.kind, Kind::Str | Kind::LStr)
}

fn is_fk(e: &Entry) -> bool {
    matches!(e.v(), V::Fk(_))
}

fn bytes_len(e: &Entry, n: usize) -> bool {
    e.raw().is_some_and(|b| b.len() == n)
}

fn is_struct(e: &Entry) -> bool {
    matches!(e.v(), V::Struct)
}

fn finish(reasons: BTreeSet<String>) -> Vec<String> {
    reasons.into_iter().collect()
}

fn scalar_u64(e: &Entry) -> Option<u64> {
    match e.kind {
        Kind::Bool => Some(u64::from(e.data.first().copied().unwrap_or(0))),
        _ => match e.v() {
            V::Uint(v) => Some(v),
            V::Int(v) => u64::try_from(v).ok(),
            V::Bytes(b) if b.len() == 1 => Some(u64::from(b[0])),
            _ => None,
        },
    }
}

fn nonzero(e: &Entry) -> bool {
    match e.kind {
        Kind::None => false,
        Kind::Str | Kind::LStr => true,
        Kind::Float => f32_at(&e.data, 0).to_bits() != 0,
        Kind::FormId | Kind::FormIds => e.sites.iter().any(|(_, s)| matches!(s, SiteKind::FormRef(k) if k.local != 0)),
        _ => e.data.iter().any(|&b| b != 0) || !e.sites.is_empty(),
    }
}

fn exact<'a>(entries: &'a [Entry], sig: &[u8; 4]) -> Option<&'a Entry> {
    let mut all = entries.iter().filter(|e| e.is(sig));
    let first = all.next()?;
    all.next().is_none().then_some(first)
}

fn resolve(world: &World, raw: u32, err: impl FnOnce() -> String) -> Result<FormKey, ConversionError> {
    raw_key(world, raw).ok_or_else(|| ConversionError::Missing(err()))
}

const AMMO_PRESERVED: &[[u8; 4]] = &[*b"EDID", *b"OBND", *b"FULL", *b"MODL", *b"DEST", *b"DSTD", *b"DMDL", *b"DSTF", *b"YNAM", *b"ZNAM", *b"ONAM"];
const AMMO_NON_RUNTIME: &[[u8; 4]] = &[*b"MODB", *b"MODT", *b"MODS", *b"MODD", *b"ICON", *b"MICO", *b"DMDT", *b"QNAM"];

fn raw_dat2(b: &[u8]) -> Option<(u32, u32, f32, u32, f32)> {
    if !matches!(b.len(), 12 | 20) {
        return None;
    }
    let (consumed, pct) = if b.len() == 20 { (u32_at(b, 12), f32_at(b, 16)) } else { (0, 0.0) };
    Some((u32_at(b, 0), u32_at(b, 4), f32_at(b, 8), consumed, pct))
}

/// `DAT2` as (projectiles per shot, projectile, weight, consumed ammo, consumed percentage).
type Dat2 = (u32, Option<FormKey>, f32, Option<FormKey>, f32);

/// `Ok(true)` when the record's one raw `DAT2` resolves (it then reads as the typed struct).
pub fn decode_ammo_dat2(world: &World, entries: &[Entry]) -> Result<bool, ConversionError> {
    let mut all = entries.iter().filter(|e| e.is(b"DAT2"));
    let Some(e) = all.next() else { return Ok(false) };
    if all.next().is_some() {
        return Err(ConversionError::InvalidData("legacy_ammo_field_multiplicity_dat2".into()));
    }
    let Some(b) = e.raw() else { return Ok(false) };
    let (_, projectile, _, consumed, _) = raw_dat2(b).ok_or(ConversionError::InvalidData("legacy_ammo_invalid_dat2".into()))?;
    for raw in [projectile, consumed] {
        if raw != 0 {
            resolve(world, raw, || format!("legacy_ammo_unresolved_raw_formid_{raw:08x}"))?;
        }
    }
    Ok(true)
}

fn source_dat2(world: &World, e: &Entry, decoded: bool) -> Option<Dat2> {
    let (per_shot, projectile, weight, consumed, pct) = raw_dat2(e.raw()?)?;
    if decoded {
        let typed = |raw: u32| (raw != 0).then(|| raw_key(world, raw)).flatten().filter(|k| k.local != 0);
        return Some((per_shot, typed(projectile), weight, typed(consumed), pct));
    }
    (projectile == 0 && consumed == 0).then_some((per_shot, None, weight, None, pct))
}

/// `DATA`: (speed, flags, value, clip rounds).
fn source_ammo_data(e: &Entry) -> Option<(f32, u8, u32, u8)> {
    let b = e.raw().filter(|b| b.len() == 13)?;
    if b[5..8].iter().any(|&x| x != 0) {
        return None;
    }
    Some((f32_at(b, 0), b[4], u32::try_from(u32_at(b, 8) as i32).ok()?, b[12]))
}

pub fn classify_ammo(world: &World, entries: &[Entry], fnv: bool, decoded: bool) -> Vec<String> {
    let mut reasons = Vec::new();
    for e in entries {
        if AMMO_PRESERVED.contains(&e.sig) || AMMO_NON_RUNTIME.contains(&e.sig) || matches!(&e.sig, b"RCIL" | b"DATA" | b"DAT2" | b"SCRI") {
            continue;
        }
        reasons.push(format!("legacy_ammo_unsupported_runtime_field_{}", lower(&e.sig)));
    }
    let exact_field = |sig: &[u8; 4], reasons: &mut Vec<String>| {
        let mut all = entries.iter().filter(|e| e.is(sig));
        let first = all.next();
        if all.next().is_some() {
            reasons.push(format!("legacy_ammo_field_multiplicity_{}", lower(sig)));
            return None;
        }
        first
    };
    if exact_field(b"DATA", &mut reasons).and_then(source_ammo_data).is_none() {
        reasons.push("legacy_ammo_invalid_data".into());
    }
    let weight = if fnv {
        let dat2 = exact_field(b"DAT2", &mut reasons).and_then(|e| source_dat2(world, e, decoded));
        if dat2.is_none() {
            reasons.push("legacy_ammo_invalid_dat2".into());
        }
        dat2.map_or(f32::NAN, |d| d.2)
    } else {
        if entries.iter().any(|e| e.is(b"DAT2")) {
            reasons.push("legacy_ammo_fo3_unexpected_dat2".into());
        }
        0.0
    };
    if !weight.is_finite() || weight < 0.0 {
        reasons.push("legacy_ammo_invalid_weight".into());
    }
    reasons.sort();
    reasons.dedup();
    reasons
}

pub fn ammo_fallback_warnings(world: &World, entries: &[Entry], fnv: bool, decoded: bool) -> Vec<String> {
    let Some((speed, flags, _, clip)) = exact(entries, b"DATA").and_then(source_ammo_data) else { return Vec::new() };
    let mut w = Vec::new();
    if speed.to_bits() != 1.0f32.to_bits() {
        w.push("legacy_ammo_speed_omitted_in_favor_of_projectile_defaults");
    }
    if flags & !0x03 != 0 {
        w.push("legacy_ammo_unmapped_flag_bits_omitted");
    }
    if clip != 0 {
        w.push("legacy_ammo_clip_rounds_omitted");
    }
    if fnv {
        let Some((per_shot, _, _, consumed, pct)) = exact(entries, b"DAT2").and_then(|e| source_dat2(world, e, decoded)) else { return Vec::new() };
        if per_shot != 1 {
            w.push("legacy_ammo_multi_projectile_count_uses_single_projectile");
        }
        if consumed.is_some() || pct.to_bits() != 0.0f32.to_bits() {
            w.push("legacy_ammo_consumption_chain_omitted");
        }
    }
    if entries.iter().any(|e| e.is(b"SCRI")) {
        w.push("legacy_ammo_script_omitted");
    }
    let mut w: Vec<String> = w.into_iter().map(str::to_string).collect();
    w.sort();
    w.dedup();
    w
}

pub fn ammo_refs(world: &World, entries: &[Entry]) -> Result<Refs, ConversionError> {
    let mut all = entries.iter().filter(|e| e.is(b"DAT2"));
    let Some(e) = all.next() else { return Ok(Vec::new()) };
    if all.next().is_some() {
        return Err(ConversionError::InvalidData("legacy_ammo_field_multiplicity_dat2".into()));
    }
    let Some(b) = e.raw() else { return Ok(Vec::new()) };
    let (_, projectile, _, consumed, _) = raw_dat2(b).ok_or(ConversionError::InvalidData("legacy_ammo_invalid_dat2".into()))?;
    let mut out = Vec::new();
    for (raw, locator) in [(projectile, "DAT2[0].projectile@4"), (consumed, "DAT2[0].consumed_ammo@12")] {
        if raw != 0 {
            out.push((resolve(world, raw, || format!("legacy_ammo_unresolved_raw_formid_{raw:08x}"))?, locator.to_string()));
        }
    }
    Ok(out)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum AmmoEffectChannel {
    Damage,
    Spread,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum AmmoEffectOperation {
    Add,
    Multiply,
    Subtract,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AmmoEffectFold {
    pub channel: AmmoEffectChannel,
    pub operation: AmmoEffectOperation,
    pub value_bits: u32,
}

/// The fold, or the reasons it is blocked.
pub fn classify_ammo_effect(sig: &[u8; 4], entries: &[Entry]) -> Result<AmmoEffectFold, Vec<String>> {
    let mut r: Vec<String> = Vec::new();
    if sig != b"AMEF" {
        r.push("legacy_ammo_effect_wrong_signature".into());
    }
    if entries.iter().any(|e| !matches!(&e.sig, b"EDID" | b"FULL" | b"DATA")) {
        r.push("legacy_ammo_effect_unsupported_runtime_field".into());
    }
    let mut data = entries.iter().filter(|e| e.is(b"DATA"));
    let parsed = data.next().and_then(|e| e.raw()).filter(|b| b.len() == 12).map(|b| (u32_at(b, 0), u32_at(b, 4), f32_at(b, 8)));
    if data.next().is_some() {
        r.push("legacy_ammo_effect_field_multiplicity_data".into());
    }
    let Some((kind, operation, value)) = parsed else {
        r.push("legacy_ammo_effect_invalid_data".into());
        r.sort();
        r.dedup();
        return Err(r);
    };
    if !value.is_finite() {
        r.push("legacy_ammo_effect_nonfinite_value".into());
    }
    let operation = match operation {
        0 => Some(AmmoEffectOperation::Add),
        1 => Some(AmmoEffectOperation::Multiply),
        2 => Some(AmmoEffectOperation::Subtract),
        _ => {
            r.push("legacy_ammo_effect_unknown_operation".into());
            None
        }
    };
    let channel = match kind {
        0 => Some(AmmoEffectChannel::Damage),
        3 => Some(AmmoEffectChannel::Spread),
        1 => {
            r.push("legacy_ammo_effect_damage_resistance_has_no_exact_fo4_ammo_semantics".into());
            None
        }
        2 => {
            r.push("legacy_ammo_effect_damage_threshold_is_flat_not_fo4_armor_penetration".into());
            None
        }
        4 => {
            r.push("legacy_ammo_effect_weapon_condition_has_no_fo4_runtime_system".into());
            None
        }
        5 => {
            r.push("legacy_ammo_effect_fatigue_is_not_fo4_action_points".into());
            None
        }
        _ => {
            r.push("legacy_ammo_effect_unknown_type".into());
            None
        }
    };
    if r.is_empty() {
        Ok(AmmoEffectFold { channel: channel.unwrap(), operation: operation.unwrap(), value_bits: value.to_bits() })
    } else {
        r.sort();
        r.dedup();
        Err(r)
    }
}

const LEGACY_BPND_LEN: usize = 84;
const FO4_BPND_LEN: usize = 101;
const BPND_SLOTS: [(&str, usize); 6] = [
    ("explodable_debris", 12),
    ("explodable_explosion", 16),
    ("severable_debris", 32),
    ("severable_explosion", 36),
    ("severable_impact_dataset", 68),
    ("explodable_impact_dataset", 72),
];

pub fn classify_body_part_data(sig: &[u8; 4], entries: &[Entry]) -> Vec<String> {
    let mut r = BTreeSet::new();
    if sig != b"BPTD" {
        r.insert("legacy_body_part_wrong_signature".to_string());
    }
    let (mut edid, mut model, mut rows, mut ragdoll) = (0, 0, [0usize; 8], 0);
    for e in entries {
        let s = is_string(e);
        match &e.sig {
            b"EDID" if s => edid += 1,
            b"MODL" if s => model += 1,
            b"BPTN" if s => rows[0] += 1,
            b"BPNN" if s => rows[1] += 1,
            b"BPNT" if s => rows[2] += 1,
            b"BPNI" if s => rows[3] += 1,
            b"BPND" => {
                rows[4] += 1;
                match e.raw() {
                    Some(b) if b.len() == LEGACY_BPND_LEN => {
                        if !matches!(b[5], 0..=14) {
                            r.insert("legacy_body_part_part_type_unverified".to_string());
                        }
                        if !matches!(b[7], 0xff | 25..=31) {
                            r.insert("legacy_body_part_actor_value_unverified".to_string());
                        }
                    }
                    Some(b) if b.len() == FO4_BPND_LEN => {}
                    Some(b) => {
                        r.insert(format!("legacy_body_part_bpnd_length_{}_unverified", b.len()));
                    }
                    None if is_struct(e) => {}
                    None => {
                        r.insert("legacy_body_part_bpnd_shape_unverified".to_string());
                    }
                }
            }
            b"NAM1" if s => rows[5] += 1,
            b"NAM4" if s => rows[6] += 1,
            b"NAM5" if e.raw().is_some() => rows[7] += 1,
            b"RAGA" if is_fk(e) => ragdoll += 1,
            b"EDID" | b"MODL" | b"BPTN" | b"BPNN" | b"BPNT" | b"BPNI" | b"NAM1" | b"NAM4" | b"NAM5" | b"RAGA" => {
                r.insert("legacy_body_part_subrecord_shape_unverified".to_string());
            }
            _ => {
                r.insert("legacy_body_part_subrecord_unverified".to_string());
            }
        }
    }
    if edid != 1 || model != 1 {
        r.insert("legacy_body_part_header_multiplicity_unverified".to_string());
    }
    let n = rows[4];
    if n == 0 || rows[1..].iter().enumerate().any(|(i, c)| i != 3 && *c != n) || rows[0] > n {
        r.insert("legacy_body_part_row_multiplicity_unverified".to_string());
    }
    if ragdoll > 1 {
        r.insert("legacy_body_part_ragdoll_multiplicity_unverified".to_string());
    }
    finish(r)
}

pub fn body_part_fallback_warnings(sig: &[u8; 4], entries: &[Entry]) -> Vec<String> {
    if !classify_body_part_data(sig, entries).is_empty() {
        return Vec::new();
    }
    let mut w = BTreeSet::new();
    for b in entries.iter().filter(|e| e.is(b"BPND")).filter_map(Entry::raw).filter(|b| b.len() == LEGACY_BPND_LEN) {
        if b[4] & 0x36 != 0 {
            w.insert("legacy_body_part_ik_flags_omitted".to_string());
        }
        if b[4] & 0x40 != 0 {
            w.insert("legacy_body_part_absolute_hit_chance_flag_omitted".to_string());
        }
        if b[78] != 0 || b[79] != 0 {
            w.insert("legacy_body_part_unknown_trailing_fields_omitted".to_string());
        }
    }
    finish(w)
}

pub fn body_part_refs(world: &World, entries: &[Entry]) -> Result<Refs, ConversionError> {
    let mut out = Vec::new();
    for (row, e) in entries.iter().filter(|e| e.is(b"BPND")).enumerate() {
        let Some(b) = e.raw() else { continue };
        if b.len() != LEGACY_BPND_LEN {
            return Err(ConversionError::InvalidData(format!("legacy_body_part_bpnd_length_{}_unverified", b.len())));
        }
        for (slot, off) in BPND_SLOTS {
            let raw = u32_at(b, off);
            if raw & 0x00FF_FFFF != 0 {
                out.push((resolve(world, raw, || format!("legacy_body_part_unresolved_formid_{raw:08x}"))?, format!("BPND[{row}].{slot}@{off}")));
            }
        }
    }
    Ok(out)
}

pub fn classify_combat_style(sig: &[u8; 4], entries: &[Entry]) -> Vec<String> {
    let mut r = BTreeSet::new();
    if sig != b"CSTY" {
        r.insert("legacy_combat_style_wrong_signature".to_string());
    }
    let mut counts = [0usize; 4];
    for e in entries {
        let block = match &e.sig {
            b"EDID" if is_string(e) => {
                counts[0] += 1;
                continue;
            }
            b"CSTD" => Some((1, 92, "cstd")),
            b"CSAD" => Some((2, 84, "csad")),
            b"CSSD" => Some((3, 64, "cssd")),
            b"EDID" => {
                r.insert("legacy_combat_style_editor_id_shape_unverified".to_string());
                None
            }
            _ => {
                r.insert("legacy_combat_style_subrecord_unverified".to_string());
                None
            }
        };
        let Some((i, len, name)) = block else { continue };
        counts[i] += 1;
        match e.raw() {
            Some(b) if b.len() == len => {}
            Some(b) => {
                r.insert(format!("legacy_combat_style_{name}_length_{}_unverified", b.len()));
            }
            None if is_struct(e) => {}
            None => {
                r.insert(format!("legacy_combat_style_{name}_shape_unverified"));
            }
        }
    }
    if counts != [1, 1, 1, 1] {
        r.insert("legacy_combat_style_subrecord_multiplicity_unverified".to_string());
    }
    finish(r)
}

pub fn combat_style_fallback_warnings(sig: &[u8; 4], entries: &[Entry]) -> Vec<String> {
    if !classify_combat_style(sig, entries).is_empty() {
        return Vec::new();
    }
    vec!["legacy_combat_style_source_timing_and_skill_scalars_omitted".into(), "legacy_combat_style_uses_standard_fo4_creature_defaults".into()]
}

fn debris_data(b: &[u8]) -> bool {
    if b.len() < 3 || b[0] > 100 {
        return false;
    }
    let Some(t) = b[1..].iter().position(|&x| x == 0).map(|p| p + 1) else { return false };
    if t + 2 != b.len() || !matches!(b[t + 1], 0 | 1) {
        return false;
    }
    let Ok(path) = std::str::from_utf8(&b[1..t]) else { return false };
    let n = path.replace('/', "\\");
    !(path.is_empty() || path.contains(':') || n.starts_with('\\') || !n.to_ascii_lowercase().ends_with(".nif"))
}

pub fn classify_debris(sig: &[u8; 4], entries: &[Entry]) -> Vec<String> {
    let mut r = BTreeSet::new();
    if sig != b"DEBR" {
        r.insert("legacy_debris_wrong_signature".to_string());
    }
    let (mut eids, mut data, mut modt) = (0, 0, 0);
    for e in entries {
        match &e.sig {
            b"EDID" if is_string(e) => eids += 1,
            b"DATA" => {
                data += 1;
                if !e.raw().is_some_and(debris_data) {
                    r.insert("legacy_debris_data_shape_unverified".to_string());
                }
            }
            b"MODT" if e.raw().is_some() => modt += 1,
            b"EDID" | b"MODT" => {
                r.insert("legacy_debris_subrecord_shape_unverified".to_string());
            }
            _ => {
                r.insert("legacy_debris_subrecord_unverified".to_string());
            }
        }
    }
    if eids != 1 || data == 0 || modt > data {
        r.insert("legacy_debris_row_multiplicity_unverified".to_string());
    }
    finish(r)
}

const EXPL_DATA_LEN: usize = 52;
const EXPL_SLOTS: [(&str, usize); 4] = [("light", 12), ("sound_1", 16), ("impact_dataset", 28), ("sound_2", 32)];

pub fn classify_explosion(sig: &[u8; 4], entries: &[Entry]) -> Vec<String> {
    let mut r = BTreeSet::new();
    if sig != b"EXPL" {
        r.insert("legacy_explosion_wrong_signature".to_string());
    }
    let mut c = [0usize; 7];
    for e in entries {
        match &e.sig {
            b"EDID" if is_string(e) => c[0] += 1,
            b"OBND" if bytes_len(e, 12) => c[1] += 1,
            b"FULL" if is_string(e) => c[2] += 1,
            b"MODL" if is_string(e) => c[3] += 1,
            b"MODT" if e.raw().is_some() => c[4] += 1,
            b"MNAM" if is_fk(e) => c[5] += 1,
            b"DATA" => {
                c[6] += 1;
                match e.raw() {
                    Some(b) if b.len() == EXPL_DATA_LEN => {
                        if u32_at(b, 20) & !0x7f != 0 {
                            r.insert("legacy_explosion_flags_unverified".to_string());
                        }
                        if u32_at(b, 48) > 2 {
                            r.insert("legacy_explosion_sound_level_unverified".to_string());
                        }
                    }
                    _ => {
                        r.insert("legacy_explosion_data_shape_unverified".to_string());
                    }
                }
            }
            b"EDID" | b"OBND" | b"FULL" | b"MODL" | b"MODT" | b"MNAM" => {
                r.insert("legacy_explosion_subrecord_shape_unverified".to_string());
            }
            _ => {
                r.insert("legacy_explosion_subrecord_unverified".to_string());
            }
        }
    }
    if c[0] != 1 || c[1] != 1 || c[2] > 1 || c[3] != 1 || c[4] > 1 || c[5] > 1 || c[6] != 1 {
        r.insert("legacy_explosion_subrecord_multiplicity_unverified".to_string());
    }
    finish(r)
}

pub fn explosion_fallback_warnings(sig: &[u8; 4], entries: &[Entry]) -> Vec<String> {
    if !classify_explosion(sig, entries).is_empty() {
        return Vec::new();
    }
    let radiation = entries.iter().filter(|e| e.is(b"DATA")).filter_map(Entry::raw).any(|b| b.len() == EXPL_DATA_LEN && b[36..48].iter().any(|&x| x != 0));
    if radiation { vec!["legacy_explosion_radiation_requires_runtime_catalog".into()] } else { Vec::new() }
}

pub fn explosion_refs(world: &World, entries: &[Entry]) -> Result<Refs, ConversionError> {
    let mut out = Vec::new();
    for (i, e) in entries.iter().filter(|e| e.is(b"DATA")).enumerate() {
        let Some(b) = e.raw() else { continue };
        if b.len() != EXPL_DATA_LEN {
            return Err(ConversionError::InvalidData(format!("legacy_explosion_data_length_{}_unverified", b.len())));
        }
        for (slot, off) in EXPL_SLOTS {
            let raw = u32_at(b, off);
            if raw & 0x00FF_FFFF != 0 {
                out.push((resolve(world, raw, || format!("legacy_explosion_unresolved_formid_{raw:08x}"))?, format!("DATA[{i}].{slot}@{off}")));
            }
        }
    }
    Ok(out)
}

fn valid_xnam(b: &[u8]) -> bool {
    b.len() == 12 && u32_at(b, 0) & 0x00FF_FFFF != 0 && u32_at(b, 8) <= 3
}

fn faction_data_warnings(b: &[u8]) -> BTreeSet<String> {
    let mut w = BTreeSet::new();
    if !matches!(b.len(), 1 | 4) {
        w.insert("legacy_faction_data_shape_unverified".to_string());
        return w;
    }
    let (f1, f2) = (b[0], b.get(1).copied().unwrap_or(0));
    for (hit, code) in [
        (f1 & 0x02 != 0, "legacy_faction_evil_flag_has_no_fo4_semantic"),
        (f1 & !0x07 != 0, "legacy_faction_flags_1_unverified"),
        (f2 & 0x02 != 0, "legacy_faction_allow_sell_has_no_exact_fo4_semantic"),
        (f2 & !0x03 != 0, "legacy_faction_flags_2_unverified"),
        (b.get(2).copied().unwrap_or(0) != 0 || b.get(3).copied().unwrap_or(0) != 0, "legacy_faction_unknown_flag_bytes_nonzero"),
    ] {
        if hit {
            w.insert(code.to_string());
        }
    }
    w
}

pub fn classify_faction(sig: &[u8; 4], entries: &[Entry]) -> Vec<String> {
    let mut r = BTreeSet::new();
    if sig != b"FACT" {
        r.insert("legacy_faction_wrong_signature".to_string());
    }
    let (mut eids, mut data, mut ranks) = (0, 0, 0);
    for e in entries {
        match &e.sig {
            b"EDID" if is_string(e) => eids += 1,
            b"FULL" if is_string(e) => {}
            b"XNAM" if e.raw().is_some_and(valid_xnam) => {}
            b"DATA" => {
                data += 1;
                if !e.raw().is_some_and(|b| matches!(b.len(), 1 | 4)) {
                    r.insert("legacy_faction_data_shape_unverified".to_string());
                }
            }
            b"RNAM" => {
                ranks += 1;
                if !matches!(e.v(), V::Int(v) if v >= 0) {
                    r.insert("legacy_faction_rank_shape_unverified".to_string());
                }
            }
            b"MNAM" | b"FNAM" if is_string(e) => {}
            b"WMI1" if is_fk(e) => {}
            b"CNAM" if matches!(e.v(), V::Float(_)) => {}
            _ => {
                r.insert("legacy_faction_subrecord_shape_unverified".to_string());
            }
        }
    }
    if eids != 1 || data != 1 || ranks > 1 {
        r.insert("legacy_faction_field_multiplicity_unverified".to_string());
    }
    finish(r)
}

pub fn faction_fallback_warnings(sig: &[u8; 4], entries: &[Entry]) -> Vec<String> {
    if !classify_faction(sig, entries).is_empty() {
        return Vec::new();
    }
    let mut w = BTreeSet::new();
    for e in entries {
        match &e.sig {
            b"DATA" => {
                if let Some(b) = e.raw() {
                    w.extend(faction_data_warnings(b));
                }
            }
            b"WMI1" => {
                w.insert("legacy_faction_reputation_omitted".to_string());
            }
            b"CNAM" => {
                w.insert("legacy_faction_crime_multiplier_omitted".to_string());
            }
            _ => {}
        }
    }
    finish(w)
}

pub fn faction_refs(world: &World, entries: &[Entry]) -> Result<Refs, ConversionError> {
    let mut out = Vec::new();
    for (i, e) in entries.iter().filter(|e| e.is(b"XNAM")).enumerate() {
        let Some(b) = e.raw() else { continue };
        if !valid_xnam(b) && !(world.config.source_game == "oblivion" && b.len() == 8 && u32_at(b, 0) & 0x00ff_ffff != 0) {
            return Err(ConversionError::InvalidData("legacy_faction_xnam_shape_unverified".into()));
        }
        let raw = u32_at(b, 0);
        out.push((resolve(world, raw, || format!("legacy_faction_unresolved_xnam_formid_{raw:08x}"))?, format!("XNAM[{i}].faction@0")));
    }
    Ok(out)
}

const IMPACT_SLOTS: [&str; 12] = ["stone", "dirt", "grass", "glass", "metal", "wood", "organic", "cloth", "water", "hollow_metal", "organic_bug", "organic_glow"];

fn ipds_slots(len: usize) -> Result<usize, ConversionError> {
    match len {
        36 => Ok(9),
        40 => Ok(10),
        48 => Ok(12),
        n => Err(ConversionError::InvalidData(format!("legacy_impact_dataset_data_length_{n}_unverified"))),
    }
}

pub fn ipds_refs(world: &World, entries: &[Entry]) -> Result<Refs, ConversionError> {
    let mut out = Vec::new();
    for (i, e) in entries.iter().filter(|e| e.is(b"DATA")).enumerate() {
        let Some(b) = e.raw() else { continue };
        for (slot, name) in IMPACT_SLOTS.iter().enumerate().take(ipds_slots(b.len())?) {
            let off = slot * 4;
            let raw = u32_at(b, off);
            if raw & 0x00FF_FFFF != 0 {
                out.push((resolve(world, raw, || format!("legacy_impact_dataset_unresolved_formid_{raw:08x}"))?, format!("DATA[{i}].{name}@{off}")));
            }
        }
    }
    Ok(out)
}

/// The first reason, or none.
pub fn classify_impact_dataset(world: &World, sig: &[u8; 4], entries: &[Entry]) -> Vec<String> {
    let rows = || -> Result<(), ConversionError> {
        if sig != b"IPDS" {
            return Err(ConversionError::InvalidData("legacy_impact_dataset_wrong_signature".into()));
        }
        for e in entries {
            match &e.sig {
                b"EDID" if is_string(e) => {}
                b"DATA" => {}
                b"EDID" => return Err(ConversionError::InvalidData("legacy_impact_dataset_editor_id_shape_unverified".into())),
                _ => return Err(ConversionError::InvalidData("legacy_impact_dataset_subrecord_unverified".into())),
            }
        }
        let data = exact(entries, b"DATA").ok_or(ConversionError::InvalidData("legacy_impact_dataset_data_multiplicity_unverified".into()))?;
        let b = data.raw().ok_or(ConversionError::InvalidData("legacy_impact_dataset_data_shape_unverified".into()))?;
        for slot in 0..ipds_slots(b.len())? {
            let raw = u32_at(b, slot * 4);
            if raw & 0x00FF_FFFF != 0 {
                resolve(world, raw, || format!("legacy_impact_dataset_unresolved_formid_{raw:08x}"))?;
            }
        }
        Ok(())
    };
    rows().err().into_iter().map(|error| error.to_string()).collect()
}

fn scalar_f32(e: &Entry) -> Option<f32> {
    match e.v() {
        V::Float(v) => Some(v),
        V::Bytes(b) if b.len() == 4 => Some(f32_at(b, 0)),
        _ => None,
    }
}

fn scalar_u32(e: &Entry) -> Option<u32> {
    match e.v() {
        V::Bytes(b) if b.len() == 4 => Some(u32_at(b, 0)),
        _ => u32::try_from(scalar_u64(e)?).ok(),
    }
}

fn scalar_u16(e: &Entry) -> Option<u16> {
    match e.v() {
        V::Bytes(b) if b.len() == 2 => Some(u16_at(b, 0)),
        _ => u16::try_from(scalar_u64(e)?).ok(),
    }
}

fn impact_data(e: &Entry) -> Option<&[u8]> {
    e.raw().filter(|b| b.len() == 24)
}

fn decal_data(e: &Entry) -> Option<&[u8]> {
    e.raw().filter(|b| b.len() == 36)
}

pub fn classify_impact(sig: &[u8; 4], entries: &[Entry]) -> Vec<String> {
    let mut r = BTreeSet::new();
    if sig != b"IPCT" {
        r.insert("legacy_impact_wrong_signature".to_string());
    }
    let (mut data, mut decals) = (0, 0);
    for e in entries {
        match &e.sig {
            b"EDID" | b"MODL" if is_string(e) => {}
            b"MODB" if scalar_f32(e).is_some() => {}
            b"MODT" if e.raw().is_some() => {}
            b"MODD" if scalar_u64(e) == Some(0) => {}
            b"DATA" => {
                data += 1;
                if impact_data(e).is_none() {
                    r.insert("legacy_impact_data_shape_unverified".to_string());
                }
            }
            b"DODT" => {
                decals += 1;
                if decal_data(e).is_none() {
                    r.insert("legacy_decal_data_shape_unverified".to_string());
                }
            }
            b"DNAM" | b"SNAM" | b"NAM1" if is_fk(e) || scalar_u32(e) == Some(0) => {}
            b"MODS" => {
                r.insert("legacy_impact_alternate_texture_layout_unverified".to_string());
            }
            b"MODD" => {
                r.insert("legacy_impact_model_flags_not_fo4_equivalent".to_string());
            }
            sig => {
                r.insert(format!("legacy_impact_{}_shape_unverified", lower(sig)));
            }
        }
    }
    if data != 1 {
        r.insert("legacy_impact_data_multiplicity_unverified".to_string());
    }
    if decals > 1 {
        r.insert("legacy_impact_decal_multiplicity_unverified".to_string());
    }
    finish(r)
}

pub fn classify_texture_set(sig: &[u8; 4], entries: &[Entry]) -> Vec<String> {
    let mut r = BTreeSet::new();
    if sig != b"TXST" {
        r.insert("legacy_texture_set_wrong_signature".to_string());
    }
    let (mut decals, mut bounds) = (0, 0);
    for e in entries {
        match &e.sig {
            b"EDID" | b"TX00" | b"TX01" | b"TX02" | b"TX03" | b"TX04" | b"TX05" if is_string(e) => {}
            b"OBND" if bytes_len(e, 12) || is_struct(e) => bounds += 1,
            b"DODT" => {
                decals += 1;
                if decal_data(e).is_none() {
                    r.insert("legacy_texture_set_decal_data_shape_unverified".to_string());
                }
            }
            b"DNAM" if scalar_u16(e).is_some_and(|f| f <= 1) => {}
            sig => {
                r.insert(format!("legacy_texture_set_{}_shape_unverified", lower(sig)));
            }
        }
    }
    if decals > 1 {
        r.insert("legacy_texture_set_decal_multiplicity_unverified".to_string());
    }
    if bounds != 1 {
        r.insert("legacy_texture_set_bounds_multiplicity_unverified".to_string());
    }
    finish(r)
}

fn decal_fallback_warnings(entries: &[Entry], prefix: &str) -> Vec<String> {
    let mut w = BTreeSet::new();
    for e in entries {
        match &e.sig {
            b"DATA" => {
                if let Some(b) = impact_data(e)
                    && u32_at(b, 20) & !1 != 0
                {
                    w.insert(format!("{prefix}_unmapped_data_flags_omitted"));
                }
            }
            b"DODT" => {
                if let Some(b) = decal_data(e) {
                    if b[29] & 1 != 0 {
                        w.insert(format!("{prefix}_decal_parallax_omitted"));
                    }
                    if b[29] & !0x07 != 0 {
                        w.insert(format!("{prefix}_decal_unmapped_flags_omitted"));
                    }
                    if b[30] != 0 || b[31] != 0 {
                        w.insert(format!("{prefix}_decal_unknown_alpha_threshold_omitted"));
                    }
                    if b[35] != 0 {
                        w.insert(format!("{prefix}_decal_trailing_field_omitted"));
                    }
                }
            }
            _ => {}
        }
    }
    finish(w)
}

pub fn impact_fallback_warnings(sig: &[u8; 4], entries: &[Entry]) -> Vec<String> {
    if !classify_impact(sig, entries).is_empty() {
        return Vec::new();
    }
    decal_fallback_warnings(entries, "legacy_impact")
}

pub fn texture_set_fallback_warnings(sig: &[u8; 4], entries: &[Entry]) -> Vec<String> {
    if !classify_texture_set(sig, entries).is_empty() {
        return Vec::new();
    }
    decal_fallback_warnings(entries, "legacy_texture_set")
}

pub fn classify_key(sig: &[u8; 4], entries: &[Entry]) -> Vec<String> {
    let mut r = BTreeSet::new();
    if sig != b"KEYM" {
        r.insert("legacy_key_wrong_signature".to_string());
    }
    let (mut c, mut pickup, mut drop) = ([0usize; 8], 0, 0);
    for e in entries {
        match &e.sig {
            b"EDID" if is_string(e) => c[0] += 1,
            b"OBND" if bytes_len(e, 12) => c[1] += 1,
            b"FULL" if is_string(e) => c[2] += 1,
            b"MODL" if is_string(e) => c[3] += 1,
            b"MODT" if e.raw().is_some() => c[4] += 1,
            b"ICON" if is_string(e) => c[5] += 1,
            b"MICO" if is_string(e) => c[6] += 1,
            b"YNAM" if is_fk(e) => pickup += 1,
            b"ZNAM" if is_fk(e) => drop += 1,
            b"DATA" if bytes_len(e, 8) => c[7] += 1,
            _ => {
                r.insert("legacy_key_subrecord_shape_unverified".to_string());
            }
        }
    }
    if c[..4] != [1, 1, 1, 1] || c[4] > 1 || c[5..] != [1, 1, 1] {
        r.insert("legacy_key_field_multiplicity_unverified".to_string());
    }
    if pickup != 1 || drop != 1 {
        r.insert("legacy_key_pickup_drop_sound_pair_unverified".to_string());
    }
    finish(r)
}

pub fn classify_misc(sig: &[u8; 4], entries: &[Entry]) -> Vec<String> {
    let mut r = BTreeSet::new();
    if sig != b"MISC" {
        r.insert("legacy_misc_wrong_signature".to_string());
    }
    let (mut c, mut pickup, mut drop) = ([0usize; 9], 0, 0);
    for e in entries {
        match &e.sig {
            b"EDID" if is_string(e) => c[0] += 1,
            b"OBND" if bytes_len(e, 12) => c[1] += 1,
            b"FULL" if is_string(e) => c[2] += 1,
            b"MODL" if is_string(e) => c[3] += 1,
            b"MODT" if e.raw().is_some() => c[4] += 1,
            b"ICON" if is_string(e) => c[5] += 1,
            b"MICO" if is_string(e) => c[6] += 1,
            b"YNAM" if is_fk(e) => pickup += 1,
            b"ZNAM" if is_fk(e) => drop += 1,
            b"DATA" if bytes_len(e, 8) => c[7] += 1,
            b"SCRI" if is_fk(e) => {
                c[8] += 1;
                r.insert("legacy_misc_script_requires_nonportable_scpt".to_string());
            }
            _ => {
                r.insert("legacy_misc_subrecord_shape_unverified".to_string());
            }
        }
    }
    if c[0] != 1 || c[1] != 1 || c[2] != 1 || c[3] != 1 || c[4] > 1 || c[5] != 1 || c[6] > 1 || c[7] != 1 || c[8] > 1 {
        r.insert("legacy_misc_field_multiplicity_unverified".to_string());
    }
    if pickup != drop || pickup > 1 {
        r.insert("legacy_misc_pickup_drop_sound_pair_unverified".to_string());
    }
    finish(r)
}

fn parse_lvlo(b: &[u8]) -> Option<u32> {
    (b.len() == 12 && u32_at(b, 4) & 0x00FF_FFFF != 0).then(|| u32_at(b, 4))
}

pub fn classify_leveled_item(sig: &[u8; 4], entries: &[Entry]) -> Vec<String> {
    let mut r = BTreeSet::new();
    if sig != b"LVLI" {
        r.insert("legacy_leveled_item_wrong_signature".to_string());
    }
    for e in entries {
        match &e.sig {
            b"EDID" if is_string(e) => {}
            b"OBND" if bytes_len(e, 12) || is_struct(e) => {}
            b"LVLD" | b"LVLF" if matches!(e.v(), V::Uint(_) | V::Int(_)) => {}
            b"LVLG" if is_fk(e) => {}
            b"LVLO" => {
                let ready = match e.raw() {
                    Some(b) => parse_lvlo(b).is_some(),
                    None => is_struct(e) && e.sites.iter().any(|(_, s)| matches!(s, SiteKind::FormRef(_))),
                };
                if !ready {
                    r.insert("legacy_leveled_item_lvlo_shape_unverified".to_string());
                }
            }
            b"COED" if e.raw().is_some_and(|b| b.len() == 12 && b[..8] == [0; 8] && f32_at(b, 8).is_finite()) => {}
            b"COED" => {
                r.insert("legacy_leveled_item_coed_union_requires_owner_signature".to_string());
            }
            b"EDID" | b"OBND" | b"LVLD" | b"LVLF" | b"LVLG" => {
                r.insert(format!("legacy_leveled_item_{}_shape_unverified", lower(&e.sig)));
            }
            _ => {
                r.insert("legacy_leveled_item_subrecord_unverified".to_string());
            }
        }
    }
    finish(r)
}

pub fn leveled_item_refs(world: &World, entries: &[Entry]) -> Result<Refs, ConversionError> {
    let mut out = Vec::new();
    for (i, e) in entries.iter().filter(|e| e.is(b"LVLO")).enumerate() {
        if let Some(b) = e.raw() {
            let raw = parse_lvlo(b).ok_or(ConversionError::InvalidData("legacy_leveled_item_invalid_lvlo".into()))?;
            out.push((resolve(world, raw, || format!("legacy_leveled_item_unresolved_entry_formid_{raw:08x}"))?, format!("LVLO[{i}].item@4")));
        }
    }
    Ok(out)
}

const LVLC_FIELDS: &[[u8; 4]] = &[*b"EDID", *b"OBND", *b"LVLD", *b"LVLF", *b"LVLG", *b"LVLO", *b"COED"];

/// Expects every `LVLO` decoded to a 7-member struct with its creature.
pub fn classify_lvlc(sig: &[u8; 4], entries: &[Entry]) -> Vec<String> {
    if sig != b"LVLC" {
        return vec!["not_legacy_lvlc".into()];
    }
    let mut r = Vec::new();
    if entries.iter().any(|e| !LVLC_FIELDS.contains(&e.sig)) {
        r.push("legacy_lvlc_field_not_representable_in_fo4_lvln".to_string());
    }
    let rows: Vec<&Entry> = entries.iter().filter(|e| e.is(b"LVLO")).collect();
    if rows.is_empty() {
        r.push("legacy_lvlc_has_no_entries".into());
    }
    if rows.len() > u8::MAX as usize {
        r.push("legacy_lvlc_entry_count_exceeds_fo4_llct".into());
    }
    let representable = |e: &Entry| match e.raw() {
        Some(b) => b.len() == 12,
        None => is_struct(e) && e.sites.iter().any(|(_, s)| matches!(s, SiteKind::FormRef(_))),
    };
    if rows.iter().any(|e| !representable(e)) {
        r.push("legacy_lvlc_entry_layout_unrepresentable".into());
    }
    r.sort();
    r.dedup();
    r
}

fn rgdl_scalar(e: &Entry) -> Option<u64> {
    match e.v() {
        V::Bytes(b) if matches!(b.len(), 1 | 2 | 4 | 8) => {
            let mut v = [0u8; 8];
            v[..b.len()].copy_from_slice(b);
            Some(u64::from_le_bytes(v))
        }
        _ => scalar_u64(e),
    }
}

pub fn classify_ragdoll(sig: &[u8; 4], entries: &[Entry]) -> Vec<String> {
    match ragdoll(sig, entries) {
        Ok(r) => finish(r),
        Err(reason) => vec![reason.to_string()],
    }
}

fn ragdoll(sig: &[u8; 4], entries: &[Entry]) -> Result<BTreeSet<String>, ConversionError> {
    if sig != b"RGDL" {
        return Err(ConversionError::InvalidData("legacy_rgdl_wrong_signature".into()));
    }
    let (mut data, mut feedback, mut bones, mut pose, mut death_pose) = (None, false, None, false, false);
    let mut c = [0usize; 8];
    for e in entries {
        match &e.sig {
            b"EDID" if is_string(e) => c[0] += 1,
            b"NVER" if rgdl_scalar(e).is_some_and(|v| u32::try_from(v).is_ok()) => c[1] += 1,
            b"DATA" => {
                c[2] += 1;
                let b = e.raw().filter(|b| matches!(b.len(), 14 | 15)).ok_or(ConversionError::InvalidData("legacy_rgdl_data_shape_unverified".into()))?;
                data = Some((u32_at(b, 0), b[4..].to_vec()));
            }
            b"XNAM" if is_fk(e) => c[3] += 1,
            b"TNAM" if is_fk(e) => c[4] += 1,
            b"RAFD" => {
                c[5] += 1;
                let b = e.raw().filter(|b| b.len() == 60).ok_or(ConversionError::InvalidData("legacy_rgdl_feedback_shape_unverified".into()))?;
                if b[..52].chunks_exact(4).any(|x| !f32::from_le_bytes(x.try_into().unwrap()).is_finite()) {
                    return Err(ConversionError::InvalidData("legacy_rgdl_feedback_nonfinite".into()));
                }
                feedback = true;
            }
            b"RAFB" => {
                c[6] += 1;
                let b = e.raw().filter(|b| b.len() % 2 == 0).ok_or(ConversionError::InvalidData("legacy_rgdl_feedback_bones_shape_unverified".into()))?;
                bones = Some(b.len() / 2);
            }
            b"RAPS" => {
                c[7] += 1;
                let b = e.raw().filter(|b| b.len() == 24).ok_or(ConversionError::InvalidData("legacy_rgdl_pose_shape_unverified".into()))?;
                if [8, 12, 16, 20].iter().any(|&o| !f32_at(b, o).is_finite()) {
                    return Err(ConversionError::InvalidData("legacy_rgdl_pose_nonfinite".into()));
                }
                pose = true;
            }
            b"ANAM" => {
                if !is_string(e) || e.text().is_none() {
                    return Err(ConversionError::InvalidData("legacy_rgdl_death_pose_shape_unverified".into()));
                }
                if death_pose {
                    return Err(ConversionError::InvalidData("legacy_rgdl_death_pose_multiplicity_unverified".into()));
                }
                death_pose = true;
            }
            _ => return Err(ConversionError::InvalidData("legacy_rgdl_subrecord_shape_unverified".into())),
        }
    }
    if c[2] != 1 || c.iter().any(|&n| n > 1) {
        return Err(ConversionError::InvalidData("legacy_rgdl_subrecord_multiplicity_unverified".into()));
    }
    let (dynamic_bones, b) = data.ok_or(ConversionError::InvalidData("legacy_rgdl_subrecord_multiplicity_unverified".into()))?;
    let flag = |v: u8| match v {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(ConversionError::InvalidData("legacy_rgdl_boolean_shape_unverified".to_string())),
    };
    let (enabled_feedback, foot, look, grab, enabled_pose) = (flag(b[4])?, flag(b[5])?, flag(b[6])?, flag(b[7])?, flag(b[8])?);
    let feedback_bones = match (feedback, bones) {
        (true, bones) => Some(bones.unwrap_or(0)),
        (false, None) => None,
        (false, Some(_)) => return Err(ConversionError::InvalidData("legacy_rgdl_feedback_subrecord_pair_unverified".into())),
    };
    if feedback_bones.map_or(dynamic_bones != 0, |n| n != dynamic_bones as usize) {
        return Err(ConversionError::InvalidData("legacy_rgdl_dynamic_bone_count_mismatch".into()));
    }
    if enabled_feedback && feedback_bones.is_none() {
        return Err(ConversionError::InvalidData("legacy_rgdl_feedback_enablement_mismatch".into()));
    }
    if enabled_pose && !pose {
        return Err(ConversionError::InvalidData("legacy_rgdl_pose_enablement_mismatch".into()));
    }
    let mut r = BTreeSet::new();
    if [b[0], b[1], b[2], b[3], b[9]].iter().any(|&v| v != 0) || b.get(10).is_some_and(|&v| v != 0) {
        r.insert("legacy_rgdl_unknown_data_controls_unmapped".to_string());
    }
    if foot || look || grab {
        r.insert("legacy_rgdl_legacy_ik_controls_unmapped".to_string());
    }
    if enabled_feedback {
        r.insert("legacy_rgdl_feedback_motor_controls_unmapped".to_string());
    }
    if enabled_pose {
        r.insert("legacy_rgdl_pose_motor_controls_unmapped".to_string());
    }
    if death_pose {
        r.insert("legacy_rgdl_death_pose_animation_unmapped".to_string());
    }
    Ok(r)
}

pub fn classify_creature_weapon(sig: &[u8; 4], entries: &[Entry]) -> Vec<String> {
    if sig != b"WEAP" {
        return vec!["legacy_weapon_wrong_signature".into()];
    }
    let mut r: Vec<&str> = Vec::new();
    let data = exact(entries, b"DATA").and_then(Entry::raw).filter(|b| b.len() == 15).and_then(|b| {
        u32::try_from(u32_at(b, 0) as i32).ok()?;
        let health = u32::try_from(u32_at(b, 4) as i32).ok()?;
        u16::try_from(u16_at(b, 12) as i16).ok()?;
        Some(health)
    });
    match data {
        Some(health) if health != 0 => r.push("legacy_weapon_condition_has_no_fo4_equivalent"),
        Some(_) => {}
        None => r.push("legacy_weapon_data_shape_unverified"),
    }
    match exact(entries, b"DNAM") {
        Some(e) if e.raw().is_some_and(|b| b.len() >= 136) || is_struct(e) => {}
        _ => r.push("legacy_weapon_dnam_shape_unverified"),
    }
    match exact(entries, b"ETYP").map(Entry::v) {
        Some(V::Fk(_)) => {}
        Some(V::Int(_) | V::Uint(_)) => r.push("legacy_weapon_equipment_type_requires_target_equip_slot"),
        _ => r.push("legacy_weapon_equipment_type_shape_unverified"),
    }
    match exact(entries, b"CRDT") {
        Some(e) => match e.raw().filter(|b| b.len() == 16) {
            Some(b) if u16_at(b, 0) == 0 && u32_at(b, 4) == 0 && b[8] == 0 && u32_at(b, 12) == 0 => {}
            Some(_) => r.push("legacy_weapon_critical_chance_semantics_unrepresented"),
            None => r.push("legacy_weapon_critical_data_shape_unverified"),
        },
        None => r.push("legacy_weapon_critical_data_missing"),
    }
    let has = |sig: &[u8; 4]| exact(entries, sig).is_some_and(nonzero);
    for (sig, code) in [
        (b"VATS", "legacy_weapon_vats_attack_semantics_unrepresented"),
        (b"REPL", "legacy_weapon_repair_list_has_no_fo4_condition_system"),
        (b"SCRI", "legacy_weapon_script_requires_semantic_port"),
        (b"BIPL", "legacy_weapon_biped_model_list_requires_target_projection"),
        (b"NAM6", "legacy_weapon_block_sound_requires_material_impact_routing"),
    ] {
        if has(sig) {
            r.push(code);
        }
    }
    if entries.iter().filter(|e| e.is(b"SNAM")).count() > 1 {
        r.push("legacy_weapon_distance_sound_requires_compound_descriptor");
    }
    if has(b"WMS1") || has(b"WMS2") {
        r.push("legacy_weapon_mod_sound_requires_imod_omod_projection");
    }
    if [b"MOD2", b"MOD3", b"MOD4"].iter().any(|s| exact(entries, s).is_some()) {
        r.push("legacy_weapon_model_slot_relayout_unverified");
    }
    if has(b"WNAM") {
        r.push("legacy_weapon_first_person_model_reference_unlowered");
    }
    const MODULAR: [&[u8; 4]; 17] = [b"MWD1", b"MWD2", b"MWD3", b"MWD4", b"MWD5", b"MWD6", b"MWD7", b"WMI1", b"WMI2", b"WMI3", b"WNM1", b"WNM2", b"WNM3", b"WNM4", b"WNM5", b"WNM6", b"WNM7"];
    if entries.iter().any(|e| MODULAR.contains(&&e.sig)) {
        r.push("legacy_weapon_modular_models_require_imod_omod_projection");
    }
    if has(b"NNAM") {
        r.push("legacy_weapon_embedded_mod_node_requires_target_projection");
    }
    let mut r: Vec<String> = r.into_iter().map(str::to_string).collect();
    r.sort();
    r.dedup();
    r
}

pub fn classify_form_id_list(entries: &[Entry]) -> Vec<String> {
    let mut r = BTreeSet::new();
    for e in entries {
        match &e.sig {
            b"EDID" if is_string(e) => {}
            b"LNAM" if is_fk(e) => {}
            b"EDID" => {
                r.insert("legacy_form_id_list_editor_id_shape_unverified".to_string());
            }
            b"LNAM" => {
                r.insert("legacy_form_id_list_entry_shape_unverified".to_string());
            }
            _ => {
                r.insert("legacy_form_id_list_subrecord_unverified".to_string());
            }
        }
    }
    finish(r)
}

pub fn classify_global(entries: &[Entry]) -> Vec<String> {
    let mut r = BTreeSet::new();
    let (mut eid, mut kind, mut value) = (0, 0, 0);
    for e in entries {
        let as_u8 = match e.v() {
            V::Uint(v) => u8::try_from(v).ok(),
            V::Int(v) => u8::try_from(v).ok(),
            V::Bytes(b) if b.len() == 1 => Some(b[0]),
            _ => None,
        };
        match &e.sig {
            b"EDID" if is_string(e) => eid += 1,
            b"FNAM" if as_u8.is_some_and(|v| b"fls".contains(&v)) => kind += 1,
            b"FLTV" if scalar_f32(e).is_some() => value += 1,
            b"EDID" | b"FNAM" | b"FLTV" => {
                r.insert("legacy_global_field_shape_unverified".to_string());
            }
            _ => {
                r.insert("legacy_global_subrecord_unverified".to_string());
            }
        }
    }
    if eid != 1 || kind != 1 || value != 1 {
        r.insert("legacy_global_field_multiplicity_unverified".to_string());
    }
    finish(r)
}

pub fn idle_fallback_warnings(classified: &[String]) -> Vec<String> {
    if !classified.is_empty() {
        return Vec::new();
    }
    vec!["legacy_idle_source_kf_replaced_by_generated_behavior".into(), "legacy_idle_source_data_semantics_omitted".into()]
}

/// A pre-Skyrim package location or target union: (byte length, payload name, kinds whose value is a FormID, valid kinds).
fn package_union(sig: &[u8; 4]) -> Option<(usize, &'static str, &'static [u32], &'static [u32])> {
    match sig {
        b"PLDT" | b"PLD2" => Some((12, "location", &[0, 1, 4], &[0, 1, 2, 3, 4, 5, 6, 7])),
        b"PTDT" | b"PTD2" => Some((16, "target", &[0, 1], &[0, 1, 2, 3])),
        _ => None,
    }
}

/// The byte offset of the FormID in a legacy package location/target subrecord, when its kind holds one.
/// The schemas type this union member as a plain integer, so schema-driven FormID walks miss it.
pub fn package_union_formid_offset(sig: &[u8; 4], data: &[u8]) -> Option<usize> {
    let (len, _, refs, _) = package_union(sig)?;
    // Old (form version 1) FO3 targets stop before the trailing float.
    (data.len() == len || (len == 16 && data.len() == 12)).then_some(())?;
    refs.contains(&u32_at(data, 0)).then_some(4)
}

pub fn package_refs(world: &World, entries: &[Entry], family: crate::translate::Family) -> Result<Refs, ConversionError> {
    let mut out = Vec::new();
    let mut indices = std::collections::BTreeMap::<[u8; 4], usize>::new();
    for e in entries {
        let name = String::from_utf8_lossy(&e.sig).to_string();
        if matches!(&e.sig, b"CTDA" | b"CTDT") {
            let index = indices.entry(e.sig).or_default();
            let i = *index;
            *index += 1;
            let slots = e.raw().and_then(|b| crate::translate::conditions::reference_slots(b, family)).ok_or_else(|| ConversionError::InvalidData(format!("legacy_pack_{}_shape_unverified", name.to_ascii_lowercase())))?;
            for (field, off, raw) in slots.into_iter().filter(|s| s.2 != 0) {
                out.push((resolve(world, raw, || format!("legacy_pack_unresolved_ctda_{field}_formid_{raw:08x}"))?, format!("{name}[{i}].{field}@{off}")));
            }
            continue;
        }
        let Some((len, payload, refs, valid)) = package_union(&e.sig) else { continue };
        let index = indices.entry(e.sig).or_default();
        let i = *index;
        *index += 1;
        let lname = name.to_ascii_lowercase();
        let Some(b) = e.raw() else {
            if is_struct(e) {
                continue;
            }
            return Err(ConversionError::InvalidData(format!("legacy_pack_{lname}_shape_unverified")));
        };
        // Old (form version 1) FO3 targets stop before the trailing float.
        if b.len() != len && !(len == 16 && b.len() == 12) {
            return Err(ConversionError::InvalidData(format!("legacy_pack_{lname}_shape_unverified")));
        }
        let kind = u32_at(b, 0);
        if !valid.contains(&kind) {
            return Err(ConversionError::InvalidData(format!("legacy_pack_{lname}_type_{kind}_unverified")));
        }
        let raw = u32_at(b, 4);
        if !refs.contains(&kind) || raw == 0 {
            continue;
        }
        out.push((resolve(world, raw, || format!("legacy_pack_unresolved_{lname}_{payload}_formid_{raw:08x}"))?, format!("{name}[{i}].{payload}@4")));
    }
    Ok(out)
}

/// The lowercased EditorIDs a script's `PlayIdle` calls name (compiled `SCDA`, else the parsed `SCTX`).
pub fn source_playidle_names(entries: &[Entry]) -> Result<BTreeSet<String>, ConversionError> {
    // INFO and QUST hold one compiled block per result script (begin/end, each stage).
    let compiled = entries.iter().filter(|e| e.is(b"SCDA")).filter_map(Entry::raw).collect::<Vec<_>>();
    if !compiled.is_empty() {
        return compiled_playidle_names(compiled);
    }
    let mut out = BTreeSet::new();
    let text = entries.iter().find(|e| e.is(b"SCTX")).and_then(|e| match e.raw() {
        Some(b) => std::str::from_utf8(b).ok().map(|t| t.trim_end_matches('\0').to_string()),
        None => e.text(),
    });
    if let Some(text) = text {
        let script = fnv_script_native::parser::parse_script(&text).map_err(ConversionError::external)?;
        out.extend(conv_fnv_scripting::script_synthesizer::source_idle_argument_symbols(&script));
    }
    Ok(out)
}

pub fn compiled_playidle_names<'a>(blocks: impl IntoIterator<Item = &'a [u8]>) -> Result<BTreeSet<String>, ConversionError> {
    let mut out = BTreeSet::new();
    for b in blocks {
        let mut off = 0;
        while off + 4 <= b.len() {
            let opcode = u16_at(b, off);
            if opcode == 0x1c {
                off += 4;
                continue;
            }
            let len = u16_at(b, off + 2) as usize;
            off += 4;
            let end = off.checked_add(len).filter(|&end| end <= b.len()).ok_or(ConversionError::InvalidData("source SCDA command is truncated".into()))?;
            if opcode == 0x1190 {
                let args = &b[off..end];
                if args.len() < 4 || u16_at(args, 0) != 1 {
                    return Err(ConversionError::Unsupported("source PlayIdle command argument layout is unsupported".into()));
                }
                if u16_at(args, 2) as usize + 4 != args.len() {
                    return Err(ConversionError::InvalidData("source PlayIdle name length is invalid".into()));
                }
                let name = std::str::from_utf8(&args[4..]).map_err(|_| ConversionError::InvalidData("source PlayIdle EditorID is not UTF-8".into()))?;
                out.insert(name.to_ascii_lowercase());
            }
            off = end;
        }
        if off != b.len() {
            return Err(ConversionError::InvalidData("source SCDA trailing command is truncated".into()));
        }
    }
    Ok(out)
}
