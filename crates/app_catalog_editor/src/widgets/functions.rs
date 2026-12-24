//! Ids are FO76's numbering, as Tales reads them (`Fo76Conditions.h` `ClassifyFunction`). Fallout 4 names and
//! parameter types come from Fallout4.exe's script function table; FO76 names from the Tales RE notes.

pub const FALLOUT4: &str = "Fallout 4";
pub const FO76: &str = "FO76 / needs Tales systems";

pub const INVENTORY: &[&str] =
    &["ALCH", "AMMO", "ARMO", "BOOK", "CMPO", "FLST", "INGR", "KEYM", "LVLI", "MISC", "NOTE", "OMOD", "WEAP"];
pub const REFERENCE: &[&str] = &["REFR", "ACHR"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParamKind {
    Form,
    Int,
    Sex,
    ConditionForm,
    Region,
    Fo76Key,
}

#[derive(Debug, Clone, Copy)]
pub struct Param {
    pub name: &'static str,
    pub kind: ParamKind,
    pub signatures: &'static [&'static str],
}

#[derive(Debug, Clone, Copy)]
pub struct Function {
    pub id: i64,
    pub name: &'static str,
    pub group: &'static str,
    pub params: &'static [Param],
    pub note: &'static str,
}

const fn form(name: &'static str, signatures: &'static [&'static str]) -> Param {
    Param { name, kind: ParamKind::Form, signatures }
}

const fn kind(name: &'static str, kind: ParamKind) -> Param {
    Param { name, kind, signatures: &[] }
}

const fn f(id: i64, name: &'static str, group: &'static str, params: &'static [Param], note: &'static str) -> Function {
    Function { id, name, group, params, note }
}

const QUEST: Param = form("Quest", &["QUST"]);
const KEYWORD: Param = form("Keyword", &["KYWD"]);
const LOCATION: Param = form("Location", &["LCTN"]);
const REF_TYPE: Param = form("RefType", &["LCRT"]);
const KEYWORD_OR_LIST: Param = form("Keyword or list", &["KYWD", "FLST"]);
const ITEM: Param = form("Item", INVENTORY);
const STAGE: Param = kind("Stage", ParamKind::Int);

pub static FUNCTIONS: &[Function] = &[
    f(1, "GetDistance", FALLOUT4, &[form("Reference", REFERENCE)], ""),
    f(5, "GetLocked", FALLOUT4, &[], ""),
    f(14, "GetValue", FALLOUT4, &[form("Actor value", &["AVIF"])], ""),
    f(47, "GetItemCount", FALLOUT4, &[ITEM], ""),
    f(58, "GetStage", FALLOUT4, &[QUEST], ""),
    f(65, "GetLockLevel", FALLOUT4, &[], ""),
    f(69, "GetIsRace", FALLOUT4, &[form("Race", &["RACE"])], ""),
    f(70, "GetIsSex", FALLOUT4, &[kind("Sex", ParamKind::Sex)], ""),
    f(72, "GetIsID", FALLOUT4, &[form("Object", &[])], "An empty parameter answers 0, as FO76 does."),
    f(74, "GetGlobalValue", FALLOUT4, &[form("Global", &["GLOB"])], "An empty parameter answers -1, as FO76 does."),
    f(77, "GetRandomPercent", FALLOUT4, &[], ""),
    f(80, "GetLevel", FALLOUT4, &[], ""),
    f(
        149,
        "GetIsCurrentWeather",
        FALLOUT4,
        &[form("Weather", &["WTHR", "FLST"]), kind("Region (FO76)", ParamKind::Region)],
        "With a region, true while the player is inside it and the weather matches.",
    ),
    f(170, "GetDayOfWeek", FALLOUT4, &[], ""),
    f(182, "GetEquipped", FALLOUT4, &[ITEM], ""),
    f(300, "IsInInterior", FALLOUT4, &[], ""),
    f(359, "GetInCurrentLocation", FALLOUT4, &[LOCATION], "An empty parameter answers 0, as FO76 does."),
    f(448, "HasPerk", FALLOUT4, &[form("Perk", &["PERK"])], ""),
    f(543, "GetQuestCompleted", FALLOUT4, &[QUEST], ""),
    f(560, "HasKeyword", FALLOUT4, &[KEYWORD], ""),
    f(561, "HasRefType", FALLOUT4, &[REF_TYPE], ""),
    f(562, "LocationHasKeyword", FALLOUT4, &[KEYWORD], ""),
    f(563, "LocationHasRefType", FALLOUT4, &[REF_TYPE], ""),
    f(565, "GetIsEditorLocation", FALLOUT4, &[LOCATION], ""),
    f(682, "WornHasKeyword", FALLOUT4, &[KEYWORD_OR_LIST], ""),
    f(788, "LocationHasPlayerOwnedWorkshop", FALLOUT4, &[], ""),
    // FO76 ids Tales answers with a Fallout 4 function.
    f(276, "IsInInteriorAcousticSpace (as IsInInterior)", FO76, &[], ""),
    f(828, "GetIsPlayer", FO76, &[], ""),
    f(833, "FO76 833 (as GetStageDone)", FO76, &[QUEST, STAGE], ""),
    f(837, "IsActivePlayer", FO76, &[], ""),
    f(844, "GetIsCurrentLocationExact (as GetInCurrentLocation)", FO76, &[LOCATION], ""),
    f(854, "HasActiveMagicEffect", FO76, &[form("Magic effect", &["MGEF"])], ""),
    f(856, "GetQuestRunningUnique", FO76, &[QUEST], ""),
    f(865, "IsInWeather", FO76, &[form("Weather", &["WTHR"])], ""),
    f(876, "IsQuestActive", FO76, &[QUEST], ""),
    f(917, "GetStageDonePlayerInstance", FO76, &[QUEST, STAGE], ""),
    f(5004, "FO76 5004 (as GetQuestRunning)", FO76, &[QUEST], ""),
    f(10016, "GetIsDisguisedWithKeyword (as WornHasKeyword)", FO76, &[KEYWORD_OR_LIST], ""),
    // Tales providers.
    f(579, "EditorLocationHasKeyword", FO76, &[KEYWORD], "Includes keywords Tales' ESS roll added."),
    f(
        737,
        "Current weather has keyword",
        FO76,
        &[kind("FO76 weather keyword", ParamKind::Fo76Key)],
        "Reads fishing's FO76 weather table; only FO76 keywords match.",
    ),
    f(765, "IsTimeSpanAnyNight", FO76, &[], ""),
    f(
        846,
        "GetActorValueForCurrentLocation",
        FO76,
        &[kind("Actor value", ParamKind::Fo76Key)],
        "Only SQ_VerdantSeasonAV (SeventySix 00129D), always 0.",
    ),
    f(
        849,
        "GetIsInRegion",
        FO76,
        &[kind("Region", ParamKind::Region)],
        "FO76 regions only; nuke regions follow live zones.",
    ),
    f(853, "HasLearnedRecipe", FO76, &[form("Recipe", &["COBJ"])], "An empty parameter answers 0, as FO76 does."),
    f(857, "GetNumTimesCompletedQuest", FO76, &[QUEST], ""),
    f(
        875,
        "IsTrueForConditionForm",
        FO76,
        &[kind("Condition form", ParamKind::ConditionForm)],
        "Run on the subject or target only.",
    ),
    f(906, "HasCompletedChallenge", FO76, &[kind("FO76 challenge", ParamKind::Fo76Key)], ""),
    f(938, "HasActiveChallenge", FO76, &[kind("FO76 challenge", ParamKind::Fo76Key)], ""),
    f(5002, "GetIsInDailyOps", FO76, &[], ""),
    f(8007, "LocationHierarchyHasKeyword", FO76, &[KEYWORD], ""),
    f(10017, "GetIsPlayerGhoul", FO76, &[], ""),
    // Fixed answers.
    f(859, "HasEntitlement", FO76, &[], "Always 1."),
    f(898, "GetWorldType", FO76, &[], "Always 1 (Adventure)."),
    f(915, "IsPlayerFO1Member", FO76, &[], "Always 1."),
    f(916, "IsServerOverEWSActorBudget", FO76, &[], "Always 0."),
    f(936, "CAMP weather station has keyword", FO76, &[], "Always 0."),
    f(940, "HasActivePet", FO76, &[], "Always 0."),
    f(941, "GetPetLevel", FO76, &[], "Always 0."),
    f(5006, "GetIsInExpedition", FO76, &[], "Always 0."),
    f(5007, "CAMP weather station present", FO76, &[], "Always 0."),
    f(8005, "IsFishingBaitSelected", FO76, &[], "Always 0."),
    f(10013, "GetPublicEventHasMutation", FO76, &[], "Always 0."),
    f(11001, "LocationHasEventQuest", FO76, &[], "Always 0."),
];

pub fn by_id(id: i64) -> Option<&'static Function> {
    FUNCTIONS.iter().find(|function| function.id == id)
}

