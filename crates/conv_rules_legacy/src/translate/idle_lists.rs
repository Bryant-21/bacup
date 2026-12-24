//! The idles an actor plays while it runs a package or stands at an idle marker (`IDLF`/`IDLT`/`IDLA` of `PACK` and
//! `IDLM`), as FO4 lists. FO4 plays a package's list itself (`AIProcess::PickPackageIdles`), one whose `IDLE` names the
//! actor's own behavior graph and whose conditions hold.
//!
//! Oblivion has no such lists: the engine picks from the whole `IDLE` tree by conditions, most of which name the
//! package, the actor or the item in use. Each idle goes on the list of the packages its conditions name.

use std::collections::BTreeMap;

use conv_core::plugin::Rec;
use conv_fnv_scripting::fnv_conditions::compare_condition;
use conv_translate::default::{Kind, zstring};
use conv_translate::site::{FormKey, SiteKind};
use conv_translate::world::World;
use rustc_hash::FxHashMap;

use super::Family;
use super::conditions::{TES4_SHARED_FUNCTIONS, translate_condition_function};
use super::fields::Entry;
use super::idles::HUMAN_KF_ROOT;
use super::lane_a::raw_key;
use super::lane_c::LegacyRun;
use super::mgef::u32_at;

/// Set in every vanilla FO4 list; the legacy bits (0x01 in sequence, 0x04 do once) mean the same in FO4.
const FO4_LIST: u8 = 0x08;
const LEGACY_LIST_BITS: u8 = 0x01 | 0x04;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct IdleList {
    pub flags: u8,
    pub timer: f32,
    pub idles: Vec<FormKey>,
    /// A package's begin idle (`POBA` `INAM`). FO4 plays it as the package starts and never picks it from the list.
    pub begin: Option<FormKey>,
}

impl IdleList {
    fn of(world: &World, rec: &Rec) -> Option<Self> {
        let begin = rec.subs.iter().position(|s| s.sig == *b"POBA").and_then(|at| rec.subs[at + 1..].iter().find(|s| s.sig == *b"INAM")).filter(|s| s.data.len() == 4).map(|s| u32_at(&s.data, 0)).filter(|raw| *raw != 0).and_then(|raw| raw_key(world, raw));
        if begin.is_none() && rec.first(b"IDLA").is_none() {
            return None;
        }
        let idles = rec.first(b"IDLA").unwrap_or(&[]).chunks_exact(4).filter_map(|raw| raw_key(world, u32_at(raw, 0))).collect();
        let flags = rec.first(b"IDLF").and_then(|b| b.first()).copied().unwrap_or(0);
        let timer = rec.first(b"IDLT").filter(|b| b.len() >= 4).map_or(0.0, |b| f32::from_le_bytes(b[..4].try_into().unwrap()));
        Some(IdleList { flags: flags & LEGACY_LIST_BITS, timer, idles, begin })
    }

    pub fn entries(&self) -> Vec<Entry> {
        let idles = &self.idles[..self.idles.len().min(255)];
        if idles.is_empty() {
            return Vec::new();
        }
        vec![
            Entry::bytes(b"IDLF", &[self.flags | FO4_LIST]),
            Entry::bytes(b"IDLC", &[idles.len() as u8]),
            Entry::bytes(b"IDLT", &self.timer.to_le_bytes()),
            Entry {
                sig: *b"IDLA",
                data: idles.iter().flat_map(|key| key.local.to_le_bytes()).collect(),
                kind: Kind::FormIds,
                sites: idles.iter().enumerate().map(|(at, &key)| (at as u32 * 4, SiteKind::FormRef(key))).collect(),
            },
        ]
    }
}

#[derive(Clone, Debug, Default)]
pub struct IdleLists {
    pub packages: FxHashMap<FormKey, IdleList>,
    pub markers: FxHashMap<FormKey, IdleList>,
}

impl IdleLists {
    pub fn of_source(world: &World, family: Family) -> Self {
        let lists = |sig: &[u8; 4]| -> FxHashMap<FormKey, IdleList> {
            world.source.form_ids(sig).iter().filter_map(|&raw| Some((raw_key(world, raw)?, IdleList::of(world, &world.source.read(raw)?)?))).collect()
        };
        match family {
            Family::Oblivion => IdleLists { packages: oblivion_package_lists(world), markers: FxHashMap::default() },
            Family::Fnv | Family::Fo3 => IdleLists { packages: lists(b"PACK"), markers: lists(b"IDLM") },
        }
    }

