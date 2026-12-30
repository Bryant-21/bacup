//! Nulls or repairs reference slots whose target was never emitted into the output plugin: carried base
//! records still point at placed refs in the unconverted interiors or at bases with no FO4 equivalent.
//!
//! Every leaf in the allow-listed `(record, subrecord)` slots is checked by `(master index, object id)`
//! against the object ids of the handle it addresses (all records, any signature). It is kept when it
//! resolves there (PlayerRef counts for Fallout4.esm), repaired when a master-addressed leaf names an object
//! id the output has (a truncated master byte), and nulled otherwise. Drop-on-null slots lose the whole
//! subrecord instead; CNTO rows whose item resolves nowhere are dropped and COCT follows the CNTO count; an
//! LCUN row whose actor ref nulls goes.

use conv_core::error::ConversionError;
use rustc_hash::FxHashSet;

use conv_core::plugin::{Plugin, Rec, Sig};
use conv_core::world::World;

use crate::decoded::{Decoder, Null, Shape};
use crate::family::{Ctx, Tally, target_sigs, u32_at};

pub(crate) const PLAYER_REF_OBJECT_ID: u32 = 0x14;

const TOUCHED: &[(&[u8; 4], &[u8; 4])] = &[
    (b"LCTN", b"LCEP"),
    (b"LCTN", b"ACEP"),
    (b"LCTN", b"LCUN"),
    (b"LCTN", b"LCID"),
    (b"LCTN", b"ACID"),
    (b"LCTN", b"MNAM"),
    (b"CELL", b"XILW"),
    (b"CELL", b"XOWN"),
    (b"REFR", b"XCZR"),
    (b"REFR", b"XTNM"),
    (b"REFR", b"XRFG"),
    (b"REFR", b"XTEL"),
    (b"WRLD", b"WNAM"),
    (b"WRLD", b"NAM3"),
    (b"CONT", b"CNTO"),
    (b"CONT", b"COCT"),
    (b"NPC_", b"CNTO"),
    (b"NPC_", b"COCT"),
    (b"INFO", b"DNAM"),
    (b"SCEN", b"TNAM"),
    (b"SCEN", b"PTOP"),
    (b"SCEN", b"NTOP"),
    (b"SCEN", b"NETO"),
    (b"SCEN", b"QTOP"),
    (b"SCEN", b"NPOT"),
    (b"SCEN", b"NNGT"),
    (b"SCEN", b"NNUT"),
    (b"SCEN", b"NQUT"),
    (b"DIAL", b"BNAM"),
    (b"PACK", b"PTDA"),
    (b"PACK", b"PLDT"),
    (b"PACK", b"PDTO"),
    (b"FACT", b"PLVD"),
    (b"FACT", b"VENC"),
    (b"QUST", b"ALFR"),
    (b"RFGP", b"RNAM"),
];

pub(crate) const DEFERRED: &[(&[u8; 4], &[u8; 4])] = &[
    (b"LCTN", b"LCEP"),
    (b"LCTN", b"ACEP"),
    (b"LCTN", b"LCUN"),
    (b"LCTN", b"LCID"),
    (b"LCTN", b"ACID"),
    (b"LCTN", b"MNAM"),
    (b"QUST", b"ALFR"),
    (b"REFR", b"XTEL"),
    (b"CELL", b"XILW"),
    (b"CELL", b"XOWN"),
    (b"PACK", b"PTDA"),
    (b"PACK", b"PLDT"),
    (b"FACT", b"VENC"),
    (b"RFGP", b"RNAM"),
];

