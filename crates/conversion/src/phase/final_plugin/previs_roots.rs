//! Empty root CELLs for exterior previs clusters. Previs covers 3x3 clusters and names the UVD and every member's RVIS after the centre CELL,
//! so a cluster without one gets no previs and its geometry is culled from neighbouring clusters' previs. The new CELL is shaped like the empty
//! exterior CELLs conversion already writes (DATA + XCLC), and the WRLD bounds grow to cover it so the OFST rebuild indexes it.

use bytes::Bytes;
use esp_authoring_core::plugin_runtime::{
    COMPRESSED_RECORD_FLAG, ParsedGroup, ParsedItem, ParsedPlugin, ParsedRecord, ParsedSubrecord,
    effective_subrecords_for_record,
};
use smol_str::SmolStr;

use conv_core::converter_ids::{ConverterIds, ConverterKey};

use crate::phase::PhaseError;
use crate::window_ids::WindowIds;
use std::collections::{BTreeMap, BTreeSet};

const WORLD_CHILDREN: i32 = 1;
const EXTERIOR_BLOCK: i32 = 4;
const EXTERIOR_SUB_BLOCK: i32 = 5;
const CELL_CHILDREN: i32 = 6;
const CELL_UNITS: f32 = 4096.0;
/// `DATA` of the empty exterior CELLs conversion writes (flag 0x02, has water).
const EMPTY_CELL_DATA: [u8; 2] = [0x02, 0x00];

/// Root of the 3x3 cluster containing a CELL grid coordinate (previs `stage::cluster_root`).
fn cluster_root(value: i32) -> i32 {
    3 * (value + 1).div_euclid(3)
}

/// The world's EditorID (lowercase), else its object id: what names it in a key, never an id the converter chose.
fn world_identity(world: &ParsedItem) -> String {
    let ParsedItem::Record(world) = world else { return String::new() };
    world
        .subrecords
        .iter()
        .find(|s| s.signature.as_str() == "EDID")
        .map(|s| String::from_utf8_lossy(s.data.split(|b| *b == 0).next().unwrap_or_default()).to_ascii_lowercase())
        .unwrap_or_else(|| format!("{:06x}", world.form_id & 0x00FF_FFFF))
}

fn grid_label(x: i32, y: i32) -> [u8; 4] {
    let mut label = [0; 4];
    label[..2].copy_from_slice(&(y as i16).to_le_bytes());
    label[2..].copy_from_slice(&(x as i16).to_le_bytes());
    label
}

fn sub(signature: &str, data: Vec<u8>) -> ParsedSubrecord {
    ParsedSubrecord { signature: SmolStr::new(signature), data: Bytes::from(data), semantic_type: None }
}

fn cell_grid(record: &ParsedRecord) -> Option<(i32, i32)> {
    let subrecords = effective_subrecords_for_record(record);
    let xclc = subrecords.iter().find(|s| s.signature.as_str() == "XCLC").filter(|s| s.data.len() >= 8)?;
    Some((i32::from_le_bytes(xclc.data[0..4].try_into().unwrap()), i32::from_le_bytes(xclc.data[4..8].try_into().unwrap())))
}

/// Grid of every exterior CELL under `items`, and whether it has children. The world's
/// persistent CELL sits outside the blocks and is not one.
fn exterior_cells(items: &[ParsedItem], in_sub_block: bool, cells: &mut BTreeMap<(i32, i32), bool>, header: &mut Option<(Option<u16>, Option<u16>)>) {
    for (index, item) in items.iter().enumerate() {
        match item {
            ParsedItem::Group(group) if matches!(group.group_type, EXTERIOR_BLOCK | EXTERIOR_SUB_BLOCK) => {
                exterior_cells(&group.children, group.group_type == EXTERIOR_SUB_BLOCK, cells, header)
            }
            ParsedItem::Record(record) if in_sub_block && record.signature == "CELL" => {
                let Some(grid) = cell_grid(record) else { continue };
                let children = matches!(items.get(index + 1), Some(ParsedItem::Group(g)) if g.group_type == CELL_CHILDREN && !g.children.is_empty());
                *cells.entry(grid).or_default() |= children;
                header.get_or_insert((record.form_version, record.version2));
            }
            _ => {}
        }
    }
}

fn group_mut(items: &mut Vec<ParsedItem>, label: [u8; 4], group_type: i32) -> &mut Vec<ParsedItem> {
    let position = items
        .iter()
        .position(|i| matches!(i, ParsedItem::Group(g) if g.group_type == group_type && g.label == label))
        .unwrap_or_else(|| {
            items.push(ParsedItem::Group(ParsedGroup { label, group_type, tail: Bytes::new(), children: Vec::new() }));
            items.len() - 1
        });
    let ParsedItem::Group(group) = &mut items[position] else { unreachable!() };
    &mut group.children
}

