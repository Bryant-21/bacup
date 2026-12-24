//! A murder in a FO3/FNV town turns the town on the player. FO3/FNV track crime per faction (`FACT` "Track Crime"), and an
//! NPC can be in several. FO4 tracks it per actor: `Actor::GetCrimeTrackingFaction` is the NPC_'s one `CRIF`,
//! `Actor::MurderAlarm` raises the alarm only for a witness whose crime faction is the victim's, then flags that faction
//! `SetPCAnEnemy`, and every member of a PC-enemy faction fights the player (`Actor::CalculateFactionFightReaction`). With
//! no `CRIF` a murder raised nothing.
//!
//! Each NPC_ gets the track-crime faction it is in that has the most members, so a town shares one. Track-crime factions get
//! `CrimeDiamondCity`'s crime values: attack on sight, no arrest (FO3/FNV have no jails). Runs after the creature corpus,
//! which writes the creature NPC_s.

use std::cmp::Reverse;

use conv_core::engine::{per_record, Report, RuleFactory, RuleSet, RunContext};
use conv_core::error::ConversionError;
use conv_core::plugin::Rec;
use conv_core::world::World;
use rustc_hash::{FxHashMap, FxHashSet};

use crate::radio::u32_at;
use crate::Sig;

pub const ASSIGN_CRIME_FACTIONS: RuleFactory = RuleFactory { name: "assign_legacy_crime_factions", build };