    pub fn of_run(world: &World, run: &LegacyRun, family: Family) -> Self {
        let mut lists = Self::of_source(world, family);
        for list in [&mut lists.packages, &mut lists.markers] {
            list.retain(|_, list| {
                let kept = |idle: &FormKey| run.admitted(*idle, b"IDLE") || world.mapper.contains_key(idle);
                list.idles.retain(kept);
                list.begin = list.begin.filter(kept);
                !list.idles.is_empty() || list.begin.is_some()
            });
        }
        lists
    }

    pub fn idles(&self) -> impl Iterator<Item = FormKey> + '_ {
        self.packages.values().chain(self.markers.values()).flat_map(|list| list.idles.iter().copied().chain(list.begin))
    }
}

const GET_SLEEPING: u16 = 49;
const GET_IS_ID: u16 = 72;
const MENU_MODE: u16 = 36;
const GET_CURRENT_AI_PACKAGE: u16 = 110;
const GET_CURRENT_AI_PROCEDURE: u16 = 143;
const GET_SITTING: u16 = 159;
const GET_IS_CURRENT_PACKAGE: u16 = 161;
const GET_IS_USED_ITEM: u16 = 246;
const GET_IS_USED_ITEM_TYPE: u16 = 247;
const OR: u8 = 0x01;
const USE_GLOBAL: u8 = 0x04;

fn function(row: &[u8]) -> u16 {
    u16::from_le_bytes([row[8], row[9]])
}

/// Whether the row holds when its function reads `value`; `None` against a global.
fn holds_at(row: &[u8], value: f32) -> Option<bool> {
    if row[0] & USE_GLOBAL != 0 {
        return None;
    }
    compare_condition(row[0] >> 5, value, f32::from_le_bytes(row[4..8].try_into().unwrap()))
}

fn selects(row: &[u8]) -> bool {
    holds_at(row, 1.0) == Some(true) && holds_at(row, 0.0) == Some(false)
}

enum Fold {
    Keep,
    Constant(bool),
}

/// What a TES4 row becomes on a package's list: a list only plays while its package runs, with no menu open.
fn fold(row: &[u8]) -> Fold {
    match function(row) {
        MENU_MODE => Fold::Constant(holds_at(row, 0.0).unwrap_or(false)),
        GET_CURRENT_AI_PACKAGE | GET_CURRENT_AI_PROCEDURE => Fold::Constant(true),
        GET_IS_USED_ITEM | GET_IS_USED_ITEM_TYPE => Fold::Constant(selects(row)),
        GET_SITTING | GET_SLEEPING if holds_at(row, 0.0) != Some(true) => Fold::Constant(false),
        f if TES4_SHARED_FUNCTIONS.binary_search_by_key(&f, |(id, _)| *id).is_ok() && translate_condition_function(Family::Fnv, f).is_some() => Fold::Keep,
        _ => Fold::Constant(false),
    }
}

/// One record's rows with the constants folded: OR groups are ANDed, so a group with a true row goes and one left
/// empty never holds (`None`).
fn folded_rows(rows: &[Vec<u8>]) -> Option<Vec<Vec<u8>>> {
    let mut out = Vec::new();
    let mut at = 0;
    while at < rows.len() {
        let end = (at..rows.len()).find(|&i| rows[i][0] & OR == 0).unwrap_or(rows.len() - 1);
        let group = &rows[at..=end];
        at = end + 1;
        if group.iter().any(|row| matches!(fold(row), Fold::Constant(true))) {
            continue;
        }
        let mut kept: Vec<Vec<u8>> = group.iter().filter(|row| matches!(fold(row), Fold::Keep)).cloned().collect();
        let last = kept.len().checked_sub(1)?;
        for (i, row) in kept.iter_mut().enumerate() {
            row[0] = row[0] & !OR | if i < last { OR } else { 0 };
        }
        out.extend(kept);
    }
    Some(out)
}

fn oblivion_rows(world: &World, raw: u32) -> Vec<Vec<Vec<u8>>> {
    let (mut out, mut next, mut seen) = (Vec::new(), raw, rustc_hash::FxHashSet::default());
    while next != 0 && seen.insert(next) {
        let Some(rec) = world.source.read(next).filter(|rec| rec.sig == *b"IDLE") else { break };
        out.push(rec.subs.iter().filter(|s| matches!(&s.sig, b"CTDA" | b"CTDT") && s.data.len() >= 20).map(|s| s.data.clone()).collect());
        next = rec.first(b"DATA").filter(|b| b.len() == 8).map_or(0, |b| u32_at(b, 0));
    }
    out.reverse();
    out
}

