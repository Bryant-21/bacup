//! Strips perk-gated leveled lists (`LL_Perk_*`) from CONT inventories. FO76 gates container loot behind
//! perk-conditional leveled lists, and FO4 leveled lists can't condition on a perk, so every entry would drop
//! unconditionally. `CNTO` rows naming an output-owned `LL_Perk_*` list are dropped with `COCT` kept in
//! lockstep (a stale `COCT` hard-CTDs FO4 on cell load); the lists stay.

use conv_core::error::ConversionError;
use rustc_hash::FxHashSet;

use conv_core::world::World;

use crate::family::{Ctx, Tally, editor_id, u32_at};

fn is_perk_leveled_list_name(editor_id: &str) -> bool {
    editor_id.starts_with("LL_Perk_") || editor_id.contains("_LL_Perk_")
}

pub fn run(world: &mut World<'_>, _ctx: &Ctx) -> Result<Tally, ConversionError> {
    let mut tally = Tally::default();
    let perk_lists: FxHashSet<u32> = world
        .target_form_ids(b"LVLI")
        .into_iter()
        .filter(|raw| world.target_record(*raw).and_then(|r| editor_id(&r)).is_some_and(|e| is_perk_leveled_list_name(&e)))
        .map(|raw| raw & 0x00FF_FFFF)
        .collect();
    if perk_lists.is_empty() {
        return Ok(tally);
    }
    // The object id alone could collide with a master record: the item must address the output plugin.
    let is_perk_item = |world: &World<'_>, raw: u32| perk_lists.contains(&(raw & 0x00FF_FFFF)) && world.is_target_plugin(world.target_key(raw));
    for raw in world.target_form_ids(b"CONT") {
        let Some(mut rec) = world.target_record(raw) else { continue };
        let before = rec.subs.len();
        rec.subs.retain(|s| s.sig != *b"CNTO" || !u32_at(&s.data, 0).is_some_and(|item| is_perk_item(world, item)));
        if rec.subs.len() == before {
            continue;
        }
        let count = rec.subs.iter().filter(|s| s.sig == *b"CNTO").count() as u32;
        if count == 0 {
            rec.subs.retain(|s| s.sig != *b"COCT");
        } else if let Some(coct) = rec.first_mut(b"COCT").filter(|c| c.len() >= 4) {
            coct[..4].copy_from_slice(&count.to_le_bytes());
        }
        tally.upserts.push(world.encode_target_record(rec)?);
        tally.changed += 1;
    }
    Ok(tally)
}
