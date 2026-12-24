//! FO4 leveled actors and placed actors for Starfield.
//!
//! - LVLN: every FO4 list that reaches an admitted NPC_ ([`super::creature`], [`super::npc`]) directly,
//!   through a nested list or through a leveled NPC_, with its `LVLO` entries pruned to admitted
//!   targets; a list left empty is not admitted. Rebuilt on vanilla `LCharSpacer` (OBND, ODTY, LVLD
//!   f32, LVLM, LVLF u16, LLCT, LVLO*, FLLD); FO4 `LVLG`, `COED`, `LLKC` and the model drop.
//! - Leveled NPC_ (FO4 `LvlRaider*`: a `TPTA` whose Stats and Factions slots are one admitted actor):
//!   rebuilt on vanilla `LvlSpacer`, its `TPLT` and every set `TPTA` slot pointed at that target.
//!   FO4 ACHRs never place an LVLN directly; they place these.
//! - ACHR: [`trim_placed_actor`] keeps only the subrecords a vanilla Starfield ACHR carries; the
//!   `starfield_cells` phase places it like a REFR and drops links whose target did not convert.

use conv_core::plugin::{Rec, Sig};
use conv_rules_fo76::translate::fields::{put, take, Entry};
use conv_translate::driver::{Cand, Step};
use conv_translate::site::{FormKey, SiteKind};
use conv_translate::world::{Outcome, World};
use rustc_hash::{FxHashMap, FxHashSet};

use super::creature::{template, Rebuilt};

pub const SF_LIST: u32 = 0x27_BB7D;
pub const SF_LEVELED_NPC: u32 = 0x27_BB7B;
const FO4_TPTA_STATS: usize = 4;
const FO4_TPTA_FACTIONS: usize = 8;

/// The ACHR subrecords Starfield shares with FO4. Dropped: XEZN, XRGD/XRGB (FO4 rig pose), XLYR,
/// XAPD/XAPR, XOWN/XRNK, XIS2, XRFG, XMBR, XLKT, XACT, XLOC, XLTW, XPWR, XPRD/XPPA/INAM/PDTO/TNAM
/// (patrol), XCNT, XRDS, XHLT, XATP, XATR, XLRL, XWCN/XWCU, XPLK, XHTW, XFVC, XEMI, XIBS, ONAM, MNAM, XGLB.
/// The FO4 material swap `XMSP` becomes `XLMS` (the swap converts to an `LMSW`).
pub const ACHR_KEEP: &[&Sig] = &[b"EDID", b"VMAD", b"NAME", b"XLCM", b"XLCN", b"XLRT", b"XLKR", b"XESP", b"XLMS", b"XSCL", b"DATA"];

#[derive(Clone, Copy)]
enum Role {
    List,
    /// The source key of its FO4 `TPTA` Stats template.
    LeveledNpc(FormKey),
}

struct Admitted(Role);

fn u32_at(data: &[u8], off: usize) -> Option<u32> {
    Some(u32::from_le_bytes(data.get(off..off + 4)?.try_into().ok()?))
}

/// The `TPTA` Stats template of a leveled NPC_. The rebuild takes everything from the template,
/// factions included, so only an NPC_ that takes its factions from it too is the same kind of actor
/// (FO4 `EncMinutemen01Template` and `LvlForged` take only stats from raiders).
pub(super) fn leveled_stats(world: &World, rec: &Rec) -> Option<FormKey> {
    let slot = |off: usize| rec.first(b"TPTA").and_then(|d| u32_at(d, off)).and_then(|r| world.source_key(r));
    slot(FO4_TPTA_STATS).filter(|stats| slot(FO4_TPTA_FACTIONS) == Some(*stats))
}

