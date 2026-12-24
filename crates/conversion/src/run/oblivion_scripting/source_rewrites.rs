//! TES4 script statements whose arguments mean something else in FO4, rewritten in the source text before the shared
//! GECK lowering sees them.

use conv_rules_legacy::translate::oblivion::actors::{fo4_aggression, fo4_confidence, fo4_morality};

/// `line`'s code (its comment cut off) as words split at spaces and commas; a string literal is one word, quotes kept.
fn words(line: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = line;
    loop {
        rest = rest.trim_start_matches(|c: char| c.is_whitespace() || c == ',');
        if rest.is_empty() || rest.starts_with(';') { return out; }
        let end = match rest.strip_prefix('"') {
            Some(body) => body.find('"').map_or(rest.len(), |at| at + 2),
            None => rest.find(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | '"')).unwrap_or(rest.len()),
        };
        out.push(&rest[..end]);
        rest = &rest[end..];
    }
}

fn command(word: &str) -> String {
    word.rsplit('.').next().unwrap_or(word).to_ascii_lowercase()
}

fn string_literal(word: &str) -> Option<&str> {
    word.strip_prefix('"')?.strip_suffix('"')
}

/// A TES4 AI actor value (0-100) on FO4's scale; None for any other actor value.
fn fo4_ai_value(actor_value: &str, value: f32) -> Option<i32> {
    let scale = match actor_value.to_ascii_lowercase().as_str() {
        "aggression" => fo4_aggression,
        "confidence" => fo4_confidence,
        "responsibility" => fo4_morality,
        _ => return None,
    };
    let level = i32::from(scale(value.abs().min(255.0) as u8));
    Some(if value < 0.0 { -level } else { level })
}

/// [`fo4_ai_value`] by TES4 actor value index, for a condition's comparison value.
pub(super) fn fo4_ai_condition_value(index: u32, value: f32) -> f32 {
    let name = match index { 33 => "aggression", 34 => "confidence", 36 => "responsibility", _ => return value };
    fo4_ai_value(name, value).map_or(value, |level| level as f32)
}

/// The `ref` that other scripts set to 1 and 2: with an object type none of them compiles.
pub(super) const NUMBER_REF: &str = "OGDeadDaedra";

fn declares_float(source: &str, name: &str) -> bool {
    source.lines().any(|line| matches!(words(line).as_slice(), [ty, float, ..] if ty.eq_ignore_ascii_case("float") && float.eq_ignore_ascii_case(name)))
}

/// - `begin OnTriggerActor` and `OnTriggerMob` are `OnTrigger` for actors, the only ones an FO4 trigger reports.
/// - `ref OGDeadDaedra` holds a number ([`NUMBER_REF`]); `short timer` beside `float timer` is the float.
/// - `set attackRef to 1` marks the ambush that `ref` held as done, which any reference does.
/// - `SetAV Aggression 90` and its variants take FO4's level. A variable argument is left: it holds what `GetAV` read.
/// - `ModAV Fame 1` is `ModPCFame 1`: fame and infamy are globals in FO4, not actor values.
/// - `SetLevel offset, 1` (a level that follows the player's) is left out; the actor keeps its converted level.
/// - `AddItem "Key01" 1` names a form in quotes, which TES4 accepts wherever it takes an EditorID.
/// - `Message "text" values 10` loses its display time, which FO4's notifications have no parameter for.
pub(super) fn fo4_arguments(source: &str) -> String {
    let lines: Vec<String> = source.lines().map(|line| {
        let words = words(line);
        let indent = &line[..line.len() - line.trim_start().len()];
        match (words.first().map(|word| command(word)).as_deref(), words.as_slice()) {
            (Some("modav" | "modactorvalue"), [_, actor_value, value]) if actor_value.eq_ignore_ascii_case("fame") || actor_value.eq_ignore_ascii_case("infamy") => {
                format!("{indent}ModPC{actor_value} {value}")
            }
            (Some("begin"), [_, block, filter @ ..]) if block.eq_ignore_ascii_case("ontriggeractor") || block.eq_ignore_ascii_case("ontriggermob") => {
                format!("{indent}begin OnTrigger {}", filter.join(" "))
            }
            (Some("ref"), [_, name]) if name.eq_ignore_ascii_case(NUMBER_REF) => format!("{indent}short {name}"),
            (Some("set"), [call, name, to, "1"]) if name.eq_ignore_ascii_case("attackRef") => format!("{indent}{call} {name} {to} player"),
            (Some("short"), [_, name]) if declares_float(source, name) => format!("{indent}; {}", line.trim_start()),
            (Some("setlevel"), [_, _, _]) => format!("{indent}; {}", line.trim_start()),
            (Some("additem" | "removeitem" | "placeatme" | "playsound" | "addtopic"), [call, form, rest @ ..]) if let Some(form) = string_literal(form) => {
                format!("{indent}{}", [&[*call, form], rest].concat().join(" "))
            }
            (Some("setav" | "setactorvalue" | "forceav" | "forceactorvalue" | "modav" | "modactorvalue"), [call, actor_value, value]) => {
                match value.parse::<f32>().ok().and_then(|value| fo4_ai_value(actor_value, value)) {
                    Some(level) => format!("{indent}{call} {actor_value} {level}"),
                    None => line.to_string(),
                }
            }
            (Some("message"), [call, text, values @ ..]) if string_literal(text).is_some() => {
                let shown = text.replace("%%", "").matches('%').count();
                if values.len() <= shown { return line.to_string(); }
                format!("{indent}{call} {}", [&[*text], &values[..shown]].concat().join(" "))
            }
            _ => line.to_string(),
        }
    }).collect();
    lines.join("\n")
}

