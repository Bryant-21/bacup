//! FNV/FO3 per-round reloads (revolvers, tube shotguns) in the converted FO4 actor weapon graphs. FO4 enters `WPNReloadLoop` only on a second `reloadStart`
//! inside an `initiateStartCharge`..`initiateEndCharge` window and fills the magazine at the first `reloadComplete`; no graph variable holds the ammo count, so shots are counted in spare INT32s.
//! The reload machine plays `WPNReloadStart`, one `WPNReloadLoop` per shot, then `WPNReloadEnd`, using only names the actor project already has (the engine drops others).

use std::collections::HashMap;
use std::fmt::Display;

use conv_core::error::ConversionError;
use roxmltree::{Document, Node};

use super::weapon_actor_graph::escape;

/// The clips a per-round set needs for its graph to loop: the opening, one load, the closing.
pub(super) const PER_ROUND_CLIPS: [&str; 3] = ["WPNReloadStart", "WPNReloadLoop", "WPNReloadEnd"];
/// Where the opening and each load end: the reload state machine goes on from there.
const LOOP_EVENT: &str = "initiateStartCharge";
const WINDOW_END_EVENT: &str = "initiateEndCharge";
/// Reload state machine -> the spare vanilla INT32s that count (shots since the last full reload, loads played); no graph of the actor projects binds them.
const MACHINES: [(&str, &str, &str); 2] =
    [("ReloadBehavior", "iWeaponChargeMode", "iAttackState"), ("ReloadLoopSM", "_TestInt", "Int32Variable00")];

/// A per-round set's reload clip with the events its looping graph needs: opening and loads end in the loop window, the magazine fills once as the closing starts.
pub(super) fn annotate_per_round_clip(alias: &str, clip: &mut super::AnimationClip) {
    let mark = |clip: &mut super::AnimationClip, time: f64, text: &str| {
        clip.events.push(super::AnimationEvent { time, source_time: time, text: text.into() });
    };
    match alias {
        "WPNReloadStart" | "WPNReloadLoop" => {
            clip.events.retain(|event| !matches!(event.text.as_str(), "reloadComplete" | "reloadEnd"));
            let end = clip.duration;
            mark(clip, (end - 1.0 / 30.0).max(0.0), LOOP_EVENT);
            mark(clip, end, WINDOW_END_EVENT);
        }
        "WPNReloadEnd" if !clip.events.iter().any(|event| event.text == "reloadComplete") => {
            mark(clip, 0.00001, "reloadComplete");
        }
        _ => return,
    }
    clip.events.sort_by(|left, right| left.time.total_cmp(&right.time));
}

/// One more load: fewer loaded than shot, up to the capacity; 0 shots is unknown (after a save load): load full.
/// The second is its negation, spelled with the same operators (both INT32, shots never below 0).
fn conditions(shots: &str, loads: &str, capacity: u32) -> [String; 2] {
    [
        format!("({loads} < {capacity}) && (({loads} < {shots}) || ({shots} == 0))"),
        format!("({loads} > {}) || (({shots} < {loads} + 1) && ({shots} > 0))", i64::from(capacity) - 1),
    ]
}

fn p(name: &str, value: impl Display) -> String {
    format!("<hkparam name=\"{name}\">{value}</hkparam>")
}

fn param<'a>(object: Node<'a, 'a>, name: &str) -> Option<Node<'a, 'a>> {
    object.children().find(|node| node.has_tag_name("hkparam") && node.attribute("name") == Some(name))
}

fn text<'a>(object: Node<'a, 'a>, name: &str) -> Option<&'a str> {
    param(object, name).and_then(|node| node.text()).map(str::trim)
}

fn of_class<'a>(doc: &'a Document<'a>, class: &'a str) -> impl Iterator<Item = Node<'a, 'a>> {
    doc.descendants().filter(move |node| node.attribute("class") == Some(class))
}

fn clip_stem<'a>(clip: Node<'a, 'a>) -> Option<&'a str> {
    let name = text(clip, "animationName").filter(|_| clip.attribute("class") == Some("hkbClipGenerator"))?;
    let leaf = &name[name.rfind(['\\', '/']).map_or(0, |index| index + 1)..];
    Some(leaf.rsplit_once('.').map_or(leaf, |(stem, _)| stem))
}

