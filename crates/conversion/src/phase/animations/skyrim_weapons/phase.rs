use conv_core::error::ConversionError;
use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use serde_json::json;

use crate::fixups::FixupConfig;
use crate::fixups::face::build_additive_race_record::SubgraphBlock;
use super::super::legacy_weapons::{VanillaTracks, player_donor_paths};
use super::super::weapon_actor_graph::{TriggerRetime, VanillaClipDurations};
use super::super::weapon_retarget::Rigid;
use crate::fixups::face::legacy_weapon_profiles::{
    LegacyWeaponProfile, LegacyWeaponProfileRegistration, discover_legacy_weapon_donor_profiles,
    legacy_weapon_donor, register_gun_fire_sounds, register_legacy_weapon_profiles,
    weapon_perspective,
};
use conv_legacy_model::formkey_mapper::FormKeyMapper;
use conv_legacy_model::ids::SigCode;
use crate::phase::{Phase, PhaseCtx, PhaseError, PhaseReport};
use conv_legacy_model::record::{FieldValue, Record};
use conv_legacy_model::sym::StringInterner;
use crate::game::Game;

pub(crate) struct ConvertSkyrimWeaponAnimationsPhase;

impl Phase for ConvertSkyrimWeaponAnimationsPhase {
    fn name(&self) -> &'static str {
        "convert_skyrim_weapon_animations"
    }

    fn run(&self, ctx: &mut PhaseCtx<'_>) -> Result<PhaseReport, PhaseError> {
        if ctx.run.source != Game::SkyrimSe || ctx.run.target != Game::Fo4 {
            return Ok(PhaseReport::default());
        }
        ctx.check_cancel()?;
        let target_root = ctx.target_extracted_dir.ok_or_else(|| {
            PhaseError::BadParams(
                "Skyrim weapon animations require extracted Fallout 4 contracts".into(),
            )
        })?;
        let config = FixupConfig {
            target_master_handle_ids: ctx.run.master_handle_ids.clone(),
            target_schema: Some(ctx.run.schema_target.clone()),
            source_schema: Some(ctx.run.schema_source.clone()),
            target_extracted_dir: Some(target_root.into()),
            mod_path: Some(ctx.mod_path.into()),
            ..Default::default()
        };
        let mut session =
            crate::session::open_session(ctx.run.target_handle_id, Some(ctx.run.source_handle_id))
                .map_err(|e| PhaseError::Internal(e.to_string()))?;
        let state = ctx.run.mapper_state.as_mut().ok_or_else(|| {
            PhaseError::Internal("Skyrim weapon animations require retained mapper state".into())
        })?;
        let mut mapper = FormKeyMapper::from_state(state, &ctx.run.interner);
        let output_plugin = mapper.output_plugin_sym();
        let source_schema = ctx.run.schema_source.clone();
        let keys = session
            .source_form_keys_of_sig(SigCode(*b"WEAP"), mapper.interner)
            .map_err(|e| PhaseError::Internal(e.to_string()))?;
        let mut registrations = Vec::new();
        let mut converted = Vec::new();
        let mut receipts = Vec::new();
        let mut assets = BTreeMap::<String, Vec<u8>>::new();
        let mut ranged_sets = RangedSets::new();
        let prefix = ctx
            .params
            .get("mod_prefix")
            .and_then(|value| value.as_str())
            .unwrap_or("B21_Skyrim");
        let donor = legacy_weapon_donor(5, 0, false, mapper.interner)
            .ok_or_else(|| PhaseError::Internal("missing FO4 rifle profile contract".into()))?;
        let mut donors = None;
        let mut melee_donors = HashMap::new();
        let mut melee_sets = HashMap::new();
        let mut weapons = Vec::new();
        let meshes = ctx.mod_path.join("data/meshes");
        let source_meshes = ctx.source_extracted_dir.join("meshes");
        let tracks = VanillaTracks::default();
        let clip_lengths = VanillaClipDurations::default();
        let workers = ctx.run.config.conversion_workers;
        for source_key in keys {
            if ctx.cancel.load(std::sync::atomic::Ordering::Relaxed) {
                return Err(PhaseError::Cancelled);
            }
            let Some(target_key) = mapper
                .lookup(source_key)
                .filter(|key| key.plugin == output_plugin)
            else {
                continue;
            };
            let source = session
                .source_record_decoded(&source_key, &source_schema, mapper.interner)
                .map_err(|e| PhaseError::Internal(e.to_string()))?;
            let category = weapon_category(&source, mapper.interner);
            if let Some(melee) = category.and_then(super::melee::melee_profile) {
                let staged = (|| -> Result<_, ConversionError> {
                    let donor_key = legacy_weapon_donor(melee.legacy_animation_type(), 0, false, mapper.interner)
                        .ok_or(ConversionError::InvalidData("missing FO4 melee donor contract".into()))?;
                    if !melee_donors.contains_key(&donor_key.local) {
                        let found = discover_legacy_weapon_donor_profiles(&mut session, &mut mapper, &config, donor_key)
                            .map_err(ConversionError::external)?;
                        melee_donors.insert(donor_key.local, found);
                    }
                    let interner = mapper.interner;
                    let donors = &melee_donors[&donor_key.local];
                    let profiles = crate::worker_pool::install(workers, || {
                        stage_melee_profiles(
                            Game::SkyrimSe,
                            &melee,
                            donors,
                            prefix,
                            &source_meshes,
                            target_root,
                            &meshes,
                            interner,
                            &mut melee_sets,
                            &mut assets,
                            &mut receipts,
                            &tracks,
                            &clip_lengths,
                        )
                    })
                    .map_err(|error| ConversionError::InvalidData(format!("rayon pool: {error}")))??;
                    let models = plan_weapon_models(
                        &mut session,
                        mapper.interner,
                        prefix,
                        source_key,
                        target_key,
                        &format!("{prefix}_Weapons/{}", melee.key),
                    )?;
                    Ok((donor_key, profiles, models))
                })();
                match staged {
                    Ok((donor_weapon, registered_profiles, models)) => {
                        converted.push((source_key, target_key));
                        weapons.extend(models);
                        registrations.push(set_registration(prefix, "Skyrim", melee.key, category.unwrap_or(0), target_key, donor_weapon, registered_profiles, mapper.interner));
                    }
                    Err(error) => {
                        return Err(PhaseError::Internal(format!(
                            "Skyrim melee weapon {}: {error}",
                            source_key.format(mapper.interner)
                        )));
                    }
                }
                continue;
            }
            let Some(kind) = category.and_then(super::ranged::RangedKind::from_category) else {
                continue;
            };
            if donors.is_none() {
                donors = Some(
                    discover_legacy_weapon_donor_profiles(
                        &mut session,
                        &mut mapper,
                        &config,
                        donor,
                    )
                    .map_err(|e| PhaseError::Internal(e.to_string()))?,
                );
            }
            let donors = donors.as_ref().unwrap();
            let interner = mapper.interner;
            let registered_profiles = crate::worker_pool::install(workers, || {
                stage_ranged_profiles(
                    Game::SkyrimSe,
                    kind,
                    donors,
                    prefix,
                    &source_meshes,
                    target_root,
                    &meshes,
                    interner,
                    &mut ranged_sets,
                    &mut assets,
                    &mut receipts,
                    &tracks,
                    &clip_lengths,
                )
            })
            .map_err(|error| PhaseError::Internal(format!("rayon pool: {error}")))?
            .map_err(|error| PhaseError::Internal(format!("Skyrim {} {}: {error}", kind.key(), source_key.format(mapper.interner))))?;
            converted.push((source_key, target_key));
            let set_id = format!("{prefix}_Weapons/{}", kind.key());
            weapons.extend(
                plan_weapon_models(&mut session, mapper.interner, prefix, source_key, target_key, &set_id)
                    .map_err(|error| PhaseError::Internal(error.to_string()))?,
            );
            registrations.push(set_registration(prefix, "Skyrim", kind.key(), category.unwrap_or(0), target_key, donor, registered_profiles, mapper.interner));
        }
        let hand_states = if melee_sets.is_empty() {
            serde_json::Value::Null
        } else {
            let mut vanilla = Vec::new();
            for (label, donor, dagger) in [("Vanilla1HM", 0x033FE0u32, false), ("Vanilla1HMShort", 0x0913CA, true)] {
                if !melee_donors.contains_key(&donor) {
                    let donor_key = conv_legacy_model::ids::FormKey { local: donor, plugin: mapper.interner.intern("Fallout4.esm") };
                    let found = discover_legacy_weapon_donor_profiles(&mut session, &mut mapper, &config, donor_key)
                        .map_err(|e| PhaseError::Internal(e.to_string()))?;
                    melee_donors.insert(donor, found);
                }
                let graphs = |first: bool| {
                    let mut graphs: Vec<String> = melee_donors[&donor]
                        .iter()
                        .filter(|block| weapon_perspective(block) == Some(first as u16))
                        .filter_map(|block| mapper.interner.resolve(block.behaviour_graph))
                        .map(|graph| graph.replace('\\', "/"))
                        .collect();
                    graphs.sort_by_key(|graph| graph.to_ascii_lowercase());
                    graphs.dedup_by_key(|graph| graph.to_ascii_lowercase());
                    graphs
                };
                vanilla.push((label, dagger, graphs(false), graphs(true)));
            }
            stage_hand_states(
                prefix,
                &vanilla,
                &source_meshes,
                &target_root.join("meshes"),
                &mut melee_sets,
                &mut assets,
                &mut receipts,
            )
            .map_err(|error| PhaseError::Internal(format!("Skyrim hand states: {error}")))?
        };
        for (path, bytes) in &assets {
            write(&meshes.join(path), bytes).map_err(|error| PhaseError::Internal(error.to_string()))?;
        }
        let registered = register_legacy_weapon_profiles(
            &mut session,
            &mut mapper,
            &config,
            &meshes,
            &registrations,
        )
        .map_err(|e| PhaseError::Internal(e.to_string()))?;
        if !registered.warnings.is_empty() {
            return Err(PhaseError::Internal(
                registered
                    .warnings
                    .iter()
                    .filter_map(|warning| mapper.interner.resolve(*warning))
                    .collect::<Vec<_>>()
                    .join("; "),
            ));
        }
        register_gun_fire_sounds(
            &mut session,
            &mut mapper,
            prefix,
            registrations.iter().map(|registration| registration.target_weapon),
        )
        .map_err(|error| PhaseError::Internal(format!("Skyrim gun fire sounds: {error}")))?;
        let (hand_added, hand_changed) = if hand_states.is_null() {
            (0, 0)
        } else {
            register_hand_states(&mut session, &mut mapper, &config, prefix, &registrations, &melee_sets, &hand_states)
                .map_err(|error| PhaseError::Internal(format!("Skyrim hand-state records: {error}")))?
        };
        let (bow_added, bow_changed) = if ranged_sets.contains_key(&(super::ranged::RangedKind::Bow.key(), false)) {
            register_bow_actions(&mut session, &mut mapper, prefix, "Skyrim")
                .map_err(|error| PhaseError::Internal(format!("Skyrim bow actions: {error}")))?
        } else {
            (0, 0)
        };
        let grips = [false, true].map(|first| one_handed_grip(&melee_sets, first));
        let spell_hands = [false, true].map(|first| {
            let entry = &hand_states["magic"][if first { "1st" } else { "3rd" }];
            let graph = entry["graphs"]["Right"][super::hand_states::unarmed_graph(first)].as_str()?;
            Some((graph.replace('/', "\\"), entry["folder"].as_str()?.replace('/', "\\")))
        });
        let (shields, shield_assets) = super::super::tes_weapons::stage(&mut session, &mut mapper, &config, Game::SkyrimSe, prefix,
            ctx.source_extracted_dir, target_root, &registrations, &grips, &spell_hands).map_err(|error| PhaseError::Internal(error.to_string()))?;
        super::super::tes_weapons::publish(ctx.mod_path, &shield_assets, ctx.run.output_sink.as_deref()).map_err(|error| PhaseError::Internal(error.to_string()))?;
        // The weapon parts phase reads `weapons` and `actor_sets` the way it reads FNV's manifest.
        let actor_sets: Vec<_> = receipts.iter().filter(|receipt| receipt.get("weapon_grip").is_some()).cloned().collect();
        let manifest = json!({"profiles":converted.iter().map(|(source, target)| json!({"source":source.format(mapper.interner),"target":target.format(mapper.interner)})).collect::<Vec<_>>(),"weapons":weapons,"actor_sets":actor_sets,"clips":receipts,"hand_states":hand_states,"functionality_certified":false});
        write(
            &ctx.mod_path.join("debug/skyrim_weapon_animations.json"),
            &serde_json::to_vec_pretty(&manifest)
                .map_err(|e| PhaseError::Internal(e.to_string()))?,
        )
        .map_err(|error| PhaseError::Internal(error.to_string()))?;
        // Melee and ranged set clips were written by the shared tail; the rest are in `assets`.
        let files: std::collections::BTreeSet<&String> = assets
            .keys()
            .chain(melee_sets.values().flat_map(|(_, clips, _, _, _)| clips))
            .chain(ranged_sets.values().flat_map(|(_, clips, _)| clips))
            .collect();
        if let Some(sink) = &ctx.run.output_sink {
            for path in &files {
                sink.add_existing_file(&format!("meshes/{path}"), &meshes.join(path))
                    .map_err(|error| PhaseError::Internal(error.to_string()))?;
            }
        }
        Ok(PhaseReport {
            assets_written: files.len() as u32 + shields.assets_written,
            records_added: registered.records_added + hand_added + bow_added + shields.records_added,
            records_changed: registered.records_changed + hand_changed + bow_changed + shields.records_changed,
            ..Default::default()
        })
    }
}