/// The admitted actor bases (plain NPC_s, lists, leveled NPC_s) and the role of each list and leveled NPC_.
fn admitted(world: &World) -> (FxHashSet<FormKey>, FxHashMap<FormKey, Role>) {
    let source = &world.source;
    let mut admitted: FxHashSet<FormKey> = FxHashSet::default();
    let races = super::creature::admitted_races(world);
    let humans = super::npc::plain_humans(world);
    let mut leveled: Vec<(FormKey, FormKey)> = Vec::new();
    for raw in source.form_ids(b"NPC_") {
        let (Some(rec), Some(key)) = (source.read(*raw), world.source_key(*raw)) else { continue };
        let rnam = rec.first(b"RNAM").and_then(|d| u32_at(d, 0)).and_then(|r| world.source_key(r));
        if rnam.is_some_and(|race| races.contains(&race)) || humans.contains(&key) {
            admitted.insert(key);
        } else if let Some(stats) = leveled_stats(world, &rec) {
            leveled.push((key, stats));
        }
    }
    let lists: Vec<(FormKey, Vec<FormKey>)> = source
        .form_ids(b"LVLN")
        .iter()
        .filter_map(|raw| {
            let rec = source.read(*raw)?;
            let entries = rec.subs.iter().filter(|s| s.sig == *b"LVLO").filter_map(|s| world.source_key(u32_at(&s.data, 4)?)).collect();
            Some((world.source_key(*raw)?, entries))
        })
        .collect();
    let mut roles = FxHashMap::default();
    loop {
        let before = roles.len();
        for (key, entries) in &lists {
            if !roles.contains_key(key) && entries.iter().any(|e| admitted.contains(e)) {
                roles.insert(*key, Role::List);
                admitted.insert(*key);
            }
        }
        for (key, stats) in &leveled {
            if !roles.contains_key(key) && admitted.contains(stats) {
                roles.insert(*key, Role::LeveledNpc(*stats));
                admitted.insert(*key);
            }
        }
        if roles.len() == before {
            return (admitted, roles);
        }
    }
}

/// The `admit` and `post` steps; none when no list reaches an admitted NPC_.
pub fn hooks(world: &World) -> Option<(Step, Step)> {
    let (admitted, roles) = admitted(world);
    if roles.is_empty() {
        return None;
    }
    let admit: Step = Box::new(move |w: &World, c: &mut Cand| {
        let Some(role) = roles.get(&c.source) else { return Outcome::KEEP };
        c.ignore_skip = true;
        // Before the mapper walk, on source keys. `LVLO` and `TPTA` are raw `struct:` bytes the walk
        // never sees, so each FormID it must remap gets a site here.
        let mut entries = take(c);
        match role {
            Role::List => entries.retain_mut(|e| {
                if !e.is(b"LVLO") {
                    return true;
                }
                let Some(key) = u32_at(&e.data, 4).and_then(|raw| w.source_key(raw)).filter(|k| admitted.contains(k)) else { return false };
                e.sites = vec![(4, SiteKind::FormRef(key))];
                true
            }),
            Role::LeveledNpc(stats) => {
                entries.retain(|e| !e.is(b"TPLT"));
                entries.push(Entry::fk(b"TPLT", *stats));
            }
        }
        put(c, entries);
        c.notes.push(Box::new(Admitted(*role)));
        Outcome::KEEP
    });
    Some((admit, Box::new(rebuild)))
}

fn rebuild(world: &World, c: &mut Cand) -> Outcome {
    let Some(Admitted(role)) = c.note::<Admitted>() else { return Outcome::KEEP };
    let role = *role;
    let local = match role {
        Role::List => SF_LIST,
        Role::LeveledNpc(_) => SF_LEVELED_NPC,
    };
    let Some(tpl) = template(world, local) else {
        return Outcome::drop("actor_template_missing", format!("Starfield.esm {local:06X} is not master 0"));
    };
    let fo4 = take(c);
    let out = match role {
        Role::List => list(&fo4, &tpl),
        Role::LeveledNpc(_) => {
            let Some(SiteKind::FormRef(target)) = fo4.iter().find(|e| e.is(b"TPLT")).and_then(|e| e.sites.first()).map(|(_, s)| s.clone()) else {
                return Outcome::drop("leveled_npc_template_missing", "admit set no TPLT");
            };
            leveled_npc(&fo4, &tpl, target)
        }
    };
    c.rec.flags = tpl.flags;
    c.rec.form_version = tpl.form_version;
    c.rec.version2 = tpl.version2;
    c.unresolved.clear();
    put(c, out);
    c.reports.push(Box::new(Rebuilt(c.rec.clone())));
    Outcome::KEEP
}

/// FO4 EDID + the template list's layout around the FO4 chance, flags and (pruned) entries.
pub(super) fn list(fo4: &[Entry], tpl: &Rec) -> Vec<Entry> {
    let byte = |sig: &Sig| fo4.iter().find(|e| e.is(sig)).and_then(|e| e.data.first().copied()).unwrap_or(0);
    let entries: Vec<Entry> = fo4.iter().filter(|e| e.is(b"LVLO")).cloned().collect();
    let mut out: Vec<Entry> = fo4.iter().filter(|e| e.is(b"EDID")).cloned().collect();
    let mut placed = false;
    for s in tpl.subs.iter().filter(|s| s.sig != *b"EDID") {
        match &s.sig {
            b"LVLD" => out.push(Entry::bytes(b"LVLD", &f32::from(byte(b"LVLD")).to_le_bytes())),
            b"LVLM" => out.push(Entry::bytes(b"LVLM", &[byte(b"LVLM")])),
            b"LVLF" => out.push(Entry::bytes(b"LVLF", &u16::from(byte(b"LVLF")).to_le_bytes())),
            b"LLCT" => out.push(Entry::bytes(b"LLCT", &[entries.len() as u8])),
            b"LVLO" if !placed => {
                placed = true;
                out.extend(entries.iter().cloned());
            }
            b"LVLO" => {}
            sig => out.push(Entry::bytes(sig, &s.data)),
        }
    }
    out
}

