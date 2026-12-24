//! Conditions built here are ordinary catalog conditions, so the raw editor and Tales read them unchanged;
//! `matching` recognizes them again when a catalog is reopened.

use serde_json::{Map, Value, json};

use super::functions::{INVENTORY, by_id};
use crate::simulate::checks::truthy;
use crate::simulate::fmt_g;

/// PlayerRef: built by the engine, so no plugin carries the record.
pub const PLAYER_REF: &str = "Fallout4.esm:000014";

/// Who a check is about -> how Tales runs it. "player" names PlayerRef, so it works for item and actor lists.
pub fn who_text(who: &str) -> &'static str {
    match who {
        "player" => "the player",
        "self" => "the container or actor",
        _ => "a placed reference",
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Bool,
    Number,
    Day,
    Sex,
    Percent,
}

pub const NUMBER_WORDS: [(&str, &str); 6] =
    [("is", "=="), ("is not", "!="), ("is at least", ">="), ("is at most", "<="), ("is more than", ">"), ("is less than", "<")];
pub const DAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];

pub const PLAYER: &str = "Player";
pub const SELF: &str = "This container or actor";
pub const LOCATION: &str = "Location";
pub const TIME: &str = "Time and weather";
pub const QUESTS: &str = "Quests and globals";
pub const CHANCE: &str = "Chance";
pub const TALES: &str = "FO76 / Tales";
pub const CATEGORIES: [&str; 7] = [PLAYER, SELF, LOCATION, TIME, QUESTS, CHANCE, TALES];

#[derive(Debug, Clone, Copy)]
pub struct Template {
    pub id: &'static str,
    pub category: &'static str,
    pub title: &'static str,
    /// `{who} has perk {form}` / `{who}'s level {cmp} {value}`
    pub text: &'static str,
    pub function: i64,
    pub kind: Kind,
    /// The form to pick; empty = none.
    pub signatures: &'static [&'static str],
    /// Allowed, first is the default.
    pub who: &'static [&'static str],
    pub value: f64,
    /// A second, numeric parameter ("stage").
    pub extra: &'static str,
}

impl Template {
    pub fn picks_form(&self) -> bool {
        !self.signatures.is_empty()
    }

    const fn new(id: &'static str, category: &'static str, title: &'static str, text: &'static str, function: i64) -> Self {
        Self { id, category, title, text, function, kind: Kind::Bool, signatures: &[], who: &["self"], value: 1.0, extra: "" }
    }

    const fn kind(mut self, kind: Kind) -> Self {
        self.kind = kind;
        self
    }

    const fn forms(mut self, signatures: &'static [&'static str]) -> Self {
        self.signatures = signatures;
        self
    }

    const fn who(mut self, who: &'static [&'static str]) -> Self {
        self.who = who;
        self
    }

    const fn value(mut self, value: f64) -> Self {
        self.value = value;
        self
    }

    const fn extra(mut self, extra: &'static str) -> Self {
        self.extra = extra;
        self
    }
}

const ANYONE: &[&str] = &["player", "self", "reference"];
const SELF_FIRST: &[&str] = &["self", "reference", "player"];
const SELF_OR_REF: &[&str] = &["self", "reference"];
const SELF_OR_PLAYER: &[&str] = &["self", "player"];
const PLAYER_ONLY: &[&str] = &["player"];
const IS_RECORD_SIGNATURES: &[&str] = &["NPC_", "CONT", "ACTI", "FLOR", "TREE", "FURN"];

const fn t(id: &'static str, category: &'static str, title: &'static str, text: &'static str, function: i64) -> Template {
    Template::new(id, category, title, text, function)
}

