//! Leveled lists (LVLI/LVLN).
//! - clean: drop null, self, dangling and cyclic entries and dangling LLKC rows; seed LVLD/LVLM;
//! - recover: chance-none and max-count from a global, float or literal; entry minimum levels from LVOG, matched
//!   through the FO76 entry selection the translator's hook makes.
//!
//! Records a rule does not change keep their bytes.

use crate::error::ConversionError;
use conv_codecs::{Codec, Game};
use conv_codecs::ctda::Ctda;
use rustc_hash::{FxHashMap, FxHashSet};

use crate::engine::{self, Report, RuleFactory, RuleSet, RunContext};
use crate::plugin::{Rec, Sig, Sub};
use crate::schema::Schema;
use crate::world::{FormKey, World};

pub const CLEAN: RuleFactory = RuleFactory { name: "clean_leveled_item_entries", build: build_clean };
pub const RECOVER: RuleFactory = RuleFactory { name: "recover_fo76_leveled_list_values", build: build_recover };
pub const SORT: RuleFactory = RuleFactory { name: "sort_leveled_entries_by_level", build: build_sort };

fn build_clean(run: &RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    Ok(Some(Box::new(Clean(Layouts::new(&Schema::for_game(run.target_game)?)))))
}

fn build_recover(run: &RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    if run.source_game != "fo76" || run.target_game != "fo4" {
        return Ok(None);
    }
    Ok(Some(Box::new(Recover(Layouts::new(&Schema::for_game(run.target_game)?)))))
}

const LVLI: Sig = *b"LVLI";
const LVLN: Sig = *b"LVLN";
const LISTS: [Sig; 2] = [LVLI, LVLN];
const LVLO: Sig = *b"LVLO";
    /// Most entries a converted list keeps; longer lists split into child lists. `TESLeveledList`'s entry count is a
    /// u8 shared with script-added entries: a list at 255 wraps it to 0 on the first `LeveledItem.AddForm` and the save
    /// CTDs (`SaveFormID`). The rest of the u8 is headroom for script adds.
const MAX_BASE_ENTRIES: usize = 192;
const LVLE: Sig = *b"LVLE";
const LVLD: Sig = *b"LVLD";
const LVLM: Sig = *b"LVLM";
const LLCT: Sig = *b"LLCT";
const LLKC: Sig = *b"LLKC";
/// Subrecords LVLD must precede, and those LVLM must precede (FO4 record order).
const BEFORE_LVLD: [Sig; 7] = [LVLM, *b"LVLF", *b"LVLG", LLCT, LVLO, LVLE, *b"COED"];
const BEFORE_LVLM: [Sig; 6] = [*b"LVLF", *b"LVLG", LLCT, LVLO, LVLE, *b"COED"];
/// Subrecords that belong to the FO76 entry they follow.
const ENTRY_TAIL: [Sig; 15] = [
    *b"COED", *b"CTDA", *b"CTDT", *b"CIS1", *b"CIS2", *b"LVUD", *b"LVOV", *b"LVOC", *b"LVOT", *b"LVIV", *b"LVIG",
    *b"LVIT", *b"LVLV", *b"LVOG", *b"LVLT",
];
const FO76_GLOBAL_DROP: [Sig; 8] = [*b"VCTX", *b"FVER", *b"FL76", *b"FLWR", *b"MIID", *b"MAGF", *b"CODV", *b"OPDS"];

const CAPS: u32 = 0x00000F;
const FIRST_MATCH_FLAG: u8 = 0x40;

// Condition function ids (FO4 numbering unless noted).
const GET_LOCKED: u16 = 5;
const GET_ITEM_COUNT: u16 = 47;
const GET_LOCK_LEVEL: u16 = 65;
const GET_GLOBAL_VALUE: u16 = 74;
const GET_RANDOM_PERCENT: u16 = 77;
const GET_LEVEL: u16 = 80;
const HAS_PERK: u16 = 448;
const LOCATION_HAS_KEYWORD: u16 = 562;
const GET_IS_ID: u16 = 72;
const FO76_EDITOR_LOCATION_HAS_KEYWORD: u16 = 579;
const FO76_GET_IS_PLAYER: u16 = 828;
const FO76_NUKE_ZONE: u16 = 849;
const FO76_CONDITION_FORM: u16 = 875;
const QUEST_PARAMETER_FUNCTIONS: [u16; 6] = [56, 58, 59, 543, 629, 664];
const PLAYER_REF: u32 = 0x000007;
/// FO76 GetLockLevel thresholds are globals; their shipped values.
const LOCK_LEVEL_GLOBALS: [(u32, f32); 4] = [(0x0AEF4F, 25.0), (0x0AEF50, 50.0), (0x0AEF51, 75.0), (0x0AEF5D, 100.0)];
const GLOWING_SPAWN_CONDITION_FORM: u32 = 0x8464EF;
const SPECIAL_VARIANT_KEYWORDS: [u32; 2] = [0x2D3EBE, 0x2D3EBF];

struct Layouts {
    entry_level: usize,
    entry_count: usize,
    entry_len: usize,
    /// Reference offset per list signature (`item` / `npc`).
    entry_ref: [usize; 2],
    keyword_row: usize,
    keyword: usize,
}

impl Layouts {
    fn new(target: &Schema) -> Self {
        let item = target.layout(&LVLI, &LVLO);
        let npc = target.layout(&LVLN, &LVLO);
        let keywords = target.layout(&LVLI, &LLKC);
        Layouts {
            entry_level: item.offset("level"),
            entry_count: item.offset("count"),
            entry_len: item.row_size,
            entry_ref: [item.offset("item"), npc.offset("npc")],
            keyword_row: keywords.row_size,
            keyword: keywords.offset("filter_keyword_chances_keyword"),
        }
    }

    /// The entry's reference, null included; `None` when the payload is too short to hold one.
    fn entry_target(&self, w: &World, list: &Sig, data: &[u8]) -> Option<FormKey> {
        let at = self.entry_ref[usize::from(*list == LVLN)];
        data.get(at..at + 4).map(|raw| w.target_key(u32_at(raw, 0)))
    }

