//! `starfield:fo4` pack-in flattening. FO4 never instantiates a `REFR` whose base is a `PKIN`, so each placed
//! pack-in ref is replaced by the refs its pack-in cell (`PKIN.CNAM`) holds, transformed by the placing ref.
//! Runs after the re-lattice; the first emitted child takes the placed ref's FormID, so links to it still resolve.

use std::collections::{HashMap, HashSet};

use bytes::Bytes;
use esp_authoring_core::plugin_runtime::{
    ParsedItem, ParsedRecord, ParsedSubrecord, WriteEffect, plugin_handle_store_ref,
};
use smol_str::SmolStr;

use conv_core::converter_ids::{ConverterIds, ConverterKey, form};

use crate::window_ids::WindowIds;

const CELL_CHILDREN_GROUP: i32 = 6;
const COMPRESSED_FLAG: u32 = 0x0004_0000;
pub(crate) const PERSISTENT_FLAG: u32 = 0x0000_0400;
const INITIALLY_DISABLED_FLAG: u32 = 0x0000_0800;
/// Starfield's pack-in origin marker: an editor-only marker STAT at the pack-in cell origin, dropped unless the pack-in links to it.
const PIVOT_DUMMY_EDID: &str = "PrefabPackinPivotDummy";

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct PackinReport {
    /// `PKIN` records with a pack-in cell (`CNAM`).
    pub packins: u32,
    pub placed_flattened: u32,
    pub children_emitted: u32,
    pub max_depth: u32,
    pub pivot_dummies_dropped: u32,
    /// Placed pack-in refs that other placed refs link to (`XLKR` / `XESP` / `XAPR`); their FormID names the first flattened child.
    pub placed_referenced_retargeted: u32,
    /// Placed pack-in refs whose pack-in expands to nothing; dropped.
    pub placed_empty_dropped: u32,
    /// Of those, the ones another placed ref links to (dangling).
    pub placed_empty_referenced: u32,
    pub cycles_cut: u32,
    /// Content refs with no decoded subrecords or no `DATA`; skipped.
    pub content_unreadable: u32,
}

impl PackinReport {
    pub fn summary(&self) -> String {
        format!(
            "starfield_packins: packins={} placed_flattened={} children_emitted={} max_depth={} \
             pivot_dummies_dropped={} placed_referenced_retargeted={} placed_empty_dropped={} \
             placed_empty_referenced={} cycles_cut={} content_unreadable={}",
            self.packins,
            self.placed_flattened,
            self.children_emitted,
            self.max_depth,
            self.pivot_dummies_dropped,
            self.placed_referenced_retargeted,
            self.placed_empty_dropped,
            self.placed_empty_referenced,
            self.cycles_cut,
            self.content_unreadable,
        )
    }
}

/// Flattens every placed pack-in ref of the plugin behind `handle_id`; new refs take keyed ids (`REFR.packin|placing ref|content chain`) from `ids`.
pub fn flatten_placed_packins(handle_id: u64, ids: &mut WindowIds, converter_ids: &mut ConverterIds, output_plugin: &str) -> Result<PackinReport, String> {
    let report = {
        let mut store = plugin_handle_store_ref()
            .lock()
            .map_err(|_| "plugin handle store poisoned".to_string())?;
        let slot = store
            .get_mut(&handle_id)
            .ok_or_else(|| format!("unknown plugin handle: {handle_id}"))?;
        let own_index = (slot.parsed.header.masters.len() & 0xFF) as u32;
        let report = flatten_items(&mut slot.parsed.root_items, own_index, ids, converter_ids, output_plugin)?;
        if report.placed_flattened > 0 || report.placed_empty_dropped > 0 {
            slot.clear_record_count_cache();
            slot.apply_write_effect(&WriteEffect::RecordsAddedOrRemoved);
        }
        report
    };
    Ok(report)
}