pub static TEMPLATES: &[Template] = &[
    t("perk", PLAYER, "Has a perk", "{who} has perk {form}", 448).forms(&["PERK"]).who(ANYONE),
    t("level", PLAYER, "Level", "{who}'s level {cmp} {value}", 80).kind(Kind::Number).who(ANYONE).value(10.0),
    t("actor_value", PLAYER, "Actor value (SPECIAL, health...)", "{who}'s {form} {cmp} {value}", 14)
        .kind(Kind::Number).forms(&["AVIF"]).who(ANYONE).value(5.0),
    t("item_count", PLAYER, "Carries an item (count)", "{who} carries {form}: count {cmp} {value}", 47)
        .kind(Kind::Number).forms(INVENTORY).who(ANYONE).value(1.0),
    t("equipped", PLAYER, "Has an item equipped", "{who} has {form} equipped", 182).forms(INVENTORY).who(ANYONE),
    t("worn_keyword", PLAYER, "Wears an item with a keyword", "{who} wears something with {form}", 682)
        .forms(&["KYWD", "FLST"]).who(ANYONE),
    t("magic_effect", PLAYER, "Is under a magic effect", "{who} is under effect {form}", 854).forms(&["MGEF"]).who(ANYONE),
    t("ghoul", PLAYER, "Is a ghoul (Tales)", "{who} is a ghoul (Tales player ghoul)", 10017).who(PLAYER_ONLY),
    t("keyword", SELF, "Has a keyword", "{who} has keyword {form}", 560).forms(&["KYWD"]).who(SELF_FIRST),
    t("is_record", SELF, "Is a specific actor/container/object", "{who} is a {form}", 72)
        .forms(IS_RECORD_SIGNATURES).who(SELF_OR_REF),
    t("race", SELF, "Race is", "{who}'s race is {form}", 69).forms(&["RACE"]).who(SELF_FIRST),
    t("sex", SELF, "Is male / female", "{who} is {value}", 70).kind(Kind::Sex).who(SELF_FIRST),
    t("ref_type", SELF, "Has a location ref type", "{who} has location ref type {form}", 561)
        .forms(&["LCRT"]).who(SELF_OR_REF),
    t("locked", SELF, "Is locked", "{who} is locked", 5).who(SELF_OR_REF),
    t("lock_level", SELF, "Lock level", "{who}'s lock level {cmp} {value}", 65)
        .kind(Kind::Number).who(SELF_OR_REF).value(25.0),
    t("distance", SELF, "Distance to a placed reference", "{who} is {cmp} {value} units from {form}", 1)
        .kind(Kind::Number).forms(&["REFR", "ACHR"]).who(SELF_OR_PLAYER).value(2048.0),
    t("interior", LOCATION, "Is indoors", "{who} is indoors", 300).who(SELF_OR_PLAYER),
    t("in_location", LOCATION, "Is in a location", "{who} is in location {form}", 359)
        .forms(&["LCTN"]).who(SELF_OR_PLAYER),
    t("editor_location", LOCATION, "Was placed in a location", "{who} was placed in location {form}", 565).forms(&["LCTN"]),
    t("location_keyword", LOCATION, "Location has a keyword", "{who}'s location has keyword {form}", 562)
        .forms(&["KYWD"]).who(SELF_OR_PLAYER),
    t("location_ref_type", LOCATION, "Location has a ref type", "{who}'s location has ref type {form}", 563)
        .forms(&["LCRT"]).who(SELF_OR_PLAYER),
    t("workshop", LOCATION, "Location has a player-owned workshop", "{who}'s location has a player-owned workshop", 788)
        .who(SELF_OR_PLAYER),
    t("location_keyword_76", LOCATION, "Location or a parent has a keyword (FO76)",
        "{who}'s location or a parent has keyword {form} (FO76)", 8007).forms(&["KYWD"]),
    t("night", TIME, "It is night", "it is night", 765),
    t("day", TIME, "Day of the week", "it is {value}", 170).kind(Kind::Day).value(0.0),
    t("weather", TIME, "Weather is", "the weather is {form}", 149).forms(&["WTHR", "FLST"]),
    t("quest_done", QUESTS, "Quest completed", "quest {form} is completed", 543).forms(&["QUST"]).who(PLAYER_ONLY),
    t("quest_running", QUESTS, "Quest running", "quest {form} is running", 856).forms(&["QUST"]).who(PLAYER_ONLY),
    t("quest_stage", QUESTS, "Quest stage", "quest {form}'s stage {cmp} {value}", 58)
        .kind(Kind::Number).forms(&["QUST"]).who(PLAYER_ONLY).value(10.0),
    t("stage_done", QUESTS, "Quest stage done", "quest {form} has done stage {stage}", 833)
        .forms(&["QUST"]).who(PLAYER_ONLY).extra("stage"),
    t("quest_times", QUESTS, "Quest completed N times", "quest {form} was completed {cmp} {value} times", 857)
        .kind(Kind::Number).forms(&["QUST"]).who(PLAYER_ONLY),
    t("global", QUESTS, "Global value", "global {form} {cmp} {value}", 74)
        .kind(Kind::Number).forms(&["GLOB"]).who(PLAYER_ONLY),
    t("recipe", QUESTS, "Recipe learned", "the player has learned recipe {form}", 853).forms(&["COBJ"]).who(PLAYER_ONLY),
    t("random", CHANCE, "Random % chance", "{value}% chance", 77).kind(Kind::Percent).value(50.0),
    t("daily_ops", TALES, "A Daily Op is running (Tales)", "a Daily Op is running", 5002),
    t("location_keyword_ess", TALES, "Location has a keyword, incl. ESS rolls (FO76)",
        "{who}'s location has keyword {form} (incl. Tales' ESS rolls)", 579).forms(&["KYWD"]),
];

