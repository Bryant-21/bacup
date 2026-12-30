//! Rewrite raw LCTN FormIDs (LCPR/LCSR/LCEC and their `AC*` twins) and reconcile location data. These
//! subrecords are struct codecs the conversion passes through as raw bytes, so source-local references like
//! `0025DA15` would resolve as `Fallout4.esm:25DA15` instead of the converted local record
//! `SeventySix.esm:25DA15`. Rows whose FormIDs do not resolve are dropped.

use bytes::Bytes;
use esp_authoring_core::plugin_runtime::{ParsedItem, ParsedRecord, ParsedSubrecord, effective_subrecords_for_record};
use rustc_hash::{FxHashMap, FxHashSet};
use smol_str::SmolStr;

use super::{
    RECORD_FLAG_PERSISTENT, WORLD_CHILD_GROUP, for_each_record, for_each_record_mut, materialize, read_f32_at,
    read_i16_at, read_u32_at,
};

const CELL_CHILD_GROUP: i32 = 6;
/// `MapMarkerRefType` of Fallout4.esm.
const MAP_MARKER_REF_TYPE: u32 = 0x0002_271F;

#[derive(Debug, Default)]
pub struct LctnReport {
    pub records_changed: u32,
    pub changed_form_ids: Vec<u32>,
    pub rows_rehomed: u32,
    pub rows_dropped: u32,
    pub refs_changed: u32,
}

/// `encoded_targets` maps a source object id to its raw target FormID.
pub fn rewrite(
    items: &mut [ParsedItem],
    own_index: u32,
    mut encoded_targets: FxHashMap<u32, u32>,
    defer_placed_child_special_refs: bool,
) -> LctnReport {
    let mut report = LctnReport::default();
    let mut has_lctn = false;
    for_each_record(items, &mut |record| has_lctn |= record.signature.as_str() == "LCTN");
    if !has_lctn {
        return report;
    }
    // Placed refs arrive via the cell-slice copy, which bypasses the mapper; object ids are preserved
    // on copy, so every own record resolves to its own-plugin encoding. Mapper entries win.
    let mut own_form_ids = Vec::new();
    for_each_record(items, &mut |record| own_form_ids.push(record.form_id));
    augment_with_own_encoded_form_ids(&mut encoded_targets, own_form_ids, own_index);
    if encoded_targets.is_empty() {
        return report;
    }
    let persistence_index =
        (!defer_placed_child_special_refs).then(|| LctnPersistenceIndex::from_items(items, own_index));

    let mut seen = FxHashSet::default();
    for_each_record_mut(items, &mut |record| {
        if record.signature.as_str() != "LCTN" || !seen.insert(record.form_id) {
            return;
        }
        let location_object_id = record.form_id & 0x00FF_FFFF;
        let mut subrecords = effective_subrecords_for_record(record).into_owned();
        if rewrite_lctn_subrecords(
            &mut subrecords,
            location_object_id,
            &encoded_targets,
            defer_placed_child_special_refs,
            persistence_index.as_ref(),
        ) {
            drop_null_optional_form_ids(&mut subrecords);
            record.subrecords = subrecords;
            record.raw_payload = None;
            report.changed_form_ids.push(record.form_id);
            report.records_changed += 1;
        }
    });
    if !defer_placed_child_special_refs {
        let stripped = strip_nonpersistent_nonactor_placed_ref_xlcn(items, &mut report.changed_form_ids);
        report.records_changed += stripped;
    }
    report.records_changed += sync_cell_locations_from_lctn_world_cells(items, &mut report.changed_form_ids);
    if !defer_placed_child_special_refs {
        let reconciled = reconcile_lctn_persistence_locations(items, own_index);
        report.records_changed = report.records_changed.saturating_add(reconciled.records_changed);
        report.rows_rehomed = reconciled.rows_rehomed;
        report.rows_dropped = reconciled.rows_dropped;
        report.refs_changed = reconciled.refs_changed;
        report.changed_form_ids.extend(reconciled.changed_form_ids);
        report.records_changed += name_world_markers(items, &mut report.changed_form_ids);
    }
    report
}

/// FO4 measures the distance to a location from its MNAM reference alone; most sources only list the map marker among the special references.
fn name_world_markers(items: &mut [ParsedItem], changed_form_ids: &mut Vec<u32>) -> u32 {
    let mut named = 0;
    for_each_record_mut(items, &mut |record| {
        if record.signature.as_str() != "LCTN" {
            return;
        }
        let subrecords = effective_subrecords_for_record(record);
        if subrecords.iter().any(|sub| sub.signature.as_str() == "MNAM") {
            return;
        }
        let Some(marker) = subrecords
            .iter()
            .filter(|sub| matches!(sub.signature.as_str(), "LCSR" | "ACSR"))
            .flat_map(|sub| sub.data.chunks_exact(16))
            .find(|row| read_u32_at(row, 0) == Some(MAP_MARKER_REF_TYPE))
            .and_then(|row| read_u32_at(row, 4))
        else {
            return;
        };
        let Some(radius) = subrecords.iter().position(|sub| sub.signature.as_str() == "RNAM") else {
            return;
        };
        let mut subrecords = subrecords.into_owned();
        subrecords.insert(
            radius,
            ParsedSubrecord {
                signature: SmolStr::new("MNAM"),
                data: Bytes::copy_from_slice(&marker.to_le_bytes()),
                semantic_type: None,
            },
        );
        record.subrecords = subrecords;
        record.raw_payload = None;
        changed_form_ids.push(record.form_id);
        named += 1;
    });
    named
}

fn augment_with_own_encoded_form_ids(
    encoded_targets: &mut FxHashMap<u32, u32>,
    own_encoded_form_ids: impl IntoIterator<Item = u32>,
    own_index: u32,
) {
    for encoded in own_encoded_form_ids {
        if encoded >> 24 == own_index {
            encoded_targets.entry(encoded & 0x00FF_FFFF).or_insert(encoded);
        }
    }
}

fn rewrite_lctn_subrecords(
    subrecords: &mut Vec<ParsedSubrecord>,
    location_object_id: u32,
    encoded_targets: &FxHashMap<u32, u32>,
    defer_placed_child_special_refs: bool,
    persistence_index: Option<&LctnPersistenceIndex>,
) -> bool {
    let mut changed = false;
    subrecords.retain_mut(|sub| {
        if defer_placed_child_special_refs && is_placed_child_special_ref_array(sub.signature.as_str()) {
            return true;
        }
        let Some(layout) = LctnRawLayout::for_sig(sub.signature.as_str()) else {
            return true;
        };
        let had_bytes = !sub.data.is_empty();
        let mut bytes = sub.data.to_vec();
        if !rewrite_lctn_bytes(&mut bytes, layout, encoded_targets, persistence_index, location_object_id) {
            return true;
        }
        changed = true;
        if had_bytes && bytes.is_empty() {
            return false;
        }
        sub.data = Bytes::from(bytes);
        true
    });
    changed
}

