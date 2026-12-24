//! PACK emitters: package-level conditions, package data (up to `XNAM`), procedure tree.

use super::walk::{first_index, first_index_after, first_index_of, first_segment_entry_index_before, pop_all_segment_entries_in_range, Queues};
use super::{Cx, Ent};
use crate::plan::Def;

impl<'a> Cx<'a> {
    pub(crate) fn emit_pack_package_data_segment(&self, seg: &[Def], q: &mut Queues, out: &mut Vec<Ent>) {
        let end = first_index(q, b"XNAM").unwrap_or(usize::MAX);
        let Some(start) = first_segment_entry_index_before(q, seg, end) else { return };
        for (ix, def) in pop_all_segment_entries_in_range(q, seg, start, end) {
            // The source's first CNAM is the package's combat style (FormID); borrowing its codec widened
            // one-byte `Bool` values to four.
            let src = if ix.ent.sig == *b"CNAM" { None } else { self.src_def(&ix.ent.sig) };
            self.push_with_source(ix.ent, src, def, out);
        }
    }

    /// Package-level conditions share their signatures with each procedure branch's conditions; bound
    /// them to the range before the procedure tree (`PKCU`, else the first `ANAM`/`PRCB`) so every
    /// branch keeps the conditions its `CITC` counts.
    pub(crate) fn emit_pack_conditions_segment(&self, seg: &[Def], q: &mut Queues, out: &mut Vec<Ent>) {
        let boundary = first_index_of(q, &[b"PKCU", b"ANAM", b"PRCB"]).unwrap_or(usize::MAX);
        let Some(start) = first_segment_entry_index_before(q, seg, boundary) else { return };
        let entries = pop_all_segment_entries_in_range(q, seg, start, boundary);
        self.push_all(entries, out);
    }

    pub(crate) fn emit_pack_procedure_tree_segment(&self, seg: &[Def], q: &mut Queues, out: &mut Vec<Ent>) {
        let Some(start) = first_segment_entry_index_before(q, seg, usize::MAX) else { return };
        let end = first_index_after(q, &[b"UNAM", b"BNAM", b"POBA", b"POEA", b"POCA"], start).unwrap_or(usize::MAX);
        let entries = pop_all_segment_entries_in_range(q, seg, start, end);
        self.push_all(entries, out);
    }
}
