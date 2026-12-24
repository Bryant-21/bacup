//! "Repair Placed-Child Refs" sub-pass `normalize_light_radii` (FO76 → FO4). F4FS `[Fo76Lighting]`
//! evaluates FO76's light model at runtime from the lumens and the flag contract the translator left in
//! `DATA` ([`crate::light_model`]); this converts only the fields whose meaning differs:
//!
//! - own base `LIGH`: `DATA.Radius` becomes FO76's runtime radius (clamped), `FNAM` the dimmer that
//!   reproduces FO76's intensity at it;
//! - placed `REFR` of such a base: `XRDS` re-based on the written radius (both games add it to the base
//!   radius), and the `XLIG` fade multiplier turned into FO4's additive fade.
//!
//! Every base is read before any is rewritten. Raw byte patches of the first subrecord, no re-encode.

use conv_core::error::ConversionError;
use std::sync::atomic::{AtomicUsize, Ordering};

use conv_core::engine::{Report, RuleFactory, RuleSet, RunContext, per_record};
use conv_core::plugin::Rec;
use conv_core::world::World;
use rustc_hash::FxHashMap;

use crate::light_model::{FO4_LIGH_FLAG_CAN_BE_CARRIED, Fo76Light, clamp_radius, fo76_flags_from_contract_weight, placed_fade_delta, placed_radius, placed_xrds};

pub const FACTORY: RuleFactory = RuleFactory { name: "normalize_light_radii", build };

const DATA_RADIUS: usize = 4;
const DATA_FLAGS: usize = 12;
const DATA_FOV: usize = 20;
const DATA_LUMENS: usize = 56;
const DATA_WEIGHT: usize = 60;
const XLIG_FOV: usize = 0;
const XLIG_FADE: usize = 4;

fn build(run: &RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    Ok(crate::fo76_to_fo4(run).then(|| Box::new(Rules) as Box<dyn RuleSet>))
}

struct Rules;

#[derive(Clone, Copy)]
struct Base {
    /// A ref that changes the radius also rescales the fade (see `placed_fade_delta`).
    scale_fade_by_radius: bool,
    /// FO76's runtime radius before FO4's clamp; placed `XRDS` deltas add to it.
    runtime_radius: f64,
    radius: u32,
    dimmer: f32,
    light: Fo76Light,
}

fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(data.get(at..at + 4)?.try_into().ok()?))
}

fn f32_at(data: &[u8], at: usize) -> Option<f32> {
    u32_at(data, at).map(f32::from_bits)
}

/// A base the FO76 translator hook already normalised: FO4 flag word masked, FO76 high flags in the
/// `DATA+60` contract, lumens at `DATA+56`. A carryable light carries no contract.
fn base_light(data: &[u8]) -> Option<Base> {
    let stored_radius = u32_at(data, DATA_RADIUS)?;
    let flags = u32_at(data, DATA_FLAGS).unwrap_or(0);
    let (lumens, fo76_flags) = if flags & FO4_LIGH_FLAG_CAN_BE_CARRIED != 0 {
        (0, 0)
    } else {
        (u32_at(data, DATA_LUMENS).unwrap_or(0), f32_at(data, DATA_WEIGHT).map(fo76_flags_from_contract_weight).unwrap_or(0))
    };
    let light = Fo76Light { lumens, flags: flags | fo76_flags, fov_degrees: f32_at(data, DATA_FOV).unwrap_or(0.0) };
    let runtime_radius = light.runtime_radius(stored_radius);
    let radius = clamp_radius(runtime_radius);
    Some(Base { scale_fade_by_radius: lumens > 0 && !light.is_auto_radius(), runtime_radius, radius, dimmer: light.base_dimmer(radius), light })
}

fn patch_f32(rec: &mut Rec, sig: &[u8; 4], at: usize, new: f32) -> bool {
    let Some(data) = rec.first_mut(sig) else { return false };
    match data.get_mut(at..at + 4) {
        Some(slot) if *slot != new.to_le_bytes() => {
            slot.copy_from_slice(&new.to_le_bytes());
            true
        }
        _ => false,
    }
}

