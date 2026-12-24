//! "Rebuild Projected NAVI" (FO76, Skyrim SE, FNV/FO3 → FO4). Finalizes the portal links of every target
//! NAVM ([`finalize`]), stamps FO4's NVNM version and pathing-cell markers, then rebuilds the one
//! top-level NAVI from the finalized navmeshes: from the source NAVI's NVMI rows remapped through the run
//! mapper (FO76 with mappings), else from the target NAVMs alone. NVMI rows of navmeshes a
//! recentred interior moved follow it (`WorldState::navmesh_offsets`).

use conv_core::error::ConversionError;
pub mod finalize;
pub mod nvmi;

use std::collections::{BTreeSet, HashMap, HashSet};

use conv_core::engine::{Report, RuleFactory, RuleSet, RunContext};
use conv_core::plugin::{Plugin, Rec, Sub};
use conv_core::converter_ids::ConverterKey;
use conv_core::world::{FormKey, World};

const SYNTHETIC_NAVI_PLUGIN: &str = "__navi_fallback__";
use rustc_hash::FxHashMap;

use finalize::{NavmeshFinalizeStats, finalize_navmesh_links_with_stats, rewrite_finalized_nvnm_portal_payload_with_door_refs, target_worldspace_portal_snapshots};
use nvmi::{
    DEFAULT_SYNTHETIC_OBJECT_ID, FO4_CANONICAL_NAVI_FORM_ID, FO4_PATHING_CELL_CRC_HASH, NaviRebuildStats, NavmeshInfoInput,
    NavmeshParent, encode_nvmi, merge_navi_stats, parse_nvnm_for_navi, remap_source_nvmi_for_projected_navi,
};

pub const FACTORY: RuleFactory = RuleFactory { name: "rebuild_projected_navi", build };

#[derive(Clone, Copy, PartialEq, Eq)]
enum Source {
    Fo76,
    LegacyFallout,
    Other,
}

fn build(run: &RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    let source = match run.source_game.to_ascii_lowercase().as_str() {
        "fo76" => Source::Fo76,
        "fnv" | "fo3" => Source::LegacyFallout,
        // Skyrim's masters and Creations each carry a NAVI of their own rows only, and the merged source keeps the last one.
        "skyrimse" | "oblivion" => Source::Other,
        _ => return Ok(None),
    };
    Ok(run.target_game.eq_ignore_ascii_case("fo4").then(|| Box::new(Rules { source }) as Box<dyn RuleSet>))
}

struct Rules {
    source: Source,
}

impl RuleSet for Rules {
    fn run(&self, world: &mut World<'_>) -> Report {
        let mut report = Report::default();
        if let Err(error) = rebuild(world, self.source, &mut report) {
            report.fail(FACTORY.name, format!("rebuild_projected_navi:{error}"));
        }
        report
    }
}

/// Raw source → target FormIDs of the run mapper, each side numbered in its plugin's master table (an
/// unknown plugin as the plugin's own). Mappings of the source plugin's own records win a collision.
fn raw_mappings(world: &World<'_>, source: &Plugin) -> HashMap<u32, u32> {
    let raw = |name: &str, local: u32, plugin: &Plugin| -> u32 {
        let object_id = local & 0x00FF_FFFF;
        if object_id == 0 {
            return 0;
        }
        let index = plugin.masters.iter().position(|m| m.eq_ignore_ascii_case(name)).unwrap_or(plugin.masters.len());
        ((index as u32) << 24) | object_id
    };
    let mut pairs: Vec<(bool, u32, u32)> = world
        .mappings()
        .filter_map(|(s, t)| {
            let (source_raw, target_raw) = (raw(world.name(s), s.local, source), raw(world.name(t), t.local, &world.target));
            (source_raw != 0 && target_raw != 0).then(|| (world.name(s).eq_ignore_ascii_case(&source.name), source_raw, target_raw))
        })
        .collect();
    pairs.sort_unstable();
    pairs.into_iter().map(|(_, s, t)| (s, t)).collect()
}

fn first_nvnm(rec: &Rec) -> Option<&[u8]> {
    rec.first(b"NVNM")
}

