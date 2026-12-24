//! MOVT rules.
//! - `retarget_moleminer_movement_speeds`: the six FO76 mole-miner stance MOVTs get fixed walk/run speeds in
//!   the four directional SPED slots. Not run when the FO76 behaviours are carried (fo76 -> fo4 with a mod
//!   path and an extracted tree), which is every regen.
//! - `normalize_movement_type_names`: MOVT.MNAM is matched case-insensitively against the `iState_<name>`
//!   variables of the source behaviour graphs and rewritten to the graph's exact spelling. A name spelled two
//!   ways across graphs is left alone.

use conv_core::error::ConversionError;
use std::collections::HashMap;
use std::path::Path;

use conv_core::plugin::{Rec, Sub};
use conv_core::world::World;

use super::creature::edid;
use super::creature::zstring;
use super::{BuildCtx, Outcome, Rules, per_record};
use conv_core::engine::RuleFactory;

const MOVT: [u8; 4] = *b"MOVT";

pub const RETARGET_MOLEMINER_SPEEDS: RuleFactory = RuleFactory { name: "retarget_moleminer_movement_speeds", build: |c| super::rule_set(build_moleminer(c)) };
pub const NORMALIZE_MOVEMENT_TYPE_NAMES: RuleFactory = RuleFactory { name: "normalize_movement_type_names", build: |c| super::rule_set(build_names(c)) };

const STANCE_PROFILES: [(&str, f32, f32); 6] = [
    ("moleminer_default_mt", 105.0, 331.84),
    ("moleminer_gun_mt", 70.0, 300.0),
    ("moleminer_melee_mt", 87.55, 331.84),
    ("moleminer_sighted_mt", 87.55, 200.0),
    ("moleminer_blocking_mt", 105.0, 105.0),
    ("moleminer_defaultscreenspace_mt", 105.0, 331.84),
];

/// FO4 SPED (form version 131): left/right/forward/back, each `4 bytes, walk f32, run f32, ...` on a 16-byte stride.
const WALK_OFFSETS: [usize; 4] = [4, 20, 36, 52];
const RUN_OFFSETS: [usize; 4] = [8, 24, 40, 56];

fn build_moleminer(ctx: &BuildCtx<'_>) -> Result<Option<Box<dyn Rules>>, ConversionError> {
    if ctx.target_game != "fo4" {
        return Ok(None);
    }
    let fo76_behaviors =
        ctx.source_game == "fo76" && ctx.target_game == "fo4" && ctx.mod_path.is_some() && ctx.source_extracted_dir.is_some();
    Ok((!fo76_behaviors).then(|| Box::new(Moleminer) as Box<dyn Rules>))
}

struct Moleminer;

impl Rules for Moleminer {
    fn run(&self, w: &mut World<'_>) -> Outcome {
        let mut out = Outcome::default();
        out.moved = per_record(w, &[MOVT], |_, rec| retarget(rec));
        out.report.changed(RETARGET_MOLEMINER_SPEEDS.name, out.moved.len());
        out
    }
}

fn retarget(mut rec: Rec) -> Option<Rec> {
    let eid = edid(&rec)?.to_ascii_lowercase();
    let &(_, walk, run) = STANCE_PROFILES.iter().find(|(e, _, _)| *e == eid)?;
    let sped = rec.subs.iter_mut().find(|s| s.sig == *b"SPED")?;
    if sped.data.len() < RUN_OFFSETS[3] + 4 {
        return None;
    }
    let before = sped.data.clone();
    for (offsets, value) in [(WALK_OFFSETS, walk), (RUN_OFFSETS, run)] {
        for off in offsets {
            sped.data[off..off + 4].copy_from_slice(&value.to_le_bytes());
        }
    }
    (sped.data != before).then_some(rec)
}

fn build_names(ctx: &BuildCtx<'_>) -> Result<Option<Box<dyn Rules>>, ConversionError> {
    if ctx.target_game != "fo4" {
        return Ok(None);
    }
    let Some(root) = ctx.source_extracted_dir else { return Ok(None) };
    // shortcut: ignores `additional_source_asset_roots` (empty in the FO76 regen); pass them in BuildCtx when a pair uses them.
    Ok(Some(Box::new(Names(istate_names(&root.join("Meshes").join("Actors"))))))
}

