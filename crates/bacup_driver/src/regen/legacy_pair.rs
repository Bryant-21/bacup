//! `fo3:fo4` builds FO3.esm on `fnv:fo4`'s FNV.esm (Tale of Two Wastelands style). The dependency must be built first and
//! under the same pair rules; the FO3 records the retarget table names are dropped by the merge and every reference to
//! them is seeded onto the FNV.esm record with the table's EditorID.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use conv_core::plugin::{Plugin, Sig, Sub};
use conv_rules_legacy::fo3_retarget::{self, Retarget, SourceKey};
use conversion_native::merge_sources::merged_ids;

use crate::api::PairId;
use crate::model::source_pairs::{SourcePair, get_pair, source_pairs};
use crate::regen::RegenError;

/// Bump when a legacy Fallout rule that FO3.esm's references into FNV.esm depend on changes outside the
/// retarget table, the FNV DLC slots and FNV's merged-ids registry (all hashed already).
pub const LEGACY_FALLOUT_RULES_VERSION: u32 = 1;

pub fn source_id_map_path(output_root: &Path) -> PathBuf {
    output_root.join("debug").join("source_id_map.json")
}

/// The rules version, the retarget table, FNV's DLC id slots and the lines of its merged-ids registry (FO3.esm names FNV
/// DLC records by the ids it pins; its comment header changes nothing).
pub fn legacy_fallout_pair_rules() -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(&LEGACY_FALLOUT_RULES_VERSION.to_le_bytes());
    hasher.update(fo3_retarget::TABLE_JSON.as_bytes());
    let merge = get_pair(PairId::FnvFo4).merge.as_ref();
    for (name, slot) in merge.map_or(&[][..], |merge| merge.dlc_id_slots) {
        hasher.update(name.as_bytes());
        hasher.update(&[0]);
        hasher.update(&slot.to_le_bytes());
    }
    let registry = merge.map_or("", |merge| merged_ids::shipped_registry_text(merge.merged_name));
    for line in registry.lines().filter(|line| !line.is_empty() && !line.starts_with('#')) {
        hasher.update(line.trim_end_matches('\r').as_bytes());
        hasher.update(&[0]);
    }
    hasher.finalize().to_hex().to_string()
}

/// The stamp a pair's merge writes into `source_id_map.json`: only a pair another pair depends on has one.
pub fn pair_rules_stamp(pair: &SourcePair) -> Option<String> {
    source_pairs().iter().any(|other| other.depends_on == Some(pair.pair_id)).then(legacy_fallout_pair_rules)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PairDependency {
    pub pair_id: PairId,
    pub plugin_name: &'static str,
    pub plugin: PathBuf,
}

/// The dependency of `pair`, checked: its plugin is in the sibling mod folder, its `source_id_map.json`
/// carries the current pair rules, and the plugin is not older than that map (a run that failed after
/// its merge). `None` for a pair without a dependency.
pub fn check_pair_dependency(pair: &SourcePair, output_root: &Path) -> Result<Option<PairDependency>, RegenError> {
    let Some(dep_id) = pair.depends_on else { return Ok(None) };
    let dep = get_pair(dep_id);
    let dep_root = output_root.parent().unwrap_or(Path::new("")).join(dep.output_mod_name);
    let plugin_name = dep.output_plugin_name();
    let plugin = dep_root.join(plugin_name);
    let map = source_id_map_path(&dep_root);
    let first = format!("run {} first", dep_id.as_str());
    let plugin_time = std::fs::metadata(&plugin)
        .and_then(|meta| meta.modified())
        .map_err(|_| RegenError::NotFound(format!("{} masters {}, which is missing ({}); {first}", pair.pair_id.as_str(), plugin.display(), plugin_name)))?;
    let map_text = source_vfs::read(&map)
        .map_err(|_| RegenError::NotFound(format!("{} is missing; {first}", map.display())))?;
    let stamp = serde_json::from_slice::<serde_json::Value>(&map_text)
        .ok()
        .and_then(|json| json.get("pair_rules")?.as_str().map(str::to_owned));
    if stamp.as_deref() != Some(legacy_fallout_pair_rules().as_str()) {
        return Err(RegenError::Invalid(format!(
            "{} was built under other pair rules than this build's ({}); {first}",
            plugin.display(),
            map.display()
        )));
    }
    let map_time = std::fs::metadata(&map).and_then(|meta| meta.modified())?;
    if plugin_time < map_time {
        return Err(RegenError::Invalid(format!(
            "{} is older than {} (the last {} run failed after its merge); {first}",
            plugin.display(),
            map.display(),
            dep_id.as_str()
        )));
    }
    Ok(Some(PairDependency { pair_id: dep_id, plugin_name, plugin }))
}

/// The table rows FNV.esm provides, in table order: each drops its FO3 record and maps onto `fnv_local`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RetargetPlan {
    pub rows: Vec<(SourceKey, u32)>,
    /// Rows FNV.esm has no record of its own for (`SIG EditorID`): the FNV run vanilla-remapped them onto Fallout4.esm (FNV
    /// `Ammo10mm` is Fallout4.esm 01F276), so the FO3 record stays in the merge and the translator remaps it by EditorID.
    pub missing: Vec<String>,
    /// WEAP rows left in FO3.esm because the FNV weapon fires other ammo (`WEAP EditorID`).
    pub ammo_mismatches: Vec<String>,
    /// Each retargeted WEAP row's Fallout3.esm subrecords: the merge drops the record, but creature clips still
    /// need its animation fields (`RunConfig::retargeted_source_weapons`).
    pub weapons: Vec<(SourceKey, Vec<Sub>)>,
}