    /// LLKC keyword references; a null keyword reads as "no reference". Rows are only read when the payload is a whole
    /// number of rows.
    fn keyword_refs(&self, w: &World, data: &[u8]) -> Vec<Option<FormKey>> {
        if data.is_empty() || !data.len().is_multiple_of(self.keyword_row) {
            return Vec::new();
        }
        data.chunks_exact(self.keyword_row)
            .map(|row| u32_at(row, self.keyword))
            .map(|raw| (raw != 0).then(|| w.target_key(raw)))
            .collect()
    }

    fn raw_entry_u16(&self, entry: &[u8], at: usize) -> Option<u16> {
        (entry.len() >= self.entry_len).then(|| u16::from_le_bytes([entry[at], entry[at + 1]]))
    }
}


fn build_sort(run: &RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    if run.target_game != "fo4" {
        return Ok(None);
    }
    Ok(Some(Box::new(Sort(Layouts::new(&Schema::for_game(run.target_game)?)))))
}

struct Sort(Layouts);

impl RuleSet for Sort {
    fn run(&self, world: &mut World) -> Report {
        let mut report = Report::default();
        for sig in LISTS {
            report.changed(SORT.name, engine::per_record(world, &[sig], |_, rec| self.sort(rec)));
            match self.split_overlong(world, sig) {
                Ok(split) => report.changed(SORT.name, split),
                Err(error) => {
                    report.fail(SORT.name, error.to_string());
                    break;
                }
            }
        }
        report
    }
}

/// Splits `rec` around its entries: `rec` keeps what precedes them; returns each `LVLO` with its tail rows,
/// and the subrecords after the last entry.
fn take_entry_blocks(rec: &mut Rec) -> Option<(Vec<Vec<Sub>>, Vec<Sub>)> {
    let first = rec.subs.iter().position(|s| s.sig == LVLO)?;
    let last = rec.subs.iter().rposition(|s| s.sig == LVLO)?;
    let end = rec.subs[last + 1..].iter().position(|s| !ENTRY_TAIL.contains(&s.sig)).map_or(rec.subs.len(), |n| last + 1 + n);
    let after_entries = rec.subs.split_off(end);
    let mut blocks: Vec<Vec<Sub>> = Vec::new();
    for sub in rec.subs.split_off(first) {
        if sub.sig == LVLO {
            blocks.push(Vec::new());
        }
        blocks.last_mut()?.push(sub);
    }
    Some((blocks, after_entries))
}

impl Sort {
    fn level(&self, block: &[Sub]) -> Option<u16> {
        self.0.raw_entry_u16(&block[0].data, self.0.entry_level)
    }

    /// `TESLeveledList::AddLeveledObject` fills the LLCT-sized array in order, but grows it by one for an entry below an
    /// already placed level. That strands a null tail slot per such entry (the CK's "Unable to find Leveled Object
    /// Form (00000000)"). Every list with entries also gets its LLCT (legacy sources have none).
    fn sort(&self, mut rec: Rec) -> Option<Rec> {
        let level = |sub: &Sub| self.0.raw_entry_u16(&sub.data, self.0.entry_level);
        let levels = rec.subs.iter().filter(|s| s.sig == LVLO).map(level).collect::<Option<Vec<u16>>>()?;
        if levels.is_sorted() {
            return write_entry_count(&mut rec).then_some(rec);
        }
        let (mut blocks, after_entries) = take_entry_blocks(&mut rec)?;
        blocks.sort_by_key(|block| self.level(block));
        rec.subs.extend(blocks.into_iter().flatten());
        rec.subs.extend(after_entries);
        write_entry_count(&mut rec);
        Some(rec)
    }

    fn split_overlong(&self, world: &mut World, sig: Sig) -> Result<usize, ConversionError> {
        let overlong: Vec<Rec> = world
            .target_form_ids(&sig)
            .into_iter()
            .filter_map(|raw| world.target_record(raw))
            .filter(|rec| rec.subs.iter().filter(|s| s.sig == LVLO).count() > MAX_BASE_ENTRIES)
            .collect();
        if overlong.is_empty() {
            return Ok(0);
        }
        // Children are keyed by the lowest source record of the list they split, else by the list's own target key.
        let raws: FxHashSet<u32> = overlong.iter().map(|rec| rec.form_id).collect();
        let mut sources: FxHashMap<u32, FormKey> = FxHashMap::default();
        for (source, target) in world.mappings() {
            let Some(raw) = world.target_raw(target).filter(|raw| raws.contains(raw)) else { continue };
            let lowest = sources.entry(raw).or_insert(source);
            if (world.name(source), source.local) < (world.name(*lowest), lowest.local) {
                *lowest = source;
            }
        }
        let kind = format!("{}.split", String::from_utf8_lossy(&sig));
        let mut split = 0;
        for rec in overlong {
            let origin = sources.get(&rec.form_id).copied().unwrap_or_else(|| world.target_key(rec.form_id));
            let identity = crate::converter_ids::form(world.name(origin), origin.local).to_string();
            let mut failure = None;
            let result = self.split(rec, |part| {
                let key = crate::converter_ids::ConverterKey::new(&kind, format!("{identity}|{part}"));
                let synthetic = FormKey { plugin: world.intern(&format!("__list_split__:{key}")), local: 1 };
                match world.allocate_keyed(synthetic, &key).and_then(|fk| world.target_raw(fk).ok_or_else(|| ConversionError::InvalidData(format!("{key} is outside the target")))) {
                    Ok(raw) => Some(raw),
                    Err(error) => {
                        failure = Some(error);
                        None
                    }
                }
            });
            if let Some(error) = failure {
                return Err(error);
            }
            let Some((parent, children)) = result else { continue };
            world.commit(vec![parent]);
            for child in children {
                world.add(child);
            }
            split += 1;
        }
        Ok(split)
    }

