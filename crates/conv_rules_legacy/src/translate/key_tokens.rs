//! FNV/FO3 text names a control as `&sUActn<Name>;` ("press <key>") or `&-sUActn<Name>;` (the key
//! alone). FO4 resolves nothing of the kind; it fills `[<ControlMap event>]` tags with the player's
//! binding, so the tokens become those tags.

use conv_translate::driver::Cand;
use conv_translate::world::{Outcome, World};

use super::fields::edit;

/// Source control name (lowercase) → FO4 ControlMap event.
const FO4_EVENTS: &[(&str, &str)] = &[
    ("activate", "Activate"),
    ("back", "Back"),
    ("block", "SecondaryAttack"),
    ("crouch", "Sneak"),
    ("forward", "Forward"),
    // FO4 grabs an object by holding Activate.
    ("grab", "Activate"),
    ("jump", "Jump"),
    ("menumode", "Pipboy"),
    ("quickload", "Quickload"),
    ("quicksave", "Quicksave"),
    ("rdyitem", "ReadyWeapon"),
    ("run", "Run"),
    ("sldleft", "StrafeLeft"),
    ("sldright", "StrafeRight"),
    ("togglepov", "TogglePOV"),
    ("togglerun", "ToggleAlwaysRun"),
    ("use", "PrimaryAttack"),
    ("vats", "VATS"),
    ("wait", "StartWait"),
];

pub fn rewrite(text: &str) -> Option<String> {
    if !text.contains("sUActn") {
        return None;
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        let token = &rest[at + 1..];
        let (short, body) = token.strip_prefix('-').map_or((false, token), |t| (true, t));
        let parsed = body.strip_prefix("sUActn").and_then(|b| b.find(';').map(|end| (&b[..end], end)));
        match parsed {
            Some((name, end)) if !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric()) => {
                let key = FO4_EVENTS.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map_or_else(|| name.to_string(), |(_, e)| format!("[{e}]"));
                if !short {
                    out.push_str("press ");
                } else if out.ends_with(']') {
                    out.push(' ');
                }
                out.push_str(&key);
                rest = &body["sUActn".len() + end + 1..];
            }
            _ => {
                out.push('&');
                rest = &rest[at + 1..];
            }
        }
    }
    out.push_str(rest);
    Some(out)
}

pub fn rewrite_legacy_key_tokens(_: &World, c: &mut Cand) -> Outcome {
    if !c.rec.subs.iter().any(|s| s.data.windows(6).any(|w| w == b"sUActn")) {
        return Outcome::KEEP;
    }
    edit(c, |entries| {
        for e in entries.iter_mut() {
            if let Some(out) = e.text().as_deref().and_then(rewrite) {
                e.set_text(&out);
            }
        }
    });
    Outcome::KEEP
}

#[cfg(test)]
mod tests {
    use super::rewrite;

    #[test]
    fn tokens_become_fo4_button_tags() {
        assert_eq!(rewrite("To toggle between run and walk, &sUActnToggleRun;.").unwrap(), "To toggle between run and walk, press [ToggleAlwaysRun].");
        assert_eq!(
            rewrite("Use &-sUActnForward;&-sUActnSldleft;&-sUActnBack;&-sUActnSldright; to move.").unwrap(),
            "Use [Forward] [StrafeLeft] [Back] [StrafeRight] to move."
        );
        assert_eq!(rewrite("&-sUActnHotkey; & co").unwrap(), "Hotkey & co");
        assert_eq!(rewrite("Fish & chips"), None);
    }
}