fn transition(effect: &str, condition: &str, event: usize, to: i64) -> String {
    let interval = format!(
        "<hkobject>{}{}{}{}</hkobject>",
        p("enterEventId", -1),
        p("exitEventId", -1),
        p("enterTime", "0.000000"),
        p("exitTime", "0.000000")
    );
    [
        format!("<hkobject><hkparam name=\"triggerInterval\">{interval}</hkparam><hkparam name=\"initiateInterval\">{interval}</hkparam>"),
        p("transition", effect),
        p("condition", condition),
        p("eventId", event),
        p("toStateId", to),
        p("fromNestedStateId", 0),
        p("toNestedStateId", 0),
        p("priority", 0),
        p("flags", 0),
        "</hkobject>".into(),
    ]
    .concat()
}

fn transitions(list: &[String]) -> String {
    format!("<hkparam name=\"transitions\" numelements=\"{}\">{}</hkparam>", list.len(), list.concat())
}

struct Added {
    next: u32,
    xml: String,
}

impl Added {
    fn id(&mut self) -> String {
        self.next += 1;
        format!("#{:04}", self.next - 1)
    }

    fn add(&mut self, class: &str, signature: &str, params: &[String]) -> String {
        let id = self.id();
        self.xml.push_str(&format!("<hkobject name=\"{id}\" class=\"{class}\" signature=\"{signature}\">{}</hkobject>\n", params.concat()));
        id
    }

    fn copy(&mut self, xml: &str, object: Node, params: &[(&str, String)]) -> Result<String, ConversionError> {
        let range = object.range();
        let mut edits = params
            .iter()
            .map(|(name, value)| {
                let found = param(object, name).ok_or_else(|| invalid(format!("{} has no {name}", object.attribute("class").unwrap_or(""))))?;
                Ok((found.range().start - range.start..found.range().end - range.start, p(name, value)))
            })
            .collect::<Result<Vec<_>, ConversionError>>()?;
        edits.sort_by_key(|(range, _)| std::cmp::Reverse(range.start));
        let mut copied = xml[range].to_string();
        for (range, replacement) in edits {
            copied.replace_range(range, &replacement);
        }
        let id = self.id();
        let old = format!("name=\"{}\"", object.attribute("name").unwrap_or(""));
        self.xml.push_str(&copied.replacen(&old, &format!("name=\"{id}\""), 1));
        self.xml.push('\n');
        Ok(id)
    }

    /// A modifier that runs `expression` once each time it is switched on.
    fn once(&mut self, name: &str, expression: &str) -> String {
        let data = [p("expression", escape(expression)), p("assignmentVariableIndex", -1), p("assignmentEventIndex", -1), p("eventMode", "EVENT_MODE_SEND_ONCE")];
        let array = self.add(
            "hkbExpressionDataArray",
            "0x1ebfc6d7",
            &[format!("<hkparam name=\"expressionsData\" numelements=\"1\"><hkobject>{}</hkobject></hkparam>", data.concat())],
        );
        let evaluate = self.add(
            "hkbEvaluateExpressionModifier",
            "0x4a3ac449",
            &[p("variableBindingSet", "null"), p("userData", 2), p("name", format!("{name}_EEM")), p("enable", 1), p("expressions", array)],
        );
        self.add(
            "BSModifyOnceModifier",
            "0x14f075d2",
            &[
                p("variableBindingSet", "null"),
                p("userData", 3),
                p("name", format!("{name}_MOM")),
                p("enable", 1),
                p("pOnActivateModifier", evaluate),
                p("pOnDeactivateModifier", "null"),
            ],
        )
    }

    fn wrap(&mut self, name: &str, modifier: &str, generator: &str) -> String {
        self.add(
            "hkbModifierGenerator",
            "0xc499fc9e",
            &[p("variableBindingSet", "null"), p("userData", 1), p("name", format!("{name}_MG")), p("modifier", modifier), p("generator", generator)],
        )
    }
}

fn invalid(what: String) -> ConversionError {
    ConversionError::InvalidData(format!("per-round reload graph: {what}"))
}