/// A changed LCTN loses a null FormID in an optional single-FormID subrecord (MNAM/FNAM are not
/// null-allowed), as seen on MNAM in FO76 data.
fn drop_null_optional_form_ids(subrecords: &mut Vec<ParsedSubrecord>) {
    subrecords.retain(|sub| {
        !(matches!(sub.signature.as_str(), "PNAM" | "NAM1" | "FNAM" | "MNAM") && sub.data.as_ref() == [0; 4])
    });
}

fn is_placed_child_special_ref_array(sig: &str) -> bool {
    matches!(sig, "ACPR" | "LCPR" | "ACSR" | "LCSR")
}

fn sync_cell_locations_from_lctn_world_cells(items: &mut [ParsedItem], changed_form_ids: &mut Vec<u32>) -> u32 {
    let mut locations = FxHashMap::default();
    let mut conflicts = FxHashSet::default();
    collect_lctn_world_cell_locations(items, &mut locations, &mut conflicts);
    for key in conflicts {
        locations.remove(&key);
    }
    if locations.is_empty() {
        return 0;
    }
    tag_cell_locations_in_items(items, None, false, &locations, changed_form_ids)
}

fn collect_lctn_world_cell_locations(
    items: &[ParsedItem],
    locations: &mut FxHashMap<(u32, i16, i16), u32>,
    conflicts: &mut FxHashSet<(u32, i16, i16)>,
) {
    for_each_record(items, &mut |record| {
        if record.signature.as_str() != "LCTN" {
            return;
        }
        let subrecords = effective_subrecords_for_record(record);
        for sub in subrecords.iter().filter(|sub| matches!(sub.signature.as_str(), "ACEC" | "LCEC")) {
            let data = sub.data.as_ref();
            if data.len() < 8 || (data.len() - 4) % 4 != 0 {
                continue;
            }
            let world = u32::from_le_bytes(data[0..4].try_into().unwrap());
            if world == 0 {
                continue;
            }
            for cell in data[4..].chunks_exact(4) {
                let y = i16::from_le_bytes([cell[0], cell[1]]);
                let x = i16::from_le_bytes([cell[2], cell[3]]);
                let key = (world, x, y);
                match locations.get(&key) {
                    Some(existing) if *existing != record.form_id => {
                        conflicts.insert(key);
                    }
                    Some(_) => {}
                    None => {
                        locations.insert(key, record.form_id);
                    }
                }
            }
        }
    });
}

fn tag_cell_locations_in_items(
    items: &mut [ParsedItem],
    current_world: Option<u32>,
    directly_in_world_children: bool,
    locations: &FxHashMap<(u32, i16, i16), u32>,
    changed_form_ids: &mut Vec<u32>,
) -> u32 {
    let mut changed = 0;
    for item in items {
        match item {
            ParsedItem::Record(record) if record.signature.as_str() == "CELL" => {
                // The world's persistent cell has an XCLC of (0, 0) but holds refs from the whole world. Tagged
                // to the (0, 0) location, the CK wants every one of its special refs in that location's list.
                if directly_in_world_children {
                    continue;
                }
                let Some(world) = current_world else {
                    continue;
                };
                let Some((x, y)) = cell_grid_i16(&effective_subrecords_for_record(record)) else {
                    continue;
                };
                if let Some(location) = locations.get(&(world, x, y)).copied()
                    && set_missing_cell_location(record, location)
                {
                    changed += 1;
                    changed_form_ids.push(record.form_id);
                }
            }
            ParsedItem::Group(group) => {
                let child_world =
                    if group.group_type == WORLD_CHILD_GROUP { Some(u32::from_le_bytes(group.label)) } else { current_world };
                changed += tag_cell_locations_in_items(
                    &mut group.children,
                    child_world,
                    group.group_type == WORLD_CHILD_GROUP,
                    locations,
                    changed_form_ids,
                );
            }
            ParsedItem::Record(_) => {}
        }
    }
    changed
}

fn cell_grid_i16(subrecords: &[ParsedSubrecord]) -> Option<(i16, i16)> {
    let xclc = subrecords.iter().find(|sub| sub.signature.as_str() == "XCLC")?;
    let x = i32::from_le_bytes(xclc.data.get(0..4)?.try_into().ok()?);
    let y = i32::from_le_bytes(xclc.data.get(4..8)?.try_into().ok()?);
    Some((i16::try_from(x).ok()?, i16::try_from(y).ok()?))
}

fn set_missing_cell_location(record: &mut ParsedRecord, location: u32) -> bool {
    if has_subrecord(record, "XLCN") {
        return false;
    }
    materialize(record);
    let insert_at = record
        .subrecords
        .iter()
        .rposition(|sub| matches!(sub.signature.as_str(), "XCLW" | "LTMP" | "XCLC"))
        .map_or(record.subrecords.len(), |index| index + 1);
    record.subrecords.insert(
        insert_at,
        ParsedSubrecord {
            signature: "XLCN".into(),
            data: Bytes::copy_from_slice(&location.to_le_bytes()),
            semantic_type: None,
        },
    );
    record.raw_payload = None;
    true
}

#[derive(Default)]
struct LctnPersistenceIndex {
    own_index: u32,
    worlds: FxHashSet<u32>,
    cells: FxHashSet<u32>,
    placed_refs: FxHashMap<u32, PlacedRefPersistence>,
}

struct PlacedRefPersistence {
    is_actor: bool,
    persistent: bool,
    persist_location: Option<u32>,
    world: Option<u32>,
    cell: Option<u32>,
    position_grid: Option<(i32, i32)>,
}

impl LctnPersistenceIndex {
    fn from_items(items: &[ParsedItem], own_index: u32) -> Self {
        let mut index = Self { own_index, ..Self::default() };
        index.collect_items(items, None, None);
        index
    }

    fn row_is_valid(&self, row: &[u8], location_object_id: u32, layout: LctnPersistenceRowLayout) -> bool {
        let Some(ref_raw) = read_u32_at(row, layout.ref_offset) else {
            return false;
        };
        if ref_raw == 0 {
            return false;
        }
        if ref_raw >> 24 != self.own_index {
            return true;
        }
        let Some(placed_ref) = self.placed_refs.get(&(ref_raw & 0x00FF_FFFF)) else {
            return false;
        };
        if layout.require_non_actor_persistent && !placed_ref.persistent && !placed_ref.is_actor {
            return false;
        }
        if layout.require_ref_location && placed_ref.persist_location != Some(location_object_id) {
            return false;
        }
        let Some(world_cell_raw) = read_u32_at(row, layout.world_cell_offset) else {
            return false;
        };
        if world_cell_raw == 0 {
            return false;
        }
        if world_cell_raw >> 24 != self.own_index {
            return true;
        }
        let world_cell_object_id = world_cell_raw & 0x00FF_FFFF;
        if self.worlds.contains(&world_cell_object_id) {
            let (Some(grid_y), Some(grid_x)) =
                (read_i16_at(row, layout.grid_y_offset), read_i16_at(row, layout.grid_x_offset))
            else {
                return false;
            };
            return placed_ref.world == Some(world_cell_object_id)
                && placed_ref.position_grid == Some((grid_x as i32, grid_y as i32));
        }
        if self.cells.contains(&world_cell_object_id) {
            return placed_ref.cell == Some(world_cell_object_id);
        }
        false
    }