/// Grows the WRLD's NAM0/NAM9 to include `grids`.
fn widen_bounds(world: &mut ParsedRecord, grids: &[(i32, i32)]) {
    let mut subrecords = effective_subrecords_for_record(world).into_owned();
    for (signature, pick) in [("NAM0", f32::min as fn(f32, f32) -> f32), ("NAM9", f32::max)] {
        let Some(bound) = subrecords.iter_mut().find(|s| s.signature.as_str() == signature && s.data.len() >= 8) else { continue };
        let mut xy = [f32::from_le_bytes(bound.data[0..4].try_into().unwrap()), f32::from_le_bytes(bound.data[4..8].try_into().unwrap())];
        for &(x, y) in grids {
            xy[0] = pick(xy[0], x as f32 * CELL_UNITS);
            xy[1] = pick(xy[1], y as f32 * CELL_UNITS);
        }
        let mut data = bound.data.to_vec();
        data[0..4].copy_from_slice(&xy[0].to_le_bytes());
        data[4..8].copy_from_slice(&xy[1].to_le_bytes());
        bound.data = Bytes::from(data);
    }
    world.subrecords = subrecords;
    world.raw_payload = None;
    world.flags &= !COMPRESSED_RECORD_FLAG;
}

/// Adds the missing root CELLs of every cluster holding a CELL with children; returns how many.
pub(super) fn add(plugin: &mut ParsedPlugin, ids: &mut WindowIds, converter_ids: &mut ConverterIds) -> Result<usize, PhaseError> {
    let own = plugin.header.masters.len() as u32;
    let mut added = 0;
    for top in &mut plugin.root_items {
        let ParsedItem::Group(top) = top else { continue };
        if top.group_type != 0 || top.label != *b"WRLD" {
            continue;
        }
        let mut index = 0;
        while index + 1 < top.children.len() {
            let world_id = match (&top.children[index], &top.children[index + 1]) {
                (ParsedItem::Record(w), ParsedItem::Group(g)) if w.signature == "WRLD" && g.group_type == WORLD_CHILDREN && g.label == w.form_id.to_le_bytes() => w.form_id,
                _ => {
                    index += 1;
                    continue;
                }
            };
            let world_identity = world_identity(&top.children[index]);
            let ParsedItem::Group(children) = &mut top.children[index + 1] else { unreachable!() };
            let (mut cells, mut header) = (BTreeMap::new(), None);
            exterior_cells(&children.children, false, &mut cells, &mut header);
            let roots: BTreeSet<(i32, i32)> =
                cells.iter().filter(|&(_, &has_children)| has_children).map(|(&(x, y), _)| (cluster_root(x), cluster_root(y))).collect();
            let missing: Vec<(i32, i32)> = roots.into_iter().filter(|root| !cells.contains_key(root)).collect();
            let (form_version, version2) = header.unwrap_or((Some(131), Some(1)));
            for &(x, y) in &missing {
                let blocks = group_mut(&mut children.children, grid_label(x.div_euclid(32), y.div_euclid(32)), EXTERIOR_BLOCK);
                let sub_block = group_mut(blocks, grid_label(x.div_euclid(8), y.div_euclid(8)), EXTERIOR_SUB_BLOCK);
                let xclc = [x.to_le_bytes(), y.to_le_bytes(), [0; 4]].concat();
                sub_block.push(ParsedItem::Record(ParsedRecord {
                    signature: SmolStr::new("CELL"),
                    form_id: (own << 24) | ids.take_keyed(converter_ids, &ConverterKey::new("CELL.previs_root", format!("{world_identity}|{x}|{y}"))).map_err(PhaseError::Internal)?,
                    flags: 0,
                    version_control: 0,
                    form_version,
                    version2,
                    subrecords: vec![sub("DATA", EMPTY_CELL_DATA.to_vec()), sub("XCLC", xclc)],
                    raw_payload: None,
                    parse_error: None,
                }));
            }
            if !missing.is_empty() {
                let ParsedItem::Record(world) = &mut top.children[index] else { unreachable!() };
                debug_assert_eq!(world.form_id, world_id);
                widen_bounds(world, &missing);
                added += missing.len();
            }
            index += 2;
        }
    }
    Ok(added)
}

#[cfg(test)]
mod tests {
    use super::*;
    use esp_authoring_core::plugin_runtime::{ParsedPluginHeader, plugin_handle_close_native, plugin_handle_new_no_py};

    fn record(signature: &str, form_id: u32, subrecords: Vec<ParsedSubrecord>) -> ParsedItem {
        ParsedItem::Record(ParsedRecord {
            signature: SmolStr::new(signature),
            form_id,
            flags: 0,
            version_control: 0,
            form_version: Some(131),
            version2: Some(1),
            subrecords,
            raw_payload: None,
            parse_error: None,
        })
    }

    fn group(group_type: i32, label: [u8; 4], children: Vec<ParsedItem>) -> ParsedItem {
        ParsedItem::Group(ParsedGroup { label, group_type, tail: Bytes::new(), children })
    }

