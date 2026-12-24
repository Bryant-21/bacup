//! fo4:starfield placed-ref identities and the LCTN placed-ref arrays.
//!
//! Placed refs and interior cells are skip-listed in the translate stage: they reach the target only in
//! `starfield_cells`, after the fixups. [`register_placed_identities`] maps them at the end of the
//! translate stage, behind the same base fence `starfield_cells` applies, so the fixup sweeps resolve
//! references to them instead of nulling them; `starfield_cells` unmaps whatever it then drops.
//!
//! [`relayout_location_refs`] rebuilds an LCTN's placed-ref arrays from its FO4 source record in
//! Starfield's row layouts once the placed refs are written.

use conv_core::plugin::{Rec, Sig, Sub};
use conv_rules_fo76::translate::fields::{edit, Entry};
use conv_translate::default::Kind;
use conv_translate::driver::mapper::{Mapper, MapperState};
use conv_translate::driver::Cand;
use conv_translate::site::{FormKey, SiteKind};
use conv_translate::world::{Outcome, World};

pub const CARRIED_PLACED: [Sig; 4] = [*b"REFR", *b"ACHR", *b"PHZD", *b"PGRE"];

/// Whether the placed ref `raw`'s base (`NAME`) reached the target: the `starfield_cells` fence.
pub fn placed_base_in_scope(world: &World, raw: u32) -> bool {
    let base = world.source.read(raw).and_then(|rec| rec.first(b"NAME").and_then(|d| d.get(..4)).map(|d| u32::from_le_bytes(d.try_into().unwrap())));
    if base.filter(|b| world.source.sig(*b) == Some(*b"TXST")).and_then(|b| world.source.read(b)).is_some_and(|set| !super::decals::placeable(&set)) {
        return false;
    }
    base.and_then(|b| world.source_key(b)).is_some_and(|key| world.mapper.contains_key(&key))
}

/// A CELL under the source's top `CELL` group (the interiors `starfield_cells` emits 1:1).
fn interior_cell(world: &World, raw: u32) -> bool {
    world.source.group_path(raw).first().is_some_and(|g| g.kind == 0 && g.label == *b"CELL")
}

/// Whether `starfield_cells` writes the source record `raw` under its own id.
pub fn keeps_identity(world: &World, raw: u32) -> bool {
    match world.source.sig(raw) {
        Some(sig) if sig == *b"CELL" => interior_cell(world, raw),
        Some(sig) => CARRIED_PLACED.contains(&sig) && placed_base_in_scope(world, raw),
        None => false,
    }
}

/// The source records `starfield_cells` writes under their own identity: every carried placed ref and
/// interior CELL, unfenced.
pub fn identity_candidates(world: &World) -> Vec<(Sig, u32)> {
    let cells = world.source.form_ids(b"CELL").iter().filter(|raw| interior_cell(world, **raw)).map(|raw| (*b"CELL", *raw));
    let placed = CARRIED_PLACED.iter().flat_map(|sig| world.source.form_ids(sig).iter().map(move |raw| (*sig, *raw)));
    cells.chain(placed).collect()
}

/// Maps every interior CELL and every carried placed ref whose base converted, the way the
/// `starfield_cells` session allocates them. Returns the count mapped.
pub fn register_placed_identities(world: &mut World, state: &mut MapperState) -> usize {
    let wanted: Vec<(Sig, FormKey, Option<String>)> = identity_candidates(world)
        .into_iter()
        .filter(|(sig, raw)| *sig == *b"CELL" || placed_base_in_scope(world, *raw))
        .filter_map(|(sig, raw)| {
            let editor_id = world.source.read(raw)?.first(b"EDID").map(conv_translate::default::zstring);
            Some((sig, world.source_key(raw)?, editor_id))
        })
        .collect();
    let mut map = std::mem::take(&mut world.mapper);
    let mut mapper = Mapper { state, map: &mut map };
    for (sig, key, editor_id) in &wanted {
        mapper.allocate_or_resolve(*key, editor_id.as_deref(), *sig);
    }
    world.mapper = map;
    wanted.len()
}