    fn collect_items(&mut self, items: &[ParsedItem], current_world: Option<u32>, current_cell: Option<u32>) {
        for item in items {
            match item {
                ParsedItem::Record(record) => self.collect_record(record, current_world, current_cell),
                ParsedItem::Group(group) => {
                    let object_id = u32::from_le_bytes(group.label) & 0x00FF_FFFF;
                    match group.group_type {
                        WORLD_CHILD_GROUP => self.collect_items(&group.children, Some(object_id), current_cell),
                        CELL_CHILD_GROUP => self.collect_items(&group.children, current_world, Some(object_id)),
                        _ => self.collect_items(&group.children, current_world, current_cell),
                    }
                }
            }
        }
    }

    fn collect_record(&mut self, record: &ParsedRecord, current_world: Option<u32>, current_cell: Option<u32>) {
        let object_id = record.form_id & 0x00FF_FFFF;
        match record.signature.as_str() {
            "WRLD" => {
                self.worlds.insert(object_id);
            }
            "CELL" => {
                self.cells.insert(object_id);
            }
            sig if is_placed_record_sig(sig) => {
                let subrecords = effective_subrecords_for_record(record);
                self.placed_refs.insert(
                    object_id,
                    PlacedRefPersistence {
                        is_actor: sig == "ACHR",
                        persistent: record.flags & RECORD_FLAG_PERSISTENT != 0,
                        persist_location: first_raw_form_id(&subrecords, "XLCN").map(|raw| raw & 0x00FF_FFFF),
                        world: current_world,
                        cell: current_cell,
                        position_grid: ref_position_grid(&subrecords),
                    },
                );
            }
            _ => {}
        }
    }
}

fn strip_nonpersistent_nonactor_placed_ref_xlcn(items: &mut [ParsedItem], changed_form_ids: &mut Vec<u32>) -> u32 {
    let mut changed = 0;
    for_each_record_mut(items, &mut |record| {
        let sig = record.signature.as_str();
        if !is_placed_record_sig(sig) || sig == "ACHR" || record.flags & RECORD_FLAG_PERSISTENT != 0 || !has_subrecord(record, "XLCN") {
            return;
        }
        materialize(record);
        let before = record.subrecords.len();
        record.subrecords.retain(|sub| sub.signature.as_str() != "XLCN");
        if record.subrecords.len() != before {
            record.raw_payload = None;
            changed_form_ids.push(record.form_id);
            changed += 1;
        }
    });
    changed
}

fn has_subrecord(record: &ParsedRecord, sig: &str) -> bool {
    effective_subrecords_for_record(record).iter().any(|sub| sub.signature.as_str() == sig)
}

fn is_placed_record_sig(sig: &str) -> bool {
    matches!(sig, "REFR" | "ACHR" | "PGRE" | "PHZD" | "PMIS" | "PARW" | "PBAR" | "PBEA" | "PCON" | "PFLA" | "PGRD")
}

fn first_raw_form_id(subrecords: &[ParsedSubrecord], sig: &str) -> Option<u32> {
    subrecords
        .iter()
        .find(|sub| sub.signature.as_str() == sig)
        .and_then(|sub| read_u32_at(&sub.data, 0))
        .filter(|raw| *raw != 0)
}

fn ref_position_grid(subrecords: &[ParsedSubrecord]) -> Option<(i32, i32)> {
    let data = &subrecords.iter().find(|sub| sub.signature.as_str() == "DATA")?.data;
    let x = read_f32_at(data, 0)?;
    let y = read_f32_at(data, 4)?;
    Some(((x / 4096.0).floor() as i32, (y / 4096.0).floor() as i32))
}

#[derive(Default)]
struct LctnPersistenceLocationIndex {
    own_index: u32,
    worlds: FxHashSet<u32>,
    locations: FxHashSet<u32>,
    location_parents: FxHashMap<u32, u32>,
    exterior_cells: FxHashMap<(u32, i16, i16), Option<u32>>,
    interior_cells: FxHashMap<u32, Option<u32>>,
}

impl LctnPersistenceLocationIndex {
    fn from_items(items: &[ParsedItem], own_index: u32) -> Self {
        let mut index = Self { own_index, ..Self::default() };
        index.collect_items(items, None);
        index
    }

    fn collect_items(&mut self, items: &[ParsedItem], current_world: Option<u32>) {
        for item in items {
            match item {
                ParsedItem::Record(record) => self.collect_record(record, current_world),
                ParsedItem::Group(group) => {
                    let child_world = if group.group_type == WORLD_CHILD_GROUP {
                        Some(u32::from_le_bytes(group.label) & 0x00FF_FFFF)
                    } else {
                        current_world
                    };
                    self.collect_items(&group.children, child_world);
                }
            }
        }
    }

    fn collect_record(&mut self, record: &ParsedRecord, current_world: Option<u32>) {
        let object_id = record.form_id & 0x00FF_FFFF;
        match record.signature.as_str() {
            "WRLD" => {
                self.worlds.insert(object_id);
            }
            "LCTN" => {
                let subrecords = effective_subrecords_for_record(record);
                self.locations.insert(object_id);
                if let Some(parent) = first_raw_form_id(&subrecords, "PNAM") {
                    self.location_parents.insert(object_id, parent);
                }
            }
            "CELL" => {
                let subrecords = effective_subrecords_for_record(record);
                let location = first_raw_form_id(&subrecords, "XLCN");
                self.interior_cells.insert(object_id, location);
                if let (Some(world), Some((x, y))) = (current_world, cell_grid_i16(&subrecords)) {
                    self.exterior_cells.insert((world, x, y), location);
                }
            }
            _ => {}
        }
    }

    fn row_cell_location(&self, world_cell_raw: u32, grid_x: i16, grid_y: i16) -> RowCellLocation {
        if world_cell_raw >> 24 != self.own_index {
            return RowCellLocation::External;
        }
        let object_id = world_cell_raw & 0x00FF_FFFF;
        let location = if self.worlds.contains(&object_id) {
            self.exterior_cells.get(&(object_id, grid_x, grid_y))
        } else {
            self.interior_cells.get(&object_id)
        };
        match location {
            Some(Some(location)) => RowCellLocation::Location(*location),
            Some(None) => RowCellLocation::NoLocation,
            None => RowCellLocation::Missing,
        }
    }

