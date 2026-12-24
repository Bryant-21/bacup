//! Conversion-side RACE/IDLE decode driver for `ck_native` AnimTextData generation.

use conv_core::error::ConversionError;
use std::path::Path;

use crate::fixups::face::build_additive_race_record::parse_canonical_subgraphs;
use conv_legacy_model::ids::{FormKey, SubrecordSig};
use conv_legacy_model::record::{FieldValue, Record};
use conv_legacy_model::sym::StringInterner;
use ck_native::anim_text_data::emit::{
    AnimTextDataInputs, SubgraphInput, WeaponProfileInput, generate_anim_text_data_with_progress,
};
use ck_native::anim_text_data::graph::StancePerspective;
use ck_native::anim_text_data::stance::{
    StanceFormKey, WeaponRaceFamily, WeaponSraf, WeaponSubgraphMetadata,
};

fn string_value(value: &FieldValue, interner: &StringInterner) -> Option<String> {
    match value {
        FieldValue::String(sym) => interner.resolve(*sym).map(|s| s.to_string()),
        _ => None,
    }
}

/// `Actors\<Race>` for this RACE, from its skeletal model (`ANAM`). Humanoid creatures mount the shared `Actors\Character\Behaviors\*`
/// graphs, so a subgraph's core-behavior path names `Character` and cannot identify the race that owns the animation project.
fn race_dir_from_skeletal_model(record: &Record, interner: &StringInterner) -> Option<String> {
    fn project_dir(value: &FieldValue, interner: &StringInterner) -> Option<String> {
        match value {
            FieldValue::String(sym) => {
                let path = interner.resolve(*sym)?.replace('/', "\\");
                if path.to_ascii_lowercase().ends_with(".hkx") {
                    path.rsplit_once('\\').map(|(dir, _)| dir.to_string())
                } else {
                    None
                }
            }
            FieldValue::Struct(fields) => fields.iter().find_map(|(name, value)| {
                if interner.resolve(*name) == Some("MODL")
                    || matches!(value, FieldValue::Struct(_) | FieldValue::List(_))
                {
                    project_dir(value, interner)
                } else {
                    None
                }
            }),
            FieldValue::List(values) => {
                values.iter().find_map(|value| project_dir(value, interner))
            }
            _ => None,
        }
    }
    if let Some(dir) = record
        .fields
        .iter()
        .filter(|entry| entry.sig.as_str() != "SGNM" && entry.sig.as_str() != "SAPT")
        .find_map(|entry| project_dir(&entry.value, interner))
    {
        return Some(dir);
    }
    let anam = SubrecordSig::from_str("ANAM").ok()?;
    record
        .fields
        .iter()
        .filter(|entry| entry.sig == anam)
        .filter_map(|entry| string_value(&entry.value, interner))
        .find_map(|model| {
            let norm = model.replace('/', "\\");
            if !norm.to_ascii_lowercase().ends_with(".nif") {
                return None;
            }
            let parts: Vec<&str> = norm.split('\\').filter(|s| !s.is_empty()).collect();
            (parts.len() >= 3).then(|| parts[..2].join("\\"))
        })
}

/// Reads every subgraph from a decoded RACE record. Each `SGNM` (Behaviour Graph) begins a subgraph; the consecutive `SAPT`
/// entries after it are its chain, self-first, as the engine stores it.
pub fn subgraphs_from_race_record(
    record: &Record,
    interner: &StringInterner,
) -> Vec<SubgraphInput> {
    let (Ok(sgnm), Ok(sapt)) = (
        SubrecordSig::from_str("SGNM"),
        SubrecordSig::from_str("SAPT"),
    ) else {
        return Vec::new();
    };
    let race_dir = race_dir_from_skeletal_model(record, interner);
    let mut out: Vec<SubgraphInput> = Vec::new();
    for entry in &record.fields {
        if entry.sig == sgnm {
            out.push(SubgraphInput {
                core_behavior: string_value(&entry.value, interner).unwrap_or_default(),
                sapt_chain: Vec::new(),
                race_dir: race_dir.clone(),
            });
        } else if entry.sig == sapt {
            if let (Some(sg), Some(p)) = (out.last_mut(), string_value(&entry.value, interner)) {
                sg.sapt_chain.push(p);
            }
        }
    }
    out
}

