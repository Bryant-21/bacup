//! What FO4 actors do: packages (`PACK`), factions (`FACT`) and the behaviour an `NPC_` takes from its FO4 record.
//!
//! Starfield keeps FO4's package layout, its vanilla templates and their FormIDs, with every distance in metres instead
//! of game units and a few more inputs. A template both games have maps to Starfield's ([`seed_shared_templates`]); a
//! package on one gets Starfield's inputs, FO4's own templates convert as they are.

use conv_core::plugin::{Plugin, Rec};
use conv_rules_fo76::translate::fields::{edit, Entry};
use conv_translate::default::Kind;
use conv_translate::driver::{Cand, Step};
use conv_translate::site::{FormKey, SiteKind};
use conv_translate::world::{Outcome, World};
use rustc_hash::FxHashMap;

use super::actor::leveled_stats;
use super::relayout::{fitted, link_at, FO4_TO_SF_SPATIAL};
use super::vmad::converted_object;
use crate::translate::packages::SHARED_GENERAL_FLAGS;
use crate::translate::seed::{LIMB_CONDITIONS, SHARED_ENGINE_REFERENCES};
use crate::translate::util::warning;

pub const INPUTS_DROPPED: &str = "fo4_package_inputs_dropped";
const TEMPLATE: u8 = 19;

fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(data.get(at..at + 4)?.try_into().ok()?))
}

fn text(data: &[u8]) -> &[u8] {
    data.split(|b| *b == 0).next().unwrap_or_default()
}

fn position(rec: &Rec, sig: &[u8; 4]) -> Option<usize> {
    rec.subs.iter().position(|s| s.sig == *sig)
}

fn is_template(rec: &Rec) -> bool {
    rec.first(b"PKDT").and_then(|d| d.get(4)) == Some(&TEMPLATE)
}

fn starfield(world: &World) -> Option<&Plugin> {
    world.masters.iter().map(|m| &**m).find(|m| m.name.eq_ignore_ascii_case("Starfield.esm"))
}

/// The Starfield template with the FO4 one's id and EditorID.
fn shared(world: &World, fo4: &Rec, local: u32) -> Option<Rec> {
    let rec = starfield(world)?.read(local).filter(|r| r.sig == *b"PACK" && is_template(r))?;
    let same = |r: &Rec| r.first(b"EDID").map(|e| text(e).to_ascii_lowercase());
    // Starfield renamed the vertibird's orbit.
    (same(&rec) == same(fo4) || same(&rec).as_deref() == Some(b"orbit".as_slice())).then_some(rec)
}

/// Record types whose FO4 records Starfield still has, under the same FormID and EditorID.
const SHARED: [&[u8; 4]; 7] = [b"AVIF", b"CLAS", b"CSTY", b"EQUP", b"FACT", b"KYWD", b"LCRT"];
/// The engine's own actor values: same id, and what Starfield renamed (action points are oxygen, radiation is
/// environmental damage) does the same job.
const ENGINE_ACTOR_VALUES: std::ops::RangeInclusive<u32> = 0x2BC..=0x384;

/// Maps the FO4 records and engine forms Starfield still has to Starfield's. Returns the count.
pub fn seed_shared_records(world: &mut World) -> usize {
    let (Some(plugin), Some(fo4)) = (world.names.get("Starfield.esm"), world.names.get("Fallout4.esm")) else { return 0 };
    let Some(starfield) = starfield(world) else { return 0 };
    let name = |r: &Rec| r.first(b"EDID").map(|e| text(e).to_ascii_lowercase());
    let mut pairs: Vec<(FormKey, u32)> = SHARED
        .iter()
        .flat_map(|sig| world.source.form_ids(sig))
        .filter_map(|raw| {
            let (key, rec) = (world.source_key(*raw)?, world.source.read(*raw)?);
            starfield.read(key.local).filter(|sf| sf.sig == rec.sig && name(sf) == name(&rec)).map(|_| (key, key.local))
        })
        .collect();
    let limbs = LIMB_CONDITIONS.iter().map(|&(starfield, fo4)| (fo4, starfield));
    let engine = ENGINE_ACTOR_VALUES.filter(|id| !LIMB_CONDITIONS.iter().any(|(_, fo4)| fo4 == id)).chain(SHARED_ENGINE_REFERENCES.iter().copied()).map(|id| (id, id)).chain(limbs);
    pairs.extend(engine.filter(|(id, _)| world.source.read(*id).is_none()).map(|(id, target)| (FormKey { plugin: fo4, local: id }, target)));
    let count = pairs.len();
    for (key, local) in pairs {
        world.mapper.entry(key).or_insert(FormKey { plugin, local });
    }
    count
}