    /// Deals the sorted entries round-robin into `k` child lists that copy the parent's flags; the parent keeps its
    /// chance none, globals and keyword chances and holds one count-1 entry per child at the child's lowest level. `k`
    /// is the smallest that divides every level's entry count when one exists, so every original entry keeps its chance
    /// at every player level; otherwise shares differ by at most one entry per level. First-match lists keep their
    /// order in contiguous chunks.
    fn split(&self, mut list: Rec, mut next_id: impl FnMut(usize) -> Option<u32>) -> Option<(Rec, Vec<Rec>)> {
        let l = &self.0;
        let (blocks, after_entries) = take_entry_blocks(&mut list)?;
        let levels = blocks.iter().map(|b| self.level(b)).collect::<Option<Vec<u16>>>()?;
        let level_sizes: Vec<usize> = levels.chunk_by(|a, b| a == b).map(<[u16]>::len).collect();
        let min_k = blocks.len().div_ceil(MAX_BASE_ENTRIES);
        let k = (min_k..=MAX_BASE_ENTRIES).find(|k| level_sizes.iter().all(|n| n % k == 0)).unwrap_or(min_k);
        let first_match = list.first(b"LVLF").and_then(|f| f.first()).is_some_and(|f| f & FIRST_MATCH_FLAG != 0);
        let chunk = blocks.len().div_ceil(k);
        let mut dealt: Vec<Vec<Vec<Sub>>> = vec![Vec::new(); k];
        for (i, block) in blocks.into_iter().enumerate() {
            dealt[if first_match { i / chunk } else { i % k }].push(block);
        }
        dealt.retain(|d| !d.is_empty());

        let edid = list.first(b"EDID").map(|d| String::from_utf8_lossy(d).trim_end_matches('\0').to_string());
        let copied = |sig: &Sig| list.first(sig).map(|d| Sub { sig: *sig, data: d.to_vec() });
        let mut children = Vec::with_capacity(dealt.len());
        let mut parent_entries = Vec::with_capacity(dealt.len());
        for (n, blocks) in dealt.into_iter().enumerate() {
            let form_id = next_id(n)?;
            let mut entry = vec![0u8; l.entry_len];
            entry[l.entry_level..l.entry_level + 2].copy_from_slice(&self.level(&blocks[0])?.to_le_bytes());
            let at = l.entry_ref[usize::from(list.sig == LVLN)];
            entry[at..at + 4].copy_from_slice(&form_id.to_le_bytes());
            entry[l.entry_count..l.entry_count + 2].copy_from_slice(&1u16.to_le_bytes());
            parent_entries.push(Sub { sig: LVLO, data: entry });

            let mut subs: Vec<Sub> = edid.iter().map(|e| Sub { sig: *b"EDID", data: format!("{e}_Part{}\0", n + 1).into_bytes() }).collect();
            subs.extend(copied(b"OBND"));
            subs.push(Sub { sig: LVLD, data: vec![0] });
            subs.extend([LVLM, *b"LVLF"].iter().filter_map(copied));
            subs.push(Sub { sig: LLCT, data: vec![blocks.len() as u8] });
            subs.extend(blocks.into_iter().flatten());
            children.push(Rec { sig: list.sig, form_id, flags: 0, version_control: 0, form_version: list.form_version, version2: list.version2, subs });
        }
        list.subs.extend(parent_entries);
        list.subs.extend(after_entries);
        write_entry_count(&mut list);
        Some((list, children))
    }
}


struct Clean(Layouts);

impl RuleSet for Clean {
    fn run(&self, world: &mut World) -> Report {
        let mut report = Report::default();
        let pending = pending_creature_npcs(world);
        for sig in LISTS {
            let changed = engine::per_record(world, &[sig], |w, rec| self.clean(w, &pending, rec));
            report.changed(CLEAN.name, changed);
            let cycles = self.drop_cycles(world, sig);
            report.changed(CLEAN.name, cycles);
        }
        report
    }
}

/// Dangling: null, or missing from the target / its masters. Plugins outside that set are trusted.
fn dangling(w: &World, fk: FormKey) -> bool {
    fk.local == 0 || w.exists(fk) == Some(false)
}

/// Output `NPC_`s reserved for source `CREA`s that are not written yet: the FNV/FO3 creature corpus writes them
/// after the fixups (or drops them and nulls what names them), so a list entry naming one is not dangling.
fn pending_creature_npcs(w: &World) -> FxHashSet<FormKey> {
    let Some(target) = w.plugin_id(&w.target.name) else { return FxHashSet::default() };
    let own = w.target.own_index() << 24;
    w.mappings()
        .filter(|(_, t)| t.plugin == target && t.local != 0 && !w.contains(own | t.local))
        .filter(|(s, _)| w.source_record(*s).is_some_and(|r| r.sig == *b"CREA"))
        .map(|(_, t)| t)
        .collect()
}

impl Clean {
    fn clean(&self, w: &World, pending: &FxHashSet<FormKey>, mut rec: Rec) -> Option<Rec> {
        let l = &self.0;
        let tracked = |fk: FormKey| fk.local == 0 || w.exists(fk).is_some();
        let candidate = !rec.has(&LVLD)
            || !rec.has(&LVLM)
            || rec.subs.iter().any(|sub| match sub.sig {
                LLKC => l.keyword_refs(w, &sub.data).into_iter().flatten().any(tracked),
                LVLO | LVLE => l.entry_target(w, &rec.sig, &sub.data).is_some_and(tracked),
                _ => false,
            });
        if !candidate {
            return None;
        }

        let mut changed =
            chance_none_from_source_global(w, &rec).is_some_and(|v| rec.set_or_insert_before(LVLD, &[v], &BEFORE_LVLD));
        if !rec.has(&LVLD) {
            changed |= rec.set_or_insert_before(LVLD, &[0], &BEFORE_LVLD);
        }
        if !rec.has(&LVLM) {
            match rec.subs.iter().position(|s| s.sig == LVLD) {
                Some(at) => rec.subs.insert(at + 1, Sub { sig: LVLM, data: vec![0] }),
                None => {
                    rec.set_or_insert_before(LVLM, &[0], &BEFORE_LVLM);
                }
            }
            changed = true;
        }

        let own = w.target_key(rec.form_id);
        let fallout4_caps = w.plugin_id("Fallout4.esm").map(|plugin| FormKey { plugin, local: CAPS });
        let mut dropped = false;
        let list = rec.sig;
        rec.subs.retain_mut(|sub| match sub.sig {
            LLKC => {
                let keep: Vec<bool> =
                    l.keyword_refs(w, &sub.data).into_iter().map(|fk| !fk.is_some_and(|fk| dangling(w, fk))).collect();
                if keep.iter().all(|k| *k) {
                    return true;
                }
                dropped = true;
                sub.data = sub.data.chunks_exact(l.keyword_row).zip(&keep).filter(|(_, k)| **k).flat_map(|(row, _)| row).copied().collect();
                !sub.data.is_empty()
            }
            LVLO | LVLE => {
                let drop = l
                    .entry_target(w, &list, &sub.data)
                    .is_some_and(|fk| Some(fk) != fallout4_caps && (fk == own || (dangling(w, fk) && !pending.contains(&fk))));
                dropped |= drop;
                !drop
            }
            _ => true,
        });
        if dropped {
            sync_entry_count(&mut rec);
        }
        (changed || dropped).then_some(rec)
    }

