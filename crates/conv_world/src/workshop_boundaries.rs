//! "Repair Placed-Child Refs" sub-pass `synthesize_workshop_boundaries` (FO76 → FO4): restores FO4
//! workshop boundaries for FO76 public workshops and shelters.
//!
//! A converted public workbench can lack `WorkshopLinkSandbox` and any `WorkshopLinkedPrimitive` trigger, so
//! FO4 cannot bound its enemy-clear check. Each such workbench gets a persistent sandbox and buildable-area
//! trigger in its cell. Only the smallest FO76 `NoCampAllowedTrigger` box crossing each authored workshop
//! region is edge-linked (`WorkshopLinkedBuildAreaEdge`). FO76 draws its border from the REGN polygon at
//! runtime, so each region-shaped workshop also gets a generated border mesh (`workshop_border_mesh`) on a
//! persistent, initially disabled STAT ref edge-linked to the workbench.
//!
//! The workshop location comes from the LCSR `WorkshopRefType` row claiming the workbench; its Boss rows are
//! stripped and the FO4 workshop keywords ensured. A workbench no location claims gets a synthesized one.
//! Shelters keep their `Shelters_InteriorWorkshopArea` refs, each linked to the shelter's interior workbench
//! through `WorkshopLinkedPrimitive`.

use conv_core::error::ConversionError;
use std::path::{Path, PathBuf};

use conv_codecs::Codec;
use conv_codecs::vmad::{Property, Script, Value, Vmad};
use conv_core::converter_ids::{ConverterKey, form};
use conv_core::engine::{Report, RuleFactory, RuleSet, RunContext};
use conv_core::plugin::{Rec, Sub};
use conv_core::world::{FormKey, GroupKey, World};
use rustc_hash::{FxHashMap, FxHashSet};

use crate::workshop_border_mesh;

pub const FACTORY: RuleFactory = RuleFactory { name: "synthesize_workshop_boundaries", build };

const FO4_MASTER_PLUGIN: &str = "Fallout4.esm";
const SYNTHETIC_SANDBOX_SOURCE_PLUGIN: &str = "__fo76_to_fo4_workshop_sandbox__";
const SYNTHETIC_BUILDABLE_SOURCE_PLUGIN: &str = "__fo76_to_fo4_workshop_buildable__";
const SYNTHETIC_LOCATION_SOURCE_PLUGIN: &str = "__fo76_to_fo4_workshop_location__";
const SYNTHETIC_SHELTER_WORKBENCH_SOURCE_PLUGIN: &str = "__fo76_to_fo4_shelter_workbench__";
const SYNTHETIC_BORDER_SOURCE_PLUGIN: &str = "__fo76_to_fo4_workshop_border__";
const SYNTHETIC_BORDER_REF_SOURCE_PLUGIN: &str = "__fo76_to_fo4_workshop_border_ref__";
const BORDER_MESH_DIR: &str = "Workshop\\Borders";

const DEFAULT_EMPTY_TRIGGER_LOCAL: u32 = 0x0002_24E3;
const WORKSHOP_WORKBENCH_LOCAL: u32 = 0x000C_1AEB;
const WORKSHOP_WORKBENCH_INTERIOR_LOCAL: u32 = 0x0012_E2C4;
const WORKSHOP_WORKBENCH_TYPE_SETTLEMENT_LOCAL: u32 = 0x0024_6F85;
const SHELTER_CONTROL_PANEL_LOCAL: u32 = 0x005E_4D5D;
const SHELTER_INTERIOR_WORKSHOP_AREA_LOCAL: u32 = 0x005D_8042;
const WORKSHOP_LINK_CENTER_LOCAL: u32 = 0x0003_8C0B;
const WORKSHOP_LINK_SANDBOX_LOCAL: u32 = 0x0022_B5A7;
const WORKSHOP_LINKED_PRIMITIVE_LOCAL: u32 = 0x000B_91E6;
const WORKSHOP_LINKED_BUILD_AREA_EDGE_LOCAL: u32 = 0x001A_0DD8;
const NO_CAMP_ALLOWED_TRIGGER_LOCAL: u32 = 0x0043_7F9D;
const LOC_TYPE_SETTLEMENT_LOCAL: u32 = 0x0002_2611;
const LOC_TYPE_WORKSHOP_LOCAL: u32 = 0x0002_34F1;
const LOC_TYPE_WORKSHOP_SETTLEMENT_LOCAL: u32 = 0x0008_3C9A;
const LOC_TYPE_CLEARABLE_LOCAL: u32 = 0x0006_4EDE;
const WORKSHOP_REF_TYPE_LOCAL: u32 = 0x0002_34E9;
const BOSS_REF_TYPE_LOCAL: u32 = 0x0000_3956;

const WORKSHOP_SCRIPT_NAME: &str = "workshopscript";
const VMAD_SCRIPT_FLAG_INHERITED: u8 = 1;
const VMAD_PROPERTY_FLAG_EDITED: u8 = 1;
const DEFAULT_WORKSHOP_MAX_DRAWS: i32 = 3000;
const DEFAULT_WORKSHOP_MAX_TRIANGLES: i32 = 3_000_000;

const CELL_CHILDREN: i32 = 6;
const PERSISTENT_CHILDREN: i32 = 8;
const FLAG_PERSISTENT: u32 = 0x400;
const FLAG_INITIALLY_DISABLED: u32 = 0x800;
const DEFAULT_RADIUS: f32 = 4096.0;
const MIN_VERTICAL_HALF_EXTENT: f32 = 2048.0;
const PRIMITIVE_BOX_TYPE: u32 = 1;
/// One LCSR special-ref row: [LocRefType u32][Ref u32][WorldCell u32][GridY i16][GridX i16].
const LCSR_ROW_STRIDE: usize = 16;
const OBJECT_ID: u32 = 0x00FF_FFFF;

fn build(run: &RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    if !crate::fo76_to_fo4(run) {
        return Ok(None);
    }
    Ok(Some(Box::new(Rules { mod_path: run.mod_path.map(Path::to_path_buf), target_extracted_dir: run.target_extracted_dir.map(Path::to_path_buf) })))
}