fn rebuild(world: &mut World<'_>, source_kind: Source, report: &mut Report) -> Result<(), ConversionError> {
    let navm_ids = world.target_form_ids(b"NAVM");
    let mut touched: HashSet<u32> = HashSet::new();

    let (finalized, finalize_stats) = {
        let snapshots = target_worldspace_portal_snapshots(world, &navm_ids)?;
        let (finalized, stats) = finalize_navmesh_links_with_stats(&snapshots)?;
        if source_kind == Source::LegacyFallout && !snapshots.is_empty() {
            report_legacy_links_not_carried(&snapshots, &finalized, report);
        }
        (finalized, stats)
    };
    let mut navms: Vec<Rec> = navm_ids.iter().filter_map(|id| world.target_record(*id)).collect();
    if !finalized.is_empty() {
        let own_index = world.target.own_index();
        let valid_door_refs: HashSet<u32> = world.target_form_ids(b"REFR").into_iter().collect();
        for rec in &mut navms {
            let form_id = rec.form_id;
            for sub in &mut rec.subs {
                if &sub.sig != b"NVNM" || sub.data.is_empty() {
                    continue;
                }
                let Some(payload) = finalized.get(&form_id) else { continue };
                if let Some(data) = rewrite_finalized_nvnm_portal_payload_with_door_refs(&sub.data, payload, own_index, &valid_door_refs)? {
                    sub.data = data;
                    touched.insert(form_id);
                }
                break;
            }
        }
    }
    drop(finalized);

    let mappings = match (&world.source, source_kind) {
        (Some(source), Source::Fo76) => raw_mappings(world, source),
        _ => HashMap::new(),
    };
    let source_navi = match source_kind {
        Source::Fo76 if !mappings.is_empty() => source_navi(world),
        _ => None,
    };
    normalize_fo4_navmesh_versions(&mut navms, &mut touched)?;

    let mut stats = NaviRebuildStats::default();
    let navi = match source_navi {
        Some(source_navi) => navi_from_source(world, &navms, &source_navi, &mappings, &mut stats),
        None => navi_from_target(world, &navms, &mut stats),
    };
    let changed: Vec<Rec> = navms.into_iter().filter(|rec| touched.contains(&rec.form_id)).collect();
    report.changed(FACTORY.name, changed.len());
    world.commit(changed);

    if let Some(mut navi) = navi {
        // The FO76 source rebuild copies each NVMI's location and island geometry from the source.
        if source_kind == Source::Fo76 && !mappings.is_empty() && !world.state.navmesh_offsets.is_empty() {
            let shifted = shift_navi_navmesh_infos(&mut navi, world.target.own_index(), &world.state.navmesh_offsets)?;
            report.diagnostic(FACTORY.name, format!("[interior_recentre] navi_entries_shifted={shifted}"));
        }
        write_navi(world, navi, &mut stats)?;
    }
    apply_finalize_stats(&mut stats, finalize_stats);
    report.added(FACTORY.name, (stats.records_added + stats.records_replaced) as usize);
    report.message(FACTORY.name, stats_line(&stats));
    Ok(())
}

/// Reports the FNV/FO3 cross-navmesh links finalization does not carry: the source links triangles across
/// navmeshes at offset and T-junction edges, the finalizer only whole boundary edges whose ends coincide or
/// meet inside the CK's portal distances. Borders the legacy lowering (`conversion::legacy_fallout_navmesh`)
/// could not re-tessellate that close are not written.
fn report_legacy_links_not_carried(snapshots: &HashMap<u32, finalize::NvnmPortalSnapshot>, finalized: &HashMap<u32, finalize::NvnmFinalizedPayload>, report: &mut Report) {
    let source: usize = snapshots.values().map(|s| s.edge_link_count()).sum();
    let written: usize = finalized.values().map(|f| f.edge_link_count()).sum();
    let fewer = snapshots.iter().filter(|(id, s)| finalized.get(*id).map_or(0, |f| f.edge_link_count()) < s.edge_link_count()).count();
    report.warn(
        FACTORY.name,
        format!("legacy_fallout_navmesh_links: source edge links {source}, FO4 edge links {written} (matching boundary edges only); {fewer} navmeshes keep fewer links than their source"),
    );
}