    /// Break cycles between generated lists of one kind: drop each DFS back edge.
    fn drop_cycles(&self, world: &mut World, sig: Sig) -> usize {
        let l = &self.0;
        let mut nodes: Vec<(FormKey, u32)> = world
            .target_form_ids(&sig)
            .into_iter()
            .map(|raw| (world.target_key(raw), raw))
            .filter(|(fk, _)| world.is_target_plugin(*fk))
            .collect();
        nodes.sort_by_key(|(fk, _)| fk.local);
        let keys: FxHashSet<FormKey> = nodes.iter().map(|(fk, _)| *fk).collect();
        let mut graph: FxHashMap<FormKey, Vec<FormKey>> = FxHashMap::default();
        for (fk, raw) in &nodes {
            let Some(rec) = world.target_record(*raw) else { continue };
            let mut refs: Vec<FormKey> =
                entries(&rec).filter_map(|s| l.entry_target(world, &sig, &s.data)).filter(|r| keys.contains(r)).collect();
            refs.sort_by_key(|r| r.local);
            graph.insert(*fk, refs);
        }
        let order: Vec<FormKey> = nodes.iter().map(|(fk, _)| *fk).collect();
        let back_edges = back_edges(&order, &graph);
        let raw_of: FxHashMap<FormKey, u32> = nodes.into_iter().collect();
        let mut changed = Vec::new();
        for (fk, targets) in back_edges {
            let Some(mut rec) = world.target_record(raw_of[&fk]) else { continue };
            let before = rec.subs.len();
            rec.subs.retain(|s| {
                !(matches!(s.sig, LVLO | LVLE) && l.entry_target(world, &sig, &s.data).is_some_and(|r| targets.contains(&r)))
            });
            if rec.subs.len() != before {
                sync_entry_count(&mut rec);
                changed.push(rec);
            }
        }
        let count = changed.len();
        world.commit(changed);
        count
    }
}

fn chance_none_from_source_global(w: &World, rec: &Rec) -> Option<u8> {
    let src = source_of(w, rec)?;
    if !LISTS.contains(&src.sig) {
        return None;
    }
    let global = w.source_record(w.source_key(u32_at(src.first(b"LVLG").filter(|d| d.len() >= 4)?, 0)))?;
    (global.sig == *b"GLOB").then(|| f32_at(global.first(b"FLTV")?, 0)).flatten().and_then(|v| clamp_finite(v, 100.0)).map(|v| v as u8)
}

/// The source record a target record came from: same object id in the source plugin.
fn source_of(w: &World, rec: &Rec) -> Option<Rec> {
    let source = w.source.as_ref()?;
    w.source_record(FormKey { plugin: w.plugin_id(&source.name)?, local: rec.form_id & 0x00FF_FFFF })
}


struct Recover(Layouts);

impl RuleSet for Recover {
    fn run(&self, world: &mut World) -> Report {
        let mut report = Report::default();
        let changed = engine::per_record(world, &LISTS, |w, rec| self.recover(w, rec));
        report.changed(RECOVER.name, changed);
        report
    }
}

impl Recover {
    fn recover(&self, w: &World, mut rec: Rec) -> Option<Rec> {
        let l = &self.0;
        let src = source_of(w, &rec)?;
        let global = |sig: &Sig| -> Option<f32> {
            let fk = w.source_key(u32_at(src.first(sig).filter(|d| d.len() >= 4)?, 0));
            (fk.local != 0).then(|| glob_value(w, fk)).flatten()
        };
        let value = |global_sig: &Sig, float_sig: &Sig, literal_sig: &Sig, max: f32| -> Option<u8> {
            global(global_sig)
                .or_else(|| src.first(float_sig).and_then(|d| f32_at(d, 0)))
                .map(|v| clamp_finite(v, max).unwrap_or(0.0) as u8)
                .or_else(|| src.first(literal_sig).and_then(|d| d.first().copied()))
        };
        let chance_none = value(b"LVLG", b"LVCV", b"LVLD", 100.0);
        let max_count = value(b"LVMG", b"LVMV", b"LVLM", 255.0).filter(|v| *v > 0);

        let mut changed = chance_none.is_some_and(|v| rec.set_or_insert_before(LVLD, &[v], &BEFORE_LVLD));
        changed |= match max_count {
            Some(v) => rec.set_or_insert_before(LVLM, &[v], &BEFORE_LVLM),
            None => rec.remove_all(&LVLM),
        };

        let mut source_entries = select_source_entries(l, w, &src);
        let list = rec.sig;
        for sub in rec.subs.iter_mut().filter(|s| s.sig == LVLO) {
            let Some(target) = l.entry_target(w, &list, &sub.data) else { continue };
            let Some(entry) =
                source_entries.iter_mut().find(|e| !e.used && w.map_source(e.reference).unwrap_or(e.reference) == target)
            else {
                continue;
            };
            entry.used = true;
            if let Some(level) = entry.level {
                let at = l.entry_level;
                if sub.data[at..at + 2] != level.to_le_bytes() {
                    sub.data[at..at + 2].copy_from_slice(&level.to_le_bytes());
                    changed = true;
                }
            }
        }
        changed.then_some(rec)
    }
}