struct Rules {
    mod_path: Option<PathBuf>,
    target_extracted_dir: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WorkshopClass {
    /// Public/plain workshop → FO4 buildable settlement.
    Settlement,
    /// FO76 shelter → FO4 buildable private home (no settlement keyword).
    Shelter,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Placement {
    position: [f32; 3],
    rotation: [f32; 3],
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct BoundaryShape {
    placement: Placement,
    bounds: [f32; 3],
}

/// XY bounding box of an FO76 workshop REGN polygon (the in-game build boundary).
#[derive(Clone, Copy, Debug, PartialEq)]
struct RegionBounds {
    center: [f32; 2],
    half_extents: [f32; 2],
}

struct WorkshopRegion {
    bounds: RegionBounds,
    polygons: Vec<Vec<[f32; 2]>>,
}

/// Fallout4.esm forms, as FormKeys and as raw ids in the target.
#[derive(Clone, Copy)]
struct Form {
    key: FormKey,
    raw: u32,
}

#[derive(Clone, Copy)]
struct Forms {
    workbench_base: Form,
    trigger_base: Form,
    link_center: Form,
    link_sandbox: Form,
    linked_primitive: Form,
    linked_build_area_edge: Form,
    loc_type_settlement: Form,
    loc_type_workshop: Form,
    loc_type_workshop_settlement: Form,
    loc_type_clearable: Form,
    workshop_ref_type: Form,
    boss_ref_type: Form,
    workbench_interior: Form,
    workbench_type_settlement: Form,
}

#[derive(Clone, Copy)]
struct Candidate {
    key: FormKey,
    raw: u32,
    has_sandbox_link: bool,
    class: WorkshopClass,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct NoCampBoundary {
    key: FormKey,
    raw: u32,
    placement: Placement,
    half_extents: [f32; 2],
    has_build_area_edge: bool,
}

#[derive(Default)]
struct PlannedLocation {
    location_add: Option<Rec>,
    location_replace: Option<Rec>,
    cell_replace: Option<Rec>,
    records_added: usize,
}

struct Border {
    base: Rec,
    reference: Rec,
}

struct Plan {
    cell: u32,
    workbench: Rec,
    workbench_key: FormKey,
    edge_shape: Option<BoundaryShape>,
    workbench_changed: bool,
    triggers: Option<(Rec, Rec, u32)>,
    location: PlannedLocation,
    border: Option<Border>,
}

struct BorderOutput {
    template: nif_core_native::model::NifFile,
    meshes_dir: PathBuf,
}

fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(data.get(at..at.checked_add(4)?)?.try_into().ok()?))
}

fn f32_at(data: &[u8], at: usize) -> Option<f32> {
    Some(f32::from_le_bytes(data.get(at..at.checked_add(4)?)?.try_into().ok()?))
}

fn i16_at(data: &[u8], at: usize) -> Option<i16> {
    Some(i16::from_le_bytes(data.get(at..at.checked_add(2)?)?.try_into().ok()?))
}

fn zstring(text: &str) -> Vec<u8> {
    [text.as_bytes(), &[0]].concat()
}

fn sub(sig: &[u8; 4], data: Vec<u8>) -> Sub {
    Sub { sig: *sig, data }
}

fn new_rec(sig: &[u8; 4], form_id: u32, flags: u32, subs: Vec<Sub>) -> Rec {
    Rec { sig: *sig, form_id, flags, version_control: 0, form_version: 131, version2: 0, subs }
}

fn editor_id(rec: &Rec) -> Option<&str> {
    let data = rec.first(b"EDID")?;
    std::str::from_utf8(data.strip_suffix(&[0]).unwrap_or(data)).ok().filter(|eid| !eid.is_empty())
}

fn raw_is_own(raw: u32, own_index: u32) -> bool {
    let index = (raw >> 24) as u8;
    index == 0xFF || index == own_index as u8
}

fn placement(rec: &Rec) -> Option<Placement> {
    let data = rec.first(b"DATA")?;
    Some(Placement {
        position: [f32_at(data, 0)?, f32_at(data, 4)?, f32_at(data, 8)?],
        rotation: [f32_at(data, 12)?, f32_at(data, 16)?, f32_at(data, 20)?],
    })
}

fn placement_data(placement: Placement) -> Vec<u8> {
    placement.position.into_iter().chain(placement.rotation).flat_map(f32::to_le_bytes).collect()
}

fn raw_linked_ref(rec: &Rec, keyword: u32) -> Option<u32> {
    rec.subs.iter().filter(|s| s.sig == *b"XLKR").find_map(|s| (u32_at(&s.data, 0) == Some(keyword)).then(|| u32_at(&s.data, 4)).flatten())
}

fn link(keyword: u32, target: u32) -> Sub {
    sub(b"XLKR", [keyword.to_le_bytes(), target.to_le_bytes()].concat())
}

fn raw_object_bounds(rec: &Rec) -> Option<[f32; 3]> {
    let data = rec.first(b"OBND")?;
    let v: Vec<i16> = (0..6).map(|i| i16_at(data, i * 2)).collect::<Option<_>>()?;
    let radius_x = v[0].unsigned_abs().max(v[3].unsigned_abs()) as f32;
    let radius_y = v[1].unsigned_abs().max(v[4].unsigned_abs()) as f32;
    let radius_z = (v[2].unsigned_abs().max(v[5].unsigned_abs()) as f32).max(MIN_VERTICAL_HALF_EXTENT);
    (radius_x > 0.0 && radius_y > 0.0).then_some([radius_x, radius_y, radius_z])
}

fn default_shape(placement: Placement) -> BoundaryShape {
    shape_from_placement(placement, [DEFAULT_RADIUS, DEFAULT_RADIUS, MIN_VERTICAL_HALF_EXTENT])
}

fn shape_from_placement(mut placement: Placement, bounds: [f32; 3]) -> BoundaryShape {
    placement.position[2] += bounds[2] * 0.5;
    BoundaryShape { placement, bounds }
}

/// Region polygons are 2D: XY comes from the region bbox (rotation zeroed), Z placement and vertical
/// extent keep the marker-derived values.
fn shape_from_region(region: RegionBounds, base: BoundaryShape) -> BoundaryShape {
    BoundaryShape {
        placement: Placement { position: [region.center[0], region.center[1], base.placement.position[2]], rotation: [0.0; 3] },
        bounds: [region.half_extents[0], region.half_extents[1], base.bounds[2]],
    }
}

fn parse_workshop_region(rec: &Rec) -> Option<(u32, RegionBounds)> {
    let mut has_workshop_data = false;
    let mut lnam = None;
    let mut min = [f32::INFINITY; 2];
    let mut max = [f32::NEG_INFINITY; 2];
    let mut points = 0usize;
    for s in &rec.subs {
        match &s.sig {
            b"RDWK" => has_workshop_data = true,
            b"LNAM" => lnam = u32_at(&s.data, 0),
            b"RPLD" => {
                for chunk in s.data.chunks_exact(8) {
                    let (x, y) = (f32_at(chunk, 0)?, f32_at(chunk, 4)?);
                    min = [min[0].min(x), min[1].min(y)];
                    max = [max[0].max(x), max[1].max(y)];
                    points += 1;
                }
            }
            _ => {}
        }
    }
    if !has_workshop_data || points < 3 {
        return None;
    }
    let lnam = lnam.filter(|value| *value != 0)?;
    let half_extents = [(max[0] - min[0]) * 0.5, (max[1] - min[1]) * 0.5];
    if half_extents[0] <= 0.0 || half_extents[1] <= 0.0 {
        return None;
    }
    Some((lnam, RegionBounds { center: [(min[0] + max[0]) * 0.5, (min[1] + max[1]) * 0.5], half_extents }))
}

fn parse_region_polygons(rec: &Rec) -> Vec<Vec<[f32; 2]>> {
    rec.subs
        .iter()
        .filter(|s| s.sig == *b"RPLD")
        .map(|s| s.data.chunks_exact(8).filter_map(|c| Some([f32_at(c, 0)?, f32_at(c, 4)?])).collect::<Vec<_>>())
        .filter(|points| points.len() >= 3)
        .collect()
}

fn union_bounds(a: RegionBounds, b: RegionBounds) -> RegionBounds {
    let min = [(a.center[0] - a.half_extents[0]).min(b.center[0] - b.half_extents[0]), (a.center[1] - a.half_extents[1]).min(b.center[1] - b.half_extents[1])];
    let max = [(a.center[0] + a.half_extents[0]).max(b.center[0] + b.half_extents[0]), (a.center[1] + a.half_extents[1]).max(b.center[1] + b.half_extents[1])];
    RegionBounds { center: [(min[0] + max[0]) * 0.5, (min[1] + max[1]) * 0.5], half_extents: [(max[0] - min[0]) * 0.5, (max[1] - min[1]) * 0.5] }
}

fn assign_no_camp_boundaries(boundaries: &[NoCampBoundary], workshops: &[(FormKey, BoundaryShape)]) -> Vec<(FormKey, FormKey)> {
    let mut selected: FxHashMap<FormKey, NoCampBoundary> = FxHashMap::default();
    for boundary in boundaries {
        let owner = workshops
            .iter()
            .filter(|(_, shape)| no_camp_boundary_crosses_workshop(boundary, *shape))
            .min_by(|(left_fk, left), (right_fk, right)| {
                boundary_distance_squared(boundary, *left).total_cmp(&boundary_distance_squared(boundary, *right)).then_with(|| left_fk.local.cmp(&right_fk.local))
            })
            .copied();
        if let Some((workshop, shape)) = owner {
            if selected.get(&workshop).is_none_or(|current| boundary_selection_order(boundary, current, shape).is_lt()) {
                selected.insert(workshop, *boundary);
            }
        }
    }
    let mut assignments: Vec<(FormKey, FormKey)> = selected.into_iter().map(|(workshop, boundary)| (boundary.key, workshop)).collect();
    assignments.sort_unstable_by_key(|(boundary, _)| boundary.local);
    assignments
}

fn boundary_selection_order(candidate: &NoCampBoundary, current: &NoCampBoundary, workshop: BoundaryShape) -> std::cmp::Ordering {
    boundary_footprint_area(candidate)
        .total_cmp(&boundary_footprint_area(current))
        .then_with(|| boundary_distance_squared(candidate, workshop).total_cmp(&boundary_distance_squared(current, workshop)))
        .then_with(|| candidate.key.local.cmp(&current.key.local))
}

fn boundary_footprint_area(boundary: &NoCampBoundary) -> f32 {
    boundary.half_extents[0] * boundary.half_extents[1]
}

fn no_camp_boundary_crosses_workshop(boundary: &NoCampBoundary, workshop: BoundaryShape) -> bool {
    let [half_x, half_y] = rotated_xy_half_extents(boundary.half_extents, boundary.placement.rotation[2]);
    let p = boundary.placement.position;
    let trigger_min = [p[0] - half_x, p[1] - half_y];
    let trigger_max = [p[0] + half_x, p[1] + half_y];
    let w = workshop.placement.position;
    let workshop_min = [w[0] - workshop.bounds[0], w[1] - workshop.bounds[1]];
    let workshop_max = [w[0] + workshop.bounds[0], w[1] + workshop.bounds[1]];
    let intersects = trigger_min[0] <= workshop_max[0] && trigger_max[0] >= workshop_min[0] && trigger_min[1] <= workshop_max[1] && trigger_max[1] >= workshop_min[1];
    let contained = trigger_min[0] >= workshop_min[0] && trigger_max[0] <= workshop_max[0] && trigger_min[1] >= workshop_min[1] && trigger_max[1] <= workshop_max[1];
    intersects && !contained
}

fn rotated_xy_half_extents(half_extents: [f32; 2], rotation_z: f32) -> [f32; 2] {
    let (sin, cos) = (rotation_z.sin().abs(), rotation_z.cos().abs());
    [cos * half_extents[0] + sin * half_extents[1], sin * half_extents[0] + cos * half_extents[1]]
}

fn boundary_distance_squared(boundary: &NoCampBoundary, workshop: BoundaryShape) -> f32 {
    let dx = boundary.placement.position[0] - workshop.placement.position[0];
    let dy = boundary.placement.position[1] - workshop.placement.position[1];
    dx * dx + dy * dy
}

fn workshop_script_vmad(class: WorkshopClass) -> Vec<u8> {
    let bool_property = |name: &str, value: bool| Property { name: name.as_bytes().to_vec(), flags: VMAD_PROPERTY_FLAG_EDITED, value: Value::Bool(value as u8) };
    let int_property = |name: &str, value: i32| Property { name: name.as_bytes().to_vec(), flags: VMAD_PROPERTY_FLAG_EDITED, value: Value::Int(value) };
    let properties = match class {
        WorkshopClass::Shelter => vec![
            bool_property("OwnedByPlayer", true),
            int_property("MaxDraws", DEFAULT_WORKSHOP_MAX_DRAWS),
            int_property("MaxTriangles", DEFAULT_WORKSHOP_MAX_TRIANGLES),
        ],
        WorkshopClass::Settlement => vec![
            bool_property("EnableAutomaticPlayerOwnership", true),
            bool_property("AllowAttacksBeforeOwned", false),
            int_property("MaxDraws", DEFAULT_WORKSHOP_MAX_DRAWS),
            int_property("MaxTriangles", DEFAULT_WORKSHOP_MAX_TRIANGLES),
            bool_property("MinRecruitmentProhibitRandom", true),
            bool_property("AllowUnownedFromLowHappiness", true),
        ],
    };
    Vmad {
        game: conv_codecs::Game::Fo4,
        version: 6,
        object_format: 2,
        scripts: vec![Script { name: WORKSHOP_SCRIPT_NAME.as_bytes().to_vec(), flags: VMAD_SCRIPT_FLAG_INHERITED, properties }],
        tail: conv_codecs::vmad::Tail::None,
    }
    .encode()
}

/// Inserts the workshop script's VMAD after EDID when the workbench has none.
fn ensure_workshop_script(rec: &mut Rec, class: WorkshopClass) -> bool {
    if rec.has(b"VMAD") {
        return false;
    }
    let at = rec.subs.iter().position(|s| s.sig == *b"EDID").map_or(0, |i| i + 1);
    rec.subs.insert(at, sub(b"VMAD", workshop_script_vmad(class)));
    true
}

fn set_first(rec: &mut Rec, sig: &[u8; 4], data: Vec<u8>) -> bool {
    match rec.first_mut(sig) {
        Some(existing) if *existing == data => false,
        Some(existing) => {
            *existing = data;
            true
        }
        None => {
            rec.subs.push(sub(sig, data));
            true
        }
    }
}

fn copy_existing(target: &mut Rec, source: &Rec, sigs: &[&[u8; 4]]) {
    for sig in sigs {
        if let (Some(data), Some(slot)) = (source.first(sig).map(<[u8]>::to_vec), target.first_mut(sig)) {
            *slot = data;
        }
    }
}

fn strip_boss_refs(rec: &mut Rec, boss_raw: u32) -> bool {
    let mut changed = false;
    for s in rec.subs.iter_mut().filter(|s| s.sig == *b"LCSR" && s.data.len() % LCSR_ROW_STRIDE == 0) {
        let kept: Vec<u8> = s.data.chunks_exact(LCSR_ROW_STRIDE).filter(|row| u32_at(row, 0) != Some(boss_raw)).flatten().copied().collect();
        if kept.len() != s.data.len() {
            s.data = kept;
            changed = true;
        }
    }
    // A zero-row LCSR would serialize as an empty subrecord; drop it instead.
    rec.subs.retain(|s| s.sig != *b"LCSR" || !s.data.is_empty());
    changed
}

fn lcsr_row(ref_type: u32, reference: u32, world_cell: u32, grid: (i16, i16)) -> Vec<u8> {
    [&ref_type.to_le_bytes()[..], &reference.to_le_bytes(), &world_cell.to_le_bytes(), &grid.1.to_le_bytes(), &grid.0.to_le_bytes()].concat()
}

impl Forms {
    fn of(world: &World<'_>) -> Option<Self> {
        let index = world.target.masters.iter().position(|m| m.eq_ignore_ascii_case(FO4_MASTER_PLUGIN))? as u32;
        let plugin = world.plugin_id(FO4_MASTER_PLUGIN)?;
        let form = |local: u32| Form { key: FormKey { plugin, local }, raw: (index << 24) | local };
        Some(Self {
            workbench_base: form(WORKSHOP_WORKBENCH_LOCAL),
            trigger_base: form(DEFAULT_EMPTY_TRIGGER_LOCAL),
            link_center: form(WORKSHOP_LINK_CENTER_LOCAL),
            link_sandbox: form(WORKSHOP_LINK_SANDBOX_LOCAL),
            linked_primitive: form(WORKSHOP_LINKED_PRIMITIVE_LOCAL),
            linked_build_area_edge: form(WORKSHOP_LINKED_BUILD_AREA_EDGE_LOCAL),
            loc_type_settlement: form(LOC_TYPE_SETTLEMENT_LOCAL),
            loc_type_workshop: form(LOC_TYPE_WORKSHOP_LOCAL),
            loc_type_workshop_settlement: form(LOC_TYPE_WORKSHOP_SETTLEMENT_LOCAL),
            loc_type_clearable: form(LOC_TYPE_CLEARABLE_LOCAL),
            workshop_ref_type: form(WORKSHOP_REF_TYPE_LOCAL),
            boss_ref_type: form(BOSS_REF_TYPE_LOCAL),
            workbench_interior: form(WORKSHOP_WORKBENCH_INTERIOR_LOCAL),
            workbench_type_settlement: form(WORKSHOP_WORKBENCH_TYPE_SETTLEMENT_LOCAL),
        })
    }
}

struct Run<'r, 'w, 'h> {
    rules: &'r Rules,
    world: &'w mut World<'h>,
    report: Report,
    forms: Forms,
    own: u32,
    own_index: u32,
    added: usize,
    /// Target key to the lowest source key mapped to it: key identities come from the source, never a target id.
    sources: FxHashMap<FormKey, FormKey>,
}

impl Run<'_, '_, '_> {
    fn warn(&mut self, message: String) {
        self.report.warn(FACTORY.name, message);
    }

