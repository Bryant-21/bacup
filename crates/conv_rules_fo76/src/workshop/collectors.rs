//! FO76 C.A.M.P. collector production on the converted `CONT`.
//!
//! FO76 collectors run `WorkshopCollectorScript`, whose client `.pex` is stripped and whose VMAD binding has
//! no properties. Output and rate live in the FO76-only `RESO` record (`NAM1` resource `AVIF`, `NAM2` produce
//! `LVLI`, `NAM4` interval `GLOB` in hours). FO4 has no `RESO`, so each `WorkshopCollectorObject` `CONT`'s
//! resource `PRPS` row is matched to its `RESO` and `B21:WorkshopCollector` is attached with `Produce` and
//! `IntervalHours` bound to the mapped `LVLI` and `GLOB`. A collector with no `RESO`, or whose `LVLI`/`GLOB`
//! did not survive, is left unbound and counted.
//!
//! FO76 caps storage by the `CarryWeight` `PRPS` value read as pounds of stored produce; Papyrus cannot read
//! item weight without F4SE, so the cap becomes an item count (`MaxStoredItems`). Collector terminals
//! (`WorkshopTerminalActorValueScript`) pick a mode by setting one of their `ActorValueList` AVs; those
//! become `Mode*` arrays. Extractors that mount on a deposit get `WorkshopIgnoreNonRefOccupiedSnap`.

use conv_core::error::ConversionError;
use rustc_hash::FxHashMap;

use conv_codecs::vmad::{Object, Property, Script, Value, Vmad};
use conv_codecs::{Blob, Game};

use conv_core::engine::{RunContext, Report, RuleFactory, RuleSet};
use conv_core::plugin::{Rec, Sig};
use conv_core::world::{FormKey, World};

use crate::actor_values::fo4_hardcoded_actor_value;

use super::*;

pub const RULE: RuleFactory = RuleFactory { name: NAME, build };
const NAME: &str = "attach_fo76_camp_collectors";

const SCRIPT_NAME: &str = "B21:WorkshopCollector";
/// `SeventySix.esm:52EE0B` `WorkshopCollectorObject`, the keyword every collector container carries.
const COLLECTOR_KEYWORD_LOCAL: u32 = 0x52_EE0B;
/// `SeventySix.esm:3A123C` `WorkshopCollectorHardpoint`, only on extractors that mount on a deposit.
const HARDPOINT_KEYWORD_LOCAL: u32 = 0x3A_123C;
/// `Fallout4.esm:249E73` `WorkshopIgnoreNonRefOccupiedSnap`: deposit snap points sit inside terrain,
/// which FO4's snap code otherwise treats as occupied.
const IGNORE_OCCUPIED_SNAP_LOCAL: u32 = 0x24_9E73;
/// `CarryWeight` is `0002DC` in both games.
const CARRY_WEIGHT_LOCAL: u32 = 0x00_02DC;
/// `Fallout4.esm:000330` `PowerRequired`: whether the collector stops producing when unpowered.
const POWER_REQUIRED_LOCAL: u32 = 0x00_0330;
const MAX_PRODUCE_LIST_DEPTH: u32 = 4;
const MODE_SCRIPT_NAME: &str = "WorkshopTerminalActorValueScript";
const MODE_LIST_PROPERTY: &str = "ActorValueList";
const SOURCE_PRPS_ROW_LEN: usize = 12;
const PRPS_ROW_LEN: usize = 8;
const PRPS: Sig = *b"PRPS";

/// FO76 pairs three resource AVs with two `RESO` records each. The kept one is the `RESO` named after the AV,
/// which is also the one its station was authored for (Gold bot, Raider Collectron, ArmCo's fusion-cell
/// mode).
const PREFERRED_DUPLICATE_RESO: [u32; 3] = [0x5F_0D2B, 0x56_98B9, 0x59_947E];
/// Length of the shared terminal list every Collectron station reads, and its one-of-N groups by list index
/// (Scavenger, Raider, Comrade): the terminal shows every station's items.
const COLLECTRON_TERMINAL_LIST_LEN: usize = 29;
const COLLECTRON_MODE_RANGES: [(usize, usize); 3] = [(0, 2), (2, 5), (5, 7)];
const MAX_MODE_LIST_LEN: usize = 16;

