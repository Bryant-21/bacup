//! Emits CELL and placed REFR records inside their group topology for the `fo4:starfield` pair.
//! The 4096-unit FO4 cell grid does not align with the 100 m Starfield grid, so exterior refs are re-bucketed.
//! Runs after `translate` and before `audio_rewire`.

use std::collections::{BTreeMap, HashMap, HashSet};

use bytes::Bytes;
use conv_core::plugin::{Plugin, Sig, Sub};
use conv_translate::default::Kind;
use conv_translate::driver::Cand;
use conv_translate::emit::Emitter;
use conv_translate::rec::TRec;
use conv_translate::world::World;
use conv_translate_stage::subset::{Edit, Session, SubsetOptions};
use esp_authoring_core::plugin_runtime::{
    NativePluginSlot, ParsedGroup, ParsedItem, ParsedRecord, ParsedSubrecord, WriteEffect, plugin_handle_store_ref,
};
use smol_str::SmolStr;
use conv_rules_starfield::fo4_starfield::location;
use terrain_native::sf_frame;

use conv_legacy_model::ids::FormKey;
use crate::phase::{LogLevel, Phase, PhaseCtx, PhaseError, PhaseEvent, PhaseReport};
use crate::run::ConversionRun;
use crate::game::Game;

const TOP_GROUP: i32 = 0;
const WORLD_CHILDREN_GROUP: i32 = 1;
const INTERIOR_BLOCK_GROUP: i32 = 2;
const INTERIOR_SUB_BLOCK_GROUP: i32 = 3;
const EXTERIOR_BLOCK_GROUP: i32 = 4;
const EXTERIOR_SUB_BLOCK_GROUP: i32 = 5;
const CELL_CHILDREN_GROUP: i32 = 6;
const CELL_PERSISTENT_GROUP: i32 = 8;
const CELL_TEMPORARY_GROUP: i32 = 9;
const CELL_VISIBLE_DISTANT_GROUP: i32 = 10;

/// Scales world distances only; angles and dimensionless scalars are not scaled.
const FO4_TO_SF_SPATIAL: f32 = 1.0 / 69.99125;

const FO4_CELL_INTERIOR_FLAG: u32 = 0x0001;

/// The `DATA` value every vanilla Starfield exterior cell carries.
pub(super) const SF_EXTERIOR_CELL_DATA_FLAGS: u32 = 0x0002;

/// Cell children other phases write: `LAND` comes from `terrain_btd_write`, `NAVM` from `starfield_navmesh`.
const WRITTEN_BY_LATER_PHASES: [&str; 2] = ["LAND", "NAVM"];

fn is_carried_placed_signature(signature: &str) -> bool {
    location::CARRIED_PLACED.iter().any(|sig| sig == signature.as_bytes())
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct StarfieldCellsReport {
    pub worlds_emitted: u32,
    pub worlds_skipped_already_nested: u32,
    pub exterior_cells_emitted: u32,
    pub exterior_source_cells_collapsed: u32,
    pub persistent_cells_emitted: u32,
    pub interior_cells_emitted: u32,
    pub placed_refs_emitted: u32,
    pub placed_actors_emitted: u32,
    /// Links removed or lock keys zeroed because their target never converted.
    pub placed_links_dropped: u32,
    pub placed_refs_dropped_missing_base: u32,
    /// Counted in `placed_refs_dropped_missing_base`. Starfield has no furniture-entered exoskeleton.
    pub placed_power_armor_frames_dropped: u32,
    pub missing_base_by_signature: BTreeMap<Sig, u32>,
    /// `LAND` and `NAVM` are not counted: other phases write them.
    pub placed_refs_dropped_not_carried: u32,
    pub not_carried_by_signature: BTreeMap<Sig, u32>,
    pub placed_refs_dropped_translate: u32,
    /// Sited at their source cell's origin, not dropped.
    pub placed_refs_without_position: u32,
    pub cells_dropped_translate: u32,
    pub xtel_remapped: u32,
    /// A dangling teleport crashes cell load, so the subrecord is removed.
    pub xtel_dropped_dangling: u32,
    /// Mapped by translate but not written by this phase.
    pub identities_unmapped: u32,
    /// LCTN rows re-laid for Starfield; dropped rows had no written ref.
    pub location_rows_kept: u32,
    pub location_rows_dropped: u32,
}

#[derive(Debug)]
struct SourceSection {
    group_type: i32,
    /// `(form_id, signature)` in tree order.
    children: Vec<(u32, SmolStr)>,
}

#[derive(Debug)]
struct SourceCellPlan {
    form_id: u32,
    grid: Option<(i32, i32)>,
    sections: Vec<SourceSection>,
}

#[derive(Debug)]
struct SourceWorldPlan {
    world_form_id: u32,
    persistent_cells: Vec<SourceCellPlan>,
    lattice_cells: Vec<SourceCellPlan>,
}

#[derive(Debug, Default)]
struct SourcePlans {
    worlds: Vec<SourceWorldPlan>,
    interiors: Vec<SourceCellPlan>,
}

fn find_top_group<'a>(items: &'a [ParsedItem], label: &[u8; 4]) -> Option<&'a ParsedGroup> {
    items.iter().find_map(|item| match item {
        ParsedItem::Group(group) if group.group_type == TOP_GROUP && group.label == *label => {
            Some(group)
        }
        _ => None,
    })
}

fn find_group(items: &[ParsedItem], group_type: i32, label_form_id: u32) -> Option<&ParsedGroup> {
    items.iter().find_map(|item| match item {
        ParsedItem::Group(group)
            if group.group_type == group_type
                && u32::from_le_bytes(group.label) == label_form_id =>
        {
            Some(group)
        }
        _ => None,
    })
}

fn groups_of_type<'a>(
    items: &'a [ParsedItem],
    group_type: i32,
) -> impl Iterator<Item = &'a ParsedGroup> {
    items.iter().filter_map(move |item| match item {
        ParsedItem::Group(group) if group.group_type == group_type => Some(group),
        _ => None,
    })
}

fn find_subrecord<'a>(record: &'a ParsedRecord, signature: &str) -> Option<&'a [u8]> {
    record
        .subrecords
        .iter()
        .find(|subrecord| subrecord.signature.as_str() == signature)
        .map(|subrecord| subrecord.data.as_ref())
}

fn cell_grid(record: &ParsedRecord) -> Option<(i32, i32)> {
    let data = find_subrecord(record, "XCLC")?;
    if data.len() < 8 {
        return None;
    }
    Some((
        i32::from_le_bytes(data[0..4].try_into().ok()?),
        i32::from_le_bytes(data[4..8].try_into().ok()?),
    ))
}

fn cell_sections(items: &[ParsedItem], cell_form_id: u32) -> Vec<SourceSection> {
    let Some(group) = find_group(items, CELL_CHILDREN_GROUP, cell_form_id) else {
        return Vec::new();
    };
    let mut sections = Vec::new();
    let mut loose = Vec::new();
    for child in &group.children {
        match child {
            // A record directly under the cell-children group is malformed; keep it as temporary.
            ParsedItem::Record(record) => {
                loose.push((record.form_id, record.signature.clone()));
            }
            ParsedItem::Group(sub_group) => {
                let mut children = Vec::new();
                collect_section_children(&sub_group.children, &mut children);
                if !children.is_empty() {
                    sections.push(SourceSection {
                        group_type: sub_group.group_type,
                        children,
                    });
                }
            }
        }
    }
    if !loose.is_empty() {
        sections.push(SourceSection {
            group_type: CELL_TEMPORARY_GROUP,
            children: loose,
        });
    }
    sections
}

