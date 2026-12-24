//! `Affinity.json`: Starfield companion affinity events (`AFFE`): who reacts, how much (reaction global ×
//! event-size global on the actor value), within what distance, faction and cooldown, whether it runs once,
//! and the companion reaction topics (`DIAL` whose `ANAM` is the event). `senders` are the INFOs (`NAM8`) and
//! quest stages (`NAM1`) that send an event.

use std::collections::BTreeMap;

use rustc_hash::{FxHashMap, FxHashSet};
use serde::{Deserialize, Serialize};

use super::{by_editor_id, editor_id_of, field, form_key, global_value, subs, u16_at, u32_at, CatalogSource, GlobalValue, CATALOG_VERSION};

pub const FILE: &str = "Affinity.json";
const ALLOW_REPEATED: u32 = 1;
const TEMPLATE: u32 = 2;
const FILL_COMPANION_DIALOGUE: u32 = 4;

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Affinity {
    pub version: u32,
    pub defaults: Defaults,
    /// By the event's stand-in keyword.
    pub events: BTreeMap<String, Event>,
    pub senders: Senders,
}

/// Starfield's default objects for affinity: the four reaction globals that show "<Name> likes that." and
/// what an event without `ENAM`/`ANAM` uses.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Defaults {
    pub likes: Option<String>,
    pub loves: Option<String>,
    pub dislikes: Option<String>,
    pub hates: Option<String>,
    pub event_size: Option<GlobalValue>,
    pub actor_value: Option<String>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Event {
    pub editor_id: String,
    pub source: String,
    /// `FNAM` 1: may run again (after `cooldown`); otherwise once.
    pub repeatable: bool,
    /// `FNAM` 2: a template other events add to; never sent itself.
    pub template: bool,
    pub fill_companion_dialogue: bool,
    pub actor_value: Option<String>,
    /// Multiplier on each reaction.
    pub size: Option<GlobalValue>,
    /// Max distance from the player.
    pub distance: Option<GlobalValue>,
    /// `CNAM` "Cooldown in Minutes".
    pub cooldown: Option<GlobalValue>,
    pub required_faction: Option<String>,
    /// `PNAM` "Add to Event".
    pub add_to_event: Option<String>,
    pub reactions: Vec<Reaction>,
    /// The reaction topics (`DIAL` `ANAM` = this event), each in its companion's quest.
    pub topics: Vec<Topic>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Reaction {
    /// The reacting NPC (base).
    pub npc: Option<String>,
    pub reaction: GlobalValue,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Topic {
    pub topic: String,
    pub quest: Option<String>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
pub struct Senders {
    /// INFO → event it sends when said.
    pub infos: BTreeMap<String, String>,
    pub quest_stages: Vec<QuestStage>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct QuestStage {
    pub quest: String,
    pub stage: u16,
    pub event: String,
}

fn defaults(src: &dyn CatalogSource) -> Defaults {
    let dfob = by_editor_id(src, b"DFOB");
    let object = |name: &str| dfob.get(name).and_then(|&raw| subs(src, raw).into_iter().find(|(s, _)| s == b"DATA").map(|(_, d)| d));
    let key = |name: &str| form_key(src, object(name).as_deref());
    Defaults {
        likes: key("AffinityEventGlobalLikes"),
        loves: key("AffinityEventGlobalLoves"),
        dislikes: key("AffinityEventGlobalDislikes"),
        hates: key("AffinityEventGlobalHates"),
        event_size: global_value(src, object("AffinityEventDefaultEventSize_DO").as_deref()),
        actor_value: key("AffinityEventDefaultActorValue_DO"),
    }
}

pub fn build(src: &dyn CatalogSource) -> Affinity {
    let events: FxHashSet<u32> = src.ids(b"AFFE").into_iter().collect();
    let event = |data: &[u8]| u32_at(data, 0).filter(|raw| events.contains(raw));
    let mut topics: FxHashMap<u32, Vec<Topic>> = FxHashMap::default();
    for dial in src.ids(b"DIAL") {
        let (mut affe, mut quest) = (None, None);
        src.each_sub(dial, &mut |sig, data| match sig {
            b"ANAM" => affe = affe.or(event(data)),
            b"QNAM" => quest = form_key(src, Some(data)),
            _ => {}
        });
        if let (Some(affe), Some(topic)) = (affe, src.key(dial)) {
            topics.entry(affe).or_default().push(Topic { topic, quest });
        }
    }
    let mut senders = Senders::default();
    for info in src.ids(b"INFO") {
        let mut affe = None;
        src.each_sub(info, &mut |sig, data| {
            if sig == b"NAM8" {
                affe = affe.or(event(data));
            }
        });
        if let Some((info, affe)) = affe.and_then(|affe| Some((src.key(info)?, src.key(affe)?))) {
            senders.infos.insert(info, affe);
        }
    }
    for quest in src.ids(b"QUST") {
        let mut stage = None;
        let mut sent = Vec::new();
        src.each_sub(quest, &mut |sig, data| match sig {
            b"INDX" => stage = u16_at(data, 0),
            b"NAM1" => sent.extend(stage.zip(event(data))),
            _ => {}
        });
        let Some(quest) = src.key(quest) else { continue };
        senders.quest_stages.extend(sent.into_iter().filter_map(|(stage, affe)| Some(QuestStage { quest: quest.clone(), stage, event: src.key(affe)? })));
    }
    let mut out = BTreeMap::new();
    for raw in src.ids(b"AFFE") {
        let Some(key) = src.key(raw) else { continue };
        let subs = subs(src, raw);
        let flags = field(&subs, b"FNAM").and_then(|d| u32_at(d, 0)).unwrap_or(0);
        let mut reactions = Vec::new();
        let mut npc = None;
        for (sig, data) in &subs {
            match sig {
                b"NNAM" => npc = Some(form_key(src, Some(data))),
                b"RNAM" => reactions.extend(npc.take().map(|npc| Reaction { npc, reaction: global_value(src, Some(data)).unwrap_or(GlobalValue { global: None, value: None }) })),
                _ => {}
            }
        }
        out.insert(
            key,
            Event {
                editor_id: editor_id_of(&subs),
                source: src.source_key(raw),
                repeatable: flags & ALLOW_REPEATED != 0,
                template: flags & TEMPLATE != 0,
                fill_companion_dialogue: flags & FILL_COMPANION_DIALOGUE != 0,
                actor_value: form_key(src, field(&subs, b"ANAM")),
                size: global_value(src, field(&subs, b"ENAM")),
                distance: global_value(src, field(&subs, b"DNAM")),
                cooldown: global_value(src, field(&subs, b"CNAM")),
                required_faction: form_key(src, field(&subs, b"BNAM")),
                add_to_event: form_key(src, field(&subs, b"PNAM")),
                reactions,
                topics: topics.remove(&raw).unwrap_or_default(),
            },
        );
    }
    Affinity { version: CATALOG_VERSION, defaults: defaults(src), events: out, senders }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalogs::tests::{id, round_trip, z, Mem, Real};

    #[test]
    fn events_reactions_topics_and_senders() {
        let mut m = Mem::default();
        m.add(0x2A8016, b"AFFE", &[(b"EDID", z("COM_Event_Action_PickLock")), (b"FNAM", id(1)), (b"NNAM", id(0x59A7)), (b"RNAM", id(0x5ACC)), (b"NNAM", id(0x5787)), (b"RNAM", id(0x5ACD)), (b"ANAM", id(0xA1B80)), (b"ENAM", id(0x5AD2)), (b"BNAM", id(0x3BD86))]);
        m.add(0x5ACC, b"GLOB", &[(b"FLTV", 0.0f32.to_le_bytes().to_vec())]);
        m.add(0x5ACD, b"GLOB", &[(b"FLTV", 25.0f32.to_le_bytes().to_vec())]);
        m.add(0x5AD2, b"GLOB", &[(b"FLTV", 1.0f32.to_le_bytes().to_vec())]);
        m.add(0x1C712D, b"DIAL", &[(b"QNAM", id(0x1000)), (b"ANAM", id(0x2A8016))]);
        m.add(0x1C712E, b"DIAL", &[(b"ANAM", id(0x5ACC))]);
        m.add(0x3000, b"INFO", &[(b"NAM8", id(0x2A8016))]);
        m.add(0x1000, b"QUST", &[(b"INDX", vec![10, 0, 0, 0]), (b"NAM1", id(0x2A8016)), (b"INDX", vec![20, 0, 0, 0])]);
        m.add(0x665E, b"DFOB", &[(b"EDID", z("AffinityEventGlobalLikes")), (b"DATA", id(0x5ACD))]);
        let a = build(&m);
        let e = &a.events["Starfield.esm|2A8016"];
        assert!(e.repeatable && !e.template);
        assert_eq!(e.reactions.len(), 2);
        assert_eq!((e.reactions[1].npc.as_deref(), e.reactions[1].reaction.value), (Some("Starfield.esm|005787"), Some(25.0)));
        assert_eq!((e.size.as_ref().unwrap().value, e.distance.as_ref(), e.required_faction.as_deref()), (Some(1.0), None, Some("Starfield.esm|03BD86")));
        assert_eq!(e.topics, [Topic { topic: "Starfield.esm|1C712D".into(), quest: Some("Starfield.esm|001000".into()) }], "a DIAL ANAM that is no event is not a topic");
        assert_eq!(a.senders.infos["Starfield.esm|003000"], "Starfield.esm|2A8016");
        assert_eq!(a.senders.quest_stages, [QuestStage { quest: "Starfield.esm|001000".into(), stage: 10, event: "Starfield.esm|2A8016".into() }]);
        assert_eq!((a.defaults.likes.as_deref(), a.defaults.hates.as_deref()), (Some("Starfield.esm|005ACD"), None));
        round_trip(&a);
    }

    #[test]
    #[ignore = "reads the installed Starfield.esm (STARFIELD_ESM)"]
    fn real_affinity() {
        let a = build(&Real::open());
        let json = round_trip(&a);
        assert_eq!(a.events.len(), 1360);
        let pick = &a.events["Starfield.esm|2A8016"];
        assert_eq!((pick.editor_id.as_str(), pick.repeatable, pick.reactions.len()), ("COM_Event_Action_PickLock", true, 5));
        assert_eq!(pick.reactions[0].npc.as_deref(), Some("Starfield.esm|0059A7"));
        assert!(pick.topics.iter().any(|t| t.topic == "Starfield.esm|1C712D"));
        assert_eq!(a.defaults.likes.as_deref(), Some("Starfield.esm|005ACD"));
        let topics: usize = a.events.values().map(|e| e.topics.len()).sum();
        println!("topics {topics}, info senders {}, stage senders {}", a.senders.infos.len(), a.senders.quest_stages.len());
        println!("{}", serde_json::to_string(&json["events"]["Starfield.esm|2A8016"]).unwrap());
        println!("defaults {}", json["defaults"]);
    }
}