/// FO4 EDID/FULL + the template leveled NPC_ with `TPLT` and every set `TPTA` slot on `target`.
fn leveled_npc(fo4: &[Entry], tpl: &Rec, target: FormKey) -> Vec<Entry> {
    let mut out: Vec<Entry> = fo4.iter().filter(|e| e.is(b"EDID")).cloned().collect();
    for s in tpl.subs.iter().filter(|s| s.sig != *b"EDID") {
        out.push(match &s.sig {
            b"TPLT" => Entry::fk(b"TPLT", target),
            b"TPTA" => {
                let mut e = Entry::bytes(b"TPTA", &s.data);
                for off in (0..e.data.len() / 4 * 4).step_by(4).filter(|off| u32_at(&s.data, *off) != Some(0)) {
                    e.data[off..off + 4].copy_from_slice(&target.local.to_le_bytes());
                    e.sites.push((off as u32, SiteKind::FormRef(target)));
                }
                e
            }
            sig => Entry::bytes(sig, &s.data),
        });
    }
    // Vanilla NPC_ order puts FULL after CNAM.
    if let Some(full) = fo4.iter().find(|e| e.is(b"FULL")) {
        out.retain(|e| !e.is(b"FULL"));
        let at = out.iter().position(|e| e.is(b"CNAM")).map_or(1.min(out.len()), |p| p + 1);
        out.insert(at, full.clone());
    }
    out
}

pub fn trim_placed_actor(c: &mut Cand) {
    let mut entries = take(c);
    for e in entries.iter_mut().filter(|e| e.is(b"XMSP")) {
        e.sig = *b"XLMS";
    }
    entries.retain(|e| ACHR_KEEP.contains(&&e.sig));
    put(c, entries);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_takes_the_starfield_layout_around_the_fo4_entries() {
        let key = FormKey { plugin: 1, local: 0x80A };
        let lvlo = |level: u16| {
            let mut d = vec![0u8; 12];
            d[..2].copy_from_slice(&level.to_le_bytes());
            d[4..8].copy_from_slice(&key.local.to_le_bytes());
            Entry { sites: vec![(4, SiteKind::FormRef(key))], ..Entry::bytes(b"LVLO", &d) }
        };
        let fo4 = vec![Entry::str(b"EDID", "LCharRaider"), Entry::bytes(b"LVLD", &[25]), Entry::bytes(b"LVLF", &[3]), Entry::bytes(b"LLCT", &[2]), lvlo(1), Entry::bytes(b"COED", &[0; 12]), lvlo(5), Entry::bytes(b"LLKC", &[0; 8])];
        let sub = |sig: &Sig, data: &[u8]| conv_core::plugin::Sub { sig: *sig, data: data.to_vec() };
        let tpl = Rec {
            sig: *b"LVLN",
            form_id: SF_LIST,
            flags: 0,
            version_control: 0,
            form_version: 581,
            version2: 4,
            subs: vec![sub(b"OBND", &[0; 12]), sub(b"ODTY", &[0; 4]), sub(b"LVLD", &[0; 4]), sub(b"LVLM", &[0]), sub(b"LVLF", &[0; 2]), sub(b"LLCT", &[1]), sub(b"LVLO", &[9; 12]), sub(b"FLLD", &[1, 0, 0, 0])],
        };
        let out = list(&fo4, &tpl);
        let sigs: Vec<&str> = out.iter().map(|e| std::str::from_utf8(&e.sig).unwrap()).collect();
        assert_eq!(sigs, ["EDID", "OBND", "ODTY", "LVLD", "LVLM", "LVLF", "LLCT", "LVLO", "LVLO", "FLLD"]);
        assert_eq!(out[3].data, 25f32.to_le_bytes());
        assert_eq!(out[5].data, [3, 0]);
        assert_eq!(out[6].data, [2]);
        assert_eq!(out[7].sites, vec![(4, SiteKind::FormRef(key))]);
        assert_eq!(out[8].data[..2], 5u16.to_le_bytes());
    }
}
