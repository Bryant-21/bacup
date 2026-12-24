//! "Repair Placed-Child Refs" sub-pass `repair_fo76_record_dependencies` (FO76 → FO4): restores the record
//! data four recovered FO76 scripts depend on, each pinned by local id, signature and EditorID. Runs last,
//! so no earlier dangling-reference pass nulls the Fallout4.esm actor values it binds.
//!
//! - PACK `Burn_RE_ThirstyPerson_Flee`: its two `GetActorValue == 0` conditions (Confidence, Variable01)
//!   after `PSDT`, and the script's null `ConditionalAV`, re-pointed at Fallout4.esm's actor values.
//! - QUST `Burn_RE_Scene_ThirstyPerson`: the fragment script's null Confidence / Aggression properties.
//! - QUST `AC_MQ_Dialogue_VinRusso`: aliases 1 and 2 Optional, so a script `Start()` can fill them.
//! - Four `DefaultTeachRecipeOnMenuItemRun` terminals: a `LearnedGlobals` array aligned with `ValueSet`,
//!   each row's recipe's `B21_PlanLearned_*` global.

use conv_core::error::ConversionError;
use conv_codecs::vmad::{Fragments, Object, Property, Script, Tail, Value, Vmad};
use conv_codecs::{Blob, Codec, Game};
use conv_core::engine::{Report, RuleFactory, RuleSet, RunContext};
use conv_core::plugin::{Rec, Sub};
use conv_core::world::World;

pub const FACTORY: RuleFactory = RuleFactory { name: "repair_fo76_record_dependencies", build };
pub const TARGET_SIGNATURES: &[[u8; 4]] = &[*b"PACK", *b"QUST", *b"TERM", *b"COBJ", *b"GLOB"];

const FLEE_PACKAGE: (u32, &str) = (0x856BB5, "Burn_RE_ThirstyPerson_Flee");
const FLEE_PACKAGE_SCRIPT: &str = "Burn_RE_FleePackageScript";
const THIRSTY_PERSON_QUEST: (u32, &str) = (0x81ACB2, "Burn_RE_Scene_ThirstyPerson");
const VIN_RUSSO_MODULE_QUEST: (u32, &str) = (0x7456A7, "AC_MQ_Dialogue_VinRusso");
const VIN_RUSSO_ALIASES: [u32; 2] = [1, 2];
const RECIPE_TERMINALS: [(u32, &str); 4] = [
    (0x518949, "EN07_CommandArchivalTerminalSchematicSub"),
    (0x3AAB79, "MTR06_SystemTerminal_Schematics"),
    (0x275E98, "MTR01_DominickSubterminal"),
    (0x4F6806, "RSVP00_Terminal_Miguel_Main"),
];
const TEACH_RECIPE_SCRIPT: &str = "DefaultTeachRecipeOnMenuItemRun";
const PLAN_LEARNED_PREFIX: &[u8] = b"B21_PlanLearned_";

const AV_AGGRESSION: u32 = 0x2BC;
const AV_CONFIDENCE: u32 = 0x2BD;
const AV_VARIABLE01: u32 = 0x301;
const FUNCTION_GET_ACTOR_VALUE: u16 = 14;
const FUNCTION_GET_GLOBAL_VALUE: u16 = 74;
const ALIAS_FLAG_OPTIONAL: u32 = 0x2;
/// VMAD property flag "edited".
const PROPERTY_EDITED: u8 = 1;
const NULL_OBJECT: Object = Object { form_id: 0, alias: -1, unused: 0 };

fn build(run: &RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    Ok(crate::fo76_to_fo4(run).then(|| Box::new(Rules) as Box<dyn RuleSet>))
}

struct Rules;

fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(data.get(at..at + 4)?.try_into().ok()?))
}

fn editor_id(rec: &Rec) -> Option<&[u8]> {
    let data = rec.first(b"EDID")?;
    Some(&data[..data.iter().position(|b| *b == 0).unwrap_or(data.len())])
}

fn is_target(rec: &Rec, sig: &[u8; 4], eid: &str) -> bool {
    rec.sig == *sig && editor_id(rec) == Some(eid.as_bytes())
}

/// FO4 CTDA: `<subject>.GetActorValue(actor_value) == 0`, AND-joined.
fn actor_value_is_zero(actor_value: u32) -> Vec<u8> {
    let mut data = vec![0u8; 8];
    data.extend_from_slice(&FUNCTION_GET_ACTOR_VALUE.to_le_bytes());
    data.extend_from_slice(&[0, 0]);
    data.extend_from_slice(&actor_value.to_le_bytes());
    data.extend_from_slice(&[0; 12]);
    data.extend_from_slice(&(-1i32).to_le_bytes());
    data
}

