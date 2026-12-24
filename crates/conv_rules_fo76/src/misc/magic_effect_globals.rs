//! Gives an ALCH/ENCH/SPEL effect whose source names a `MAGG`/`DURG` global that global's value in its
//! `EFIT`, and one that reads its strength from a player-level curve (`CVT0`) that curve's mean, as weapon
//! damage gets. A curve over any other actor value (`MAGA`) is left to Tales' `ItemEffects`.

use conv_core::error::ConversionError;
use conv_core::plugin::Rec;
use conv_core::world::{FormKey, World};
use rustc_hash::FxHashMap;

use crate::family::{Ctx, Tally, u32_at};
use crate::omod_weapons::curves::read_json;
use super::damage_curves::mean;

const TARGET_MASTER: &str = "Fallout4.esm";
const PLAYER_LEVEL: u32 = 0x32C;
/// FO76's `EFIT` starts with the effect's index.
const SOURCE_EFIT_MAGNITUDE: usize = 4;

#[derive(Clone, Copy, Default)]
struct Values {
    magnitude: Option<f32>,
    duration: Option<u32>,
}

#[derive(Clone, Copy, Default)]
struct EffectRefs {
    magnitude_global: Option<FormKey>,
    duration_global: Option<FormKey>,
    curve: Option<u32>,
    input: Option<u32>,
    authored_magnitude: f32,
}

impl EffectRefs {
    fn level_curve(&self) -> Option<u32> {
        let by_level = self.input.is_none_or(|input| input == PLAYER_LEVEL);
        self.curve.filter(|_| by_level && self.magnitude_global.is_none() && self.authored_magnitude == 0.0)
    }

    fn is_empty(&self) -> bool {
        self.magnitude_global.is_none() && self.duration_global.is_none() && self.level_curve().is_none()
    }
}

pub fn run(world: &mut World<'_>, ctx: &Ctx) -> Result<Tally, ConversionError> {
    let mut tally = Tally::default();
    if !world.target.masters.iter().any(|m| m.eq_ignore_ascii_case(TARGET_MASTER)) {
        return Ok(tally);
    }
    let Some(source) = world.source.clone() else { return Ok(tally) };
    let source_own = source.own_index() << 24;
    let mut means: FxHashMap<u32, Option<f32>> = FxHashMap::default();
    for sig in [b"ALCH", b"ENCH", b"SPEL"] {
        for raw in world.target_form_ids(sig) {
            let Some(source_rec) = source.read(source_own | (raw & 0x00FF_FFFF)) else { continue };
            let refs = effect_refs(world, &source_rec);
            if refs.iter().all(EffectRefs::is_empty) {
                continue;
            }
            let mut curve_mean = |curve: u32| {
                *means.entry(curve).or_insert_with(|| {
                    let extracted = ctx.source_extracted_dir.as_deref()?;
                    match read_json(&source, extracted, curve).and_then(|(json, _)| mean(&json)) {
                        Ok(value) => Some(value as f32),
                        Err(error) => {
                            tally.warnings.push(format!("resolve_fo76_magic_effect_globals:{error}"));
                            None
                        }
                    }
                })
            };
            let values: Vec<Values> = refs
                .iter()
                .map(|refs| Values {
                    magnitude: match refs.level_curve() {
                        Some(curve) => curve_mean(curve),
                        None => refs.magnitude_global.and_then(|fk| global_value(world, fk)).filter(|v| v.is_finite()),
                    },
                    duration: refs.duration_global.and_then(|fk| global_value(world, fk)).and_then(duration_from_global),
                })
                .collect();
            let Some(mut rec) = world.target_record(raw) else { continue };
            if apply(&mut rec, &values) {
                tally.upserts.push(world.encode_target_record(rec)?);
                tally.changed += 1;
            }
        }
    }
    Ok(tally)
}

