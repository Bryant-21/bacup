//! `MissionBoard.json`: Starfield mission board quests for `Game.ShowMissionBoardMenu` (B21_ToTheStars).
//! Starfield's board lists every running quest whose `QTYP` is `QuestTypeMission`, whose current stage is flagged
//! Ready To Display On UI and, when the board passes a filter keyword, whose `KWDA` has it; accepting one sends
//! `OnMissionAccepted` to the quest. FO4 quests have no type, keywords, stage flag or mission text, so they live
//! here. Text keeps Starfield's `<Alias=Name>` / `<Global=EditorID>` tokens for the plugin to fill.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::{by_editor_id, editor_id, editor_id_of, field, form_ids, form_key, keys, subs, u32_at, CatalogSource, CATALOG_VERSION};

pub const FILE: &str = "MissionBoard.json";
const MISSION_QUEST_TYPE: &str = "QuestTypeMission";
/// Starfield `INDX` flags byte: Ready To Display On UI.
const STAGE_READY_TO_DISPLAY: u8 = 0x40;

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct MissionBoard {
    pub version: u32,
    /// By the converted quest.
    pub quests: BTreeMap<String, Mission>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Mission {
    pub editor_id: String,
    pub source: String,
    pub name: Option<String>,
    /// `QMTY`'s name (Cargo, Bounty, ...).
    pub mission_type: Option<String>,
    /// The quest's own keywords (`KWDA` outside its aliases): the board's filter keyword is matched against them.
    pub keywords: Vec<String>,
    /// Stages flagged Ready To Display On UI: listed while the quest is at one of them.
    pub ready_stages: Vec<u16>,
    pub summary: Option<String>,
    pub details: Vec<Detail>,
    /// `QTGL` text display globals by EditorID, for `<Global=...>` tokens.
    pub globals: BTreeMap<String, String>,
    /// The first stage reward's credits global (`QRCR`).
    pub reward: Option<String>,
}

/// A `QMDT` row with its `QMDP` / `QMDS` text.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
pub struct Detail {
    pub title: Option<String>,
    pub primary: Option<String>,
    pub secondary: Option<String>,
}

pub fn build(src: &dyn CatalogSource) -> MissionBoard {
    let mut quests = BTreeMap::new();
    let Some(&mission_type) = by_editor_id(src, b"KYWD").get(MISSION_QUEST_TYPE) else {
        return MissionBoard { version: CATALOG_VERSION, quests };
    };
    for raw in src.ids(b"QUST") {
        let subs = subs(src, raw);
        if field(&subs, b"QTYP").and_then(|d| u32_at(d, 0)) != Some(mission_type) {
            continue;
        }
        let Some(key) = src.key(raw) else { continue };
        let text = |data: &[u8]| src.text(data);
        let mut entry = Mission {
            editor_id: editor_id_of(&subs),
            source: src.source_key(raw),
            name: field(&subs, b"FULL").and_then(text),
            mission_type: None,
            keywords: Vec::new(),
            ready_stages: Vec::new(),
            summary: field(&subs, b"QMSU").and_then(text),
            details: Vec::new(),
            globals: BTreeMap::new(),
            reward: form_key(src, field(&subs, b"QRCR")),
        };
        // Aliases run from ALST/ALLS/ALCS to ALED; their KWDA are the aliases' own.
        let mut in_alias = false;
        for (sig, data) in &subs {
            match sig {
                b"ALST" | b"ALLS" | b"ALCS" => in_alias = true,
                b"ALED" => in_alias = false,
                b"KWDA" if !in_alias => entry.keywords = keys(src, form_ids(data)),
                b"INDX" if data.get(2).is_some_and(|flags| flags & STAGE_READY_TO_DISPLAY != 0) => {
                    entry.ready_stages.extend(data.get(..2).map(|b| u16::from_le_bytes([b[0], b[1]])))
                }
                b"QMTY" => {
                    entry.mission_type = u32_at(data, 0).and_then(|kw| field(&super::subs(src, kw), b"FULL").and_then(text).or_else(|| Some(editor_id(src, kw))))
                }
                b"QTGL" => {
                    if let Some((name, key)) = u32_at(data, 0).and_then(|raw| Some((editor_id(src, raw), src.key(raw)?))).filter(|(name, _)| !name.is_empty()) {
                        entry.globals.insert(name, key);
                    }
                }
                b"QMDT" => entry.details.push(Detail { title: text(data), ..Detail::default() }),
                b"QMDP" | b"QMDS" => {
                    if let Some(row) = entry.details.last_mut() {
                        *if sig == b"QMDP" { &mut row.primary } else { &mut row.secondary } = text(data);
                    }
                }
                _ => {}
            }
        }
        // Helpers (destination finders, radiant quests) never reach a listed stage.
        if !entry.ready_stages.is_empty() {
            quests.insert(key, entry);
        }
    }
    MissionBoard { version: CATALOG_VERSION, quests }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalogs::tests::{id, round_trip, z, Mem, Real};

    fn stage(index: u16, flags: u8) -> Vec<u8> {
        [index.to_le_bytes().to_vec(), vec![flags, 0]].concat()
    }

    #[test]
    fn mission_quests_keywords_ready_stages_and_globals() {
        let mut m = Mem::default();
        m.add(0x1E2D30, b"KYWD", &[(b"EDID", z("QuestTypeMission"))]);
        m.add(0x1E2D31, b"KYWD", &[(b"EDID", z("QuestTypeSide"))]);
        m.add(0x1E2670, b"KYWD", &[(b"EDID", z("MissionBoardTypeCargo"))]);
        m.add(0x1A6C4A, b"KYWD", &[(b"EDID", z("MissionBoardGeneric"))]);
        m.add(0x03E550, b"KYWD", &[(b"EDID", z("MissionBoardReserved"))]);
        m.add(0x128055, b"GLOB", &[(b"EDID", z("MissionBoardCargo01Amount"))]);
        m.add(0x06BAD4, b"GLOB", &[(b"EDID", z("MB_Cargo01RewardActual"))]);
        m.add(0x6B802, b"QUST", &[
            (b"EDID", z("MB_Cargo01Far")),
            (b"QTYP", id(0x1E2D30)),
            (b"QTGL", id(0x128055)),
            (b"QTGL", id(0x6B000)),
            (b"INDX", stage(5, STAGE_READY_TO_DISPLAY)),
            (b"INDX", stage(10, 0x08)),
            (b"INDX", stage(100, 0)),
            (b"QRCR", id(0x06BAD4)),
            (b"ALST", id(3)),
            (b"KWDA", id(0x03E550)),
            (b"ALED", vec![]),
            (b"QMTY", id(0x1E2670)),
            (b"QMDT", z("Cargo")),
            (b"QMDP", z("<Global=MissionBoardCargo01Amount> kg")),
            (b"QMDS", z("of <Alias=PrimaryRef>")),
            (b"QMDT", z("Target System")),
            (b"KWDA", [id(0x1E2670), id(0x1A6C4A)].concat()),
        ]);
        m.add(0x6B803, b"QUST", &[(b"EDID", z("SideQuest")), (b"QTYP", id(0x1E2D31)), (b"INDX", stage(5, STAGE_READY_TO_DISPLAY))]);
        m.add(0x6B804, b"QUST", &[(b"EDID", z("NoType")), (b"INDX", stage(5, STAGE_READY_TO_DISPLAY))]);
        m.add(0x6B805, b"QUST", &[(b"EDID", z("MB_CargoDestinationFinder")), (b"QTYP", id(0x1E2D30)), (b"INDX", stage(10, 0))]);
        let b = build(&m);
        assert_eq!(b.quests.keys().collect::<Vec<_>>(), ["Starfield.esm|06B802"], "only QuestTypeMission quests with a ready stage");
        let q = &b.quests["Starfield.esm|06B802"];
        assert_eq!(q.keywords, ["Starfield.esm|1E2670", "Starfield.esm|1A6C4A"], "the alias's KWDA is not the quest's");
        assert_eq!(q.ready_stages, [5]);
        assert_eq!(q.mission_type.as_deref(), Some("MissionBoardTypeCargo"), "the keyword's EditorID without strings");
        assert_eq!(q.globals, BTreeMap::from([("MissionBoardCargo01Amount".to_string(), "Starfield.esm|128055".to_string())]), "an unknown global is left out");
        assert_eq!(q.reward.as_deref(), Some("Starfield.esm|06BAD4"));
        assert_eq!(q.details.len(), 2, "a QMDT starts each row");
        round_trip(&b);
    }

    #[test]
    #[ignore = "reads the installed Starfield.esm (STARFIELD_ESM)"]
    fn real_missions() {
        let src = Real::open();
        let b = build(&src);
        round_trip(&b);
        let generic = "Starfield.esm|1A6C4A";
        let cargo = &b.quests["Starfield.esm|06B802"];
        assert_eq!(cargo.editor_id, "MB_Cargo01Far");
        assert_eq!(cargo.ready_stages, [5], "Ready stage");
        assert_eq!(cargo.keywords, ["Starfield.esm|1E2670", generic]);
        assert_eq!(cargo.details.len(), 6);
        assert_eq!(cargo.reward.as_deref(), Some("Starfield.esm|06BAD4"));
        assert!(cargo.globals.contains_key("MissionBoardCargo01Amount"));
        assert_eq!(b.quests.len(), 94, "129 QuestTypeMission quests, 35 of them helpers without a ready stage");
        // The boards' filter keywords: every one is on some mission.
        let mut filters = std::collections::BTreeSet::new();
        for acti in src.ids(b"ACTI") {
            let s = subs(&src, acti);
            let Some(vmad) = field(&s, b"VMAD") else { continue };
            let Some(at) = vmad.windows(25).position(|w| w == b"MissionBoardFilterKeyword") else { continue };
            // The property's object value follows its type and flags bytes: the first KYWD FormID after the name.
            let keyword = (at + 25..at + 37).filter_map(|o| u32_at(vmad, o)).find(|&raw| src.0.sig(raw) == Some(*b"KYWD"));
            filters.insert(src.key(keyword.expect("filter keyword")).unwrap());
        }
        assert_eq!(filters.len(), 10, "{filters:?}");
        assert!(filters.contains(generic));
        for filter in &filters {
            assert!(b.quests.values().any(|q| q.keywords.contains(filter)), "no mission has {filter}");
        }
        println!("{}", serde_json::to_string(&b.quests["Starfield.esm|06B802"]).unwrap());
    }
}