    /// Master indices, the own index and 0xFF; nothing past them.
    fn key_of_raw(&self, raw: u32) -> Option<FormKey> {
        let index = raw >> 24;
        (index <= self.own_index || index == 0xFF).then(|| self.world.target_key(raw))
    }

    fn raw_of(&self, key: FormKey) -> u32 {
        self.world.target_raw(key).expect("key in the target's master table")
    }

    fn target(&self, key: FormKey) -> Option<Rec> {
        self.world.target_raw(key).and_then(|raw| self.world.target_record(raw))
    }

    fn own_key(&self, raw: u32) -> FormKey {
        FormKey { plugin: self.own, local: raw & OBJECT_ID }
    }

    fn parent_cell(&self, raw: u32) -> Option<u32> {
        self.world.group_path(raw).iter().rev().find(|g| g.kind == CELL_CHILDREN).map(|g| u32::from_le_bytes(g.label))
    }

    fn synthetic_edid(&self, workbench: &Rec, key: FormKey, suffix: &str) -> String {
        let base = editor_id(workbench).map(str::to_string).unwrap_or_else(|| format!("Workshop{:06X}", self.source_of(key).local & OBJECT_ID));
        format!("{base}_{suffix}")
    }

    fn synthetic_key(&mut self, workbench: FormKey, plugin: &str) -> FormKey {
        FormKey { plugin: self.world.intern(&format!("{plugin}_{:06X}", workbench.local & OBJECT_ID)), local: 1 }
    }