const TRACK_CRIME: u32 = 0x40;
const CRVA: [u8; 20] = [0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
const CRVA_BEFORE: [Sig; 13] =
    [*b"RNAM", *b"MNAM", *b"FNAM", *b"INAM", *b"VEND", *b"VENC", *b"VENV", *b"PLVD", *b"CITC", *b"CTDA", *b"CIS1", *b"CIS2", *b"ATTX"];
const CRIF_BEFORE: [Sig; 11] =
    [*b"FTST", *b"QNAM", *b"MSDK", *b"MSDV", *b"TETI", *b"TEND", *b"MRSV", *b"FMRI", *b"FMRS", *b"FMIN", *b"ATTX"];

fn build(run: &RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    Ok((run.is_pair("fo3", "fo4") || run.is_pair("fnv", "fo4")).then(|| Box::new(Rules) as Box<dyn RuleSet>))
}

struct Rules;

fn crime_factions<'a>(npc: &'a Rec, tracking: &'a FxHashSet<u32>) -> impl Iterator<Item = u32> + 'a {
    npc.subs
        .iter()
        .filter(|s| s.sig == *b"SNAM" && s.data.len() >= 5 && (s.data[4] as i8) >= 0)
        .map(|s| u32_at(&s.data, 0))
        .filter(|faction| tracking.contains(faction))
}

impl RuleSet for Rules {
    fn run(&self, world: &mut World<'_>) -> Report {
        let name = ASSIGN_CRIME_FACTIONS.name;
        let mut report = Report::default();
        let npcs: Vec<Rec> = world.target_form_ids(b"NPC_").into_iter().filter_map(|raw| world.target_record(raw)).collect();
        // Through the masters too: FO3.esm's Brotherhood NPC_s are in FNV.esm's BrotherhoodSteelFaction.
        let snam_factions: FxHashSet<u32> =
            npcs.iter().flat_map(|npc| npc.subs.iter().filter(|s| s.sig == *b"SNAM" && s.data.len() >= 4).map(|s| u32_at(&s.data, 0))).collect();
        let tracking: FxHashSet<u32> = snam_factions
            .into_iter()
            .filter(|&raw| {
                let faction = world.record(world.target_key(raw)).filter(|f| f.sig == *b"FACT");
                faction.and_then(|f| f.first(b"DATA").filter(|d| d.len() >= 4).map(|d| u32_at(d, 0) & TRACK_CRIME != 0)).unwrap_or(false)
            })
            .collect();
        let mut members: FxHashMap<u32, usize> = FxHashMap::default();
        for npc in &npcs {
            crime_factions(npc, &tracking).for_each(|faction| *members.entry(faction).or_default() += 1);
        }
        let assigned = per_record(world, &[*b"NPC_"], |_, mut npc| {
            if npc.has(b"CRIF") {
                return None;
            }
            // min_by_key keeps the first of equals, so a tie goes to the faction listed first.
            let faction = crime_factions(&npc, &tracking).min_by_key(|faction| Reverse(members[faction]))?;
            npc.set_or_insert_before(*b"CRIF", &faction.to_le_bytes(), &CRIF_BEFORE);
            Some(npc)
        });
        let valued = per_record(world, &[*b"FACT"], |_, mut faction| {
            (tracking.contains(&faction.form_id) && !faction.has(b"CRVA")).then(|| {
                faction.set_or_insert_before(*b"CRVA", &CRVA, &CRVA_BEFORE);
                faction
            })
        });
        report.changed(name, assigned + valued);
        report.message(name, format!("crime_factions={} npcs_assigned={assigned} factions_valued={valued}", tracking.len()));
        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::speech::new_rec;
    use conv_core::plugin::Plugin;

    use std::sync::Arc;

    /// FO3.esm's own records; FNV.esm (its master) is `0x01`.
    const OUT: u32 = 0x0200_0000;
    const FNV: u32 = 0x0100_0000;

    fn faction(raw: u32, flags: u32) -> Rec {
        new_rec(b"FACT", raw, vec![(b"DATA", flags.to_le_bytes().to_vec()), (b"RNAM", 0u32.to_le_bytes().to_vec())])
    }

    fn npc(local: u32, factions: &[(u32, i8)]) -> Rec {
        let mut subs = vec![(b"ACBS", vec![0; 20])];
        subs.extend(factions.iter().map(|&(f, rank)| (b"SNAM", [f.to_le_bytes().as_slice(), &[rank as u8, 0, 0, 0]].concat())));
        subs.extend([(b"DOFT", vec![0; 4]), (b"FMIN", vec![0; 4])]);
        new_rec(b"NPC_", OUT | local, subs)
    }

    /// FO3 Megaton: Lucas Simms in three factions, settlers, a clinic patient only in MegatonSettlerFaction, a wastelander in no
    /// track-crime faction and one who left MegatonCrimeFaction (rank -1), and two Brotherhood NPCs in FNV.esm's
    /// BrotherhoodSteelFaction, which the FO3 conversion shares.
    #[test]
    fn townsfolk_share_their_towns_most_common_crime_faction() {
        let (lucas_faction, resident, crime, settler) = (OUT | 0x8CC, OUT | 0x3F7, OUT | 0xB91, OUT | 0x8D1);
        let brotherhood = FNV | 0x179D4;
        let fallout4 = Arc::new(Plugin::from_records("Fallout4.esm", &[], &[]).unwrap());
        let fnv = Arc::new(Plugin::from_records("FNV.esm", &["Fallout4.esm"], &[faction(brotherhood, TRACK_CRIME)]).unwrap());
        let target = Plugin::from_records(
            "FO3.esm",
            &["Fallout4.esm", "FNV.esm"],
            &[
                faction(lucas_faction, 0),
                faction(resident, TRACK_CRIME),
                faction(crime, TRACK_CRIME),
                faction(settler, TRACK_CRIME | 0x02),
                npc(0xA60, &[(lucas_faction, 1), (resident, 0), (crime, 0)]),
                npc(0xA61, &[(crime, 0), (resident, 0)]),
                npc(0xA62, &[(settler, 0), (crime, 0)]),
                npc(0xA63, &[(settler, 0), (crime, 0)]),
                npc(0xA64, &[(settler, 0)]),
                npc(0xA65, &[(lucas_faction, 0)]),
                npc(0xA66, &[(crime, -1), (resident, 0)]),
                npc(0xA67, &[(brotherhood, 7)]),
                npc(0xA68, &[(brotherhood, 4)]),
            ],
        )
        .unwrap();
        let mut world = World::new(target, vec![fallout4, fnv], None);
        let run = RunContext { source_game: "fo3", target_game: "fo4", ..Default::default() };
        let report = (ASSIGN_CRIME_FACTIONS.build)(&run).unwrap().unwrap().run(&mut world);
        let entry = &report.rules[0];
        assert!(entry.error.is_none() && entry.warnings.is_empty(), "{report:?}");
        assert_eq!(entry.changed, 8 + 3, "eight NPC_s and the three own track-crime factions");

        let crif = |local: u32| world.target_record(OUT | local).unwrap().first(b"CRIF").map(|d| u32_at(d, 0));
        assert_eq!(crif(0xA60), Some(crime), "Lucas shares the crime faction most of Megaton is in");
        assert_eq!(crif(0xA61), Some(crime));
        assert_eq!(crif(0xA62), Some(crime));
        assert_eq!(crif(0xA64), Some(settler));
        assert_eq!(crif(0xA65), None, "no track-crime faction");
        assert_eq!(crif(0xA66), Some(resident), "a rank below 0 is no membership");
        assert_eq!(crif(0xA67), Some(brotherhood), "a master's track-crime faction counts");
        let sigs = world.target_record(OUT | 0xA60).unwrap().subs.iter().map(|s| s.sig).collect::<Vec<_>>();
        assert_eq!(sigs[sigs.len() - 3..], [*b"DOFT", *b"CRIF", *b"FMIN"]);

        let crva = |raw: u32| world.target_record(raw).unwrap().first(b"CRVA").map(<[u8]>::to_vec);
        assert_eq!(crva(crime), Some(CRVA.to_vec()));
        assert_eq!(crva(settler), Some(CRVA.to_vec()));
        assert_eq!(crva(lucas_faction), None);
        assert!(!world.contains(brotherhood), "the master's faction is not overridden");
        let sigs = world.target_record(crime).unwrap().subs.iter().map(|s| s.sig).collect::<Vec<_>>();
        assert_eq!(sigs, [*b"DATA", *b"CRVA", *b"RNAM"]);
    }
}
