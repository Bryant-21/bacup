//! Reconciles AddonNode (ADDN) `DATA` node indices against the target masters. The index must be unique
//! across every loaded ESM: NIFs name an addon node by it, not by FormID. A node whose content equals a
//! master ADDN is dropped, its references are repointed to the master's, and a NIF remap `old -> master` is
//! emitted if the indices differ. A node with novel content is kept: its source index stays when FO4 can load
//! it and no other master node uses it, otherwise a fresh index from the conversion range is assigned, with a
//! NIF remap. Runs before the null/dangling passes, which would null references to dropped nodes.

use conv_core::error::ConversionError;
use std::fmt::Write as _;

use rustc_hash::{FxHashMap, FxHashSet};

use conv_core::plugin::{Plugin, Rec};
use conv_core::world::{FormKey, World};

use crate::decoded::Decoder;
use crate::family::{Ctx, Tally, target_sigs, u32_at, zstring};

/// CK indexes a dense addon-node table with `DATA`; values above 0xFFFF address past it.
const FO4_MAX_PRESERVED_INDEX: u32 = 0xFFFF;
/// The subrecords of a node's content identity: not `EDID` (name), `DATA` (the index) or `MODB`/`MODT`
/// (game-specific model hashes).
const CONTENT_SIGS: [&[u8; 4]; 8] = [b"OBND", b"MODL", b"MODC", b"MODF", b"MODS", b"SNAM", b"LNAM", b"DNAM"];

pub const REMAP_DIAGNOSTIC: &str = "addon_node_index_remap:";

