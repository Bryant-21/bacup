//! Drops FACT relations (`XNAM`) that name factions outside the converted graph, and re-encodes kept
//! source-local ones. FO76 factions relate to dozens of unrelated creature, vendor and quest factions; only
//! factions the dependency walk reached exist in the target. A relation is kept when its faction is null,
//! mapped from a source object id, the record itself, or any FACT of the target. Kept relations still carry
//! FO76's master byte 0 (SeventySix.esm has no masters), which in the output means Fallout4.esm, so they are
//! rewritten to the mapped target or to the output's own index.

use conv_core::error::ConversionError;
use conv_core::plugin::{Rec, Sub};
use rustc_hash::{FxHashMap, FxHashSet};

use conv_core::world::World;

use crate::family::{Ctx, Tally, u32_at};

const XNAM_SIZE: usize = 12;
const FO76_SELF_ALLY_FACTIONS: [u32; 4] = [0x86_8BAF, 0x6C_CAFD, 0x68_EC53, 0x65_CEFA];
const ALLY: u32 = 2;

pub fn run(world: &mut World<'_>, ctx: &Ctx) -> Result<Tally, ConversionError> {
    let mut tally = Tally::default();
    let facts = world.target_form_ids(b"FACT");
    if facts.is_empty() {
        return Ok(tally);
    }
    let graph: FxHashSet<u32> = facts.iter().map(|raw| raw & 0x00FF_FFFF).collect();
    let encoded = encoded_targets_by_source_object_id(world);
    let masters = world.target.masters.len();
    // Other translates bind relations they read (FNV `lower_legacy_faction`): an index-0 faction the first
    // master holds as a FACT/RACE is already the target, and re-mapping its object id lands on an unrelated
    // output record.
    let first_master = world.masters.first().cloned().filter(|_| ctx.source_game != "fo76");
    let bound = |raw: u32| bound_master_relation(first_master.as_deref(), raw);
    let source_space = SourceSpace::of(world);
    let self_ally: Vec<u32> = if ctx.source_game == "fo76" { FO76_SELF_ALLY_FACTIONS.iter().filter_map(|id| encoded.get(id).copied()).collect() } else { Vec::new() };
    for raw in facts {
        let Some(mut rec) = world.target_record(raw) else { continue };
        let own_local = raw & 0x00FF_FFFF;
        let (mut drops, mut rewrites) = (0, 0);
        rec.subs.retain_mut(|sub| {
            if sub.sig != *b"XNAM" || sub.data.len() < XNAM_SIZE {
                return true;
            }
            let faction = u32_at(&sub.data, 0).unwrap();
            if faction != 0 && bound(faction) {
                return true;
            }
            // A user mod's relation past index 0 is a source id or an already-bound target: the object-id map
            // below would cross it onto the base game's record with the same object id.
            if let Some(space) = source_space.as_ref().filter(|_| faction >> 24 != 0) {
                return match space.resolve(faction) {
                    Some(0) => {
                        drops += 1;
                        false
                    }
                    Some(target) => {
                        if target != faction {
                            sub.data[..4].copy_from_slice(&target.to_le_bytes());
                            rewrites += 1;
                        }
                        true
                    }
                    None if faction >> 24 == masters as u32 && !graph.contains(&(faction & 0x00FF_FFFF)) => {
                        drops += 1;
                        false
                    }
                    None => true,
                };
            }
            let target = encoded_target(faction, own_local, &graph, &encoded, masters);
            let keep = faction == 0 || encoded.contains_key(&(faction & 0x00FF_FFFF)) || {
                let object = target & 0x00FF_FFFF;
                object == own_local || graph.contains(&object)
            };
            if !keep {
                drops += 1;
                return false;
            }
            if target != faction {
                sub.data[..4].copy_from_slice(&target.to_le_bytes());
                rewrites += 1;
            }
            true
        });
        let allied = self_ally.contains(&raw) && ally_with_itself(&mut rec);
        if drops + rewrites > 0 || allied {
            tally.upserts.push(world.encode_target_record(rec)?);
            tally.changed += 1;
            tally.dropped += drops;
        }
    }
    Ok(tally)
}

/// Source object id to encoded target FormID, over mappings whose source is a plugin file (synthetic keys
/// such as `B21_QuestVar_<..>:000001` are not). For a source with masters (a user mod) index 0 is its first
/// master, so only that master's mappings count: an object id the mod or another master shares must not cross
/// over ([`SourceSpace`] holds the rest).
pub fn encoded_targets_by_source_object_id(world: &World<'_>) -> FxHashMap<u32, u32> {
    let mut out = FxHashMap::default();
    let index_zero = world.source.as_ref().and_then(|source| source.masters.first());
    let mut mappings: Vec<_> = world
        .mappings()
        .filter(|(s, _)| is_plugin_file_name(world.name(*s)) && index_zero.is_none_or(|m| world.name(*s).eq_ignore_ascii_case(m)))
        .collect();
    mappings.sort_unstable_by_key(|(s, _)| (s.local, s.plugin));
    for (source, target) in mappings {
        if let Some(raw) = encode_target(world, target) {
            out.insert(source.local & 0x00FF_FFFF, raw);
        }
    }
    out
}

