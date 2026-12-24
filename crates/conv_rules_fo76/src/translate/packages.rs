//! PACK rules of lane C: FO76 `Fallback` branches and the procedure tree.

use conv_translate::default::Kind;
use conv_translate::driver::Cand;
use conv_translate::world::{Outcome, World};

use super::fields::{edit, Entry};
use super::lane_c::{raw, text};

const TREE_BOUNDARY_SIGS: &[[u8; 4]] = &[*b"UNAM", *b"BNAM", *b"POBA", *b"POEA", *b"POCA"];

fn trim_nul(mut b: &[u8]) -> &[u8] {
    while let [rest @ .., 0] = b {
        b = rest;
    }
    b
}

fn entry_text(e: &Entry) -> Option<String> {
    match raw(e) {
        Some(b) => std::str::from_utf8(trim_nul(b)).ok().map(str::to_owned),
        None => (e.kind == Kind::Str).then(|| text(e)).flatten(),
    }
}

pub fn map_fo76_fallback_package_procedure(_: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"PACK" {
        return Outcome::KEEP;
    }
    edit(c, |f| {
        let mut after_marker = false;
        for e in f.iter_mut() {
            if e.is(b"XNAM") {
                after_marker = true;
                continue;
            }
            if !after_marker || !(e.is(b"ANAM") || e.is(b"PNAM")) {
                continue;
            }
            if let Some(b) = super::lane_c::raw_mut(e) {
                if b.strip_suffix(&[0]).unwrap_or(b) == b"Fallback" {
                    *b = b"Sequence\0".to_vec();
                }
            } else if e.kind == Kind::Str && text(e).as_deref() == Some("Fallback") {
                *e = Entry::str(&e.sig, "Sequence");
            }
        }
    });
    Outcome::KEEP
}

pub fn normalize_fo76_pack_procedure_tree(_: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"PACK" {
        return Outcome::KEEP;
    }
    edit(c, |f| {
        let Some(start) = f.iter().position(|e| e.is(b"XNAM")).map(|i| i + 1) else { return };
        let end = f[start..].iter().position(|e| TREE_BOUNDARY_SIGS.contains(&e.sig)).map_or(f.len(), |o| start + o);
        if start >= end {
            return;
        }
        let tail = f.split_off(end);
        let tree = f.split_off(start);
        f.extend(rewrite_tree(tree));
        f.extend(tail);
    });
    Outcome::KEEP
}

fn procedure_name(e: &Entry) -> Option<&'static str> {
    let value = match raw(e) {
        Some(b) => trim_nul(b).to_vec(),
        None if e.kind == Kind::Str => text(e)?.into_bytes(),
        None => return None,
    };
    Some(match value.as_slice() {
        b"Trav" | b"Travel" => "Travel",
        b"Sand" | b"Sandbox" => "Sandbox",
        b"Foll" | b"Follow" => "Follow",
        b"Wait" => "Wait",
        b"Patr" | b"Patrol" => "Patrol",
        b"Sit" => "Sit",
        b"UseW" | b"UseWeapon" => "UseWeapon",
        b"Rang" | b"Range" => "Range",
        b"Unlo" | b"UnlockDoors" => "UnlockDoors",
        b"Acti" | b"Activate" => "Activate",
        b"Find" => "Find",
        b"Esco" | b"Escort" => "Escort",
        b"Hold" | b"HoldPosition" => "HoldPosition",
        b"Slee" | b"Sleep" => "Sleep",
        b"Guar" | b"Guard" => "Guard",
        b"Eat" => "Eat",
        b"Say" | b"ForceGreet" => "ForceGreet",
        b"Flee" => "Flee",
        b"Head" | b"Headtrack" => "Headtrack",
        b"Orbi" | b"Orbit" => "Orbit",
        b"UseI" | b"UseIdleMarker" => "UseIdleMarker",
        // FO76 procedures with the same FO4 name (vanilla Fallout4.esm); unmapped ones would be dropped.
        b"GuardArea" => "GuardArea",
        b"Hover" => "Hover",
        b"KeepAnEyeOn" => "KeepAnEyeOn",
        b"LockDoors" => "LockDoors",
        b"UseMagic" => "UseMagic",
        b"Acquire" => "Acquire",
        b"FollowTo" => "FollowTo",
        _ => return None,
    })
}

fn rewrite_tree(entries: Vec<Entry>) -> Vec<Entry> {
    let mut out = Vec::with_capacity(entries.len());
    let mut carry_root: Vec<Entry> = Vec::new();
    let mut at = 0;
    while at < entries.len() {
        if !entries[at].is(b"ANAM") {
            out.push(entries[at].clone());
            at += 1;
            continue;
        }
        let end = entries[at + 1..].iter().position(|e| e.is(b"ANAM")).map_or(entries.len(), |o| at + 1 + o);
        let group = &entries[at..end];
        at = end;
        let Some(branch_type) = entry_text(&group[0]) else {
            out.extend(group.iter().cloned());
            continue;
        };
        let is_procedure = branch_type == "Procedure";
        let mut branch = group[0].clone();
        if branch_type == "Fallback" {
            branch = Entry::str(&branch.sig, "Sequence");
        }
        let (mut prefix, mut root, mut procedure, mut trailing) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        let (mut started, mut ignored_numeric) = (false, false);
        for e in &group[1..] {
            if e.is(b"PRCB") {
                root.push(e.clone());
            } else if e.is(b"PNAM") {
                match procedure_name(e) {
                    Some(name) => {
                        procedure.push(Entry::str(&e.sig, name));
                        started = true;
                    }
                    None => ignored_numeric = true,
                }
            } else if started && (e.is(b"FNAM") || e.is(b"PKC2") || e.is(b"PFO2") || e.is(b"PFOR")) {
                procedure.push(e.clone());
            } else if ignored_numeric && e.is(b"PKC2") {
                trailing.push(e.clone());
            } else {
                prefix.push(e.clone());
            }
        }
        if is_procedure {
            if procedure.is_empty() {
                out.extend(trailing);
                carry_root.extend(root);
                continue;
            }
            out.push(branch);
            out.extend(prefix);
            out.extend(procedure);
            out.extend(trailing);
            carry_root.extend(root);
        } else {
            out.push(branch);
            out.extend(prefix);
            if carry_root.is_empty() {
                out.extend(root);
            } else {
                out.append(&mut carry_root);
            }
            if !procedure.is_empty() {
                out.push(Entry::str(b"ANAM", "Procedure"));
                out.push(Entry::uint(b"CITC", 0));
                out.extend(procedure);
            }
            out.extend(trailing);
        }
    }
    out.extend(carry_root);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn procedure_groups_move_under_their_branch_and_fallback_becomes_sequence() {
        let s = |sig: &[u8; 4], t: &str| Entry::str(sig, t);
        let tree = vec![s(b"ANAM", "Fallback"), Entry::bytes(b"PRCB", &[1]), s(b"ANAM", "Procedure"), s(b"PNAM", "Trav"), Entry::bytes(b"FNAM", &[2])];
        let out = rewrite_tree(tree);
        let sigs: Vec<&[u8; 4]> = out.iter().map(|e| &e.sig).collect();
        assert_eq!(sigs, [b"ANAM", b"PRCB", b"ANAM", b"PNAM", b"FNAM"]);
        assert_eq!(text(&out[0]).as_deref(), Some("Sequence"));
        assert_eq!(text(&out[3]).as_deref(), Some("Travel"));
    }
}