    fn location_contains(&self, ancestor_raw: u32, descendant_raw: u32) -> bool {
        if ancestor_raw == descendant_raw {
            return true;
        }
        if ancestor_raw >> 24 != self.own_index || descendant_raw >> 24 != self.own_index {
            return false;
        }
        let ancestor = ancestor_raw & 0x00FF_FFFF;
        let mut current = descendant_raw & 0x00FF_FFFF;
        let mut seen = FxHashSet::default();
        while seen.insert(current) {
            let Some(parent_raw) = self.location_parents.get(&current).copied() else {
                return false;
            };
            if parent_raw >> 24 != self.own_index {
                return false;
            }
            current = parent_raw & 0x00FF_FFFF;
            if current == ancestor {
                return true;
            }
        }
        false
    }
}

enum RowCellLocation {
    External,
    Missing,
    NoLocation,
    Location(u32),
}

struct RehomedPersistenceRow {
    sig: SmolStr,
    bytes: [u8; 12],
}

enum RefLocationAction {
    Set(u32),
    Remove(u32),
}

#[derive(Default)]
struct LctnPersistenceReconcileReport {
    records_changed: u32,
    rows_rehomed: u32,
    rows_dropped: u32,
    refs_changed: u32,
    changed_form_ids: Vec<u32>,
}

fn reconcile_lctn_persistence_locations(items: &mut [ParsedItem], own_index: u32) -> LctnPersistenceReconcileReport {
    let index = LctnPersistenceLocationIndex::from_items(items, own_index);
    let mut moves: FxHashMap<u32, Vec<RehomedPersistenceRow>> = FxHashMap::default();
    let mut ref_actions: FxHashMap<u32, RefLocationAction> = FxHashMap::default();
    let mut report = LctnPersistenceReconcileReport::default();
    let mut changed_form_ids = Vec::new();

    collect_lctn_persistence_moves(items, &index, &mut moves, &mut ref_actions, &mut changed_form_ids, &mut report);
    apply_lctn_persistence_moves(items, &mut moves, &mut changed_form_ids);
    report.refs_changed = apply_ref_location_actions(items, &ref_actions, &mut changed_form_ids);

    changed_form_ids.sort_unstable();
    changed_form_ids.dedup();
    report.records_changed = changed_form_ids.len() as u32;
    report.changed_form_ids = changed_form_ids;
    report
}

fn collect_lctn_persistence_moves(
    items: &mut [ParsedItem],
    index: &LctnPersistenceLocationIndex,
    moves: &mut FxHashMap<u32, Vec<RehomedPersistenceRow>>,
    ref_actions: &mut FxHashMap<u32, RefLocationAction>,
    changed_form_ids: &mut Vec<u32>,
    report: &mut LctnPersistenceReconcileReport,
) {
    for_each_record_mut(items, &mut |record| {
        if record.signature.as_str() != "LCTN" {
            return;
        }
        let source_location = record.form_id;
        materialize(record);
        let mut record_changed = false;
        for sub in record.subrecords.iter_mut().filter(|sub| matches!(sub.signature.as_str(), "LCPR" | "ACPR")) {
            let mut kept = Vec::with_capacity(sub.data.len());
            for row in sub.data.chunks_exact(12) {
                let ref_raw = u32::from_le_bytes(row[0..4].try_into().unwrap());
                let world_cell_raw = u32::from_le_bytes(row[4..8].try_into().unwrap());
                let grid_y = i16::from_le_bytes(row[8..10].try_into().unwrap());
                let grid_x = i16::from_le_bytes(row[10..12].try_into().unwrap());
                if ref_raw >> 24 != index.own_index {
                    kept.extend_from_slice(row);
                    continue;
                }
                match index.row_cell_location(world_cell_raw, grid_x, grid_y) {
                    RowCellLocation::External => kept.extend_from_slice(row),
                    RowCellLocation::Location(actual) if index.location_contains(source_location, actual) => {
                        kept.extend_from_slice(row);
                    }
                    RowCellLocation::Location(actual)
                        if actual >> 24 == index.own_index && index.locations.contains(&(actual & 0x00FF_FFFF)) =>
                    {
                        moves
                            .entry(actual)
                            .or_default()
                            .push(RehomedPersistenceRow { sig: sub.signature.clone(), bytes: row.try_into().unwrap() });
                        ref_actions.insert(ref_raw, RefLocationAction::Set(actual));
                        report.rows_rehomed = report.rows_rehomed.saturating_add(1);
                        record_changed = true;
                    }
                    RowCellLocation::Missing | RowCellLocation::NoLocation | RowCellLocation::Location(_) => {
                        ref_actions.entry(ref_raw).or_insert(RefLocationAction::Remove(source_location));
                        report.rows_dropped = report.rows_dropped.saturating_add(1);
                        record_changed = true;
                    }
                }
            }
            if sub.data.len() % 12 != 0 {
                kept.extend_from_slice(&sub.data[sub.data.len() / 12 * 12..]);
            }
            if kept.len() != sub.data.len() {
                sub.data = Bytes::from(kept);
            }
        }
        let before = record.subrecords.len();
        record
            .subrecords
            .retain(|sub| !matches!(sub.signature.as_str(), "LCPR" | "ACPR") || !sub.data.is_empty());
        record_changed |= record.subrecords.len() != before;
        if record_changed {
            record.raw_payload = None;
            changed_form_ids.push(record.form_id);
        }
    });
}

fn apply_lctn_persistence_moves(
    items: &mut [ParsedItem],
    moves: &mut FxHashMap<u32, Vec<RehomedPersistenceRow>>,
    changed_form_ids: &mut Vec<u32>,
) {
    for_each_record_mut(items, &mut |record| {
        if record.signature.as_str() != "LCTN" {
            return;
        }
        let Some(rows) = moves.remove(&record.form_id) else {
            return;
        };
        materialize(record);
        let mut changed = false;
        for row in rows {
            let ref_raw = u32::from_le_bytes(row.bytes[0..4].try_into().unwrap());
            let existing = record
                .subrecords
                .iter()
                .filter(|sub| sub.signature == row.sig)
                .flat_map(|sub| sub.data.chunks_exact(12))
                .any(|candidate| u32::from_le_bytes(candidate[0..4].try_into().unwrap()) == ref_raw);
            if existing {
                continue;
            }
            if let Some(sub) = record.subrecords.iter_mut().find(|sub| sub.signature == row.sig) {
                let mut bytes = sub.data.to_vec();
                bytes.extend_from_slice(&row.bytes);
                sub.data = Bytes::from(bytes);
            } else {
                let insert_at = record
                    .subrecords
                    .iter()
                    .position(|sub| matches!(sub.signature.as_str(), "LCSR" | "ACSR" | "LCEC" | "ACEC"))
                    .unwrap_or(record.subrecords.len());
                record.subrecords.insert(
                    insert_at,
                    ParsedSubrecord { signature: row.sig, data: Bytes::copy_from_slice(&row.bytes), semantic_type: None },
                );
            }
            changed = true;
        }
        if changed {
            record.raw_payload = None;
            changed_form_ids.push(record.form_id);
        }
    });
}