/// Where a written placed ref sits: the target CELL (interior) or WRLD (exterior) its LCTN rows name,
/// and its Starfield exterior grid square.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Placement {
    pub world_cell: u32,
    pub grid: Option<(i32, i32)>,
}

/// Measured on `Starfield.esm`: every interior LCPR/LCSR row carries grid `(0x7FFF, 0x7FFF)`.
const SF_NO_GRID: i16 = 0x7FFF;
/// Measured on `Starfield.esm`: the trailing word of all 7338 LCPR rows, and of 29651/29675 exterior
/// LCSR rows (an index FO4 has no counterpart for).
const SF_ROW_TAIL: [u8; 4] = [0xFF; 4];

#[derive(Clone, Copy)]
enum Layout {
    /// FO4 `I,I,h,h` (ref, world/cell, grid y, grid x) → Starfield `I,I,h,h,B,B,B,B`.
    Persist,
    /// FO4 `I,I,I,h,h` (ref type, ref, world/cell, grid y, grid x) → Starfield `I,I,I,h,h,B,B,B,B`.
    Special,
    /// `I,I,B,B,B,B` (ref, enable parent, flags) in both.
    EnableParent,
    /// `I,I,I` (NPC_, actor ref, location) in both.
    UniqueNpc,
    /// `formid_array` of refs in both.
    Disabled,
}

fn layout(sig: &Sig) -> Option<(Layout, usize)> {
    Some(match sig {
        b"LCPR" | b"ACPR" => (Layout::Persist, 12),
        b"LCSR" | b"ACSR" => (Layout::Special, 16),
        b"LCEP" | b"ACEP" => (Layout::EnableParent, 12),
        b"LCUN" | b"ACUN" => (Layout::UniqueNpc, 12),
        b"LCID" | b"ACID" => (Layout::Disabled, 4),
        _ => return None,
    })
}

fn u32_at(row: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(row[at..at + 4].try_into().unwrap())
}

/// What a relayout needs from the run: a source FormID's target FormID, and a written ref's placement.
pub struct LocationRefs<'a> {
    pub remap: &'a dyn Fn(u32) -> Option<u32>,
    pub placed: &'a dyn Fn(u32) -> Option<Placement>,
}

