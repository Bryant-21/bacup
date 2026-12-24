//! The FNV radiation catalog (`FnvRadiation/<plugin>.json`) the native runtime reads, built after translation from the source
//! `EXPL`/`GMST`/`CREA` records, the run's mapper and the emitted target records (the post-translate world).

use conv_core::error::ConversionError;
use std::collections::BTreeSet;
use std::path::Path;

use conv_core::plugin::{Rec, Sig};
use conv_core::world::{FormKey, World};
use serde::Serialize;

use super::{catalog_key, source_keys, LEGENDS_RUNTIME_DIR};

#[derive(Serialize)]
pub struct FnvRadiationOutput {
    version: u32,
    explosions: Vec<RadiationExplosion>,
    creature_races: BTreeSet<String>,
    settings: RadiationSettings,
    #[serde(skip)]
    plugin: String,
}

#[derive(Serialize)]
struct RadiationExplosion {
    explosion: String,
    level: f32,
    dissipation: f32,
    radius_bs: f32,
}

#[derive(Serialize)]
struct RadiationSettings {
    accumulation_rate: f32,
    decay_rate: f32,
    reevaluation_rate: f32,
    player_max_resistance: f32,
    avoid_threshold: f32,
}

impl FnvRadiationOutput {
    pub fn write(&self, mod_path: &Path) -> Result<(), ConversionError> {
        let directory = mod_path.join(LEGENDS_RUNTIME_DIR).join("FnvRadiation");
        std::fs::create_dir_all(&directory).map_err(ConversionError::external)?;
        let bytes = serde_json::to_vec_pretty(self).map_err(ConversionError::external)?;
        std::fs::write(directory.join(format!("{}.json", self.plugin)), bytes).map_err(ConversionError::external)
    }
}

/// Removes this plugin's `FnvRadiation`/`FnvImageSpace` catalog when the run produced none. `fnv_run`: source FNV, target
/// FO4, source present.
pub fn remove_stale_native_outputs(fnv_run: bool, output_plugin: &str, mod_path: &Path, radiation_present: bool, imagespace_present: bool) -> Result<(), ConversionError> {
    if !fnv_run {
        return Ok(());
    }
    if output_plugin.is_empty() || output_plugin.contains(['/', '\\', ':']) || matches!(output_plugin, "." | "..") {
        return Err(ConversionError::InvalidData("FNV runtime catalog output plugin must be a file name".into()));
    }
    for (directory, present) in [("FnvRadiation", radiation_present), ("FnvImageSpace", imagespace_present)] {
        if !present {
            match std::fs::remove_file(mod_path.join(LEGENDS_RUNTIME_DIR).join(directory).join(format!("{output_plugin}.json"))) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err((e.to_string()).into()),
            }
        }
    }
    Ok(())
}

