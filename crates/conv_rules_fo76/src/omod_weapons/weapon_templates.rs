//! Carries FO76 keyword-filtered object templates onto the Fallout 4 weapons they map to. FO76 builds its
//! named weapons (Medical Malpractice, Somerset Special, the Survival rewards) from a leveled list holding
//! the base weapon plus an instantiation-filter keyword (`if_tmp_<Name>`). The base weapon carries an
//! object-template combination keyed on that keyword which adds `mod_Custom_<Name>`. When the base weapon's
//! EditorID also exists in Fallout4.esm or a DLC, the mapper points it at the vanilla record and the FO76
//! record, templates included, is never written. This writes a master override of the vanilla weapon with the
//! FO76 combinations vanilla has no equivalent for, plus the FO76 attach points their mods hang from.

use conv_core::error::ConversionError;
use rustc_hash::{FxHashMap, FxHashSet};

use conv_core::plugin::{Plugin, Rec, Sig, Sub};
use conv_core::world::{FormKey, World};

use super::templates::{self, PropertyTarget};
use super::{Ctx, FO76_FO4_FORCED_KEYWORD_SUBSTITUTIONS, Tally, is_source_key, own_form_ids_by_object_id, u32_at};

#[derive(Clone, Debug, Default)]
struct SourceTemplates {
    instance_naming: Option<u32>,
    attach_parent_slots: Vec<u32>,
    keywords: Vec<u32>,
    combinations: Vec<(bool, Vec<u8>)>,
}

#[derive(Default)]
struct Outcome {
    combinations_added: u32,
    source_combination_present: bool,
    unresolved_keywords: u32,
    dropped_includes: u32,
    changed: bool,
}

struct Maps<'m> {
    encoded: &'m FxHashMap<u32, u32>,
    source_targets: &'m FxHashMap<u32, FormKey>,
}

pub fn run(world: &mut World<'_>, ctx: &Ctx) -> Result<Tally, ConversionError> {
    let mut report = Tally::default();
    let Some(source) = world.source.clone().filter(|_| ctx.fo76_to_fo4) else { return Ok(report) };

    let naming_sources: FxHashSet<u32> = own_form_ids_by_object_id(&source, b"INNR").into_iter().collect();
    let mut weapons: Vec<(FormKey, SourceTemplates)> = Vec::new();
    for raw in own_form_ids_by_object_id(&source, b"WEAP") {
        let Some(target) = world.map_source(world.source_key(raw)).filter(|t| !world.is_target_plugin(*t)) else { continue };
        let Some(record) = source.read(raw) else { continue };
        let Some(mut templates) = parse_source_templates(&record.subs) else { continue };
        templates.instance_naming = templates.instance_naming.filter(|raw| naming_sources.contains(raw));
        match weapons.iter_mut().find(|(t, _)| *t == target) {
            Some((_, existing)) => {
                if existing.instance_naming != templates.instance_naming {
                    existing.instance_naming = None;
                }
                existing.attach_parent_slots.extend(templates.attach_parent_slots);
                existing.keywords.extend(templates.keywords);
                existing.combinations.extend(templates.combinations);
            }
            None => weapons.push((target, templates)),
        }
    }
    if weapons.is_empty() {
        return Ok(report);
    }

    let mut encoded = templates::encoded_targets(world);
    let own = world.target.own_index();
    for local in world.target.own_object_ids().filter(|local| *local != 0) {
        encoded.entry(local).or_insert((own << 24) | local);
    }
    let source_targets: FxHashMap<u32, FormKey> =
        world.mappings().filter(|(s, _)| is_source_key(world, *s)).map(|(s, t)| (s.local, t)).collect();
    let maps = Maps { encoded: &encoded, source_targets: &source_targets };
    let first_master = world.masters.first().cloned();
    let mut is_valid_first_master =
        |raw: u32| raw == 0 || raw >> 24 != 0 || first_master.as_ref().is_none_or(|m| m.is_empty() || m.contains(raw));
    let naming_rules: FxHashSet<FormKey> =
        world.target_form_ids(b"INNR").into_iter().map(|id| world.target_key(id)).filter(|k| world.is_target_plugin(*k)).collect();

    let mut added = Vec::new();
    let mut replaced = Vec::new();
    let mut total = Outcome::default();
    let mut weapons_bridged = 0u32;
    for (target, source_templates) in &weapons {
        let target = *target;
        let existing = world.target_raw(target).and_then(|raw| world.target_record(raw)).filter(|r| r.sig == *b"WEAP");
        let exists = existing.is_some();
        let master = world.masters.iter().find(|m| m.name.eq_ignore_ascii_case(world.name(target)));
        let master_record = || master.and_then(|m| m.read((m.own_index() << 24) | target.local).map(|r| renumbered(world, m, r)));
        let draft = match existing.clone() {
            Some(record) => record,
            None => {
                if master.is_none() {
                    continue;
                }
                let Some(record) = master_record() else {
                    report.warnings.push(format!("bridge_fo76_weapon_object_templates:{:06X}:vanilla_weapon_unreadable", target.local));
                    continue;
                };
                record
            }
        };
        let donor_inrd = || master_record().map(|r| r.first(b"INRD").map(<[u8]>::to_vec));
        let mut decide = draft;
        let outcome = bridge(world, &mut decide, source_templates, &maps, &mut is_valid_first_master, &naming_rules, exists, &donor_inrd);
        total.unresolved_keywords += outcome.unresolved_keywords;
        total.dropped_includes += outcome.dropped_includes;
        if !outcome.changed {
            continue;
        }
        total.combinations_added += outcome.combinations_added;
        weapons_bridged += 1;
        if exists {
            replaced.push(decide);
        } else {
            added.push((target, source_templates));
        }
    }

    for (target, source_templates) in added {
        let mut record = world.master_record_for_target(target)?;
        bridge(world, &mut record, source_templates, &maps, &mut is_valid_first_master, &naming_rules, false, &|| None);
        report.upserts.push(record);
        report.added += 1;
    }
    report.changed = replaced.len() as u32;
    report.upserts.extend(replaced);
    report.message = Some(format!(
        "fo76_weapon_object_templates:weapons={weapons_bridged};combinations={};unresolved_keywords={};dropped_includes={}",
        total.combinations_added, total.unresolved_keywords, total.dropped_includes
    ));
    Ok(report)
}

