//! FO76's battle music `MUS76Combat` keeps only the tracks FO4 can gate. FusionFramework plays it in
//! Appalachia in place of FO4's `MUSzCombat`, which is never overridden. Only tracks gated by enemy keywords
//! stay: the general tiers plus the Cryptid, Invaders and Bigfoot tracks.

use conv_core::engine::{Report, RuleFactory, RuleSet};
use conv_core::error::ConversionError;
use conv_core::world::World;

use super::{OBJECT_ID, fo76_to_fo4, form_ids};

pub const FACTORY: RuleFactory = RuleFactory { name: "trim_fo76_combat_music", build };

const FO76_COMBAT_MUSIC: u32 = 0x05_2E1F;
const FO76_GENERAL_COMBAT_TRACKS: &[u32] = &[
    0x05_2E2E, 0x00_E217, 0x11_995B, 0x1D_49BC, 0x1D_49B4, 0x4F_E503, 0x3C_9B94, 0x4F_E504, 0x11_995C,
    0x3D_7C4F, 0x59_BC13, 0x6A_C47C, 0x6A_C47D, 0x6A_C47E, 0x62_F989, 0x62_F98A, 0x62_F98B, 0x8A_ADCA,
];

fn build(run: &conv_core::engine::RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    let (source_game, target_game) = (run.source_game, run.target_game);
    Ok(fo76_to_fo4(source_game, target_game).then(|| Box::new(Rules) as Box<dyn RuleSet>))
}

struct Rules;

impl RuleSet for Rules {
    fn run(&self, world: &mut World) -> Report {
        let mut report = Report::default();
        let own = world.target.own_index();
        let Some(mut combat) = world.target_record((own << 24) | FO76_COMBAT_MUSIC) else { return report };
        let Some(tnam) = combat.subs.iter_mut().find(|s| s.sig == *b"TNAM") else { return report };
        let kept: Vec<u8> = form_ids(&tnam.data)
            .filter(|raw| raw >> 24 >= own && FO76_GENERAL_COMBAT_TRACKS.contains(&(raw & OBJECT_ID)))
            .flat_map(u32::to_le_bytes)
            .collect();
        if kept.is_empty() || kept.len() == tnam.data.len() {
            return report;
        }
        tnam.data = kept;
        world.commit(vec![combat]);
        report.changed(FACTORY.name, 1);
        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_core::plugin::Plugin;

    fn record(sig: &[u8; 4], form_id: u32, subs: &[(&[u8; 4], Vec<u8>)]) -> Vec<u8> {
        let data: Vec<u8> =
            subs.iter().flat_map(|(s, d)| s.iter().copied().chain((d.len() as u16).to_le_bytes()).chain(d.iter().copied())).collect();
        let mut out = sig.to_vec();
        for v in [data.len() as u32, 0, form_id, 0, 131] {
            out.extend(v.to_le_bytes());
        }
        out.extend(data);
        out
    }

    #[test]
    fn keeps_only_the_keyword_gated_tracks_and_leaves_fo4_alone() {
        let tracks: Vec<u8> = [0x0186_0000 | 0x2179, 0x0105_2E2E, 0x0161_3990, 0x0100_E217].into_iter().flat_map(u32::to_le_bytes).collect();
        let mut bytes = record(b"TES4", 0, &[(b"HEDR", vec![0; 12]), (b"MAST", b"Fallout4.esm\0".to_vec())]);
        bytes.extend(record(b"MUSC", 0x0105_2E1F, &[(b"TNAM", tracks)]));
        let mut world = World::new(Plugin::from_bytes("SeventySix.esm", bytes).unwrap(), Vec::new(), None);
        let report = Rules.run(&mut world);
        let combat = world.target_record(0x0105_2E1F).unwrap();
        let kept: Vec<u32> = combat.subs.iter().filter(|s| s.sig == *b"TNAM").flat_map(|s| form_ids(&s.data).collect::<Vec<_>>()).collect();
        assert_eq!(kept, [0x0105_2E2E, 0x0100_E217]);
        assert_eq!(report.rules.len(), 1);
        assert!(world.target_record(0x0001_ED18).is_none());
        assert!(Rules.run(&mut world).rules.is_empty());
    }
}