pub fn by_template_id(id: &str) -> Option<&'static Template> {
    TEMPLATES.iter().find(|template| template.id == id)
}

/// Plugin names compare case-insensitively and ids as hex without padding; non-keys pass through.
pub fn canon(key: &str) -> String {
    let Some((plugin, hex)) = key.split_once(':') else { return key.to_string() };
    let valid_hex = (1..=8).contains(&hex.len()) && hex.bytes().all(|b| b.is_ascii_hexdigit());
    let dot = plugin.rfind('.');
    let valid_plugin = !plugin.is_empty()
        && dot.is_some_and(|d| d > 0 && d < plugin.len() - 1)
        && !plugin.chars().any(char::is_whitespace);
    match u32::from_str_radix(hex, 16) {
        Ok(id) if valid_hex && valid_plugin && id != 0 => format!("{}:{:X}", plugin.to_ascii_lowercase(), id),
        _ => key.to_string(),
    }
}

fn who_fields(who: &str, reference: &str) -> Vec<(&'static str, Value)> {
    match who {
        "player" => vec![("run_on", json!("reference")), ("reference", json!(PLAYER_REF))],
        "reference" => vec![("run_on", json!("reference")), ("reference", json!(reference))],
        _ => vec![("run_on", json!("subject"))],
    }
}

fn object(condition: &mut Value) -> &mut Map<String, Value> {
    if !condition.is_object() {
        *condition = Value::Object(Map::new());
    }
    condition.as_object_mut().expect("just made an object")
}

fn params_mut(condition: &mut Value) -> &mut Vec<Value> {
    let entry = object(condition).entry("params").or_insert_with(|| json!([null, null]));
    if !entry.is_array() {
        *entry = json!([null, null]);
    }
    let params = entry.as_array_mut().expect("just made an array");
    while params.len() < 2 {
        params.push(Value::Null);
    }
    params
}

fn param0(condition: &Value) -> Option<&Value> {
    condition.get("params").and_then(Value::as_array).and_then(|params| params.first()).filter(|param| param.is_object())
}

/// A new catalog condition for `template`; the form and value are filled in afterwards.
pub fn build(template: &Template, who: Option<&str>) -> Value {
    let who = who.unwrap_or(template.who[0]);
    let op = match template.kind {
        Kind::Percent => "<",
        Kind::Number => ">=",
        _ => "==",
    };
    let mut condition = Map::new();
    condition.insert("function".into(), json!(template.function));
    condition.insert("op".into(), json!(op));
    condition.insert("value".into(), json!(template.value));
    for (key, value) in who_fields(who, "") {
        condition.insert(key.into(), value);
    }
    let mut params = vec![Value::Null, Value::Null];
    if template.extra == "stage" {
        params[1] = json!({"raw": 10});
    }
    if template.kind == Kind::Sex {
        params[0] = json!({"raw": 0});
    }
    condition.insert("params".into(), Value::Array(params));
    Value::Object(condition)
}

