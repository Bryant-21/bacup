//! PERK emitters: the perk's own conditions (before the first `DATA`/`PRKE`) and effect rows
//! (`PRKE` to the next `PRKE`).

use super::walk::{first_index, first_index_of, pop_all_segment_entries_in_range, Queues};
use super::{Cx, Ent};
use crate::plan::Def;

impl<'a> Cx<'a> {
    pub(crate) fn emit_perk_top_conditions_segment(&self, seg: &[Def], q: &mut Queues, out: &mut Vec<Ent>) {
        let boundary = first_index_of(q, &[b"DATA", b"PRKE"]).unwrap_or(usize::MAX);
        let entries = pop_all_segment_entries_in_range(q, seg, 0, boundary);
        self.push_all(entries, out);
    }

    pub(crate) fn emit_perk_effects_segment(&self, seg: &[Def], q: &mut Queues, out: &mut Vec<Ent>) {
        while let Some(start) = first_index(q, b"PRKE") {
            let end = q.get(b"PRKE").and_then(|e| e.get(1)).map_or(usize::MAX, |ix| ix.orig);
            let entries = pop_all_segment_entries_in_range(q, seg, start, end);
            self.push_all(entries, out);
        }
    }
}
