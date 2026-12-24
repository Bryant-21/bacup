//! BACUP driver API: the contract between the BACUP UI, `bacup-regen` and the regen pipeline.
//!
//! # Event-stream recording format (`*.ndjson`; the repo .gitignore hides `*.jsonl`)
//!
//! One JSON object per line, UTF-8, `\n` separated; blank lines and lines starting with `#`
//! are ignored. Every object has a `"type"`. The run events are dumped as
//! they are, with three exceptions listed below:
//!
//! ```text
//! {"type":"status","message":"Starting conversion"}
//! {"type":"phase_start","data":{"phase":0,"phase_name":"Prepare Conversion","total_items":4,"completed_items":0,"current_item":"Verifying game installations","status":"running","error":null,"elapsed_seconds":null}}
//! {"type":"item_progress","data":{...PhaseProgress...}}
//! {"type":"phase_complete","data":{...PhaseProgress...}}
//! {"type":"log","level":"INFO","message":"..."}
//! {"type":"error","message":"...","details":"traceback"}
//! {"type":"complete","mod_path":"...","summary":{"exit_code":0,"deployed":true,"elapsed_seconds":12.5,...}}
//! ```
//!
//! `data` is a serialized [`PhaseProgress`]; `summary` carries the keys the UI reads
//! from the completion dict (see [`FinalReport`]; missing keys take defaults).
//! A run stream ends with exactly one of `complete`, `error` or `preflight_failed`.
//!
//! Exceptions to "dump the dict as is":
//! 1. Preflight failure. A `complete` event with `summary.preflight_report` is recorded
//!    instead as `{"type":"preflight_failed","required_missing":[{"label","checked_path","fix_hint"}],"optional_missing":[...],"store_installs":[]}`.
//! 2. Cancellation. Record the run's final `complete` with `"cancelled":true` in `summary`.
//! 3. Phase `status` may also be `"skipped"`.
//!
//! Three extra line types are not run events and are never sent to the receiver:
//! * `{"type":"preflight", ...}`: the [`PreflightResult`] that `Driver::preflight` returns
//!   (same fields as `preflight_failed`).
//! * `{"type":"space_check","volumes":[{"key","path","labels","required_bytes","total_bytes","free_bytes"}],"usage":{"extracted","mod_output","mod_ba2","deployed_ba2"}}`
//!   the [`SpaceCheck`] that `Driver::space_check` returns (`free_bytes` null = unmeasurable).
//! * `{"type":"delay","ms":250}`: sleep before the next line when the driver replays in
//!   real time ([`FakeDriver::realtime`]).
//!
//! A recording holds one run; the preflight and space_check lines may sit anywhere.

pub mod animation;
pub mod api;
pub mod asset_phases;
pub mod asset_plan;
pub mod assets;
pub mod behavior;
pub mod catalogs;
pub mod cli;
pub mod fake;
pub mod formkey;
pub mod model;
pub mod pipeline;
pub mod real_driver;
pub mod record;
pub mod regen;
pub mod system;
pub mod tales_ui;
pub mod services;
pub mod services_impl;
pub mod util;
pub mod unified;
pub mod unreal_import;

pub use api::*;
pub use fake::FakeDriver;
