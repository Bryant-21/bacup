//! Skyrim human idles on FO4's human graph. Skyrim's name an event of `0_Master.hkx`, which no FO4 actor runs,
//! so FO4 never picks them; the ones the run retargeted a clip for become standalone FO4 dynamic idles, and the
//! idle markers that list one stay the run's own. The anim objects their clips load take the EditorID the clips name.

use std::sync::Arc;

use conv_rules_legacy::translate::fields::{Entry, edit};
use conv_rules_legacy::translate::idles::{ANIM_OBJECT_UNLOAD, HUMAN_IDLE_BEHAVIOR, HUMAN_IDLE_LOOP_EVENT};
use conv_rules_legacy::translate::lane_a::{FO4_MASTER, key};
use conv_translate::driver::Step;
use conv_translate::site::FormKey;
use conv_translate::world::{Outcome, World};
use rustc_hash::{FxHashMap, FxHashSet};

const REGISTRY: &str = "skyrim/human_idles";
const HELD_REGISTRY: &str = "skyrim/held_objects";

/// FO4's `IdleStop`. Skyrim stops a package's looping idle by itself; in FO4 it loops on and the actor never moves again
/// (Ralof beside the captain he searched in Helgen's keep).
const IDLE_STOP: u32 = 0x0E_9855;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HumanIdle {
    pub clip: String,
    pub event: String,
}

pub type HumanIdles = FxHashMap<FormKey, HumanIdle>;

pub type HeldObjects = FxHashMap<FormKey, String>;

pub fn install(world: &mut World, idles: HumanIdles, held: HeldObjects) {
    world.registries.insert(REGISTRY, vec![Arc::new(idles)]);
    world.registries.insert(HELD_REGISTRY, vec![Arc::new(held)]);
}

fn installed(world: &World) -> Arc<HumanIdles> {
    world.registries.try_get::<Arc<HumanIdles>>(REGISTRY).and_then(|idles| idles.first().cloned()).unwrap_or_default()
}

pub fn markers(world: &World) -> FxHashSet<FormKey> {
    listing(world, b"IDLM", |_| true)
}

fn listing(world: &World, sig: &[u8; 4], wanted: impl Fn(&HumanIdle) -> bool) -> FxHashSet<FormKey> {
    let idles = installed(world);
    if idles.is_empty() {
        return FxHashSet::default();
    }
    let lists = |raw: u32| {
        let rec = world.source.read(raw)?;
        rec.first(b"IDLA")?.chunks_exact(4).any(|id| world.source_key(u32::from_le_bytes(id.try_into().unwrap())).and_then(|key| idles.get(&key)).is_some_and(&wanted)).then(|| world.source_key(raw))?
    };
    world.source.form_ids(sig).iter().filter_map(|&raw| lists(raw)).collect()
}

pub fn step(world: &World) -> Step {
    let idles = installed(world);
    let held = world.registries.try_get::<Arc<HeldObjects>>(HELD_REGISTRY).and_then(|held| held.first().cloned()).unwrap_or_default();
    let looping = listing(world, b"PACK", |idle| idle.event.starts_with(HUMAN_IDLE_LOOP_EVENT));
    Box::new(move |world, c| {
        if let Some(name) = held.get(&c.source).filter(|_| c.rec.sig == *b"ANIO") {
            edit(c, |entries| {
                entries.retain(|e| !e.is(b"EDID") && !e.is(b"BNAM"));
                entries.insert(0, Entry::str(b"EDID", name));
                entries.push(Entry::str(b"BNAM", ANIM_OBJECT_UNLOAD));
            });
        }
        if let Some(idle) = idles.get(&c.source).filter(|_| c.rec.sig == *b"IDLE") {
            edit(c, |entries| {
                entries.retain(|e| e.is(b"EDID") || e.is(b"CTDA") || e.is(b"CIS1") || e.is(b"CIS2"));
                entries.push(Entry::str(b"DNAM", HUMAN_IDLE_BEHAVIOR));
                entries.push(Entry::str(b"ENAM", &idle.event));
                entries.push(Entry::fitted(b"ANAM", vec![0; 8], &[]));
                entries.push(Entry::fitted(b"DATA", vec![0, 0, 1, 0, 0, 0], &[]));
                entries.push(Entry::str(b"GNAM", &idle.clip));
            });
        }
        if looping.contains(&c.source) {
            edit(c, |entries| {
                for i in 1..entries.len() {
                    let ends = entries[i - 1].is(b"POEA") || entries[i - 1].is(b"POCA");
                    if ends && entries[i].is(b"INAM") && entries[i].fk_key().is_none() {
                        entries[i] = Entry::fk(b"INAM", key(world, FO4_MASTER, IDLE_STOP));
                    }
                }
            });
        }
        Outcome::KEEP
    })
}
