//! Port of Tales' `LeveledListRoll.h`: FO76's CalculateCurrentFormList over a catalog list (JSON values).

use std::collections::HashMap;

use serde_json::Value;

pub const ALL_LEVELS: i64 = 0x01;
pub const EACH_IN_COUNT: i64 = 0x02;
pub const USE_ALL: i64 = 0x04;
pub const FIRST_MATCH: i64 = 0x40;
pub const SHIFT_UP: i64 = 0x80;
pub const WEIGHTED: i64 = 0x200;

pub const FORCE_NEVER: i64 = -1;
pub const FORCE_DEFAULT: i64 = 0;
pub const FORCE_ALWAYS: i64 = 1;
pub const FORCE_SHIFT_UP: i64 = 2;

pub fn force_of(name: &str) -> Option<i64> {
    match name {
        "never" => Some(FORCE_NEVER),
        "default" => Some(FORCE_DEFAULT),
        "always" => Some(FORCE_ALWAYS),
        "shift_up" => Some(FORCE_SHIFT_UP),
        _ => None,
    }
}

pub trait Random {
    fn integer(&mut self, minimum: i64, maximum_exclusive: i64) -> i64;
    fn unit(&mut self) -> f64;
}

pub trait Host {
    fn has_subject(&self) -> bool;
    fn passes(&self, conditions: &[Value]) -> bool;
    fn global_value(&self, key: &str) -> Option<f64>;
    fn list_passed(&self, level: i64) -> i64;
}

/// `entry` indexes the rolled list's `entries`.
#[derive(Debug, Clone, PartialEq)]
pub struct Pick {
    pub entry: usize,
    pub form: String,
    pub quantity: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RollResult {
    pub picks: Vec<Pick>,
    pub multiplier: i64,
    pub max_count: i64,
}

impl Default for RollResult {
    fn default() -> Self {
        Self { picks: Vec::new(), multiplier: 1, max_count: 0 }
    }
}

pub fn curve_at(points: &[[f64; 2]], x: f64) -> f64 {
    if points.is_empty() {
        return 0.0;
    }
    let mut points = points.to_vec();
    points.sort_by(|a, b| a[0].total_cmp(&b[0]));
    if x <= points[0][0] {
        return points[0][1];
    }
    let last = points[points.len() - 1];
    if x >= last[0] {
        return last[1];
    }
    let upper = points.iter().position(|p| x < p[0]).unwrap_or(points.len() - 1);
    let ([x0, y0], [x1, y1]) = (points[upper - 1], points[upper]);
    if x1 == x0 { y1 } else { y0 + (y1 - y0) * (x - x0) / (x1 - x0) }
}

pub fn byte(value: f64) -> i64 {
    if value.is_nan() || value <= 0.0 {
        return 0;
    }
    (value.min(16777215.0) as i64) & 255
}

pub fn chance(value: f64) -> i64 {
    byte(value).min(100)
}

pub fn quantity(value: f64) -> i64 {
    if value.is_nan() || value < 1.0 {
        return 1;
    }
    value.min(65535.0) as i64
}

/// Emits each pick until `max_count` (when set) is reached; returns how many leaves to keep.
pub fn emit_use_all(picks: &[Pick], max_count: i64, mut emit: impl FnMut(&Pick) -> i64) -> i64 {
    let mut total = 0;
    for pick in picks {
        total = emit(pick);
        if max_count != 0 && total >= max_count {
            return max_count;
        }
    }
    total
}

pub fn flags_of(row: &Value) -> i64 {
    match row.get("flags") {
        Some(Value::Number(n)) => n.as_i64().unwrap_or_else(|| n.as_f64().unwrap_or(0.0) as i64),
        _ => 0,
    }
}

pub fn entries_of(row: &Value) -> &[Value] {
    array_of(row, "entries")
}

pub fn conditions_of(value: &Value) -> &[Value] {
    array_of(value, "conditions")
}

fn array_of<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    value.get(key).and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

pub struct Roller<'a, R: Random> {
    pub curves: &'a HashMap<String, Vec<[f64; 2]>>,
    pub delegates: &'a HashMap<String, String>,
    pub host: &'a dyn Host,
    pub random: R,
}

