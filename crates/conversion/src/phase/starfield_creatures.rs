//! starfield_creatures: each native Starfield creature family the records announced (`conv_rules_starfield::translate::actors::NATIVE_CREATURE`)
//! becomes a FO4 creature rig, ragdoll, clips and behavior project (`starfield_creatures::convert_starfield_creature`).
//! Params: `{ "creatures": [{ "actor_dir", "attack_events" }] }`, folders under `<source_extracted>/meshes/actors/`; output is
//! `<mod>/data/meshes/Actors/B21_SF<Family>/`. The NIF stage skins onto the `skeleton.nif` written here, so the plan runs this first.
//! shortcut: files are written directly, not through the regen sink (no receipts or job cache);
//! move to the sink when stale-output cleanup must cover them.

use serde::Deserialize;

use crate::phase::{LogLevel, Phase, PhaseCtx, PhaseError, PhaseEvent, PhaseReport};
use crate::starfield_creatures::{CreatureSource, convert_starfield_creature, fo4_folder};

#[derive(Deserialize)]
struct Family {
    actor_dir: String,
    #[serde(default)]
    attack_events: Vec<String>,
}

pub struct StarfieldCreaturesPhase;

impl Phase for StarfieldCreaturesPhase {
    fn name(&self) -> &'static str {
        "starfield_creatures"
    }

    fn requires_source_plugin(&self) -> bool {
        false
    }

    fn run(&self, ctx: &mut PhaseCtx<'_>) -> Result<PhaseReport, PhaseError> {
        let families: Vec<Family> = ctx
            .params
            .get("creatures")
            .cloned()
            .map(serde_json::from_value)
            .transpose()
            .map_err(|err| PhaseError::BadParams(format!("creatures: {err}")))?
            .unwrap_or_default();
        let sf_meshes = ctx.source_extracted_dir.join("meshes");
        let out_data = ctx.mod_path.join("data");
        let mut report = PhaseReport::default();
        let progress = crate::phase::progress::ProgressReporter::new(self.name(), families.len() as u32, ctx.run.event_tx.clone());
        for family in families {
            ctx.check_cancel()?;
            progress.set_item(family.actor_dir.clone());
            progress.inc(1);
            let source = CreatureSource { folder: fo4_folder(&family.actor_dir), actor_dir: family.actor_dir, attack_events: family.attack_events };
            let (level, message) = match convert_starfield_creature(&sf_meshes, &out_data, &source) {
                Ok(done) => {
                    report.assets_written += (done.clips.len() + done.behavior_files.len() + 2 + usize::from(done.ragdoll_hkx.is_some())) as u32;
                    let level = if done.notes.is_empty() { LogLevel::Info } else { LogLevel::Warn };
                    (level, format!(
                        "starfield_creatures: actors/{} -> {}: {} bones, {} ragdoll bodies, {} clips, attacks {:?}; {}",
                        source.actor_dir, source.folder, done.bone_count, done.ragdoll_bodies, done.clips.len(), done.melee_events, done.notes.join("; ")
                    ))
                }
                Err(error) => {
                    report.items_failed += 1;
                    report.warnings += 1;
                    (LogLevel::Error, format!("starfield_creatures: actors/{}: {error}", source.actor_dir))
                }
            };
            let _ = ctx.run.event_tx.try_send(PhaseEvent::Log { phase: "starfield_creatures", level, message });
        }
        Ok(report)
    }
}