    fn source_of(&self, target: FormKey) -> FormKey {
        self.sources.get(&target).copied().unwrap_or(target)
    }

    fn workbench_identity(&self, workbench: FormKey) -> String {
        let source = self.source_of(workbench);
        form(self.world.name(source), source.local).to_string()
    }

    fn allocate_keyed(&mut self, source: FormKey, kind: &str, identity: impl std::fmt::Display) -> Result<FormKey, ConversionError> {
        self.world.allocate_keyed(source, &ConverterKey::new(kind, identity))
    }

    fn encode(&mut self, rec: Rec) -> Result<Rec, ConversionError> {
        self.world.encode_target_record(rec)
    }

    fn scan(&self, raw: u32, rec: &Rec) -> (Option<Candidate>, Vec<u32>, Option<NoCampBoundary>, bool) {
        let forms = &self.forms;
        let (mut class, mut no_camp, mut shelter_boundary) = (None, false, false);
        let (mut has_sandbox_link, mut has_build_area_edge) = (false, false);
        let mut buildable_link_targets = Vec::new();
        for s in &rec.subs {
            match &s.sig {
                b"NAME" => {
                    if let Some(base) = u32_at(&s.data, 0) {
                        let own_base = raw_is_own(base, self.own_index);
                        if base == forms.workbench_base.raw {
                            class = Some(WorkshopClass::Settlement);
                        } else if own_base && base & OBJECT_ID == SHELTER_CONTROL_PANEL_LOCAL {
                            class = Some(WorkshopClass::Shelter);
                        }
                        no_camp |= own_base && base & OBJECT_ID == NO_CAMP_ALLOWED_TRIGGER_LOCAL;
                        shelter_boundary |= own_base && base & OBJECT_ID == SHELTER_INTERIOR_WORKSHOP_AREA_LOCAL;
                    }
                }
                b"XLKR" => {
                    let keyword = u32_at(&s.data, 0);
                    has_sandbox_link |= keyword == Some(forms.link_sandbox.raw);
                    has_build_area_edge |= keyword == Some(forms.linked_build_area_edge.raw);
                    if keyword == Some(forms.linked_primitive.raw) {
                        buildable_link_targets.extend(u32_at(&s.data, 4));
                    }
                }
                _ => {}
            }
        }
        let key = self.own_key(raw);
        let boundary = no_camp
            .then(|| {
                let placement = placement(rec)?;
                let primitive = rec.first(b"XPRM")?;
                if u32_at(primitive, 28)? != PRIMITIVE_BOX_TYPE {
                    return None;
                }
                let half_extents = [f32_at(primitive, 0)?, f32_at(primitive, 4)?];
                if half_extents.iter().any(|e| !e.is_finite() || *e <= 0.0) {
                    return None;
                }
                Some(NoCampBoundary { key, raw, placement, half_extents, has_build_area_edge })
            })
            .flatten();
        (class.map(|class| Candidate { key, raw, has_sandbox_link, class }), buildable_link_targets, boundary, shelter_boundary)
    }

    /// The workbench's `WorkshopLinkCenter` marker and its base's bounds, else the workbench position, else the origin.
    fn boundary_shape(&self, workbench_raw: u32) -> BoundaryShape {
        let raw_shape = || {
            let workbench = self.world.target_record(workbench_raw)?;
            let workbench_placement = placement(&workbench);
            let Some(center_raw) = raw_linked_ref(&workbench, self.forms.link_center.raw) else {
                return workbench_placement.map(default_shape);
            };
            let center = self.world.target_record(center_raw)?;
            let Some(center_placement) = placement(&center) else {
                return workbench_placement.map(default_shape);
            };
            let bounds = center
                .first(b"NAME")
                .and_then(|d| u32_at(d, 0))
                .and_then(|base| self.world.target_record(base))
                .and_then(|base| raw_object_bounds(&base))
                .unwrap_or([DEFAULT_RADIUS, DEFAULT_RADIUS, MIN_VERTICAL_HALF_EXTENT]);
            Some(shape_from_placement(center_placement, bounds))
        };
        raw_shape().unwrap_or_else(|| default_shape(Placement::default()))
    }

    fn workbench_locations(&self) -> FxHashMap<FormKey, FormKey> {
        let mut map = FxHashMap::default();
        for raw in self.world.target_form_ids(b"LCTN") {
            let Some(location) = self.world.target_record(raw) else { continue };
            let location_key = self.world.target_key(raw);
            for s in location.subs.iter().filter(|s| s.sig == *b"LCSR" && s.data.len() % LCSR_ROW_STRIDE == 0) {
                for row in s.data.chunks_exact(LCSR_ROW_STRIDE) {
                    if u32_at(row, 0) == Some(self.forms.workshop_ref_type.raw)
                        && let Some(workbench) = u32_at(row, 4).and_then(|r| self.key_of_raw(r))
                    {
                        map.entry(workbench).or_insert(location_key);
                    }
                }
            }
        }
        eprintln!("[workshop_timing] workbench_location_map={}", map.len());
        map
    }

    /// FO76 workshop build boundaries are REGN polygons (`RDWK` marks the workshop region, `LNAM` names
    /// its LCTN, `RPLD` traces it), read from the source plugin (the target copy drops LNAM/RDWK) and keyed
    /// by the location's own-plugin key.
    fn workshop_regions(&self) -> FxHashMap<FormKey, WorkshopRegion> {
        let mut map: FxHashMap<FormKey, WorkshopRegion> = FxHashMap::default();
        let Some(source) = self.world.source.as_ref() else {
            eprintln!("[workshop_timing] workshop_regions=0 (no source handle)");
            return map;
        };
        for raw in source.form_ids(b"REGN") {
            let Some(rec) = source.read(*raw) else { continue };
            let Some((lnam, bounds)) = parse_workshop_region(&rec) else { continue };
            let region = map.entry(FormKey { plugin: self.own, local: lnam & OBJECT_ID }).or_insert_with(|| WorkshopRegion { bounds, polygons: Vec::new() });
            region.bounds = union_bounds(region.bounds, bounds);
            region.polygons.extend(parse_region_polygons(&rec));
        }
        eprintln!("[workshop_timing] workshop_regions={}", map.len());
        map
    }

