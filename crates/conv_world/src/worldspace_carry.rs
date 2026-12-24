//! The FO76 → FO4 worldspace carry onto the built plugin (post-build): each projected worldspace's WRLD
//! header fields and its exterior cells' `MHDT` max-height grids come from the source worldspace of the
//! same EditorID.
//!
//! Both regen paths build a bare WRLD skeleton (EDID/NAMA/DATA/NAM0/NAM9); the FO4 renderer and map
//! need the header fields that set the worldspace frame, its map image and its climate/water/location
//! links. Non-ref fields whose FO76 and FO4 layouts match carry verbatim, FormID links are remapped to
//! the target's own records, the map image moves from `NAM5` to `ICON`, and `RNAM` large-ref rows survive
//! only for refs that converted as REFRs.

use conv_core::engine::{Report, RuleSet};
use conv_core::plugin::{Plugin, Rec, Sig, Sub};
use conv_core::strings::{Kind, StringTables};
use conv_core::world::World;
use rustc_hash::{FxHashMap, FxHashSet};
use std::collections::BTreeMap;

pub const NAME: &str = "worldspace_carry";

const WRLD: Sig = *b"WRLD";
const CELL: Sig = *b"CELL";
const OBJECT_ID: u32 = 0x00FF_FFFF;
const WORLD_CHILDREN: i32 = 1;

/// Non-ref header fields whose FO76 and FO4 layouts are identical.
const NONREF_CARRY: [Sig; 6] = [*b"DNAM", *b"MNAM", *b"NAM4", *b"ONAM", *b"NAM0", *b"NAM9"];
/// FO76 runtime tables keyed to the source layout: OFST/CLSZ are rebuilt at Finalize, RNAM is re-carried.
const RUNTIME_TABLES: [Sig; 3] = [*b"RNAM", *b"OFST", *b"CLSZ"];
/// FormID links: (field, record signature it must name in the target).
const FORMID_CARRY: [(Sig, Sig); 4] = [(*b"XLCN", *b"LCTN"), (*b"CNAM", *b"CLMT"), (*b"NAM2", *b"WATR"), (*b"NAM3", *b"WATR")];
const FO4_WRLD_ORDER: [&[u8; 4]; 31] = [
    b"EDID", b"RNAM", b"MHDT", b"FULL", b"WCTR", b"LTMP", b"XEZN", b"XLCN", b"WNAM", b"PNAM", b"CNAM", b"NAM2", b"NAM3",
    b"NAM4", b"DNAM", b"ICON", b"MODL", b"MODB", b"MODT", b"MODS", b"MNAM", b"ONAM", b"NAMA", b"DATA", b"NAM0", b"NAM9",
    b"ZNAM", b"NNAM", b"XWEM", b"TNAM", b"UNAM",
];
const APPALACHIA_PIPBOY_MAP: &[u8] = b"Interface\\Pip-Boy\\papermap_city_d.dds\0";
const FO4_DEFAULT_OUTSIDE_WATER_ENV_MAP: &[u8] = b"data\\Textures\\Shared\\Cubemaps\\mipblur_DefaultOutside1.dds\0";
const FO4_MASTER: &str = "Fallout4.esm";
const FO4_EXT_LAKE_WATER: u32 = 0x0C_8633;
const CELL_MHDT_LEN: usize = 1028;

pub struct Rules {
    /// Worldspace EditorIDs, in carry order; source and target share the name.
    pub worldspaces: Vec<String>,
    /// The source plugin's string tables, for its localized WRLD `FULL`.
    pub source_strings: Option<StringTables>,
    /// The target's REFR FormIDs when the world holds only the records the carry reads (no REFRs).
    pub target_refrs: Option<FxHashSet<u32>>,
}

/// What the world must hold when `target_refrs` is given: the carry reads and writes only these.
pub const TARGET_SIGS: [Sig; 5] = [WRLD, CELL, *b"LCTN", *b"CLMT", *b"WATR"];