impl LocationRefs<'_> {
    fn written(&self, source_ref: u32) -> Option<(u32, Placement)> {
        let target = (self.remap)(source_ref)?;
        Some((target, (self.placed)(target)?))
    }

    fn placement_bytes(&self, placement: Placement, out: &mut Vec<u8>) {
        out.extend_from_slice(&placement.world_cell.to_le_bytes());
        let clamp = |v: i32| v.clamp(i16::MIN as i32, i16::MAX as i32) as i16;
        let (y, x) = placement.grid.map_or((SF_NO_GRID, SF_NO_GRID), |(x, y)| (clamp(y), clamp(x)));
        out.extend_from_slice(&y.to_le_bytes());
        out.extend_from_slice(&x.to_le_bytes());
    }

    /// One FO4 row in the Starfield layout, `None` when a FormID in it did not survive.
    fn row(&self, layout: Layout, row: &[u8]) -> Option<Vec<u8>> {
        let mut out = Vec::with_capacity(20);
        match layout {
            Layout::Persist => {
                let (target, placement) = self.written(u32_at(row, 0))?;
                out.extend_from_slice(&target.to_le_bytes());
                self.placement_bytes(placement, &mut out);
                out.extend_from_slice(&SF_ROW_TAIL);
            }
            Layout::Special => {
                let ref_type = (self.remap)(u32_at(row, 0))?;
                let (target, placement) = self.written(u32_at(row, 4))?;
                out.extend_from_slice(&ref_type.to_le_bytes());
                out.extend_from_slice(&target.to_le_bytes());
                self.placement_bytes(placement, &mut out);
                out.extend_from_slice(&SF_ROW_TAIL);
            }
            Layout::EnableParent => {
                let (target, _) = self.written(u32_at(row, 0))?;
                let (parent, _) = self.written(u32_at(row, 4))?;
                out.extend_from_slice(&target.to_le_bytes());
                out.extend_from_slice(&parent.to_le_bytes());
                out.extend_from_slice(&row[8..12]);
            }
            Layout::UniqueNpc => {
                let npc = (self.remap)(u32_at(row, 0))?;
                let (target, _) = self.written(u32_at(row, 4))?;
                let location = match u32_at(row, 8) {
                    0 => 0,
                    raw => (self.remap)(raw)?,
                };
                for v in [npc, target, location] {
                    out.extend_from_slice(&v.to_le_bytes());
                }
            }
            Layout::Disabled => out.extend_from_slice(&self.written(u32_at(row, 0))?.0.to_le_bytes()),
        }
        Some(out)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RelayoutTally {
    pub kept: u32,
    pub dropped: u32,
}

/// `LCEC`/`ACEC`: a world, then the location's exterior cells as `y,x` i16 pairs (the same in both games).
fn is_world_cell_list(sig: &Sig) -> bool {
    matches!(sig, b"LCEC" | b"ACEC")
}

const FO4_CELL_UNITS: f64 = 4096.0;
const FO4_UNITS_PER_METER: f64 = 69.99125;
const SF_CELL_METERS: f64 = 100.0;

/// The Starfield 100 m squares an FO4 cell index overlaps on one axis (the `starfield_cells` frame:
/// unshifted, origin shared).
fn sf_cells_of_fo4_cell(cell: i32) -> std::ops::RangeInclusive<i32> {
    let sf = |units: f64| units / FO4_UNITS_PER_METER / SF_CELL_METERS;
    let lo = sf(f64::from(cell) * FO4_CELL_UNITS).floor() as i32;
    // Half-open upper edge: a square starting exactly at the next FO4 cell is not overlapped.
    let hi = sf(f64::from(cell + 1) * FO4_CELL_UNITS).ceil() as i32 - 1;
    lo..=hi
}

/// An FO4 world-cell list with its world remapped and its cells replaced by the Starfield squares they
/// overlap (first-seen order, no repeats); empty when the world did not convert.
fn world_cells(data: &[u8], refs: &LocationRefs<'_>) -> Vec<u8> {
    if data.len() < 4 {
        return Vec::new();
    }
    let Some(world) = (refs.remap)(u32_at(data, 0)) else { return Vec::new() };
    let mut seen = rustc_hash::FxHashSet::default();
    let mut out = world.to_le_bytes().to_vec();
    for cell in data[4..].chunks_exact(4) {
        let y = i16::from_le_bytes([cell[0], cell[1]]);
        let x = i16::from_le_bytes([cell[2], cell[3]]);
        for sy in sf_cells_of_fo4_cell(y.into()) {
            for sx in sf_cells_of_fo4_cell(x.into()) {
                let (sx, sy) = (sx.clamp(i16::MIN.into(), i16::MAX.into()) as i16, sy.clamp(i16::MIN.into(), i16::MAX.into()) as i16);
                if seen.insert((sx, sy)) {
                    out.extend_from_slice(&sy.to_le_bytes());
                    out.extend_from_slice(&sx.to_le_bytes());
                }
            }
        }
    }
    out
}

/// Replaces `target`'s placed-ref arrays (LCPR/LCSR/LCEP/LCUN/LCID and their `AC*` twins) with `source`'s FO4 rows re-laid
/// for Starfield: FormIDs through `refs.remap`, a ref's world/cell and grid from where it was written; a row whose ref
/// was not written, and an emptied array, go. The fixups may have nulled or truncated the target copies, so the source is
/// the only trusted input. `LCEC`/`ACEC` lists move onto the Starfield grid ([`world_cells`]).
pub fn relayout_location_refs(source: &Rec, target: &mut Rec, refs: &LocationRefs<'_>) -> RelayoutTally {
    let mut tally = RelayoutTally::default();
    let rank = |sig: &Sig| source.subs.iter().position(|s| s.sig == *sig);
    target.subs.retain(|s| layout(&s.sig).is_none() && !is_world_cell_list(&s.sig));
    for sub in source.subs.iter() {
        let data = if is_world_cell_list(&sub.sig) {
            world_cells(&sub.data, refs)
        } else {
            let Some((layout, fo4_row)) = layout(&sub.sig) else { continue };
            let mut data = Vec::new();
            for row in sub.data.chunks_exact(fo4_row) {
                match refs.row(layout, row) {
                    Some(bytes) => {
                        data.extend(bytes);
                        tally.kept += 1;
                    }
                    None => tally.dropped += 1,
                }
            }
            data
        };
        if data.is_empty() {
            continue;
        }
        // After the last target subrecord that precedes this one in the source (or repeats its signature).
        let at = rank(&sub.sig).unwrap_or(usize::MAX);
        let insert = target.subs.iter().rposition(|s| rank(&s.sig).is_some_and(|r| r <= at)).map_or(0, |i| i + 1);
        target.subs.insert(insert, Sub { sig: sub.sig, data });
    }
    tally
}

/// FO4 `ECZN.DATA`: owner u32, location u32, rank i8, min level i8, flags u8, max level i8.
const ECZN_LOCATION: usize = 4;
const ECZN_LEVELS: std::ops::Range<usize> = 8..12;
/// FO4 ECZN flags Starfield's location row keeps: never resets, match PC below minimum level, disable
/// combat boundary. `0x08` (workshop) has no Starfield meaning.
const ECZN_SHARED_FLAGS: u8 = 0x07;

/// The raw source FormID of `key` (the inverse of `World::source_key`).
pub(super) fn source_raw(world: &World, key: FormKey) -> Option<u32> {
    let name = world.names.name(key.plugin);
    let masters = &world.source.masters;
    let index = masters.iter().position(|m| m.eq_ignore_ascii_case(name)).or((world.source.name.eq_ignore_ascii_case(name)).then_some(masters.len()))?;
    Some((index as u32) << 24 | key.local)
}

fn u32_get(data: &[u8], at: usize) -> Option<u32> {
    data.get(at..at + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()))
}