    fn border_output(&mut self) -> Option<BorderOutput> {
        let mod_path = self.rules.mod_path.clone()?;
        let relative = workshop_border_mesh::TEMPLATE_RELATIVE_PATH;
        let template_path = match &self.rules.target_extracted_dir {
            Some(root) => root.join(relative),
            None => match self.world.target_asset(relative) {
                Ok(Some(path)) => path,
                Ok(None) => {
                    self.warn(format!("workshop_border_template_missing:{relative}"));
                    return None;
                }
                Err(err) => {
                    self.warn(format!("workshop_border_template_unreadable:{relative}:{err}"));
                    return None;
                }
            },
        };
        match nif_core_native::model::NifFile::load(template_path.clone()) {
            Ok(template) => Some(BorderOutput { template, meshes_dir: mod_path.join("data").join("Meshes") }),
            Err(err) => {
                self.warn(format!("workshop_border_template_unreadable:{}:{err}", template_path.display()));
                None
            }
        }
    }

    fn shelter_workbench_base(&mut self) -> Result<FormKey, ConversionError> {
        let edid = "Shelters_InteriorWorkshopWorkbench";
        let synthetic = self.world.intern(SYNTHETIC_SHELTER_WORKBENCH_SOURCE_PLUGIN);
        let key = self.allocate_keyed(FormKey { plugin: synthetic, local: SHELTER_CONTROL_PANEL_LOCAL }, "CONT.singleton", edid)?;
        if self.target(key).is_some() {
            return Ok(key);
        }
        let mut donor = self.target_or_master(self.forms.workbench_interior.key, "WorkshopWorkbenchInterior")?;
        let outdoor = self.target_or_master(self.forms.workbench_base.key, "WorkshopWorkbench")?;
        let panel_raw = (self.own_index << 24) | SHELTER_CONTROL_PANEL_LOCAL;
        let panel = self.world.target_record(panel_raw).ok_or_else(|| ConversionError::Missing(format!("record not found: {panel_raw:08X}")))?;
        donor.form_id = self.raw_of(key);
        if let Some(data) = donor.first_mut(b"EDID") {
            *data = zstring(edid);
        }
        copy_existing(&mut donor, &panel, &[b"OBND", b"MODL", b"MODT"]);
        // Shelters are outdoor workshops to FO4 but not settlements: the converted CAMP recipes are gated on
        // WorkshopWorkbenchTypeExterior, which the interior donor lacks.
        copy_existing(&mut donor, &outdoor, &[b"KSIZ", b"KWDA"]);
        let settlement = self.forms.workbench_type_settlement.key;
        let mut count = None;
        if let Some(kwda) = donor.first(b"KWDA") {
            let kept: Vec<u8> = kwda.chunks_exact(4).filter(|raw| self.world.target_key(u32_at(raw, 0).unwrap()) != settlement).flatten().copied().collect();
            count = Some((kept.len() / 4) as u32);
            *donor.first_mut(b"KWDA").unwrap() = kept;
        }
        if let (Some(count), Some(ksiz)) = (count, donor.first_mut(b"KSIZ")) {
            *ksiz = count.to_le_bytes().to_vec();
        }
        let donor = self.encode(donor)?;
        self.world.add(donor);
        self.added += 1;
        Ok(key)
    }

    fn target_or_master(&mut self, key: FormKey, what: &str) -> Result<Rec, ConversionError> {
        match self.target(key) {
            Some(rec) => Ok(rec),
            None => self.world.master_record_for_target(key).map_err(|_| ConversionError::Missing(format!("missing Fallout4.esm {what}"))),
        }
    }

    fn has_keyword(&self, rec: &Rec, keyword: FormKey) -> bool {
        rec.subs.iter().filter(|s| s.sig == *b"KWDA").any(|s| s.data.chunks_exact(4).any(|raw| self.world.target_key(u32_at(raw, 0).unwrap()) == keyword))
    }

    /// The FO4 workshop keyword set on a resolved workshop location (some converted locations miss it).
    fn ensure_location_keywords(&self, rec: &mut Rec, class: WorkshopClass) -> bool {
        let f = &self.forms;
        let (required, forbidden_locals): (Vec<Form>, Vec<u32>) = match class {
            WorkshopClass::Settlement => (vec![f.loc_type_settlement, f.loc_type_workshop, f.loc_type_workshop_settlement, f.loc_type_clearable], vec![]),
            WorkshopClass::Shelter => (vec![f.loc_type_clearable], vec![LOC_TYPE_SETTLEMENT_LOCAL, LOC_TYPE_WORKSHOP_LOCAL, LOC_TYPE_WORKSHOP_SETTLEMENT_LOCAL]),
        };
        let mut changed = false;
        let count;
        if let Some(index) = rec.subs.iter().position(|s| s.sig == *b"KWDA") {
            let data = &rec.subs[index].data;
            if data.len() % 4 != 0 {
                return false;
            }
            let mut items: Vec<u32> = data.chunks_exact(4).map(|raw| u32_at(raw, 0).unwrap()).collect();
            let before = items.len();
            items.retain(|raw| !forbidden_locals.contains(&(raw & OBJECT_ID)));
            changed |= items.len() != before;
            for keyword in &required {
                if !items.iter().any(|raw| self.world.target_key(*raw) == keyword.key) {
                    items.push(keyword.raw);
                    changed = true;
                }
            }
            count = items.len() as u32;
            rec.subs[index].data = items.iter().flat_map(|raw| raw.to_le_bytes()).collect();
        } else {
            let at = rec.subs.iter().position(|s| matches!(&s.sig, b"PNAM" | b"RNAM" | b"ANAM")).unwrap_or(rec.subs.len());
            rec.subs.insert(at, sub(b"KWDA", required.iter().flat_map(|k| k.raw.to_le_bytes()).collect()));
            count = required.len() as u32;
            changed = true;
        }
        if changed {
            let kwda = rec.subs.iter().position(|s| s.sig == *b"KWDA").expect("KWDA present after ensure");
            match rec.first_mut(b"KSIZ") {
                Some(ksiz) => *ksiz = count.to_le_bytes().to_vec(),
                None => rec.subs.insert(kwda, sub(b"KSIZ", count.to_le_bytes().to_vec())),
            }
        }
        changed
    }

    fn ensure_special_ref(&self, location: &mut Rec, workbench: FormKey, workbench_raw: u32, cell: FormKey, cell_raw: u32) -> bool {
        let ref_type = self.forms.workshop_ref_type.raw;
        if let Some(lcsr) = location.subs.iter_mut().find(|s| s.sig == *b"LCSR") {
            if lcsr.data.len() % LCSR_ROW_STRIDE != 0 {
                return false;
            }
            if lcsr.data.chunks_exact(LCSR_ROW_STRIDE).any(|row| u32_at(row, 0) == Some(ref_type) && u32_at(row, 4) == Some(workbench_raw)) {
                return false;
            }
            lcsr.data.extend(lcsr_row(ref_type, workbench_raw, cell_raw, (i16::MAX, i16::MAX)));
            return true;
        }
        let at = location.subs.iter().position(|s| matches!(&s.sig, b"KSIZ" | b"KWDA" | b"PNAM")).unwrap_or(location.subs.len());
        location.subs.insert(at, sub(b"LCSR", lcsr_row(ref_type, self.raw_of(workbench), self.raw_of(cell), (i16::MAX, i16::MAX))));
        true
    }

    fn strip_boss_at_location(&self, location_key: FormKey, class: WorkshopClass) -> PlannedLocation {
        let mut planned = PlannedLocation::default();
        let Some(mut location) = self.target(location_key) else { return planned };
        let mut changed = strip_boss_refs(&mut location, self.forms.boss_ref_type.raw);
        changed |= self.ensure_location_keywords(&mut location, class);
        if changed {
            planned.location_replace = Some(location);
        }
        planned
    }

