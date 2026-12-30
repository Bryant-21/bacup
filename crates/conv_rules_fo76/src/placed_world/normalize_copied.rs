//! Post-copy normalization of the placed records (REFR/ACHR/PGRE/PHZD) the cell-slice copy wrote with only a
//! FormID remap and position offset (FO76 -> FO4). The copies keep FO76 values that crash FO4 on cell load:
//! out-of-domain enums (XLCM "$7000001"), unmasked flag bits (XRDO) and dangling or wild FormIDs. Raw fixes:
//! the `ownership` normalisation (XOWN, short XPRM, vendor activators), the rebind of raw zero-master local
//! refs in placed-only subrecords (XLKR/XAPR/...) to the output plugin when that object id exists there with
//! an allowed signature, and the drop of XLKR rows whose own-plugin keyword or ref the assembled target
//! lacks. FO76 ACHRs of a Spawns Dead NPC_ also get FO4's Starts Dead reference flag.

use conv_core::error::ConversionError;
use std::sync::Arc;

use conv_core::engine::{Report, RuleFactory, RuleSet, RunContext};
use conv_core::plugin::{Rec, Sig};
use conv_core::world::World;
use conv_translate::default::Kind;
use conv_translate::driver::class_a::ClassA;
use conv_translate::rec::TRec;
use esp_authoring_core::plugin_runtime::{CompiledSchema, compiled_schema_for_game_str};
use rayon::prelude::*;
use rustc_hash::FxHashMap;

use crate::decoded::{Decoder, Shape};
use crate::family::{target_sigs, u32_at};

pub const FACTORY: RuleFactory = RuleFactory { name: "normalize_copied_placed_records", build };

const PLACED: [Sig; 4] = [*b"REFR", *b"ACHR", *b"PGRE", *b"PHZD"];
const PLACED_REF_TARGETS: &[&[u8; 4]] = &[b"PLYR", b"ACHR", b"REFR", b"PGRE", b"PHZD", b"PMIS", b"PARW", b"PBAR", b"PBEA", b"PCON", b"PFLA"];
const LINKED_KEYWORD_OR_REF_TARGETS: &[&[u8; 4]] =
    &[b"KYWD", b"PLYR", b"ACHR", b"REFR", b"PGRE", b"PHZD", b"PMIS", b"PARW", b"PBAR", b"PBEA", b"PCON", b"PFLA"];

fn build(run: &RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    Ok(rules(run)?.map(|rules| Box::new(rules) as Box<dyn RuleSet>))
}

fn rules(run: &RunContext<'_>) -> Result<Option<Rules>, ConversionError> {
    if !crate::family::targets_fo4(run) || run.source_game.eq_ignore_ascii_case("fo4") {
        return Ok(None);
    }
    let fo76 = crate::family::fo76_to_fo4(run);
    let target_defs = Arc::new(conv_translate::plan::Defs::for_game(run.target_game)?);
    let source_defs = if fo76 { Arc::new(conv_translate::plan::Defs::for_game(run.source_game)?) } else { Arc::clone(&target_defs) };
    Ok(Some(Rules {
        fo76,
        class_a: ClassA::new(target_defs, source_defs)?,
        decoder: Decoder::for_game(run.target_game)?,
        schema: compiled_schema_for_game_str(run.target_game)?,
    }))
}

struct Rules {
    fo76: bool,
    class_a: ClassA,
    decoder: Decoder,
    schema: Arc<CompiledSchema>,
}

fn placed_local_ref_offsets(sig: &Sig) -> &'static [usize] {
    match sig {
        b"XTEL" => &[0, 32],
        b"XMSP" | b"XLYR" | b"XCZC" | b"XLCN" | b"XEZN" | b"XLRL" | b"XRFG" | b"XOWN" | b"XPWR" | b"XEMI" | b"XATR" | b"XLIB" | b"XNDP" | b"XTNM" => &[0],
        _ => &[],
    }
}

fn rebind(data: &mut [u8], at: usize, own_prefix: u32, sigs: &FxHashMap<u32, Sig>, allowed: &[&[u8; 4]]) -> bool {
    let Some(raw) = u32_at(data, at) else { return false };
    if raw == 0 || raw >> 24 != 0 {
        return false;
    }
    let output = own_prefix | (raw & 0x00FF_FFFF);
    let Some(sig) = sigs.get(&output) else { return false };
    if output == raw || (!allowed.is_empty() && !allowed.contains(&sig)) {
        return false;
    }
    data[at..at + 4].copy_from_slice(&output.to_le_bytes());
    true
}

