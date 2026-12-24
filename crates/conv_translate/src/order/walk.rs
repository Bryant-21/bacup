//! The member walk: entries are queued by signature in source order; the target record's
//! member list is walked once, each unscoped slot taking one entry (all for `multiple`) and each run of
//! same-scope members handed to its scope emitter. Entries no slot takes are dropped.

use std::collections::VecDeque;

use conv_core::plugin::Sig;
use rustc_hash::FxHashMap;

use super::{Cx, Ent};
use crate::default::Kind;
use crate::plan::{Def, RecDefs};

pub(crate) struct Ix {
    pub orig: usize,
    pub ent: Ent,
}

pub(crate) type Queues = FxHashMap<Sig, VecDeque<Ix>>;

pub(crate) const CONDITION_SIGS: [&Sig; 4] = [b"CTDA", b"CTDT", b"CIS1", b"CIS2"];

pub(crate) fn is_condition(sig: &Sig) -> bool {
    CONDITION_SIGS.contains(&sig)
}

impl<'a> Cx<'a> {
    pub(crate) fn walk(&self, ents: Vec<Ent>) -> Vec<Ent> {
        let (trd, rec) = (self.trd, &self.rec);
        // Creature races carry no head data (NAM0) but can still carry bone scale rows: entries from
        // NAM0 (else BSMP) on are placed by `emit_race_late_entries`.
        let race_late_start = (rec == b"RACE").then(|| ents.iter().position(|e| e.sig == *b"NAM0").or_else(|| ents.iter().position(|e| e.sig == *b"BSMP"))).flatten();
        // TERM has two target SNAM slots; the late marker parameters (FO76 ZNAM, or SNAM after the
        // last XMRK) go to the second.
        let term_marker_anchor = (rec == b"TERM").then(|| ents.iter().rposition(|e| e.sig == *b"XMRK")).flatten();

        let mut q: Queues = FxHashMap::default();
        let mut term_marker_parameters = VecDeque::new();
        let mut race_late = Vec::new();
        let count = ents.len();
        for (orig, mut ent) in ents.into_iter().enumerate() {
            // Delta: marker parameters with no marker (FO76 ZNAM, no XMRK) are dropped. Kept as a second SNAM, the
            // target-only pass would read them as the looping sound and the encoder would drop them.
            if rec == b"TERM" && ent.sig == *b"ZNAM" && term_marker_anchor.is_none() {
                continue;
            }
            if rec == b"TERM" && (ent.sig == *b"ZNAM" || (ent.sig == *b"SNAM" && term_marker_anchor.is_some_and(|a| orig > a))) {
                ent.sig = *b"ZNAM";
                term_marker_parameters.push_back(Ix { orig, ent });
                continue;
            }
            if trd.first(&ent.sig).is_some() {
                let ix = Ix { orig, ent };
                if race_late_start.is_some_and(|start| orig >= start) {
                    race_late.push(ix);
                } else {
                    q.entry(ix.ent.sig).or_default().push_back(ix);
                }
            }
        }

        let defs = trd.defs.as_slice();
        let mut out = Vec::with_capacity(count);
        let mut at = 0usize;
        while at < defs.len() {
            let def = &defs[at];
            if let Some(scope) = def.scope.as_deref() {
                let start = at;
                at += 1;
                while at < defs.len() && defs[at].scope.as_deref() == Some(scope) {
                    at += 1;
                }
                self.emit_scope(scope, &defs[start..at], &mut q, &mut out);
                continue;
            }
            if rec == b"TERM" && def.sig == *b"SNAM" && def.codec.as_deref().is_some_and(|c| c.starts_with("array_struct:")) {
                self.emit_term_marker_parameters(def, &mut term_marker_parameters, &mut out);
            } else {
                self.emit_unscoped_slot(at, def, &mut q, &mut out);
            }
            at += 1;
        }
        self.emit_race_late_entries(race_late, &mut out);
        emit_model_flags(&mut q, &mut out);
        out
    }

