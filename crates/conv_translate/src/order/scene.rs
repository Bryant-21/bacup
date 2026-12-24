//! SCEN emitters: phases (paired `HNAM`), actors (rows before the first action), actions (rows in
//! source order; an empty `ANAM` is an action-end marker).

use std::collections::VecDeque;

use super::walk::{first_index, pop_all_segment_entries_in_range, pop_first_in_range, Queues};
use super::{Cx, Ent};
use crate::default::Kind;
use crate::plan::Def;

impl<'a> Cx<'a> {
    pub(crate) fn emit_scen_phases_segment(&self, seg: &[Def], q: &mut Queues, out: &mut Vec<Ent>) {
        let Some(start_def) = seg.first() else { return };
        let end_at = match seg.iter().rposition(|d| d.sig == *b"HNAM") {
            Some(at) if at > 0 => at,
            _ => return self.emit_scoped_segment(seg, q, out),
        };
        let end_def = &seg[end_at];
        while let Some(start) = q.get_mut(b"HNAM").and_then(VecDeque::pop_front) {
            let range_start = start.orig.saturating_add(1);
            let range_end = first_index(q, b"HNAM").unwrap_or(usize::MAX);
            self.push(start.ent, start_def, out);
            let body = pop_all_segment_entries_in_range(q, &seg[1..end_at], range_start, range_end);
            self.push_all(body, out);
            if range_end != usize::MAX
                && let Some(end) = pop_first_in_range(q, b"HNAM", range_end, range_end.saturating_add(1))
            {
                self.push(end.ent, end_def, out);
            }
        }
    }

    pub(crate) fn emit_scen_actors_segment(&self, seg: &[Def], q: &mut Queues, out: &mut Vec<Ent>) {
        let Some(anchor) = seg.first() else { return };
        let action_start = first_index(q, b"ANAM").unwrap_or(usize::MAX);
        while let Some(anchor_index) = first_index(q, &anchor.sig) {
            if anchor_index >= action_start {
                break;
            }
            let Some(ix) = q.get_mut(&anchor.sig).and_then(VecDeque::pop_front) else { break };
            let row_end = first_index(q, &anchor.sig).unwrap_or(usize::MAX).min(action_start);
            self.push(ix.ent, anchor, out);
            self.emit_one_each_segment_entries_in_range(&seg[1..], q, out, anchor_index.saturating_add(1), row_end);
        }
    }

    pub(crate) fn emit_scen_actions_segment(&self, seg: &[Def], q: &mut Queues, out: &mut Vec<Ent>) {
        let Some(anchor) = seg.first() else { return };
        while let Some(anchor_index) = first_index(q, &anchor.sig) {
            let Some(ix) = q.get_mut(&anchor.sig).and_then(VecDeque::pop_front) else { break };
            if is_empty_marker(&ix.ent) {
                self.push(ix.ent, anchor, out);
                continue;
            }
            let row_end = first_index(q, &anchor.sig).unwrap_or(usize::MAX);
            self.push(ix.ent, anchor, out);
            // Several SCEN action members are listed twice in the flat schema; source order keeps the
            // body as FO4 orders it.
            self.emit_segment_body_in_source_order(&seg[1..], q, out, anchor_index.saturating_add(1), row_end);
        }
    }
}

/// `None`, or raw bytes of length 0.
pub(crate) fn is_empty_marker(ent: &Ent) -> bool {
    ent.kind == Kind::None || (ent.kind.is_bytes() && ent.data.is_empty())
}
