//! A condition that can't be answered offline becomes an `UnknownCheck`.

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::rc::Rc;

use rand_core::SeedableRng;
use rand_pcg::Pcg64;
use serde_json::Value;

use super::{Hooks, Situation, UnknownCheck, fmt_g, roll::SimRng};
use crate::widgets::functions::{by_id, fixed_answer};
pub use crate::widgets::templates::canon;

const LOCATION_KEYWORD_FUNCTIONS: [i64; 3] = [562, 579, 8007];
const NIGHT_STARTS: i64 = 20;
const NIGHT_ENDS: i64 = 6;

#[derive(Debug, Clone, PartialEq)]
enum Answer {
    Yes(bool),
    Random,
    Unknown(String),
}

pub fn function_name(function: i64) -> String {
    if function == 118 {
        return "hour of day (GetCurrentTime)".to_string();
    }
    by_id(function).map_or_else(|| format!("function {function}"), |f| f.name.to_string())
}

pub fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64() != Some(0.0),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
    }
}

fn str_of<'v>(value: &'v Value, key: &str) -> &'v str {
    value.get(key).and_then(Value::as_str).unwrap_or("")
}

fn float_of(value: Option<&Value>, default: f64) -> f64 {
    match value {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(default),
        Some(Value::Bool(b)) => f64::from(u8::from(*b)),
        _ => default,
    }
}

fn function_of(condition: &Value) -> Option<i64> {
    condition.get("function").and_then(Value::as_i64)
}

fn op_of(condition: &Value) -> &str {
    match condition.get("op") {
        None => "==",
        Some(op) => op.as_str().unwrap_or(""),
    }
}

fn run_on_of(condition: &Value) -> &str {
    condition.get("run_on").and_then(Value::as_str).unwrap_or("subject")
}

/// `(params or [None])[0]`, as an object when it is one.
fn param0(condition: &Value) -> Option<&Value> {
    condition.get("params").and_then(Value::as_array).and_then(|p| p.first()).filter(|p| p.is_object())
}

fn param_key(condition: &Value, keys: &[&str]) -> String {
    let Some(param) = param0(condition) else { return String::new() };
    keys.iter().map(|k| str_of(param, k)).find(|s| !s.is_empty()).unwrap_or("").to_string()
}

fn compare(op: &str, left: f64, right: f64) -> Option<bool> {
    Some(match op {
        "==" => left == right,
        "!=" => left != right,
        ">" => left > right,
        ">=" => left >= right,
        "<" => left < right,
        "<=" => left <= right,
        _ => return None,
    })
}

fn python_str(value: Option<&Value>) -> String {
    match value {
        None => String::new(),
        Some(Value::Null) => "None".to_string(),
        Some(Value::Bool(true)) => "True".to_string(),
        Some(Value::Bool(false)) => "False".to_string(),
        Some(Value::String(s)) => s.clone(),
        Some(other) => other.to_string(),
    }
}

fn conditions_key(conditions: &[Value]) -> usize {
    conditions.as_ptr() as usize
}

/// One preview's condition answers. `owners` maps a conditions list (by address) to its entry index.
pub struct Checks<'a> {
    pub situation: &'a Situation,
    document: &'a Value,
    names: HashMap<String, String>,
    pub rng: Rc<RefCell<Pcg64>>,
    unknowns: RefCell<Vec<UnknownCheck>>,
    by_entry: RefCell<HashMap<Option<usize>, BTreeSet<String>>>,
    owners: RefCell<HashMap<usize, usize>>,
    wanted_keywords: HashSet<String>,
    hooks: &'a Hooks<'a>,
}

impl<'a> Checks<'a> {
    pub fn new(situation: &'a Situation, document: &'a Value, hooks: &'a Hooks<'a>) -> Self {
        let wanted_keywords = situation
            .location_keywords
            .iter()
            .flat_map(|k| [k.to_lowercase(), canon(k).to_lowercase()])
            .collect();
        Self {
            situation,
            document,
            names: situation.names.iter().map(|(k, v)| (canon(k), v.clone())).collect(),
            rng: Rc::new(RefCell::new(Pcg64::seed_from_u64(0))),
            unknowns: RefCell::default(),
            by_entry: RefCell::default(),
            owners: RefCell::default(),
            wanted_keywords,
            hooks,
        }
    }

    pub fn sim_rng(&self) -> SimRng {
        SimRng(Rc::clone(&self.rng))
    }

    pub fn describe(&self, key: &str) -> String {
        self.names.get(&canon(key)).filter(|n| !n.is_empty()).cloned().unwrap_or_else(|| key.to_string())
    }

    pub fn own_conditions(&self, index: usize, conditions: &[Value]) {
        self.owners.borrow_mut().insert(conditions_key(conditions), index);
    }

    pub fn unknowns(&self) -> Vec<UnknownCheck> {
        self.unknowns.borrow().clone()
    }

