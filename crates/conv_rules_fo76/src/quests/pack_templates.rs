//! Gives copied FO76 package templates that shadow FO4 templates the FO4 template ABI, and points their
//! instances at the FO4 native template. PACK records are not vanilla-remapped by EditorID (instances need
//! stable FormIDs), so a FO76 template colliding with a FO4 one is kept under a `fo76`-suffixed EditorID.
//! Some expose FO76-only public inputs the FO4 CK reports as obsolete procedure parameters, and FO4's
//! procedure logic is keyed to the native template's FormID (the copy's tree null-derefs at runtime). The
//! copy takes the master template's contents under its own FormID/EditorID; each instance keeps only the
//! template's public inputs, takes its PKCU version and XNAM, has keyword inputs redirected to the master's
//! keywords, and is repointed at the native template.

use conv_core::error::ConversionError;
use rustc_hash::{FxHashMap, FxHashSet};

use conv_core::engine::{Report, RuleFactory, RuleSet};
use conv_core::plugin::{Plugin, Rec, Sub};
use conv_core::world::{FormKey, World};

use super::u32_at;

pub const FACTORY: RuleFactory = RuleFactory { name: "normalize_fo76_pack_templates", build };

fn build(run: &conv_core::engine::RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    let (source_game, target_game) = (run.source_game, run.target_game);
    Ok((source_game == "fo76" && target_game == "fo4").then(|| Box::new(Rules) as Box<dyn RuleSet>))
}

#[derive(Clone)]
struct Abi {
    data_input_count: u32,
    version: u32,
    public_unams: Vec<u32>,
    xnam: Option<Vec<u8>>,
}

struct Canonical {
    rec: Rec,
    abi: Abi,
    renumbered: bool,
}

struct Pkcu {
    pos: usize,
    data_input_count: u32,
    template: u32,
    version: u32,
}

struct Chunk {
    unam: Option<u32>,
    data: Vec<Sub>,
    unam_sub: Sub,
}

/// FO76's `FollowPlayer` is only a namesake of FO4's 31-input companion template: under its slot numbers the
/// target lands in a flag and the actor never follows. `FollowNPC` has the right inputs but refuses the player.
const SHARED_NAME_ONLY: &[u8] = b"followplayer";

struct Rules;

impl RuleSet for Rules {
    fn run(&self, world: &mut World) -> Report {
        let mut report = Report::default();
        let canonical = canonical_templates(world);
        if canonical.is_empty() {
            return report;
        }
        let packs = world.target_form_ids(b"PACK");
        let mut changed = Vec::new();
        let mut abi_by_template: FxHashMap<u32, Abi> = FxHashMap::default();
        let mut keyword_redirects_by_template: FxHashMap<u32, FxHashMap<u32, u32>> = FxHashMap::default();
        let mut keyword_key_redirects: FxHashMap<FormKey, Option<FormKey>> = FxHashMap::default();
        let mut native_template: FxHashMap<u32, u32> = FxHashMap::default();

        for &raw in &packs {
            let Some(rec) = world.target_record(raw) else { continue };
            let Some(base) = editor_id(&rec).and_then(fo76_collision_base_key) else { continue };
            if base == SHARED_NAME_ONLY {
                continue;
            }
            let Some(canonical) = canonical.get(&base) else { continue };
            if canonical.renumbered {
                // shortcut: its FormIDs need renumbering into the target's master table (a schema walk);
                // no template SeventySix's copies collide with comes from such a master, so this reports
                // instead of copying wrong FormIDs.
                report.warn(FACTORY.name, format!("{}:master_needs_renumbering:{:08X}", FACTORY.name, canonical.rec.form_id));
                continue;
            }
            if pkcu(&rec).is_none_or(|p| p.template != 0) {
                continue;
            }
            abi_by_template.insert(raw, canonical.abi.clone());
            let redirects = input_keyword_redirects(&rec, &canonical.rec);
            for (&from, &to) in &redirects {
                let (Some(from), Some(to)) = (key_of_target_raw(world, from), key_of_target_raw(world, to)) else { continue };
                keyword_key_redirects
                    .entry(from)
                    .and_modify(|existing| {
                        if existing.is_some_and(|existing| existing != to) {
                            *existing = None;
                        }
                    })
                    .or_insert(Some(to));
            }
            keyword_redirects_by_template.insert(raw, redirects);
            native_template.insert(raw, canonical.rec.form_id);
            if let Some(replaced) = replace_preserving_editor_id(&rec, &canonical.rec) {
                changed.push(replaced);
            }
        }
        if abi_by_template.is_empty() {
            return report;
        }
        register_keyword_redirects(world, &keyword_key_redirects);

        for &raw in &packs {
            let Some(mut rec) = world.target_record(raw) else { continue };
            let Some(template) = pkcu(&rec).map(|p| p.template).filter(|t| *t != 0) else { continue };
            let Some(abi) = abi_by_template.get(&template) else { continue };
            let mut dirty = trim_instance_to_abi(&mut rec, abi);
            if let Some(redirects) = keyword_redirects_by_template.get(&template) {
                dirty |= rewrite_input_keywords(&mut rec, redirects);
            }
            if let Some(&native) = native_template.get(&template) {
                dirty |= set_pkcu_u32(&mut rec, 4, native);
            }
            if dirty {
                changed.push(rec);
            }
        }
        report.changed(FACTORY.name, changed.len());
        world.commit(changed);
        report
    }
}

