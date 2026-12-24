//! Plays Pip-Boy voice holotapes through `Radio` scene actions, as FO4 does. FO76 authors a voice holotape's
//! scene (`NOTE.DNAM` = Voice, `NOTE.SNAM` -> SCEN) as `Dialogue` actions on alias `-2` (no actor). FO4 has
//! no speaker for those: some tapes never start, the rest fall back to a player-dialogue context that grabs
//! the mouse. Every `Fallout4.esm` voice holotape uses `Radio` actions instead (`ANAM=6 NAM0 ALID=-2 INAM
//! SNAM ENAM DATA HTID DMAX`), `DMAX` usually `SOMDialogue2D_Holotape`. The three Vault 76 introduction
//! recordings speak on currentPlayer (11), which makes FO4 animate the protagonist's lips; they become
//! actorless Radio actions too, keeping SOMDialogue2D.

use conv_core::error::ConversionError;
use rustc_hash::FxHashSet;

use conv_core::engine::{Report, RuleFactory, RuleSet};
use conv_core::plugin::{Rec, Sig, Sub};
use conv_core::world::{FormKey, World};

use super::u32_at;

pub const FACTORY: RuleFactory = RuleFactory { name: "convert_holotape_scenes_to_radio", build };

const NOTE_TYPE_VOICE: u8 = 1;
const ACTION_DIALOGUE: u16 = 0;
const ACTION_RADIO: u16 = 6;
const NO_ACTOR_ALIAS: i32 = -2;
const PLAYER_ALIAS: i32 = 11;
const SOM_DIALOGUE_2D_HOLOTAPE: u32 = 0x07_3265;
const SOM_DIALOGUE_2D: u32 = 0x0B_5183;
const CHARGEN_QUEST: u32 = 0x2AF217;
const VAULT76_ANNOUNCEMENTS: &[(u32, &str)] = &[
    (0x02988B, "76CharGenQuest_210_LoopingIntro"),
    (0x089F88, "76CharGenQuest_200_Start"),
    (0x089F93, "76CharGenQuest_300_AtriumBriefing"),
];
const RADIO_KEPT: &[&Sig] = &[b"NAM0", b"ALID", b"INAM", b"FNAM", b"SNAM", b"ENAM", b"DATA"];

fn build(run: &conv_core::engine::RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    let (source_game, target_game) = (run.source_game, run.target_game);
    Ok((target_game == "fo4").then(|| Box::new(Rules { fo76_source: source_game == "fo76" }) as Box<dyn RuleSet>))
}

struct Rules {
    fo76_source: bool,
}

impl RuleSet for Rules {
    fn run(&self, world: &mut World) -> Report {
        let mut report = Report::default();
        let own = world.target.own_index();
        let Some(fallout4) = world.target.masters.iter().position(|m| m.eq_ignore_ascii_case("Fallout4.esm")) else {
            return report;
        };
        let fallout4 = (fallout4 as u32) << 24;
        let mut scenes = Vec::new();
        let mut seen = FxHashSet::default();
        if self.fo76_source {
            for scene in vault76_announcement_scenes(world, fallout4) {
                seen.insert(scene);
                scenes.push((scene, PLAYER_ALIAS, fallout4 | SOM_DIALOGUE_2D));
            }
        }
        for note in world.target_form_ids(b"NOTE") {
            if let Some(scene) = world.target_record(note).and_then(|rec| voice_holotape_scene(&rec))
                && scene >> 24 == own
                && seen.insert(scene)
            {
                scenes.push((scene, NO_ACTOR_ALIAS, fallout4 | SOM_DIALOGUE_2D_HOLOTAPE));
            }
        }

        let mut changed = Vec::new();
        for (scene, alias, output_model) in scenes {
            let Some(mut rec) = world.target_record(scene).filter(|r| r.sig == *b"SCEN") else { continue };
            let pick = |action: &[Sub]| (action_alias(action) == Some(alias)).then(|| action_output_model(action).unwrap_or(output_model));
            if convert_scene_actions(&mut rec.subs, pick) > 0 {
                changed.push(rec);
            }
        }
        report.changed(FACTORY.name, changed.len());
        world.commit(changed);
        report
    }
}

fn vault76_announcement_scenes(world: &World, fallout4: u32) -> Vec<u32> {
    let Some(source) = world.source.as_ref().filter(|s| s.name.eq_ignore_ascii_case("SeventySix.esm")) else {
        return Vec::new();
    };
    let source = world.plugin_id(&source.name).expect("source interned");
    let target_raw = |local| {
        world
            .map_source(FormKey { plugin: source, local })
            .filter(|fk| world.is_target_plugin(*fk))
            .and_then(|fk| world.target_raw(fk))
    };
    let Some(quest_id) = target_raw(CHARGEN_QUEST) else { return Vec::new() };
    let Some(quest) = world.target_record(quest_id) else { return Vec::new() };
    if quest.sig != *b"QUST" || !has_editor_id(&quest, "76CharGenQuest") {
        return Vec::new();
    }
    let mut alias = None;
    let has_player = quest.subs.iter().any(|sub| match &sub.sig {
        b"ALST" => {
            alias = read_u32(&sub.data);
            false
        }
        b"ALCS" | b"ALLS" | b"ALED" => {
            alias = None;
            false
        }
        b"ALFR" => alias == Some(PLAYER_ALIAS as u32) && read_u32(&sub.data) == Some(fallout4 | 0x14),
        _ => false,
    });
    if !has_player {
        return Vec::new();
    }
    VAULT76_ANNOUNCEMENTS
        .iter()
        .filter_map(|&(local, editor_id)| {
            let raw = target_raw(local)?;
            let rec = world.target_record(raw)?;
            (rec.sig == *b"SCEN"
                && has_editor_id(&rec, editor_id)
                && rec.subs.iter().any(|s| s.sig == *b"PNAM" && read_u32(&s.data) == Some(quest_id)))
            .then_some(raw)
        })
        .collect()
}

