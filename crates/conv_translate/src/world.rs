//! The translate lane's explicit inputs (`World`) and what a rule returns (`Outcome`).
//!
//! A per-record rule is `fn(&World, &mut TRec) -> Outcome`; a pair's pre and post hooks are ordered `&[Rule]`
//! lists. `World` is frozen during the parallel passes (P, F): the mapper is read-only there and changes only in
//! the serial pass A.

use conv_core::error::ConversionError;
use std::fmt;
use std::sync::Arc;

use conv_core::plugin::Plugin;
use rustc_hash::FxHashMap;

use crate::registries::Registries;
use crate::plan::Defs;
use crate::rec::TRec;
use crate::site::{FormKey, PluginNames};

pub type Rule = fn(&World, &mut TRec) -> Outcome;

/// Namespaces of the Skyrim magic and skill runtime records the translator generates.
pub const SKYRIM_MAGIC_RUNTIME: &str = "B21_SkyrimMagicRuntime.esm";
pub const SKYRIM_SKILL_RUNTIME: &str = "B21_SkyrimSkillRuntime.esm";
pub const SKYRIM_RECIPE_FILTERS: &str = "B21_SkyrimRecipeFilters.esm";
/// Namespace of the race markers ([`crate::race_markers`]); a marker's local id is its source race's.
pub const RACE_MARKERS: &str = "B21_RaceMarkers.esm";

/// Plugin names rules write FormKeys into without a loaded plugin (FO4 actor values, the runtimes, the
/// FO76 XDI scene keyword).
const FIXED_PLUGINS: [&str; 6] = ["Fallout4.esm", SKYRIM_MAGIC_RUNTIME, SKYRIM_SKILL_RUNTIME, RACE_MARKERS, "XDI.esm", SKYRIM_RECIPE_FILTERS];

#[derive(Clone, Debug)]
pub struct RunConfig {
    pub source_game: String,
    pub target_game: String,
    pub output_plugin: String,
    pub target_localized: bool,
}

pub struct World {
    pub config: RunConfig,
    pub names: PluginNames,
    pub source: Arc<Plugin>,
    pub source_localized: bool,
    /// Source lstring id → text (default language, then `en`, then any).
    pub source_strings: FxHashMap<u32, String>,
    /// Source `GLOB` object id → its `FLTV` value.
    pub source_globals: FxHashMap<u32, f32>,
    /// Source masters, in the source's master order (may be fewer than `source.masters` in tests).
    pub source_masters: Vec<Arc<Plugin>>,
    pub masters: Vec<Arc<Plugin>>,
    pub source_defs: Arc<Defs>,
    pub target_defs: Arc<Defs>,
    /// source → target; read-only in passes P and F.
    pub mapper: FxHashMap<FormKey, FormKey>,
    pub registries: Registries,
}

impl World {
    pub fn new(
        config: RunConfig,
        source: Arc<Plugin>,
        source_localized: bool,
        source_strings: FxHashMap<u32, String>,
        source_masters: Vec<Arc<Plugin>>,
        masters: Vec<Arc<Plugin>>,
    ) -> Result<Self, ConversionError> {
        let mut names = PluginNames::default();
        names.intern(&source.name);
        for name in &source.masters {
            names.intern(name);
        }
        for master in &masters {
            names.intern(&master.name);
        }
        names.intern(&config.output_plugin);
        for name in FIXED_PLUGINS {
            names.intern(name);
        }
        let source_defs = Arc::new(Defs::for_game(&config.source_game)?);
        let target_defs = Arc::new(Defs::for_game(&config.target_game)?);
        let source_globals = global_values(&source);
        Ok(World {
            config,
            names,
            source,
            source_localized,
            source_strings,
            source_globals,
            source_masters,
            masters,
            source_defs,
            target_defs,
            mapper: FxHashMap::default(),
            registries: Registries::default(),
        })
    }

    /// The source FormKey a raw FormID in a source record means: a master index past the master list is the source itself. `None` for 0.
    pub fn source_key(&self, raw: u32) -> Option<FormKey> {
        if raw == 0 {
            return None;
        }
        let index = (raw >> 24) as usize;
        let plugin = self.source.masters.get(index).map_or(self.source.name.as_str(), String::as_str);
        let plugin = self.names.get(plugin).expect("source and its masters are interned at construction");
        Some(FormKey { plugin, local: raw & 0x00FF_FFFF })
    }

    pub fn exists(&self, key: FormKey) -> bool {
        self.sig_of(key).is_some()
    }