pub(crate) fn flatten_items(
    root_items: &mut [ParsedItem],
    own_index: u32,
    ids: &mut WindowIds,
    converter_ids: &mut ConverterIds,
    output_plugin: &str,
) -> Result<PackinReport, String> {
    let mut report = PackinReport::default();
    let index = PackinIndex::build(root_items, &mut report);
    if index.cell_of_packin.is_empty() {
        return Ok(report);
    }
    let mut ctx = Expansion {
        index: &index,
        own_index,
        ids,
        converter_ids,
        output_plugin,
        placing: 0,
        path: Vec::new(),
        failure: None,
        report: &mut report,
    };
    for item in root_items.iter_mut() {
        if let ParsedItem::Group(group) = item {
            splice_group(&mut group.children, &mut ctx);
        }
    }
    match ctx.failure {
        Some(failure) => Err(failure),
        None => Ok(report),
    }
}

struct PackinIndex {
    cell_of_packin: HashMap<u32, u32>,
    /// Pack-in cell → its placed children, in tree order.
    content: HashMap<u32, Vec<ParsedRecord>>,
    pivot_bases: HashSet<u32>,
    /// FormIDs any placed ref links to.
    link_targets: HashSet<u32>,
}

impl PackinIndex {
    fn build(root_items: &[ParsedItem], report: &mut PackinReport) -> Self {
        let mut index = PackinIndex {
            cell_of_packin: HashMap::new(),
            content: HashMap::new(),
            pivot_bases: HashSet::new(),
            link_targets: HashSet::new(),
        };
        let mut placed = Vec::new();
        walk_records(root_items, &mut |record| match record.signature.as_str() {
            "PKIN" => {
                if let Some(cell) = form_id_at(record, "CNAM", 0).filter(|&id| id != 0) {
                    index.cell_of_packin.insert(record.form_id, cell);
                }
            }
            "STAT" if editor_id(record).as_deref() == Some(PIVOT_DUMMY_EDID) => {
                index.pivot_bases.insert(record.form_id);
            }
            signature if is_placed(signature) => placed.push(record),
            _ => {}
        });
        for record in placed {
            for (_, target) in link_targets(record) {
                index.link_targets.insert(target);
            }
        }
        let cells: HashSet<u32> = index.cell_of_packin.values().copied().collect();
        collect_cell_content(root_items, &cells, &mut index.content);
        report.packins = index.cell_of_packin.len() as u32;
        index
    }
}

pub(crate) fn walk_records<'a>(items: &'a [ParsedItem], visit: &mut impl FnMut(&'a ParsedRecord)) {
    for item in items {
        match item {
            ParsedItem::Record(record) => visit(record),
            ParsedItem::Group(group) => walk_records(&group.children, visit),
        }
    }
}

fn collect_cell_content(
    items: &[ParsedItem],
    cells: &HashSet<u32>,
    out: &mut HashMap<u32, Vec<ParsedRecord>>,
) {
    for item in items {
        let ParsedItem::Group(group) = item else {
            continue;
        };
        let label = u32::from_le_bytes(group.label);
        if group.group_type == CELL_CHILDREN_GROUP && cells.contains(&label) {
            let mut refs = Vec::new();
            walk_records(&group.children, &mut |record| {
                if is_placed(record.signature.as_str()) {
                    refs.push(record.clone());
                }
            });
            out.insert(label, refs);
        } else {
            collect_cell_content(&group.children, cells, out);
        }
    }
}

struct Expansion<'a> {
    index: &'a PackinIndex,
    own_index: u32,
    ids: &'a mut WindowIds,
    converter_ids: &'a mut ConverterIds,
    output_plugin: &'a str,
    /// The placed pack-in ref being flattened, and the nested pack-in refs between it and the content ref.
    placing: u32,
    path: Vec<u32>,
    failure: Option<String>,
    report: &'a mut PackinReport,
}