/// For an FNV→FO4 run with a source plugin. `admitted` is the run's creature-dependency admission check; `ancillary` the
/// creature ancillary `NPC_` reservations as (source, target).
pub fn prepare_fnv_radiation_output(world: &World, admitted: impl Fn(FormKey, &Sig) -> bool, ancillary: &[(FormKey, FormKey)]) -> Result<Option<FnvRadiationOutput>, ConversionError> {
    let mut sources = Vec::new();
    for key in source_keys(world, b"EXPL") {
        if !admitted(key, b"EXPL") {
            continue;
        }
        let rec = world.source_record(key).ok_or(ConversionError::InvalidData("an enumerated source EXPL is unreadable".into()))?;
        if radiation_scalars(&rec)?.is_some() {
            sources.push((key, rec));
        }
    }
    if sources.is_empty() {
        return Ok(None);
    }
    let settings = source_settings(world);
    let mut output = FnvRadiationOutput {
        version: 1,
        explosions: Vec::new(),
        creature_races: BTreeSet::new(),
        settings: RadiationSettings {
            accumulation_rate: setting(&settings, "fRadiationAccumulationRate", 1.0)?,
            decay_rate: setting(&settings, "fRadiationDecayRate", 0.01)?,
            reevaluation_rate: setting(&settings, "fRadiationReevaluationRate", 2.0)?,
            player_max_resistance: setting(&settings, "fPlayerMaxResistance", 85.0)?,
            avoid_threshold: setting(&settings, "fRadiationAvoidThreshold", 50.0)?,
        },
        plugin: world.target.name.clone(),
    };
    let units_per_foot = setting(&settings, "fBSUnitsPerFoot", 22.0)?;
    for (key, rec) in sources {
        let target = world.map_source(key).ok_or_else(|| ConversionError::InvalidData(format!("unmapped FNV radiation explosion {}", catalog_key(world, key))))?;
        require_emitted(world, target, b"EXPL")?;
        let (level, dissipation, radius, in_bs_units) = radiation_scalars(&rec)?.unwrap();
        output.explosions.push(RadiationExplosion {
            explosion: catalog_key(world, target),
            level,
            dissipation,
            radius_bs: if in_bs_units { radius } else { radius * units_per_foot },
        });
    }
    output.explosions.sort_by(|l, r| l.explosion.cmp(&r.explosion));
    // A template proxy (modelless, `race::apply_legacy_creature_race_policy`) takes its race from its
    // template under Use Traits, and that creature is itself in this set; its own RNAM is a placeholder.
    let creatures: BTreeSet<FormKey> =
        source_keys(world, b"CREA").into_iter().filter(|&k| world.source_record(k).is_none_or(|r| r.has(b"MODL") || !r.has(b"TPLT"))).collect();
    // Sorted so a failure names the same record every run.
    let mut targets: BTreeSet<FormKey> = creatures.iter().filter_map(|&k| world.map_source(k)).collect();
    targets.extend(ancillary.iter().filter(|(s, _)| creatures.contains(s)).map(|&(_, t)| t));
    for target in targets {
        let Some(npc) = target_record(world, target) else { continue };
        if npc.sig != *b"NPC_" {
            return Err(ConversionError::InvalidData(format!("FNV creature {} is not an emitted NPC", catalog_key(world, target))));
        }
        let form = |sig: &Sig| npc.first(sig).filter(|d| d.len() >= 4).map(|d| u32::from_le_bytes(d[..4].try_into().unwrap())).filter(|&raw| raw & 0x00FF_FFFF != 0);
        let Some(race) = form(b"RNAM") else {
            return Err(ConversionError::InvalidData(format!("FNV creature {} has no emitted race", catalog_key(world, target))));
        };
        let race = world.target_key(race);
        // Audited donors are FO4 master races, already checked to be RACEs by `race::validate_crea_derived_npc_race`.
        if world.name(race).eq_ignore_ascii_case(&world.target.name) {
            require_emitted(world, race, b"RACE")?;
        }
        output.creature_races.insert(catalog_key(world, race));
    }
    Ok(Some(output))
}

fn target_record(world: &World, key: FormKey) -> Option<Rec> {
    world.target_raw(key).and_then(|raw| world.target_record(raw))
}

fn require_emitted(world: &World, key: FormKey, sig: &Sig) -> Result<(), ConversionError> {
    if !world.name(key).eq_ignore_ascii_case(&world.target.name) || target_record(world, key).is_none_or(|r| r.sig != *sig) {
        return Err(ConversionError::InvalidData(format!("FNV radiation dependency {} was not emitted", catalog_key(world, key))));
    }
    Ok(())
}

/// (level, dissipation, radius, radius in BS units) of a radiation `EXPL`; `None` when the level is 0.
pub fn radiation_scalars(rec: &Rec) -> Result<Option<(f32, f32, f32, bool)>, ConversionError> {
    let bytes = rec.first(b"DATA").ok_or(ConversionError::InvalidData("source radiation explosion has no raw DATA".into()))?;
    if bytes.len() != 52 {
        return Err(ConversionError::InvalidData(format!("source radiation explosion DATA has {} bytes", bytes.len())));
    }
    let [level, dissipation, radius] = [36, 40, 44].map(|o| f32::from_le_bytes(bytes[o..o + 4].try_into().unwrap()));
    if [level, dissipation, radius].iter().any(|v| !v.is_finite() || *v < 0.0) {
        return Err(ConversionError::InvalidData("source radiation explosion has invalid radiation scalars".into()));
    }
    if level == 0.0 {
        return Ok(None);
    }
    let flags = u32::from_le_bytes(bytes[20..24].try_into().unwrap());
    Ok(Some((level, dissipation, radius, flags & 1 != 0)))
}

/// The source `GMST`s as (EditorID, `DATA` bytes), in file order.
pub fn source_settings(world: &World) -> Vec<(String, Vec<u8>)> {
    source_keys(world, b"GMST")
        .into_iter()
        .filter_map(|k| world.source_record(k))
        .filter_map(|r| Some((conv_translate::default::zstring(r.first(b"EDID")?), r.first(b"DATA")?.to_vec())))
        .collect()
}