fn collect_section_children(items: &[ParsedItem], out: &mut Vec<(u32, SmolStr)>) {
    for item in items {
        match item {
            ParsedItem::Record(record) => out.push((record.form_id, record.signature.clone())),
            ParsedItem::Group(group) => collect_section_children(&group.children, out),
        }
    }
}

fn collect_cells(items: &[ParsedItem], out: &mut Vec<SourceCellPlan>) {
    for item in items {
        let ParsedItem::Record(record) = item else {
            continue;
        };
        if record.signature.as_str() != "CELL" {
            continue;
        }
        out.push(SourceCellPlan {
            form_id: record.form_id,
            grid: cell_grid(record),
            sections: cell_sections(items, record.form_id),
        });
    }
}

fn collect_source_plans(root_items: &[ParsedItem]) -> SourcePlans {
    let mut plans = SourcePlans::default();

    if let Some(wrld_top) = find_top_group(root_items, b"WRLD") {
        for item in &wrld_top.children {
            let ParsedItem::Record(record) = item else {
                continue;
            };
            if record.signature.as_str() != "WRLD" {
                continue;
            }
            let Some(children) =
                find_group(&wrld_top.children, WORLD_CHILDREN_GROUP, record.form_id)
            else {
                continue;
            };
            let mut plan = SourceWorldPlan {
                world_form_id: record.form_id,
                persistent_cells: Vec::new(),
                lattice_cells: Vec::new(),
            };
            collect_cells(&children.children, &mut plan.persistent_cells);
            for block in groups_of_type(&children.children, EXTERIOR_BLOCK_GROUP) {
                for sub_block in groups_of_type(&block.children, EXTERIOR_SUB_BLOCK_GROUP) {
                    collect_cells(&sub_block.children, &mut plan.lattice_cells);
                }
                // Hand-built fixtures can skip the sub-block level.
                collect_cells(&block.children, &mut plan.lattice_cells);
            }
            // A world-children CELL with a grid is a lattice cell that lost its block nesting.
            let (lattice, persistent): (Vec<_>, Vec<_>) =
                std::mem::take(&mut plan.persistent_cells)
                    .into_iter()
                    .partition(|cell| cell.grid.is_some());
            plan.persistent_cells = persistent;
            plan.lattice_cells.extend(lattice);
            if plan.persistent_cells.is_empty() && plan.lattice_cells.is_empty() {
                continue;
            }
            plans.worlds.push(plan);
        }
    }

    if let Some(cell_top) = find_top_group(root_items, b"CELL") {
        for block in groups_of_type(&cell_top.children, INTERIOR_BLOCK_GROUP) {
            for sub_block in groups_of_type(&block.children, INTERIOR_SUB_BLOCK_GROUP) {
                collect_cells(&sub_block.children, &mut plans.interiors);
            }
        }
        // Flattened source trees (fixtures) put interiors directly under the top CELL group.
        collect_cells(&cell_top.children, &mut plans.interiors);
    }

    plans
}

fn scale_f32_at(bytes: &mut [u8], offset: usize) {
    if offset + 4 > bytes.len() {
        return;
    }
    let value = f32::from_le_bytes(bytes[offset..offset + 4].try_into().expect("4 bytes"));
    if !value.is_finite() {
        return;
    }
    bytes[offset..offset + 4].copy_from_slice(&(value * FO4_TO_SF_SPATIAL).to_le_bytes());
}

fn read_f32_at(bytes: &[u8], offset: usize) -> Option<f32> {
    if offset + 4 > bytes.len() {
        return None;
    }
    Some(f32::from_le_bytes(
        bytes[offset..offset + 4].try_into().expect("4 bytes"),
    ))
}

fn field_bytes_mut<'a>(rec: &'a mut TRec, kinds: &[Kind], sig: &Sig) -> Option<&'a mut [u8]> {
    let at = rec.position(sig).filter(|at| kinds[*at].is_bytes())?;
    Some(rec.subs[at].data.as_mut_slice())
}

fn field_bytes<'a>(rec: &'a TRec, kinds: &[Kind], sig: &Sig) -> Option<&'a [u8]> {
    let at = rec.position(sig).filter(|at| kinds[*at].is_bytes())?;
    Some(rec.subs[at].data.as_slice())
}

fn float_mut<'a>(rec: &'a mut TRec, kinds: &[Kind], sig: &Sig) -> Option<&'a mut [u8]> {
    let at = rec.position(sig).filter(|at| kinds[*at] == Kind::Float)?;
    Some(rec.subs[at].data.as_mut_slice())
}

/// World position in Starfield metres, valid once the rescale edit ran.
fn placed_position(rec: &TRec, kinds: &[Kind]) -> Option<(f32, f32)> {
    let data = field_bytes(rec, kinds, b"DATA")?;
    Some((read_f32_at(data, 0)?, read_f32_at(data, 4)?))
}

/// `struct:` codec subrecords stay raw bytes, so the map's `scale_nested` for REFR.DATA is inert and this is the live scaler.
/// Scaled: `DATA` bytes 0..12 (position), `XTEL` 4..16 (destination), `XPRM` 0..12 (bounds), `XRDS` radius.
/// Rotations, `XSCL` and colours are carried; `XTEL` bytes 0 and 32 are FormIDs remapped in a later pass.
fn rescale_placed_ref(rec: &mut TRec, kinds: &[Kind]) {
    for (sig, offsets) in [(b"DATA", [0usize, 4, 8]), (b"XTEL", [4, 8, 12]), (b"XPRM", [0, 4, 8])] {
        if let Some(bytes) = field_bytes_mut(rec, kinds, sig) {
            for offset in offsets {
                scale_f32_at(bytes, offset);
            }
        }
    }
    if let Some(radius) = float_mut(rec, kinds, b"XRDS") {
        scale_f32_at(radius, 0);
    }
}

/// `CELL.XCLW`: the world's default water height, and no water, in both games.
const WATER_DEFAULT: f32 = f32::MAX;
const WATER_NONE: f32 = i32::MIN as f32;

/// `XCLW` (water height) is a world distance unless it is one of the two markers.
fn rescale_cell(rec: &mut TRec, kinds: &[Kind]) {
    if let Some(height) = float_mut(rec, kinds, b"XCLW").filter(|h| read_f32_at(h, 0).is_some_and(|h| h != WATER_DEFAULT && h > WATER_NONE)) {
        scale_f32_at(height, 0);
    }
}

/// One FO4 exterior cell's water and lowest ground, in FO4 units.
#[derive(Clone, Copy, Debug, PartialEq)]
struct SourceWater {
    /// `XCLW` as it reaches Starfield: a height, [`WATER_DEFAULT`] or [`WATER_NONE`].
    height: f32,
    /// The lowest `LAND` vertex, or the world's default land height.
    ground: f32,
}

impl SourceWater {
    fn level(self, world_water: f32) -> f32 {
        if self.height == WATER_DEFAULT { world_water } else { self.height }
    }
}

const FO4_CELL_HAS_WATER: u16 = 0x0002;

fn lowest_ground(land: &conv_core::plugin::Rec) -> Option<f32> {
    let raw = land.first(b"VHGT")?;
    let heights = terrain_native::land_encode::decode_vhgt_heights(&terrain_native::land_encode::EncodedVhgt { offset: read_f32_at(raw, 0)?, raw: raw.to_vec() }).ok()?;
    heights.into_iter().min_by(f32::total_cmp)
}

