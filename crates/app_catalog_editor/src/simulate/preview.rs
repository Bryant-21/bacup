use std::collections::{BTreeSet, HashMap, HashSet};

use rand_core::SeedableRng;
use rand_pcg::Pcg64;
use serde_json::Value;

use super::checks::{Checks, canon, function_name};
use super::roll::{self, Host, Pick, Roller, conditions_of, entries_of, flags_of};
use super::{Counts, EntryOutcome, Hooks, ListPreview, Situation};

pub const MAX_DEPTH: usize = 32;
pub const MONTE_CARLO_ROLLS: i64 = 4000;
const VALUE_KEYS: [(&str, &str); 3] = [("level", "level"), ("count", "count"), ("chance_none", "chance of nothing")];

impl Host for Checks<'_> {
    fn has_subject(&self) -> bool {
        self.situation.has_subject
    }

    fn passes(&self, conditions: &[Value]) -> bool {
        Checks::passes(self, conditions)
    }

    fn global_value(&self, key: &str) -> Option<f64> {
        let values = &self.situation.globals;
        values.get(key).or_else(|| values.get(&canon(key))).copied()
    }

    fn list_passed(&self, level: i64) -> i64 {
        level
    }
}

struct Simulation<'a> {
    situation: &'a Situation,
    hooks: &'a Hooks<'a>,
    checks: Checks<'a>,
    curves: HashMap<String, Vec<[f64; 2]>>,
    delegates: HashMap<String, String>,
}

fn keyed<T>(section: Option<&Value>, convert: impl Fn(&Value) -> Option<T>) -> HashMap<String, T>
where
    T: Clone,
{
    let mut out = HashMap::new();
    for (key, row) in section.and_then(Value::as_object).into_iter().flatten() {
        if let Some(value) = convert(row) {
            out.insert(canon(key), value.clone());
            out.insert(key.clone(), value);
        }
    }
    out
}

fn points_of(row: &Value) -> Option<Vec<[f64; 2]>> {
    let points = row.get("points").and_then(Value::as_array).map_or(&[][..], Vec::as_slice);
    Some(
        points
            .iter()
            .filter_map(|p| {
                let p = p.as_array()?;
                Some([p.first()?.as_f64()?, p.get(1)?.as_f64()?])
            })
            .collect(),
    )
}

impl<'a> Simulation<'a> {
    fn new(situation: &'a Situation, hooks: &'a Hooks<'a>) -> Self {
        let document = &situation.document;
        Self {
            situation,
            hooks,
            checks: Checks::new(situation, document, hooks),
            curves: keyed(document.get("curves"), points_of),
            delegates: keyed(document.get("delegates"), |row| row.as_str().map(str::to_string)),
        }
    }

    fn own_conditions(&self, row: &Value) {
        for (index, entry) in entries_of(row).iter().enumerate() {
            let conditions = conditions_of(entry);
            if !conditions.is_empty() {
                self.checks.own_conditions(index, conditions);
            }
        }
    }

    fn in_scope(&self, row: &Value) -> bool {
        row.get("scope").and_then(Value::as_str) == Some("always") || self.situation.in_seventysix
    }

    fn roller(&self) -> Roller<'_, roll::SimRng> {
        Roller::new(&self.curves, &self.delegates, &self.checks, self.checks.sim_rng())
    }

    fn child(&self, form: &str) -> Option<Value> {
        let row = self.hooks.resolve_list?(form)?;
        self.in_scope(&row).then_some(row)
    }

    fn roll_once(&self, row: &Value, count: i64, depth: usize) -> (Vec<Pick>, Vec<String>) {
        let result = self.roller().roll(row, self.situation.level, count, roll::FORCE_DEFAULT);
        let mut leaves: Vec<String> = Vec::new();
        let kept = roll::emit_use_all(&result.picks, result.max_count, |pick| {
            match if depth < MAX_DEPTH { self.child(&pick.form) } else { None } {
                None => leaves.push(pick.form.clone()),
                Some(child) => leaves.extend(self.roll_once(&child, pick.quantity, depth + 1).1),
            }
            leaves.len() as i64
        });
        leaves.truncate(kept.max(0) as usize);
        (result.picks, leaves)
    }

    /// Roll `count` times: forms by number of rolls they appeared in, and top-level entry hits.
    fn sample(&self, row: &Value, count: i64) -> (Counts, Vec<i64>) {
        let mut forms = Counts::new();
        let mut hits = vec![0i64; entries_of(row).len()];
        for _ in 0..count {
            let (picks, leaves) = self.roll_once(row, 1, 1);
            for index in picks.iter().map(|p| p.entry).collect::<BTreeSet<_>>() {
                hits[index] += 1;
            }
            let distinct: BTreeSet<&String> = leaves.iter().collect();
            if distinct.is_empty() {
                *forms.entry(String::new()).or_default() += 1;
            }
            for form in distinct {
                *forms.entry(form.clone()).or_default() += 1;
            }
        }
        (forms, hits)
    }
}

