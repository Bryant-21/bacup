//! Repairs verified FO76 ingestibles whose magic-effect contract is incomplete in FO4: the Stimpak family's
//! health effect is repointed at Fallout4.esm, and the vanilla Stimpak's other effects (all of them for the
//! StimGas diffuser) are appended.

use conv_core::error::ConversionError;
use conv_core::plugin::{Rec, Sub};
use conv_core::world::{FormKey, World};

use crate::family::{Ctx, Tally, editor_id, u32_at};

const SOURCE_MASTER: &str = "SeventySix.esm";
const TARGET_MASTER: &str = "Fallout4.esm";
const FO4_STIMPAK_LOCAL: u32 = 0x0002_3736;
const FO4_STIMPAK_HEALTH_EFFECT_LOCAL: u32 = 0x0021_DDB8;

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    SupportEffects,
    FullEffects,
}

const VERIFIED_STIMPAKS: &[(u32, &str, Mode)] = &[
    (0x0002_3736, "Stimpak", Mode::SupportEffects),
    (0x0041_557C, "StimGas", Mode::FullEffects),
    (0x0030_78C2, "StimpakDiluted", Mode::SupportEffects),
    (0x0011_7DF9, "SuperStimpak", Mode::SupportEffects),
];

pub fn run(world: &mut World<'_>, _ctx: &Ctx) -> Result<Tally, ConversionError> {
    let mut tally = Tally::default();
    let Some(fallout4_index) = world.target.masters.iter().position(|m| m.eq_ignore_ascii_case(TARGET_MASTER)) else {
        return Ok(tally);
    };
    let ids = world.target_form_ids(b"ALCH");
    if !ids.iter().any(|id| VERIFIED_STIMPAKS.iter().any(|(local, ..)| id & 0x00FF_FFFF == *local)) {
        return Ok(tally);
    }
    let fallout4 = world.intern(TARGET_MASTER);
    let vanilla = world
        .record(FormKey { plugin: fallout4, local: FO4_STIMPAK_LOCAL })
        .ok_or(ConversionError::Missing("Fallout4.esm Stimpak missing".into()))?;
    let fallout4_raw = |local: u32| ((fallout4_index as u32) << 24) | local;
    let groups = effect_groups(&vanilla.subs, |raw| fallout4_raw(raw & 0x00FF_FFFF));
    if groups.is_empty() {
        return Err(ConversionError::InvalidData("Fallout4.esm Stimpak has no decodable effects".into()));
    }
    let own = world.target.own_index();
    for id in ids {
        let Some((_, expected_eid, mode)) = VERIFIED_STIMPAKS.iter().find(|(local, ..)| id & 0x00FF_FFFF == *local) else { continue };
        let Some(mut rec) = world.target_record(id) else { continue };
        let source_owned = world.name(world.target_key(id)).eq_ignore_ascii_case(SOURCE_MASTER);
        if !source_owned || editor_id(&rec).as_deref() != Some(*expected_eid) {
            continue;
        }
        if repair(&mut rec, *mode, &groups, own, fallout4_raw) {
            tally.upserts.push(world.encode_target_record(rec)?);
            tally.changed += 1;
        }
    }
    Ok(tally)
}

fn effect_groups(subs: &[Sub], renumber: impl Fn(u32) -> u32) -> Vec<(u32, Vec<Sub>)> {
    let starts: Vec<usize> = subs.iter().enumerate().filter(|(_, s)| s.sig == *b"EFID").map(|(i, _)| i).collect();
    let mut groups = Vec::new();
    for (n, &start) in starts.iter().enumerate() {
        let end = starts.get(n + 1).copied().unwrap_or(subs.len());
        let Some(raw) = u32_at(&subs[start].data, 0).filter(|raw| *raw != 0) else { continue };
        let mut group = subs[start..end].to_vec();
        group[0].data = renumber(raw).to_le_bytes().to_vec();
        groups.push((raw & 0x00FF_FFFF, group));
    }
    groups
}

fn repair(rec: &mut Rec, mode: Mode, groups: &[(u32, Vec<Sub>)], own: u32, fallout4_raw: impl Fn(u32) -> u32) -> bool {
    let mut changed = false;
    for sub in rec.subs.iter_mut().filter(|s| s.sig == *b"EFID") {
        if let Some(raw) = u32_at(&sub.data, 0)
            && raw >> 24 >= own
            && raw & 0x00FF_FFFF == FO4_STIMPAK_HEALTH_EFFECT_LOCAL
        {
            sub.data[..4].copy_from_slice(&fallout4_raw(FO4_STIMPAK_HEALTH_EFFECT_LOCAL).to_le_bytes());
            changed = true;
        }
    }
    let mut present: Vec<u32> = rec.subs.iter().filter(|s| s.sig == *b"EFID").filter_map(|s| u32_at(&s.data, 0)).filter(|r| *r != 0).collect();
    for (local, group) in groups {
        if mode == Mode::SupportEffects && *local == FO4_STIMPAK_HEALTH_EFFECT_LOCAL {
            continue;
        }
        let raw = fallout4_raw(*local);
        if present.contains(&raw) {
            continue;
        }
        present.push(raw);
        rec.subs.extend(group.iter().cloned());
        changed = true;
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn effect(raw: u32, marker: u8) -> Vec<Sub> {
        vec![Sub { sig: *b"EFID", data: raw.to_le_bytes().to_vec() }, Sub { sig: *b"EFIT", data: vec![marker; 12] }]
    }

    fn groups() -> Vec<(u32, Vec<Sub>)> {
        let subs: Vec<Sub> = [FO4_STIMPAK_HEALTH_EFFECT_LOCAL, 0x0001_8A86, 0x0005_C529]
            .into_iter()
            .enumerate()
            .flat_map(|(i, local)| effect(local, i as u8))
            .collect();
        effect_groups(&subs, |raw| raw)
    }

    fn rec(subs: Vec<Sub>) -> Rec {
        Rec { sig: *b"ALCH", form_id: 0x0111_7DF9, flags: 0, version_control: 0, form_version: 131, version2: 0, subs }
    }

    #[test]
    fn super_stimpak_retargets_health_and_adds_support_effects_once() {
        let own_health = 0x0100_0000 | FO4_STIMPAK_HEALTH_EFFECT_LOCAL;
        let mut stimpak = rec([effect(own_health, 1), effect(own_health, 2)].concat());
        assert!(repair(&mut stimpak, Mode::SupportEffects, &groups(), 1, |l| l));
        let efids: Vec<u32> = stimpak.subs.iter().filter(|s| s.sig == *b"EFID").map(|s| u32_at(&s.data, 0).unwrap()).collect();
        assert_eq!(efids, [FO4_STIMPAK_HEALTH_EFFECT_LOCAL, FO4_STIMPAK_HEALTH_EFFECT_LOCAL, 0x0001_8A86, 0x0005_C529]);
        assert!(!repair(&mut stimpak, Mode::SupportEffects, &groups(), 1, |l| l));
    }
}