fn restore_flee_conditions(rec: &mut Rec, fallout4: u32) -> bool {
    if rec.has(b"CTDA") {
        return false;
    }
    let Some(schedule) = rec.subs.iter().position(|s| s.sig == *b"PSDT") else { return false };
    let conditions = [AV_CONFIDENCE, AV_VARIABLE01].map(|av| Sub { sig: *b"CTDA", data: actor_value_is_zero(fallout4 | av) });
    rec.subs.splice(schedule + 1..schedule + 1, conditions);
    true
}

fn mark_aliases_optional(rec: &mut Rec, alias_ids: &[u32]) -> bool {
    let mut alias = None;
    let mut changed = false;
    for sub in &mut rec.subs {
        match &sub.sig {
            b"ALST" | b"ALLS" | b"ALCS" => alias = u32_at(&sub.data, 0),
            b"ALED" => alias = None,
            b"FNAM" if alias.is_some_and(|id| alias_ids.contains(&id)) => {
                let Some(flags) = u32_at(&sub.data, 0) else { continue };
                if flags & ALIAS_FLAG_OPTIONAL == 0 {
                    sub.data[..4].copy_from_slice(&(flags | ALIAS_FLAG_OPTIONAL).to_le_bytes());
                    changed = true;
                }
            }
            _ => {}
        }
    }
    changed
}

fn named(name: &[u8], wanted: &str) -> bool {
    name.eq_ignore_ascii_case(wanted.as_bytes())
}

fn script_mut<'a>(scripts: &'a mut [Script], name: &str) -> Option<&'a mut Script> {
    scripts.iter_mut().find(|s| named(&s.name, name))
}

/// Binds an Object property whose FormID is null; never overwrites a bound one.
fn bind_null_object(script: &mut Script, name: &str, form_id: u32) -> bool {
    let Some(property) = script.properties.iter_mut().find(|p| named(&p.name, name)) else { return false };
    if !matches!(property.value, Value::Object(Object { form_id: 0, .. })) {
        return false;
    }
    property.value = Value::Object(Object { form_id, ..NULL_OBJECT });
    true
}

/// The record's VMAD when the codec reads all of it, with its index.
fn vmad(rec: &Rec) -> Option<(usize, Vmad)> {
    let index = rec.subs.iter().position(|s| s.sig == *b"VMAD")?;
    match Blob::<Vmad>::decode(&rec.subs[index].data, (Game::Fo4, rec.sig)) {
        Blob::Typed(vmad) if !matches!(vmad.tail, Tail::Opaque(_)) => Some((index, vmad)),
        _ => None,
    }
}

/// The `RecipeToTeach` FormID of each `ValueSet` row (`None` for a null or missing one).
fn recipe_rows(vmad: &Vmad, own_index: u32) -> Option<Vec<Option<u32>>> {
    let script = vmad.scripts.iter().find(|s| named(&s.name, TEACH_RECIPE_SCRIPT))?;
    let Value::StructArray(rows) = &script.properties.iter().find(|p| p.name == b"ValueSet")?.value else { return None };
    Some(
        rows.iter()
            .map(|row| match row.iter().find(|m| m.name == b"RecipeToTeach").map(|m| &m.value) {
                Some(Value::Object(o)) if o.form_id != 0 && o.form_id >> 24 <= own_index => Some(o.form_id),
                _ => None,
            })
            .collect(),
    )
}

fn plan_learned_global(world: &World<'_>, recipe: u32) -> Option<u32> {
    let cobj = world.target_record(recipe).filter(|r| r.sig == *b"COBJ")?;
    cobj.subs
        .iter()
        .filter(|s| s.sig == *b"CTDA" && s.data.get(8..10) == Some(&FUNCTION_GET_GLOBAL_VALUE.to_le_bytes()))
        .filter_map(|s| u32_at(&s.data, 12))
        .find(|global| {
            world.target_record(*global).is_some_and(|g| g.sig == *b"GLOB" && editor_id(&g).is_some_and(|e| e.starts_with(PLAN_LEARNED_PREFIX)))
        })
}

fn bind_learned_globals(vmad: &mut Vmad, learned: &[Option<u32>]) -> bool {
    let objects = learned.iter().map(|g| Object { form_id: g.unwrap_or(0), ..NULL_OBJECT }).collect();
    let property = Property { name: b"LearnedGlobals".to_vec(), flags: PROPERTY_EDITED, value: Value::ObjectArray(objects) };
    let Some(script) = script_mut(&mut vmad.scripts, TEACH_RECIPE_SCRIPT) else { return false };
    match script.properties.iter_mut().find(|p| named(&p.name, "LearnedGlobals")) {
        Some(existing) if *existing == property => false,
        Some(existing) => {
            *existing = property;
            true
        }
        None => {
            script.properties.push(property);
            true
        }
    }
}

