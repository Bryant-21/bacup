//! Starfield `PACK`, `IDLE` and `IDLM` → FO4.
//!
//! Packages: Starfield keeps FO4's package layout and FO4's vanilla template FormIDs (`Travel` is
//! `002CB0` in both), and extends it: conditions and `STSC` on a data-input value, `NNAM` node names in
//! the procedure tree, a `Fallback` branch, five procedures FO4 lacks, extra trailing procedure
//! parameters, extra template data inputs (ids FO4's template does not define) and a 4-byte `IDLC`.
//!
//! Idles: a Starfield `IDLE` names a Starfield behaviour graph and `.af` clip FO4 cannot play. One whose
//! EditorID names a vanilla FO4 idle remaps to it (the mapper's EditorID remap); every other one drops,
//! and package / idle-marker idle lists keep only the idles that survive.

use conv_core::plugin::{Plugin, Rec};
use conv_rules_fo76::translate::fields::{edit, Entry};
use conv_translate::driver::Cand;
use conv_translate::site::{FormKey, SiteKind};
use conv_translate::world::{Outcome, Warning, World};
use rustc_hash::{FxHashMap, FxHashSet};

use super::util::STARFIELD_METERS_TO_FO4_UNITS;

const PKDT_TYPE_TEMPLATE: u8 = 19;
const PTDA_OBJECT_ID: [u8; 4] = 1i32.to_le_bytes();

/// `PKDT` general flags with one meaning in both games. The rest are Starfield's and must not reach
/// FO4: `0x800` (Low Priority) is FO4's runtime "created" bit, and `ActorPackage::ClearPackage` deletes
/// such a package when its last actor drops it while NPC package lists still point at it; `0x2000_0000`
/// (Weapon Drawn Ready) is FO4's Wear Sleep Outfit.
pub(crate) const SHARED_GENERAL_FLAGS: u32 = 0x08B6_37DD;

/// FO4 procedures and the most `PKC2` parameters a vanilla `Fallout4.esm` package gives each.
// shortcut: Starfield's extra parameters are assumed to be appended (every shared procedure's
// Starfield count is FO4's plus a tail); upgrade with per-procedure parameter tables if one is not.
const FO4_PROCEDURES: &[(&str, usize)] = &[
    ("Acquire", 5), ("Activate", 2), ("Eat", 2), ("Escort", 17), ("Find", 6), ("Flee", 11), ("Follow", 6),
    ("FollowTo", 7), ("ForceGreet", 3), ("Guard", 5), ("GuardArea", 5), ("Headtrack", 5), ("HoldPosition", 3),
    ("Hover", 2), ("KeepAnEyeOn", 3), ("LockDoors", 2), ("Orbit", 5), ("Patrol", 7), ("Range", 15), ("Sandbox", 16),
    ("Sit", 1), ("Sleep", 1), ("Travel", 8), ("UnlockDoors", 1), ("UseIdleMarker", 1), ("UseMagic", 11),
    ("UseWeapon", 20), ("Wait", 2),
];

const RENAMED_PROCEDURES: &[(&str, &str)] = &[("HeadTrack", "Headtrack"), ("Combat Travel", "Travel")];

/// A Starfield procedure FO4 has no counterpart for (`Ambush`, `StayAway`, `PlayIdle`) becomes a
/// parameterless wait: the actor holds still instead of running an unknown procedure.
const FALLBACK_PROCEDURE: &str = "Wait";

/// Lowercased EditorIDs of the target masters' `IDLE`s.
pub fn fo4_idle_names(world: &World) -> FxHashSet<String> {
    let mut names = FxHashSet::default();
    for master in &world.masters {
        for &id in master.form_ids(b"IDLE") {
            if let Some(eid) = master.read(id).as_ref().and_then(editor_id) {
                names.insert(eid.to_ascii_lowercase());
            }
        }
    }
    names
}

fn editor_id(rec: &Rec) -> Option<String> {
    let d = rec.first(b"EDID")?;
    Some(String::from_utf8_lossy(d.split(|&b| b == 0).next().unwrap_or(&[])).into_owned())
}