impl RuleSet for Rules {
    fn run(&self, world: &mut World<'_>) -> Report {
        let mut report = Report::default();
        let Some(source) = world.source.clone() else {
            report.warn(NAME, "no source plugin".into());
            return report;
        };
        let mut sigs = SigSets { sets: FxHashMap::default(), refrs: self.target_refrs.as_ref() };
        let mut changed = 0;
        for worldspace in &self.worldspaces {
            let header = self.carry_header(world, &source, worldspace, &mut sigs, &mut report);
            let heights = carry_cell_max_heights(world, &source, worldspace, &mut report);
            changed += usize::from(header.changed) + heights.changed;
            report.diagnostic(
                NAME,
                format!(
                    "worldspace={worldspace} copied={} rnam_kept={} rnam_dropped={} cells_set={} cells_retagged={} source_cells_indexed={} target_cells_seen={} unmatched={} malformed_source={}",
                    header.copied,
                    header.rnam_kept,
                    header.rnam_dropped,
                    heights.changed,
                    heights.retagged,
                    heights.source_indexed,
                    heights.target_seen,
                    heights.unmatched,
                    heights.malformed_source
                ),
            );
        }
        report.changed(NAME, changed);
        report
    }
}

#[derive(Default)]
struct HeaderCarry {
    copied: u32,
    rnam_kept: u32,
    rnam_dropped: u32,
    changed: bool,
}

#[derive(Default)]
struct HeightCarry {
    source_indexed: usize,
    malformed_source: usize,
    target_seen: usize,
    changed: usize,
    retagged: usize,
    unmatched: usize,
}

/// Target FormIDs per signature, built on first use.
struct SigSets<'a> {
    sets: FxHashMap<Sig, FxHashSet<u32>>,
    refrs: Option<&'a FxHashSet<u32>>,
}

impl SigSets<'_> {
    fn holds(&mut self, world: &World<'_>, sig: Sig, raw: u32) -> bool {
        if let (b"REFR", Some(refrs)) = (&sig, self.refrs) {
            return refrs.contains(&raw);
        }
        self.sets.entry(sig).or_insert_with(|| world.target_form_ids(&sig).into_iter().collect()).contains(&raw)
    }
}

fn editor_id(rec: &Rec) -> String {
    let data = rec.first(b"EDID").unwrap_or_default();
    String::from_utf8_lossy(&data[..data.iter().position(|b| *b == 0).unwrap_or(data.len())]).into_owned()
}

fn find_wrld(plugin: &Plugin, editor_id_wanted: &str) -> Option<Rec> {
    plugin
        .form_ids(&WRLD)
        .iter()
        .filter(|raw| plugin.group_path(**raw).len() == 1)
        .filter_map(|raw| plugin.read(*raw))
        .find(|rec| editor_id(rec).eq_ignore_ascii_case(editor_id_wanted))
}

fn is_world_child(path: &[conv_core::world::GroupKey], world_form_id: u32) -> bool {
    path.get(1).is_some_and(|g| g.kind == WORLD_CHILDREN && u32::from_le_bytes(g.label) == world_form_id)
}

fn cell_grid(rec: &Rec) -> Option<(i32, i32)> {
    let xclc = rec.first(b"XCLC").filter(|d| d.len() >= 8)?;
    Some((i32::from_le_bytes(xclc[..4].try_into().unwrap()), i32::from_le_bytes(xclc[4..8].try_into().unwrap())))
}

fn u32_at(data: &[u8]) -> Option<u32> {
    Some(u32::from_le_bytes(data.get(..4)?.try_into().ok()?))
}

/// The MHDT grid is an 8-byte dims header (min/max cell X/Y, i16) plus 4 bytes per cell.
fn mhdt_grid_is_well_formed(data: &[u8]) -> bool {
    if data.len() < 8 {
        return false;
    }
    let i = |at: usize| i16::from_le_bytes([data[at], data[at + 1]]) as i32;
    let (width, height) = (i(4) - i(0) + 1, i(6) - i(2) + 1);
    width > 0 && height > 0 && data.len() == 8 + (width as usize) * (height as usize) * 4
}

