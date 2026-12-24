//! `materialize_inherited_npc_object_templates` (fo76 -> fo4): FO76 modular robots keep their `OBTE`..`STOP`
//! object-template block only on the NPC their inventory-template slot names; FO4 needs it on the concrete
//! NPC or the actor has no body. An NPC with the ACBS `Inventory` template flag, no block of its own and an
//! own-plugin TPTA inventory template gets a copy of the first block found along that chain, before its CNAM
//! (else FULL, else at the end).

use conv_core::error::ConversionError;
use conv_core::plugin::{Rec, Sub};
use conv_core::world::World;
use rustc_hash::{FxHashMap, FxHashSet};

use super::{NPC_, u16_at, u32_at};
use super::{BuildCtx, Outcome, Rules, per_record};
use conv_core::engine::RuleFactory;

pub const MATERIALIZE_INHERITED_OBJECT_TEMPLATES: RuleFactory =
    RuleFactory { name: "materialize_inherited_npc_object_templates", build: |c| super::rule_set(build(c)) };

const ACBS_TEMPLATE_FLAGS: usize = 14;
const TEMPLATE_INVENTORY: u16 = 0x0100;
const TPTA_INVENTORY: usize = 8 * 4;
const MAX_TEMPLATE_DEPTH: usize = 64;

fn build(ctx: &BuildCtx<'_>) -> Result<Option<Box<dyn Rules>>, ConversionError> {
    Ok((ctx.source_game == "fo76" && ctx.target_game == "fo4").then(|| Box::new(ObjectTemplates) as Box<dyn Rules>))
}

struct ObjectTemplates;

struct Info {
    template: Option<u32>,
    block: Option<Vec<Sub>>,
}

impl Rules for ObjectTemplates {
    fn run(&self, world: &mut World<'_>) -> Outcome {
        let infos: FxHashMap<u32, Info> = world
            .target_form_ids(&NPC_)
            .into_iter()
            .filter_map(|id| world.target_record(id))
            .map(|rec| (rec.form_id, Info { template: inventory_template(world, &rec), block: block(&rec) }))
            .collect();
        let mut out = Outcome::default();
        out.moved = per_record(world, &[NPC_], |_, rec| materialize(&infos, rec));
        out.report.changed(MATERIALIZE_INHERITED_OBJECT_TEMPLATES.name, out.moved.len());
        out
    }
}

fn inventory_template(w: &World, rec: &Rec) -> Option<u32> {
    let flags = rec.first(b"ACBS").and_then(|d| u16_at(d, ACBS_TEMPLATE_FLAGS))?;
    if flags & TEMPLATE_INVENTORY == 0 {
        return None;
    }
    let raw = rec.first(b"TPTA").and_then(|d| u32_at(d, TPTA_INVENTORY)).filter(|r| *r != 0)?;
    ((raw >> 24) <= w.target.own_index() && w.is_target_plugin(w.target_key(raw))).then_some(raw)
}

fn block(rec: &Rec) -> Option<Vec<Sub>> {
    let start = rec.subs.iter().position(|s| s.sig == *b"OBTE")?;
    let end = start + rec.subs[start..].iter().position(|s| s.sig == *b"STOP")?;
    Some(rec.subs[start..=end].to_vec())
}

fn materialize(infos: &FxHashMap<u32, Info>, mut rec: Rec) -> Option<Rec> {
    let info = infos.get(&rec.form_id)?;
    if info.block.is_some() || rec.has(b"OBTE") {
        return None;
    }
    let mut current = info.template?;
    let mut seen = FxHashSet::default();
    let mut found = None;
    for _ in 0..MAX_TEMPLATE_DEPTH {
        if !seen.insert(current) {
            break;
        }
        let Some(next) = infos.get(&current) else { break };
        if let Some(block) = &next.block {
            found = Some(block);
            break;
        }
        let Some(template) = next.template else { break };
        current = template;
    }
    let block = found.filter(|b| !b.is_empty())?;
    let at = rec.subs.iter().position(|s| s.sig == *b"CNAM").or_else(|| rec.subs.iter().position(|s| s.sig == *b"FULL"));
    let at = at.unwrap_or(rec.subs.len());
    rec.subs.splice(at..at, block.iter().cloned());
    Some(rec)
}