impl<'a, R: Random> Roller<'a, R> {
    pub fn new(
        curves: &'a HashMap<String, Vec<[f64; 2]>>,
        delegates: &'a HashMap<String, String>,
        host: &'a dyn Host,
        random: R,
    ) -> Self {
        Self { curves, delegates, host, random }
    }

    pub fn roll(&mut self, row: &Value, level: i64, count: i64, force: i64) -> RollResult {
        let mut result = RollResult::default();
        if count == 0 {
            return result;
        }
        let level = level.max(1);
        let flags = flags_of(row);
        if self.host.has_subject() && !self.host.passes(conditions_of(row)) {
            return result;
        }
        let entries = entries_of(row);
        if flags & EACH_IN_COUNT != 0 {
            for _ in 0..count {
                if let Some(index) = self.single(row, level, force) {
                    result.picks.push(self.emit(entries, index));
                }
            }
        } else if flags & USE_ALL != 0 {
            if self.list_chance_none(row) {
                return result;
            }
            let passed = self.host.list_passed(level);
            for index in self.use_all(row, passed) {
                result.picks.push(self.emit(entries, index));
            }
            result.multiplier = count;
            result.max_count = byte(self.resolve(row.get("max_count"), 0.0));
        } else {
            if let Some(index) = self.single(row, level, force) {
                result.picks.push(self.emit(entries, index));
            }
            result.multiplier = count;
        }
        result
    }

    pub fn resolve(&self, value: Option<&Value>, default: f64) -> f64 {
        let Some(value) = value.filter(|v| v.is_object()) else { return default };
        let literal = number(value.get("value")).unwrap_or(default);
        let mut source = literal;
        if let Some(found) = truthy_str(value.get("global")).and_then(|g| self.host.global_value(g)) {
            source = found;
        }
        let Some(curve) = truthy_str(value.get("curve")) else { return source };
        match self.curves.get(curve) {
            None => literal,
            Some(points) => curve_at(points, source),
        }
    }

    /// Indexes into `row.entries`, in the order the roll walks them.
    pub fn entry_order(&self, row: &Value) -> Vec<usize> {
        let mut order: Vec<usize> = Vec::new();
        let mut levels: Vec<i64> = Vec::new();
        let record_order = flags_of(row) & (FIRST_MATCH | WEIGHTED) != 0;
        for (index, entry) in entries_of(row).iter().enumerate() {
            let level = self.level_of(entry);
            let mut at = order.len();
            if !record_order && !order.is_empty() {
                let (mut low, high) = (0i64, order.len() as i64 - 1);
                let mut found = None;
                while found.is_none() && low <= high {
                    let mid = low + (high - low) / 2;
                    if level <= levels[mid as usize] {
                        found = Some(mid);
                    } else {
                        low = mid + 1;
                    }
                }
                at = found.unwrap_or(low) as usize;
            }
            order.insert(at, index);
            levels.insert(at, level);
        }
        order
    }

    pub fn level_of(&self, entry: &Value) -> i64 {
        let value = self.resolve(entry.get("level"), 1.0);
        if value > 0.0 { value.min(65535.0) as i64 } else { 0 }
    }

    pub fn weight(&self, entry: &Value) -> i64 {
        let value = self.resolve(entry.get("chance_none"), 0.0);
        if value > 0.0 { value.min(65535.0) as i64 } else { 0 }
    }

    fn list_chance_none(&mut self, row: &Value) -> bool {
        let percent = chance(self.resolve(row.get("chance_none"), 0.0));
        percent != 0 && self.random.integer(0, 100) < percent
    }

    fn entry_chance_none(&self, entry: &Value) -> i64 {
        chance(self.resolve(entry.get("chance_none"), 0.0))
    }

    fn single(&mut self, row: &Value, level: i64, force: i64) -> Option<usize> {
        if self.list_chance_none(row) {
            return None;
        }
        let passed = self.host.list_passed(level);
        let candidates = self.candidates(row, passed, force);
        if candidates.is_empty() {
            return None;
        }
        if flags_of(row) & WEIGHTED != 0 {
            self.weighted(row, &candidates)
        } else {
            self.uniform(row, &candidates)
        }
    }