fn canonical_templates(world: &World) -> FxHashMap<Vec<u8>, Canonical> {
    let mut out = FxHashMap::default();
    for master in &world.masters {
        let renumbered = !numbering_matches(world, master);
        for &raw in master.form_ids(b"PACK") {
            let Some(rec) = master.read(raw) else { continue };
            let Some(p) = pkcu(&rec).filter(|p| p.template == 0) else { continue };
            let Some(eid) = editor_id(&rec) else { continue };
            let key = eid.to_ascii_lowercase();
            if out.contains_key(&key) {
                continue;
            }
            let abi = Abi {
                data_input_count: p.data_input_count,
                version: p.version,
                public_unams: unam_values(&rec, p.pos),
                xnam: rec.first(b"XNAM").map(<[u8]>::to_vec),
            };
            out.insert(key, Canonical { rec, abi, renumbered });
        }
    }
    out
}

fn numbering_matches(world: &World, master: &Plugin) -> bool {
    master.masters.iter().chain([&master.name]).enumerate().all(|(i, name)| world.target.masters.get(i).is_some_and(|m| m.eq_ignore_ascii_case(name)))
}

fn editor_id(rec: &Rec) -> Option<&[u8]> {
    let data = rec.first(b"EDID")?;
    Some(data.strip_suffix(&[0]).unwrap_or(data))
}

fn fo76_collision_base_key(editor_id: &[u8]) -> Option<Vec<u8>> {
    let lower = editor_id.to_ascii_lowercase();
    let at = lower.windows(4).rposition(|w| w == b"fo76")?;
    (at != 0 && lower[at + 4..].iter().all(u8::is_ascii_digit)).then(|| lower[..at].to_vec())
}

fn pkcu(rec: &Rec) -> Option<Pkcu> {
    let pos = rec.subs.iter().position(|s| s.sig == *b"PKCU")?;
    let data = &rec.subs[pos].data;
    (data.len() >= 12).then(|| Pkcu { pos, data_input_count: u32_at(data, 0), template: u32_at(data, 4), version: u32_at(data, 8) })
}

fn set_pkcu_u32(rec: &mut Rec, at: usize, value: u32) -> bool {
    let Some(pos) = pkcu(rec).map(|p| p.pos) else { return false };
    let data = &mut rec.subs[pos].data;
    if data[at..at + 4] == value.to_le_bytes() {
        return false;
    }
    data[at..at + 4].copy_from_slice(&value.to_le_bytes());
    true
}

fn data_end(rec: &Rec, pkcu_pos: usize) -> usize {
    rec.subs.iter().skip(pkcu_pos + 1).position(|s| s.sig == *b"XNAM").map_or(rec.subs.len(), |i| pkcu_pos + 1 + i)
}

fn unam_value(sub: &Sub) -> Option<u32> {
    if sub.data.len() >= 4 { Some(u32_at(&sub.data, 0)) } else { sub.data.first().map(|b| u32::from(*b)) }
}

fn unam_values(rec: &Rec, pkcu_pos: usize) -> Vec<u32> {
    rec.subs[pkcu_pos + 1..data_end(rec, pkcu_pos)].iter().filter(|s| s.sig == *b"UNAM").filter_map(unam_value).collect()
}

fn input_count(rec: &Rec, pkcu_pos: usize) -> u32 {
    rec.subs[pkcu_pos + 1..data_end(rec, pkcu_pos)].iter().filter(|s| s.sig == *b"ANAM").count() as u32
}