fn normalize_map_image_path(data: &[u8]) -> Vec<u8> {
    let mut bytes = data;
    for prefix in [&b"data"[..], b"textures"] {
        let n = prefix.len();
        if bytes.len() > n && bytes[..n].eq_ignore_ascii_case(prefix) && matches!(bytes[n], b'\\' | b'/') {
            bytes = &bytes[n + 1..];
        }
    }
    let normalized = String::from_utf8_lossy(bytes.strip_suffix(&[0]).unwrap_or(bytes)).replace('\\', "/").to_ascii_lowercase();
    if matches!(normalized.as_str(), "regionmap/76map.dds" | "interface/pip-boy/appalachia.dds") {
        return APPALACHIA_PIPBOY_MAP.to_vec();
    }
    bytes.to_vec()
}

/// The text of a localized string id: the default language unless empty, else the first language holding it.
fn localized_text(strings: &StringTables, id: u32) -> Option<String> {
    if id == 0 {
        return None;
    }
    let default = strings.get(strings.default_language(), id).filter(|t| !t.is_empty());
    default
        .or_else(|| strings.language_order().iter().find_map(|lang| strings.get(lang, id).filter(|t| !t.is_empty())))
        .map(str::to_string)
}

impl Rules {
    fn source_full_text(&self, source: &Plugin, wrld: &Rec) -> Option<String> {
        let full = wrld.first(b"FULL")?;
        if source.is_localized() {
            localized_text(self.source_strings.as_ref()?, u32_at(full)?)
        } else {
            let text = &full[..full.iter().position(|b| *b == 0).unwrap_or(full.len())];
            (!text.is_empty()).then(|| String::from_utf8_lossy(text).into_owned())
        }
    }

    /// The target `FULL`: a new string id (one past the highest) in every language of a localized
    /// target, else an inline zstring.
    fn target_full(world: &mut World<'_>, text: String) -> Option<Vec<u8>> {
        if !world.target.is_localized() {
            let mut bytes = text.into_bytes();
            bytes.push(0);
            return Some(bytes);
        }
        let strings = world.strings_mut()?;
        let id = strings.next_after_max();
        let mut languages = strings.language_order();
        if languages.is_empty() {
            let default = strings.default_language();
            languages.push(if default.is_empty() { "en".into() } else { default.to_string() });
        }
        for language in languages {
            strings.set(&language, id, text.clone());
        }
        if strings.kind(id).is_none() {
            strings.set_kind(id, Kind::Strings);
        }
        Some(id.to_le_bytes().to_vec())
    }