fn effect_refs(world: &World<'_>, rec: &Rec) -> Vec<EffectRefs> {
    if !matches!(&rec.sig, b"ALCH" | b"ENCH" | b"SPEL") {
        return Vec::new();
    }
    let mut refs: Vec<EffectRefs> = Vec::new();
    for sub in &rec.subs {
        if sub.sig == *b"EFID" {
            refs.push(EffectRefs::default());
            continue;
        }
        let Some(effect) = refs.last_mut() else { continue };
        let raw = u32_at(&sub.data, 0).filter(|raw| *raw != 0);
        match &sub.sig {
            b"EFIT" => effect.authored_magnitude = u32_at(&sub.data, SOURCE_EFIT_MAGNITUDE).map_or(0.0, f32::from_bits),
            b"MAGG" => effect.magnitude_global = raw.map(|raw| world.source_key(raw)),
            b"DURG" => effect.duration_global = raw.map(|raw| world.source_key(raw)),
            b"CVT0" => effect.curve = raw,
            b"MAGA" => effect.input = raw,
            _ => {}
        }
    }
    refs
}

fn global_value(world: &World<'_>, fk: FormKey) -> Option<f32> {
    let rec = world.source_record(fk).filter(|r| r.sig == *b"GLOB")?;
    let data = rec.first(b"FLTV")?;
    Some(f32::from_le_bytes(data.get(..4)?.try_into().ok()?))
}

fn duration_from_global(value: f32) -> Option<u32> {
    value.is_finite().then(|| value.round().clamp(0.0, u32::MAX as f32) as u32)
}

fn apply(rec: &mut Rec, values: &[Values]) -> bool {
    let mut changed = false;
    let mut next = 0usize;
    let mut effect = None;
    for sub in &mut rec.subs {
        if sub.sig == *b"EFID" {
            effect = Some(next);
            next += 1;
            continue;
        }
        if sub.sig != *b"EFIT" || sub.data.len() < 12 {
            continue;
        }
        let Some(values) = effect.and_then(|i| values.get(i)).filter(|v| v.magnitude.is_some() || v.duration.is_some()) else { continue };
        let magnitude = values.magnitude.unwrap_or_else(|| f32::from_le_bytes(sub.data[0..4].try_into().unwrap()));
        let duration = values.duration.unwrap_or_else(|| u32_at(&sub.data, 8).unwrap());
        let mut bytes = sub.data[..12].to_vec();
        bytes[0..4].copy_from_slice(&magnitude.to_le_bytes());
        bytes[8..12].copy_from_slice(&duration.to_le_bytes());
        if sub.data != bytes {
            sub.data = bytes;
            changed = true;
        }
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_core::plugin::Sub;

    #[test]
    fn effect_takes_global_magnitude_and_rounded_duration() {
        let mut efit = 5.0f32.to_le_bytes().to_vec();
        efit.extend(7u32.to_le_bytes());
        efit.extend(10u32.to_le_bytes());
        let mut rec = Rec {
            sig: *b"SPEL",
            form_id: 1,
            flags: 0,
            version_control: 0,
            form_version: 131,
            version2: 0,
            subs: vec![Sub { sig: *b"EFID", data: vec![1, 0, 0, 0] }, Sub { sig: *b"EFIT", data: efit }],
        };
        assert!(apply(&mut rec, &[Values { magnitude: Some(2.5), duration: duration_from_global(29.6) }]));
        assert_eq!(f32::from_le_bytes(rec.subs[1].data[..4].try_into().unwrap()), 2.5);
        assert_eq!(u32_at(&rec.subs[1].data, 4), Some(7));
        assert_eq!(u32_at(&rec.subs[1].data, 8), Some(30));
        assert!(!apply(&mut rec, &[Values { magnitude: Some(2.5), duration: Some(30) }]));
    }

    #[test]
    fn only_a_level_curve_without_an_authored_strength_is_baked() {
        let effect = |input, authored_magnitude| EffectRefs { curve: Some(9), input, authored_magnitude, ..EffectRefs::default() };
        assert_eq!(effect(None, 0.0).level_curve(), Some(9));
        assert_eq!(effect(Some(PLAYER_LEVEL), 0.0).level_curve(), Some(9));
        assert_eq!(effect(Some(0x2C4), 0.0).level_curve(), None, "Endurance scales at run time");
        assert_eq!(effect(None, 5.0).level_curve(), None);
    }
}