fn input_chunks(rec: &Rec, pkcu_pos: usize) -> Option<(bool, Vec<Chunk>)> {
    let end = data_end(rec, pkcu_pos);
    let span = pkcu_pos + 1..end;
    let anams: Vec<usize> = span.clone().filter(|&i| rec.subs[i].sig == *b"ANAM").collect();
    let unams: Vec<usize> = span.clone().filter(|&i| rec.subs[i].sig == *b"UNAM").collect();
    if !anams.is_empty()
        && anams.len() == unams.len()
        && unams[0] > *anams.last().unwrap()
        && rec.subs[unams[0]..end].iter().all(|s| s.sig == *b"UNAM")
    {
        let chunks = anams
            .iter()
            .enumerate()
            .map(|(i, &start)| {
                let stop = anams.get(i + 1).copied().unwrap_or(unams[0]);
                let unam_sub = rec.subs[unams[i]].clone();
                Chunk { unam: unam_value(&unam_sub), data: rec.subs[start..stop].to_vec(), unam_sub }
            })
            .collect();
        return Some((true, chunks));
    }
    let mut chunks = Vec::new();
    let mut start = None;
    for i in span {
        let sub = &rec.subs[i];
        if start.is_none() && sub.sig == *b"ANAM" {
            start = Some(i);
        }
        if sub.sig != *b"UNAM" {
            continue;
        }
        let Some(from) = start.take() else { continue };
        chunks.push(Chunk { unam: unam_value(sub), data: rec.subs[from..i].to_vec(), unam_sub: sub.clone() });
    }
    (!chunks.is_empty()).then_some((false, chunks))
}

fn keyword_form_id(sub: &Sub) -> Option<u32> {
    let selector = i32::from_le_bytes(sub.data.get(0..4)?.try_into().ok()?);
    let carries = match &sub.sig {
        b"PLDT" | b"PLD2" => selector == 6,
        b"PTDA" | b"PTD2" | b"PTDT" => matches!(selector, 3 | 7),
        _ => false,
    };
    if !carries {
        return None;
    }
    Some(u32::from_le_bytes(sub.data.get(4..8)?.try_into().ok()?))
}

/// Keyword FormIDs the copy's inputs use where the master template's same input (by `UNAM`) uses another; a
/// keyword redirected two ways is dropped.
fn input_keyword_redirects(copy: &Rec, canonical: &Rec) -> FxHashMap<u32, u32> {
    let chunks = |rec: &Rec| pkcu(rec).and_then(|p| input_chunks(rec, p.pos)).map(|(_, c)| c);
    let (Some(copy_chunks), Some(canonical_chunks)) = (chunks(copy), chunks(canonical)) else { return FxHashMap::default() };
    let by_unam: FxHashMap<u32, &Chunk> = canonical_chunks.iter().filter_map(|c| c.unam.map(|u| (u, c))).collect();
    let keywords = |c: &Chunk| c.data.iter().filter_map(|s| keyword_form_id(s).map(|raw| (s.sig, raw))).collect::<Vec<_>>();
    let mut redirects = FxHashMap::default();
    let mut conflicts = FxHashSet::default();
    for chunk in &copy_chunks {
        let Some(other) = chunk.unam.and_then(|u| by_unam.get(&u)) else { continue };
        for ((sig, from), (other_sig, to)) in keywords(chunk).into_iter().zip(keywords(other)) {
            if sig != other_sig || from == to {
                continue;
            }
            if redirects.get(&from).is_some_and(|existing| *existing != to) {
                redirects.remove(&from);
                conflicts.insert(from);
            } else if !conflicts.contains(&from) {
                redirects.insert(from, to);
            }
        }
    }
    redirects
}

fn rewrite_input_keywords(rec: &mut Rec, redirects: &FxHashMap<u32, u32>) -> bool {
    let Some(p) = pkcu(rec) else { return false };
    let end = data_end(rec, p.pos);
    let mut changed = false;
    for sub in &mut rec.subs[p.pos + 1..end] {
        let Some(&to) = keyword_form_id(sub).and_then(|from| redirects.get(&from)) else { continue };
        sub.data[4..8].copy_from_slice(&to.to_le_bytes());
        changed = true;
    }
    changed
}

fn key_of_target_raw(world: &World, raw: u32) -> Option<FormKey> {
    (raw & 0x00FF_FFFF != 0 && raw >> 24 <= world.target.own_index()).then(|| world.target_key(raw))
}

fn register_keyword_redirects(world: &mut World, redirects: &FxHashMap<FormKey, Option<FormKey>>) {
    let mut moves: Vec<(FormKey, FormKey)> =
        world.mappings().filter_map(|(source, target)| redirects.get(&target).copied().flatten().map(|to| (source, to))).collect();
    moves.sort_unstable();
    for (source, to) in moves {
        world.add_mapping(source, to);
    }
}