pub fn sex_of(condition: &Value) -> i64 {
    param0(condition).and_then(|param| param.get("raw")).and_then(|raw| raw.as_i64().or_else(|| raw.as_f64().map(|f| f as i64))).unwrap_or(0)
}

pub fn set_sex(condition: &mut Value, female: bool) {
    params_mut(condition)[0] = json!({"raw": i64::from(female)});
}

pub fn who_of(condition: &Value) -> Option<&'static str> {
    match condition.get("run_on").and_then(Value::as_str)? {
        "subject" => Some("self"),
        "reference" => Some(if condition.get("reference").and_then(Value::as_str) == Some(PLAYER_REF) { "player" } else { "reference" }),
        _ => None,
    }
}

pub fn set_who(condition: &mut Value, who: &str) {
    let keep = who == "reference" && who_of(condition) == Some("reference");
    let reference = if keep { condition.get("reference").and_then(Value::as_str).unwrap_or("").to_string() } else { String::new() };
    let map = object(condition);
    map.shift_remove("reference");
    for (key, value) in who_fields(who, &reference) {
        map.insert(key.into(), value);
    }
    if !truthy(map.get("reference")) {
        map.shift_remove("reference");
    }
}

/// The builder check this condition was made with, or None (shown in the raw editor).
pub fn matching(condition: &Value) -> Option<&'static Template> {
    let who = who_of(condition)?;
    if truthy(condition.get("swap")) || truthy(condition.get("global")) {
        return None;
    }
    let function = condition.get("function").and_then(Value::as_i64);
    let op = condition.get("op").and_then(Value::as_str);
    TEMPLATES.iter().find(|template| {
        function == Some(template.function)
            && template.who.contains(&who)
            && match template.kind {
                Kind::Percent => matches!(op, Some("<" | "<=")),
                Kind::Bool | Kind::Day | Kind::Sex => matches!(op, Some("==" | "!=")),
                Kind::Number => true,
            }
    })
}

pub fn form_of(condition: &Value) -> String {
    param0(condition).and_then(|param| param.get("form")).and_then(Value::as_str).unwrap_or("").to_string()
}

pub fn set_form(condition: &mut Value, key: &str) {
    params_mut(condition)[0] = if key.is_empty() { Value::Null } else { json!({"source": key, "form": key}) };
}

fn value_of(condition: &Value, default: f64) -> f64 {
    match condition.get("value") {
        Some(Value::Number(number)) => number.as_f64().unwrap_or(default),
        Some(Value::Bool(flag)) => f64::from(u8::from(*flag)),
        _ => default,
    }
}

/// A yes/no check's answer: `== 1` and `!= 0` mean yes.
pub fn truth(condition: &Value) -> bool {
    let op = condition.get("op").and_then(Value::as_str).unwrap_or("==");
    (value_of(condition, 1.0) != 0.0) == (op == "==")
}

pub fn set_truth(condition: &mut Value, yes: bool) {
    let map = object(condition);
    map.insert("op".into(), json!("=="));
    map.insert("value".into(), json!(if yes { 1.0 } else { 0.0 }));
}

pub fn compare_word(condition: &Value) -> String {
    let op = condition.get("op").and_then(Value::as_str).unwrap_or("==");
    NUMBER_WORDS.iter().find(|(_, word_op)| *word_op == op).map_or_else(|| op.to_string(), |(word, _)| (*word).to_string())
}

fn short_name(described: String) -> String {
    described.split(" [").next().unwrap_or("").to_string()
}