impl Expansion<'_> {
    fn packin_base(&self, record: &ParsedRecord) -> Option<u32> {
        let base = form_id_at(record, "NAME", 0)?;
        self.index.cell_of_packin.contains_key(&base).then_some(base)
    }

    /// The child `content` of the placed ref takes the id of its key (the placing ref, the nested pack-in refs, the content ref), never a counter.
    fn allocate(&mut self, reuse: &mut Option<u32>, content: u32) -> u32 {
        if let Some(id) = reuse.take() {
            return id;
        }
        let mut identity = form(self.output_plugin, self.placing).to_string();
        for step in self.path.iter().chain([&content]) {
            identity.push_str(&format!(">{:06x}", step & 0x00FF_FFFF));
        }
        let key = ConverterKey::new("REFR.packin", identity);
        match self.ids.take_keyed(self.converter_ids, &key) {
            Ok(object_id) => (self.own_index << 24) | object_id,
            Err(error) => {
                self.failure.get_or_insert(error);
                0
            }
        }
    }

    /// The refs one instance of `packin` expands to under `parent`; the first allocated FormID is `reuse` when given.
    fn expand(
        &mut self,
        packin: u32,
        parent: &Xform,
        stack: &mut Vec<u32>,
        reuse: &mut Option<u32>,
    ) -> Vec<ParsedRecord> {
        if stack.contains(&packin) {
            self.report.cycles_cut += 1;
            return Vec::new();
        }
        stack.push(packin);
        self.report.max_depth = self.report.max_depth.max(stack.len() as u32);
        let index = self.index;
        // A pack-in whose content the translate dropped has no children group.
        let content = index.content.get(&index.cell_of_packin[&packin]).map(Vec::as_slice).unwrap_or(&[]);
        let linked_inside: HashSet<u32> = content
            .iter()
            .flat_map(link_targets)
            .map(|(_, target)| target)
            .collect();

        // First pass: clone / recurse in content order; `remap` is old -> new id (a nested pack-in maps to its first child).
        let mut remap: HashMap<u32, u32> = HashMap::new();
        let mut entries: Vec<(Option<&ParsedRecord>, Vec<ParsedRecord>)> = Vec::new();
        for source in content {
            let Some(local) = Xform::of_record(source) else {
                self.report.content_unreadable += 1;
                continue;
            };
            let world = parent.compose(&local);
            if let Some(nested) = self.packin_base(source) {
                self.path.push(source.form_id);
                let children = self.expand(nested, &world, stack, reuse);
                self.path.pop();
                if let Some(first) = children.first() {
                    remap.insert(source.form_id, first.form_id);
                }
                entries.push((Some(source), children));
                continue;
            }
            let base = form_id_at(source, "NAME", 0).unwrap_or(0);
            if index.pivot_bases.contains(&base) && !linked_inside.contains(&source.form_id) {
                self.report.pivot_dummies_dropped += 1;
                continue;
            }
            let mut clone = source.clone();
            clone.form_id = self.allocate(reuse, source.form_id);
            clone.flags &= !COMPRESSED_FLAG;
            clone.raw_payload = None;
            clone.subrecords.retain(|s| s.signature.as_str() != "EDID");
            world.write_to(&mut clone);
            remap.insert(source.form_id, clone.form_id);
            entries.push((None, vec![clone]));
        }

        // Second pass: links inside the pack-in follow the new ids; a nested pack-in ref hands its fields down to its children.
        let mut out = Vec::new();
        for (placing, mut children) in entries {
            match placing {
                None => remap_links(&mut children[0], &remap),
                Some(placing) => {
                    let mut placing = placing.clone();
                    remap_links(&mut placing, &remap);
                    inherit(&placing, &mut children);
                }
            }
            out.append(&mut children);
        }
        stack.pop();
        out
    }
}

fn splice_group(children: &mut Vec<ParsedItem>, ctx: &mut Expansion) {
    let needs_splice = children.iter().any(|item| match item {
        ParsedItem::Record(record) => {
            is_placed(record.signature.as_str()) && ctx.packin_base(record).is_some()
        }
        ParsedItem::Group(_) => false,
    });
    if !needs_splice {
        for item in children.iter_mut() {
            if let ParsedItem::Group(group) = item {
                splice_group(&mut group.children, ctx);
            }
        }
        return;
    }
    let mut out = Vec::with_capacity(children.len());
    for item in children.drain(..) {
        let placed = match item {
            ParsedItem::Record(record)
                if is_placed(record.signature.as_str()) && ctx.packin_base(&record).is_some() =>
            {
                record
            }
            ParsedItem::Group(mut group) => {
                splice_group(&mut group.children, ctx);
                out.push(ParsedItem::Group(group));
                continue;
            }
            other => {
                out.push(other);
                continue;
            }
        };
        let packin = ctx.packin_base(&placed).unwrap();
        let referenced = ctx.index.link_targets.contains(&placed.form_id);
        ctx.placing = placed.form_id;
        let mut children = match Xform::of_record(&placed) {
            Some(parent) => ctx.expand(packin, &parent, &mut Vec::new(), &mut Some(placed.form_id)),
            None => Vec::new(),
        };
        if children.is_empty() {
            ctx.report.placed_empty_dropped += 1;
            ctx.report.placed_empty_referenced += referenced as u32;
            continue;
        }
        inherit(&placed, &mut children);
        for child in &mut children {
            child.flags = (child.flags & !PERSISTENT_FLAG) | (placed.flags & PERSISTENT_FLAG);
        }
        ctx.report.placed_flattened += 1;
        ctx.report.placed_referenced_retargeted += referenced as u32;
        ctx.report.children_emitted += children.len() as u32;
        out.extend(children.into_iter().map(ParsedItem::Record));
    }
    *children = out;
}

