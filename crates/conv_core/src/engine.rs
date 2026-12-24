//! A record rule is a pure function of (world, record) giving a changed record or `None`; a set rule is any
//! `fn(&mut World) -> ...`. The engine owns iteration, parallelism, determinism and commit.

use crate::error::ConversionError;
use rayon::prelude::*;

use crate::plugin::{Rec, Sig};
use crate::world::World;

/// Rules see only committed state, so the result does not depend on thread count or iteration order.
pub fn per_record<F>(world: &mut World<'_>, sigs: &[Sig], rule: F) -> usize
where
    F: Fn(&World<'_>, Rec) -> Option<Rec> + Sync,
{
    let frozen = &*world;
    let ids: Vec<u32> = sigs.iter().flat_map(|sig| frozen.target_form_ids(sig)).collect();
    let changed: Vec<Rec> =
        ids.par_iter().filter_map(|&raw| frozen.target_record(raw)).filter_map(|rec| rule(frozen, rec)).collect();
    let count = changed.len();
    world.commit(changed);
    count
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RuleReport {
    pub rule: &'static str,
    pub changed: usize,
    pub added: usize,
    pub deleted: usize,
    pub warnings: Vec<String>,
    pub diagnostics: Vec<String>,
    pub message: Option<String>,
    /// The rule failed: the pipeline stops the run and writes nothing back.
    pub error: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub rules: Vec<RuleReport>,
}

impl Report {
    pub fn changed(&mut self, rule: &'static str, count: usize) {
        self.entry(rule).changed += count;
    }

    pub fn added(&mut self, rule: &'static str, count: usize) {
        self.entry(rule).added += count;
    }

    pub fn deleted(&mut self, rule: &'static str, count: usize) {
        self.entry(rule).deleted += count;
    }

    pub fn warn(&mut self, rule: &'static str, message: String) {
        self.entry(rule).warnings.push(message);
    }

    pub fn diagnostic(&mut self, rule: &'static str, line: String) {
        self.entry(rule).diagnostics.push(line);
    }

    pub fn message(&mut self, rule: &'static str, message: String) {
        self.entry(rule).message = Some(message);
    }

    pub fn fail(&mut self, rule: &'static str, error: String) {
        self.entry(rule).error = Some(error);
    }

    /// The first failure, as `rule: error`.
    pub fn error(&self) -> Option<String> {
        self.rules.iter().find_map(|r| Some(format!("{}: {}", r.rule, r.error.as_ref()?)))
    }

    fn entry(&mut self, rule: &'static str) -> &mut RuleReport {
        match self.rules.iter().position(|r| r.rule == rule) {
            Some(i) => &mut self.rules[i],
            None => {
                self.rules.push(RuleReport { rule, ..RuleReport::default() });
                self.rules.last_mut().unwrap()
            }
        }
    }

    pub fn total_changed(&self) -> usize {
        self.rules.iter().map(|r| r.changed).sum()
    }

    /// One log line per rule, in the `[fixups_v2] finished` shape.
    pub fn log_lines(&self, elapsed_ms: u128) -> Vec<String> {
        self.rules
            .iter()
            .map(|r| {
                format!(
                    "[rules] finished {} changed={} dropped={} added={} warnings={} elapsed_ms={elapsed_ms}",
                    r.rule,
                    r.changed,
                    r.deleted,
                    r.added,
                    r.warnings.len()
                )
            })
            .collect()
    }
}

/// Built once per run for its game pair (schema offsets resolve in `build`).
pub trait RuleSet: Send + Sync {
    /// False only for rules that use neither run mappings (including their plugin names) nor allocator state.
    fn needs_mapper(&self) -> bool { true }

    fn run(&self, world: &mut World<'_>) -> Report;
}

#[derive(Clone, Copy)]
pub struct RuleFactory {
    /// The segment name taps use, without the `fixup:` prefix.
    pub name: &'static str,
    /// `None` when the rule set does not apply to this run (e.g. another game pair).
    pub build: BuildRules,
}

pub type BuildRules = fn(&RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError>;

/// What a rule set may know about the run when it is built. Asset-coupled rules read inputs from the extracted
/// folders and write only under `mod_path` (the harness passes a scratch folder there, never the real mod).
#[derive(Clone, Copy, Debug, Default)]
pub struct RunContext<'a> {
    pub source_game: &'a str,
    pub target_game: &'a str,
    pub source_extracted_dir: Option<&'a std::path::Path>,
    pub target_extracted_dir: Option<&'a std::path::Path>,
    pub mod_path: Option<&'a std::path::Path>,
    pub whole_plugin: bool,
    /// The slice's root signature; `None` for a whole plugin.
    pub root_sig: Option<crate::plugin::Sig>,
    /// The placed children of worldspace cells are not in the target yet (FO76 copies them later).
    pub defer_placed_child_ref_class: bool,
    pub nif_assets: bool,
    /// FNV/FO3 power armor becomes FO4 frame power armor: piece armors, a set list and a frame to enter.
    pub frame_power_armor: bool,
    /// Translate-time state of a whole-plugin run (`FullPluginRunState::unresolved_source_ref_owners`):
    /// `(source FormKey, owner FormKey)` per reference to a source record the translator left unmapped.
    pub unresolved_source_refs: &'a [(crate::mapper::NamedKey, crate::mapper::NamedKey)],
    /// Output-plugin object ids translate reserved but skipped (with receipts); references to them are nulled.
    pub dropped_output_object_ids: &'a [u32],
}

impl RunContext<'_> {
    pub fn is_pair(&self, source: &str, target: &str) -> bool {
        self.source_game.eq_ignore_ascii_case(source) && self.target_game.eq_ignore_ascii_case(target)
    }
}