struct SourceEntry {
    reference: FormKey,
    level: Option<u16>,
    used: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Disposition {
    Keep,
    Reject,
    Unknown,
}

#[derive(Clone, Copy)]
struct Span {
    start: usize,
    end: usize,
}

fn ctda(sub: &Sub) -> Option<Ctda> {
    matches!(&sub.sig, b"CTDA" | b"CTDT").then(|| Ctda::parse(&sub.data, Game::Fo76)).flatten()
}

/// The FO76 entries the translator's hook keeps, with the `LVOG` level each carries. `GetGlobalValue`
/// gates are judged at the global's shipped value, as the translator judges them.
fn select_source_entries(l: &Layouts, w: &World, src: &Rec) -> Vec<SourceEntry> {
    if !matches!(&src.sig, b"LVLI" | b"LVLN" | b"LVSP") {
        return Vec::new();
    }
    let mut subs: Vec<Sub> = src.subs.iter().filter(|s| !FO76_GLOBAL_DROP.contains(&s.sig)).cloned().collect();
    for sub in subs.iter_mut() {
        let Some(mut c) = ctda(sub) else { continue };
        match c.function {
            FO76_GET_IS_PLAYER => {
                c.function = GET_IS_ID;
                c.param1 = PLAYER_REF;
            }
            FO76_EDITOR_LOCATION_HAS_KEYWORD => c.function = LOCATION_HAS_KEYWORD,
            _ => continue,
        }
        sub.data = c.encode();
    }
    let spans = entry_spans(&subs);
    let keep = if src.sig == LVLI { keep_item_entries(l, w, &subs, &spans) } else { keep_npc_entries(l, w, &subs, &spans) };

    let mut out = Vec::new();
    for (span, _) in spans.iter().zip(&keep).filter(|(_, keep)| **keep) {
        let Some(reference) = source_entry_reference(w, &subs[span.start].data) else { continue };
        let level = subs[span.start + 1..span.end]
            .iter()
            .find(|s| s.sig == *b"LVOG")
            .filter(|s| s.data.len() >= 4)
            .map(|s| w.source_key(u32_at(&s.data, 0)))
            .filter(|fk| fk.local != 0)
            .and_then(|fk| glob_value(w, fk))
            .map(|v| clamp_finite(v, u16::MAX as f32).unwrap_or(0.0) as u16);
        out.push(SourceEntry { reference, level, used: false });
    }
    out
}

fn source_entry_reference(w: &World, data: &[u8]) -> Option<FormKey> {
    let raw = match data.len() {
        n if n >= 12 => u32_at(data, 4),
        n if n >= 4 => u32_at(data, 0),
        _ => return None,
    };
    let source = w.source.as_ref()?;
    let fk = FormKey { plugin: w.plugin_id(&source.name)?, local: raw & 0x00FF_FFFF };
    // FO76 caps are the FO4 caps form.
    if fk.local == CAPS && source.name.eq_ignore_ascii_case("SeventySix.esm") {
        return Some(FormKey { plugin: w.plugin_id("Fallout4.esm")?, local: CAPS });
    }
    Some(fk)
}

/// LVLI: an entry survives when no condition rejects it at the FO4 baseline; if none survive, keep the
/// most conservative entry whose conditions could not be judged.
fn keep_item_entries(l: &Layouts, w: &World, subs: &[Sub], spans: &[Span]) -> Vec<bool> {
    let baseline = |function: u16| {
        spans
            .iter()
            .flat_map(|span| &subs[span.start + 1..span.end])
            .filter_map(ctda)
            .filter(|c| c.function == function)
            .filter_map(|c| threshold(&c))
            .filter(|v| v.is_finite())
            .min_by(f32::total_cmp)
    };
    let (lock_level, level) = (baseline(GET_LOCK_LEVEL), baseline(GET_LEVEL));
    let dispositions: Vec<Disposition> =
        spans.iter().map(|span| entry_disposition(w, &subs[span.start + 1..span.end], lock_level, level)).collect();
    let mut keep: Vec<bool> = dispositions.iter().map(|d| *d == Disposition::Keep).collect();
    if !keep.contains(&true) {
        let fallback = dispositions
            .iter()
            .enumerate()
            .filter(|(_, d)| **d == Disposition::Unknown)
            .map(|(i, _)| (fallback_key(l, subs, spans[i]), i))
            .min_by(|(a, ia), (b, ib)| a.0.cmp(&b.0).then(a.1.cmp(&b.1)).then_with(|| a.2.total_cmp(&b.2)).then(ia.cmp(ib)));
        if let Some((_, i)) = fallback {
            keep[i] = true;
        }
    }
    keep
}

fn entry_disposition(w: &World, tail: &[Sub], lock_level: Option<f32>, level: Option<f32>) -> Disposition {
    let mut result = Disposition::Keep;
    for sub in tail.iter().filter(|s| matches!(&s.sig, b"CTDA" | b"CTDT")) {
        match condition_disposition(w, ctda(sub), lock_level, level) {
            Disposition::Reject => return Disposition::Reject,
            Disposition::Unknown => result = Disposition::Unknown,
            Disposition::Keep => {}
        }
    }
    result
}

fn condition_disposition(w: &World, c: Option<Ctda>, lock_level: Option<f32>, level: Option<f32>) -> Disposition {
    let Some(c) = c else { return Disposition::Unknown };
    let function = c.function;
    if function == FO76_NUKE_ZONE || function == HAS_PERK || QUEST_PARAMETER_FUNCTIONS.contains(&function) {
        return Disposition::Reject;
    }
    if function == LOCATION_HAS_KEYWORD || function == GET_RANDOM_PERCENT {
        return Disposition::Keep;
    }
    // A condition form hides world state; its CTDA is dropped later, so judge it unknown.
    if function == FO76_CONDITION_FORM {
        return Disposition::Unknown;
    }
    if !crate::fo4::condition_function_exists(function) {
        return Disposition::Keep;
    }
    let baseline = match function {
        GET_ITEM_COUNT | GET_LOCKED => Some(0.0),
        GET_GLOBAL_VALUE => Some(source_global(w, &c)),
        GET_LOCK_LEVEL => lock_level,
        GET_LEVEL => level,
        _ => None,
    };
    let (Some(baseline), Some(threshold)) = (baseline, threshold(&c)) else {
        return Disposition::Unknown;
    };
    if compare(baseline, c.operator(), threshold) { Disposition::Keep } else { Disposition::Reject }
}

fn fallback_key(l: &Layouts, subs: &[Sub], span: Span) -> (u16, u16, f32) {
    let entry = &subs[span.start].data;
    let level = l.raw_entry_u16(entry, l.entry_level).unwrap_or_else(|| following_u16(subs, span.start + 1, b"LVLV"));
    let count = l.raw_entry_u16(entry, l.entry_count).unwrap_or_else(|| following_u16(subs, span.start + 1, b"LVIV"));
    let lowest = subs[span.start + 1..span.end]
        .iter()
        .filter_map(ctda)
        .filter_map(|c| threshold(&c))
        .filter(|v| v.is_finite())
        .min_by(f32::total_cmp)
        .unwrap_or(f32::INFINITY);
    (level, count, lowest)
}

/// LVLN: drop entries gated on FO76-only world state; for first-match lists keep only the rarest
/// alternative per (form, level, count).
fn keep_npc_entries(l: &Layouts, w: &World, subs: &[Sub], spans: &[Span]) -> Vec<bool> {
    let mut keep: Vec<bool> =
        spans.iter().map(|span| !subs[span.start + 1..span.end].iter().filter_map(ctda).any(|c| gates_dropped_world_state(w, &c))).collect();
    let first_match = subs.iter().any(|s| s.sig == *b"LVLF" && s.data.first().is_some_and(|f| f & FIRST_MATCH_FLAG != 0));
    if first_match {
        let mut alternatives: FxHashMap<(FormKey, u16, u16), (usize, u8)> = FxHashMap::default();
        for (i, span) in spans.iter().enumerate() {
            if !keep[i] {
                continue;
            }
            let entry = &subs[span.start].data;
            let Some(reference) = source_entry_reference(w, entry) else { continue };
            let level = l.raw_entry_u16(entry, l.entry_level).unwrap_or_else(|| following_u16(subs, span.start + 1, b"LVLV"));
            let count = l.raw_entry_u16(entry, l.entry_count).unwrap_or_else(|| following_u16(subs, span.start + 1, b"LVIV"));
            let chance = entry_chance_none(entry, &subs[span.start + 1..span.end]);
            let key = (reference, level, count);
            if let Some(&(previous, previous_chance)) = alternatives.get(&key) {
                if previous_chance >= chance {
                    keep[i] = false;
                    continue;
                }
                keep[previous] = false;
            }
            alternatives.insert(key, (i, chance));
        }
    }
    keep
}

fn gates_dropped_world_state(w: &World, c: &Ctda) -> bool {
    let param1 = c.param1 & 0x00FF_FFFF;
    match c.function {
        FO76_NUKE_ZONE => true,
        FO76_CONDITION_FORM => param1 == GLOWING_SPAWN_CONDITION_FORM,
        FO76_EDITOR_LOCATION_HAS_KEYWORD | LOCATION_HAS_KEYWORD => SPECIAL_VARIANT_KEYWORDS.contains(&param1),
        GET_GLOBAL_VALUE => {
            let Some(cmp) = comparison_value(c) else { return false };
            let value = source_global(w, c);
            match c.operator() {
                0 => cmp != value,
                1 => cmp == value,
                2 => cmp >= value,
                3 => cmp > value,
                _ => false,
            }
        }
        _ => false,
    }
}

/// The shipped value of the source global a `GetGlobalValue` condition tests; 0 (FO4's default) when
/// it cannot be read.
fn source_global(w: &World, c: &Ctda) -> f32 {
    let Some(source) = w.source.as_ref() else { return 0.0 };
    let Some(plugin) = w.plugin_id(&source.name) else { return 0.0 };
    glob_value(w, FormKey { plugin, local: c.param1 & 0x00FF_FFFF }).unwrap_or(0.0)
}

fn comparison_value(c: &Ctda) -> Option<f32> {
    (!c.uses_global()).then(|| c.comparison_f32())
}

fn threshold(c: &Ctda) -> Option<f32> {
    if c.function == GET_LOCK_LEVEL && c.uses_global() {
        let global = c.comparison & 0x00FF_FFFF;
        return LOCK_LEVEL_GLOBALS.iter().find(|(id, _)| *id == global).map(|(_, v)| *v);
    }
    comparison_value(c)
}

fn entry_spans(subs: &[Sub]) -> Vec<Span> {
    let mut spans = Vec::new();
    let mut i = 0;
    while i < subs.len() {
        if subs[i].sig != LVLO {
            i += 1;
            continue;
        }
        let start = i;
        i += 1;
        while i < subs.len() && ENTRY_TAIL.contains(&subs[i].sig) {
            i += 1;
        }
        spans.push(Span { start, end: i });
    }
    spans
}

fn entries(rec: &Rec) -> impl Iterator<Item = &Sub> {
    rec.subs.iter().filter(|s| matches!(s.sig, LVLO | LVLE))
}

/// LLCT sizes the engine's entry array; written whenever the list has entries.
fn write_entry_count(rec: &mut Rec) -> bool {
    let count = entries(rec).count();
    count > 0 && rec.set_or_insert_before(LLCT, &[count.min(u8::MAX as usize) as u8], &[LVLO, LVLE])
}

/// LLCT counts the entries; only rewritten when present.
fn sync_entry_count(rec: &mut Rec) {
    let count = entries(rec).count().min(u8::MAX as usize) as u8;
    if let Some(llct) = rec.subs.iter_mut().find(|s| s.sig == LLCT) {
        llct.data = vec![count];
    }
}

fn glob_value(w: &World, fk: FormKey) -> Option<f32> {
    let global = w.source_record(fk)?;
    (global.sig == *b"GLOB").then(|| global.first(b"FLTV").and_then(|d| f32_at(d, 0))).flatten()
}

fn following_u16(subs: &[Sub], start: usize, sig: &Sig) -> u16 {
    subs[start..].iter().take_while(|s| s.sig != LVLO).find(|s| s.sig == *sig).map_or(1, |s| {
        f32_at(&s.data, 0)
            .and_then(|v| v.is_finite().then(|| v.round()))
            .filter(|v| (0.0..=u16::MAX as f32).contains(v))
            .map_or(1, |v| v as u16)
    })
}

fn entry_chance_none(entry: &[u8], tail: &[Sub]) -> u8 {
    let percent = |d: &[u8]| -> Option<u8> {
        let v = match d.len() {
            4 => f32_at(d, 0)?,
            1 => f32::from(d[0]),
            _ => return None,
        };
        v.is_finite().then(|| v.round().clamp(0.0, 100.0) as u8)
    };
    tail.iter()
        .find(|s| s.sig == *b"LVOV")
        .and_then(|s| percent(&s.data))
        .or_else(|| (entry.len() >= 12).then(|| entry[10].min(100)))
        .unwrap_or(0)
}

fn compare(value: f32, op: u8, cmp: f32) -> bool {
    match op {
        0 => value == cmp,
        1 => value != cmp,
        2 => value > cmp,
        3 => value >= cmp,
        4 => value < cmp,
        5 => value <= cmp,
        _ => false,
    }
}

/// Round and clamp to `[0, max]`; `None` for NaN/inf.
fn clamp_finite(v: f32, max: f32) -> Option<f32> {
    v.is_finite().then(|| v.round().clamp(0.0, max))
}

fn u32_at(d: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(d[at..at + 4].try_into().unwrap())
}

fn f32_at(d: &[u8], at: usize) -> Option<f32> {
    d.get(at..at + 4).map(|b| f32::from_le_bytes(b.try_into().unwrap()))
}

fn back_edges(order: &[FormKey], graph: &FxHashMap<FormKey, Vec<FormKey>>) -> FxHashMap<FormKey, FxHashSet<FormKey>> {
    fn visit(
        node: FormKey,
        graph: &FxHashMap<FormKey, Vec<FormKey>>,
        state: &mut FxHashMap<FormKey, u8>,
        out: &mut FxHashMap<FormKey, FxHashSet<FormKey>>,
    ) {
        state.insert(node, 1);
        for &child in graph.get(&node).into_iter().flatten() {
            match state.get(&child).copied().unwrap_or(0) {
                0 => visit(child, graph, state, out),
                1 => {
                    out.entry(node).or_default().insert(child);
                }
                _ => {}
            }
        }
        state.insert(node, 2);
    }
    let mut state = FxHashMap::default();
    let mut out = FxHashMap::default();
    for &node in order {
        if !state.contains_key(&node) {
            visit(node, graph, &mut state, &mut out);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(sig: &[u8; 4], form_id: u32, subs: Vec<(&[u8; 4], Vec<u8>)>) -> Rec {
        Rec { sig: *sig, form_id, flags: 0, version_control: 0, form_version: 0, version2: 0, subs: subs.into_iter().map(|(s, d)| Sub { sig: *s, data: d }).collect() }
    }

    fn get_global_value_equals_one(global: u32) -> Vec<u8> {
        let ctda = Ctda { comparison: 1.0f32.to_bits(), function: GET_GLOBAL_VALUE, param1: global, size: 32, ..Ctda::parse(&[0; 32], Game::Fo76).unwrap() };
        ctda.encode()
    }

    #[test]
    fn global_gated_entry_keeps_its_level_when_the_global_is_on() {
        let fo76_entry = |item: u32| {
            let mut d = vec![0u8; 12];
            d[4..8].copy_from_slice(&item.to_le_bytes());
            d
        };
        let source = crate::plugin::Plugin::from_records(
            "SeventySix.esm",
            &[],
            &[
                rec(b"GLOB", 0x100, vec![(b"FLTV", 1.0f32.to_le_bytes().to_vec())]),
                rec(b"GLOB", 0x101, vec![(b"FLTV", 25.0f32.to_le_bytes().to_vec())]),
                rec(b"LVLI", 0x800, vec![(b"LVLO", fo76_entry(0x900)), (b"CTDA", get_global_value_equals_one(0x100)), (b"LVOG", 0x101u32.to_le_bytes().to_vec())]),
            ],
        )
        .unwrap();
        let mut fo4_entry = vec![0u8; 12];
        fo4_entry[0] = 1;
        fo4_entry[4..8].copy_from_slice(&0x0100_0900u32.to_le_bytes());
        let target = crate::plugin::Plugin::from_records(
            "SeventySix.esm",
            &["Fallout4.esm"],
            &[rec(b"LVLI", 0x0100_0800, vec![(b"LVLD", vec![0]), (b"LVLO", fo4_entry)]), rec(b"MISC", 0x0100_0900, vec![])],
        )
        .unwrap();
        let mut world = World::new(target, Vec::new(), Some(std::sync::Arc::new(source)));
        let rules = build_recover(&RunContext { source_game: "fo76", target_game: "fo4", ..RunContext::default() }).unwrap().unwrap();
        rules.run(&mut world);
        let out = world.into_output();
        let lvlo = out.changed[0].first(b"LVLO").unwrap();
        assert_eq!(u16::from_le_bytes([lvlo[0], lvlo[1]]), 25);
    }

    #[test]
    fn an_entry_naming_a_creature_npc_the_corpus_writes_later_is_kept() {
        let source = crate::plugin::Plugin::from_records(
            "FalloutNV.esm",
            &[],
            &[rec(b"CREA", 0x100, vec![]), rec(b"NPC_", 0x101, vec![]), rec(b"LVLC", 0x800, vec![])],
        )
        .unwrap();
        let target = crate::plugin::Plugin::from_records(
            "FNV.esm",
            &["Fallout4.esm"],
            &[rec(b"LVLN", 0x0100_0800, vec![(b"LLCT", vec![2]), (b"LVLO", entry(1, 0x0100_0900)), (b"LVLO", entry(6, 0x0100_0901))])],
        )
        .unwrap();
        let mut world = World::new(target, Vec::new(), Some(std::sync::Arc::new(source)));
        let (source, target) = (world.plugin_id("FalloutNV.esm").unwrap(), world.plugin_id("FNV.esm").unwrap());
        world.add_mapping(FormKey { plugin: source, local: 0x100 }, FormKey { plugin: target, local: 0x900 });
        world.add_mapping(FormKey { plugin: source, local: 0x101 }, FormKey { plugin: target, local: 0x901 });
        build_clean(&RunContext { source_game: "fnv", target_game: "fo4", ..RunContext::default() }).unwrap().unwrap().run(&mut world);
        let list = world.target_record(0x0100_0800).unwrap();
        assert_eq!(entry_summary(&list), vec![(1, 0x0100_0900)]);
        assert_eq!(list.first(b"LLCT"), Some(&[1u8][..]));
    }

    fn entry(level: u16, item: u32) -> Vec<u8> {
        let mut d = vec![0u8; 12];
        d[0..2].copy_from_slice(&level.to_le_bytes());
        d[4..8].copy_from_slice(&item.to_le_bytes());
        d
    }

    fn sorted(list: Rec) -> Option<Rec> {
        Sort(Layouts::new(&Schema::for_game("fo4").unwrap())).sort(list)
    }

    fn entry_summary(list: &Rec) -> Vec<(u16, u32)> {
        list.subs.iter().filter(|s| s.sig == LVLO).map(|s| (u16::from_le_bytes([s.data[0], s.data[1]]), u32_at(&s.data, 4))).collect()
    }

    #[test]
    fn entries_sort_stably_by_level_and_keep_their_coed() {
        let list = rec(b"LVLN", 0x800, vec![
            (b"LLCT", vec![4]),
            (b"LVLO", entry(7, 1)),
            (b"COED", vec![0xAA]),
            (b"LVLO", entry(1, 2)),
            (b"LVLO", entry(7, 3)),
            (b"LVLO", entry(1, 4)),
            (b"LLKC", vec![0xBB]),
        ]);
        let out = sorted(list).unwrap();
        assert_eq!(entry_summary(&out), [(1, 2), (1, 4), (7, 1), (7, 3)]);
        let sigs: Vec<Sig> = out.subs.iter().map(|s| s.sig).collect();
        assert_eq!(sigs, [*b"LLCT", LVLO, LVLO, LVLO, *b"COED", LVLO, *b"LLKC"]);
        assert_eq!(out.first(b"LLCT"), Some([4].as_slice()));
    }

    #[test]
    fn sorted_lists_are_left_alone_and_missing_llct_is_written() {
        assert!(sorted(rec(b"LVLN", 0x800, vec![(b"LLCT", vec![2]), (b"LVLO", entry(1, 1)), (b"LVLO", entry(1, 2))])).is_none());
        // A legacy (FNV/FO3) list arrives without LLCT; it goes before the first entry.
        let out = sorted(rec(b"LVLI", 0x801, vec![(b"LVLD", vec![0]), (b"LVLF", vec![2]), (b"LVLO", entry(1, 1)), (b"LVLO", entry(2, 2))])).unwrap();
        let sigs: Vec<Sig> = out.subs.iter().map(|s| s.sig).collect();
        assert_eq!(sigs, [LVLD, *b"LVLF", LLCT, LVLO, LVLO]);
        assert_eq!(out.first(b"LLCT"), Some([2].as_slice()));
        assert!(sorted(rec(b"LVLI", 0x802, vec![(b"LVLD", vec![0])])).is_none());
    }

    fn split(list: Rec) -> (Rec, Vec<Rec>) {
        let mut next = 0x0100_0F00;
        Sort(Layouts::new(&Schema::for_game("fo4").unwrap()))
            .split(list, |_| {
                next += 1;
                Some(next)
            })
            .unwrap()
    }

    #[test]
    fn overlong_list_splits_into_equal_child_lists() {
        let mut subs: Vec<(&[u8; 4], Vec<u8>)> =
            vec![(b"EDID", b"Cards\0".to_vec()), (b"LVLD", vec![5]), (b"LVLM", vec![0]), (b"LVLF", vec![2]), (b"LLCT", vec![14])];
        for i in 0..270u32 {
            let mut e = entry(1, 0x1000 + i);
            e[8] = 1 + (i % 3) as u8;
            subs.push((b"LVLO", e));
            if i == 7 {
                subs.push((b"COED", vec![0xAA]));
            }
        }
        let (parent, children) = split(rec(b"LVLI", 0x801, subs));
        assert_eq!(children.len(), 2);
        assert_eq!(parent.first(b"LLCT"), Some([2].as_slice()));
        assert_eq!(parent.first(b"LVLD"), Some([5].as_slice()));
        assert_eq!(entry_summary(&parent), [(1, 0x0100_0F01), (1, 0x0100_0F02)]);
        assert!(parent.subs.iter().filter(|s| s.sig == LVLO).all(|s| u16::from_le_bytes([s.data[8], s.data[9]]) == 1));
        let mut items = Vec::new();
        for (n, child) in children.iter().enumerate() {
            assert_eq!(child.form_id, 0x0100_0F01 + n as u32);
            assert_eq!(child.first(b"EDID"), Some(format!("Cards_Part{}\0", n + 1).as_bytes()));
            assert_eq!(child.first(b"LVLD"), Some([0].as_slice()));
            assert_eq!(child.first(b"LVLF"), Some([2].as_slice()));
            assert_eq!(child.first(b"LLCT"), Some([135].as_slice()));
            items.extend(child.subs.iter().filter(|s| s.sig == LVLO).map(|s| (u32_at(&s.data, 4), s.data[8])));
        }
        items.sort();
        assert_eq!(items, (0..270u32).map(|i| (0x1000 + i, 1 + (i % 3) as u8)).collect::<Vec<_>>());
        let coed_child = &children[7 % 2];
        let at = coed_child.subs.iter().position(|s| s.sig == LVLO && u32_at(&s.data, 4) == 0x1007).unwrap();
        assert_eq!(coed_child.subs[at + 1].sig, *b"COED");
    }

    /// 300 entries over two levels (200 at 1, 100 at 5): k = 2 divides both, so each child holds 100 + 50
    /// and keeps both levels; 193 single-level entries (prime) leave children one entry apart.
    #[test]
    fn split_keeps_each_levels_share_per_child() {
        let mut subs: Vec<(&[u8; 4], Vec<u8>)> = (0..200).map(|i| (b"LVLO", entry(1, i))).collect();
        subs.extend((200..300).map(|i| (b"LVLO", entry(5, i))));
        let (parent, children) = split(rec(b"LVLN", 0x801, subs));
        assert_eq!(entry_summary(&parent).len(), 2);
        for child in &children {
            let levels: Vec<u16> = entry_summary(child).iter().map(|e| e.0).collect();
            assert_eq!(levels.iter().filter(|l| **l == 1).count(), 100);
            assert_eq!(levels.iter().filter(|l| **l == 5).count(), 50);
            assert!(levels.is_sorted());
        }
        let (_, children) = split(rec(b"LVLI", 0x802, (0..193).map(|i| (b"LVLO", entry(1, i))).collect()));
        let sizes: Vec<u8> = children.iter().map(|c| c.first(b"LLCT").unwrap()[0]).collect();
        assert_eq!(sizes, [97, 96]);
    }

    #[test]
    fn back_edges_break_each_cycle_once() {
        let k = |local| FormKey { plugin: 0, local };
        // 1 -> 2 -> 3 -> 1, and 4 -> 4.
        let graph: FxHashMap<FormKey, Vec<FormKey>> =
            [(k(1), vec![k(2)]), (k(2), vec![k(3)]), (k(3), vec![k(1)]), (k(4), vec![k(4)])].into_iter().collect();
        let edges = back_edges(&[k(1), k(2), k(3), k(4)], &graph);
        assert_eq!(edges.len(), 2);
        assert!(edges[&k(3)].contains(&k(1)));
        assert!(edges[&k(4)].contains(&k(4)));
    }
}
