//! `starfield:fo4` placed decals, after the pack-ins are flattened (that multiplies them): keeps the largest of each
//! cell and moves them to the persistent refs, where every placed decal of `Fallout4.esm` and its DLC sits.
//!
//! shortcut: FO4 has no per-cell budget to read, so the limits follow the densest cells it ships: 623 decals in one
//! interior, 947 in a 5×5 exterior window (99th percentile 818; 40 per cell gives Starfield 811). Raise them if converted cells look bare.

use std::collections::{BTreeMap, HashMap, HashSet};

use bytes::Bytes;
use esp_authoring_core::plugin_runtime::{ParsedGroup, ParsedItem, ParsedRecord, WriteEffect, plugin_handle_store_ref};

use crate::starfield_packins::{PERSISTENT_FLAG, find, form_id_at, is_placed, link_targets, subrecord, walk_records};

const WORLD_CHILDREN_GROUP: i32 = 1;
const CELL_CHILDREN_GROUP: i32 = 6;
const CELL_PERSISTENT_GROUP: i32 = 8;
const INTERIOR_LIMIT: usize = 400;
const EXTERIOR_CELL_LIMIT: usize = 40;
/// Square units of a 1 m² decal; smaller ones are specks that would only use up the limit.
const SMALLEST_AREA: f32 = 69.99125 * 69.99125;

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct DecalReport {
    pub placed: u32,
    pub kept_interior: u32,
    pub kept_exterior: u32,
    pub dropped_small: u32,
    pub dropped_over_limit: u32,
    pub cells_limited: u32,
    /// In pack-in cells, which nothing visits; each instance already has its own.
    pub dropped_in_packin_cells: u32,
    pub dropped_without_persistent_cell: u32,
}

impl DecalReport {
    pub fn summary(&self) -> String {
        format!(
            "starfield_decals: placed={} kept_interior={} kept_exterior={} dropped_small={} dropped_over_limit={} cells_limited={} \
             dropped_in_packin_cells={} dropped_without_persistent_cell={}",
            self.placed,
            self.kept_interior,
            self.kept_exterior,
            self.dropped_small,
            self.dropped_over_limit,
            self.cells_limited,
            self.dropped_in_packin_cells,
            self.dropped_without_persistent_cell,
        )
    }
}

pub fn limit_placed_decals(handle_id: u64) -> Result<DecalReport, String> {
    let mut store = plugin_handle_store_ref().lock().map_err(|_| "plugin handle store poisoned".to_string())?;
    let slot = store.get_mut(&handle_id).ok_or_else(|| format!("unknown plugin handle: {handle_id}"))?;
    let report = limit_items(&mut slot.parsed.root_items);
    if report.placed > 0 {
        slot.clear_record_count_cache();
        slot.apply_write_effect(&WriteEffect::RecordsAddedOrRemoved);
    }
    Ok(report)
}

struct Limiter {
    /// Decal texture set → its width and height.
    sizes: HashMap<u32, [f32; 2]>,
    packin_cells: HashSet<u32>,
    link_targets: HashSet<u32>,
    report: DecalReport,
}

fn limit_items(root_items: &mut [ParsedItem]) -> DecalReport {
    let mut limiter = Limiter { sizes: HashMap::new(), packin_cells: HashSet::new(), link_targets: HashSet::new(), report: DecalReport::default() };
    walk_records(root_items, &mut |record| match record.signature.as_str() {
        "TXST" => {
            if let Some(dodt) = find(record, "DODT").filter(|d| d.len() >= 16) {
                limiter.sizes.insert(record.form_id, [f32_at(dodt, 0), f32_at(dodt, 8)]);
            }
        }
        "PKIN" => limiter.packin_cells.extend(form_id_at(record, "CNAM", 0)),
        signature if is_placed(signature) => limiter.link_targets.extend(link_targets(record).into_iter().map(|(_, target)| target)),
        _ => {}
    });
    for item in root_items {
        if let ParsedItem::Group(group) = item {
            limiter.visit(group);
        }
    }
    limiter.report
}

