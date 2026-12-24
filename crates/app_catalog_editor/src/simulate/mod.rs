//! `Hooks` carries pieces that live in other editor modules (condition templates, Tales fallback findings);
//! without them condition text falls back to plain wording and no list falls back.

use std::collections::{BTreeMap, HashMap};

use serde_json::Value;

pub mod checks;
pub mod preview;
pub mod roll;

pub use preview::{preview_list, sample};

#[derive(Debug, Clone)]
pub struct Situation {
    pub level: i64,
    pub in_seventysix: bool,
    pub region: Option<String>,
    pub location_keywords: Vec<String>,
    pub hour: Option<i64>,
    pub has_subject: bool,
    pub subject_is_player: bool,
    /// Checks that can't be worked out offline, keyed by `UnknownCheck::key`; missing keys mean "ask".
    pub assume: HashMap<String, bool>,
    /// FormKey to display name, for plain-words reasons.
    pub names: HashMap<String, String>,
    /// FormKey to value, for value globals.
    pub globals: HashMap<String, f64>,
    /// Merged curves / regions / condition_forms / delegates sections.
    pub document: Value,
}

impl Default for Situation {
    fn default() -> Self {
        Self {
            level: 25,
            in_seventysix: true,
            region: None,
            location_keywords: Vec::new(),
            hour: None,
            has_subject: true,
            subject_is_player: false,
            assume: HashMap::new(),
            names: HashMap::new(),
            globals: HashMap::new(),
            document: Value::Null,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct UnknownCheck {
    pub key: String,
    pub label: String,
    /// None: a list-wide check.
    pub entry_index: Option<usize>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EntryOutcome {
    pub index: usize,
    /// Chance this entry is among the picks; None when it can't be picked.
    pub odds: Option<f64>,
    pub eligible: bool,
    pub reasons: Vec<String>,
    pub unknowns: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ListPreview {
    /// False: out of scope here, Fallout 4 rolls the plugin record.
    pub used_by_tales: bool,
    /// True: Tales hands the whole list to Fallout 4's roll.
    pub falls_back: bool,
    pub fallback_reasons: Vec<String>,
    pub chance_none: f64,
    pub entries: Vec<EntryOutcome>,
    pub unknowns: Vec<UnknownCheck>,
    pub notes: Vec<String>,
}

/// A reason Tales rolls a list through Fallout 4 (`leveled_lists.fallback_findings`).
#[derive(Debug, Clone, PartialEq)]
pub struct Finding {
    pub item: Option<usize>,
    pub check: Option<usize>,
    pub reason: String,
    pub where_: String,
}

pub type ListResolver<'a> = &'a dyn Fn(&str) -> Option<Value>;
pub type TemplateSentence<'a> = &'a dyn Fn(&Value, &dyn Fn(&str) -> String) -> Option<String>;
pub type FallbackFindings<'a> = &'a dyn Fn(&Value, &Value, &dyn Fn(&str) -> String) -> Vec<Finding>;

#[derive(Default, Clone, Copy)]
pub struct Hooks<'a> {
    /// FormKey to the merged catalog entry of a child list, if any.
    pub resolve_list: Option<ListResolver<'a>>,
    /// Plain-words sentence for a condition the condition builder recognises.
    pub template_sentence: Option<TemplateSentence<'a>>,
    pub fallback_findings: Option<FallbackFindings<'a>>,
}

pub type Counts = BTreeMap<String, i64>;

/// Python `f"{x:g}"`.
pub(crate) fn fmt_g(x: f64) -> String {
    if x == 0.0 {
        return "0".to_string();
    }
    if !x.is_finite() {
        return if x.is_nan() { "nan" } else if x > 0.0 { "inf" } else { "-inf" }.to_string();
    }
    let scientific = format!("{x:.5e}");
    let (mantissa, exponent) = scientific.split_once('e').expect("exponent form");
    let exponent: i32 = exponent.parse().expect("exponent digits");
    let trim = |s: &str| {
        if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.').to_string() } else { s.to_string() }
    };
    if !(-4..6).contains(&exponent) {
        let sign = if exponent < 0 { '-' } else { '+' };
        return format!("{}e{sign}{:02}", trim(mantissa), exponent.abs());
    }
    trim(&format!("{x:.*}", (5 - exponent).max(0) as usize))
}

#[cfg(test)]
mod tests {
    use super::fmt_g;

    #[test]
    fn fmt_g_matches_python() {
        let cases = [
            (20.0, "20"), (0.5, "0.5"), (1234567.0, "1.23457e+06"), (0.0001, "0.0001"), (0.00001, "1e-05"),
            (-3.25, "-3.25"), (100000.0, "100000"), (999999.5, "1e+06"), (0.0, "0"), (18.0, "18"),
        ];
        for (value, text) in cases {
            assert_eq!(fmt_g(value), text, "{value}");
        }
    }
}