/// The graph with its reload state machine looping one load per shot, or `None` for a graph without one.
pub(super) fn loop_per_round_reload(xml: &str, capacity: u32) -> Result<Option<String>, ConversionError> {
    let doc = Document::parse(xml).map_err(ConversionError::external)?;
    let objects: HashMap<&str, Node> = doc
        .descendants()
        .filter(|node| node.has_tag_name("hkobject"))
        .filter_map(|node| Some((node.attribute("name")?, node)))
        .collect();
    let generator = |state: Node| text(state, "generator").and_then(|id| objects.get(id)).copied();
    let states_of = |machine: Node| -> Vec<Node> {
        text(machine, "states").unwrap_or("").split_whitespace().filter_map(|id| objects.get(id).copied()).collect()
    };
    let is_loop = |state: &Node| generator(*state).and_then(clip_stem).is_some_and(|stem| stem.eq_ignore_ascii_case("WPNReloadLoop"));
    let Some((machine, shots, loads)) = MACHINES.iter().find_map(|&(name, shots, loads)| {
        of_class(&doc, "hkbStateMachine")
            .find(|machine| text(*machine, "name") == Some(name) && states_of(*machine).iter().any(is_loop))
            .map(|machine| (machine, shots, loads))
    }) else {
        return Ok(None);
    };
    let only = |class: &'static str| of_class(&doc, class).next().ok_or_else(|| invalid(format!("no {class}")));
    let strings = only("hkbBehaviorGraphStringData")?;
    let names = |list| {
        param(strings, list)
            .map(|node| node.children().filter(Node::is_element).map(|name| name.text().unwrap_or("")).collect::<Vec<_>>())
            .unwrap_or_default()
    };
    let (events, variables) = (names("eventNames"), names("variableNames"));
    let event = |name: &str| events.iter().position(|event| *event == name).ok_or_else(|| invalid(format!("no event {name}")));
    let infos: Vec<Node> = param(only("hkbBehaviorGraphData")?, "variableInfos")
        .map(|node| node.children().filter(Node::is_element).collect())
        .unwrap_or_default();
    for counter in [shots, loads] {
        let index = variables.iter().position(|name| *name == counter).ok_or_else(|| invalid(format!("no variable {counter}")))?;
        let int32 = infos.get(index).and_then(|info| info.descendants().find(|node| node.attribute("name") == Some("type"))).and_then(|node| node.text())
            == Some("VARIABLE_TYPE_INT32");
        let used = doc.descendants().any(|node| match node.attribute("name") {
            Some("variableIndex") => node.text().map(str::trim) == Some(index.to_string().as_str()),
            Some("expression") => node.text().is_some_and(|expression| expression.contains(counter)),
            _ => false,
        });
        if !int32 || used {
            return Err(invalid(format!("{counter} is not a spare INT32")));
        }
    }
    let state_id = |state: Node| text(state, "stateId").and_then(|id| id.parse::<i64>().ok());
    let states = states_of(machine);
    let start = states
        .iter()
        .copied()
        .find(|state| state_id(*state) == text(machine, "startStateId").and_then(|id| id.parse().ok()))
        .ok_or_else(|| invalid("no start state".into()))?;
    let start_clip = generator(start).filter(|clip| clip_stem(*clip).is_some()).ok_or_else(|| invalid("start state plays no clip".into()))?;
    let mut loops: Vec<Node> = states.iter().copied().filter(is_loop).collect();
    // Vanilla's start goes on to `WPNReloadLoop`, then alternates with its twin `WPNReloadLoop00`.
    loops.sort_by_key(|state| generator(*state).and_then(|clip| text(clip, "name")).map(str::len));
    let [first, twin] = loops[..] else {
        return Err(invalid(format!("{} WPNReloadLoop states, not 2", loops.len())));
    };
    let effect = |name: &str| {
        of_class(&doc, "hkbBlendingTransitionEffect")
            .find(|effect| text(*effect, "name") == Some(name))
            .and_then(|effect| effect.attribute("name"))
            .ok_or_else(|| invalid(format!("no {name} effect")))
    };
    let (blend, blend_loop, loop_event) = (effect("chargeBlend")?, effect("chargeBlendLoop")?, event(LOOP_EVENT)?);
    let mut added = Added {
        next: objects.keys().filter_map(|id| id.strip_prefix('#')?.parse::<u32>().ok()).max().unwrap_or(0) + 1,
        xml: String::new(),
    };
    let mut edits = Vec::new();

    let mut counters = Vec::new();
    for (name, on, off, expression) in [
        ("B21CountShot", "weaponFire", "attackStart", format!("{shots} = {shots} + 1")),
        ("B21ClearShots", "reloadComplete", "reloadStart", format!("{shots} = 0")),
        ("B21FirstLoad", "reloadStart", LOOP_EVENT, format!("{loads} = 0")),
    ] {
        let once = added.once(name, &expression);
        counters.push(added.add(
            "hkbEventDrivenModifier",
            "0x35ef356b",
            &[
                p("variableBindingSet", "null"),
                p("userData", 1),
                p("name", format!("{name}_EDM")),
                p("enable", 1),
                p("modifier", once),
                p("activateEventId", event(on)?),
                p("deactivateEventId", event(off)?),
                p("activeByDefault", 0),
            ],
        ));
    }
    let list = added.add(
        "hkbModifierList",
        "0x0ded564c",
        &[
            p("variableBindingSet", "null"),
            p("userData", 1),
            p("name", "B21ShotCounter_ML"),
            p("enable", 1),
            format!("<hkparam name=\"modifiers\" numelements=\"{}\">{}</hkparam>", counters.len(), counters.join(" ")),
        ],
    );
    let root = param(only("hkbBehaviorGraph")?, "rootGenerator").ok_or_else(|| invalid("graph has no root".into()))?;
    let wrapped = added.wrap("B21ShotCounter", &list, root.text().unwrap_or("").trim());
    edits.push((root.range(), p("rootGenerator", wrapped)));

    let free = states.iter().filter_map(|state| state_id(*state)).max().unwrap_or(0) + 1;
    let (start_id, end_id) = (free, free + 1);
    let [more, done] = conditions(shots, loads, capacity).map(|expression| added.add("hkbExpressionCondition", "0x78a69526", &[p("expression", escape(&expression))]));
    for (state, next) in [(first, twin), (twin, first)] {
        let array_id = text(state, "transitions").unwrap_or("null");
        let owners = of_class(&doc, "hkbStateMachineStateInfo").filter(|other| text(*other, "transitions") == Some(array_id)).count();
        let array = objects.get(array_id).filter(|_| owners == 1).ok_or_else(|| invalid("a loop state has no transitions of its own".into()))?;
        let list = param(*array, "transitions").ok_or_else(|| invalid("transition array has no transitions".into()))?;
        let next_id = state_id(next).ok_or_else(|| invalid("loop state has no id".into()))?;
        edits.push((list.range(), transitions(&[transition(blend_loop, &more, loop_event, next_id), transition(blend, &done, loop_event, end_id)])));
        let clip = param(state, "generator").ok_or_else(|| invalid("loop state has no generator".into()))?;
        let id = state_id(state).unwrap_or_default();
        let counted = added.once(&format!("B21Load{id}"), &format!("{loads} = {loads} + 1"));
        let wrapped = added.wrap(&format!("B21Load{id}"), &counted, clip.text().unwrap_or("").trim());
        edits.push((clip.range(), p("generator", wrapped)));
    }

    let animation = text(start_clip, "animationName").unwrap_or("");
    let folder = &animation[..animation.rfind(['\\', '/']).map_or(0, |index| index + 1)];
    let clip = |added: &mut Added, name: &str, triggers: Option<&str>| {
        let mut params = vec![("name", name.to_string()), ("animationName", escape(&format!("{folder}{name}.hkx")))];
        params.extend(triggers.map(|triggers| ("triggers", triggers.to_string())));
        added.copy(xml, start_clip, &params)
    };
    // The opening keeps no trigger of the full reload's: they end the reload.
    let opening = clip(&mut added, PER_ROUND_CLIPS[0], Some("null"))?;
    let closing = clip(&mut added, PER_ROUND_CLIPS[2], None)?;
    let first_id = state_id(first).ok_or_else(|| invalid("loop state has no id".into()))?;
    let opened = added.add("hkbStateMachineTransitionInfoArray", "0x704a19af", &[transitions(&[transition(blend, "null", loop_event, first_id)])]);
    let start_state = added.copy(
        xml,
        start,
        &[("name", PER_ROUND_CLIPS[0].into()), ("stateId", start_id.to_string()), ("generator", opening), ("transitions", opened)],
    )?;
    let end_state = added.copy(
        xml,
        start,
        &[
            ("name", PER_ROUND_CLIPS[2].into()),
            ("stateId", end_id.to_string()),
            ("generator", closing),
            ("transitions", "null".into()),
            ("enterNotifyEvents", "null".into()),
            ("exitNotifyEvents", "null".into()),
        ],
    )?;
    let mut ids: Vec<&str> = text(machine, "states").unwrap_or("").split_whitespace().collect();
    ids.extend([start_state.as_str(), end_state.as_str()]);
    let states_param = param(machine, "states").ok_or_else(|| invalid("state machine has no states".into()))?;
    edits.push((states_param.range(), format!("<hkparam name=\"states\" numelements=\"{}\">{}</hkparam>", ids.len(), ids.join(" "))));
    let start_param = param(machine, "startStateId").ok_or_else(|| invalid("state machine has no start state".into()))?;
    edits.push((start_param.range(), p("startStateId", start_id)));

    edits.sort_by_key(|(range, _)| std::cmp::Reverse(range.start));
    let mut patched = xml.to_string();
    for (range, replacement) in edits {
        patched.replace_range(range, &replacement);
    }
    let section_end = patched.rfind("</hksection>").ok_or_else(|| invalid("no hksection".into()))?;
    patched.insert_str(section_end, &added.xml);
    Ok(Some(patched))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Evaluates the expressions this module writes: `var = expr`, integers, `+ -`, `< > ==`, `&& ||`, parentheses.
    fn evaluate(expression: &str, vars: &mut HashMap<String, i64>) -> i64 {
        let spaced = ["(", ")", "<", ">", "+", "-"].iter().fold(expression.to_string(), |text, op| text.replace(op, &format!(" {op} ")));
        let tokens: Vec<&str> = spaced.split_whitespace().collect();
        let (target, tokens) = match tokens.get(1) {
            Some(&"=") => (Some(tokens[0]), &tokens[2..]),
            _ => (None, &tokens[..]),
        };
        struct Parser<'a> {
            tokens: &'a [&'a str],
            at: usize,
            vars: &'a HashMap<String, i64>,
        }
        impl Parser<'_> {
            fn peek(&self) -> Option<&str> {
                self.tokens.get(self.at).copied()
            }
            fn binary(&mut self, ops: &[&str], next: fn(&mut Self) -> i64, apply: fn(&str, i64, i64) -> i64) -> i64 {
                let mut value = next(self);
                while let Some(op) = self.peek().filter(|op| ops.contains(op)) {
                    let op = op.to_string();
                    self.at += 1;
                    value = apply(&op, value, next(self));
                }
                value
            }
            fn or(&mut self) -> i64 {
                self.binary(&["||"], Self::and, |_, a, b| i64::from(a != 0 || b != 0))
            }
            fn and(&mut self) -> i64 {
                self.binary(&["&&"], Self::compare, |_, a, b| i64::from(a != 0 && b != 0))
            }
            fn compare(&mut self) -> i64 {
                self.binary(&["<", ">", "=="], Self::sum, |op, a, b| i64::from(match op {
                    "<" => a < b,
                    ">" => a > b,
                    _ => a == b,
                }))
            }
            fn sum(&mut self) -> i64 {
                self.binary(&["+", "-"], Self::atom, |op, a, b| if op == "+" { a + b } else { a - b })
            }
            fn atom(&mut self) -> i64 {
                let token = self.peek().unwrap().to_string();
                self.at += 1;
                if token == "(" {
                    let value = self.or();
                    assert_eq!(self.peek(), Some(")"));
                    self.at += 1;
                    value
                } else if token == "-" {
                    -self.atom()
                } else {
                    token.parse().unwrap_or_else(|_| self.vars[&token])
                }
            }
        }
        let mut parser = Parser { tokens, at: 0, vars };
        let value = parser.or();
        assert_eq!(parser.at, tokens.len(), "unparsed tail in {expression}");
        if let Some(target) = target {
            vars.insert(target.to_string(), value);
        }
        value
    }

    /// Plays the patched graph: `shots` shots, then a reload; returns the clips the reload state machine played and the shot count after.
    fn play(xml: &str, shots: usize) -> (Vec<String>, i64) {
        let doc = Document::parse(xml).unwrap();
        let objects: HashMap<&str, Node> = doc.descendants().filter_map(|node| Some((node.attribute("name").filter(|_| node.has_tag_name("hkobject"))?, node))).collect();
        let strings = of_class(&doc, "hkbBehaviorGraphStringData").next().unwrap();
        let list = |name| param(strings, name).unwrap().children().filter(Node::is_element).map(|node| node.text().unwrap_or("").to_string()).collect::<Vec<_>>();
        let (events, variables) = (list("eventNames"), list("variableNames"));
        let mut vars: HashMap<String, i64> = variables.iter().map(|name| (name.clone(), 0)).collect();
        let object = |id: &str| objects[id.trim()];
        let expression_of = |once: Node| {
            let evaluate = object(text(once, "pOnActivateModifier").unwrap());
            let array = object(text(evaluate, "expressions").unwrap());
            param(array, "expressionsData").unwrap().descendants().find(|node| node.attribute("name") == Some("expression")).unwrap().text().unwrap().to_string()
        };
        let root = object(text(of_class(&doc, "hkbBehaviorGraph").next().unwrap(), "rootGenerator").unwrap());
        let mut counters: Vec<(usize, usize, String, bool)> = text(object(text(root, "modifier").unwrap()), "modifiers")
            .unwrap()
            .split_whitespace()
            .map(|id| {
                let edm = object(id);
                let number = |name| text(edm, name).unwrap().parse::<usize>().unwrap();
                (number("activateEventId"), number("deactivateEventId"), expression_of(object(text(edm, "modifier").unwrap())), false)
            })
            .collect();
        let mut send = |name: &str, vars: &mut HashMap<String, i64>| {
            let id = events.iter().position(|event| event == name).unwrap();
            for (on, off, expression, active) in &mut counters {
                if id == *off {
                    *active = false;
                }
                if id == *on && !*active {
                    *active = true;
                    evaluate(expression, vars);
                }
            }
        };
        for _ in 0..shots {
            send("attackStart", &mut vars);
            send("weaponFire", &mut vars);
        }
        send("reloadStart", &mut vars);
        let machine = of_class(&doc, "hkbStateMachine").find(|machine| MACHINES.iter().any(|(name, ..)| text(*machine, "name") == Some(name))).unwrap();
        let states: Vec<Node> = text(machine, "states").unwrap().split_whitespace().map(object).collect();
        let by_id = |id: &str| *states.iter().find(|state| text(**state, "stateId") == Some(id)).unwrap();
        let mut state = by_id(text(machine, "startStateId").unwrap());
        let mut played = Vec::new();
        let loop_event = events.iter().position(|event| event == LOOP_EVENT).unwrap().to_string();
        loop {
            let mut generator = object(text(state, "generator").unwrap());
            if generator.attribute("class") == Some("hkbModifierGenerator") {
                evaluate(&expression_of(object(text(generator, "modifier").unwrap())), &mut vars);
                generator = object(text(generator, "generator").unwrap());
            }
            assert_eq!(generator.attribute("class"), Some("hkbClipGenerator"));
            let clip = text(generator, "name").unwrap().to_string();
            if [PER_ROUND_CLIPS[0], PER_ROUND_CLIPS[2]].contains(&clip.as_str()) {
                // The runtime finds a clip by its generator's name (`align_clip_names`).
                assert!(text(generator, "animationName").unwrap().ends_with(&format!("{clip}.hkx")), "{clip} plays another clip");
            }
            played.push(clip.clone());
            assert!(played.len() < 40, "the reload never ends: {played:?}");
            if clip == PER_ROUND_CLIPS[2] {
                send("reloadComplete", &mut vars);
                break;
            }
            send(LOOP_EVENT, &mut vars);
            let array = object(text(state, "transitions").unwrap());
            let taken: Vec<&str> = param(array, "transitions")
                .unwrap()
                .children()
                .filter(|node| node.is_element() && text(*node, "eventId") == Some(loop_event.as_str()))
                .filter(|node| match text(*node, "condition").unwrap() {
                    "null" => true,
                    condition => evaluate(text(object(condition), "expression").unwrap(), &mut vars) != 0,
                })
                .map(|node| text(node, "toStateId").unwrap())
                .collect();
            assert_eq!(taken.len(), 1, "{clip}: exactly one way on, not {taken:?}");
            state = by_id(taken[0]);
        }
        let shots_left = vars[MACHINES.iter().find(|(name, ..)| text(machine, "name") == Some(name)).unwrap().1];
        (played, shots_left)
    }

    fn reload(loads: usize) -> Vec<String> {
        std::iter::once(PER_ROUND_CLIPS[0])
            .chain([PER_ROUND_CLIPS[1], "WPNReloadLoop00"].into_iter().cycle().take(loads))
            .chain([PER_ROUND_CLIPS[2]])
            .map(String::from)
            .collect()
    }

    fn assert_loops_per_round(xml: &str, capacity: usize) {
        for (shots, loads) in [(1, 1), (2, 2), (capacity - 1, capacity - 1), (capacity, capacity), (capacity + 3, capacity), (0, capacity)] {
            let (played, shots_left) = play(xml, shots);
            assert_eq!(played, reload(loads), "{shots} shots");
            assert_eq!(shots_left, 0, "the reload's end clears the shots");
        }
    }

    const FIXTURE: &str = r##"<?xml version="1.0" encoding="ascii"?>