pub fn is_plugin_file_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    [".esm", ".esp", ".esl"].iter().any(|ext| lower.ends_with(ext))
}

pub fn encode_target(world: &World<'_>, fk: conv_core::world::FormKey) -> Option<u32> {
    if fk.local & 0x00FF_FFFF == 0 {
        return Some(0);
    }
    let masters = &world.target.masters;
    let index = masters.iter().position(|m| m.eq_ignore_ascii_case(world.name(fk))).unwrap_or(masters.len());
    (index <= u8::MAX as usize).then(|| ((index as u32) << 24) | (fk.local & 0x00FF_FFFF))
}

/// A user mod's raw FormIDs past index 0, still in its own index space after translation (struct bytes the
/// translate kept raw): index `1..own` are its other masters, `own` the mod itself. They read as unrelated
/// target masters (05 = DLCworkshop03) unless resolved here.
pub struct SourceSpace {
    own: u32,
    targets: FxHashMap<u32, u32>,
    held: Vec<FxHashSet<u32>>,
}

impl SourceSpace {
    pub fn of(world: &World<'_>) -> Option<Self> {
        let source = world.source.as_ref().filter(|source| !source.masters.is_empty())?;
        let own = source.masters.len() as u32;
        let index_of = |name: &str| {
            source.masters.iter().position(|m| m.eq_ignore_ascii_case(name)).map(|i| i as u32).or_else(|| name.eq_ignore_ascii_case(&source.name).then_some(own))
        };
        let mut targets = FxHashMap::default();
        for (from, to) in world.mappings() {
            let Some(index) = index_of(world.name(from)).filter(|index| *index != 0) else { continue };
            if let Some(raw) = encode_target(world, to) {
                targets.insert(index << 24 | (from.local & 0x00FF_FFFF), raw);
            }
        }
        let objects = |plugin: &conv_core::plugin::Plugin| {
            let own = plugin.own_index();
            plugin.all_form_ids().filter(|raw| raw >> 24 == own).map(|raw| raw & 0x00FF_FFFF).collect::<FxHashSet<u32>>()
        };
        let held = (0..=own as usize)
            .map(|index| match world.target.masters.get(index) {
                _ if index == 0 => FxHashSet::default(),
                Some(name) => world.masters.iter().find(|m| m.name.eq_ignore_ascii_case(name)).map(|m| objects(m.as_ref())).unwrap_or_default(),
                None if index == world.target.masters.len() => objects(&world.target),
                None => FxHashSet::default(),
            })
            .collect();
        Some(SourceSpace { own, targets, held })
    }

    /// The encoded target of a FormID still in the source's index space past 0, or 0 when its record did not
    /// convert; `None` for any other FormID (index 0, past the mod's own index, or already a target's).
    pub fn resolve(&self, raw: u32) -> Option<u32> {
        let (index, object) = (raw >> 24, raw & 0x00FF_FFFF);
        if index == 0 || index > self.own || object == 0 || self.held[index as usize].contains(&object) {
            return None;
        }
        Some(self.targets.get(&raw).copied().unwrap_or(0))
    }
}

fn ally_with_itself(fact: &mut Rec) -> bool {
    if fact.subs.iter().any(|s| s.sig == *b"XNAM" && u32_at(&s.data, 0) == Some(fact.form_id)) {
        return false;
    }
    let at = fact.subs.iter().rposition(|s| matches!(&s.sig, b"XNAM" | b"EDID" | b"FULL")).map_or(0, |i| i + 1);
    let data = [fact.form_id.to_le_bytes(), 0i32.to_le_bytes(), ALLY.to_le_bytes()].concat();
    fact.subs.insert(at, Sub { sig: *b"XNAM", data });
    true
}

fn bound_master_relation(first_master: Option<&conv_core::plugin::Plugin>, raw: u32) -> bool {
    raw >> 24 == 0 && first_master.is_some_and(|m| m.sig((m.own_index() << 24) | raw).is_some_and(|sig| matches!(&sig, b"FACT" | b"RACE")))
}

