//! The legacy creature stat catalog (`LegacyStats/<plugin>.json`) and its level marker `AVIF`, built after translation. Source
//! records come decoded from the translator world (for the template plan); target records, the mapper and the marker
//! allocation from the post-translate world. Keys cross between the two by plugin name ([`StableFormKey`]).

use conv_core::error::ConversionError;
use std::collections::BTreeMap;
use std::path::Path;

use conv_core::plugin::{Rec, Sub};
use conv_core::world::{FormKey as OutKey, World as Out};
use conv_translate::default::Decoder;
use conv_translate::driver::Cand;
use conv_translate::world::World;
use serde::Serialize;

use super::radiation::{setting, source_settings};
use super::{catalog_key, LEGENDS_RUNTIME_DIR};
use crate::translate::creatures::catalog::{LegacyCreatureGame, StableFormKey};
use crate::translate::creatures::templates::{resolve_template_plan, LegacyTemplatePlan, LegacyTemplateProfile};
use crate::translate::Family;

pub const MARKER_EDITOR_ID: &str = "B21_LegacyCreatureAttributeLevel";

#[derive(Serialize)]
pub struct LegacyActorStatsOutput {
    pub version: u32,
    pub source_game: String,
    pub actor_level: String,
    pub actors: Vec<ActorStats>,
    #[serde(skip)]
    plugin: String,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ActorStats {
    pub npc: String,
    pub race: String,
    pub health: u16,
    pub pc_level_mult: bool,
    pub level: u16,
    pub min_level: u16,
    pub max_level: u16,
    pub special: [u8; 7],
    pub ap_base: f32,
    pub ap_mult: f32,
}

impl LegacyActorStatsOutput {
    pub fn write(&self, mod_path: &Path) -> Result<(), ConversionError> {
        let directory = mod_path.join(LEGENDS_RUNTIME_DIR).join("LegacyStats");
        std::fs::create_dir_all(&directory).map_err(ConversionError::external)?;
        std::fs::write(directory.join(format!("{}.json", self.plugin)), serde_json::to_vec_pretty(self).map_err(ConversionError::external)?).map_err(|e| ConversionError::external(e))
    }
}

/// The source `CREA` and `LVLC` records, decoded, by key.
pub fn source_creatures(src: &World) -> BTreeMap<StableFormKey, Cand> {
    let decoder = Decoder::new(src);
    let mut owned = BTreeMap::new();
    for sig in [b"CREA", b"LVLC"] {
        for &raw in src.source.form_ids(sig) {
            let Some(rec) = src.source.read(raw) else { continue };
            let d = decoder.decode(src, &rec);
            let key = StableFormKey::of(src, d.trec.key);
            owned.insert(key, Cand::new(d.trec.key, d.trec, d.kinds));
        }
    }
    owned
}

fn out_key(out: &Out, key: &StableFormKey) -> Option<OutKey> {
    Some(OutKey { plugin: out.plugin_id(&key.plugin)?, local: key.local })
}

fn is_output_key(out: &Out, key: OutKey) -> bool {
    out.name(key).eq_ignore_ascii_case(&out.target.name)
}

fn target_record(out: &Out, key: OutKey) -> Option<Rec> {
    out.target_raw(key).and_then(|raw| out.target_record(raw))
}

fn emitted(out: &Out, key: OutKey) -> Result<Rec, ConversionError> {
    if !is_output_key(out, key) {
        return Err(ConversionError::InvalidData("legacy actor stats reference is not owned by the output plugin".into()));
    }
    target_record(out, key).ok_or_else(|| ConversionError::InvalidData(format!("legacy actor stats reference {} was not emitted", catalog_key(out, key))))
}

/// The first non-null FormID of the subrecord on a target record. `LVLO` (FO4: level, pad, reference, count, …) holds it
/// at 4; the others at 0.
fn reference(out: &Out, rec: &Rec, sig: &[u8; 4]) -> Option<OutKey> {
    let data = rec.first(sig)?;
    let at = if sig == b"LVLO" { 4 } else { 0 };
    let raw = u32::from_le_bytes(data.get(at..at + 4)?.try_into().ok()?);
    (raw & 0x00FF_FFFF != 0).then(|| out.target_key(raw))
}

/// `Ok(None)` when no converted creature has a stat profile to publish. `user_mod`: the source is a mod on a converted
/// base, whose game settings live in the base masters the run does not load.
pub fn prepare(src: &World, family: Family, out: &mut Out, user_mod: bool) -> Result<Option<LegacyActorStatsOutput>, ConversionError> {
    let game = match family {
        Family::Fnv => LegacyCreatureGame::Fnv,
        Family::Fo3 => LegacyCreatureGame::Fo3,
        Family::Oblivion => LegacyCreatureGame::Oblivion,
    };
    let owned = source_creatures(src);
    let records: BTreeMap<StableFormKey, &Cand> = owned.iter().map(|(k, c)| (k.clone(), c)).collect();
    let mut pairs: Vec<(LegacyTemplateProfile, Rec)> = Vec::new();
    for key in records.iter().filter(|(_, c)| c.source_sig == *b"CREA").map(|(k, _)| k) {
        let Some(target) = out_key(out, key).and_then(|k| out.map_source(k)) else { continue };
        let Some(npc) = target_record(out, target) else { continue };
        if npc.sig != *b"NPC_" {
            continue;
        }
        let Some(race) = reference(out, &npc, b"RNAM") else { continue };
        if !is_output_key(out, race) {
            continue;
        }
        let plan = resolve_template_plan(src, key, game, &records)?;
        match &plan {
            LegacyTemplatePlan::Creature(profile) => pairs.push((profile.clone(), npc)),
            LegacyTemplatePlan::Base(_) => {}
            LegacyTemplatePlan::Leveled { .. } => {
                let list = reference(out, &npc, b"TPLT").ok_or(ConversionError::InvalidData("converted legacy template wrapper has no TPLT".into()))?;
                collect_selected_profiles(out, &plan, list, &mut pairs)?;
            }
        }
    }
    if pairs.is_empty() {
        return Ok(None);
    }
    let (ap_base, ap_mult) = action_point_settings(&source_settings(out), user_mod)?;
    let mut actors: BTreeMap<(String, String), ActorStats> = BTreeMap::new();
    for (profile, npc) in pairs {
        let owner = &profile.owners[1];
        let source = records
            .iter()
            .find(|(k, _)| k.local == owner.local && k.plugin.eq_ignore_ascii_case(&owner.plugin))
            .map(|(_, c)| *c)
            .ok_or(ConversionError::InvalidData("legacy actor Stats owner is absent".into()))?;
        let race = reference(out, &npc, b"RNAM").ok_or(ConversionError::InvalidData("selected legacy NPC has no RACE".into()))?;
        if emitted(out, race)?.sig != *b"RACE" {
            return Err(ConversionError::InvalidData("selected legacy NPC race was not emitted".into()));
        }
        let npc_key = out.target_key(npc.form_id);
        let row = actor_stats(&profile, source, catalog_key(out, npc_key), catalog_key(out, race), ap_base, ap_mult)?;
        let key = (row.npc.clone(), row.race.clone());
        if let Some(previous) = actors.insert(key, row.clone())
            && previous != row
        {
            return Err(ConversionError::Conflict("selected legacy NPC has conflicting source stat profiles".into()));
        }
    }
    let marker = ensure_marker(out)?;
    Ok(Some(LegacyActorStatsOutput {
        version: 1,
        source_game: family.game().to_string(),
        actor_level: catalog_key(out, marker),
        actors: actors.into_values().collect(),
        plugin: out.target.name.clone(),
    }))
}

/// `fAVDActionPointsBase`/`Mult`. A base run reads the winning source values; a user mod that does not edit them
/// keeps its masters' (FalloutNV.esm and Fallout3.esm both ship 65 and 3, the defaults here).
fn action_point_settings(settings: &[(String, Vec<u8>)], user_mod: bool) -> Result<(f32, f32), ConversionError> {
    for name in ["fAVDActionPointsBase", "fAVDActionPointsMult"] {
        if !user_mod && !settings.iter().any(|(k, _)| k.eq_ignore_ascii_case(name)) {
            return Err(ConversionError::InvalidData(format!("legacy actor stats require the winning source {name}")));
        }
    }
    Ok((setting(settings, "fAVDActionPointsBase", 65.0)?, setting(settings, "fAVDActionPointsMult", 3.0)?))
}

fn collect_selected_profiles(out: &Out, plan: &LegacyTemplatePlan, target: OutKey, output: &mut Vec<(LegacyTemplateProfile, Rec)>) -> Result<(), ConversionError> {
    // A base-game entry is the converted base's own NPC, whose stats that base publishes.
    if matches!(plan, LegacyTemplatePlan::Base(_)) {
        return Ok(());
    }
    let record = emitted(out, target)?;
    match plan {
        LegacyTemplatePlan::Creature(profile) => {
            if record.sig != *b"NPC_" {
                return Err(ConversionError::InvalidData("selected template branch did not emit an NPC".into()));
            }
            output.push((profile.clone(), record));
        }
        LegacyTemplatePlan::Base(_) => {}
        LegacyTemplatePlan::Leveled { entries, .. } => {
            if record.sig != *b"LVLN" {
                return Err(ConversionError::InvalidData("selected template branch did not emit an LVLN".into()));
            }
            let targets = record
                .subs
                .iter()
                .filter(|s| s.sig == *b"LVLO")
                .map(|s| {
                    s.data
                        .get(4..8)
                        .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
                        .filter(|raw| raw & 0x00FF_FFFF != 0)
                        .map(|raw| out.target_key(raw))
                        .ok_or_else(|| ConversionError::InvalidData("target LVLN has an unresolved entry".to_string()))
                })
                .collect::<Result<Vec<_>, _>>()?;
            if targets.len() != entries.len() {
                return Err(ConversionError::InvalidData("source and target template branch counts differ".into()));
            }
            for (entry, target) in entries.iter().zip(targets) {
                collect_selected_profiles(out, entry, target, output)?;
            }
        }
    }
    Ok(())
}

/// A source `DATA`/`ACBS` integer at its legacy byte offset.
fn number(c: &Cand, sig: &[u8; 4], name: &str, offset: usize, width: usize) -> Result<u32, ConversionError> {
    let data = c.rec.first(sig).ok_or_else(|| ConversionError::Missing(format!("source creature is missing {}", String::from_utf8_lossy(sig))))?;
    if data.len() < offset + width {
        return Err(ConversionError::InvalidData(format!("source creature field {name} has an invalid layout")));
    }
    Ok(if width == 1 { data[offset].into() } else { u16::from_le_bytes(data[offset..offset + 2].try_into().unwrap()).into() })
}

fn actor_stats(profile: &LegacyTemplateProfile, source: &Cand, npc: String, race: String, ap_base: f32, ap_mult: f32) -> Result<ActorStats, ConversionError> {
    let mut special = [0; 7];
    for (index, name) in ["attribute_strength", "attribute_perception", "attribute_endurance", "attribute_charisma", "attribute_intelligence", "attribute_agility", "attribute_luck"].into_iter().enumerate() {
        special[index] = u8::try_from(number(source, b"DATA", name, 10 + index, 1)?).map_err(|_| ConversionError::InvalidData("source SPECIAL is outside u8".into()))?;
    }
    Ok(ActorStats {
        npc,
        race,
        // GECK writes an int32 (xEdit's "unused" bytes are its high half); 100000 stays unkillable at u16::MAX.
        health: (number(source, b"DATA", "health", 4, 2)? | number(source, b"DATA", "health", 6, 2)? << 16).min(u32::from(u16::MAX)) as u16,
        pc_level_mult: profile.actor_flags & 0x80 != 0,
        level: number(source, b"ACBS", "level", 8, 2)? as u16,
        min_level: number(source, b"ACBS", "calc_min", 10, 2)? as u16,
        max_level: number(source, b"ACBS", "calc_max", 12, 2)? as u16,
        special,
        ap_base,
        ap_mult,
    })
}

/// The output's `B21_LegacyCreatureAttributeLevel` AVIF, added once.
fn ensure_marker(out: &mut Out) -> Result<OutKey, ConversionError> {
    for raw in out.target_form_ids(b"AVIF") {
        let key = out.target_key(raw);
        let rec = emitted(out, key)?;
        if rec.first(b"EDID").is_some_and(|e| conv_translate::default::zstring(e) == MARKER_EDITOR_ID) {
            return Ok(key);
        }
    }
    let raw = crate::try_keyed_id(out, "AVIF.singleton", MARKER_EDITOR_ID)?;
    let mut edid = MARKER_EDITOR_ID.as_bytes().to_vec();
    edid.push(0);
    let subs = vec![
        Sub { sig: *b"EDID", data: edid },
        Sub { sig: *b"NAM0", data: 0.0_f32.to_le_bytes().to_vec() },
        Sub { sig: *b"AVFL", data: 0x2000_u32.to_le_bytes().to_vec() },
        Sub { sig: *b"NAM1", data: 8_u32.to_le_bytes().to_vec() },
    ];
    out.try_add(Rec { sig: *b"AVIF", form_id: raw, flags: 0, version_control: 0, form_version: 131, version2: 0, subs })?;
    Ok(out.target_key(raw))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use conv_core::plugin::Plugin;
    use conv_translate::world::RunConfig;

    use super::*;

    fn rec(sig: &[u8; 4], id: u32, subs: Vec<(&[u8; 4], Vec<u8>)>) -> Rec {
        Rec { sig: *sig, form_id: id, flags: 0, version_control: 0, form_version: 15, version2: 0, subs: subs.into_iter().map(|(s, d)| Sub { sig: *s, data: d }).collect() }
    }

    fn z(s: &str) -> Vec<u8> {
        [s.as_bytes(), &[0]].concat()
    }

    /// A leveled template wrapper publishes the stats of each selected branch NPC, plus the level marker AVIF (added once). The
    /// planner reads the template flags at ACBS 22.
    #[test]
    fn a_user_mod_without_action_point_settings_keeps_its_masters_values() {
        assert!(action_point_settings(&[], false).is_err());
        assert_eq!(action_point_settings(&[], true).unwrap(), (65.0, 3.0));
        let edited = [("fAVDActionPointsBase".to_string(), 80.0_f32.to_le_bytes().to_vec())];
        assert_eq!(action_point_settings(&edited, true).unwrap(), (80.0, 3.0));
    }

    #[test]
    fn legacy_actor_stats_catalog_preserves_selected_template_stats_and_marker() {
        let mut source_recs = Vec::new();
        for (local, health, level, agility) in [(0x800u32, 999_u16, 1_u16, 1_u8), (0x801, 40, 1500, 7), (0x802, 125, 12, 3)] {
            let mut acbs = vec![0; 24];
            acbs[..4].copy_from_slice(&(if local == 0x801 { 0x80_u32 } else { 0 }).to_le_bytes());
            acbs[8..10].copy_from_slice(&level.to_le_bytes());
            acbs[10..12].copy_from_slice(&2_u16.to_le_bytes());
            acbs[12..14].copy_from_slice(&30_u16.to_le_bytes());
            if local == 0x800 {
                acbs[22..24].copy_from_slice(&2_u16.to_le_bytes());
            }
            let mut data = vec![0; 17];
            data[4..6].copy_from_slice(&health.to_le_bytes());
            data[10..17].copy_from_slice(&[5, 6, 7, 8, 9, agility, 4]);
            let mut subs = vec![(b"EDID", z(&format!("Source{local:X}"))), (b"ACBS", acbs), (b"DATA", data)];
            if local == 0x800 {
                subs.push((b"TPLT", 0x900u32.to_le_bytes().to_vec()));
            }
            source_recs.push(rec(b"CREA", local, subs));
        }
        let mut lvlo = Vec::new();
        for (level, local) in [(1_u16, 0x801u32), (10, 0x802)] {
            let mut b = vec![0; 12];
            b[..2].copy_from_slice(&level.to_le_bytes());
            b[4..8].copy_from_slice(&local.to_le_bytes());
            b[8..10].copy_from_slice(&1_u16.to_le_bytes());
            lvlo.push((b"LVLO", b));
        }
        let mut list = vec![(b"EDID", z("SourceVariants"))];
        list.extend(lvlo);
        source_recs.push(rec(b"LVLC", 0x900, list));
        source_recs.push(rec(b"GMST", 0xA00, vec![(b"EDID", z("fAVDActionPointsBase")), (b"DATA", 65.0_f32.to_le_bytes().to_vec())]));
        source_recs.push(rec(b"GMST", 0xA01, vec![(b"EDID", z("fAVDActionPointsMult")), (b"DATA", 3.0_f32.to_le_bytes().to_vec())]));
        let source = Arc::new(Plugin::from_records("FalloutNV.esm", &[], &source_recs).unwrap());
        let fo4 = Arc::new(Plugin::from_records("Fallout4.esm", &[], &[]).unwrap());
        let config = RunConfig { source_game: "fnv".into(), target_game: "fo4".into(), output_plugin: "Converted.esm".into(), target_localized: true };
        let src = World::new(config, source.clone(), false, Default::default(), Vec::new(), vec![fo4.clone()]).unwrap();

        // Target ids: own index 1 (after Fallout4.esm).
        let t = |local: u32| 0x0100_0000 | local;
        let mut target_recs = vec![rec(b"RACE", t(0x2000), vec![(b"EDID", z("TargetRace2000"))]), rec(b"RACE", t(0x2001), vec![(b"EDID", z("TargetRace2001"))])];
        for (local, race) in [(0x2100, 0x2000), (0x2101, 0x2000), (0x2102, 0x2001)] {
            let mut subs = vec![(b"EDID", z(&format!("TargetNpc{local:X}"))), (b"RNAM", t(race).to_le_bytes().to_vec())];
            if local == 0x2100 {
                subs.push((b"TPLT", t(0x2200).to_le_bytes().to_vec()));
            }
            target_recs.push(rec(b"NPC_", t(local), subs));
        }
        let mut lvln = vec![(b"EDID", z("TargetVariants"))];
        for (level, local) in [(1_u16, 0x2101), (10, 0x2102)] {
            let mut b = vec![0; 12];
            b[..2].copy_from_slice(&level.to_le_bytes());
            b[4..8].copy_from_slice(&t(local).to_le_bytes());
            b[8..10].copy_from_slice(&1_u16.to_le_bytes());
            lvln.push((b"LVLO", b));
        }
        target_recs.push(rec(b"LVLN", t(0x2200), lvln));
        let target = Plugin::from_records("Converted.esm", &["Fallout4.esm"], &target_recs).unwrap();
        let mut out = Out::new(target, vec![fo4], Some(source));
        let (sp, tp) = (out.intern("FalloutNV.esm"), out.intern("Converted.esm"));
        out.add_mapping(OutKey { plugin: sp, local: 0x800 }, OutKey { plugin: tp, local: 0x2100 });

        let output = prepare(&src, Family::Fnv, &mut out, false).unwrap().unwrap();
        assert_eq!(output.actors.len(), 2);
        assert_eq!(output.actors[0].npc, "002101:Converted.esm");
        assert_eq!(output.actors[0].race, "002000:Converted.esm");
        assert_eq!(output.actors[0].health, 40);
        assert_eq!(output.actors[0].level, 1500);
        assert!(output.actors[0].pc_level_mult);
        assert_eq!(output.actors[0].special, [5, 6, 7, 8, 9, 7, 4]);
        assert_eq!(output.actors[1].health, 125);
        assert_eq!(output.actors[1].race, "002001:Converted.esm");
        assert!(!output.actors[1].pc_level_mult);
        assert_eq!(output.actors[1].ap_mult, 3.0);
        let repeated = prepare(&src, Family::Fnv, &mut out, false).unwrap().unwrap();
        assert_eq!(repeated.actor_level, output.actor_level);
        assert_eq!(repeated.actors, output.actors);
        assert_eq!(out.target_form_ids(b"AVIF").len(), 1, "the marker is added once");
        let marker = out.target_record(out.target_form_ids(b"AVIF")[0]).unwrap();
        assert_eq!(marker.first(b"AVFL"), Some(&0x2000_u32.to_le_bytes()[..]));
    }
}
