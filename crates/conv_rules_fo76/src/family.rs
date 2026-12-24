//! The rule-set shell the validation-sweep and misc families share: a run function returns a [`Tally`] that
//! the shell writes into the world.

use conv_core::error::ConversionError;
use std::path::PathBuf;

use conv_core::engine::{Report, RuleSet, RunContext};
use conv_core::plugin::{Rec, Sig};
use conv_core::world::World;

#[derive(Clone, Debug, Default)]
pub struct Ctx {
    pub source_game: String,
    pub target_game: String,
    pub source_extracted_dir: Option<PathBuf>,
    pub target_extracted_dir: Option<PathBuf>,
    pub mod_path: Option<PathBuf>,
    pub whole_plugin: bool,
    pub root_sig: Option<Sig>,
    pub defer_placed_child_ref_class: bool,
    pub dropped_output_object_ids: Vec<u32>,
    pub frame_power_armor: bool,
}

impl Ctx {
    pub fn of(run: &RunContext<'_>) -> Self {
        Self {
            source_game: run.source_game.to_ascii_lowercase(),
            target_game: run.target_game.to_ascii_lowercase(),
            source_extracted_dir: run.source_extracted_dir.map(PathBuf::from),
            target_extracted_dir: run.target_extracted_dir.map(PathBuf::from),
            mod_path: run.mod_path.map(PathBuf::from),
            whole_plugin: run.whole_plugin,
            root_sig: run.root_sig,
            defer_placed_child_ref_class: run.defer_placed_child_ref_class,
            dropped_output_object_ids: run.dropped_output_object_ids.to_vec(),
            frame_power_armor: run.frame_power_armor,
        }
    }
}

/// What a rule did. `upserts` replace in place (or append when new); a FormID in both `deletes` and `upserts`
/// moves to the end of its group; other `deletes` are removed.
#[derive(Debug, Default)]
pub struct Tally {
    pub upserts: Vec<Rec>,
    pub deletes: Vec<u32>,
    pub changed: u32,
    pub added: u32,
    pub dropped: u32,
    pub warnings: Vec<String>,
    pub diagnostics: Vec<String>,
    pub message: Option<String>,
}

pub type RunFn = fn(&mut World<'_>, &Ctx) -> Result<Tally, ConversionError>;

pub struct Rule {
    pub name: &'static str,
    pub run: RunFn,
    pub ctx: Ctx,
}

impl RuleSet for Rule {
    fn run(&self, world: &mut World<'_>) -> Report {
        let tally = (self.run)(world, &self.ctx);
        write_tally(world, self.name, tally)
    }
}

pub fn write_tally(world: &mut World<'_>, name: &'static str, tally: Result<Tally, ConversionError>) -> Report {
    let mut report = Report::default();
    let tally = match tally {
        Ok(tally) => tally,
        Err(error) => {
            report.fail(name, error.to_string());
            return report;
        }
    };
    for id in tally.deletes.iter().filter(|id| !tally.upserts.iter().any(|r| r.form_id == **id)) {
        world.delete(*id);
    }
    for rec in tally.upserts {
        if tally.deletes.contains(&rec.form_id) {
            world.move_to_end(rec);
        } else {
            world.commit(vec![rec]);
        }
    }
    report.changed(name, tally.changed as usize);
    report.added(name, tally.added as usize);
    report.deleted(name, tally.dropped as usize);
    tally.warnings.into_iter().for_each(|w| report.warn(name, w));
    tally.diagnostics.into_iter().for_each(|d| report.diagnostic(name, d));
    if let Some(message) = tally.message {
        report.message(name, message);
    }
    report
}

/// `rule!(FACTORY, "segment_name", module::run, applies)` (or `"sweep@N" => "visitor_name"`). A rule set
/// whose `applies(&RunContext)` is false is skipped as `not_applicable`.
macro_rules! rule {
    ($factory:ident, $name:literal, $run:path, $applies:expr) => {
        $crate::family::rule!($factory, $name => $name, $run, $applies);
    };
    ($factory:ident, $name:literal => $report:literal, $run:path, $applies:expr) => {
        pub const $factory: conv_core::engine::RuleFactory = conv_core::engine::RuleFactory {
            name: $name,
            build: |run| {
                let applies: fn(&conv_core::engine::RunContext<'_>) -> bool = $applies;
                Ok(applies(run).then(|| {
                    Box::new($crate::family::Rule { name: $report, run: $run, ctx: $crate::family::Ctx::of(run) })
                        as Box<dyn conv_core::engine::RuleSet>
                }))
            },
        };
    };
}
pub(crate) use rule;

pub fn always(_: &RunContext<'_>) -> bool {
    true
}

pub fn fo76_to_fo4(run: &RunContext<'_>) -> bool {
    run.is_pair("fo76", "fo4")
}

pub fn targets_fo4(run: &RunContext<'_>) -> bool {
    run.target_game.eq_ignore_ascii_case("fo4")
}

pub fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(data.get(at..at + 4)?.try_into().ok()?))
}

pub fn editor_id(rec: &Rec) -> Option<String> {
    rec.first(b"EDID").map(zstring)
}

pub fn zstring(data: &[u8]) -> String {
    let data = &data[..data.iter().position(|b| *b == 0).unwrap_or(data.len())];
    match std::str::from_utf8(data) {
        Ok(text) => text.to_string(),
        Err(_) => data.iter().map(|b| *b as char).collect(),
    }
}