fn zstr(data: &[u8]) -> &[u8] {
    data.split(|&b| b == 0).next().unwrap_or(&[])
}

/// The source record `key` names (Starfield.esm has no masters).
fn source_record(world: &World, key: FormKey) -> Option<Rec> {
    let source = &world.source;
    world.names.name(key.plugin).eq_ignore_ascii_case(&source.name).then(|| source.read(source.own_index() << 24 | key.local)).flatten()
}

fn record_in(plugin: &Plugin, local: u32) -> Option<Rec> {
    plugin.read(plugin.own_index() << 24 | local)
}

/// A Starfield idle FO4 keeps: one whose EditorID names a vanilla FO4 idle.
fn idle_survives(world: &World, fo4_idles: &FxHashSet<String>, key: FormKey) -> bool {
    if !world.names.name(key.plugin).eq_ignore_ascii_case(&world.source.name) {
        return true;
    }
    source_record(world, key).as_ref().and_then(editor_id).is_some_and(|e| fo4_idles.contains(&e.to_ascii_lowercase()))
}

pub fn drop_unmatched_idle(fo4_idles: &FxHashSet<String>, world: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"IDLE" || idle_survives(world, fo4_idles, c.source) {
        return Outcome::KEEP;
    }
    Outcome::drop("starfield_idle_unmapped", "Starfield idle (.agx/.af behaviour) has no FO4 vanilla namesake")
}

/// `IDLF`/`IDLC`/`IDLT`/`IDLA` of a `PACK` or `IDLM`: `IDLC` is one byte in FO4, and the list keeps only
/// the idles that survive (an emptied list leaves the flags alone).
pub fn idle_list(fo4_idles: &FxHashSet<String>, world: &World, c: &mut Cand) -> Outcome {
    if !matches!(&c.rec.sig, b"PACK" | b"IDLM") || !c.rec.subs.iter().any(|s| s.sig == *b"IDLA" || s.sig == *b"IDLC") {
        return Outcome::KEEP;
    }
    let dropped = edit(c, |entries| {
        let mut dropped = 0;
        let mut kept = None;
        if let Some(a) = entries.iter_mut().find(|e| e.is(b"IDLA")) {
            let mut data = Vec::new();
            let mut sites = Vec::new();
            for (_, kind) in std::mem::take(&mut a.sites) {
                let SiteKind::FormRef(key) = kind else { continue };
                if idle_survives(world, fo4_idles, key) {
                    sites.push((data.len() as u32, kind));
                    data.extend(key.local.to_le_bytes());
                } else {
                    dropped += 1;
                }
            }
            a.data = data;
            a.sites = sites;
            kept = Some(a.sites.len());
        }
        let count = kept.unwrap_or_else(|| entries.iter().find(|e| e.is(b"IDLC")).and_then(|e| e.data.first().copied()).unwrap_or(0) as usize);
        if count == 0 {
            entries.retain(|e| !matches!(&e.sig, b"IDLC" | b"IDLT" | b"IDLA"));
        } else if let Some(e) = entries.iter_mut().find(|e| e.is(b"IDLC")) {
            *e = Entry::bytes(b"IDLC", &[count.min(255) as u8]);
        }
        dropped
    });
    let mut out = Outcome::KEEP;
    if dropped > 0 {
        out.warnings.push(Warning::new("starfield_idle_list_entries_dropped", dropped.to_string()));
    }
    out
}

pub fn normalize_package(world: &World, c: &mut Cand) -> Outcome {
    if c.rec.sig != *b"PACK" {
        return Outcome::KEEP;
    }
    let fo4_inputs = vanilla_template_inputs(world, c);
    let lengths = length_inputs(world, c);
    let warnings = edit(c, |entries| {
        let mut warnings = Vec::new();
        general_flags(entries, &mut warnings);
        location_radii(entries);
        package_data(entries, fo4_inputs.as_ref(), &lengths, &mut warnings);
        procedure_tree(entries, &mut warnings);
        clear_pack_in_targets(world, entries, &mut warnings);
        warnings
    });
    Outcome { warnings, ..Outcome::KEEP }
}

