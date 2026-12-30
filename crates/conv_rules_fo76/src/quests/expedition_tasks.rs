//! Makes a quest of each FO76 `QMDL` that dresses a shared expedition task for one mission: its texts, script
//! settings, place and the mission stages it reports to. FO4 has neither the record nor several runs of one quest,
//! so a mission would otherwise start the shared quest with placeholder texts and settings. The quest keeps the
//! `QMDL`'s FormID, which the mission's script already names.

use conv_codecs::vmad::{Object, Tail, Value, Vmad, Fragments};
use conv_codecs::{Codec, Game};
use conv_core::converter_ids::{ConverterKey, form};
use conv_core::engine::{Report, RuleFactory, RuleSet};
use conv_core::error::ConversionError;
use conv_core::plugin::{Rec, Sub};
use conv_core::world::{FormKey, World};

use super::common::editor_id;
use super::quest_script::{emitted_target_form, own_source_ids, property, script, source_key_at};
use super::{u16_at, u32_at};

pub const FACTORY: RuleFactory = RuleFactory { name: "split_fo76_expedition_tasks", build };

const TASK_SCRIPT: &str = "B21:ExpeditionTask";
const RUN_ONCE: u16 = 0x0100;
const EVENT_FILL: [[u8; 4]; 2] = [*b"ALFE", *b"ALFD"];
const TASK_SUFFIX: &[u8] = b"_QuestModule";
const PLACE_SUFFIX: &[u8] = b"_LocAlias";

fn build(run: &conv_core::engine::RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    Ok((run.source_game == "fo76" && run.target_game == "fo4").then(|| Box::new(Rules) as Box<dyn RuleSet>))
}

struct Rules;

impl RuleSet for Rules {
    fn run(&self, world: &mut World) -> Report {
        let mut report = Report::default();
        let mut made = 0;
        for raw in own_source_ids(world, b"QMDL") {
            let Some(source) = world.source.as_ref().and_then(|s| s.read(raw)) else { continue };
            // Without texts it only starts a quest of its own (dialogue) or is an empty stand-in.
            if !source.has(b"QMOI") {
                continue;
            }
            match split(world, &source) {
                Ok(made_one) => made += usize::from(made_one),
                Err(reason) => report.warn(FACTORY.name, format!("{}:{:06X}:{reason}", FACTORY.name, raw & super::OBJECT_ID)),
            }
        }
        report.changed(FACTORY.name, made);
        report
    }
}

/// The settings a FO76 task record lays over its shared quest's scripts.
pub(crate) fn task_vmad(record: &Rec) -> Option<Vmad> {
    Vmad::parse(record.first(b"VMAD")?, (Game::Fo76, *b"QUST"))
}

/// False when the mission gives the task no place: raids and cut tasks, which keep the shared quest.
fn split(world: &mut World, source: &Rec) -> Result<bool, &'static str> {
    let quest_of = |world: &World, sig: &[u8; 4]| {
        let key = source_key_at(world, source.first(sig)?, 0)?;
        let target = emitted_target_form(world, key)?;
        world.target_record(world.target_raw(target)?).filter(|rec| rec.sig == *b"QUST")
    };
    let shared = quest_of(world, b"QMDQ").ok_or("shared_quest_missing")?;
    let mut mission = quest_of(world, b"QMDP").ok_or("mission_missing")?;
    let task_source = world.source_key(source.form_id);
    let task_key = world.target_key((world.target.own_index() << 24) | task_source.local);
    let task_raw = world.target_raw(task_key).ok_or("task_unmapped")?;
    if world.contains(task_raw) {
        return Err("id_taken");
    }

    let mut task = Rec { form_id: task_raw, ..shared.clone() };
    set(&mut task, b"EDID", source.first(b"EDID").ok_or("editor_id_missing")?);
    if let Some(data) = task.first_mut(b"DNAM").filter(|data| data.len() >= 2) {
        let flags = u16_at(data, 0) & !RUN_ONCE;
        data[..2].copy_from_slice(&flags.to_le_bytes());
    }
    set_texts(&mut task, source);
    let pairs = numbers(source, b"QMAI", b"QMAO");
    if !set_place(world, &mut task, source, &mission, &pairs)? {
        return Ok(false);
    }
    copy_packages(world, &mut task, shared.form_id)?;

    let data = task.first(b"VMAD").ok_or("shared_vmad_missing")?;
    let mut vmad = Vmad::parse(data, (Game::Fo4, *b"QUST")).ok_or("shared_vmad_unreadable")?;
    if let Some(settings) = task_vmad(source) {
        for overlay in settings.scripts {
            let Some(bound) = vmad.scripts.iter_mut().find(|s| s.name.eq_ignore_ascii_case(&overlay.name)) else { continue };
            for mut setting in overlay.properties {
                for object in setting.value.objects_mut() {
                    *object = target_object(world, *object);
                }
                match bound.properties.iter_mut().find(|p| p.name.eq_ignore_ascii_case(&setting.name)) {
                    Some(existing) => existing.value = setting.value,
                    None => bound.properties.push(setting),
                }
            }
        }
    }
    let object = |form_id| Value::Object(Object { form_id, alias: -1, unused: 0 });
    let (stages, mission_stages): (Vec<i32>, Vec<i32>) = numbers(source, b"QMSI", b"QMSO").into_iter().filter(|(_, to)| *to > 0).unzip();
    let done = source.first(b"QMDT").filter(|d| d.len() >= 2).map_or(-1, |d| i32::from(i16::from_le_bytes([d[0], d[1]])));
    let place = place_alias(&task).ok_or("place_alias_missing")? as i32;
    let (aliases, mission_aliases): (Vec<i32>, Vec<i32>) = pairs.into_iter().filter(|(to, _)| *to != place).unzip();
    let mut properties = vec![property("Mission", object(mission.form_id)), property("MissionDoneStage", Value::Int(done))];
    let lists = [("TaskStages", stages), ("MissionStages", mission_stages), ("TaskAliases", aliases), ("MissionAliases", mission_aliases)];
    // The game refuses an empty list as a value of the wrong type.
    properties.extend(lists.into_iter().filter(|(_, list)| !list.is_empty()).map(|(name, list)| property(name, Value::IntArray(list))));
    vmad.scripts.push(script(TASK_SCRIPT, properties));
    retarget(&mut vmad, shared.form_id, task_raw);
    let encoded = vmad.encode();
    set(&mut task, b"VMAD", &encoded);

    bind_mission(world, &mut mission, source, task_raw)?;
    world.add_mapping(task_source, task_key);
    world.add(task);
    world.commit(vec![mission]);
    Ok(true)
}