    /// Indexes into `row.entries` that the roll may pick from.
    pub fn candidates(&self, row: &Value, roll_level: i64, force: i64) -> Vec<usize> {
        let flags = flags_of(row);
        let entries = entries_of(row);
        let all_levels = force == FORCE_ALWAYS || (force == FORCE_DEFAULT && flags & ALL_LEVELS != 0);
        let mut shift = force == FORCE_SHIFT_UP && flags & SHIFT_UP != 0;
        let mut level = roll_level;
        let mut baseline = if all_levels { -1 } else { level };
        let mut band = 0;
        let mut reached = false;
        let mut out: Vec<usize> = Vec::new();
        for index in self.entry_order(row) {
            let entry = &entries[index];
            let entry_level = self.level_of(entry);
            if entry_level > level {
                if !shift {
                    break;
                }
                out.clear();
                band = 0;
                level = entry_level;
                baseline = entry_level;
                shift = false;
            }
            if entry_level > band && (band == 0 || !reached) {
                if entry_level >= baseline {
                    reached = true;
                }
                band = entry_level;
                if !all_levels {
                    out.clear();
                }
            }
            if self.host.passes(conditions_of(entry)) {
                out.push(index);
            }
            if flags & FIRST_MATCH != 0 && !out.is_empty() {
                break;
            }
        }
        out
    }

    fn uniform(&mut self, row: &Value, candidates: &[usize]) -> Option<usize> {
        let index = candidates[self.random.integer(0, candidates.len() as i64) as usize];
        let percent = self.entry_chance_none(&entries_of(row)[index]);
        if percent != 0 && self.random.integer(0, 100) <= percent {
            return None;
        }
        Some(index)
    }

    fn weighted(&mut self, row: &Value, candidates: &[usize]) -> Option<usize> {
        let entries = entries_of(row);
        let total: i64 = candidates.iter().map(|&i| self.weight(&entries[i])).sum();
        let roll = (self.random.unit() * total as f64) as i64;
        let mut cumulative = 0;
        for &index in candidates {
            cumulative += self.weight(&entries[index]);
            if roll <= cumulative {
                return Some(index);
            }
        }
        None
    }

    fn use_all(&mut self, row: &Value, level: i64) -> Vec<usize> {
        let mut out = Vec::new();
        for (index, entry) in entries_of(row).iter().enumerate() {
            if self.level_of(entry) > level {
                continue;
            }
            let percent = self.entry_chance_none(entry);
            if percent != 0 && self.random.integer(0, 100) <= percent {
                continue;
            }
            if !self.host.passes(conditions_of(entry)) {
                continue;
            }
            out.push(index);
        }
        out
    }

    fn emit(&self, entries: &[Value], index: usize) -> Pick {
        let entry = &entries[index];
        let form = entry.get("form").and_then(Value::as_str).unwrap_or("");
        let form = self.delegates.get(form).map_or(form, String::as_str).to_string();
        Pick { entry: index, form, quantity: quantity(self.resolve(entry.get("count"), 1.0)) }
    }
}

fn number(value: Option<&Value>) -> Option<f64> {
    match value? {
        Value::Number(n) => n.as_f64(),
        Value::Bool(b) => Some(f64::from(u8::from(*b))),
        _ => None,
    }
}

fn truthy_str(value: Option<&Value>) -> Option<&str> {
    value.and_then(Value::as_str).filter(|s| !s.is_empty())
}

/// The seeded generator behind `sample`; shared by the host's random-percent checks and the roller.
#[derive(Clone)]
pub struct SimRng(pub std::rc::Rc<std::cell::RefCell<rand_pcg::Pcg64>>);

impl SimRng {
    pub fn below(&self, bound: u64) -> u64 {
        use rand_core::Rng;
        ((u128::from(self.0.borrow_mut().next_u64()) * u128::from(bound)) >> 64) as u64
    }
}

impl Random for SimRng {
    fn integer(&mut self, minimum: i64, maximum_exclusive: i64) -> i64 {
        minimum + self.below((maximum_exclusive - minimum) as u64) as i64
    }

    fn unit(&mut self) -> f64 {
        use rand_core::Rng;
        (self.0.borrow_mut().next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }
}
