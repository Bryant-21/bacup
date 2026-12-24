//! Preserves the storage CELL records referenced by PKIN records.
//!
//! FO76 pack-ins point their `CNAM` at anonymous storage cells. The translator skips top-level `CELL`
//! records, but without a target `CELL` the Creation Kit logs "No storage cell defined" for each pack-in and
//! can crash while loading the master.

use conv_core::error::ConversionError;
use conv_core::engine::{Report, RuleFactory, RuleSet, RunContext};
use conv_core::plugin::{FLAG_COMPRESSED, Rec, Sub};
use conv_core::world::{FormKey, World};
use rustc_hash::{FxHashMap, FxHashSet};

pub const FACTORY: RuleFactory = RuleFactory { name: "preserve_packin_storage_cells", build };

/// Not fo4:starfield: `starfield_cells` writes every interior CELL there, storage cells included, so a
/// stub here would be a duplicate FormID.
fn build(run: &RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    Ok((!run.is_pair("fo4", "starfield")).then(|| Box::new(Rules::for_game(run.target_game)) as Box<dyn RuleSet>))
}

/// The target's CELL header form version and `DATA` size: FO4 flags are a uint16, Starfield's a uint32
/// (`Starfield.esm` storage cells, e.g. 000B2B, carry 4 bytes at form version 581).
struct Rules {
    form_version: u16,
    data_size: usize,
}

impl Rules {
    fn for_game(target_game: &str) -> Self {
        let starfield = target_game.eq_ignore_ascii_case("starfield");
        Self { form_version: crate::family::target_form_version(target_game), data_size: if starfield { 4 } else { 2 } }
    }
}

impl RuleSet for Rules {
    fn run(&self, world: &mut World<'_>) -> Report {
        let mut report = Report::default();
        let Some(source) = world.source.clone() else { return report };
        let output = world.target.name.clone();
        let (source_plugin, output_plugin) = (world.intern(&source.name), world.intern(&output));
        let own_index = world.target.own_index();
        let mut seen_cells = FxHashSet::default();
        let mut queued = FxHashSet::default();
        let mut targets: FxHashMap<u32, FormKey> = FxHashMap::default();
        let mut mapped = Vec::new();
        let mut cells = Vec::new();
        for pkin in world.target_form_ids(b"PKIN") {
            let Some(cell_ref) = world.target_record(pkin).as_ref().and_then(storage_cell_ref) else { continue };
            let index = (cell_ref >> 24) as usize;
            if world.target.masters.get(index).is_some_and(|master| *master != source.name) {
                continue;
            }
            let local = cell_ref & 0x00FF_FFFF;
            if !seen_cells.insert(local) {
                continue;
            }
            let target = world.map_source(FormKey { plugin: source_plugin, local }).unwrap_or(FormKey { plugin: output_plugin, local });
            targets.insert(local, target);
            let target_id = world.target_raw(target).unwrap_or((own_index << 24) | target.local);
            if let Some(existing) = world.target_record(target_id) {
                if existing.sig == *b"CELL" {
                    mapped.push(local);
                } else {
                    report.warn(
                        FACTORY.name,
                        format!(
                            "preserve_packin_storage_cells:target_conflict:{:06X}:{}",
                            target_id & 0x00FF_FFFF,
                            String::from_utf8_lossy(&existing.sig)
                        ),
                    );
                }
                continue;
            }
            if queued.contains(&target_id) {
                mapped.push(local);
                continue;
            }
            let Some(source_cell) = source.read((source.own_index() << 24) | local) else {
                report.warn(FACTORY.name, format!("preserve_packin_storage_cells:cell_read_err:{local:06X}"));
                continue;
            };
            if source_cell.sig != *b"CELL" {
                continue;
            }
            queued.insert(target_id);
            cells.push(self.minimal_storage_cell(&source_cell, target_id));
            mapped.push(local);
        }
        report.added(FACTORY.name, cells.len());
        for cell in cells {
            world.add(cell);
        }
        for local in mapped {
            world.add_mapping(FormKey { plugin: source_plugin, local }, targets[&local]);
        }
        report
    }
}

