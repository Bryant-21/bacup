//! RACE emitters: body data (up to `GNAM`), male/female behaviour graphs, and the late entries from
//! the head data on (gendered head data with their INDX/HEAD pairs and FMRI/FMRN face morphs, race
//! links, subgraphs, chatter, morphs, metadata, bone scale data, icons), which the member walk cannot place.

use conv_core::plugin::Sig;

use super::walk::{drop_empty_optional_fixed_subrecord, first_index, pop_all_sigs_in_range, scoped_segment_by_id, Ix, Queues};
use super::{Cx, Ent};
use crate::plan::Def;

fn sigs_of(seg: &[Def]) -> Vec<Sig> {
    let mut sigs: Vec<Sig> = Vec::new();
    for d in seg {
        if !sigs.contains(&d.sig) {
            sigs.push(d.sig);
        }
    }
    sigs
}

impl<'a> Cx<'a> {
    pub(crate) fn emit_race_body_data_segment(&self, seg: &[Def], q: &mut Queues, out: &mut Vec<Ent>) {
        let Some(anchor) = seg.first() else { return };
        let Some(start) = first_index(q, &anchor.sig) else { return };
        let end = first_index(q, b"GNAM").unwrap_or(usize::MAX);
        let entries = pop_all_sigs_in_range(q, &sigs_of(seg), start, end);
        for ix in entries {
            // The last definition of each signature wins.
            if let Some(def) = seg.iter().rev().find(|d| d.sig == ix.ent.sig) {
                self.push(ix.ent, def, out);
            }
        }
    }

    pub(crate) fn emit_race_behavior_graph_segments(&self, male: &[Def], q: &mut Queues, out: &mut Vec<Ent>) {
        let Some((female_end, female)) = scoped_segment_by_id(self.trd, "female_behavior_graph") else {
            return self.emit_scoped_segment(male, q, out);
        };
        let mut sigs = sigs_of(male);
        for s in sigs_of(female) {
            if !sigs.contains(&s) {
                sigs.push(s);
            }
        }
        let range_end = self.trd.defs[female_end..].iter().filter(|d| !sigs.contains(&d.sig)).filter_map(|d| first_index(q, &d.sig)).min().unwrap_or(usize::MAX);
        let Some(first_male) = q.get(b"MNAM").and_then(|e| e.iter().map(|ix| ix.orig).find(|&i| i < range_end)) else {
            return self.emit_scoped_segment(male, q, out);
        };
        let entries = pop_all_sigs_in_range(q, &sigs, first_male, range_end);
        let second_male = entries.iter().filter(|ix| ix.ent.sig == *b"MNAM" && ix.orig > first_male).map(|ix| ix.orig).min();
        let first_female = entries.iter().filter(|ix| ix.ent.sig == *b"FNAM").map(|ix| ix.orig).min();
        let male_payload_end = second_male.unwrap_or(first_female.unwrap_or(usize::MAX));
        let female_payload_start = match (first_female, second_male) {
            (Some(f), Some(m)) if f < m => f,
            (_, Some(m)) => m,
            (Some(f), None) => f,
            (None, None) => usize::MAX,
        };
        let (mut male_marker, mut female_marker) = (None, None);
        let (mut male_payload, mut female_payload) = (Vec::new(), Vec::new());
        for ix in entries {
            let i = ix.orig;
            if ix.ent.sig == *b"MNAM" {
                if i == first_male && male_marker.is_none() {
                    male_marker = Some(ix.ent);
                }
                continue;
            }
            if ix.ent.sig == *b"FNAM" {
                if Some(i) == first_female && female_marker.is_none() {
                    female_marker = Some(ix.ent);
                }
                continue;
            }
            if i > first_male && i < male_payload_end {
                male_payload.push(ix.ent);
            } else if i > female_payload_start {
                female_payload.push(ix.ent);
            }
        }
        for (marker, payload, seg) in [(male_marker, male_payload, male), (female_marker, female_payload, female)] {
            if let Some(ent) = marker {
                self.push(ent, &seg[0], out);
            }
            for ent in payload {
                if let Some(def) = seg.iter().find(|d| d.sig == ent.sig) {
                    self.push(ent, def, out);
                }
            }
        }
    }