    fn emit_scope(&self, scope: &str, seg: &[Def], q: &mut Queues, out: &mut Vec<Ent>) {
        match (&self.rec, scope) {
            (b"PERK", "conditions") => self.emit_perk_top_conditions_segment(seg, q, out),
            (b"PERK", "effects") => self.emit_perk_effects_segment(seg, q, out),
            (_, "object_template") => self.emit_object_template_segment(seg, q, out),
            (b"SCEN", "phases") => self.emit_scen_phases_segment(seg, q, out),
            (b"SCEN", "actors") => self.emit_scen_actors_segment(seg, q, out),
            (b"SCEN", "actions") => self.emit_scen_actions_segment(seg, q, out),
            (b"PACK", "conditions") => self.emit_pack_conditions_segment(seg, q, out),
            (b"PACK", "package_data") => self.emit_pack_package_data_segment(seg, q, out),
            (b"PACK", "procedure_tree") => self.emit_pack_procedure_tree_segment(seg, q, out),
            (b"QUST", "quest_dialogue_conditions") => self.emit_qust_dialogue_conditions_segment(seg, q, out),
            (b"QUST", "story_manager_conditions") => self.emit_qust_story_manager_conditions_segment(seg, q, out),
            (b"QUST", "objectives") => self.emit_qust_objectives_segment(seg, q, out),
            (b"QUST", "stages") => self.emit_qust_stages_segment(seg, q, out),
            (b"QUST", "aliases") => self.emit_qust_alias_segment(seg, q, out),
            (b"RACE", "body_data") => self.emit_race_body_data_segment(seg, q, out),
            (b"RACE", "male_behavior_graph") => self.emit_race_behavior_graph_segments(seg, q, out),
            // FO4 RACE subgraph_data is [SAKD, SGNM, SAPT, STKD, SRAF]; FO76 creature blocks that start
            // with SGNM (no SAKD) would lose their anchor, so every member goes in source order.
            (b"RACE", "subgraph_data") => self.emit_segment_body_in_source_order(seg, q, out, 0, usize::MAX),
            (b"RACE", "equip_slots") => self.emit_original_range_scoped_segment(seg, q, out),
            // FNV's four layers land on 40TX/10TX/20TX/50TX: there is no 00TX to anchor a row, so one-each
            // by schema order instead of the anchored walk that dropped every texture.
            (b"WTHR", "cloud_textures") => self.emit_segment_entries_by_schema(seg, q, out, 0, usize::MAX),
            (b"ARMA", "biped_model") => self.emit_arma_biped_model_segment(seg, q, out),
            // Delta: a BSMP row carries a BSMB/BSMS pair per bone; the one-each walk would keep only the first.
            (b"ARMA", "sculpt_data") => self.emit_segment_body_in_source_order(seg, q, out, 0, usize::MAX),
            // LAND layers repeat a union of BTXT or ATXT+VTXT; NOCM INDX rows carry variable DATA runs.
            (b"LAND", "layers") | (b"NOCM", _) => self.emit_segment_body_in_source_order(seg, q, out, 0, usize::MAX),
            (b"REGN", "region_data_entries") => self.emit_regn_region_data_entries_segment(seg, q, out),
            (_, "effects") => self.emit_effects_segment(seg, q, out),
            (_, "destructible") => self.emit_destructible_segment(seg, q, out),
            // Rows with repeated members (an INNR ruleset's rules, a ref's activate parents, a sound's files) or
            // members only some rows have, which the one-each walk drops or gives to the wrong row.
            (b"INNR", "naming_rules")
            | (b"SNDR", "rates_of_fire")
            | (b"BPTD", "body_parts")
            | (b"MSWP", "material_substitutions")
            | (b"SMQN", "quests")
            | (b"FACT", "ranks")
            | (b"INFO", "responses")
            | (_, "activate_parents" | "attacks" | "leveled_list_entries") => {
                if let Some(start) = seg.first().and_then(|anchor| first_index(q, &anchor.sig)) {
                    self.emit_segment_body_in_source_order(seg, q, out, start, usize::MAX);
                }
            }
            // A COED belongs to the CNTO it follows; most CNTOs have none.
            (_, "items") => self.emit_original_range_scoped_segment(seg, q, out),
            _ if is_condition_anchor_segment(seg) => self.emit_original_range_scoped_segment(seg, q, out),
            (_, "body_text" | "menu_items" | "menu_buttons") if has_condition_string_rows(seg) => self.emit_condition_string_scoped_segment(seg, q, out),
            _ => self.emit_scoped_segment(seg, q, out),
        }
    }

