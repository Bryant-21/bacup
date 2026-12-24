use conv_core::error::ConversionError;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeferredCreatureQuest {
    pub source_form_key: String,
    pub source_editor_id: String,
    pub capability: String,
    pub source_text: String,
    pub events: Vec<DeferredQuestEvent>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeferredQuestEvent {
    pub name: String,
    pub source_text: String,
}

/// Creature quest scripts the partition below was audited against: source key, editor id, `source_hash` of the audited
/// source and the capability it carries. The sources are the game's own, so only their hashes are kept.
const AUDITED: [(&str, &str, &str, &str); 2] = [
    (
        "0fe6cf:falloutnv.esm",
        "v22kochscript",
        "890fde86cda61d39be279f513b3495302b24c7fe63ee5f55b709ca3d9b8eded6",
        "FNV player Repair >= 60, Koch repair dialogue and quest state",
    ),
    (
        "0e9483:falloutnv.esm",
        "bmrhondascript",
        "12a1034e24d1e84862fd34575873a9ec854443ad4258aa123f31cf06dd2d062a",
        "FNV player Science >= 60, Rhonda repair dialogue and Tabitha quest state",
    ),
];

pub(crate) fn source_hash(source: &str) -> String {
    blake3::hash(source.replace('\r', "").as_bytes())
        .to_hex()
        .to_string()
}

pub fn partition(
    source: &str,
    source_key: &str,
    editor_id: &str,
    creature_attached: bool,
) -> Result<(String, Option<DeferredCreatureQuest>), ConversionError> {
    let (key, id) = (source_key.to_ascii_lowercase(), editor_id.to_ascii_lowercase());
    let audited = AUDITED
        .iter()
        .find(|(audited_key, audited_id, ..)| *audited_key == key && *audited_id == id)
        .map(|(_, _, hash, capability)| (*hash, *capability));
    partition_audited(source, source_key, editor_id, creature_attached, audited)
}

/// `audited` is the `(source hash, capability)` this script was audited with, if any.
pub(crate) fn partition_audited(
    source: &str,
    source_key: &str,
    editor_id: &str,
    creature_attached: bool,
    audited: Option<(&str, &str)>,
) -> Result<(String, Option<DeferredCreatureQuest>), ConversionError> {
    let Some((expected_hash, capability)) = audited.filter(|_| creature_attached) else {
        return Ok((source.to_string(), None));
    };
    if source_hash(source) != expected_hash {
        return Err(ConversionError::InvalidData(format!(
            "SCPT '{editor_id}' differs from the audited creature quest event partition"
        )));
    }
    let mut retained = String::new();
    let mut events = Vec::new();
    let mut current: Option<DeferredQuestEvent> = None;
    for line in source.split_inclusive('\n') {
        let statement = line.split(';').next().unwrap_or_default().trim();
        let mut words = statement.split_whitespace();
        if words
            .next()
            .is_some_and(|word| word.eq_ignore_ascii_case("begin"))
        {
            let name = words.next().unwrap_or_default();
            if name.eq_ignore_ascii_case("OnActivate") || name.eq_ignore_ascii_case("GameMode") {
                current = Some(DeferredQuestEvent {
                    name: name.into(),
                    source_text: String::new(),
                });
            }
        }
        if let Some(event) = current.as_mut() {
            event.source_text.push_str(line);
            if statement.eq_ignore_ascii_case("end") {
                events.push(current.take().unwrap());
            }
        } else {
            retained.push_str(line);
        }
    }
    if current.is_some() || events.len() != 2 {
        return Err(ConversionError::InvalidData(format!(
            "SCPT '{editor_id}' has an incomplete audited quest event partition"
        )));
    }
    Ok((
        retained,
        Some(DeferredCreatureQuest {
            source_form_key: source_key.into(),
            source_editor_id: editor_id.into(),
            capability: capability.into(),
            source_text: source.into(),
            events,
        }),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quest_partition_preserves_storage_lifecycle_and_original_events() {
        for (id, name, source) in [
            (
                "0A0050:FalloutNV.esm",
                "SynthTinkerScript",
                include_str!("script_synthesizer/fixtures/SynthTinkerScript.geck"),
            ),
            (
                "0A0051:FalloutNV.esm",
                "SynthCompanionScript",
                include_str!("script_synthesizer/fixtures/SynthCompanionScript.geck"),
            ),
        ] {
            let hash = source_hash(source);
            let audited = Some((hash.as_str(), "synthetic repair quest"));
            let (retained, audit) = partition_audited(source, id, name, true, audited).unwrap();
            let audit = audit.unwrap();
            assert_eq!(audit.source_text, source);
            assert_eq!(audit.events.len(), 2);
            assert!(
                audit
                    .events
                    .iter()
                    .all(|event| source.contains(&event.source_text))
            );
            let script = fnv_script_native::parser::parse_script(&retained).unwrap();
            assert!(
                script
                    .variables
                    .iter()
                    .any(|var| var.name == "RepairedState")
            );
            if name == "SynthTinkerScript" {
                assert_eq!(script.blocks.len(), 1);
                assert!(script.blocks[0].event.eq_ignore_ascii_case("OnLoad"));
                assert!(retained.contains("SetGhost 1"));
            } else {
                assert!(script.blocks.is_empty());
                assert!(script.variables.iter().any(|var| var.name == "HatesPlayer"));
            }
            assert!(
                partition_audited(
                    &(source.to_string() + "\nBegin OnDeath\nEnd\n"),
                    id,
                    name,
                    true,
                    audited
                )
                .is_err()
            );
            assert!(partition_audited(source, id, name, false, audited).unwrap().1.is_none());
            assert!(partition_audited(source, id, name, true, None).unwrap().1.is_none());
        }

        {
            let source = "scn Other\nBegin OnActivate\nEnd\nBegin GameMode\nEnd\n";
            let err = partition(source, "0FE6CF:FalloutNV.esm", "V22KochScript", true).unwrap_err();
            assert!(err.to_string().contains("differs from the audited"), "{err}");
            assert!(partition(source, "0FE6CF:FalloutNV.esm", "V22KochScript", false).unwrap().1.is_none());
            assert!(partition(source, "0FE6CF:Other.esm", "V22KochScript", true).unwrap().1.is_none());
            assert!(partition(source, "0FE6D0:FalloutNV.esm", "SomeScript", true).unwrap().1.is_none());
        }
    }
}