    pub(crate) fn emit_race_late_entries(&self, mut entries: Vec<Ix>, out: &mut Vec<Ent>) {
        let defs_for = |sig: &Sig| -> Vec<&Def> { self.trd.defs.iter().filter(|d| d.sig == *sig).collect() };
        let source_bsms: Vec<&Def> = self.srd.map(|s| s.defs.iter().filter(|d| d.sig == *b"BSMS").collect()).unwrap_or_default();
        entries.sort_by_key(|ix| ix.orig);
        let mut in_bone_range_modifiers = false;
        let mut head_data_index = 0usize;
        let (mut male_head, mut female_head, mut race_links, mut subgraphs, mut chatter) = (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
        let (mut morph_values, mut late_metadata, mut bone_scale_data, mut icons) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        for ix in entries {
            let sig = ix.ent.sig;
            match &sig {
                b"BSMP" => in_bone_range_modifiers = false,
                b"BMMP" => in_bone_range_modifiers = true,
                _ => {}
            }
            let def_index = usize::from(sig == *b"BSMS" && in_bone_range_modifiers);
            let defs = defs_for(&sig);
            let Some(def) = defs.get(def_index).or_else(|| defs.first()).copied() else { continue };
            let src = if sig == *b"BSMS" { source_bsms.get(def_index).copied() } else { self.src_def(&sig) };
            let ent = self.normalize_entry(ix.ent, src, def);
            if drop_empty_optional_fixed_subrecord(&ent, def) {
                continue;
            }
            match &sig {
                b"NAM0" => {
                    head_data_index += 1;
                    if head_data_index == 1 { male_head.push(ent) } else { female_head.push(ent) }
                }
                b"FNAM" | b"RPRF" | b"AHCF" | b"FTSF" | b"DFTF" => {
                    head_data_index = head_data_index.max(2);
                    female_head.push(ent);
                }
                b"MNAM" | b"NNAM" | b"RPRM" | b"AHCM" | b"FTSM" | b"DFTM" | b"WMAP" => {
                    if head_data_index >= 2 { female_head.push(ent) } else { male_head.push(ent) }
                }
                b"NAM8" | b"RNAM" | b"SRAC" => race_links.push(ent),
                b"SADD" | b"SAKD" | b"STKD" | b"SGNM" | b"SAPT" | b"SRAF" => subgraphs.push(ent),
                b"PTOP" | b"NTOP" => chatter.push(ent),
                b"MSID" | b"MSM0" | b"MSM1" => morph_values.push(ent),
                b"MLSI" | b"HNAM" | b"HLTX" | b"QSTI" => late_metadata.push(ent),
                b"BSMP" | b"BSMB" | b"BSMS" | b"BMMP" => bone_scale_data.push(ent),
                b"ICON" => icons.push(ent),
                // INDX/HEAD pairs, face morphs and everything else stay in their gendered head-data section.
                _ if head_data_index >= 2 => female_head.push(ent),
                _ => male_head.push(ent),
            }
        }
        for bucket in [male_head, female_head, race_links, subgraphs, chatter, morph_values, late_metadata, bone_scale_data, icons] {
            out.extend(bucket);
        }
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
    fn head_parts_keep_indx_and_face_morphs_stay_in_their_gendered_head_data() {
        let source = Plugin::from_records("Src.esm", &["Fallout4.esm"], &[]).unwrap();
        let config = RunConfig { source_game: "fo76".into(), target_game: "fo4".into(), output_plugin: "Out.esm".into(), target_localized: true };
        let w = World::new(config, Arc::new(source), false, FxHashMap::default(), Vec::new(), Vec::new()).unwrap();
        let kernel = Kernel::new(w.target_defs.clone(), None, &w.names);
        let order = ["NAM0", "MNAM", "INDX", "HEAD", "FMRI", "FMRN", "NAM0", "FNAM", "INDX", "HEAD", "FMRI", "FMRN", "PTOP", "MLSI", "BSMP"];
        let sub = |s: &str| {
            let data = if matches!(s, "NAM0" | "MNAM" | "FNAM") { Vec::new() } else { vec![1, 8, 0, 0] };
            Sub { sig: s.as_bytes().try_into().unwrap(), data }
        };
        let mut kinds: Vec<Kind> = order.iter().map(|s| if matches!(*s, "NAM0" | "MNAM" | "FNAM") { Kind::None } else { Kind::Bytes }).collect();
        let mut trec = TRec {
            sig: *b"RACE",
            key: FormKey { plugin: 0, local: 0x800 },
            flags: 0,
            version_control: 0,
            form_version: 131,
            version2: 0,
            subs: order.iter().map(|s| sub(s)).collect(),
            sites: Vec::new(),
            warnings: Vec::<Warning>::new(),
        };
        kernel.normalize(None, &mut trec, &mut kinds);
        let got: Vec<String> = trec.subs.iter().map(|s| String::from_utf8_lossy(&s.sig).into_owned()).collect();
        assert_eq!(got, order);
    }
}
