use std::collections::{HashMap, HashSet};
use std::path::Path;

use regex::Regex;
use serde_json::Value;

#[derive(Clone, Debug, PartialEq)]
pub struct AnimationEvent {
    pub time: f64,
    pub text: String,
}

#[derive(Debug, thiserror::Error)]
pub enum EventMapError {
    #[error("No event mapping found: {0}")]
    MissingPair(String),
    #[error("event map {file}: {message}")]
    Invalid { file: String, message: String },
}

pub struct EventMapper {
    drop: HashSet<String>,
    events: HashMap<String, String>,
    /// `None` target drops the event.
    patterns: Vec<(Regex, Option<String>)>,
}

fn game_alias(game: &str) -> String {
    let lower = game.to_lowercase();
    match lower.as_str() {
        "fo3" | "fallout3" | "fnv" | "falloutnv" => "fo3",
        "fo4" | "fallout4" => "fo4",
        "fo76" | "fallout76" => "fo76",
        _ => return lower,
    }
    .to_string()
}

pub fn event_map_file_name(source_game: &str, target_game: &str) -> String {
    format!("events_{}_to_{}.yaml", game_alias(source_game), game_alias(target_game))
}

fn strings(value: Option<&Value>) -> impl Iterator<Item = String> + '_ {
    value.and_then(Value::as_array).into_iter().flatten().filter_map(|v| v.as_str().map(str::to_string))
}

impl EventMapper {
    pub fn load(maps_dir: &Path, source_game: &str, target_game: &str) -> Result<Self, EventMapError> {
        let name = event_map_file_name(source_game, target_game);
        let text = source_vfs::read_to_string(maps_dir.join(&name)).map_err(|_| EventMapError::MissingPair(name.clone()))?;
        Self::from_yaml(&text, &name)
    }