fn source_navi(world: &World<'_>) -> Option<Rec> {
    let source = world.source.as_ref()?;
    source.form_ids(b"NAVI").first().and_then(|id| source.read(*id))
}

/// Rejects NVNM that is not FO4 layout, then stamps FO4's version (15) and pathing-cell CRC on every NVNM.
fn normalize_fo4_navmesh_versions(navms: &mut [Rec], touched: &mut HashSet<u32>) -> Result<(), ConversionError> {
    let mut errors = Vec::new();
    for rec in navms.iter() {
        let Some(nvnm) = first_nvnm(rec) else { continue };
        if nvnm.is_empty() {
            continue;
        }
        if nvnm.len() < 8 {
            errors.push(format!("NAVM {:08X} NVNM has {} bytes; FO4 markers require 8", rec.form_id, nvnm.len()));
            continue;
        }
        let version = u32::from_le_bytes(nvnm[0..4].try_into().unwrap());
        if version == 15 {
            continue;
        }
        let mut normalized = nvnm.to_vec();
        normalized[0..4].copy_from_slice(&15u32.to_le_bytes());
        if let Err(error) = esp_authoring_core::nvnm::parse_nvnm(&normalized) {
            errors.push(format!("NAVM {:08X} NVNM version {}: {}", rec.form_id, version, error));
        }
    }
    if !errors.is_empty() {
        errors.sort();
        return Err(ConversionError::InvalidData(format!("finalized target NAVM contains non-normalizable NVNM: {}", errors.join("; "))));
    }
    for rec in navms.iter_mut() {
        for sub in &mut rec.subs {
            if &sub.sig != b"NVNM" || sub.data.len() < 8 {
                continue;
            }
            let version = u32::from_le_bytes(sub.data[0..4].try_into().unwrap());
            let crc = u32::from_le_bytes(sub.data[4..8].try_into().unwrap());
            if version == 15 && crc == FO4_PATHING_CELL_CRC_HASH {
                continue;
            }
            sub.data[0..4].copy_from_slice(&15u32.to_le_bytes());
            sub.data[4..8].copy_from_slice(&FO4_PATHING_CELL_CRC_HASH.to_le_bytes());
            touched.insert(rec.form_id);
        }
    }
    Ok(())
}

fn navmesh_parent(rec: &Rec) -> Result<Option<NavmeshParent>, ConversionError> {
    let Some(nvnm) = first_nvnm(rec) else { return Ok(None) };
    if nvnm.is_empty() {
        return Ok(None);
    }
    if nvnm.len() < 16 {
        return Err(ConversionError::InvalidData(format!("NAVM {:08X} NVNM payload is {} bytes; expected at least 16", rec.form_id, nvnm.len())));
    }
    let world_form_id = u32::from_le_bytes([nvnm[8], nvnm[9], nvnm[10], nvnm[11]]);
    if world_form_id == 0 {
        let cell_form_id = u32::from_le_bytes([nvnm[12], nvnm[13], nvnm[14], nvnm[15]]);
        return Ok((cell_form_id != 0).then_some(NavmeshParent::Interior { cell_form_id }));
    }
    let y = i16::from_le_bytes([nvnm[12], nvnm[13]]);
    let x = i16::from_le_bytes([nvnm[14], nvnm[15]]);
    Ok(Some(NavmeshParent::Exterior { world_form_id, x, y }))
}

