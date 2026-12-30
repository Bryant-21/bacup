//! Starfield has no greeting topics: addressing someone starts a scene flagged as a greeting whose own conditions name
//! that person and hold. FO4 starts scenes from the lines of a quest's Greeting topic only, so every such scene gets a
//! silent line there with the scene's conditions.

use conv_core::converter_ids::{form, ConverterKey};
use conv_core::error::ConversionError;
use conv_core::plugin::{Rec, Sub};
use conv_rules_skyrim::translate::dialogue_menu::{response, topic, with_output, with_previous, MenuOutput, Parent, B, GREETING_TOPIC, START_SCENE_ON_END};
use conv_translate::driver::mapper::MapperState;
use conv_translate::emit::Emitter;
use conv_translate::site::FormKey;
use conv_translate::world::World;
use std::collections::BTreeMap;

/// Starfield scene `FNAM`: started by addressing someone.
const GREETING: u32 = 0x1000;
const GET_IS_ID: u16 = 72;
const GET_IS_ALIAS_REF: u16 = 566;

struct Greeting {
    source: u32,
    scene: u32,
    index: u32,
    conditions: Vec<Sub>,
}

fn u32_of(rec: &Rec, sig: &[u8; 4]) -> Option<u32> {
    Some(u32::from_le_bytes(rec.first(sig)?.get(..4)?.try_into().ok()?))
}

/// The scene's own conditions, which follow its parent quest; those before it belong to phases and actions.
fn conditions(scene: &Rec) -> (Option<u32>, Vec<Sub>) {
    let Some(at) = scene.subs.iter().rposition(|s| s.sig == *b"PNAM" && s.data.len() == 4) else { return (None, Vec::new()) };
    let rows = scene.subs[at..].iter().filter(|s| matches!(&s.sig, b"CTDA" | b"CIS1" | b"CIS2")).cloned().collect();
    (scene.subs[at].data[..].try_into().ok().map(u32::from_le_bytes), rows)
}

fn tests(rows: &[Sub]) -> impl Iterator<Item = &Sub> {
    rows.iter().filter(|s| s.sig == *b"CTDA" && s.data.len() >= 10)
}

pub fn synthesize(world: &mut World, state: &mut MapperState, out: &mut conv_core::world::World, emitter: &mut Emitter) -> Result<String, ConversionError> {
    let output = state.options.output;
    with_output(world, state, out, emitter, |world, host| {
        let mut quests: BTreeMap<u32, (u32, Vec<Greeting>)> = BTreeMap::new();
        for raw in world.source.form_ids(b"SCEN").iter().copied() {
            let Some(rec) = world.source.read(raw).filter(|rec| u32_of(rec, b"FNAM").is_some_and(|flags| flags & GREETING != 0)) else { continue };
            let Some((scene, target)) = host.target(raw & 0x00FF_FFFF).and_then(|id| Some((id, host.read(id)?))) else { continue };
            let (Some(source_quest), wanted) = conditions(&rec) else { continue };
            let (Some(quest), rows) = conditions(&target) else { continue };
            if host.read(quest).is_none_or(|q| q.sig != *b"QUST") {
                continue;
            }
            // A line that lost the test for its person would answer for everybody.
            let names_someone = tests(&rows).any(|s| [GET_IS_ID, GET_IS_ALIAS_REF].contains(&u16::from_le_bytes([s.data[8], s.data[9]])));
            if !names_someone && tests(&rows).count() < tests(&wanted).count().max(1) {
                continue;
            }
            let greeting = Greeting { source: raw & 0x00FF_FFFF, scene, index: u32_of(&rec, b"XNAM").unwrap_or(0), conditions: rows };
            quests.entry(quest).or_insert((source_quest & 0x00FF_FFFF, Vec::new())).1.push(greeting);
        }
        let (mut topics, mut lines) = (0, 0);
        for (quest, (source_quest, mut greetings)) in quests {
            // FO4 takes the first line that holds. The index follows the quest's stages, so the latest stage goes first; a
            // variant of a greeting shares its index and asks for more.
            greetings.sort_by_key(|g| (std::cmp::Reverse(g.index), std::cmp::Reverse(tests(&g.conditions).count()), g.source));
            let name = |local: u32| form(&world.source.name, local);
            let editor_id = format!("B21_Greeting_{source_quest:06X}");
            let owner = FormKey { plugin: output, local: quest & 0x00FF_FFFF };
            let dial = topic(host, &ConverterKey::new("DIAL.greeting", name(source_quest)), &editor_id, owner, GREETING_TOPIC, greetings.len())?;
            let mut previous = 0;
            for greeting in greetings {
                let key = host.allocate_keyed(&ConverterKey::new("INFO.greeting", name(greeting.source)))?;
                let line = with_previous(B::new(b"INFO", key).raw(b"ENAM", [START_SCENE_ON_END, 0, 0, 0]), previous);
                let line = greeting.conditions.iter().fold(response(line, " "), |b, s| b.raw(&s.sig, s.data.clone()));
                host.add(line.u32(b"TSCE", greeting.scene), Parent::Topic(dial))?;
                previous = host.raw(key);
                lines += 1;
            }
            topics += 1;
        }
        Ok(format!("Starfield greetings: {lines} scene(s) start from {topics} greeting topic(s)"))
    })
}
