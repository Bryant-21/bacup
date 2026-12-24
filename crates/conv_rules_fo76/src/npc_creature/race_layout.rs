//! The FO4 RACE subrecord layout. A record copied from a master is not in that layout (attack rows, head
//! data, phonemes), so a rule adding one must lay it out the same way.
//!
//! Subrecords are queued by signature with their original index and emitted in schema order:
//! - an unscoped slot takes one queued entry (all when repeatable), unless an optional single slot's entry
//!   sits after a later scope's anchor that also lists it;
//! - a scope emits rows: the anchor, then one entry of each other member; `body_data` takes everything
//!   between its anchor and GNAM; the behaviour-graph scopes split the MNAM/FNAM runs; `subgraph_data` keeps
//!   source order; `equip_slots` rows stop at the next anchor;
//! - everything from the first NAM0 (else BSMP) on is regrouped: male head data, female head data, race
//!   links, subgraphs, chatter, morph values, late metadata, bone scales, icons (INDX/HEAD pairs and
//!   FMRI/FMRN face morphs stay in their gendered head data, as in vanilla FO4);
//! - optional fixed-size FormIDs that are null are dropped; KSIZ follows the first KWDA; a one-colour HCLF
//!   gets a null female colour.

use conv_core::error::ConversionError;
use std::collections::VecDeque;

use conv_core::plugin::{Rec, Sub};
use rustc_hash::{FxHashMap, FxHashSet};
use serde_json::Value;

type Sig = [u8; 4];

struct Def {
    sig: Sig,
    scope: Option<String>,
    multiple: bool,
    required: bool,
    null_formid_drops: bool,
}

pub struct RaceLayout {
    defs: Vec<Def>,
}

struct Entry {
    index: usize,
    sub: Sub,
}

type Queues = FxHashMap<Sig, VecDeque<Entry>>;

impl RaceLayout {
    pub fn for_game(game: &str) -> Result<Self, ConversionError> {
        let text = esp_schema::schema_json_for_game(game).ok_or_else(|| ConversionError::InvalidData(format!("no embedded schema for {game}")))?;
        let root: Value = serde_json::from_str(text).map_err(ConversionError::external)?;
        let race = root["records"].as_array().into_iter().flatten().find(|r| r["id"] == "RACE").ok_or(ConversionError::InvalidData("schema has no RACE".into()))?;
        let defs = race["subrecords"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|s| {
                let sig = <Sig>::try_from(s["id"].as_str()?.as_bytes()).ok()?;
                let required = s["required"].as_bool().unwrap_or(false);
                Some(Def {
                    sig,
                    scope: s["scope_id"].as_str().map(str::to_string),
                    multiple: s["repeatable"].as_bool().unwrap_or(false),
                    required,
                    null_formid_drops: !required && s["kind"] != "raw" && s["codec"] == "formid",
                })
            })
            .collect();
        Ok(RaceLayout { defs })
    }

    fn scope_ranges(&self) -> Vec<(usize, usize)> {
        let mut out = Vec::new();
        let mut i = 0;
        while i < self.defs.len() {
            let Some(scope) = &self.defs[i].scope else {
                i += 1;
                continue;
            };
            let start = i;
            while i < self.defs.len() && self.defs[i].scope.as_ref() == Some(scope) {
                i += 1;
            }
            out.push((start, i));
        }
        out
    }

