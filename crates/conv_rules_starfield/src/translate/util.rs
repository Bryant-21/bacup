//! Small helpers shared by the Starfield rules.

use std::sync::{Mutex, OnceLock};

use conv_rules_fo76::translate::fields::{Entry, V};
use conv_translate::default::Kind;
use conv_translate::driver::Cand;
use conv_translate::world::Warning;
use rustc_hash::FxHashSet;

/// FO4 game units per Starfield NIF-space unit. Starfield's `havok_scale` is 1.0 (real-world meters),
/// FO4's is 69.99125. Ground truth: `Starfield.esm` STAT `023C1D2` (`AK_Ext_Bld_Door_Static_01`), a
/// ~1.6 m × 2.4 m door, is a plausible FO4 door bound (57 × 168 units) only at this factor.
pub const STARFIELD_METERS_TO_FO4_UNITS: f32 = 69.99125;

/// A warning whose whole text is its kind.
// shortcut: leaks each distinct text once (a few hundred kinds per run at most); upgrade if
// warnings ever carry per-record detail without a `kind:` prefix.
pub fn warning(text: &str) -> Warning {
    static KINDS: OnceLock<Mutex<FxHashSet<&'static str>>> = OnceLock::new();
    let mut kinds = KINDS.get_or_init(Default::default).lock().unwrap();
    let kind = match kinds.get(text) {
        Some(k) => *k,
        None => {
            let k: &'static str = Box::leak(text.to_owned().into_boxed_str());
            kinds.insert(k);
            k
        }
    };
    Warning::new(kind, "")
}

/// Adds a record warning unless the record already has it.
pub fn warn_once(c: &mut Cand, text: &str) -> Option<Warning> {
    let w = warning(text);
    if c.rec.warnings.contains(&w) {
        return None;
    }
    c.rec.warnings.push(w.clone());
    Some(w)
}

pub fn int(e: &Entry) -> Option<u64> {
    match e.v() {
        V::Uint(n) => Some(n),
        V::Int(n) => Some(n as u64),
        _ => None,
    }
}

/// Writes an integer at the entry's own width.
pub fn set_int(e: &mut Entry, value: u64) {
    let width = e.data.len().min(8);
    e.data = value.to_le_bytes()[..width].to_vec();
}

pub fn set_bytes(e: &mut Entry, data: Vec<u8>) {
    e.data = data;
    e.kind = Kind::Bytes;
    e.sites.clear();
}

pub fn f32_at(b: &[u8], off: usize) -> f32 {
    f32::from_le_bytes(b[off..off + 4].try_into().unwrap())
}

pub fn u32_at(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes(b[off..off + 4].try_into().unwrap())
}

pub fn finite_or_zero(value: f32) -> f32 {
    if value.is_finite() { value } else { 0.0 }
}
