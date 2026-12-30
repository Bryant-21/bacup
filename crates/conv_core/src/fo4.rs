//! FO4 target facts that more than one pair's rules check.

/// The CTDA function table's ceiling and blank slots live with the CK-compatibility validator.
pub use esp_authoring_core::editor::validate::fo4_condition_function_exists as condition_function_exists;

/// FO4's NPC_ TPTA has 13 template slots; slot `i` sets ACBS template flag bit `i`.
pub const TPTA_SLOTS: usize = 13;

pub fn tpta_template_flags(slot_in_use: impl Fn(usize) -> bool) -> u16 {
    (0..TPTA_SLOTS).filter(|&i| slot_in_use(i)).fold(0, |f, i| f | 1 << i)
}

/// The ACBS template flags to write, `None` to leave them. With a TPTA they follow its slots. Without one
/// the actor templates every flagged slot off its TPLT, so they stay; an FO76 source loses bit 13, its
/// Gender template, which FO4 lacks (bits 0..12 mean the same in both).
pub fn acbs_template_flags(tpta_flags: Option<u16>, current: u16, fo76_source: bool) -> Option<u16> {
    const FO4_TEMPLATE_FLAGS: u16 = (1 << TPTA_SLOTS) - 1;
    tpta_flags.or(fo76_source.then_some(current & FO4_TEMPLATE_FLAGS))
}

/// `dtEnergy`: the resistance beside an armor's rating, which covers physical damage alone.
pub const DT_ENERGY: u32 = 0x06_0A81;

/// What FNV/FO3 armor stops of every damage type, as an FO4 rating. FNV's threshold already is on the scale of FO4's armor
/// (combat armor 15 in both). FO3's rating is hundredths of a percent, and half the percentage is on that scale (combat armor 32%).
pub fn legacy_armor_rating(rating: i16, threshold: f32) -> u16 {
    let threshold = if threshold.is_finite() { threshold } else { 0.0 };
    (f32::from(rating) / 200.0).ceil().max(threshold.round()).clamp(0.0, f32::from(u16::MAX)) as u16
}

/// FNV/FO3 `BMDT` biped flags → FO4 `BOD2` slots (bit `n` is slot `30 + n`). Every legacy slot lands on an FO4
/// slot; Upper Body expands to the body and under-armor set a legacy outfit claims.
pub fn legacy_biped_slots(source: u32) -> u32 {
    const UPPER_BODY: u32 = (1 << 3) | (1 << 6) | (1 << 7) | (1 << 8) | (1 << 9) | (1 << 10);
    const SLOT_MAP: [(u32, u32); 20] = [
        // Head hides the face under a closed helmet; FO4's is FaceGen Head (32), its slot 30 only the top hair.
        (0, 0),
        (0, 2),
        (1, 0),
        (3, 4),
        (4, 5),
        (5, 25),
        (6, 30),
        (7, 24),
        (8, 20),
        (9, 16),
        (10, 0),
        (11, 17),
        (12, 26),
        (13, 27),
        (14, 19),
        (15, 20),
        (16, 19),
        // BodyAddOn1-3 take FO4 slots 41/44/45: none of them is a headgear or face slot, and the
        // fixed 33-40 set of a legacy outfit never claims them.
        (17, 11),
        (18, 14),
        (19, 15),
    ];
    let base = if source & (1 << 2) != 0 { UPPER_BODY } else { 0 };
    SLOT_MAP.iter().fold(base, |t, (s, d)| t | (((source >> s) & 1) << d))
}

/// FO4's entry-point table length (`Fallout4.esm` CK, `entry_points_enum`).
pub const PERK_ENTRY_POINTS: u8 = 158;
const PERK_MAX_ENTRY_POINT_FUNCTION: u8 = 15;
const PERK_MAX_EPFT: u8 = 8;

/// Why FO4 has no handler for a PERK entry-point effect (`DATA` entry point and function, `EPFT`), or
/// `None` when every part is in FO4's tables.
pub fn perk_entry_point_unsupported(entry_point: u8, function: u8, epft: u8) -> Option<String> {
    if entry_point >= PERK_ENTRY_POINTS {
        Some(format!("FO4 has no entry point {entry_point}"))
    } else if function > PERK_MAX_ENTRY_POINT_FUNCTION {
        Some(format!("FO4 has no entry point function {function}"))
    } else if epft > PERK_MAX_EPFT {
        Some(format!("FO4 has no entry point value type {epft}"))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn template_flags_follow_tpta_else_keep_fo4_bits() {
        assert_eq!(tpta_template_flags(|i| i == 6 || i == 12), 0x0040 | 0x1000);
        assert_eq!(acbs_template_flags(Some(0x41), 0x3FFF, false), Some(0x41));
        assert_eq!(acbs_template_flags(Some(0x41), 0x3FFF, true), Some(0x41));
        // FO76 LvlSupermutantMixed: TPLT only, every slot plus Gender.
        assert_eq!(acbs_template_flags(None, 0x3FFF, true), Some(0x1FFF));
        assert_eq!(acbs_template_flags(None, 0x41, false), None);
    }

    #[test]
    fn legacy_armor_lands_on_fo4_ratings() {
        assert_eq!(legacy_armor_rating(0, 15.0), 15);
        assert_eq!(legacy_armor_rating(3200, 0.0), 16);
        assert_eq!(legacy_armor_rating(100, 0.0), 1);
        assert_eq!(legacy_armor_rating(2000, 10.0), 10);
        assert_eq!(legacy_armor_rating(0, f32::NAN), 0);
    }

    #[test]
    fn every_legacy_biped_slot_lands_on_an_fo4_slot() {
        let outfit = legacy_biped_slots(1 << 2);
        assert_eq!(outfit, 0x7C8);
        for bit in (0..20).filter(|b| *b != 2) {
            let mapped = legacy_biped_slots(1 << bit);
            assert_ne!(mapped, 0, "legacy biped bit {bit} has no FO4 slot");
            if matches!(bit, 5 | 7 | 12 | 13 | 17 | 18 | 19) {
                assert_eq!(mapped & outfit, 0, "legacy biped bit {bit} collides with the upper-body set");
            }
        }
        assert_eq!(legacy_biped_slots(1), 1 | 1 << 2, "a closed helmet hides the face");
        assert_eq!(legacy_biped_slots(1 << 1 | 1 << 9 | 1 << 10) & 1 << 2, 0, "a hat does not");
        // LucasSimmsBadge (FNV ARMA 08A3CD) is BodyAddOn1.
        assert_eq!(legacy_biped_slots(1 << 17), 1 << 11);
    }
}
