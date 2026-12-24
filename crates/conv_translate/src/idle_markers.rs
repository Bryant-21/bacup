//! Source `IDLM`s onto the FO4 masters' idle markers, shared by every → FO4 pair. A source marker
//! with an exact EditorID namesake in a target master maps to it; otherwise, when its idles do not
//! convert, it maps by role onto a Fallout4.esm IDLM. The source IDLM is then not
//! emitted (the pair skips `IDLM`) and its placed refs keep their own ids, so XLKR patrol chains and
//! package locations naming them still resolve.

use std::collections::BTreeMap;

use crate::default::zstring;
use crate::driver::mapper::MapperState;
use crate::site::FormKey;
use crate::world::World;

pub const FO4_MASTER: &str = "Fallout4.esm";

const PATROL: (&str, u32) = ("PatrolIdleMarker", 0x00_2CE2);
const EMPTY: (&str, u32) = ("EmptyIdleMarker", 0x09_1C84);
const SHOPPING: (&str, u32) = ("NPCShoppingIdleMarker", 0x01_F86D);
const EXAMINE: (&str, u32) = ("NPCStandingExamineIdleMarker", 0x14_B737);

/// Source EditorID substring (lowercase) → Fallout4.esm IDLM, first match wins. Creature markers get
/// the animation-free marker: FO4's idle-marker animations are human (Dogmeat and Mr. Handy aside).
const ROLES: &[(&str, (&str, u32))] = &[
    ("robot", ("MrHandyPatrolIdleMarker", 0x06_AAC4)),
    ("patrol", PATROL),
    ("nosmok", PATROL),
    ("smok", ("NPCSmokeIdleMarker", 0x0E_210E)),
    ("cower", ("CowerLoopingIdleMarker", 0x20_C2C4)),
    ("shop", SHOPPING),
    ("browse", SHOPPING),
    ("guard", ("NPCMilitaryPoseIdleMarker", 0x16_1F26)),
    ("lockpick", ("NPCLockpickingMediumHeightIdleMarker", 0x0B_D694)),
    ("examine", EXAMINE),
    ("doctor", EXAMINE),
    ("dog", ("DogmeatIdleMarkerSniffScratch", 0x19_FCCA)),
    ("ghoul", EMPTY),
    ("mirelurk", EMPTY),
    ("deathclaw", EMPTY),
    ("yaoguai", EMPTY),
    ("brahmin", EMPTY),
    ("supermutant", EMPTY),
    ("behemoth", EMPTY),
    ("giant", EMPTY),
    ("sporecarrier", EMPTY),
    ("sabrecat", EMPTY),
    ("skeever", EMPTY),
    ("bear", EMPTY),
    ("cow", EMPTY),
    ("chicken", EMPTY),
    ("animal", EMPTY),
    ("draugr", EMPTY),
    ("falmer", EMPTY),
    ("prey", EMPTY),
    ("predator", EMPTY),
];

/// The Fallout4.esm IDLM (EditorID, object id) a source marker without a namesake plays as.
pub fn fo4_role(editor_id: &str) -> (&'static str, u32) {
    let e = editor_id.to_ascii_lowercase();
    // A prefix: "SergeantIdleMarker" and "AttendantMarker" are people.
    if e.starts_with("antidle") {
        return EMPTY;
    }
    ROLES.iter().find(|(needle, _)| e.contains(needle)).map_or(PATROL, |(_, target)| *target)
}

