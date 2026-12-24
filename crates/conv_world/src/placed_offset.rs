//! The placed-record position offset (`placed_record_position_offset` in the request): adds
//! [`WorldState::placed_position_offset`] to every placed child's `DATA` position. Production runs use 0,
//! and the run hands no offset then.
//!
//! [`WorldState::placed_position_offset`]: conv_core::world_state::WorldState::placed_position_offset

use conv_core::error::ConversionError;
use conv_core::engine::{Report, RuleFactory, RuleSet, RunContext, per_record};
use conv_core::world::World;

pub const FACTORY: RuleFactory = RuleFactory { name: "apply_placed_record_position_offset", build };

const PLACED: [[u8; 4]; 5] = [*b"REFR", *b"ACHR", *b"PHZD", *b"PGRE", *b"PGRD"];

fn build(_run: &RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    Ok(Some(Box::new(PlacedOffset)))
}

struct PlacedOffset;

impl RuleSet for PlacedOffset {
    fn run(&self, world: &mut World<'_>) -> Report {
        let mut report = Report::default();
        let Some(offset) = world.state.placed_position_offset.take() else { return report };
        let changed = per_record(world, &PLACED, |_, mut rec| {
            let mut changed = false;
            for sub in rec.subs.iter_mut().filter(|s| s.sig == *b"DATA" && s.data.len() >= 24) {
                for (axis, delta) in offset.iter().enumerate() {
                    let at = axis * 4;
                    let value = f32::from_le_bytes(sub.data[at..at + 4].try_into().unwrap()) + delta;
                    sub.data[at..at + 4].copy_from_slice(&value.to_le_bytes());
                }
                changed = true;
            }
            changed.then_some(rec)
        });
        report.changed(FACTORY.name, changed);
        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_core::plugin::{Plugin, Rec, Sub};

    #[test]
    fn placed_data_positions_move_and_other_records_stay() {
        let data: Vec<u8> = [1.0f32, 2.0, 3.0, 0.5, 0.5, 0.5].iter().flat_map(|v| v.to_le_bytes()).collect();
        let rec = |sig: &[u8; 4], form_id| Rec { sig: *sig, form_id, flags: 0, version_control: 0, form_version: 131, version2: 0, subs: vec![Sub { sig: *b"DATA", data: data.clone() }] };
        let target = Plugin::from_records("Out.esm", &[], &[rec(b"REFR", 0x800), rec(b"STAT", 0x801)]).unwrap();
        let mut world = World::new(target, Vec::new(), None);
        world.state.placed_position_offset = Some([10.0, -2.0, 0.0]);
        let report = PlacedOffset.run(&mut world);
        assert_eq!(report.total_changed(), 1);
        let moved = world.target_record(0x800).unwrap();
        let position: Vec<f32> = moved.subs[0].data.chunks(4).map(|c| f32::from_le_bytes(c.try_into().unwrap())).collect();
        assert_eq!(position, [11.0, 0.0, 3.0, 0.5, 0.5, 0.5]);
        assert!(world.state.placed_position_offset.is_none());
    }
}