/// The record-header form version converted records carry (`conversion::target_write`); 581 is the
/// `Starfield.esm` version the Starfield schema came from.
pub fn target_form_version(target_game: &str) -> u16 {
    if target_game.eq_ignore_ascii_case("starfield") { 581 } else { 131 }
}

pub fn target_sigs(defs: &conv_core::defs::Defs) -> Vec<Sig> {
    let mut sigs: Vec<Sig> = defs.recs.keys().copied().collect();
    sigs.sort_unstable();
    sigs
}

#[derive(Clone, Debug, PartialEq)]
pub struct FormidSlot {
    pub offset: usize,
    pub targets: Vec<Sig>,
    pub null_allowed: bool,
    pub path: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FormidLayout {
    pub stride: usize,
    pub slots: Vec<FormidSlot>,
}

impl FormidLayout {
    pub fn slots_in(&self, len: usize) -> impl Iterator<Item = (usize, &FormidSlot)> + '_ {
        let rows = if self.stride == 0 || len % self.stride != 0 { 0 } else { len / self.stride };
        (0..rows).flat_map(move |row| self.slots.iter().map(move |slot| (row * self.stride + slot.offset, slot)))
    }

    pub fn accepts(slot: &FormidSlot, sig: &Sig) -> bool {
        slot.targets.iter().any(|t| t == sig)
    }
}

/// The FormID slots the target schema declares for `sub` in `rec` at `form_version`. `None` when it declares
/// none, the payload is a value-selected union (its arm depends on a sibling value), or same-signature specs
/// disagree.
pub fn formid_layout(schema: &esp_authoring_core::plugin_runtime::CompiledSchema, rec: &str, sub: &str, form_version: u16) -> Option<FormidLayout> {
    let mut layouts = schema.record_def(rec)?.subrecords.iter().filter(|s| s.id == sub).map(|spec| spec_formid_layout(spec, form_version));
    let first = layouts.next()?;
    if layouts.any(|other| other != first) {
        return None;
    }
    first.filter(|l| !l.slots.is_empty())
}

fn spec_formid_layout(spec: &esp_authoring_core::plugin_runtime::SchemaSubrecordJson, form_version: u16) -> Option<FormidLayout> {
    let sig = |t: &String| <Sig>::try_from(t.as_bytes()).ok();
    if spec.codec.as_deref() == Some("formid_array") {
        let field = spec.fields.first();
        let targets = field.map_or(&spec.formlink_targets, |f| &f.formlink_targets);
        let null_allowed = field.map_or(spec.null_allowed, |f| f.null_allowed);
        let path = format!("{}.{}", spec.id, field.map_or("formid", |f| f.id.as_str()));
        return Some(FormidLayout { stride: 4, slots: vec![FormidSlot { offset: 0, targets: targets.iter().filter_map(sig).collect(), null_allowed, path }] });
    }
    if !spec.union_variants.is_empty() && spec.union_selector.as_deref() != Some("record_form_version") {
        return None;
    }
    let row_spec = spec.codec.as_deref().and_then(|c| c.strip_prefix("array_struct:")).map(|tokens| {
        let mut row = spec.clone();
        row.codec = Some(format!("struct:{tokens}"));
        row
    });
    let spec = row_spec.as_ref().unwrap_or(spec);
    let layout = esp_authoring_core::plugin_runtime::CompiledSchema::struct_field_layout_for_spec(spec, Some(form_version));
    let stride = layout.iter().map(|f| f.offset + f.width).max().unwrap_or(0);
    let slots = layout
        .iter()
        .filter(|f| f.width == 4 && !f.formlink_targets.is_empty())
        .map(|f| FormidSlot { offset: f.offset, targets: f.formlink_targets.iter().filter_map(sig).collect(), null_allowed: f.null_allowed, path: f.field_path.clone() })
        .collect();
    Some(FormidLayout { stride, slots })
}

#[cfg(test)]
mod formid_layout_tests {
    use super::*;

    #[test]
    fn struct_scalar_and_array_slots_come_from_the_fo4_schema() {
        let schema = esp_authoring_core::plugin_runtime::compiled_schema_for_game_str("fo4").unwrap();
        let ipds = formid_layout(&schema, "IPDS", "PNAM", 131).unwrap();
        assert_eq!(ipds.stride, 8);
        let slots: Vec<_> = ipds.slots_in(8).map(|(at, s)| (at, s.targets.clone(), s.null_allowed)).collect();
        assert_eq!(slots, vec![(0, vec![*b"MATT"], false), (4, vec![*b"IPCT"], false)]);
        let kywd = formid_layout(&schema, "KYWD", "DATA", 131).unwrap();
        assert_eq!(kywd.slots_in(4).map(|(at, s)| (at, s.targets.clone())).collect::<Vec<_>>(), vec![(0, vec![*b"AORU"])]);
        let xclr = formid_layout(&schema, "CELL", "XCLR", 131).unwrap();
        assert_eq!(xclr.slots_in(12).count(), 3);
        assert_eq!(xclr.slots_in(6).count(), 0, "a partial row is not read");
        assert!(formid_layout(&schema, "KYWD", "DNAM", 131).is_none(), "a zstring has no FormID slots");
        let rdot = formid_layout(&schema, "REGN", "RDOT", 131).unwrap();
        assert_eq!(rdot.slots_in(104).map(|(at, _)| at).collect::<Vec<_>>(), vec![0, 52], "array_struct rows repeat by stride");
    }
}