    #[allow(clippy::too_many_arguments)]
    fn plan_location(
        &mut self,
        cell_raw: u32,
        workbench: &Rec,
        workbench_key: FormKey,
        workbench_raw: u32,
        class: WorkshopClass,
        shape: BoundaryShape,
        planned_cell_xlcn: &mut FxHashMap<u32, FormKey>,
    ) -> Result<PlannedLocation, ConversionError> {
        let mut planned = PlannedLocation::default();
        let cell_key = self.key_of_raw(cell_raw).ok_or_else(|| ConversionError::InvalidData(format!("invalid parent cell FormID {cell_raw:08X} for {} target masters", self.own_index)))?;
        let mut cell = self.target(cell_key).ok_or_else(|| ConversionError::Missing(format!("record not found: {cell_raw:08X}")))?;
        let stamped = cell.first(b"XLCN").and_then(|d| u32_at(d, 0)).filter(|raw| *raw != 0).map(|raw| self.world.target_key(raw));
        // A cell stamped by an earlier candidate in this pass isn't visible in the target yet.
        let current = stamped.or_else(|| planned_cell_xlcn.get(&cell_raw).copied());
        if let Some(location_key) = current {
            if let Some(mut location) = self.target(location_key) {
                if class == WorkshopClass::Shelter {
                    let mut changed = strip_boss_refs(&mut location, self.forms.boss_ref_type.raw);
                    changed |= self.ensure_location_keywords(&mut location, class);
                    changed |= self.ensure_special_ref(&mut location, workbench_key, workbench_raw, cell_key, cell_raw);
                    if changed {
                        planned.location_replace = Some(location);
                    }
                    return Ok(planned);
                }
                if self.has_keyword(&location, self.forms.loc_type_workshop.key) {
                    if strip_boss_refs(&mut location, self.forms.boss_ref_type.raw) {
                        planned.location_replace = Some(location);
                    }
                    return Ok(planned);
                }
            } else if stamped.is_none() {
                // Planned-but-not-yet-added location: nothing to change.
                return Ok(planned);
            }
        }

        let location_edid = self.synthetic_edid(workbench, workbench_key, "WorkshopLocation");
        let source = self.synthetic_key(workbench_key, SYNTHETIC_LOCATION_SOURCE_PLUGIN);
        let location_key = self.allocate_keyed(source, "LCTN.workshop", self.workbench_identity(workbench_key))?;
        let shelter = class == WorkshopClass::Shelter;
        let grid = if shelter { (i16::MAX, i16::MAX) } else { (0, 0) };
        let f = &self.forms;
        let keywords = match class {
            WorkshopClass::Settlement => vec![f.loc_type_settlement, f.loc_type_workshop, f.loc_type_workshop_settlement, f.loc_type_clearable],
            WorkshopClass::Shelter => vec![f.loc_type_clearable],
        };
        let mut subs = vec![sub(b"EDID", zstring(&location_edid))];
        if shelter {
            subs.push(sub(b"LCSR", lcsr_row(f.workshop_ref_type.raw, self.raw_of(workbench_key), self.raw_of(cell_key), grid)));
        }
        subs.push(sub(b"KSIZ", (keywords.len() as u32).to_le_bytes().to_vec()));
        subs.push(sub(b"KWDA", keywords.iter().flat_map(|k| k.raw.to_le_bytes()).collect()));
        if let Some(parent) = current {
            subs.push(sub(b"PNAM", self.raw_of(parent).to_le_bytes().to_vec()));
        }
        subs.push(sub(b"RNAM", shape.bounds[0].max(shape.bounds[1]).to_le_bytes().to_vec()));
        subs.push(sub(b"ANAM", 1.0f32.to_le_bytes().to_vec()));
        let location = new_rec(b"LCTN", self.raw_of(location_key), 0, subs);
        if self.target(location_key).is_some() {
            planned.location_replace = Some(location);
        } else {
            planned.location_add = Some(location);
            planned.records_added = 1;
        }
        // Only shelters stamp XLCN: a grid-less cell (for FO76 sources the shared worldspace persistent cell
        // holding every workbench) never gets one.
        if shelter && set_first(&mut cell, b"XLCN", self.raw_of(location_key).to_le_bytes().to_vec()) {
            planned_cell_xlcn.insert(cell_raw, location_key);
            planned.cell_replace = Some(cell);
        }
        Ok(planned)
    }

    fn plan_border(&mut self, output: &BorderOutput, workbench: &Rec, workbench_key: FormKey, region: &WorkshopRegion, edge_shape: BoundaryShape) -> Result<Option<Border>, ConversionError> {
        let warn_objid = workbench_key.local & OBJECT_ID;
        let half_height = edge_shape.bounds[2];
        let origin = [edge_shape.placement.position[0], edge_shape.placement.position[1], edge_shape.placement.position[2] - half_height * 0.5];
        let Some(geometry) = workshop_border_mesh::border_geometry(&region.polygons, origin, half_height) else {
            self.warn(format!("workshop_border_no_geometry:{warn_objid:06X}"));
            return Ok(None);
        };
        let edid = self.synthetic_edid(workbench, workbench_key, "Border");
        let mesh_path = output.meshes_dir.join("Workshop").join("Borders").join(format!("{edid}.nif"));
        if let Err(err) = workshop_border_mesh::write_border_nif(&output.template, &geometry, &edid, &mesh_path) {
            self.warn(format!("workshop_border_mesh_failed:{warn_objid:06X}:{err}"));
            return Ok(None);
        }
        let Some((min, max)) = geometry.bounds() else { return Ok(None) };
        let identity = self.workbench_identity(workbench_key);
        let source = self.synthetic_key(workbench_key, SYNTHETIC_BORDER_SOURCE_PLUGIN);
        let base_key = self.allocate_keyed(source, "STAT.workshop_border", &identity)?;
        let ref_edid = self.synthetic_edid(workbench, workbench_key, "BorderRef");
        let source = self.synthetic_key(workbench_key, SYNTHETIC_BORDER_REF_SOURCE_PLUGIN);
        let ref_key = self.allocate_keyed(source, "REFR.workshop_area", format!("{identity}|border"))?;
        let to_i16 = |value: f32| value.clamp(i16::MIN as f32, i16::MAX as f32) as i16;
        let obnd = min.map(|v| to_i16(v.floor())).into_iter().chain(max.map(|v| to_i16(v.ceil()))).flat_map(i16::to_le_bytes).collect();
        let dnam = [90.0f32.to_le_bytes(), [0; 4], 1.0f32.to_le_bytes(), 1.0f32.to_le_bytes()].concat();
        // Matches vanilla `WorkshopBorderSanctuary01`: OBND, MODL and a 90-degree DNAM with no material.
        let base = new_rec(
            b"STAT",
            self.raw_of(base_key),
            0,
            vec![sub(b"EDID", zstring(&edid)), sub(b"OBND", obnd), sub(b"MODL", zstring(&format!("{BORDER_MESH_DIR}\\{edid}.nif"))), sub(b"DNAM", dnam)],
        );
        // Same shape as vanilla Sanctuary's border reference: persistent, initially disabled, edge-linked.
        let reference = new_rec(
            b"REFR",
            self.raw_of(ref_key),
            FLAG_PERSISTENT | FLAG_INITIALLY_DISABLED,
            vec![
                sub(b"EDID", zstring(&ref_edid)),
                sub(b"NAME", self.raw_of(base_key).to_le_bytes().to_vec()),
                link(self.forms.linked_build_area_edge.raw, self.raw_of(workbench_key)),
                sub(b"DATA", placement_data(Placement { position: origin, rotation: [0.0; 3] })),
            ],
        );
        Ok(Some(Border { base, reference }))
    }