fn source_water(source: &Plugin, cell: &SourceCellPlan, default_ground: f32) -> SourceWater {
    let rec = source.read(source_raw(source, cell.form_id));
    let sub = |sig: &Sig| rec.as_ref().and_then(|r| r.first(sig).map(<[u8]>::to_vec));
    let flagged = sub(b"DATA").and_then(|d| d.get(..2).map(|d| u16::from_le_bytes([d[0], d[1]]))).is_some_and(|f| f & FO4_CELL_HAS_WATER != 0);
    let height = match sub(b"XCLW").and_then(|d| read_f32_at(&d, 0)) {
        _ if !flagged => WATER_NONE,
        Some(h) if h <= WATER_NONE => WATER_NONE,
        Some(h) if h != WATER_DEFAULT => h,
        _ => WATER_DEFAULT,
    };
    let land = cell.sections.iter().flat_map(|s| &s.children).find(|(_, sig)| sig == "LAND");
    let ground = land.and_then(|(raw, _)| source.read(source_raw(source, *raw))).as_ref().and_then(lowest_ground).unwrap_or(default_ground);
    SourceWater { height, ground }
}

/// The FO4 cells a Starfield square overlaps, with the share of the square each covers.
fn overlapping_cells((x, y): (i32, i32)) -> Vec<((i32, i32), f64)> {
    let axis = |square: i32| {
        let start = sf_frame::meters_to_fo4_units(f64::from(square) * sf_frame::SF_CELL_METERS) / sf_frame::FO4_CELL_UNITS;
        let end = sf_frame::meters_to_fo4_units(f64::from(square + 1) * sf_frame::SF_CELL_METERS) / sf_frame::FO4_CELL_UNITS;
        (start.floor() as i32..end.ceil() as i32).map(move |cell| (cell, end.min(f64::from(cell + 1)) - start.max(f64::from(cell)))).collect::<Vec<_>>()
    };
    let ys = axis(y);
    axis(x).into_iter().flat_map(|(cx, w)| ys.iter().map(move |(cy, h)| ((cx, *cy), w * h)).collect::<Vec<_>>()).collect()
}

/// The one water height a Starfield square gets for the FO4 cells under it: the one that shows wrong water over the
/// least ground. A cell whose own water lies under its ground only asks for nothing higher than that ground.
fn square_water(square: (i32, i32), cells: &HashMap<(i32, i32), SourceWater>, world_water: f32) -> f32 {
    let under: Vec<(SourceWater, f64)> = overlapping_cells(square).into_iter().filter_map(|(cell, area)| Some((*cells.get(&cell)?, area))).collect();
    let cost = |height: f32| -> f64 {
        let level = SourceWater { height, ground: 0.0 }.level(world_water);
        under
            .iter()
            .filter(|(cell, _)| {
                let own = cell.level(world_water);
                if own > cell.ground { level != own } else { level > cell.ground }
            })
            .map(|(_, area)| area)
            .sum()
    };
    let mut best = (WATER_DEFAULT, cost(WATER_DEFAULT));
    for height in std::iter::once(WATER_NONE).chain(under.iter().map(|(cell, _)| cell.height)) {
        let c = cost(height);
        if c < best.1 {
            best = (height, c);
        }
    }
    best.0
}

fn set_field(rec: &mut TRec, kinds: &mut Vec<Kind>, sig: Sig, data: Vec<u8>, kind: Kind) {
    match rec.position(&sig) {
        Some(at) => {
            rec.replace_data(at, data);
            kinds[at] = kind;
        }
        None => {
            rec.insert_sub(rec.subs.len(), Sub { sig, data });
            kinds.push(kind);
        }
    }
}

/// Widens FO4's `uint16` `CELL.DATA` to Starfield's `uint32`; the low bits keep their meaning.
fn cell_data_flags(source_flags: u16) -> u32 {
    u32::from(source_flags)
}

/// The trailing 4 bytes of FO4 `XCLC` are land-hiding quadrant flags with no Starfield meaning on a
/// synthesized lattice, so they are zeroed.
pub(super) fn exterior_grid_payload(cell_x: i32, cell_y: i32) -> Vec<u8> {
    let mut out = Vec::with_capacity(12);
    out.extend_from_slice(&cell_x.to_le_bytes());
    out.extend_from_slice(&cell_y.to_le_bytes());
    out.extend_from_slice(&[0u8; 4]);
    out
}

/// Y is the low half of an exterior block label and X the high half, as in FO4.
pub(super) fn encode_exterior_grid_label(x: i16, y: i16) -> [u8; 4] {
    [
        y.to_le_bytes()[0],
        y.to_le_bytes()[1],
        x.to_le_bytes()[0],
        x.to_le_bytes()[1],
    ]
}

fn clamp_i16(value: i32) -> i16 {
    value.clamp(i16::MIN as i32, i16::MAX as i32) as i16
}

/// Interior bucket indices come from the cell's own object id, as in FO4.
fn interior_bucket_indices(form_id: u32) -> (i32, i32) {
    let object_id = form_id & 0x00FF_FFFF;
    ((object_id % 10) as i32, ((object_id / 10) % 10) as i32)
}

/// A raw id owned by the source plugin itself (its master count is the load index).
fn source_raw(source: &Plugin, form_id: u32) -> u32 {
    (source.masters.len() as u32) << 24 | (form_id & 0x00FF_FFFF)
}

/// Translates one skip-listed record through the subset translator. `post` runs after the mapper walk,
/// so the pair hook's `Starfield.esm` FormKeys stay untouched. `None` when the record dropped, deferred or failed.
fn translate_skipped_record(run: &mut ConversionRun, session: &mut Session<'_>, sig: Sig, raw: u32, edit: Edit<'_>) -> Option<Cand> {
    let c = session.translate(&[(sig, raw)], Some(edit)).pop()?;
    crate::subset_bridge::absorb(run, &session.world().names, &c);
    (c.live() || conv_translate_stage::subset::kernel_dropped(&c)).then_some(c)
}

/// The `CELL.DATA` flags on the SOURCE record; the map drops `DATA`.
fn source_cell_flags(source: &Plugin, raw: u32) -> Option<u16> {
    let rec = source.read(raw)?;
    rec.first(b"DATA").and_then(|d| d.get(..2)).map(|d| u16::from_le_bytes([d[0], d[1]]))
}

/// Whether the placed ref's base reached the target. Read off the SOURCE record, before the ref is allocated.
fn source_placed_base_in_scope(session: &Session<'_>, raw: u32) -> bool {
    location::placed_base_in_scope(session.world(), raw)
}

/// `????` when the base does not resolve in the source.
fn source_placed_base_signature(session: &Session<'_>, raw: u32) -> Sig {
    let source = &session.world().source;
    let base = source.read(raw).and_then(|rec| rec.first(b"NAME").and_then(|d| d.get(..4)).map(|d| u32::from_le_bytes(d.try_into().unwrap())));
    base.and_then(|b| source.sig(b)).unwrap_or(*b"????")
}

fn source_placed_power_armor_frame(session: &Session<'_>, raw: u32) -> bool {
    let source = &session.world().source;
    let base = source.read(raw).and_then(|rec| rec.first(b"NAME").and_then(|d| d.get(..4)).map(|d| u32::from_le_bytes(d.try_into().unwrap())));
    base.and_then(|b| source.read(b)).is_some_and(|furn| {
        furn.sig == *b"FURN" && furn.first(b"MODL").is_some_and(|m| m.len() >= 21 && m[..21].eq_ignore_ascii_case(b"Furniture\\PowerArmor\\"))
    })
}

struct TranslatedCell {
    source_form_id: u32,
    record: Cand,
    /// `(section group type, translated placed record)` in tree order.
    children: Vec<(i32, Cand)>,
}

struct WorldEmission {
    world_form_id: u32,
    persistent: Vec<TranslatedCell>,
    /// Keyed by the Starfield 100 m grid square.
    lattice: BTreeMap<(i32, i32), TranslatedCell>,
}

/// Only persistent, temporary and visible-distant groups are legal under a cell-children group.
fn normalize_section_group_type(group_type: i32) -> i32 {
    match group_type {
        CELL_PERSISTENT_GROUP | CELL_TEMPORARY_GROUP | CELL_VISIBLE_DISTANT_GROUP => group_type,
        _ => CELL_TEMPORARY_GROUP,
    }
}

