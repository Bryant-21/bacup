//! NPC face rules.
//! - `inject_human_npc_head_parts`: an NPC with face customization (HCLF/FTST/MSDK/MSDV/MRSV/FMRI/FMRS) but
//!   no PNAM head parts renders headless in FO4. Human, ghoul and child NPCs get FO4's default head parts for
//!   their sex; an NPC of a custom race whose armor race is one of those gets the head parts the race lists
//!   (NAM0 male / FNAM female HEAD rows). Human and child NPCs also need an FO4 HCLF: a carried FO76 one is
//!   remapped, a missing one gets the race default.
//! - `strip_invalid_npc_face_morphs`: drops FMRI rows (and the FMRS after each) that the NPC's race does not
//!   define for the NPC's sex, and MSDK keys (with their MSDV values) the race does not define.

use conv_core::error::ConversionError;
use conv_core::plugin::{Rec, Sub};
use conv_core::world::{FormKey, World};
use rustc_hash::{FxHashMap, FxHashSet};

use super::creature::{master_record, reference};
use super::{NPC_, RACE, u32_at};
use super::{BuildCtx, Outcome, Rules, per_record};
use conv_core::engine::RuleFactory;
use super::support::MemberOrder;

pub const INJECT_HEAD_PARTS: RuleFactory = RuleFactory { name: "inject_human_npc_head_parts", build: |c| super::rule_set(build_head_parts(c)) };
pub const STRIP_FACE_MORPHS: RuleFactory = RuleFactory { name: "strip_invalid_npc_face_morphs", build: |c| super::rule_set(Ok((c.target_game == "fo4").then(|| Box::new(FaceMorphs) as Box<dyn Rules>))) };

const BASE_MASTER: &str = "Fallout4.esm";
const HUMAN_RACE: u32 = 0x013746;
const GHOUL_RACE: u32 = 0x0EAFB6;
const HUMAN_CHILD_RACE: u32 = 0x11D83F;
const ACBS_FEMALE: u32 = 0x1;
const DEFAULT_HAIR_COLOR: u32 = 0x0A0439;

const MALE_HUMAN: &[u32] = &[
    0x051631, 0x0639DC, 0x0639DD, 0x0639DE, 0x0639DF, 0x1D2A66, 0x1D2A65, 0x01F735, 0x14108F, 0x0844A7, 0x11CCBD,
    0x0423AF, 0x01EEBB,
];
const FEMALE_HUMAN: &[u32] =
    &[0x1D98DB, 0x1D98D8, 0x1D98D9, 0x1D98DA, 0x14EC29, 0x04D0EC, 0x0F159E, 0x14EC22, 0x15A166, 0x04D0E9, 0x0CFB3F];
const MALE_GHOUL: &[u32] = &[0x051631, 0x0EAFBB, 0x17A5E9, 0x0518FD, 0x1C206F];
const FEMALE_GHOUL: &[u32] = &[0x0CFB4E, 0x04D0E9, 0x0F6E5A, 0x17A5EC, 0x11CCBC];
const MALE_CHILD: &[u32] = &[0x247507, 0x11D802, 0x11D804, 0x11E7B0, 0x179620];
const FEMALE_CHILD: &[u32] = &[0x247508, 0x11D804, 0x11D801, 0x11E7B1, 0x179D22];

const HAIR_COLORS: &[(u32, u32)] = &[
    (0x3E48C0, 0x24A04E), // Purple
    (0x3E48C1, 0x24A050), // Blue
    (0x3E48C2, 0x24A051), // BlueGreen
    (0x3E48C3, 0x24A052), // Green
    (0x3E48C4, 0x24A053), // YellowGreen
    (0x3E48C5, 0x24A054), // LightPink
    (0x3E48C6, 0x24A055), // Orange
    (0x3E48C7, 0x24A056), // Red
    (0x3E48C8, 0x24A057), // RedViolet
    (0x3E48C9, 0x24A058), // Pink
];
const SHARED_HAIR_COLORS: &[u32] = &[
    0x0A0439, 0x0A042D, 0x0A042F, 0x0A042E, 0x0A042C, 0x0A0431, 0x19EE5A, 0x19EE5B, 0x19EE5C, 0x19EE5D, 0x19EE5E,
    0x19EE5F, 0x19EE60, 0x19EE61, 0x19EE62, 0x19EE63, 0x19EE64, 0x19EE65, 0x19EE66, 0x19EE67, 0x19EE68, 0x19EE69,
];

