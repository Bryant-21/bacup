//! Plays FO76 broadcast scenes (intercoms, PA systems, event radio) wherever the player is. FO76 gives such a
//! scene a scene-level `ONAM` output model that does not attenuate with distance (Storm_MQ08's Hilda
//! intercoms use SOMDialogue_FX_RADIOPIPBOY; the actor is a room marker that speaks with `ALSO` = Hilda). FO4
//! has no scene output model, and its `Dialogue` action voices a speaker only while she has a high process
//! (`AIProcess::ProcessGreet` runs any other speaker's line scripts in silence), so Hilda, far off in her
//! office, ends the scene unheard. An actorless `Radio` action (`ALID` -2, which `TESQuest::GetAliasedRef`
//! resolves to the player) plays its topic through `VoiceSoundFunction` on the player with the action's
//! `DMAX` output model, as voice holotapes do, so every dialogue action of such a scene becomes one.

use conv_core::error::ConversionError;
use rustc_hash::{FxHashMap, FxHashSet};

use conv_core::engine::{Report, RuleFactory, RuleSet};
use conv_core::plugin::{Rec, Sub};
use conv_core::world::{FormKey, World};

use super::common::editor_id;
use super::holotape_scenes_radio::{action_alias, convert_scene_actions, is_dialogue};
use super::rewards::records_with_source;
use super::{OBJECT_ID, u32_at};

pub const FACTORY: RuleFactory = RuleFactory { name: "play_broadcast_scenes_on_radio", build };

const TOPIC_CHILDREN: i32 = 7;
const ATTENUATES_WITH_DISTANCE: u8 = 0x01;
const SOM_DIALOGUE_2D: u32 = 0x0B_5183;
const SOM_DIALOGUE_FX_PA_03000: u32 = 0x11_8CC3;

fn build(run: &conv_core::engine::RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    Ok(run.is_pair("fo76", "fo4").then(|| Box::new(Rules) as Box<dyn RuleSet>))
}

struct Rules;

impl RuleSet for Rules {
    fn run(&self, world: &mut World) -> Report {
        let mut report = Report::default();
        let Some(fallout4) = world.target.masters.iter().position(|m| m.eq_ignore_ascii_case("Fallout4.esm")) else {
            return report;
        };
        let fallout4 = (fallout4 as u32) << 24;
        let mut scenes = Vec::new();
        let mut dispatch = None;
        for (scene, source) in records_with_source(world, b"SCEN") {
            let Some(src) = world.source_record(source) else { continue };
            if let Some(output_model) = broadcast_output_model(world, &src, fallout4) {
                let Some(rec) = world.target_record(scene) else { continue };
                scenes.push((rec, output_model));
            } else if source.local == 0x3A_AB6D && !src.has(b"ONAM") && editor_id(&src) == Some(b"MTR06_Brigade_0090_MadiganRescue") {
                dispatch = world.target_record(scene).filter(|rec| is_player_dispatch(world, rec, fallout4));
            }
        }
        let topics: FxHashSet<u32> = scenes.iter().map(|(rec, _)| rec).chain(&dispatch).flat_map(|rec| dialogue_topics(&rec.subs)).collect();
        let voiced = voiced_by_speakers(world, &topics);
        let pa = fallout4 | SOM_DIALOGUE_FX_PA_03000;
        if let Some(rec) = dispatch.filter(|rec| dialogue_topics(&rec.subs).all(|t| voiced.get(&t) == Some(&Some(pa)))) {
            scenes.push((rec, pa));
        }

        let mut changed = Vec::new();
        for (mut rec, output_model) in scenes {
            for topic in dialogue_topics(&rec.subs).filter(|topic| !voiced.contains_key(topic)) {
                report.diagnostic(FACTORY.name, format!("scene {:08X}: topic {topic:08X} has a line without a Speaker, left as dialogue", rec.form_id));
            }
            let pick = |action: &[Sub]| topic(action).is_some_and(|t| voiced.contains_key(&t)).then_some(output_model);
            if convert_scene_actions(&mut rec.subs, pick) > 0 {
                changed.push(rec);
            }
        }
        report.changed(FACTORY.name, changed.len());
        world.commit(changed);
        report
    }
}