fn rebind_local_refs(rec: &mut Rec, own_prefix: u32, sigs: &FxHashMap<u32, Sig>) -> bool {
    let mut changed = false;
    for sub in rec.subs.iter_mut() {
        let data = &mut sub.data;
        match &sub.sig {
            b"XLRT" => {
                for at in (0..data.len()).step_by(4) {
                    changed |= rebind(data, at, own_prefix, sigs, &[]);
                }
            }
            b"XLKR" => {
                changed |= rebind(data, 0, own_prefix, sigs, LINKED_KEYWORD_OR_REF_TARGETS);
                changed |= rebind(data, 4, own_prefix, sigs, PLACED_REF_TARGETS);
            }
            b"XLOC" => changed |= rebind(data, 4, own_prefix, sigs, &[b"KEYM"]),
            b"XPLK" => changed |= rebind(data, 0, own_prefix, sigs, &[b"REFR", b"ACHR"]),
            b"XESP" | b"XAPR" => changed |= rebind(data, 0, own_prefix, sigs, PLACED_REF_TARGETS),
            sig => {
                // A zero-master ref is often a valid Fallout4.esm record whose object id the output reuses
                // for an unrelated record; only a target of the slot's type is a rebind.
                let allowed: &[&[u8; 4]] = match sig {
                    b"XLCN" => &[b"LCTN"],
                    b"XLYR" => &[b"LAYR"],
                    b"XEMI" => &[b"LIGH", b"REGN"],
                    b"XMSP" => &[b"MSWP"],
                    b"XEZN" => &[b"ECZN"],
                    b"XCZC" => &[b"CELL"],
                    b"XRFG" => &[b"RFGP"],
                    b"XLIB" => &[b"LVLI"],
                    b"XNDP" => &[b"NAVM"],
                    b"XTNM" => &[b"MESG"],
                    b"XATR" => PLACED_REF_TARGETS,
                    _ => &[],
                };
                for at in placed_local_ref_offsets(sig) {
                    changed |= rebind(data, *at, own_prefix, sigs, allowed);
                }
            }
        }
    }
    changed
}

/// Drops XLKR rows whose own-plugin keyword or ref no target record provides.
fn drop_dangling_links(rec: &mut Rec, own_prefix: u32, sigs: &FxHashMap<u32, Sig>) -> bool {
    let before = rec.subs.len();
    rec.subs.retain(|s| {
        s.sig != *b"XLKR" || ![0, 4].iter().any(|at| u32_at(&s.data, *at).is_some_and(|raw| raw != 0 && raw & 0xFF00_0000 == own_prefix && !sigs.contains_key(&raw)))
    });
    before != rec.subs.len()
}

const FO76_LOCK_LEVEL_UNKNOWN_250: u8 = 250;
const FO4_LOCK_LEVEL_INACCESSIBLE: u8 = 254;

fn map_lock_level(rec: &mut Rec) -> bool {
    let mut changed = false;
    for sub in rec.subs.iter_mut().filter(|s| s.sig == *b"XLOC") {
        if sub.data.first() == Some(&FO76_LOCK_LEVEL_UNKNOWN_250) {
            sub.data[0] = FO4_LOCK_LEVEL_INACCESSIBLE;
            changed = true;
        }
    }
    changed
}

const ACBS_SPAWNS_DEAD: u32 = 0x0400_0000;
const REFERENCE_STARTS_DEAD: u32 = 0x200;

pub(crate) fn spawns_dead_bases(world: &World<'_>) -> rustc_hash::FxHashSet<u32> {
    world
        .target_form_ids(b"NPC_")
        .into_par_iter()
        .filter(|raw| world.target_record(*raw).and_then(|r| r.first(b"ACBS").and_then(|d| u32_at(d, 0))).is_some_and(|f| f & ACBS_SPAWNS_DEAD != 0))
        .collect()
}

