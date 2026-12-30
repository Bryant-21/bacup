//! NPC_ template references: `TPLT` (default template) and the 13 `TPTA` slots are pointed at the template
//! the source FormID converted to (a FO4 NPC_/LVLN at the same object id wins unless it is another actor or list
//! ([`other_actors`]), then an output NPC_/LVLN); a slot naming the record itself takes the default template. Then template refs that name no NPC_/LVLN are
//! dropped or zeroed, `ACBS` template flags follow the remaining `TPTA` slots, and a human `RNAM`/`ATKR` with
//! a non-RACE index is repointed at `Fallout4.esm`'s HumanRace.

use conv_core::plugin::Rec;
use conv_core::world::World;
use rustc_hash::FxHashSet;

use super::{Cx, Field, MASK, put};
use crate::family::{editor_id, u32_at};

const HUMAN_RACE: u32 = 0x0001_3746;
const ACBS_TEMPLATE_FLAGS_OFFSET: usize = 14;
const SLOT_FLAGS: [u16; 13] = [0x0001, 0x0002, 0x0004, 0x0008, 0x0010, 0x0020, 0x0040, 0x0080, 0x0100, 0x0200, 0x0400, 0x0800, 0x1000];

/// The games number some actors and lists alike that are not the same one, and an NPC templated on the other
/// gets that one's body and loot: an output NPC_/LVLN with another EditorID than `Fallout4.esm`'s stands for
/// itself. A list that only wraps `Fallout4.esm`'s own does not count.
pub(super) fn other_actors(world: &World<'_>) -> FxHashSet<u32> {
    let Some(master) = world.masters.first() else { return FxHashSet::default() };
    let mut out = FxHashSet::default();
    for sig in [b"NPC_", b"LVLN"] {
        for raw in world.target_form_ids(sig) {
            if !world.is_target_plugin(world.target_key(raw)) {
                continue;
            }
            let theirs = (master.own_index() << 24) | (raw & MASK);
            if !master.sig(theirs).is_some_and(|sig| is_template_sig(&sig)) {
                continue;
            }
            if let (Some(ours), Some(theirs)) = (world.target_record(raw), master.read(theirs))
                && is_other(&ours, &theirs)
            {
                out.insert(raw & MASK);
            }
        }
    }
    out
}

fn is_other(ours: &Rec, theirs: &Rec) -> bool {
    let (Some(name), Some(their_name)) = (editor_id(ours), editor_id(theirs)) else { return false };
    let (name, their_name) = (name.to_ascii_lowercase(), their_name.to_ascii_lowercase());
    let wraps = ours.subs.iter().any(|s| s.sig == *b"LVLO" && u32_at(&s.data, 4) == Some(theirs.form_id & MASK));
    name.strip_suffix("fo76").unwrap_or(&name) != their_name && !wraps
}

fn preferred(raw: u32, cx: &Cx) -> u32 {
    if raw == 0 || !cx.source_index(raw) {
        return raw;
    }
    let object_id = raw & MASK;
    if cx.valid_npc(object_id) && !cx.other_actors.contains(&object_id) {
        return object_id;
    }
    let output = (cx.n << 24) | object_id;
    if cx.sig(output).is_some_and(is_template_sig) {
        return output;
    }
    if raw >> 24 == 0 { cx.encoded.get(&raw).copied().unwrap_or(raw) } else { raw }
}

fn is_template_sig(sig: &[u8; 4]) -> bool {
    matches!(sig, b"NPC_" | b"LVLN")
}

fn rewrite_at(data: &mut [u8], offset: usize, cx: &Cx) -> bool {
    let Some(raw) = u32_at(data, offset) else { return false };
    let replacement = preferred(raw, cx);
    if replacement == raw {
        return false;
    }
    put(data, offset, replacement);
    true
}

fn template_value(f: &Field<'_>, cx: &Cx) -> Option<u32> {
    if f.is_bytes() {
        return u32_at(&f.sub.data, 0);
    }
    f.formid().flatten().map(|raw| cx.norm(raw))
}

