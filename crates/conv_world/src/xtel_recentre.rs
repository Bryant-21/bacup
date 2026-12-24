//! "Repair Placed-Child Refs" sub-pass `recentre_far_interiors`: Convert Interior Cells moved far FO76
//! interiors toward the origin (FO4 relocates interior refs past 30,000 units). A door elsewhere whose
//! `XTEL` lands on a moved door gets the same offset on its landing position. Raw bytes, no re-encode.

use conv_core::error::ConversionError;
use conv_core::engine::{Report, RuleFactory, RuleSet, RunContext, per_record};
use conv_core::world::World;
use rustc_hash::FxHashMap;

pub const FACTORY: RuleFactory = RuleFactory { name: "recentre_far_interiors", build };

const XTEL_DESTINATION: usize = 4;

fn build(_: &RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    Ok(Some(Box::new(Rules)))
}

struct Rules;

/// `xtel` with its landing position moved by the offset of the own door it names, if that door moved.
fn shifted(xtel: &[u8], own_index: u32, offsets: &FxHashMap<u32, [f32; 3]>) -> Option<Vec<u8>> {
    let door = u32::from_le_bytes(xtel.get(..4)?.try_into().ok()?);
    let offset = offsets.get(&(door & 0x00FF_FFFF)).filter(|_| door >> 24 == own_index)?;
    if xtel.len() < XTEL_DESTINATION + 12 {
        return None;
    }
    let mut out = xtel.to_vec();
    for (axis, delta) in offset.iter().enumerate() {
        let at = XTEL_DESTINATION + axis * 4;
        let value = f32::from_le_bytes(out[at..at + 4].try_into().unwrap()) + delta;
        out[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }
    Some(out)
}

impl RuleSet for Rules {
    fn run(&self, world: &mut World<'_>) -> Report {
        let mut report = Report::default();
        let own_index = world.target.own_index();
        let offsets = std::mem::take(&mut world.state.recentre_offsets);
        if offsets.is_empty() {
            return report;
        }
        let changed = per_record(world, &[*b"REFR"], |_, mut rec| {
            let xtel = rec.first_mut(b"XTEL")?;
            *xtel = shifted(xtel, own_index, &offsets)?;
            Some(rec)
        });
        world.state.recentre_offsets = offsets;
        report.changed(FACTORY.name, changed);
        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shifts_only_landings_on_moved_own_doors() {
        let offsets = FxHashMap::from_iter([(0x801, [10.0, -20.0, 0.5])]);
        let xtel = |door: u32| {
            let mut data = door.to_le_bytes().to_vec();
            for v in [1.0f32, 2.0, 3.0, 0.0, 0.0, 0.0] {
                data.extend(v.to_le_bytes());
            }
            data
        };
        let out = shifted(&xtel(0x0800_0801), 8, &offsets).unwrap();
        let pos: Vec<f32> = (0..3).map(|i| f32::from_le_bytes(out[4 + i * 4..8 + i * 4].try_into().unwrap())).collect();
        assert_eq!(pos, [11.0, -18.0, 3.5]);
        assert_eq!(shifted(&xtel(0x0100_0801), 8, &offsets), None);
        assert_eq!(shifted(&xtel(0x0800_0802), 8, &offsets), None);
    }
}