fn mark_starts_dead(rec: &mut Rec, dead_bases: &rustc_hash::FxHashSet<u32>) -> bool {
    if rec.sig != *b"ACHR" || rec.flags & REFERENCE_STARTS_DEAD != 0 {
        return false;
    }
    let dead = rec.first(b"NAME").and_then(|d| u32_at(d, 0)).is_some_and(|base| dead_bases.contains(&base));
    if dead {
        rec.flags |= REFERENCE_STARTS_DEAD;
    }
    dead
}

/// The translate pass renames FO76 property names on the stock
/// `DefaultRef*`/`IDCardReaderScript`/`ToggleButtonScript` VMADs only for records it translates; the
/// cell-slice copy bypasses it, so copied placed refs get the same renames here (Personal Matters reader
/// 4E1104 never teleported the player).
fn rename_default_ref_vmad_properties(rec: &mut Rec) -> bool {
    let mut changed = false;
    for sub in rec.subs.iter_mut().filter(|s| s.sig == *b"VMAD") {
        if let Some(renamed) = crate::translate::quest_vmad::normalize_placed_default_ref_bytes(&sub.data) {
            sub.data = renamed;
            changed = true;
        }
    }
    changed
}

fn raw_fixes(rec: &mut Rec, own_prefix: u32, sigs: &FxHashMap<u32, Sig>) -> bool {
    let mut changed = super::ownership::normalize(rec, own_prefix);
    changed |= rebind_local_refs(rec, own_prefix, sigs);
    changed |= map_lock_level(rec);
    changed |= rename_default_ref_vmad_properties(rec);
    changed | drop_dangling_links(rec, own_prefix, sigs)
}

impl Rules {
    fn kinds(&self, rec: &Rec) -> Vec<Kind> {
        let codecs = self.decoder.codecs(rec);
        let shapes = self.decoder.shapes(rec);
        rec.subs
            .iter()
            .zip(codecs.into_iter().zip(shapes))
            .map(|(sub, (codec, shape))| {
                let width = |n: usize| if sub.data.len() == n { Some(n as u8) } else { None };
                match (shape, codec) {
                    (Shape::Bytes, _) | (_, None) => Kind::Bytes,
                    (Shape::Leaves, _) => Kind::FormIds,
                    (Shape::Scalar, Some(codec)) => match codec {
                        "formid" => Kind::FormId,
                        "zstring" => Kind::Str,
                        "lstring" => Kind::LStr,
                        "bool" => Kind::Bool,
                        "float32" if sub.data.len() == 4 => Kind::Float,
                        "uint8" => width(1).map_or(Kind::None, Kind::Uint),
                        "uint16" => width(2).map_or(Kind::None, Kind::Uint),
                        "uint32" => width(4).map_or(Kind::None, Kind::Uint),
                        "uint64" => width(8).map_or(Kind::None, Kind::Uint),
                        "int8" => width(1).map_or(Kind::None, Kind::Int),
                        "int16" => width(2).map_or(Kind::None, Kind::Int),
                        "int32" => width(4).map_or(Kind::None, Kind::Int),
                        "int64" => width(8).map_or(Kind::None, Kind::Int),
                        _ => Kind::None,
                    },
                }
            })
            .collect()
    }

    fn class_a(&self, rec: &mut Rec) -> bool {
        let mut kinds = self.kinds(rec);
        let mut trec = TRec {
            sig: rec.sig,
            key: conv_translate::site::FormKey { plugin: 0, local: 0 },
            flags: rec.flags,
            version_control: rec.version_control,
            form_version: rec.form_version,
            version2: rec.version2,
            subs: std::mem::take(&mut rec.subs),
            sites: Vec::new(),
            warnings: Vec::new(),
        };
        let report = self.class_a.apply(&rec.sig, &mut trec, &mut kinds);
        rec.flags = trec.flags;
        rec.subs = trec.subs;
        !report.decisions.is_empty()
    }

