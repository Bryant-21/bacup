//! Offline gates against the baseline dumps (`translate-baseline-dumps/`, README there): a streaming loader
//! for every dump file, the decode step in dump representation, and the step gate that counts mismatches by
//! cause.

pub mod decode_step;
pub mod driver_gate;
pub mod emit_gate;
pub mod gate;
pub mod kernel_gate;
pub mod load;
pub mod map_gate;
pub mod normalize_gate;
pub mod tail_gate;
