//! `FinalPluginIndex`: the record facts asset stages read from the final plugin (cells, placed refs, base models), taken from the in-memory plugin
//! when Finalize Plugin Records writes it. Precombine and previs stamps (CELL `XCRI`/`XPRI`/`PCMB`) never change them. FormIDs are as stored: the top byte
//! indexes `masters` (the plugin itself when it equals `masters.len()`).

use conv_core::error::ConversionError;
use bytes::Bytes;
use esp_authoring_core::plugin_runtime::{
    COMPRESSED_RECORD_FLAG, ParsedItem, ParsedPlugin, ParsedRecord, ParsedSubrecord,
    decode_compressed_subrecords_from_payload, plugin_handle_store_ref,
};

pub const PLACED_SIGNATURES: [&[u8; 4]; 10] = [
    b"REFR", b"ACHR", b"PGRE", b"PMIS", b"PARW", b"PBAR", b"PBEA", b"PCON", b"PFLA", b"PHZD",
];

const GROUP_WORLD_CHILDREN: i32 = 1;
const GROUP_CELL_CHILDREN: i32 = 6;
const GROUP_CELL_PERSISTENT: i32 = 8;
const GROUP_CELL_TEMPORARY: i32 = 9;
const GROUP_CELL_VISIBLE_DISTANT: i32 = 10;
const CELL_INTERIOR: u16 = 0x0001;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct FinalPluginIndex {
    pub plugin_name: String,
    pub masters: Vec<String>,
    /// Sorted by `form_id`.
    pub cells: Vec<IndexedCell>,
    /// Every non-placed record with a `MODL`, sorted by `form_id`.
    pub bases: Vec<IndexedBase>,
    /// Placed references in plugin order.
    pub refs: Vec<IndexedRef>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct IndexedCell {
    pub form_id: u32,
    pub editor_id: Option<String>,
    /// The WRLD whose children group holds the cell; `None` for interiors.
    pub worldspace: Option<u32>,
    /// `XCLC` grid of an exterior cell.
    pub grid: Option<(i32, i32)>,
    pub interior: bool,
    pub record_flags: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct IndexedBase {
    pub form_id: u32,
    pub signature: [u8; 4],
    pub editor_id: Option<String>,
    pub record_flags: u32,
    /// `MODL` as stored (data-relative under `Meshes`, original case and separators).
    pub model: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct IndexedRef {
    pub form_id: u32,
    pub signature: [u8; 4],
    /// `NAME`.
    pub base: u32,
    pub cell: Option<u32>,
    pub worldspace: Option<u32>,
    /// `DATA`: position, then rotation in radians.
    pub position: [f32; 3],
    pub rotation: [f32; 3],
    /// `XSCL`, 1.0 when absent.
    pub scale: f32,
    pub record_flags: u32,
    /// `XESP`: parent FormID and flags.
    pub enable_parent: Option<(u32, u8)>,
}

impl FinalPluginIndex {
    /// Indexes a plugin handle in the store (the held final plugin, or any loaded plugin).
    pub fn from_handle(handle_id: u64) -> Result<Self, ConversionError> {
        let store = plugin_handle_store_ref().lock().map_err(|_| ConversionError::InvalidData("plugin handle store poisoned".to_string()))?;
        let slot = store.get(&handle_id).ok_or_else(|| ConversionError::Missing(format!("unknown plugin handle: {handle_id}")))?;
        let mut index = Self {
            plugin_name: slot.parsed.plugin_name.clone(),
            masters: slot.parsed.header.masters.clone(),
            ..Self::default()
        };
        index.walk(&slot.parsed.root_items, Context::default())?;
        index.cells.sort_by_key(|cell| cell.form_id);
        index.bases.sort_by_key(|base| base.form_id);
        Ok(index)
    }

    pub fn cell(&self, form_id: u32) -> Option<&IndexedCell> {
        let at = self.cells.binary_search_by_key(&form_id, |cell| cell.form_id).ok()?;
        Some(&self.cells[at])
    }

    pub fn base(&self, form_id: u32) -> Option<&IndexedBase> {
        let at = self.bases.binary_search_by_key(&form_id, |base| base.form_id).ok()?;
        Some(&self.bases[at])
    }

    fn walk(&mut self, items: &[ParsedItem], cx: Context) -> Result<(), ConversionError> {
        for item in items {
            match item {
                ParsedItem::Group(group) => {
                    let label = u32::from_le_bytes(group.label);
                    let child = match group.group_type {
                        GROUP_WORLD_CHILDREN => Context { worldspace: Some(label), cell: None },
                        GROUP_CELL_CHILDREN | GROUP_CELL_PERSISTENT | GROUP_CELL_TEMPORARY | GROUP_CELL_VISIBLE_DISTANT => {
                            Context { cell: Some(label), ..cx }
                        }
                        _ => cx,
                    };
                    self.walk(&group.children, child)?;
                }
                ParsedItem::Record(record) => self.add(record, cx)?,
            }
        }
        Ok(())
    }

    fn add(&mut self, record: &ParsedRecord, cx: Context) -> Result<(), ConversionError> {
        let signature: [u8; 4] = record.signature.as_bytes().try_into().unwrap_or(*b"????");
        let subrecords = subrecords(record)?;
        let find = |sig: &[u8; 4]| subrecords.iter().find(|s| s.signature.as_bytes() == sig).map(|s| &s.data);
        if &signature == b"CELL" {
            let interior = find(b"DATA").and_then(|d| d.get(..2)).is_some_and(|d| u16::from_le_bytes([d[0], d[1]]) & CELL_INTERIOR != 0);
            self.cells.push(IndexedCell {
                form_id: record.form_id,
                editor_id: find(b"EDID").map(zstring),
                worldspace: cx.worldspace,
                grid: find(b"XCLC").and_then(|d| Some((i32_at(d, 0)?, i32_at(d, 4)?))),
                interior,
                record_flags: record.flags,
            });
        } else if PLACED_SIGNATURES.contains(&&signature) {
            let data = find(b"DATA");
            let f = |at: usize| data.and_then(|d| f32_at(d, at)).unwrap_or(0.0);
            self.refs.push(IndexedRef {
                form_id: record.form_id,
                signature,
                base: find(b"NAME").and_then(|d| u32_at(d, 0)).unwrap_or(0),
                cell: cx.cell,
                worldspace: cx.worldspace,
                position: [f(0), f(4), f(8)],
                rotation: [f(12), f(16), f(20)],
                scale: find(b"XSCL").and_then(|d| f32_at(d, 0)).unwrap_or(1.0),
                record_flags: record.flags,
                enable_parent: find(b"XESP").and_then(|d| Some((u32_at(d, 0)?, *d.get(4)?))),
            });
        } else if let Some(model) = find(b"MODL") {
            self.bases.push(IndexedBase {
                form_id: record.form_id,
                signature,
                editor_id: find(b"EDID").map(zstring),
                record_flags: record.flags,
                model: zstring(model),
            });
        }
        Ok(())
    }
}

/// The final plugin's top-level `groups` (in plugin order), compressed records decompressed: what LOD enumerates instead of re-opening the ESM.
/// Shares the payloads with the handle.
pub fn lod_records(handle_id: u64, groups: &[[u8; 4]]) -> Result<ParsedPlugin, ConversionError> {
    let store = plugin_handle_store_ref().lock().map_err(|_| ConversionError::InvalidData("plugin handle store poisoned".to_string()))?;
    let slot = store.get(&handle_id).ok_or_else(|| ConversionError::Missing(format!("unknown plugin handle: {handle_id}")))?;
    let parsed = &slot.parsed;
    let mut plugin = ParsedPlugin {
        plugin_name: parsed.plugin_name.clone(),
        file_path: parsed.file_path.clone(),
        header_size: parsed.header_size,
        header: parsed.header.clone(),
        root_items: parsed
            .root_items
            .iter()
            .filter(|item| matches!(item, ParsedItem::Group(group) if group.group_type == 0 && groups.contains(&group.label)))
            .cloned()
            .collect(),
        game: parsed.game.clone(),
    };
    drop(store);
    decompress(&mut plugin.root_items);
    Ok(plugin)
}

/// As an eager parse leaves them: decoded subrecords; a payload that fails to inflate stays empty.
fn decompress(items: &mut [ParsedItem]) {
    for item in items {
        match item {
            ParsedItem::Group(group) => decompress(&mut group.children),
            ParsedItem::Record(record) => {
                if let Some(payload) = &record.raw_payload
                    && record.subrecords.is_empty()
                    && record.flags & COMPRESSED_RECORD_FLAG != 0
                    && let Ok(decoded) = decode_compressed_subrecords_from_payload(payload)
                {
                    record.subrecords = decoded.subrecords;
                }
            }
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Context {
    worldspace: Option<u32>,
    cell: Option<u32>,
}

/// A record's subrecords; a compressed record loaded lazily keeps only its payload.
fn subrecords(record: &ParsedRecord) -> Result<std::borrow::Cow<'_, [ParsedSubrecord]>, ConversionError> {
    match &record.raw_payload {
        Some(payload) if record.subrecords.is_empty() && record.flags & COMPRESSED_RECORD_FLAG != 0 => {
            decode_compressed_subrecords_from_payload(payload)
                .map(|decoded| decoded.subrecords.into())
                .map_err(|error| ConversionError::context(format!("inflate {:08X}: {error}", record.form_id), error))
        }
        _ => Ok(record.subrecords.as_slice().into()),
    }
}

fn zstring(data: &Bytes) -> String {
    let end = data.iter().position(|b| *b == 0).unwrap_or(data.len());
    String::from_utf8_lossy(&data[..end]).into_owned()
}

fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(data.get(at..at + 4)?.try_into().ok()?))
}

fn i32_at(data: &[u8], at: usize) -> Option<i32> {
    u32_at(data, at).map(|v| v as i32)
}

fn f32_at(data: &[u8], at: usize) -> Option<f32> {
    u32_at(data, at).map(f32::from_bits)
}

#[cfg(test)]
mod tests {
    use super::*;
    use esp_authoring_core::plugin_runtime::{
        ParsedGroup, compress_subrecords_payload, plugin_handle_close_native, plugin_handle_new_native,
    };
    use smol_str::SmolStr;

    fn sub(sig: &str, data: Vec<u8>) -> ParsedSubrecord {
        ParsedSubrecord { signature: SmolStr::from(sig), data: Bytes::from(data), semantic_type: None }
    }

    fn rec(sig: &str, form_id: u32, subrecords: Vec<ParsedSubrecord>) -> ParsedItem {
        ParsedItem::Record(ParsedRecord {
            signature: SmolStr::from(sig),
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

    fn grp(group_type: i32, label: u32, children: Vec<ParsedItem>) -> ParsedItem {
        ParsedItem::Group(ParsedGroup { label: label.to_le_bytes(), group_type, tail: Bytes::new(), children })
    }

    fn floats(values: &[f32]) -> Vec<u8> {
        values.iter().flat_map(|v| v.to_le_bytes()).collect()
    }

    #[test]
    fn indexes_cells_refs_and_models_with_their_world_and_cell() {
        let stat = vec![sub("EDID", b"Rock\0".to_vec()), sub("MODL", b"Rocks\\Rock01.nif\0".to_vec())];
        let mut compressed = match rec("STAT", 0x0100_0802, Vec::new()) {
            ParsedItem::Record(r) => r,
            _ => unreachable!(),
        };
        compressed.flags = COMPRESSED_RECORD_FLAG;
        compressed.raw_payload = Some(Bytes::from(compress_subrecords_payload(&[sub("MODL", b"Tree.nif\0".to_vec())]).unwrap()));
        let mut xclc = (-3i32).to_le_bytes().to_vec();
        xclc.extend(7i32.to_le_bytes());
        xclc.extend([0u8; 4]);
        let mut xesp = 0x0100_0900u32.to_le_bytes().to_vec();
        xesp.extend([1u8, 0, 0, 0]);
        let refr = vec![
            sub("NAME", 0x0100_0801u32.to_le_bytes().to_vec()),
            sub("XSCL", floats(&[2.0])),
            sub("XESP", xesp),
            sub("DATA", floats(&[1.0, 2.0, 3.0, 0.5, 0.0, 1.5])),
        ];
        let items = vec![
            grp(0, u32::from_le_bytes(*b"STAT"), vec![rec("STAT", 0x0100_0801, stat), ParsedItem::Record(compressed)]),
            grp(0, u32::from_le_bytes(*b"CELL"), vec![grp(2, 0, vec![grp(3, 0, vec![
                rec("CELL", 0x0100_0A00, vec![sub("DATA", vec![1, 0])]),
                grp(6, 0x0100_0A00, vec![grp(9, 0x0100_0A00, vec![rec("ACHR", 0x0100_0A01, vec![sub("NAME", 7u32.to_le_bytes().to_vec())])])]),
            ])])]),
            grp(0, u32::from_le_bytes(*b"WRLD"), vec![
                rec("WRLD", 0x0100_0100, vec![]),
                grp(1, 0x0100_0100, vec![grp(4, 0, vec![grp(5, 0, vec![
                    rec("CELL", 0x0100_0200, vec![sub("DATA", vec![2, 0]), sub("XCLC", xclc)]),
                    grp(6, 0x0100_0200, vec![grp(9, 0x0100_0200, vec![rec("REFR", 0x0100_0201, refr)])]),
                ])])]),
            ]),
        ];
        let handle = plugin_handle_new_native("Final.esm", Some("fo4")).unwrap();
        {
            let mut store = plugin_handle_store_ref().lock().unwrap();
            let slot = store.get_mut(&handle).unwrap();
            slot.parsed.header.masters = vec!["Fallout4.esm".into()];
            slot.parsed.root_items = items;
        }
        let index = FinalPluginIndex::from_handle(handle).unwrap();
        let lod = lod_records(handle, &[*b"WRLD", *b"STAT"]).unwrap();
        plugin_handle_close_native(handle);

        let labels: Vec<[u8; 4]> =
            lod.root_items.iter().map(|item| if let ParsedItem::Group(g) = item { g.label } else { *b"????" }).collect();
        assert_eq!(labels, [*b"STAT", *b"WRLD"], "only the asked groups, in plugin order");
        let ParsedItem::Group(stat) = &lod.root_items[0] else { unreachable!() };
        let ParsedItem::Record(tree) = &stat.children[1] else { unreachable!() };
        assert_eq!(tree.subrecords.iter().map(|s| s.signature.as_str()).collect::<Vec<_>>(), ["MODL"], "decompressed");

        assert_eq!(index.masters, ["Fallout4.esm"]);
        assert_eq!(index.bases.iter().map(|b| (b.form_id, b.model.as_str())).collect::<Vec<_>>(), [
            (0x0100_0801, "Rocks\\Rock01.nif"),
            (0x0100_0802, "Tree.nif")
        ]);
        assert_eq!(index.base(0x0100_0801).unwrap().editor_id.as_deref(), Some("Rock"));
        let exterior = index.cell(0x0100_0200).unwrap();
        assert_eq!((exterior.worldspace, exterior.grid, exterior.interior), (Some(0x0100_0100), Some((-3, 7)), false));
        let interior = index.cell(0x0100_0A00).unwrap();
        assert_eq!((interior.worldspace, interior.grid, interior.interior), (None, None, true));
        assert_eq!(index.refs.len(), 2);
        let (achr, refr) = (&index.refs[0], &index.refs[1]);
        assert_eq!((achr.cell, achr.worldspace, achr.base, achr.scale), (Some(0x0100_0A00), None, 7, 1.0));
        assert_eq!(refr.signature, *b"REFR");
        assert_eq!((refr.cell, refr.worldspace, refr.base), (Some(0x0100_0200), Some(0x0100_0100), 0x0100_0801));
        assert_eq!((refr.position, refr.rotation, refr.scale), ([1.0, 2.0, 3.0], [0.5, 0.0, 1.5], 2.0));
        assert_eq!(refr.enable_parent, Some((0x0100_0900, 1)));
    }
}