fn stance_form_key(form_key: FormKey, interner: &StringInterner) -> Option<StanceFormKey> {
    Some(StanceFormKey {
        plugin: interner.resolve(form_key.plugin)?.to_string(),
        local: form_key.local,
    })
}

/// Preserves the full weapon profile carried by native RACE fields; the additive-race parser owns block boundaries and keyword ordering.
fn weapon_subgraph_profiles_from_race_record(
    record: &Record,
    interner: &StringInterner,
) -> Vec<WeaponProfileInput> {
    let Ok(sadd_sig) = SubrecordSig::from_str("SADD") else {
        return Vec::new();
    };
    let owner_race = match stance_form_key(record.form_key, interner) {
        Some(form_key) => form_key,
        None => return Vec::new(),
    };
    let race_dir = race_dir_from_skeletal_model(record, interner);
    let sadd = match record.fields.iter().find(|entry| entry.sig == sadd_sig) {
        Some(entry) => match &entry.value {
            FieldValue::FormKey(form_key) => match stance_form_key(*form_key, interner) {
                Some(form_key) => Some(form_key),
                None => return Vec::new(),
            },
            _ => return Vec::new(),
        },
        None => None,
    };

    parse_canonical_subgraphs(record)
        .into_iter()
        .filter_map(|block| {
            let core_behavior = interner.resolve(block.behaviour_graph)?.to_string();
            let sapt: Vec<String> = block
                .paths
                .iter()
                .map(|path| interner.resolve(*path).map(str::to_string))
                .collect::<Option<_>>()?;
            let sakd: Vec<StanceFormKey> = block
                .subgraph_keywords
                .iter()
                .map(|form_key| stance_form_key(*form_key, interner))
                .collect::<Option<_>>()?;
            let stkd: Vec<StanceFormKey> = block
                .target_keywords
                .iter()
                .map(|form_key| stance_form_key(*form_key, interner))
                .collect::<Option<_>>()?;
            let flags = block.flags_bytes.as_deref()?;
            let sraf = WeaponSraf {
                role: u16::from_le_bytes(flags.get(0..2)?.try_into().ok()?),
                perspective: u16::from_le_bytes(flags.get(2..4)?.try_into().ok()?),
            };
            let perspective = if sraf.perspective != 0 {
                StancePerspective::FirstPerson
            } else {
                StancePerspective::ThirdPerson
            };
            let subgraph = SubgraphInput {
                core_behavior: core_behavior.clone(),
                sapt_chain: sapt.clone(),
                race_dir: race_dir.clone(),
            };
            let id = subgraph.id();
            Some(WeaponProfileInput {
                subgraph,
                stance: WeaponSubgraphMetadata {
                    race_family: WeaponRaceFamily {
                        owner_race: owner_race.clone(),
                        sadd: sadd.clone(),
                    },
                    perspective,
                    sakd,
                    stkd,
                    core_behavior,
                    sapt,
                    sraf,
                    id,
                },
            })
        })
        .collect()
}

/// `ATKE` is the flat, repeatable `zstring` paired with each `ATKD`; every one is an AnimEventInfo candidate, classified without an AACT walk.
pub fn atke_events_from_race_record(record: &Record, interner: &StringInterner) -> Vec<String> {
    let Ok(atke) = SubrecordSig::from_str("ATKE") else {
        return Vec::new();
    };
    record
        .fields
        .iter()
        .filter(|e| e.sig == atke)
        .filter_map(|e| string_value(&e.value, interner))
        .collect()
}

/// Whether an IDLE `ENAM` event is an AI-initiated combat event, by name prefix. Replaces the recipe's root-AACT whitelist, which would
/// walk `ANAM` up to a vanilla `AACT`: AACT records live in `Fallout4.esm` and the session decodes only the active plugin.
/// Admits the `evade`/`dodge`/`fire`/`dynamic` families and excludes hit-react, death, locomotion and weapon-handling idles. Unverified in game.
fn is_ai_combat_idle_event(name: &str) -> bool {
    let lc = name.to_ascii_lowercase();
    ["evade", "dodge", "fire", "dynamic"]
        .iter()
        .any(|p| lc.starts_with(p))
}