    pub fn unknown_keys_of(&self, index: usize) -> Vec<String> {
        self.by_entry.borrow().get(&Some(index)).map_or_else(Vec::new, |s| s.iter().cloned().collect())
    }

    pub fn passes(&self, conditions: &[Value]) -> bool {
        self.chain(conditions, None)
    }

    pub fn explain(&self, conditions: &[Value]) -> (bool, Vec<String>) {
        let mut lines = Vec::new();
        let passed = self.chain(conditions, Some(&mut lines));
        (passed, lines)
    }

    pub fn has_random(&self, conditions: &[Value], seen: &HashSet<String>) -> bool {
        for condition in conditions {
            if self.answer(condition) == Answer::Random {
                return true;
            }
            if function_of(condition) == Some(875) {
                let form = self.condition_form(condition);
                let key = canon(&param_key(condition, &["source"]));
                if let (Some(form), false) = (form, seen.contains(&key)) {
                    let mut deeper = seen.clone();
                    deeper.insert(key);
                    if self.has_random(form, &deeper) {
                        return true;
                    }
                }
            }
        }
        false
    }

    fn chain(&self, conditions: &[Value], mut lines: Option<&mut Vec<String>>) -> bool {
        let mut group = false;
        let index = self.owners.borrow().get(&conditions_key(conditions)).copied();
        for condition in conditions {
            if !group {
                group = self.pass_one(condition, index, lines.as_deref_mut());
            }
            if !truthy(condition.get("or")) {
                if !group {
                    return false;
                }
                group = false;
            }
        }
        conditions.last().is_none_or(|last| !truthy(last.get("or"))) || group
    }

    fn pass_one(&self, condition: &Value, index: Option<usize>, lines: Option<&mut Vec<String>>) -> bool {
        let answer = self.answer(condition);
        let mut text = self.sentence(condition);
        let (passed, mark) = match answer {
            Answer::Random => {
                let limit = self.compared(condition).unwrap_or(0.0);
                let draw = f64::from(self.random_percent());
                let passed = if matches!(op_of(condition), "<" | "<=") {
                    draw < limit
                } else {
                    compare(op_of(condition), draw, limit).unwrap_or(false)
                };
                (passed, "?")
            }
            Answer::Unknown(key) => {
                let assumed = self.situation.assume.get(&key).copied();
                self.register(key, &text, index);
                let passed = assumed.unwrap_or(true);
                text += if assumed.is_some() { " (assumed)" } else { " (can't tell offline; counted as passing)" };
                let mark = match assumed {
                    None => "?",
                    Some(true) => "\u{2713}",
                    Some(false) => "\u{2717}",
                };
                (passed, mark)
            }
            Answer::Yes(passed) => (passed, if passed { "\u{2713}" } else { "\u{2717}" }),
        };
        if let Some(lines) = lines {
            lines.push(format!("{mark} {text}"));
        }
        passed
    }

    fn random_percent(&self) -> u32 {
        (SimRng(Rc::clone(&self.rng)).below(100)) as u32
    }

    fn register(&self, key: String, label: &str, index: Option<usize>) {
        let mut unknowns = self.unknowns.borrow_mut();
        if !unknowns.iter().any(|u| u.key == key) {
            unknowns.push(UnknownCheck { key: key.clone(), label: label.to_string(), entry_index: index });
        }
        self.by_entry.borrow_mut().entry(index).or_default().insert(key);
    }