fn navi_from_target(world: &World<'_>, navms: &[Rec], stats: &mut NaviRebuildStats) -> Option<Rec> {
    let navmesh_ids: HashSet<u32> = navms.iter().map(|r| r.form_id).collect();
    if navmesh_ids.is_empty() {
        return None;
    }
    // A door link at a REFR the output lacks is a wild pointer (CTD on cell entry).
    let refr_ids: HashSet<u32> = world.target_form_ids(b"REFR").into_iter().collect();
    let mut infos = Vec::new();
    for rec in navms {
        let info = (|| -> Result<Option<NavmeshInfoInput>, ConversionError> {
            let Some(nvnm) = first_nvnm(rec).filter(|d| !d.is_empty()) else { return Ok(None) };
            let Some(parent) = navmesh_parent(rec)? else { return Ok(None) };
            let mut parsed = parse_nvnm_for_navi(nvnm, &navmesh_ids, stats)?;
            parsed.door_links.retain(|(_, door)| refr_ids.contains(door));
            Ok(Some(NavmeshInfoInput {
                form_id: rec.form_id,
                pathing_cell_crc_hash: parsed.pathing_cell_crc_hash,
                parent,
                approx_location: parsed.approx_location,
                edge_links: parsed.edge_links,
                door_links: parsed.door_links,
                island_data: parsed.island_data,
            }))
        })();
        match info {
            Ok(Some(info)) => infos.push(info),
            Ok(None) => {}
            Err(_) => stats.warnings += 1,
        }
    }
    infos.sort_by_key(|info| info.form_id);
    if infos.is_empty() {
        return None;
    }
    let mut subs = vec![Sub { sig: *b"NVER", data: 15u32.to_le_bytes().to_vec() }];
    for info in &infos {
        stats.navmesh_infos += 1;
        stats.edge_links += info.edge_links.len() as u32;
        subs.push(Sub { sig: *b"NVMI", data: encode_nvmi(info) });
    }
    subs.push(Sub { sig: *b"NVPP", data: vec![0u8; 8] });
    Some(navi_rec(subs))
}

/// The NAVI from the source NAVI: each NVMI remapped to its target navmesh, its edge links rebuilt from
/// the finalized target NVNM, door links kept only to emitted REFRs.
fn navi_from_source(world: &World<'_>, navms: &[Rec], source_navi: &Rec, mappings: &HashMap<u32, u32>, stats: &mut NaviRebuildStats) -> Option<Rec> {
    let navmesh_ids: HashSet<u32> = navms.iter().map(|r| r.form_id).collect();
    if navmesh_ids.is_empty() {
        return None;
    }
    let refr_ids: HashSet<u32> = world.target_form_ids(b"REFR").into_iter().collect();
    let mut edge_links: HashMap<u32, Vec<u32>> = HashMap::new();
    {
        use rayon::prelude::*;
        let gathered: Vec<(u32, &[u8])> = navms.iter().filter_map(|r| first_nvnm(r).map(|d| (r.form_id, d))).collect();
        let parsed: Vec<_> = gathered
            .par_iter()
            .map(|(form_id, nvnm)| {
                let mut local = NaviRebuildStats::default();
                let result = parse_nvnm_for_navi(nvnm, &navmesh_ids, &mut local).map(|parts| parts.edge_links);
                (*form_id, result, local)
            })
            .collect();
        for (form_id, result, local) in parsed {
            merge_navi_stats(stats, &local);
            match result {
                Ok(links) => {
                    edge_links.insert(form_id, links);
                }
                Err(_) => stats.warnings += 1,
            }
        }
    }
    let nvmi_inputs: Vec<&Sub> = source_navi.subs.iter().filter(|s| &s.sig == b"NVMI").collect();
    let remapped: Vec<_> = {
        use rayon::prelude::*;
        nvmi_inputs
            .par_iter()
            .map(|sub| {
                let mut local = NaviRebuildStats::default();
                let result = remap_source_nvmi_for_projected_navi(&sub.data, mappings, &navmesh_ids, &refr_ids, &edge_links, &mut local);
                (result, local)
            })
            .collect()
    };
    let mut nvmis = Vec::new();
    for (result, local) in remapped {
        merge_navi_stats(stats, &local);
        match result {
            Ok(Some(data)) => {
                stats.navmesh_infos += 1;
                nvmis.push(Sub { sig: *b"NVMI", data });
            }
            Ok(None) => {}
            Err(_) => stats.warnings += 1,
        }
    }
    if nvmis.is_empty() {
        return None;
    }
    let mut subs = vec![Sub { sig: *b"NVER", data: 15u32.to_le_bytes().to_vec() }];
    subs.extend(nvmis);
    subs.push(Sub { sig: *b"NVPP", data: vec![0u8; 8] });
    Some(navi_rec(subs))
}

fn navi_rec(subs: Vec<Sub>) -> Rec {
    Rec { sig: *b"NAVI", form_id: 0, flags: 0, version_control: 0, form_version: 131, version2: 0, subs }
}