pub fn sentence(condition: &Value, describe: &dyn Fn(&str) -> String) -> String {
    let template = matching(condition);
    let form = form_of(condition);
    let form_text = if form.is_empty() { "(pick one)".to_string() } else { short_name(describe(&form)) };
    let reference = condition.get("reference").and_then(Value::as_str).unwrap_or("");
    let who_label = match who_of(condition) {
        Some("player") => "the player".to_string(),
        Some("self") => "this container/actor".to_string(),
        _ if reference.is_empty() => "?".to_string(),
        _ => short_name(describe(reference)),
    };
    let op = condition.get("op").and_then(Value::as_str).unwrap_or("==");
    let Some(template) = template else {
        let function = condition.get("function").and_then(Value::as_i64);
        let name = function.and_then(by_id).map_or_else(
            || format!("function {}", function.map_or_else(|| "None".to_string(), |f| f.to_string())),
            |function| function.name.to_string(),
        );
        let target = condition.get("global").and_then(Value::as_str).filter(|g| !g.is_empty());
        let compared = target.map_or_else(|| fmt_g(value_of(condition, 0.0)), |g| format!("global {}", short_name(describe(g))));
        let on = match condition.get("run_on").and_then(Value::as_str) {
            Some("target") => "target".to_string(),
            Some("subject") => "subject".to_string(),
            _ => who_label,
        };
        return format!("{name}({}) on {on} {op} {compared}", if form.is_empty() { "" } else { &form_text });
    };
    let value = value_of(condition, 0.0);
    let stage = condition
        .get("params")
        .and_then(Value::as_array)
        .and_then(|params| params.get(1))
        .and_then(|stage| stage.get("raw"))
        .map_or_else(|| "0".to_string(), |raw| raw.as_i64().map_or_else(|| fmt_g(raw.as_f64().unwrap_or(0.0)), |n| n.to_string()));
    let value_text = match template.kind {
        Kind::Day => DAYS[(value as i64).rem_euclid(7) as usize].to_string(),
        Kind::Sex => (if sex_of(condition) != 0 { "female" } else { "male" }).to_string(),
        _ => fmt_g(value),
    };
    let who_text = who_label;
    let text = template
        .text
        .replace("{who}", &who_text)
        .replace("{form}", &form_text)
        .replace("{cmp}", &compare_word(condition))
        .replace("{value}", &value_text)
        .replace("{stage}", &stage);
    let mut chars = text.chars();
    let text = chars.next().map_or_else(String::new, |first| first.to_uppercase().chain(chars).collect());
    if matches!(template.kind, Kind::Bool | Kind::Day | Kind::Sex) && !truth(condition) { format!("NOT: {text}") } else { text }
}

/// The `simulate::Hooks::template_sentence` hook: a sentence only for conditions the builder recognises.
pub fn template_sentence(condition: &Value, describe: &dyn Fn(&str) -> String) -> Option<String> {
    matching(condition).map(|_| sentence(condition, describe))
}

fn or_flag(row: &Value) -> bool {
    truthy(row.get("or"))
}

/// "all" (every row must pass), "any" (one is enough) or "mixed"; FO76's OR binds a row to the next.
pub fn chain_mode(rows: &[Value]) -> &'static str {
    if rows.len() < 2 {
        return "all";
    }
    let flags: Vec<bool> = rows[..rows.len() - 1].iter().map(or_flag).collect();
    if !flags.iter().any(|f| *f) {
        "all"
    } else if flags.iter().all(|f| *f) {
        "any"
    } else {
        "mixed"
    }
}