    fn condition_form(&self, condition: &Value) -> Option<&'a [Value]> {
        let source = param_key(condition, &["source"]);
        let forms = self.document.get("condition_forms");
        let list = |key: &str| forms.and_then(|f| f.get(key)).and_then(Value::as_array);
        list(&canon(&source)).filter(|l| !l.is_empty()).or_else(|| list(&source)).map(Vec::as_slice)
    }

    fn answer(&self, condition: &Value) -> Answer {
        let function = function_of(condition);
        let run_on = run_on_of(condition);
        let situation = self.situation;
        if matches!(run_on, "active_players" | "potential_players")
            || (run_on == "instance_owner" && !situation.has_subject)
        {
            return Answer::Yes(false);
        }
        let unknown = || Answer::Unknown(self.unknown_key(condition));
        if truthy(condition.get("unresolved")) || truthy(condition.get("unsupported_flags")) {
            return unknown();
        }
        let op = op_of(condition);
        let Some(value) = self.compared(condition) else { return unknown() };
        if compare(op, 0.0, 0.0).is_none() {
            return unknown();
        }
        if function == Some(77) {
            return Answer::Random;
        }
        match self.left(condition, run_on) {
            None => unknown(),
            Some(left) => Answer::Yes(compare(op, left, value).unwrap_or(false)),
        }
    }

    fn unknown_key(&self, condition: &Value) -> String {
        let what = param0(condition).map_or_else(String::new, |param| {
            let named = param_key(condition, &["form", "source"]);
            canon(&if named.is_empty() { python_str(param.get("raw")) } else { named })
        });
        let compared = match condition.get("global").and_then(Value::as_str) {
            Some(g) if !g.is_empty() => canon(g),
            _ => String::new(),
        };
        let function = function_of(condition).map_or_else(|| "None".to_string(), |f| f.to_string());
        format!("{function}:{what}:{}:{}:{compared}", run_on_of(condition), str_of(condition, "reference"))
    }

    fn left(&self, condition: &Value, run_on: &str) -> Option<f64> {
        let function = function_of(condition)?;
        let situation = self.situation;
        match function {
            80 => Some(situation.level as f64),
            765 => {
                let hour = situation.hour?.rem_euclid(24);
                Some(f64::from(u8::from(!(NIGHT_ENDS..NIGHT_STARTS).contains(&hour))))
            }
            849 => self.in_region(condition),
            f if LOCATION_KEYWORD_FUNCTIONS.contains(&f) => Some(f64::from(u8::from(self.location_has(condition)))),
            828 | 837 => (run_on == "subject").then(|| f64::from(u8::from(situation.subject_is_player))),
            875 => self.condition_form(condition).map(|form| f64::from(u8::from(self.chain(form, None)))),
            f => fixed_answer(f),
        }
    }

    fn in_region(&self, condition: &Value) -> Option<f64> {
        let key = canon(&param_key(condition, &["source"]));
        let region = self.document.get("regions").and_then(|r| r.get(&key));
        let wanted = self.situation.region.as_deref().filter(|r| !r.is_empty());
        if wanted.is_some_and(|r| canon(r).to_lowercase() == key.to_lowercase()) {
            return Some(1.0);
        }
        if region.is_some_and(|r| truthy(r.get("nuke"))) { None } else { Some(0.0) }
    }

    fn location_has(&self, condition: &Value) -> bool {
        let key = canon(&param_key(condition, &["form", "source"]));
        [key.to_lowercase(), self.describe(&key).to_lowercase()].iter().any(|k| self.wanted_keywords.contains(k))
    }

    /// What the condition compares against: its global's value when it names one, None if that's unknown.
    fn compared(&self, condition: &Value) -> Option<f64> {
        let key = str_of(condition, "global");
        if key.is_empty() {
            return Some(float_of(condition.get("value"), 0.0));
        }
        let values = &self.situation.globals;
        values.get(key).or_else(|| values.get(&canon(key))).copied()
    }

    fn sentence(&self, condition: &Value) -> String {
        let sentence = self.plain_sentence(condition);
        let key = str_of(condition, "global");
        if key.is_empty() {
            return sentence;
        }
        let value = self.compared(condition).map_or_else(|| "?".to_string(), fmt_g);
        format!("{sentence} (global {} = {value})", self.describe(key))
    }

    fn plain_sentence(&self, condition: &Value) -> String {
        let function = function_of(condition).unwrap_or(-1);
        let value = self.compared(condition).unwrap_or_else(|| float_of(condition.get("value"), 0.0));
        let op = op_of(condition);
        if function == 80 {
            let word = match op {
                "==" => "=",
                ">=" => "\u{2265}",
                "<=" => "\u{2264}",
                "!=" => "\u{2260}",
                other => other,
            };
            return format!("level {word} {} (level is {})", fmt_g(value), self.situation.level);
        }
        let name = param0(condition).map_or_else(String::new, |_| self.describe(&param_key(condition, &["form", "source"])));
        if LOCATION_KEYWORD_FUNCTIONS.contains(&function) {
            let has = if self.location_has(condition) { "has" } else { "lacks" };
            return format!("location {has} {name}");
        }
        if function == 849 {
            let inside = self.in_region(condition).is_some_and(|r| r != 0.0);
            return format!("{} region {name}", if inside { "in" } else { "not in" });
        }
        if function == 765 {
            return match self.situation.hour {
                None => (if truth(condition) { "it is night" } else { "it is not night" }).to_string(),
                Some(hour) => {
                    let night = self.left(condition, "subject").is_some_and(|l| l != 0.0);
                    format!("it is {} (hour {hour})", if night { "night" } else { "day" })
                }
            };
        }
        if by_id(function).is_some() || function == 118 {
            let templated = self.hooks.template_sentence.and_then(|f| f(condition, &|key| self.describe(key)));
            return templated
                .unwrap_or_else(|| format!("{}({name}) {op} {}", function_name(function), fmt_g(value)));
        }
        format!("{} {op} {}", function_name(function), fmt_g(value))
    }
}

/// A yes/no check's answer: `== 1` and `!= 0` mean yes.
pub fn truth(condition: &Value) -> bool {
    let value = float_of(condition.get("value"), 1.0);
    (value != 0.0) == (op_of(condition) == "==")
}
