//! The `fo3:fo4` retarget table (`resources/fo3_fnv_retarget.json`): FO3 records (weapons, ammo, perks, skills, chems, aid,
//! food, misc items, ingredients, books, armor and apparel) that FNV.esm already provides. The FO3 run drops each listed
//! record from FO3.esm and points every FO3 reference at the FNV record, which FO3.esm reaches through its FNV.esm master.
//! `big_guns_weapons` gives the FNV skill of every FO3 Big Guns weapon (FNV has no Big Guns skill). Keys are
//! `LOCAL:Plugin` in the source plugins, before the merge renumbers DLC records.

use std::sync::LazyLock;

use serde::Deserialize;

pub const TABLE_JSON: &str = include_str!("../resources/fo3_fnv_retarget.json");

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SourceKey {
    pub plugin: String,
    pub local: u32,
}

impl SourceKey {
    pub fn parse(text: &str) -> Option<Self> {
        let (local, plugin) = text.split_once(':')?;
        let local = u32::from_str_radix(local, 16).ok().filter(|local| *local <= 0x00FF_FFFF)?;
        (!plugin.is_empty()).then(|| SourceKey { plugin: plugin.to_owned(), local })
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct Retarget {
    pub sig: String,
    pub editor_id: String,
    pub fo3: String,
    pub fnv: String,
    /// The FNV record's EditorID when it differs from the FO3 one (FO3 Big Guns falls back to Guns).
    #[serde(default)]
    pub fnv_editor_id: Option<String>,
    pub reason: String,
}

impl Retarget {
    pub fn fo3_key(&self) -> SourceKey {
        SourceKey::parse(&self.fo3).expect("retarget table keys are validated by its tests")
    }

    pub fn fnv_key(&self) -> SourceKey {
        SourceKey::parse(&self.fnv).expect("retarget table keys are validated by its tests")
    }

    pub fn fnv_editor_id(&self) -> &str {
        self.fnv_editor_id.as_deref().unwrap_or(&self.editor_id)
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct BigGunsWeapon {
    pub fo3: String,
    pub editor_id: String,
    pub skill: String,
    pub reason: String,
}

#[derive(Debug, Deserialize)]
pub struct RetargetTable {
    pub retarget: Vec<Retarget>,
    /// Reviewed candidates that stay in FO3.esm, with the reason.
    pub not_retargeted: Vec<Retarget>,
    pub big_guns_weapons: Vec<BigGunsWeapon>,
}

pub fn table() -> &'static RetargetTable {
    static TABLE: LazyLock<RetargetTable> =
        LazyLock::new(|| serde_json::from_str(TABLE_JSON).expect("resources/fo3_fnv_retarget.json is valid"));
    &TABLE
}

/// FO3/FNV actor value index of a skill AVIF EditorID (the WEAP DNAM skill field, `LegacySkills` slot + 32).
pub fn skill_actor_value(editor_id: &str) -> Option<i32> {
    Some(match editor_id {
        "AVBarter" => 32,
        "AVBigGuns" => 33,
        "AVEnergyWeapons" => 34,
        "AVExplosives" => 35,
        "AVLockpick" => 36,
        "AVMedicine" => 37,
        "AVMeleeWeapons" => 38,
        "AVRepair" => 39,
        "AVScience" => 40,
        "AVSmallGuns" => 41,
        "AVSneak" => 42,
        "AVSpeech" => 43,
        "AVThrowing" => 44,
        "AVUnarmed" => 45,
        _ => return None,
    })
}

pub fn big_guns_skill(fo3_editor_id: &str) -> Option<i32> {
    table()
        .big_guns_weapons
        .iter()
        .find(|weapon| weapon.editor_id.eq_ignore_ascii_case(fo3_editor_id))
        .and_then(|weapon| skill_actor_value(&weapon.skill))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    const FO3_PLUGINS: [&str; 6] =
        ["Fallout3.esm", "Anchorage.esm", "ThePitt.esm", "BrokenSteel.esm", "PointLookout.esm", "Zeta.esm"];
    const FNV_PLUGINS: [&str; 6] =
        ["FalloutNV.esm", "DeadMoney.esm", "HonestHearts.esm", "OldWorldBlues.esm", "LonesomeRoad.esm", "GunRunnersArsenal.esm"];

    /// A malformed or ambiguous row would retarget the wrong record or none: every key names a source plugin of
    /// its own game, no FO3 record is listed twice, and a row is either retargeted or kept, never both.
    #[test]
    fn every_row_names_one_source_record_of_each_game() {
        let table = table();
        let mut seen = BTreeSet::new();
        for row in table.retarget.iter().chain(&table.not_retargeted) {
            let (fo3, fnv) = (row.fo3_key(), row.fnv_key());
            assert!(FO3_PLUGINS.contains(&fo3.plugin.as_str()), "{}", row.fo3);
            assert!(FNV_PLUGINS.contains(&fnv.plugin.as_str()), "{}", row.fnv);
            assert!(matches!(row.sig.as_str(), "WEAP" | "AMMO" | "PERK" | "AVIF" | "ALCH" | "MISC" | "INGR" | "BOOK" | "ARMO" | "ARMA"), "{}", row.editor_id);
            assert!(!matches!(row.sig.as_str(), "WEAP" | "AMMO") || fo3.plugin == "Fallout3.esm", "{}", row.fo3);
            assert!(seen.insert(fo3), "{} listed twice", row.fo3);
        }
        for weapon in &table.big_guns_weapons {
            let key = SourceKey::parse(&weapon.fo3).unwrap();
            assert!(FO3_PLUGINS.contains(&key.plugin.as_str()), "{}", weapon.fo3);
            assert!(matches!(weapon.skill.as_str(), "AVSmallGuns" | "AVEnergyWeapons" | "AVExplosives"), "{}", weapon.editor_id);
        }
    }

    /// FNV reuses AVThrowing as Survival, so FO3's unused Throwing must never land on it; Big Guns, which FNV
    /// retired, falls back to Guns.
    #[test]
    fn skills_retarget_by_meaning_not_by_editor_id() {
        let table = table();
        let avif = |eid: &str| table.retarget.iter().find(|row| row.sig == "AVIF" && row.editor_id == eid);
        assert!(avif("AVThrowing").is_none());
        assert!(table.not_retargeted.iter().any(|row| row.editor_id == "AVThrowing"));
        assert_eq!(avif("AVBigGuns").unwrap().fnv_editor_id(), "AVSmallGuns");
        assert_eq!(avif("AVSmallGuns").unwrap().fnv_editor_id(), "AVSmallGuns");
        assert_eq!(big_guns_skill("WeapUniqueBurnmaster"), Some(34));
        assert_eq!(big_guns_skill("WeapUniqueMIRV"), Some(35));
        assert_eq!(big_guns_skill("WeapUniqueMS18Minigun"), Some(41));
        assert_eq!(big_guns_skill("WeapLaserPistol"), None);
        {
            let table = super::table();
            for name in conv_rules_fo76::misc::FO3_CHILD_ARMOR {
                assert!(table.retarget.iter().any(|row| row.sig == "ARMO" && row.fnv_editor_id() == *name), "{name}");
            }
        }
    }
}
