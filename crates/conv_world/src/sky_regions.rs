//! "Synthesize Interior Sky Regions" (FO76 → FO4, post-copy). FO4 renders a Show-Sky interior's weather
//! only from `XCCM` (Sky/Weather from Region → REGN); FO76's `XISR` (Interior Sky Override → WTHR) has no
//! FO4 home and was dropped in translation. Each Show-Sky interior CELL without `XCCM` gets one:
//! - the first (lowest object id) converted REGN whose `RDWT` lists the source cell's `XISR` weather;
//! - else the default region, the `XCCM` target most interior cells already use (ties: lower object id).
//!
//! Runs after interior-cell emit and encounter-zone synthesis, with the source plugin open.

use conv_core::error::ConversionError;
use conv_core::engine::{Report, RuleFactory, RuleSet, RunContext};
use conv_core::plugin::{Rec, Sig, Sub};
use conv_core::schema::Schema;
use conv_core::world::World;
use rustc_hash::FxHashMap;

pub const FACTORY: RuleFactory = RuleFactory { name: "synthesize_sky_regions", build };

const CELL: Sig = *b"CELL";
const OBJECT_ID: u32 = 0x00FF_FFFF;
const WORLD_CHILDREN: i32 = 1;
const FLAG_INTERIOR: u16 = 0x0001;
const FLAG_SHOW_SKY: u16 = 0x0080;
const RDWT_ROW: usize = 12;

fn build(run: &RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    if !crate::fo76_to_fo4(run) {
        return Ok(None);
    }
    Ok(Some(Box::new(Rules { schema: Schema::for_game(run.target_game)? })))
}

struct Rules {
    schema: Schema,
}

/// Object id of the FormID in the first four bytes; `None` when shorter.
fn first_object_id(data: &[u8]) -> Option<u32> {
    Some(u32::from_le_bytes(data.get(..4)?.try_into().ok()?) & OBJECT_ID)
}

#[derive(Default)]
struct SkyIndex {
    /// Object ids of Show-Sky interior CELLs without `XCCM`, sorted.
    broken_cells: Vec<u32>,
    /// WTHR object id → REGN object ids listing it in `RDWT`, sorted.
    weather_to_regn: FxHashMap<u32, Vec<u32>>,
    /// `XCCM` object id → interior cells using it.
    xccm_counts: FxHashMap<u32, u32>,
}

impl SkyIndex {
    fn build(world: &World<'_>) -> Self {
        let mut index = SkyIndex::default();
        for raw in world.target_form_ids(b"REGN") {
            let Some(regn) = world.target_record(raw) else { continue };
            for sub in regn.subs.iter().filter(|s| s.sig == *b"RDWT") {
                for weather in sub.data.chunks_exact(RDWT_ROW).filter_map(first_object_id).filter(|w| *w != 0) {
                    index.weather_to_regn.entry(weather).or_default().push(raw & OBJECT_ID);
                }
            }
        }
        for raw in world.target_form_ids(&CELL) {
            if world.group_path(raw).iter().any(|g| g.kind == WORLD_CHILDREN) {
                continue;
            }
            let Some(cell) = world.target_record(raw) else { continue };
            let xccm = cell.first(b"XCCM").and_then(first_object_id);
            if let Some(region) = xccm.filter(|r| *r != 0) {
                *index.xccm_counts.entry(region).or_default() += 1;
            }
            let flags = cell.first(b"DATA").and_then(|d| Some(u16::from_le_bytes(d.get(..2)?.try_into().ok()?))).unwrap_or(0);
            if flags & FLAG_INTERIOR != 0 && flags & FLAG_SHOW_SKY != 0 && xccm.is_none() {
                index.broken_cells.push(raw & OBJECT_ID);
            }
        }
        for regns in index.weather_to_regn.values_mut() {
            regns.sort_unstable();
            regns.dedup();
        }
        index.broken_cells.sort_unstable();
        index.broken_cells.dedup();
        index
    }

    fn default_region(&self) -> Option<u32> {
        self.xccm_counts.iter().max_by(|a, b| a.1.cmp(b.1).then(b.0.cmp(a.0))).map(|(id, _)| *id)
    }
}

