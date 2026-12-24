//! Binds `B21:QuestStartKeyword` (property `StartKeyword`) to each converted quest whose FO76 source names a
//! start keyword in `QSSK`. FO76's content manager sent that keyword to offer the quest; FO4 has no field and
//! no sender, so the Story Manager node gated on it never fires, and region dailies whose repeat node needs
//! `GetQuestCompleted == 1` become unreachable. A scheduler sends the bound keyword instead. Quests whose
//! keyword did not survive conversion are skipped rather than bound to a null property.

use conv_core::error::ConversionError;
use conv_codecs::vmad::Value;

use conv_core::engine::{Report, RuleFactory, RuleSet};
use conv_core::world::World;

use super::quest_script::{Attach, attach, emitted_target_form, object, own_source_ids, property, script, source_key_at, target_quest, warn};

pub const FACTORY: RuleFactory = RuleFactory { name: "attach_fo76_quest_start_keyword", build };

const SCRIPT: &str = "B21:QuestStartKeyword";

fn build(run: &conv_core::engine::RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    let (source_game, target_game) = (run.source_game, run.target_game);
    Ok((source_game == "fo76" && target_game == "fo4").then(|| Box::new(Rules) as Box<dyn RuleSet>))
}

struct Rules;

impl RuleSet for Rules {
    fn run(&self, world: &mut World) -> Report {
        let mut report = Report::default();
        let source = world.source.as_ref().expect("source plugin");
        let quests: Vec<_> = own_source_ids(world, b"QUST")
            .into_iter()
            .filter_map(|raw| {
                let keyword = source_key_at(world, source.read(raw)?.first(b"QSSK")?, 0)?;
                Some((world.source_key(raw), keyword))
            })
            .collect();
        for (source_quest, source_keyword) in quests {
            let local = source_quest.local;
            let Some(mut quest) = target_quest(world, source_quest) else {
                warn(&mut report, FACTORY.name, local, "target_quest_missing");
                continue;
            };
            let Some(keyword) = emitted_target_form(world, source_keyword) else {
                warn(&mut report, FACTORY.name, local, "start_keyword_missing");
                continue;
            };
            let Some(keyword) = object(world, Some(keyword)) else {
                warn(&mut report, FACTORY.name, local, "vmad_encode_failed");
                continue;
            };
            match attach(&mut quest, script(SCRIPT, vec![property("StartKeyword", Value::Object(keyword))])) {
                Some(Attach::Changed) => report.changed(FACTORY.name, 1),
                Some(Attach::AlreadyPresent) => {}
                Some(Attach::Conflict(reason)) => warn(&mut report, FACTORY.name, local, reason),
                None => warn(&mut report, FACTORY.name, local, "quest_vmad_missing"),
            }
            world.commit(vec![quest]);
        }
        report
    }
}