/// `pre` for encounter zones, which Starfield folded into the location: `LCTN.DATA` is FO4's
/// `ECZN.DATA` row without its location (vanilla `LC127CrimsonFleetOutpostLocation`: owner 0, rank 0,
/// min level 10, flags 0, max -1), and a placed ref's `XEZN` is a Location Override (LCTN).
/// - REFR: `XEZN` (an ECZN) becomes that zone's location, or is removed when the zone has none.
/// - LCTN without `DATA`: takes the owner, rank, levels and shared flags of the first ECZN that names it.
pub fn encounter_zones(world: &World, c: &mut Cand) -> Outcome {
    let source = &world.source;
    let zone = |raw: u32| source.read(raw).filter(|r| r.sig == *b"ECZN").and_then(|r| r.first(b"DATA").map(<[u8]>::to_vec));
    match &c.rec.sig {
        b"REFR" if c.rec.position(b"XEZN").is_some() => edit(c, |entries| {
            let Some(at) = entries.iter().position(|e| e.is(b"XEZN")) else { return };
            let location = entries[at].fk_key().and_then(|k| source_raw(world, k)).and_then(zone).and_then(|d| u32_get(&d, ECZN_LOCATION)).filter(|l| source.sig(*l) == Some(*b"LCTN")).and_then(|l| world.source_key(l));
            match location {
                Some(key) => entries[at] = Entry::fk(b"XEZN", key),
                None => {
                    entries.remove(at);
                }
            }
        }),
        b"LCTN" if c.rec.position(b"DATA").is_none() => {
            // shortcut: the first zone in file order wins when several name one location; upgrade if a
            // location's zones disagree on levels in practice.
            let Some(data) = source.form_ids(b"ECZN").iter().filter_map(|&raw| zone(raw)).find(|d| u32_get(d, ECZN_LOCATION).and_then(|l| world.source_key(l)) == Some(c.source)) else { return Outcome::KEEP };
            let Some(levels) = data.get(ECZN_LEVELS) else { return Outcome::KEEP };
            let owner = u32_get(&data, 0).filter(|o| *o != 0).and_then(|o| world.source_key(o));
            let mut row = owner.map_or(0, |o| o.local).to_le_bytes().to_vec();
            row.extend([levels[0], levels[1], levels[2] & ECZN_SHARED_FLAGS, levels[3]]);
            let entry = Entry { sig: *b"DATA", data: row, kind: Kind::Fitted, sites: owner.map(|o| (0, SiteKind::FormRef(o))).into_iter().collect() };
            edit(c, |entries| {
                // Vanilla order: after the keywords, before the parent location.
                let at = entries.iter().position(|e| matches!(&e.sig, b"PNAM" | b"NAM1" | b"FNAM" | b"MNAM" | b"RNAM" | b"ANAM" | b"CNAM")).unwrap_or(entries.len());
                entries.insert(at, entry);
            });
        }
        _ => {}
    }
    Outcome::KEEP
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_core::plugin::Plugin;
    use rustc_hash::FxHashMap;

    fn hex(text: &str) -> Vec<u8> {
        (0..text.len()).step_by(2).map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap()).collect()
    }

    fn rec(subs: Vec<(&[u8; 4], Vec<u8>)>) -> Rec {
        Rec { sig: *b"LCTN", form_id: 0x0100_0900, flags: 0, version_control: 0, form_version: 0, version2: 0, subs: subs.into_iter().map(|(sig, data)| Sub { sig: *sig, data }).collect() }
    }

    fn row(words: &[u32], shorts: &[i16], tail: &[u8]) -> Vec<u8> {
        let mut out: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
        out.extend(shorts.iter().flat_map(|s| s.to_le_bytes()));
        out.extend_from_slice(tail);
        out
    }

    const EXT_REF: u32 = 0x000A01;
    const INT_REF: u32 = 0x000A02;
    const GONE_REF: u32 = 0x000A03;
    const WORLD: u32 = 0x00003C;
    const CELL: u32 = 0x000B00;
    const LCRT: u32 = 0x000C00;
    const NPC: u32 = 0x000D00;
    const OUT: u32 = 0x0100_0000;

    fn relayout(source: &Rec, target: &mut Rec) -> RelayoutTally {
        let remap = |raw: u32| Some(OUT | raw);
        let placed = |target: u32| match target & 0x00FF_FFFF {
            EXT_REF => Some(Placement { world_cell: OUT | WORLD, grid: Some((-3, 7)) }),
            INT_REF => Some(Placement { world_cell: OUT | CELL, grid: None }),
            _ => None,
        };
        relayout_location_refs(source, target, &LocationRefs { remap: &remap, placed: &placed })
    }

    /// Real rows from `Starfield.esm`: LCPR (`000118E`, exterior) and LCSR (`0074A3`, interior). The
    /// relaid FO4 rows have their length, their grid sentinel and (for LCPR) their tail.
    #[test]
    fn location_rows_take_the_starfield_layouts() {
        let vanilla_lcpr = hex("ba7a0300cba9090000000000ffffffff");
        let vanilla_lcsr = hex("00102c0074712c00c7730000ff7fff7f0e000000");
        // FO4 rows: world/cell and grid are FO4's and get replaced from the placement.
        let lcpr = [row(&[EXT_REF, WORLD], &[1, 2], &[]), row(&[INT_REF, CELL], &[0, 0], &[]), row(&[GONE_REF, CELL], &[0, 0], &[])].concat();
        let lcsr = row(&[LCRT, INT_REF, CELL], &[0, 0], &[]);
        let source = rec(vec![(b"EDID", b"Loc\0".to_vec()), (b"LCPR", lcpr), (b"LCSR", lcsr), (b"FULL", vec![1, 0, 0, 0])]);
        // The fixups nulled LCPR and dropped LCSR on the target copy.
        let mut target = rec(vec![(b"EDID", b"Loc\0".to_vec()), (b"LCPR", vec![0; 12]), (b"FULL", vec![1, 0, 0, 0])]);
        let tally = relayout(&source, &mut target);
        assert_eq!(tally, RelayoutTally { kept: 3, dropped: 1 });
        assert_eq!(target.subs.iter().map(|s| s.sig).collect::<Vec<_>>(), [*b"EDID", *b"LCPR", *b"LCSR", *b"FULL"]);

        let lcpr = target.first(b"LCPR").unwrap();
        assert_eq!(lcpr.len(), 2 * vanilla_lcpr.len());
        assert_eq!(&lcpr[..16], &row(&[OUT | EXT_REF, OUT | WORLD], &[7, -3], &[0xFF; 4])[..]);
        assert_eq!(&lcpr[12..16], &vanilla_lcpr[12..16]);
        assert_eq!(&lcpr[16..], &row(&[OUT | INT_REF, OUT | CELL], &[0x7FFF, 0x7FFF], &[0xFF; 4])[..]);

        let lcsr = target.first(b"LCSR").unwrap();
        assert_eq!(lcsr.len(), vanilla_lcsr.len());
        assert_eq!(&lcsr[12..16], &vanilla_lcsr[12..16], "interior grid sentinel");
        assert_eq!(&lcsr[..12], &row(&[OUT | LCRT, OUT | INT_REF, OUT | CELL], &[], &[])[..]);
        assert_eq!(&lcsr[16..], &[0xFF; 4]);
        {
            let lcep = [row(&[EXT_REF, INT_REF], &[], &[1, 0, 0, 0]), row(&[EXT_REF, GONE_REF], &[], &[1, 0, 0, 0])].concat();
            let lcun = row(&[NPC, INT_REF, 0], &[], &[]);
            let source = rec(vec![(b"LCEP", lcep), (b"LCUN", lcun), (b"LCID", row(&[GONE_REF], &[], &[]))]);
            let mut target = rec(vec![(b"LCID", row(&[GONE_REF], &[], &[]))]);
            let tally = relayout(&source, &mut target);
            assert_eq!(tally, RelayoutTally { kept: 2, dropped: 2 });
            assert_eq!(target.first(b"LCEP").unwrap(), &row(&[OUT | EXT_REF, OUT | INT_REF], &[], &[1, 0, 0, 0])[..]);
            assert_eq!(target.first(b"LCUN").unwrap(), &row(&[OUT | NPC, OUT | INT_REF, 0], &[], &[])[..]);
            assert!(!target.has(b"LCID"));
        }
        {
            let vanilla = hex("9ecf270000000100");
            assert_eq!(vanilla.len() % 4, 0);
            let cells = |pairs: &[(i16, i16)]| pairs.iter().flat_map(|(x, y)| [y.to_le_bytes(), x.to_le_bytes()].concat()).collect::<Vec<u8>>();
            let lcec = [WORLD.to_le_bytes().to_vec(), cells(&[(2, 0), (0, 0), (1, 0), (-1, -1)])].concat();
            let source = rec(vec![(b"LCEC", lcec)]);
            let mut target = rec(vec![(b"LCEC", vec![0; 8])]);
            relayout(&source, &mut target);
            let expected = [(OUT | WORLD).to_le_bytes().to_vec(), cells(&[(1, 0), (0, 0), (-1, -1)])].concat();
            assert_eq!(target.first(b"LCEC").unwrap(), &expected[..]);
            assert_eq!(sf_cells_of_fo4_cell(1), 0..=1);
            assert_eq!(sf_cells_of_fo4_cell(-1), -1..=-1);
        }
    }

    #[test]
    #[ignore = "set STARFIELD_ESM to the installed master"]
    fn vanilla_starfield_location_rows_match_the_layouts() {
        let sf = Plugin::open(std::path::Path::new(&std::env::var("STARFIELD_ESM").unwrap())).unwrap();
        let mut rows: FxHashMap<Sig, u32> = FxHashMap::default();
        for id in sf.form_ids(b"LCTN") {
            for s in sf.read(*id).unwrap().subs {
                let Some((layout, _)) = layout(&s.sig) else { continue };
                let row = match layout {
                    Layout::Persist => 16,
                    Layout::Special => 20,
                    Layout::EnableParent | Layout::UniqueNpc => 12,
                    Layout::Disabled => 4,
                };
                assert_eq!(s.data.len() % row, 0, "{:06X} {}", id & 0xFF_FFFF, String::from_utf8_lossy(&s.sig));
                for r in s.data.chunks(row) {
                    if row >= 16 {
                        let grid = &r[row - 8..row - 4];
                        assert!(grid != [0xFF, 0x7F, 0, 0] && grid != [0, 0, 0xFF, 0x7F], "the sentinel is on both axes");
                    }
                    if matches!(layout, Layout::Persist) {
                        assert_eq!(&r[12..], &SF_ROW_TAIL);
                    }
                }
                *rows.entry(s.sig).or_default() += (s.data.len() / row) as u32;
            }
        }
        assert!(rows[b"LCPR"] > 5000 && rows[b"LCSR"] > 30000, "{rows:?}");
    }
}

