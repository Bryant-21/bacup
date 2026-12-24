use super::super::fields::Entry;
use conv_translate::driver::Cand;
use conv_translate::world::{Outcome, Warning, World};
use super::super::{fields::edit, idle_lists::IdleLists, Family};

pub fn lower(world: &World, c: &mut Cand, idle_lists: &IdleLists) -> Outcome {
    match &c.rec.sig {
        b"CSTY" => {
            if !combat_style_ready(&super::super::fields::view(c)) { return Outcome::fail("Unsupported Oblivion combat style layout"); }
            let mut outcome = super::super::items::lower_legacy_combat_style(world, c);
            outcome.warnings.push(Warning::new("oblivion_creature_combat_style", "FO4 creature combat defaults replace source combat tuning"));
            outcome
        }
        b"FACT" => faction(world, c),
        b"PACK" => super::super::packages::lower_generic_legacy_package(world, c, Family::Oblivion, &Default::default(), &idle_lists.packages).unwrap_or_else(|error| Outcome::fail(error.to_string())),
        b"LVLC" | b"LVLI" | b"LVSP" => {
            let creature = c.rec.sig == *b"LVLC";
            let result = edit(c, |entries| -> Result<(), String> {
                for entry in entries.iter_mut().filter(|entry| entry.is(b"LVLO")) {
                    if entry.data.len() == 8 { entry.data.extend_from_slice(&[1, 0, 0, 0]); }
                    super::size(entry, 12)?;
                    super::embedded_reference(world, entry, 4);
                    entry.data[2..4].fill(0);
                    entry.data[10..12].fill(0);
                }
                let count = entries.iter().filter(|entry| entry.is(b"LVLO")).count();
                if count > 255 { return Err("Oblivion leveled list exceeds FO4 entry limit".into()); }
                entries.retain(|entry| matches!(&entry.sig, b"EDID" | b"LVLD" | b"LVLF" | b"LVLO"));
                let first = entries.iter().position(|entry| entry.is(b"LVLO")).unwrap_or(entries.len());
                entries.insert(first, Entry::uint(b"LLCT", count as u32));
                Ok(())
            });
            match result { Err(error) => Outcome::fail(error), Ok(()) => { if creature { c.rec.sig = *b"LVLN"; } Outcome::KEEP } }
        }
        _ => Outcome::KEEP,
    }
}

fn faction(world: &World, c: &mut Cand) -> Outcome {
    let result = edit(c, |entries| -> Result<(), String> {
        for entry in entries.iter_mut() {
            match &entry.sig {
                b"XNAM" => {
                    super::size(entry, 8)?;
                    super::embedded_reference(world, entry, 0);
                    let modifier = i32::from_le_bytes(entry.data[4..8].try_into().unwrap());
                    entry.data.extend_from_slice(&group_combat_reaction(modifier).to_le_bytes());
                }
                b"DATA" => {
                    if !matches!(entry.data.len(), 1 | 4) { return Err("Invalid Oblivion faction flags".into()); }
                    *entry = Entry::uint(b"DATA", if entry.data[0] & 4 != 0 { 2 } else { 0 });
                }
                _ => {}
            }
        }
        entries.retain(|entry| matches!(&entry.sig, b"EDID" | b"FULL" | b"XNAM" | b"DATA" | b"RNAM" | b"MNAM" | b"FNAM"));
        Ok(())
    });
    match result {
        Err(error) => Outcome::fail(error),
        Ok(()) => Outcome { warnings: vec![Warning::new("oblivion_faction_preview", "Source faction ranks and reactions retained; reputation, hidden membership and crime rules require TES runtime support")], ..Outcome::KEEP },
    }
}

/// FO4 decides who fights whom by the group combat reaction, TES4 by disposition against aggression. A strong modifier
/// becomes a reaction (enemy 1, ally 2, friend 3); a weak one does not settle a fight in TES4 either and stays neutral.
fn group_combat_reaction(modifier: i32) -> u32 {
    match modifier {
        100.. => 2,
        50.. => 3,
        ..=-50 => 1,
        _ => 0,
    }
}

pub(crate) fn combat_style_ready(entries: &[Entry]) -> bool {
    let mut counts = [0; 3];
    for entry in entries {
        match &entry.sig {
            b"EDID" if entry.text().is_some() => counts[0] += 1,
            b"CSTD" if matches!(entry.data.len(), 84 | 92 | 104 | 112 | 120 | 124) => counts[1] += 1,
            b"CSAD" if entry.data.len() == 84 => counts[2] += 1,
            _ => return false,
        }
    }
    counts[0] == 1 && counts[1] == 1 && counts[2] <= 1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strong_faction_modifiers_become_fo4_combat_reactions() {
        // Bandits (+100 to themselves, -100 to the Legion), goblin tribes (+80), the Legion's -30 to creatures.
        assert_eq!([100, 80, 20, 0, -30, -50, -100].map(group_combat_reaction), [2, 3, 0, 0, 0, 1, 1]);
    }

    #[test]
    fn combat_styles_require_a_known_complete_source_layout() {
        for size in [84, 92, 104, 112, 120, 124] {
            let mut entries = vec![Entry::str(b"EDID", "Horse"), Entry::bytes(b"CSTD", &vec![0; size])];
            assert!(combat_style_ready(&entries));
            entries.push(Entry::bytes(b"CSAD", &[0; 84]));
            assert!(combat_style_ready(&entries));
            entries.push(Entry::bytes(b"CSTD", &vec![0; size]));
            assert!(!combat_style_ready(&entries));
        }
        assert!(!combat_style_ready(&[Entry::str(b"EDID", "Broken"), Entry::bytes(b"CSTD", &[0; 123])]));
    }
}