fn set(rec: &mut Rec, sig: &[u8; 4], data: &[u8]) {
    if let Some(old) = rec.first_mut(sig) {
        *old = data.to_vec();
    }
}

/// Pairs of consecutive `key` and `value` subrecords, each a little-endian integer of its own size.
fn numbers(source: &Rec, key: &[u8; 4], value: &[u8; 4]) -> Vec<(i32, i32)> {
    let int = |d: &[u8]| match d.len() {
        2 => i32::from(i16::from_le_bytes([d[0], d[1]])),
        4 => u32_at(d, 0) as i32,
        _ => -1,
    };
    source.subs.windows(2).filter(|w| w[0].sig == *key && w[1].sig == *value).map(|w| (int(&w[0].data), int(&w[1].data))).collect()
}

/// The converted plugin keeps the source's string ids, so a text is the id of the task's own line.
fn set_texts(task: &mut Rec, source: &Rec) {
    for pair in source.subs.windows(2) {
        let [index, text] = pair else { continue };
        if index.sig != *b"QMOI" || text.sig != *b"QMOT" {
            continue;
        }
        let Some(at) = task.subs.iter().position(|s| s.sig == *b"QOBJ" && s.data == index.data) else { continue };
        if let Some(name) = task.subs[at + 1..].iter_mut().take_while(|s| s.sig != *b"QOBJ").find(|s| s.sig == *b"NNAM") {
            name.data = text.data.clone();
        }
    }
}

fn place_alias(task: &Rec) -> Option<u32> {
    let event = task.subs.iter().position(|s| s.sig == *b"ALFE" || s.sig == *b"ALEQ")?;
    task.subs[..event].iter().rev().find(|s| s.sig == *b"ALLS").map(|s| u32_at(&s.data, 0))
}

/// FO76 sent the place along when it started the task. The mission holds it in an alias, which FO4 can fill from.
fn set_place(world: &World, task: &mut Rec, source: &Rec, mission: &Rec, pairs: &[(i32, i32)]) -> Result<bool, &'static str> {
    let own = place_alias(task).ok_or("place_alias_missing")? as i32;
    let given = pairs.iter().find(|(to, _)| *to == own).map(|(_, from)| *from);
    let Some(from) = given.or_else(|| mission_place(world, source)) else { return Ok(false) };
    let at = task.subs.iter().position(|s| EVENT_FILL.contains(&s.sig)).ok_or("place_alias_missing")?;
    task.subs.retain(|s| !EVENT_FILL.contains(&s.sig));
    task.subs.splice(
        at..at,
        [
            Sub { sig: *b"ALEQ", data: mission.form_id.to_le_bytes().to_vec() },
            Sub { sig: *b"ALEA", data: from.to_le_bytes().to_vec() },
        ],
    );
    Ok(true)
}