const DROP_ON_NULL: &[(&[u8; 4], &[u8; 4])] = &[
    // FO4 cannot fill a null forced reference, so a required alias with one keeps its quest from ever starting.
    (b"QUST", b"ALFR"),
    (b"LCTN", b"MNAM"),
    (b"CELL", b"XILW"),
    (b"CELL", b"XOWN"),
    (b"INFO", b"DNAM"),
    (b"WRLD", b"WNAM"),
    (b"WRLD", b"NAM3"),
    (b"SCEN", b"TNAM"),
    (b"SCEN", b"PTOP"),
    (b"SCEN", b"NTOP"),
    (b"SCEN", b"NETO"),
    (b"SCEN", b"QTOP"),
    (b"SCEN", b"NPOT"),
    (b"SCEN", b"NNGT"),
    (b"SCEN", b"NNUT"),
    (b"SCEN", b"NQUT"),
    (b"DIAL", b"BNAM"),
    (b"FACT", b"VENC"),
];

const PACK_UNION_REFERENCE_TYPE: i32 = 0;
const PACK_LOCATION_NEAR_PACKAGE_START_TYPE: i32 = 2;
const PACK_TARGET_SELF_TYPE: i32 = 6;
const LCUN_ROW: usize = 12;
const PLACED_REFS: &[Sig] = &[*b"REFR", *b"ACHR", *b"PGRE", *b"PHZD", *b"PMIS", *b"PARW", *b"PBAR", *b"PBEA", *b"PCON", *b"PFLA"];