<hkpackfile classversion="11" contentsversion="hk_2014.1.0-r1" toplevelobject="#0001">
<hksection name="__data__">
<hkobject name="#0002" class="hkbBehaviorGraph" signature="0xfdedb83b"><hkparam name="rootGenerator">#0003</hkparam></hkobject>
<hkobject name="#0003" class="hkbStateMachine" signature="0xa5896bcf"><hkparam name="name">ReloadBehavior</hkparam><hkparam name="startStateId">0</hkparam><hkparam name="states" numelements="3">#0010 #0011 #0012</hkparam></hkobject>
<hkobject name="#0010" class="hkbStateMachineStateInfo" signature="0x39d76713"><hkparam name="enterNotifyEvents">null</hkparam><hkparam name="exitNotifyEvents">null</hkparam><hkparam name="transitions">#0020</hkparam><hkparam name="generator">#0030</hkparam><hkparam name="name">WPNReload</hkparam><hkparam name="stateId">0</hkparam></hkobject>
<hkobject name="#0011" class="hkbStateMachineStateInfo" signature="0x39d76713"><hkparam name="enterNotifyEvents">null</hkparam><hkparam name="exitNotifyEvents">null</hkparam><hkparam name="transitions">#0021</hkparam><hkparam name="generator">#0031</hkparam><hkparam name="name">WPNReloadLoop</hkparam><hkparam name="stateId">6</hkparam></hkobject>
<hkobject name="#0012" class="hkbStateMachineStateInfo" signature="0x39d76713"><hkparam name="enterNotifyEvents">null</hkparam><hkparam name="exitNotifyEvents">null</hkparam><hkparam name="transitions">#0022</hkparam><hkparam name="generator">#0032</hkparam><hkparam name="name">WPNReloadLoop00</hkparam><hkparam name="stateId">1</hkparam></hkobject>
<hkobject name="#0020" class="hkbStateMachineTransitionInfoArray" signature="0x704a19af"><hkparam name="transitions" numelements="0"></hkparam></hkobject>
<hkobject name="#0021" class="hkbStateMachineTransitionInfoArray" signature="0x704a19af"><hkparam name="transitions" numelements="0"></hkparam></hkobject>
<hkobject name="#0022" class="hkbStateMachineTransitionInfoArray" signature="0x704a19af"><hkparam name="transitions" numelements="0"></hkparam></hkobject>
<hkobject name="#0030" class="hkbClipGenerator" signature="0x0d4cc9f6"><hkparam name="name">WPNReload</hkparam><hkparam name="animationName">Animations\44Pistol\WPNReload.hkx</hkparam><hkparam name="triggers">#0040</hkparam></hkobject>
<hkobject name="#0031" class="hkbClipGenerator" signature="0x0d4cc9f6"><hkparam name="name">WPNReloadLoop</hkparam><hkparam name="animationName">Animations\LaserMusket\WPNReloadLoop.hkx</hkparam><hkparam name="triggers">null</hkparam></hkobject>
<hkobject name="#0032" class="hkbClipGenerator" signature="0x0d4cc9f6"><hkparam name="name">WPNReloadLoop00</hkparam><hkparam name="animationName">Animations\LaserMusket\WPNReloadLoop.hkx</hkparam><hkparam name="triggers">null</hkparam></hkobject>
<hkobject name="#0050" class="hkbBlendingTransitionEffect" signature="0x14e54c5c"><hkparam name="name">chargeBlend</hkparam></hkobject>
<hkobject name="#0051" class="hkbBlendingTransitionEffect" signature="0x14e54c5c"><hkparam name="name">chargeBlendLoop</hkparam></hkobject>
<hkobject name="#0060" class="hkbBehaviorGraphStringData" signature="0x0"><hkparam name="eventNames" numelements="6"><hkcstring>reloadStart</hkcstring><hkcstring>reloadComplete</hkcstring><hkcstring>weaponFire</hkcstring><hkcstring>attackStart</hkcstring><hkcstring>initiateStartCharge</hkcstring><hkcstring>initiateEndCharge</hkcstring></hkparam><hkparam name="variableNames" numelements="2"><hkcstring>iWeaponChargeMode</hkcstring><hkcstring>iAttackState</hkcstring></hkparam></hkobject>
<hkobject name="#0061" class="hkbBehaviorGraphData" signature="0x0"><hkparam name="variableInfos" numelements="2"><hkobject><hkparam name="type">VARIABLE_TYPE_INT32</hkparam></hkobject><hkobject><hkparam name="type">VARIABLE_TYPE_INT32</hkparam></hkobject></hkparam></hkobject>
</hksection>
</hkpackfile>
"##;

    #[test]
    fn per_round_reload_opens_loads_once_per_shot_up_to_capacity_and_closes() {
        let patched = loop_per_round_reload(FIXTURE, 6).unwrap().unwrap();
        assert_loops_per_round(&patched, 6);
        let doc = Document::parse(&patched).unwrap();
        let triggers = |name| of_class(&doc, "hkbClipGenerator").find(|clip| text(*clip, "name") == Some(name)).and_then(|clip| text(clip, "triggers"));
        assert_eq!((triggers("WPNReloadStart"), triggers("WPNReloadEnd")), (Some("null"), Some("#0040")));
    }

    #[test]
    fn a_counter_the_graph_already_uses_is_refused() {
        let used = FIXTURE.replace("</hksection>", "<hkobject name=\"#0070\" class=\"hkbExpressionCondition\" signature=\"0x78a69526\"><hkparam name=\"expression\">iAttackState &gt; 1</hkparam></hkobject></hksection>");
        assert!(loop_per_round_reload(&used, 6).is_err());
        assert!(loop_per_round_reload(&FIXTURE.replace("ReloadBehavior", "OtherSM"), 6).unwrap().is_none());
    }

    #[test]
    fn per_round_clips_end_each_load_in_the_loop_window_and_fill_once_at_the_close() {
        let clip = |duration, events: &[(f64, &str)]| super::super::AnimationClip {
            duration,
            events: events.iter().map(|&(time, text)| super::super::AnimationEvent { time, source_time: time, text: text.into() }).collect(),
            ..Default::default()
        };
        let texts = |clip: &super::super::AnimationClip| clip.events.iter().map(|event| (event.time, event.text.clone())).collect::<Vec<_>>();
        let mut load = clip(0.6, &[(0.00001, "SoundPlay.Load"), (0.6, "reloadComplete")]);
        annotate_per_round_clip("WPNReloadLoop", &mut load);
        let before = 0.6 - 1.0 / 30.0;
        assert_eq!(texts(&load), [(0.00001, "SoundPlay.Load".into()), (before, LOOP_EVENT.into()), (0.6, WINDOW_END_EVENT.into())]);
        let mut close = clip(1.1, &[(1.1, "reloadEnd")]);
        annotate_per_round_clip("WPNReloadEnd", &mut close);
        assert_eq!(texts(&close), [(0.00001, "reloadComplete".into()), (1.1, "reloadEnd".into())]);
        let mut full = clip(1.7, &[(0.6, "reloadComplete")]);
        annotate_per_round_clip("WPNReload", &mut full);
        assert_eq!(texts(&full), [(0.6, "reloadComplete".into())]);
    }
}