fn has_editor_id(rec: &Rec, expected: &str) -> bool {
    rec.subs.iter().any(|s| {
        s.sig == *b"EDID" && s.data.strip_suffix(&[0]).unwrap_or(&s.data).eq_ignore_ascii_case(expected.as_bytes())
    })
}

fn voice_holotape_scene(rec: &Rec) -> Option<u32> {
    if rec.first(b"DNAM")?.first() != Some(&NOTE_TYPE_VOICE) {
        return None;
    }
    read_u32(rec.first(b"SNAM")?).filter(|&scene| scene != 0)
}

/// Rewrites each dialogue action `pick` gives an output model to actorless radio through that model, casting
/// the no-actor alias when a converted action had an actor.
pub(super) fn convert_scene_actions(subs: &mut Vec<Sub>, pick: impl Fn(&[Sub]) -> Option<u32>) -> usize {
    let original = std::mem::take(subs);
    let mut converted = 0;
    let mut recast = false;
    let mut index = 0;
    while index < original.len() {
        if !(original[index].sig == *b"ANAM" && original[index].data.len() == 2) {
            subs.push(original[index].clone());
            index += 1;
            continue;
        }
        let end = original[index + 1..].iter().position(|s| s.sig == *b"ANAM").map_or(original.len(), |o| index + 1 + o);
        let action = &original[index..end];
        match is_dialogue(action).then(|| pick(action)).flatten() {
            Some(output_model) => {
                recast |= action_alias(action) != Some(NO_ACTOR_ALIAS);
                subs.extend(radio_action(action, output_model));
                converted += 1;
            }
            None => subs.extend_from_slice(action),
        }
        index = end;
    }
    if recast {
        let first_action = subs.iter().position(|s| s.sig == *b"ANAM").expect("converted action");
        if !subs[..first_action].iter().any(|s| s.sig == *b"ALID" && read_u32(&s.data) == Some(NO_ACTOR_ALIAS as u32)) {
            subs.splice(
                first_action..first_action,
                [sub(*b"ALID", &NO_ACTOR_ALIAS.to_le_bytes()), sub(*b"LNAM", &[0; 4]), sub(*b"DNAM", &[0; 4])],
            );
        }
    }
    converted
}

pub(super) fn is_dialogue(action: &[Sub]) -> bool {
    action[0].data == ACTION_DIALOGUE.to_le_bytes() && action_alias(action).is_some() && action.iter().any(|s| s.sig == *b"DATA")
}

pub(super) fn action_alias(action: &[Sub]) -> Option<i32> {
    action.iter().find(|s| s.sig == *b"ALID").and_then(|s| read_u32(&s.data)).map(|id| id as i32)
}

fn action_output_model(action: &[Sub]) -> Option<u32> {
    action.iter().find(|s| s.sig == *b"ONAM").and_then(|s| read_u32(&s.data)).filter(|&id| id != 0)
}

fn radio_action(action: &[Sub], output_model: u32) -> Vec<Sub> {
    let mut radio = vec![sub(*b"ANAM", &ACTION_RADIO.to_le_bytes())];
    radio.extend(action[1..].iter().filter(|s| RADIO_KEPT.contains(&&s.sig)).map(|s| {
        if s.sig == *b"ALID" { sub(*b"ALID", &NO_ACTOR_ALIAS.to_le_bytes()) } else { s.clone() }
    }));
    radio.push(sub(*b"HTID", &[0; 4]));
    radio.push(sub(*b"DMAX", &output_model.to_le_bytes()));
    radio
}

fn sub(sig: Sig, data: &[u8]) -> Sub {
    Sub { sig, data: data.to_vec() }
}

fn read_u32(data: &[u8]) -> Option<u32> {
    (data.len() >= 4).then(|| u32_at(data, 0))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sigs(subs: &[Sub]) -> Vec<&[u8]> {
        subs.iter().map(|s| &s.sig[..]).collect()
    }

    #[test]
    fn player_alias_dialogue_becomes_actorless_radio_with_a_no_actor_alias() {
        let mut subs = vec![
            sub(*b"ALID", &PLAYER_ALIAS.to_le_bytes()),
            sub(*b"ANAM", &ACTION_DIALOGUE.to_le_bytes()),
            sub(*b"ALID", &PLAYER_ALIAS.to_le_bytes()),
            sub(*b"DATA", &1u32.to_le_bytes()),
            sub(*b"DMIN", &[0; 4]),
            sub(*b"ANAM", &[]),
        ];
        let pick = |action: &[Sub]| (action_alias(action) == Some(PLAYER_ALIAS)).then_some(SOM_DIALOGUE_2D);
        assert_eq!(convert_scene_actions(&mut subs, pick), 1);
        assert_eq!(
            sigs(&subs),
            [&b"ALID"[..], b"ALID", b"LNAM", b"DNAM", b"ANAM", b"ALID", b"DATA", b"HTID", b"DMAX", b"ANAM"]
        );
        assert_eq!(subs[5].data, NO_ACTOR_ALIAS.to_le_bytes());
        assert_eq!(subs[8].data, SOM_DIALOGUE_2D.to_le_bytes());
        assert_eq!(convert_scene_actions(&mut subs, pick), 0);
    }
}
