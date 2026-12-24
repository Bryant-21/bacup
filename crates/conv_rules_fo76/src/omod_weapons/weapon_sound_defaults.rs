//! Fills FO4 melee sound defaults into melee WEAP `DNAM` sound slots the FO76 sweep zeroed. On a melee
//! `animation_type` (hand-to-hand .. two-hand axe), a zero `sound_attack` (73), `sound_equip_sound` (93) or
//! `sound_unequip_sound` (97) gets the Fallout4.esm melee default, written with master byte 0. Guns are left
//! alone: their fire sounds come from KSSM keyword mappings, and a swing on a gun's attack slot would play
//! over them.

use conv_core::error::ConversionError;
use conv_core::world::World;

use super::{Ctx, Tally, records_of_sig};

const DEFAULTS: [(usize, u32); 3] = [
    (73, 0x0009_4307), // WPNSwingBaseballBat
    (93, 0x0024_98AE), // WPNGenericMeleeLargeEquipUp
    (97, 0x0015_26AC), // WPNEquipDown
];
const DNAM_MIN_LEN: usize = 105;
const DNAM_ANIMATION_TYPE: usize = 54;
const MELEE_ANIMATION_TYPES: std::ops::RangeInclusive<u8> = 0..=6;

pub fn run(world: &mut World<'_>, _: &Ctx) -> Result<Tally, ConversionError> {
    let mut report = Tally::default();
    for mut record in records_of_sig(world, b"WEAP") {
        let Some(dnam) = record.first_mut(b"DNAM") else { continue };
        if patch_dnam(dnam) {
            report.changed += 1;
            report.upserts.push(record);
        }
    }
    Ok(report)
}

fn patch_dnam(dnam: &mut [u8]) -> bool {
    if dnam.len() < DNAM_MIN_LEN || !MELEE_ANIMATION_TYPES.contains(&dnam[DNAM_ANIMATION_TYPE]) {
        return false;
    }
    let mut changed = false;
    for (at, form_id) in DEFAULTS {
        let slot = &mut dnam[at..at + 4];
        if slot == [0; 4] {
            slot.copy_from_slice(&form_id.to_le_bytes());
            changed = true;
        }
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fills_only_zero_slots_of_a_full_melee_dnam() {
        let mut dnam = vec![0u8; 105];
        dnam[DNAM_ANIMATION_TYPE] = 5;
        dnam[93..97].copy_from_slice(&7u32.to_le_bytes());
        assert!(patch_dnam(&mut dnam));
        assert_eq!(&dnam[73..77], &0x0009_4307u32.to_le_bytes(), "sound_attack");
        assert_eq!(&dnam[77..81], &[0; 4], "sound_attack_2d stays empty");
        assert_eq!(&dnam[93..97], &7u32.to_le_bytes());
        assert_eq!(&dnam[97..101], &0x0015_26ACu32.to_le_bytes(), "sound_unequip_sound");
        assert_eq!(&dnam[101..105], &[0; 4], "sound_fast_equip_sound stays empty");
        assert!(!patch_dnam(&mut dnam));
        assert!(!patch_dnam(&mut [0u8; 104]));
    }
}
