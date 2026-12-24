//! FO76/Starfield->FO4 Story Manager subset carry: the phase wrapper over `conv_world::story_manager`, which the
//! run executes as a world rule set (`ConversionRun::emit_story_manager_subset`).

use crate::phase::{LogLevel, Phase, PhaseCtx, PhaseError, PhaseEvent, PhaseReport};
use crate::run::TranslateStats;

pub struct EmitStoryManagerSubsetPhase;

impl Phase for EmitStoryManagerSubsetPhase {
    fn name(&self) -> &'static str {
        "emit_story_manager_subset"
    }

    fn run(&self, ctx: &mut PhaseCtx<'_>) -> Result<PhaseReport, PhaseError> {
        let started = std::time::Instant::now();
        let stats = ctx
            .run
            .emit_story_manager_subset()
            .map_err(|e| PhaseError::Internal(e.to_string()))?;
        let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
            phase: self.name(),
            level: LogLevel::Info,
            message: format!(
                "story_manager: selected={} skipped={} added={} quests_changed={}",
                stats.selected_nodes,
                stats.skipped_nodes,
                stats.translate.records_translated,
                stats.quests_changed
            ),
        });
        Ok(PhaseReport {
            records_changed: stats.quests_changed,
            records_added: stats.translate.records_translated,
            records_vanilla_remapped: stats.translate.records_vanilla_remapped,
            records_dropped: stats.skipped_nodes,
            records_deferred: stats.translate.records_deferred,
            assets_written: 0,
            warnings: stats.translate.records_failed,
            elapsed_ms: started.elapsed().as_millis() as u64,
            items_failed: 0,
        })
    }
}

#[derive(Default, Debug, Clone)]
pub(crate) struct StoryManagerEmitStats {
    pub translate: TranslateStats,
    pub quests_changed: u32,
    pub selected_nodes: u32,
    pub skipped_nodes: u32,
}

pub use conv_core::world_state::{StoryManagerRouteSeed, StoryManagerRouteSeedReport};