/// Maps the FO4 package templates Starfield still has to Starfield's. Returns the count.
pub fn seed_shared_templates(world: &mut World) -> usize {
    let Some(plugin) = world.names.get("Starfield.esm") else { return 0 };
    let pairs: Vec<(FormKey, FormKey)> = world
        .source
        .form_ids(b"PACK")
        .iter()
        .filter_map(|raw| {
            let key = world.source_key(*raw)?;
            let rec = world.source.read(*raw).filter(is_template)?;
            shared(world, &rec, key.local).map(|_| (key, FormKey { plugin, local: key.local }))
        })
        .collect();
    let count = pairs.len();
    world.mapper.extend(pairs);
    count
}

#[derive(Default)]
struct Template {
    /// Input id → its FO4 name.
    names: FxHashMap<u8, Vec<u8>>,
    /// Starfield's own inputs, in its order: id, type and value.
    starfield: Option<Vec<(u8, Vec<u8>, Option<Vec<u8>>)>>,
}

/// The input names after a template's procedure tree: `UNAM` id, `BNAM` name.
fn input_names(rec: &Rec) -> FxHashMap<u8, Vec<u8>> {
    let tree = position(rec, b"XNAM").unwrap_or(rec.subs.len());
    let mut id = None;
    let mut names = FxHashMap::default();
    for sub in &rec.subs[tree..] {
        match &sub.sig {
            b"UNAM" => id = sub.data.first().copied(),
            b"BNAM" => names.extend(id.map(|id| (id, text(&sub.data).to_vec()))),
            _ => {}
        }
    }
    names
}

fn inputs(rec: &Rec) -> Vec<(u8, Vec<u8>, Option<Vec<u8>>)> {
    let (Some(start), Some(end)) = (position(rec, b"PKCU"), position(rec, b"XNAM")) else { return Vec::new() };
    let mut values: Vec<(Vec<u8>, Option<Vec<u8>>)> = Vec::new();
    let mut ids = Vec::new();
    for sub in &rec.subs[start + 1..end.max(start + 1)] {
        match &sub.sig {
            b"ANAM" => values.push((text(&sub.data).to_vec(), None)),
            b"UNAM" => ids.extend(sub.data.first()),
            b"CNAM" => {
                if let Some(value) = values.last_mut() {
                    value.1 = Some(sub.data.clone());
                }
            }
            _ => {}
        }
    }
    ids.into_iter().zip(values).map(|(id, (kind, value))| (id, kind, value)).collect()
}

/// Whether a float input is a length: the names Bethesda converted to metres in the templates both games have.
fn is_length(name: &[u8]) -> bool {
    let name = String::from_utf8_lossy(name).to_ascii_lowercase();
    ["radius", "dist", "amp", "wave", "offset", "height", "wander", "elevator follow"].iter().any(|w| name.contains(w)) || !name.is_empty() && name.trim_start_matches("float_").bytes().all(|b| b.is_ascii_digit())
}

fn metres(data: &mut [u8], value: f32) {
    data[..4].copy_from_slice(&(value * FO4_TO_SF_SPATIAL).to_le_bytes());
}

/// `PLDT` and `PLVD`: the radius is an integer in game units in FO4, a float in metres in Starfield.
fn location_radius(e: &mut Entry) {
    if let Some(raw) = e.data.get_mut(8..12) {
        let units = i32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]);
        metres(raw, units as f32);
    }
}