    pub fn sig_of(&self, key: FormKey) -> Option<[u8; 4]> {
        let name = self.names.name(key.plugin);
        let plugin = std::iter::once(&self.source).chain(&self.source_masters).chain(&self.masters).find(|p| p.name.eq_ignore_ascii_case(name))?;
        plugin.sig((plugin.own_index() << 24) | (key.local & 0x00FF_FFFF))
    }
}

fn global_values(source: &Plugin) -> FxHashMap<u32, f32> {
    let mut values = FxHashMap::default();
    for &id in source.form_ids(b"GLOB") {
        let Some(rec) = source.read(id) else { continue };
        if let Some(v) = rec.first(b"FLTV").and_then(|d| d.get(..4)) {
            values.insert(id & 0x00FF_FFFF, f32::from_le_bytes(v.try_into().unwrap()));
        }
    }
    values
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Decision {
    pub kind: &'static str,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Warning {
    pub kind: &'static str,
    pub detail: String,
}

impl Warning {
    pub fn new(kind: &'static str, detail: impl Into<String>) -> Self {
        Warning { kind, detail: detail.into() }
    }
}

impl fmt::Display for Warning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.detail.is_empty() { f.write_str(self.kind) } else { write!(f, "{}:{}", self.kind, self.detail) }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Deferred {
    FnvLegacyScripting,
    V2Pipeline,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    Keep,
    Drop(Decision),
    Defer(Deferred),
    Fail(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outcome {
    pub verdict: Verdict,
    pub warnings: Vec<Warning>,
}

impl Outcome {
    pub const KEEP: Outcome = Outcome { verdict: Verdict::Keep, warnings: Vec::new() };

    pub fn drop(kind: &'static str, message: impl Into<String>) -> Self {
        Outcome { verdict: Verdict::Drop(Decision { kind, message: message.into() }), warnings: Vec::new() }
    }

    pub fn fail(message: impl Into<String>) -> Self {
        Outcome { verdict: Verdict::Fail(message.into()), warnings: Vec::new() }
    }

    pub fn warn(mut self, warning: Warning) -> Self {
        self.warnings.push(warning);
        self
    }
}

/// Runs `rules` in order; stops at the first verdict other than `Keep`. Warnings accumulate in order.
pub fn run_rules(world: &World, rec: &mut TRec, rules: &[Rule]) -> Outcome {
    let mut warnings = Vec::new();
    for rule in rules {
        let outcome = rule(world, rec);
        warnings.extend(outcome.warnings);
        if outcome.verdict != Verdict::Keep {
            return Outcome { verdict: outcome.verdict, warnings };
        }
    }
    Outcome { verdict: Verdict::Keep, warnings }
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_core::plugin::{Rec, Sub};

    fn world() -> World {
        let glob = Rec {
            sig: *b"GLOB",
            form_id: 0x01_000800,
            flags: 0,
            version_control: 0,
            form_version: 131,
            version2: 0,
            subs: vec![Sub { sig: *b"FLTV", data: 2.5f32.to_le_bytes().to_vec() }],
        };
        let source = Plugin::from_records("Src.esm", &["Fallout4.esm"], &[glob]).unwrap();
        let config = RunConfig {
            source_game: "fo76".into(),
            target_game: "fo4".into(),
            output_plugin: "Out.esm".into(),
            target_localized: true,
        };
        World::new(config, Arc::new(source), false, FxHashMap::default(), Vec::new(), Vec::new()).unwrap()
    }

    #[test]
    fn rules_run_in_order_and_stop_at_a_verdict() {
        fn tag(_: &World, r: &mut TRec) -> Outcome {
            r.flags += 1;
            Outcome::KEEP.warn(Warning::new("tagged", ""))
        }
        fn stop(_: &World, _: &mut TRec) -> Outcome {
            Outcome::drop("skip_records", "sig X in skip_records").warn(Warning::new("w", "d"))
        }
        let w = world();
        let mut r = TRec {
            sig: *b"MISC",
            key: FormKey { plugin: 0, local: 1 },
            flags: 0,
            version_control: 0,
            form_version: 0,
            version2: 0,
            subs: Vec::new(),
            sites: Vec::new(),
            warnings: Vec::new(),
        };
        let out = run_rules(&w, &mut r, &[tag, stop, tag]);
        assert_eq!(r.flags, 1);
        assert!(matches!(out.verdict, Verdict::Drop(ref d) if d.kind == "skip_records"));
        assert_eq!(out.warnings.iter().map(ToString::to_string).collect::<Vec<_>>(), ["tagged", "w:d"]);
    }
}