    fn emit_unscoped_slot(&self, at: usize, def: &Def, q: &mut Queues, out: &mut Vec<Ent>) {
        let sig = def.sig;
        if self.should_skip_qust_unscoped_condition_slot(&sig, q) || should_skip_optional_unscoped_duplicate(self.trd, at, def, q) {
            return;
        }
        let Some(entries) = q.get_mut(&sig) else { return };
        if def.multiple {
            let all: Vec<Ix> = entries.drain(..).collect();
            for ix in all {
                self.push(ix.ent, def, out);
            }
        } else if let Some(ix) = entries.pop_front() {
            self.push(ix.ent, def, out);
        }
    }

    fn emit_term_marker_parameters(&self, def: &Def, params: &mut VecDeque<Ix>, out: &mut Vec<Ent>) {
        let Some(ix) = params.pop_front() else { return };
        let src = self.src_def(&ix.ent.sig);
        let mut ent = self.normalize_entry(ix.ent, src, def);
        ent.sig = *b"SNAM";
        if !drop_empty_optional_fixed_subrecord(&ent, def) {
            out.push(ent);
        }
    }

    pub(crate) fn push(&self, ent: Ent, def: &Def, out: &mut Vec<Ent>) {
        let src = self.src_def(&ent.sig);
        self.push_with_source(ent, src, def, out);
    }

    pub(crate) fn push_with_source(&self, ent: Ent, src: Option<&Def>, def: &Def, out: &mut Vec<Ent>) {
        let ent = self.normalize_entry(ent, src, def);
        // Delta: the CK writes LTMP on every CELL, null included (vanilla FO4 + DLC: no CELL without one).
        let ck_null_ltmp = self.rec == *b"CELL" && ent.sig == *b"LTMP";
        if !self.drop_fo76_qust_null_alias_display_name(&ent, def) && (ck_null_ltmp || !drop_empty_optional_fixed_subrecord(&ent, def)) {
            out.push(ent);
        }
    }

    pub(crate) fn push_all(&self, items: Vec<(Ix, &Def)>, out: &mut Vec<Ent>) {
        for (ix, def) in items {
            self.push(ix.ent, def, out);
        }
    }

    fn drop_fo76_qust_null_alias_display_name(&self, ent: &Ent, def: &Def) -> bool {
        if def.sig != *b"ALDN" || def.scope.as_deref() != Some("aliases") || !self.is_fo76_qust() {
            return false;
        }
        match ent.kind {
            Kind::None => true,
            k if k.is_bytes() => ent.data.len() == 4 && ent.data.iter().all(|b| *b == 0),
            Kind::FormId => ent.sites.iter().any(|s| matches!(s.kind, crate::site::SiteKind::FormRef(key) if key.local == 0)),
            _ => false,
        }
    }

    pub(crate) fn is_fo76_qust(&self) -> bool {
        self.srd.is_some() && self.shape_rec == *b"QUST" && self.src_has(b"QQSD") && self.src_has(b"QTFS")
    }

    pub(crate) fn emit_scoped_segment(&self, seg: &[Def], q: &mut Queues, out: &mut Vec<Ent>) {
        let Some(anchor) = seg.first() else { return };
        while let Some(ix) = q.get_mut(&anchor.sig).and_then(VecDeque::pop_front) {
            self.push(ix.ent, anchor, out);
            for def in &seg[1..] {
                if let Some(ix) = q.get_mut(&def.sig).and_then(VecDeque::pop_front) {
                    self.push(ix.ent, def, out);
                }
            }
        }
    }

    pub(crate) fn emit_original_range_scoped_segment(&self, seg: &[Def], q: &mut Queues, out: &mut Vec<Ent>) {
        let Some(anchor) = seg.first() else { return };
        while let Some(anchor_index) = first_index(q, &anchor.sig) {
            let Some(ix) = q.get_mut(&anchor.sig).and_then(VecDeque::pop_front) else { break };
            let row_end = first_index(q, &anchor.sig).unwrap_or(usize::MAX);
            let row_end = condition_scope_row_end(seg, q, anchor_index, row_end);
            let row_start = anchor_index.saturating_add(1);
            self.push(ix.ent, anchor, out);
            for def in &seg[1..] {
                if def.multiple {
                    for ix in pop_all_in_range(q, &def.sig, row_start, row_end) {
                        self.push(ix.ent, def, out);
                    }
                } else if let Some(ix) = pop_first_in_range(q, &def.sig, row_start, row_end) {
                    self.push(ix.ent, def, out);
                }
            }
        }
    }

