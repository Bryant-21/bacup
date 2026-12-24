//! What one world stage hands a later one outside the plugin: Convert Interior Cells' placed refs and recentre offsets
//! (read by Repair Placed-Child Refs), the placed-actor locations for the leveled catalog, and the story manager
//! stage's route seed and unresolved source refs. A stage tap carries it as the `world_state.tsv` sidecar (the route
//! seed as `story_manager_routes.json`) so a replay sees the same inputs.

use std::fmt::Write as _;
use std::io;
use std::path::Path;

use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};

use crate::mapper::NamedKey;
use crate::plugin::Sig;

pub const SIDECAR: &str = "world_state.tsv";
pub const ROUTES_SIDECAR: &str = "story_manager_routes.json";

#[derive(Clone, Debug, Default, PartialEq)]
pub struct WorldState {
    /// The placed refs (REFR/ACHR/PHZD/PGRE/PGRD) Convert Interior Cells emitted, in emit order.
    pub interior_placed_refs: Vec<NamedKey>,
    /// Own object id → how far its recentred interior moved it.
    pub recentre_offsets: FxHashMap<u32, [f32; 3]>,
    /// Own NAVM object id → how far its recentred interior moved it, read by Rebuild Projected NAVI.
    pub navmesh_offsets: FxHashMap<u32, [f32; 3]>,
    /// FO76 location of each placed actor: (output ref object id, source LCTN object id).
    pub placed_actor_locations: Vec<(u32, u32)>,
    /// The FO76 terrain worldspaces the projected-world stages copy, in work-item order.
    pub projected_worlds: Vec<ProjectedWorld>,
    /// FO76 to FO4 runs only.
    pub story_manager_routes: Option<StoryManagerRouteSeedReport>,
    /// `(unresolved source ref, owner, owner signature)` of the records a stage wrote, in write order.
    pub emitted_unresolved_refs: Vec<(NamedKey, NamedKey, Sig)>,
    /// The interior cells Convert Interior Cells translated, for its placement rule, which takes them. Not
    /// in the sidecar: the stage's placement cannot be replayed from a tap.
    pub interior_cells: Option<InteriorCells>,
    /// The NAVMs Emit Projected NavMeshes encoded, for its placement rule, which leaves one outcome per
    /// record. Not in the sidecar, like `interior_cells`.
    pub projected_navmeshes: Option<ProjectedNavmeshes>,
    /// Not in the sidecar.
    pub placed_position_offset: Option<[f32; 3]>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ProjectedNavmeshes {
    pub records: Vec<crate::plugin::Rec>,
    /// Per record, in order: placed, left out (no parent cell in the target), or an unreadable NVNM parent.
    pub outcomes: Vec<Result<bool, NavmeshPlacementError>>,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum NavmeshPlacementError {
    #[error("NAVM {form_id:08X} NVNM payload is {length} bytes; expected at least 16")]
    TruncatedParent { form_id: u32, length: usize },
}

/// Translated interior cells and the PKIN storage-cell stubs they supersede.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct InteriorCells {
    /// Object ids of every source interior cell: a target CELL with one of these goes, with its children.
    pub stub_object_ids: Vec<u32>,
    /// Previs is carried (baked in cell coordinates), so no interior is recentred.
    pub carry_previs: bool,
    pub cells: Vec<InteriorCell>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct InteriorCell {
    /// EditorID, else the source object id, for warnings.
    pub label: String,
    pub cell: crate::plugin::Rec,
    pub persistent: Vec<crate::plugin::Rec>,
    pub temporary: Vec<crate::plugin::Rec>,
}

/// One terrain worldspace: source and target EditorIDs and the offset added to placed positions.
#[derive(Clone, Debug, PartialEq)]
pub struct ProjectedWorld {
    pub source: String,
    pub target: String,
    pub offset: [f32; 3],
}

/// Every story manager route of the source (one per SMQN quest, plus the quests with event metadata and
/// no node) and what the stage made of it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoryManagerRouteSeedReport {
    pub schema_version: u32,
    pub source_game: String,
    pub target_game: String,
    pub routes: Vec<StoryManagerRouteSeed>,
}

impl StoryManagerRouteSeedReport {
    pub fn empty(source_game: &str, target_game: &str) -> Self {
        Self { schema_version: 1, source_game: source_game.to_string(), target_game: target_game.to_string(), routes: Vec::new() }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoryManagerRouteSeed {
    pub route_id: String,
    pub source_quest: String,
    pub target_quest: Option<String>,
    pub quest_editor_id: Option<String>,
    pub source_node: Option<String>,
    pub target_node: Option<String>,
    pub source_root: Option<String>,
    pub target_root: Option<String>,
    pub target_event_root: Option<String>,
    pub source_quest_event: Option<String>,
    pub target_quest_event: Option<String>,
    pub source_root_event: Option<String>,
    pub target_event: Option<String>,
    pub source_start_keyword: Option<String>,
    pub source_metadata_fields: Vec<String>,
    pub source_selector_keywords: Vec<String>,
    pub target_selector_keywords: Vec<String>,
    pub bridge_keyword: Option<String>,
    pub emission_status: String,
    pub skip_reason: Option<String>,
    pub condition_valid: bool,
    pub structural_status: String,
    pub producer_status: String,
    pub fo76_only_event: bool,
    pub issues: Vec<String>,
}

impl WorldState {
    pub fn is_empty(&self) -> bool {
        self.interior_placed_refs.is_empty()
            && self.recentre_offsets.is_empty()
            && self.navmesh_offsets.is_empty()
            && self.placed_actor_locations.is_empty()
            && self.projected_worlds.is_empty()
            && self.story_manager_routes.is_none()
            && self.emitted_unresolved_refs.is_empty()
            && self.interior_cells.is_none()
            && self.projected_navmeshes.is_none()
            && self.placed_position_offset.is_none()
    }

    /// Writes `dir/world_state.tsv` (floats as bit patterns, offsets sorted) and the route seed sidecar.
    pub fn write(&self, dir: &Path) -> io::Result<()> {
        let mut out = String::new();
        for (plugin, local) in &self.interior_placed_refs {
            let _ = writeln!(out, "ref\t{plugin}\t{local:06X}");
        }
        for (kind, map) in [("offset", &self.recentre_offsets), ("navoffset", &self.navmesh_offsets)] {
            let mut offsets: Vec<_> = map.iter().collect();
            offsets.sort_unstable_by_key(|(id, _)| **id);
            for (id, [x, y, z]) in offsets {
                let _ = writeln!(out, "{kind}\t{id:06X}\t{:08X}\t{:08X}\t{:08X}", x.to_bits(), y.to_bits(), z.to_bits());
            }
        }
        for (actor, location) in &self.placed_actor_locations {
            let _ = writeln!(out, "actor\t{actor:06X}\t{location:06X}");
        }
        for ProjectedWorld { source, target, offset: [x, y, z] } in &self.projected_worlds {
            let _ = writeln!(
                out,
                "projected\t{source}\t{target}\t{:08X}\t{:08X}\t{:08X}",
                x.to_bits(),
                y.to_bits(),
                z.to_bits()
            );
        }
        for ((sp, sl), (op, ol), sig) in &self.emitted_unresolved_refs {
            let _ = writeln!(out, "unresolved\t{sp}\t{sl:06X}\t{op}\t{ol:06X}\t{}", String::from_utf8_lossy(sig));
        }
        if let Some(routes) = &self.story_manager_routes {
            let json = serde_json::to_string_pretty(routes).map_err(io::Error::other)?;
            std::fs::write(dir.join(ROUTES_SIDECAR), json)?;
        }
        std::fs::write(dir.join(SIDECAR), out)
    }

    /// Empty when the tap has none.
    pub fn read(dir: &Path) -> io::Result<Self> {
        let path = dir.join(SIDECAR);
        let mut state = WorldState::default();
        let routes = dir.join(ROUTES_SIDECAR);
        if source_vfs::is_file(&routes) {
            state.story_manager_routes = Some(serde_json::from_slice(&source_vfs::read(&routes)?).map_err(io::Error::other)?);
        }
        if !source_vfs::is_file(&path) {
            return Ok(state);
        }
        let text = source_vfs::read_to_string(&path)?;
        let bad = |line: &str| io::Error::new(io::ErrorKind::InvalidData, format!("{}: bad line {line:?}", path.display()));
        let hex = |s: &str| u32::from_str_radix(s, 16);
        for line in text.lines().filter(|l| !l.is_empty()) {
            match line.split('\t').collect::<Vec<_>>().as_slice() {
                ["ref", plugin, local] => state.interior_placed_refs.push((plugin.to_string(), hex(local).map_err(|_| bad(line))?)),
                [kind @ ("offset" | "navoffset"), id, x, y, z] => {
                    let f = |s: &str| hex(s).map(f32::from_bits).map_err(|_| bad(line));
                    let map = if *kind == "offset" { &mut state.recentre_offsets } else { &mut state.navmesh_offsets };
                    map.insert(hex(id).map_err(|_| bad(line))?, [f(x)?, f(y)?, f(z)?]);
                }
                ["actor", actor, location] => {
                    state.placed_actor_locations.push((hex(actor).map_err(|_| bad(line))?, hex(location).map_err(|_| bad(line))?))
                }
                ["projected", source, target, x, y, z] => {
                    let f = |s: &str| hex(s).map(f32::from_bits).map_err(|_| bad(line));
                    state.projected_worlds.push(ProjectedWorld {
                        source: source.to_string(),
                        target: target.to_string(),
                        offset: [f(x)?, f(y)?, f(z)?],
                    });
                }
                ["unresolved", sp, sl, op, ol, sig] if sig.len() == 4 => state.emitted_unresolved_refs.push((
                    (sp.to_string(), hex(sl).map_err(|_| bad(line))?),
                    (op.to_string(), hex(ol).map_err(|_| bad(line))?),
                    sig.as_bytes().try_into().unwrap(),
                )),
                _ => return Err(bad(line)),
            }
        }
        Ok(state)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = WorldState { interior_placed_refs: vec![("Out.esm".into(), 0x801), ("Fallout4.esm".into(), 7)], ..Default::default() };
        state.recentre_offsets.insert(0x900, [1.5, -0.0, f32::MIN_POSITIVE]);
        state.navmesh_offsets.insert(0x901, [0.0, 30161.0, 0.0]);
        state.placed_actor_locations = vec![(0x900, 0x12), (0x800, 0x12)];
        state.projected_worlds = vec![ProjectedWorld {
            source: "Appalachia".into(),
            target: "APPALACHIA".into(),
            offset: [0.0, -1.5, 3.25],
        }];
        state.emitted_unresolved_refs = vec![(("Src.esm".into(), 0x12), ("Out.esm".into(), 0x900), *b"SMQN")];
        let mut routes = StoryManagerRouteSeedReport::empty("fo76", "fo4");
        routes.routes.push(StoryManagerRouteSeed {
            route_id: "a|b|SCPT".into(),
            source_quest: "a".into(),
            target_quest: None,
            quest_editor_id: Some("Q".into()),
            source_node: None,
            target_node: None,
            source_root: None,
            target_root: None,
            target_event_root: None,
            source_quest_event: None,
            target_quest_event: None,
            source_root_event: None,
            target_event: None,
            source_start_keyword: None,
            source_metadata_fields: vec!["ENAM".into()],
            source_selector_keywords: Vec::new(),
            target_selector_keywords: Vec::new(),
            bridge_keyword: None,
            emission_status: "orphan".into(),
            skip_reason: None,
            condition_valid: false,
            structural_status: "orphan".into(),
            producer_status: "not_applicable".into(),
            fo76_only_event: false,
            issues: vec!["orphan_no_story_manager_node".into()],
        });
        state.story_manager_routes = Some(routes);
        state.write(dir.path()).unwrap();
        assert_eq!(WorldState::read(dir.path()).unwrap(), state);
    }
}