impl RetargetPlan {
    pub fn dropped(&self) -> Vec<(String, u32)> {
        self.rows.iter().map(|(key, _)| (key.plugin.clone(), key.local)).collect()
    }
}

/// Rows match by signature and FNV EditorID (case-insensitive). The EditorID index covers only the table's signatures and
/// FNV.esm's own records; the first record in file order wins a duplicated EditorID. A WEAP row also needs
/// [`fires_same_ammo`] against `fo3` (the source plugin the table keys name).
pub fn resolve_retargets(fnv: &Plugin, fo3: &Plugin, rows: &[Retarget]) -> RetargetPlan {
    let sigs: BTreeSet<Sig> = rows.iter().filter_map(|row| sig_of(&row.sig)).collect();
    let own = fnv.own_index();
    let mut index: HashMap<(Sig, String), u32> = HashMap::new();
    for sig in &sigs {
        for &id in fnv.form_ids(sig).iter().filter(|id| *id >> 24 == own) {
            if let Some(editor_id) = editor_id(fnv, id) {
                index.entry((*sig, editor_id)).or_insert(id & 0x00FF_FFFF);
            }
        }
    }
    let mut plan = RetargetPlan::default();
    for row in rows {
        let found = sig_of(&row.sig).and_then(|sig| index.get(&(sig, row.fnv_editor_id().to_ascii_lowercase())));
        match found {
            Some(&local) => plan.rows.push((row.fo3_key(), local)),
            None => plan.missing.push(format!("{} {}", row.sig, row.fnv_editor_id())),
        }
    }
    let ammo: HashMap<SourceKey, Option<u32>> = rows.iter().filter(|row| row.sig == "AMMO").map(|row| {
        let fo3_key = row.fo3_key();
        let local = plan.rows.iter().find(|(key, _)| *key == fo3_key).map(|(_, local)| *local);
        (fo3_key, local)
    }).collect();
    let weapons: HashMap<SourceKey, &Retarget> = rows.iter().filter(|row| row.sig == "WEAP").map(|row| (row.fo3_key(), row)).collect();
    plan.rows.retain(|(key, fnv_local)| match weapons.get(key) {
        Some(row) if !fires_same_ammo(fo3, key, fnv, *fnv_local, &ammo) => {
            plan.ammo_mismatches.push(format!("WEAP {}", row.editor_id));
            false
        }
        _ => true,
    });
    plan.weapons = plan.rows.iter()
        .filter(|(key, _)| weapons.contains_key(key))
        .filter_map(|(key, _)| Some((key.clone(), fo3.read(fo3.own_index() << 24 | key.local)?.subs)))
        .collect();
    plan
}