impl Limiter {
    fn visit(&mut self, group: &mut ParsedGroup) {
        match group.group_type {
            WORLD_CHILDREN_GROUP => self.limit_world(group),
            CELL_CHILDREN_GROUP => self.limit_interior(group),
            _ => {
                for item in &mut group.children {
                    if let ParsedItem::Group(child) = item {
                        self.visit(child);
                    }
                }
            }
        }
    }

    fn limit_interior(&mut self, cell_children: &mut ParsedGroup) {
        let mut decals = Vec::new();
        self.take(&mut cell_children.children, &mut decals);
        if self.packin_cells.contains(&u32::from_le_bytes(cell_children.label)) {
            self.report.dropped_in_packin_cells += decals.len() as u32;
            return;
        }
        let kept = self.largest(decals, INTERIOR_LIMIT);
        self.report.kept_interior += kept.len() as u32;
        add_persistent(cell_children, kept);
    }

    fn limit_world(&mut self, world_children: &mut ParsedGroup) {
        let mut decals = Vec::new();
        self.take(&mut world_children.children, &mut decals);
        let mut cells: BTreeMap<(i32, i32), Vec<ParsedRecord>> = BTreeMap::new();
        for decal in decals {
            let at = find(&decal, "DATA").filter(|d| d.len() >= 24).map_or((0, 0), |d| {
                (terrain_native::sf_frame::fo4_cell_of_units(f32_at(d, 0)), terrain_native::sf_frame::fo4_cell_of_units(f32_at(d, 4)))
            });
            cells.entry(at).or_default().push(decal);
        }
        let kept: Vec<ParsedRecord> = cells.into_values().flat_map(|decals| self.largest(decals, EXTERIOR_CELL_LIMIT)).collect();
        if kept.is_empty() {
            return;
        }
        // The world's persistent cell is its only direct `CELL`; its children group follows it.
        let Some(at) = world_children.children.iter().position(|item| matches!(item, ParsedItem::Record(r) if r.signature == "CELL")) else {
            self.report.dropped_without_persistent_cell += kept.len() as u32;
            return;
        };
        let ParsedItem::Record(cell) = &world_children.children[at] else { unreachable!("matched above") };
        let label = cell.form_id.to_le_bytes();
        let has_children = matches!(world_children.children.get(at + 1), Some(ParsedItem::Group(g)) if g.group_type == CELL_CHILDREN_GROUP && g.label == label);
        if !has_children {
            let group = ParsedGroup { label, group_type: CELL_CHILDREN_GROUP, tail: world_children.tail.clone(), children: Vec::new() };
            world_children.children.insert(at + 1, ParsedItem::Group(group));
        }
        let ParsedItem::Group(cell_children) = &mut world_children.children[at + 1] else { unreachable!("inserted above") };
        self.report.kept_exterior += kept.len() as u32;
        add_persistent(cell_children, kept);
    }

    fn take(&mut self, items: &mut Vec<ParsedItem>, out: &mut Vec<ParsedRecord>) {
        for item in items.extract_if(.., |item| matches!(item, ParsedItem::Record(r) if self.size(r).is_some())) {
            if let ParsedItem::Record(record) = item {
                out.push(record);
            }
        }
        for item in items {
            if let ParsedItem::Group(group) = item {
                self.take(&mut group.children, out);
            }
        }
    }

    fn size(&self, record: &ParsedRecord) -> Option<[f32; 2]> {
        (record.signature == "REFR").then(|| form_id_at(record, "NAME", 0)).flatten().and_then(|base| self.sizes.get(&base).copied())
    }

    /// Linked decals first (dropping one would leave the link dangling), then by area.
    fn largest(&mut self, decals: Vec<ParsedRecord>, limit: usize) -> Vec<ParsedRecord> {
        self.report.placed += decals.len() as u32;
        let placed = decals.len();
        let mut ranked: Vec<(bool, f32, ParsedRecord)> = decals
            .into_iter()
            .map(|mut decal| {
                let size = self.size(&decal).unwrap_or_default();
                let area = scale_into_projection(&mut decal, size);
                (self.link_targets.contains(&decal.form_id), area, decal)
            })
            .filter(|(linked, area, _)| *linked || *area >= SMALLEST_AREA)
            .collect();
        self.report.dropped_small += (placed - ranked.len()) as u32;
        ranked.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.total_cmp(&a.1)).then(a.2.form_id.cmp(&b.2.form_id)));
        if ranked.len() > limit {
            self.report.dropped_over_limit += (ranked.len() - limit) as u32;
            self.report.cells_limited += 1;
            ranked.truncate(limit);
        }
        ranked.into_iter().map(|(_, _, decal)| decal).collect()
    }
}