fn encoded_target(raw: u32, own_local: u32, graph: &FxHashSet<u32>, encoded: &FxHashMap<u32, u32>, masters: usize) -> u32 {
    if raw == 0 {
        return 0;
    }
    let object = raw & 0x00FF_FFFF;
    if let Some(target) = encoded.get(&object) {
        return *target;
    }
    if raw >> 24 == 0 && masters <= u8::MAX as usize && (object == own_local || graph.contains(&object)) {
        return ((masters as u32) << 24) | object;
    }
    raw
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_master_faction_relation_is_already_bound() {
        let rec = |sig: &[u8; 4], form_id| conv_core::plugin::Rec { sig: *sig, form_id, flags: 0, version_control: 0, form_version: 131, version2: 0, subs: Vec::new() };
        let master = conv_core::plugin::Plugin::from_records("Fallout4.esm", &[], &[rec(b"FACT", 0x01_C21C), rec(b"STAT", 0x01_B2A4)]).unwrap();
        assert!(bound_master_relation(Some(&master), 0x01_C21C));
        assert!(!bound_master_relation(Some(&master), 0x01_B2A4), "a STAT is no relation target: still remapped");
        assert!(!bound_master_relation(Some(&master), 0x0701_C21C), "an output-indexed faction is not a master's");
        assert!(!bound_master_relation(None, 0x01_C21C), "FO76 runs pass no master");
    }

    struct Passthrough;

    impl conv_core::host::Host for Passthrough {
        fn sync(&mut self, _: &[(conv_core::mapper::NamedKey, conv_core::mapper::NamedKey)], _: &[conv_core::strings::TouchedString]) {}
        fn take_strings(&mut self) -> Vec<conv_core::strings::TouchedString> { Vec::new() }
        fn vanilla_for(&self, _: &conv_core::mapper::NamedKey, _: &str, _: conv_core::plugin::Sig) -> Option<conv_core::mapper::NamedKey> { None }
        fn find_vanilla(&self, _: &str, _: conv_core::plugin::Sig) -> Option<conv_core::mapper::NamedKey> { None }
        fn project_source_record(&mut self, _: &conv_core::mapper::NamedKey, _: &conv_core::mapper::NamedKey) -> Result<Rec, ConversionError> { unreachable!() }
        fn source_form_keys(&mut self, _: &conv_core::mapper::NamedKey) -> Result<Vec<conv_core::mapper::NamedKey>, ConversionError> { unreachable!() }
        fn source_text(&mut self, _: &conv_core::mapper::NamedKey, _: conv_core::plugin::Sig) -> Result<Option<String>, ConversionError> { unreachable!() }
        fn master_record_for_target(&mut self, _: &conv_core::mapper::NamedKey) -> Result<Rec, ConversionError> { unreachable!() }
        fn encode_target_record(&mut self, rec: Rec) -> Result<Rec, ConversionError> { Ok(rec) }
    }

    #[test]
    fn fo76_creature_factions_without_a_self_relation_become_their_own_allies() {
        use crate::npc_creature::test_plugin::{plugin, rec, sub};
        use conv_core::mapper::MapperTable;
        use std::sync::Arc;

        const OUT: u32 = 0x0100_0000;
        fn xnam(faction: u32, reaction: u32) -> Sub {
            sub(b"XNAM", [faction.to_le_bytes(), 0i32.to_le_bytes(), reaction.to_le_bytes()].concat())
        }
        fn world(host: &mut Passthrough) -> World<'_> {
            let source = plugin("SeventySix.esm", &[], &[]);
            let target = plugin(
                "Out.esm",
                &["Fallout4.esm"],
                &[
                    rec(b"FACT", OUT | 0x86_8BAF, vec![sub(b"EDID", b"BigfootFaction\0".to_vec()), xnam(0x34_2ACE, 3), xnam(0x03_37F3, 1), sub(b"DATA", 0x8000u32.to_le_bytes()), sub(b"CRVA", [vec![1, 1], vec![0; 18]].concat()), sub(b"VENV", vec![0; 12])]),
                    rec(b"FACT", OUT | 0x34_2ACE, vec![sub(b"EDID", b"CryptidFaction\0".to_vec())]),
                ],
            );
            let map = vec![
                (("SeventySix.esm".to_string(), 0x86_8BAF), ("Out.esm".to_string(), 0x86_8BAF)),
                (("SeventySix.esm".to_string(), 0x34_2ACE), ("Out.esm".to_string(), 0x34_2ACE)),
                (("SeventySix.esm".to_string(), 0x03_37F3), ("Fallout4.esm".to_string(), 0x03_37F3)),
            ];
            World::new(target, vec![], Some(Arc::new(source))).with_mapper(&MapperTable { map, ..Default::default() }).with_host(host)
        }
        let fo76 = Ctx { source_game: "fo76".into(), target_game: "fo4".into(), ..Ctx::default() };

        let mut host = Passthrough;
        let mut w = world(&mut host);
        let tally = run(&mut w, &fo76).unwrap();
        let [bigfoot] = tally.upserts.as_slice() else { panic!("{:?}", tally.upserts) };
        let relations: Vec<&[u8]> = bigfoot.subs.iter().filter(|s| s.sig == *b"XNAM").map(|s| s.data.as_slice()).collect();
        assert_eq!(relations, [xnam(OUT | 0x34_2ACE, 3).data, xnam(0x03_37F3, 1).data, xnam(OUT | 0x86_8BAF, ALLY).data]);
        assert_eq!(bigfoot.subs[3].sig, *b"XNAM", "after its other relations, before DATA");
        w.commit(tally.upserts);
        assert_eq!(run(&mut w, &fo76).unwrap().changed, 0, "a faction allied with itself is left alone");

        let mut host = Passthrough;
        let mut w = world(&mut host);
        let fnv = Ctx { source_game: "fnv".into(), target_game: "fo4".into(), ..Ctx::default() };
        let tally = run(&mut w, &fnv).unwrap();
        assert!(tally.upserts.iter().all(|r| !r.subs.iter().any(|s| s.sig == *b"XNAM" && u32_at(&s.data, 0) == Some(r.form_id))), "FO76 runs only");
    }
}