fn translate_cell_children(
    run: &mut ConversionRun,
    session: &mut Session<'_>,
    cell: &SourceCellPlan,
    report: &mut StarfieldCellsReport,
) -> Vec<(i32, Cand)> {
    let rescale = |_: &World, c: &mut Cand| rescale_placed_ref(&mut c.rec, &c.kinds);
    let actor = |_: &World, c: &mut Cand| {
        conv_rules_starfield::fo4_starfield::actor::trim_placed_actor(c);
        rescale_placed_ref(&mut c.rec, &c.kinds);
    };
    let mut out = Vec::new();
    for section in &cell.sections {
        let group_type = normalize_section_group_type(section.group_type);
        for (child_form_id, signature) in &section.children {
            if !is_carried_placed_signature(signature.as_str()) {
                if !WRITTEN_BY_LATER_PHASES.contains(&signature.as_str()) {
                    report.placed_refs_dropped_not_carried += 1;
                    *report.not_carried_by_signature.entry(sig4(signature)).or_default() += 1;
                }
                continue;
            }
            let raw = source_raw(&session.world().source, *child_form_id);
            if !source_placed_base_in_scope(session, raw) {
                report.placed_refs_dropped_missing_base += 1;
                *report.missing_base_by_signature.entry(source_placed_base_signature(session, raw)).or_default() += 1;
                report.placed_power_armor_frames_dropped += u32::from(source_placed_power_armor_frame(session, raw));
                continue;
            }
            let sig: Sig = signature.as_bytes().try_into().unwrap_or(*b"REFR");
            let edit: Edit<'_> = if signature == "ACHR" { &actor } else { &rescale };
            let Some(translated) = translate_skipped_record(run, session, sig, raw, edit) else {
                report.placed_refs_dropped_translate += 1;
                continue;
            };
            if placed_position(&translated.rec, &translated.kinds).is_none() {
                report.placed_refs_without_position += 1;
            }
            out.push((group_type, translated));
        }
    }
    out
}

/// Used only when a ref has no readable position: refs are re-sited, never dropped.
fn source_cell_centre_fo4_units(grid: Option<(i32, i32)>) -> (f32, f32) {
    let (x, y) = grid.unwrap_or((0, 0));
    (
        x as f32 * sf_frame::FO4_CELL_UNITS as f32 + sf_frame::FO4_CELL_UNITS as f32 / 2.0,
        y as f32 * sf_frame::FO4_CELL_UNITS as f32 + sf_frame::FO4_CELL_UNITS as f32 / 2.0,
    )
}

fn sf_grid_of_sf_position(x: f32, y: f32) -> (i32, i32) {
    let cell = |m: f32| (f64::from(m) / sf_frame::SF_CELL_METERS).floor() as i32;
    (cell(x), cell(y))
}

fn sf_grid_of_fo4_position(x: f32, y: f32) -> (i32, i32) {
    (
        sf_frame::sf_cell_of_fo4_units(x as f64),
        sf_frame::sf_cell_of_fo4_units(y as f64),
    )
}

const XTEL_DOOR_OFFSET: usize = 0;
const XTEL_TRANSITION_OFFSET: usize = 32;

/// Remaps the two source FormIDs in a raw `XTEL` blob; `false` when the door endpoint does not resolve.
/// `emitted_cells` holds the target cells this phase wrote: a cell collapsed into another bucket still
/// maps to an id, so membership decides whether the transition slot is safe.
fn remap_xtel_bytes(
    bytes: &mut [u8],
    raw_map: &HashMap<u32, u32>,
    emitted_cells: &HashSet<u32>,
) -> bool {
    if bytes.len() < XTEL_DOOR_OFFSET + 4 {
        return false;
    }
    let door = u32::from_le_bytes(bytes[0..4].try_into().expect("4 bytes"));
    let Some(&target_door) = raw_map.get(&door) else {
        return false;
    };
    bytes[0..4].copy_from_slice(&target_door.to_le_bytes());

    if bytes.len() >= XTEL_TRANSITION_OFFSET + 4 {
        let transition = u32::from_le_bytes(
            bytes[XTEL_TRANSITION_OFFSET..XTEL_TRANSITION_OFFSET + 4]
                .try_into()
                .expect("4 bytes"),
        );
        if transition != 0 {
            // Zero it rather than point at an unwritten cell: the engine takes the destination from the door ref.
            let resolved = raw_map
                .get(&transition)
                .copied()
                .filter(|target| emitted_cells.contains(target))
                .unwrap_or(0);
            bytes[XTEL_TRANSITION_OFFSET..XTEL_TRANSITION_OFFSET + 4]
                .copy_from_slice(&resolved.to_le_bytes());
        }
    }
    true
}

fn fix_xtel(
    c: &mut Cand,
    raw_map: &HashMap<u32, u32>,
    emitted_cells: &HashSet<u32>,
    report: &mut StarfieldCellsReport,
) {
    let Some(index) = c.rec.position(b"XTEL") else {
        return;
    };
    let resolved = !c.kinds[index].is_bytes() || remap_xtel_bytes(&mut c.rec.subs[index].data, raw_map, emitted_cells);
    if resolved {
        report.xtel_remapped += 1;
    } else {
        c.rec.remove_sub(index);
        c.kinds.remove(index);
        report.xtel_dropped_dangling += 1;
    }
}

/// Placed-ref links: raw FormID offsets, and whether the subrecord stays with its id zeroed (a lock without its key is still a lock).
/// The mapper never walks these `struct:` bytes; `XLCN`/`XLRT`/`XEZN` are walked FormRefs.
const PLACED_LINKS: [(&Sig, &[usize], bool); 8] = [
    (b"XLKR", &[0, 4], false),
    (b"XESP", &[0], false),
    (b"XOWN", &[0], false),
    (b"XNDP", &[0], false),
    (b"XLOC", &[4], true),
    (b"XLCN", &[], false),
    (b"XLRT", &[], false),
    (b"XEZN", &[], false),
];

/// Remaps raw link FormIDs and removes links whose target never converted. Runs after every placed ref is allocated.
fn fix_placed_links(c: &mut Cand, raw_map: &HashMap<u32, u32>, report: &mut StarfieldCellsReport) {
    if c.rec.sig == *b"ACHR" {
        report.placed_actors_emitted += 1;
    }
    let mut at = 0;
    while at < c.rec.subs.len() {
        let sig = c.rec.subs[at].sig;
        let Some((_, offsets, keep)) = PLACED_LINKS.iter().find(|(s, _, _)| **s == sig) else {
            at += 1;
            continue;
        };
        let unresolved = !keep && c.rec.sites_in(at).any(|s| matches!(s.kind, conv_translate::site::SiteKind::FormRef(k) if c.unresolved.contains(&k)));
        let mut mapped = true;
        if c.kinds[at].is_bytes() {
            let data = &mut c.rec.subs[at].data;
            for &off in *offsets {
                let Some(raw) = data.get(off..off + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap())) else {
                    mapped = false;
                    continue;
                };
                match raw_map.get(&raw) {
                    _ if raw == 0 => {}
                    Some(target) => data[off..off + 4].copy_from_slice(&target.to_le_bytes()),
                    None if *keep => {
                        data[off..off + 4].fill(0);
                        report.placed_links_dropped += 1;
                    }
                    None => mapped = false,
                }
            }
        }
        if mapped && !unresolved {
            at += 1;
        } else {
            c.rec.remove_sub(at);
            c.kinds.remove(at);
            report.placed_links_dropped += 1;
        }
    }
}

pub(super) fn group(group_type: i32, label: [u8; 4], tail: &Bytes, children: Vec<ParsedItem>) -> ParsedGroup {
    ParsedGroup {
        label,
        group_type,
        tail: tail.clone(),
        children,
    }
}

