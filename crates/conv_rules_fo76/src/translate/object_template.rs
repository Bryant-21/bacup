//! An FO76 NPC's inherited object template, spliced into the record.
//!
//! FO76 `ACBS` template flag `0x2000` (with `TPTA` slot 13) means "take the object template from the template
//! chain"; FO4 has no slot for it and only inherits a template together with `Traits`. For a trait-less NPC
//! the donor's `OBTE`..`STOP` run is resolved through the `TPTA` slot / `TPLT` / `LVLN` chain and spliced in
//! before `CNAM` during `pre`, ahead of the global field drop. The catalog is built once per run from the
//! source plugin.

use rustc_hash::{FxHashMap, FxHashSet};

use conv_translate::driver::Cand;
use conv_translate::world::{Outcome, World};

use super::fields::{edit, Entry};

const FO76_TEMPLATE_USE_OBJECT_TEMPLATE: u16 = 0x2000;
const NPC_TEMPLATE_TRAITS: u16 = 0x0001;
const ACBS_TEMPLATE_FLAGS_OFFSET: usize = 14;
const FO76_TPTA_LEN: usize = 14 * 4;
const FO76_TPTA_OBJECT_TEMPLATE_SLOT_OFFSET: usize = 13 * 4;
const MAX_TEMPLATE_CHAIN_DEPTH: usize = 12;

type Block = Vec<([u8; 4], Vec<u8>)>;

struct SourceNpc {
    template_flags: u16,
    template_slot: u32,
    default_template: u32,
    block: Option<Block>,
}

#[derive(Default)]
pub struct Catalog {
    blocks: FxHashMap<u32, Block>,
}

impl Catalog {
    pub fn from_source(world: &World) -> Self {
        let source = &world.source;
        let own = u8::try_from(source.masters.len()).unwrap_or(0);
        let mut npcs = FxHashMap::default();
        for &id in source.form_ids(b"NPC_") {
            let Some(rec) = source.read(id) else { continue };
            let mut npc = SourceNpc { template_flags: 0, template_slot: 0, default_template: 0, block: None };
            let (mut block, mut in_block) = (Block::new(), false);
            for s in &rec.subs {
                let d = &s.data;
                match &s.sig {
                    b"ACBS" if d.len() >= ACBS_TEMPLATE_FLAGS_OFFSET + 2 => npc.template_flags = u16::from_le_bytes([d[14], d[15]]),
                    b"TPTA" if d.len() >= FO76_TPTA_LEN => npc.template_slot = u32::from_le_bytes(d[FO76_TPTA_OBJECT_TEMPLATE_SLOT_OFFSET..FO76_TPTA_OBJECT_TEMPLATE_SLOT_OFFSET + 4].try_into().unwrap()),
                    b"TPLT" if d.len() >= 4 => npc.default_template = u32::from_le_bytes(d[..4].try_into().unwrap()),
                    sig => {
                        in_block |= sig == b"OBTE";
                        if in_block {
                            block.push((*sig, d.clone()));
                            in_block = sig != b"STOP";
                        }
                    }
                }
            }
            if !block.is_empty() {
                npc.block = Some(block);
            }
            npcs.insert(id & 0x00FF_FFFF, npc);
        }
        let mut leveled: FxHashMap<u32, Vec<u32>> = FxHashMap::default();
        for &id in source.form_ids(b"LVLN") {
            let Some(rec) = source.read(id) else { continue };
            // FO76 LVLO is a bare FormID; the rest are the legacy 12-byte level/ref/count rows.
            let entries = rec
                .subs
                .iter()
                .filter(|s| s.sig == *b"LVLO")
                .filter_map(|s| match s.data.len() {
                    4 => Some(u32::from_le_bytes(s.data[..4].try_into().unwrap())),
                    n if n >= 8 => Some(u32::from_le_bytes(s.data[4..8].try_into().unwrap())),
                    _ => None,
                })
                .collect();
            leveled.insert(id & 0x00FF_FFFF, entries);
        }
        let mut blocks = FxHashMap::default();
        for (local, npc) in &npcs {
            // Keeping Traits: FO4 inherits the block itself, as every vanilla robot variant does.
            if npc.template_flags & FO76_TEMPLATE_USE_OBJECT_TEMPLATE == 0 || npc.block.is_some() || npc.template_flags & NPC_TEMPLATE_TRAITS != 0 {
                continue;
            }
            let start = if npc.template_slot != 0 { npc.template_slot } else { npc.default_template };
            if let Some(block) = resolve(start, own, &npcs, &leveled, 0, &mut FxHashSet::default()) {
                blocks.insert(*local, block.clone());
            }
        }
        Catalog { blocks }
    }

    pub fn len(&self) -> usize {
        self.blocks.len()
    }

    pub fn is_empty(&self) -> bool {
        self.blocks.is_empty()
    }
}

fn resolve<'a>(raw: u32, own: u8, npcs: &'a FxHashMap<u32, SourceNpc>, leveled: &FxHashMap<u32, Vec<u32>>, depth: usize, seen: &mut FxHashSet<u32>) -> Option<&'a Block> {
    if depth > MAX_TEMPLATE_CHAIN_DEPTH || raw == 0 || (raw >> 24) as u8 != own {
        return None;
    }
    let local = raw & 0x00FF_FFFF;
    if !seen.insert(local) {
        return None;
    }
    if let Some(npc) = npcs.get(&local) {
        if let Some(block) = &npc.block {
            return Some(block);
        }
        for next in [npc.template_slot, npc.default_template] {
            if let Some(found) = resolve(next, own, npcs, leveled, depth + 1, seen) {
                return Some(found);
            }
        }
    }
    leveled.get(&local).into_iter().flatten().find_map(|e| resolve(*e, own, npcs, leveled, depth + 1, seen))
}

/// The donor block goes right before `CNAM` (where all 1174 native blocks sit); no `CNAM`, no splice.
pub fn materialize_inherited_object_template(_: &World, catalog: &Catalog, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"NPC_" || c.rec.subs.iter().any(|s| s.sig == *b"OBTE") {
        return Outcome::KEEP;
    }
    let Some(block) = catalog.blocks.get(&(c.rec.key.local & 0x00FF_FFFF)) else { return Outcome::KEEP };
    edit(c, |f| {
        if let Some(at) = f.iter().position(|e| e.is(b"CNAM")) {
            let tail = f.split_off(at);
            f.extend(block.iter().map(|(sig, data)| Entry::bytes(sig, data)));
            f.extend(tail);
        }
    });
    Outcome::KEEP
}