    pub(crate) fn emit_segment_body_in_source_order(&self, defs: &[Def], q: &mut Queues, out: &mut Vec<Ent>, start: usize, end: usize) {
        let mut body: Vec<(Ix, &Def)> = Vec::new();
        let mut def_for: Vec<(&Sig, &Def)> = Vec::new();
        for def in defs {
            if !def_for.iter().any(|(s, _)| **s == def.sig) {
                def_for.push((&def.sig, def));
            }
            for ix in pop_all_in_range(q, &def.sig, start, end) {
                body.push((ix, def));
            }
        }
        body.sort_by_key(|(ix, _)| ix.orig);
        for (ix, _) in body {
            let def = def_for.iter().find(|(s, _)| **s == ix.ent.sig).map(|(_, d)| *d).expect("popped by a listed def");
            self.push(ix.ent, def, out);
        }
    }

    pub(crate) fn emit_one_each_segment_entries_in_range(&self, defs: &[Def], q: &mut Queues, out: &mut Vec<Ent>, start: usize, end: usize) {
        for def in defs {
            if let Some(ix) = pop_first_in_range(q, &def.sig, start, end) {
                self.push(ix.ent, def, out);
            }
        }
    }

    pub(crate) fn emit_segment_entries_by_schema(&self, defs: &[Def], q: &mut Queues, out: &mut Vec<Ent>, start: usize, end: usize) {
        for def in defs {
            if is_condition(&def.sig) {
                continue;
            }
            if def.multiple {
                for ix in pop_all_in_range(q, &def.sig, start, end) {
                    self.push(ix.ent, def, out);
                }
            } else if let Some(ix) = pop_first_in_range(q, &def.sig, start, end) {
                self.push(ix.ent, def, out);
            }
        }
    }

    pub(crate) fn emit_condition_entries_in_range(&self, seg: &[Def], q: &mut Queues, out: &mut Vec<Ent>, start: usize, end: usize) {
        let mut entries: Vec<(Ix, &Def)> = Vec::new();
        for def in seg.iter().filter(|d| is_condition(&d.sig)) {
            for ix in pop_all_in_range(q, &def.sig, start, end) {
                entries.push((ix, def));
            }
        }
        entries.sort_by_key(|(ix, _)| ix.orig);
        self.push_all(entries, out);
    }

    pub(crate) fn emit_object_template_segment(&self, seg: &[Def], q: &mut Queues, out: &mut Vec<Ent>) {
        let Some(anchor) = seg.first() else { return };
        let Some(obts_def) = seg.iter().find(|d| d.sig == *b"OBTS") else {
            self.emit_scoped_segment(seg, q, out);
            return;
        };
        if q.get(b"OBTS").is_none_or(VecDeque::is_empty) {
            self.emit_scoped_segment(seg, q, out);
            return;
        }
        while let Some(mut ix) = q.get_mut(&anchor.sig).and_then(VecDeque::pop_front) {
            let template_count = q.get(b"OBTS").map_or(0, VecDeque::len);
            crate::normalize_rules::set_u32_count(&mut ix.ent, template_count as u32);
            self.push(ix.ent, anchor, out);
            for _ in 0..template_count {
                let Some(row_end) = first_index(q, b"OBTS") else { break };
                for def in seg.iter().skip(1).take_while(|d| d.sig != *b"OBTS") {
                    if let Some(entries) = q.get_mut(&def.sig)
                        && entries.front().is_some_and(|e| e.orig < row_end)
                        && let Some(ix) = entries.pop_front()
                    {
                        self.push(ix.ent, def, out);
                    }
                }
                if let Some(ix) = q.get_mut(b"OBTS").and_then(VecDeque::pop_front) {
                    self.push(ix.ent, obts_def, out);
                }
            }
            for def in seg.iter().skip_while(|d| d.sig != *b"STOP") {
                while let Some(ix) = q.get_mut(&def.sig).and_then(VecDeque::pop_front) {
                    self.push(ix.ent, def, out);
                }
            }
        }
    }
}

pub(crate) fn drop_empty_optional_fixed_subrecord(ent: &Ent, def: &Def) -> bool {
    if def.required || crate::default::value::fixed_size_hint(None, def).is_none() {
        return false;
    }
    // A null PACK branch INAM is a structural procedure-tree marker (each POBA/POEA/POCA branch is an
    // INAM+PDTO pair), not an optional payload.
    if ent.sig == *b"INAM" && matches!(def.scope.as_deref(), Some("onbegin" | "onend" | "onchange")) {
        return false;
    }
    // Delta: a patrol row is XPRD, XPPA, INAM, PDTO; a null patrol idle is kept (dropping it leaves XPPA
    // followed by PDTO). `post_walk` writes it as a null FormID.
    if ent.sig == *b"INAM" && matches!(def.scope.as_deref(), Some("patrol" | "patrol_data")) {
        return false;
    }
    ent.kind == Kind::None
}