/// Madigan's dispatch has only INFO-level PA overrides.
fn is_player_dispatch(world: &World, scene: &Rec, fallout4: u32) -> bool {
    let mut count = 0;
    for action in actions(&scene.subs) {
        if !is_dialogue(action) || action_alias(action) != Some(0) || topic(action).is_none() {
            return false;
        }
        count += 1;
    }
    let Some(owner) = scene.first(b"PNAM").filter(|d| d.len() == 4) else { return false };
    let Some(quest) = world.target_record(u32_at(owner, 0)).filter(|q| q.sig == *b"QUST") else { return false };
    count == 3 && quest.subs.split(|s| s.sig == *b"ALED").any(|alias| {
        alias.iter().any(|s| s.sig == *b"ALST" && s.data == 0u32.to_le_bytes())
            && alias.iter().any(|s| s.sig == *b"ALFR" && s.data == (fallout4 | 0x14).to_le_bytes())
    })
}

/// The target output model a broadcast scene plays through: `None` unless the source scene's own `ONAM`
/// (outside every action) names an output model that does not attenuate with distance.
fn broadcast_output_model(world: &World, scene: &Rec, fallout4: u32) -> Option<u32> {
    let mut in_action = false;
    let mut onam = None;
    for s in &scene.subs {
        match &s.sig {
            b"ANAM" => in_action = !s.data.is_empty(),
            b"ONAM" if !in_action && s.data.len() >= 4 => onam = Some(u32_at(&s.data, 0)),
            _ => {}
        }
    }
    let source = world.source_key(onam.filter(|raw| raw & OBJECT_ID != 0)?);
    let model = world.source_record(source).filter(|r| r.sig == *b"SOPM")?;
    if model.first(b"NAM1")?.first()? & ATTENUATES_WITH_DISTANCE != 0 {
        return None;
    }
    let vanilla = FormKey { plugin: world.plugin_id("Fallout4.esm")?, local: source.local };
    let same_name = |r: &Rec| r.sig == *b"SOPM" && editor_id(r).zip(editor_id(&model)).is_some_and(|(a, b)| a.eq_ignore_ascii_case(b));
    let output_model = world
        .map_source(source)
        .filter(|&fk| world.record(fk).is_some_and(|r| r.sig == *b"SOPM"))
        .and_then(|fk| world.target_raw(fk))
        .or_else(|| world.record(vanilla).filter(same_name).map(|_| fallout4 | source.local))
        .unwrap_or(fallout4 | SOM_DIALOGUE_2D);
    Some(output_model)
}

fn actions(subs: &[Sub]) -> impl Iterator<Item = &[Sub]> {
    let starts: Vec<usize> = subs.iter().enumerate().filter(|(_, s)| s.sig == *b"ANAM" && s.data.len() == 2).map(|(i, _)| i).collect();
    starts.into_iter().map(move |start| {
        let end = subs[start + 1..].iter().position(|s| s.sig == *b"ANAM").map_or(subs.len(), |o| start + 1 + o);
        &subs[start..end]
    })
}

fn topic(action: &[Sub]) -> Option<u32> {
    action.iter().find(|s| s.sig == *b"DATA" && s.data.len() >= 4).map(|s| u32_at(&s.data, 0)).filter(|t| t & OBJECT_ID != 0)
}

fn dialogue_topics(subs: &[Sub]) -> impl Iterator<Item = u32> + '_ {
    actions(subs).filter(|action| is_dialogue(action)).filter_map(topic)
}