/// A FO3 weapon follows its FNV twin only when its ammo does too: the FO3 AMMO is a retarget row and the FNV weapon
/// fires that row's FNV.esm record, or, for a row FNV.esm lacks (vanilla-remapped by EditorID), a master's ammo.
/// FO3's WeapHuntingRifle fires .32 and FNV's .308: folded, the FO3 world dropped .32 rounds for a .308 rifle.
fn fires_same_ammo(fo3: &Plugin, weapon: &SourceKey, fnv: &Plugin, fnv_local: u32, ammo: &HashMap<SourceKey, Option<u32>>) -> bool {
    let fo3_ammo = fo3.read(fo3.own_index() << 24 | weapon.local)
        .and_then(|rec| form_id_at(rec.first(b"NAM0")?))
        .map(|raw| SourceKey { plugin: fo3.masters.get((raw >> 24) as usize).unwrap_or(&fo3.name).clone(), local: raw & 0x00FF_FFFF });
    // FO4 WEAP DNAM opens with the ammo FormID.
    let fnv_ammo = fnv.read(fnv.own_index() << 24 | fnv_local).and_then(|rec| form_id_at(rec.first(b"DNAM")?));
    match (fo3_ammo, fnv_ammo) {
        (None, None) => true,
        (Some(source), Some(raw)) => match ammo.get(&source) {
            Some(Some(local)) => raw >> 24 == fnv.own_index() && raw & 0x00FF_FFFF == *local,
            Some(None) => raw >> 24 != fnv.own_index(),
            None => false,
        },
        _ => false,
    }
}

fn form_id_at(data: &[u8]) -> Option<u32> {
    Some(u32::from_le_bytes(data.get(..4)?.try_into().ok()?)).filter(|raw| *raw != 0)
}

pub fn plan_retargets(dependency: &PairDependency, source_plugins: &[PathBuf]) -> Result<RetargetPlan, RegenError> {
    let open = |path: &Path| Plugin::open(path).map_err(|error| RegenError::Invalid(format!("{}: {error}", path.display())));
    let fo3_path = source_plugins.iter()
        .find(|path| path.file_name().is_some_and(|name| name.eq_ignore_ascii_case(FO3_TABLE_PLUGIN)))
        .ok_or_else(|| RegenError::NotFound(format!("the retarget table needs the source {FO3_TABLE_PLUGIN}")))?;
    Ok(resolve_retargets(&open(&dependency.plugin)?, &open(fo3_path)?, &fo3_retarget::table().retarget))
}

// Every WEAP and AMMO row of the retarget table is a Fallout3.esm record.
const FO3_TABLE_PLUGIN: &str = "Fallout3.esm";

/// Each dropped record's merged local (in `merged_plugin`) maps to its FNV.esm record. `dropped` is the merge report's
/// rows, in the plan's order.
pub fn seed_rows(
    plan: &RetargetPlan,
    dropped: &[conversion_native::merge_sources::DroppedSourceRecord],
    merged_plugin: &str,
    dependency_plugin: &str,
) -> Result<Vec<((String, u32), (String, u32))>, RegenError> {
    if dropped.len() != plan.rows.len() {
        return Err(RegenError::Invalid(format!(
            "the merge dropped {} retargeted records, the plan has {}",
            dropped.len(),
            plan.rows.len()
        )));
    }
    Ok(plan
        .rows
        .iter()
        .zip(dropped)
        .map(|((_, fnv_local), row)| ((merged_plugin.to_owned(), row.merged_local), (dependency_plugin.to_owned(), *fnv_local)))
        .collect())
}

pub fn seed_weapons(
    plan: &RetargetPlan,
    dropped: &[conversion_native::merge_sources::DroppedSourceRecord],
    merged_plugin: &str,
) -> Vec<((String, u32), Vec<Sub>)> {
    let merged: HashMap<&SourceKey, u32> = plan.rows.iter().zip(dropped).map(|((key, _), row)| (key, row.merged_local)).collect();
    plan.weapons.iter()
        .filter_map(|(key, subs)| Some(((merged_plugin.to_owned(), *merged.get(key)?), subs.clone())))
        .collect()
}

