//! "Synthesize Encounter Zones" (FO76 to FO4, post-copy). FO76 has no `ECZN`: the role lives on `LCTN`
//! (band in `DATA`, parent in `PNAM`, cell footprint in `LCEC`, keywords in `KWDA`). This adds one FO4
//! `ECZN` per qualifying Location, repoints placed refs' `XEZN` from the LCTN to its ECZN (or strips it),
//! stamps `CELL.XEZN` on the footprint and interior cells, and rewrites workshop `LCTN` keywords to FO4's
//! settlement contract. Runs after the placed-children copy and persistent-cell synthesis, with the source
//! plugin open for the FO76 `LCTN`s.

use conv_core::converter_ids::{ConverterKey, form};
use conv_core::error::ConversionError;
use conv_core::engine::{Report, RuleFactory, RuleSet, RunContext};
use conv_core::plugin::{Rec, Sig, Sub};
use conv_core::schema::Schema;
use conv_core::world::{FormKey, World};
use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};

pub const FACTORY: RuleFactory = RuleFactory { name: "synthesize_encounter_zones", build };

const OBJECT_ID: u32 = 0x00FF_FFFF;
const WORLD_CHILDREN: i32 = 1;
pub const PLACED: [Sig; 5] = [*b"REFR", *b"ACHR", *b"PGRE", *b"PHZD", *b"PGRD"];
const SYNTH_PLUGIN: &str = "__synth_eczn__";

// Keyword object ids; the first three are the same in FO76 and FO4.
const KW_CLEARABLE: u32 = 0x06_4EDE;
const KW_WORKSHOP: u32 = 0x02_34F1;
const KW_SETTLEMENT: u32 = 0x02_2611;
const KW_WORKSHOP_SETTLEMENT: u32 = 0x08_3C9A;
const KW_WORKSHOP_PUBLIC: u32 = 0x3A_EDF7;
const KW_WORKSHOP_SHELTER: u32 = 0x72_E3D7;
const LOCATION_TYPE_WORKSHOP: u8 = 9;
const ECZN_FLAG_NEVER_RESETS: u8 = 1;
const ECZN_FLAG_WORKSHOP: u8 = 8;

fn build(run: &RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    if !crate::fo76_to_fo4(run) {
        return Ok(None);
    }
    Ok(Some(Box::new(Rules { schema: Schema::for_game(run.target_game)? })))
}

struct Rules {
    schema: Schema,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WorkshopClass {
    /// Public/plain workshop → FO4 buildable settlement.
    Settlement,
    /// FO76 shelter → FO4 buildable private home (no settlement keyword).
    Shelter,
    NonWorkshop,
}

impl WorkshopClass {
    fn of(location_type: u8, keywords: &[u32], editor_id: &str) -> Self {
        // Live shelters follow the `SheltersLocation_` naming and lack `LocTypeWorkshopShelter`.
        if keywords.contains(&KW_WORKSHOP_SHELTER) || editor_id.to_ascii_lowercase().contains("shelterslocation_") {
            return Self::Shelter;
        }
        if location_type == LOCATION_TYPE_WORKSHOP || keywords.contains(&KW_WORKSHOP_PUBLIC) || keywords.contains(&KW_WORKSHOP) {
            return Self::Settlement;
        }
        Self::NonWorkshop
    }

    fn eczn_flags(self) -> u8 {
        match self {
            Self::Settlement | Self::Shelter => ECZN_FLAG_WORKSHOP | ECZN_FLAG_NEVER_RESETS,
            Self::NonWorkshop => 0,
        }
    }

    fn required_keywords(self) -> &'static [u32] {
        match self {
            Self::Settlement => &[KW_WORKSHOP, KW_WORKSHOP_SETTLEMENT, KW_SETTLEMENT, KW_CLEARABLE],
            Self::Shelter => &[KW_CLEARABLE],
            Self::NonWorkshop => &[],
        }
    }
}

fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(data.get(at..at + 4)?.try_into().ok()?))
}

