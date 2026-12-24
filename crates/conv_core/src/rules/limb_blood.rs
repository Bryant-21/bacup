//! `fill_limb_blood_texture_sets`: a limb's blood impact without a decal texture set takes the one of FO4's impact
//! with the same spray model.
//!
//! When an actor is hit, FO4 draws the decal of the severable impact set of the limb, or else of the race, and reads its
//! texture set without a null check: shooting FO76's frog (`BloodSprayOnlyImpactRed`) crashed the game. FO4 checks every
//! other impact, so texture-less weapon and footstep impacts stay as they are.

use std::collections::BTreeSet;

use crate::engine::{Report, RuleFactory, RuleSet, RunContext};
use crate::error::ConversionError;
use crate::plugin::{Rec, Sig, Sub};
use crate::world::World;

pub const FILL_LIMB_BLOOD_TEXTURE_SETS: RuleFactory = RuleFactory { name: "fill_limb_blood_texture_sets", build };

/// Where FO4 keeps the severable impact set: record, subrecord, offset.
const SEVERABLE_IMPACT_SETS: [(&Sig, &Sig, usize); 2] = [(b"BPTD", b"BPND", 52), (b"RACE", b"DATA", 154)];
const PNAM_IMPACT: usize = 4;

fn build(run: &RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    Ok((run.target_game == "fo4").then(|| Box::new(Rules) as Box<dyn RuleSet>))
}

struct Rules;

fn linked(world: &World<'_>, ids: impl IntoIterator<Item = u32>, sub: &Sig, offset: usize) -> BTreeSet<u32> {
    let records = ids.into_iter().filter_map(|id| world.target_record(id));
    records.flat_map(|rec| rec.subs).filter(|s| s.sig == *sub).filter_map(|s| form_id(&s.data, offset)).collect()
}

fn form_id(data: &[u8], offset: usize) -> Option<u32> {
    let raw = u32::from_le_bytes(data.get(offset..offset + 4)?.try_into().ok()?);
    (raw != 0).then_some(raw)
}

fn texture_set(impact: &Rec) -> Option<u32> {
    form_id(impact.first(b"DNAM")?, 0)
}

fn model(impact: &Rec) -> Option<String> {
    let path = impact.first(b"MODL")?;
    let path = String::from_utf8_lossy(&path[..path.iter().position(|b| *b == 0).unwrap_or(path.len())]);
    (!path.is_empty()).then(|| path.to_ascii_lowercase().replace('/', "\\"))
}

/// A model the conversion moved into its own folder still ends with FO4's path.
fn vanilla_texture_set(world: &World<'_>, impact: &Rec) -> Option<u32> {
    let wanted = model(impact)?;
    world.masters.iter().find_map(|master| {
        master.form_ids(b"IPCT").iter().find_map(|&raw| {
            let vanilla = master.read(raw)?;
            wanted.strip_suffix(&model(&vanilla)?).filter(|folder| folder.is_empty() || folder.ends_with('\\'))?;
            let texture_set = texture_set(&vanilla)?;
            let plugin = master.masters.get((texture_set >> 24) as usize).unwrap_or(&master.name);
            let index = world.target.masters.iter().position(|m| m.eq_ignore_ascii_case(plugin))? as u32;
            Some((index << 24) | (texture_set & 0x00FF_FFFF))
        })
    })
}