/// `SetCellFullName cell "text"` and `SetActorFullName "text"`: FO4 takes the name from a message record. Returns the
/// source naming a message per distinct text, and those (EditorID, text) pairs; None when there are none.
pub(super) fn name_messages(source: &str) -> Option<(String, Vec<(String, String)>)> {
    let mut names: Vec<(String, String)> = Vec::new();
    let lines: Vec<String> = source.lines().map(|line| {
        let words = words(line);
        let Some((text, call)) = words.split_last().filter(|(_, call)| match call {
            [name] => command(name) == "setactorfullname",
            [name, _] => command(name) == "setcellfullname",
            _ => false,
        }).and_then(|(last, call)| Some((string_literal(last)?, call))) else { return line.to_string() };
        let editor_id = format!("B21_OB_Name_{}", text.chars().filter(char::is_ascii_alphanumeric).collect::<String>());
        let indent = &line[..line.len() - line.trim_start().len()];
        let line = format!("{indent}{} {editor_id}", call.join(" "));
        if names.iter().all(|(known, _)| *known != editor_id) { names.push((editor_id, text.to_string())); }
        line
    }).collect();
    (!names.is_empty()).then(|| (lines.join("\n"), names))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ai_values_take_fo4_levels_and_messages_lose_their_display_time() {
        let source = "  BaurusRef.SetAV Aggression 10 ; calm\nsetactorvalue aggression, 100\nModAV Aggression -100\nSetAV Confidence 100\nSetAV Aggression startingAggression\nSetAV Health 90\n\
            Message \"Current Bounty: %.0f\" Crime.PCBounty, 10\nMessage \"Stuck; it will not budge.\" , 5\nmessage \"%.0f left\", bottles";
        assert_eq!(fo4_arguments(source), "  BaurusRef.SetAV Aggression 0\nsetactorvalue aggression 2\nModAV Aggression -2\nSetAV Confidence 4\nSetAV Aggression startingAggression\nSetAV Health 90\n\
            Message \"Current Bounty: %.0f\" Crime.PCBounty\nMessage \"Stuck; it will not budge.\"\nmessage \"%.0f left\", bottles");
        assert_eq!(fo4_arguments("player.modav infamy 1\nBaurusRef.setlevel 1, 1\nBaurusRef.SetLevel 5\nplayer.additem \"MGWellKey\" 1"),
            "ModPCinfamy 1\n; BaurusRef.setlevel 1, 1\nBaurusRef.SetLevel 5\nplayer.additem MGWellKey 1");
        assert_eq!(fo4_arguments("short busy\nshort timer\nref myParent\nfloat timer\nref OGDeadDaedra ; set when daedra dies"), "short busy\n; short timer\nref myParent\nfloat timer\nshort OGDeadDaedra");
        assert_eq!(fo4_arguments("Begin onTriggerActor player ; walks in\nbegin OnTriggerMob\nbegin OnTrigger"), "begin OnTrigger player\nbegin OnTrigger \nbegin OnTrigger");
        assert_eq!(fo4_arguments("\tset attackRef to 1\nset attackRef to HackdirtBrethren01"), "\tset attackRef to player\nset attackRef to HackdirtBrethren01");
        assert_eq!((fo4_ai_condition_value(33, 100.0), fo4_ai_condition_value(8, 100.0)), (2.0, 100.0));
    }

    #[test]
    fn names_given_as_text_become_message_records() {
        let (source, names) = name_messages("SetCellFullName BrumaHouse \"My Bruma House\"\nMartinRef.SetActorFullName \"Martin\"\nSetStage MQ16 5").unwrap();
        assert_eq!(source, "SetCellFullName BrumaHouse B21_OB_Name_MyBrumaHouse\nMartinRef.SetActorFullName B21_OB_Name_Martin\nSetStage MQ16 5");
        assert_eq!(names, [("B21_OB_Name_MyBrumaHouse".to_string(), "My Bruma House".to_string()), ("B21_OB_Name_Martin".into(), "Martin".into())]);
        assert!(name_messages("SetStage MQ16 5").is_none());
    }
}
