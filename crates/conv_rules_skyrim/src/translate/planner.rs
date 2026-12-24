//! The runtime-component preflight (on the decoded source records, before pass P) and the admit gate it feeds:
//! unsupported runtime components drop, supported quest-runtime components defer to the projection pipeline.

use conv_core::error::ConversionError;
use std::collections::{BTreeSet, VecDeque};

use conv_core::plugin::Sig;
use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};

use conv_translate::default::{Decoder, Kind};
use conv_translate::driver::Cand;
use conv_translate::site::{FormKey, SiteKind};
use conv_translate::world::{Outcome, World};

pub const MANAGED: [&Sig; 36] = [
    b"ACHR", b"AMMO", b"ARMA", b"ARMO", b"BPTD", b"CLFM", b"CSTY", b"DIAL", b"DLBR", b"DLVW", b"ENCH", b"EYES", b"FURN", b"HDPT", b"INFO", b"LSCR", b"LVLN", b"MGEF", b"MOVT", b"MUSC",
    b"MUST", b"NPC_", b"PACK", b"PERK", b"PROJ", b"QUST", b"RACE", b"SCEN", b"SCRL", b"SHOU", b"SMBN", b"SMEN", b"SMQN", b"SPEL", b"VTYP", b"WEAP",
];

pub fn is_managed(sig: &Sig) -> bool {
    MANAGED.contains(&sig)
}

pub fn is_mandatory_actor(sig: &Sig) -> bool {
    matches!(sig, b"RACE" | b"NPC_" | b"ACHR")
}

fn is_quest_runtime(sig: &Sig) -> bool {
    matches!(sig, b"QUST" | b"SMBN" | b"SMEN" | b"SMQN" | b"DLVW" | b"DLBR" | b"DIAL" | b"INFO" | b"SCEN" | b"PACK")
}

