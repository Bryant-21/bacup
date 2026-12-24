//! Recasts scene dialogue that FO76 casts on the player alias but voices with an NPC. FO76 per-player scenes
//! often put every action on alias 0 (ActivePlayer) with no speaker override (`ALSO` -1) and let each line's
//! `INFO.ANAM` Speaker voice it. FO4 makes the action's alias speak, so the player is asked to say the NPC's
//! lines and nothing plays (EN05 182165: Gutsy's wrap-up never runs). When every line of the action's topic
//! names one Speaker and exactly one other alias of the scene's quest holds that NPC, the action moves to
//! that alias, which joins the cast as an optional actor.

use conv_core::error::ConversionError;
use rustc_hash::{FxHashMap, FxHashSet};

use conv_core::engine::{Report, RuleFactory, RuleSet};
use conv_core::plugin::{Rec, Sub};
use conv_core::world::World;

use super::u32_at;

pub const FACTORY: RuleFactory = RuleFactory { name: "recast_player_scene_npc_speakers", build };

const TOPIC_CHILDREN: i32 = 7;
const QUEST_CHILDREN: i32 = 10;
const ACTION_DIALOGUE: u16 = 0;
const PLAYER_REF: u32 = 0x14;
const SCEN_ACTOR_OPTIONAL: u32 = 2;

fn build(run: &conv_core::engine::RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    Ok((run.source_game == "fo76" && run.target_game == "fo4").then(|| Box::new(Rules) as Box<dyn RuleSet>))
}

struct Rules;

#[derive(Default)]
struct Alias {
    id: u32,
    forced_ref: Option<u32>,
    unique_actor: Option<u32>,
    created: Option<u32>,
    voice: Option<u32>,
}

fn aliases(quest: &Rec) -> Vec<Alias> {
    let mut out: Vec<Alias> = Vec::new();
    let mut open = false;
    for s in &quest.subs {
        let id = (s.data.len() >= 4).then(|| u32_at(&s.data, 0));
        match (&s.sig, id) {
            (b"ALST", Some(id)) => {
                out.push(Alias { id, ..Alias::default() });
                open = true;
            }
            (b"ALLS", _) | (b"ALED", _) => open = false,
            (b"ALFR", Some(v)) if open => out.last_mut().unwrap().forced_ref = Some(v),
            (b"ALUA", Some(v)) if open => out.last_mut().unwrap().unique_actor = Some(v),
            (b"ALCO", Some(v)) if open => out.last_mut().unwrap().created = Some(v),
            (b"VTCK", Some(v)) if open => out.last_mut().unwrap().voice = Some(v),
            _ => {}
        }
    }
    out
}

fn player_dialogue_actions(scene: &Rec, player_aliases: &[u32]) -> Vec<(usize, usize, u32)> {
    let mut out = Vec::new();
    let starts: Vec<usize> = scene.subs.iter().enumerate().filter(|(_, s)| s.sig == *b"ANAM").map(|(i, _)| i).collect();
    for (n, &start) in starts.iter().enumerate() {
        let row = &scene.subs[start..starts.get(n + 1).copied().unwrap_or(scene.subs.len())];
        if row[0].data.get(..2) != Some(&ACTION_DIALOGUE.to_le_bytes()[..]) {
            continue;
        }
        let actor = row.iter().position(|s| s.sig == *b"ALID" && s.data.len() == 4 && player_aliases.contains(&u32_at(&s.data, 0)));
        let topic = row.iter().find(|s| s.sig == *b"DATA" && s.data.len() == 4).map(|s| u32_at(&s.data, 0)).filter(|t| t & 0x00FF_FFFF != 0);
        if let (Some(actor), Some(topic)) = (actor, topic) {
            out.push((start, start + actor, topic));
        }
    }
    out
}

fn speaker_alias(world: &World, aliases: &[Alias], player_aliases: &[u32], npc: u32) -> Option<u32> {
    let record = |raw: u32| world.record(world.target_key(raw));
    let npc_rec = record(npc).filter(|r| r.sig == *b"NPC_")?;
    let npc_voice = npc_rec.first(b"VTCK").filter(|d| d.len() >= 4).map(|d| u32_at(d, 0));
    let factions: FxHashSet<u32> = npc_rec.subs.iter().filter(|s| s.sig == *b"SNAM" && s.data.len() >= 4).map(|s| u32_at(&s.data, 0)).collect();
    let admits = |voice: u32| match record(voice).map(|r| (r.sig, r)) {
        Some((sig, _)) if sig == *b"VTYP" => npc_voice == Some(voice),
        Some((sig, list)) if sig == *b"FLST" => npc_voice.is_some_and(|v| list.subs.iter().any(|s| s.sig == *b"LNAM" && s.data.len() >= 4 && u32_at(&s.data, 0) == v)),
        Some((sig, _)) if sig == *b"FACT" => factions.contains(&voice),
        _ => false,
    };
    let holds = |a: &Alias| {
        a.unique_actor == Some(npc)
            || a.created == Some(npc)
            || a.forced_ref.and_then(record).is_some_and(|r| r.first(b"NAME").is_some_and(|d| d.len() >= 4 && u32_at(d, 0) == npc))
            || a.voice.is_some_and(admits)
    };
    let mut held = aliases.iter().filter(|a| !player_aliases.contains(&a.id) && holds(a));
    let first = held.next()?.id;
    held.next().is_none().then_some(first)
}