fn build(ctx: &RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    if ctx.source_game != "fo76" || ctx.target_game != "fo4" {
        return Ok(None);
    }
    Ok(Some(Box::new(Collectors { order: SchemaOrder::new(ctx.target_game)? })))
}

struct Collectors {
    order: SchemaOrder,
}

/// One collector's production, mapped into target FormKeys.
#[derive(Clone, Copy)]
struct ResourceSpec {
    produce: FormKey,
    interval: FormKey,
    source_produce: FormKey,
}

struct Mode {
    actor_value: FormKey,
    spec: ResourceSpec,
    max_stored: Option<i32>,
}

struct Keys {
    source: u32,
    fallout4: u32,
}

impl Keys {
    fn source(&self, local: u32) -> FormKey {
        FormKey { plugin: self.source, local }
    }
    fn fo4(&self, local: u32) -> FormKey {
        FormKey { plugin: self.fallout4, local }
    }
}

impl RuleSet for Collectors {
    fn run(&self, world: &mut World<'_>) -> Report {
        let mut report = Report::default();
        let (Some(source), Some(fallout4)) = (world.source.as_ref().and_then(|s| world.plugin_id(&s.name)), world.plugin_id(FALLOUT4))
        else {
            return report;
        };
        let keys = Keys { source, fallout4 };
        let Some(collector_keyword) = world.map_source(keys.source(COLLECTOR_KEYWORD_LOCAL)) else {
            report.warn(NAME, "attach_fo76_camp_collectors:keyword_unmapped".into());
            return report;
        };
        let hardpoint_keyword = world.map_source(keys.source(HARDPOINT_KEYWORD_LOCAL));
        let specs = resource_specs(world, &keys);
        let modes = mode_groups(world, &keys, &specs);

        let mut weights: FxHashMap<FormKey, Option<f32>> = FxHashMap::default();
        let mut changed = Vec::new();
        let (mut unresolved, mut conflicts) = (0u32, 0u32);
        for id in world.target_form_ids(b"CONT") {
            let Some(mut rec) = world.target_record(id) else { continue };
            if !has_keyword(world, &rec, collector_keyword) {
                continue;
            }
            let snap_added = hardpoint_keyword.is_some_and(|k| has_keyword(world, &rec, k)) && self.add_snap_row(world, &mut rec);
            let Some((actor_value, spec, rate)) = resource_of(world, &rec, &specs) else {
                unresolved += 1;
                if snap_added {
                    changed.push(rec);
                }
                continue;
            };
            let fk = world.target_key(rec.form_id);
            let source_collector = keys.source(fk.local);
            let source_capacity = (world.map_source(source_collector) == Some(fk))
                .then(|| world.source_record(source_collector))
                .flatten()
                .and_then(|source| prps_value(&source, SOURCE_PRPS_ROW_LEN, |raw| world.source_key(raw) == keys.source(CARRY_WEIGHT_LOCAL)));
            let capacity = source_capacity
                .or_else(|| prps_value(&rec, PRPS_ROW_LEN, |raw| world.target_key(raw) == keys.fo4(CARRY_WEIGHT_LOCAL)));
            let mut max_stored_for = |spec: ResourceSpec| {
                let weight = *weights.entry(spec.source_produce).or_insert_with(|| average_weight(world, spec.source_produce, 0));
                capacity.zip(weight).and_then(|(capacity, weight)| max_stored_items(capacity, weight))
            };
            let max_stored = max_stored_for(spec);
            let modes: Vec<Mode> = modes
                .get(&actor_value)
                .map(|group| {
                    group.iter().map(|(av, s)| Mode { actor_value: *av, spec: *s, max_stored: max_stored_for(*s) }).collect()
                })
                .unwrap_or_default();
            let needs_power = prps_value(&rec, PRPS_ROW_LEN, |raw| world.target_key(raw) == keys.fo4(POWER_REQUIRED_LOCAL))
                .is_some_and(|draw| draw > 0.0);
            let produce_count = rate.map(|rate| rate.round().max(1.0) as i32);
            let Some(script) = collector_script(world, spec, max_stored, produce_count, needs_power, &modes) else {
                conflicts += 1;
                if snap_added {
                    changed.push(rec);
                }
                continue;
            };
            let script_changed = match attach_script(&mut rec, &script, &self.order) {
                Attach::Changed => true,
                Attach::AlreadyPresent => false,
                Attach::Conflict => {
                    conflicts += 1;
                    false
                }
            };
            if script_changed || snap_added {
                changed.push(rec);
            }
        }
        let count = changed.len();
        for rec in &mut changed {
            self.order.reencode(rec);
        }
        world.commit(changed);
        report.changed(NAME, count);
        if unresolved > 0 || conflicts > 0 {
            report.warn(NAME, format!("attach_fo76_camp_collectors:unresolved={unresolved}:conflicts={conflicts}"));
        }
        report
    }
}

