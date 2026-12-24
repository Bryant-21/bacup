const SHARED_ACTOR_TREES: [&str; 4] =
    ["actors/character/", "actors/powerarmor/", "actors/supermutant/", "actors/scorched/"];
const GENERIC_SUBSTRINGS: [&str; 2] = ["/common/", "/emotes/"];
const GENERIC_SUFFIXES: [&str; 4] = ["/common", "/paired", "/animations", "/emotes"];
const RACE_SUBDIRS: [&str; 2] = ["/player", "/synth"];

/// Shared grip/class keywords (`AnimsGrip*`) whose animation paths already exist in the target game.
pub fn is_grip_keyword(editor_id: &str) -> bool {
    editor_id.starts_with("AnimsGrip")
}

/// True when `path` should be INCLUDED, i.e. it is not a generic fallback directory. Only paths under the shared
/// human/power-armor trees are filtered; creature `/animations` dirs always pass. With `weapon_name`, a path under
/// a shared tree must contain a segment naming the weapon (case-insensitive); race subdirs pass when nested under a
/// matching weapon folder.
pub fn is_fallback_path(path: &str, weapon_name: Option<&str>) -> bool {
    let lower = path.to_lowercase().replace('\\', "/");

    let is_shared = SHARED_ACTOR_TREES
        .iter()
        .any(|tree| lower.starts_with(tree) || lower.contains(&format!("/{tree}")));
    if !is_shared {
        return true;
    }
    if GENERIC_SUBSTRINGS.iter().any(|sub| lower.contains(sub)) {
        return false;
    }
    if GENERIC_SUFFIXES.iter().any(|suffix| lower.ends_with(suffix)) {
        return false;
    }
    if RACE_SUBDIRS.iter().any(|suffix| lower.ends_with(suffix)) {
        // Bare race subdirs are generic; nested under the weapon's own folder they are its race copies.
        let parent = &lower[..lower.rfind('/').unwrap_or(0)];
        let parent_leaf = parent.rsplit('/').next().unwrap_or(parent);
        return weapon_name.is_some_and(|w| !w.is_empty() && parent_leaf.contains(&w.to_lowercase()));
    }
    if let Some(weapon) = weapon_name.filter(|w| !w.is_empty()) {
        let weapon = weapon.to_lowercase();
        if !lower.split('/').any(|segment| segment.contains(&weapon)) {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok(path: &str) -> bool {
        is_fallback_path(path, None)
    }

    fn ok_for(path: &str, weapon: &str) -> bool {
        is_fallback_path(path, Some(weapon))
    }

    #[test]
    fn grip_keywords() {
        assert!(is_grip_keyword("AnimsGripPistol"));
        assert!(is_grip_keyword("AnimsGripRifleStraight"));
        assert!(is_grip_keyword("AnimsGripHeavy"));
        for not in ["AnimsGaussPistol", "Anims44", "AnimsBlackPowderRifle", ""] {
            assert!(!is_grip_keyword(not), "{not}");
        }
    }

    #[test]
    fn generic_directories_are_filtered() {
        assert!(ok("Actors/Character/Animations/Weapon/GaussShotgun"));
        assert!(ok("Actors/Character/_1stPerson/Animations/GaussShotgun"));
        assert!(!ok("Actors/Character/Animations/Common"));
        assert!(!ok("Actors/Character/Animations/Player"));
        assert!(!ok("Actors/Character/Animations"));
        assert!(!ok("Actors/Character/_1stPerson/Animations/Paired"));
        assert!(ok("Actors/Snallygaster/Animations"));
        assert!(ok("Actors/Deathclaw/Animations/Attack"));
        assert!(ok("Actors/ZetanInvader/Animations"));
        assert!(ok("Actors/DLC04Scorchbeast/Animations"));
        assert!(ok("Weapons/GaussShotgun/Animations"));
        assert!(!ok("Actors/Character/Animations/Common/Emotes/Female"));
        assert!(!ok("Actors/Character/Animations/Common/Something"));
        assert!(!ok("Actors/Character/Animations/Emotes"));
    }

    #[test]
    fn weapon_name_filtering() {
        assert!(ok_for("Actors/Character/Animations/Weapon/GaussPistol", "GaussPistol"));
        assert!(ok_for("Actors/Character/_1stPerson/Animations/GaussPistol", "GaussPistol"));
        assert!(!ok_for("Actors/PowerArmor/Animations/Weapons/GammaGun", "GaussPistol"));
        assert!(!ok_for("Actors/Character/Animations/Weapon/Pistol", "GaussPistol"));
        assert!(!ok_for("Actors/PowerArmor/Animations/Grips/Pistol", "GaussPistol"));
        assert!(ok_for("Weapons/SomeOtherWeapon/Animations", "GaussPistol"));
        assert!(ok_for("Actors/Snallygaster/Animations", "GaussPistol"));
    }

    #[test]
    fn race_subdirs_pass_only_under_the_matching_weapon() {
        assert!(ok_for("Actors/Character/Animations/Weapon/GaussPistol/Player", "GaussPistol"));
        assert!(ok_for("Actors/Character/Animations/Weapon/GaussPistol/Synth", "GaussPistol"));
        assert!(!ok_for("Actors/Character/Animations/Player", "GaussPistol"));
        assert!(!ok_for("Actors/Character/Animations/Weapon/GammaGun/Player", "GaussPistol"));
    }
}
