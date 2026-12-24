//! An NPC_ laid out the way the target encoder writes it, for records assembled from other records'
//! subrecords. Subrecords the schema lacks are dropped; the rest are emitted in schema order. An unscoped
//! slot takes one entry (every entry when repeatable); a scope emits rows anchored on its first member;
//! `destructible` keeps source order, one model per stage; `object_template` writes OBTE = number of OBTS,
//! then per OBTS row the OBTF/FULL that precede it. A FULL inside an OBTE..STOP span is a template name; any
//! other FULL is the record's name. A null single FormID that is not required is dropped; KSIZ follows KWDA;
//! fixed-size struct bytes are cut or zero-padded to the schema size.

use conv_core::error::ConversionError;
use std::collections::VecDeque;

use conv_core::plugin::{Rec, Sub};
use rustc_hash::FxHashMap;
use serde_json::Value;

struct Def {
    sig: [u8; 4],
    scope: Option<String>,
    repeatable: bool,
    required: bool,
    formid: bool,
    fixed: Option<usize>,
}

pub struct NpcEncoder(Vec<Def>);

type Queues = FxHashMap<[u8; 4], VecDeque<(usize, Sub)>>;

const TEMPLATE_FULL: [u8; 4] = *b"\0FUL";

fn key(def: &Def) -> [u8; 4] {
    if def.sig == *b"FULL" && def.scope.as_deref() == Some("object_template") { TEMPLATE_FULL } else { def.sig }
}

impl NpcEncoder {
    pub fn for_game(game: &str) -> Result<Self, ConversionError> {
        let text = esp_schema::schema_json_for_game(game).ok_or_else(|| ConversionError::InvalidData(format!("no embedded schema for {game}")))?;
        let root: Value = serde_json::from_str(text).map_err(ConversionError::external)?;
        let npc = root["records"].as_array().into_iter().flatten().find(|r| r["id"] == "NPC_").ok_or(ConversionError::InvalidData("schema has no NPC_".into()))?;
        let defs = npc["subrecords"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|s| {
                let sig = <[u8; 4]>::try_from(s["id"].as_str()?.as_bytes()).ok()?;
                let codec = s["codec"].as_str().unwrap_or("");
                let field_count = s["fields"].as_array().map_or(0, Vec::len);
                Some(Def {
                    sig,
                    scope: s["scope_id"].as_str().map(str::to_string),
                    repeatable: s["repeatable"].as_bool().unwrap_or(false),
                    required: s["required"].as_bool().unwrap_or(false),
                    formid: codec == "formid",
                    fixed: (s["kind"] != "raw").then(|| struct_size(codec, field_count)).flatten(),
                })
            })
            .collect();
        Ok(NpcEncoder(defs))
    }

    pub fn normalize(&self, rec: &mut Rec) {
        let mut queues: Queues = FxHashMap::default();
        let mut in_template = false;
        for (i, sub) in rec.subs.drain(..).enumerate() {
            match &sub.sig {
                b"OBTE" => in_template = true,
                b"STOP" => in_template = false,
                _ => {}
            }
            if self.0.iter().any(|d| d.sig == sub.sig) {
                let key = if in_template && sub.sig == *b"FULL" { TEMPLATE_FULL } else { sub.sig };
                queues.entry(key).or_default().push_back((i, sub));
            }
        }
        let mut out = Vec::new();
        let defs = &self.0;
        let mut i = 0;
        while i < defs.len() {
            let Some(scope) = defs[i].scope.as_deref() else {
                let def = &defs[i];
                if let Some(q) = queues.get_mut(&def.sig) {
                    let take = if def.repeatable { q.len() } else { q.len().min(1) };
                    for (_, sub) in q.drain(..take) {
                        push(def, sub, &mut out);
                    }
                }
                i += 1;
                continue;
            };
            let end = i + defs[i..].iter().take_while(|d| d.scope.as_deref() == Some(scope)).count();
            let segment = &defs[i..end];
            let has_obts = queues.get(b"OBTS").is_some_and(|q| !q.is_empty());
            match scope {
                "destructible" => destructible(segment, &mut queues, &mut out),
                "object_template" if has_obts => object_template(segment, &mut queues, &mut out),
                _ => scoped(segment, &mut queues, &mut out),
            }
            i = end;
        }
        if let Some(count) = out.iter().find(|s| s.sig == *b"KWDA").map(|s| (s.data.len() / 4) as u32)
            && let Some(ksiz) = out.iter_mut().find(|s| s.sig == *b"KSIZ")
            && ksiz.data.len() >= 4
        {
            ksiz.data[..4].copy_from_slice(&count.to_le_bytes());
        }
        rec.subs = out;
    }
}

fn push(def: &Def, mut sub: Sub, out: &mut Vec<Sub>) {
    if def.formid && !def.required && sub.data == [0; 4] {
        return;
    }
    if let Some(size) = def.fixed {
        sub.data.resize(size, 0);
    }
    out.push(sub);
}

fn pop(queues: &mut Queues, sig: &[u8; 4]) -> Option<(usize, Sub)> {
    queues.get_mut(sig)?.pop_front()
}