fn sig_of(text: &str) -> Option<Sig> {
    text.as_bytes().try_into().ok()
}

fn editor_id(plugin: &Plugin, form_id: u32) -> Option<String> {
    let rec = plugin.read(form_id)?;
    let data = rec.first(b"EDID")?;
    let text = String::from_utf8_lossy(data.split(|byte| *byte == 0).next().unwrap_or_default()).to_ascii_lowercase();
    (!text.is_empty()).then_some(text)
}

#[cfg(test)]
mod tests {
    use conv_core::plugin::{Rec, Sub};

    use super::*;

    fn rec(sig: &[u8; 4], form_id: u32, editor_id: &str) -> Rec {
        Rec {
            sig: *sig,
            form_id,
            flags: 0,
            version_control: 0,
            form_version: 131,
            version2: 0,
            subs: vec![Sub { sig: *b"EDID", data: [editor_id.as_bytes(), &[0]].concat() }],
        }
    }

    fn row(sig: &str, editor_id: &str, fo3: &str, fnv_editor_id: Option<&str>) -> Retarget {
        Retarget {
            sig: sig.into(),
            editor_id: editor_id.into(),
            fo3: fo3.into(),
            fnv: "000001:FalloutNV.esm".into(),
            fnv_editor_id: fnv_editor_id.map(str::to_owned),
            reason: String::new(),
        }
    }

    #[test]
    fn retargets_resolve_by_signature_and_fnv_editor_id_in_table_order() {
        let fnv = Plugin::from_records(
            "FNV.esm",
            &["Fallout4.esm"],
            &[
                rec(b"WEAP", 0x01_000900, "WeapNV10mmPistol"),
                rec(b"MISC", 0x01_000901, "WeapNV10mmPistol"),
                rec(b"AVIF", 0x01_000902, "AVSmallGuns"),
                rec(b"AMMO", 0x00_000903, "Ammo10mm"),
                rec(b"AMMO", 0x01_000904, "AMMO10MM"),
                rec(b"AMMO", 0x01_000905, "Ammo10mm"),
            ],
        )
        .unwrap();
        let rows = [
            row("AVIF", "AVBigGuns", "00002B:Fallout3.esm", Some("AVSmallGuns")),
            row("WEAP", "WeapNV10mmPistol", "004241:Fallout3.esm", None),
            row("AMMO", "Ammo10mm", "004240:Fallout3.esm", None),
            row("WEAP", "WeapFO3Only", "004242:ThePitt.esm", None),
        ];
        let fo3 = Plugin::from_records("Fallout3.esm", &[], &[]).unwrap();
        let plan = resolve_retargets(&fnv, &fo3, &rows);
        let key = |text| SourceKey::parse(text).unwrap();
        assert_eq!(
            plan.rows,
            [(key("00002B:Fallout3.esm"), 0x000902), (key("004241:Fallout3.esm"), 0x000900), (key("004240:Fallout3.esm"), 0x000904)]
        );
        assert_eq!(plan.missing, ["WEAP WeapFO3Only"]);
        assert_eq!(plan.dropped().len(), 3, "a row FNV.esm lacks is not dropped from the FO3 merge");
        assert_eq!(plan.dropped()[1], ("Fallout3.esm".to_string(), 0x004241));
    }