/// What the placing ref means for every ref it expands to: its enable parent, ownership and initially-disabled
/// state apply where a child has none; its linked refs go to the first child.
fn inherit(placing: &ParsedRecord, children: &mut [ParsedRecord]) {
    let inherited: Vec<&ParsedSubrecord> = placing
        .subrecords
        .iter()
        .filter(|s| matches!(s.signature.as_str(), "XESP" | "XOWN" | "XRNK"))
        .collect();
    for child in children.iter_mut() {
        child.flags |= placing.flags & INITIALLY_DISABLED_FLAG;
        for subrecord in &inherited {
            if !child.subrecords.iter().any(|s| s.signature == subrecord.signature) {
                insert_before_transform(child, (*subrecord).clone());
            }
        }
    }
    if let Some(first) = children.first_mut() {
        for link in placing.subrecords.iter().filter(|s| s.signature.as_str() == "XLKR") {
            insert_before_transform(first, link.clone());
        }
    }
}

fn insert_before_transform(record: &mut ParsedRecord, subrecord: ParsedSubrecord) {
    let at = record
        .subrecords
        .iter()
        .position(|s| matches!(s.signature.as_str(), "XSCL" | "DATA"))
        .unwrap_or(record.subrecords.len());
    record.subrecords.insert(at, subrecord);
}

/// `(subrecord index, byte offset)` → target of every ref-link FormID.
pub(crate) fn link_targets(record: &ParsedRecord) -> Vec<((usize, usize), u32)> {
    let mut out = Vec::new();
    for (at, subrecord) in record.subrecords.iter().enumerate() {
        let data = subrecord.data.as_ref();
        let offsets: Vec<usize> = match subrecord.signature.as_str() {
            "XLKR" if data.len() >= 8 => vec![4],
            "XAPR" => (0..data.len() / 8).map(|row| row * 8).collect(),
            "XESP" | "XTEL" | "XPWR" if data.len() >= 4 => vec![0],
            _ => continue,
        };
        for offset in offsets {
            let target = u32::from_le_bytes(data[offset..offset + 4].try_into().unwrap());
            if target != 0 {
                out.push(((at, offset), target));
            }
        }
    }
    out
}

fn remap_links(record: &mut ParsedRecord, remap: &HashMap<u32, u32>) {
    for ((at, offset), target) in link_targets(record) {
        let Some(&new) = remap.get(&target) else {
            continue;
        };
        let mut data = record.subrecords[at].data.to_vec();
        data[offset..offset + 4].copy_from_slice(&new.to_le_bytes());
        record.subrecords[at].data = Bytes::from(data);
    }
}

pub(crate) fn is_placed(signature: &str) -> bool {
    matches!(signature, "REFR" | "ACHR" | "PHZD" | "PGRE" | "PGRD")
}

pub(crate) fn find<'a>(record: &'a ParsedRecord, signature: &str) -> Option<&'a [u8]> {
    record
        .subrecords
        .iter()
        .find(|s| s.signature.as_str() == signature)
        .map(|s| s.data.as_ref())
}

pub(crate) fn form_id_at(record: &ParsedRecord, signature: &str, offset: usize) -> Option<u32> {
    let data = find(record, signature)?;
    Some(u32::from_le_bytes(data.get(offset..offset + 4)?.try_into().ok()?))
}

