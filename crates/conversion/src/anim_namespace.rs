//! Namespaced output tree for converted weapon animations. FO76 re-authored weapon clips at the same paths as FO4 clips, so colliding clips
//! go under a namespace segment and the owning set is put into its RACE subgraph's `SAPT` chain ahead of the original. The shipped path
//! and the `SAPT` entry come from different phases and must match exactly, so the mapping lives here.

/// Directory segment inserted after `Animations` to hold converted clips. Named for the source game: every pair converts into FO4, so a shared segment would collide between converted mods.
pub const ANIM_NAMESPACE: &str = "FO76";

/// Animation trees eligible for namespacing: a lower-cased forward-slash prefix, the namespace insertion index and the weapon-set directory
/// index. Weapon and first-person trees only: shared trees stay skipped by the base-game dedup so converted clips never displace FO4's defaults.
const ELIGIBLE_TREES: &[(&str, usize, usize)] = &[
    ("actors/character/animations/weapon/", 3, 4),
    ("actors/character/_1stperson/animations/", 4, 4),
    ("actors/powerarmor/animations/weapons/", 3, 4),
    ("actors/powerarmor/_1stperson/animations/", 4, 4),
];

/// Directories directly under a first-person animation root that hold shared infrastructure, not a weapon's own set. The third-person trees
/// are already narrowed to `Weapon\`; the first-person roots hold weapon sets as direct children, so shared siblings are excluded by name.
const SHARED_ANIM_DIRS: &[&str] = &["common", "paired", "furniture", "pipboy", "loose"];

/// Namespaced twin of `path`, or `None` when it is not an eligible weapon or first-person animation path. Accepts
/// either separator and preserves the given one and the segment casing. `path` is relative to `Meshes/`.
pub fn namespaced_anim_path(path: &str) -> Option<String> {
    let forward = path.replace('\\', "/");
    let lower = forward.to_ascii_lowercase();
    let insert_at = ELIGIBLE_TREES
        .iter()
        .find_map(|(prefix, index, _)| lower.starts_with(prefix).then_some(*index))?;

    let mut segments: Vec<&str> = forward.split('/').collect();
    if segments.len() <= insert_at {
        return None;
    }
    // Already namespaced; inserting again would nest a second copy.
    if segments[insert_at].eq_ignore_ascii_case(ANIM_NAMESPACE) {
        return None;
    }
    let head = segments[insert_at];
    if SHARED_ANIM_DIRS
        .iter()
        .any(|shared| head.eq_ignore_ascii_case(shared))
    {
        return None;
    }
    // A loose clip sitting directly on the root is shared, not a weapon set.
    if insert_at + 1 == segments.len() && head.to_ascii_lowercase().ends_with(".hkx") {
        return None;
    }
    segments.insert(insert_at, ANIM_NAMESPACE);

    let separator = if path.contains('\\') { "\\" } else { "/" };
    Some(segments.join(separator))
}

/// Stable key for the weapon animation set containing `path`. A subgraph searches its own set, then several shared
/// fallback sets. Only the owning set is namespaced: a fallback is shared by every weapon in the grip, so a namespaced
/// twin there would hand all of them one FO76 weapon's clips ahead of FO4's compatible ones. Widening it failed in game.
pub fn animation_set_path_key(path: &str) -> Option<String> {
    namespaced_anim_path(path)?;

    let forward = path.replace('\\', "/");
    let lower = forward.to_ascii_lowercase();
    let root_at = ELIGIBLE_TREES
        .iter()
        .find_map(|(prefix, _, root_at)| lower.starts_with(prefix).then_some(*root_at))?;
    let segments: Vec<&str> = lower.split('/').collect();
    Some(segments.get(..=root_at)?.join("/"))
}

pub fn is_namespaced_anim_path(path: &str) -> bool {
    let forward = path.replace('\\', "/");
    let mut segments: Vec<&str> = forward.split('/').collect();
    let Some(index) = segments
        .iter()
        .position(|segment| segment.eq_ignore_ascii_case(ANIM_NAMESPACE))
    else {
        return false;
    };
    segments.remove(index);
    let without = segments.join("/").to_ascii_lowercase();
    ELIGIBLE_TREES
        .iter()
        .any(|(prefix, at, _)| *at == index && without.starts_with(prefix))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn namespaces_character_and_power_armor_weapon_sets_keeping_separator_and_case() {
        for (input, expected) in [
            (
                "Actors\\Character\\Animations\\Weapon\\Pistol",
                "Actors\\Character\\Animations\\FO76\\Weapon\\Pistol",
            ),
            (
                "Actors\\Character\\_1stPerson\\Animations\\SingleActionRevolver",
                "Actors\\Character\\_1stPerson\\Animations\\FO76\\SingleActionRevolver",
            ),
            (
                "Actors\\PowerArmor\\Animations\\Weapons\\M2",
                "Actors\\PowerArmor\\Animations\\FO76\\Weapons\\M2",
            ),
            (
                "Actors\\PowerArmor\\_1stPerson\\Animations\\Pistol",
                "Actors\\PowerArmor\\_1stPerson\\Animations\\FO76\\Pistol",
            ),
            (
                "actors/character/animations/weapon/SingleActionRevolver/wpnfiresingleready.hkx",
                "actors/character/animations/FO76/weapon/SingleActionRevolver/wpnfiresingleready.hkx",
            ),
        ] {
            assert_eq!(
                namespaced_anim_path(input).as_deref(),
                Some(expected),
                "{input}"
            );
        }
    }

    #[test]
    fn animation_set_key_groups_player_subdir_with_owning_weapon_only() {
        assert_eq!(
            animation_set_path_key("Actors\\Character\\Animations\\Weapon\\AlienRifle\\Player")
                .as_deref(),
            Some("actors/character/animations/weapon/alienrifle")
        );
        assert_ne!(
            animation_set_path_key("Actors\\Character\\Animations\\Weapon\\AlienRifle"),
            animation_set_path_key("Actors\\Character\\Animations\\Weapon\\GripRifleStraight")
        );
    }

    #[test]
    fn leaves_shared_and_locomotion_trees_alone() {
        for path in [
            "Actors\\Character\\Behaviors\\WeaponBehavior.hkx",
            "Actors\\Character\\CharacterAssets\\skeleton.hkx",
            "Actors\\Character\\Animations\\MT\\Neutral",
            "Actors\\Character\\Animations\\Paired",
            "Actors\\Character\\Animations",
            "Actors\\Character\\_1stPerson\\Animations\\Paired",
            "Actors\\Character\\_1stPerson\\Animations\\Common",
            "Actors\\Character\\_1stPerson\\Animations\\Pipboy",
            "Actors\\PowerArmor\\_1stPerson\\Animations\\Common",
            "Actors\\Character\\_1stPerson\\Animations\\idleteleport.hkx",
        ] {
            assert_eq!(namespaced_anim_path(path), None, "{path}");
        }
    }

    #[test]
    fn is_idempotent() {
        let once = namespaced_anim_path("Actors\\Character\\Animations\\Weapon\\Pistol").unwrap();
        assert_eq!(namespaced_anim_path(&once), None);
        assert!(is_namespaced_anim_path(&once));
        assert!(!is_namespaced_anim_path(
            "Actors\\Character\\Animations\\Weapon\\Pistol"
        ));
    }
}