#[cfg(test)]
mod encounter_zone_tests {
    use std::sync::Arc;

    use super::*;
    use conv_core::plugin::Plugin;
    use conv_translate::world::RunConfig;

    fn rec(sig: &Sig, form_id: u32, subs: &[(&Sig, &[u8])]) -> Rec {
        Rec { sig: *sig, form_id, flags: 0, version_control: 0, form_version: 131, version2: 0, subs: subs.iter().map(|(s, d)| Sub { sig: **s, data: d.to_vec() }).collect() }
    }

    #[test]
    fn encounter_zones_fold_into_their_location() {
        let eczn = |owner: u32, location: u32| [owner.to_le_bytes(), location.to_le_bytes(), [0, 10, 0x0B, 0xFF]].concat();
        let source = Plugin::from_records("Fallout4.esm", &[], &[
            rec(b"LCTN", 0x800, &[(b"EDID", b"CornerLoc\0"), (b"FULL", &[0; 4]), (b"PNAM", &[0; 4])]),
            rec(b"FACT", 0x801, &[(b"EDID", b"Raiders\0")]),
            rec(b"ECZN", 0x802, &[(b"DATA", &eczn(0x801, 0x800))]),
            rec(b"ECZN", 0x803, &[(b"DATA", &eczn(0, 0))]),
        ]).unwrap();
        let starfield = Plugin::from_records("Starfield.esm", &[], &[]).unwrap();
        let config = RunConfig { source_game: "fo4".into(), target_game: "starfield".into(), output_plugin: "Out.esm".into(), target_localized: false };
        let w = World::new(config, Arc::new(source), false, Default::default(), Vec::new(), vec![Arc::new(starfield)]).unwrap();
        let key = |raw| w.source_key(raw).unwrap();
        let run = |sig: &Sig, source: u32, entries: Vec<Entry>| {
            let mut c = crate::translate::records::tests::cand(sig, entries);
            c.source = key(source);
            let outcome = encounter_zones(&w, &mut c);
            assert!(c.apply(outcome));
            c
        };

        let c = run(b"LCTN", 0x800, vec![Entry::str(b"EDID", "CornerLoc"), Entry::bytes(b"FULL", &[0; 4]), Entry::bytes(b"PNAM", &[0; 4])]);
        assert_eq!(c.rec.subs.iter().map(|s| s.sig).collect::<Vec<_>>(), [*b"EDID", *b"FULL", *b"DATA", *b"PNAM"]);
        assert_eq!(c.rec.subs[2].data, [&0x801u32.to_le_bytes()[..], &[0, 10, 0x03, 0xFF]].concat(), "no location field; workshop bit off");
        assert_eq!(c.kinds[2], Kind::Fitted);
        assert!(c.rec.sites.iter().any(|s| s.sub == 2 && s.kind == SiteKind::FormRef(key(0x801))), "the owner remaps");

        let c = run(b"REFR", 0x900, vec![Entry::fk(b"XEZN", key(0x802))]);
        assert_eq!(c.rec.sites[0].kind, SiteKind::FormRef(key(0x800)), "Location Override = the zone's location");
        let c = run(b"REFR", 0x901, vec![Entry::fk(b"XEZN", key(0x803))]);
        assert!(c.rec.subs.is_empty(), "a zone with no location leaves nothing to dangle");
    }
}
