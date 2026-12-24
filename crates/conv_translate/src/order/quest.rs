//! QUST emitters: dialogue and Story Manager conditions, objectives with their targets, stages with
//! their log entries, and aliases (three anchor variants, per-row templates).

use std::collections::VecDeque;

use conv_core::plugin::Sig;
use rustc_hash::FxHashSet;

use super::walk::{first_index, first_index_after, first_index_of, is_condition, pop_all_in_range, pop_first_in_range, Ix, Queues};
use super::{Cx, Ent};
use crate::default::Kind;
use crate::plan::Def;

const ALIAS_ANCHORS: [&Sig; 3] = [b"ALST", b"ALLS", b"ALCS"];
const HEADER_END: [&Sig; 9] = [b"INDX", b"QSDT", b"QOBJ", b"NNAM", b"QSTA", b"ANAM", b"ALST", b"ALLS", b"ALCS"];

struct AliasVariant<'d> {
    anchor: &'d Def,
    children: &'d [Def],
}

impl<'a> Cx<'a> {
    pub(crate) fn emit_qust_dialogue_conditions_segment(&self, seg: &[Def], q: &mut Queues, out: &mut Vec<Ent>) {
        let end = first_index_of(q, &[b"NEXT", b"INDX", b"QSDT", b"QOBJ", b"NNAM", b"QSTA", b"ANAM", b"ALST", b"ALLS", b"ALCS"]).unwrap_or(usize::MAX);
        self.emit_condition_entries_in_range(seg, q, out, 0, end);
    }

    pub(crate) fn emit_qust_story_manager_conditions_segment(&self, seg: &[Def], q: &mut Queues, out: &mut Vec<Ent>) {
        // The walk emits the first NEXT before this scope: a condition before the remaining NEXT still
        // belongs here.
        let next = first_index(q, b"NEXT").map(|i| i.saturating_add(1));
        let first_condition = first_index_of(q, &[b"CTDA", b"CTDT", b"CIS1", b"CIS2"]);
        let start = match (next, first_condition) {
            (Some(start), Some(condition)) if start <= condition => start,
            _ => 0,
        };
        let end = first_index_of(q, &HEADER_END).unwrap_or(usize::MAX);
        if start < end {
            self.emit_condition_entries_in_range(seg, q, out, start, end);
        }
    }

    pub(crate) fn should_skip_qust_unscoped_condition_slot(&self, sig: &Sig, q: &Queues) -> bool {
        if self.rec != *b"QUST" || !is_condition(sig) {
            return false;
        }
        let Some(condition) = first_index(q, sig) else { return false };
        condition >= first_index_of(q, &HEADER_END).unwrap_or(usize::MAX)
    }

    pub(crate) fn emit_qust_objectives_segment(&self, seg: &[Def], q: &mut Queues, out: &mut Vec<Ent>) {
        let Some(anchor) = seg.first() else { return };
        if first_index(q, &anchor.sig).is_some() {
            self.emit_qust_objective_rows(seg, q, out, anchor);
            return;
        }
        let Some(qsta) = seg.iter().find(|d| d.sig == *b"QSTA") else { return };
        let end = first_index_of(q, &[b"INDX", b"QSDT", b"ANAM", b"ALST", b"ALLS", b"ALCS"]).unwrap_or(usize::MAX);
        for ix in pop_all_in_range(q, b"QSTA", 0, end) {
            self.push(ix.ent, qsta, out);
        }
    }

    fn emit_qust_objective_rows(&self, seg: &[Def], q: &mut Queues, out: &mut Vec<Ent>, anchor: &Def) {
        let qsta_at = seg.iter().position(|d| d.sig == *b"QSTA").unwrap_or(seg.len());
        let top_defs = &seg[1..qsta_at];
        let target_defs = &seg[qsta_at..];
        while let Some(anchor_index) = first_index(q, &anchor.sig) {
            let row_end = first_index_after(q, &[b"QOBJ", b"ANAM", b"ALST", b"ALLS", b"ALCS"], anchor_index).unwrap_or(usize::MAX);
            let row_start = anchor_index.saturating_add(1);
            let Some(ix) = q.get_mut(&anchor.sig).and_then(VecDeque::pop_front) else { break };
            self.push(ix.ent, anchor, out);
            self.emit_segment_entries_by_schema(top_defs, q, out, row_start, row_end);
            let Some(qsta_def) = target_defs.first() else { continue };
            loop {
                let Some(target_index) = q.get(b"QSTA").and_then(|e| e.iter().map(|ix| ix.orig).find(|&i| i >= row_start && i < row_end)) else { break };
                let Some(ix) = pop_first_in_range(q, b"QSTA", target_index, row_end) else { break };
                self.push(ix.ent, qsta_def, out);
                let target_end = first_index_after(q, &[b"QSTA"], target_index).filter(|&i| i < row_end).unwrap_or(row_end);
                self.emit_condition_entries_in_range(target_defs, q, out, target_index.saturating_add(1), target_end);
            }
        }
    }