    /// The placed-ref location check on the location subrecords that decode raw: a resolved target of the
    /// wrong type (XLCN -> LCTN, XEZN -> ECZN) is removed, an unresolved XEZN too; a removed XEZN is put back
    /// where it was.
    fn locations(&self, rec: &mut Rec, sigs: &FxHashMap<u32, Sig>) -> bool {
        if !matches!(&rec.sig, b"ACHR" | b"REFR" | b"PGRE") {
            return false;
        }
        let shapes = self.decoder.shapes(rec);
        let saved_xezn = rec.subs.iter().position(|s| s.sig == *b"XEZN").map(|i| (i, rec.subs[i].clone()));
        let mut changed = false;
        let mut keep = shapes.iter().map(|_| true).collect::<Vec<_>>();
        for (index, (sub, shape)) in rec.subs.iter().zip(&shapes).enumerate() {
            if *shape != Shape::Bytes || !matches!(&sub.sig, b"XLCN" | b"XEZN" | b"XCZC") {
                continue;
            }
            let Some(raw) = u32_at(&sub.data, 0).filter(|raw| *raw != 0) else { continue };
            let matches = match sigs.get(&raw) {
                Some(sig) => match &sub.sig {
                    b"XLCN" => sig == b"LCTN",
                    b"XEZN" => sig == b"ECZN",
                    _ => true,
                },
                None => sub.sig != *b"XEZN",
            };
            if !matches {
                keep[index] = false;
                changed = true;
            }
        }
        let mut keep = keep.into_iter();
        rec.subs.retain(|_| keep.next().unwrap());
        if let Some((index, xezn)) = saved_xezn
            && !rec.has(b"XEZN")
        {
            rec.subs.insert(index.min(rec.subs.len()), xezn);
        }
        changed
    }

    fn struct_formids(&self, rec: &mut Rec, sigs: &FxHashMap<u32, Sig>) -> bool {
        let record_sig = String::from_utf8_lossy(&rec.sig).into_owned();
        let Some(def) = self.schema.record_def(&record_sig) else { return false };
        let shapes = self.decoder.shapes(rec);
        let mut changed = false;
        for (sub, shape) in rec.subs.iter_mut().zip(shapes) {
            if shape != Shape::Bytes {
                continue;
            }
            let sub_sig = String::from_utf8_lossy(&sub.sig).into_owned();
            let has_formlinks = def.subrecords.iter().find(|s| s.id == sub_sig).is_some_and(|s| {
                s.fields.iter().chain(s.union_variants.iter().flat_map(|v| &v.fields)).any(|f| !f.formlink_targets.is_empty())
            });
            if !has_formlinks {
                continue;
            }
            for field in self.schema.struct_field_layout_versioned(&record_sig, &sub_sig, None) {
                if field.formlink_targets.is_empty() || field.width != 4 {
                    continue;
                }
                let Some(raw) = u32_at(&sub.data, field.offset).filter(|raw| *raw != 0) else { continue };
                let Some(sig) = sigs.get(&raw) else { continue };
                if field.formlink_targets.iter().any(|t| t.as_bytes() == sig) {
                    continue;
                }
                if field.null_allowed {
                    sub.data[field.offset..field.offset + 4].fill(0);
                    changed = true;
                }
            }
        }
        changed
    }

    fn own_fixes(&self, rec: &mut Rec, own_prefix: u32, sigs: &FxHashMap<u32, Sig>) -> Option<bool> {
        let raw_changed = self.fo76 && raw_fixes(rec, own_prefix, sigs);
        let decoded = self.decoded(rec, sigs);
        (raw_changed || decoded).then_some(decoded)
    }

    fn decoded(&self, rec: &mut Rec, sigs: &FxHashMap<u32, Sig>) -> bool {
        let class_a = self.class_a(rec);
        let location = self.locations(rec, sigs);
        class_a | location | self.struct_formids(rec, sigs)
    }
}

