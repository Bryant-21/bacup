//! Engine-registered ActorValues: the engine creates `0x2BC + index` in the base master with no plugin
//! record.
//!
//! FO4 uses indexes 0..=205, FO76 0..=213, both minus 4 and 144 (real AVIF records). FO76 keeps FO4's index
//! for every value both games have.

/// FO76 slots holding a FO76-only value where FO4 registers an unrelated one (WorkshopState where FO4 has
/// DetectLifeRange, for example).
///
/// Slot 0x35F is the exception: ReflectMeleeDamage is FO4 ReflectDamage renamed, so it stays shared.
const FO76_ONLY_SLOTS: [u32; 7] = [0x2F5, 0x2FB, 0x300, 0x314, 0x315, 0x32C, 0x342];

/// FO76 engine actor values that FO4 does not register and SeventySix.esm references; each becomes an output
/// AVIF through [`conv_translate::engine_actor_values`]. Slots past 0x391 take the retail string-pool name
/// pinned by the MGEF fortifying them or the condition reading them; 0x393 and 0x398 pin none and are named
/// by id. PlayerLevel (0x32C) is excluded: its conditions lower to GetLevel.
// shortcut: the reference set is read from the retail ESM once; re-scan the source when it adds engine values.
pub const FO76_ENGINE_ACTOR_VALUES: &[conv_translate::engine_actor_values::EngineActorValue] = &[
    (0x2F5, "WorkshopState"),
    (0x315, "FallSpeedMult"),
    (0x38A, "WorkshopLevelObject"),
    (0x38B, "WorkshopLevel"),
    (0x392, "HealthPercent"),
    (0x393, "SeventySixActorValue0393"),
    (0x395, "ConsecutiveHitCount"),
    (0x396, "ActionPointsMax"),
    (0x397, "DamageRecieved"),
    (0x398, "SeventySixActorValue0398"),
    (0x399, "KillStreak"),
    (0x39A, "Fishing_MaxBobModifier"),
    (0x39C, "WeaponChargeUpSpeedMult"),
    (0x3A2, "WorldPetXpGainMult"),
];

fn is_fo4_hardcoded(object_id: u32) -> bool {
    (700..=905).contains(&object_id) && object_id != 704 && object_id != 844
}

/// The Fallout4.esm object id of the engine ActorValue that a source engine-registered id names, `None` when
/// FO4 registers none. For a FO76 source this excludes the FO76-only slots and the values past FO4's table
/// (906..=913).
pub(crate) fn fo4_hardcoded_actor_value(object_id: u32, fo76_source: bool) -> Option<u32> {
    (is_fo4_hardcoded(object_id) && !(fo76_source && FO76_ONLY_SLOTS.contains(&object_id))).then_some(object_id)
}

/// Starfield's engine-registered ActorValue ids: indexes 0..=251, skipping 4, 136, 138, 139, 144, 243 and
/// 244.
fn is_starfield_hardcoded(object_id: u32) -> bool {
    object_id.checked_sub(0x2BC).is_some_and(|index| index <= 251 && ![4, 136, 138, 139, 144, 243, 244].contains(&index))
}

pub(crate) fn base_master(target_game: &str) -> &'static str {
    if target_game.eq_ignore_ascii_case("starfield") { "Starfield.esm" } else { "Fallout4.esm" }
}

pub(crate) fn base_master_index<'a>(mut masters: impl Iterator<Item = &'a str>, target_game: &str) -> Option<usize> {
    masters.position(|m| m.eq_ignore_ascii_case(base_master(target_game)))
}

pub(crate) fn target_hardcoded_actor_value(target_game: &str, object_id: u32, fo76_source: bool) -> bool {
    if target_game.eq_ignore_ascii_case("starfield") {
        is_starfield_hardcoded(object_id)
    } else {
        fo4_hardcoded_actor_value(object_id, fo76_source).is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_ids_map_and_fo76_only_ids_do_not() {
        let fo4: Vec<u32> = (0..=205).filter(|i| *i != 4 && *i != 144).map(|i| i + 700).collect();
        assert!((0..2000).all(|id| is_fo4_hardcoded(id) == fo4.contains(&id)));
        for id in [0x2BC, 0x373, 0x35F, 0x387] {
            assert_eq!(fo4_hardcoded_actor_value(id, true), Some(id));
        }
        for id in [0x32C, 0x2F5, 0x38B, 0x2C0, 0x800] {
            assert_eq!(fo4_hardcoded_actor_value(id, true), None);
        }
        assert_eq!(fo4_hardcoded_actor_value(0x2F5, false), Some(0x2F5));
        assert_eq!(fo4_hardcoded_actor_value(0x342, false), Some(0x342));
        assert_eq!(fo4_hardcoded_actor_value(0x38B, false), None);
    }

    #[test]
    fn starfield_table_is_its_own() {
        assert_eq!(base_master("starfield"), "Starfield.esm");
        assert_eq!(base_master("fo4"), "Fallout4.esm");
        assert_eq!(base_master_index(["Fallout4.esm", "Starfield.esm"].into_iter(), "starfield"), Some(1));
        assert_eq!(base_master_index(["Fallout4.esm", "Starfield.esm"].into_iter(), "fo4"), Some(0));
        for id in [0x2BC, 0x2D4, 0x3B7] {
            assert!(target_hardcoded_actor_value("starfield", id, false));
        }
        assert!(!target_hardcoded_actor_value("fo4", 0x3B7, false));
        for id in [0x2C0, 0x344, 0x34C, 0x3AF, 0x3B0, 0x3B8, 0x2BB] {
            assert!(!target_hardcoded_actor_value("starfield", id, false));
        }
        assert_eq!(target_hardcoded_actor_value("fo4", 0x2F5, true), fo4_hardcoded_actor_value(0x2F5, true).is_some());
    }
}