    pub(crate) fn emit_qust_stages_segment(&self, seg: &[Def], q: &mut Queues, out: &mut Vec<Ent>) {
        let Some(anchor) = seg.first() else { return };
        while let Some(anchor_index) = first_index(q, &anchor.sig) {
            let row_end = first_index_after(q, &[&anchor.sig, b"QOBJ"], anchor_index)
                .into_iter()
                .chain(first_index_after(q, &ALIAS_ANCHORS, anchor_index))
                .min()
                .unwrap_or(usize::MAX);
            let row_start = anchor_index.saturating_add(1);
            let Some(ix) = q.get_mut(&anchor.sig).and_then(VecDeque::pop_front) else { break };
            self.push(ix.ent, anchor, out);
            self.emit_qust_stage_log_entries(seg, q, out, row_start, row_end);
        }
    }

    fn emit_qust_stage_log_entries(&self, seg: &[Def], q: &mut Queues, out: &mut Vec<Ent>, row_start: usize, row_end: usize) {
        let Some(log_at) = seg.iter().position(|d| d.sig == *b"QSDT") else { return };
        let log_def = &seg[log_at];
        let body = &seg[log_at + 1..];
        loop {
            let Some(log_index) = q.get(b"QSDT").and_then(|e| e.iter().map(|ix| ix.orig).find(|&i| i >= row_start && i < row_end)) else { break };
            let Some(ix) = pop_first_in_range(q, b"QSDT", log_index, row_end) else { break };
            self.push(ix.ent, log_def, out);
            let log_end = first_index_after(q, &[b"QSDT"], log_index).filter(|&i| i < row_end).unwrap_or(row_end);
            let log_start = log_index.saturating_add(1);
            let mut conditions_done = false;
            for def in body {
                if is_condition(&def.sig) {
                    if !conditions_done {
                        self.emit_condition_entries_in_range(body, q, out, log_start, log_end);
                        conditions_done = true;
                    }
                    continue;
                }
                if def.multiple {
                    for ix in pop_all_in_range(q, &def.sig, log_start, log_end) {
                        self.push(ix.ent, def, out);
                    }
                } else if let Some(ix) = pop_first_in_range(q, &def.sig, log_start, log_end) {
                    self.push(ix.ent, def, out);
                }
            }
        }
    }

    /// Each source anchor starts a row running to the next anchor of any variant; the variant's
    /// template (its defs up to the next anchor def) orders the children; conditions keep source
    /// order; signatures the template lacks are dropped.
    pub(crate) fn emit_qust_alias_segment(&self, seg: &[Def], q: &mut Queues, out: &mut Vec<Ent>) {
        let variants = split_alias_variants(seg);
        if variants.is_empty() {
            return;
        }
        let anchors: Vec<Sig> = variants.iter().map(|v| v.anchor.sig).collect();
        strip_illegal_reference_alias_knam(q, &anchors);
        // FO76 ALLA "linked alias" rows can name alias ids the quest never defines.
        let alias_ids = collect_alias_ids(q, &anchors);
        if let Some(entries) = q.get_mut(b"ALLA") {
            entries.retain_mut(|ix| !drop_dangling_alla_links(&mut ix.ent, &alias_ids));
        }
        // Every child grouped after all the anchors: per-row ranges collapse, so bind one child of
        // each signature per anchor in schema order.
        if scoped_children_are_grouped_after_anchors(seg, q, &anchors[0]) {
            self.emit_scoped_segment(seg, q, out);
            return;
        }
        loop {
            let Some((variant, anchor_index)) = anchors.iter().enumerate().filter_map(|(v, sig)| first_index(q, sig).map(|i| (v, i))).min_by_key(|(_, i)| *i) else { break };
            let variant = &variants[variant];
            let row_start = anchor_index.saturating_add(1);
            let row_end = anchors.iter().filter_map(|sig| q.get(sig).and_then(|e| e.iter().map(|ix| ix.orig).find(|&i| i > anchor_index))).min().unwrap_or(usize::MAX);
            let Some(ix) = q.get_mut(&variant.anchor.sig).and_then(VecDeque::pop_front) else { break };
            self.push(ix.ent, variant.anchor, out);
            self.emit_qust_alias_row_body(variant, q, out, row_start, row_end);
        }
    }

