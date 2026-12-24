//! TES4 `MessageBox "text" "button" ...` with `GetButtonPressed` polling, as FO4 `Message.Show()`.
//!
//! TES4 shows the box and returns at once; a later frame reads `GetButtonPressed` (-1 until the player picks, then the
//! button index once). FO4's `Show()` blocks and returns the index, so each box becomes a generated MESG shown through
//! `B21ShowMessage` and the shared GECK lowering stores the result in the button variable.
//! shortcut: other `MenuMode` blocks stay unsupported; FO4's `OnMenuOpenCloseEvent` is the target if one matters.
//! A `MenuMode` block that polls the button runs in `GameMode`: the box has closed by the time FO4's script
//! continues, so the poll lands one frame after the pick.

pub(super) const SHOW_FUNCTION: &str = "B21ShowMessage";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct MessageBox {
    pub text: String,
    pub buttons: Vec<String>,
}

/// `line`'s `MessageBox` arguments when they are all string literals: text then buttons.
fn literal_message_box(line: &str) -> Option<Vec<String>> {
    let rest = line.trim_start();
    let head = rest.get(..10)?;
    if !head.eq_ignore_ascii_case("messagebox") || rest[10..].chars().next().is_some_and(|c| c.is_ascii_alphanumeric() || c == '_') {
        return None;
    }
    let mut strings = Vec::new();
    let mut rest = rest[10..].trim_start().trim_start_matches(',').trim_start();
    while !rest.is_empty() {
        let body = rest.strip_prefix('"')?;
        let end = body.find('"')?;
        strings.push(body[..end].to_string());
        rest = body[end + 1..].trim_start().trim_start_matches(',').trim_start();
    }
    Some(strings)
}

/// Rewrites a TES4 script source. `name(i)` is the EditorID of the i-th distinct box. Returns `None` when the source
/// shows no button box; a box whose text formats variables (`%`) or names non-literal arguments is left as it was.
pub(super) fn rewrite(source: &str, whole_script: bool, name: impl Fn(usize) -> String) -> Option<(String, Vec<MessageBox>)> {
    let mut boxes: Vec<MessageBox> = Vec::new();
    let mut lines: Vec<String> = Vec::new();
    for line in source.replace("\r\n", "\n").lines() {
        let code = line.split(';').next().unwrap_or("");
        if let Some(strings) = literal_message_box(code).filter(|strings| strings.len() > 1 && !strings[0].contains('%')) {
            let message = MessageBox { text: strings[0].clone(), buttons: strings[1..].to_vec() };
            let index = boxes.iter().position(|existing| *existing == message).unwrap_or_else(|| { boxes.push(message); boxes.len() - 1 });
            let indent = &line[..line.len() - line.trim_start().len()];
            lines.push(format!("{indent}{SHOW_FUNCTION} {}", name(index)));
            continue;
        }
        let lower = code.to_ascii_lowercase();
        // A box this cannot generate (formatted text, variable arguments) keeps every poll on the source path.
        if lower.trim_start().starts_with("messagebox") && literal_message_box(code).is_none_or(|strings| strings.len() > 1) {
            return None;
        }
        lines.push(line.to_string());
    }
    // Polls without a box here read a box shown elsewhere, which this cannot route.
    if boxes.is_empty() {
        return None;
    }
    if whole_script {
        poll_menu_mode_in_game_mode(&mut lines);
    }
    Some((lines.join("\n"), boxes))
}

fn poll_menu_mode_in_game_mode(lines: &mut [String]) {
    let mut start = None;
    for index in 0..lines.len() {
        let words: Vec<String> = lines[index].split(';').next().unwrap_or("").split_whitespace().map(str::to_ascii_lowercase).collect();
        match words.first().map(String::as_str) {
            Some("begin") if words.get(1).is_some_and(|event| event == "menumode") => start = Some(index),
            Some("end") => {
                if let Some(begin) = start.take()
                    && lines[begin..index].iter().any(|line| line.split(';').next().unwrap_or("").to_ascii_lowercase().contains("getbuttonpressed"))
                {
                    lines[begin] = "begin GameMode".into();
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn button_boxes_become_messages_and_polls_read_the_shown_result() {
        let source = "scn DoorScript\nshort choosing\nshort button\nbegin OnActivate\n  MessageBox \"Open the door?\" \"Yes\" \"No\" ; ask\n  set choosing to 1\nend\nbegin MenuMode 1001\n  if choosing\n    set button to GetButtonPressed\n    if button == 0\n      Activate\n    endif\n  endif\nend\nbegin MenuMode\n  MessageBox \"Plain text\"\nend\n";
        let (rewritten, boxes) = rewrite(source, true, |index| format!("B21_OB_Msg_{index}")).unwrap();
        assert_eq!(boxes, [MessageBox { text: "Open the door?".into(), buttons: vec!["Yes".into(), "No".into()] }]);
        let expected = "scn DoorScript\nshort choosing\nshort button\nbegin OnActivate\n  B21ShowMessage B21_OB_Msg_0\n  set choosing to 1\nend\nbegin GameMode\n  if choosing\n    set button to GetButtonPressed\n    if button == 0\n      Activate\n    endif\n  endif\nend\nbegin MenuMode\n  MessageBox \"Plain text\"\nend";
        assert_eq!(rewritten, expected);
        assert!(rewrite("MessageBox \"%.0f gold\" gold \"OK\"", false, |_| unreachable!()).is_none());
        assert!(rewrite("MessageBox \"Go?\" \"Yes\" \"No\"\nMessageBox \"%.0f gold\" gold \"OK\"\nset b to GetButtonPressed", false, |_| String::new()).is_none());
        assert!(rewrite("set b to GetButtonPressed", false, |_| unreachable!()).is_none());
    }
}