fn scoped(segment: &[Def], queues: &mut Queues, out: &mut Vec<Sub>) {
    while let Some((_, anchor)) = pop(queues, &segment[0].sig) {
        push(&segment[0], anchor, out);
        for def in &segment[1..] {
            if let Some((_, sub)) = pop(queues, &key(def)) {
                push(def, sub, out);
            }
        }
    }
}

fn destructible(segment: &[Def], queues: &mut Queues, out: &mut Vec<Sub>) {
    let mut body: Vec<(usize, Sub)> = Vec::new();
    for def in segment {
        if let Some(q) = queues.get_mut(&key(def)) {
            body.extend(q.drain(..));
        }
    }
    body.sort_by_key(|(i, _)| *i);
    let (mut active, mut has_model, mut discard) = (false, false, false);
    for (_, sub) in body {
        let keep = match &sub.sig {
            b"DSTD" => {
                (active, has_model, discard) = (true, false, false);
                true
            }
            b"DSTF" => {
                (active, has_model, discard) = (false, false, false);
                true
            }
            b"DMDL" if active => {
                discard = has_model;
                has_model = true;
                !discard
            }
            b"DMDT" | b"DMDC" | b"DMDS" if active && discard => false,
            _ => true,
        };
        if keep && let Some(def) = segment.iter().find(|d| d.sig == sub.sig) {
            push(def, sub, out);
        }
    }
}

fn object_template(segment: &[Def], queues: &mut Queues, out: &mut Vec<Sub>) {
    let obts = segment.iter().position(|d| d.sig == *b"OBTS").expect("object_template has OBTS");
    while let Some((_, mut anchor)) = pop(queues, &segment[0].sig) {
        let count = queues.get(b"OBTS").map_or(0, VecDeque::len);
        if anchor.data.len() >= 4 {
            anchor.data[..4].copy_from_slice(&(count as u32).to_le_bytes());
        }
        push(&segment[0], anchor, out);
        for _ in 0..count {
            let Some(row_end) = queues.get(b"OBTS").and_then(|q| q.front()).map(|(i, _)| *i) else { break };
            for def in &segment[1..obts] {
                if queues.get(&key(def)).and_then(|q| q.front()).is_some_and(|(i, _)| *i < row_end)
                    && let Some((_, sub)) = pop(queues, &key(def))
                {
                    push(def, sub, out);
                }
            }
            if let Some((_, sub)) = pop(queues, b"OBTS") {
                push(&segment[obts], sub, out);
            }
        }
        for def in segment.iter().skip_while(|d| d.sig != *b"STOP") {
            while let Some((_, sub)) = pop(queues, &key(def)) {
                push(def, sub, out);
            }
        }
    }
}

/// Size of a `struct:` codec of fixed-width members, when the schema lists one field per member (otherwise
/// the encoder passes the bytes through).
fn struct_size(codec: &str, field_count: usize) -> Option<usize> {
    let body = codec.strip_prefix("struct:")?;
    let sizes: Option<Vec<usize>> = body
        .split(',')
        .map(|c| match c {
            "b" | "B" => Some(1),
            "h" | "H" => Some(2),
            "i" | "I" | "f" => Some(4),
            "q" | "Q" | "d" => Some(8),
            _ => None,
        })
        .collect();
    let sizes = sizes?;
    (sizes.len() == field_count).then(|| sizes.iter().sum())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::npc_creature::test_plugin::{rec, sub};

    #[test]
    fn writes_schema_order_with_template_rows_and_fixed_sizes() {
        let enc = NpcEncoder::for_game("fo4").unwrap();
        let mut npc = rec(
            b"NPC_",
            0x0100_0800,
            vec![
                sub(b"EDID", b"A\0".to_vec()),
                sub(b"FULL", 7u32.to_le_bytes().to_vec()),
                sub(b"OBTE", 9u32.to_le_bytes().to_vec()),
                sub(b"OBTF", vec![]),
                sub(b"OBTS", vec![0; 20]),
                sub(b"FULL", 8u32.to_le_bytes().to_vec()),
                sub(b"STOP", vec![]),
                sub(b"TETI", vec![1, 0, 2, 0]),
                sub(b"TEND", vec![5]),
                sub(b"INAM", vec![0; 4]),
                sub(b"ACBS", vec![0; 20]),
                sub(b"XXXX", vec![]),
            ],
        );
        enc.normalize(&mut npc);
        let sigs: Vec<&[u8]> = npc.subs.iter().map(|s| &s.sig[..]).collect();
        assert_eq!(sigs, [&b"EDID"[..], b"ACBS", b"OBTE", b"OBTF", b"OBTS", b"STOP", b"FULL", b"TETI", b"TEND"]);
        assert_eq!(npc.subs[2].data, 1u32.to_le_bytes());
        assert_eq!(npc.subs[6].data, 7u32.to_le_bytes());
        assert_eq!(npc.subs[8].data, [5, 0, 0, 0, 0, 0, 0]);
    }
}