/// A later scope lists this optional member and that scope's anchor comes before the member's first
/// entry: the entry belongs to the scope, so the unscoped slot stays empty.
fn should_skip_optional_unscoped_duplicate(trd: &RecDefs, at: usize, def: &Def, q: &Queues) -> bool {
    if def.required || def.multiple || def.scope.is_some() {
        return false;
    }
    let Some(first) = first_index(q, &def.sig) else { return false };
    let defs = trd.defs.as_slice();
    let mut index = at + 1;
    while index < defs.len() {
        let Some(scope) = defs[index].scope.as_deref() else {
            index += 1;
            continue;
        };
        let start = index;
        index += 1;
        while index < defs.len() && defs[index].scope.as_deref() == Some(scope) {
            index += 1;
        }
        let seg = &defs[start..index];
        if !seg.iter().any(|d| d.sig == def.sig) {
            continue;
        }
        if first_index(q, &seg[0].sig).is_some_and(|a| a < first) {
            return true;
        }
    }
    false
}

pub(crate) fn first_index(q: &Queues, sig: &Sig) -> Option<usize> {
    q.get(sig).and_then(VecDeque::front).map(|ix| ix.orig)
}

pub(crate) fn first_index_after(q: &Queues, sigs: &[&Sig], after: usize) -> Option<usize> {
    sigs.iter().filter_map(|sig| q.get(*sig).and_then(|e| e.iter().map(|ix| ix.orig).find(|&i| i > after))).min()
}

pub(crate) fn first_index_of(q: &Queues, sigs: &[&Sig]) -> Option<usize> {
    sigs.iter().filter_map(|sig| first_index(q, sig)).min()
}

pub(crate) fn pop_first_in_range(q: &mut Queues, sig: &Sig, start: usize, end: usize) -> Option<Ix> {
    let entries = q.get_mut(sig)?;
    let pos = entries.iter().position(|ix| ix.orig >= start && ix.orig < end)?;
    entries.remove(pos)
}

pub(crate) fn pop_all_in_range(q: &mut Queues, sig: &Sig, start: usize, end: usize) -> Vec<Ix> {
    let Some(entries) = q.get_mut(sig) else { return Vec::new() };
    let mut popped = Vec::new();
    let mut rest = VecDeque::with_capacity(entries.len());
    for ix in entries.drain(..) {
        if ix.orig >= start && ix.orig < end { popped.push(ix) } else { rest.push_back(ix) }
    }
    *entries = rest;
    popped
}

pub(crate) fn pop_all_sigs_in_range(q: &mut Queues, sigs: &[Sig], start: usize, end: usize) -> Vec<Ix> {
    let mut popped = Vec::new();
    for sig in sigs {
        popped.extend(pop_all_in_range(q, sig, start, end));
    }
    popped.sort_by_key(|ix| ix.orig);
    popped
}

pub(crate) fn pop_all_segment_entries_in_range<'d>(q: &mut Queues, seg: &'d [Def], start: usize, end: usize) -> Vec<(Ix, &'d Def)> {
    let mut popped = Vec::new();
    for def in seg {
        for ix in pop_all_in_range(q, &def.sig, start, end) {
            popped.push((ix, def));
        }
    }
    popped.sort_by_key(|(ix, _)| ix.orig);
    popped
}

pub(crate) fn first_segment_entry_index_before(q: &Queues, seg: &[Def], end: usize) -> Option<usize> {
    seg.iter().filter_map(|d| first_index(q, &d.sig)).filter(|&i| i < end).min()
}

pub(crate) fn has_condition_string_rows(seg: &[Def]) -> bool {
    seg.iter().any(|d| matches!(&d.sig, b"CTDA" | b"CTDT")) && seg.iter().any(|d| matches!(&d.sig, b"CIS1" | b"CIS2"))
}

fn is_condition_anchor_segment(seg: &[Def]) -> bool {
    seg.first().is_some_and(|d| matches!(&d.sig, b"CTDA" | b"CTDT")) && seg.iter().any(|d| matches!(&d.sig, b"CIS1" | b"CIS2"))
}