/// Maps the source IDLMs into `world.mapper` (a mapping already there wins). A marker without a
/// namesake that `by_role` refuses (its own idles convert) stays its own record.
/// Returns the source IDLM count per target EditorID.
pub fn seed(world: &mut World, state: &MapperState, by_role: impl Fn(FormKey) -> bool) -> BTreeMap<String, usize> {
    let mut counts = BTreeMap::new();
    let Some(fo4) = world.names.get(FO4_MASTER) else { return counts };
    let markers: Vec<(FormKey, String)> = world
        .source
        .form_ids(b"IDLM")
        .iter()
        .filter_map(|&raw| Some((world.source_key(raw)?, zstring(world.source.read(raw)?.first(b"EDID").unwrap_or(&[])))))
        .collect();
    for (source, eid) in markers {
        let (target, name) = match state.eids.find(&eid, b"IDLM").filter(|_| !eid.is_empty()) {
            Some(key) => (key, eid),
            None if by_role(source) => {
                let (name, local) = fo4_role(&eid);
                (FormKey { plugin: fo4, local }, name.to_string())
            }
            None => continue,
        };
        world.mapper.entry(source).or_insert(target);
        *counts.entry(name).or_insert(0) += 1;
    }
    counts
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use conv_core::plugin::{Plugin, Rec, Sub};

    use super::*;
    use crate::driver::mapper::{EidIndex, MapperOptions};
    use crate::world::RunConfig;

    #[test]
    fn roles_pick_fo4_markers() {
        let local = |eid: &str| fo4_role(eid).1;
        for (eid, want) in [
            ("DefaultHumanPatrolIdleMarker", 0x00_2CE2),
            ("PatrolScanAreaIdleMarker", 0x00_2CE2),
            ("DefaultHumanIdleMarker", 0x00_2CE2),
            ("DefaultHumanNoSmokeIdleMarker", 0x00_2CE2),
            ("DefaultSmokingIdleMarker", 0x0E_210E),
            ("TenpennyGuardIdleMarker", 0x16_1F26),
            ("GuardStandPatrolIdleMarker", 0x00_2CE2),
            ("DefaultRobotIdleMarker", 0x06_AAC4),
            ("DefaultFeralGhoulIdleMarker", 0x09_1C84),
            ("AntIdleMarker", 0x09_1C84),
            ("FortSlaveAttendantMarker", 0x00_2CE2),
            ("McCarranDrillSergeantIdleMarker", 0x00_2CE2),
            ("DogSitIdleMarker", 0x19_FCCA),
            ("DefaultCowerIdleMarker", 0x20_C2C4),
            ("CowEatingIdleMarker", 0x09_1C84),
            ("sabreCatIdleMarker", 0x09_1C84),
            ("LockPickIdleMarker", 0x0B_D694),
            ("BrowseIdleMarker", 0x01_F86D),
            ("DCB_PreyIdleFeedMarker", 0x09_1C84),
            ("SandboxIdleMarker", 0x00_2CE2),
        ] {
            assert_eq!(local(eid), want, "{eid}");
        }
    }

    fn idlm(local: u32, eid: &str) -> Rec {
        Rec { sig: *b"IDLM", form_id: local, flags: 0, version_control: 0, form_version: 0, version2: 0, subs: vec![Sub { sig: *b"EDID", data: [eid.as_bytes(), &[0]].concat() }] }
    }

    /// One source per → FO4 pair: (source game, plugin, roles on).
    const PAIRS: [(&str, &str, bool); 6] = [
        ("fnv", "FalloutNV.esm", true),
        ("fo3", "Fallout3.esm", true),
        ("oblivion", "Oblivion.esm", true),
        ("skyrimse", "Skyrim.esm", true),
        ("starfield", "Starfield.esm", true),
        ("fo76", "SeventySix.esm", false),
    ];

    #[test]
    fn every_fo4_pair_maps_markers_onto_fallout4_markers() {
        for (game, plugin, by_role) in PAIRS {
            let source = Plugin::from_records(plugin, &[], &[idlm(0x0A_0001, "PatrolIdleMarker"), idlm(0x0A_0002, "DefaultFeralGhoulIdleMarker"), idlm(0x0A_0003, "SomeQuestMarker")]).unwrap();
            let fo4 = Plugin::from_records(FO4_MASTER, &[], &[idlm(0x00_2CE2, "PatrolIdleMarker")]).unwrap();
            let config = RunConfig { source_game: game.into(), target_game: "fo4".into(), output_plugin: "Out.esm".into(), target_localized: false };
            let mut world = World::new(config, Arc::new(source), false, Default::default(), Vec::new(), vec![Arc::new(fo4)]).unwrap();
            let masters = world.masters.clone();
            let eids = EidIndex::from_masters(&masters, &[*b"IDLM"], &mut world.names);
            let state = MapperState::new(MapperOptions::default(), Arc::new(eids));
            let counts = seed(&mut world, &state, |_| by_role);
            let target = |local: u32| world.mapper.get(&world.source_key(local).unwrap()).map(|k| (world.names.name(k.plugin).to_string(), k.local));
            assert_eq!(target(0x0A_0001), Some((FO4_MASTER.to_string(), 0x00_2CE2)), "{game}: namesake");
            if by_role {
                assert_eq!(target(0x0A_0002), Some((FO4_MASTER.to_string(), 0x09_1C84)), "{game}: creature role");
                assert_eq!(target(0x0A_0003), Some((FO4_MASTER.to_string(), 0x00_2CE2)), "{game}: fallback");
                assert_eq!(counts.values().sum::<usize>(), 3, "{game}");
            } else {
                assert_eq!((target(0x0A_0002), target(0x0A_0003)), (None, None), "{game}: own markers stay its own");
                assert_eq!(counts.values().sum::<usize>(), 1, "{game}");
            }
        }
    }
}