impl RuleSet for Rules {
    fn run(&self, world: &mut World<'_>) -> Report {
        let mut report = Report::default();
        let name = FILL_LIMB_BLOOD_TEXTURE_SETS.name;
        let sets: BTreeSet<u32> =
            SEVERABLE_IMPACT_SETS.iter().flat_map(|(sig, sub, offset)| linked(world, world.target_form_ids(sig), sub, *offset)).collect();
        let mut changed = Vec::new();
        for impact in linked(world, sets, b"PNAM", PNAM_IMPACT) {
            let Some(mut rec) = world.target_record(impact).filter(|rec| texture_set(rec).is_none()) else { continue };
            let Some(filled) = vanilla_texture_set(world, &rec) else {
                report.warn(name, format!("IPCT {impact:08X} bleeds without a texture set and no FO4 impact shares its model: hitting the limb crashes FO4"));
                continue;
            };
            rec.subs.retain(|s| s.sig != *b"DNAM");
            let at = rec.subs.iter().rposition(|s| matches!(&s.sig, b"DATA" | b"DODT")).map_or(rec.subs.len(), |i| i + 1);
            rec.subs.insert(at, Sub { sig: *b"DNAM", data: filled.to_le_bytes().to_vec() });
            changed.push(rec);
        }
        report.changed(name, changed.len());
        world.commit(changed);
        report
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::plugin::Plugin;

    const SPRAY: &[u8] = b"Gore\\LimbBloodSprayRed01.nif\0";
    const FO4_BLOOD: u32 = 0x01_F828;

    fn rec(sig: &Sig, form_id: u32, subs: &[(&Sig, &[u8])]) -> Rec {
        let subs = subs.iter().map(|(sig, data)| Sub { sig: **sig, data: data.to_vec() }).collect();
        Rec { sig: *sig, form_id, flags: 0, version_control: 0, form_version: 131, version2: 0, subs }
    }

    fn with_form_id(len: usize, offset: usize, id: u32) -> Vec<u8> {
        let mut data = vec![0; len];
        data[offset..offset + 4].copy_from_slice(&id.to_le_bytes());
        data
    }

    #[test]
    fn only_impacts_an_actor_bleeds_with_are_filled() {
        let impact = |id, model: &[u8]| rec(b"IPCT", id, &[(b"MODL", model), (b"DATA", &[0; 24]), (b"SNAM", &[1, 0, 0, 0])]);
        let set = |id, impact| rec(b"IPDS", id, &[(b"PNAM", &with_form_id(8, 4, impact))]);
        let blood = FO4_BLOOD.to_le_bytes();
        let fo4 = Plugin::from_records("Fallout4.esm", &[], &[rec(b"IPCT", 0x01_F829, &[(b"MODL", SPRAY), (b"DNAM", &blood)])]).unwrap();
        let records = [
            rec(b"BPTD", 0x0100_0801, &[(b"BPND", &with_form_id(101, 52, 0x0100_0811))]),
            rec(b"RACE", 0x0100_0802, &[(b"DATA", &with_form_id(200, 154, 0x0100_0812))]),
            rec(b"RACE", 0x0100_0803, &[(b"DATA", &with_form_id(200, 154, 0x0100_0813))]),
            set(0x0100_0811, 0x0100_0821),
            set(0x0100_0812, 0x0100_0822),
            set(0x0100_0813, 0x0100_0823),
            set(0x0100_0814, 0x0100_0824),
            impact(0x0100_0821, SPRAY),
            impact(0x0100_0822, b"FO76\\gore\\limbbloodsprayred01.nif\0"),
            impact(0x0100_0823, b"Gore\\NoSuchSpray.nif\0"),
            impact(0x0100_0824, SPRAY),
        ];
        let target = Plugin::from_records("SeventySix.esm", &["Fallout4.esm"], &records).unwrap();
        let mut world = World::new(target, vec![Arc::new(fo4)], None);
        let run = RunContext { source_game: "fo76", target_game: "fo4", ..RunContext::default() };
        let report = (FILL_LIMB_BLOOD_TEXTURE_SETS.build)(&run).unwrap().unwrap().run(&mut world);

        let warnings = format!("{report:?}");
        assert!(warnings.contains("01000823") && !warnings.contains("01000824"), "{warnings}");
        let changed = world.into_output().changed;
        assert_eq!(changed.iter().map(|r| (r.form_id, texture_set(r))).collect::<Vec<_>>(), [(0x0100_0821, Some(FO4_BLOOD)), (0x0100_0822, Some(FO4_BLOOD))]);
        assert_eq!(changed[0].subs.iter().map(|s| s.sig).collect::<Vec<_>>(), [*b"MODL", *b"DATA", *b"DNAM", *b"SNAM"]);
    }
}