pub(crate) struct Location {
    pub(crate) object_id: u32,
    editor_id: String,
    /// `(min, max)` when its own `DATA` has a non-zero band.
    own_band: Option<(u8, u8)>,
    pub(crate) parent: Option<u32>,
    class: WorkshopClass,
    /// `(world, grid_x, grid_y)` of every `LCEC` footprint cell.
    pub(crate) footprint: Vec<(FormKey, i32, i32)>,
}

impl Location {
    pub(crate) fn read(world: &World<'_>, rec: &Rec) -> Self {
        let (mut own_band, mut location_type) = (None, 0);
        // FO76 DATA (`struct:I,B,B,B,B`): [5] min level, [6] location type, [7] max level.
        if let Some(data) = rec.first(b"DATA").filter(|d| d.len() >= 8) {
            location_type = data[6];
            own_band = (data[5] != 0 || data[7] != 0).then_some((data[5], data[7]));
        }
        let parent = rec.first(b"PNAM").and_then(|d| u32_at(d, 0)).map(|raw| raw & OBJECT_ID).filter(|id| *id != 0);
        let keywords: Vec<u32> =
            rec.subs.iter().filter(|s| s.sig == *b"KWDA").flat_map(|s| s.data.chunks_exact(4)).map(|c| u32::from_le_bytes(c.try_into().unwrap()) & OBJECT_ID).collect();
        let editor_id = rec.first(b"EDID").map(|d| String::from_utf8_lossy(d.strip_suffix(&[0]).unwrap_or(d)).into_owned()).unwrap_or_default();
        // LCEC: world FormID, then rows of (grid_y i16, grid_x i16).
        let mut footprint = Vec::new();
        for lcec in rec.subs.iter().filter(|s| s.sig == *b"LCEC") {
            let Some(raw_world) = u32_at(&lcec.data, 0).filter(|raw| *raw != 0) else { continue };
            let world_key = world.source_key(raw_world);
            for row in lcec.data[4..].chunks_exact(4) {
                let grid_y = i16::from_le_bytes([row[0], row[1]]) as i32;
                let grid_x = i16::from_le_bytes([row[2], row[3]]) as i32;
                footprint.push((world_key, grid_x, grid_y));
            }
        }
        Location {
            object_id: rec.form_id & OBJECT_ID,
            class: WorkshopClass::of(location_type, &keywords, &editor_id),
            editor_id,
            own_band,
            parent,
            footprint,
        }
    }
}

/// Depth of `start` in the parent chain (cycle-safe).
pub(crate) fn depth(parents: &FxHashMap<u32, Option<u32>>, start: u32) -> u32 {
    let (mut depth, mut current, mut seen) = (0, parents.get(&start).copied().flatten(), vec![start]);
    while let Some(parent) = current {
        if seen.contains(&parent) {
            break;
        }
        seen.push(parent);
        depth += 1;
        current = parents.get(&parent).copied().flatten();
    }
    depth
}

/// The first band up the parent chain, starting at `start` itself (cycle-safe).
fn band(bands: &FxHashMap<u32, Option<(u8, u8)>>, parents: &FxHashMap<u32, Option<u32>>, start: u32) -> Option<(u8, u8)> {
    let (mut current, mut seen) = (Some(start), Vec::new());
    while let Some(id) = current {
        if seen.contains(&id) {
            break;
        }
        seen.push(id);
        if let Some(Some(band)) = bands.get(&id) {
            return Some(*band);
        }
        current = parents.get(&id).copied().flatten();
    }
    None
}

/// What the zone pass reads off the target tree (object ids masked to 24 bits).
#[derive(Default)]
pub struct TargetIndex {
    /// `(world, grid_x, grid_y)` → exterior cell; first cell in file order wins. A world's persistent cell
    /// is left out: its XCLC is a (0, 0) placeholder, and a zone there would govern every persistent ref.
    pub grid: FxHashMap<(u32, i32, i32), u32>,
    /// Interior cells (not under a world-children group) with their `XLCN`, in file order.
    pub interior_cells: Vec<(u32, Option<u32>)>,
    pub placed_xezn_targets: FxHashSet<u32>,
    pub placed_xezn_refs: Vec<u32>,
}