fn apply_ref_location_actions(
    items: &mut [ParsedItem],
    actions: &FxHashMap<u32, RefLocationAction>,
    changed_form_ids: &mut Vec<u32>,
) -> u32 {
    let mut changed_count = 0;
    for_each_record_mut(items, &mut |record| {
        if !is_placed_record_sig(record.signature.as_str()) {
            return;
        }
        let Some(action) = actions.get(&record.form_id) else {
            return;
        };
        materialize(record);
        let changed = match action {
            RefLocationAction::Set(location) => {
                let mut changed = false;
                for sub in record.subrecords.iter_mut().filter(|sub| sub.signature.as_str() == "XLCN") {
                    if sub.data.as_ref() != location.to_le_bytes() {
                        sub.data = Bytes::copy_from_slice(&location.to_le_bytes());
                        changed = true;
                    }
                }
                changed
            }
            RefLocationAction::Remove(expected) => {
                let before = record.subrecords.len();
                record.subrecords.retain(|sub| {
                    sub.signature.as_str() != "XLCN"
                        || sub.data.len() < 4
                        || u32::from_le_bytes(sub.data[..4].try_into().unwrap()) != *expected
                });
                record.subrecords.len() != before
            }
        };
        if changed {
            record.raw_payload = None;
            changed_form_ids.push(record.form_id);
            changed_count += 1;
        }
    });
    changed_count
}

#[derive(Clone, Copy)]
enum LctnRawLayout {
    Rows { row_size: usize, formid_offsets: &'static [usize], persistence_ref: Option<LctnPersistenceRowLayout> },
    FirstFormId,
}

#[derive(Clone, Copy)]
struct LctnPersistenceRowLayout {
    ref_offset: usize,
    world_cell_offset: usize,
    grid_y_offset: usize,
    grid_x_offset: usize,
    require_ref_location: bool,
    /// LCPR/ACPR requires persistence for non-actors, but vanilla FO4 uses it for temporary ACHRs with XLCN.
    require_non_actor_persistent: bool,
}

impl LctnRawLayout {
    fn for_sig(sig: &str) -> Option<Self> {
        match sig {
            "ACPR" | "LCPR" => Some(Self::Rows {
                row_size: 12,
                formid_offsets: &[0, 4],
                persistence_ref: Some(LctnPersistenceRowLayout {
                    ref_offset: 0,
                    world_cell_offset: 4,
                    grid_y_offset: 8,
                    grid_x_offset: 10,
                    require_ref_location: true,
                    require_non_actor_persistent: true,
                }),
            }),
            "ACSR" | "LCSR" => Some(Self::Rows {
                row_size: 16,
                formid_offsets: &[0, 4, 8],
                persistence_ref: Some(LctnPersistenceRowLayout {
                    ref_offset: 4,
                    world_cell_offset: 8,
                    grid_y_offset: 12,
                    grid_x_offset: 14,
                    require_ref_location: false,
                    require_non_actor_persistent: false,
                }),
            }),
            "ACEC" | "LCEC" => Some(Self::FirstFormId),
            _ => None,
        }
    }
}

fn rewrite_lctn_bytes(
    bytes: &mut Vec<u8>,
    layout: LctnRawLayout,
    encoded_targets: &FxHashMap<u32, u32>,
    persistence_index: Option<&LctnPersistenceIndex>,
    location_object_id: u32,
) -> bool {
    match layout {
        LctnRawLayout::Rows { row_size, formid_offsets, persistence_ref } => rewrite_row_formids(
            bytes,
            row_size,
            formid_offsets,
            persistence_ref.and_then(|layout| persistence_index.map(|index| (layout, index, location_object_id))),
            encoded_targets,
        ),
        LctnRawLayout::FirstFormId => match rewrite_or_validate_formid_at(bytes, 0, encoded_targets) {
            RawFormIdStatus::Resolved(changed) => changed,
            RawFormIdStatus::UnresolvedSourceLocal => {
                bytes.clear();
                true
            }
        },
    }
}

fn rewrite_row_formids(
    bytes: &mut Vec<u8>,
    row_size: usize,
    formid_offsets: &[usize],
    persistence_ref: Option<(LctnPersistenceRowLayout, &LctnPersistenceIndex, u32)>,
    encoded_targets: &FxHashMap<u32, u32>,
) -> bool {
    if row_size == 0 || !bytes.len().is_multiple_of(row_size) {
        return false;
    }
    let mut changed = false;
    let mut kept = Vec::with_capacity(bytes.len());
    for chunk in bytes.chunks_exact(row_size) {
        let mut row = chunk.to_vec();
        let mut drop_row = false;
        for offset in formid_offsets {
            match rewrite_or_validate_formid_at(&mut row, *offset, encoded_targets) {
                RawFormIdStatus::Resolved(row_changed) => changed |= row_changed,
                RawFormIdStatus::UnresolvedSourceLocal => {
                    changed = true;
                    drop_row = true;
                    break;
                }
            }
        }
        if let Some((layout, index, location_object_id)) = persistence_ref
            && !index.row_is_valid(&row, location_object_id, layout)
        {
            changed = true;
            drop_row = true;
        }
        if !drop_row {
            kept.extend_from_slice(&row);
        }
    }
    if changed {
        *bytes = kept;
    }
    changed
}

#[derive(Clone, Copy)]
enum RawFormIdStatus {
    Resolved(bool),
    UnresolvedSourceLocal,
}

fn rewrite_or_validate_formid_at(bytes: &mut [u8], offset: usize, encoded_targets: &FxHashMap<u32, u32>) -> RawFormIdStatus {
    let Some(chunk) = bytes.get_mut(offset..offset + 4) else {
        return RawFormIdStatus::Resolved(false);
    };
    let raw = u32::from_le_bytes(chunk[..4].try_into().unwrap());
    if raw == 0 || raw >> 24 != 0 {
        return RawFormIdStatus::Resolved(false);
    }
    let Some(encoded) = encoded_targets.get(&raw) else {
        return RawFormIdStatus::UnresolvedSourceLocal;
    };
    if *encoded == raw {
        return RawFormIdStatus::Resolved(false);
    }
    chunk.copy_from_slice(&encoded.to_le_bytes());
    RawFormIdStatus::Resolved(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::placed_world::test_support::{group, raw_u32, record, sub};

    const CELL_PERSISTENT_GROUP: i32 = 8;

    fn target_map() -> FxHashMap<u32, u32> {
        FxHashMap::from_iter([(0x25DA15, 0x0725DA15), (0x3D4B0D, 0x073D4B0D), (0x001234, 0x07001234)])
    }

    fn target_map_without_world() -> FxHashMap<u32, u32> {
        FxHashMap::from_iter([(0x3D4B0D, 0x073D4B0D), (0x001234, 0x07001234)])
    }

    fn lcsr_row_at(loc_ref_type: u32, reference: u32, world_cell: u32, y: i16, x: i16) -> Vec<u8> {
        let mut raw = Vec::new();
        for word in [loc_ref_type, reference, world_cell] {
            raw.extend_from_slice(&word.to_le_bytes());
        }
        raw.extend_from_slice(&y.to_le_bytes());
        raw.extend_from_slice(&x.to_le_bytes());
        raw
    }

    fn lcsr_row(loc_ref_type: u32, reference: u32, world_cell: u32) -> Vec<u8> {
        lcsr_row_at(loc_ref_type, reference, world_cell, -18, -37)
    }

    fn lcpr_row(reference: u32, world_cell: u32, y: i16, x: i16) -> Vec<u8> {
        let mut raw = Vec::new();
        raw.extend_from_slice(&reference.to_le_bytes());
        raw.extend_from_slice(&world_cell.to_le_bytes());
        raw.extend_from_slice(&y.to_le_bytes());
        raw.extend_from_slice(&x.to_le_bytes());
        raw
    }

    fn lcec(world: u32, y: i16, x: i16) -> Vec<u8> {
        let mut raw = world.to_le_bytes().to_vec();
        raw.extend_from_slice(&y.to_le_bytes());
        raw.extend_from_slice(&x.to_le_bytes());
        raw
    }

    fn rewrite_one(
        sig: &str,
        raw: Vec<u8>,
        targets: &FxHashMap<u32, u32>,
        defer: bool,
        index: Option<&LctnPersistenceIndex>,
    ) -> (bool, Vec<ParsedSubrecord>) {
        let mut subs = vec![sub(sig, raw)];
        let changed = rewrite_lctn_subrecords(&mut subs, 0x00414F, targets, defer, index);
        (changed, subs)
    }

    fn row_words(bytes: &[u8]) -> [u32; 3] {
        [raw_u32(bytes, 0), raw_u32(bytes, 4), raw_u32(bytes, 8)]
    }

    fn placed(sig: &str, form_id: u32, flags: u32, location: Option<u32>, x: f32, y: f32) -> ParsedRecord {
        let mut subrecords = Vec::new();
        if let Some(location) = location {
            subrecords.push(sub("XLCN", location.to_le_bytes().to_vec()));
        }
        let mut data = Vec::new();
        data.extend_from_slice(&x.to_le_bytes());
        data.extend_from_slice(&y.to_le_bytes());
        data.extend_from_slice(&[0; 16]);
        subrecords.push(sub("DATA", data));
        record(sig, form_id, flags, subrecords)
    }

    fn cell(form_id: u32, x: i32, y: i32, location: Option<u32>) -> ParsedRecord {
        let mut xclc = Vec::new();
        xclc.extend_from_slice(&x.to_le_bytes());
        xclc.extend_from_slice(&y.to_le_bytes());
        xclc.extend_from_slice(&[0; 4]);
        let mut subrecords = vec![
            sub("XCLC", xclc),
            sub("LTMP", 0_u32.to_le_bytes().to_vec()),
            sub("XCLW", 0x7F7F_FFFF_u32.to_le_bytes().to_vec()),
        ];
        if let Some(location) = location {
            subrecords.push(sub("XLCN", location.to_le_bytes().to_vec()));
        }
        record("CELL", form_id, 0, subrecords)
    }

    fn persistent_child(cell_id: u32, placed: ParsedRecord) -> ParsedItem {
        group(CELL_CHILD_GROUP, cell_id, vec![group(CELL_PERSISTENT_GROUP, 0, vec![ParsedItem::Record(placed)])])
    }

    fn exterior_items(world: u32, cell_id: u32, placed: ParsedRecord) -> Vec<ParsedItem> {
        vec![
            ParsedItem::Record(record("WRLD", world, 0, vec![])),
            group(
                WORLD_CHILD_GROUP,
                world,
                vec![ParsedItem::Record(cell(cell_id, -37, -18, None)), persistent_child(cell_id, placed)],
            ),
        ]
    }

    fn interior_items(cell_id: u32, placed: ParsedRecord) -> Vec<ParsedItem> {
        vec![ParsedItem::Record(record("CELL", cell_id, 0, vec![])), persistent_child(cell_id, placed)]
    }

    fn find(items: &[ParsedItem], form_id: u32) -> &ParsedRecord {
        try_find(items, form_id).expect("record")
    }

    fn try_find(items: &[ParsedItem], form_id: u32) -> Option<&ParsedRecord> {
        items.iter().find_map(|item| match item {
            ParsedItem::Record(record) if record.form_id == form_id => Some(record),
            ParsedItem::Group(group) => try_find(&group.children, form_id),
            ParsedItem::Record(_) => None,
        })
    }

    fn first_sub<'a>(record: &'a ParsedRecord, sig: &str) -> Option<&'a ParsedSubrecord> {
        record.subrecords.iter().find(|sub| sub.signature.as_str() == sig)
    }