    #[test]
    fn a_weapon_whose_fnv_twin_fires_other_ammo_stays_in_fo3() {
        let with = |mut rec: Rec, sig: &[u8; 4], form_id: u32| {
            rec.subs.push(Sub { sig: *sig, data: form_id.to_le_bytes().to_vec() });
            rec
        };
        let fo3 = Plugin::from_records("Fallout3.esm", &[], &[
            with(rec(b"WEAP", 0x004333, "WeapHuntingRifle"), b"NAM0", 0x0207F7), // .32
            with(rec(b"WEAP", 0x004330, "Weap10mmPistol"), b"NAM0", 0x004240),
            with(rec(b"WEAP", 0x004341, "WeapLaserPistol"), b"NAM0", 0x020772),
            rec(b"WEAP", 0x004334, "WeapKnife"),
        ]).unwrap();
        let fnv = Plugin::from_records("FNV.esm", &["Fallout4.esm"], &[
            with(rec(b"WEAP", 0x01_004333, "WeapHuntingRifle"), b"DNAM", 0x00_01F66B), // Fallout4.esm .308
            with(rec(b"WEAP", 0x01_004330, "Weap10mmPistol"), b"DNAM", 0x00_01F276), // Ammo10mm, vanilla-remapped
            with(rec(b"WEAP", 0x01_004341, "WeapLaserPistol"), b"DNAM", 0x01_020772),
            rec(b"AMMO", 0x01_020772, "AmmoSmallEnergyCell"),
            rec(b"WEAP", 0x01_004334, "WeapKnife"),
        ]).unwrap();
        let rows = [
            row("WEAP", "WeapHuntingRifle", "004333:Fallout3.esm", None),
            row("WEAP", "Weap10mmPistol", "004330:Fallout3.esm", None),
            row("WEAP", "WeapLaserPistol", "004341:Fallout3.esm", None),
            row("WEAP", "WeapKnife", "004334:Fallout3.esm", None),
            row("AMMO", "Ammo10mm", "004240:Fallout3.esm", None),
            row("AMMO", "AmmoSmallEnergyCell", "020772:Fallout3.esm", None),
        ];
        let plan = resolve_retargets(&fnv, &fo3, &rows);
        let kept = plan.rows.iter().map(|(key, _)| key.local).collect::<Vec<_>>();
        assert_eq!(kept, [0x004330, 0x004341, 0x004334, 0x020772], "the .32 hunting rifle keeps its FO3 record");
        assert_eq!(plan.ammo_mismatches, ["WEAP WeapHuntingRifle"]);
        assert_eq!(plan.missing, ["AMMO Ammo10mm"]);
        let carried = plan.weapons.iter().map(|(key, subs)| (key.local, subs.len())).collect::<Vec<_>>();
        assert_eq!(carried, [(0x004330, 2), (0x004341, 2), (0x004334, 1)]);
        assert_eq!(plan.weapons[0].1[1], Sub { sig: *b"NAM0", data: 0x004240u32.to_le_bytes().to_vec() });
    }

    #[test]
    fn seed_rows_pair_merged_locals_with_fnv_locals() {
        use conversion_native::merge_sources::DroppedSourceRecord;
        let key = SourceKey::parse("000802:ThePitt.esm").unwrap();
        let subs = vec![Sub { sig: *b"EDID", data: b"WeapPitt\0".to_vec() }];
        let plan = RetargetPlan { rows: vec![(key.clone(), 0x123)], weapons: vec![(key, subs.clone())], ..RetargetPlan::default() };
        let dropped = [DroppedSourceRecord { source_plugin: "ThePitt.esm".into(), source_local: 0x802, merged_local: 0x600802 }];
        assert_eq!(
            seed_rows(&plan, &dropped, "Fallout3.esm", "FNV.esm").unwrap(),
            [(("Fallout3.esm".to_string(), 0x600802), ("FNV.esm".to_string(), 0x123))]
        );
        assert!(seed_rows(&plan, &[], "Fallout3.esm", "FNV.esm").is_err());
        assert_eq!(seed_weapons(&plan, &dropped, "Fallout3.esm"), [(("Fallout3.esm".to_string(), 0x600802), subs)]);
    }