/// A scaled pack-in scales its decals; no vanilla placed decal has an `XSCL`, so it goes into `XPDD`. Returns the area.
fn scale_into_projection(decal: &mut ParsedRecord, size: [f32; 2]) -> f32 {
    let scale = find(decal, "XSCL").filter(|d| d.len() >= 4).map_or(1.0, |d| f32_at(d, 0));
    let projection = find(decal, "XPDD").filter(|d| d.len() >= 8).map_or([1.0; 2], |d| [f32_at(d, 0), f32_at(d, 4)]).map(|v| v * scale);
    if scale != 1.0 {
        decal.subrecords.retain(|s| s.signature != "XSCL");
        let scaled = projection.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>();
        match decal.subrecords.iter_mut().find(|s| s.signature == "XPDD") {
            Some(existing) => existing.data = Bytes::from(scaled),
            None => {
                let at = decal.subrecords.iter().position(|s| s.signature == "NAME").map_or(0, |at| at + 1);
                decal.subrecords.insert(at, subrecord("XPDD", scaled));
            }
        }
    }
    size[0] * projection[0] * size[1] * projection[1]
}

fn add_persistent(cell_children: &mut ParsedGroup, mut decals: Vec<ParsedRecord>) {
    if decals.is_empty() {
        return;
    }
    decals.sort_by_key(|decal| decal.form_id);
    let decals = decals.into_iter().map(|mut decal| {
        decal.flags |= PERSISTENT_FLAG;
        ParsedItem::Record(decal)
    });
    let existing = cell_children.children.iter_mut().find_map(|item| match item {
        ParsedItem::Group(group) if group.group_type == CELL_PERSISTENT_GROUP => Some(group),
        _ => None,
    });
    match existing {
        Some(group) => group.children.extend(decals),
        None => {
            let group = ParsedGroup { label: cell_children.label, group_type: CELL_PERSISTENT_GROUP, tail: cell_children.tail.clone(), children: decals.collect() };
            cell_children.children.insert(0, ParsedItem::Group(group));
        }
    }
}

fn f32_at(data: &[u8], at: usize) -> f32 {
    f32::from_le_bytes(data[at..at + 4].try_into().unwrap())
}

#[cfg(test)]
mod tests {
    use super::*;
    use smol_str::SmolStr;

    const DECAL: u32 = 0x10;
    const STAT: u32 = 0x11;

    fn record(signature: &str, form_id: u32, subrecords: &[(&str, Vec<u8>)]) -> ParsedRecord {
        ParsedRecord {
            signature: SmolStr::from(signature),
            form_id,
            flags: 0,
            version_control: 0,
            form_version: Some(131),
            version2: None,
            subrecords: subrecords.iter().map(|(sig, data)| subrecord(sig, data.clone())).collect(),
            raw_payload: None,
            parse_error: None,
        }
    }

    fn floats(values: &[f32]) -> Vec<u8> {
        values.iter().flat_map(|v| v.to_le_bytes()).collect()
    }

    fn placed(form_id: u32, base: u32, x: f32, scale: f32, extra: &[(&str, Vec<u8>)]) -> ParsedItem {
        let mut subrecords = vec![("NAME", base.to_le_bytes().to_vec()), ("XPDD", floats(&[scale, scale]))];
        subrecords.extend(extra.iter().cloned());
        subrecords.push(("DATA", floats(&[x, 0.0, 0.0, 0.0, 0.0, 0.0])));
        ParsedItem::Record(record("REFR", form_id, &subrecords))
    }

    fn group(group_type: i32, label: u32, children: Vec<ParsedItem>) -> ParsedItem {
        ParsedItem::Group(ParsedGroup { label: label.to_le_bytes(), group_type, tail: Bytes::new(), children })
    }

