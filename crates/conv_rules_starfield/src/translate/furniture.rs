//! The pose of Starfield furniture. FO4's people play a furniture's animation by an `AnimFurn*` keyword their race
//! knows. It knows none of Starfield's, so nobody sat, slept or leaned, and a scene or package that waits for it hung.

use super::seed::editor_id;
use super::vehicles::add_fo4_keyword;
use conv_translate::driver::Cand;
use conv_translate::world::{Outcome, World};

/// `Fallout4.esm` `AnimFurnGuardPost`: stands there, whatever Starfield does in it.
const STAND: u32 = 0x05_DD9C;

/// Words in Starfield's pose keywords -> the `Fallout4.esm` keyword, or `None` for one FO4 plays already (kept FO4
/// EditorIDs), one no person uses (creatures, robots, ladders) and workbenches. The first match counts.
const POSES: &[(&[&str], Option<u32>)] = &[
    (&["animfurnbarstool", "animfurnbartender", "animfurnbedanims", "animfurncouch", "animfurntable", "animfurntpose"], None),
    (&["ambush", "graze", "perch", "wallow", "bask", "feeding", "robot", "terrormorph", "whale", "eyetest", "unityastronaut"], None),
    (&["rover", "moonjumper", "ladder", "door", "secretpanel", "powercycle", "absorbpower", "workbench"], None),
    (&["sleep_floor"], Some(0x03_ADA2)),
    (&["bed", "medpod", "charactergen", "playerwakeup", "surgery"], Some(0x0B_C262)),
    (&["sleep"], None),
    (&["benchpress"], Some(STAND)),
    (&["pushup"], Some(0x1A_C041)),
    (&["stool"], Some(0x07_4EC7)),
    (&["captive_kneeling", "kneel_surrender"], Some(0x18_33EA)),
    (&["praying"], Some(0x24_69C5)),
    (&["plant"], Some(0x0C_A063)),
    (&["welderhigh"], Some(0x13_0532)),
    (&["welderkneeling"], Some(0x13_052E)),
    (&["welder"], Some(0x13_0531)),
    (&["toolkneeling"], Some(0x0D_96C2)),
    (&["hammer"], Some(0x0D_96C8)),
    (&["repair"], Some(0x0D_96CC)),
    (&["wounded", "injured"], Some(0x0D_EDD3)),
    (&["sitfloor", "sitonground", "sitledge", "sitwall", "crouch", "searchingfloor", "onground", "kneeling"], Some(0x02_99C3)),
    (&["bartopback", "tableleanback", "railleanback", "walllean", "leanback"], Some(0x02_4831)),
    (&["lookingatmap"], Some(0x16_BAE2)),
    (&["bartop", "raillean", "desklean"], Some(0x0C_18A2)),
    (&["clipboard", "dataslate", "landingcrew", "inventory"], Some(0x18_3AD5)),
    (&["sweep", "raking"], Some(0x03_66B7)),
    (&["rummage", "suitcase", "searchingcar", "bookshelf"], Some(0x1A_03E5)),
    (&["chair", "bench", "sit", "seat", "executive", "bored", "analyze"], Some(0x03_0BB2)),
];

fn pose<'a>(keywords: impl Iterator<Item = &'a str>) -> Option<u32> {
    let names: Vec<String> = keywords
        .map(str::to_ascii_lowercase)
        .filter(|k| (k.starts_with("animfurn") || k.starts_with("animflavor")) && k != "animfurnalloweating")
        .collect();
    if names.is_empty() {
        return None;
    }
    let named = |words: &[&str]| words.iter().any(|w| names.iter().any(|n| n.contains(w)));
    POSES.iter().find(|(words, _)| named(words)).map_or(Some(STAND), |(_, keyword)| *keyword)
}

pub fn furniture_pose(world: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig == *b"FURN" {
        let keywords: Vec<String> = c.rec.subs.iter().filter(|s| s.sig == *b"KWDA")
            .flat_map(|s| s.data.chunks_exact(4))
            .filter_map(|id| editor_id(world, u32::from_le_bytes(id.try_into().unwrap())))
            .collect();
        if let Some(keyword) = pose(keywords.iter().map(String::as_str)) {
            add_fo4_keyword(world, c, keyword);
        }
    }
    Outcome::KEEP
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starfield_poses_are_fo4s() {
        let of = |keywords: &[&str]| pose(keywords.iter().copied());
        assert_eq!(of(&["AnimFlavorChairNoDeskRandom", "AnimFurnChair", "FurnitureClassRelaxation"]), Some(0x03_0BB2));
        assert_eq!(of(&["AnimFurnStool"]), Some(0x07_4EC7), "a tall one; short stools are chairs in Starfield too");
        assert_eq!(of(&["AnimFlavorBarStoolRandom", "AnimFurnBarStool"]), None, "FO4's own keyword");
        assert_eq!(of(&["AnimFurnSurgicalBed_Angle"]), Some(0x0B_C262));
        assert_eq!(of(&["AnimFurnSleep"]), None, "a creature's");
        assert_eq!(of(&["AnimFurnSitFloorCaptive_WallLean"]), Some(0x02_99C3));
        assert_eq!(of(&["AnimFlavorCoffeeCup", "AnimFurnLeaningBartopBack"]), Some(0x02_4831));
        assert_eq!(of(&["AnimFurnMQ101_HellerTechReader"]), Some(STAND), "scenes have a pose of their own");
        assert_eq!(of(&["AnimFurnResearchWorkbench"]), None);
        assert_eq!(of(&["AnimFurnAllowEating"]), None);
        assert_eq!(of(&["ShipDockingMarker"]), None);
    }
}
