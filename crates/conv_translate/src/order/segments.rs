//! Scope emitters shared by several records: ARMA biped models, destructible stages, REGN region
//! data, magic effects with their conditions, and scopes whose rows carry condition strings
//! (`body_text`, `menu_items`, `menu_buttons`).

use std::collections::VecDeque;

use super::walk::{first_index, is_condition, pop_all_in_range, Ix, Queues};
use super::{Cx, Ent};
use crate::plan::Def;

impl<'a> Cx<'a> {
    /// Members in source order; a male (`MOD2`) or female (`MOD3`) model's texture/material rows are
    /// kept only after their model.
    pub(crate) fn emit_arma_biped_model_segment(&self, defs: &[Def], q: &mut Queues, out: &mut Vec<Ent>) {
        let entries = self.pop_segment_in_source_order(defs, q);
        let (mut male, mut female) = (false, false);
        for (ix, def) in entries {
            let keep = match &ix.ent.sig {
                b"MOD2" => {
                    male = true;
                    female = false;
                    true
                }
                b"MOD3" => {
                    female = true;
                    true
                }
                b"MO2T" | b"MO2C" | b"MO2S" | b"MO2F" => male,
                b"MO3T" | b"MO3C" | b"MO3S" | b"MO3F" => female,
                _ => true,
            };
            if keep {
                self.push(ix.ent, def, out);
            }
        }
    }

    /// Members in source order (DEST is a once-only header, so anchoring on it would keep stage 0
    /// only); FO4 allows one model row per stage, so later `DMDL` rows of a stage go with their
    /// `DMDT`/`DMDC`/`DMDS`.
    pub(crate) fn emit_destructible_segment(&self, defs: &[Def], q: &mut Queues, out: &mut Vec<Ent>) {
        let entries = self.pop_segment_in_source_order(defs, q);
        let (mut active, mut has_model, mut discard) = (false, false, false);
        for (ix, def) in entries {
            let keep = match &ix.ent.sig {
                b"DSTD" => {
                    (active, has_model, discard) = (true, false, false);
                    true
                }
                b"DSTF" => {
                    (active, has_model, discard) = (false, false, false);
                    true
                }
                b"DMDL" if active => {
                    if has_model {
                        discard = true;
                        false
                    } else {
                        (has_model, discard) = (true, false);
                        true
                    }
                }
                b"DMDT" | b"DMDC" | b"DMDS" if active && discard => false,
                _ => true,
            };
            if keep {
                self.push(ix.ent, def, out);
            }
        }
    }