fn fo4_hair_color(local: u32) -> u32 {
    if SHARED_HAIR_COLORS.contains(&local) {
        return local;
    }
    HAIR_COLORS.iter().find(|(fo76, _)| *fo76 == local).map_or(DEFAULT_HAIR_COLOR, |(_, fo4)| *fo4)
}

fn build_head_parts(ctx: &BuildCtx<'_>) -> Result<Option<Box<dyn Rules>>, ConversionError> {
    if ctx.target_game != "fo4" {
        return Ok(None);
    }
    Ok(Some(Box::new(HeadParts { order: MemberOrder::for_game(ctx.target_game)? })))
}

struct HeadParts {
    order: MemberOrder,
}

#[derive(Default)]
struct RaceHeadParts {
    male: Vec<FormKey>,
    female: Vec<FormKey>,
}

impl Rules for HeadParts {
    fn run(&self, world: &mut World<'_>) -> Outcome {
        let mut out = Outcome::default();
        let Some(base) = world.plugin_id(BASE_MASTER).filter(|_| world.target.masters.iter().any(|m| m.eq_ignore_ascii_case(BASE_MASTER)))
        else {
            return out;
        };
        let races = custom_race_head_parts(world, base);
        let ids = per_record(world, &[NPC_], |w, rec| self.inject(w, base, &races, rec));
        out.report.changed(INJECT_HEAD_PARTS.name, ids.len());
        out
    }
}

fn strict_key(w: &World, raw: u32) -> Option<FormKey> {
    (raw != 0 && raw >> 24 <= w.target.own_index()).then(|| w.target_key(raw))
}

fn custom_race_head_parts(w: &World, base: u32) -> FxHashMap<FormKey, RaceHeadParts> {
    let mut map = FxHashMap::default();
    for id in w.target_form_ids(&RACE) {
        let Some(race) = w.target_record(id) else { continue };
        let mut armor_race = None;
        let mut section = 0;
        let mut parts = RaceHeadParts::default();
        for sub in &race.subs {
            match &sub.sig {
                b"RNAM" => armor_race = u32_at(&sub.data, 0).and_then(|raw| strict_key(w, raw)),
                b"NAM0" => section += 1,
                b"FNAM" if section >= 1 => section = section.max(2),
                b"HEAD" if section >= 1 => {
                    let Some(part) = u32_at(&sub.data, 0).and_then(|raw| strict_key(w, raw)) else { continue };
                    let list = if section == 1 { &mut parts.male } else { &mut parts.female };
                    if !list.contains(&part) {
                        list.push(part);
                    }
                }
                _ => {}
            }
        }
        let humanoid = armor_race.is_some_and(|r| r.plugin == base && [HUMAN_RACE, GHOUL_RACE, HUMAN_CHILD_RACE].contains(&r.local));
        if humanoid && !(parts.male.is_empty() && parts.female.is_empty()) {
            map.insert(w.target_key(race.form_id), parts);
        }
    }
    map
}