fn general_flags(entries: &mut [Entry], warnings: &mut Vec<Warning>) {
    let Some(raw) = entries.iter_mut().find(|e| e.is(b"PKDT")).and_then(|e| e.data.first_chunk_mut::<4>()) else { return };
    let flags = u32::from_le_bytes(*raw);
    if flags & !SHARED_GENERAL_FLAGS != 0 {
        *raw = (flags & SHARED_GENERAL_FLAGS).to_le_bytes();
        warnings.push(Warning::new("starfield_pack_general_flags_dropped", format!("{:#x}", flags & !SHARED_GENERAL_FLAGS)));
    }
}

/// `PLDT` radius: a float in metres in Starfield, an integer in game units in FO4. FO4-era integer bytes
/// some old Starfield packages still hold are ~0 m to Starfield, and become 0.
fn location_radii(entries: &mut [Entry]) {
    for raw in entries.iter_mut().filter(|e| e.is(b"PLDT")).filter_map(|e| e.data.get_mut(8..12)) {
        let metres = f32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]);
        raw.copy_from_slice(&((metres * STARFIELD_METERS_TO_FO4_UNITS).round() as i32).to_le_bytes());
    }
}

/// `PTDA` Object ID targets naming a `PKIN` (Starfield's group formations, a system FO4 lacks) go null,
/// which the field allows; the input stays so the data-input list keeps its shape.
fn clear_pack_in_targets(world: &World, entries: &mut [Entry], warnings: &mut Vec<Warning>) {
    let mut cleared = 0;
    for e in entries.iter_mut().filter(|e| e.is(b"PTDA") && e.data.len() >= 8 && e.data[..4] == PTDA_OBJECT_ID) {
        let raw = u32::from_le_bytes(e.data[4..8].try_into().unwrap());
        if world.source_key(raw).and_then(|k| world.sig_of(k)) == Some(*b"PKIN") {
            e.data[4..8].fill(0);
            e.sites.retain(|(off, _)| *off != 4);
            cleared += 1;
        }
    }
    if cleared > 0 {
        warnings.push(Warning::new("starfield_pack_group_formation_targets_cleared", cleared.to_string()));
    }
}

/// Data input id → value type of the FO4 template this package's template remaps to: FO4's
/// vanilla template with the same EditorID and object id (the mapper's PACK "shared DNA" remap).
fn vanilla_template_inputs(world: &World, c: &Cand) -> Option<FxHashMap<i8, Vec<u8>>> {
    let template = template_key(world, c)?;
    let eid = editor_id(&source_record(world, template)?)?;
    world.masters.iter().find_map(|m| {
        let rec = record_in(m, template.local)?;
        let is_template = rec.sig == *b"PACK" && rec.first(b"PKDT").and_then(|d| d.get(4)) == Some(&PKDT_TYPE_TEMPLATE);
        (is_template && editor_id(&rec)?.eq_ignore_ascii_case(&eid)).then(|| template_inputs(&rec))
    })
}

fn template_key(world: &World, c: &Cand) -> Option<FormKey> {
    let pkcu = c.rec.position(b"PKCU")?;
    // The decoder leaves PKCU as raw bytes (a source-indexed FormID at 4) unless a site names it.
    match c.rec.sites_in(pkcu).find(|s| s.off == 4).map(|s| &s.kind) {
        Some(SiteKind::FormRef(key)) => Some(*key),
        _ => world.source_key(u32::from_le_bytes(c.rec.subs[pkcu].data.get(4..8)?.try_into().ok()?)),
    }
}