    fn carry_header(&self, world: &mut World<'_>, source: &Plugin, worldspace: &str, sigs: &mut SigSets<'_>, report: &mut Report) -> HeaderCarry {
        let mut carry = HeaderCarry::default();
        let target_wrld = find_wrld(&world.target, worldspace).map(|r| r.form_id).and_then(|id| world.target_record(id));
        let Some(source_wrld) = find_wrld(source, worldspace) else {
            report.warn(NAME, format!("[{worldspace}] source worldspace not found: {worldspace}"));
            return carry;
        };
        let full = match (self.source_full_text(source, &source_wrld), &target_wrld) {
            (Some(text), Some(_)) => Self::target_full(world, text),
            _ => None,
        };
        let Some(mut target_wrld) = target_wrld else {
            report.warn(NAME, format!("[{worldspace}] target worldspace not found: {worldspace}"));
            return carry;
        };

        let first = |sig: &Sig| source_wrld.first(sig).map(<[u8]>::to_vec);
        let carried_sigs: Vec<Sig> = NONREF_CARRY
            .iter()
            .copied()
            .chain([*b"ICON", *b"MHDT", *b"FULL", *b"XWEM"])
            .chain(FORMID_CARRY.iter().map(|(sig, _)| *sig))
            .chain(RUNTIME_TABLES)
            .collect();
        let mut merged: Vec<Sub> = target_wrld.subs.iter().filter(|s| !carried_sigs.contains(&s.sig)).cloned().collect();
        let mut push = |merged: &mut Vec<Sub>, sig: Sig, data: Vec<u8>| {
            merged.push(Sub { sig, data });
            carry.copied += 1;
        };
        for sig in NONREF_CARRY {
            if let Some(data) = first(&sig) {
                push(&mut merged, sig, data);
            }
        }
        if let Some(data) = source_wrld.first(b"NAM5") {
            push(&mut merged, *b"ICON", normalize_map_image_path(data));
        }
        if let Some(data) = first(b"MHDT") {
            if mhdt_grid_is_well_formed(&data) {
                push(&mut merged, *b"MHDT", data);
            } else {
                report.warn(NAME, format!("[{worldspace}] dropped WRLD MHDT: {} bytes inconsistent with its dimension header", data.len()));
            }
        }
        let own = world.target.own_index();
        let fo4_master = world.target.masters.iter().position(|m| m.eq_ignore_ascii_case(FO4_MASTER)).map(|i| i as u32);
        for (sig, want) in FORMID_CARRY {
            let Some(data) = first(&sig) else { continue };
            let Some(raw) = u32_at(&data).filter(|raw| *raw != 0) else {
                report.warn(NAME, format!("[{worldspace}] dropped WRLD {}: no target {} for source ref", sig_str(&sig), sig_str(&want)));
                continue;
            };
            // A source-local ref (FO76 master 0) names the target's own record; a qualified one keeps its bytes.
            let target_raw = if raw >> 24 == 0 { (own << 24) | (raw & OBJECT_ID) } else { raw };
            let mut out = data.clone();
            if sigs.holds(world, want, target_raw) {
                out[..4].copy_from_slice(&target_raw.to_le_bytes());
                push(&mut merged, sig, out);
            } else if let (true, Some(master)) = (matches!(&sig, b"NAM2" | b"NAM3"), fo4_master.filter(|m| *m <= 0xFF)) {
                out[..4].copy_from_slice(&((master << 24) | FO4_EXT_LAKE_WATER).to_le_bytes());
                push(&mut merged, sig, out);
                report.warn(NAME, format!("[{worldspace}] fell back WRLD {} to 0C8633:Fallout4.esm ExtLakeWater for unmapped source ref", sig_str(&sig)));
            } else {
                report.warn(NAME, format!("[{worldspace}] dropped WRLD {}: no target {} for source ref", sig_str(&sig), sig_str(&want)));
            }
        }
        if let Some(full) = full {
            push(&mut merged, *b"FULL", full);
        }
        push(&mut merged, *b"XWEM", FO4_DEFAULT_OUTSIDE_WATER_ENV_MAP.to_vec());
        let mut malformed = 0;
        for grid in source_wrld.subs.iter().filter(|s| s.sig == *b"RNAM") {
            match self.remap_large_ref_grid(world, &grid.data, own, sigs) {
                Some((data, kept, dropped)) => {
                    carry.rnam_kept += kept;
                    carry.rnam_dropped += dropped;
                    if kept > 0 {
                        merged.push(Sub { sig: *b"RNAM", data });
                    }
                }
                None => malformed += 1,
            }
        }
        if carry.rnam_kept > 0 {
            carry.copied += 1;
        }
        if malformed > 0 {
            report.warn(NAME, format!("[{worldspace}] dropped {malformed} WRLD RNAM grids inconsistent with the header+rows layout"));
        }
        merged.sort_by_key(|s| FO4_WRLD_ORDER.iter().position(|o| **o == s.sig).unwrap_or(usize::MAX));
        carry.changed = merged != target_wrld.subs;
        target_wrld.subs = merged;
        world.commit(vec![target_wrld]);
        carry
    }