/// The mission's script names task and place in pairs: `Obj_A01_QuestModule`, `Obj_A01_LocAlias`.
fn mission_place(world: &World, source: &Rec) -> Option<i32> {
    let mission = world.source_record(source_key_at(world, source.first(b"QMDP")?, 0)?)?;
    let vmad = Vmad::parse(mission.first(b"VMAD")?, (Game::Fo76, *b"QUST"))?;
    vmad.scripts.iter().find_map(|script| {
        let slot = script.properties.iter().find_map(|p| match &p.value {
            Value::Object(object) if object.form_id & super::OBJECT_ID == source.form_id & super::OBJECT_ID => p.name.strip_suffix(TASK_SUFFIX),
            _ => None,
        })?;
        let name = [slot, PLACE_SUFFIX].concat();
        script.properties.iter().find(|p| p.name == name).and_then(|p| match &p.value {
            Value::Object(object) => Some(i32::from(object.alias)),
            _ => None,
        })
    })
}

fn target_object(world: &World, object: Object) -> Object {
    let form_id = if object.form_id == 0 { 0 } else {
        emitted_target_form(world, world.source_key(object.form_id)).and_then(|key| world.target_raw(key)).unwrap_or(0)
    };
    Object { form_id, ..object }
}

fn retarget(vmad: &mut Vmad, from: u32, to: u32) {
    let point = |object: &mut Object| {
        if object.form_id == from {
            object.form_id = to;
        }
    };
    for script in vmad.scripts_mut() {
        script.properties.iter_mut().flat_map(|p| p.value.objects_mut()).for_each(point);
    }
    if let Tail::Fragments(Fragments::Quest(block)) = &mut vmad.tail {
        block.aliases.iter_mut().for_each(|alias| point(&mut alias.object));
    }
}

/// A package looks its places and targets up in the aliases of the quest that owns it.
fn copy_packages(world: &mut World, task: &mut Rec, shared: u32) -> Result<(), &'static str> {
    for index in 0..task.subs.len() {
        if task.subs[index].sig != *b"ALPC" || task.subs[index].data.len() != 4 {
            continue;
        }
        let raw = u32_at(&task.subs[index].data, 0);
        let Some(pack) = world.target_record(raw).filter(|p| p.first(b"QNAM").is_some_and(|q| q.len() == 4 && u32_at(q, 0) == shared)) else { continue };
        let pair = format!("{}|{}", form(&world.target.name, raw), form(&world.target.name, task.form_id));
        let synthetic = FormKey { plugin: world.intern(&format!("expedition_task:{pair}")), local: 1 };
        let key = world.allocate_keyed(synthetic, &ConverterKey::new("PACK.expedition_task", &pair)).map_err(|_| "package_id_unavailable")?;
        let form_id = world.target_raw(key).ok_or("package_id_unavailable")?;
        let mut copy = Rec { form_id, ..pack };
        let name = [editor_id(&copy).unwrap_or(b"XPD_Package"), format!("_{:06X}\0", task.form_id & super::OBJECT_ID).as_bytes()].concat();
        set(&mut copy, b"EDID", &name);
        for sub in &mut copy.subs {
            let at = match &sub.sig {
                b"QNAM" => 0,
                b"CTDA" => 12,
                _ => continue,
            };
            if sub.data.len() >= at + 4 && u32_at(&sub.data, at) == shared {
                sub.data[at..at + 4].copy_from_slice(&task.form_id.to_le_bytes());
            }
        }
        if let Some(data) = copy.first_mut(b"VMAD")
            && let Some(mut vmad) = Vmad::parse(data, (Game::Fo4, *b"PACK"))
        {
            retarget(&mut vmad, shared, task.form_id);
            *data = vmad.encode();
        }
        world.add(copy);
        task.subs[index].data = form_id.to_le_bytes().to_vec();
    }
    Ok(())
}

fn bind_mission(world: &World, mission: &mut Rec, source: &Rec, task: u32) -> Result<(), &'static str> {
    let local = source.form_id & super::OBJECT_ID;
    let original = source_key_at(world, source.first(b"QMDP").ok_or("mission_missing")?, 0).and_then(|key| world.source_record(key)).ok_or("mission_missing")?;
    let named = original.first(b"VMAD").and_then(|d| Vmad::parse(d, (Game::Fo76, *b"QUST"))).ok_or("mission_vmad_unreadable")?;
    let data = mission.first_mut(b"VMAD").ok_or("mission_vmad_unreadable")?;
    let mut vmad = Vmad::parse(data, (Game::Fo4, *b"QUST")).ok_or("mission_vmad_unreadable")?;
    for script in &named.scripts {
        for slot in script.properties.iter().filter(|p| matches!(&p.value, Value::Object(o) if o.form_id & super::OBJECT_ID == local)) {
            let bound = vmad.scripts.iter_mut().find(|s| s.name.eq_ignore_ascii_case(&script.name));
            if let Some(Value::Object(object)) = bound.and_then(|s| s.properties.iter_mut().find(|p| p.name == slot.name)).map(|p| &mut p.value) {
                object.form_id = task;
            }
        }
    }
    *data = vmad.encode();
    Ok(())
}
