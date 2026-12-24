//! The catalog writers as they were before the raw-record port (verbatim, test-only). The whole-plugin catalog gate runs
//! them beside the ported writers; this folder goes with `source_read`.

#![allow(dead_code)]

mod actor_stats;
pub(crate) mod bow_stagger;
pub(crate) mod magic_output;
pub(crate) mod riding;
pub(crate) mod shouts_runtime;
pub(crate) mod weapons_runtime;
pub(crate) mod gate;