impl Collectors {
    fn add_snap_row(&self, world: &World, rec: &mut Rec) -> bool {
        let Some(raw) = world.plugin_id(FALLOUT4).and_then(|p| world.target_raw(FormKey { plugin: p, local: IGNORE_OCCUPIED_SNAP_LOCAL }))
        else {
            return false;
        };
        let row: Vec<u8> = raw.to_le_bytes().into_iter().chain(1.0f32.to_le_bytes()).collect();
        match rec.subs.iter_mut().find(|s| s.sig == PRPS) {
            None => self.order.insert(rec, PRPS, row),
            Some(sub) if sub.data.len() % PRPS_ROW_LEN != 0 => return false,
            Some(sub) => {
                if sub.data.chunks_exact(PRPS_ROW_LEN).any(|r| r[..4] == raw.to_le_bytes()) {
                    return false;
                }
                sub.data.extend(row);
            }
        }
        true
    }
}

fn resource_specs(world: &World, keys: &Keys) -> FxHashMap<FormKey, ResourceSpec> {
    let mut specs = FxHashMap::default();
    let mut chosen: FxHashMap<FormKey, u32> = FxHashMap::default();
    let Some(source) = world.source.as_ref() else { return specs };
    for &id in source.form_ids(b"RESO") {
        let Some(rec) = source.read(id) else { continue };
        let field = |sig: &Sig| rec.first(sig).and_then(|d| u32_at(d, 0)).map(|raw| world.source_key(raw));
        let (Some(actor_value), Some(produce), Some(interval)) = (field(b"NAM1"), field(b"NAM2"), field(b"NAM4")) else {
            continue;
        };
        let (Some(actor_value), Some(mapped_produce), Some(interval)) =
            (target_actor_value(world, keys, actor_value), world.map_source(produce), world.map_source(interval))
        else {
            continue;
        };
        let local = id & 0x00FF_FFFF;
        if let Some(previous) = chosen.get(&actor_value) {
            if !prefer_duplicate_reso(local, *previous) {
                continue;
            }
        }
        chosen.insert(actor_value, local);
        specs.insert(actor_value, ResourceSpec { produce: mapped_produce, interval, source_produce: produce });
    }
    specs
}

fn prefer_duplicate_reso(candidate: u32, previous: u32) -> bool {
    let preferred = |local: u32| PREFERRED_DUPLICATE_RESO.contains(&local);
    match (preferred(candidate), preferred(previous)) {
        (true, false) => true,
        (false, true) => false,
        _ => candidate < previous,
    }
}

/// The converted plugin has no AVIF for the actor values FO4 hardcodes (`Water`, `Food`, ...), so the
/// mapper has no entry for them; their collectors' `PRPS` rows keep pointing at `Fallout4.esm`.
fn target_actor_value(world: &World, keys: &Keys, source: FormKey) -> Option<FormKey> {
    world.map_source(source).or_else(|| fo4_hardcoded_actor_value(source.local, true).map(|local| keys.fo4(local)))
}

fn mode_groups(world: &World, keys: &Keys, specs: &FxHashMap<FormKey, ResourceSpec>) -> FxHashMap<FormKey, Vec<(FormKey, ResourceSpec)>> {
    let mut groups: FxHashMap<FormKey, Vec<(FormKey, ResourceSpec)>> = FxHashMap::default();
    let Some(source) = world.source.as_ref() else { return groups };
    for &id in source.form_ids(b"TERM") {
        let Some(rec) = source.read(id) else { continue };
        let Some(list) = rec.first(b"VMAD").and_then(|data| script_object_array(data, MODE_SCRIPT_NAME, MODE_LIST_PROPERTY)) else {
            continue;
        };
        for group in mode_slices(&list) {
            let members: Vec<(FormKey, ResourceSpec)> = group
                .iter()
                .filter(|raw| **raw & 0x00FF_FFFF != 0)
                .filter_map(|raw| target_actor_value(world, keys, keys.source(raw & 0x00FF_FFFF)))
                .filter_map(|av| specs.get(&av).map(|spec| (av, *spec)))
                .collect();
            if members.len() < 2 {
                continue;
            }
            for (av, _) in &members {
                groups.entry(*av).or_insert_with(|| members.clone());
            }
        }
    }
    groups
}