/// Replaces every target NAVI with `navi` under FO4's canonical NAVI FormID (00000FF1, as the official DLC
/// masters keep it), else the existing NAVI's, else a fresh one.
fn write_navi(world: &mut World<'_>, mut navi: Rec, stats: &mut NaviRebuildStats) -> Result<(), ConversionError> {
    let existing = world.target_form_ids(b"NAVI");
    stats.records_removed = existing.len() as u32;
    for id in &existing {
        world.delete(*id);
    }
    let mut used_object_ids: Option<BTreeSet<u32>> = None;
    let mut object_id_free = |world: &World<'_>, object_id: u32| -> bool {
        let used = used_object_ids.get_or_insert_with(|| {
            world.target.all_form_ids().chain(world.edits().keys().copied()).filter(|id| world.contains(*id)).map(|id| id & 0x00FF_FFFF).collect()
        });
        used.insert(object_id)
    };
    let usable = |world: &World<'_>, form_id: u32, free: &mut dyn FnMut(&World<'_>, u32) -> bool| {
        let object_id = form_id & 0x00FF_FFFF;
        object_id != 0 && ((form_id == FO4_CANONICAL_NAVI_FORM_ID && !world.contains(form_id)) || free(world, object_id))
    };
    let (form_id, from_window) = if usable(world, FO4_CANONICAL_NAVI_FORM_ID, &mut object_id_free) {
        (FO4_CANONICAL_NAVI_FORM_ID, false)
    } else if let Some(id) = existing.first().copied().filter(|id| usable(world, *id, &mut object_id_free)) {
        (id, false)
    } else {
        // The canonical id is taken only when the target already holds another 00000FF1 record.
        let synthetic = FormKey { plugin: world.intern(SYNTHETIC_NAVI_PLUGIN), local: 1 };
        let key = world.allocate_keyed(synthetic, &ConverterKey::new("NAVI.singleton", "navi"))?;
        (world.target_raw(key).ok_or_else(|| ConversionError::InvalidData("NAVI id outside the target".into()))?, true)
    };
    let _ = DEFAULT_SYNTHETIC_OBJECT_ID;
    navi.form_id = form_id;
    if existing.contains(&form_id) {
        world.commit(vec![navi]);
    } else {
        // A window id sits at the top of the plugin: HEDR's next id stays below the window.
        if !from_window {
            world.raise_header_next_object_id((form_id & 0x00FF_FFFF) + 1);
        }
        world.add(navi);
    }
    if stats.records_removed > 0 {
        stats.records_replaced = 1;
    } else {
        stats.records_added = 1;
    }
    Ok(())
}

fn shift_navi_navmesh_infos(navi: &mut Rec, own_index: u32, offsets: &FxHashMap<u32, [f32; 3]>) -> Result<u32, ConversionError> {
    let mut shifted = 0;
    for sub in navi.subs.iter_mut().filter(|s| &s.sig == b"NVMI") {
        let Some(raw) = sub.data.get(..4).map(|b| u32::from_le_bytes(b.try_into().unwrap())) else { continue };
        if raw >> 24 != own_index {
            continue;
        }
        let Some(offset) = offsets.get(&(raw & 0x00FF_FFFF)).copied() else { continue };
        shift_nvmi_positions(&mut sub.data, offset)?;
        shifted += 1;
    }
    Ok(shifted)
}

const NVMI_LOCATION_OFFSET: usize = 8;
const NVMI_FIXED_LEN: usize = 24;