fn cell_children_group(
    cell_form_id: u32,
    children: Vec<(i32, ParsedRecord)>,
    tail: &Bytes,
) -> Option<ParsedGroup> {
    if children.is_empty() {
        return None;
    }
    let label = cell_form_id.to_le_bytes();
    let mut sections: BTreeMap<i32, Vec<ParsedItem>> = BTreeMap::new();
    for (group_type, record) in children {
        sections
            .entry(group_type)
            .or_default()
            .push(ParsedItem::Record(record));
    }
    Some(group(
        CELL_CHILDREN_GROUP,
        label,
        tail,
        sections
            .into_iter()
            .map(|(group_type, items)| ParsedItem::Group(group(group_type, label, tail, items)))
            .collect(),
    ))
}

struct EncodedCell {
    cell: ParsedRecord,
    children: Vec<(i32, ParsedRecord)>,
}

fn parsed(rec: conv_core::plugin::Rec) -> ParsedRecord {
    ParsedRecord {
        signature: String::from_utf8_lossy(&rec.sig).as_ref().into(),
        form_id: rec.form_id,
        flags: rec.flags,
        version_control: rec.version_control,
        form_version: Some(rec.form_version),
        version2: Some(rec.version2),
        subrecords: rec
            .subs
            .into_iter()
            .map(|s| ParsedSubrecord { signature: String::from_utf8_lossy(&s.sig).as_ref().into(), data: Bytes::from(s.data), semantic_type: None })
            .collect(),
        raw_payload: None,
        parse_error: None,
    }
}

/// Lstrings are allocated in encode order. An order-kernel drop gives `None`.
fn encode_cell(session: &Session<'_>, emitter: &mut Emitter, cell: TranslatedCell) -> Option<EncodedCell> {
    if conv_translate_stage::subset::kernel_dropped(&cell.record) {
        return None;
    }
    let encoded = parsed(session.emit(&cell.record, emitter));
    let children = cell
        .children
        .into_iter()
        .filter(|(_, c)| !conv_translate_stage::subset::kernel_dropped(c))
        .map(|(group_type, c)| (group_type, parsed(session.emit(&c, emitter))))
        .collect();
    Some(EncodedCell { cell: encoded, children })
}

pub struct StarfieldCellsPhase;

fn subset_options() -> SubsetOptions {
    SubsetOptions { ignore_skip: true, class_a: true, ..Default::default() }
}

impl Phase for StarfieldCellsPhase {
    fn name(&self) -> &'static str {
        "starfield_cells"
    }

    fn run(&self, ctx: &mut PhaseCtx<'_>) -> Result<PhaseReport, PhaseError> {
        ctx.check_cancel()?;
        if ctx.run.source != Game::Fo4 || ctx.run.target != Game::Starfield {
            return Ok(PhaseReport::default());
        }
        if ctx.run.mapper_state.is_none() {
            return Err(PhaseError::Internal(
                "starfield_cells: mapper_state not initialized; must run after translate".into(),
            ));
        }
        let source_handle = ctx.run.source_handle().ok_or_else(|| {
            PhaseError::Internal("starfield_cells requires a source plugin".into())
        })?;

        let plans = {
            let store = plugin_handle_store_ref()
                .lock()
                .map_err(|_| PhaseError::Internal("plugin handle store poisoned".into()))?;
            let slot = store.get(&source_handle).ok_or_else(|| {
                PhaseError::Internal(format!("unknown source plugin handle: {source_handle}"))
            })?;
            collect_source_plans(&slot.parsed.root_items)
        };
        if plans.worlds.is_empty() && plans.interiors.is_empty() {
            return Ok(PhaseReport::default());
        }

        let internal = |error: crate::run::RunError| PhaseError::Internal(error.to_string());
        let mut bridge = crate::subset_bridge::Bridge::open(ctx.run).map_err(internal)?;
        if bridge.world.source.form_ids(b"CELL").is_empty() {
            return Err(PhaseError::Internal("starfield_cells: source plugin has no CELL records".into()));
        }

        let mut report = StarfieldCellsReport::default();
        let mut worlds = Vec::new();
        let mut interiors = Vec::new();
        {
            let crate::subset_bridge::Bridge { world, persisted, .. } = &mut bridge;
            let mut session = Session::open(world, persisted, subset_options()).map_err(|error| PhaseError::Internal(error.to_string()))?;
            for plan in &plans.worlds {
                ctx.check_cancel()?;
                worlds.push(translate_world(ctx.run, &mut session, plan, &mut report));
            }
            for plan in &plans.interiors {
                ctx.check_cancel()?;
                if let Some(cell) = translate_cell(ctx.run, &mut session, plan, CellKind::Interior, &mut report) {
                    interiors.push(cell);
                } else {
                    report.cells_dropped_translate += 1;
                }
            }
        }

        // A third pass: the map is complete only once every cell and placed ref is allocated.
        report.identities_unmapped = unmap_unwritten(ctx.run, &mut bridge, &worlds, &interiors);
        bridge.sync_mapper(ctx.run).map_err(internal)?;
        let raw_map = raw_form_id_map(ctx.run)?;
        let emitted_cells: HashSet<u32> = worlds
            .iter()
            .flat_map(|world| world.persistent.iter().chain(world.lattice.values()))
            .chain(interiors.iter())
            .filter_map(|cell| raw_map.get(&cell.source_form_id).copied())
            .collect();
        for world in &mut worlds {
            for cell in world
                .persistent
                .iter_mut()
                .chain(world.lattice.values_mut())
            {
                fix_placed_links(&mut cell.record, &raw_map, &mut report);
                for (_, record) in &mut cell.children {
                    fix_xtel(record, &raw_map, &emitted_cells, &mut report);
                    fix_placed_links(record, &raw_map, &mut report);
                }
            }
        }
        for cell in &mut interiors {
            fix_placed_links(&mut cell.record, &raw_map, &mut report);
            for (_, record) in &mut cell.children {
                fix_xtel(record, &raw_map, &emitted_cells, &mut report);
                fix_placed_links(record, &raw_map, &mut report);
            }
        }

        let encoded = {
            let crate::subset_bridge::Bridge { world, persisted, emitter, .. } = &mut bridge;
            let session = Session::open(world, persisted, subset_options()).map_err(|error| PhaseError::Internal(error.to_string()))?;
            encode_target(&session, emitter, worlds, interiors, &raw_map, &mut report)
        };
        let source = bridge.world.source.clone();
        bridge.close(ctx.run).map_err(internal)?;
        write_target(ctx.run, encoded, &source, &raw_map, &mut report)?;
        // Deferred for fo4:starfield: the placed refs it checks are written only now.
        let dangling = ctx
            .run
            .run_world_rules(conv_rules_fo76::sweeps::NULL_DANGLING_OWN_PLUGIN_REFS_AFTER_PLACED)
            .map_err(|error| PhaseError::Internal(format!("starfield_cells:null_dangling_own_plugin_refs:{error}")))?;

        let message = format!(
            "starfield_cells: worlds={} worlds_already_nested={} exterior_cells={} \
             collapsed_source_cells={} persistent_cells={} interior_cells={} placed_refs={} \
             placed_actors={} placed_links_dropped={} dropped_missing_base={} power_armor_frames_dropped={} dropped_not_carried={} dropped_translate={} \
             no_position={} cells_dropped={} xtel_remapped={} xtel_dropped={} identities_unmapped={} \
             location_rows_kept={} location_rows_dropped={} dangling_refs_changed={}              missing_base_by_type=[{}] not_carried_by_type=[{}]",
            report.worlds_emitted,
            report.worlds_skipped_already_nested,
            report.exterior_cells_emitted,
            report.exterior_source_cells_collapsed,
            report.persistent_cells_emitted,
            report.interior_cells_emitted,
            report.placed_refs_emitted,
            report.placed_actors_emitted,
            report.placed_links_dropped,
            report.placed_refs_dropped_missing_base,
            report.placed_power_armor_frames_dropped,
            report.placed_refs_dropped_not_carried,
            report.placed_refs_dropped_translate,
            report.placed_refs_without_position,
            report.cells_dropped_translate,
            report.xtel_remapped,
            report.xtel_dropped_dangling,
            report.identities_unmapped,
            report.location_rows_kept,
            report.location_rows_dropped,
            dangling.records_changed,
            signature_counts(&report.missing_base_by_signature),
            signature_counts(&report.not_carried_by_signature),
        );
        let symbol = ctx.run.interner.intern(&message);
        ctx.run.warnings.push(symbol);
        let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
            phase: "starfield_cells",
            level: LogLevel::Info,
            message,
        });
        if report.xtel_dropped_dangling > 0 {
            let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
                phase: "starfield_cells",
                level: LogLevel::Warn,
                message: format!(
                    "starfield_cells: dropped {} XTEL with an unresolvable door endpoint",
                    report.xtel_dropped_dangling
                ),
            });
        }

        Ok(PhaseReport {
            records_added: report.exterior_cells_emitted
                + report.persistent_cells_emitted
                + report.interior_cells_emitted
                + report.placed_refs_emitted,
            records_dropped: report.placed_refs_dropped_missing_base
                + report.placed_refs_dropped_not_carried
                + report.placed_refs_dropped_translate
                + report.cells_dropped_translate,
            warnings: report.xtel_dropped_dangling,
            ..PhaseReport::default()
        })
    }
}