pub(crate) fn condition_scope_row_end(seg: &[Def], q: &Queues, anchor_index: usize, fallback: usize) -> usize {
    if seg.first().and_then(|d| d.scope.as_deref()) != Some("body_text") {
        return fallback;
    }
    let mut end = fallback;
    for sig in [b"ISIZ", b"ITXT"] {
        if let Some(i) = q.get(sig).and_then(|e| e.iter().map(|ix| ix.orig).find(|&i| i > anchor_index)) {
            end = end.min(i);
        }
    }
    end
}

pub(crate) fn scoped_segment_by_id<'d>(trd: &'d RecDefs, scope: &str) -> Option<(usize, &'d [Def])> {
    let defs = trd.defs.as_slice();
    let start = defs.iter().position(|d| d.scope.as_deref() == Some(scope))?;
    let mut end = start + 1;
    while end < defs.len() && defs[end].scope.as_deref() == Some(scope) {
        end += 1;
    }
    Some((end, &defs[start..end]))
}

/// Starfield's `FLLD` follows the model in vanilla records whose schema lists it only inside a `BFCB` component (STAT,
/// SCOL, EXPL...).
fn emit_model_flags(q: &mut Queues, out: &mut Vec<Ent>) {
    if let Some(flags) = q.get_mut(b"FLLD").and_then(VecDeque::pop_front) {
        let at = out.iter().rposition(|e| e.sig == *b"MODL").map_or(out.len(), |model| model + 1);
        out.insert(at, flags.ent);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use conv_core::plugin::{Plugin, Sub};
    use rustc_hash::FxHashMap;

    use crate::default::Kind;
    use crate::order::Kernel;
    use crate::rec::TRec;
    use crate::site::FormKey;
    use crate::world::{RunConfig, Warning, World};

    #[test]
    fn keeps_a_null_cell_ltmp_like_the_ck() {
        let source = Plugin::from_records("Src.esm", &["Fallout4.esm"], &[]).unwrap();
        let config = RunConfig { source_game: "fo76".into(), target_game: "fo4".into(), output_plugin: "Out.esm".into(), target_localized: true };
        let w = World::new(config, Arc::new(source), false, FxHashMap::default(), Vec::new(), Vec::new()).unwrap();
        let kernel = Kernel::new(w.target_defs.clone(), None, &w.names);
        let mut trec = TRec {
            sig: *b"CELL",
            key: FormKey { plugin: 0, local: 0x800 },
            flags: 0,
            version_control: 0,
            form_version: 131,
            version2: 0,
            subs: vec![Sub { sig: *b"DATA", data: vec![1, 0] }, Sub { sig: *b"LTMP", data: vec![0; 4] }],
            sites: Vec::new(),
            warnings: Vec::<Warning>::new(),
        };
        let mut kinds = vec![Kind::Bytes, Kind::None];
        kernel.normalize(None, &mut trec, &mut kinds);
        assert!(trec.subs.iter().any(|s| s.sig == *b"LTMP"), "{:?}", trec.subs.iter().map(|s| s.sig).collect::<Vec<_>>());
    }

    fn kernel_for_fnv_source() -> (World, Kernel) {
        let source = Plugin::from_records("Src.esm", &["Fallout4.esm"], &[]).unwrap();
        let config = RunConfig { source_game: "fnv".into(), target_game: "fo4".into(), output_plugin: "Out.esm".into(), target_localized: true };
        let world = World::new(config, Arc::new(source), false, FxHashMap::default(), Vec::new(), Vec::new()).unwrap();
        let kernel = Kernel::new(world.target_defs.clone(), None, &world.names);
        (world, kernel)
    }

    fn normalize_mesg(kernel: &Kernel, subs: Vec<Sub>) -> Vec<Sub> {
        let mut kinds = vec![Kind::Bytes; subs.len()];
        let mut trec = TRec { sig: *b"MESG", key: FormKey { plugin: 0, local: 0x800 }, flags: 0, version_control: 0, form_version: 131, version2: 0, subs, sites: Vec::new(), warnings: Vec::<Warning>::new() };
        kernel.normalize(None, &mut trec, &mut kinds);
        trec.subs
    }

    #[test]
    fn mesg_buttons_keep_every_condition_in_order_with_their_strings() {
        let (_world, kernel) = kernel_for_fnv_source();
        let sub = |sig: &[u8; 4], tag: u8| Sub { sig: *sig, data: if matches!(sig, b"CTDA") { let mut row = vec![0; 32]; row[12] = tag; row } else { vec![tag, 0, 0, 0] } };
        let subs = vec![sub(b"ITXT", 1), sub(b"ITXT", 2), sub(b"CTDA", 10), sub(b"CTDA", 11), sub(b"CIS2", 12), sub(b"CTDA", 13), sub(b"CIS1", 14), sub(b"CTDA", 15), sub(b"ITXT", 3), sub(b"CTDA", 16)];
        let out = normalize_mesg(&kernel, subs);
        let order: Vec<(String, u8)> = out.iter().map(|s| (String::from_utf8_lossy(&s.sig).into_owned(), if s.sig == *b"CTDA" { s.data[12] } else { s.data[0] })).collect();
        let want = [("ITXT", 1), ("ITXT", 2), ("CTDA", 10), ("CTDA", 11), ("CIS2", 12), ("CTDA", 13), ("CIS1", 14), ("CTDA", 15), ("ITXT", 3), ("CTDA", 16)];
        assert_eq!(order, want.map(|(sig, tag)| (sig.to_string(), tag)));
    }

    /// Lucas Simms (FO3 000A60): key, duster+COED, rifle list, hat+COED. A COED belongs to the CNTO it
    /// follows; zipping them onto the first CNTOs gave the key the duster's COED and the duster the hat's,
    /// and FO4 then never wore the duster.
    #[test]
    fn npc_coed_stays_with_the_cnto_it_follows() {
        let (_world, kernel) = kernel_for_fnv_source();
        let cnto = |item: u8| Sub { sig: *b"CNTO", data: vec![item, 0, 0, 0, 1, 0, 0, 0] };
        let coed = |tag: u8| Sub { sig: *b"COED", data: [vec![0; 8], vec![tag, 0, 0, 0]].concat() };
        let subs = vec![cnto(1), cnto(2), coed(20), cnto(3), cnto(4), coed(40)];
        let mut kinds = vec![Kind::Bytes; subs.len()];
        let mut trec = TRec { sig: *b"NPC_", key: FormKey { plugin: 0, local: 0x800 }, flags: 0, version_control: 0, form_version: 131, version2: 0, subs, sites: Vec::new(), warnings: Vec::<Warning>::new() };
        kernel.normalize(None, &mut trec, &mut kinds);
        let rows: Vec<(String, u8)> = trec.subs.iter().filter(|s| matches!(&s.sig, b"CNTO" | b"COED")).map(|s| (String::from_utf8_lossy(&s.sig).into_owned(), if s.sig == *b"CNTO" { s.data[0] } else { s.data[8] })).collect();
        let want = [("CNTO", 1), ("CNTO", 2), ("COED", 20), ("CNTO", 3), ("CNTO", 4), ("COED", 40)];
        assert_eq!(rows, want.map(|(sig, tag)| (sig.to_string(), tag)));
    }

    fn walk_rows(sig: &[u8; 4], rows: &[(&[u8; 4], usize)]) -> (Vec<String>, Vec<String>) {
        let (_world, kernel) = kernel_for_fnv_source();
        let sub = |(i, (sig, len)): (usize, &(&[u8; 4], usize))| Sub { sig: **sig, data: (0..*len).map(|b| if b == 0 { i as u8 + 1 } else { 0 }).collect() };
        let subs: Vec<Sub> = rows.iter().enumerate().map(sub).collect();
        let label = |subs: &[Sub]| subs.iter().map(|s| format!("{}:{}", s.sig.escape_ascii(), s.data.first().copied().unwrap_or(0))).collect::<Vec<_>>();
        let want = label(&subs);
        let mut kinds = vec![Kind::Bytes; subs.len()];
        let mut trec = TRec { sig: *sig, key: FormKey { plugin: 0, local: 0x800 }, flags: 0, version_control: 0, form_version: 131, version2: 0, subs, sites: Vec::new(), warnings: Vec::<Warning>::new() };
        kernel.normalize(None, &mut trec, &mut kinds);
        (label(&trec.subs), want)
    }

    /// FO76 dn_CommonGun's shape: a ruleset count, then that many rules, one of them with no keywords. Pairing
    /// each count with one rule kept 10 of its 573 rules.
    #[test]
    fn innr_rulesets_keep_every_rule_in_order() {
        let (v, w, y, k): (_, _, _, &[u8; 4]) = ((b"VNAM", 4), (b"WNAM", 4), (b"YNAM", 2), b"KWDA");
        let mut rows = vec![v];
        for _ in 0..3 {
            rows.extend([w, (b"KSIZ", 4), (k, 4), y]);
        }
        rows.extend([v, w, y, w, (b"KSIZ", 4), (k, 8), y, v, v]);
        // The walk recounts the record's first KSIZ from its KWDA.
        let (mut got, mut want) = walk_rows(b"INNR", &rows);
        assert_eq!((got[2].as_str(), want[2].as_str()), ("KSIZ:1", "KSIZ:3"));
        (got.remove(2), want.remove(2));
        assert_eq!(got, want);
    }

    #[test]
    fn repeated_and_optional_row_members_stay_in_their_row() {
        let cases: [(&[u8; 4], &[(&[u8; 4], usize)]); 7] = [
            (b"REFR", &[(b"NAME", 4), (b"XAPD", 1), (b"XAPR", 8), (b"XAPR", 8), (b"DATA", 24)]),
            (b"SNDR", &[(b"ITMS", 0), (b"INTV", 4), (b"FNAM", 4), (b"FNAM", 4), (b"ITME", 0), (b"ITMS", 0), (b"INTV", 4), (b"FNAM", 4), (b"ITME", 0)]),
            (b"MSWP", &[(b"BNAM", 2), (b"SNAM", 2), (b"BNAM", 2), (b"SNAM", 2), (b"CNAM", 4)]),
            (b"SMQN", &[(b"NNAM", 4), (b"NNAM", 4), (b"RNAM", 4)]),
            (b"FACT", &[(b"RNAM", 4), (b"RNAM", 4), (b"MNAM", 4), (b"FNAM", 4)]),
            (b"LVLI", &[(b"LVLO", 12), (b"LVLO", 12), (b"COED", 12)]),
            (b"INFO", &[(b"TRDA", 20), (b"NAM1", 4), (b"NAM2", 2), (b"TRDA", 20), (b"NAM1", 4), (b"NAM2", 2), (b"NAM9", 4)]),
        ];
        for (sig, rows) in cases {
            let (got, want) = walk_rows(sig, rows);
            assert_eq!(got, want);
        }
        let (got, want) = walk_rows(b"RACE", &[(b"ATKD", 44), (b"ATKE", 2), (b"ATKD", 44), (b"ATKE", 2), (b"ATKT", 2)]);
        assert_eq!(got, want);
        let part = [(b"BPTN", 4), (b"BPNN", 2), (b"BPNT", 2)];
        let (got, want) = walk_rows(b"BPTD", &[&part[..], &part[..], &[(b"INAM", 4), (b"DNAM", 4)]].concat());
        assert_eq!(got, want);
    }

    #[test]
    fn row_members_before_the_first_row_are_dropped() {
        assert_eq!(walk_rows(b"SNDR", &[(b"FNAM", 4)]).0, Vec::<String>::new());
        assert_eq!(walk_rows(b"BPTD", &[(b"BPNN", 2), (b"BPNT", 2)]).0, Vec::<String>::new());
    }

    #[test]
    fn starfield_flags_only_cont_data_becomes_fo4_flags_and_weight() {
        let source = Plugin::from_records("Starfield.esm", &[], &[]).unwrap();
        let config = RunConfig { source_game: "starfield".into(), target_game: "fo4".into(), output_plugin: "Out.esm".into(), target_localized: true };
        let w = World::new(config, Arc::new(source), false, FxHashMap::default(), Vec::new(), Vec::new()).unwrap();
        let kernel = Kernel::new(w.target_defs.clone(), Some(w.source_defs.clone()), &w.names);
        let mut trec = TRec {
            sig: *b"CONT",
            key: FormKey { plugin: 0, local: 0x815 },
            flags: 0,
            version_control: 0,
            form_version: 131,
            version2: 0,
            subs: vec![Sub { sig: *b"DATA", data: vec![0x0A] }],
            sites: Vec::new(),
            warnings: Vec::<Warning>::new(),
        };
        let mut kinds = vec![Kind::Uint(1)];
        kernel.normalize(Some(b"CONT"), &mut trec, &mut kinds);
        let data = trec.subs.iter().find(|s| s.sig == *b"DATA").expect("DATA kept");
        assert_eq!(data.data, [0x02, 0, 0, 0, 0]);
    }
}