fn add_scene_actor(subs: &mut Vec<Sub>, alias: u32) {
    let first_action = subs.iter().position(|s| s.sig == *b"ANAM").unwrap_or(subs.len());
    let is_actor_row_field = |s: &Sub| matches!(&s.sig, b"LNAM" | b"DNAM");
    if subs[..first_action].iter().any(|s| s.sig == *b"ALID" && s.data == alias.to_le_bytes()) {
        return;
    }
    let Some(first) = subs[..first_action].iter().position(|s| s.sig == *b"ALID") else { return };
    let row_len = 1 + subs[first + 1..].iter().take_while(|s| is_actor_row_field(s)).count();
    let mut row = subs[first..first + row_len].to_vec();
    row[0].data = alias.to_le_bytes().to_vec();
    match row.iter_mut().find(|s| s.sig == *b"LNAM" && s.data.len() >= 4) {
        Some(flags) => {
            let value = u32_at(&flags.data, 0) | SCEN_ACTOR_OPTIONAL;
            flags.data[..4].copy_from_slice(&value.to_le_bytes());
        }
        None => row.insert(1, Sub { sig: *b"LNAM", data: SCEN_ACTOR_OPTIONAL.to_le_bytes().to_vec() }),
    }
    let last = subs[..first_action].iter().rposition(|s| s.sig == *b"ALID").unwrap();
    let at = last + 1 + subs[last + 1..].iter().take_while(|s| is_actor_row_field(s)).count();
    subs.splice(at..at, row);
}