pub fn set_chain_mode(rows: &mut [Value], mode: &str) {
    let last = rows.len().saturating_sub(1);
    for (index, row) in rows.iter_mut().enumerate() {
        let map = object(row);
        if mode == "any" && index < last {
            map.insert("or".into(), json!(true));
        } else {
            map.shift_remove("or");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn new_condition(function: i64) -> Value {
        json!({"function": function, "op": "==", "value": 1.0, "run_on": "subject", "params": [null, null]})
    }

    fn template(id: &str) -> &'static Template {
        by_template_id(id).unwrap()
    }

    #[test]
    fn builder_sentences_read_as_plain_words() {
        let describe = |key: &str| match key {
            "MyMod.esp:000810" => "Scrounger [PERK] MyMod.esp:000810".to_string(),
            other => format!("{other} (not loaded)"),
        };
        let mut perk = build(template("perk"), None);
        set_form(&mut perk, "MyMod.esp:000810");
        assert_eq!(perk["run_on"], "reference");
        assert_eq!(perk["reference"], PLAYER_REF);
        assert_eq!(sentence(&perk, &describe), "The player has perk Scrounger");
        set_truth(&mut perk, false);
        assert_eq!(sentence(&perk, &describe), "NOT: The player has perk Scrounger");
        assert_eq!(sentence(&build(template("level"), None), &describe), "The player's level is at least 10");
        assert_eq!(sentence(&build(template("random"), None), &describe), "50% chance");
        let mut day = build(template("day"), None);
        day["value"] = json!(6);
        assert_eq!(sentence(&day, &describe), "It is Saturday");
        let mut sex = build(template("sex"), None);
        set_sex(&mut sex, true);
        assert_eq!(sentence(&sex, &describe), "This container/actor is female");
        set_who(&mut perk, "self");
        assert_eq!(perk["run_on"], "subject");
        assert!(perk.get("reference").is_none());
        let mut raw = new_condition(105);
        raw["run_on"] = json!("target");
        assert!(matching(&raw).is_none());
        assert_eq!(sentence(&raw, &describe), "function 105() on target == 1");
        assert!(template_sentence(&raw, &describe).is_none());
    }

    #[test]
    fn built_condition_keeps_document_key_order() {
        let condition = build(template("stage_done"), None);
        let keys: Vec<_> = condition.as_object().unwrap().keys().map(String::as_str).collect();
        assert_eq!(keys, ["function", "op", "value", "run_on", "reference", "params"]);
        assert_eq!(condition["params"][1], json!({"raw": 10}));
        let mut subject = build(template("night"), None);
        set_who(&mut subject, "reference");
        assert!(subject.get("reference").is_none());
        assert_eq!(subject["run_on"], "reference");
        set_who(&mut subject, "self");
        let keys: Vec<_> = subject.as_object().unwrap().keys().map(String::as_str).collect();
        assert_eq!(keys, ["function", "op", "value", "run_on", "params"]);
    }

    #[test]
    fn match_all_or_any_sets_fo76_or_flags() {
        let mut rows = vec![new_condition(77), new_condition(80), new_condition(5)];
        assert_eq!(chain_mode(&rows), "all");
        set_chain_mode(&mut rows, "any");
        let flags: Vec<bool> = rows.iter().map(|row| row.get("or").is_some_and(|v| v == true)).collect();
        assert_eq!(flags, [true, true, false]);
        assert_eq!(chain_mode(&rows), "any");
        rows[1].as_object_mut().unwrap().shift_remove("or");
        assert_eq!(chain_mode(&rows), "mixed");
        set_chain_mode(&mut rows, "all");
        assert!(rows.iter().all(|row| !truthy(row.get("or"))));
        assert_eq!(chain_mode(&rows[..1]), "all");
    }

    #[test]
    fn matching_rejects_swapped_global_and_wrong_operators() {
        let mut level = build(template("level"), None);
        assert!(matching(&level).is_some());
        level["swap"] = json!(true);
        assert!(matching(&level).is_none());
        let mut chance = build(template("random"), None);
        chance["op"] = json!(">");
        assert!(matching(&chance).is_none());
        let mut locked = build(template("locked"), None);
        locked["op"] = json!(">=");
        assert!(matching(&locked).is_none());
        let mut with_global = build(template("level"), None);
        with_global["global"] = json!("Base.esm:000802");
        assert_eq!(
            sentence(&with_global, &|k| k.to_string()),
            "GetLevel() on the player >= global Base.esm:000802",
        );
    }
}