    fn trigger(&self, key: FormKey, edid: &str, shape: BoundaryShape, link_to: Option<(u32, u32)>) -> Rec {
        let mut subs = vec![sub(b"EDID", zstring(edid)), sub(b"NAME", self.forms.trigger_base.raw.to_le_bytes().to_vec())];
        if let Some((keyword, target)) = link_to {
            subs.push(link(keyword, target));
        }
        let primitive = shape.bounds.into_iter().chain([0.8, 0.298_039_23, 0.2, 0.3]).flat_map(f32::to_le_bytes).chain(PRIMITIVE_BOX_TYPE.to_le_bytes()).collect();
        subs.push(sub(b"XPRM", primitive));
        subs.push(sub(b"DATA", placement_data(shape.placement)));
        new_rec(b"REFR", self.raw_of(key), FLAG_PERSISTENT, subs)
    }

    fn add_cell_child(&mut self, cell: u32, rec: Rec) -> Result<(), ConversionError> {
        let rec = self.encode(rec)?;
        let mut path = self.world.group_path(cell).to_vec();
        path.push(GroupKey { label: cell.to_le_bytes(), kind: CELL_CHILDREN });
        path.push(GroupKey { label: cell.to_le_bytes(), kind: PERSISTENT_CHILDREN });
        self.world.add_in_group(rec, path);
        Ok(())
    }

    fn all(&mut self) -> Result<(), ConversionError> {
        let all_ids: Vec<u32> = self.world.target.all_form_ids().map(|raw| raw & OBJECT_ID).filter(|id| *id != 0).collect();
        self.world.reserve(all_ids);
        self.sources = crate::target_sources(self.world);
        let started = std::time::Instant::now();
        let mut candidates = Vec::new();
        let mut buildable_link_targets = FxHashSet::default();
        let mut no_camp_boundaries = Vec::new();
        let mut shelter_boundaries = Vec::new();
        for raw in self.world.target_form_ids(b"REFR") {
            if !raw_is_own(raw, self.own_index) {
                continue;
            }
            let Some(rec) = self.world.target_record(raw) else { continue };
            let (candidate, links, boundary, shelter_boundary) = self.scan(raw, &rec);
            candidates.extend(candidate);
            buildable_link_targets.extend(links);
            no_camp_boundaries.extend(boundary);
            if shelter_boundary {
                shelter_boundaries.push(raw);
            }
        }
        let shelter_base = if candidates.iter().any(|c| c.class == WorkshopClass::Shelter) { Some(self.shelter_workbench_base()?) } else { None };
        let workbench_locations = if candidates.is_empty() { FxHashMap::default() } else { self.workbench_locations() };
        let regions = if workbench_locations.is_empty() { FxHashMap::default() } else { self.workshop_regions() };
        eprintln!("[workshop_timing] collect candidates={} elapsed_ms={}", candidates.len(), started.elapsed().as_millis());
        let border_output = self.border_output();

        let mut shelter_workbenches_by_cell: FxHashMap<u32, FormKey> = FxHashMap::default();
        for candidate in candidates.iter().filter(|c| c.class == WorkshopClass::Shelter) {
            if let Some(cell) = self.parent_cell(candidate.raw) {
                shelter_workbenches_by_cell.entry(cell).or_insert(candidate.key);
            }
        }
        let mut shelter_boundary_cells = FxHashSet::default();
        let mut shelter_boundary_records = Vec::new();
        for raw in shelter_boundaries {
            let Some(cell) = self.parent_cell(raw) else { continue };
            let Some(workbench) = shelter_workbenches_by_cell.get(&cell).copied() else {
                self.warn(format!("shelter_boundary_missing_workbench:{:06X}", raw & OBJECT_ID));
                continue;
            };
            shelter_boundary_cells.insert(cell);
            let mut rec = self.world.target_record(raw).ok_or_else(|| ConversionError::Missing(format!("record not found: {raw:08X}")))?;
            rec.subs.push(link(self.forms.linked_primitive.raw, self.raw_of(workbench)));
            shelter_boundary_records.push(rec);
        }
        let mut missing: Vec<u32> = shelter_workbenches_by_cell.iter().filter(|(cell, _)| !shelter_boundary_cells.contains(*cell)).map(|(_, w)| w.local & OBJECT_ID).collect();
        missing.sort_unstable();
        for objid in missing {
            self.warn(format!("shelter_workbench_missing_boundaries:{objid:06X}"));
        }

        let mut plans = Vec::with_capacity(candidates.len());
        let mut planned_cell_xlcn = FxHashMap::default();
        for candidate in candidates {
            let Some(cell) = self.parent_cell(candidate.raw) else {
                self.warn(format!("workshop_boundary_missing_parent_cell:{:06X}", candidate.key.local & OBJECT_ID));
                continue;
            };
            let mut workbench = self.world.target_record(candidate.raw).ok_or_else(|| ConversionError::Missing(format!("record not found: {:08X}", candidate.raw)))?;
            let shape = self.boundary_shape(candidate.raw);
            let region = workbench_locations.get(&candidate.key).and_then(|location| regions.get(location));
            let edge_shape = region.map(|region| shape_from_region(region.bounds, shape));
            let shape = edge_shape.unwrap_or(shape);
            let mut workbench_changed = false;
            if candidate.class == WorkshopClass::Shelter {
                let base = shelter_base.expect("shelter base materialized");
                workbench_changed |= set_first(&mut workbench, b"NAME", self.raw_of(base).to_le_bytes().to_vec());
            }
            workbench_changed |= ensure_workshop_script(&mut workbench, candidate.class);
            let border = match (border_output.as_ref(), region, edge_shape) {
                (Some(output), Some(region), Some(edge_shape)) if candidate.class != WorkshopClass::Shelter => {
                    self.plan_border(output, &workbench, candidate.key, region, edge_shape)?
                }
                _ => None,
            };
            let location = match workbench_locations.get(&candidate.key) {
                Some(location) => self.strip_boss_at_location(*location, candidate.class),
                None => self.plan_location(cell, &workbench, candidate.key, candidate.raw, candidate.class, shape, &mut planned_cell_xlcn)?,
            };
            self.added += location.records_added;
            let triggers = if candidate.class == WorkshopClass::Shelter || candidate.has_sandbox_link || buildable_link_targets.contains(&candidate.raw) {
                None
            } else {
                let sandbox_edid = self.synthetic_edid(&workbench, candidate.key, "WorkshopSandboxArea");
                let buildable_edid = self.synthetic_edid(&workbench, candidate.key, "WorkshopBuildableArea");
                let identity = self.workbench_identity(candidate.key);
                let source = self.synthetic_key(candidate.key, SYNTHETIC_SANDBOX_SOURCE_PLUGIN);
                let sandbox_key = self.allocate_keyed(source, "REFR.workshop_area", format!("{identity}|sandbox"))?;
                let source = self.synthetic_key(candidate.key, SYNTHETIC_BUILDABLE_SOURCE_PLUGIN);
                let buildable_key = self.allocate_keyed(source, "REFR.workshop_area", format!("{identity}|buildable"))?;
                let sandbox = self.trigger(sandbox_key, &sandbox_edid, shape, None);
                // Persistent like vanilla single-trigger workshops: the FO76 workbench lives in the
                // worldspace persistent cell, where a non-persistent child never attaches at runtime.
                let buildable = self.trigger(buildable_key, &buildable_edid, shape, Some((self.forms.linked_primitive.raw, self.raw_of(candidate.key))));
                Some((sandbox, buildable, self.raw_of(sandbox_key)))
            };
            plans.push(Plan { cell, workbench, workbench_key: candidate.key, edge_shape, workbench_changed, triggers, location, border });
        }

        let edge_shapes: Vec<(FormKey, BoundaryShape)> = plans.iter().filter_map(|p| p.edge_shape.map(|s| (p.workbench_key, s))).collect();
        let assignments: FxHashMap<FormKey, FormKey> = assign_no_camp_boundaries(&no_camp_boundaries, &edge_shapes).into_iter().collect();
        let mut batch = Vec::new();
        for boundary in &no_camp_boundaries {
            // An assigned box gains the edge link; an unassigned one is left as it is.
            if let Some(workshop) = assignments.get(&boundary.key) {
                let mut rec = self.world.target_record(boundary.raw).ok_or_else(|| ConversionError::Missing(format!("record not found: {:08X}", boundary.raw)))?;
                rec.subs.push(link(self.forms.linked_build_area_edge.raw, self.raw_of(*workshop)));
                batch.push(rec);
            }
        }
        eprintln!("[workshop_timing] no_camp_boundaries={} linked_edges={} edge_records_changed={}", no_camp_boundaries.len(), assignments.len(), batch.len());
        batch.extend(shelter_boundary_records);

        for plan in &plans {
            if let Some(border) = &plan.border {
                let base = self.encode(border.base.clone())?;
                self.world.add(base);
            }
        }
        for mut plan in plans {
            if let Some(location) = plan.location.location_add {
                let location = self.encode(location)?;
                self.world.add(location);
            }
            batch.extend(plan.location.location_replace);
            batch.extend(plan.location.cell_replace);
            if let Some(border) = plan.border {
                self.add_cell_child(plan.cell, border.reference)?;
                self.added += 2;
            }
            if let Some((sandbox, buildable, sandbox_raw)) = plan.triggers {
                self.add_cell_child(plan.cell, sandbox)?;
                self.add_cell_child(plan.cell, buildable)?;
                plan.workbench.subs.push(link(self.forms.link_sandbox.raw, sandbox_raw));
                plan.workbench_changed = true;
                self.added += 2;
            }
            if plan.workbench_changed {
                batch.push(plan.workbench);
            }
        }
        let changed = batch.len();
        for rec in batch {
            let rec = self.encode(rec)?;
            self.world.commit(vec![rec]);
        }
        self.report.changed(FACTORY.name, changed);
        Ok(())
    }
}


