//! Collapses a projectile's Compound sound to one looping descriptor.
//!
//! FO76 `PROJ.DNAM.sound` points at Compound `SNDR`s whose layers each loop on their own, but FO4 compounds
//! are one-shots, so the extra loops outlive the projectile and stack with every shot. A compound with a
//! looping layer is repointed at its layer from `Fallout4.esm`, else at its first plain looping layer; others
//! are left alone.

use conv_core::error::ConversionError;
use rustc_hash::FxHashMap;

use conv_core::engine::{Report, RuleFactory, RuleSet, per_record};
use conv_core::world::{FormKey, World};

use super::u32_at;

pub const FACTORY: RuleFactory = RuleFactory { name: "collapse_projectile_compound_loop_sounds", build };

const PROJ_SOUND: usize = 36;
const SNDR_LOOPING: usize = 1;
const LOOP: u8 = 8;

fn build(run: &conv_core::engine::RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    Ok(crate::family::targets_fo4(run).then(|| Box::new(Rules) as Box<dyn RuleSet>))
}

#[derive(Default)]
struct Layers {
    children: Vec<FormKey>,
    looping: bool,
}

struct Rules;

impl RuleSet for Rules {
    fn run(&self, world: &mut World) -> Report {
        let mut report = Report::default();
        if world.target_form_ids(b"PROJ").is_empty() {
            return report;
        }
        let mut sndrs = FxHashMap::default();
        for raw in world.target_form_ids(b"SNDR") {
            let Some(rec) = world.target_record(raw) else { continue };
            let mut layers = Layers::default();
            for sub in &rec.subs {
                match &sub.sig {
                    b"DNAM" => layers.children.extend(u32_at(&sub.data, 0).map(|id| world.target_key(id)).filter(|fk| fk.local != 0)),
                    b"LNAM" => layers.looping |= sub.data.get(SNDR_LOOPING) == Some(&LOOP),
                    _ => {}
                }
            }
            sndrs.insert(world.target_key(raw), layers);
        }
        if sndrs.is_empty() {
            return report;
        }
        let fallout4 = world.plugin_id("Fallout4.esm");
        let looping = |fk: &FormKey| sndrs.get(fk).is_some_and(|layer| layer.looping);
        let changed = per_record(world, &[*b"PROJ"], |world, mut rec| {
            let dnam = rec.subs.iter_mut().find(|s| s.sig == *b"DNAM")?;
            let sound = u32_at(&dnam.data, PROJ_SOUND).filter(|raw| *raw != 0)?;
            let compound = sndrs.get(&world.target_key(sound))?;
            if !compound.children.iter().any(looping) {
                return None;
            }
            let replacement = compound
                .children
                .iter()
                .find(|fk| Some(fk.plugin) == fallout4)
                .or_else(|| compound.children.iter().find(|fk| looping(fk) && sndrs[*fk].children.is_empty()))?;
            let raw = world.target_raw(*replacement)?.to_le_bytes();
            let slot = &mut dnam.data[PROJ_SOUND..PROJ_SOUND + 4];
            if *slot == raw {
                return None;
            }
            slot.copy_from_slice(&raw);
            Some(rec)
        });
        report.changed(FACTORY.name, changed);
        report
    }
}