pub(super) fn template_actors(fs: &mut [Field<'_>], cx: &Cx, self_raw: Option<u32>) -> bool {
    let default = fs.iter().find(|f| f.sub.sig == *b"TPLT").and_then(|f| template_value(f, cx)).map(|raw| preferred(raw, cx));
    let mut changed = false;
    for f in fs.iter_mut() {
        match &f.sub.sig {
            b"TPLT" if f.is_bytes() => changed |= rewrite_at(&mut f.sub.data, 0, cx),
            b"TPLT" => {
                if let Some(Some(raw)) = f.formid() {
                    let raw = cx.norm(raw);
                    let replacement = preferred(raw, cx);
                    if replacement != raw {
                        put(&mut f.sub.data, 0, replacement);
                        changed = true;
                    }
                }
            }
            b"TPTA" if f.is_bytes() => {
                for offset in (0..f.sub.data.len()).step_by(4) {
                    changed |= rewrite_at(&mut f.sub.data, offset, cx);
                    if let Some(self_raw) = self_raw
                        && u32_at(&f.sub.data, offset) == Some(self_raw)
                    {
                        let replacement = default.filter(|c| *c != 0 && *c != self_raw).unwrap_or(0);
                        put(&mut f.sub.data, offset, replacement);
                        changed = true;
                    }
                }
            }
            _ => {}
        }
    }
    changed
}

fn template_ref_valid(raw: u32, cx: &Cx) -> bool {
    if raw == 0 {
        return false;
    }
    match cx.sig(raw) {
        Some(sig) => is_template_sig(sig),
        None if raw >> 24 == 0 => cx.valid_npc(raw),
        None => !cx.fo76_source && raw >> 24 < cx.n,
    }
}

fn template_slot_valid(raw: u32, cx: &Cx) -> bool {
    raw == 0 || template_ref_valid(raw, cx)
}

pub(super) fn sanitize_runtime_refs(sig: &[u8; 4], fs: &mut Vec<Field<'_>>, cx: &Cx) -> bool {
    if sig != b"NPC_" {
        return false;
    }
    let mut changed = false;
    let mut slots_changed = false;
    fs.retain_mut(|f| {
        match &f.sub.sig {
            b"TPLT" => {
                let keep = template_value(f, cx).is_some_and(|raw| template_ref_valid(raw, cx));
                changed |= !keep;
                return keep;
            }
            b"TPTA" if f.is_bytes() => {
                let mut hit = false;
                for offset in (0..f.sub.data.len()).step_by(4) {
                    if let Some(raw) = u32_at(&f.sub.data, offset)
                        && !template_slot_valid(raw, cx)
                    {
                        put(&mut f.sub.data, offset, 0);
                        hit = true;
                    }
                }
                changed |= hit;
                slots_changed |= hit;
            }
            b"RNAM" | b"ATKR" if cx.n > 0 => changed |= human_race(f, cx),
            _ => {}
        }
        true
    });
    if slots_changed {
        let flags = fs.iter().find(|f| f.sub.sig == *b"TPTA").filter(|f| f.is_bytes()).map_or(0, |f| {
            f.sub.data.chunks_exact(4).zip(SLOT_FLAGS).filter(|(chunk, _)| *chunk != [0; 4]).fold(0, |flags, (_, flag)| flags | flag)
        });
        if let Some(acbs) = fs.iter_mut().find(|f| f.sub.sig == *b"ACBS")
            && acbs.is_bytes()
            && acbs.sub.data.len() >= ACBS_TEMPLATE_FLAGS_OFFSET + 2
        {
            let at = ACBS_TEMPLATE_FLAGS_OFFSET..ACBS_TEMPLATE_FLAGS_OFFSET + 2;
            if acbs.sub.data[at.clone()] != flags.to_le_bytes() {
                acbs.sub.data[at].copy_from_slice(&flags.to_le_bytes());
                changed = true;
            }
        }
    }
    changed
}

fn human_race(f: &mut Field<'_>, cx: &Cx) -> bool {
    let raw = if f.is_bytes() {
        let Some(raw) = u32_at(&f.sub.data, 0) else { return false };
        raw
    } else {
        let Some(Some(raw)) = f.formid() else { return false };
        cx.norm(raw)
    };
    if raw & MASK != HUMAN_RACE || raw >> 24 == 0 || cx.sig(raw).is_some_and(|sig| sig == b"RACE") {
        return false;
    }
    put(&mut f.sub.data, 0, HUMAN_RACE);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::raw_formids::Shape;
    use conv_core::plugin::{Plugin, Sub};
    use rustc_hash::FxHashMap;
    use std::sync::Arc;

    const RADSTAGS: u32 = 0x09_0E56;
    const QUEENS: u32 = 0x11_84E0;
    const CORPSE: u32 = 0x0A_0E2F;

    fn rec(sig: &[u8; 4], form_id: u32, name: &str, entry: Option<u32>) -> Rec {
        let mut subs = vec![Sub { sig: *b"EDID", data: [name.as_bytes(), b"\0"].concat() }];
        subs.extend(entry.map(|id| Sub { sig: *b"LVLO", data: [1u32, id, 1].iter().flat_map(|w| w.to_le_bytes()).collect() }));
        Rec { sig: *sig, form_id, flags: 0, version_control: 0, form_version: 131, version2: 0, subs }
    }

    #[test]
    fn templates_leave_a_fallout4_list_that_only_shares_the_number() {
        let own = |id: u32| 0x0100_0000 | id;
        let fo4 = [rec(b"LVLN", RADSTAGS, "LCharRadStag", None), rec(b"LVLN", QUEENS, "LCharMirelurkQueen", None), rec(b"NPC_", CORPSE, "Loot_CorpseBase", None)];
        let ours = [
            rec(b"LVLN", own(RADSTAGS), "LCharCritterRadStag", Some(own(0x51_891E))),
            rec(b"LVLN", own(QUEENS), "LChar_GroupMirelurkGiant", Some(QUEENS)),
            rec(b"NPC_", own(CORPSE), "Loot_CorpseBasefo76", None),
        ];
        let sigs = ours.iter().map(|r| (r.form_id, r.sig)).collect();
        let world = World::new(Plugin::from_records("SeventySix.esm", &["Fallout4.esm"], &ours).unwrap(), vec![Arc::new(Plugin::from_records("Fallout4.esm", &[], &fo4).unwrap())], None);
        let ids: FxHashSet<u32> = fo4.iter().map(|r| r.form_id).collect();
        let mut cx = Cx::new(1, FxHashMap::default(), sigs, Some((ids.clone(), ids)), &|_| None, "fo76");
        cx.other_actors = other_actors(&world);
        let data = [RADSTAGS, QUEENS, CORPSE].iter().flat_map(|id| id.to_le_bytes()).collect();
        let mut fs = vec![Field { sub: Sub { sig: *b"TPTA", data }, shape: Shape::Bytes, codec: None, leaves: Vec::new() }];
        assert!(template_actors(&mut fs, &cx, None));
        let slots: Vec<u32> = (0..3).filter_map(|i| u32_at(&fs[0].sub.data, i * 4)).collect();
        assert_eq!(slots, [own(RADSTAGS), QUEENS, CORPSE]);
    }
}