    /// `(form id, flags)` of the persistent refs of `cell`.
    fn persistent(items: &[ParsedItem], cell: u32) -> Vec<(u32, u32)> {
        items
            .iter()
            .filter_map(|item| match item {
                ParsedItem::Group(group) => Some(group),
                _ => None,
            })
            .flat_map(|group| {
                if group.group_type == CELL_PERSISTENT_GROUP && group.label == cell.to_le_bytes() {
                    group.children.iter().filter_map(|i| if let ParsedItem::Record(r) = i { Some((r.form_id, r.flags)) } else { None }).collect()
                } else {
                    persistent(&group.children, cell)
                }
            })
            .collect()
    }

    fn bases() -> Vec<ParsedItem> {
        vec![
            ParsedItem::Record(record("TXST", DECAL, &[("DODT", floats(&[100.0; 4]))])),
            ParsedItem::Record(record("STAT", STAT, &[])),
            ParsedItem::Record(record("PKIN", 0x12, &[("CNAM", 0x31u32.to_le_bytes().to_vec())])),
        ]
    }

    #[test]
    fn an_exterior_cell_keeps_its_largest_decals_in_the_worlds_persistent_cell() {
        let mut refs: Vec<ParsedItem> = (0..EXTERIOR_CELL_LIMIT as u32 + 5).map(|i| placed(0x100 + i, DECAL, 10.0, 1.0 + i as f32, &[])).collect();
        refs.push(placed(0x200, DECAL, 5000.0, 1.0, &[]));
        refs.push(placed(0x201, DECAL, 5000.0, 0.5, &[]));
        refs.push(placed(0x202, STAT, 5000.0, 1.0, &[]));
        // Too small, but another ref links to it.
        refs.push(placed(0x203, DECAL, 9000.0, 0.1, &[]));
        refs.push(placed(0x204, STAT, 9000.0, 1.0, &[("XLKR", [0u32.to_le_bytes(), 0x203u32.to_le_bytes()].concat())]));
        let world = vec![ParsedItem::Record(record("CELL", 0x40, &[])), group(4, 0, vec![group(6, 0x41, vec![group(9, 0x41, refs)])])];
        let mut items = bases();
        items.push(group(0, 0, vec![group(WORLD_CHILDREN_GROUP, 0x20, world)]));

        let report = limit_items(&mut items);
        assert_eq!((report.placed, report.kept_exterior, report.dropped_over_limit, report.dropped_small, report.cells_limited), (48, 42, 5, 1, 1), "{report:?}");
        let kept = persistent(&items, 0x40);
        assert!(kept.iter().all(|(_, flags)| flags & PERSISTENT_FLAG != 0));
        let ids: Vec<u32> = kept.iter().map(|(id, _)| *id).collect();
        assert_eq!(ids, (0x105..0x12D).chain([0x200, 0x203]).collect::<Vec<_>>(), "the five smallest of the full cell are gone");
    }

    #[test]
    fn an_interior_keeps_its_own_and_a_packin_cell_none() {
        let cell = |id: u32, refs| group(6, id, vec![group(9, id, refs)]);
        let mut items = bases();
        items.push(group(0, 0, vec![
            cell(0x30, vec![placed(0x100, DECAL, 0.0, 0.5, &[("XSCL", floats(&[2.0]))]), placed(0x101, STAT, 0.0, 1.0, &[])]),
            cell(0x31, vec![placed(0x102, DECAL, 0.0, 1.0, &[])]),
        ]));
        let report = limit_items(&mut items);
        assert_eq!((report.kept_interior, report.dropped_in_packin_cells), (1, 1));
        assert_eq!(persistent(&items, 0x30), [(0x100, PERSISTENT_FLAG)]);
        assert!(persistent(&items, 0x31).is_empty());
        let mut decal = None;
        walk_records(&items, &mut |r| if r.form_id == 0x100 { decal = Some(r.clone()) });
        let decal = decal.unwrap();
        assert_eq!((find(&decal, "XPDD"), find(&decal, "XSCL")), (Some(floats(&[1.0, 1.0]).as_slice()), None), "the pack-in's scale moves into the projection");
    }
}