struct Names(HashMap<String, String>);

impl Rules for Names {
    fn needs_mapper(&self) -> bool { false }

    fn run(&self, w: &mut World<'_>) -> Outcome {
        let mut out = Outcome::default();
        if !self.0.is_empty() {
            out.moved = per_record(w, &[MOVT], |_, rec| self.normalize(rec));
        }
        out.report.changed(NORMALIZE_MOVEMENT_TYPE_NAMES.name, out.moved.len());
        out
    }
}

impl Names {
    fn normalize(&self, mut rec: Rec) -> Option<Rec> {
        let mnam = rec.subs.iter_mut().find(|s| s.sig == *b"MNAM")?;
        let current = zstring(&mnam.data);
        let exact = self.0.get(&current.to_ascii_lowercase())?;
        if *exact == current {
            return None;
        }
        *mnam = Sub { sig: *b"MNAM", data: [exact.as_bytes(), &[0]].concat() };
        Some(rec)
    }
}

fn istate_names(root: &Path) -> HashMap<String, String> {
    let mut out: HashMap<String, String> = HashMap::new();
    let mut poisoned = Vec::new();
    walk_behavior_hkx(root, &mut |path| {
        let Ok(bytes) = source_vfs::read(path) else { return };
        for name in extract_istate_names(&bytes) {
            let key = name.to_ascii_lowercase();
            match out.get(&key) {
                Some(existing) if *existing != name => poisoned.push(key),
                Some(_) => {}
                None => {
                    out.insert(key, name);
                }
            }
        }
    });
    for key in poisoned {
        out.remove(&key);
    }
    out
}

fn walk_behavior_hkx(dir: &Path, f: &mut impl FnMut(&Path)) {
    let Ok(entries) = source_vfs::read_dir(dir) else { return };
    for path in entries {
        if source_vfs::is_dir(&path) {
            walk_behavior_hkx(&path, f);
            continue;
        }
        let in_behaviors = path
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case("behaviors"));
        let is_hkx = path.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("hkx"));
        if in_behaviors && is_hkx {
            f(&path);
        }
    }
}

fn extract_istate_names(bytes: &[u8]) -> Vec<String> {
    const PREFIX: &[u8] = b"iState_";
    let mut out = Vec::new();
    let mut i = 0;
    while let Some(pos) = bytes.get(i..).and_then(|rest| rest.windows(PREFIX.len()).position(|w| w == PREFIX)).map(|p| p + i) {
        let start = pos + PREFIX.len();
        let end = start + bytes[start..].iter().take_while(|b| b.is_ascii_alphanumeric() || **b == b'_').count();
        if let Ok(name) = std::str::from_utf8(&bytes[start..end]) {
            if !name.is_empty() {
                out.push(name.to_string());
            }
        }
        i = end.max(pos + 1);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::npc_creature::test_plugin::{plugin, rec, sub};

    #[test]
    fn retargets_moleminer_stance_speeds() {
        let movt = |id: u32, eid: &str| rec(b"MOVT", id, vec![sub(b"EDID", [eid.as_bytes(), &[0]].concat()), sub(b"SPED", vec![0; 64])]);
        let target = plugin("Out.esm", &["Fallout4.esm"], &[movt(0x0100_0801, "MoleMiner_Gun_MT"), movt(0x0100_0802, "Other_MT")]);
        let mut w = World::new(target, Vec::new(), None);
        let ctx = BuildCtx { source_game: "fo76", target_game: "fo4", ..Default::default() };
        assert_eq!(build_moleminer(&ctx).unwrap().unwrap().run(&mut w).moved, vec![0x0100_0801]);
        let sped = w.target_record(0x0100_0801).unwrap().first(b"SPED").unwrap().to_vec();
        assert_eq!(sped[20..24], 70.0f32.to_le_bytes());
        assert_eq!(sped[56..60], 300.0f32.to_le_bytes());
        assert_eq!(sped[0..4], [0; 4]);
        let carried = BuildCtx { mod_path: Some(Path::new(".")), source_extracted_dir: Some(Path::new(".")), ..ctx };
        assert!(build_moleminer(&carried).unwrap().is_none());
    }
}