/// Ids of the data inputs that are lengths, by the names the package itself or its source template gives them.
fn length_inputs(world: &World, c: &Cand) -> FxHashSet<i8> {
    let named: Vec<(&[u8; 4], &[u8])> = c.rec.subs.iter().map(|s| (&s.sig, &s.data[..])).collect();
    let template = template_key(world, c).and_then(|key| source_record(world, key));
    let template: Vec<(&[u8; 4], &[u8])> = template.iter().flat_map(|rec| &rec.subs).map(|s| (&s.sig, &s.data[..])).collect();
    [named, template]
        .iter()
        .flat_map(|subs| subs.windows(2))
        .filter(|pair| pair[0].0 == b"UNAM" && pair[1].0 == b"BNAM")
        .filter(|pair| {
            let name = String::from_utf8_lossy(zstr(pair[1].1)).to_lowercase();
            name.contains("radius") || name.contains("dist")
        })
        .filter_map(|pair| pair[0].1.first().map(|id| *id as i8))
        .collect()
}

/// A template's data inputs: its value types (`ANAM`) zipped with their ids (the `UNAM` run).
fn template_inputs(rec: &Rec) -> FxHashMap<i8, Vec<u8>> {
    let subs = &rec.subs;
    let Some(start) = subs.iter().position(|s| s.sig == *b"PKCU") else { return FxHashMap::default() };
    let end = subs.iter().position(|s| s.sig == *b"XNAM").unwrap_or(subs.len());
    let section = &subs[start + 1..end.max(start + 1)];
    let types = section.iter().filter(|s| s.sig == *b"ANAM").map(|s| zstr(&s.data).to_vec());
    let ids = section.iter().filter(|s| s.sig == *b"UNAM").filter_map(|s| s.data.first().map(|b| *b as i8));
    ids.zip(types).collect()
}

/// The values between `PKCU` and `XNAM`: Starfield's per-value conditions and `STSC` drop (FO4 has
/// no slot), and on a vanilla FO4 template only the inputs that template defines with that type stay.
fn package_data(entries: &mut Vec<Entry>, fo4_inputs: Option<&FxHashMap<i8, Vec<u8>>>, lengths: &FxHashSet<i8>, warnings: &mut Vec<Warning>) {
    let Some(start) = entries.iter().position(|e| e.is(b"PKCU")).map(|i| i + 1) else { return };
    let end = entries[start..].iter().position(|e| e.is(b"XNAM")).map_or(entries.len(), |o| start + o);
    let section: Vec<Entry> = entries.drain(start..end).collect();
    let mut values: Vec<Vec<Entry>> = Vec::new();
    let mut ids: Vec<Entry> = Vec::new();
    let mut conditions = 0;
    for e in section {
        match &e.sig {
            b"UNAM" => ids.push(e),
            b"ANAM" => values.push(vec![e]),
            b"CITC" | b"CIS1" | b"CIS2" | b"STSC" => {}
            b"CTDA" => conditions += 1,
            _ => match values.last_mut() {
                Some(v) => v.push(e),
                None => warnings.push(Warning::new("starfield_pack_value_without_type", String::from_utf8_lossy(&e.sig).into_owned())),
            },
        }
    }
    if conditions > 0 {
        warnings.push(Warning::new("starfield_pack_value_conditions_dropped", conditions.to_string()));
    }
    let mut pairs: Vec<(Vec<Entry>, Entry)> = values.into_iter().zip(ids).collect();
    for (value, id) in &mut pairs {
        let length = zstr(&value[0].data) == b"Float" && id.data.first().is_some_and(|id| lengths.contains(&(*id as i8)));
        if let Some(raw) = value.iter_mut().find(|e| length && e.is(b"CNAM")).and_then(|e| e.data.first_chunk_mut::<4>()) {
            *raw = (f32::from_le_bytes(*raw) * STARFIELD_METERS_TO_FO4_UNITS).to_le_bytes();
        }
    }
    if let Some(fo4) = fo4_inputs {
        let before = pairs.len();
        pairs.retain(|(value, id)| {
            let id = id.data.first().map(|b| *b as i8);
            id.and_then(|id| fo4.get(&id)).is_some_and(|ty| zstr(&value[0].data) == ty.as_slice())
        });
        if pairs.len() < before {
            warnings.push(Warning::new("starfield_pack_inputs_not_on_fo4_template", (before - pairs.len()).to_string()));
        }
        if let Some(pkcu) = entries[..start].iter_mut().rev().find(|e| e.is(b"PKCU"))
            && pkcu.data.len() >= 4
        {
            pkcu.data[..4].copy_from_slice(&(pairs.len() as u32).to_le_bytes());
        }
    }
    let mut section: Vec<Entry> = Vec::new();
    let mut tail: Vec<Entry> = Vec::new();
    for (value, id) in pairs {
        section.extend(value);
        tail.push(id);
    }
    section.extend(tail);
    entries.splice(start..start, section);
}

