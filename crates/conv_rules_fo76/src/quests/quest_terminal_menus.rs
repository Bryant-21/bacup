//! FO76 lets a quest add its own menu to a terminal: `QUST` alias `NAM7` names it, and FO4 has nothing like it, so the
//! menu was unreachable (`FF09_Reaper`: nobody could take the player off the Mister Farmhands' target list). The base
//! terminal gets a row that opens the menu while the quest runs. The two aliases below are all FO76 has.

use conv_core::engine::{Report, RuleFactory, RuleSet};
use conv_core::error::ConversionError;
use conv_core::plugin::Sub;
use conv_core::world::World;

use super::common::ctda_sub;
use super::quest_script::emitted_target_form;
use super::u32_at;

pub const FACTORY: RuleFactory = RuleFactory { name: "add_fo76_quest_terminal_menus", build };

/// (quest, base terminal, the quest's menu)
const MENUS: &[(u32, u32, u32)] = &[(0x00_FFED, 0x04_B93F, 0x37_9692), (0x00_FFED, 0x00_2EB1, 0x01_25AF)];
const GET_QUEST_RUNNING: u16 = 56;
const OPEN_SUBMENU: u8 = 4;

fn build(run: &conv_core::engine::RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    Ok((run.source_game == "fo76" && run.target_game == "fo4").then(|| Box::new(Rules) as Box<dyn RuleSet>))
}

struct Rules;

impl RuleSet for Rules {
    fn run(&self, world: &mut World) -> Report {
        let mut report = Report::default();
        let changed: Vec<_> = MENUS.iter().filter_map(|&(quest, terminal, menu)| with_menu(world, quest, terminal, menu)).collect();
        report.changed(FACTORY.name, changed.len());
        world.commit(changed);
        report
    }
}

fn with_menu(world: &World, quest: u32, terminal: u32, menu: u32) -> Option<conv_core::plugin::Rec> {
    let own = world.source.as_ref()?.own_index() << 24;
    let raw = |local: u32| world.target_raw(emitted_target_form(world, world.source_key(own | local))?);
    let (quest, menu) = (raw(quest)?, raw(menu)?);
    let mut rec = world.target_record(raw(terminal)?)?;
    // A row's text and a record's name are in the same string table.
    let name = world.target_record(menu)?.first(b"FULL")?.to_vec();
    let id = rec.subs.iter().filter(|s| s.sig == *b"ITID").map(|s| super::u16_at(&s.data, 0)).max().unwrap_or(0) + 1;
    let rows = rec.subs.iter_mut().find(|s| s.sig == *b"ISIZ")?;
    rows.data = (u32_at(&rows.data, 0) + 1).to_le_bytes().to_vec();
    rec.subs.extend([
        Sub { sig: *b"ITXT", data: name },
        Sub { sig: *b"ANAM", data: vec![OPEN_SUBMENU] },
        Sub { sig: *b"ITID", data: id.to_le_bytes().to_vec() },
        Sub { sig: *b"TNAM", data: menu.to_le_bytes().to_vec() },
        ctda_sub(GET_QUEST_RUNNING, quest, 0, -1),
    ]);
    Some(rec)
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_core::plugin::{Plugin, Rec};
    use std::sync::Arc;

    #[test]
    fn the_farm_terminal_opens_the_quests_menu() {
        const OWN: u32 = 0x0100_0000;
        let rec = |sig: &[u8; 4], form_id: u32, subs: &[(&[u8; 4], Vec<u8>)]| Rec {
            sig: *sig, form_id, flags: 0, version_control: 0, form_version: 131, version2: 0,
            subs: subs.iter().map(|(sig, data)| Sub { sig: **sig, data: data.clone() }).collect(),
        };
        let row = [(b"ISIZ", vec![1, 0, 0, 0]), (b"ITXT", vec![9, 0, 0, 0]), (b"ANAM", vec![8]), (b"ITID", vec![3, 0])];
        let records = |own: u32| {
            [
                rec(b"QUST", own | 0x00_FFED, &[]),
                rec(b"TERM", own | 0x04_B93F, &row),
                rec(b"TERM", own | 0x37_9692, &[(b"FULL", vec![7, 0, 0, 0])]),
            ]
        };
        let source = Plugin::from_records("SeventySix.esm", &[], &records(0)).unwrap();
        let target = Plugin::from_records("SeventySix.esm", &["Fallout4.esm"], &[]).unwrap();
        let fo4 = Arc::new(Plugin::from_records("Fallout4.esm", &[], &[]).unwrap());
        let mut world = World::new(target, vec![fo4], Some(Arc::new(source)));
        for rec in records(OWN) {
            let (from, to) = (world.source_key(rec.form_id & 0xFF_FFFF), world.target_key(rec.form_id));
            world.add(rec);
            world.add_mapping(from, to);
        }
        Rules.run(&mut world);
        let term = world.target_record(OWN | 0x04_B93F).unwrap();
        let added: Vec<_> = term.subs[4..].iter().map(|s| (s.sig, s.data.clone())).collect();
        assert_eq!(term.subs[0].data, [2, 0, 0, 0]);
        assert_eq!(
            added,
            [
                (*b"ITXT", vec![7, 0, 0, 0]),
                (*b"ANAM", vec![4]),
                (*b"ITID", vec![4, 0]),
                (*b"TNAM", (OWN | 0x37_9692).to_le_bytes().to_vec()),
                (*b"CTDA", ctda_sub(GET_QUEST_RUNNING, OWN | 0x00_FFED, 0, -1).data),
            ]
        );
    }
}
