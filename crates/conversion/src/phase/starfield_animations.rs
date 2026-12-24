//! starfield_animations: FO4 creature skeleton + clips -> Starfield `.rig`, `skeleton.nif` and `.af/.afx` (`starfield_anims::convert_fo4_creature`) for each `ADMITTED_CREATURES` entry on a requested FO4 actor folder.
//! Params: `{ "creatures": ["radroach", ...] }`, folders under `<source_extracted>/meshes/actors/`. `starfield_meshes` skins actor meshes onto the rig written here, so the plan runs this phase first.
//! shortcut: files are written directly, not through the regen sink (no receipts or job cache);
//! move to the sink when stale-output cleanup must cover them.

use crate::phase::{LogLevel, Phase, PhaseCtx, PhaseError, PhaseEvent, PhaseReport};
use crate::starfield_anims::{ADMITTED_CREATURES, COLLISION_TEMPLATE, Creature, CreatureSpec, convert_fo4_creature};

pub struct StarfieldAnimationsPhase;

impl Phase for StarfieldAnimationsPhase {
    fn name(&self) -> &'static str {
        "starfield_animations"
    }

    fn requires_source_plugin(&self) -> bool {
        false
    }

    fn run(&self, ctx: &mut PhaseCtx<'_>) -> Result<PhaseReport, PhaseError> {
        let creatures: Vec<String> = ctx
            .params
            .get("creatures")
            .cloned()
            .map(serde_json::from_value)
            .transpose()
            .map_err(|err| PhaseError::BadParams(format!("creatures: {err}")))?
            .unwrap_or_default();
        let collision_template = ctx.vanilla_target_file(COLLISION_TEMPLATE).ok_or_else(|| {
            PhaseError::BadParams(format!("starfield_animations needs the vanilla Starfield {COLLISION_TEMPLATE} (target asset store or extracted dir)"))
        })?;
        let out_data = ctx.mod_path.join("data");
        let mut report = PhaseReport::default();
        for dir in &creatures {
            // Races sharing a FO4 folder convert once; ones with their own clip set or output folder convert once each.
            let mut seen = std::collections::HashSet::new();
            let sets: Vec<&Creature> = ADMITTED_CREATURES.iter().filter(|c| c.actor_dir.eq_ignore_ascii_case(dir) && seen.insert((c.folder, c.clips))).collect();
            if sets.is_empty() {
                report.items_failed += 1;
                report.warnings += 1;
                let message = format!("starfield_animations: actors/{dir}: no admitted creature uses this folder");
                let _ = ctx.run.event_tx.try_send(PhaseEvent::Log { phase: "starfield_animations", level: LogLevel::Error, message });
            }
            for creature in sets {
                ctx.check_cancel()?;
                let label = match creature.clips {
                    "" => format!("actors/{dir}"),
                    sub => format!("actors/{dir}/animations/{sub}"),
                };
                let fo4_actors = ctx.source_extracted_dir.join("meshes/actors");
                let spec = CreatureSpec::for_creature(creature);
                let ragdoll_template = ctx.vanilla_target_file(spec.ragdoll_template);
                let result = convert_fo4_creature(&fo4_actors, &collision_template, ragdoll_template.as_deref(), &out_data, &spec);
                let (level, message) = match result {
                    Ok(done) => {
                        // rig + skeleton.nif (+ skeleton_ref.nif) + an .af/.afx pair per routed and unrouted clip (+ a turret's LookDirections).
                        let clips = done.routes.len() + done.unrouted.len() + usize::from(done.look_directions.is_some());
                        report.assets_written += (2 + usize::from(done.skeleton_ref_nif.is_some()) + 2 * clips) as u32;
                        let ragdoll = match (&done.ragdoll, &done.ragdoll_skipped) {
                            (Some(r), _) if r.notes.is_empty() => format!("ragdoll {} bodies", r.body_bones.len()),
                            (Some(r), _) => format!("ragdoll {} bodies ({})", r.body_bones.len(), r.notes.join("; ")),
                            (None, reason) => format!("no ragdoll: {}", reason.as_deref().unwrap_or("not built")),
                        };
                        let failed = done.failed_clips.iter().map(|(clip, err)| format!("{clip} ({err})")).collect::<Vec<_>>();
                        if !failed.is_empty() {
                            report.warnings += 1;
                        }
                        let level = if failed.is_empty() { LogLevel::Info } else { LogLevel::Warn };
                        (level, format!(
                            "starfield_animations: {label} ({}): {} bones, COM {}, {} routed, {} unrouted clips; {ragdoll}; {} clips skipped: {}",
                            creature.family.graph(), done.bone_count, done.com_bone, done.routes.len(), done.unrouted.len(), failed.len(), failed.join(", ")
                        ))
                    }
                    Err(error) => {
                        report.items_failed += 1;
                        report.warnings += 1;
                        (LogLevel::Error, format!("starfield_animations: {label}: {error}"))
                    }
                };
                let _ = ctx.run.event_tx.try_send(PhaseEvent::Log { phase: "starfield_animations", level, message });
            }
        }
        Ok(report)
    }
}