impl HeadParts {
    fn inject(&self, w: &World, base: u32, races: &FxHashMap<FormKey, RaceHeadParts>, mut rec: Rec) -> Option<Rec> {
        if rec.has(b"PNAM") {
            return None;
        }
        let customized =
            rec.subs.iter().any(|s| matches!(&s.sig, b"HCLF" | b"FTST" | b"MSDK" | b"MSDV" | b"MRSV" | b"FMRI" | b"FMRS"));
        if !customized {
            return None;
        }
        let race = w.target_key(rec.first(b"RNAM").and_then(|d| u32_at(d, 0)).filter(|r| *r != 0)?);
        let female = rec.subs.iter().any(|s| s.sig == *b"ACBS" && u32_at(&s.data, 0).is_some_and(|f| f & ACBS_FEMALE != 0));
        let defaults = |male: &[u32], female_parts: &[u32]| -> Vec<FormKey> {
            let locals = if female { female_parts } else { male };
            locals.iter().map(|&local| FormKey { plugin: base, local }).collect()
        };
        let (parts, hair) = match (race.plugin == base).then_some(race.local) {
            Some(HUMAN_RACE) => (defaults(MALE_HUMAN, FEMALE_HUMAN), true),
            Some(GHOUL_RACE) => (defaults(MALE_GHOUL, FEMALE_GHOUL), false),
            Some(HUMAN_CHILD_RACE) => (defaults(MALE_CHILD, FEMALE_CHILD), true),
            _ => {
                let custom = races.get(&race)?;
                let parts = if female { &custom.female } else { &custom.male };
                if parts.is_empty() {
                    return None;
                }
                (parts.clone(), false)
            }
        };
        let at = self.order.position_by_last(&rec, b"PNAM")?;
        let n = parts.len();
        let subs = parts.into_iter().map(|fk| Sub { sig: *b"PNAM", data: w.target_raw(fk).unwrap_or(0).to_le_bytes().to_vec() });
        rec.subs.splice(at..at, subs);
        if hair {
            let base_raw = |local| w.target_raw(FormKey { plugin: base, local }).unwrap_or(0).to_le_bytes().to_vec();
            match rec.subs.iter_mut().find(|s| s.sig == *b"HCLF") {
                Some(hclf) => {
                    if let Some(key) = u32_at(&hclf.data, 0).and_then(|raw| reference(w, raw).map(|r| w.target_key(r)))
                        && key.plugin != base
                    {
                        hclf.data = base_raw(fo4_hair_color(key.local));
                    }
                }
                None => {
                    let at = (at + n).min(rec.subs.len());
                    rec.subs.insert(at, Sub { sig: *b"HCLF", data: base_raw(DEFAULT_HAIR_COLOR) });
                }
            }
        }
        Some(rec)
    }
}

struct FaceMorphs;

struct MorphSets {
    /// Male then female head data: xEdit and the engine look an FMRI up in the NPC's own sex's list.
    fmri: [FxHashSet<u32>; 2],
    keys: FxHashSet<u32>,
}

impl Rules for FaceMorphs {
    fn run(&self, world: &mut World<'_>) -> Outcome {
        let mut races: FxHashMap<FormKey, Option<MorphSets>> = FxHashMap::default();
        for id in world.target_form_ids(&NPC_) {
            let Some(rec) = world.target_record(id) else { continue };
            if let Some(race) = morph_race(world, &rec) {
                races.entry(race).or_insert_with(|| race_morph_sets(world, race));
            }
        }
        let mut out = Outcome::default();
        out.moved = per_record(world, &[NPC_], |w, rec| {
            let sets = races.get(&morph_race(w, &rec)?)?.as_ref()?;
            strip_morphs(sets, rec)
        });
        out.report.changed(STRIP_FACE_MORPHS.name, out.moved.len());
        out
    }
}

fn morph_race(w: &World, rec: &Rec) -> Option<FormKey> {
    if !rec.subs.iter().any(|s| s.sig == *b"FMRI" || s.sig == *b"MSDK") {
        return None;
    }
    let raw = rec.first(b"RNAM").and_then(|d| u32_at(d, 0)).filter(|r| *r != 0)?;
    Some(w.target_key(raw))
}