    /// RNAM: i16 gridY, i16 gridX, u32 count, then count rows of (u32 ref, i16 cellY, i16 cellX). A row
    /// survives when its source-local ref converted as a target REFR. `None` for a malformed grid.
    fn remap_large_ref_grid(&self, world: &World<'_>, blob: &[u8], own: u32, sigs: &mut SigSets<'_>) -> Option<(Vec<u8>, u32, u32)> {
        let count = u32_at(blob.get(4..)?)? as usize;
        if blob.len() != 8 + count * 8 {
            return None;
        }
        let (mut kept, mut dropped) = (0u32, 0u32);
        let mut out = blob[..8].to_vec();
        for row in blob[8..].chunks_exact(8) {
            let raw = u32_at(row).unwrap();
            let target_raw = (own << 24) | (raw & OBJECT_ID);
            if raw == 0 || raw >> 24 != 0 || !sigs.holds(world, *b"REFR", target_raw) {
                dropped += 1;
                continue;
            }
            kept += 1;
            out.extend_from_slice(&target_raw.to_le_bytes());
            out.extend_from_slice(&row[4..]);
        }
        out[4..8].copy_from_slice(&kept.to_le_bytes());
        Some((out, kept, dropped))
    }
}

fn sig_str(sig: &Sig) -> String {
    String::from_utf8_lossy(sig).into_owned()
}

