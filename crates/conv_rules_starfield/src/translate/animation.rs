//! Starfield objects animate through a `BGSAnimationGraph_Component` (`BNAM` rig, `CNAM` clip folder,
//! both under `Data\Meshes`); FO4 animates them with controller sequences inside the NIF. The
//! component itself is dropped with the others (`strip_components_extract_keywords`), so this
//! announces each animated model to the NIF stage, which writes the sequences
//! (`nif_core::sf_anim`).

use conv_translate::default::zstring;
use conv_translate::driver::Cand;
use conv_translate::world::{Decision, Outcome, World};

pub const ANIMATED_MODEL: &str = "starfield_animated_model";
const ANIMATION_GRAPH: &[u8] = b"BGSAnimationGraph_Component\0";

pub fn announce_animated_model(_: &World, c: &mut Cand) -> Outcome {
    if !matches!(&c.rec.sig, b"DOOR" | b"ACTI" | b"STAT" | b"MSTT" | b"FURN") {
        return Outcome::KEEP;
    }
    let subs = &c.rec.subs;
    let Some(start) = subs.iter().position(|s| s.sig == *b"BFCB" && s.data == ANIMATION_GRAPH) else {
        return Outcome::KEEP;
    };
    let component = subs[start + 1..].iter().take_while(|s| s.sig != *b"BFCE");
    let (mut rig, mut animations, mut open_close) = (String::new(), String::new(), false);
    for sub in component {
        match &sub.sig {
            b"ANAM" => open_close = zstring(&sub.data).to_ascii_lowercase().contains("openclose"),
            b"BNAM" => rig = zstring(&sub.data),
            b"CNAM" => animations = zstring(&sub.data),
            _ => {}
        }
    }
    // A graph with no clip folder drives effects or furniture cameras, not the model's nodes.
    let model = c.rec.first(b"MODL").map(zstring).unwrap_or_default();
    if rig.is_empty() || animations.is_empty() || model.is_empty() {
        return Outcome::KEEP;
    }
    let message = serde_json::json!({"model": model, "rig": rig, "animations": animations, "open_close": open_close}).to_string();
    c.decisions.push(Decision { kind: ANIMATED_MODEL, message });
    Outcome::KEEP
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::translate::records::tests::cand;
    use conv_rules_fo76::translate::fields::Entry;

    fn sub(sig: &[u8; 4], data: &[u8]) -> Entry {
        Entry::bytes(sig, data)
    }

    #[test]
    fn a_door_graph_with_clips_is_announced_and_an_fx_graph_is_not() {
        let w = crate::translate::tests::world();
        let door = vec![
            sub(b"BFCB", ANIMATION_GRAPH),
            sub(b"ANAM", b"AnimTextData\\Tables\\Graphs\\SimpleOpenClose01.agx\0"),
            sub(b"BNAM", b"doors\\a\\characterassets\\skeleton.rig\0"),
            sub(b"CNAM", b"doors\\a\\animations\0"),
            sub(b"BFCE", b""),
            sub(b"MODL", b"Doors\\A\\A.nif\0"),
        ];
        let mut c = cand(b"DOOR", door);
        announce_animated_model(&w, &mut c);
        assert_eq!(c.decisions.len(), 1);
        let message: serde_json::Value = serde_json::from_str(&c.decisions[0].message).unwrap();
        assert_eq!(message["model"], "Doors\\A\\A.nif");
        assert_eq!(message["rig"], "doors\\a\\characterassets\\skeleton.rig");
        assert_eq!(message["animations"], "doors\\a\\animations");
        assert_eq!(message["open_close"], true);

        let fx = vec![sub(b"BFCB", ANIMATION_GRAPH), sub(b"BNAM", b"genericbehaviors\\characterassets\\skeleton.rig\0"), sub(b"BFCE", b""), sub(b"MODL", b"fx.nif\0")];
        let mut c = cand(b"MSTT", fx);
        announce_animated_model(&w, &mut c);
        assert!(c.decisions.is_empty());
    }
}