/// Generates AnimTextData for every RACE subgraph in an already-loaded plugin handle and writes the derivable bucket files under `out_meshes_root`.
/// `src_meshes_root` is the converted mod's `Meshes` (behavior/animation `.hkx` and SAPT-chain override resolution). The caller owns the handle
/// lifecycle. Returns the number of bucket files written. Output is CK-free and byte-exact, except the FX project manifest's project-name case.
/// `AnimationOffsets/PersistantSubgraphInfoAndOffsetData.txt` is emitted only when the trusted base aggregate is available. Non-authoritative
/// buckets are independently best-effort; the aggregate and weapon files are a transaction: an authoritative failure is returned and no stale
/// authoritative output is kept. Generated weapon SyncAnimData stays absent unless its exact CK representation is known.
pub fn generate_anim_text_data_for_handle(
    handle_id: u64,
    src_meshes_root: &Path,
    out_meshes_root: &Path,
    base_meshes_root: Option<&Path>,
    mod_prefix: Option<&str>,
) -> Result<u32, ConversionError> {
    generate_anim_text_data_for_handle_with_base_race_handles(
        handle_id,
        &[],
        src_meshes_root,
        out_meshes_root,
        base_meshes_root,
        mod_prefix,
    )
}

/// Like the handle-only variant, but base/master handles supply decoded RACE metadata for base StanceData reuse and the donor
/// catalog for generated weapon StanceData. A target-only handle supplies no donors, so that StanceData is withheld and the engine rebuilds it.
pub fn generate_anim_text_data_for_handle_with_base_race_handles(
    handle_id: u64,
    base_race_handle_ids: &[u64],
    src_meshes_root: &Path,
    out_meshes_root: &Path,
    base_meshes_root: Option<&Path>,
    mod_prefix: Option<&str>,
) -> Result<u32, ConversionError> {
    generate_anim_text_data_for_handle_with_progress(
        handle_id,
        base_race_handle_ids,
        src_meshes_root,
        out_meshes_root,
        base_meshes_root,
        mod_prefix,
        &mut |_| {},
    )
}

pub fn generate_anim_text_data_for_handle_with_progress(
    handle_id: u64,
    base_race_handle_ids: &[u64],
    src_meshes_root: &Path,
    out_meshes_root: &Path,
    base_meshes_root: Option<&Path>,
    mod_prefix: Option<&str>,
    progress: &mut dyn FnMut(&str),
) -> Result<u32, ConversionError> {
    let inputs = decode_anim_text_data_inputs_for_handle(handle_id, base_race_handle_ids)?;
    let report = generate_anim_text_data_with_progress(
        &inputs,
        src_meshes_root,
        out_meshes_root,
        base_meshes_root,
        mod_prefix,
        progress,
    )?;
    crate::fixups::creature::player_fear::write_selection_timing(
        &inputs.subgraphs,
        src_meshes_root,
        out_meshes_root,
    )?;
    Ok(report.written)
}

/// For subgraphs no converted RACE carries. With no weapon profiles or target plugin name, only the per-subgraph and per-core buckets are written.
pub fn generate_anim_text_data_for_subgraphs(
    subgraphs: Vec<SubgraphInput>,
    src_meshes_root: &Path,
    out_meshes_root: &Path,
    base_meshes_root: Option<&Path>,
    progress: &mut dyn FnMut(&str),
) -> Result<u32, ConversionError> {
    let inputs = AnimTextDataInputs {
        subgraphs,
        ..AnimTextDataInputs::default()
    };
    (generate_anim_text_data_with_progress(
        &inputs,
        src_meshes_root,
        out_meshes_root,
        base_meshes_root,
        None,
        progress,
    )
    .map(|report| report.written)).map_err(ConversionError::external)
}