fn mode_slices(list: &[u32]) -> Vec<&[u32]> {
    if list.len() == COLLECTRON_TERMINAL_LIST_LEN {
        COLLECTRON_MODE_RANGES.iter().map(|(start, end)| &list[*start..*end]).collect()
    } else if list.len() <= MAX_MODE_LIST_LEN {
        vec![list]
    } else {
        Vec::new()
    }
}

fn script_object_array(vmad: &[u8], script: &str, property: &str) -> Option<Vec<u32>> {
    let Blob::Typed(vmad) = Blob::<Vmad>::decode(vmad, (Game::Fo76, *b"TERM")) else { return None };
    vmad.scripts.iter().filter(|s| s.name.eq_ignore_ascii_case(script.as_bytes())).find_map(|s| {
        s.properties.iter().find_map(|p| match &p.value {
            Value::ObjectArray(objects) if p.name.eq_ignore_ascii_case(property.as_bytes()) => {
                Some(objects.iter().map(|o| o.form_id).collect())
            }
            _ => None,
        })
    })
}

fn has_keyword(world: &World, rec: &Rec, keyword: FormKey) -> bool {
    rec.subs
        .iter()
        .filter(|s| s.sig == *b"KWDA")
        .any(|s| s.data.chunks_exact(4).any(|c| world.target_key(u32::from_le_bytes(c.try_into().unwrap())) == keyword))
}

fn resource_of(world: &World, rec: &Rec, specs: &FxHashMap<FormKey, ResourceSpec>) -> Option<(FormKey, ResourceSpec, Option<f32>)> {
    rec.subs.iter().filter(|s| s.sig == PRPS).find_map(|s| {
        s.data.chunks_exact(PRPS_ROW_LEN).find_map(|row| {
            let av = world.target_key(u32::from_le_bytes(row[..4].try_into().unwrap()));
            specs.get(&av).map(|spec| (av, *spec, Some(f32::from_le_bytes(row[4..8].try_into().unwrap()))))
        })
    })
}

fn prps_value(rec: &Rec, row_len: usize, is_av: impl Fn(u32) -> bool) -> Option<f32> {
    rec.subs.iter().filter(|s| s.sig == PRPS).find_map(|s| {
        s.data
            .chunks_exact(row_len)
            .find(|row| is_av(u32::from_le_bytes(row[..4].try_into().unwrap())))
            .map(|row| f32::from_le_bytes(row[4..8].try_into().unwrap()))
    })
}

/// Mean FO76 weight of what a source produce list yields; a nested list counts as one entry at its own mean,
/// a component as its scrap item. `None` if any entry's weight is unreadable, so the script keeps its default
/// cap instead of a wrong one.
fn average_weight(world: &World, fk: FormKey, depth: u32) -> Option<f32> {
    if depth > MAX_PRODUCE_LIST_DEPTH {
        return None;
    }
    let rec = world.source_record(fk)?;
    let source_key = |raw: u32| Some(raw & 0x00FF_FFFF).filter(|l| *l != 0).map(|local| FormKey { plugin: fk.plugin, local });
    match &rec.sig {
        b"CMPO" => average_weight(world, source_key(u32_at(rec.first(b"MNAM")?, 0)?)?, depth + 1),
        b"LVLI" => {
            let entries = rec.subs.iter().filter(|s| s.sig == *b"LVLO").map(|s| lvlo_item(&s.data).and_then(source_key)).collect::<Option<Vec<_>>>()?;
            if entries.is_empty() {
                return None;
            }
            let mut total = 0.0;
            for entry in &entries {
                total += average_weight(world, *entry, depth + 1)?;
            }
            Some(total / entries.len() as f32)
        }
        b"MISC" | b"AMMO" => rec.first(b"DATA").and_then(|d| d.get(4..8)).map(|b| f32::from_le_bytes(b.try_into().unwrap())),
        b"ALCH" => rec.first(b"DATA").and_then(|d| d.get(0..4)).map(|b| f32::from_le_bytes(b.try_into().unwrap())),
        _ => None,
    }
}

