//! Settlement resources on FO76 buildables. FO76 has no settlement ratings, so its buildable workshop objects
//! lack what FO4 counts. `Workshop::IsResourceObject` counts an object only when its base carries
//! `WorkshopResourceObject` (sleepable furniture and actors excepted), a bed adds only its `resourceBed`, and
//! WorkshopParentScript only assigns settlers to objects carrying WorkshopObjectScript. Each buildable bed
//! and each object with a food, water, defense or power rating gets what its vanilla FO4 counterpart carries.
//! The vertibird landing pads stand beside their workshops without a recipe and only need to be counted.

use conv_core::error::ConversionError;
use rustc_hash::FxHashSet;

use conv_codecs::vmad::Script;

use conv_core::engine::{RunContext, Report, RuleFactory, RuleSet};
use conv_core::plugin::{Rec, Sig};
use conv_core::world::{FormKey, World};

use super::*;

pub const RULE: RuleFactory = RuleFactory { name: NAME, build };
const NAME: &str = "mark_workshop_resource_objects";

const IS_SLEEP_FURNITURE: u32 = 0x021B18;
const WORKSHOP_WORK_OBJECT: u32 = 0x020592;
const WORKSHOP_RESOURCE_OBJECT: u32 = 0x129A8C;
const RESOURCE_BED: u32 = 0x000334;
const VERTIBIRD_LANDING_PAD: u32 = 0x04DFD0;
const RATINGS: [u32; 4] = [0x00032E, 0x000331, 0x000332, 0x000333];
const WORKSHOP_PARENT: u32 = 0x02058E;
const SCRIPT_NAME: &str = "WorkshopObjectScript";
const PARENT_PROPERTY: &str = "WorkshopParent";
const PRPS: Sig = *b"PRPS";

fn build(ctx: &RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    if ctx.source_game != "fo76" || ctx.target_game != "fo4" {
        return Ok(None);
    }
    Ok(Some(Box::new(Resources { order: SchemaOrder::new(ctx.target_game)? })))
}

struct Resources {
    order: SchemaOrder,
}

impl RuleSet for Resources {
    fn run(&self, world: &mut World<'_>) -> Report {
        let mut report = Report::default();
        let Some(fo4) = world.target.masters.iter().position(|m| m.eq_ignore_ascii_case(FALLOUT4)) else {
            return report;
        };
        let raw = |local: u32| ((fo4 as u32) << 24) | local;
        let own = world.plugin_id(&world.target.name).expect("target plugin interned");
        let fallout4 = world.plugin_id(FALLOUT4).expect("master interned");

        let mut seen = FxHashSet::default();
        let mut furniture_category = FxHashSet::default();
        let mut created: Vec<FormKey> = Vec::new();
        for id in world.target_form_ids(b"COBJ") {
            let Some(recipe) = world.target_record(id) else { continue };
            let Some(bench) = form_key_at(world, &recipe, b"BNAM")
                .filter(|bench| bench.plugin == fallout4 && FO4_WORKSHOP_WORKBENCHES.contains(&bench.local))
            else {
                continue;
            };
            // Master records already carry FO4 data; editing one here would override it.
            let Some(object) = form_key_at(world, &recipe, b"CNAM").filter(|o| o.plugin == own) else { continue };
            if seen.insert(object) {
                created.push(object);
            }
            if bench.local == FO4_WORKSHOP_WORKBENCH_FURNITURE {
                furniture_category.insert(object);
            }
        }

        let landing_pad = FormKey { plugin: own, local: VERTIBIRD_LANDING_PAD };
        if world.target_raw(landing_pad).and_then(|id| world.target_record(id)).is_some_and(|rec| rec.sig == *b"ACTI") {
            created.push(landing_pad);
        }

        let script = Script {
            name: SCRIPT_NAME.as_bytes().to_vec(),
            flags: 0,
            properties: vec![object_property(PARENT_PROPERTY, raw(WORKSHOP_PARENT))],
        };
        let (mut beds, mut rated, mut unsupported, mut decode_errors) = (0u32, 0u32, 0u32, 0u32);
        let mut changed = Vec::new();
        for fk in created {
            let Some(mut rec) = world.target_raw(fk).and_then(|id| world.target_record(id)) else {
                decode_errors += 1;
                continue;
            };
            let furniture = rec.sig == *b"FURN";
            let bed = furniture && furniture_category.contains(&fk) && keywords(&rec).contains(&raw(IS_SLEEP_FURNITURE));
            let has_rating = RATINGS.iter().any(|&av| property_value(&rec, raw(av)).is_some_and(|v| v != 0.0));
            if !bed && !has_rating && fk != landing_pad {
                continue;
            }
            if bed {
                beds += 1;
            } else {
                rated += 1;
            }
            let mut edited = false;
            let properties: &[u32] = if bed { &[WORKSHOP_RESOURCE_OBJECT, RESOURCE_BED] } else { &[WORKSHOP_RESOURCE_OBJECT] };
            for &av in properties {
                match self.add_property(&mut rec, raw(av)) {
                    Some(added) => edited |= added,
                    None => unsupported += 1,
                }
            }
            if furniture {
                edited |= append_keywords(&mut rec, &[raw(WORKSHOP_WORK_OBJECT)], &self.order);
            }
            if fk != landing_pad {
                match self.bind_script(&mut rec, &script, raw(WORKSHOP_PARENT)) {
                    Attach::Changed => edited = true,
                    Attach::AlreadyPresent => {}
                    Attach::Conflict => unsupported += 1,
                }
            }
            if edited {
                changed.push(rec);
            }
        }
        let count = changed.len();
        for rec in &mut changed {
            self.order.reencode(rec);
        }
        world.commit(changed);
        report.changed(NAME, count);
        if decode_errors > 0 || unsupported > 0 {
            report.warn(NAME, format!("mark_workshop_resource_objects:decode_errors={decode_errors}:unsupported={unsupported}"));
        }
        let _ = (beds, rated);
        report
    }
}