fn decode_anim_text_data_inputs_for_handle(
    handle_id: u64,
    base_race_handle_ids: &[u64],
) -> Result<AnimTextDataInputs, ConversionError> {
    use conv_legacy_model::ids::SigCode;
    use conv_legacy_model::sym::StringInterner;

    let mut session = crate::session::open_session(handle_id, None).map_err(ConversionError::external)?;
    let target_plugin_name = session.target_slot().parsed.plugin_name.clone();
    let schema = session.schema().map_err(ConversionError::external)?;
    let interner = StringInterner::new();
    let race_sig = SigCode::from_str("RACE").map_err(ConversionError::external)?;
    let fks = session
        .form_keys_of_sig(race_sig, &interner).map_err(ConversionError::external)?;

    let mut subgraphs: Vec<SubgraphInput> = Vec::new();
    let mut weapon_profiles: Vec<WeaponProfileInput> = Vec::new();
    // AnimEventInfo candidates: RACE `ATKE` (always) plus whitelisted IDLE `ENAM`; the byte-exact resolver maps each survivor to its clip.
    let mut event_candidates: Vec<String> = Vec::new();
    for fk in &fks {
        let record = session
            .record_decoded(fk, schema.as_ref(), &interner)
            .map_err(|error| ConversionError::context(format!("failed to decode target RACE {fk:?}: {error}"), error))?;
        subgraphs.extend(subgraphs_from_race_record(&record, &interner));
        weapon_profiles.extend(weapon_subgraph_profiles_from_race_record(
            &record, &interner,
        ));
        event_candidates.extend(atke_events_from_race_record(&record, &interner));
    }

    let mut base_stance_profiles = Vec::new();
    for &base_handle_id in base_race_handle_ids {
        if base_handle_id == handle_id {
            return Err(ConversionError::InvalidData("target handle cannot be used as the base RACE donor source".to_string()));
        }
        let base_fks = session
            .form_keys_of_sig_in_handle(base_handle_id, race_sig, &interner)
            .map_err(|error| ConversionError::context(format!("failed to enumerate RACE records in base handle {base_handle_id}: {error}"), error))?;
        for fk in &base_fks {
            let record = session
                .record_decoded_in_handle(base_handle_id, fk, schema.as_ref(), &interner)
                .map_err(|error| ConversionError::context(format!(
                        "failed to decode base RACE {fk:?} from handle {base_handle_id}: {error}"
                    ), error))?;
            base_stance_profiles.extend(
                weapon_subgraph_profiles_from_race_record(&record, &interner)
                    .into_iter()
                    .map(|profile| profile.stance),
            );
        }
    }

    let furniture_cores: std::collections::BTreeSet<_> = weapon_profiles
        .iter()
        .filter(|profile| profile.stance.sraf.role == 2)
        .map(|profile| {
            profile
                .subgraph
                .core_behavior
                .replace('/', "\\")
                .to_ascii_lowercase()
        })
        .collect();
    // Furniture actions need event metadata before the engine can select an entry point.
    let mut idle_globs: Vec<String> = Vec::new();
    if let (Ok(idle_sig), Ok(gnam_sig), Ok(enam_sig)) = (
        SigCode::from_str("IDLE"),
        SubrecordSig::from_str("GNAM"),
        SubrecordSig::from_str("ENAM"),
    ) {
        if let Ok(idle_fks) = session.form_keys_of_sig(idle_sig, &interner) {
            for fk in &idle_fks {
                if let Ok(rec) = session.record_decoded(fk, schema.as_ref(), &interner) {
                    let furniture_idle = rec.fields.iter().any(|field| {
                        field.sig.as_str() == "DNAM"
                            && string_value(&field.value, &interner).is_some_and(|path| {
                                furniture_cores
                                    .contains(&path.replace('/', "\\").to_ascii_lowercase())
                            })
                    });
                    for f in &rec.fields {
                        if f.sig == gnam_sig {
                            if let Some(s) = string_value(&f.value, &interner) {
                                if s.contains('*') {
                                    idle_globs.push(s);
                                }
                            }
                        } else if f.sig == enam_sig {
                            if let Some(s) = string_value(&f.value, &interner) {
                                if is_ai_combat_idle_event(&s) || (furniture_idle && !s.is_empty())
                                {
                                    event_candidates.push(s);
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    drop(session);
    Ok(AnimTextDataInputs {
        race_record_count: fks.len(),
        subgraphs,
        weapon_profiles,
        base_stance_profiles,
        target_plugin_name,
        idle_globs,
        event_candidates,
    })
}

#[cfg(test)]
mod tests {
    use ck_native::anim_text_data::race_decode::subgraph_inputs_from_plugin;
    use esp_authoring_core::plugin_runtime::{
        ParsedRecord as RawRecord, ParsedSubrecord, insert_parsed_record_in_slot,
        plugin_handle_close_native, plugin_handle_load_no_py, plugin_handle_new_native,
        plugin_handle_save_no_py, plugin_handle_store_ref,
    };
    use std::path::PathBuf;

    use super::*;
    use conv_legacy_model::ids::SigCode;
    use conv_legacy_model::record::{FieldEntry, RecordFlags};

    fn raw_zstring(signature: &str, value: &str) -> ParsedSubrecord {
        let mut data = value.as_bytes().to_vec();
        data.push(0);
        ParsedSubrecord {
            signature: signature.into(),
            data: data.into(),
            semantic_type: None,
        }
    }

    fn raw_form_id(signature: &str, value: u32) -> ParsedSubrecord {
        ParsedSubrecord {
            signature: signature.into(),
            data: value.to_le_bytes().to_vec().into(),
            semantic_type: Some("formid".to_string()),
        }
    }

    fn raw_bytes(signature: &str, value: &[u8]) -> ParsedSubrecord {
        ParsedSubrecord {
            signature: signature.into(),
            data: value.to_vec().into(),
            semantic_type: None,
        }
    }

    fn raw_record(signature: &str, form_id: u32, subrecords: Vec<ParsedSubrecord>) -> RawRecord {
        RawRecord {
            signature: signature.into(),
            form_id,
            flags: 0,
            version_control: 0,
            form_version: Some(131),
            version2: None,
            subrecords,
            raw_payload: None,
            parse_error: None,
        }
    }

    fn write_race_idle_fixture(dir: &Path) -> PathBuf {
        let name = "AnimFixture.esp";
        let path = dir.join(name);
        let handle = plugin_handle_new_native(name, Some("fo4")).expect("create fixture plugin");
        {
            let mut store = plugin_handle_store_ref().lock().unwrap();
            let slot = store.get_mut(&handle).unwrap();
            slot.parsed.header.masters = vec!["Fallout4.esm".to_string()];
            insert_parsed_record_in_slot(
                slot,
                raw_record(
                    "RACE",
                    0x0100_0800,
                    vec![
                        raw_zstring("EDID", "AnimFixtureRace"),
                        raw_form_id("SAKD", 0x0001_2345),
                        raw_form_id("STKD", 0x0002_3456),
                        raw_zstring("SGNM", r"Actors\Fixture\Behaviors\Fixture.hkx"),
                        raw_zstring("SAPT", r"Actors\Fixture\Animations"),
                        raw_bytes("SRAF", &[7, 0, 0, 0]),
                        raw_form_id("SADD", 0x0003_4567),
                        raw_zstring("ATKE", "AttackPrimary"),
                    ],
                ),
            );
            insert_parsed_record_in_slot(
                slot,
                raw_record(
                    "IDLE",
                    0x0100_0801,
                    vec![
                        raw_zstring("EDID", "AnimFixtureIdle"),
                        raw_zstring("ENAM", "evadeLeft"),
                        raw_zstring("GNAM", r"Actors\Fixture\Animations\*.hkx"),
                    ],
                ),
            );
        }
        plugin_handle_save_no_py(handle, path.to_str().unwrap()).expect("save fixture plugin");
        assert!(plugin_handle_close_native(handle));
        path
    }

    struct PluginHandle(u64);

    impl Drop for PluginHandle {
        fn drop(&mut self) {
            plugin_handle_close_native(self.0);
        }
    }

    #[test]
    fn furniture_events_match_the_standalone_decoder() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("B21_Furniture.esp");
        let handle =
            PluginHandle(plugin_handle_new_native("B21_Furniture.esp", Some("fo4")).unwrap());
        {
            let mut store = plugin_handle_store_ref().lock().unwrap();
            let slot = store.get_mut(&handle.0).unwrap();
            insert_parsed_record_in_slot(
                slot,
                raw_record(
                    "RACE",
                    0x800,
                    vec![
                        raw_zstring("EDID", "B21_FurnitureRace"),
                        raw_form_id("STKD", 0x810),
                        raw_zstring(
                            "SGNM",
                            r"Actors\Character\Behaviors\B21_WorkbenchFurniture.hkx",
                        ),
                        raw_zstring("SAPT", r"Actors\Character\Animations\B21_Tinkers"),
                        raw_bytes("SRAF", &[2, 0, 0, 0]),
                    ],
                ),
            );
            for (index, event) in ["sitStartFromStand", "standStart", ""].iter().enumerate() {
                insert_parsed_record_in_slot(
                    slot,
                    raw_record(
                        "IDLE",
                        0x900 + index as u32,
                        vec![
                            raw_zstring("EDID", &format!("B21_FurnitureAction{index}")),
                            raw_zstring(
                                "DNAM",
                                "actors/character/behaviors/b21_workbenchfurniture.hkx",
                            ),
                            raw_zstring("ENAM", event),
                        ],
                    ),
                );
            }
            insert_parsed_record_in_slot(
                slot,
                raw_record(
                    "IDLE",
                    0x903,
                    vec![
                        raw_zstring("DNAM", r"Actors\Character\Behaviors\Unrelated.hkx"),
                        raw_zstring("ENAM", "IdleStop"),
                    ],
                ),
            );
        }
        plugin_handle_save_no_py(handle.0, path.to_str().unwrap()).unwrap();
        let via_ck =
            AnimTextDataInputs::from(subgraph_inputs_from_plugin(&path, "fo4", &[]).unwrap());
        let via_session = decode_anim_text_data_inputs_for_handle(handle.0, &[]).unwrap();
        assert_eq!(via_ck.event_candidates, ["sitStartFromStand", "standStart"]);
        assert_eq!(via_ck, via_session);
    }

    #[test]
    fn no_stance_keywords_do_not_change_sraf_perspective() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("B21_WeaponPerspectives.esp");
        let handle = PluginHandle(
            plugin_handle_new_native("B21_WeaponPerspectives.esp", Some("fo4")).unwrap(),
        );
        {
            let mut store = plugin_handle_store_ref().lock().unwrap();
            let slot = store.get_mut(&handle.0).unwrap();
            slot.parsed.header.masters = vec!["Fallout4.esm".to_string()];
            let mut fields = vec![raw_zstring("EDID", "B21_WeaponPerspectiveRace")];
            for perspective in [0, 1] {
                fields.extend([
                    raw_form_id("STKD", 0x0100_0900),
                    raw_zstring("SGNM", r"Actors\Character\Behaviors\WeaponBehavior.hkx"),
                    raw_zstring("SAPT", r"Actors\B21_FNV\Animations"),
                    raw_bytes("SRAF", &[1, 0, perspective, 0]),
                ]);
            }
            insert_parsed_record_in_slot(slot, raw_record("RACE", 0x0100_0800, fields));
        }
        plugin_handle_save_no_py(handle.0, path.to_str().unwrap()).unwrap();
        let native = decode_anim_text_data_inputs_for_handle(handle.0, &[]).unwrap();
        let standalone = AnimTextDataInputs::from(
            subgraph_inputs_from_plugin(&path, "fo4", &[]).unwrap(),
        );
        assert_eq!(native, standalone);
        let perspectives: Vec<_> = native.weapon_profiles.iter()
            .map(|profile| profile.stance.perspective).collect();
        assert_eq!(perspectives, [StancePerspective::ThirdPerson, StancePerspective::FirstPerson]);
        assert!(native.weapon_profiles.iter().all(|profile| profile.stance.sakd.is_empty()));
    }

    #[test]
    fn ck_race_decode_matches_session_decode_for_race_idle_and_master_form_ids() {
        let temp = tempfile::tempdir().unwrap();
        let plugin = write_race_idle_fixture(temp.path());
        let via_ck = AnimTextDataInputs::from(
            subgraph_inputs_from_plugin(&plugin, "fo4", &[]).expect("CK path decode"),
        );
        let handle = PluginHandle(
            plugin_handle_load_no_py(plugin.to_str().unwrap(), Some("fo4"), None, None, true)
                .expect("load fixture for session decode"),
        );
        let via_session =
            decode_anim_text_data_inputs_for_handle(handle.0, &[]).expect("session decode");

        assert_eq!(via_ck, via_session);
        assert_eq!(via_ck.race_record_count, 1);
        assert_eq!(via_ck.subgraphs.len(), 1);
        assert_eq!(via_ck.weapon_profiles.len(), 1);
        assert_eq!(via_ck.idle_globs.len(), 1);
        assert_eq!(via_ck.event_candidates, vec!["AttackPrimary", "evadeLeft"]);
        let stance = &via_ck.weapon_profiles[0].stance;
        assert_eq!(stance.race_family.owner_race.plugin, "AnimFixture.esp");
        assert_eq!(stance.race_family.owner_race.local, 0x800);
        assert_eq!(
            stance.race_family.sadd.as_ref().unwrap().plugin,
            "Fallout4.esm"
        );
        assert_eq!(stance.sakd[0].plugin, "Fallout4.esm");
        assert_eq!(stance.stkd[0].plugin, "Fallout4.esm");
    }

    fn make_snally_race(interner: &StringInterner) -> Record {
        let sgnm = SubrecordSig::from_str("SGNM").unwrap();
        let sapt = SubrecordSig::from_str("SAPT").unwrap();
        let sraf = SubrecordSig::from_str("SRAF").unwrap();
        let core = r"Actors\Snallygaster\Behaviors\SnallygasterCoreBehavior.hkx";
        let base = r"Actors\Snallygaster\Animations";
        let mut fields: smallvec::SmallVec<[FieldEntry; 8]> = smallvec::SmallVec::new();
        let mut push = |sig, s: Option<&str>| {
            fields.push(FieldEntry {
                sig,
                value: s
                    .map(|v| FieldValue::String(interner.intern(v)))
                    .unwrap_or(FieldValue::None),
            });
        };
        for chain in [
            vec![base],
            vec![r"Actors\Snallygaster\Animations\Injured\RightLeg", base],
            vec![r"Actors\Snallygaster\Animations\Injured\LeftLeg", base],
            vec![r"Actors\Snallygaster\Animations\injured\boothlegs", base],
        ] {
            push(sgnm, Some(core));
            for p in chain {
                push(sapt, Some(p));
            }
            push(sraf, None);
        }
        Record {
            sig: SigCode::from_str("RACE").unwrap(),
            form_key: FormKey {
                local: 0x000800,
                plugin: interner.intern("Snallygaster.esp"),
            },
            eid: None,
            flags: RecordFlags::empty(),
            fields,
            warnings: smallvec::SmallVec::new(),
        }
    }

    #[test]
    fn reads_subgraphs_and_ids_from_race_record() {
        let interner = StringInterner::new();
        let subs = subgraphs_from_race_record(&make_snally_race(&interner), &interner);
        assert_eq!(subs.len(), 4);
        assert_eq!(
            subs[0].sapt_chain,
            vec![r"Actors\Snallygaster\Animations".to_string()]
        );
        assert_eq!(subs[0].id(), 16837539554263781675);
        assert_eq!(
            subs[1].sapt_chain,
            vec![
                r"Actors\Snallygaster\Animations\Injured\RightLeg".to_string(),
                r"Actors\Snallygaster\Animations".to_string(),
            ]
        );
        assert_eq!(subs[1].id(), 3419542945344999723);
        assert_eq!(subs[2].id(), 9947826212300345643);
        assert_eq!(subs[3].id(), 3632382008203366699);
    }
}