    pub fn normalize(&self, rec: &mut Rec) {
        let known: FxHashSet<Sig> = self.defs.iter().map(|d| d.sig).collect();
        let late_start = rec.subs.iter().position(|s| s.sig == *b"NAM0").or_else(|| rec.subs.iter().position(|s| s.sig == *b"BSMP"));
        let mut queues: Queues = FxHashMap::default();
        let mut late = Vec::new();
        for (index, sub) in std::mem::take(&mut rec.subs).into_iter().enumerate() {
            if !known.contains(&sub.sig) {
                continue;
            }
            if late_start.is_some_and(|s| index >= s) {
                late.push(Entry { index, sub });
            } else {
                queues.entry(sub.sig).or_default().push_back(Entry { index, sub });
            }
        }

        let mut out = Vec::new();
        let mut i = 0;
        while i < self.defs.len() {
            let def = &self.defs[i];
            if let Some(scope) = def.scope.as_deref() {
                let start = i;
                while i < self.defs.len() && self.defs[i].scope.as_deref() == Some(scope) {
                    i += 1;
                }
                let segment = &self.defs[start..i];
                match scope {
                    "body_data" => self.body_data(segment, &mut queues, &mut out),
                    "male_behavior_graph" => self.behavior_graphs(segment, i, &mut queues, &mut out),
                    "subgraph_data" => {
                        let mut body: Vec<Entry> = segment.iter().flat_map(|d| pop_range(&mut queues, d.sig, 0, usize::MAX)).collect();
                        body.sort_by_key(|e| e.index);
                        for e in body {
                            push(def_for(segment, e.sub.sig), e.sub, &mut out);
                        }
                    }
                    "equip_slots" => original_range_rows(segment, &mut queues, &mut out),
                    _ => scoped_rows(segment, &mut queues, &mut out),
                }
                continue;
            }
            if !self.skip_optional_duplicate(i, &queues)
                && let Some(entries) = queues.get_mut(&def.sig)
            {
                if def.multiple {
                    while let Some(e) = entries.pop_front() {
                        push(def, e.sub, &mut out);
                    }
                } else if let Some(e) = entries.pop_front() {
                    push(def, e.sub, &mut out);
                }
            }
            i += 1;
        }
        self.late_entries(late, &mut out);

        if let Some(n) = out.iter().find(|s| s.sig == *b"KWDA").filter(|s| s.data.len() % 4 == 0).map(|s| s.data.len() / 4)
            && let Some(ksiz) = out.iter_mut().find(|s| s.sig == *b"KSIZ")
            && ksiz.data.len() >= 4
        {
            ksiz.data[..4].copy_from_slice(&(n as u32).to_le_bytes());
        }
        for hclf in out.iter_mut().filter(|s| s.sig == *b"HCLF" && s.data.len() == 4) {
            hclf.data.extend([0; 4]);
        }
        rec.subs = out;
    }

    fn skip_optional_duplicate(&self, at: usize, queues: &Queues) -> bool {
        let def = &self.defs[at];
        if def.required || def.multiple || def.scope.is_some() {
            return false;
        }
        let Some(first) = front(queues, def.sig) else { return false };
        self.scope_ranges().into_iter().filter(|(s, _)| *s > at).any(|(s, e)| {
            self.defs[s..e].iter().any(|d| d.sig == def.sig) && front(queues, self.defs[s].sig).is_some_and(|a| a < first)
        })
    }

    fn body_data(&self, segment: &[Def], queues: &mut Queues, out: &mut Vec<Sub>) {
        let Some(start) = front(queues, segment[0].sig) else { return };
        let end = front(queues, *b"GNAM").unwrap_or(usize::MAX);
        for e in pop_sigs_range(queues, segment, start, end) {
            push(def_for(segment, e.sub.sig), e.sub, out);
        }
    }