impl TargetIndex {
    pub fn build(world: &World<'_>) -> Self {
        let mut index = TargetIndex::default();
        for raw in world.target_form_ids(b"CELL") {
            let Some(cell) = world.target_record(raw) else { continue };
            let object_id = raw & OBJECT_ID;
            let xlcn = cell.first(b"XLCN").and_then(|d| u32_at(d, 0)).map(|v| v & OBJECT_ID);
            let path = world.group_path(raw);
            if !path.iter().any(|g| g.kind == WORLD_CHILDREN) {
                index.interior_cells.push((object_id, xlcn));
            } else if let (Some(world_label), Some(xclc)) =
                (crate::cell_locations::grid_cell_world(path), cell.first(b"XCLC").filter(|d| d.len() >= 8))
            {
                let (x, y) = (u32_at(xclc, 0).unwrap() as i32, u32_at(xclc, 4).unwrap() as i32);
                index.grid.entry((world_label & OBJECT_ID, x, y)).or_insert(object_id);
            }
        }
        let ids: Vec<u32> = PLACED.iter().flat_map(|sig| world.target_form_ids(sig)).collect();
        let xezn: Vec<(u32, u32)> = ids
            .par_iter()
            .filter_map(|raw| {
                let rec = world.target_record(*raw)?;
                let target = rec.first(b"XEZN").and_then(|d| u32_at(d, 0))? & OBJECT_ID;
                (target != 0).then_some((*raw, target))
            })
            .collect();
        for (raw, target) in xezn {
            index.placed_xezn_targets.insert(target);
            index.placed_xezn_refs.push(raw);
        }
        index
    }
}

fn eczn(form_id: u32, editor_id: &str, location: u32, min: u8, flags: u8, max: u8) -> Rec {
    let mut edid = editor_id.as_bytes().to_vec();
    edid.push(0);
    // DATA: owner (null), location, rank, min level, flags, max level; levels clamp to FO4's i8 range.
    let mut data = vec![0; 4];
    data.extend(location.to_le_bytes());
    data.extend([0, min.min(127), flags, max.min(127)]);
    let subs = vec![Sub { sig: *b"EDID", data: edid }, Sub { sig: *b"DATA", data }];
    Rec { sig: *b"ECZN", form_id, flags: 0, version_control: 0, form_version: 131, version2: 0, subs }
}

impl Rules {
    /// Sets the first `sig` or inserts it at its schema slot.
    fn set(&self, rec: &mut Rec, sig: Sig, data: Vec<u8>) {
        match rec.first_mut(&sig) {
            Some(existing) => *existing = data,
            None => self.schema.insert_in_order(rec, Sub { sig, data }),
        }
    }
}