/// `pre`: packages and factions in Starfield's layout.
pub fn steps(world: &World) -> [Step; 2] {
    let templates: FxHashMap<FormKey, Template> = world
        .source
        .form_ids(b"PACK")
        .iter()
        .filter_map(|raw| {
            let key = world.source_key(*raw)?;
            let rec = world.source.read(*raw).filter(is_template)?;
            Some((key, Template { names: input_names(&rec), starfield: shared(world, &rec, key.local).map(|sf| inputs(&sf)) }))
        })
        .collect();
    let package = move |world: &World, c: &mut Cand| {
        if c.source_sig != *b"PACK" {
            return Outcome::KEEP;
        }
        let used = c.rec.position(b"PKCU").and_then(|at| {
            let site = c.rec.sites_in(at).find_map(|s| if let SiteKind::FormRef(key) = &s.kind { Some(*key) } else { None });
            site.or_else(|| world.source_key(u32_at(&c.rec.subs[at].data, 4)?))
        });
        let template = templates.get(&c.source).or_else(|| templates.get(&used?));
        let dropped = edit(c, |entries| package(entries, template));
        if dropped == 0 {
            return Outcome::KEEP;
        }
        Outcome { warnings: vec![warning(&format!("{INPUTS_DROPPED}:{dropped}"))], ..Outcome::KEEP }
    };
    [Box::new(package), Box::new(faction)]
}

/// Returns the inputs Starfield's template no longer has.
fn package(entries: &mut Vec<Entry>, template: Option<&Template>) -> usize {
    // FO4's idles play FO4 behaviours.
    entries.retain(|e| !matches!(&e.sig, b"IDLF" | b"IDLC" | b"IDLT" | b"IDLA"));
    for e in entries.iter_mut() {
        match &e.sig {
            b"PKDT" => {
                if let Some(flags) = u32_at(&e.data, 0) {
                    e.data[..4].copy_from_slice(&(flags & SHARED_GENERAL_FLAGS).to_le_bytes());
                }
            }
            b"PLDT" => {
                location_radius(e);
                e.data.resize(16, 0);
            }
            b"PNAM" if text(&e.data) == b"Headtrack" => *e = Entry::str(b"PNAM", "HeadTrack"),
            _ => {}
        }
    }
    let dropped = package_inputs(entries, template);
    // Starfield's layouts of these signatures depend on where they stand, so the bytes are written as they are.
    for e in entries.iter_mut().filter(|e| matches!(&e.sig, b"UNAM" | b"XNAM" | b"PLDT" | b"CNAM")) {
        e.kind = Kind::Fitted;
    }
    dropped
}

fn package_inputs(entries: &mut Vec<Entry>, template: Option<&Template>) -> usize {
    let Some(start) = entries.iter().position(|e| e.is(b"PKCU")).map(|at| at + 1) else { return 0 };
    let end = entries[start..].iter().position(|e| e.is(b"XNAM")).map_or(entries.len(), |at| start + at);
    let mut values: Vec<Vec<Entry>> = Vec::new();
    let mut ids: Vec<Entry> = Vec::new();
    for e in entries.drain(start..end) {
        match (&e.sig, values.last_mut()) {
            (b"UNAM", _) => ids.push(e),
            (b"ANAM", _) => values.push(vec![e]),
            (_, Some(value)) => value.push(e),
            _ => {}
        }
    }
    let mut pairs: Vec<(Vec<Entry>, u8)> = values.into_iter().zip(ids.iter().filter_map(|e| e.data.first().copied())).collect();
    let mut dropped = 0;
    if let Some(template) = template {
        for (value, id) in &mut pairs {
            let length = text(&value[0].data) == b"Float" && template.names.get(id).is_some_and(|name| is_length(name));
            if let Some(e) = value.iter_mut().find(|e| length && e.is(b"CNAM") && e.data.len() == 4) {
                let units = f32::from_le_bytes([e.data[0], e.data[1], e.data[2], e.data[3]]);
                metres(&mut e.data, units);
            }
        }
        if let Some(starfield) = &template.starfield {
            let before = pairs.len();
            pairs.retain(|(value, id)| starfield.iter().any(|(sf, kind, _)| sf == id && kind == text(&value[0].data)));
            dropped = before - pairs.len();
            for (id, kind, value) in starfield {
                if matches!(kind.as_slice(), b"Bool" | b"Int" | b"Float") && !pairs.iter().any(|(_, have)| have == id) {
                    let kind = Entry::str(b"ANAM", &String::from_utf8_lossy(kind));
                    pairs.push((std::iter::once(kind).chain(value.iter().map(|v| fitted(b"CNAM", v.clone()))).collect(), *id));
                }
            }
        }
    }
    if let Some(count) = entries[start - 1].data.get_mut(..4) {
        count.copy_from_slice(&(pairs.len() as u32).to_le_bytes());
    }
    let ids: Vec<Entry> = pairs.iter().map(|(_, id)| Entry::bytes(b"UNAM", &[*id])).collect();
    entries.splice(start..start, pairs.into_iter().flat_map(|(value, _)| value).chain(ids));
    dropped
}

