//! `fix_water_spell_refs`: FO4 WATR spell slots hold a SPEL only. XNAM (ConsumeSpell, applied when the water
//! is drunk) is repointed at the FO4 drinking spell paired with the ContactSpell, as Fallout4.esm's own waters
//! pair them; YNAM (ContactSpell) is dropped when it is not a SPEL. Pair-agnostic: runs for any source game.

use conv_core::error::ConversionError;
use crate::Sig;

const FO4_MASTER: &str = "Fallout4.esm";
const WATER_RADIATION_DRINKING: u32 = 0x02_4FBF;
const WATER_RADIATION_HIGH_HAZARD: u32 = 0x1F_E6A3;
const WATER_RADIATION_HIGH_DRINKING: u32 = 0x1F_E6A4;

fn form_id(data: &[u8]) -> Option<u32> {
    Some(u32::from_le_bytes(data.try_into().ok()?))
}

/// `masters` is the target's master list; `signature_of` answers the signature of a target-file FormID.
pub fn repair_water_spell_refs(
    subs: &mut Vec<(Sig, Vec<u8>)>,
    masters: &[String],
    signature_of: &mut dyn FnMut(u32) -> Option<Sig>,
) -> Result<u32, ConversionError> {
    let fo4 = masters.iter().position(|m| m.eq_ignore_ascii_case(FO4_MASTER));
    let is_fo4 = |raw: u32| fo4 == Some((raw >> 24) as usize);
    let drinking_local = match subs.iter().find(|(sig, _)| sig == b"YNAM").and_then(|(_, d)| form_id(d)) {
        Some(raw) if is_fo4(raw) && raw & 0x00FF_FFFF == WATER_RADIATION_HIGH_HAZARD => WATER_RADIATION_HIGH_DRINKING,
        _ => WATER_RADIATION_DRINKING,
    };
    let drinking = || {
        fo4.map(|index| ((index as u32) << 24) | drinking_local)
            .ok_or_else(|| ConversionError::InvalidData(format!("fix_water_spell_refs: {FO4_MASTER} is not a target master")))
    };
    let mut is_spell = |data: &[u8]| {
        form_id(data).is_some_and(|raw| raw & 0x00FF_FFFF != 0 && signature_of(raw) == Some(*b"SPEL"))
    };

    let mut changed = 0;
    let mut has_consume = false;
    let mut kept = Vec::with_capacity(subs.len());
    for (sig, data) in subs.drain(..) {
        match &sig {
            b"XNAM" => {
                has_consume = true;
                if is_spell(&data) {
                    kept.push((sig, data));
                } else {
                    kept.push((sig, drinking()?.to_le_bytes().to_vec()));
                    changed += 1;
                }
            }
            b"YNAM" if !is_spell(&data) => changed += 1,
            _ => kept.push((sig, data)),
        }
    }
    *subs = kept;
    if !has_consume && let Some(at) = subs.iter().position(|(sig, _)| sig == b"YNAM") {
        subs.insert(at, (*b"XNAM", drinking()?.to_le_bytes().to_vec()));
        changed += 1;
    }
    Ok(changed)
}

#[cfg(test)]
mod tests {
    use super::*;

    const OWN: u32 = 0x0100_0000;

    fn masters() -> Vec<String> {
        vec![FO4_MASTER.to_string()]
    }

    fn sub(sig: &[u8; 4], raw: u32) -> (Sig, Vec<u8>) {
        (*sig, raw.to_le_bytes().to_vec())
    }

    fn water() -> Vec<(Sig, Vec<u8>)> {
        vec![sub(b"XNAM", OWN | 0x100), sub(b"YNAM", OWN | 0x200), sub(b"INAM", OWN | 0x300)]
    }

    #[test]
    fn consume_spell_is_repointed_to_drinking_unless_valid_and_missing_contact_stripped() {
        let mut subs = water();
        let changed = repair_water_spell_refs(&mut subs, &masters(), &mut |raw| match raw {
            0x0100_0100 => Some(*b"ALCH"),
            0x0100_0200 => Some(*b"SPEL"),
            _ => None,
        });
        assert_eq!((changed).unwrap(), 1);
        assert_eq!(subs, [sub(b"XNAM", WATER_RADIATION_DRINKING), sub(b"YNAM", OWN | 0x200), sub(b"INAM", OWN | 0x300)]);

        let mut subs = water();
        assert_eq!((repair_water_spell_refs(&mut subs, &masters(), &mut |_| None)).unwrap(), 2);
        assert_eq!(subs, [sub(b"XNAM", WATER_RADIATION_DRINKING), sub(b"INAM", OWN | 0x300)]);

        let mut subs = water();
        assert_eq!((repair_water_spell_refs(&mut subs, &masters(), &mut |_| Some(*b"SPEL"))).unwrap(), 0);
        assert_eq!(subs, water());
    }
}
