//! Carries FO76 aim-model tuning onto the vanilla AMDL records FO76 aim models map to. Reused weapons and
//! receiver mods already point at the vanilla aim model, so an override keeps their identity while replacing
//! FO4's tuning (`DNAM`) with FO76's.

use conv_core::error::ConversionError;
use conv_core::plugin::Rec;
use conv_core::world::World;

use super::{Ctx, Tally, own_form_ids_by_object_id};

const DELETED: u32 = 0x20;

pub fn run(world: &mut World<'_>, ctx: &Ctx) -> Result<Tally, ConversionError> {
    let mut report = Tally::default();
    let Some(source) = world.source.clone().filter(|_| ctx.fo76_to_fo4) else { return Ok(report) };
    for form_id in own_form_ids_by_object_id(&source, b"AMDL") {
        let source_model = world.source_key(form_id);
        let Some(target) = world.map_source(source_model).filter(|t| !world.is_target_plugin(*t)) else { continue };
        let record = source.read(form_id).ok_or(ConversionError::InvalidData("source AMDL disappeared".into()))?;
        if record.flags & DELETED != 0 {
            continue;
        }
        if record.first(b"DNAM").is_none() {
            report.warnings.push(format!("preserve_fo76_aim_models:{:06X}:missing_data", source_model.local));
            continue;
        }
        let mut model = world.project_source_record(source_model, target)?;
        model.subs.retain(|s| matches!(&s.sig, b"EDID" | b"DNAM"));
        let existing = world.target_raw(target).and_then(|raw| world.target_record(raw));
        match existing {
            Some(previous) if previous.subs == model.subs => {}
            Some(previous) => {
                report.upserts.push(Rec { subs: model.subs, ..previous });
                report.changed += 1;
            }
            None => {
                report.upserts.push(model);
                report.added += 1;
            }
        }
    }
    Ok(report)
}