    fn behavior_graphs(&self, male: &[Def], male_end: usize, queues: &mut Queues, out: &mut Vec<Sub>) {
        let female_end = (male_end..self.defs.len()).find(|&j| self.defs[j].scope.as_deref() != Some("female_behavior_graph")).unwrap_or(self.defs.len());
        let female = &self.defs[male_end..female_end];
        if female.is_empty() {
            return scoped_rows(male, queues, out);
        }
        let sigs: FxHashSet<Sig> = male.iter().chain(female).map(|d| d.sig).collect();
        let range_end = self.defs[female_end..].iter().filter(|d| !sigs.contains(&d.sig)).filter_map(|d| front(queues, d.sig)).min().unwrap_or(usize::MAX);
        let Some(first_male) = queues.get(b"MNAM").and_then(|q| q.iter().find(|e| e.index < range_end)).map(|e| e.index) else {
            return scoped_rows(male, queues, out);
        };
        let all: Vec<&Def> = male.iter().chain(female).collect();
        let mut entries: Vec<Entry> = Vec::new();
        let mut seen = FxHashSet::default();
        for d in &all {
            if seen.insert(d.sig) {
                entries.extend(pop_range(queues, d.sig, first_male, range_end));
            }
        }
        entries.sort_by_key(|e| e.index);
        let second_male = entries.iter().filter(|e| e.sub.sig == *b"MNAM" && e.index > first_male).map(|e| e.index).min();
        let first_female = entries.iter().filter(|e| e.sub.sig == *b"FNAM").map(|e| e.index).min();
        let male_payload_end = second_male.unwrap_or(first_female.unwrap_or(usize::MAX));
        let female_payload_start = match (first_female, second_male) {
            (Some(f), Some(m)) if f < m => f,
            (_, Some(m)) => m,
            (Some(f), None) => f,
            (None, None) => usize::MAX,
        };
        let (mut male_marker, mut female_marker) = (None, None);
        let (mut male_payload, mut female_payload) = (Vec::new(), Vec::new());
        for e in entries {
            if e.sub.sig == *b"MNAM" {
                if e.index == first_male && male_marker.is_none() {
                    male_marker = Some(e.sub);
                }
                continue;
            }
            if e.sub.sig == *b"FNAM" {
                if Some(e.index) == first_female && female_marker.is_none() {
                    female_marker = Some(e.sub);
                }
                continue;
            }
            if e.index > first_male && e.index < male_payload_end {
                male_payload.push(e.sub);
            } else if e.index > female_payload_start {
                female_payload.push(e.sub);
            }
        }
        if let Some(m) = male_marker {
            push(&male[0], m, out);
        }
        for s in male_payload {
            if let Some(d) = male.iter().find(|d| d.sig == s.sig) {
                push(d, s, out);
            }
        }
        if let Some(f) = female_marker {
            push(&female[0], f, out);
        }
        for s in female_payload {
            if let Some(d) = female.iter().find(|d| d.sig == s.sig) {
                push(d, s, out);
            }
        }
    }

    fn late_entries(&self, mut entries: Vec<Entry>, out: &mut Vec<Sub>) {
        entries.sort_by_key(|e| e.index);
        let mut in_bone_range = false;
        let mut head = 0usize;
        let mut buckets: [Vec<Sub>; 9] = Default::default();
        const MALE: usize = 0;
        const FEMALE: usize = 1;
        for e in entries {
            match &e.sub.sig {
                b"BSMP" => in_bone_range = false,
                b"BMMP" => in_bone_range = true,
                _ => {}
            }
            let defs: Vec<&Def> = self.defs.iter().filter(|d| d.sig == e.sub.sig).collect();
            let which = usize::from(e.sub.sig == *b"BSMS" && in_bone_range);
            let Some(def) = defs.get(which).or_else(|| defs.first()) else { continue };
            if dropped(def, &e.sub) {
                continue;
            }
            let bucket = match &e.sub.sig {
                b"NAM0" => {
                    head += 1;
                    if head == 1 { MALE } else { FEMALE }
                }
                b"FNAM" | b"RPRF" | b"AHCF" | b"FTSF" | b"DFTF" => {
                    head = head.max(2);
                    FEMALE
                }
                b"NAM8" | b"RNAM" | b"SRAC" => 2,
                b"SADD" | b"SAKD" | b"STKD" | b"SGNM" | b"SAPT" | b"SRAF" => 3,
                b"PTOP" | b"NTOP" => 4,
                b"MSID" | b"MSM0" | b"MSM1" => 5,
                b"MLSI" | b"HNAM" | b"HLTX" | b"QSTI" => 6,
                b"BSMP" | b"BSMB" | b"BSMS" | b"BMMP" => 7,
                b"ICON" => 8,
                _ if head >= 2 => FEMALE,
                _ => MALE,
            };
            buckets[bucket].push(e.sub);
        }
        out.extend(buckets.into_iter().flatten());
    }
}