impl RuleSet for Rules {
    fn run(&self, world: &mut World<'_>) -> Report {
        let name = FACTORY.name;
        let mut report = Report::default();
        let own_index = world.target.own_index();
        let own_prefix = own_index << 24;
        let sigs: FxHashMap<u32, Sig> =
            target_sigs(&self.decoder.defs).into_iter().flat_map(|sig| world.target_form_ids(&sig).into_iter().map(move |raw| (raw, sig))).collect();
        let mut changed = 0;
        if self.fo76 {
            let dead_bases = spawns_dead_bases(world);
            let marked: Vec<Rec> = world
                .target_form_ids(b"ACHR")
                .into_iter()
                .filter_map(|raw| world.target_record(raw))
                .filter_map(|mut rec| mark_starts_dead(&mut rec, &dead_bases).then_some(rec))
                .collect();
            changed += marked.len();
            world.commit(marked);
        }
        for sig in PLACED {
            let ids = world.target_form_ids(&sig);
            let frozen = &*world;
            let own: Vec<(Rec, bool)> = ids
                .par_iter()
                .filter(|raw| *raw >> 24 == own_index)
                .filter_map(|raw| {
                    let mut rec = frozen.target_record(*raw)?;
                    self.own_fixes(&mut rec, own_prefix, &sigs).map(|decoded| (rec, decoded))
                })
                .collect();
            let mut overrides = Vec::new();
            for raw in ids.iter().filter(|raw| *raw >> 24 != own_index) {
                let own_raw = own_prefix | (raw & 0x00FF_FFFF);
                let Some(mut own_rec) = world.target_record(own_raw) else { continue };
                if self.fo76 && raw_fixes(&mut own_rec, own_prefix, &sigs) {
                    overrides.push((own_rec, false));
                }
                if let Some(mut rec) = world.target_record(*raw)
                    && self.decoded(&mut rec, &sigs)
                {
                    overrides.push((rec, true));
                }
            }
            for (rec, decoded) in own.into_iter().chain(overrides) {
                let rec = if decoded {
                    match world.encode_target_record(rec) {
                        Ok(rec) => rec,
                        Err(e) => {
                            report.fail(name, e.to_string());
                            return report;
                        }
                    }
                } else {
                    rec
                };
                changed += 1;
                world.commit(vec![rec]);
            }
        }
        report.changed(name, changed);
        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_core::plugin::Sub;

    fn rec(sig: &[u8; 4], subs: Vec<Sub>) -> Rec {
        Rec { sig: *sig, form_id: 0x0700_0001, flags: 0, version_control: 0, form_version: 131, version2: 0, subs }
    }

    fn link(keyword: u32, target: u32) -> Sub {
        Sub { sig: *b"XLKR", data: [keyword.to_le_bytes(), target.to_le_bytes()].concat() }
    }

    #[test]
    fn other_fo4_pairs_get_class_a_but_not_the_fo76_rebind() {
        let own = 0x0100_0000;
        let xrdo = Sub { sig: *b"XRDO", data: [[0u8; 12].as_slice(), &0xFFu32.to_le_bytes()].concat() };
        let placed = Rec { form_id: own | 0x800, ..rec(b"REFR", vec![link(0x0900, 0), xrdo]) };
        let sigs: FxHashMap<u32, Sig> = [(own | 0x0900, *b"KYWD")].into_iter().collect();
        for (source_game, rebinds) in [("fo76", true), ("fnv", false), ("skyrimse", false)] {
            let rules = rules(&RunContext { source_game, target_game: "fo4", ..RunContext::default() }).unwrap().unwrap();
            let mut out = placed.clone();
            assert_eq!(rules.own_fixes(&mut out, own, &sigs), Some(true), "{source_game}");
            let link = &out.subs.iter().find(|s| s.sig == *b"XLKR").unwrap().data[..4];
            assert_eq!(link, if rebinds { (own | 0x0900).to_le_bytes() } else { 0x0900u32.to_le_bytes() }, "{source_game}: rebind");
            assert_eq!(out.subs.iter().find(|s| s.sig == *b"XRDO").unwrap().data[12..], 1u32.to_le_bytes(), "{source_game}: XRDO flags masked");
        }
    }

    #[test]
    fn placements_of_spawns_dead_bases_start_dead() {
        let base = 0x0700_0800;
        let dead_bases: rustc_hash::FxHashSet<u32> = [base].into_iter().collect();
        let name = |raw: u32| Sub { sig: *b"NAME", data: raw.to_le_bytes().to_vec() };
        let mut corpse = rec(b"ACHR", vec![name(base)]);
        assert!(mark_starts_dead(&mut corpse, &dead_bases));
        assert_eq!(corpse.flags, REFERENCE_STARTS_DEAD);
        assert!(!mark_starts_dead(&mut corpse, &dead_bases), "already dead");
        let mut living = rec(b"ACHR", vec![name(base + 1)]);
        assert!(!mark_starts_dead(&mut living, &dead_bases));
        assert_eq!(living.flags, 0);
        let mut refr = rec(b"REFR", vec![name(base)]);
        assert!(!mark_starts_dead(&mut refr, &dead_bases));
    }

    #[test]
    fn local_refs_rebind_and_dangling_links_drop() {
        let own = 0x0700_0000;
        let sigs: FxHashMap<u32, Sig> = [(own | 0x40_B2B5, *b"KYWD"), (own | 0x40_4505, *b"ACHR"), (own | 0x12, *b"LCTN")].into_iter().collect();
        let mut placed = rec(b"REFR", vec![link(0x40_B2B5, 0x40_4505), link(own | 0x40_B2B5, own | 0xDE_AD99), Sub { sig: *b"XLCN", data: 0x12u32.to_le_bytes().to_vec() }]);
        assert!(raw_fixes(&mut placed, own, &sigs));
        assert_eq!(placed.subs.len(), 2);
        assert_eq!(placed.subs[0].data, [(own | 0x40_B2B5).to_le_bytes(), (own | 0x40_4505).to_le_bytes()].concat());
        assert_eq!(placed.subs[1].data, (own | 0x12).to_le_bytes());
        let mut master = rec(b"REFR", vec![link(0x0F2A, 0x1_2345)]);
        assert!(!raw_fixes(&mut master, own, &FxHashMap::default()));
    }

    #[test]
    fn master_refs_stay_when_the_output_reuses_their_object_id_for_another_type() {
        let own = 0x0800_0000;
        let sigs: FxHashMap<u32, Sig> = [(own | 0x1171, *b"NPC_"), (own | 0x22_8BD3, *b"REFR"), (own | 0x88, *b"LAYR")].into_iter().collect();
        let fid = |sig: &[u8; 4], raw: u32| Sub { sig: *sig, data: raw.to_le_bytes().to_vec() };
        let mut placed = rec(b"PHZD", vec![fid(b"XEMI", 0x1171), fid(b"XLYR", 0x22_8BD3)]);
        assert!(!raw_fixes(&mut placed, own, &sigs));
        let mut layered = rec(b"REFR", vec![fid(b"XLYR", 0x88)]);
        assert!(raw_fixes(&mut layered, own, &sigs));
        assert_eq!(layered.subs[0].data, (own | 0x88).to_le_bytes());
    }

    #[test]
    fn copied_id_card_reader_gets_fo4_property_names() {
        fn vmad(properties: &[(&str, u8, &[u8])]) -> Vec<u8> {
            let string = |out: &mut Vec<u8>, s: &str| {
                out.extend_from_slice(&(s.len() as u16).to_le_bytes());
                out.extend_from_slice(s.as_bytes());
            };
            let mut out = [6u16, 2, 1].iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<_>>();
            string(&mut out, "IDCardReaderScript");
            out.push(1);
            out.extend_from_slice(&(properties.len() as u16).to_le_bytes());
            for (name, kind, value) in properties {
                string(&mut out, name);
                out.extend_from_slice(&[*kind, 1]);
                out.extend_from_slice(value);
            }
            out
        }
        let card: &'static [u8] = &[0, 0, 0xFF, 0xFF, 0x0A, 0xEE, 0x52, 0x00];
        let value: &'static [u8] = &[0, 0, 0xFF, 0xFF, 0x16, 0x67, 0x12, 0x00];
        let props = |activate_as: &'static str| -> Vec<(&'static str, u8, &'static [u8])> {
            vec![
                ("shouldAutoReset", 5, &[1]),
                ("RequiredActorValueValue", 3, &[1, 0, 0, 0]),
                ("RequiredActorValue", 1, value),
                ("RequiresAccessConditions", 5, &[1]),
                (activate_as, 5, &[1]),
                ("idCard", 1, card),
            ]
        };
        let mut reader = rec(b"REFR", vec![Sub { sig: *b"VMAD", data: vmad(&props("shouldActivateAsActivatingPlayer")) }]);
        assert!(raw_fixes(&mut reader, 0x0800_0000, &FxHashMap::default()));
        assert_eq!(reader.subs[0].data, vmad(&props("shouldActivateAsPlayer")));
        assert!(!raw_fixes(&mut reader, 0x0800_0000, &FxHashMap::default()), "idempotent");
    }
}