/// `SIG:count` pairs, the largest first.
fn signature_counts(counts: &BTreeMap<Sig, u32>) -> String {
    let mut rows: Vec<_> = counts.iter().collect();
    rows.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
    rows.iter().map(|(sig, n)| format!("{}:{n}", String::from_utf8_lossy(&sig[..]))).collect::<Vec<_>>().join(",")
}

pub(crate) fn raw_form_id_map(run: &ConversionRun) -> Result<HashMap<u32, u32>, PhaseError> {
    let pairs: Vec<(FormKey, FormKey)> = run
        .mapper_state
        .as_ref()
        .map(|state| {
            state
                .source_to_target
                .iter()
                .map(|(&source, &target)| (source, target))
                .collect()
        })
        .unwrap_or_default();
    if pairs.is_empty() {
        return Ok(HashMap::new());
    }
    let raw = crate::fo76_navmesh::raw_formid_mappings_for_context(
        pairs,
        &run.interner,
        run.source_handle_id,
        run.target_handle_id,
    )
    .map_err(|error| PhaseError::Internal(format!("starfield_cells_raw_map:{error}")))?;
    Ok(raw.into_iter().collect())
}

#[derive(Clone, Copy)]
enum CellKind {
    Interior,
    Persistent,
    Lattice((i32, i32)),
}

fn translate_cell(
    run: &mut ConversionRun,
    session: &mut Session<'_>,
    plan: &SourceCellPlan,
    kind: CellKind,
    report: &mut StarfieldCellsReport,
) -> Option<TranslatedCell> {
    let raw = source_raw(&session.world().source, plan.form_id);
    let source_flags = source_cell_flags(&session.world().source, raw).unwrap_or(0);
    let flags = match kind {
        CellKind::Lattice(_) => SF_EXTERIOR_CELL_DATA_FLAGS,
        // The map drops DATA, and a cell without the interior bit reads as an exterior with no grid.
        CellKind::Interior => cell_data_flags(source_flags) | FO4_CELL_INTERIOR_FLAG,
        CellKind::Persistent => cell_data_flags(source_flags),
    };
    let edit = move |_: &World, c: &mut Cand| {
        rescale_cell(&mut c.rec, &c.kinds);
        set_field(&mut c.rec, &mut c.kinds, *b"DATA", flags.to_le_bytes().to_vec(), Kind::Uint(4));
        if let CellKind::Lattice((x, y)) = kind {
            set_field(&mut c.rec, &mut c.kinds, *b"XCLC", exterior_grid_payload(x, y), Kind::Bytes);
        }
    };
    let record = translate_skipped_record(run, session, *b"CELL", raw, &edit)?;
    let children = translate_cell_children(run, session, plan, report);
    Some(TranslatedCell {
        source_form_id: plan.form_id,
        record,
        children,
    })
}

fn translate_world(
    run: &mut ConversionRun,
    session: &mut Session<'_>,
    plan: &SourceWorldPlan,
    report: &mut StarfieldCellsReport,
) -> WorldEmission {
    let mut emission = WorldEmission {
        world_form_id: plan.world_form_id,
        persistent: Vec::new(),
        lattice: BTreeMap::new(),
    };

    for cell in &plan.persistent_cells {
        // The persistent cell has no grid and never re-lattices; its children keep their rescaled positions.
        match translate_cell(run, session, cell, CellKind::Persistent, report) {
            Some(translated) => emission.persistent.push(translated),
            None => report.cells_dropped_translate += 1,
        }
    }

    let source = session.world().source.clone();
    let (land, world_water) =
        conv_rules_starfield::fo4_starfield::world::default_heights(&source, source_raw(&source, plan.world_form_id)).unwrap_or((0.0, WATER_NONE));
    let water: HashMap<(i32, i32), SourceWater> =
        plan.lattice_cells.iter().filter_map(|cell| Some((cell.grid?, source_water(&source, cell, land)))).collect();
    let mut square_waters: HashMap<(i32, i32), f32> = HashMap::new();

    // Pass A: the first source cell to reach a Starfield bucket donates its FormID and payload, so
    // `mapper.lookup(source_cell_fk)` still resolves; one that shows the bucket's water takes its place, since the
    // water type is its. Collapsed cells contribute only their refs.
    let mut pending: Vec<((i32, i32), Vec<(i32, Cand)>)> = Vec::new();
    let mut donors_show_water: HashMap<(i32, i32), bool> = HashMap::new();
    for cell in &plan.lattice_cells {
        let home = home_grid(cell.grid);
        let Some(mut translated) = translate_cell(run, session, cell, CellKind::Lattice(home), report) else {
            report.cells_dropped_translate += 1;
            continue;
        };
        let height = *square_waters.entry(home).or_insert_with(|| square_water(home, &water, world_water));
        let own = |cell: &SourceCellPlan| cell.grid.and_then(|grid| water.get(&grid)).is_some_and(|w| w.height == height);
        let record = |translated: &mut TranslatedCell| {
            let written = if height == WATER_DEFAULT || height == WATER_NONE { height } else { height * FO4_TO_SF_SPATIAL };
            set_field(&mut translated.record.rec, &mut translated.record.kinds, *b"XCLW", written.to_le_bytes().to_vec(), Kind::Float);
        };
        match emission.lattice.entry(home) {
            std::collections::btree_map::Entry::Vacant(slot) => {
                record(&mut translated);
                donors_show_water.insert(home, own(cell));
                slot.insert(TranslatedCell {
                    source_form_id: translated.source_form_id,
                    record: translated.record,
                    children: Vec::new(),
                });
            }
            std::collections::btree_map::Entry::Occupied(mut slot) => {
                report.exterior_source_cells_collapsed += 1;
                if own(cell) && !donors_show_water[&home] {
                    record(&mut translated);
                    donors_show_water.insert(home, true);
                    slot.insert(TranslatedCell { source_form_id: translated.source_form_id, record: translated.record, children: Vec::new() });
                }
            }
        }
        pending.push((home, translated.children));
    }

    // Pass B: site each ref in the bucket its rescaled position falls in, else its source cell's home bucket.
    // The ref keeps its exact world position; only its streaming parent differs.
    for (home, children) in pending {
        for (group_type, record) in children {
            let grid = match placed_position(&record.rec, &record.kinds) {
                Some((x, y)) => {
                    let candidate = sf_grid_of_sf_position(x, y);
                    if emission.lattice.contains_key(&candidate) {
                        candidate
                    } else {
                        home
                    }
                }
                None => home,
            };
            let Some(target) = emission.lattice.get_mut(&grid) else {
                // Unreachable after pass A; count it rather than panic on a malformed source tree.
                report.placed_refs_dropped_translate += 1;
                continue;
            };
            target.children.push((group_type, record));
        }
    }

    emission
}