/// `XNAM` (one byte), then the procedure tree up to the data inputs or the `POBA` event.
fn procedure_tree(entries: &mut Vec<Entry>, warnings: &mut Vec<Warning>) {
    let Some(xnam) = entries.iter().position(|e| e.is(b"XNAM")) else { return };
    let marker = entries[xnam].data.first().copied().unwrap_or(0);
    entries[xnam] = Entry::bytes(b"XNAM", &[marker]);
    let start = xnam + 1;
    let end = entries[start..].iter().position(|e| matches!(&e.sig, b"UNAM" | b"POBA")).map_or(entries.len(), |o| start + o);
    let tree: Vec<Entry> = entries.drain(start..end).collect();
    let mut out = Vec::with_capacity(tree.len());
    let mut max_params = usize::MAX;
    let mut params = 0;
    let mut dropped_params = 0;
    for e in tree {
        match &e.sig {
            b"NNAM" => {}
            b"ANAM" => {
                max_params = usize::MAX;
                out.push(if zstr(&e.data) == b"Fallback" { Entry::str(b"ANAM", "Sequence") } else { e });
            }
            b"PNAM" => {
                let name = String::from_utf8_lossy(zstr(&e.data)).into_owned();
                let fo4 = RENAMED_PROCEDURES.iter().find(|(sf, _)| *sf == name).map_or(name.as_str(), |(_, fo4)| fo4);
                let (fo4, max) = match FO4_PROCEDURES.iter().find(|(n, _)| *n == fo4) {
                    Some(&(n, max)) => (n, max),
                    None => {
                        warnings.push(Warning::new("starfield_pack_procedure_unmapped", format!("{name} -> {FALLBACK_PROCEDURE}")));
                        (FALLBACK_PROCEDURE, 0)
                    }
                };
                max_params = max;
                params = 0;
                out.push(Entry::str(b"PNAM", fo4));
            }
            b"PKC2" => {
                params += 1;
                if params <= max_params {
                    out.push(e);
                } else {
                    dropped_params += 1;
                }
            }
            _ => out.push(e),
        }
    }
    if dropped_params > 0 {
        warnings.push(Warning::new("starfield_pack_procedure_params_dropped", dropped_params.to_string()));
    }
    entries.splice(start..start, out);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::translate::records::tests::cand;
    use conv_core::plugin::Sub;
    use std::sync::Arc;
    use conv_translate::default::Kind;

    fn s(sig: &[u8; 4], t: &str) -> Entry {
        Entry::str(sig, t)
    }

    fn b(sig: &[u8; 4], d: &[u8]) -> Entry {
        Entry::bytes(sig, d)
    }

    fn sigs(c: &Cand) -> Vec<String> {
        c.rec.subs.iter().map(|s| String::from_utf8_lossy(&s.sig).into_owned()).collect()
    }

    #[test]
    fn tree_maps_procedures_branches_and_parameters() {
        let w = crate::translate::tests::world();
        let mut entries = vec![b(b"PKDT", &[0; 12]), b(b"XNAM", &[8, 0, 0, 0]), s(b"ANAM", "Fallback"), s(b"NNAM", "Root"), b(b"CITC", &[0; 4]), b(b"PRCB", &[2, 0, 0, 0, 0, 0, 0, 0])];
        entries.extend([s(b"ANAM", "Procedure"), b(b"CITC", &[0; 4]), s(b"PNAM", "HoldPosition"), b(b"FNAM", &[0; 4])]);
        entries.extend((0..4).map(|i| b(b"PKC2", &[i])));
        entries.extend([s(b"ANAM", "Procedure"), b(b"CITC", &[0; 4]), s(b"PNAM", "Ambush"), b(b"FNAM", &[0; 4])]);
        entries.extend([b(b"PKC2", &[9]), b(b"UNAM", &[0]), s(b"BNAM", "x"), b(b"POBA", &[])]);
        let mut c = cand(b"PACK", entries);
        let out = normalize_package(&w, &mut c);
        assert_eq!(c.rec.subs[1].data, [8], "XNAM is one byte");
        let text = |i: usize| String::from_utf8_lossy(zstr(&c.rec.subs[i].data)).into_owned();
        assert_eq!((text(2), text(7), text(14)), ("Sequence".into(), "HoldPosition".into(), "Wait".into()));
        assert_eq!(sigs(&c).iter().filter(|s| *s == "PKC2").count(), 3, "HoldPosition keeps FO4's 3, Wait none");
        assert!(!sigs(&c).contains(&"NNAM".to_string()));
        assert_eq!(sigs(&c)[sigs(&c).len() - 3..], ["UNAM", "BNAM", "POBA"]);
        let kinds: Vec<&str> = out.warnings.iter().map(|w| w.kind).collect();
        assert_eq!(kinds, ["starfield_pack_procedure_unmapped", "starfield_pack_procedure_params_dropped"]);
    }

    #[test]
    fn general_flags_keep_only_what_fo4_reads_the_same_way() {
        let w = crate::translate::tests::world();
        // Must Complete, Low Priority (FO4's "created"), Ignore Combat, Weapon Drawn Ready, Weapon Drawn Alert.
        let flags = 0x4u32 | 0x800 | 0x10_0000 | 0x2000_0000 | 0x8000_0000;
        let mut c = cand(b"PACK", vec![b(b"PKDT", &[&flags.to_le_bytes()[..], &[0x12, 0, 2, 0xBA, 0x7F, 0xF8, 0, 0]].concat())]);
        let out = normalize_package(&w, &mut c);
        assert_eq!(c.rec.subs[0].data, [&0x10_0004u32.to_le_bytes()[..], &[0x12, 0, 2, 0xBA, 0x7F, 0xF8, 0, 0]].concat());
        let kinds: Vec<&str> = out.warnings.iter().map(|w| w.kind).collect();
        assert_eq!(kinds, ["starfield_pack_general_flags_dropped"]);
    }

    #[test]
    fn location_radius_goes_from_float_metres_to_integer_units() {
        let w = crate::translate::tests::world();
        let pldt = |radius: [u8; 4]| [&3i32.to_le_bytes()[..], &[0; 4], &radius, &[0; 4]].concat();
        // DefaultMaster_FallbackPackage's 10 m, then FO4-era integer bytes Starfield reads as ~0 m.
        let mut c = cand(b"PACK", vec![b(b"PLDT", &pldt(10f32.to_le_bytes())), b(b"PLDT", &pldt(512u32.to_le_bytes()))]);
        normalize_package(&w, &mut c);
        assert_eq!(c.rec.subs[0].data, pldt(700i32.to_le_bytes()));
        assert_eq!(c.rec.subs[1].data, pldt([0; 4]));
    }

    #[test]
    fn length_inputs_go_from_metres_to_units() {
        let w = crate::translate::tests::world();
        let float = |v: f32| [s(b"ANAM", "Float"), b(b"CNAM", &v.to_le_bytes())];
        let mut entries = vec![b(b"PKCU", &[0; 12])];
        entries.extend(float(5.0));
        entries.extend(float(50.0));
        entries.extend([b(b"UNAM", &[1]), b(b"UNAM", &[2]), b(b"XNAM", &[2])]);
        entries.extend([b(b"UNAM", &[1]), s(b"BNAM", "Preferred Radius"), b(b"UNAM", &[2]), s(b"BNAM", "Energy")]);
        let mut c = cand(b"PACK", entries);
        normalize_package(&w, &mut c);
        assert_eq!(c.rec.subs[2].data, (5.0 * STARFIELD_METERS_TO_FO4_UNITS).to_le_bytes());
        assert_eq!(c.rec.subs[4].data, 50f32.to_le_bytes());
    }

    fn rec(sig: &[u8; 4], local: u32, subs: Vec<(&[u8; 4], Vec<u8>)>) -> Rec {
        Rec { sig: *sig, form_id: local, flags: 0, version_control: 0, form_version: 131, version2: 0, subs: subs.into_iter().map(|(s, d)| Sub { sig: *s, data: d }).collect() }
    }

    fn z(t: &str) -> Vec<u8> {
        [t.as_bytes(), &[0]].concat()
    }

    fn template(edid: &str, inputs: &[(&str, i8)]) -> Rec {
        let mut subs = vec![(b"EDID", z(edid)), (b"PKDT", vec![0, 0, 0, 0, PKDT_TYPE_TEMPLATE, 0, 0, 0, 0, 0, 0, 0]), (b"PKCU", vec![0; 12])];
        for (ty, _) in inputs {
            subs.push((b"ANAM", z(ty)));
            subs.push((b"CNAM", vec![0]));
        }
        subs.extend(inputs.iter().map(|(_, id)| (b"UNAM", vec![*id as u8])));
        subs.push((b"XNAM", vec![8]));
        rec(b"PACK", 0x2CB0, subs)
    }

    #[test]
    fn values_follow_the_vanilla_fo4_template_and_lose_starfield_conditions() {
        use conv_translate::world::RunConfig;
        let sf = Plugin::from_records("Starfield.esm", &[], &[template("Travel", &[("Location", 1), ("Bool", 3), ("Bool", 8)])]).unwrap();
        let fo4 = Plugin::from_records("Fallout4.esm", &[], &[template("Travel", &[("Location", 1), ("Bool", 3)])]).unwrap();
        let config = RunConfig { source_game: "starfield".into(), target_game: "fo4".into(), output_plugin: "Out.esm".into(), target_localized: false };
        let w = World::new(config, Arc::new(sf), false, Default::default(), Vec::new(), vec![Arc::new(fo4)]).unwrap();
        let tmpl = FormKey { plugin: w.names.get("Starfield.esm").unwrap(), local: 0x2CB0 };
        let pkcu = Entry { sig: *b"PKCU", data: [3u32, 0x2CB0, 2].iter().flat_map(|v| v.to_le_bytes()).collect(), kind: Kind::Bytes, sites: vec![(4, SiteKind::FormRef(tmpl))] };
        let entries = vec![
            pkcu,
            s(b"ANAM", "Location"), b(b"PLDT", &[0; 16]), b(b"CITC", &[1, 0, 0, 0]), b(b"CTDA", &[0; 32]),
            s(b"ANAM", "Bool"), b(b"CNAM", &[1]),
            s(b"ANAM", "Bool"), b(b"CNAM", &[1]),
            b(b"UNAM", &[1]), b(b"UNAM", &[3]), b(b"UNAM", &[8]),
            b(b"XNAM", &[8]), b(b"POBA", &[]),
        ];
        let mut c = cand(b"PACK", entries);
        let out = normalize_package(&w, &mut c);
        assert_eq!(sigs(&c), ["PKCU", "ANAM", "PLDT", "ANAM", "CNAM", "UNAM", "UNAM", "XNAM", "POBA"]);
        assert_eq!(c.rec.subs[0].data[..4], 2u32.to_le_bytes(), "data input count follows the kept values");
        assert_eq!((c.rec.subs[5].data[0], c.rec.subs[6].data[0]), (1, 3));
        let kinds: Vec<&str> = out.warnings.iter().map(|w| w.kind).collect();
        assert_eq!(kinds, ["starfield_pack_value_conditions_dropped", "starfield_pack_inputs_not_on_fo4_template"]);
    }

    #[test]
    fn group_formation_targets_are_nulled_and_real_objects_stay() {
        use conv_translate::world::RunConfig;
        // SQ_Followers_GroupFormation_PackIn_FollowPlayerCustom (09C175) and a STAT target.
        let sf = Plugin::from_records("Starfield.esm", &[], &[rec(b"PKIN", 0x9C175, vec![]), rec(b"STAT", 0x61A97, vec![])]).unwrap();
        let config = RunConfig { source_game: "starfield".into(), target_game: "fo4".into(), output_plugin: "Out.esm".into(), target_localized: false };
        let w = World::new(config, Arc::new(sf), false, Default::default(), Vec::new(), Vec::new()).unwrap();
        let ptda = |target: u32| [1i32.to_le_bytes(), target.to_le_bytes(), 0i32.to_le_bytes()].concat();
        let mut c = cand(b"PACK", vec![b(b"PTDA", &ptda(0x9C175)), b(b"PTDA", &ptda(0x61A97))]);
        let out = normalize_package(&w, &mut c);
        assert_eq!(c.rec.subs[0].data, ptda(0));
        assert_eq!(c.rec.subs[1].data, ptda(0x61A97));
        assert_eq!(out.warnings[0].kind, "starfield_pack_group_formation_targets_cleared");
    }

    #[test]
    fn idles_without_an_fo4_namesake_drop_and_leave_idle_lists() {
        use conv_translate::world::RunConfig;
        let sf = Plugin::from_records("Starfield.esm", &[], &[rec(b"IDLE", 0x900, vec![(b"EDID", z("IdleStop"))]), rec(b"IDLE", 0x901, vec![(b"EDID", z("SF_ShipPilotIdle"))])]).unwrap();
        let fo4 = Plugin::from_records("Fallout4.esm", &[], &[rec(b"IDLE", 0x123, vec![(b"EDID", z("IdleStop"))])]).unwrap();
        let config = RunConfig { source_game: "starfield".into(), target_game: "fo4".into(), output_plugin: "Out.esm".into(), target_localized: false };
        let w = World::new(config, Arc::new(sf), false, Default::default(), Vec::new(), vec![Arc::new(fo4)]).unwrap();
        let names = fo4_idle_names(&w);
        let key = |local| FormKey { plugin: w.names.get("Starfield.esm").unwrap(), local };
        let mut idle = cand(b"IDLE", vec![s(b"EDID", "SF_ShipPilotIdle")]);
        idle.source = key(0x901);
        assert!(matches!(drop_unmatched_idle(&names, &w, &mut idle).verdict, conv_translate::world::Verdict::Drop(_)));
        idle.source = key(0x900);
        assert_eq!(drop_unmatched_idle(&names, &w, &mut idle), Outcome::KEEP);

        let idla = Entry { sig: *b"IDLA", data: [0x900u32, 0x901].iter().flat_map(|v| v.to_le_bytes()).collect(), kind: Kind::FormIds, sites: vec![(0, SiteKind::FormRef(key(0x900))), (4, SiteKind::FormRef(key(0x901)))] };
        let mut marker = cand(b"IDLM", vec![b(b"IDLF", &[0]), b(b"IDLC", &[2, 0, 0, 0]), b(b"IDLT", &[0; 4]), idla]);
        let out = idle_list(&names, &w, &mut marker);
        assert_eq!((marker.rec.subs[1].data.as_slice(), marker.rec.subs[3].data.len()), (&[1u8][..], 4));
        assert_eq!(out.warnings[0].kind, "starfield_idle_list_entries_dropped");

        let only = Entry { sig: *b"IDLA", data: 0x901u32.to_le_bytes().to_vec(), kind: Kind::FormIds, sites: vec![(0, SiteKind::FormRef(key(0x901)))] };
        let mut marker = cand(b"IDLM", vec![b(b"IDLF", &[0]), b(b"IDLC", &[1, 0, 0, 0]), b(b"IDLT", &[0; 4]), only]);
        idle_list(&names, &w, &mut marker);
        assert_eq!(sigs(&marker), ["IDLF"]);
    }
}
