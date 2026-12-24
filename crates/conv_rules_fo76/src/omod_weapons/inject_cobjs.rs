//! Injects the workbench recipes (COBJ) of translated OMODs. Translated OMODs arrive without their COBJ
//! recipes, which leaves their mod categories invisible at the workbench. Each source COBJ that names a
//! source OMOD whose target is an OMOD in the output, and whose own target is not in the output yet, is
//! written as the translate lane would write it.

use conv_core::error::ConversionError;
use rustc_hash::FxHashSet;

use conv_core::world::{FormKey, World};

use super::{Ctx, Tally, editor_id};

pub fn run(world: &mut World<'_>, ctx: &Ctx) -> Result<Tally, ConversionError> {
    let mut report = Tally::default();
    let Some(source) = world.source.clone() else { return Ok(report) };
    if ctx.root_sig.is_some_and(|sig| matches!(&sig, b"NPC_" | b"LVLN")) {
        return Ok(report);
    }
    let target_omods: FxHashSet<FormKey> = world.target_form_ids(b"OMOD").into_iter().map(|id| world.target_key(id)).collect();
    if target_omods.is_empty() {
        return Ok(report);
    }
    let source_omods: FxHashSet<FormKey> = world.mappings().filter(|(_, t)| target_omods.contains(t)).map(|(s, _)| s).collect();
    if source_omods.is_empty() {
        return Ok(report);
    }
    let mut added: FxHashSet<FormKey> = FxHashSet::default();
    for &raw in source.form_ids(b"COBJ") {
        let source_cobj = world.source_key(raw);
        let keys = match world.source_form_keys(source_cobj) {
            Ok(keys) => keys,
            Err(error) => {
                report.warnings.push(format!("inject_cobjs_for_omods:read_err:{error}"));
                continue;
            }
        };
        if !keys.iter().any(|k| source_omods.contains(k)) {
            continue;
        }
        let eid = source.read(raw).as_ref().and_then(editor_id);
        let target = world.try_allocate_or_resolve(source_cobj, eid.as_deref(), *b"COBJ")?;
        if added.contains(&target) || world.target_raw(target).is_some_and(|raw| world.target.contains(raw)) {
            continue;
        }
        match world.project_source_record(source_cobj, target) {
            Ok(record) => {
                report.upserts.push(record);
                report.added += 1;
                added.insert(target);
            }
            Err(error) => report.warnings.push(format!("inject_cobjs_for_omods:add_err:{error}")),
        }
    }
    Ok(report)
}
