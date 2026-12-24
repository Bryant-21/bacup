//! Records whose embedded raw FormIDs and actor-value indices must resolve through the run's mapper, so the pass runs in pass A
//! right after allocation (`on_allocate`). Each normaliser returns its report; [`step`] registers the target identities it
//! chose (the mapper then keeps them) and renders the diagnostics: warning-level lines become run warnings, every line (info
//! too) is kept on the record as [`SerialLog`]. A WRLD the normaliser rejects is dropped without a decision; an IDLE whose
//! conditions fail is dropped the same way.

use std::sync::Mutex;

use rustc_hash::FxHashSet;

use conv_translate::driver::mapper::Mapper;
use conv_translate::driver::Cand;
use conv_translate::site::FormKey;
use conv_translate::world::{Outcome, Warning, World};

use super::Family;

/// The serial diagnostics of one record, in order (the run log's `legacy_serial:` lines).
#[derive(Debug, Default)]
pub struct SerialLog(pub Vec<String>);

impl SerialLog {
    pub fn lines(c: &Cand) -> Vec<String> {
        c.note::<SerialLog>().map(|l| l.0.clone()).unwrap_or_default()
    }
}

pub struct Diag {
    pub warning: bool,
    pub message: String,
}

impl Diag {
    pub fn new(warning: bool, message: String) -> Self {
        Diag { warning, message }
    }
}

#[derive(Default)]
pub struct Normalized {
    /// Target keys the normaliser wrote (mapped to themselves so the walk leaves them).
    pub targets: Vec<FormKey>,
    pub diagnostics: Vec<Diag>,
    /// The record leaves the run.
    pub drop: bool,
}

/// A PERK is normalised once per source key.
#[derive(Default)]
pub struct State {
    perks: Mutex<FxHashSet<FormKey>>,
}

pub fn step(world: &World, mapper: &mut Mapper, c: &mut Cand, family: Family, state: &State) -> Outcome {
    let prefix = format!("legacy_serial:{}:{:06X}", String::from_utf8_lossy(&c.rec.sig), c.rec.key.local);
    let out = match &c.rec.sig {
        b"IDLE" => super::idles::normalize_source_idle_conditions(world, mapper, c, family),
        b"MGEF" => super::mgef::normalize(world, mapper, c, family, &prefix),
        b"ALCH" | b"ENCH" | b"SPEL" => super::magic::normalize(world, mapper, c, family, &prefix),
        b"WRLD" => super::wrld::normalize(world, c, family, &prefix),
        sig if super::conditions::RECORD_CONDITION_SIGNATURES.contains(&sig) => super::conditions::normalize_record_conditions(mapper, c, family, &prefix),
        b"PERK" => {
            if !state.perks.lock().unwrap().insert(c.source) {
                Normalized { diagnostics: vec![Diag::new(false, format!("{prefix}:perk_already_normalized"))], ..Normalized::default() }
            } else {
                super::perk::normalize(world, mapper, c, family, &prefix)
            }
        }
        _ => return Outcome::KEEP,
    };
    for target in &out.targets {
        mapper.add_mapping(*target, *target);
    }
    let mut outcome = if out.drop { Outcome::drop("", String::new()) } else { Outcome::KEEP };
    for d in &out.diagnostics {
        if d.warning {
            outcome.warnings.push(Warning::new("legacy_serial", d.message.strip_prefix("legacy_serial:").unwrap_or(&d.message).to_string()));
        }
    }
    if !out.diagnostics.is_empty() {
        c.notes.push(Box::new(SerialLog(out.diagnostics.into_iter().map(|d| d.message).collect())));
    }
    outcome
}