/// The FO4 gun graph the injured-arm wrappers of the rifle donor wrap; the Skyrim bow/crossbow is grafted into it.
pub(super) fn ranged_core_graph(first: bool) -> &'static str {
    if first {
        "Actors/Character/_1stPerson/Behaviors/GunBehavior.hkx"
    } else {
        "Actors/Character/Behaviors/WeaponBehavior.hkx"
    }
}

/// Per (ranged set, perspective): clip folder, clips, and donor graph (lowercased) -> its clone.
pub(crate) type RangedSets = HashMap<(&'static str, bool), (String, Vec<String>, HashMap<String, String>)>;

/// One staged ranged set per (set, perspective), through the shared weapon pipeline. The core gun graph gets the source bow graft or the crossbow's gun slots and is cloned
/// against the set's clips; an injured-arm wrapper is copied with its reference to the core pointed at that clone (grafting a wrapper itself fails: it has no ready/equip slots).
#[allow(clippy::too_many_arguments)]
pub(crate) fn stage_ranged_profiles(
    game: Game,
    kind: super::ranged::RangedKind,
    donors: &[SubgraphBlock],
    prefix: &str,
    source_meshes: &Path,
    target_root: &Path,
    meshes_root: &Path,
    interner: &StringInterner,
    sets: &mut RangedSets,
    assets: &mut BTreeMap<String, Vec<u8>>,
    receipts: &mut Vec<serde_json::Value>,
    tracks: &VanillaTracks,
    clip_lengths: &VanillaClipDurations,
) -> Result<Vec<LegacyWeaponProfile>, ConversionError> {
    use super::SkyrimWeaponAction::{CrossbowReload, CrossbowRelease};
    let target_meshes = target_root.join("meshes");
    let read = |path: &str| {
        source_vfs::read(target_meshes.join(path)).map_err(|error| ConversionError::context(format!("{path}: {error}"), error))
    };
    let graph_of = |donor: &SubgraphBlock| {
        interner
            .resolve(donor.behaviour_graph)
            .map(|graph| graph.replace('\\', "/"))
            .ok_or(ConversionError::InvalidData("unresolved FO4 weapon donor graph".into()))
    };
    let mut result = Vec::new();
    for first in [false, true] {
        let perspective: Vec<_> = donors.iter().filter(|donor| weapon_perspective(donor) == Some(first as u16)).collect();
        if perspective.is_empty() {
            return Err(ConversionError::InvalidData(format!(
                "FO4 rifle donor has no {} profile",
                if first { "first-person" } else { "third-person" }
            )));
        }
        let cache = (kind.key(), first);
        if !sets.contains_key(&cache) {
            let core = ranged_core_graph(first);
            let mut graphs = vec![(core.to_string(), read(core)?)];
            for donor in &perspective {
                let graph = graph_of(donor)?;
                if !graphs.iter().any(|(known, _)| known.eq_ignore_ascii_case(&graph)) {
                    let bytes = read(&graph)?;
                    graphs.push((graph, bytes));
                }
            }
            let mut events = std::collections::HashSet::new();
            for (_, bytes) in &graphs {
                events.extend(super::melee::graph_event_names(&super::unpack(bytes)?));
            }
            let donor_paths = player_donor_paths(donors, first, interner);
            let set_id = format!("{prefix}_Weapons/{}", kind.key());
            let staged = if game == Game::Oblivion {
                super::super::oblivion_weapons::stage_bow_set(
                    first, &set_id, source_meshes, target_root, meshes_root, &donor_paths, &events, tracks,
                )?
            } else {
                super::ranged::stage_ranged_set(
                    kind, first, &set_id, source_meshes, target_root, meshes_root, &donor_paths, &events, tracks,
                )?
            };
            let slotted = match kind {
                super::ranged::RangedKind::Bow if game == Game::Oblivion => {
                    super::super::oblivion_weapons::stage_bow_graph(&graphs[0].1, source_meshes, &target_meshes, first, &staged.graph_clips)?
                }
                super::ranged::RangedKind::Bow => {
                    super::bow_graph::stage_profile(source_meshes, &target_meshes, &graphs[0].1, first, &staged.graph_clips)?
                }
                super::ranged::RangedKind::Crossbow => {
                    let clip = |action| {
                        staged
                            .graph_clips
                            .iter()
                            .find(|clip| clip.contract.action == action)
                            .ok_or_else(|| ConversionError::Missing(format!("Skyrim crossbow {action:?} clip")))
                    };
                    let support: Vec<_> = staged
                        .graph_clips
                        .iter()
                        .filter(|clip| !matches!(clip.contract.action, CrossbowRelease | CrossbowReload))
                        .cloned()
                        .collect();
                    super::crossbow_graph::stage_crossbow_actor_profile(&graphs[0].1, clip(CrossbowRelease)?, clip(CrossbowReload)?, &support)?
                        .graph_bytes
                }
            };
            let key = format!("{prefix}_{}_{}", kind.key(), if first { "1P" } else { "3P" });
            let retime = TriggerRetime { emitted: &staged.actor.clip_durations, vanilla: clip_lengths, donor_folders: &donor_paths, refire: None, reload_capacity: None, aims_from_fire: false };
            let cloned = super::super::weapon_actor_graph::stage_source_attachment_graphs(
                core,
                &slotted,
                &target_meshes,
                &key,
                &staged.actor.attachment_events.iter().map(String::as_str).collect::<Vec<_>>(),
                &staged.actor.clips,
                Some(&retime),
            )?;
            for (path, bytes) in cloned.assets {
                insert_asset(assets, &path, bytes)?;
            }
            let mut wrappers = HashMap::from([(core.to_ascii_lowercase(), cloned.wrapper_path.clone())]);
            let actor = if first { "Actors/Character/_1stPerson/" } else { "Actors/Character/" };
            let reference = |path: &str| path.strip_prefix(actor).unwrap_or(path).replace('/', "\\");
            let from = format!(">{}<", reference(core)).to_ascii_lowercase();
            let to = format!(">{}<", reference(&cloned.wrapper_path));
            for (graph, bytes) in &graphs[1..] {
                let xml = super::unpack(bytes)?;
                let lower = xml.to_ascii_lowercase();
                if !lower.contains(&from) {
                    return Err(ConversionError::InvalidData(format!("{graph} does not reference {core}")));
                }
                let (mut rewritten, mut at) = (String::with_capacity(xml.len()), 0);
                for (index, _) in lower.match_indices(&from) {
                    rewritten.push_str(&xml[at..index]);
                    rewritten.push_str(&to);
                    at = index + from.len();
                }
                rewritten.push_str(&xml[at..]);
                let (directory, filename) =
                    graph.rsplit_once('/').ok_or(ConversionError::InvalidData("wrapper graph has no directory".into()))?;
                let path = format!("{directory}/{key}_{filename}");
                insert_asset(assets, &path, havok_native::api::havok_xml_to_hkx(&rewritten).map_err(ConversionError::external)?)?;
                wrappers.insert(graph.to_ascii_lowercase(), path);
            }
            receipts.push(staged.actor.receipt);
            sets.insert(cache, (staged.actor.folder, staged.actor.clips, wrappers));
        }
        let (folder, clips, wrappers) = &sets[&cache];
        for donor in perspective {
            let graph = graph_of(donor)?;
            let wrapper = wrappers
                .get(&graph.to_ascii_lowercase())
                .ok_or_else(|| ConversionError::Missing(format!("ranged clone of {graph}")))?;
            result.push(LegacyWeaponProfile {
                donor: donor.clone(),
                custom_graph_path: wrapper.replace('/', "\\"),
                custom_animation_folders: vec![folder.replace('/', "\\")],
                emitted_clip_paths: clips.clone(),
            });
        }
    }
    Ok(result)
}

/// Per (set, perspective): clip folder, clips, attachment events, donor graph -> wrapper (dual-wield clones keyed
/// `dw:<graph>`), and the weapon grip the set's NIFs carry.
pub(crate) type MeleeSets =
    HashMap<(&'static str, bool), (String, Vec<String>, Vec<String>, HashMap<String, String>, Option<Rigid>)>;

/// One staged melee set per (set, perspective), through the shared weapon pipeline. Every donor graph of that perspective is cloned against the same clips, with triggers retimed
/// to them as FNV's are. The Staff set's clones also carry the right-hand casting states and clips. Oblivion's sets play its own clips (`oblivion_weapons::stage_melee_set`).
#[allow(clippy::too_many_arguments)]
pub(crate) fn stage_melee_profiles(
    game: Game,
    profile: &super::melee::MeleeProfile,
    donors: &[SubgraphBlock],
    prefix: &str,
    source_meshes: &Path,
    target_root: &Path,
    meshes_root: &Path,
    interner: &StringInterner,
    sets: &mut MeleeSets,
    assets: &mut BTreeMap<String, Vec<u8>>,
    receipts: &mut Vec<serde_json::Value>,
    tracks: &VanillaTracks,
    clip_lengths: &VanillaClipDurations,
) -> Result<Vec<LegacyWeaponProfile>, ConversionError> {
    let target_meshes = target_root.join("meshes");
    let mut result = Vec::new();
    for first in [false, true] {
        let perspective: Vec<_> = donors.iter().filter(|donor| weapon_perspective(donor) == Some(first as u16)).collect();
        if perspective.is_empty() {
            return Err(ConversionError::InvalidData(format!(
                "FO4 melee donor for {} has no {} profile",
                profile.key,
                if first { "first-person" } else { "third-person" }
            )));
        }
        let mut graphs = Vec::new();
        for donor in &perspective {
            let graph = interner
                .resolve(donor.behaviour_graph)
                .ok_or(ConversionError::InvalidData("unresolved FO4 melee donor graph".into()))?
                .replace('\\', "/");
            if !graphs.iter().any(|(known, _): &(String, Vec<u8>)| known.eq_ignore_ascii_case(&graph)) {
                let bytes = source_vfs::read(target_meshes.join(&graph))
                    .map_err(|error| ConversionError::context(format!("{graph}: {error}"), error))?;
                graphs.push((graph, bytes));
            }
        }
        let cache = (profile.key, first);
        if !sets.contains_key(&cache) {
            let mut events = std::collections::HashSet::new();
            for (_, bytes) in &graphs {
                events.extend(super::melee::graph_event_names(&super::unpack(bytes)?));
            }
            let donor_paths = player_donor_paths(donors, first, interner);
            let set_id = format!("{prefix}_Weapons/{}", profile.key);
            let set = if game == Game::Oblivion {
                super::super::oblivion_weapons::stage_melee_set(
                    profile, first, &set_id, source_meshes, target_root, meshes_root, &donor_paths, &events, tracks,
                )?
            } else {
                super::melee::stage_melee_set(
                    profile, first, &set_id, source_meshes, target_root, meshes_root, &donor_paths, &events, tracks,
                )?
            };
            let key = format!("{prefix}_{}_{}", profile.key, if first { "1P" } else { "3P" });
            let retime = TriggerRetime { emitted: &set.clip_durations, vanilla: clip_lengths, donor_folders: &donor_paths, refire: None, reload_capacity: None, aims_from_fire: false };
            let mut clips = set.clips;
            let mut wrappers = HashMap::new();
            if profile.key == "Staff" {
                // A staff casts its enchantment instead of swinging, on the casting contract Northern Fables drives.
                let (casting, casting_clips) = if game == Game::Oblivion {
                    super::super::oblivion_weapons::stage_staff_casts(first, prefix, source_meshes, &target_meshes)?
                } else {
                    super::hand_states::stage_clips(
                        super::hand_states::Kind::Staff,
                        first,
                        prefix,
                        source_meshes,
                        &target_meshes,
                        &events,
                        set.grip.as_ref(),
                    )?
                };
                for (path, bytes) in casting_clips {
                    insert_asset(assets, &path, bytes)?;
                }
                receipts.push(json!({"staff_casting": true, "first_person": first, "clips": casting.receipts}));
                clips.extend(casting.clips);
                wrappers = super::hand_states::stage_graphs(
                    &graphs,
                    &target_meshes,
                    &key,
                    &set.attachment_events,
                    &clips,
                    first,
                    &super::hand_states::casting_surgery(&["Right"]),
                    assets,
                    Some(&retime),
                )?;
            } else {
                for (graph, bytes) in &graphs {
                    let cloned = super::super::weapon_actor_graph::stage_source_attachment_graphs(
                        graph,
                        bytes,
                        &target_meshes,
                        &key,
                        &set.attachment_events.iter().map(String::as_str).collect::<Vec<_>>(),
                        &clips,
                        Some(&retime),
                    )?;
                    for (path, bytes) in cloned.assets {
                        insert_asset(assets, &path, bytes)?;
                    }
                    wrappers.insert(graph.clone(), cloned.wrapper_path);
                }
            }
            receipts.push(set.receipt);
            sets.insert(cache, (set.folder, clips, set.attachment_events, wrappers, set.grip));
        }
        if profile.family == "1hm" {
            let grip = sets[&cache].4;
            ensure_dual_wield_clips(first, prefix, &graphs, source_meshes, &target_meshes, sets, assets, receipts, grip.as_ref())?;
            let (_, clips, attachment_events, wrappers, _) = &sets[&cache];
            let pending: Vec<_> =
                graphs.iter().filter(|(graph, _)| !wrappers.contains_key(&format!("{DUAL_WIELD_PREFIX}{graph}"))).cloned().collect();
            if !pending.is_empty() {
                let staged = super::hand_states::stage_graphs(
                    &pending,
                    &target_meshes,
                    &format!("{prefix}_{}_DW_{}", profile.key, if first { "1P" } else { "3P" }),
                    attachment_events,
                    clips,
                    first,
                    &super::hand_states::dual_wield_surgery(first, profile.key == "Dagger"),
                    assets,
                    None,
                )?;
                let wrappers = &mut sets.get_mut(&cache).unwrap().3;
                for (graph, wrapper) in staged {
                    wrappers.insert(format!("{DUAL_WIELD_PREFIX}{graph}"), wrapper);
                }
            }
        }
        let (folder, clips, _, wrappers, _) = &sets[&cache];
        for donor in perspective {
            let graph = interner.resolve(donor.behaviour_graph).unwrap_or_default().replace('\\', "/");
            result.push(LegacyWeaponProfile {
                donor: donor.clone(),
                custom_graph_path: wrappers[&graph].replace('/', "\\"),
                custom_animation_folders: vec![folder.replace('/', "\\")],
                emitted_clip_paths: clips.clone(),
            });
        }
    }
    Ok(result)
}

/// A set's wrapper map keys its dual-wield graph clones as `dw:<donor graph>`.
pub(super) const DUAL_WIELD_PREFIX: &str = "dw:";

/// Dual-wield clips of one perspective, staged once and shared by every one-handed set and vanilla 1HM; `grip` is the one-handed sets' (they all clone the machete and convert the 1hm idle).
#[allow(clippy::too_many_arguments)]
fn ensure_dual_wield_clips(
    first: bool,
    prefix: &str,
    graphs: &[(String, Vec<u8>)],
    source_meshes: &Path,
    target_meshes: &Path,
    sets: &mut MeleeSets,
    assets: &mut BTreeMap<String, Vec<u8>>,
    receipts: &mut Vec<serde_json::Value>,
    grip: Option<&Rigid>,
) -> Result<(), ConversionError> {
    if sets.contains_key(&("DualWield", first)) {
        return Ok(());
    }
    let events = super::hand_states::graph_events(graphs)?;
    let (staged, clips) = super::hand_states::stage_clips(
        super::hand_states::Kind::DualWield,
        first,
        prefix,
        source_meshes,
        target_meshes,
        &events,
        grip,
    )?;
    for (path, bytes) in clips {
        insert_asset(assets, &path, bytes)?;
    }
    receipts.push(json!({"dual_wield": true, "first_person": first, "clips": staged.receipts}));
    sets.insert(("DualWield", first), (staged.folder, staged.clips, staged.attachment_events, HashMap::new(), grip.copied()));
    Ok(())
}

/// Dual-wield clones of vanilla one-handed melee graphs and the casting clones of the unarmed graph, plus a summary of every hand-state graph and clip folder
/// (Skyrim sets included) for the RACE writer. `vanilla` = (label, dagger, 3P donor graphs, 1P donor graphs).
pub(super) fn stage_hand_states(
    prefix: &str,
    vanilla: &[(&str, bool, Vec<String>, Vec<String>)],
    source_meshes: &Path,
    target_meshes: &Path,
    sets: &mut MeleeSets,
    assets: &mut BTreeMap<String, Vec<u8>>,
    receipts: &mut Vec<serde_json::Value>,
) -> Result<serde_json::Value, ConversionError> {
    use super::hand_states::{Kind, MAGIC_VARIANTS, magic_surgery, stage_clips, stage_graphs, unarmed_graph};
    let read = |graph: &String| -> Result<(String, Vec<u8>), ConversionError> {
        let bytes = source_vfs::read(target_meshes.join(graph)).map_err(|error| ConversionError::context(format!("{graph}: {error}"), error))?;
        Ok((graph.clone(), bytes))
    };
    let mut summary = serde_json::Map::new();
    let (mut dual_wield, mut magic) = (serde_json::Map::new(), serde_json::Map::new());
    for first in [false, true] {
        let label = if first { "1st" } else { "3rd" };
        let mut graphs = serde_json::Map::new();
        for (key, dagger, third_graphs, first_graphs) in vanilla {
            let donors = (if first { first_graphs } else { third_graphs }).iter().map(read).collect::<Result<Vec<_>, _>>()?;
            let grip = one_handed_grip(sets, first);
            ensure_dual_wield_clips(first, prefix, &donors, source_meshes, target_meshes, sets, assets, receipts, grip.as_ref())?;
            let attachment = sets[&("DualWield", first)].2.clone();
            let staged = stage_graphs(
                &donors,
                target_meshes,
                &format!("{prefix}_{key}_DW_{}", if first { "1P" } else { "3P" }),
                &attachment,
                &[],
                first,
                &super::hand_states::dual_wield_surgery(first, *dagger),
                assets,
                None,
            )?;
            graphs.insert((*key).into(), json!(staged));
        }
        for ((set, set_first), (_, _, _, wrappers, _)) in sets.iter() {
            let staged: BTreeMap<_, _> =
                wrappers.iter().filter_map(|(graph, wrapper)| Some((graph.strip_prefix(DUAL_WIELD_PREFIX)?, wrapper))).collect();
            if *set_first == first && !staged.is_empty() {
                graphs.insert((*set).into(), json!(staged));
            }
        }
        if let Some((folder, clips, _, _, _)) = sets.get(&("DualWield", first)) {
            dual_wield.insert(label.into(), json!({"folder": folder, "clips": clips, "graphs": graphs}));
        }

        let unarmed = vec![read(&unarmed_graph(first))?];
        let events = super::hand_states::graph_events(&unarmed)?;
        let (staged, clips) = stage_clips(Kind::Magic, first, prefix, source_meshes, target_meshes, &events, None)?;
        for (path, bytes) in clips {
            insert_asset(assets, &path, bytes)?;
        }
        receipts.push(json!({"magic": true, "first_person": first, "clips": staged.receipts}));
        let mut variants = serde_json::Map::new();
        for variant in MAGIC_VARIANTS {
            let wrappers = stage_graphs(
                &unarmed,
                target_meshes,
                &format!("{prefix}_Magic{variant}_{}", if first { "1P" } else { "3P" }),
                &staged.attachment_events,
                &[],
                first,
                &magic_surgery(variant),
                assets,
                None,
            )?;
            variants.insert(variant.into(), json!(wrappers));
        }
        magic.insert(label.into(), json!({"folder": staged.folder, "clips": staged.clips, "graphs": variants}));
    }
    summary.insert("dual_wield".into(), serde_json::Value::Object(dual_wield));
    summary.insert("magic".into(), serde_json::Value::Object(magic));
    Ok(serde_json::Value::Object(summary))
}

/// Actor keywords Northern Fables toggles, by EditorID. They are not prefixed, so NF finds them in any output plugin.
pub(crate) const HAND_STATE_KEYWORDS: [&str; 3] = ["B21_AB_DW_DualWieldActive", "B21_AB_MAG_LeftHand", "B21_AB_MAG_RightHand"];
const ONE_HANDED_SETS: [&str; 4] = ["1HSword", "Dagger", "1HAxe", "Mace"];

/// The weapon grip of the one-handed sets, which all share it (`ensure_dual_wield_clips`).
fn one_handed_grip(sets: &MeleeSets, first: bool) -> Option<Rigid> {
    ONE_HANDED_SETS.iter().find_map(|set| sets.get(&(*set, first)).and_then(|(_, _, _, _, grip)| *grip))
}

/// Points the WEAP at its own World/FirstPerson NIFs, which the weapon parts phase writes from the converted models
/// with the set's grip and scale as it does FNV's, and returns that phase's plan row (None for a WEAP without a model).
fn plan_weapon_models(
    session: &mut crate::session::PluginSession<'_>,
    interner: &StringInterner,
    prefix: &str,
    source_key: conv_legacy_model::ids::FormKey,
    target_key: conv_legacy_model::ids::FormKey,
    set_id: &str,
) -> Result<Option<serde_json::Value>, ConversionError> {
    use super::super::legacy_weapons::{editor_id, model_path, safe_name, set_model_path};
    let schema = session.schema().map_err(ConversionError::external)?;
    let mut target = session.record_decoded(&target_key, &schema, interner).map_err(ConversionError::external)?;
    let Some(copy_world) = model_path(&target, b"MODL", interner).filter(|path| !path.is_empty()) else {
        return Ok(None);
    };
    let copy_first = model_path(&target, b"MOD4", interner).filter(|path| !path.is_empty()).unwrap_or_else(|| copy_world.clone());
    let eid = editor_id(&target, interner).unwrap_or_default();
    let root = format!("Weapons/{}/{}_{:06X}", safe_name(prefix), safe_name(&eid), source_key.local);
    let (world, first) = (format!("{root}/World.nif"), format!("{root}/FirstPerson.nif"));
    set_model_path(&mut target, b"MODL", &world, interner);
    set_model_path(&mut target, b"MOD4", &first, interner);
    session.replace_record_contents(target, &schema, interner).map_err(ConversionError::external)?;
    Ok(Some(json!({"weapon": eid, "status": "staged", "actor_set": set_id, "models": [
        {"perspective": "Third", "output_model": world, "copy_from_model": copy_world},
        {"perspective": "First", "output_model": first, "copy_from_model": copy_first},
    ]})))
}

/// Writes the hand-state KYWDs and one additive RACE (SADD -> HumanRaceSubGraphData) of their subgraph blocks. Each is a donor block plus one actor keyword in SAKD,
/// so it wins RaceSubGraphData::GetBestMatch exactly while that keyword is on the actor.
/// - Unarmed: + LeftHand, + RightHand, + both, without the donor's weapon keywords: a spell in a hand is the actor's equipped item, so the target keywords are the
///   spell's and never the unarmed weapon's (MiddleHighUtil::AddActorWeaponsToTargetKeywords).
fn register_hand_states(
    session: &mut crate::session::PluginSession<'_>,
    mapper: &mut FormKeyMapper,
    config: &FixupConfig,
    prefix: &str,
    registrations: &[LegacyWeaponProfileRegistration],
    sets: &MeleeSets,
    summary: &serde_json::Value,
) -> Result<(u32, u32), ConversionError> {
    use crate::fixups::face::build_additive_race_record::{build_additive_race_record, parse_canonical_subgraphs};
    use conv_legacy_model::ids::FormKey;
    let schema = session.schema().map_err(ConversionError::external)?;
    let fallout4 = mapper.interner.intern("Fallout4.esm");
    let parent = FormKey { local: 0x166729, plugin: fallout4 };
    let template = crate::fixups::master_record_numbering::load_target_race_template_from_masters(
        session, &schema, mapper, config, parent,
    )
    .ok_or(ConversionError::Missing("FO4 human subgraph template".into()))?;
    let keyed = |mapper: &mut FormKeyMapper, sig: [u8; 4], eid: &str| {
        crate::fixups::allocate_singleton(mapper, SigCode(sig), eid).map_err(|error| ConversionError::InvalidData(error.to_string()))
    };
    let mut records = Vec::new();
    let mut keyword_keys = Vec::new();
    for name in HAND_STATE_KEYWORDS {
        let eid = mapper.interner.intern(name);
        let key = keyed(mapper, *b"KYWD", name)?;
        let mut keyword = Record::new(SigCode(*b"KYWD"), key);
        set_eid(&mut keyword, eid);
        records.push(keyword);
        keyword_keys.push(key);
    }
    let [dual, left, right] = [keyword_keys[0], keyword_keys[1], keyword_keys[2]];
    let windows = |path: &str| path.replace('/', "\\");
    let mut blocks = Vec::new();
    for set in ONE_HANDED_SETS {
        let editor_id = format!("{prefix}_SkyrimWeapon_{set}");
        let Some(registration) = registrations.iter().find(|registration| registration.editor_id == editor_id) else {
            continue;
        };
        let set_keyword = registered_set_keyword(session, &schema, mapper, registration)?;
        for profile in &registration.profiles {
            let first = weapon_perspective(&profile.donor) == Some(1);
            let graph = mapper.interner.resolve(profile.donor.behaviour_graph).unwrap_or_default().replace('\\', "/");
            let clone = sets
                .get(&(set, first))
                .and_then(|(_, _, _, wrappers, _)| wrappers.get(&format!("{DUAL_WIELD_PREFIX}{graph}")))
                .ok_or_else(|| ConversionError::Missing(format!("{set} dual-wield clone of {graph}")))?;
            let dual_folder = &sets
                .get(&("DualWield", first))
                .ok_or(ConversionError::Missing("dual-wield clips".into()))?
                .0;
            let mut block = profile.donor.clone();
            block.behaviour_graph = mapper.interner.intern(&windows(clone));
            let ours = [mapper.interner.intern(&profile.custom_animation_folders[0]), mapper.interner.intern(&windows(dual_folder))];
            block.paths.retain(|path| !ours.contains(path));
            block.paths.splice(0..0, ours);
            block.target_keywords = vec![set_keyword];
            block.subgraph_keywords.push(dual);
            blocks.push(block);
        }
    }
    let short = [0x023465, 0x0D20A6];
    for donor in parse_canonical_subgraphs(&template) {
        let Some(perspective) = weapon_perspective(&donor) else { continue };
        let label = if perspective == 1 { "1st" } else { "3rd" };
        let mut gates: Vec<u32> =
            donor.target_keywords.iter().map(|key| if key.plugin == fallout4 { key.local } else { u32::MAX }).collect();
        gates.sort_unstable();
        let graph = mapper.interner.resolve(donor.behaviour_graph).unwrap_or_default().replace('\\', "/");
        let staged = |kind: &str, variant: &str| -> Result<(String, String), ConversionError> {
            let entry = &summary[kind][label];
            let clone = entry["graphs"][variant][graph.as_str()]
                .as_str()
                .ok_or_else(|| ConversionError::Missing(format!("{kind} {variant} clone of {graph}")))?;
            Ok((windows(clone), windows(entry["folder"].as_str().unwrap_or_default())))
        };
        let mut add = |clone: String, folder: String, extra: &[FormKey], weapon_gated: bool| {
            let mut block = donor.clone();
            if !weapon_gated {
                block.target_keywords.clear();
            }
            block.behaviour_graph = mapper.interner.intern(&clone);
            block.paths.insert(0, mapper.interner.intern(&folder));
            block.subgraph_keywords.extend_from_slice(extra);
            blocks.push(block);
        };
        if gates == short[..1] || gates == short {
            let (clone, folder) = staged("dual_wield", if gates.len() == 1 { "Vanilla1HM" } else { "Vanilla1HMShort" })?;
            add(clone, folder, &[dual], true);
        } else if donor.subgraph_keywords.is_empty() && gates == if perspective == 1 { vec![] } else { vec![0x02405E, 0x05240E] } {
            for (variant, extra) in [("Left", vec![left]), ("Right", vec![right]), ("Dual", vec![left, right])] {
                let (clone, folder) = staged("magic", variant)?;
                add(clone, folder, &extra, false);
            }
        }
    }
    let race_name = format!("{prefix}_HandStatesHumanRaceAdditive");
    let race_eid = mapper.interner.intern(&race_name);
    let race_key = keyed(mapper, *b"RACE", &race_name)?;
    let mut race = build_additive_race_record(template, parent, &blocks);
    race.form_key = race_key;
    set_eid(&mut race, race_eid);
    records.push(race);
    let (mut added, mut changed) = (0, 0);
    for record in records {
        if session.record_decoded(&record.form_key, &schema, mapper.interner).is_ok() {
            session.replace_record_contents(record, &schema, mapper.interner).map_err(ConversionError::external)?;
            changed += 1;
        } else {
            session.add_record(record, &schema, mapper.interner).map_err(ConversionError::external)?;
            added += 1;
        }
    }
    Ok((added, changed))
}

/// FO4's NPC bow AI (`CombatBehaviorTreeBow`, WEAP animation type 7) draws with ActionRightAttack, releases with ActionRightRelease and lowers with
/// ActionRightInterrupt. The 3P bow clone borrows WeaponBehavior's IDLE roots, which has no ActionRightAttack root, and its interrupt sends attackRelease,
/// which would loose the arrow. So the draw gets a root and the interrupt a first child sending Skyrim's cancel, both only for bows.
/// `game` (Skyrim, Oblivion) names the IDLEs: `{prefix}_{game}BowAttack` and `{prefix}_{game}BowCancel`.
pub(crate) fn register_bow_actions(
    session: &mut crate::session::PluginSession<'_>,
    mapper: &mut FormKeyMapper,
    prefix: &str,
    game: &str,
) -> Result<(u32, u32), ConversionError> {
    let graph = ranged_core_graph(false).replace('/', "\\");
    let (mut added, mut changed) = (0, 0);
    for (name, parent, event) in [("BowAttack", 0x013005, "bowAttackStart"), ("BowCancel", 0x0DD3CD, "attackStop")] {
        // GetWeaponAnimType (108) == 7: the equipped weapon is a bow.
        if register_action_idle(session, mapper, &format!("{prefix}_{game}{name}"), parent, &graph, event, (108, FieldValue::Uint(0), 7.0))? {
            added += 1;
        } else {
            changed += 1;
        }
    }
    Ok((added, changed))
}

/// An IDLE under Fallout4.esm's action or IDLE `parent`, sending `event` to actors on `graph` while the condition (function, parameter, value) holds.
/// True when the record is new.
pub(crate) fn register_action_idle(
    session: &mut crate::session::PluginSession<'_>,
    mapper: &mut FormKeyMapper,
    name: &str,
    parent: u32,
    graph: &str,
    event: &str,
    (function, parameter, value): (u64, FieldValue, f32),
) -> Result<bool, ConversionError> {
    use super::super::skyrim_rider::{field, structure};
    use conv_legacy_model::ids::FormKey;
    let schema = session.schema().map_err(ConversionError::external)?;
    let interner = mapper.interner;
    let fallout4 = interner.intern("Fallout4.esm");
    let eid = interner.intern(name);
    let key = crate::fixups::allocate_singleton(mapper, SigCode(*b"IDLE"), name).map_err(|error| ConversionError::InvalidData(error.to_string()))?;
    let mut idle = Record::new(SigCode(*b"IDLE"), key);
    set_eid(&mut idle, eid);
    idle.fields.extend([
        field(*b"CTDA", structure(interner, &[
            ("type", FieldValue::Uint(0)),
            ("unknown_u8_1", FieldValue::Uint(0)),
            ("unknown_u8_2", FieldValue::Uint(0)),
            ("unknown_u8_3", FieldValue::Uint(0)),
            ("comparison_value", FieldValue::Float(value)),
            ("function", FieldValue::Uint(function)),
            ("unknown_u8_6", FieldValue::Uint(0)),
            ("unknown_u8_7", FieldValue::Uint(0)),
            ("parameter_1", parameter),
            ("parameter_2", FieldValue::Uint(0)),
            ("run_on", FieldValue::Uint(0)),
            ("reference", FieldValue::Uint(0)),
            ("parameter_3", FieldValue::Int(-1)),
        ])),
        field(*b"DNAM", FieldValue::String(interner.intern(graph))),
        field(*b"ENAM", FieldValue::String(interner.intern(event))),
        // No previous sibling: the engine inserts the IDLE first among its parent's children.
        field(*b"ANAM", structure(interner, &[
            ("parent", FieldValue::FormKey(FormKey { local: parent, plugin: fallout4 })),
            ("previous", FieldValue::Uint(0)),
        ])),
        field(*b"DATA", structure(interner, &[
            ("looping_seconds_both_255_forever_min", FieldValue::Uint(0)),
            ("looping_seconds_both_255_forever_max", FieldValue::Uint(0)),
            ("flags", FieldValue::Uint(0)),
            ("animation_group_section", FieldValue::Uint(0)),
            ("replay_delay", FieldValue::Uint(0)),
        ])),
    ]);
    if session.record_decoded(&key, &schema, interner).is_ok() {
        session.replace_record_contents(idle, &schema, interner).map_err(ConversionError::external)?;
        return Ok(false);
    }
    session.add_record(idle, &schema, interner).map_err(ConversionError::external)?;
    Ok(true)
}

/// The set keyword `register_legacy_weapon_profiles` put on the set's WEAP (EditorID `<set>WeaponAnimationKeyword`).
pub(crate) fn registered_set_keyword(
    session: &mut crate::session::PluginSession<'_>,
    schema: &conv_legacy_model::schema::AuthoringSchema,
    mapper: &mut FormKeyMapper,
    registration: &LegacyWeaponProfileRegistration,
) -> Result<conv_legacy_model::ids::FormKey, ConversionError> {
    let wanted = format!("{}WeaponAnimationKeyword", registration.editor_id);
    let weapon = session.record_decoded(&registration.target_weapon, schema, mapper.interner).map_err(ConversionError::external)?;
    let keywords: Vec<_> = weapon
        .fields
        .iter()
        .filter(|field| field.sig.0 == *b"KWDA")
        .flat_map(|field| match &field.value {
            FieldValue::List(values) => values.iter().filter_map(|value| match value { FieldValue::FormKey(key) => Some(*key), _ => None }).collect(),
            FieldValue::FormKey(key) => vec![*key],
            _ => Vec::new(),
        })
        .collect();
    let output = mapper.output_plugin_sym();
    for key in keywords.into_iter().filter(|key| key.plugin == output) {
        let record = session.record_decoded(&key, schema, mapper.interner).map_err(ConversionError::external)?;
        if record.eid.and_then(|eid| mapper.interner.resolve(eid)).is_some_and(|eid| eid == wanted) {
            return Ok(key);
        }
    }
    Err(ConversionError::Missing(format!("{wanted} on its WEAP")))
}

fn set_eid(record: &mut Record, eid: conv_legacy_model::sym::Sym) {
    record.eid = Some(eid);
    match record.fields.iter_mut().find(|field| field.sig.0 == *b"EDID") {
        Some(field) => field.value = FieldValue::String(eid),
        None => record.fields.insert(
            0,
            conv_legacy_model::record::FieldEntry { sig: conv_legacy_model::ids::SubrecordSig(*b"EDID"), value: FieldValue::String(eid) },
        ),
    }
}

/// Every weapon of a set plays the same clips and graphs, so they share one registration identity (`game`: Skyrim, Oblivion): the writer allocates
/// one KYWD and additive RACE per set instead of a full HumanRace copy per weapon.
#[allow(clippy::too_many_arguments)]
pub(crate) fn set_registration(
    prefix: &str,
    game: &str,
    set_key: &str,
    category: u8,
    target_weapon: conv_legacy_model::ids::FormKey,
    donor_weapon: conv_legacy_model::ids::FormKey,
    profiles: Vec<LegacyWeaponProfile>,
    interner: &StringInterner,
) -> LegacyWeaponProfileRegistration {
    LegacyWeaponProfileRegistration {
        source_weapon: conv_legacy_model::ids::FormKey {
            local: category as u32,
            plugin: interner.intern(&format!("__{}_weapon_set__{prefix}", game.to_ascii_lowercase())),
        },
        target_weapon,
        donor_weapon,
        editor_id: format!("{prefix}_{game}Weapon_{set_key}"),
        profiles,
        animation_set: None,
    }
}

fn weapon_category(record: &Record, interner: &StringInterner) -> Option<u8> {
    match &record
        .fields
        .iter()
        .find(|field| field.sig.0 == *b"DNAM")?
        .value
    {
        FieldValue::Bytes(bytes) if bytes.len() == 100 => bytes.first().copied(),
        FieldValue::Struct(fields) => fields.iter().find_map(|(name, value)| {
            if interner
                .resolve(*name)?
                .chars()
                .filter(|ch| ch.is_ascii_alphanumeric())
                .collect::<String>()
                .eq_ignore_ascii_case("animationtype")
            {
                match value {
                    FieldValue::Uint(value) => u8::try_from(*value).ok(),
                    FieldValue::Int(value) => u8::try_from(*value).ok(),
                    FieldValue::String(value) => {
                        match interner.resolve(*value)?.to_ascii_lowercase().as_str() {
                            "onehandsword" => Some(1),
                            "onehanddagger" => Some(2),
                            "onehandaxe" => Some(3),
                            "onehandmace" => Some(4),
                            "twohandsword" => Some(5),
                            "twohandaxe" => Some(6),
                            "bow" => Some(7),
                            "crossbow" => Some(9),
                            _ => None,
                        }
                    }
                    _ => None,
                }
            } else {
                None
            }
        }),
        _ => None,
    }
}

pub(super) fn insert_asset(
    assets: &mut BTreeMap<String, Vec<u8>>,
    path: &str,
    bytes: Vec<u8>,
) -> Result<(), ConversionError> {
    if let Some(previous) = assets.get(path) {
        if previous != &bytes {
            return Err(ConversionError::Conflict(format!("conflicting Skyrim weapon asset {path}")));
        }
    } else {
        assets.insert(path.into(), bytes);
    }
    Ok(())
}

fn write(path: &Path, bytes: &[u8]) -> Result<(), ConversionError> {
    std::fs::create_dir_all(path.parent().ok_or(ConversionError::Missing("missing Skyrim weapon asset parent".into()))?).map_err(ConversionError::external)?;
    std::fs::write(path, bytes).map_err(|e| ConversionError::context(format!("{}: {e}", path.display()), e))
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_legacy_model::ids::{FormKey, SubrecordSig};
    use conv_legacy_model::record::FieldEntry;

    #[test]
    fn source_weapon_category_accepts_source_schema_and_rejects_target_binary() {
        let interner = StringInterner::new();
        let mut record = Record::new(
            SigCode(*b"WEAP"),
            FormKey {
                local: 1,
                plugin: interner.intern("Source.esm"),
            },
        );
        for category in [7, 9] {
            let mut bytes = vec![0; 100];
            bytes[0] = category;
            record.fields = vec![FieldEntry {
                sig: SubrecordSig(*b"DNAM"),
                value: FieldValue::Bytes(bytes.into()),
            }]
            .into();
            assert_eq!(weapon_category(&record, &interner), Some(category));
            record.fields[0].value = FieldValue::Struct(vec![(
                interner.intern("animation_type"),
                FieldValue::Uint(category.into()),
            )]);
            assert_eq!(weapon_category(&record, &interner), Some(category));
        }
        record.fields[0].value = FieldValue::Bytes(vec![7; 136].into());
        assert_eq!(weapon_category(&record, &interner), None);
    }

    #[test]
    fn shared_profiles_reject_conflicting_clip_bytes() {
        let mut assets = BTreeMap::new();
        insert_asset(
            &mut assets,
            "Actors/Character/Animations/Source.hkx",
            vec![1],
        )
        .unwrap();
        insert_asset(
            &mut assets,
            "Actors/Character/Animations/Source.hkx",
            vec![1],
        )
        .unwrap();
        assert!(
            insert_asset(
                &mut assets,
                "Actors/Character/Animations/Source.hkx",
                vec![2]
            )
            .is_err()
        );
        assert_eq!(assets.len(), 1);
    }

    #[test]
    fn npc_bows_draw_and_cancel_through_weapon_behavior_idle_roots() {
        use crate::session::open_session;
        use conv_legacy_model::formkey_mapper::MapperOptions;
        use esp_authoring_core::plugin_runtime::{
            plugin_handle_add_master_native, plugin_handle_close_native, plugin_handle_new_native,
        };
        let mut interner = StringInterner::new();
        let target = plugin_handle_new_native("B21_BowActionsTest.esp", Some("fo4")).unwrap();
        plugin_handle_add_master_native(target, "Fallout4.esm", None).unwrap();
        {
            let options = MapperOptions {
                output_plugin_name: "B21_BowActionsTest.esp".into(),
                target_master_names: vec!["Fallout4.esm".into()],
                ..Default::default()
            };
            let mut mapper = FormKeyMapper::new([], options, &mut interner);
            let mut session = open_session(target, None).unwrap();
            let schema = session.schema().unwrap();
            assert_eq!(register_bow_actions(&mut session, &mut mapper, "B21", "Skyrim").unwrap(), (2, 0));
            assert_eq!(register_bow_actions(&mut session, &mut mapper, "B21", "Skyrim").unwrap(), (0, 2), "a rerun replaces the IDLEs");
            let interner = mapper.interner;
            let idles: Vec<_> = session
                .form_keys_of_sig(SigCode(*b"IDLE"), interner)
                .unwrap()
                .iter()
                .map(|key| session.record_decoded(key, &schema, interner).unwrap())
                .collect();
            assert_eq!(idles.len(), 2);
            let fallout4 = interner.intern("Fallout4.esm");
            for (eid, event, parent) in [("B21_SkyrimBowAttack", "bowAttackStart", 0x013005), ("B21_SkyrimBowCancel", "attackStop", 0x0DD3CD)] {
                let idle = idles
                    .iter()
                    .find(|idle| idle.eid.and_then(|name| interner.resolve(name)) == Some(eid))
                    .unwrap_or_else(|| panic!("no {eid}"));
                let value = |sig: &[u8; 4]| &idle.fields.iter().find(|field| field.sig.0 == *sig).unwrap_or_else(|| panic!("{eid}: no {sig:?}")).value;
                let text = |sig: &[u8; 4]| match value(sig) {
                    FieldValue::String(text) => interner.resolve(*text),
                    _ => None,
                };
                assert_eq!(text(b"ENAM"), Some(event));
                assert_eq!(text(b"DNAM"), Some("Actors\\Character\\Behaviors\\WeaponBehavior.hkx"), "{eid}: the root the 3P bow clone borrows");
                let FieldValue::Bytes(condition) = value(b"CTDA") else { panic!("{eid}: condition did not decode to its native payload") };
                assert_eq!(condition[0], 0, "{eid}: ==");
                assert_eq!(f32::from_le_bytes(condition[4..8].try_into().unwrap()), 7.0, "{eid}: bow");
                assert_eq!(u16::from_le_bytes(condition[8..10].try_into().unwrap()), 108, "{eid}: GetWeaponAnimType");
                assert_eq!(u32::from_le_bytes(condition[20..24].try_into().unwrap()), 0, "{eid}: on the subject");
                let FieldValue::Struct(members) = value(b"ANAM") else { panic!("{eid}: ANAM {:?}", value(b"ANAM")) };
                // Decoded members carry the schema's display labels (Parent, Previous).
                let member = |name: &str| {
                    members.iter().find(|(key, _)| interner.resolve(*key).is_some_and(|key| key.eq_ignore_ascii_case(name))).map(|(_, value)| value)
                };
                let anam: Vec<_> = members.iter().map(|(key, value)| (interner.resolve(*key), value)).collect();
                assert!(matches!(member("parent"), Some(FieldValue::FormKey(key)) if *key == FormKey { local: parent, plugin: fallout4 }), "{eid}: ANAM {anam:?}");
                assert!(matches!(member("previous"), Some(FieldValue::Uint(0))), "{eid}: first child, ANAM {anam:?}");
            }
        }
        assert!(plugin_handle_close_native(target));
    }
}