pub(crate) fn listed(list: &[(&[u8; 4], &[u8; 4])], rec: &Sig, sub: &Sig) -> bool {
    list.iter().any(|(r, s)| *r == rec && *s == sub)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Resolution {
    Keep,
    RepairToOutput,
    Null,
}

struct Ids {
    output: FxHashSet<u32>,
    masters: Vec<FxHashSet<u32>>,
}

impl Ids {
    fn of(world: &World<'_>, sigs: &[Sig], deleted: &FxHashSet<u32>) -> Self {
        let output = sigs
            .iter()
            .flat_map(|sig| world.target_form_ids(sig))
            .filter(|raw| !deleted.contains(raw))
            .map(|raw| raw & 0x00FF_FFFF)
            .filter(|id| *id != 0)
            .collect();
        let masters = world.masters.iter().map(|m| master_ids(m, sigs)).collect();
        Self { output, masters }
    }
}

fn master_ids(plugin: &Plugin, sigs: &[Sig]) -> FxHashSet<u32> {
    sigs.iter().flat_map(|sig| plugin.form_ids(sig)).map(|raw| raw & 0x00FF_FFFF).filter(|id| *id != 0).collect()
}

struct Resolver {
    all: Ids,
    dial: Ids,
    wrld: Ids,
    owner: Ids,
    placed: Ids,
    output_index: u32,
    player_ref_master: Option<usize>,
    /// FNV/FO3/Starfield ids share nothing with FO4's, so a CNTO item resolving nowhere must not fall back to whichever
    /// FO4 record happens to hold its object id.
    drops_unresolved_items: bool,
}

impl Resolver {
    fn new(world: &World<'_>, sigs: &[Sig], deleted: &FxHashSet<u32>, target_game: &str, source_game: &str) -> Self {
        Self {
            drops_unresolved_items: matches!(source_game, "fnv" | "fo3" | "starfield"),
            all: Ids::of(world, sigs, deleted),
            dial: Ids::of(world, &[*b"DIAL"], deleted),
            wrld: Ids::of(world, &[*b"WRLD"], deleted),
            owner: Ids::of(world, &[*b"FACT", *b"NPC_"], deleted),
            placed: Ids::of(world, PLACED_REFS, deleted),
            output_index: world.target.own_index(),
            player_ref_master: crate::actor_values::base_master_index(world.masters.iter().map(|m| m.name.as_str()), target_game),
        }
    }

    fn output_raw(&self, raw: u32) -> u32 {
        (self.output_index << 24) | (raw & 0x00FF_FFFF)
    }

    fn leaf(&self, raw: u32) -> Resolution {
        let (index, object_id) = ((raw >> 24) as usize, raw & 0x00FF_FFFF);
        if object_id == 0 {
            return Resolution::Keep;
        }
        if index >= self.all.masters.len() {
            return if self.all.output.contains(&object_id) { Resolution::Keep } else { Resolution::Null };
        }
        if self.all.masters[index].contains(&object_id) || self.is_player_ref(index, object_id) {
            return Resolution::Keep;
        }
        if self.all.output.contains(&object_id) { Resolution::RepairToOutput } else { Resolution::Null }
    }

    fn is_player_ref(&self, index: usize, object_id: u32) -> bool {
        Some(index) == self.player_ref_master && object_id == PLAYER_REF_OBJECT_ID
    }

    fn bytes_slot(&self, raw: u32) -> Resolution {
        let (index, object_id) = (raw >> 24, raw & 0x00FF_FFFF);
        if raw == 0 {
            return Resolution::Keep;
        }
        if index == self.output_index {
            return if self.all.output.contains(&object_id) { Resolution::Keep } else { Resolution::Null };
        }
        match self.all.masters.get(index as usize) {
            None => Resolution::Keep,
            Some(ids) if ids.contains(&object_id) || self.is_player_ref(index as usize, object_id) => Resolution::Keep,
            _ if self.all.output.contains(&object_id) => Resolution::RepairToOutput,
            _ => Resolution::Null,
        }
    }

    fn exact(&self, raw: u32, ids: &Ids, leaf: bool) -> Resolution {
        let (index, object_id) = ((raw >> 24) as usize, raw & 0x00FF_FFFF);
        if raw == 0 || (leaf && object_id == 0) {
            return Resolution::Null;
        }
        let addresses_output = if leaf { index >= ids.masters.len() } else { index == self.output_index as usize };
        if addresses_output {
            return if ids.output.contains(&object_id) { Resolution::Keep } else { Resolution::Null };
        }
        if ids.masters.get(index).is_some_and(|set| set.contains(&object_id)) {
            return Resolution::Keep;
        }
        if ids.output.contains(&object_id) { Resolution::RepairToOutput } else { Resolution::Null }
    }

    fn first_master_with(&self, object_id: u32) -> Option<usize> {
        self.all.masters.iter().position(|set| set.contains(&object_id))
    }
}

fn write(data: &mut [u8], at: usize, raw: u32) {
    data[at..at + 4].copy_from_slice(&raw.to_le_bytes());
}

#[derive(Clone, Copy)]
enum Mode {
    PreCopy { defer: bool },
    PostCopy,
}

pub fn run(world: &mut World<'_>, ctx: &Ctx) -> Result<Tally, ConversionError> {
    run_mode(world, ctx, Mode::PreCopy { defer: ctx.defer_placed_child_ref_class })
}

pub fn run_post_copy(world: &mut World<'_>, ctx: &Ctx) -> Result<Tally, ConversionError> {
    let mut tally = run_mode(world, ctx, Mode::PostCopy)?;
    if ctx.defer_placed_child_ref_class {
        crate::placed_world::ownership::normalize_all(world, &mut tally);
    }
    Ok(tally)
}

fn run_mode(world: &mut World<'_>, ctx: &Ctx, mode: Mode) -> Result<Tally, ConversionError> {
    let mut tally = Tally::default();
    let decoder = Decoder::for_game(&ctx.target_game)?;
    let sigs = target_sigs(&decoder.defs);
    let mut deleted = FxHashSet::default();
    let resolver = Resolver::new(world, &sigs, &deleted, &ctx.target_game, &ctx.source_game);

    for raw in world.target_form_ids(b"DLBR") {
        let Some(mut rec) = world.target_record(raw) else { continue };
        match starting_topic(&decoder, &mut rec, &resolver) {
            Resolution::Keep => {}
            Resolution::RepairToOutput => {
                tally.upserts.push(world.encode_target_record(rec)?);
                tally.changed += 1;
            }
            Resolution::Null => {
                deleted.insert(raw);
                tally.deletes.push(raw);
                tally.dropped += 1;
            }
        }
    }
    let resolver = if deleted.is_empty() { resolver } else { Resolver::new(world, &sigs, &deleted, &ctx.target_game, &ctx.source_game) };
    if resolver.all.output.is_empty() {
        return Ok(tally);
    }

    let mut record_sigs: Vec<&[u8; 4]> = TOUCHED.iter().map(|(r, _)| *r).collect();
    record_sigs.sort_unstable();
    record_sigs.dedup();
    for sig in record_sigs {
        for raw in world.target_form_ids(sig) {
            let Some(mut rec) = world.target_record(raw) else { continue };
            if !rec.subs.iter().any(|sub| processes(mode, &rec.sig, &sub.sig)) {
                continue;
            }
            let items = inventory_rows(&rec);
            if apply(&decoder, &mut rec, &resolver, mode) {
                let dropped = items - inventory_rows(&rec);
                if dropped > 0 {
                    tally.warnings.push(format!("inventory_items_dropped:{} {raw:08X}: {dropped} row(s) whose item is not in the output", String::from_utf8_lossy(sig)));
                }
                tally.upserts.push(world.encode_target_record(rec)?);
                tally.changed += 1;
            }
        }
    }
    Ok(tally)
}

fn processes(mode: Mode, rec: &Sig, sub: &Sig) -> bool {
    listed(TOUCHED, rec, sub)
        && match mode {
            Mode::PreCopy { defer } => !(defer && listed(DEFERRED, rec, sub)),
            Mode::PostCopy => listed(DEFERRED, rec, sub),
        }
}

fn starting_topic(decoder: &Decoder, rec: &mut Rec, resolver: &Resolver) -> Resolution {
    let shapes = decoder.shapes(rec);
    let sites = decoder.sites(rec);
    let Some(index) = rec.subs.iter().position(|sub| &sub.sig == b"SNAM") else { return Resolution::Null };
    let Some(at) = first_leaf(&sites, &rec.subs[index].data, index).filter(|_| shapes[index] != Shape::Bytes) else {
        return Resolution::Null;
    };
    let raw = u32_at(&rec.subs[index].data, at).unwrap_or(0);
    let resolution = resolver.exact(raw, &resolver.dial, true);
    if resolution == Resolution::RepairToOutput {
        write(&mut rec.subs[index].data, at, resolver.output_raw(raw));
    }
    resolution
}

fn leaves<'a>(sites: &'a [crate::decoded::Site], data: &'a [u8], sub: usize) -> impl Iterator<Item = (usize, Null)> + 'a {
    sites.iter().filter(move |s| s.sub == sub && u32_at(data, s.offset).is_some_and(|raw| raw != 0)).map(|s| (s.offset, s.null))
}

fn first_leaf(sites: &[crate::decoded::Site], data: &[u8], sub: usize) -> Option<usize> {
    leaves(sites, data, sub).next().map(|(at, _)| at)
}

fn apply(decoder: &Decoder, rec: &mut Rec, resolver: &Resolver, mode: Mode) -> bool {
    let record_sig = rec.sig;
    let shapes = decoder.shapes(rec);
    let codecs: Vec<Option<String>> = decoder.codecs(rec).into_iter().map(|c| c.map(str::to_string)).collect();
    let sites = decoder.sites(rec);
    let mut changed = false;
    let mut keep = vec![true; rec.subs.len()];
    for (index, sub) in rec.subs.iter_mut().enumerate() {
        if !processes(mode, &record_sig, &sub.sig) {
            continue;
        }
        let shape = shapes[index];
        let leaf_offsets: Vec<(usize, Null)> = if shape == Shape::Bytes { Vec::new() } else { leaves(&sites, &sub.data, index).collect() };
        let no_value = shape == Shape::Scalar && codecs[index].as_deref() == Some("formid") && u32_at(&sub.data, 0).is_none_or(|raw| raw == 0);

        if &record_sig == b"CELL" && matches!(&sub.sig, b"XILW" | b"XOWN") {
            let ids = if &sub.sig == b"XILW" { &resolver.wrld } else { &resolver.owner };
            let (at, leaf) = match leaf_offsets.first() {
                Some((at, _)) => (Some(*at), true),
                None if shape == Shape::Bytes => (Some(0), false),
                None => (None, false),
            };
            let resolution = at.and_then(|at| u32_at(&sub.data, at).map(|raw| (at, raw))).map(|(at, raw)| (at, raw, resolver.exact(raw, ids, leaf)));
            match resolution {
                Some((_, _, Resolution::Keep)) => {}
                Some((at, raw, Resolution::RepairToOutput)) => {
                    write(&mut sub.data, at, resolver.output_raw(raw));
                    changed = true;
                }
                _ => {
                    keep[index] = false;
                    changed = true;
                }
            }
            continue;
        }
        if matches!(&sub.sig, b"PTDA" | b"PLDT" | b"PDTO" | b"PLVD") {
            if shape == Shape::Bytes {
                changed |= null_union_slot(&mut sub.data, &sub.sig, resolver);
                changed |= benignify_null_reference_union(&mut sub.data, &sub.sig);
            }
            continue;
        }
        if &sub.sig == b"CNTO" && matches!(&record_sig, b"NPC_" | b"CONT") {
            if shape == Shape::Bytes {
                if &record_sig == b"CONT" && u32_at(&sub.data, 0).is_none_or(|raw| raw & 0x00FF_FFFF == 0) {
                    keep[index] = false;
                    changed = true;
                    continue;
                }
                match repair_or_drop_item(&mut sub.data, resolver) {
                    Some(item_changed) => changed |= item_changed,
                    None => {
                        keep[index] = false;
                        changed = true;
                    }
                }
                continue;
            }
            if &record_sig == b"NPC_" {
                continue;
            }
            let item = leaf_offsets.first().and_then(|(at, _)| u32_at(&sub.data, *at));
            if item.is_none_or(|raw| raw & 0x00FF_FFFF == 0 || resolver.leaf(raw) == Resolution::Null) {
                keep[index] = false;
                changed = true;
                continue;
            }
            changed |= resolve_leaves(&mut sub.data, &leaf_offsets, resolver);
            continue;
        }
        if &record_sig == b"LCTN" && &sub.sig == b"LCUN" && shape == Shape::Leaves {
            changed |= drop_null_lcun_rows(&mut sub.data, resolver);
            let leaf_offsets: Vec<(usize, Null)> = (0..sub.data.len()).step_by(4).filter(|at| u32_at(&sub.data, *at).is_some_and(|raw| raw != 0)).map(|at| (at, Null::Zero)).collect();
            changed |= resolve_leaves(&mut sub.data, &leaf_offsets, resolver);
            continue;
        }
        // The output can reuse a dropped ref's object id for another record type.
        if (&record_sig, &sub.sig) == (b"RFGP", b"RNAM") {
            changed |= resolve_exact_leaves(&mut sub.data, &leaf_offsets, &resolver.placed, resolver);
            continue;
        }
        if listed(DROP_ON_NULL, &record_sig, &sub.sig) {
            let first_nulls = leaf_offsets.first().is_some_and(|(at, _)| u32_at(&sub.data, *at).is_some_and(|raw| resolver.leaf(raw) == Resolution::Null));
            if no_value || first_nulls {
                keep[index] = false;
                changed = true;
                continue;
            }
        }
        changed |= resolve_leaves(&mut sub.data, &leaf_offsets, resolver);
    }
    let mut keep = keep.into_iter();
    rec.subs.retain(|_| keep.next().unwrap_or(true));
    if matches!(&record_sig, b"CONT" | b"NPC_") {
        changed |= sync_inventory_count(rec);
    }
    changed
}

fn resolve_leaves(data: &mut [u8], offsets: &[(usize, Null)], resolver: &Resolver) -> bool {
    let mut changed = false;
    for &(at, null) in offsets {
        let Some(raw) = u32_at(data, at) else { continue };
        match resolver.leaf(raw) {
            Resolution::Keep => {}
            Resolution::Null => {
                write(data, at, null.nulled());
                changed = true;
            }
            Resolution::RepairToOutput => {
                write(data, at, resolver.output_raw(raw));
                changed = true;
            }
        }
    }
    changed
}

fn resolve_exact_leaves(data: &mut [u8], offsets: &[(usize, Null)], ids: &Ids, resolver: &Resolver) -> bool {
    let mut changed = false;
    for &(at, null) in offsets {
        let Some(raw) = u32_at(data, at) else { continue };
        let repaired = match resolver.exact(raw, ids, true) {
            Resolution::Keep => continue,
            Resolution::Null => null.nulled(),
            Resolution::RepairToOutput => resolver.output_raw(raw),
        };
        write(data, at, repaired);
        changed = true;
    }
    changed
}

fn repair_or_drop_item(data: &mut [u8], resolver: &Resolver) -> Option<bool> {
    let Some(raw) = u32_at(data, 0) else { return Some(false) };
    let object_id = raw & 0x00FF_FFFF;
    let repaired = match resolver.bytes_slot(raw) {
        Resolution::Keep => raw,
        Resolution::RepairToOutput => resolver.output_raw(raw),
        Resolution::Null if resolver.drops_unresolved_items => return None,
        Resolution::Null => ((resolver.first_master_with(object_id)? as u32) << 24) | object_id,
    };
    if repaired == raw {
        return Some(false);
    }
    write(data, 0, repaired);
    Some(true)
}

fn drop_null_lcun_rows(data: &mut Vec<u8>, resolver: &Resolver) -> bool {
    let before = data.len();
    let rows: Vec<u8> = data
        .chunks_exact(LCUN_ROW)
        .filter(|row| u32_at(row, 4).is_none_or(|raw| raw == 0 || resolver.leaf(raw) != Resolution::Null))
        .flatten()
        .copied()
        .collect();
    *data = rows;
    data.len() != before
}

fn union_type_holds_formid(sub: &Sig, kind: i32) -> bool {
    match sub {
        b"PTDA" => matches!(kind, 0 | 1 | 3 | 7),
        b"PLDT" | b"PLVD" => matches!(kind, 0 | 1 | 4 | 6),
        b"PDTO" => kind == 0,
        _ => false,
    }
}

fn null_union_slot(data: &mut [u8], sub: &Sig, resolver: &Resolver) -> bool {
    if data.len() < 8 || !union_type_holds_formid(sub, i32::from_le_bytes(data[..4].try_into().unwrap())) {
        return false;
    }
    let raw = u32_at(data, 4).unwrap_or(0);
    match resolver.bytes_slot(raw) {
        Resolution::Keep => false,
        Resolution::Null => {
            write(data, 4, 0);
            true
        }
        Resolution::RepairToOutput => {
            write(data, 4, resolver.output_raw(raw));
            true
        }
    }
}

/// A null Reference-variant location/target becomes the self-relative "Near Package Start" / "Self", so the
/// CK stops warning about `Reference (00000000)`.
fn benignify_null_reference_union(data: &mut [u8], sub: &Sig) -> bool {
    let replacement = match sub {
        b"PLDT" | b"PLVD" => PACK_LOCATION_NEAR_PACKAGE_START_TYPE,
        b"PTDA" => PACK_TARGET_SELF_TYPE,
        _ => return false,
    };
    if data.len() < 8 || i32::from_le_bytes(data[..4].try_into().unwrap()) != PACK_UNION_REFERENCE_TYPE || u32_at(data, 4) != Some(0) {
        return false;
    }
    data[..4].copy_from_slice(&replacement.to_le_bytes());
    true
}

fn inventory_rows(rec: &Rec) -> usize {
    rec.subs.iter().filter(|sub| &sub.sig == b"CNTO").count()
}

fn sync_inventory_count(rec: &mut Rec) -> bool {
    let count = inventory_rows(rec) as u32;
    let before = rec.subs.len();
    if count == 0 {
        rec.subs.retain(|sub| &sub.sig != b"COCT");
        return rec.subs.len() != before;
    }
    let mut changed = false;
    for sub in rec.subs.iter_mut().filter(|sub| &sub.sig == b"COCT") {
        if u32_at(&sub.data, 0) == Some(count) && sub.data.len() == 4 {
            continue;
        }
        sub.data = count.to_le_bytes().to_vec();
        changed = true;
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lcun_rows_with_dangling_actor_are_dropped() {
        let resolver = Resolver {
            all: Ids { output: FxHashSet::from_iter([0x10]), masters: vec![FxHashSet::from_iter([0x20])] },
            dial: Ids { output: FxHashSet::default(), masters: vec![FxHashSet::default()] },
            wrld: Ids { output: FxHashSet::default(), masters: vec![FxHashSet::default()] },
            owner: Ids { output: FxHashSet::default(), masters: vec![FxHashSet::default()] },
            placed: Ids { output: FxHashSet::from_iter([0x30]), masters: vec![FxHashSet::default()] },
            output_index: 1,
            player_ref_master: Some(0),
            drops_unresolved_items: false,
        };
        let row = |actor: u32| [0x0100_0010u32, actor, 0].iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>();
        let mut data = [row(0x0100_0010), row(0x0100_0099), row(0)].concat();
        assert!(drop_null_lcun_rows(&mut data, &resolver));
        assert_eq!(data, [row(0x0100_0010), row(0)].concat());
        assert_eq!(resolver.leaf(0x0000_0014), Resolution::Keep);
        assert_eq!(resolver.leaf(0x0000_0010), Resolution::RepairToOutput);
        assert_eq!(resolver.bytes_slot(0x0500_0099), Resolution::Keep);
        assert_eq!(resolver.bytes_slot(0x0000_0014), Resolution::Keep);
        let mut ptda = [0u32, 0x14, 0].iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>();
        assert!(!null_union_slot(&mut ptda, b"PTDA", &resolver) && !benignify_null_reference_union(&mut ptda, b"PTDA"), "the player target stays a specific reference");
        let mut rnam = [0x0100_0010u32, 0x0100_0030].iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>();
        assert!(resolve_exact_leaves(&mut rnam, &[(0, Null::Zero), (4, Null::Zero)], &resolver.placed, &resolver));
        assert_eq!(rnam, [0u32, 0x0100_0030].iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>());
    }

    #[test]
    fn unresolved_cnto_item_repoints_by_id_only_for_fo76() {
        let resolver = |drops_unresolved_items| Resolver {
            all: Ids { output: FxHashSet::default(), masters: vec![FxHashSet::from_iter([0x99])] },
            dial: Ids { output: FxHashSet::default(), masters: vec![FxHashSet::default()] },
            wrld: Ids { output: FxHashSet::default(), masters: vec![FxHashSet::default()] },
            owner: Ids { output: FxHashSet::default(), masters: vec![FxHashSet::default()] },
            placed: Ids { output: FxHashSet::default(), masters: vec![FxHashSet::default()] },
            output_index: 1,
            player_ref_master: Some(0),
            drops_unresolved_items,
        };
        let row = || [0x0100_0099u32, 1].iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>();
        assert_eq!(repair_or_drop_item(&mut row(), &resolver(true)), None, "FNV/FO3: an item the output lacks is dropped");
        let mut fo76 = row();
        assert_eq!(repair_or_drop_item(&mut fo76, &resolver(false)), Some(true));
        assert_eq!(u32_at(&fo76, 0), Some(0x99), "FO76 keeps the first-master repoint");
    }
}