/// Move the location and island geometry (bounds and vertices) of a FO4 `NVMI` entry. Nothing is written
/// unless the whole layout parses.
pub fn shift_nvmi_positions(data: &mut [u8], offset: [f32; 3]) -> Result<(), ConversionError> {
    if data.len() < NVMI_FIXED_LEN {
        return Err(ConversionError::InvalidData(format!("NVMI is {} bytes; expected at least {NVMI_FIXED_LEN}", data.len())));
    }
    let mut points = vec![NVMI_LOCATION_OFFSET];
    let mut at = NVMI_FIXED_LEN;
    for (label, row_len) in [("merged navmeshes", 4), ("preferred merges", 4), ("linked doors", 8)] {
        let count = read_count(data, &mut at, label)?;
        at = rows_end(at, count, row_len, data.len(), label)?;
    }
    let is_island = *data.get(at).ok_or(ConversionError::InvalidData("NVMI ends before its island flag".into()))? != 0;
    at += 1;
    if is_island {
        points.extend([at, at + 12]);
        at = rows_end(at, 2, 12, data.len(), "island bounds")?;
        let triangles = read_count(data, &mut at, "island triangles")?;
        at = rows_end(at, triangles, 6, data.len(), "island triangles")?;
        let vertices = read_count(data, &mut at, "island vertices")?;
        rows_end(at, vertices, 12, data.len(), "island vertices")?;
        points.extend((0..vertices).map(|index| at + index * 12));
    }
    for point in points {
        for (axis, delta) in offset.into_iter().enumerate() {
            let start = point + axis * 4;
            let shifted = f32::from_le_bytes(data[start..start + 4].try_into().unwrap()) + delta;
            data[start..start + 4].copy_from_slice(&shifted.to_le_bytes());
        }
    }
    Ok(())
}

fn read_count(data: &[u8], at: &mut usize, label: &str) -> Result<usize, ConversionError> {
    let bytes = data.get(*at..*at + 4).ok_or_else(|| ConversionError::InvalidData(format!("NVMI {label} count is truncated")))?;
    *at += 4;
    Ok(u32::from_le_bytes(bytes.try_into().unwrap()) as usize)
}

fn rows_end(start: usize, count: usize, row_len: usize, len: usize, label: &str) -> Result<usize, ConversionError> {
    count
        .checked_mul(row_len)
        .and_then(|bytes| start.checked_add(bytes))
        .filter(|end| *end <= len)
        .ok_or_else(|| ConversionError::InvalidData(format!("NVMI {label} run past the end")))
}

fn apply_finalize_stats(stats: &mut NaviRebuildStats, navmesh: NavmeshFinalizeStats) {
    stats.navmeshes_seen += navmesh.navmeshes_seen;
    stats.navmeshes_touched += navmesh.navmeshes_touched;
    stats.navmesh_bad_internal_links += navmesh.bad_internal_links;
    stats.navmesh_linked_edge_vertex_mismatches += navmesh.linked_edge_vertex_mismatches;
    stats.navmesh_opposite_normal_linked_pairs += navmesh.opposite_normal_linked_pairs;
    stats.navmesh_missing_internal_links += navmesh.missing_internal_links;
    stats.navmesh_same_direction_internal_edges += navmesh.same_direction_internal_edges;
    stats.navmesh_ambiguous_local_edges += navmesh.ambiguous_local_edges;
    stats.navmesh_external_links_added += navmesh.external_links_added;
    stats.navmesh_missing_external_links += navmesh.missing_external_links;
    stats.navmesh_ambiguous_external_edges += navmesh.ambiguous_external_edges;
    stats.navmesh_external_link_caps_hit += navmesh.external_link_caps_hit;
    stats.navmesh_winding_conflicts += navmesh.winding_conflicts;
    stats.warnings += navmesh.residual_warning_count();
}