pub fn label(id: i64) -> String {
    by_id(id).map_or_else(|| format!("Unsupported ({id})"), |function| format!("{} ({id})", function.name))
}

/// Ids Tales answers itself (`Fo76Conditions.h` providers), as opposed to through a Fallout 4 function.
pub const TALES_PROVIDERS: [i64; 13] = [579, 737, 765, 846, 8007, 849, 853, 857, 875, 906, 938, 5002, 10017];

pub const ANSWERED_FO4: &str = "Fallout 4";
pub const ANSWERED_TALES: &str = "Tales";
pub const FALLS_BACK: &str = "falls back";

/// Who answers a check in game: Fallout 4's condition, Tales, or nobody (the whole list falls back).
pub fn answered_by(id: Option<i64>) -> &'static str {
    let Some(function) = id.and_then(by_id) else { return FALLS_BACK };
    if TALES_PROVIDERS.contains(&function.id) || function.note.starts_with("Always") {
        ANSWERED_TALES
    } else {
        ANSWERED_FO4
    }
}

pub fn answer_role(answer: &str) -> &'static str {
    match answer {
        ANSWERED_FO4 => "success",
        ANSWERED_TALES => "accent",
        _ => "error",
    }
}

/// The constant a fixed-answer function ("Always N") yields; 846 is always 0 as well.
pub fn fixed_answer(id: i64) -> Option<f64> {
    if id == 846 {
        return Some(0.0);
    }
    let digit = by_id(id)?.note.strip_prefix("Always ")?.chars().next()?.to_digit(10)?;
    Some(f64::from(digit))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_has_unique_ids_and_known_answers() {
        let mut ids: Vec<_> = FUNCTIONS.iter().map(|function| function.id).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), FUNCTIONS.len());
        assert_eq!(fixed_answer(859), Some(1.0));
        assert_eq!(fixed_answer(940), Some(0.0));
        assert_eq!(fixed_answer(846), Some(0.0));
        assert_eq!(fixed_answer(448), None);
        assert_eq!(answered_by(Some(448)), ANSWERED_FO4);
        assert_eq!(answered_by(Some(765)), ANSWERED_TALES);
        assert_eq!(answered_by(Some(105)), FALLS_BACK);
        assert_eq!(label(448), "HasPerk (448)");
        assert_eq!(label(1), "GetDistance (1)");
        assert_eq!(label(105), "Unsupported (105)");
    }
}