fn renumbered(world: &World<'_>, master: &Plugin, mut record: Rec) -> Rec {
    let fix = |raw: u32| {
        if raw == 0 {
            return 0;
        }
        let name = master.masters.get((raw >> 24) as usize).unwrap_or(&master.name);
        world.plugin_id(name).and_then(|plugin| world.target_raw(FormKey { plugin, local: raw & 0x00FF_FFFF })).unwrap_or(raw)
    };
    record.form_id = fix(record.form_id);
    for Sub { sig, data } in &mut record.subs {
        match &*sig {
            b"APPR" | b"KWDA" | b"INRD" => {
                for chunk in data.chunks_exact_mut(4) {
                    let raw = fix(u32::from_le_bytes((&*chunk).try_into().unwrap()));
                    chunk.copy_from_slice(&raw.to_le_bytes());
                }
            }
            b"OBTS" => {
                if let Some(keywords) = templates::keywords(data) {
                    for (i, raw) in keywords.into_iter().enumerate() {
                        data[16 + i * 4..20 + i * 4].copy_from_slice(&fix(raw).to_le_bytes());
                    }
                }
            }
            _ => {}
        }
    }
    record
}

fn parse_source_templates(subrecords: &[Sub]) -> Option<SourceTemplates> {
    let mut t = SourceTemplates::default();
    let (mut in_block, mut editor_only) = (false, false);
    let ids = |data: &[u8]| data.chunks_exact(4).map(|r| u32::from_le_bytes(r.try_into().unwrap())).collect::<Vec<_>>();
    for Sub { sig, data } in subrecords {
        match sig {
            b"INRD" if !in_block && data.len() == 4 => t.instance_naming = u32_at(data, 0),
            b"APPR" if !in_block => t.attach_parent_slots.extend(ids(data)),
            b"KWDA" if !in_block => t.keywords.extend(ids(data)),
            b"OBTE" => in_block = true,
            b"STOP" => in_block = false,
            b"OBTF" if in_block => editor_only = true,
            b"OBTS" if in_block => {
                if templates::keywords(data).is_some_and(|k| !k.is_empty()) {
                    t.combinations.push((editor_only, data.clone()));
                }
                editor_only = false;
            }
            _ => {}
        }
    }
    (!t.combinations.is_empty() || !material_keywords(&t.keywords).is_empty()).then_some(t)
}