fn voiced_by_speakers(world: &World, topics: &FxHashSet<u32>) -> FxHashMap<u32, Option<u32>> {
    let mut voiced = FxHashMap::default();
    for info in world.target_form_ids(b"INFO") {
        let Some(topic) = world.group_path(info).last().filter(|g| g.kind == TOPIC_CHILDREN).map(|g| u32::from_le_bytes(g.label)) else { continue };
        if topics.contains(&topic) {
            let rec = world.target_record(info);
            let field = |sig| rec.as_ref()?.first(sig).filter(|d| d.len() >= 4).map(|d| u32_at(d, 0));
            let output = field(b"ONAM");
            let (named, common) = voiced.entry(topic).or_insert((true, output));
            *named &= field(b"ANAM").is_some_and(|s| s & OBJECT_ID != 0);
            if *common != output {
                *common = None;
            }
        }
    }
    voiced.into_iter().filter_map(|(topic, (all_named, output))| all_named.then_some((topic, output))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_core::plugin::Plugin;
    use regen_taps::read::GroupKey;
    use std::sync::Arc;

    const OWN: u32 = 0x0100_0000;
    const NO_ACTOR: [u8; 4] = (-2i32).to_le_bytes();

    fn rec(sig: &[u8; 4], form_id: u32, subs: Vec<(&[u8; 4], Vec<u8>)>) -> Rec {
        Rec { sig: *sig, form_id, flags: 0, version_control: 0, form_version: 131, version2: 0, subs: subs.into_iter().map(|(sig, data)| Sub { sig: *sig, data }).collect() }
    }

    fn id(v: u32) -> Vec<u8> {
        v.to_le_bytes().to_vec()
    }

    fn zstring(text: &str) -> Vec<u8> {
        [text.as_bytes(), &[0]].concat()
    }

    fn output_model(form_id: u32, editor_id: &str, flags: u8) -> Rec {
        rec(b"SOPM", form_id, vec![(b"EDID", zstring(editor_id)), (b"NAM1", vec![flags, 0, 0, 0]), (b"MNAM", id(0))])
    }

    fn source_scene(form_id: u32, onam: u32) -> Rec {
        rec(
            b"SCEN",
            form_id,
            vec![
                (b"ALID", id(14)),
                (b"LNAM", id(0)),
                (b"ANAM", vec![0, 0]),
                (b"ALID", id(14)),
                (b"ALSO", id(5)),
                (b"INAM", id(3)),
                (b"DATA", id(0x77_0489)),
                (b"ANAM", vec![]),
                (b"PNAM", id(0x6F_BF34)),
                (b"INAM", id(3)),
                (b"XNAM", id(2)),
                (b"ONAM", id(onam)),
            ],
        )
    }

    fn target_scene(form_id: u32, topic: u32) -> Rec {
        rec(
            b"SCEN",
            form_id,
            vec![
                (b"ALID", id(14)),
                (b"LNAM", id(0)),
                (b"ALID", id(5)),
                (b"LNAM", id(2)),
                (b"ANAM", vec![0, 0]),
                (b"NAM0", zstring("")),
                (b"ALID", id(5)),
                (b"INAM", id(3)),
                (b"SNAM", id(0)),
                (b"ENAM", id(0)),
                (b"DATA", id(topic)),
                (b"DMAX", 10.0f32.to_le_bytes().to_vec()),
                (b"DMIN", 1.0f32.to_le_bytes().to_vec()),
                (b"HTID", id(5)),
                (b"ANAM", vec![]),
                (b"PNAM", id(OWN | 0x6F_BF34)),
                (b"INAM", id(3)),
                (b"XNAM", id(2)),
            ],
        )
    }

    fn sigs(rec: &Rec) -> Vec<&[u8]> {
        rec.subs.iter().map(|s| &s.sig[..]).collect()
    }

    fn world(source_records: Vec<Rec>, scenes: &[(u32, u32)], lines: &[(u32, Option<u32>)]) -> World<'static> {
        let fallout4 = Plugin::from_records("Fallout4.esm", &[], &[output_model(0x16_43C5, "SOMDialogue_FX_RADIOPIPBOY", 0)]).unwrap();
        let mut source_records = source_records;
        source_records.extend(scenes.iter().map(|&(scene, onam)| source_scene(scene, onam)));
        let source = Plugin::from_records("SeventySix.esm", &[], &source_records).unwrap();
        let target = Plugin::from_records("SeventySix.esm", &["Fallout4.esm"], &[]).unwrap();
        let mut world = World::new(target, vec![Arc::new(fallout4)], Some(Arc::new(source)));
        for (n, &(scene, _)) in scenes.iter().enumerate() {
            world.add(target_scene(OWN | scene, OWN | (0x77_0489 + n as u32)));
            let (from, to) = (world.source_key(scene), world.target_key(OWN | scene));
            world.add_mapping(from, to);
        }
        for (n, &(topic, speaker)) in lines.iter().enumerate() {
            let subs = speaker.map(|s| vec![(b"ANAM", id(OWN | s))]).unwrap_or_default();
            let group = vec![GroupKey { label: *b"DIAL", kind: 0 }, GroupKey { label: (OWN | topic).to_le_bytes(), kind: TOPIC_CHILDREN }];
            world.add_in_group(rec(b"INFO", OWN | (0x6F_BF80 + n as u32), subs), group);
        }
        world
    }

    #[test]
    fn hilda_intercom_dialogue_becomes_player_radio_through_the_vanilla_output_model() {
        let source_model = output_model(0x16_43C5, "SOMDialogue_FX_RADIOPIPBOY", 0);
        let mut world = world(vec![source_model], &[(0x6F_BFA0, 0x16_43C5)], &[(0x77_0489, Some(0x6F_BF9A))]);

        let report = Rules.run(&mut world);

        let scene = world.target_record(OWN | 0x6F_BFA0).unwrap();
        assert_eq!(
            sigs(&scene),
            [&b"ALID"[..], b"LNAM", b"ALID", b"LNAM", b"ALID", b"LNAM", b"DNAM", b"ANAM", b"NAM0", b"ALID", b"INAM", b"SNAM", b"ENAM", b"DATA", b"HTID", b"DMAX", b"ANAM", b"PNAM", b"INAM", b"XNAM"]
        );
        assert_eq!(scene.subs[4].data, NO_ACTOR, "the no-actor alias joins the cast");
        assert_eq!(scene.subs[7].data, [6u8, 0], "a Radio action");
        assert_eq!(scene.subs[9].data, NO_ACTOR, "spoken by alias -2, the player");
        assert_eq!(scene.subs[13].data, id(OWN | 0x77_0489), "the topic stays");
        assert_eq!(scene.subs[15].data, id(0x16_43C5), "Fallout4.esm's SOMDialogue_FX_RADIOPIPBOY");
        assert_eq!(report.total_changed(), 1);
    }

    #[test]
    fn only_unattenuated_scenes_whose_lines_all_name_a_speaker_convert() {
        let (fo76_only, attenuating, holotape) = (0x76_B016, 0x10_0EEE, 0x07_3265);
        let models = vec![
            output_model(fo76_only, "Storm_MQ13_WeatherLab_SOMDialogue_FX_INTERCOM", 0),
            output_model(attenuating, "SOMDialogue_FX_INTERCOM", ATTENUATES_WITH_DISTANCE),
            output_model(holotape, "SOMDialogue2D_Holotape", 0),
        ];
        let scenes = [(0x76_162C, fo76_only), (0x6F_BFA1, attenuating), (0x6F_BFA3, holotape)];
        let lines = [(0x77_0489, Some(0x71_9E6F)), (0x77_048A, Some(0x6F_BF9A)), (0x77_048B, Some(0x6F_BF9A)), (0x77_048B, None)];
        let mut world = world(models, &scenes, &lines);
        let before: Vec<Rec> = scenes.iter().map(|&(scene, _)| world.target_record(OWN | scene).unwrap()).collect();

        let report = Rules.run(&mut world);

        let intercom = world.target_record(OWN | 0x76_162C).unwrap();
        let dmax = intercom.subs.iter().find(|s| s.sig == *b"DMAX").unwrap();
        assert_eq!(dmax.data, id(SOM_DIALOGUE_2D), "a model Fallout4.esm lacks plays through SOMDialogue2D");
        assert_eq!(world.target_record(OWN | 0x6F_BFA1).unwrap().subs, before[1].subs, "an attenuating model is a local speaker");
        assert_eq!(world.target_record(OWN | 0x6F_BFA3).unwrap().subs, before[2].subs, "a line without a Speaker would take the player's voice");
        assert_eq!(report.total_changed(), 1);
    }
}