/// Conversions load together without being each other's masters, so each source game numbers its nodes from its own
/// start: two nodes with one index make the models of both games play the same effect. FO76 leaves 31646 to 64129 free.
pub fn range_start(source_game: &str) -> u32 {
    match source_game {
        "fnv" => 40_000,
        "fo3" => 41_000,
        "skyrimse" => 42_000,
        "oblivion" => 43_000,
        "starfield" => 44_000,
        "folon" => 45_000,
        _ => 31_000,
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Plan {
    Drop { raw: u32, master: FormKey },
    Keep { raw: u32, index: u32 },
}

pub fn run(world: &mut World<'_>, ctx: &Ctx) -> Result<Tally, ConversionError> {
    let mut tally = Tally::default();
    let converted_ids = world.target_form_ids(b"ADDN");
    if converted_ids.is_empty() {
        return Ok(tally);
    }
    let decoder = Decoder::for_game(&ctx.target_game)?;

    let mut by_content: FxHashMap<String, (FormKey, u32)> = FxHashMap::default();
    let mut master_indices: FxHashSet<u32> = FxHashSet::default();
    for master in world.masters.clone() {
        for &raw in master.form_ids(b"ADDN") {
            let Some(rec) = master.read(raw) else { continue };
            let Some(index) = node_index(&rec) else { continue };
            master_indices.insert(index);
            let key = content_key(&decoder, &rec, &master);
            let (name, local) = owner(&master, raw);
            let fk = FormKey { plugin: world.intern(&name), local };
            by_content.entry(key).or_insert((fk, index));
        }
    }

    let mut converted = Vec::new();
    let mut records: FxHashMap<u32, Rec> = FxHashMap::default();
    for raw in converted_ids {
        let Some(rec) = world.target_record(raw) else { continue };
        let Some(index) = node_index(&rec) else { continue };
        converted.push((raw, content_key(&decoder, &rec, &world.target), index));
        records.insert(raw, rec);
    }
    if converted.is_empty() {
        return Ok(tally);
    }

    let (plans, remap) = plan(&converted, &by_content, &master_indices, range_start(&ctx.source_game));
    let mut drops: FxHashMap<u32, FormKey> = FxHashMap::default();
    for plan in plans {
        match plan {
            Plan::Keep { raw, index } => {
                let mut rec = records.remove(&raw).expect("converted node");
                if let Some(data) = rec.first_mut(b"DATA") {
                    data[..4].copy_from_slice(&index.to_le_bytes());
                }
                tally.upserts.push(world.encode_target_record(rec)?);
                tally.deletes.push(raw);
                tally.changed += 1;
            }
            Plan::Drop { raw, master } => {
                drops.insert(raw, master);
            }
        }
    }
    if !drops.is_empty() {
        tally.changed += repoint(world, &decoder, &drops)?;
        let mut dropped: Vec<u32> = drops.keys().copied().collect();
        dropped.sort_unstable();
        tally.dropped += dropped.len() as u32;
        tally.deletes.extend(dropped);
    }
    tally.diagnostics = remap.iter().map(|(old, new)| format!("{REMAP_DIAGNOSTIC}{old}->{new}")).collect();
    Ok(tally)
}

fn owner(plugin: &Plugin, raw: u32) -> (String, u32) {
    let name = plugin.masters.get((raw >> 24) as usize).unwrap_or(&plugin.name).clone();
    (name, raw & 0x00FF_FFFF)
}

fn node_index(rec: &Rec) -> Option<u32> {
    u32_at(rec.first(b"DATA")?, 0)
}

/// DROP/KEEP per converted node, in order, and the `(old, new)` NIF index remap.
fn plan(converted: &[(u32, String, u32)], by_content: &FxHashMap<String, (FormKey, u32)>, master_indices: &FxHashSet<u32>, start: u32) -> (Vec<Plan>, Vec<(u32, u32)>) {
    let mut plans = Vec::with_capacity(converted.len());
    let mut remap = Vec::new();
    let mut used = master_indices.clone();
    let mut next = start;
    for (raw, content, old) in converted {
        if let Some((master, master_index)) = by_content.get(content) {
            plans.push(Plan::Drop { raw: *raw, master: *master });
            if old != master_index {
                remap.push((*old, *master_index));
            }
        } else if used.contains(old) || *old > FO4_MAX_PRESERVED_INDEX {
            while next <= FO4_MAX_PRESERVED_INDEX && used.contains(&next) {
                next += 1;
            }
            assert!(next <= FO4_MAX_PRESERVED_INDEX, "exhausted FO4-safe AddonNode index range");
            used.insert(next);
            plans.push(Plan::Keep { raw: *raw, index: next });
            if *old != next {
                remap.push((*old, next));
            }
            next += 1;
        } else {
            used.insert(*old);
            plans.push(Plan::Keep { raw: *raw, index: *old });
        }
    }
    (plans, remap)
}

/// A content key that is equal for two nodes exactly when their decoded values are: FormIDs as `(lowercase
/// plugin, object id)`, `MODL` lowercased with forward slashes, scalars by their decoded width, structs by
/// their bytes.
fn content_key(decoder: &Decoder, rec: &Rec, plugin: &Plugin) -> String {
    let codecs = decoder.codecs(rec);
    let mut key = String::new();
    for sig in CONTENT_SIGS {
        let Some(at) = rec.subs.iter().position(|s| s.sig == *sig) else { continue };
        let data = &rec.subs[at].data;
        key.push_str(std::str::from_utf8(sig).unwrap_or_default());
        key.push(':');
        let width = |n: usize| data.get(..n);
        match codecs[at] {
            Some("zstring") | Some("lstring") => {
                key.push('s');
                key.extend(zstring(data).chars().map(|c| if c == '\\' { '/' } else { c.to_ascii_lowercase() }));
            }
            Some("formid") => match u32_at(data, 0) {
                None | Some(0) => key.push('N'),
                Some(raw) => {
                    let (name, local) = owner(plugin, raw);
                    let _ = write!(key, "k{}:{local:06x}", name.to_ascii_lowercase());
                }
            },
            Some(codec @ ("uint8" | "int8" | "uint16" | "int16" | "uint32" | "int32" | "float32" | "uint64" | "int64")) => {
                let n = conv_core::defs::fixed_size_for_codec(codec).unwrap_or(0);
                match width(n) {
                    Some(bytes) => {
                        let _ = write!(key, "v{codec}");
                        bytes.iter().for_each(|b| {
                            let _ = write!(key, "{b:02x}");
                        });
                    }
                    None => key.push('N'),
                }
            }
            _ => {
                key.push('x');
                data.iter().for_each(|b| {
                    let _ = write!(key, "{b:02x}");
                });
            }
        }
        key.push('|');
    }
    key
}

/// Repoints every FormKey site naming a dropped node at its master node; returns the records changed.
fn repoint(world: &mut World<'_>, decoder: &Decoder, drops: &FxHashMap<u32, FormKey>) -> Result<u32, ConversionError> {
    let own = world.target.own_index();
    let needles: FxHashSet<u32> = drops.keys().map(|raw| (own << 24) | (raw & 0x00FF_FFFF)).collect();
    let dropped: FxHashMap<FormKey, FormKey> = drops.iter().map(|(raw, master)| (world.target_key(*raw), *master)).collect();
    let mut changed = 0;
    for sig in target_sigs(&decoder.defs).iter().filter(|s| **s != *b"ADDN") {
        for raw in world.target_form_ids(sig) {
            let Some(mut rec) = world.target_record(raw) else { continue };
            let holds_needle = rec.subs.iter().any(|s| s.data.windows(4).any(|w| needles.contains(&u32::from_le_bytes(w.try_into().unwrap()))));
            if !holds_needle {
                continue;
            }
            let mut hit = false;
            for site in decoder.sites(&rec) {
                let data = &mut rec.subs[site.sub].data;
                let Some(value) = u32_at(data, site.offset).filter(|v| *v != 0) else { continue };
                if let Some(master) = dropped.get(&world.target_key(value)) {
                    let encoded = world.target_raw(*master).ok_or(ConversionError::InvalidData("dropped node's master is not a target master".into()))?;
                    data[site.offset..site.offset + 4].copy_from_slice(&encoded.to_le_bytes());
                    hit = true;
                }
            }
            if hit {
                let rec = world.encode_target_record(rec)?;
                world.commit(vec![rec]);
                changed += 1;
            }
        }
    }
    Ok(changed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fk(local: u32) -> FormKey {
        FormKey { plugin: 0, local }
    }

    #[test]
    fn drop_matches_master_keep_preserves_or_reassigns() {
        let converted = vec![
            (0x0100_0801, "same".to_string(), 7),
            (0x0100_0802, "novel".to_string(), 50),
            (0x0100_0803, "clash".to_string(), 7),
            (0x0100_0804, "huge".to_string(), 0x1_0000),
        ];
        let by_content = FxHashMap::from_iter([("same".to_string(), (fk(0x10), 9))]);
        let start = range_start("skyrimse");
        let masters = FxHashSet::from_iter([7, 9, start]);
        let (plans, remap) = plan(&converted, &by_content, &masters, start);
        assert_eq!(
            plans,
            [
                Plan::Drop { raw: 0x0100_0801, master: fk(0x10) },
                Plan::Keep { raw: 0x0100_0802, index: 50 },
                Plan::Keep { raw: 0x0100_0803, index: start + 1 },
                Plan::Keep { raw: 0x0100_0804, index: start + 2 },
            ]
        );
        assert_eq!(remap, [(7, 9), (7, start + 1), (0x1_0000, start + 2)]);
    }

    #[test]
    fn source_games_number_their_nodes_apart() {
        let mut starts = ["fo76", "fnv", "fo3", "skyrimse", "oblivion", "starfield", "folon"].map(range_start);
        starts.sort_unstable();
        assert!(starts.windows(2).all(|pair| pair[1] - pair[0] >= 1_000));
        assert!(starts[6] + 1_000 <= FO4_MAX_PRESERVED_INDEX);
    }
}