fn percent(value: f64) -> f64 {
    roll::chance(value) as f64 / 100.0
}

fn stays(percent: i64) -> f64 {
    if percent != 0 { 1.0 - (((percent + 1) as f64) / 100.0).min(1.0) } else { 1.0 }
}

fn exact_odds(sim: &Simulation, row: &Value, candidates: &[usize], eligible: &[bool]) -> Vec<f64> {
    let flags = flags_of(row);
    let roller = sim.roller();
    let entries = entries_of(row);
    let none = percent(roller.resolve(row.get("chance_none"), 0.0));
    let mut odds = vec![0.0; entries.len()];
    if flags & roll::USE_ALL != 0 && flags & roll::EACH_IN_COUNT == 0 {
        for (index, entry) in entries.iter().enumerate() {
            if eligible[index] {
                let p = roll::chance(roller.resolve(entry.get("chance_none"), 0.0));
                odds[index] = (1.0 - none) * stays(p);
            }
        }
        return odds;
    }
    if candidates.is_empty() {
        return odds;
    }
    if flags & roll::WEIGHTED != 0 {
        let weights: Vec<i64> = candidates.iter().map(|&i| roller.weight(&entries[i])).collect();
        let total: i64 = weights.iter().sum();
        if total == 0 {
            odds[candidates[0]] = 1.0 - none;
            return odds;
        }
        let mut low = 0;
        for (position, (&index, weight)) in candidates.iter().zip(&weights).enumerate() {
            let high = low + weight;
            let first = if position == 0 { 0 } else { low + 1 };
            odds[index] = (1.0 - none) * (high.min(total - 1) - first + 1).max(0) as f64 / total as f64;
            low = high;
        }
        return odds;
    }
    for &index in candidates {
        let p = roll::chance(roller.resolve(entries[index].get("chance_none"), 0.0));
        odds[index] = (1.0 - none) * stays(p) / candidates.len() as f64;
    }
    odds
}

fn item_label(entry: &Value, index: usize, checks: &Checks) -> String {
    let named = |key: &str| entry.get(key).and_then(Value::as_str).filter(|s| !s.is_empty());
    let name = named("name")
        .or_else(|| named("editor_id"))
        .map_or_else(|| checks.describe(entry.get("form").and_then(Value::as_str).unwrap_or("")), str::to_string);
    format!("Item {} ({name})", index + 1)
}

fn fallback_reasons(row: &Value, situation: &Situation, hooks: &Hooks) -> Vec<String> {
    let Some(findings) = hooks.fallback_findings else { return Vec::new() };
    let checks = Checks::new(situation, &situation.document, hooks);
    let entries = entries_of(row);
    let mut out = Vec::new();
    for finding in findings(row, &situation.document, &|key| checks.describe(key)) {
        let entry = finding.item.and_then(|i| entries.get(i).map(|e| (i, e)));
        let subject = match (entry, finding.item) {
            (Some((i, e)), _) => item_label(e, i, &checks),
            (None, None) => "The list".to_string(),
            (None, Some(_)) => finding.where_.clone(),
        };
        let rows = entry.map_or_else(|| conditions_of(row), |(_, e)| conditions_of(e));
        let condition = finding.check.and_then(|c| rows.get(c));
        let mut reason = finding.reason.clone();
        if let (Some(condition), "Tales doesn't answer this function") = (condition, finding.reason.as_str()) {
            let function = condition.get("function").and_then(Value::as_i64).unwrap_or(-1);
            let detail = condition
                .get("value")
                .and_then(Value::as_f64)
                .map_or_else(String::new, |v| format!(", {}", super::fmt_g(v)));
            let name = function_name(function);
            let name = match name.strip_suffix(')') {
                Some(stem) => format!("{stem}{detail})"),
                None => format!("{name} ({function}{detail})"),
            };
            reason = format!("{name} can't be answered by Tales");
        }
        out.push(format!("{subject}: {reason}"));
    }
    out
}

fn has_child(sim: &Simulation, entries: &[Value]) -> bool {
    entries.iter().any(|e| {
        let form = e.get("form").and_then(Value::as_str).unwrap_or("");
        sim.child(sim.delegates.get(form).map_or(form, String::as_str)).is_some()
    })
}