/// The run-log stats line; `warnings=` is the phase's warning count.
fn stats_line(s: &NaviRebuildStats) -> String {
    format!(
        "rebuild_projected_navi: records_added={} records_replaced={} records_removed={} navmesh_infos={} edge_links={} stale_edge_links_dropped={} warnings={} navmeshes_seen={} navmeshes_touched={} navmesh_bad_internal_links={} navmesh_linked_edge_vertex_mismatches={} navmesh_opposite_normal_linked_pairs={} navmesh_missing_internal_links={} navmesh_same_direction_internal_edges={} navmesh_ambiguous_local_edges={} navmesh_external_links_added={} navmesh_missing_external_links={} navmesh_ambiguous_external_edges={} navmesh_external_link_caps_hit={} navmesh_winding_conflicts={}",
        s.records_added,
        s.records_replaced,
        s.records_removed,
        s.navmesh_infos,
        s.edge_links,
        s.stale_edge_links_dropped,
        s.warnings,
        s.navmeshes_seen,
        s.navmeshes_touched,
        s.navmesh_bad_internal_links,
        s.navmesh_linked_edge_vertex_mismatches,
        s.navmesh_opposite_normal_linked_pairs,
        s.navmesh_missing_internal_links,
        s.navmesh_same_direction_internal_edges,
        s.navmesh_ambiguous_local_edges,
        s.navmesh_external_links_added,
        s.navmesh_missing_external_links,
        s.navmesh_ambiguous_external_edges,
        s.navmesh_external_link_caps_hit,
        s.navmesh_winding_conflicts,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nvmi(navmesh: u32, island: bool) -> (Vec<u8>, Vec<usize>) {
        let mut data = navmesh.to_le_bytes().to_vec();
        data.extend(0u32.to_le_bytes());
        let mut points = vec![data.len()];
        data.extend([1.0f32, 2.0, 3.0].iter().flat_map(|f| f.to_le_bytes()));
        data.extend(0.0f32.to_le_bytes());
        data.extend(1u32.to_le_bytes());
        data.extend(0x0100_0900u32.to_le_bytes());
        data.extend(0u32.to_le_bytes());
        data.extend(0u32.to_le_bytes());
        data.push(island as u8);
        if island {
            points.extend([data.len(), data.len() + 12]);
            data.extend([0.0f32; 6].iter().flat_map(|f| f.to_le_bytes()));
            data.extend(1u32.to_le_bytes());
            data.extend([0u16, 1, 2].iter().flat_map(|v| v.to_le_bytes()));
            data.extend(2u32.to_le_bytes());
            points.extend([data.len(), data.len() + 12]);
            data.extend([5.0f32; 6].iter().flat_map(|f| f.to_le_bytes()));
        }
        data.extend(FO4_PATHING_CELL_CRC_HASH.to_le_bytes());
        data.extend(0u32.to_le_bytes());
        data.extend(0x0100_0ABCu32.to_le_bytes());
        (data, points)
    }

    #[test]
    fn navmeshes_link_across_the_world_axes() {
        use esp_authoring_core::nvnm::{NvnmGrid, NvnmParent, NvnmPayload, NvnmTriangle, NvnmVertex, write_nvnm};
        let mesh = |grid_y: i16, vertices: [(f32, f32); 3]| {
            write_nvnm(&NvnmPayload {
                version: 15,
                flags: 0,
                parent: NvnmParent::Exterior { world: 0x800, grid_x: 0, grid_y },
                vertices: vertices.iter().map(|&(x, y)| NvnmVertex { x, y, z: 0.0 }).collect(),
                triangles: vec![NvnmTriangle { vertices: [0, 1, 2], links: [-1; 3], cover_marker: [0; 9], flags: 0 }],
                edge_links: Vec::new(),
                door_refs: Vec::new(),
                cover_array: Vec::new(),
                cover_triangle_mappings: Vec::new(),
                waypoints: Vec::new(),
                grid: NvnmGrid::default(),
            })
        };
        // The shared edge lies on the world's X axis, between cells (0, -1) and (0, 0).
        let (south, north) = (mesh(-1, [(200.0, 0.0), (100.0, 0.0), (150.0, -100.0)]), mesh(0, [(100.0, 0.0), (200.0, 0.0), (150.0, 100.0)]));
        let snapshots = finalize::collect_worldspace_portal_snapshots(&[(0x100, &south), (0x200, &north)]).unwrap();
        let (finalized, stats) = finalize_navmesh_links_with_stats(&snapshots).unwrap();
        assert_eq!([finalized[&0x100].edge_link_count(), finalized[&0x200].edge_link_count()], [1, 1]);
        let navm = |form_id, data| Rec {
            form_id, sig: *b"NAVM", form_version: 0, subs: vec![Sub { sig: *b"NVNM", data }], ..navi_rec(Vec::new())
        };
        let south = navm(0x100, south);
        let north = navm(0x200, north);
        let plugin = Plugin::from_records("test.esp", &[], &[south.clone(), navm(0x200, vec![])]).unwrap();
        let mut world = World::new(plugin, vec![], None);
        world.commit(vec![north.clone()]);
        let mut expected = [south, north];
        for rec in &mut expected {
            let data = rewrite_finalized_nvnm_portal_payload_with_door_refs(
                &rec.subs[0].data, &finalized[&rec.form_id], 0, &HashSet::new(),
            ).unwrap().unwrap();
            rec.subs[0].data = data;
        }
        normalize_fo4_navmesh_versions(&mut expected, &mut HashSet::new()).unwrap();
        let mut navi_stats = NaviRebuildStats::default();
        let mut navi = navi_from_target(&world, &expected, &mut navi_stats).unwrap();
        navi.form_id = FO4_CANONICAL_NAVI_FORM_ID;
        navi_stats.records_added = 1;
        apply_finalize_stats(&mut navi_stats, stats);
        let mut report = Report::default();
        rebuild(&mut world, Source::Fo76, &mut report).unwrap();
        for rec in expected.iter().chain([&navi]) {
            assert_eq!(&world.target_record(rec.form_id).unwrap(), rec);
        }
        assert_eq!(report.rules[0].message, Some(stats_line(&navi_stats)));
    }

    #[test]
    fn nvmi_location_and_island_geometry_move_and_nothing_else() {
        for island in [false, true] {
            let (data, points) = nvmi(0x0100_0800, island);
            let mut shifted = data.clone();
            shift_nvmi_positions(&mut shifted, [10.0, -20.0, 0.0]).unwrap();
            let mut expected = data.clone();
            for point in points {
                for (axis, delta) in [10.0f32, -20.0, 0.0].into_iter().enumerate() {
                    let at = point + axis * 4;
                    let value = f32::from_le_bytes(expected[at..at + 4].try_into().unwrap()) + delta;
                    expected[at..at + 4].copy_from_slice(&value.to_le_bytes());
                }
            }
            assert_eq!(shifted, expected);
        }
    }

    /// FO3 MegatonCommonHouse navmesh (output 044FC2): its load door CommonHouseDoorRef (080043AD, triangle
    /// 127) must reach the NVMI, or the settlers spawned inside never path out to Megaton.
    #[test]
    fn nvmi_carries_the_navmesh_door_triangles_once_per_door() {
        const DOOR_CRC: u32 = 0xE48B_73F3;
        let mut nvnm = 15u32.to_le_bytes().to_vec();
        nvnm.extend(FO4_PATHING_CELL_CRC_HASH.to_le_bytes());
        nvnm.extend(0u32.to_le_bytes());
        nvnm.extend(0x0818_F3C3u32.to_le_bytes());
        nvnm.extend(3u32.to_le_bytes());
        nvnm.extend([0.0f32, 0.0, 0.0, 100.0, 0.0, 0.0, 0.0, 100.0, 0.0].iter().flat_map(|f| f.to_le_bytes()));
        nvnm.extend(1u32.to_le_bytes());
        nvnm.extend([0u16, 1, 2].iter().flat_map(|v| v.to_le_bytes()));
        nvnm.extend([0u8; 15]);
        nvnm.extend(0u32.to_le_bytes());
        nvnm.extend(3u32.to_le_bytes());
        for (triangle, door) in [(127u16, 0x0800_43ADu32), (0, 0x0800_43AD), (0, 0)] {
            nvnm.extend(triangle.to_le_bytes());
            nvnm.extend(DOOR_CRC.to_le_bytes());
            nvnm.extend(door.to_le_bytes());
        }
        nvnm.extend(0u32.to_le_bytes());
        let mut stats = NaviRebuildStats::default();
        let parsed = parse_nvnm_for_navi(&nvnm, &HashSet::new(), &mut stats).unwrap();
        assert_eq!(parsed.door_links, [(DOOR_CRC, 0x0800_43AD)]);
        let info = NavmeshInfoInput {
            form_id: 0x0804_4FC2,
            pathing_cell_crc_hash: parsed.pathing_cell_crc_hash,
            parent: NavmeshParent::Interior { cell_form_id: 0x0818_F3C3 },
            approx_location: parsed.approx_location,
            edge_links: parsed.edge_links,
            door_links: parsed.door_links,
            island_data: parsed.island_data,
        };
        let mut row = encode_nvmi(&info);
        let words: Vec<u32> = row[24..44].chunks_exact(4).map(|w| u32::from_le_bytes(w.try_into().unwrap())).collect();
        assert_eq!(words, [0, 0, 1, DOOR_CRC, 0x0800_43AD], "no edge links, no preferred merges, one door link");
        shift_nvmi_positions(&mut row, [0.0; 3]).expect("the whole NVMI layout parses");
    }
}
