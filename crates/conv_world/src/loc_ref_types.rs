//! "Repair Placed-Child Refs" sub-pass `backfill_placed_loc_ref_types` (FO76 → FO4). FO76 bakes each
//! location's special refs into `LCTN.LCSR` but ships no `XLRT` on the placed refs; FO4 registers a ref's
//! location ref types from its own `XLRT` (boss kills, quest-alias fills). Each own placed ref named by an
//! own LCTN's `LCSR` row gains that row's ref type in `XLRT`. Runs after workshop-boundary synthesis, which
//! strips Boss rows from workshop locations.

use conv_core::error::ConversionError;
use conv_core::engine::{Report, RuleFactory, RuleSet, RunContext};
use conv_core::plugin::{Rec, Sig, Sub};
use conv_core::schema::Schema;
use conv_core::world::{FormKey, World};
use rustc_hash::FxHashMap;

pub const FACTORY: RuleFactory = RuleFactory { name: "backfill_placed_loc_ref_types", build };

const LCTN: Sig = *b"LCTN";
const LCSR: Sig = *b"LCSR";
const XLRT: Sig = *b"XLRT";
/// `[LocRefType u32][Ref u32][WorldCell u32][GridY i16][GridX i16]`.
const LCSR_ROW: usize = 16;
const PLACED: &[Sig] = &[*b"ACHR", *b"REFR", *b"PGRE", *b"PHZD", *b"PMIS", *b"PARW", *b"PBAR", *b"PBEA", *b"PCON", *b"PFLA"];

fn build(run: &RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    if !crate::fo76_to_fo4(run) {
        return Ok(None);
    }
    Ok(Some(Box::new(Rules { schema: Schema::for_game(run.target_game)? })))
}

struct Rules {
    schema: Schema,
}

impl RuleSet for Rules {
    fn run(&self, world: &mut World<'_>) -> Report {
        let mut report = Report::default();
        let own = world.target.own_index();
        let mut wanted: FxHashMap<u32, Vec<FormKey>> = FxHashMap::default();
        for raw in world.target_form_ids(&LCTN) {
            if raw >> 24 != own {
                continue;
            }
            let Some(location) = world.target_record(raw) else { continue };
            for (ref_raw, ref_type) in special_ref_types(world, &location) {
                if ref_raw >> 24 != own {
                    continue;
                }
                let types = wanted.entry(ref_raw & 0x00FF_FFFF).or_default();
                if !types.contains(&ref_type) {
                    types.push(ref_type);
                }
            }
        }
        let mut targets: Vec<(u32, Vec<FormKey>)> = wanted.into_iter().collect();
        targets.sort_by_key(|(local, _)| *local);
        let mut changed = Vec::new();
        for (local, mut types) in targets {
            let Some(mut rec) = world.target_record((own << 24) | local) else { continue };
            if !PLACED.contains(&rec.sig) {
                continue;
            }
            types.sort_by(|a, b| (world.name(*a), a.local).cmp(&(world.name(*b), b.local)));
            if merge(world, &mut rec, &types) {
                crate::reintern_lstrings(&self.schema, world, &mut rec);
                changed.push(crate::reencoded(&self.schema, rec));
            }
        }
        report.changed(FACTORY.name, changed.len());
        world.commit(changed);
        report
    }
}

/// `(ref raw FormID in own numbering, ref type)` per `LCSR` row; a FormID whose index is neither a
/// master nor the target itself (or `0xFF`) is skipped, as is a blob that is not whole rows.
fn special_ref_types(world: &World<'_>, location: &Rec) -> Vec<(u32, FormKey)> {
    let masters = world.target.masters.len() as u32;
    let own = world.target.own_index();
    let key = |raw: u32| -> Option<(u32, FormKey)> {
        let index = raw >> 24;
        let raw = if index == 0xFF { (own << 24) | (raw & 0x00FF_FFFF) } else { raw };
        (index < masters || index == masters || index == 0xFF).then(|| (raw, world.target_key(raw)))
    };
    let mut out = Vec::new();
    for sub in location.subs.iter().filter(|s| s.sig == LCSR && s.data.len() % LCSR_ROW == 0) {
        for row in sub.data.chunks_exact(LCSR_ROW) {
            let word = |at: usize| u32::from_le_bytes(row[at..at + 4].try_into().unwrap());
            if let (Some((_, ref_type)), Some((ref_raw, _))) = (key(word(0)), key(word(4))) {
                out.push((ref_raw, ref_type));
            }
        }
    }
    out
}

/// Appends the missing `types` to the record's first `XLRT`, or adds one after the base block
/// (`EDID`/`VMAD`/`NAME`/`XLCM`). True when the record changed.
fn merge(world: &World<'_>, rec: &mut Rec, types: &[FormKey]) -> bool {
    if types.is_empty() {
        return false;
    }
    let encode = |fk: &FormKey| world.target_raw(*fk).map(u32::to_le_bytes);
    if let Some(xlrt) = rec.subs.iter_mut().find(|s| s.sig == XLRT) {
        let existing: Vec<FormKey> =
            xlrt.data.chunks_exact(4).map(|c| world.target_key(u32::from_le_bytes(c.try_into().unwrap()))).collect();
        let mut changed = false;
        for fk in types.iter().filter(|fk| !existing.contains(fk)) {
            if let Some(bytes) = encode(fk) {
                xlrt.data.extend_from_slice(&bytes);
                changed = true;
            }
        }
        return changed;
    }
    let at = rec
        .subs
        .iter()
        .rposition(|s| matches!(&s.sig, b"EDID" | b"VMAD" | b"NAME" | b"XLCM"))
        .map_or(0, |i| i + 1);
    let data: Vec<u8> = types.iter().filter_map(encode).flatten().collect();
    rec.subs.insert(at, Sub { sig: XLRT, data });
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_core::plugin::Plugin;

    fn rec(sig: Sig, form_id: u32, subs: Vec<Sub>) -> Rec {
        Rec { sig, form_id, flags: 0, version_control: 0, form_version: 131, version2: 0, subs }
    }

    #[test]
    fn lcsr_rows_add_or_extend_xlrt_once() {
        let boss = 0x0000_3956u32;
        let mut row = boss.to_le_bytes().to_vec();
        row.extend(0x0100_2000u32.to_le_bytes());
        row.extend([0; 8]);
        let mut second = 0x0100_0901u32.to_le_bytes().to_vec();
        second.extend(0x0100_2001u32.to_le_bytes());
        second.extend([0; 8]);
        row.extend(second);
        let location = rec(LCTN, 0x0100_0900, vec![Sub { sig: LCSR, data: row }]);
        let name = Sub { sig: *b"NAME", data: 0x0100_0A00u32.to_le_bytes().to_vec() };
        let data = Sub { sig: *b"DATA", data: vec![0; 24] };
        let bare = rec(*b"ACHR", 0x0100_2000, vec![name.clone(), data.clone()]);
        let typed = rec(*b"REFR", 0x0100_2001, vec![name, Sub { sig: XLRT, data: 0x0100_0901u32.to_le_bytes().to_vec() }, data]);
        let target = Plugin::from_records("Out.esm", &["Fallout4.esm"], &[location, bare, typed]).unwrap();
        let mut world = World::new(target, Vec::new(), None);
        let rules = Rules { schema: Schema::for_game("fo4").unwrap() };
        assert_eq!(rules.run(&mut world).rules[0].changed, 1);
        let output = world.into_output();
        let achr = &output.changed[0];
        assert_eq!(achr.form_id, 0x0100_2000);
        assert_eq!(achr.first(&XLRT), Some(&boss.to_le_bytes()[..]));
    }
}