    fn cell(form_id: u32, x: i32, y: i32) -> ParsedItem {
        record("CELL", form_id, vec![sub("DATA", vec![2, 0]), sub("XCLC", [x.to_le_bytes(), y.to_le_bytes(), [0; 4]].concat())])
    }

    fn refr_children(cell: u32) -> ParsedItem {
        group(CELL_CHILDREN, cell.to_le_bytes(), vec![group(9, cell.to_le_bytes(), vec![record("REFR", 0x0800_0900 | cell & 0xFF, vec![])])])
    }

    fn bounds(subrecords: &[ParsedSubrecord], signature: &str) -> (f32, f32) {
        let data = &subrecords.iter().find(|s| s.signature.as_str() == signature).unwrap().data;
        (f32::from_le_bytes(data[0..4].try_into().unwrap()), f32::from_le_bytes(data[4..8].try_into().unwrap()))
    }

    fn cells_of(items: &[ParsedItem], out: &mut Vec<(u32, (i32, i32))>) {
        for item in items {
            match item {
                ParsedItem::Record(r) if r.signature == "CELL" => out.push((r.form_id, cell_grid(r).unwrap())),
                ParsedItem::Group(g) => cells_of(&g.children, out),
                ParsedItem::Record(_) => {}
            }
        }
    }

    #[test]
    fn missing_cluster_roots_of_occupied_clusters_are_added_inside_widened_bounds() {
        let world = 0x081A_1B0D;
        let nam = |x: f32, y: f32| [x.to_le_bytes(), y.to_le_bytes()].concat();
        let header = ParsedPluginHeader {
            version: 1.0,
            num_records: 0,
            next_object_id: 0x1A_1C00,
            author: String::new(),
            description: String::new(),
            masters: (0..8).map(|i| format!("M{i}.esm")).collect(),
            master_sizes: Vec::new(),
            overridden_forms: Vec::new(),
            flags: 1,
            extra_subrecords: Vec::new(),
            version_control: 0,
            form_version: None,
            version2: None,
            hedr_raw: None,
            raw_subrecords: Vec::new(),
        };
        let mut plugin = ParsedPlugin {
            plugin_name: "FalloutNV.esm".into(),
            file_path: String::new(),
            header_size: 24,
            header,
            root_items: vec![group(
                0,
                *b"WRLD",
                vec![
                    record("WRLD", world, vec![sub("EDID", b"MegatonWorld ".to_vec()), sub("NAM0", nam(-12288.0, -32768.0)), sub("NAM9", nam(12288.0, 4096.0))]),
                    group(
                        WORLD_CHILDREN,
                        world.to_le_bytes(),
                        vec![
                            cell(0x081A_1B0E, 4, 4),
                            refr_children(0x081A_1B0E),
                            group(
                            EXTERIOR_BLOCK,
                            grid_label(-1, -1),
                            vec![group(
                                EXTERIOR_SUB_BLOCK,
                                grid_label(-1, -1),
                                vec![
                                    cell(0x081A_1B52, -2, -7),
                                    refr_children(0x081A_1B52),
                                    cell(0x081A_1B3F, 0, -6),
                                    refr_children(0x081A_1B3F),
                                    cell(0x081A_1B89, -2, -8),
                                    refr_children(0x081A_1B89),
                                    cell(0x081A_1B44, 2, -7),
                                ],
                            )],
                        ),
                        ],
                    ),
                ],
            )],
            game: Some("fo4".into()),
        };

        let handle = plugin_handle_new_no_py("Previs.esm", Some("fo4"));
        let mut ids = WindowIds::new(handle, None, "Previs.esm").unwrap();
        let mut converter_ids = ConverterIds::default();
        assert_eq!(add(&mut plugin, &mut ids, &mut converter_ids).unwrap(), 2);
        let keys: Vec<_> = converter_ids.resolved().iter().map(|e| e.key.as_str().to_owned()).collect();
        assert_eq!(keys, ["CELL.previs_root|megatonworld|-3|-9", "CELL.previs_root|megatonworld|-3|-6"]);

        let mut cells = Vec::new();
        cells_of(&plugin.root_items, &mut cells);
        let mut added: Vec<_> = cells.iter().filter(|(id, _)| *id >= 0x08FF_0000).copied().collect();
        added.sort();
        assert_eq!(added, vec![(0x08FF_FFFE, (-3, -6)), (0x08FF_FFFF, (-3, -9))]);
        assert_eq!(plugin.header.next_object_id, 0x1A_1C00, "window ids never raise the header");
        let ParsedItem::Group(top) = &plugin.root_items[0] else { unreachable!() };
        let ParsedItem::Record(wrld) = &top.children[0] else { unreachable!() };
        assert_eq!(bounds(&wrld.subrecords, "NAM0"), (-12288.0, -36864.0));
        assert_eq!(bounds(&wrld.subrecords, "NAM9"), (12288.0, 4096.0));

        assert_eq!(add(&mut plugin, &mut ids, &mut converter_ids).unwrap(), 0, "idempotent");
        assert!(plugin_handle_close_native(handle));
    }
}