fn replace_preserving_editor_id(copy: &Rec, canonical: &Rec) -> Option<Rec> {
    let mut subs = canonical.subs.clone();
    let edid = copy.first(b"EDID").expect("collision key comes from the EditorID").to_vec();
    match subs.iter_mut().find(|s| s.sig == *b"EDID") {
        Some(sub) => sub.data = edid,
        None => subs.insert(0, Sub { sig: *b"EDID", data: edid }),
    }
    if subs == copy.subs {
        return None;
    }
    // Fallout4.esm's 12-byte PLDT is padded to the 16-byte layout, so a copy that differs only there counts
    // as changed while its bytes stay the same.
    for sub in subs.iter_mut().filter(|s| s.sig == *b"PLDT" && s.data.len() < 16) {
        sub.data.resize(16, 0);
    }
    Some(Rec { subs, ..copy.clone() })
}

fn trim_instance_to_abi(rec: &mut Rec, abi: &Abi) -> bool {
    let Some(p) = pkcu(rec).filter(|p| p.template != 0) else { return false };
    let mut changed = retain_public_inputs(rec, p.pos, abi);
    let Some(p) = pkcu(rec) else { return changed };
    let count = input_count(rec, p.pos);
    changed |= set_pkcu_u32(rec, 0, count);
    changed |= set_pkcu_u32(rec, 8, abi.version);
    if let Some(xnam) = &abi.xnam
        && let Some(sub) = rec.subs.iter_mut().find(|s| s.sig == *b"XNAM")
        && sub.data != *xnam
    {
        sub.data = xnam.clone();
        changed = true;
    }
    changed
}

fn retain_public_inputs(rec: &mut Rec, pkcu_pos: usize, abi: &Abi) -> bool {
    let Some((trailing, chunks)) = input_chunks(rec, pkcu_pos) else { return false };
    let allowed: FxHashSet<u32> = abi.public_unams.iter().copied().collect();
    let kept: Vec<Chunk> = chunks
        .into_iter()
        .enumerate()
        .filter(|(i, c)| if allowed.is_empty() { *i < abi.data_input_count as usize } else { c.unam.is_some_and(|u| allowed.contains(&u)) })
        .map(|(_, c)| c)
        .collect();
    if kept.is_empty() || kept.len() == input_count(rec, pkcu_pos) as usize {
        return false;
    }
    let end = data_end(rec, pkcu_pos);
    let mut subs = rec.subs[..=pkcu_pos].to_vec();
    if trailing {
        subs.extend(kept.iter().flat_map(|c| c.data.iter().cloned()));
        subs.extend(kept.into_iter().map(|c| c.unam_sub));
    } else {
        for c in kept {
            subs.extend(c.data);
            subs.push(c.unam_sub);
        }
    }
    subs.extend_from_slice(&rec.subs[end..]);
    rec.subs = subs;
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_core::plugin::{Plugin, Rec};
    use std::sync::Arc;

    #[test]
    fn follow_player_keeps_its_own_template() {
        const OWN: u32 = 0x0100_0000;
        let input = |kind: &[u8], data: &[u8]| [Sub { sig: *b"ANAM", data: kind.to_vec() }, Sub { sig: *b"CNAM", data: data.to_vec() }];
        let pack = |form_id: u32, name: &str, template: u32, unams: &[u8]| {
            let pkcu = [unams.len() as u32, template, 28].iter().flat_map(|v| v.to_le_bytes()).collect();
            let mut subs = vec![Sub { sig: *b"EDID", data: [name.as_bytes(), &[0]].concat() }, Sub { sig: *b"PKCU", data: pkcu }];
            subs.extend(unams.iter().flat_map(|u| input(b"Float\0", &[*u; 4])));
            subs.extend(unams.iter().map(|u| Sub { sig: *b"UNAM", data: vec![*u] }));
            subs.push(Sub { sig: *b"XNAM", data: vec![7] });
            Rec { sig: *b"PACK", form_id, flags: 0, version_control: 0, form_version: 131, version2: 0, subs }
        };
        let fo4 = [pack(0x02_A105, "FollowPlayer", 0, &[0, 4, 5, 6])];
        let fo4 = Arc::new(Plugin::from_records("Fallout4.esm", &[], &fo4).unwrap());
        let target = Plugin::from_records("SeventySix.esm", &["Fallout4.esm"], &[]).unwrap();
        let mut world = World::new(target, vec![fo4], None);
        let instance = pack(OWN | 0x55_37D2, "WeaselFollows", OWN | 0x40_7F9F, &[0, 1, 2, 4, 6]);
        let template = pack(OWN | 0x40_7F9F, "FollowPlayerfo76", 0, &[0, 1, 2, 4, 6]);
        world.add(template.clone());
        world.add(instance.clone());
        Rules.run(&mut world);
        for expected in [template, instance] {
            assert_eq!(world.target_record(expected.form_id).unwrap().subs, expected.subs);
        }
    }
}