impl RuleSet for Rules {
    fn run(&self, world: &mut World<'_>) -> Report {
        let mut report = Report::default();
        let index = SkyIndex::build(world);
        if index.broken_cells.is_empty() {
            return report;
        }
        let default_region = index.default_region();
        let source_cells: FxHashMap<u32, u32> = world
            .source
            .as_ref()
            .map(|s| s.form_ids(&CELL).iter().map(|raw| (raw & OBJECT_ID, *raw)).collect())
            .unwrap_or_default();
        let own = world.target.own_index() << 24;
        let mut changed: Vec<Rec> = Vec::new();
        for cell in &index.broken_cells {
            let region = source_cells
                .get(cell)
                .and_then(|raw| world.source.as_ref()?.read(*raw))
                .and_then(|source| source.first(b"XISR").and_then(first_object_id))
                .filter(|weather| *weather != 0)
                .and_then(|weather| index.weather_to_regn.get(&weather)?.first().copied())
                .or(default_region);
            let (Some(region), Some(mut rec)) = (region, world.target_record(own | cell)) else { continue };
            // A broken cell has no XCCM; insert the new one at its schema slot.
            self.schema.insert_in_order(&mut rec, Sub { sig: *b"XCCM", data: (own | region).to_le_bytes().to_vec() });
            changed.push(crate::reencoded(&self.schema, rec));
        }
        report.changed(FACTORY.name, changed.len());
        world.commit(changed);
        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_core::plugin::Plugin;

    fn rec(sig: &[u8; 4], form_id: u32, subs: Vec<Sub>) -> Rec {
        Rec { sig: *sig, form_id, flags: 0, version_control: 0, form_version: 131, version2: 0, subs }
    }

    fn sub(sig: &[u8; 4], data: Vec<u8>) -> Sub {
        Sub { sig: *sig, data }
    }

    fn cell(form_id: u32, flags: u16, extra: Vec<Sub>) -> Rec {
        let mut subs = vec![sub(b"EDID", b"C\0".to_vec()), sub(b"DATA", flags.to_le_bytes().to_vec())];
        subs.extend(extra);
        subs.push(sub(b"XCLW", 3.0f32.to_le_bytes().to_vec()));
        rec(b"CELL", form_id, subs)
    }

    fn regn(form_id: u32, weathers: &[u32]) -> Rec {
        let rdwt = weathers.iter().flat_map(|w| [*w, 50, 0]).flat_map(u32::to_le_bytes).collect();
        rec(b"REGN", form_id, vec![sub(b"RDWT", rdwt)])
    }

    fn run(target: Vec<Rec>, source: Vec<Rec>) -> Vec<Rec> {
        let target = Plugin::from_records("Out.esm", &["Fallout4.esm"], &target).unwrap();
        let source = Plugin::from_records("SeventySix.esm", &[], &source).unwrap();
        let mut world = World::new(target, Vec::new(), Some(std::sync::Arc::new(source)));
        Rules { schema: Schema::for_game("fo4").unwrap() }.run(&mut world);
        world.into_output().changed
    }

    fn xccm(rec: &Rec) -> Option<u32> {
        rec.first(b"XCCM").map(|d| u32::from_le_bytes(d.try_into().unwrap()))
    }

    #[test]
    fn source_weather_picks_the_lowest_region_listing_it() {
        let xisr = sub(b"XISR", [0x3A_1A9Fu32.to_le_bytes(), (-1.0f32).to_le_bytes()].concat());
        let changed = run(
            vec![cell(0x0100_5B59, 0x81, vec![]), regn(0x0100_D000, &[0x3A_1A9F]), regn(0x0100_CFF8, &[0x2B_A027, 0x3A_1A9F])],
            vec![cell(0x0000_5B59, 0x81, vec![xisr])],
        );
        assert_eq!(changed.len(), 1);
        assert_eq!(xccm(&changed[0]), Some(0x0100_CFF8));
        let sigs: Vec<&[u8; 4]> = changed[0].subs.iter().map(|s| &s.sig).collect();
        assert!(sigs.iter().position(|s| *s == b"XCCM") > sigs.iter().position(|s| *s == b"DATA"));
    }

    #[test]
    fn no_weather_falls_back_to_the_most_used_region() {
        let used = |id| cell(id, 0x81, vec![sub(b"XCCM", 0x0100_AAAAu32.to_le_bytes().to_vec())]);
        let changed = run(vec![used(0x0100_0001), used(0x0100_0002), cell(0x0100_0003, 0x81, vec![]), cell(0x0100_0004, 0x01, vec![])], vec![]);
        assert_eq!(changed.iter().map(|r| (r.form_id, xccm(r))).collect::<Vec<_>>(), [(0x0100_0003, Some(0x0100_AAAA))]);
    }
}