const SF_CRVA_LEN: usize = 24;

fn faction(world: &World, c: &mut Cand) -> Outcome {
    if c.source_sig == *b"FACT" {
        edit(c, |entries| {
            for e in entries {
                match &e.sig {
                    // Starfield adds a smuggling multiplier, which its own factions leave 0.
                    b"CRVA" => {
                        e.data.resize(SF_CRVA_LEN, 0);
                        *e = fitted(b"CRVA", std::mem::take(&mut e.data));
                    }
                    b"PLVD" => location_radius(e),
                    b"XNAM" => link_at(world, e, 0),
                    // Vendor radius: two bytes of units and two unused become a float.
                    b"VENV" if e.data.len() == 12 => {
                        let units = u16::from_le_bytes([e.data[4], e.data[5]]);
                        metres(&mut e.data[4..8], f32::from(units));
                    }
                    _ => {}
                }
            }
        });
    }
    Outcome::KEEP
}

/// `ACBS` use-template flags, and the `TPTA` slot each reads.
const TRAITS: usize = 0;
const FACTIONS: usize = 2;
const AI_DATA: usize = 4;
const AI_PACKAGES: usize = 5;
/// `ACBS`: essential, unique, protected.
const STORY_FLAGS: u32 = 0x2 | 0x20 | 0x800;

/// The NPC_ `rec` takes the data of `slot` from, itself when it uses no template for it.
pub(super) fn provider(world: &World, mut rec: Rec, slot: usize) -> Rec {
    for _ in 0..8 {
        let uses = rec.first(b"ACBS").and_then(|d| d.get(14..16)).is_some_and(|d| u16::from_le_bytes([d[0], d[1]]) >> slot & 1 == 1);
        if !uses {
            break;
        }
        let slotted = rec.first(b"TPTA").and_then(|d| u32_at(d, slot * 4)).filter(|id| *id != 0);
        let mut next = slotted.or_else(|| rec.first(b"TPLT").and_then(|d| u32_at(d, 0))).and_then(|raw| world.source.read(raw));
        while let Some(list) = next.as_ref().filter(|r| r.sig == *b"LVLN") {
            next = list.first(b"LVLO").and_then(|d| u32_at(d, 4)).and_then(|raw| world.source.read(raw));
        }
        let Some(next) = next.filter(|r| r.sig == *b"NPC_") else { break };
        rec = next;
    }
    rec
}

