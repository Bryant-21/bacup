//! Nulls STAG `TNAM` sounds that name a non-SNDR record of the output plugin (FO76 puts leveled sound lists
//! there; FO4 takes SNDR or NULL), keeping the action. Unresolvable sounds are left alone.

use conv_core::error::ConversionError;
use conv_core::engine::{Report, RuleFactory, RuleSet, per_record};
use conv_core::world::World;

use super::{OBJECT_ID, u32_at};

pub const FACTORY: RuleFactory = RuleFactory { name: "fix_stag_sound_refs", build };

fn build(run: &conv_core::engine::RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    Ok(crate::family::targets_fo4(run).then(|| Box::new(Rules) as Box<dyn RuleSet>))
}

struct Rules;

impl RuleSet for Rules {
    fn run(&self, world: &mut World) -> Report {
        let own = world.target.own_index();
        let changed = per_record(world, &[*b"STAG"], |world, mut rec| {
            let mut changed = false;
            for sub in rec.subs.iter_mut().filter(|s| s.sig == *b"TNAM") {
                let Some(raw) = u32_at(&sub.data, 0).filter(|raw| raw & OBJECT_ID != 0) else { continue };
                let raw = if raw >> 24 > own { (own << 24) | (raw & OBJECT_ID) } else { raw };
                if world.target_record(raw).is_some_and(|target| target.sig != *b"SNDR") {
                    sub.data[..4].fill(0);
                    changed = true;
                }
            }
            changed.then_some(rec)
        });
        let mut report = Report::default();
        report.changed(FACTORY.name, changed);
        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_core::plugin::Plugin;

    fn record(sig: &[u8; 4], form_id: u32, subs: &[(&[u8; 4], Vec<u8>)]) -> Vec<u8> {
        let data: Vec<u8> =
            subs.iter().flat_map(|(s, d)| s.iter().copied().chain((d.len() as u16).to_le_bytes()).chain(d.iter().copied())).collect();
        let mut out = sig.to_vec();
        for v in [data.len() as u32, 0, form_id, 0, 131] {
            out.extend(v.to_le_bytes());
        }
        out.extend(data);
        out
    }

    #[test]
    fn nulls_only_sounds_naming_a_non_sndr_output_record() {
        let tnam = |sound: u32| sound.to_le_bytes().into_iter().chain(*b"Fire\0").collect::<Vec<u8>>();
        let mut bytes = record(b"TES4", 0, &[(b"HEDR", vec![0; 12]), (b"MAST", b"Fallout4.esm\0".to_vec())]);
        bytes.extend(record(b"SNDR", 0x0100_0801, &[]));
        bytes.extend(record(b"LVLI", 0x0100_0802, &[]));
        bytes.extend(record(b"STAG", 0x0100_0803, &[(b"TNAM", tnam(0x0100_0801)), (b"TNAM", tnam(0x0100_0802)), (b"TNAM", tnam(0x0000_0802))]));
        let mut world = World::new(Plugin::from_bytes("Out.esp", bytes).unwrap(), Vec::new(), None);
        Rules.run(&mut world);
        let stag = world.target_record(0x0100_0803).unwrap();
        let sounds: Vec<u32> = stag.subs.iter().map(|s| u32_at(&s.data, 0).unwrap()).collect();
        assert_eq!(sounds, [0x0100_0801, 0, 0x0000_0802]);
        assert!(stag.subs.iter().all(|s| s.data.ends_with(b"Fire\0")));
    }
}