impl RuleSet for Rules {
    fn run(&self, world: &mut World<'_>) -> Report {
        let name = FACTORY.name;
        let mut report = Report::default();
        let own = world.target.own_index();
        let lights: Vec<u32> = world.target_form_ids(b"LIGH").into_iter().filter(|raw| raw >> 24 == own).collect();
        let bases: FxHashMap<u32, Base> = lights
            .iter()
            .filter_map(|raw| Some((raw & 0x00FF_FFFF, base_light(world.target_record(*raw)?.first(b"DATA")?)?)))
            .collect();
        if bases.is_empty() {
            return report;
        }

        let needing_xlig = AtomicUsize::new(0);
        let refs = per_record(world, &[*b"REFR"], |_, mut rec| {
            if !rec.has(b"XRDS") && !rec.has(b"XLIG") {
                return None;
            }
            let base_raw = u32_at(rec.first(b"NAME")?, 0)?;
            let base = *bases.get(&(base_raw & 0x00FF_FFFF)).filter(|_| base_raw >> 24 == own)?;
            let xrds_delta = rec.first(b"XRDS").and_then(|x| f32_at(x, 0));
            let xlig = rec.first(b"XLIG");
            let fade = xlig.and_then(|x| f32_at(x, XLIG_FADE));
            let fov_delta = xlig.and_then(|x| f32_at(x, XLIG_FOV)).unwrap_or(0.0);
            let placed = xrds_delta.map(|delta| placed_radius(base.runtime_radius, delta));
            let mut changed = false;
            if let Some(effective) = placed {
                changed |= patch_f32(&mut rec, b"XRDS", 0, placed_xrds(base.radius, effective));
            }
            match fade {
                Some(multiplier) => {
                    let delta = placed_fade_delta(base.dimmer, base.light.placed_multiplier(multiplier, fov_delta), base.radius, placed, base.scale_fade_by_radius);
                    changed |= patch_f32(&mut rec, b"XLIG", XLIG_FADE, delta);
                }
                None => {
                    if placed_fade_delta(base.dimmer, 1.0, base.radius, placed, base.scale_fade_by_radius) != 0.0 {
                        needing_xlig.fetch_add(1, Ordering::Relaxed);
                    }
                }
            }
            changed.then_some(rec)
        });
        let needing_xlig = needing_xlig.into_inner();
        if needing_xlig > 0 {
            report.warn(name, format!("normalize_light_radii_fo76: {needing_xlig} placed light(s) change a stored-radius base's XRDS without an XLIG to carry the matching fade; F4FS sees their intensity scaled by (R_ref / R_base)^2"));
        }

        let changed: Vec<Rec> = lights
            .iter()
            .filter_map(|raw| {
                let base = bases.get(&(raw & 0x00FF_FFFF))?;
                let mut rec = world.target_record(*raw)?;
                let mut changed = false;
                if let Some(radius) = rec.first_mut(b"DATA").and_then(|d| d.get_mut(DATA_RADIUS..DATA_RADIUS + 4))
                    && *radius != base.radius.to_le_bytes()
                {
                    radius.copy_from_slice(&base.radius.to_le_bytes());
                    changed = true;
                }
                changed |= patch_f32(&mut rec, b"FNAM", 0, base.dimmer);
                changed.then_some(rec)
            })
            .collect();
        report.changed(name, refs + changed.len());
        world.commit(changed);
        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base_light_reads_the_hook_contract() {
        use crate::light_model::{FO76_LIGH_FLAG_AUTO_RADIUS, SHARED_VECTORS, contract_weight_from_fo76_flags};
        for &(name, lumens, shape, fov, high, stored, _, _, radius, dimmer) in SHARED_VECTORS {
            let mut data = vec![0u8; DATA_WEIGHT + 4];
            data[DATA_RADIUS..DATA_RADIUS + 4].copy_from_slice(&stored.to_le_bytes());
            data[DATA_FLAGS..DATA_FLAGS + 4].copy_from_slice(&shape.to_le_bytes());
            data[DATA_FOV..DATA_FOV + 4].copy_from_slice(&fov.to_le_bytes());
            data[DATA_LUMENS..DATA_LUMENS + 4].copy_from_slice(&lumens.to_le_bytes());
            data[DATA_WEIGHT..DATA_WEIGHT + 4].copy_from_slice(&contract_weight_from_fo76_flags(high).to_le_bytes());
            let base = base_light(&data).unwrap();
            assert_eq!(base.radius, radius, "{name}");
            assert_eq!(base.scale_fade_by_radius, high & FO76_LIGH_FLAG_AUTO_RADIUS == 0, "{name}");
            assert!((base.dimmer - dimmer).abs() < 1e-5, "{name}: {}", base.dimmer);
        }
    }
}