    fn emit_qust_alias_row_body(&self, variant: &AliasVariant<'_>, q: &mut Queues, out: &mut Vec<Ent>, row_start: usize, row_end: usize) {
        for def in variant.children {
            match &def.sig {
                // The first CTDA def emits the row's CTDA/CIS1/CIS2 group in source order.
                b"CTDA" => {
                    let mut entries: Vec<(Ix, &Def)> = Vec::new();
                    for d in variant.children.iter().filter(|d| matches!(&d.sig, b"CTDA" | b"CIS1" | b"CIS2")) {
                        for ix in pop_all_in_range(q, &d.sig, row_start, row_end) {
                            entries.push((ix, d));
                        }
                    }
                    entries.sort_by_key(|(ix, _)| ix.orig);
                    self.push_all(entries, out);
                }
                b"CIS1" | b"CIS2" => {}
                _ if def.multiple => {
                    for ix in pop_all_in_range(q, &def.sig, row_start, row_end) {
                        self.push(ix.ent, def, out);
                    }
                }
                _ => {
                    if let Some(ix) = pop_first_in_range(q, &def.sig, row_start, row_end) {
                        self.push(ix.ent, def, out);
                    }
                }
            }
        }
    }
}

fn split_alias_variants(seg: &[Def]) -> Vec<AliasVariant<'_>> {
    let at: Vec<usize> = seg.iter().enumerate().filter(|(_, d)| ALIAS_ANCHORS.contains(&&d.sig)).map(|(i, _)| i).collect();
    at.iter()
        .enumerate()
        .map(|(n, &start)| {
            let end = at.get(n + 1).copied().unwrap_or(seg.len());
            AliasVariant { anchor: &seg[start], children: &seg[start + 1..end] }
        })
        .collect()
}

fn alias_id(ent: &Ent) -> Option<u32> {
    let u = || ent.data.iter().rev().fold(0u64, |acc, &b| acc << 8 | u64::from(b));
    match ent.kind {
        Kind::Uint(_) => Some(u() as u32),
        Kind::Int(w) => {
            let shift = 64 - 8 * u32::from(w);
            Some((((u() << shift) as i64) >> shift) as u32)
        }
        k if k.is_bytes() && ent.data.len() >= 4 => Some(u32::from_le_bytes(ent.data[..4].try_into().unwrap())),
        _ => None,
    }
}

fn collect_alias_ids(q: &Queues, anchors: &[Sig]) -> FxHashSet<u32> {
    anchors.iter().filter_map(|sig| q.get(sig)).flatten().filter_map(|ix| alias_id(&ix.ent)).collect()
}

fn strip_illegal_reference_alias_knam(q: &mut Queues, anchors: &[Sig]) {
    let mut at: Vec<(usize, Sig)> = anchors.iter().flat_map(|sig| q.get(sig).into_iter().flatten().map(move |ix| (ix.orig, *sig))).collect();
    at.sort_by_key(|(i, _)| *i);
    let Some(entries) = q.get_mut(b"KNAM") else { return };
    entries.retain(|ix| at.iter().rev().find(|(i, _)| *i < ix.orig).is_none_or(|(_, sig)| sig != b"ALST"));
}

/// Drops ALLA rows (`KYWD` FormID + alias index, 8 bytes) naming an alias the quest lacks; `true` when
/// nothing is left. Only raw bytes are rewritten.
fn drop_dangling_alla_links(ent: &mut Ent, alias_ids: &FxHashSet<u32>) -> bool {
    if !ent.kind.is_bytes() {
        return false;
    }
    if ent.data.len() < 8 {
        return ent.data.is_empty();
    }
    let kept: Vec<u8> = ent.data.chunks_exact(8).filter(|row| alias_ids.contains(&u32::from_le_bytes(row[4..8].try_into().unwrap()))).flatten().copied().collect();
    ent.data = kept;
    ent.sites.clear();
    ent.data.is_empty()
}

fn scoped_children_are_grouped_after_anchors(seg: &[Def], q: &Queues, anchor: &Sig) -> bool {
    // One anchor's row already runs to the end, so the per-row walk keeps every child.
    let Some(last_anchor) = q.get(anchor).filter(|e| e.len() > 1).and_then(VecDeque::back).map(|ix| ix.orig) else { return false };
    seg.iter().skip(1).filter_map(|d| first_index(q, &d.sig)).min().is_some_and(|first| first > last_anchor)
}