    #[test]
    fn rewrites_master_formids_and_leaves_encoded_ones() {
        let (changed, subs) =
            rewrite_one("LCSR", lcsr_row(0x003D4B0D, 0x00001234, 0x0025DA15), &target_map(), false, None);
        assert!(changed);
        assert_eq!(row_words(&subs[0].data), [0x073D4B0D, 0x07001234, 0x0725DA15]);

        let (changed, subs) = rewrite_one("LCEC", lcec(0x0025DA15, -18, -37), &target_map(), false, None);
        assert!(changed);
        assert_eq!(raw_u32(&subs[0].data, 0), 0x0725DA15);

        let (changed, _) = rewrite_one("LCEC", 0x073D4B0D_u32.to_le_bytes().to_vec(), &target_map(), false, None);
        assert!(!changed, "already-encoded FormIDs stay");
    }

    #[test]
    fn changed_lctn_drops_null_optional_form_ids_like_the_schema_encode() {
        let zero = || 0_u32.to_le_bytes().to_vec();
        let subs = |lcec_world: u32| vec![sub("LCEC", lcec(lcec_world, 1, 2)), sub("MNAM", zero()), sub("RNAM", zero())];
        let mut items = vec![
            ParsedItem::Record(record("LCTN", 0x0700_0001, 0, subs(0x0025DA15))),
            ParsedItem::Record(record("LCTN", 0x0700_0002, 0, subs(0x0725DA15))),
        ];
        let report = rewrite(&mut items, 7, target_map(), true);
        assert_eq!(report.changed_form_ids, vec![0x0700_0001]);
        let sigs = |id| find(&items, id).subrecords.iter().map(|s| s.signature.to_string()).collect::<Vec<_>>();
        assert_eq!(sigs(0x0700_0001), ["LCEC", "RNAM"]);
        assert_eq!(sigs(0x0700_0002), ["LCEC", "MNAM", "RNAM"], "unchanged records keep their bytes");
    }