fn source_raw(world: &World, key: FormKey) -> Option<u32> {
    let name = world.names.name(key.plugin);
    let index = world.source.masters.iter().position(|master| master.eq_ignore_ascii_case(name)).unwrap_or(world.source.masters.len());
    Some((u32::try_from(index).ok()? << 24) | key.local)
}

/// The TES4 rows an Oblivion human idle keeps on a package's list (its ancestors' too: FO4's dynamic idle has no
/// parent); `None` when it can never play there.
pub fn oblivion_list_rows(world: &World, idle: FormKey) -> Option<Vec<Vec<u8>>> {
    let mut out = Vec::new();
    for rows in oblivion_rows(world, source_raw(world, idle)?) {
        out.extend(folded_rows(&rows)?);
    }
    Some(out)
}

fn oblivion_package_lists(world: &World) -> FxHashMap<FormKey, IdleList> {
    let source = &world.source;
    // What each package uses, by base and by reference: GetIsUsedItem names either.
    let mut users: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    for &pack in source.form_ids(b"PACK") {
        let Some(target) = source.read(pack).and_then(|rec| rec.first(b"PTDT").filter(|b| b.len() >= 8).map(|b| u32_at(b, 4))).filter(|raw| *raw != 0) else { continue };
        users.entry(target).or_default().push(pack);
        if let Some(base) = source.read(target).filter(|rec| rec.sig == *b"REFR").and_then(|rec| rec.first(b"NAME").map(|b| u32_at(b, 0))) {
            users.entry(base).or_default().push(pack);
        }
    }
    let mut out: FxHashMap<FormKey, IdleList> = FxHashMap::default();
    for &raw in source.form_ids(b"IDLE") {
        let Some(rec) = source.read(raw) else { continue };
        let model = zstring(rec.first(b"MODL").unwrap_or(&[])).replace('/', "\\").to_ascii_lowercase();
        let Some(idle) = raw_key(world, raw).filter(|_| model.starts_with(HUMAN_KF_ROOT) && model.ends_with(".kf")) else { continue };
        if oblivion_list_rows(world, idle).is_none() {
            continue;
        }
        let rows: Vec<Vec<u8>> = oblivion_rows(world, raw).into_iter().flatten().filter(|row| selects(row)).collect();
        let named = |wanted: u16| rows.iter().filter(move |row| function(row) == wanted).map(|row| u32_at(row, 12));
        let mut packs: Vec<u32> = named(GET_IS_CURRENT_PACKAGE).collect();
        if packs.is_empty() {
            packs = named(GET_IS_USED_ITEM).filter_map(|item| users.get(&item)).flatten().copied().collect();
        }
        if packs.is_empty() {
            packs = named(GET_IS_ID)
                .filter_map(|npc| source.read(npc))
                .flat_map(|npc| npc.subs.iter().filter(|s| s.sig == *b"PKID" && s.data.len() == 4).map(|s| u32_at(&s.data, 0)).collect::<Vec<_>>())
                .collect();
        }
        for pack in packs.into_iter().filter(|pack| source.read(*pack).is_some_and(|rec| rec.sig == *b"PACK")).filter_map(|pack| raw_key(world, pack)) {
            let idles = &mut out.entry(pack).or_default().idles;
            if !idles.contains(&idle) {
                idles.push(idle);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(op: u8, flags: u8, function: u16, value: f32) -> Vec<u8> {
        let mut row = vec![0; 24];
        row[0] = op << 5 | flags;
        row[4..8].copy_from_slice(&value.to_le_bytes());
        row[8..10].copy_from_slice(&function.to_le_bytes());
        row
    }

    #[test]
    fn oblivion_rows_fold_by_or_group() {
        // MenuMode == 0 always holds; (GetScriptVariable OR GetIsID) keeps the row FO4 has; GetSitting != 0 is out.
        let kept = folded_rows(&[row(0, 0, MENU_MODE, 0.0), row(0, OR, 53, 1.0), row(0, 0, GET_IS_ID, 1.0)]).unwrap();
        assert_eq!(kept, [row(0, 0, GET_IS_ID, 1.0)]);
        assert_eq!(folded_rows(&[row(0, OR, GET_IS_ID, 1.0), row(0, 0, GET_CURRENT_AI_PROCEDURE, 28.0), row(0, 0, GET_IS_ID, 1.0)]).unwrap().len(), 1);
        assert_eq!(folded_rows(&[row(0, 0, 53, 1.0)]), None);
        assert_eq!(folded_rows(&[row(2, 0, GET_SITTING, 0.0)]), None);
        assert_eq!(folded_rows(&[row(0, 0, GET_SITTING, 0.0)]).unwrap().len(), 1);
    }
}