fn carry_cell_max_heights(world: &mut World<'_>, source: &Plugin, worldspace: &str, report: &mut Report) -> HeightCarry {
    let mut carry = HeightCarry::default();
    let Some(source_wrld) = find_wrld(source, worldspace) else { return carry };
    let source_cells: Vec<u32> = source.form_ids(&CELL).iter().copied().filter(|raw| is_world_child(source.group_path(*raw), source_wrld.form_id)).collect();
    if source_cells.is_empty() {
        report.warn(NAME, format!("[{worldspace}] source world children group not found: {worldspace}"));
        return carry;
    }
    // The worldspace's persistent cell sits directly in the world children group.
    let persistent = source_cells.iter().copied().find(|raw| source.group_path(*raw).len() == 2);
    let mut by_grid: BTreeMap<(i32, i32), Vec<u8>> = BTreeMap::new();
    for rec in source_cells.iter().filter(|raw| Some(**raw) != persistent).filter_map(|raw| source.read(*raw)) {
        let (Some(grid), Some(mhdt)) = (cell_grid(&rec), rec.first(b"MHDT")) else { continue };
        if mhdt.len() != CELL_MHDT_LEN {
            carry.malformed_source += 1;
            continue;
        }
        carry.source_indexed += 1;
        by_grid.entry(grid).or_insert_with(|| mhdt.to_vec());
    }
    if by_grid.is_empty() {
        return carry;
    }
    let Some(target_wrld) = find_wrld(&world.target, worldspace) else {
        report.warn(NAME, format!("[{worldspace}] worldspace not found: {worldspace}"));
        return carry;
    };
    let mut changed = Vec::new();
    for raw in world.target_form_ids(&CELL) {
        if !is_world_child(world.group_path(raw), target_wrld.form_id) {
            continue;
        }
        let Some(mut rec) = world.target_record(raw) else { continue };
        let Some(grid) = cell_grid(&rec) else { continue };
        carry.target_seen += 1;
        let Some(mhdt) = by_grid.get(&grid) else {
            carry.unmatched += 1;
            continue;
        };
        let old = rec.first(b"MHDT").map(<[u8]>::to_vec);
        rec.remove_all(b"MHDT");
        // FO4 CELL order: ... XCLC, XCLL, TVDT, MHDT ...: after the last of those (or DATA), else after EDID.
        let at = rec
            .subs
            .iter()
            .rposition(|s| matches!(&s.sig, b"TVDT" | b"XCLL" | b"XCLC" | b"DATA"))
            .or_else(|| rec.subs.iter().position(|s| s.sig == *b"EDID"))
            .map_or(0, |i| i + 1);
        rec.subs.insert(at, Sub { sig: *b"MHDT", data: mhdt.clone() });
        match old {
            Some(old) if old == *mhdt => {}
            Some(_) => {
                carry.changed += 1;
                carry.retagged += 1;
            }
            None => carry.changed += 1,
        }
        changed.push(rec);
    }
    world.commit(changed);
    carry
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(sig: &[u8; 4], form_id: u32, subs: Vec<Sub>) -> Rec {
        Rec { sig: *sig, form_id, flags: 0, version_control: 0, form_version: 131, version2: 0, subs }
    }

    fn sub(sig: &[u8; 4], data: Vec<u8>) -> Sub {
        Sub { sig: *sig, data }
    }

    fn edid(name: &str) -> Sub {
        sub(b"EDID", format!("{name}\0").into_bytes())
    }

    fn rnam(rows: &[u32]) -> Vec<u8> {
        let mut data = [0i16.to_le_bytes(), 0i16.to_le_bytes()].concat();
        data.extend_from_slice(&(rows.len() as u32).to_le_bytes());
        for row in rows {
            data.extend_from_slice(&row.to_le_bytes());
            data.extend_from_slice(&[1, 0, 2, 0]);
        }
        data
    }

    fn sigs(rec: &Rec) -> Vec<String> {
        rec.subs.iter().map(|s| sig_str(&s.sig)).collect()
    }

    #[test]
    fn header_fields_carry_and_remap_in_fo4_order() {
        let source = Plugin::from_records(
            "SeventySix.esm",
            &[],
            &[rec(
                b"WRLD",
                0x0000_0F99,
                vec![
                    edid("APPALACHIA"),
                    sub(b"XLCN", 0x0001_558Cu32.to_le_bytes().to_vec()),
                    sub(b"NAM2", 0x0000_0099u32.to_le_bytes().to_vec()),
                    sub(b"MNAM", vec![7; 16]),
                    sub(b"NAM5", b"data\\Textures\\RegionMap\\76Map.dds\0".to_vec()),
                    sub(b"RNAM", rnam(&[0x0000_1111, 0x0000_2222])),
                ],
            )],
        )
        .unwrap();
        let target = Plugin::from_records(
            "Out.esm",
            &["Fallout4.esm"],
            &[
                rec(b"WRLD", 0x0100_0F99, vec![edid("APPALACHIA"), sub(b"OFST", vec![1]), sub(b"NAMA", vec![0; 4]), sub(b"DATA", vec![0])]),
                rec(b"LCTN", 0x0101_558C, vec![]),
                rec(b"REFR", 0x0100_1111, vec![]),
                rec(b"STAT", 0x0100_2222, vec![]),
            ],
        )
        .unwrap();
        let mut world = World::new(target, Vec::new(), Some(std::sync::Arc::new(source)));
        let report = Rules { worldspaces: vec!["Appalachia".into()], source_strings: None, target_refrs: None }.run(&mut world);
        let wrld = world.into_output().changed.into_iter().find(|r| r.sig == WRLD).unwrap();
        assert_eq!(sigs(&wrld), ["EDID", "RNAM", "XLCN", "NAM2", "ICON", "MNAM", "NAMA", "DATA", "XWEM"]);
        assert_eq!(wrld.first(b"XLCN"), Some(&0x0101_558Cu32.to_le_bytes()[..]));
        assert_eq!(wrld.first(b"NAM2"), Some(&0x000C_8633u32.to_le_bytes()[..]), "unmapped water falls back to ExtLakeWater");
        assert_eq!(wrld.first(b"ICON"), Some(APPALACHIA_PIPBOY_MAP));
        assert_eq!(wrld.first(b"RNAM").unwrap(), &rnam(&[0x0100_1111])[..]);
        assert_eq!(report.total_changed(), 1);
    }

    #[test]
    fn cell_max_heights_carry_by_grid_after_xclc() {
        let mhdt = |fill: u8| sub(b"MHDT", vec![fill; CELL_MHDT_LEN]);
        let xclc = |x: i32, y: i32| sub(b"XCLC", [x.to_le_bytes(), y.to_le_bytes(), [0; 4]].concat());
        let world_records = |wrld: u32, cells: Vec<Rec>| {
            let mut records = vec![rec(b"WRLD", wrld, vec![edid("W")])];
            records.extend(cells);
            records
        };
        // Plugin::from_records puts every CELL in its top group; build the world children paths by hand.
        let source_bytes = regen_taps_world(world_records(0x0F99, vec![
            rec(b"CELL", 0x0010, vec![edid("Persistent"), mhdt(9), xclc(0, 0)]),
            rec(b"CELL", 0x0011, vec![sub(b"DATA", vec![2]), xclc(0, 0), mhdt(1)]),
            rec(b"CELL", 0x0012, vec![sub(b"DATA", vec![2]), xclc(1, 0), sub(b"MHDT", vec![1; 4])]),
        ]), &[]);
        let target_bytes = regen_taps_world(world_records(0x0100_0F99, vec![
            rec(b"CELL", 0x0100_0011, vec![sub(b"DATA", vec![2]), xclc(0, 0), sub(b"XCLW", vec![0; 4])]),
            rec(b"CELL", 0x0100_0013, vec![sub(b"DATA", vec![2]), xclc(5, 5)]),
        ]), &["Fallout4.esm"]);
        let source = Plugin::from_bytes("SeventySix.esm", source_bytes).unwrap();
        let mut world = World::new(Plugin::from_bytes("Out.esm", target_bytes).unwrap(), Vec::new(), Some(std::sync::Arc::new(source)));
        let mut report = Report::default();
        let source = world.source.clone().unwrap();
        let carry = carry_cell_max_heights(&mut world, &source, "w", &mut report);
        assert_eq!((carry.source_indexed, carry.malformed_source, carry.target_seen, carry.changed, carry.unmatched), (1, 1, 2, 1, 1));
        let cell = world.into_output().changed.into_iter().next().unwrap();
        assert_eq!(sigs(&cell), ["DATA", "XCLC", "MHDT", "XCLW"]);
        assert_eq!(cell.first(b"MHDT"), Some(&[1; CELL_MHDT_LEN][..]));
    }

    /// A plugin with one WRLD top group: the WRLD, then its world children group holding the first CELL
    /// directly (persistent) and the rest in a block group.
    fn regen_taps_world(records: Vec<Rec>, masters: &[&str]) -> Vec<u8> {
        fn record_bytes(rec: &Rec) -> Vec<u8> {
            let payload: Vec<u8> = rec
                .subs
                .iter()
                .flat_map(|s| [&s.sig[..], &(s.data.len() as u16).to_le_bytes(), &s.data].concat())
                .collect();
            let mut out = rec.sig.to_vec();
            out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
            out.extend_from_slice(&rec.flags.to_le_bytes());
            out.extend_from_slice(&rec.form_id.to_le_bytes());
            out.extend_from_slice(&[0; 4]);
            out.extend_from_slice(&rec.form_version.to_le_bytes());
            out.extend_from_slice(&rec.version2.to_le_bytes());
            out.extend(payload);
            out
        }
        fn group(label: [u8; 4], kind: i32, body: Vec<u8>) -> Vec<u8> {
            let mut out = b"GRUP".to_vec();
            out.extend_from_slice(&(body.len() as u32 + 24).to_le_bytes());
            out.extend_from_slice(&label);
            out.extend_from_slice(&kind.to_le_bytes());
            out.extend_from_slice(&[0; 8]);
            out.extend(body);
            out
        }
        let wrld = &records[0];
        let mut block = Vec::new();
        for cell in &records[2..] {
            block.extend(record_bytes(cell));
        }
        let mut children = record_bytes(&records[1]);
        children.extend(group([0; 4], 4, block));
        let mut top = record_bytes(wrld);
        top.extend(group(wrld.form_id.to_le_bytes(), WORLD_CHILDREN, children));
        let mut header_subs = vec![sub(b"HEDR", [1.0f32.to_le_bytes(), 0u32.to_le_bytes(), 0x800u32.to_le_bytes()].concat())];
        header_subs.extend(masters.iter().map(|m| sub(b"MAST", format!("{m}\0").into_bytes())));
        let mut out = record_bytes(&rec(b"TES4", 0, header_subs));
        out.extend(group(*b"WRLD", 0, top));
        out
    }
}