/// The bucket of the cell's centre, not its corner, so the mapping is stable across the collapse.
fn home_grid(grid: Option<(i32, i32)>) -> (i32, i32) {
    let (x, y) = source_cell_centre_fo4_units(grid);
    sf_grid_of_fo4_position(x, y)
}

struct EncodedTarget {
    worlds: Vec<(Option<u32>, Vec<EncodedCell>, Vec<((i32, i32), EncodedCell)>)>,
    interiors: Vec<EncodedCell>,
}

/// Encodes per world its persistent cells, then the lattice by grid square, then the interiors.
fn encode_target(
    session: &Session<'_>,
    emitter: &mut Emitter,
    worlds: Vec<WorldEmission>,
    interiors: Vec<TranslatedCell>,
    raw_map: &HashMap<u32, u32>,
    report: &mut StarfieldCellsReport,
) -> EncodedTarget {
    let mut encoded = EncodedTarget { worlds: Vec::new(), interiors: Vec::new() };
    for world in worlds {
        let Some(&target_world_form_id) = raw_map.get(&world.world_form_id) else {
            encoded.worlds.push((None, Vec::new(), Vec::new()));
            continue;
        };
        let mut persistent = Vec::new();
        for cell in world.persistent {
            match encode_cell(session, emitter, cell) {
                Some(cell) => persistent.push(cell),
                None => report.cells_dropped_translate += 1,
            }
        }
        let mut lattice = Vec::new();
        for (grid, cell) in world.lattice {
            match encode_cell(session, emitter, cell) {
                Some(cell) => lattice.push((grid, cell)),
                None => report.cells_dropped_translate += 1,
            }
        }
        encoded.worlds.push((Some(target_world_form_id), persistent, lattice));
    }
    for cell in interiors {
        match encode_cell(session, emitter, cell) {
            Some(cell) => encoded.interiors.push(cell),
            None => report.cells_dropped_translate += 1,
        }
    }
    encoded
}

/// Takes back the mappings made for placed refs and interior cells this phase did not write, so nothing
/// is remapped onto a missing record. Runs before the raw map is built.
fn unmap_unwritten(
    run: &mut ConversionRun,
    bridge: &mut crate::subset_bridge::Bridge,
    worlds: &[WorldEmission],
    interiors: &[TranslatedCell],
) -> u32 {
    let mut written = HashSet::new();
    for cell in worlds.iter().flat_map(|w| w.persistent.iter().chain(w.lattice.values())).chain(interiors) {
        for c in std::iter::once(&cell.record).chain(cell.children.iter().map(|(_, c)| c)) {
            if !conv_translate_stage::subset::kernel_dropped(c) {
                written.insert(c.source);
            }
        }
    }
    let world = &bridge.world;
    let unwritten: Vec<_> = location::identity_candidates(world)
        .into_iter()
        .filter_map(|(_, raw)| world.source_key(raw))
        .filter(|key| !written.contains(key))
        .collect();
    let source = run.interner.intern(&world.source.name);
    let mut unmapped = 0;
    for key in unwritten {
        if bridge.persisted.map.remove(&key).is_some() {
            unmapped += 1;
        }
        if let Some(state) = run.mapper_state.as_mut() {
            state.source_to_target.remove(&FormKey { plugin: source, local: key.local });
        }
    }
    unmapped
}

/// Where each written placed ref sits, by target FormID: its cell, or its worldspace and grid square.
fn placements(encoded: &EncodedTarget) -> HashMap<u32, location::Placement> {
    let mut out = HashMap::new();
    for (world, persistent, lattice) in &encoded.worlds {
        let Some(world) = *world else { continue };
        for cell in persistent {
            for (_, record) in &cell.children {
                let grid = find_subrecord(record, "DATA")
                    .and_then(|data| Some(sf_grid_of_sf_position(read_f32_at(data, 0)?, read_f32_at(data, 4)?)));
                out.insert(record.form_id, location::Placement { world_cell: world, grid });
            }
        }
        for (grid, cell) in lattice {
            for (_, record) in &cell.children {
                out.insert(record.form_id, location::Placement { world_cell: world, grid: Some(*grid) });
            }
        }
    }
    for cell in &encoded.interiors {
        for (_, record) in &cell.children {
            out.insert(record.form_id, location::Placement { world_cell: cell.cell.form_id, grid: None });
        }
    }
    out
}

fn sig4(signature: &str) -> [u8; 4] {
    signature.as_bytes().try_into().unwrap_or(*b"\0\0\0\0")
}

/// Rebuilds every target LCTN's placed-ref arrays from its source record against the refs written here.
fn relayout_locations(
    items: &mut [ParsedItem],
    source: &Plugin,
    raw_map: &HashMap<u32, u32>,
    placed: &HashMap<u32, location::Placement>,
    report: &mut StarfieldCellsReport,
) {
    let sources: HashMap<u32, u32> =
        source.form_ids(b"LCTN").iter().filter_map(|raw| Some((*raw_map.get(raw)?, *raw))).collect();
    let remap = |raw: u32| raw_map.get(&raw).copied();
    let placed = |target: u32| placed.get(&target).copied();
    let refs = location::LocationRefs { remap: &remap, placed: &placed };
    let Some(ParsedItem::Group(top)) = items.iter_mut().find(|item| {
        matches!(item, ParsedItem::Group(group) if group.group_type == TOP_GROUP && group.label == *b"LCTN")
    }) else {
        return;
    };
    for item in &mut top.children {
        let ParsedItem::Record(record) = item else { continue };
        let Some(source_rec) = sources.get(&record.form_id).and_then(|raw| source.read(*raw)) else { continue };
        let subs = esp_authoring_core::plugin_runtime::effective_subrecords_for_record(record)
            .iter()
            .map(|s| Sub { sig: sig4(s.signature.as_str()), data: s.data.to_vec() })
            .collect();
        let mut target = conv_core::plugin::Rec { sig: *b"LCTN", form_id: record.form_id, flags: 0, version_control: 0, form_version: 0, version2: 0, subs };
        let tally = location::relayout_location_refs(&source_rec, &mut target, &refs);
        report.location_rows_kept += tally.kept;
        report.location_rows_dropped += tally.dropped;
        record.subrecords = target
            .subs
            .into_iter()
            .map(|s| ParsedSubrecord { signature: String::from_utf8_lossy(&s.sig).as_ref().into(), data: Bytes::from(s.data), semantic_type: None })
            .collect();
        record.raw_payload = None;
    }
}

