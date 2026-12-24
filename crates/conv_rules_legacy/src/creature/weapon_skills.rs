//! `LegacySkills/<plugin>.json`: each converted weapon's FNV/FO3 skill and requirements, which FO4's WEAP cannot
//! hold (B21_LegendsOfTheWasteland reads it for the skill damage bonus and the requirement penalty). Read from the
//! source `WEAP.DNAM`: skill (legacy actor-value index) at 104 in both games; FNV adds the Strength requirement at
//! 168 and the skill requirement at 200.

use std::path::Path;

use conv_core::error::ConversionError;
use conv_core::world::World as Out;
use serde::Serialize;

use super::{catalog_key, LEGENDS_RUNTIME_DIR};
use crate::translate::Family;

const SKILL_AT: usize = 104;
const FNV_STRENGTH_REQ_AT: usize = 168;
const FNV_SKILL_REQ_AT: usize = 200;
const FNV_DNAM_LEN: usize = 204;
const FIRST_SKILL_INDEX: i32 = 32;
const SKILL_COUNT: i32 = 14;
const FO3_BIG_GUNS: i32 = 33;
const FNV_GUNS: i32 = 41;

#[derive(Serialize)]
pub struct LegacySkillsOutput {
    pub version: u32,
    pub source_game: String,
    pub weapons: Vec<WeaponSkill>,
    #[serde(skip)]
    plugin: String,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct WeaponSkill {
    pub weapon: String,
    /// 0 = Barter .. 13 = Unarmed (the legacy index minus 32).
    pub skill: u8,
    pub skill_requirement: u32,
    pub strength_requirement: u32,
}

impl LegacySkillsOutput {
    pub fn write(&self, mod_path: &Path) -> Result<(), ConversionError> {
        let directory = mod_path.join(LEGENDS_RUNTIME_DIR).join("LegacySkills");
        std::fs::create_dir_all(&directory).map_err(ConversionError::external)?;
        std::fs::write(directory.join(format!("{}.json", self.plugin)), serde_json::to_vec_pretty(self).map_err(ConversionError::external)?).map_err(ConversionError::external)
    }

    pub fn path(mod_path: &Path, plugin: &str) -> std::path::PathBuf {
        mod_path.join(LEGENDS_RUNTIME_DIR).join("LegacySkills").join(format!("{plugin}.json"))
    }
}

/// `(skill slot, skill requirement, strength requirement)` of a source `WEAP.DNAM`. FO3 Big Guns (which FNV lacks)
/// becomes the weapon's `fo3_retarget::big_guns_skill` row, or Guns with a warning.
pub fn weapon_skill(dnam: &[u8], family: Family, editor_id: &str) -> Option<(u8, u32, u32)> {
    let mut index = i32::from_le_bytes(dnam.get(SKILL_AT..SKILL_AT + 4)?.try_into().ok()?);
    if family == Family::Fo3 && index == FO3_BIG_GUNS {
        index = crate::fo3_retarget::big_guns_skill(editor_id).unwrap_or_else(|| {
            eprintln!("warning: FO3 Big Guns weapon {editor_id:?} has no big_guns_weapons row; using Guns");
            FNV_GUNS
        });
    }
    let slot = u8::try_from(index - FIRST_SKILL_INDEX).ok().filter(|s| i32::from(*s) < SKILL_COUNT)?;
    let at = |o: usize| u32::from_le_bytes(dnam[o..o + 4].try_into().unwrap());
    let (skill_req, strength_req) = if family == Family::Fnv && dnam.len() >= FNV_DNAM_LEN { (at(FNV_SKILL_REQ_AT), at(FNV_STRENGTH_REQ_AT)) } else { (0, 0) };
    Some((slot, skill_req, strength_req))
}

pub fn prepare(family: Family, out: &Out) -> Option<LegacySkillsOutput> {
    let source = out.source.as_ref()?;
    let mut weapons = Vec::new();
    for &raw in source.form_ids(b"WEAP") {
        let Some(rec) = source.read(raw) else { continue };
        let editor_id = rec.first(b"EDID").map(conv_translate::default::zstring).unwrap_or_default();
        let Some((skill, skill_requirement, strength_requirement)) = rec.first(b"DNAM").and_then(|d| weapon_skill(d, family, &editor_id)) else { continue };
        let Some(target) = out.map_source(out.source_key(raw)) else { continue };
        if !out.is_target_plugin(target) || out.target_raw(target).and_then(|r| out.target_record(r)).is_none_or(|r| r.sig != *b"WEAP") {
            continue;
        }
        weapons.push(WeaponSkill { weapon: catalog_key(out, target), skill, skill_requirement, strength_requirement });
    }
    (!weapons.is_empty()).then(|| LegacySkillsOutput { version: 1, source_game: family.game().into(), weapons, plugin: out.target.name.clone() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_skill_and_fnv_requirements_from_source_dnam() {
        // FalloutNV.esm WeapNV9mmPistol DNAM: Guns (41), Strength 2, skill requirement 0.
        let mut dnam = vec![0u8; FNV_DNAM_LEN];
        dnam[SKILL_AT..SKILL_AT + 4].copy_from_slice(&41i32.to_le_bytes());
        dnam[FNV_STRENGTH_REQ_AT..FNV_STRENGTH_REQ_AT + 4].copy_from_slice(&2u32.to_le_bytes());
        dnam[FNV_SKILL_REQ_AT..FNV_SKILL_REQ_AT + 4].copy_from_slice(&75u32.to_le_bytes());
        assert_eq!(weapon_skill(&dnam, Family::Fnv, ""), Some((9, 75, 2)));
        assert_eq!(weapon_skill(&dnam[..136], Family::Fo3, ""), Some((9, 0, 0)));
        dnam[SKILL_AT..SKILL_AT + 4].copy_from_slice(&(-1i32).to_le_bytes());
        assert_eq!(weapon_skill(&dnam, Family::Fnv, ""), None);
        dnam[SKILL_AT..SKILL_AT + 4].copy_from_slice(&46i32.to_le_bytes());
        assert_eq!(weapon_skill(&dnam, Family::Fnv, ""), None);
        {
            let mut dnam = vec![0u8; 136];
            dnam[SKILL_AT..SKILL_AT + 4].copy_from_slice(&FO3_BIG_GUNS.to_le_bytes());
            // DLC02WeapFlamer -> Energy Weapons (34), CentaurSpitMissile -> Guns (41), unlisted -> Guns.
            assert_eq!(crate::fo3_retarget::big_guns_skill("DLC02WeapFlamer"), Some(34));
            assert_eq!(weapon_skill(&dnam, Family::Fo3, "DLC02WeapFlamer"), Some((2, 0, 0)));
            assert_eq!(weapon_skill(&dnam, Family::Fo3, "CentaurSpitMissile"), Some((9, 0, 0)));
            assert_eq!(weapon_skill(&dnam, Family::Fo3, "NotAWeaponRow"), Some((9, 0, 0)));
            assert_eq!(weapon_skill(&dnam, Family::Fnv, "DLC02WeapFlamer"), Some((1, 0, 0)));
        }
    }
}