    /// Every entry of the segment's signatures, in source order, with the first definition of its
    /// signature.
    fn pop_segment_in_source_order<'d>(&self, defs: &'d [Def], q: &mut Queues) -> Vec<(Ix, &'d Def)> {
        let mut entries: Vec<(Ix, &Def)> = Vec::new();
        let mut first: Vec<&Def> = Vec::new();
        for def in defs {
            if !first.iter().any(|d| d.sig == def.sig) {
                first.push(def);
            }
            for ix in pop_all_in_range(q, &def.sig, 0, usize::MAX) {
                entries.push((ix, def));
            }
        }
        entries.sort_by_key(|(ix, _)| ix.orig);
        entries.into_iter().map(|(ix, _)| { let def = *first.iter().find(|d| d.sig == ix.ent.sig).unwrap(); (ix, def) }).collect()
    }

    /// Rows in source order; rows with a sound (`RDSA`) go after the others.
    pub(crate) fn emit_regn_region_data_entries_segment(&self, seg: &[Def], q: &mut Queues, out: &mut Vec<Ent>) {
        let Some(anchor) = seg.first() else { return };
        let rdsa = self.tgt_first(b"RDSA");
        let (mut regular, mut sounds) = (Vec::new(), Vec::new());
        while let Some(anchor_index) = first_index(q, &anchor.sig) {
            let Some(ix) = q.get_mut(&anchor.sig).and_then(VecDeque::pop_front) else { break };
            let row_end = first_index(q, &anchor.sig).unwrap_or(usize::MAX);
            let row_start = anchor_index.saturating_add(1);
            let mut row = Vec::new();
            self.push(ix.ent, anchor, &mut row);
            self.emit_segment_body_in_source_order(&seg[1..], q, &mut row, row_start, row_end);
            if let Some(rdsa) = rdsa {
                for ix in pop_all_in_range(q, b"RDSA", row_start, row_end) {
                    self.push(ix.ent, rdsa, &mut row);
                }
            }
            if row.iter().any(|e| e.sig == *b"RDSA") { sounds.push(row) } else { regular.push(row) }
        }
        for row in regular.into_iter().chain(sounds) {
            out.extend(row);
        }
    }

    /// Each effect anchor takes one of each member, then the conditions (any condition definition of
    /// the record) between its last member and the next effect.
    pub(crate) fn emit_effects_segment(&self, seg: &[Def], q: &mut Queues, out: &mut Vec<Ent>) {
        let Some(anchor) = seg.first() else { return };
        let members: Vec<&Def> = seg.iter().skip(1).filter(|d| !is_condition(&d.sig)).collect();
        let conditions: Vec<&Def> = [b"CTDA", b"CTDT", b"CIS1", b"CIS2"].iter().filter_map(|s| self.tgt_first(s)).collect();
        while let Some(ix) = q.get_mut(&anchor.sig).and_then(VecDeque::pop_front) {
            let mut condition_start = ix.orig;
            self.push(ix.ent, anchor, out);
            for def in &members {
                if let Some(ix) = q.get_mut(&def.sig).and_then(VecDeque::pop_front) {
                    condition_start = condition_start.max(ix.orig);
                    self.push(ix.ent, def, out);
                }
            }
            let next_anchor = first_index(q, &anchor.sig);
            let next_member = members.iter().find_map(|d| first_index(q, &d.sig));
            let condition_end = next_anchor.filter(|&n| n > condition_start).or(next_member).unwrap_or(usize::MAX);
            let mut found: Vec<(Ix, &Def)> = Vec::new();
            for def in &conditions {
                for ix in pop_all_in_range(q, &def.sig, condition_start.saturating_add(1), condition_end) {
                    found.push((ix, def));
                }
            }
            found.sort_by_key(|(ix, _)| ix.orig);
            self.push_all(found, out);
        }
    }

    pub(crate) fn emit_condition_string_scoped_segment(&self, seg: &[Def], q: &mut Queues, out: &mut Vec<Ent>) {
        let Some(anchor) = seg.first() else { return };
        let condition_start = seg.iter().position(|d| matches!(&d.sig, b"CTDA" | b"CTDT")).unwrap_or(seg.len());
        // The last body_text row would sweep every later condition; bound it at the menu items.
        let scope_end = if anchor.scope.as_deref() == Some("body_text") {
            [b"ISIZ", b"ITXT"].iter().find_map(|s| first_index(q, *s)).unwrap_or(usize::MAX)
        } else {
            usize::MAX
        };
        if anchor.scope.as_deref() == Some("menu_items")
            && let Some(first_anchor) = first_index(q, &anchor.sig)
        {
            self.emit_condition_entries_in_range(seg, q, out, 0, first_anchor);
            self.emit_segment_entries_by_schema(&seg[condition_start..], q, out, 0, first_anchor);
        }
        while let Some(anchor_index) = first_index(q, &anchor.sig) {
            let Some(ix) = q.get_mut(&anchor.sig).and_then(VecDeque::pop_front) else { break };
            let row_end = first_index(q, &anchor.sig).unwrap_or(scope_end).min(scope_end);
            let row_start = anchor_index.saturating_add(1);
            self.push(ix.ent, anchor, out);
            self.emit_segment_entries_by_schema(&seg[1..condition_start], q, out, row_start, row_end);
            self.emit_condition_entries_in_range(seg, q, out, row_start, row_end);
            self.emit_segment_entries_by_schema(&seg[condition_start..], q, out, row_start, row_end);
        }
    }
}
