//! `SpeechChallenges.json`: Starfield's multi-turn speech challenges (`SPCH`) and their challenge scenes
//! (`SCEN` with the Speech Challenge flag). The scenes themselves convert; their `SP*` tail fields and the
//! challenge records do not, so they live here. `settings` are the `iSpeechChallenge*` GMSTs, the engine
//! defaults where the ESM has none.

use std::collections::BTreeMap;

use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};

use super::{by_editor_id, editor_id_of, f32_at, field, form_ids, form_key, keys, subs, u16_at, u32_at, CatalogSource, CATALOG_VERSION};

pub const FILE: &str = "SpeechChallenges.json";
/// `SCEN` `FNAM` flag: the scene is a speech-challenge option.
pub const SCENE_SPEECH_CHALLENGE: u32 = 0x100;
const NO_STAGE: u16 = 0xFFFF;
/// Scene action `ALID` of the player.
const PLAYER_ALIAS: i32 = -2;

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct SpeechChallenges {
    pub version: u32,
    pub settings: Settings,
    /// By the challenge's stand-in keyword.
    pub challenges: BTreeMap<String, Challenge>,
    /// By the converted challenge scene.
    pub scenes: BTreeMap<String, ChallengeScene>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Settings {
    pub action_points: i32,
    pub persuasion_success: i32,
    /// Easy, Medium, Hard: added to `persuasion_success` for the points a win needs.
    pub difficulty_points: [i32; 3],
    pub chance: Chance,
    pub critical_per: i32,
    /// [min, max] options drawn per turn.
    pub default: [i32; 2],
    pub special: [i32; 2],
    pub total: [i32; 2],
    pub auto_success_mult: Option<f32>,
    pub auto_success_amount: Option<f32>,
    pub success_xp: Option<f32>,
}

/// Success chance (percent) by scene risk.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Chance {
    pub easy: i32,
    pub medium: i32,
    pub hard: i32,
    pub always: i32,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Challenge {
    pub editor_id: String,
    pub source: String,
    /// `SPQU`: stages are set on it, the completion event goes to it.
    pub quest: Option<String>,
    pub stage_win: Option<u16>,
    pub stage_loss: Option<u16>,
    /// 0 Easy, 1 Medium, 2 Hard.
    pub difficulty: u16,
    /// Scenario keywords a scene's AND/OR keywords match against.
    pub keywords: Vec<String>,
    /// Explicit challenge scenes (`SPMA`); empty = scenes matched by keyword.
    pub scenes: Vec<String>,
    /// `SRAN`: play `scenes` in order.
    pub sequential: bool,
    /// `SGEN`: don't offer scenes without keywords.
    pub no_keywordless: bool,
    /// INFOs whose `SCSP` opens this challenge.
    pub opened_by: Vec<String>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct ChallengeScene {
    pub editor_id: String,
    pub quest: Option<String>,
    /// 0 Easy, 1 Medium, 2 Hard, 3 Always.
    pub risk: u16,
    /// Points on success.
    pub reward: u32,
    pub and_keywords: Vec<String>,
    pub or_keywords: Vec<String>,
    /// Offered only with one of these perks.
    pub perks: Vec<String>,
    /// `SPDF`: generic option any matching challenge may offer.
    pub default: bool,
    /// `SPRP`: may be offered again.
    pub repeatable: bool,
    pub mandatory_next: Vec<String>,
    pub excluded: Vec<String>,
    /// The player's line (first dialogue action of the player) and the NPC's reply topic.
    pub choice_topic: Option<String>,
    pub response_topic: Option<String>,
}

fn gmst_int(gmsts: &FxHashMap<String, Vec<u8>>, name: &str, default: i32) -> i32 {
    gmsts.get(name).and_then(|d| u32_at(d, 0)).map_or(default, |v| v as i32)
}

fn gmst_float(gmsts: &FxHashMap<String, Vec<u8>>, name: &str) -> Option<f32> {
    gmsts.get(name).and_then(|d| f32_at(d, 0))
}

/// The `iSpeechChallenge*` settings; the bracketed engine defaults of the GMST table where the ESM
/// sets none.
pub fn settings(src: &dyn CatalogSource) -> Settings {
    let gmsts: FxHashMap<String, Vec<u8>> =
        by_editor_id(src, b"GMST").into_iter().filter(|(eid, _)| eid.contains("SpeechChallenge")).filter_map(|(eid, raw)| Some((eid, field(&subs(src, raw), b"DATA")?.to_vec()))).collect();
    let int = |name: &str, default| gmst_int(&gmsts, name, default);
    Settings {
        action_points: int("iSpeechChallengeActionPoints", 3),
        persuasion_success: int("iSpeechChallengePersuasionSuccess", 10),
        difficulty_points: [int("iSpeechChallengeObjectEasy", 0), int("iSpeechChallengeObjectMedium", 2), int("iSpeechChallengeObjectHard", 4)],
        chance: Chance {
            easy: int("iSpeechChallengeSuccessEasyChance", 70),
            medium: int("iSpeechChallengeSuccessMediumChance", 50),
            hard: int("iSpeechChallengeSuccessHardChance", 20),
            always: int("iSpeechChallengeSuccessAlwaysChance", 100),
        },
        critical_per: int("iSpeechChallengeCriticalSuccessPer", 10),
        default: [int("iSpeechChallengeDefaultMin", 1), int("iSpeechChallengeDefaultMax", 3)],
        special: [int("iSpeechChallengeSpecialMin", 2), int("iSpeechChallengeSpecialMax", 4)],
        total: [int("iSpeechChallengeTotalMin", 3), int("iSpeechChallengeTotalMax", 5)],
        auto_success_mult: gmst_float(&gmsts, "fSpeechChallengeAutoSuccessMult"),
        auto_success_amount: gmst_float(&gmsts, "fSpeechChallengeAutoSuccessAmount"),
        success_xp: gmst_float(&gmsts, "fSpeechChallengeSuccessXP"),
    }
}

fn stage(data: Option<&[u8]>) -> Option<u16> {
    u16_at(data?, 0).filter(|&s| s != NO_STAGE)
}

/// A challenge scene's tail fields and action topics; `None` when the scene is not a challenge option.
fn challenge_scene(src: &dyn CatalogSource, raw: u32) -> Option<ChallengeScene> {
    let subs = subs(src, raw);
    let flags = subs.iter().find(|(s, d)| s == b"FNAM" && d.len() == 4).and_then(|(_, d)| u32_at(d, 0))?;
    if flags & SCENE_SPEECH_CHALLENGE == 0 {
        return None;
    }
    let list = |sig: &[u8; 4]| keys(src, field(&subs, sig).map(form_ids).unwrap_or_default());
    let (mut choice_topic, mut response_topic) = (None, None);
    let (mut in_action, mut alias, mut topic) = (false, None, None);
    for (sig, data) in &subs {
        match sig {
            b"ANAM" if !data.is_empty() => (in_action, alias, topic) = (true, None, None),
            b"ANAM" => {
                if in_action && let Some(t) = topic.take() {
                    let slot = if alias == Some(PLAYER_ALIAS) { &mut choice_topic } else { &mut response_topic };
                    slot.get_or_insert(t);
                }
                in_action = false;
            }
            b"ALID" if in_action => alias = u32_at(data, 0).map(|v| v as i32),
            b"DATA" if in_action => topic = form_key(src, Some(data)),
            _ => {}
        }
    }
    Some(ChallengeScene {
        editor_id: editor_id_of(&subs),
        quest: form_key(src, field(&subs, b"PNAM")),
        risk: field(&subs, b"SPRK").and_then(|d| u16_at(d, 0)).unwrap_or(0),
        reward: field(&subs, b"SPRW").and_then(|d| u32_at(d, 0)).unwrap_or(0),
        and_keywords: list(b"SPKW"),
        or_keywords: list(b"SPKY"),
        perks: list(b"SPPK"),
        default: field(&subs, b"SPDF").is_some(),
        repeatable: field(&subs, b"SPRP").is_some(),
        mandatory_next: list(b"SPMA"),
        excluded: list(b"SPEX"),
        choice_topic,
        response_topic,
    })
}

pub fn build(src: &dyn CatalogSource) -> SpeechChallenges {
    let mut opened_by: FxHashMap<u32, Vec<String>> = FxHashMap::default();
    for info in src.ids(b"INFO") {
        let mut challenge = None;
        src.each_sub(info, &mut |sig, data| {
            if sig == b"SCSP" {
                challenge = u32_at(data, 0);
            }
        });
        if let (Some(raw), Some(key)) = (challenge, src.key(info)) {
            opened_by.entry(raw).or_default().push(key);
        }
    }
    let mut challenges = BTreeMap::new();
    for raw in src.ids(b"SPCH") {
        let Some(key) = src.key(raw) else { continue };
        let subs = subs(src, raw);
        let list = |sig: &[u8; 4]| keys(src, field(&subs, sig).map(form_ids).unwrap_or_default());
        challenges.insert(
            key,
            Challenge {
                editor_id: editor_id_of(&subs),
                source: src.source_key(raw),
                quest: form_key(src, field(&subs, b"SPQU")),
                stage_win: stage(field(&subs, b"SPWI")),
                stage_loss: stage(field(&subs, b"SPLO")),
                difficulty: field(&subs, b"DIFF").and_then(|d| u16_at(d, 0)).unwrap_or(0),
                keywords: list(b"KWDA"),
                scenes: list(b"SPMA"),
                sequential: field(&subs, b"SRAN").is_some(),
                no_keywordless: field(&subs, b"SGEN").is_some(),
                opened_by: opened_by.remove(&raw).unwrap_or_default(),
            },
        );
    }
    let scenes = src.ids(b"SCEN").into_iter().filter_map(|raw| Some((src.key(raw)?, challenge_scene(src, raw)?))).collect();
    SpeechChallenges { version: CATALOG_VERSION, settings: settings(src), challenges, scenes }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalogs::tests::{id, round_trip, z, Mem, Real};

    #[test]
    fn challenge_and_scene_fields() {
        let mut m = Mem::default();
        m.add(0x125F, b"SPCH", &[(b"EDID", z("FFNeonZ08_FrankieSpeechChallenge")), (b"SPWI", vec![15, 0]), (b"SPLO", vec![0xFF, 0xFF]), (b"SPQU", id(0x63F4C)), (b"KWDA", [id(0x13B29), id(0x14EA1)].concat()), (b"SPMA", id(0x27BB90)), (b"DIFF", vec![1, 0]), (b"SGEN", vec![])]);
        m.add(0x1203, b"INFO", &[(b"SCSP", id(0x125F))]);
        let action = |alias: i32, topic: u32| vec![(b"ANAM", vec![0, 0]), (b"ALID", alias.to_le_bytes().to_vec()), (b"DATA", id(topic)), (b"ANAM", vec![])];
        let mut scene: Vec<(&[u8; 4], Vec<u8>)> = vec![(b"EDID", z("SC_ALL_SPC_BribeLowImportance_E")), (b"FNAM", 0x104u32.to_le_bytes().to_vec()), (b"ALID", (-2i32).to_le_bytes().to_vec())];
        scene.extend(action(-2, 0x27BB98));
        scene.extend(action(0, 0x27BB99));
        scene.extend([(b"PNAM", id(0x128D0)), (b"SCSP", vec![]), (b"SPRK", vec![0, 0]), (b"SPRW", id(5)), (b"SPPQ", vec![]), (b"SPKW", [id(0x14EA1), id(0x13B2B)].concat()), (b"SPPK", id(0x2C555F))]);
        m.add(0x27BB90, b"SCEN", &scene);
        m.add(0x27BB91, b"SCEN", &[(b"FNAM", id(0x4))]);
        m.add(0x900, b"GMST", &[(b"EDID", z("iSpeechChallengePersuasionSuccess")), (b"DATA", id(4))]);
        m.unmapped.push(0x14EA1);
        let c = build(&m);
        let ch = &c.challenges["Starfield.esm|00125F"];
        assert_eq!((ch.stage_win, ch.stage_loss, ch.difficulty, ch.no_keywordless, ch.sequential), (Some(15), None, 1, true, false));
        assert_eq!(ch.keywords, ["Starfield.esm|013B29"], "unconverted keywords are left out");
        assert_eq!((ch.quest.as_deref(), ch.opened_by.as_slice()), (Some("Starfield.esm|063F4C"), &["Starfield.esm|001203".to_string()][..]));
        assert_eq!(c.scenes.len(), 1, "only Speech Challenge scenes");
        let s = &c.scenes["Starfield.esm|27BB90"];
        assert_eq!((s.risk, s.reward, s.default, s.repeatable), (0, 5, false, false));
        assert_eq!((s.choice_topic.as_deref(), s.response_topic.as_deref()), (Some("Starfield.esm|27BB98"), Some("Starfield.esm|27BB99")));
        assert_eq!((s.and_keywords.as_slice(), s.perks.len(), s.quest.as_deref()), (&["Starfield.esm|013B2B".to_string()][..], 1, Some("Starfield.esm|0128D0")));
        assert_eq!((c.settings.persuasion_success, c.settings.action_points), (4, 3), "ESM value, then the engine default");
        round_trip(&c);
    }

    #[test]
    #[ignore = "reads the installed Starfield.esm (STARFIELD_ESM)"]
    fn real_speech_challenges() {
        let c = build(&Real::open());
        let json = round_trip(&c);
        assert_eq!(c.challenges.len(), 160);
        assert_eq!(c.scenes.len(), 993);
        let frankie = &c.challenges["Starfield.esm|00125F"];
        assert_eq!((frankie.editor_id.as_str(), frankie.stage_win, frankie.stage_loss, frankie.difficulty), ("FFNeonZ08_FrankieSpeechChallenge", Some(15), Some(14), 0));
        assert_eq!(frankie.scenes, ["Starfield.esm|27BB90", "Starfield.esm|013B2A"]);
        assert!(frankie.opened_by.contains(&"Starfield.esm|001203".to_string()));
        let bribe = &c.scenes["Starfield.esm|27BB90"];
        assert_eq!((bribe.risk, bribe.reward, bribe.perks.as_slice()), (0, 5, &["Starfield.esm|2C555F".to_string()][..]));
        assert_eq!(bribe.choice_topic.as_deref(), Some("Starfield.esm|27BB98"));
        assert_eq!(c.scenes.values().filter(|s| !s.perks.is_empty()).count(), 157);
        assert_eq!(c.scenes.values().filter(|s| s.default).count(), 387);
        println!("settings {}", json["settings"]);
        println!("{}", serde_json::to_string(&json["challenges"]["Starfield.esm|00125F"]).unwrap());
        println!("{}", serde_json::to_string(&json["scenes"]["Starfield.esm|27BB90"]).unwrap());
    }
}