impl RuleSet for Rules {
    fn run(&self, world: &mut World<'_>) -> Report {
        let Some(forms) = Forms::of(world) else { return Report::default() };
        let own = world.plugin_id(&world.target.name.clone()).expect("target name interned");
        let own_index = world.target.own_index();
        let mut run = Run { rules: self, world, report: Report::default(), forms, own, own_index, added: 0, sources: FxHashMap::default() };
        if let Err(error) = run.all() {
            run.report.fail(FACTORY.name, error.to_string());
        }
        let added = run.added;
        run.report.added(FACTORY.name, added);
        run.report
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn boundary(local: u32, position: [f32; 2], half_extents: [f32; 2]) -> NoCampBoundary {
        NoCampBoundary {
            key: FormKey { plugin: 1, local },
            raw: local,
            placement: Placement { position: [position[0], position[1], 0.0], rotation: [0.0; 3] },
            half_extents,
            has_build_area_edge: false,
        }
    }

    /// Ids come from the workbench's source identity: a record allocated ahead of them changes none.
    #[test]
    fn workshop_records_take_keyed_ids_from_the_source_workbench() {
        use conv_core::converter_ids::{ConverterIds, Registry};
        use conv_core::plugin::Plugin;
        use conv_core::mapper::MapperTable;
        let run_ids = |registry: Registry, extra: bool| {
            let target = Plugin::from_records("Out.esm", &["Fallout4.esm"], &[]).unwrap();
            let table = MapperTable { next_object_id: registry.cursor_start("Out.esm"), floor: 0x800, ..MapperTable::default() };
            let mut world = World::new(target, Vec::new(), None).with_mapper(&table).with_converter_ids(ConverterIds::new(std::sync::Arc::new(registry)));
            let (source_plugin, own) = (world.intern("SeventySix.esm"), world.intern("Out.esm"));
            let forms = Forms::of(&world).unwrap();
            let workbench = FormKey { plugin: own, local: 0x2000 };
            world.add_mapping(FormKey { plugin: source_plugin, local: 0x1234 }, workbench);
            if extra {
                world.allocate();
            }
            let rules = Rules { mod_path: None, target_extracted_dir: None };
            let mut run = Run { rules: &rules, world: &mut world, report: Report::default(), forms, own, own_index: 1, added: 0, sources: FxHashMap::default() };
            run.sources.insert(workbench, FormKey { plugin: source_plugin, local: 0x1234 });
            assert_eq!(run.workbench_identity(workbench), "seventysix.esm:001234");
            let identity = run.workbench_identity(workbench);
            let synthetic = run.synthetic_key(workbench, SYNTHETIC_LOCATION_SOURCE_PLUGIN);
            let location = run.allocate_keyed(synthetic, "LCTN.workshop", &identity).unwrap().local;
            let synthetic = run.synthetic_key(workbench, SYNTHETIC_SANDBOX_SOURCE_PLUGIN);
            let sandbox = run.allocate_keyed(synthetic, "REFR.workshop_area", format!("{identity}|sandbox")).unwrap().local;
            drop(run);
            ([location, sandbox], world.into_output().converter_ids)
        };
        let (first, entries) = run_ids(Registry::default(), false);
        assert_eq!(entries.len(), 2);
        assert_eq!(run_ids(Registry::default(), false).0, first);
        assert_eq!(run_ids(Registry::from_entries(entries).unwrap(), true).0, first, "an allocation ahead of the keys cannot move them");
    }

    #[test]
    fn the_smallest_crossing_box_is_the_workshop_edge() {
        let workshop = BoundaryShape { placement: Placement::default(), bounds: [1000.0, 1000.0, 2048.0] };
        let inside = boundary(1, [0.0, 0.0], [100.0, 100.0]);
        let large = boundary(2, [500.0, 0.0], [2000.0, 2000.0]);
        let small = boundary(3, [900.0, 0.0], [300.0, 300.0]);
        let assignments = assign_no_camp_boundaries(&[inside, large, small], &[(FormKey { plugin: 0, local: 9 }, workshop)]);
        assert_eq!(assignments, [(small.key, FormKey { plugin: 0, local: 9 })]);
    }

    #[test]
    fn region_bounds_need_workshop_data_and_three_points() {
        let rpld = |points: &[[f32; 2]]| sub(b"RPLD", points.iter().flatten().flat_map(|v| v.to_le_bytes()).collect());
        let mut rec = new_rec(b"REGN", 1, 0, vec![sub(b"RDWK", vec![]), sub(b"LNAM", 0x0700_1234u32.to_le_bytes().to_vec()), rpld(&[[0.0, 0.0], [10.0, 0.0], [10.0, 20.0]])]);
        let (lnam, bounds) = parse_workshop_region(&rec).unwrap();
        assert_eq!(lnam, 0x0700_1234);
        assert_eq!(bounds, RegionBounds { center: [5.0, 10.0], half_extents: [5.0, 10.0] });
        rec.subs.remove(0);
        assert!(parse_workshop_region(&rec).is_none());
    }

    #[test]
    fn boss_rows_are_stripped_and_an_empty_lcsr_dropped() {
        let boss = 0x0000_3956;
        let mut rec = new_rec(b"LCTN", 1, 0, vec![sub(b"LCSR", lcsr_row(boss, 2, 3, (0, 0)))]);
        assert!(strip_boss_refs(&mut rec, boss));
        assert!(!rec.has(b"LCSR"));
        let mut kept = new_rec(b"LCTN", 1, 0, vec![sub(b"LCSR", [lcsr_row(5, 2, 3, (0, 0)), lcsr_row(boss, 2, 3, (0, 0))].concat())]);
        assert!(strip_boss_refs(&mut kept, boss));
        assert_eq!(kept.first(b"LCSR").unwrap(), lcsr_row(5, 2, 3, (0, 0)));
    }

    #[test]
    fn workshop_script_is_inserted_after_the_editor_id_once() {
        let mut rec = new_rec(b"REFR", 1, 0, vec![sub(b"EDID", zstring("Bench")), sub(b"NAME", vec![0; 4])]);
        assert!(ensure_workshop_script(&mut rec, WorkshopClass::Settlement));
        assert_eq!(rec.subs[1].sig, *b"VMAD");
        assert!(!ensure_workshop_script(&mut rec, WorkshopClass::Settlement));
        let vmad = Vmad::parse(&rec.subs[1].data, (conv_codecs::Game::Fo4, *b"REFR")).unwrap();
        assert_eq!(vmad.scripts[0].properties.len(), 6);
    }
}