    #[test]
    fn prunes_rows_with_unmapped_worldspace() {
        for (sig, raw) in [("LCSR", lcsr_row(0x003D4B0D, 0x00001234, 0x0025DA15)), ("LCEC", lcec(0x0025DA15, -18, -37))] {
            let (changed, subs) = rewrite_one(sig, raw, &target_map_without_world(), false, None);
            assert!(changed && subs.is_empty(), "{sig}: a source-local worldspace removes the subrecord");
        }
        let mut raw = lcsr_row(0x003D4B0D, 0x00001234, 0x0025DA15);
        raw.extend_from_slice(&lcsr_row(0x003D4B0D, 0x00001234, 0x00BEEF01));
        let (changed, subs) = rewrite_one("LCSR", raw, &target_map(), false, None);
        assert!(changed);
        assert_eq!(subs[0].data.len(), 16, "only the mapped row remains");
        assert_eq!(row_words(&subs[0].data), [0x073D4B0D, 0x07001234, 0x0725DA15]);
    }

    #[test]
    fn special_reference_rows_defer_prune_or_keep() {
        let base = FxHashMap::from_iter([(0x3D4B0D, 0x073D4B0D), (0x25DA15, 0x0725DA15)]);
        let row = || lcsr_row(0x003D4B0D, 0x00001234, 0x0025DA15);
        let (changed, subs) = rewrite_one("LCSR", row(), &base, true, None);
        assert!(!changed && raw_u32(&subs[0].data, 4) == 0x00001234, "deferred rows keep the source-local ref");
        let (changed, subs) = rewrite_one("LCSR", row(), &base, false, None);
        assert!(changed && subs.is_empty(), "row dropped when its placed ref is unmapped");
        let mut fixed = base;
        augment_with_own_encoded_form_ids(&mut fixed, [0x07001234], 7);
        let (changed, subs) = rewrite_one("LCSR", row(), &fixed, false, None);
        assert!(changed);
        assert_eq!(row_words(&subs[0].data), [0x073D4B0D, 0x07001234, 0x0725DA15]);
    }

    #[test]
    fn a_location_without_a_world_marker_gets_its_map_marker() {
        const MARKER: u32 = 0x0700_1234;
        let marker = placed("REFR", MARKER, RECORD_FLAG_PERSISTENT, None, -37.0 * 4096.0, -18.0 * 4096.0);
        let mut items = exterior_items(0x0725_DA15, 0x07A0_35C5, marker);
        let row = |kind| sub("LCSR", lcsr_row(kind, MARKER, 0x0725_DA15));
        let own = sub("MNAM", 0x0700_5678_u32.to_le_bytes().to_vec());
        let radius = || sub("RNAM", vec![0; 4]);
        items.extend([
            ParsedItem::Record(record("LCTN", 0x0700_0001, 0, vec![row(MAP_MARKER_REF_TYPE), radius()])),
            ParsedItem::Record(record("LCTN", 0x0700_0002, 0, vec![row(MAP_MARKER_REF_TYPE), own, radius()])),
            ParsedItem::Record(record("LCTN", 0x0700_0003, 0, vec![row(0x073D_4B0D), radius()])),
        ]);
        let mut targets = target_map();
        targets.insert(MAP_MARKER_REF_TYPE, MAP_MARKER_REF_TYPE);
        rewrite(&mut items, 7, targets, false);
        let own_marker = |id| first_sub(find(&items, id), "MNAM").map(|sub| raw_u32(&sub.data, 0));
        assert_eq!([1, 2, 3].map(|id| own_marker(0x0700_0000 | id)), [Some(MARKER), Some(0x0700_5678), None]);
        let sigs = find(&items, 0x0700_0001).subrecords.iter().map(|s| s.signature.to_string()).collect::<Vec<_>>();
        assert_eq!(sigs, ["LCSR", "MNAM", "RNAM"]);
    }

    #[test]
    fn persistence_index_keeps_or_prunes_rows() {
        const LOCATION: u32 = 0x0700414F;
        const WORLD: u32 = 0x0725DA15;
        const EXTERIOR_CELL: u32 = 0x07A035C5;
        const INTERIOR_CELL: u32 = 0x076240BB;
        const REFERENCE: u32 = 0x07001234;
        type Case = (&'static str, bool, ParsedRecord, Vec<(u32, u32)>, &'static str, Vec<u8>, Option<Vec<(usize, u32)>>);
        let exterior =
            |sig: &str, flags: u32, location: Option<u32>| placed(sig, REFERENCE, flags, location, -37.0 * 4096.0, -18.0 * 4096.0);
        let lcpr = || lcpr_row(0x00001234, 0x0025DA15, -18, -37);
        let persistent = RECORD_FLAG_PERSISTENT;
        let cases: Vec<Case> = vec![
            ("persistent ref, matching location and grid", false, exterior("REFR", persistent, Some(LOCATION)), vec![], "LCPR", lcpr(), Some(vec![(0, REFERENCE)])),
            (
                "special row without ref XLCN when grid matches",
                false,
                placed("REFR", 0x070B1051, persistent, None, -25.5 * 4096.0, 22.5 * 4096.0),
                vec![(0x02271F, 0x0702271F), (0x0B1051, 0x070B1051)],
                "LCSR",
                lcsr_row_at(0x0002271F, 0x000B1051, 0x0025DA15, 22, -26),
                Some(vec![(0, 0x0702271F), (4, 0x070B1051), (8, WORLD)]),
            ),
            ("non-persistent actor keeps LCPR", false, exterior("ACHR", 0, Some(LOCATION)), vec![], "LCPR", lcpr(), Some(vec![(0, REFERENCE)])),
            ("non-persistent non-actor prunes LCPR", false, exterior("REFR", 0, Some(LOCATION)), vec![], "LCPR", lcpr(), None),
            ("ref XLCN names another location", false, exterior("REFR", persistent, Some(0x07004150)), vec![], "LCPR", lcpr(), None),
            (
                "static LCSR kept for non-persistent interior actor",
                true,
                placed("ACHR", 0x07646883, 0, Some(LOCATION), 0.0, 0.0),
                vec![(0x6240BB, INTERIOR_CELL), (0x653007, 0x07653007), (0x646883, 0x07646883)],
                "LCSR",
                lcsr_row_at(0x00653007, 0x00646883, 0x006240BB, i16::MAX, i16::MAX),
                Some(vec![(4, 0x07646883)]),
            ),
            (
                "interior persistent row by cell parentage",
                true,
                placed("ACHR", REFERENCE, persistent, Some(LOCATION), 0.0, 0.0),
                vec![(0x6240BB, INTERIOR_CELL)],
                "LCPR",
                lcpr_row(0x00001234, 0x076240BB, i16::MAX, i16::MAX),
                Some(vec![(0, REFERENCE)]),
            ),
        ];
        for (name, interior, placed, extra, sig, raw, expected) in cases {
            let items =
                if interior { interior_items(INTERIOR_CELL, placed) } else { exterior_items(WORLD, EXTERIOR_CELL, placed) };
            let index = LctnPersistenceIndex::from_items(&items, 7);
            let mut targets = target_map();
            targets.extend(extra);
            let (changed, subs) = rewrite_one(sig, raw, &targets, false, Some(&index));
            assert!(changed, "{name}");
            match expected {
                None => assert!(subs.is_empty(), "{name}: row pruned"),
                Some(words) => {
                    assert_eq!(subs[0].data.len(), if sig == "LCPR" { 12 } else { 16 }, "{name}");
                    for (offset, value) in words {
                        assert_eq!(raw_u32(&subs[0].data, offset), value, "{name} @{offset}");
                    }
                }
            }
        }
    }