impl RuleSet for Rules {
    fn run(&self, world: &mut World<'_>) -> Report {
        let mut report = Report::default();
        let name = FACTORY.name;
        let index = TargetIndex::build(world);
        let all_ids: Vec<u32> = world.target.all_form_ids().map(|raw| raw & OBJECT_ID).collect();
        world.reserve(all_ids);
        let interior_locations: FxHashSet<u32> = index.interior_cells.iter().filter_map(|(_, xlcn)| *xlcn).collect();

        let Some(source) = world.source.clone() else {
            report.fail(name, "the source plugin is not open".into());
            return report;
        };
        let locations: Vec<Location> =
            source.form_ids(b"LCTN").par_iter().filter_map(|raw| source.read(*raw)).map(|rec| Location::read(world, &rec)).collect();
        let bands: FxHashMap<u32, Option<(u8, u8)>> = locations.iter().map(|l| (l.object_id, l.own_band)).collect();
        let parents: FxHashMap<u32, Option<u32>> = locations.iter().map(|l| (l.object_id, l.parent)).collect();

        let source_name = source.name.clone();
        let own = world.target.own_index() << 24;
        let mut cell_assignment: FxHashMap<u32, (u32, u32)> = FxHashMap::default();
        let mut workshops: Vec<(FormKey, WorkshopClass)> = Vec::new();
        // Target LCTN object id → its synthesized ECZN (raw FormID).
        let mut zone_of_location: FxHashMap<u32, u32> = FxHashMap::default();
        let synth_plugin = world.intern(SYNTH_PLUGIN);
        let source_plugin = world.intern(&source_name);
        for location in &locations {
            let band = location.own_band.or_else(|| band(&bands, &parents, location.object_id));
            // A real source → target LCTN mapping is required, else DATA.location would dangle.
            let Some(target_location) = world.map_source(FormKey { plugin: source_plugin, local: location.object_id }) else { continue };
            let Some(location_raw) = world.target_raw(target_location) else { continue };
            let target_id = target_location.local & OBJECT_ID;
            let create = location.class != WorkshopClass::NonWorkshop
                || band.is_some()
                || !location.footprint.is_empty()
                || interior_locations.contains(&target_id)
                || index.placed_xezn_targets.contains(&target_id);
            if !create {
                continue;
            }
            let key = ConverterKey::new("ECZN", form(&source_name, location.object_id));
            let zone = match world.allocate_keyed(FormKey { plugin: synth_plugin, local: location.object_id }, &key) {
                Ok(zone) => zone,
                Err(error) => {
                    report.fail(name, error.to_string());
                    return report;
                }
            };
            let zone_raw = world.target_raw(zone).expect("the zone is allocated in the target");
            let (min, max) = band.unwrap_or((0, 0));
            let editor_id = if location.editor_id.is_empty() {
                format!("Synth{:06X}EncounterZone", location.object_id)
            } else {
                format!("{}EncounterZone", location.editor_id)
            };
            world.add(eczn(zone_raw, &editor_id, location_raw, min, location.class.eczn_flags(), max));
            report.added(name, 1);
            zone_of_location.insert(target_id, zone_raw);

            let depth = depth(&parents, location.object_id);
            for (world_key, x, y) in &location.footprint {
                let world_id = world.map_source(*world_key).unwrap_or(*world_key).local & OBJECT_ID;
                if let Some(cell) = index.grid.get(&(world_id, *x, *y)) {
                    let entry = cell_assignment.entry(*cell).or_insert((u32::MIN, zone_raw));
                    if depth >= entry.0 {
                        *entry = (depth, zone_raw);
                    }
                }
            }
            if location.class != WorkshopClass::NonWorkshop {
                workshops.push((target_location, location.class));
            }
        }

        // Placed refs: an XEZN naming an output LCTN with a zone points at the zone; any other non-null
        // XEZN is stripped (FO4 requires XEZN → ECZN).
        let mut changed = 0;
        let mut edits: Vec<Rec> = Vec::new();
        for raw in &index.placed_xezn_refs {
            let Some(mut rec) = world.target_record(own | (raw & OBJECT_ID)) else { continue };
            let Some(current) = rec.first(b"XEZN").and_then(|d| u32_at(d, 0)) else { continue };
            if current & OBJECT_ID == 0 {
                continue;
            }
            let current_key = world.target_key(current);
            let zone = world.is_target_plugin(current_key).then(|| zone_of_location.get(&(current & OBJECT_ID)).copied()).flatten();
            match zone {
                Some(zone) if world.target_raw(current_key) == Some(zone) => continue,
                Some(zone) => *rec.first_mut(b"XEZN").unwrap() = zone.to_le_bytes().to_vec(),
                None => {
                    let at = rec.subs.iter().position(|s| s.sig == *b"XEZN").unwrap();
                    rec.subs.remove(at);
                }
            }
            edits.push(crate::reencoded(&self.schema, rec));
        }
        changed += edits.len();
        world.commit(edits);

        // Interior cells name their Location in XLCN; that zone wins over any footprint claim.
        for (cell, xlcn) in &index.interior_cells {
            if let Some(zone) = xlcn.and_then(|l| zone_of_location.get(&l)) {
                cell_assignment.insert(*cell, (u32::MAX, *zone));
            }
        }
        let mut cells: Vec<(u32, u32)> = cell_assignment.into_iter().map(|(cell, (_, zone))| (cell, zone)).collect();
        cells.sort_unstable();
        let mut edits: Vec<Rec> = Vec::new();
        for (cell, zone) in cells {
            let Some(mut rec) = world.target_record(own | cell) else { continue };
            self.set(&mut rec, *b"XEZN", zone.to_le_bytes().to_vec());
            edits.push(crate::reencoded(&self.schema, rec));
        }
        changed += edits.len();
        world.commit(edits);

        let fo76_only: Vec<FormKey> = [KW_WORKSHOP_PUBLIC, KW_WORKSHOP_SHELTER]
            .into_iter()
            .filter_map(|local| world.map_source(FormKey { plugin: source_plugin, local }))
            .collect();
        let fallout4 = world.intern("Fallout4.esm");
        let mut edits: Vec<Rec> = Vec::new();
        for (location, class) in workshops {
            let Some(mut rec) = world.target_raw(location).and_then(|raw| world.target_record(raw)) else { continue };
            let mut kept: Vec<FormKey> = rec
                .subs
                .iter()
                .filter(|s| s.sig == *b"KWDA")
                .flat_map(|s| s.data.chunks_exact(4))
                .map(|c| world.target_key(u32::from_le_bytes(c.try_into().unwrap())))
                .filter(|key| !fo76_only.contains(key))
                .collect();
            for local in class.required_keywords() {
                let key = FormKey { plugin: fallout4, local: *local };
                if !kept.contains(&key) {
                    kept.push(key);
                }
            }
            let kwda: Vec<u8> = kept.iter().filter_map(|k| world.target_raw(*k)).flat_map(u32::to_le_bytes).collect();
            self.set(&mut rec, *b"KWDA", kwda);
            self.set(&mut rec, *b"KSIZ", (kept.len() as u32).to_le_bytes().to_vec());
            edits.push(crate::reencoded(&self.schema, rec));
        }
        changed += edits.len();
        world.commit(edits);
        report.changed(name, changed);
        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn band_and_depth_walk_parents_cycle_safe() {
        let bands: FxHashMap<u32, Option<(u8, u8)>> = [(1, Some((20, 99))), (2, None), (3, None)].into_iter().collect();
        let parents: FxHashMap<u32, Option<u32>> = [(3, Some(2)), (2, Some(1)), (1, None)].into_iter().collect();
        assert_eq!(band(&bands, &parents, 3), Some((20, 99)));
        assert_eq!(depth(&parents, 3), 2);
        let cyclic: FxHashMap<u32, Option<u32>> = [(5, Some(6)), (6, Some(5))].into_iter().collect();
        assert_eq!(band(&FxHashMap::default(), &cyclic, 5), None);
        assert_eq!(depth(&cyclic, 5), 1);
    }

    /// The persistent cell comes first in file order with a (0, 0) XCLC; it must not take grid (0, 0), or
    /// the zone covering that grid lands on every persistent ref in the world.
    #[test]
    fn persistent_cell_never_claims_the_zero_grid() {
        fn record(sig: &[u8; 4], id: u32, subs: &[(&[u8; 4], Vec<u8>)]) -> Vec<u8> {
            let payload: Vec<u8> = subs.iter().flat_map(|(sig, data)| [&sig[..], &(data.len() as u16).to_le_bytes(), data].concat()).collect();
            [&sig[..], &(payload.len() as u32).to_le_bytes(), &0u32.to_le_bytes(), &id.to_le_bytes(), &[0, 0, 0, 0, 131, 0, 0, 0], &payload].concat()
        }
        fn group(label: [u8; 4], kind: i32, children: Vec<u8>) -> Vec<u8> {
            [&b"GRUP"[..], &((children.len() + 24) as u32).to_le_bytes(), &label, &kind.to_le_bytes(), &[0; 8], &children].concat()
        }
        let (wrld, persistent, grid_cell) = (0x0100_0A00u32, 0x0100_0B00u32, 0x0100_0B01u32);
        let xclc = || (b"XCLC", vec![0u8; 12]);
        let grid = group([0; 4], 4, group([0; 4], 5, record(b"CELL", grid_cell, &[xclc()])));
        let children = group(wrld.to_le_bytes(), WORLD_CHILDREN, [record(b"CELL", persistent, &[xclc()]), grid].concat());
        let mut bytes = record(b"TES4", 0, &[(b"HEDR", vec![0, 0, 0x80, 0x3F, 0, 0, 0, 0, 0, 8, 0, 0]), (b"MAST", b"Fallout4.esm\0".to_vec()), (b"DATA", vec![0; 8])]);
        bytes.extend(group(*b"WRLD", 0, [record(b"WRLD", wrld, &[]), children].concat()));
        let world = World::new(conv_core::plugin::Plugin::from_bytes("Out.esm", bytes).unwrap(), Vec::new(), None);
        let index = TargetIndex::build(&world);
        assert_eq!(index.grid.get(&(0x00_0A00, 0, 0)), Some(&0x00_0B01));
        assert!(index.interior_cells.is_empty());
    }

    #[test]
    fn eczn_data_is_twelve_bytes_with_clamped_levels() {
        let rec = eczn(0x0800_0900, "LocEncounterZone", 0x0800_1234, 20, 9, 200);
        assert_eq!(rec.first(b"DATA").unwrap(), &[0, 0, 0, 0, 0x34, 0x12, 0, 8, 0, 20, 9, 127]);
    }

    /// One encounter-zone run over LCTNs at `locals` (each with a level band, so each gets a zone) with
    /// `registry`: each zone's object id, and the run's keyed ids as a registry.
    fn zone_ids(locals: &[u32], registry: conv_core::converter_ids::Registry) -> (Vec<u32>, conv_core::converter_ids::Registry) {
        use conv_core::converter_ids::{ConverterIds, Registry};
        use conv_core::mapper::MapperTable;
        use conv_core::plugin::Plugin;
        let lctn = |form_id: u32| Rec {
            sig: *b"LCTN",
            form_id,
            flags: 0,
            version_control: 0,
            form_version: 131,
            version2: 0,
            subs: vec![Sub { sig: *b"DATA", data: vec![0, 0, 0, 0, 0, 10, 0, 50] }],
        };
        let source_records: Vec<Rec> = locals.iter().map(|local| lctn(*local)).collect();
        let target_records: Vec<Rec> = locals.iter().map(|local| lctn(0x0100_0000 | local)).collect();
        let source = Plugin::from_records("SeventySix.esm", &[], &source_records).unwrap();
        let target = Plugin::from_records("SeventySix.esm", &["Fallout4.esm"], &target_records).unwrap();
        let map = locals.iter().map(|local| (("SeventySix.esm".to_string(), *local), ("SeventySix.esm".to_string(), *local))).collect();
        let table = MapperTable { map, next_object_id: registry.cursor_start("SeventySix.esm"), floor: 0x97_6162, ..MapperTable::default() };
        let mut world = World::new(target, Vec::new(), Some(std::sync::Arc::new(source)))
            .with_mapper(&table)
            .with_converter_ids(ConverterIds::new(std::sync::Arc::new(registry)));
        let rules = Rules { schema: Schema::for_game("fo4").unwrap() };
        let report = rules.run(&mut world);
        assert_eq!(report.error(), None);
        let synth = world.intern(SYNTH_PLUGIN);
        let ids = locals.iter().map(|local| world.map_source(FormKey { plugin: synth, local: *local }).unwrap().local).collect();
        let keyed = world.into_output().converter_ids;
        (ids, Registry::from_entries(keyed).unwrap())
    }

    #[test]
    fn zones_keep_their_ids_across_runs_and_when_a_location_is_added_ahead() {
        use conv_core::converter_ids::{Registry, check_release};
        let (first, registry) = zone_ids(&[0x2E_4F7C, 0x30_0000], Registry::default());
        assert_eq!(first, [0xFF_FFFF, 0xFF_FFFE], "top-down from the window, never the LCTN's own id");
        assert_eq!(zone_ids(&[0x2E_4F7C, 0x30_0000], Registry::default()).0, first, "two runs give the same ids");
        let shipped = Registry::parse(&registry.entries().iter().fold(String::new(), |text, e| text + &format!("{:06X}\t{}\t{}\n", e.object_id, e.plugin, e.key))).unwrap();
        let (grown, run) = zone_ids(&[0x00_1000, 0x2E_4F7C, 0x30_0000], shipped);
        assert_eq!(grown, [0xFF_FFFD, 0xFF_FFFF, 0xFF_FFFE], "a location ahead takes a new id below the registry");
        let check = check_release(&registry, &run);
        assert!(check.passed(), "{check:?}");
        assert_eq!(check.new, 1);
    }
}