fn material_keywords(keywords: &[u32]) -> Vec<u32> {
    keywords
        .iter()
        .copied()
        .filter(|raw| FO76_FO4_FORCED_KEYWORD_SUBSTITUTIONS.iter().any(|(source, _, _)| *source == raw & 0x00FF_FFFF))
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn bridge(
    world: &World<'_>,
    record: &mut Rec,
    source: &SourceTemplates,
    maps: &Maps<'_>,
    is_valid_first_master: &mut dyn FnMut(u32) -> bool,
    naming_rules: &FxHashSet<FormKey>,
    exists: bool,
    donor_inrd: &dyn Fn() -> Option<Option<Vec<u8>>>,
) -> Outcome {
    let mut outcome = Outcome::default();
    let subs = &mut record.subs;
    let range = subs.iter().position(|s| s.sig == *b"OBTE").zip(subs.iter().position(|s| s.sig == *b"STOP"));
    let mut appended: Vec<Sub> = Vec::new();
    if let Some((count_index, stop_index)) = range {
        let mut known: Vec<Vec<u32>> = subs[count_index..stop_index]
            .iter()
            .filter(|s| s.sig == *b"OBTS")
            .filter_map(|s| templates::keywords(&s.data).map(sorted))
            .collect();
        for (editor_only, obts) in &source.combinations {
            let Some(source_keywords) = templates::keywords(obts) else { continue };
            let Some(target_keywords) =
                source_keywords.iter().map(|raw| maps.encoded.get(&(raw & 0x00FF_FFFF)).copied()).collect::<Option<Vec<_>>>().map(sorted)
            else {
                outcome.unresolved_keywords += 1;
                continue;
            };
            if known.contains(&target_keywords) {
                outcome.source_combination_present = true;
                continue;
            }
            let mut obts = obts.clone();
            let Some(dropped) = templates::retain_includes(&mut obts, |raw| maps.encoded.contains_key(&(raw & 0x00FF_FFFF))) else {
                continue;
            };
            outcome.dropped_includes += dropped;
            templates::rewrite_obts(&mut obts, maps.encoded, is_valid_first_master);
            templates::strip_template_property_rows(&mut obts, PropertyTarget::Weapon);
            if *editor_only {
                appended.push(Sub { sig: *b"OBTF", data: Vec::new() });
            }
            appended.push(Sub { sig: *b"OBTS", data: obts });
            known.push(target_keywords);
            outcome.combinations_added += 1;
            outcome.source_combination_present = true;
        }
        if !appended.is_empty() {
            let count = u32_at(&subs[count_index].data, 0).unwrap_or(0) + outcome.combinations_added;
            write_u32(&mut subs[count_index].data, count);
            subs.splice(stop_index..stop_index, appended);
            outcome.changed = true;
        }
    }
    let carries_material = !material_keywords(&source.keywords).is_empty();
    if outcome.combinations_added > 0 || carries_material {
        outcome.changed |= add_form_ids(world, subs, b"APPR", &source.attach_parent_slots, maps);
    }
    let material = material_keywords(&source.keywords);
    if !material.is_empty() && add_form_ids(world, subs, b"KWDA", &material, maps) {
        let count = sub_len(subs, b"KWDA") / 4;
        if let Some(size) = subs.iter_mut().find(|s| s.sig == *b"KSIZ") {
            write_u32(&mut size.data, count as u32);
        }
        outcome.changed = true;
    }

    let naming = source
        .instance_naming
        .filter(|_| outcome.source_combination_present)
        .map(|raw| world.source_key(raw))
        .and_then(|key| world.map_source(key))
        .filter(|key| naming_rules.contains(key));
    if let Some(naming) = naming
        && let Some(expected) = world.target_raw(naming).map(|r| r.to_le_bytes().to_vec())
    {
        let current = subs.iter().find(|s| s.sig == *b"INRD").map(|s| s.data.clone());
        if current.as_ref() != Some(&expected) {
            // An existing override may carry another mod's naming rules.
            if !exists || donor_inrd().is_some_and(|donor| donor == current) {
                match subs.iter_mut().find(|s| s.sig == *b"INRD") {
                    Some(s) => s.data = expected,
                    None => {
                        let at = subs.iter().position(|s| s.sig == *b"OBTE").unwrap_or(subs.len());
                        subs.insert(at, Sub { sig: *b"INRD", data: expected });
                    }
                }
                outcome.changed = true;
            }
        }
    }
    outcome
}

fn sub_len(subs: &[Sub], sig: &Sig) -> usize {
    subs.iter().find(|s| s.sig == *sig).map_or(0, |s| s.data.len())
}

fn add_form_ids(world: &World<'_>, subs: &mut [Sub], sig: &Sig, source_ids: &[u32], maps: &Maps<'_>) -> bool {
    let Some(Sub { data, .. }) = subs.iter_mut().find(|s| s.sig == *sig) else { return false };
    let mut present: Vec<u32> = data.chunks_exact(4).map(|r| u32::from_le_bytes(r.try_into().unwrap())).collect();
    let mut added = false;
    for target in source_ids.iter().filter_map(|raw| maps.source_targets.get(&(raw & 0x00FF_FFFF))) {
        let Some(encoded) = world.target_raw(*target) else { continue };
        if !present.contains(&encoded) {
            present.push(encoded);
            data.extend_from_slice(&encoded.to_le_bytes());
            added = true;
        }
    }
    added
}

fn write_u32(data: &mut Vec<u8>, value: u32) {
    if data.len() >= 4 {
        data[..4].copy_from_slice(&value.to_le_bytes());
    } else {
        *data = value.to_le_bytes().to_vec();
    }
}

fn sorted(mut v: Vec<u32>) -> Vec<u32> {
    v.sort_unstable();
    v
}