impl Resources {
    fn add_property(&self, rec: &mut Rec, av: u32) -> Option<bool> {
        if property_value(rec, av).is_some() {
            return Some(false);
        }
        let row: Vec<u8> = av.to_le_bytes().into_iter().chain(1.0f32.to_le_bytes()).collect();
        match rec.subs.iter_mut().find(|s| s.sig == PRPS) {
            Some(sub) if sub.data.len() % 8 == 0 => sub.data.extend(row),
            Some(_) => return None,
            None => self.order.insert(rec, PRPS, row),
        }
        Some(true)
    }

    fn bind_script(&self, rec: &mut Rec, script: &Script, parent: u32) -> Attach {
        use conv_codecs::Codec;
        let Some(sub) = rec.subs.iter_mut().find(|s| s.sig == *b"VMAD") else {
            return attach_script(rec, script, &self.order);
        };
        let Some(mut vmad) = fo4_vmad(&sub.data, rec.sig) else { return Attach::Conflict };
        if !vmad.scripts.iter().any(|s| s.name.eq_ignore_ascii_case(SCRIPT_NAME.as_bytes())) {
            return attach_script(rec, script, &self.order);
        }
        for s in vmad.scripts.iter_mut().filter(|s| s.name.eq_ignore_ascii_case(SCRIPT_NAME.as_bytes())) {
            if s.properties.iter().any(|p| p.name.eq_ignore_ascii_case(PARENT_PROPERTY.as_bytes())) {
                return Attach::AlreadyPresent;
            }
            s.properties.push(object_property(PARENT_PROPERTY, parent));
        }
        sub.data = vmad.encode();
        Attach::Changed
    }
}

fn keywords(rec: &Rec) -> Vec<u32> {
    rec.subs
        .iter()
        .filter(|s| s.sig == *b"KWDA")
        .flat_map(|s| s.data.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())))
        .collect()
}

fn property_value(rec: &Rec, av: u32) -> Option<f32> {
    rec.first(&PRPS)?
        .chunks_exact(8)
        .find(|row| row[..4] == av.to_le_bytes())
        .map(|row| f32::from_le_bytes(row[4..8].try_into().unwrap()))
}