fn editor_id(record: &ParsedRecord) -> Option<String> {
    let bytes = find(record, "EDID")?;
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    std::str::from_utf8(&bytes[..end]).ok().map(str::to_owned)
}

type Mat3 = [[f64; 3]; 3];

/// A placement in the engine's convention: `world = rotation · (scale · local) + translation`,
/// where `rotation` is the transpose of `Rz·Ry·Rx` of the `DATA` Euler angles
/// (the matrix `previs::f32ops::euler_rotation` composes, matching the CK).
#[derive(Debug, Clone, Copy, PartialEq)]
struct Xform {
    rotation: Mat3,
    translation: [f64; 3],
    scale: f64,
}

impl Xform {
    fn of_record(record: &ParsedRecord) -> Option<Self> {
        let data = find(record, "DATA").filter(|d| d.len() >= 24)?;
        let f = |i: usize| f32::from_le_bytes(data[i * 4..i * 4 + 4].try_into().unwrap()) as f64;
        let scale = find(record, "XSCL")
            .filter(|d| d.len() >= 4)
            .map(|d| f32::from_le_bytes(d[..4].try_into().unwrap()) as f64)
            .unwrap_or(1.0);
        Some(Xform {
            rotation: euler_rotation([f(3), f(4), f(5)]),
            translation: [f(0), f(1), f(2)],
            scale,
        })
    }

    fn compose(&self, local: &Xform) -> Xform {
        let mut rotation = [[0.0; 3]; 3];
        let mut translation = self.translation;
        for row in 0..3 {
            for col in 0..3 {
                rotation[row][col] = (0..3).map(|k| self.rotation[row][k] * local.rotation[k][col]).sum();
            }
            translation[row] += self.scale
                * (0..3).map(|k| self.rotation[row][k] * local.translation[k]).sum::<f64>();
        }
        Xform {
            rotation,
            translation,
            scale: self.scale * local.scale,
        }
    }

    fn write_to(&self, record: &mut ParsedRecord) {
        let euler = matrix_to_euler(&self.rotation);
        let mut data = Vec::with_capacity(24);
        for value in self.translation.iter().chain(euler.iter()) {
            data.extend_from_slice(&(*value as f32).to_le_bytes());
        }
        record.subrecords.retain(|s| s.signature.as_str() != "XSCL");
        if (self.scale - 1.0).abs() > 1e-6 {
            insert_before_transform(record, subrecord("XSCL", (self.scale as f32).to_le_bytes().to_vec()));
        }
        match record.subrecords.iter_mut().find(|s| s.signature.as_str() == "DATA") {
            Some(existing) => existing.data = Bytes::from(data),
            None => record.subrecords.push(subrecord("DATA", data)),
        }
    }
}

pub(crate) fn subrecord(signature: &str, data: Vec<u8>) -> ParsedSubrecord {
    ParsedSubrecord {
        signature: SmolStr::from(signature),
        data: Bytes::from(data),
        semantic_type: None,
    }
}

fn euler_rotation([x, y, z]: [f64; 3]) -> Mat3 {
    let (sx, cx) = x.sin_cos();
    let (sy, cy) = y.sin_cos();
    let (sz, cz) = z.sin_cos();
    let zyx = [
        [cz * cy, cz * sy * sx - sz * cx, cz * sy * cx + sz * sx],
        [sz * cy, sz * sy * sx + cz * cx, sz * sy * cx - cz * sx],
        [-sy, cy * sx, cy * cx],
    ];
    transpose(&zyx)
}

fn matrix_to_euler(rotation: &Mat3) -> [f64; 3] {
    let m = transpose(rotation);
    let sy = (-m[2][0]).clamp(-1.0, 1.0);
    let y = sy.asin();
    if sy.abs() < 0.999_999 {
        [m[2][1].atan2(m[2][2]), y, m[1][0].atan2(m[0][0])]
    } else {
        // Gimbal lock: only x - z (or x + z) is determined; put it all in z.
        [0.0, y, (-m[0][1]).atan2(m[1][1])]
    }
}