impl RuleSet for Rules {
    fn run(&self, world: &mut World<'_>) -> Report {
        let name = FACTORY.name;
        let mut report = Report::default();
        let own_index = world.target.own_index();
        if own_index > u32::from(u8::MAX) {
            return report;
        }
        let Some(fallout4) = world.target.masters.iter().position(|m| m.eq_ignore_ascii_case("Fallout4.esm")) else {
            return report;
        };
        let fallout4 = (fallout4 as u32) << 24;
        let own = own_index << 24;
        let warn = |report: &mut Report, local: u32| report.warn(name, format!("{name}:{local:06X}:missing_or_mismatched"));
        let mut changed = Vec::new();

        match world.target_record(own | FLEE_PACKAGE.0).filter(|r| is_target(r, b"PACK", FLEE_PACKAGE.1)) {
            Some(mut rec) => {
                let mut edited = restore_flee_conditions(&mut rec, fallout4);
                if let Some((index, mut vmad)) = vmad(&rec)
                    && script_mut(&mut vmad.scripts, FLEE_PACKAGE_SCRIPT).is_some_and(|s| bind_null_object(s, "ConditionalAV", fallout4 | AV_VARIABLE01))
                {
                    rec.subs[index].data = vmad.encode();
                    edited = true;
                }
                if edited {
                    changed.push(rec);
                }
            }
            None => warn(&mut report, FLEE_PACKAGE.0),
        }

        match world.target_record(own | THIRSTY_PERSON_QUEST.0).filter(|r| is_target(r, b"QUST", THIRSTY_PERSON_QUEST.1)) {
            Some(mut rec) => {
                if let Some((index, mut vmad)) = vmad(&rec)
                    && let Tail::Fragments(Fragments::Quest(block)) = &mut vmad.tail
                {
                    let mut edited = false;
                    for (property, av) in [("Confidence", AV_CONFIDENCE), ("Aggression", AV_AGGRESSION)] {
                        edited |= bind_null_object(&mut block.script, property, fallout4 | av);
                    }
                    if edited {
                        rec.subs[index].data = vmad.encode();
                        changed.push(rec);
                    }
                }
            }
            None => warn(&mut report, THIRSTY_PERSON_QUEST.0),
        }

        match world.target_record(own | VIN_RUSSO_MODULE_QUEST.0).filter(|r| is_target(r, b"QUST", VIN_RUSSO_MODULE_QUEST.1)) {
            Some(mut rec) => {
                if mark_aliases_optional(&mut rec, &VIN_RUSSO_ALIASES) {
                    changed.push(rec);
                }
            }
            None => warn(&mut report, VIN_RUSSO_MODULE_QUEST.0),
        }

        for (local, eid) in RECIPE_TERMINALS {
            let found = world.target_record(own | local).filter(|r| is_target(r, b"TERM", eid)).and_then(|rec| {
                let (index, vmad) = vmad(&rec)?;
                let rows = recipe_rows(&vmad, own_index)?;
                Some((rec, index, vmad, rows))
            });
            let Some((mut rec, index, mut vmad, rows)) = found else {
                warn(&mut report, local);
                continue;
            };
            let learned: Vec<Option<u32>> = rows.into_iter().map(|r| r.and_then(|r| plan_learned_global(world, r))).collect();
            if bind_learned_globals(&mut vmad, &learned) {
                rec.subs[index].data = vmad.encode();
                changed.push(rec);
            }
        }

        report.changed(name, changed.len());
        world.commit(changed);
        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flee_conditions_go_after_the_schedule_once() {
        let sub = |sig: &[u8; 4]| Sub { sig: *sig, data: vec![0; 4] };
        let mut rec = Rec { sig: *b"PACK", form_id: 1, flags: 0, version_control: 0, form_version: 131, version2: 0, subs: vec![sub(b"EDID"), sub(b"PSDT"), sub(b"PLDT")] };
        assert!(restore_flee_conditions(&mut rec, 0));
        let sigs: Vec<&[u8; 4]> = rec.subs.iter().map(|s| &s.sig).collect();
        assert_eq!(sigs, [b"EDID", b"PSDT", b"CTDA", b"CTDA", b"PLDT"]);
        assert_eq!(rec.subs[2].data.len(), 32);
        assert_eq!(u32_at(&rec.subs[3].data, 12), Some(AV_VARIABLE01));
        assert!(!restore_flee_conditions(&mut rec, 0));
    }
}