/// `post`, after the rebuild on a Starfield actor: the FO4 voice, factions, crime faction, AI data, packages and story flags.
/// A leveled NPC_ takes all of it from the actor it points at.
pub fn actor(world: &World, c: &mut Cand) -> Outcome {
    if c.source_sig != *b"NPC_" || world.names.name(c.source.plugin) != world.source.name {
        return Outcome::KEEP;
    }
    let Some(own) = world.source.read(world.source.own_index() << 24 | c.source.local) else { return Outcome::KEEP };
    if leveled_stats(world, &own).is_some() {
        return Outcome::KEEP;
    }
    let link = |data: &[u8]| u32_at(data, 0).and_then(|raw| converted_object(world, raw));
    let factions = provider(world, own.clone(), FACTIONS);
    let ranks: Vec<Entry> = factions.subs.iter().filter(|s| s.sig == *b"SNAM").filter_map(|s| {
        let faction = link(&s.data)?;
        let data = [&faction.local.to_le_bytes()[..], s.data.get(4..5).unwrap_or(&[0])].concat();
        Some(Entry { sites: vec![(0, SiteKind::FormRef(faction))], ..fitted(b"SNAM", data) })
    }).collect();
    let voice = provider(world, own.clone(), TRAITS).first(b"VTCK").and_then(link).map(|key| Entry::fk(b"VTCK", key));
    let crime = factions.first(b"CRIF").and_then(link).map(|key| Entry::fk(b"CRIF", key));
    let ai = provider(world, own.clone(), AI_DATA).first(b"AIDT").and_then(|d| d.get(..6)).map(<[u8]>::to_vec);
    let packages: Vec<Entry> = provider(world, own.clone(), AI_PACKAGES).subs.iter().filter(|s| s.sig == *b"PKID").filter_map(|s| Some(Entry::fk(b"PKID", link(&s.data)?))).collect();
    let story = own.first(b"ACBS").and_then(|d| u32_at(d, 0)).unwrap_or(0) & STORY_FLAGS;
    edit(c, |entries| {
        entries.retain(|e| !matches!(&e.sig, b"SNAM" | b"CRIF" | b"PKID"));
        let after = |entries: &[Entry], sigs: &[&[u8; 4]]| entries.iter().rposition(|e| sigs.contains(&&e.sig)).map_or(entries.len(), |at| at + 1);
        for e in entries.iter_mut() {
            match &e.sig {
                b"ACBS" if e.data.len() >= 16 => {
                    let flags = u32_at(&e.data, 0).unwrap_or(0) & !STORY_FLAGS | story;
                    e.data[..4].copy_from_slice(&flags.to_le_bytes());
                    let own = u16::from_le_bytes([e.data[14], e.data[15]]) & !(1 << FACTIONS | 1 << AI_DATA | 1 << AI_PACKAGES);
                    e.data[14..16].copy_from_slice(&own.to_le_bytes());
                }
                b"AIDT" => {
                    if let (Some(to), Some(from)) = (e.data.get_mut(..6), &ai) {
                        to.copy_from_slice(from);
                    }
                }
                _ => {}
            }
        }
        let at = after(entries, &[b"DOFT", b"SOFT", b"DPLT"]);
        entries.splice(at..at, crime);
        let at = after(entries, &[b"AIDT"]);
        entries.splice(at..at, packages);
        let at = after(entries, &[b"ACBS"]);
        entries.splice(at..at, ranks);
        if let Some(voice) = voice {
            entries.retain(|e| !e.is(b"VTCK"));
            let at = after(entries, &[b"ACBS", b"SNAM", b"INAM"]);
            entries.insert(at, voice);
        }
    });
    Outcome::KEEP
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_package_takes_starfields_inputs_with_its_distances_in_metres() {
        let f = |v: f32| v.to_le_bytes().to_vec();
        let template = Template {
            names: [(1, b"Patrol Radius".to_vec()), (2, b"Default Wait Time".to_vec())].into_iter().collect(),
            starfield: Some(vec![(1, b"Float".to_vec(), Some(f(2.0))), (2, b"Float".to_vec(), Some(f(0.0))), (8, b"Bool".to_vec(), Some(vec![1]))]),
        };
        let plain = |sig: &[u8; 4], data: &[u8]| Entry::bytes(sig, data);
        let mut pack = vec![plain(b"PKDT", &0x2000_0004u32.to_le_bytes()), plain(b"PKCU", &[4, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0])];
        for value in [Some(f(699.9125)), Some(f(30.0)), None] {
            pack.push(Entry::str(b"ANAM", if value.is_some() { "Float" } else { "Topic" }));
            pack.extend(value.map(|v| plain(b"CNAM", &v)));
        }
        pack.extend([1u8, 2, 0].map(|id| plain(b"UNAM", &[id])));
        pack.push(plain(b"XNAM", &[9]));
        assert_eq!(package(&mut pack, Some(&template)), 1, "the topic input is FO4's");
        let sigs: Vec<_> = pack.iter().map(|e| std::str::from_utf8(&e.sig).unwrap()).collect();
        assert_eq!(sigs, ["PKDT", "PKCU", "ANAM", "CNAM", "ANAM", "CNAM", "ANAM", "CNAM", "UNAM", "UNAM", "UNAM", "XNAM"]);
        assert_eq!((pack[0].data.as_slice(), pack[1].data[0]), (4u32.to_le_bytes().as_slice(), 3));
        assert!((f32::from_le_bytes(pack[3].data[..].try_into().unwrap()) - 10.0).abs() < 1e-3);
        assert_eq!((pack[5].data.clone(), pack[7].data.clone()), (f(30.0), vec![1]));
        assert_eq!(pack[8..11].iter().map(|e| e.data[0]).collect::<Vec<_>>(), [1, 2, 8]);
    }
}
