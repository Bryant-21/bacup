//! Starfield forms FO4 has no type for, kept as FO4 `KYWD`s under their own EditorID so the references to
//! them (script properties, condition parameters) still resolve to something. B21_ToTheStars finds each
//! one's data in its catalog (`catalogs`) by the keyword's FormKey.

use conv_rules_fo76::translate::fields::{put, take, Entry};
use conv_translate::driver::Cand;
use conv_translate::world::{Outcome, World};

/// AffinityEvent, ConditionForm, SpeechChallengeObject, ResearchProject.
pub const STAND_IN_SIGNATURES: [&[u8; 4]; 4] = [b"AFFE", b"CNDF", b"SPCH", b"RSPJ"];

/// `pre`: a [`STAND_IN_SIGNATURES`] record becomes a `KYWD` holding only its EditorID.
pub fn keyword(_: &World, c: &mut Cand) -> Outcome {
    if !STAND_IN_SIGNATURES.contains(&&c.rec.sig) {
        return Outcome::KEEP;
    }
    let edid: Vec<Entry> = take(c).into_iter().filter(|e| e.is(b"EDID")).collect();
    if edid.is_empty() {
        return Outcome::drop("stand_in_without_editor_id", format!("{} {:06X} has no EditorID", String::from_utf8_lossy(&c.rec.sig), c.source.local));
    }
    c.rec.sig = *b"KYWD";
    put(c, edid);
    Outcome::KEEP
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::translate::records::tests::cand;

    #[test]
    fn stand_ins_keep_only_their_editor_id() {
        let w = crate::translate::tests::world();
        let mut c = cand(b"AFFE", vec![Entry::str(b"EDID", "COM_Event_Action_PickLock"), Entry::uint(b"FNAM", 1), Entry::bytes(b"NNAM", &[0xA7, 0x59, 0, 0])]);
        assert!(keyword(&w, &mut c).warnings.is_empty());
        assert_eq!(&c.rec.sig, b"KYWD");
        assert_eq!(take(&mut c).iter().map(|e| e.sig).collect::<Vec<_>>(), [*b"EDID"]);
        let mut info = cand(b"INFO", vec![Entry::str(b"EDID", "x")]);
        keyword(&w, &mut info);
        assert_eq!(&info.rec.sig, b"INFO");
    }
}