/// A float setting (the decoder's `Float`, 4 bytes), or `default` when absent.
pub fn setting(settings: &[(String, Vec<u8>)], name: &str, default: f32) -> Result<f32, ConversionError> {
    let Some((_, data)) = settings.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)) else { return Ok(default) };
    let Ok(bytes) = <[u8; 4]>::try_from(data.as_slice()) else { return Err(ConversionError::InvalidData(format!("source setting {name} is not a float"))) };
    let scalar = f32::from_le_bytes(bytes);
    if !scalar.is_finite() || scalar < 0.0 {
        return Err(ConversionError::InvalidData(format!("source setting {name} has invalid value {scalar}")));
    }
    Ok(scalar)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use conv_core::plugin::{Plugin, Sub};

    use super::*;

    fn rec(sig: &Sig, id: u32, subs: Vec<(&Sig, Vec<u8>)>) -> Rec {
        Rec { sig: *sig, form_id: id, flags: 0, version_control: 0, form_version: 0, version2: 0, subs: subs.into_iter().map(|(s, d)| Sub { sig: *s, data: d }).collect() }
    }

    fn explosion(id: u32, bs_units: bool) -> Rec {
        let mut data = vec![0; 52];
        data[20..24].copy_from_slice(&u32::from(bs_units).to_le_bytes());
        data[36..40].copy_from_slice(&5.0_f32.to_le_bytes());
        data[40..44].copy_from_slice(&3.0_f32.to_le_bytes());
        data[44..48].copy_from_slice(&1024.0_f32.to_le_bytes());
        rec(b"EXPL", id, vec![(b"DATA", data)])
    }

    fn z(s: &str) -> Vec<u8> {
        [s.as_bytes(), &[0]].concat()
    }

    /// Admitted radiation explosions only, emitted targets required, races of the source creatures' NPCs, the source settings.
    #[test]
    fn fnv_radiation_catalog_requires_emitted_explosions_and_uses_source_creature_races() {
        let mut source_recs = vec![explosion(0x1000, false), explosion(0x1001, true), rec(b"CREA", 0x1002, vec![]), rec(b"NPC_", 0x1003, vec![])];
        for (i, (name, v)) in [
            ("fRadiationAccumulationRate", 1.25_f32),
            ("fRadiationDecayRate", 0.02),
            ("fRadiationReevaluationRate", 1.5),
            ("fPlayerMaxResistance", 90.0),
            ("fRadiationAvoidThreshold", 45.0),
            ("fBSUnitsPerFoot", 24.0),
        ]
        .into_iter()
        .enumerate()
        {
            source_recs.push(rec(b"GMST", 0x1100 + i as u32, vec![(b"EDID", z(name)), (b"DATA", v.to_le_bytes().to_vec())]));
        }
        let source = Arc::new(Plugin::from_records("FalloutNV.esm", &[], &source_recs).unwrap());
        let npc = |id: u32, race: u32| rec(b"NPC_", id, vec![(b"RNAM", race.to_le_bytes().to_vec())]);
        let target_without = Plugin::from_records("Converted.esm", &[], &[npc(0x2002, 0x3002), rec(b"RACE", 0x3002, vec![]), npc(0x2003, 0x3003), rec(b"RACE", 0x3003, vec![])]).unwrap();
        let mut with_expl = vec![npc(0x2002, 0x3002), rec(b"RACE", 0x3002, vec![]), npc(0x2003, 0x3003), rec(b"RACE", 0x3003, vec![])];
        with_expl.push(explosion(0x2000, false));
        let target_with = Plugin::from_records("Converted.esm", &[], &with_expl).unwrap();

        let world_of = |target: Plugin| {
            let mut w = World::new(target, Vec::new(), Some(source.clone()));
            for (s, t) in [(0x1000, 0x2000), (0x1002, 0x2002), (0x1003, 0x2003)] {
                let (sp, tp) = (w.intern("FalloutNV.esm"), w.intern("Converted.esm"));
                w.add_mapping(FormKey { plugin: sp, local: s }, FormKey { plugin: tp, local: t });
            }
            w
        };
        let w = world_of(target_without);
        let only = |k: FormKey, sig: &Sig| sig == b"EXPL" && k.local == 0x1000;
        assert!(prepare_fnv_radiation_output(&w, |_, _| false, &[]).unwrap().is_none());
        assert!(prepare_fnv_radiation_output(&w, only, &[]).err().unwrap().to_string().contains("was not emitted"));

        let w = world_of(target_with);
        let output = prepare_fnv_radiation_output(&w, only, &[]).unwrap().unwrap();
        let dir = tempfile::tempdir().unwrap();
        output.write(dir.path()).unwrap();
        let path = dir.path().join("F4SE/Plugins/B21_LegendsOfTheWasteland/FnvRadiation/Converted.esm.json");
        let first = source_vfs::read(&path).unwrap();
        let catalog: serde_json::Value = serde_json::from_slice(&first).unwrap();
        assert_eq!(catalog["version"], 1);
        assert_eq!(catalog["explosions"], serde_json::json!([{"explosion": "002000:Converted.esm", "level": 5.0, "dissipation": 3.0, "radius_bs": 24576.0}]));
        assert_eq!(catalog["creature_races"], serde_json::json!(["003002:Converted.esm"]));
        assert_eq!(catalog["settings"]["accumulation_rate"], 1.25);
        assert_eq!(catalog["settings"]["reevaluation_rate"], 1.5);
        assert_eq!(catalog["settings"]["player_max_resistance"], 90.0);
        assert_eq!(catalog["settings"]["avoid_threshold"], 45.0);
        assert!((catalog["settings"]["decay_rate"].as_f64().unwrap() - 0.02).abs() < 1e-8);
        prepare_fnv_radiation_output(&w, only, &[]).unwrap().unwrap().write(dir.path()).unwrap();
        assert_eq!(source_vfs::read(path).unwrap(), first);

        // A template-proxy creature (modelless source CREA with a TPLT) is skipped, its placeholder RNAM unlisted;
        // a creature NPC without RNAM still fails.
        let mut proxy_sources = source_recs.clone();
        proxy_sources[2] = rec(b"CREA", 0x1002, vec![(b"TPLT", 0x1004_u32.to_le_bytes().to_vec())]);
        let proxy_source = Arc::new(Plugin::from_records("FalloutNV.esm", &[], &proxy_sources).unwrap());
        let mut w = World::new(Plugin::from_records("Converted.esm", &[], &with_expl).unwrap(), Vec::new(), Some(proxy_source));
        for (s, t) in [(0x1000, 0x2000), (0x1002, 0x2002)] {
            let (sp, tp) = (w.intern("FalloutNV.esm"), w.intern("Converted.esm"));
            w.add_mapping(FormKey { plugin: sp, local: s }, FormKey { plugin: tp, local: t });
        }
        assert_eq!(prepare_fnv_radiation_output(&w, only, &[]).unwrap().unwrap().creature_races.len(), 0);
        let mut proxy = with_expl.clone();
        proxy[0] = rec(b"NPC_", 0x2002, vec![(b"TPLT", 0x2003_u32.to_le_bytes().to_vec())]);
        let error = prepare_fnv_radiation_output(&world_of(Plugin::from_records("Converted.esm", &[], &proxy).unwrap()), only, &[]).err().unwrap();
        assert!(error.to_string().contains("has no emitted race"));

        // An audited-donor creature keeps its FO4 master race; it is listed under the master, not required in the output.
        let own = |id: u32| 0x0100_0000 | id;
        let donor = vec![npc(own(0x2002), 0x01DB4A), explosion(own(0x2000), false)];
        let mut w = World::new(Plugin::from_records("Converted.esm", &["Fallout4.esm"], &donor).unwrap(), Vec::new(), Some(source.clone()));
        for (s, t) in [(0x1000, 0x2000), (0x1002, 0x2002)] {
            let (sp, tp) = (w.intern("FalloutNV.esm"), w.intern("Converted.esm"));
            w.add_mapping(FormKey { plugin: sp, local: s }, FormKey { plugin: tp, local: t });
        }
        let output = prepare_fnv_radiation_output(&w, only, &[]).unwrap().unwrap();
        assert_eq!(output.creature_races.into_iter().collect::<Vec<_>>(), ["01DB4A:Fallout4.esm"]);
    }

    #[test]
    fn fnv_native_catalog_cleanup_removes_only_absent_current_output_catalogs() {
        let dir = tempfile::tempdir().unwrap();
        let catalogs = dir.path().join(LEGENDS_RUNTIME_DIR);
        for runtime in ["FnvRadiation", "FnvImageSpace", "Magic"] {
            std::fs::create_dir_all(catalogs.join(runtime)).unwrap();
            for plugin in ["Converted.esm", "Unrelated.esm"] {
                std::fs::write(catalogs.join(runtime).join(format!("{plugin}.json")), b"retained").unwrap();
            }
        }
        remove_stale_native_outputs(true, "Converted.esm", dir.path(), false, true).unwrap();
        assert!(!catalogs.join("FnvRadiation/Converted.esm.json").exists());
        assert!(catalogs.join("FnvImageSpace/Converted.esm.json").exists());
        remove_stale_native_outputs(true, "Converted.esm", dir.path(), false, false).unwrap();
        assert!(!catalogs.join("FnvImageSpace/Converted.esm.json").exists());
        for runtime in ["FnvRadiation", "FnvImageSpace", "Magic"] {
            assert_eq!(source_vfs::read(catalogs.join(runtime).join("Unrelated.esm.json")).unwrap(), b"retained");
        }
        assert!(catalogs.join("Magic/Converted.esm.json").exists());
        std::fs::write(catalogs.join("FnvRadiation/Converted.esm.json"), b"retained").unwrap();
        remove_stale_native_outputs(false, "Converted.esm", dir.path(), false, false).unwrap();
        assert!(catalogs.join("FnvRadiation/Converted.esm.json").exists());
        for plugin in ["../Unrelated.esm", "C:Unrelated.esm", "C:\\Unrelated.esm"] {
            assert!(remove_stale_native_outputs(true, plugin, dir.path(), false, false).is_err());
        }
    }
}