    pub fn from_yaml(yaml_text: &str, file_name: &str) -> Result<Self, EventMapError> {
        let invalid = |message: String| EventMapError::Invalid { file: file_name.to_string(), message };
        let data: Value = serde_saphyr::from_str(yaml_text).map_err(|e| invalid(e.to_string()))?;
        let events = data
            .get("events")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
            .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string())))
            .collect();
        let mut patterns = Vec::new();
        for entry in data.get("patterns").and_then(Value::as_array).into_iter().flatten() {
            let pattern = entry.get("match").and_then(Value::as_str).ok_or_else(|| invalid("pattern without match".into()))?;
            let regex = Regex::new(pattern).map_err(|e| invalid(e.to_string()))?;
            patterns.push((regex, entry.get("target").and_then(Value::as_str).map(str::to_string)));
        }
        Ok(Self { drop: strings(data.get("drop")).collect(), events, patterns })
    }

    /// `(mapped, warning)`: `mapped` is `None` for an intentional drop; `warning` is set when the event
    /// is unmapped and passed through verbatim.
    pub fn map_event(&self, event: &AnimationEvent) -> (Option<AnimationEvent>, Option<String>) {
        let text = event.text.as_str();
        if self.drop.contains(text) {
            return (None, None);
        }
        if let Some(mapped) = self.events.get(text) {
            return (Some(AnimationEvent { time: event.time, text: mapped.clone() }), None);
        }
        for (pattern, target) in &self.patterns {
            // Python `re.match`: anchored at the start only.
            let Some(captures) = pattern.captures(text).filter(|c| c.get(0).is_some_and(|m| m.start() == 0)) else {
                continue;
            };
            let Some(target) = target else { return (None, None) };
            let mut mapped = target.clone();
            for index in 1..captures.len() {
                let group = captures.get(index).map_or("", |m| m.as_str());
                mapped = mapped.replace(&format!("{{{index}}}"), group);
            }
            return (Some(AnimationEvent { time: event.time, text: mapped }), None);
        }
        (Some(event.clone()), Some(format!("Unmapped animation event '{text}' passed through as-is")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Resolved from the conversion crate's embedded copies.
    fn maps_dir() -> std::path::PathBuf {
        crate::regen::RegenResources::active().unwrap().translation_maps()
    }

    fn mapped(source: &str, target: &str, text: &str) -> (Option<String>, Option<String>) {
        let mapper = EventMapper::load(&maps_dir(), source, target).unwrap();
        let (event, warning) = mapper.map_event(&AnimationEvent { time: 0.9333334, text: text.into() });
        (event.map(|e| e.text), warning)
    }

    #[test]
    fn mapped_and_dropped_events() {
        let cases: &[(&str, &str, &str, Option<&str>)] = &[
            ("fo3", "fo4", "hit", Some("HitFrame")),
            ("fo3", "fo4", "Equip", Some("weaponDraw")),
            ("fo3", "fo4", "Unequip", Some("weaponSheathe")),
            ("fo3", "fo4", "Sound: WPNLaserFire", Some("SoundPlay.WPNLaserFire")),
            ("fo3", "fo4", "Attack: Power", Some("weaponSwing")),
            ("fo3", "fo4", "start", None),
            ("fo3", "fo4", "end", None),
            ("fo3", "fo4", "prn: Weapon", None),
            ("fnv", "fo4", "hit", Some("HitFrame")),
            ("fo4", "fo3", "HitFrame", Some("hit")),
            ("fo4", "fo3", "preHitFrame", Some("hit")),
            ("fo4", "fo3", "weaponDraw", Some("Equip")),
            ("fo4", "fo3", "weaponSheathe", Some("Unequip")),
            ("fo4", "fo3", "weaponFire", Some("Sound: WeaponFire")),
            ("fo4", "fo3", "weaponSwing", Some("Attack: Swing")),
            ("fo4", "fo3", "SoundPlay.WPNReload", Some("Sound: WPNReload")),
            ("fo4", "fo3", "FootLeft", None),
            ("fo4", "fo3", "FootBack", None),
            ("fo76", "fo4", "PathTweenerStart", None),
            ("fallout76", "fo4", "PathTweenerEnd", None),
            ("fo76", "fo4", "CharFXOnWild", None),
            ("fo76", "fo4", "RightSlam", None),
            ("fo76", "fo4", "FireBehemothSalvo", None),
            ("fo76", "fo4", "weaponFire.1", Some("weaponFire")),
            ("fo76", "fo4", "WeaponFire.2", Some("weaponFire")),
            ("fo76", "fo4", "weaponFire.12", Some("weaponFire")),
        ];
        for (source, target, text, expected) in cases {
            let (result, warning) = mapped(source, target, text);
            assert_eq!(result.as_deref(), *expected, "{source}->{target} {text}");
            assert_eq!(warning, None, "{source}->{target} {text}");
        }
    }

    #[test]
    fn unmapped_events_pass_through_with_a_warning() {
        for (source, target, text) in [
            ("fo3", "fo4", "CustomModEvent"),
            ("fo4", "fo3", "SyncLeft"),
            ("fo4", "fo3", "start"),
            ("fo76", "fo4", "SomeModderCustomEvent"),
        ] {
            let (result, warning) = mapped(source, target, text);
            assert_eq!(result.as_deref(), Some(text));
            assert_eq!(warning.unwrap(), format!("Unmapped animation event '{text}' passed through as-is"));
        }
    }

    #[test]
    fn fo76_common_events_pass_through_unchanged() {
        let mapper = EventMapper::load(&maps_dir(), "fo76", "fo4").unwrap();
        for text in [
            "HitFrame",
            "preHitFrame",
            "weaponSwing",
            "weaponFire",
            "WeaponSweepAttackStart",
            "WeaponSweepAttackStop",
            "startAllowRotation",
            "startAnimationDriven",
            "SoundPlay.NPCSnallygasterAttackD",
            "SoundPlay.NPCMegaSlothAttackAoE1",
            "CameraShake.0.9,0.35,0.1",
            "FootLeft",
            "FootRight",
            "FootFrontLeft",
            "FootBackRight",
        ] {
            let (event, _) = mapper.map_event(&AnimationEvent { time: 0.5, text: text.into() });
            assert_eq!(event.map(|e| e.text).as_deref(), Some(text), "{text}");
        }
    }

    #[test]
    fn pattern_match_is_anchored_at_the_start_only() {
        let mapper = EventMapper::from_yaml("patterns:\n  - match: 'foo(\\d+)'\n    target: 'bar{1}'\n", "t.yaml").unwrap();
        let map = |text: &str| mapper.map_event(&AnimationEvent { time: 0.0, text: text.into() }).0.map(|e| e.text);
        assert_eq!(map("foo12tail").as_deref(), Some("bar12"));
        assert_eq!(map("xfoo12").as_deref(), Some("xfoo12"));
    }
}