pub fn preview_list(row: &Value, situation: &Situation, hooks: &Hooks) -> ListPreview {
    let sim = Simulation::new(situation, hooks);
    let checks = &sim.checks;
    let entries = entries_of(row);
    let flags = flags_of(row);
    let fallback = fallback_reasons(row, situation, hooks);
    let used = sim.in_scope(row);
    let outcomes: Vec<EntryOutcome> = (0..entries.len())
        .map(|index| EntryOutcome { index, odds: None, eligible: false, reasons: Vec::new(), unknowns: Vec::new() })
        .collect();
    let mut preview = ListPreview {
        used_by_tales: used,
        falls_back: !fallback.is_empty() && used,
        fallback_reasons: fallback.clone(),
        chance_none: 0.0,
        entries: outcomes,
        unknowns: Vec::new(),
        notes: Vec::new(),
    };
    if !used {
        for outcome in &mut preview.entries {
            outcome.reasons.push(
                "\u{2717} this list only applies in the SeventySix world; Fallout 4 rolls the plugin record".into(),
            );
        }
        return preview;
    }

    sim.own_conditions(row);
    let roller = sim.roller();
    let level = situation.level.max(1);
    preview.chance_none = percent(roller.resolve(row.get("chance_none"), 0.0));
    if !fallback.is_empty() {
        preview.notes.push(
            "Tales rolls this list through Fallout 4; the odds below are what the FO76 roll would give".into(),
        );
    }

    let list_conditions = conditions_of(row);
    if !list_conditions.is_empty() && !situation.has_subject {
        preview.notes.push("The list's own checks are skipped: nothing is rolling for it".into());
    } else if !list_conditions.is_empty() {
        let (passed, lines) = checks.explain(list_conditions);
        preview.notes.extend(lines.into_iter().map(|line| format!("List check {line}")));
        if !passed {
            for outcome in &mut preview.entries {
                outcome.reasons.push("\u{2717} the list's own checks fail, so nothing drops".into());
            }
            preview.unknowns = checks.unknowns();
            return preview;
        }
    }

    let use_all = flags & roll::USE_ALL != 0 && flags & roll::EACH_IN_COUNT == 0;
    let candidates = if use_all { Vec::new() } else { roller.candidates(row, level, roll::FORCE_DEFAULT) };
    let chosen: HashSet<usize> = candidates.iter().copied().collect();
    let mut first_match_done = false;
    let mut eligible = Vec::new();
    for (index, entry) in entries.iter().enumerate() {
        let outcome = &mut preview.entries[index];
        let entry_level = roller.level_of(entry);
        let mut passed = true;
        if entry_level > level {
            outcome.reasons.push(format!("\u{2717} roll level {level} < {entry_level}"));
            passed = false;
        } else {
            if entry_level > 1 {
                outcome.reasons.push(format!("\u{2713} roll level {level} \u{2265} {entry_level}"));
            }
            let conditions = conditions_of(entry);
            if !conditions.is_empty() && (flags & roll::FIRST_MATCH == 0 || !first_match_done) {
                let (ok, lines) = checks.explain(conditions);
                passed = ok;
                outcome.reasons.extend(lines);
            }
        }
        for (key, label) in VALUE_KEYS {
            let Some(value) = entry.get(key).filter(|v| v.is_object()) else { continue };
            let global = value.get("global").and_then(Value::as_str).filter(|g| !g.is_empty());
            if let Some(global) = global.filter(|g| checks.global_value(g).is_none()) {
                let literal = value.get("value").and_then(Value::as_f64).unwrap_or(0.0);
                outcome.reasons.push(format!(
                    "? {label} comes from global {}, which has no value here; using {}",
                    checks.describe(global),
                    super::fmt_g(literal)
                ));
            }
        }
        let ok = if use_all { passed } else { chosen.contains(&index) };
        if !use_all && passed && !ok {
            outcome.reasons.push(
                if flags & roll::FIRST_MATCH != 0 {
                    "\u{2717} an earlier entry already matched"
                } else {
                    "\u{2717} a higher level band is used instead"
                }
                .into(),
            );
        }
        if flags & roll::FIRST_MATCH != 0 && chosen.contains(&index) {
            first_match_done = true;
        }
        outcome.eligible = ok;
        eligible.push(ok);
        outcome.unknowns = checks.unknown_keys_of(index);
    }

    let no_random = !entries.iter().any(|e| checks.has_random(conditions_of(e), &HashSet::new()))
        && !checks.has_random(list_conditions, &HashSet::new());
    let max_count_set = use_all && roll::byte(roller.resolve(row.get("max_count"), 0.0)) != 0;
    let odds = if !has_child(&sim, entries) && no_random && !max_count_set {
        exact_odds(&sim, row, &candidates, &eligible)
    } else {
        preview.notes.push(format!("Odds come from {MONTE_CARLO_ROLLS} simulated rolls"));
        let (_, hits) = sim.sample(row, MONTE_CARLO_ROLLS);
        hits.iter().map(|&hit| hit as f64 / MONTE_CARLO_ROLLS as f64).collect()
    };
    for (outcome, value) in preview.entries.iter_mut().zip(odds) {
        outcome.odds = outcome.eligible.then_some(value);
    }
    preview.unknowns = checks.unknowns();
    preview
}

/// Forms picked, by number of rolls they appeared in; the key "" counts rolls that gave nothing.
/// A list outside Tales' scope gives an empty map: Fallout 4 rolls it.
pub fn sample(row: &Value, situation: &Situation, rolls: i64, seed: u64, hooks: &Hooks) -> Counts {
    let sim = Simulation::new(situation, hooks);
    *sim.checks.rng.borrow_mut() = Pcg64::seed_from_u64(seed);
    if !sim.in_scope(row) {
        return Counts::new();
    }
    sim.own_conditions(row);
    sim.sample(row, rolls).0
}