fn lvlo_item(data: &[u8]) -> Option<u32> {
    if let Some(item) = u32_at(data, 4).filter(|raw| raw & 0x00FF_FFFF != 0) {
        return Some(item);
    }
    let low = u32::from(u16::from_le_bytes(data.get(..2)?.try_into().unwrap()));
    Some(low | (u32::from(*data.get(2).unwrap_or(&0)) << 16))
}

fn max_stored_items(carry_weight: f32, average_weight: f32) -> Option<i32> {
    if !(carry_weight > 0.0 && average_weight > 0.0) {
        return None;
    }
    // f32 weights such as 0.1 put 0.5 / 0.1 just under 5; the epsilon keeps whole ratios whole.
    let items = (f64::from(carry_weight) / f64::from(average_weight) + 1e-4).floor();
    Some(items.max(1.0) as i32)
}

fn collector_script(
    world: &World,
    spec: ResourceSpec,
    max_stored: Option<i32>,
    produce_count: Option<i32>,
    needs_power: bool,
    modes: &[Mode],
) -> Option<Script> {
    let raw = |fk: FormKey| world.target_raw(fk);
    let objects = |keys: Vec<FormKey>| -> Option<Value> {
        Some(Value::ObjectArray(keys.into_iter().map(|k| Some(Object { form_id: raw(k)?, alias: -1, unused: 0 })).collect::<Option<_>>()?))
    };
    let property = |name: &str, value: Value| Property { name: name.as_bytes().to_vec(), flags: 1, value };
    let mut properties = vec![object_property("Produce", raw(spec.produce)?), object_property("IntervalHours", raw(spec.interval)?)];
    if let Some(count) = produce_count.filter(|count| *count > 1) {
        properties.push(int_property("ProduceCount", count));
    }
    if needs_power {
        properties.push(property("RequiresPower", Value::Bool(1)));
    }
    if modes.len() > 1 {
        properties.push(property("ModeActorValues", objects(modes.iter().map(|m| m.actor_value).collect())?));
        properties.push(property("ModeProduce", objects(modes.iter().map(|m| m.spec.produce).collect())?));
        properties.push(property("ModeIntervalHours", objects(modes.iter().map(|m| m.spec.interval).collect())?));
        properties.push(property("ModeMaxStoredItems", Value::IntArray(modes.iter().map(|m| m.max_stored.unwrap_or(0)).collect())));
    }
    if let Some(max) = max_stored {
        properties.push(int_property("MaxStoredItems", max));
    }
    Some(Script { name: SCRIPT_NAME.as_bytes().to_vec(), flags: 0, properties })
}

#[cfg(test)]
mod tests {
    use super::*;


    #[test]
    fn collector_actor_values_fall_back_to_shared_fo4_engine_values_only() {
        let fo4 = std::sync::Arc::new(conv_core::plugin::Plugin::from_records("Fallout4.esm", &[], &[]).unwrap());
        let target = conv_core::plugin::Plugin::from_records("SeventySix.esm", &["Fallout4.esm"], &[]).unwrap();
        let world = World::new(target, vec![fo4], None);
        let keys = Keys { source: 1, fallout4: 0 };
        assert_eq!(target_actor_value(&world, &keys, keys.source(0x36F)), Some(keys.fo4(0x36F)));
        assert_eq!(target_actor_value(&world, &keys, keys.source(0x342)), None);
    }

    #[test]
    fn caps_whole_ratios_and_prefers_named_reso() {
        assert_eq!(max_stored_items(0.5, 0.1), Some(5));
        assert_eq!(max_stored_items(0.0, 0.1), None);
        assert!(prefer_duplicate_reso(0x5F_0D2B, 0x54_B432));
        assert!(!prefer_duplicate_reso(0x54_B432, 0x5F_0D2B));
        assert!(prefer_duplicate_reso(1, 2));
    }
}