fn write_target(
    run: &mut ConversionRun,
    encoded: EncodedTarget,
    source: &Plugin,
    raw_map: &HashMap<u32, u32>,
    report: &mut StarfieldCellsReport,
) -> Result<(), PhaseError> {
    let target_handle = run.target_handle_id;
    let placed = placements(&encoded);

    let mut store = plugin_handle_store_ref()
        .lock()
        .map_err(|_| PhaseError::Internal("plugin handle store poisoned".into()))?;
    let slot = store.get_mut(&target_handle).ok_or_else(|| {
        PhaseError::Internal(format!("unknown target plugin handle: {target_handle}"))
    })?;
    let tail = Bytes::from(vec![0u8; slot.parsed.header_size.saturating_sub(16)]);
    relayout_locations(&mut slot.parsed.root_items, source, raw_map, &placed, report);

    // Keyed by target world FormID, which is the world-children group's label.
    let mut world_children: HashMap<u32, ParsedGroup> = HashMap::new();
    for (target_world_form_id, persistent, lattice) in encoded.worlds {
        let Some(target_world_form_id) = target_world_form_id else {
            continue;
        };
        let mut blocks: BTreeMap<(i32, i32), BTreeMap<(i32, i32), Vec<ParsedItem>>> =
            BTreeMap::new();
        let mut children: Vec<ParsedItem> = Vec::new();

        for encoded in persistent {
            report.persistent_cells_emitted += 1;
            report.placed_refs_emitted += encoded.children.len() as u32;
            let cell_form_id = encoded.cell.form_id;
            children.push(ParsedItem::Record(encoded.cell));
            if let Some(group) = cell_children_group(cell_form_id, encoded.children, &tail) {
                children.push(ParsedItem::Group(group));
            }
        }

        for (grid, encoded) in lattice {
            report.exterior_cells_emitted += 1;
            report.placed_refs_emitted += encoded.children.len() as u32;
            let cell_form_id = encoded.cell.form_id;
            let mut items = vec![ParsedItem::Record(encoded.cell)];
            if let Some(group) = cell_children_group(cell_form_id, encoded.children, &tail) {
                items.push(ParsedItem::Group(group));
            }
            let block = (grid.0.div_euclid(32), grid.1.div_euclid(32));
            let sub_block = (grid.0.div_euclid(8), grid.1.div_euclid(8));
            blocks
                .entry(block)
                .or_default()
                .entry(sub_block)
                .or_default()
                .extend(items);
        }

        for ((block_x, block_y), sub_blocks) in blocks {
            let mut block_items = Vec::new();
            for ((sub_x, sub_y), items) in sub_blocks {
                block_items.push(ParsedItem::Group(group(
                    EXTERIOR_SUB_BLOCK_GROUP,
                    encode_exterior_grid_label(clamp_i16(sub_x), clamp_i16(sub_y)),
                    &tail,
                    items,
                )));
            }
            children.push(ParsedItem::Group(group(
                EXTERIOR_BLOCK_GROUP,
                encode_exterior_grid_label(clamp_i16(block_x), clamp_i16(block_y)),
                &tail,
                block_items,
            )));
        }

        if children.is_empty() {
            continue;
        }
        world_children.insert(
            target_world_form_id,
            group(
                WORLD_CHILDREN_GROUP,
                target_world_form_id.to_le_bytes(),
                &tail,
                children,
            ),
        );
    }

    if !world_children.is_empty() {
        splice_world_children(slot, &mut world_children, report);
    }

    let mut interior_items: BTreeMap<(i32, i32), Vec<ParsedItem>> = BTreeMap::new();
    for encoded in encoded.interiors {
        report.interior_cells_emitted += 1;
        report.placed_refs_emitted += encoded.children.len() as u32;
        let cell_form_id = encoded.cell.form_id;
        let bucket = interior_bucket_indices(cell_form_id);
        let entry = interior_items.entry(bucket).or_default();
        entry.push(ParsedItem::Record(encoded.cell));
        // Vanilla always follows an interior CELL with a children group, even an empty one.
        entry.push(ParsedItem::Group(
            cell_children_group(cell_form_id, encoded.children, &tail).unwrap_or_else(|| {
                group(
                    CELL_CHILDREN_GROUP,
                    cell_form_id.to_le_bytes(),
                    &tail,
                    Vec::new(),
                )
            }),
        ));
    }
    if !interior_items.is_empty() {
        splice_interiors(slot, interior_items, &tail);
    }

    slot.clear_record_count_cache();
    slot.apply_write_effect(&WriteEffect::RecordsAddedOrRemoved);
    Ok(())
}

/// Inserts each world-children group right after its WRLD record, matched by target FormID.
fn splice_world_children(
    slot: &mut NativePluginSlot,
    pending: &mut HashMap<u32, ParsedGroup>,
    report: &mut StarfieldCellsReport,
) {
    let Some(wrld_top) = slot
        .parsed
        .root_items
        .iter_mut()
        .find_map(|item| match item {
            ParsedItem::Group(group)
                if group.group_type == TOP_GROUP && group.label == *b"WRLD" =>
            {
                Some(group)
            }
            _ => None,
        })
    else {
        return;
    };

    let already_nested: HashSet<u32> = wrld_top
        .children
        .iter()
        .filter_map(|item| match item {
            ParsedItem::Group(group) if group.group_type == WORLD_CHILDREN_GROUP => {
                Some(u32::from_le_bytes(group.label))
            }
            _ => None,
        })
        .collect();

    let mut rebuilt = Vec::with_capacity(wrld_top.children.len() + pending.len());
    for item in wrld_top.children.drain(..) {
        let world_form_id = match &item {
            ParsedItem::Record(record) if record.signature.as_str() == "WRLD" => {
                Some(record.form_id)
            }
            _ => None,
        };
        rebuilt.push(item);
        let Some(world_form_id) = world_form_id else {
            continue;
        };
        // A world that already has a world-children group was emitted; re-nesting would duplicate its cells.
        if already_nested.contains(&world_form_id) {
            report.worlds_skipped_already_nested += 1;
            continue;
        }
        let Some(group) = pending.remove(&world_form_id) else {
            continue;
        };
        rebuilt.push(ParsedItem::Group(group));
        report.worlds_emitted += 1;
    }
    wrld_top.children = rebuilt;
}

fn splice_interiors(
    slot: &mut NativePluginSlot,
    interior_items: BTreeMap<(i32, i32), Vec<ParsedItem>>,
    tail: &Bytes,
) {
    let header_size = slot.parsed.header_size;
    let _ = header_size;
    let cell_top_index = slot.parsed.root_items.iter().position(|item| {
        matches!(item, ParsedItem::Group(group) if group.group_type == TOP_GROUP && group.label == *b"CELL")
    });
    let cell_top_index = match cell_top_index {
        Some(index) => index,
        None => {
            slot.parsed.root_items.push(ParsedItem::Group(group(
                TOP_GROUP,
                *b"CELL",
                tail,
                Vec::new(),
            )));
            slot.parsed.root_items.len() - 1
        }
    };
    let ParsedItem::Group(cell_top) = &mut slot.parsed.root_items[cell_top_index] else {
        return;
    };

    for ((block, sub_block), items) in interior_items {
        let block_group = ensure_bucket_group(cell_top, INTERIOR_BLOCK_GROUP, block, tail);
        let sub_block_group =
            ensure_bucket_group(block_group, INTERIOR_SUB_BLOCK_GROUP, sub_block, tail);
        sub_block_group.children.extend(items);
    }
}

fn ensure_bucket_group<'a>(
    parent: &'a mut ParsedGroup,
    group_type: i32,
    bucket: i32,
    tail: &Bytes,
) -> &'a mut ParsedGroup {
    let label = bucket.to_le_bytes();
    if let Some(index) = parent.children.iter().position(|item| {
        matches!(item, ParsedItem::Group(g) if g.group_type == group_type && g.label == label)
    }) {
        let ParsedItem::Group(existing) = &mut parent.children[index] else {
            unreachable!("position matched a group")
        };
        return existing;
    }
    parent.children.push(ParsedItem::Group(group(
        group_type,
        label,
        tail,
        Vec::new(),
    )));
    let ParsedItem::Group(created) = parent.children.last_mut().expect("just pushed") else {
        unreachable!("just pushed a group")
    };
    created
}

#[cfg(test)]
mod tests;