fn front(queues: &Queues, sig: Sig) -> Option<usize> {
    queues.get(&sig).and_then(VecDeque::front).map(|e| e.index)
}

fn def_for(segment: &[Def], sig: Sig) -> &Def {
    segment.iter().find(|d| d.sig == sig).expect("segment member")
}

fn dropped(def: &Def, sub: &Sub) -> bool {
    def.null_formid_drops && sub.data.len() >= 4 && sub.data[..4] == [0; 4]
}

fn push(def: &Def, sub: Sub, out: &mut Vec<Sub>) {
    if !dropped(def, &sub) {
        out.push(sub);
    }
}

fn pop_range(queues: &mut Queues, sig: Sig, start: usize, end: usize) -> Vec<Entry> {
    let Some(q) = queues.get_mut(&sig) else { return Vec::new() };
    let (taken, kept): (Vec<Entry>, Vec<Entry>) = q.drain(..).partition(|e| e.index >= start && e.index < end);
    q.extend(kept);
    taken
}

fn pop_sigs_range(queues: &mut Queues, segment: &[Def], start: usize, end: usize) -> Vec<Entry> {
    let sigs: FxHashSet<Sig> = segment.iter().map(|d| d.sig).collect();
    let mut out: Vec<Entry> = sigs.into_iter().flat_map(|s| pop_range(queues, s, start, end)).collect();
    out.sort_by_key(|e| e.index);
    out
}

fn scoped_rows(segment: &[Def], queues: &mut Queues, out: &mut Vec<Sub>) {
    while let Some(anchor) = queues.get_mut(&segment[0].sig).and_then(VecDeque::pop_front) {
        push(&segment[0], anchor.sub, out);
        for d in &segment[1..] {
            if let Some(e) = queues.get_mut(&d.sig).and_then(VecDeque::pop_front) {
                push(d, e.sub, out);
            }
        }
    }
}

fn original_range_rows(segment: &[Def], queues: &mut Queues, out: &mut Vec<Sub>) {
    while let Some(anchor) = queues.get_mut(&segment[0].sig).and_then(VecDeque::pop_front) {
        let row_end = front(queues, segment[0].sig).unwrap_or(usize::MAX);
        let row_start = anchor.index + 1;
        push(&segment[0], anchor.sub, out);
        for d in &segment[1..] {
            let mut taken = pop_range(queues, d.sig, row_start, row_end);
            if !d.multiple && taken.len() > 1 {
                let rest = taken.split_off(1);
                let q = queues.entry(d.sig).or_default();
                q.extend(rest);
                q.make_contiguous().sort_by_key(|e| e.index);
            }
            for e in taken {
                push(d, e.sub, out);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn head_parts_keep_indx_and_face_morphs_stay_in_their_gendered_head_data() {
        let order = ["EDID", "NAM0", "MNAM", "INDX", "HEAD", "FMRI", "FMRN", "NAM0", "FNAM", "INDX", "HEAD", "FMRI", "FMRN", "SADD", "SGNM", "PTOP", "MLSI"];
        let subs = order.iter().map(|s| Sub { sig: <Sig>::try_from(s.as_bytes()).unwrap(), data: vec![1, 2, 3, 4] }).collect();
        let mut rec = Rec { sig: *b"RACE", form_id: 1, flags: 0, version_control: 0, form_version: 131, version2: 0, subs };
        RaceLayout::for_game("fo4").unwrap().normalize(&mut rec);
        let got: Vec<String> = rec.subs.iter().map(|s| String::from_utf8_lossy(&s.sig).into_owned()).collect();
        assert_eq!(got, order);
    }
}
