//! Drops `ENAM` (Quest Event) from QUSTs that no Story Manager quest node selects.
//!
//! FO4 starts an event-scoped quest only through the Story Manager and refuses `Start()`/`SetStage()`
//! elsewhere. FO76 can name the start keyword on the quest itself (`QSSK`, FO76-only), so after conversion
//! such a quest can never start (e.g. `EN05_MQ_Officer`). A quest that no `SMQN.NNAM` in the plugin or its
//! masters selects loses `ENAM`, and with it `StartGameEnabled`/`StartsEnabled`, which would otherwise
//! auto-start it at game load. The autostart-allowlisted quests keep the bit, their only start path.

use conv_core::error::ConversionError;
use rustc_hash::FxHashSet;

use conv_core::engine::{Report, RuleFactory, RuleSet};
use conv_core::world::World;

use super::common::{editor_id, key_in};
use crate::translate::quests::suppress_quest_autostart;
use super::{OBJECT_ID, u32_at};

pub const FACTORY: RuleFactory = RuleFactory { name: "drop_orphan_quest_event_scope", build };

const FO76_PLUGIN: &str = "SeventySix.esm";

/// The translator's autostart allowlists (standing radio stations, player-connect quests): their
/// `StartGameEnabled` is the only way they start in FO4.
const AUTOSTART_QUESTS: &[(u32, &[u8])] = &[
    (0x0069_9466, b"storm_mq01_breadcrumb_radio"),
    (0x003F_BBB3, b"w05_mq_101p_radio"),
    (0x0005_2DBF, b"sfm04_organic_radio"),
    (0x0001_8ECF, b"sfl02_track_radioquest"),
    (0x005E_AD3B, b"bs01_mq00_breadcrumb_onconnect"),
    (0x0072_A2A7, b"storm_mq01_breadcrumb_onconnect"),
    (0x007F_79A9, b"burn_sq01_onconnect"),
];

fn build(run: &conv_core::engine::RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    let target_game = run.target_game;
    Ok((target_game == "fo4").then(|| Box::new(Rules) as Box<dyn RuleSet>))
}

struct Rules;

impl RuleSet for Rules {
    fn run(&self, world: &mut World) -> Report {
        let mut selected = FxHashSet::default();
        let target_nodes = world.target_form_ids(b"SMQN").into_iter().filter_map(|id| world.target_record(id)).map(|r| (&world.target, r));
        let master_nodes =
            world.masters.iter().flat_map(|m| m.form_ids(b"SMQN").iter().filter_map(move |&id| m.read(id)).map(move |r| (&**m, r)));
        for (plugin, rec) in target_nodes.chain(master_nodes) {
            for sub in rec.subs.iter().filter(|s| s.sig == *b"NNAM" && s.data.len() >= 4) {
                let raw = u32_at(&sub.data, 0);
                if raw & OBJECT_ID != 0 {
                    selected.extend(key_in(world, plugin, raw));
                }
            }
        }
        let mut changed = Vec::new();
        for quest in world.target_form_ids(b"QUST") {
            let key = world.target_key(quest);
            if selected.contains(&key) {
                continue;
            }
            let Some(mut rec) = world.target_record(quest) else { continue };
            if !rec.remove_all(b"ENAM") {
                continue;
            }
            let allowlisted = world.name(key).eq_ignore_ascii_case(FO76_PLUGIN)
                && editor_id(&rec).is_some_and(|eid| {
                    AUTOSTART_QUESTS.iter().any(|(local, name)| *local == key.local && eid.eq_ignore_ascii_case(name))
                });
            if !allowlisted {
                for sub in rec.subs.iter_mut().filter(|s| s.sig == *b"DNAM") {
                    suppress_quest_autostart(&mut sub.data);
                }
            }
            changed.push(rec);
        }
        let mut report = Report::default();
        report.changed(FACTORY.name, changed.len());
        world.commit(changed);
        report
    }
}