impl RuleSet for Rules {
    fn run(&self, world: &mut World) -> Report {
        let own = world.target.own_index();
        let player = world.target.masters.iter().position(|m| m.eq_ignore_ascii_case("Fallout4.esm")).map(|i| ((i as u32) << 24) | PLAYER_REF);
        let mut quest_aliases: FxHashMap<u32, Vec<Alias>> = FxHashMap::default();
        let mut candidates = Vec::new();
        for scene in world.target_form_ids(b"SCEN").into_iter().filter(|raw| raw >> 24 == own) {
            let Some(quest) = world.group_path(scene).last().filter(|g| g.kind == QUEST_CHILDREN).map(|g| u32::from_le_bytes(g.label)) else { continue };
            let aliases = quest_aliases.entry(quest).or_insert_with(|| world.target_record(quest).map(|q| aliases(&q)).unwrap_or_default());
            let player_aliases: Vec<u32> = aliases.iter().filter(|a| a.forced_ref.is_some() && a.forced_ref == player).map(|a| a.id).collect();
            if player_aliases.is_empty() {
                continue;
            }
            let Some(rec) = world.target_record(scene) else { continue };
            let actions = player_dialogue_actions(&rec, &player_aliases);
            if !actions.is_empty() {
                candidates.push((rec, quest, player_aliases, actions));
            }
        }
        let topics: FxHashSet<u32> = candidates.iter().flat_map(|(_, _, _, actions)| actions.iter().map(|a| a.2)).collect();
        let mut speakers: FxHashMap<u32, Vec<Option<u32>>> = FxHashMap::default();
        for info in world.target_form_ids(b"INFO") {
            let Some(topic) = world.group_path(info).last().filter(|g| g.kind == TOPIC_CHILDREN).map(|g| u32::from_le_bytes(g.label)) else { continue };
            if topics.contains(&topic) {
                let speaker = world.target_record(info).and_then(|r| r.first(b"ANAM").filter(|d| d.len() >= 4).map(|d| u32_at(d, 0))).filter(|s| s & 0x00FF_FFFF != 0);
                speakers.entry(topic).or_default().push(speaker);
            }
        }
        let mut changed = Vec::new();
        for (mut rec, quest, player_aliases, actions) in candidates {
            let mut cast = Vec::new();
            for (_, actor_at, topic) in actions {
                let Some(lines) = speakers.get(&topic) else { continue };
                let Some(Some(npc)) = lines.first().copied() else { continue };
                if lines.iter().any(|s| *s != Some(npc)) {
                    continue;
                }
                let Some(alias) = speaker_alias(world, &quest_aliases[&quest], &player_aliases, npc) else { continue };
                rec.subs[actor_at].data = alias.to_le_bytes().to_vec();
                cast.push(alias);
            }
            if cast.is_empty() {
                continue;
            }
            for alias in cast {
                add_scene_actor(&mut rec.subs, alias);
            }
            changed.push(rec);
        }
        let mut report = Report::default();
        report.changed(FACTORY.name, changed.len());
        world.commit(changed);
        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_core::plugin::Plugin;
    use regen_taps::read::GroupKey;
    use std::sync::Arc;

    fn rec(sig: &[u8; 4], form_id: u32, subs: Vec<(&[u8; 4], Vec<u8>)>) -> Rec {
        let subs = subs.into_iter().map(|(sig, data)| Sub { sig: *sig, data }).collect();
        Rec { sig: *sig, form_id, flags: 0, version_control: 0, form_version: 131, version2: 0, subs }
    }

    fn id(v: u32) -> Vec<u8> {
        v.to_le_bytes().to_vec()
    }

    fn scene_actors(world: &World, scene: u32) -> (Vec<u32>, Vec<u32>) {
        let subs = world.target_record(scene).unwrap().subs;
        let first_action = subs.iter().position(|s| s.sig == *b"ANAM").unwrap();
        let ids = |subs: &[Sub]| subs.iter().filter(|s| s.sig == *b"ALID").map(|s| u32_at(&s.data, 0)).collect();
        (ids(&subs[..first_action]), ids(&subs[first_action..]))
    }

    #[test]
    fn npc_lines_on_the_player_alias_move_to_the_alias_holding_the_speaker() {
        let own = 0x0100_0000;
        let (quest, scene, npc_topic, player_topic, gutsy, faction) = (own | 0x8C87F, own | 0x182165, own | 0x182013, own | 0x182014, own | 0x182093, own | 0x182090);
        let fo4 = Arc::new(Plugin::from_records("Fallout4.esm", &[], &[]).unwrap());
        let target = Plugin::from_records("SeventySix.esm", &["Fallout4.esm"], &[]).unwrap();
        let mut world = World::new(target, vec![fo4], None);
        world.add(rec(
            b"QUST",
            quest,
            vec![
                (b"ALST", id(0)),
                (b"ALFR", id(PLAYER_REF)),
                (b"ALED", vec![]),
                (b"ALST", id(1)),
                (b"VTCK", id(faction)),
                (b"ALED", vec![]),
                (b"ALST", id(2)),
                (b"ALED", vec![]),
            ],
        ));
        world.add(rec(b"FACT", faction, vec![]));
        world.add(rec(b"NPC_", gutsy, vec![(b"SNAM", [id(faction), vec![0; 4]].concat())]));
        let action = |topic: u32, index: u32| vec![(b"ANAM", vec![0, 0]), (b"ALID", id(0)), (b"INAM", id(index)), (b"DATA", id(topic))];
        let mut subs = vec![(b"ALID", id(0)), (b"LNAM", id(0)), (b"DNAM", id(0))];
        subs.extend(action(npc_topic, 1));
        subs.extend(action(player_topic, 2));
        let quest_children = vec![GroupKey { label: *b"QUST", kind: 0 }, GroupKey { label: quest.to_le_bytes(), kind: QUEST_CHILDREN }];
        world.add_in_group(rec(b"SCEN", scene, subs), quest_children);
        let topic_children = |topic: u32| vec![GroupKey { label: *b"DIAL", kind: 0 }, GroupKey { label: topic.to_le_bytes(), kind: TOPIC_CHILDREN }];
        world.add_in_group(rec(b"INFO", own | 0x34694C, vec![(b"ANAM", id(gutsy))]), topic_children(npc_topic));
        world.add_in_group(rec(b"INFO", own | 0x34694D, vec![(b"ANAM", id(gutsy))]), topic_children(npc_topic));
        world.add_in_group(rec(b"INFO", own | 0x34694E, vec![]), topic_children(player_topic));

        Rules.run(&mut world);

        assert_eq!(scene_actors(&world, scene), (vec![0, 1], vec![1, 0]));
        let subs = world.target_record(scene).unwrap().subs;
        assert_eq!(subs[4].sig, *b"LNAM");
        assert_eq!(u32_at(&subs[4].data, 0), SCEN_ACTOR_OPTIONAL);
    }
}