fn transpose(m: &Mat3) -> Mat3 {
    [
        [m[0][0], m[1][0], m[2][0]],
        [m[0][1], m[1][1], m[2][1]],
        [m[0][2], m[1][2], m[2][2]],
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use esp_authoring_core::plugin_runtime::{ParsedGroup, plugin_handle_close_native, plugin_handle_new_no_py};

    const OWN: u32 = 1;

    fn window_ids(handle: u64) -> WindowIds {
        WindowIds::new(handle, None, "Packins.esm").unwrap()
    }

    fn id(object: u32) -> u32 {
        (OWN << 24) | object
    }

    fn record(signature: &str, form_id: u32, subrecords: Vec<ParsedSubrecord>) -> ParsedRecord {
        ParsedRecord {
            signature: SmolStr::from(signature),
            form_id,
            flags: 0,
            version_control: 0,
            form_version: Some(131),
            version2: None,
            subrecords,
            raw_payload: None,
            parse_error: None,
        }
    }

    fn data(position: [f32; 3], rotation: [f32; 3]) -> ParsedSubrecord {
        let mut bytes = Vec::new();
        for v in position.iter().chain(rotation.iter()) {
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        subrecord("DATA", bytes)
    }

    fn placed(form_id: u32, base: u32, position: [f32; 3], rotation: [f32; 3], extra: Vec<ParsedSubrecord>) -> ParsedRecord {
        let mut subrecords = vec![subrecord("NAME", base.to_le_bytes().to_vec())];
        subrecords.extend(extra);
        subrecords.push(data(position, rotation));
        record("REFR", form_id, subrecords)
    }

    fn group(group_type: i32, label: u32, children: Vec<ParsedItem>) -> ParsedItem {
        ParsedItem::Group(ParsedGroup {
            label: label.to_le_bytes(),
            group_type,
            tail: Bytes::new(),
            children,
        })
    }

    fn cell_with(cell: u32, refs: Vec<ParsedRecord>) -> Vec<ParsedItem> {
        vec![
            ParsedItem::Record(record("CELL", cell, vec![])),
            group(6, cell, vec![group(9, cell, refs.into_iter().map(ParsedItem::Record).collect())]),
        ]
    }

    fn pkin(form_id: u32, cell: u32) -> ParsedItem {
        ParsedItem::Record(record("PKIN", form_id, vec![subrecord("CNAM", cell.to_le_bytes().to_vec())]))
    }

    fn position(record: &ParsedRecord) -> [f32; 6] {
        let d = find(record, "DATA").unwrap();
        std::array::from_fn(|i| f32::from_le_bytes(d[i * 4..i * 4 + 4].try_into().unwrap()))
    }

    fn placed_records(items: &[ParsedItem], cell: u32) -> Vec<ParsedRecord> {
        let mut out = HashMap::new();
        collect_cell_content(items, &HashSet::from([cell]), &mut out);
        out.remove(&cell).unwrap_or_default()
    }

    #[test]
    fn flattens_nested_packins_into_the_placing_cell() {
        let (stat, pivot, outer, inner) = (id(0x10), id(0x11), id(0x20), id(0x21));
        let (outer_cell, inner_cell, world_cell) = (id(0x30), id(0x31), id(0x32));
        let enable_parent = id(0x40);
        let placed_ref = id(0x50);
        let linker = id(0x51);

        let mut xesp = enable_parent.to_le_bytes().to_vec();
        xesp.extend_from_slice(&0u32.to_le_bytes());
        let mut link_to_placed = 0u32.to_le_bytes().to_vec();
        link_to_placed.extend_from_slice(&placed_ref.to_le_bytes());
        let mut link_to_stat = 0u32.to_le_bytes().to_vec();
        link_to_stat.extend_from_slice(&id(0x61).to_le_bytes());

        let mut items = vec![
            ParsedItem::Record(record("STAT", stat, vec![])),
            ParsedItem::Record(record("STAT", pivot, vec![subrecord("EDID", b"PrefabPackinPivotDummy\0".to_vec())])),
            pkin(outer, outer_cell),
            pkin(inner, inner_cell),
        ];
        items.extend(cell_with(inner_cell, vec![placed(id(0x70), stat, [5.0, 0.0, 0.0], [0.0; 3], vec![])]));
        items.extend(cell_with(
            outer_cell,
            vec![
                placed(id(0x60), pivot, [0.0; 3], [0.0; 3], vec![]),
                placed(id(0x61), stat, [10.0, 0.0, 0.0], [0.0; 3], vec![subrecord("EDID", b"Named\0".to_vec())]),
                placed(id(0x62), inner, [0.0, 10.0, 0.0], [0.0; 3], vec![]),
                placed(id(0x63), stat, [0.0, 0.0, 1.0], [0.0; 3], vec![subrecord("XLKR", link_to_stat)]),
            ],
        ));
        items.extend(cell_with(
            world_cell,
            vec![
                placed(placed_ref, outer, [1000.0, 0.0, 0.0], [0.0, 0.0, std::f32::consts::FRAC_PI_2], vec![subrecord("XESP", xesp.clone())]),
                placed(linker, stat, [0.0; 3], [0.0; 3], vec![subrecord("XLKR", link_to_placed)]),
            ],
        ));

        let handle = plugin_handle_new_no_py("Packins.esm", Some("fo4"));
        let mut ids = window_ids(handle);
        let mut converter_ids = ConverterIds::default();
        let report = flatten_items(&mut items, OWN, &mut ids, &mut converter_ids, "Packins.esm").unwrap();
        assert_eq!(report.packins, 2);
        assert_eq!(report.placed_flattened, 2, "the world ref and the nested ref in the outer pack-in cell");
        assert_eq!(report.pivot_dummies_dropped, 1);
        assert_eq!(report.max_depth, 2);
        assert_eq!(report.placed_referenced_retargeted, 1);

        let refs = placed_records(&items, world_cell);
        assert_eq!(refs.len(), 4, "three flattened children plus the linker");
        let first = &refs[0];
        assert_eq!(first.form_id, placed_ref, "the first child keeps the placed ref's id");
        assert!(find(first, "EDID").is_none());
        let p = position(first);
        assert!((p[0] - 1000.0).abs() < 1e-3 && (p[1] + 10.0).abs() < 1e-3, "{p:?}");
        let nested = position(&refs[1]);
        assert!((nested[0] - 1010.0).abs() < 1e-3 && (nested[1] + 5.0).abs() < 1e-3, "{nested:?}");
        for child in &refs[..3] {
            assert_eq!(find(child, "XESP"), Some(xesp.as_slice()), "enable parent inherited");
            assert_eq!(form_id_at(child, "NAME", 0), Some(stat));
        }
        assert_eq!(form_id_at(&refs[2], "XLKR", 4), Some(placed_ref));
        assert_eq!(ids.claimed(), [0xFF_FFFF, 0xFF_FFFE], "the nested ref flattened in its own pack-in cell reuses its id");
        let keys: Vec<_> = converter_ids.resolved().iter().map(|e| e.key.as_str().to_owned()).collect();
        assert_eq!(keys, ["REFR.packin|packins.esm:000050>000062>000070", "REFR.packin|packins.esm:000050>000063"], "placing ref, nested refs, content ref");
        assert!(plugin_handle_close_native(handle));
    }

    #[test]
    fn empty_packin_drops_the_placed_ref() {
        let (outer, outer_cell, world_cell) = (id(0x20), id(0x30), id(0x32));
        let (bare, bare_cell) = (id(0x21), id(0x31));
        let mut items = vec![pkin(outer, outer_cell), pkin(bare, bare_cell), ParsedItem::Record(record("CELL", bare_cell, vec![]))];
        items.extend(cell_with(outer_cell, vec![]));
        items.extend(cell_with(
            world_cell,
            vec![placed(id(0x50), outer, [0.0; 3], [0.0; 3], vec![]), placed(id(0x51), bare, [0.0; 3], [0.0; 3], vec![])],
        ));
        let handle = plugin_handle_new_no_py("Packins.esm", Some("fo4"));
        let report = flatten_items(&mut items, OWN, &mut window_ids(handle), &mut ConverterIds::default(), "Packins.esm").unwrap();
        assert!(plugin_handle_close_native(handle));
        assert_eq!(report.placed_empty_dropped, 2, "an empty children group and none at all");
        assert!(placed_records(&items, world_cell).is_empty());
    }
}