/// Quest-runtime records (quests, Story Manager nodes, dialogue, scenes, packages) have no drop reason: they
/// translate through the generic map with the Skyrim pre hook's condition, VMAD-fragment and response lowering.
fn drop_reason(sig: &Sig) -> Option<&'static str> {
    Some(match sig {
        b"VTYP" | b"NPC_" | b"ACHR" | b"RACE" => "actor requires a supported target-native humanoid and placement plan",
        _ => return None,
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Disposition {
    pub component_ids: Vec<String>,
    pub supported: bool,
    pub reason: Option<String>,
}

#[derive(Debug, Default)]
pub struct Plan {
    pub by_record: FxHashMap<FormKey, Disposition>,
    /// Signatures the run translates despite `skip_records`: the pair map's own list by default, widened by
    /// `--exclude-record`.
    pub skip: FxHashSet<Sig>,
}

/// A planned record: managed, and a mandatory actor or not skipped.
pub fn planned(skip: &FxHashSet<Sig>, sig: &Sig) -> bool {
    is_managed(sig) && (is_mandatory_actor(sig) || !skip.contains(sig))
}

struct Node {
    sig: Sig,
    key: FormKey,
    refs: Vec<(Sig, Kind, Vec<FormKey>)>,
}

fn exact_key(n: &Node, sig: &Sig) -> Option<FormKey> {
    // Single-FormID subrecords only (lists and structs are other values).
    let mut it = n.refs.iter().filter(|(s, k, _)| s == sig && *k == Kind::FormId).filter_map(|(_, _, keys)| keys.first().copied());
    let first = it.next()?;
    it.next().is_none().then_some(first)
}

fn render(world: &World, key: FormKey) -> String {
    format!("{:06X}@{}", key.local, world.names.name(key.plugin))
}

fn sort_key(world: &World, key: FormKey) -> (String, u32) {
    (world.names.name(key.plugin).to_ascii_lowercase(), key.local)
}

/// The preflight over every planned record of the source. `widen_vtyp` (a listed delta) takes VTYP off the
/// unsupported list: the record is FO4's (EDID + the same u8 DNAM flags), and no planned record depends on one, so
/// each VTYP is its own component.
pub fn plan(world: &World, decoder: &Decoder, skip: FxHashSet<Sig>, widen_vtyp: bool) -> Result<Plan, ConversionError> {
    let raws: Vec<u32> = MANAGED.iter().filter(|s| planned(&skip, s)).flat_map(|s| world.source.form_ids(s).iter().copied()).collect();
    let nodes: Vec<Node> = raws
        .par_iter()
        .filter_map(|&raw| {
            let rec = world.source.read(raw)?;
            let key = world.source_key(raw)?;
            let d = decoder.decode(world, &rec);
            let refs: Vec<(Sig, Kind, Vec<FormKey>)> = d
                .trec
                .subs
                .iter()
                .zip(&d.kinds)
                .enumerate()
                .map(|(j, (s, kind))| {
                    let keys = d.trec.sites_in(j).filter_map(|site| match site.kind {
                        SiteKind::FormRef(k) if k.local != 0 => Some(k),
                        _ => None,
                    });
                    (s.sig, *kind, keys.collect())
                })
                .collect();
            Some(Node { sig: rec.sig, key, refs })
        })
        .collect();
    let mut by_local: FxHashMap<u32, usize> = FxHashMap::default();
    for (i, n) in nodes.iter().enumerate() {
        if by_local.insert(n.key.local, i).is_some() {
            return Err(ConversionError::Conflict(format!("Skyrim runtime component preflight has duplicate local FormID {:06X}", n.key.local)));
        }
    }
    // INFO → DIAL: the innermost topic-children group (type 7) of each INFO.
    let mut owned: FxHashMap<FormKey, FxHashSet<FormKey>> = FxHashMap::default();
    let mut referenced: FxHashSet<FormKey> = FxHashSet::default();
    for (&raw, n) in raws.iter().zip(&nodes) {
        if n.sig != *b"INFO" {
            continue;
        }
        let Some(group) = world.source.group_path(raw).iter().rev().find(|g| g.kind == 7) else { continue };
        let dial = u32::from_le_bytes(group.label) & 0x00FF_FFFF;
        if let Some(&p) = by_local.get(&dial)
            && nodes[p].sig == *b"DIAL"
        {
            owned.entry(nodes[p].key).or_default().insert(n.key);
            referenced.insert(n.key);
        }
    }
    let at: FxHashMap<FormKey, usize> = nodes.iter().enumerate().map(|(i, n)| (n.key, i)).collect();
    let races: FxHashSet<FormKey> = nodes.iter().filter(|n| n.sig == *b"RACE").map(|n| n.key).collect();
    // A mod's NPC on a base-game race, or its placement of a base-game NPC: the record is in a master, and the run's
    // seed maps it onto the converted base.
    let seeded = |k: FormKey| world.mapper.get(&k).is_some_and(|t| t.local != 0);
    // Seeded onto null (the base has no counterpart), the actor is unsupported and drops; so does a placement of it.
    let unsupported = |n: &Node, k: FormKey| world.mapper.contains_key(&k) || (n.sig == *b"ACHR" && at.get(&k).is_some_and(|&i| nodes[i].sig == *b"NPC_"));
    let npcs: FxHashSet<FormKey> = nodes.iter().filter(|n| n.sig == *b"NPC_" && exact_key(n, b"RNAM").is_some_and(|r| races.contains(&r) || seeded(r))).map(|n| n.key).collect();
    let actors: FxHashSet<FormKey> = nodes.iter().filter(|n| n.sig == *b"ACHR" && exact_key(n, b"NAME").is_some_and(|r| npcs.contains(&r) || seeded(r))).map(|n| n.key).collect();
    for n in &nodes {
        let (dep, ok, expected) = match &n.sig {
            b"NPC_" => (b"RNAM", npcs.contains(&n.key), "RACE"),
            b"ACHR" => (b"NAME", actors.contains(&n.key), "NPC_"),
            _ => continue,
        };
        if !ok && !exact_key(n, dep).is_some_and(|k| unsupported(n, k)) {
            let dependency = exact_key(n, dep).map_or_else(|| "missing-or-repeated".to_string(), |k| render(world, k));
            return Err(ConversionError::InvalidData(format!(
                "Skyrim {} {} has no resolvable {expected} {} dependency ({dependency})",
                String::from_utf8_lossy(&n.sig),
                render(world, n.key),
                String::from_utf8_lossy(dep)
            )));
        }
    }
    let mut deps: FxHashMap<FormKey, FxHashSet<FormKey>> = FxHashMap::default();
    for n in &nodes {
        if n.sig == *b"WEAP" {
            continue;
        }
        let mut refs: FxHashSet<FormKey> = FxHashSet::default();
        for (sub, _, keys) in &n.refs {
            if matches!((&n.sig, sub), (b"ARMO", b"RNAM") | (b"ARMA", b"RNAM" | b"MODL"))
                || (npcs.contains(&n.key) && sub != b"RNAM")
                || races.contains(&n.key)
                || (actors.contains(&n.key) && sub != b"NAME")
            {
                continue;
            }
            refs.extend(keys);
        }
        for target in refs {
            let Some(&t) = at.get(&target) else { continue };
            if target == n.key || is_quest_runtime(&n.sig) != is_quest_runtime(&nodes[t].sig) {
                continue;
            }
            deps.entry(n.key).or_default().insert(target);
            referenced.insert(target);
            if matches!(&n.sig, b"DIAL" | b"DLBR" | b"SCEN") && nodes[t].sig == *b"QUST" {
                owned.entry(target).or_default().insert(n.key);
            }
        }
    }
    let child: FxHashSet<FormKey> = owned.values().flatten().copied().collect();
    let mut roots: Vec<FormKey> = nodes
        .iter()
        .filter(|n| matches!(&n.sig, b"QUST" | b"MUSC" | b"NPC_" | b"ACHR" | b"SPEL" | b"WEAP") || (!referenced.contains(&n.key) && !child.contains(&n.key)))
        .map(|n| n.key)
        .collect();
    roots.sort_by_key(|k| sort_key(world, *k));
    let reason_of = |n: &Node| if races.contains(&n.key) || npcs.contains(&n.key) || actors.contains(&n.key) || (widen_vtyp && n.sig == *b"VTYP") { None } else { drop_reason(&n.sig) };
    let mut by_record: FxHashMap<FormKey, Disposition> = FxHashMap::default();
    for start in roots {
        let mut queue = VecDeque::from([start]);
        let mut members: FxHashSet<FormKey> = FxHashSet::default();
        while let Some(cur) = queue.pop_front() {
            if !members.insert(cur) {
                continue;
            }
            queue.extend(owned.get(&cur).into_iter().flatten());
            queue.extend(deps.get(&cur).into_iter().flatten());
        }
        let mut members: Vec<FormKey> = members.into_iter().collect();
        members.sort_by_key(|k| sort_key(world, *k));
        let reasons: BTreeSet<&str> = members.iter().filter_map(|m| reason_of(&nodes[at[m]])).collect();
        let supported = reasons.is_empty();
        let id = format!("skyrim-runtime:{}", render(world, start));
        let reason = reasons.into_iter().collect::<Vec<_>>().join("; ");
        for m in members {
            let d = by_record.entry(m).or_insert_with(|| Disposition { component_ids: Vec::new(), supported: false, reason: None });
            d.component_ids.push(id.clone());
            if supported {
                d.supported = true;
                d.reason = None;
            } else if !d.supported {
                let r = d.reason.get_or_insert_with(String::new);
                if !r.is_empty() {
                    r.push_str("; ");
                }
                r.push_str(&reason);
            }
        }
    }
    for n in &nodes {
        by_record.entry(n.key).or_insert_with(|| {
            let reason = reason_of(n);
            Disposition { component_ids: vec![format!("skyrim-runtime:{}", render(world, n.key))], supported: reason.is_none(), reason: reason.map(str::to_string) }
        });
    }
    Ok(Plan { by_record, skip })
}

impl Plan {
    /// The admit hook: unsupported planned records drop (unless the creature plan admits them), planned
    /// records translate despite `skip_records`.
    pub fn admit(&self, c: &mut Cand, admitted: bool) -> Outcome {
        let sig = c.source_sig;
        if !planned(&self.skip, &sig) {
            return Outcome::KEEP;
        }
        let Some(d) = self.by_record.get(&c.source) else {
            c.fatal = Some(format!("managed Skyrim runtime {} {:06X} has no atomic component decision", String::from_utf8_lossy(&sig), c.source.local));
            return Outcome::fail("skyrim runtime preflight");
        };
        if !d.supported && !admitted {
            return Outcome::drop(
                "skyrim_runtime_component_unsupported",
                format!("{} {:06X}: components=[{}]: {}", String::from_utf8_lossy(&sig), c.source.local, d.component_ids.join(","), d.reason.as_deref().unwrap_or("unsupported")),
            );
        }
        c.ignore_skip = true;
        Outcome::KEEP
    }
}