    /// The real retarget plan, from Fallout3.esm and the converted FNV.esm: every super mutant weapon the merge drops
    /// carries the Fallout3.esm DNAM the creature evidence reads.
    /// `FO3_ESM=<Fallout3.esm> FNV_ESM=<mods/FNV/FNV.esm> cargo test -p bacup_driver --lib real_retargeted -- --ignored`
    #[test]
    #[ignore = "needs Fallout3.esm and a converted FNV.esm"]
    fn real_retargeted_super_mutant_weapons_carry_their_fallout3_animation() {
        use conv_rules_legacy::translate::creatures::weapon_attacks::{retargeted_weapon_record, weapon_attack_evidence};
        let env_or = |key: &str, default: &str| std::env::var(key).unwrap_or_else(|_| default.to_owned());
        let fo3 = Plugin::open(Path::new(&env_or("FO3_ESM", "C:/Games/Fallout 3 goty/Data/Fallout3.esm"))).unwrap();
        let fnv = Plugin::open(Path::new(&env_or("FNV_ESM", concat!(env!("CARGO_MANIFEST_DIR"), "/../../mods/FNV/FNV.esm")))).unwrap();
        let plan = resolve_retargets(&fnv, &fo3, &fo3_retarget::table().retarget);
        let interner = conv_legacy_model::sym::StringInterner::new();
        // (Fallout3.esm id, FO3 animation type, ranged): Melee2H 2, Handle 8, Launcher 9, Grenade 10.
        for (local, editor_id, animation_type, ranged) in [
            (0x0A01DD, "WeapNailBoard", 2, false),
            (0x004351, "WeapSledgehammer", 2, false),
            (0x004352, "WeapSuperSledge", 2, false),
            (0x00433F, "WeapMinigun", 8, true),
            (0x004340, "WeapMissileLauncher", 9, true),
            (0x004330, "WeapGrenadeFrag", 10, true),
        ] {
            let (_, subs) = plan.weapons.iter().find(|(key, _)| key.local == local && key.plugin == "Fallout3.esm")
                .unwrap_or_else(|| panic!("{editor_id} is not a dropped WEAP of the plan"));
            let record = retargeted_weapon_record("Fallout3.esm", local, subs, &interner);
            assert_eq!(record.eid.and_then(|eid| interner.resolve(eid)), Some(editor_id));
            let evidence = weapon_attack_evidence(&record, &interner).unwrap();
            println!("{editor_id}: {:?} model {:?}", evidence.animation, evidence.model_path);
            assert_eq!((evidence.animation.animation_type, evidence.is_ranged()), (animation_type, ranged), "{editor_id}");
            assert!(evidence.model_path.is_some(), "{editor_id} has no model to graft or validate");
        }
    }

    #[test]
    fn dependency_check_needs_a_current_fnv_build() {
        let tmp = tempfile::tempdir().unwrap();
        let output_root = tmp.path().join("FO3");
        let fnv_root = tmp.path().join("FNV");
        let fo3 = get_pair(PairId::Fo3Fo4);
        let expect_err = |needle: &str| {
            let error = check_pair_dependency(fo3, &output_root).unwrap_err().to_string();
            assert!(error.contains(needle) && error.contains("run fnv:fo4 first"), "{error}");
        };
        assert_eq!(check_pair_dependency(get_pair(PairId::FnvFo4), &fnv_root).unwrap(), None);

        expect_err("FNV.esm");
        std::fs::create_dir_all(fnv_root.join("debug")).unwrap();
        let map = source_id_map_path(&fnv_root);
        let write_map = |stamp: &str| std::fs::write(&map, serde_json::json!({ "pair_rules": stamp }).to_string()).unwrap();
        write_map(&legacy_fallout_pair_rules());
        expect_err("FNV.esm");

        let esm = fnv_root.join("FNV.esm");
        std::fs::write(&esm, b"esm").unwrap();
        let set_time = |path: &Path, seconds: u64| {
            let time = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(seconds);
            std::fs::File::options().write(true).open(path).unwrap().set_modified(time).unwrap();
        };
        set_time(&esm, 2_000_000_000);
        write_map("stale");
        set_time(&map, 1_000_000_000);
        expect_err("other pair rules");

        write_map(&legacy_fallout_pair_rules());
        set_time(&map, 2_000_000_100);
        expect_err("is older than");

        set_time(&map, 1_000_000_000);
        let dependency = check_pair_dependency(fo3, &output_root).unwrap().unwrap();
        assert_eq!(dependency, PairDependency { pair_id: PairId::FnvFo4, plugin_name: "FNV.esm", plugin: esm });
    }
}