fn race_morph_sets(w: &World, race: FormKey) -> Option<MorphSets> {
    let rec = w
        .target_raw(race)
        .and_then(|raw| w.target_record(raw))
        .filter(|r| r.sig == RACE)
        .or_else(|| master_record(w, race).filter(|r| r.sig == RACE))?;
    let mut sets = MorphSets { fmri: Default::default(), keys: FxHashSet::default() };
    let mut head_data = 0;
    for sub in &rec.subs {
        if sub.sig == *b"NAM0" {
            head_data += 1;
        }
        let Some(v) = u32_at(&sub.data, 0) else { continue };
        match &sub.sig {
            b"FMRI" => drop(sets.fmri[usize::from(head_data >= 2)].insert(v)),
            b"MPPI" | b"MSID" => drop(sets.keys.insert(v)),
            _ => {}
        }
    }
    Some(sets)
}

fn strip_morphs(sets: &MorphSets, mut rec: Rec) -> Option<Rec> {
    let female = rec.subs.iter().any(|s| s.sig == *b"ACBS" && u32_at(&s.data, 0).is_some_and(|f| f & ACBS_FEMALE != 0));
    let fmri = &sets.fmri[usize::from(female)];
    let mut removed = 0;
    let mut drop_fmrs = false;
    rec.subs.retain(|s| match &s.sig {
        b"FMRI" => {
            let keep = u32_at(&s.data, 0).is_some_and(|i| fmri.contains(&i));
            removed += usize::from(!keep);
            drop_fmrs = !keep;
            keep
        }
        b"FMRS" if drop_fmrs => {
            drop_fmrs = false;
            false
        }
        b"FMRS" => true,
        _ => {
            drop_fmrs = false;
            true
        }
    });
    if let Some(msdk) = rec.subs.iter_mut().find(|s| s.sig == *b"MSDK").filter(|s| s.data.len() % 4 == 0) {
        let mask: Vec<bool> =
            msdk.data.chunks_exact(4).map(|c| sets.keys.contains(&u32::from_le_bytes([c[0], c[1], c[2], c[3]]))).collect();
        msdk.data = keep_rows(&msdk.data, &mask);
        let dropped = mask.iter().filter(|k| !**k).count();
        removed += dropped;
        if dropped > 0
            && let Some(msdv) = rec.subs.iter_mut().find(|s| s.sig == *b"MSDV").filter(|s| s.data.len() % 4 == 0)
        {
            msdv.data = keep_rows(&msdv.data, &mask);
        }
    }
    (removed > 0).then_some(rec)
}

fn keep_rows(data: &[u8], mask: &[bool]) -> Vec<u8> {
    data.chunks_exact(4).enumerate().filter(|(i, _)| mask.get(*i).copied().unwrap_or(true)).flat_map(|(_, c)| c.to_vec()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sub(sig: &[u8; 4], v: u32) -> Sub {
        Sub { sig: *sig, data: v.to_le_bytes().to_vec() }
    }

    #[test]
    fn face_morphs_of_the_other_sex_are_dropped_with_their_values() {
        let sets = MorphSets { fmri: [[0x0, 0x36EF_34BA].into_iter().collect(), [0x186A0].into_iter().collect()], keys: FxHashSet::default() };
        let npc = |flags| Rec {
            sig: NPC_,
            form_id: 1,
            flags: 0,
            version_control: 0,
            form_version: 131,
            version2: 0,
            subs: vec![sub(b"ACBS", flags), sub(b"FMRI", 0x0), sub(b"FMRS", 1), sub(b"FMRI", 0x186A0), sub(b"FMRS", 2), sub(b"FMRI", 0x36EF_34BA), sub(b"FMRS", 3)],
        };
        let rows = |rec: Rec| rec.subs[1..].iter().map(|s| u32_at(&s.data, 0).unwrap()).collect::<Vec<_>>();
        assert_eq!(rows(strip_morphs(&sets, npc(ACBS_FEMALE)).unwrap()), [0x186A0, 2]);
        assert_eq!(rows(strip_morphs(&sets, npc(0)).unwrap()), [0x0, 1, 0x36EF_34BA, 3]);
    }
}