    #[test]
    fn strips_xlcn_only_from_nonpersistent_non_actors() {
        let location = 0x0700414F;
        let mut items = vec![
            ParsedItem::Record(placed("REFR", 0x07001234, 0, Some(location), 0.0, 0.0)),
            ParsedItem::Record(placed("ACHR", 0x07001235, 0, Some(location), 0.0, 0.0)),
            ParsedItem::Record(placed("REFR", 0x07001236, RECORD_FLAG_PERSISTENT, Some(location), 0.0, 0.0)),
        ];
        if let ParsedItem::Record(record) = &mut items[0] {
            record.raw_payload = Some(Bytes::from_static(b"stale"));
        }
        let mut changed = Vec::new();
        assert_eq!(strip_nonpersistent_nonactor_placed_ref_xlcn(&mut items, &mut changed), 1);
        assert_eq!(changed, vec![0x07001234]);
        let stripped = find(&items, 0x07001234);
        assert!(first_sub(stripped, "XLCN").is_none() && stripped.raw_payload.is_none());
        assert!(first_sub(find(&items, 0x07001235), "XLCN").is_some());
        assert!(first_sub(find(&items, 0x07001236), "XLCN").is_some());
    }

    #[test]
    fn tags_missing_cell_location_without_overwriting_existing() {
        const WORLD: u32 = 0x0725DA15;
        const LOCATION: u32 = 0x077FFFCC;
        const EXISTING: u32 = 0x07012345;
        const CELL: u32 = 0x072628FE;
        for (existing, expected_changed, expected) in [(None, vec![CELL], LOCATION), (Some(EXISTING), vec![], EXISTING)] {
            let mut items = vec![
                ParsedItem::Record(record("LCTN", LOCATION, 0, vec![sub("LCEC", lcec(WORLD, 42, 13))])),
                group(WORLD_CHILD_GROUP, WORLD, vec![group(4, 0, vec![ParsedItem::Record(cell(CELL, 13, 42, existing))])]),
            ];
            let mut changed = Vec::new();
            assert_eq!(sync_cell_locations_from_lctn_world_cells(&mut items, &mut changed), expected_changed.len() as u32);
            assert_eq!(changed, expected_changed);
            assert_eq!(raw_u32(&first_sub(find(&items, CELL), "XLCN").unwrap().data, 0), expected);
        }
    }

    #[test]
    fn world_persistent_cell_is_never_tagged_with_the_location_at_its_placeholder_grid() {
        const WORLD: u32 = 0x0725DA15;
        const LOCATION: u32 = 0x077FFFCC;
        const PERSISTENT: u32 = 0x07050B2C;
        const GRID_CELL: u32 = 0x072628FE;
        let mut items = vec![
            ParsedItem::Record(record("LCTN", LOCATION, 0, vec![sub("LCEC", lcec(WORLD, 0, 0))])),
            group(
                WORLD_CHILD_GROUP,
                WORLD,
                vec![ParsedItem::Record(cell(PERSISTENT, 0, 0, None)), group(4, 0, vec![ParsedItem::Record(cell(GRID_CELL, 0, 0, None))])],
            ),
        ];
        let mut changed = Vec::new();
        assert_eq!(sync_cell_locations_from_lctn_world_cells(&mut items, &mut changed), 1);
        assert_eq!(changed, [GRID_CELL]);
        assert!(first_sub(find(&items, PERSISTENT), "XLCN").is_none());
    }

    #[test]
    fn reconciles_persistence_row_against_cell_location() {
        const SOURCE_LOCATION: u32 = 0x077D6A95;
        const ACTUAL_LOCATION: u32 = 0x077D2A0E;
        const WORLD: u32 = 0x0725DA15;
        const CELL: u32 = 0x07265353;
        const REFERENCE: u32 = 0x077FF721;
        for (name, actual_parent, strip_cell_location, counts, lcpr_owner, ref_xlcn) in [
            ("sibling cell location rehomes", None, false, (1, 0, 1), Some(ACTUAL_LOCATION), Some(ACTUAL_LOCATION)),
            ("descendant cell location keeps", Some(SOURCE_LOCATION), false, (0, 0, 0), Some(SOURCE_LOCATION), Some(SOURCE_LOCATION)),
            ("cell without location drops", None, true, (0, 1, 1), None, None),
        ] {
            let parent = actual_parent.map(|parent| vec![sub("PNAM", parent.to_le_bytes().to_vec())]).unwrap_or_default();
            let reference = placed("ACHR", REFERENCE, RECORD_FLAG_PERSISTENT, Some(SOURCE_LOCATION), -53.25 * 4096.0, 17.25 * 4096.0);
            let mut items = vec![
                ParsedItem::Record(record("LCTN", SOURCE_LOCATION, 0, vec![sub("LCPR", lcpr_row(REFERENCE, WORLD, 17, -54))])),
                ParsedItem::Record(record("LCTN", ACTUAL_LOCATION, 0, parent)),
                ParsedItem::Record(record("WRLD", WORLD, 0, vec![])),
                group(
                    WORLD_CHILD_GROUP,
                    WORLD,
                    vec![
                        ParsedItem::Record(cell(CELL, -54, 17, (!strip_cell_location).then_some(ACTUAL_LOCATION))),
                        persistent_child(CELL, reference),
                    ],
                ),
            ];
            let report = reconcile_lctn_persistence_locations(&mut items, 7);
            assert_eq!((report.rows_rehomed, report.rows_dropped, report.refs_changed), counts, "{name}");
            for location in [SOURCE_LOCATION, ACTUAL_LOCATION] {
                let lcpr = try_find(&items, location).and_then(|record| first_sub(record, "LCPR")).map(|row| raw_u32(&row.data, 0));
                assert_eq!(lcpr, (lcpr_owner == Some(location)).then_some(REFERENCE), "{name}: LCPR on {location:08X}");
            }
            let xlcn = first_sub(find(&items, REFERENCE), "XLCN").map(|sub| raw_u32(&sub.data, 0));
            assert_eq!(xlcn, ref_xlcn, "{name}");
        }
    }
}