fn storage_cell_ref(pkin: &Rec) -> Option<u32> {
    let cnam = pkin.first(b"CNAM").filter(|d| d.len() == 4)?;
    Some(u32::from_le_bytes(cnam.try_into().unwrap())).filter(|raw| raw & 0x00FF_FFFF != 0)
}

impl Rules {
    fn minimal_storage_cell(&self, source_cell: &Rec, form_id: u32) -> Rec {
        let mut subs: Vec<Sub> = source_cell
            .subs
            .iter()
            .filter(|s| s.sig == *b"DATA")
            .map(|s| {
                let mut data = s.data.clone();
                data.resize(self.data_size, 0);
                Sub { sig: *b"DATA", data }
            })
            .collect();
        if subs.is_empty() {
            subs.push(Sub { sig: *b"DATA", data: vec![0; self.data_size] });
        }
        Rec { sig: *b"CELL", form_id, flags: FLAG_COMPRESSED, version_control: 0, form_version: self.form_version, version2: 0, subs }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_core::plugin::Plugin;
    use std::sync::Arc;

    fn rec(sig: &[u8; 4], form_id: u32, subs: Vec<(&[u8; 4], Vec<u8>)>) -> Rec {
        Rec {
            sig: *sig,
            form_id,
            flags: 0,
            version_control: 0,
            form_version: 131,
            version2: 0,
            subs: subs.into_iter().map(|(sig, data)| Sub { sig: *sig, data }).collect(),
        }
    }

    #[test]
    fn adds_missing_cells_maps_existing_and_skips_master_refs() {
        let pkin = |id: u32, cell: u32| rec(b"PKIN", id, vec![(b"CNAM", cell.to_le_bytes().to_vec())]);
        let target = Plugin::from_records(
            "SeventySix.esm",
            &["Fallout4.esm"],
            &[
                pkin(0x0100_0001, 0x0100_0A00),
                pkin(0x0100_0002, 0x0100_0A00),
                pkin(0x0100_0003, 0x0000_0B00),
                pkin(0x0100_0004, 0x0100_0C00),
                pkin(0x0100_0005, 0x0100_0D00),
                rec(b"CELL", 0x0100_0C00, vec![]),
                rec(b"STAT", 0x0100_0D00, vec![]),
            ],
        )
        .unwrap();
        let source = Plugin::from_records("SeventySix.esm", &[], &[rec(b"CELL", 0x0000_0A00, vec![(b"DATA", vec![1, 4, 0, 0])])]).unwrap();
        let mut world = World::new(target, vec![], Some(Arc::new(source)));
        let report = Rules::for_game("fo4").run(&mut world);
        assert_eq!(report.rules[0].warnings, vec!["preserve_packin_storage_cells:target_conflict:000D00:STAT".to_string()]);
        let output = world.into_output();
        let [cell] = output.added.as_slice() else { panic!("one cell") };
        assert_eq!((cell.form_id, cell.flags, cell.form_version), (0x0100_0A00, FLAG_COMPRESSED, 131));
        assert_eq!(cell.subs[0].data, [1, 4], "FO76 DATA clamps to the FO4 uint16");
        let mapped: Vec<u32> = output.mappings.iter().map(|((_, local), _)| *local).collect();
        assert_eq!(mapped, vec![0x000A00, 0x000C00]);
    }

    #[test]
    fn starfield_stub_takes_starfield_header_and_uint32_flags() {
        let source = rec(b"CELL", 0x0000_0A00, vec![(b"DATA", vec![1, 0])]);
        let cell = Rules::for_game("starfield").minimal_storage_cell(&source, 0x0100_0A00);
        assert_eq!(cell.form_version, 581);
        assert_eq!(cell.subs[0].data, [1, 0, 0, 0], "FO4 uint16 flags widen to Starfield's uint32");
        assert_eq!(Rules::for_game("starfield").minimal_storage_cell(&rec(b"CELL", 1, vec![]), 1).subs[0].data, [0; 4]);
    }
}
