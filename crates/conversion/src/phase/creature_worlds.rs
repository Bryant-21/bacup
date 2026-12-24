//! The two raw worlds the FNV/FO3 creature phases run on: the source as the translator reads it
//! (`conv_translate::World`, the creature planner and live cluster), and the post-translate output
//! (`conv_core::World`: target, masters, source and the run's mapper; the runtime catalogs).

use conv_core::error::ConversionError;
use conv_core::plugin::Sig;
use conv_translate::world::{RunConfig, World};

use conv_legacy_model::formkey_mapper::{MapperOptions, MapperState};
use crate::rules_bridge::{RuleHandles, RuleInputs};
use crate::run::ConversionRun;

macro_rules! handles {
    ($run:expr) => {
        RuleHandles {
            target: $run.target_handle_id,
            source: Some($run.source_handle_id).filter(|id| *id != 0),
            masters: &$run.master_handle_ids,
            source_game: $run.source.as_str(),
            target_game: $run.target.as_str(),
            source_extracted_dir: $run.config.source_extracted_dir.as_deref(),
            target_extracted_dir: $run.config.target_extracted_dir.as_deref(),
            mod_path: $run.config.mod_path.as_deref(),
            whole_plugin: $run.config.is_whole_plugin,
            root_sig: $run.config.root_sig.map(|s| s.0),
            defer_placed_child_ref_class: $run.config.defer_placed_child_ref_class,
            nif_assets: $run.config.asset_phases.nifs,
            frame_power_armor: $run.config.frame_power_armor,
            unresolved_source_refs: &[],
            dropped_output_object_ids: &[],
            target_assets: $run.target_assets.clone(),
            converted_masters: Default::default(),
        }
    };
}

/// The run's source as the translator world holds it. The target masters are not opened: the creature planner and live cluster read only
/// the source, and loading FO4's masters costs too much memory at the plan peak.
pub(crate) fn source_world(run: &ConversionRun) -> Result<World, ConversionError> {
    let (_, source, _) = RuleInputs::default().get(&RuleHandles { masters: &[], ..handles!(run) })?;
    let source = source.ok_or(ConversionError::InvalidData("the creature phases need the run's source plugin".into()))?;
    // The cluster keys records by interned plugin name, so the world must name the source as the run does.
    let handle_name = crate::source_read::plugin_name_for_handle(run.source_handle_id).map_err(ConversionError::external)?;
    if source.name != handle_name {
        return Err(ConversionError::InvalidData(format!("source plugin {} opens as {}", handle_name, source.name)));
    }
    let config = RunConfig {
        source_game: run.source.as_str().to_string(),
        target_game: run.target.as_str().to_string(),
        output_plugin: run.config.output_plugin_name.clone(),
        // Nothing the creature phases call emits strings.
        target_localized: false,
    };
    let localized = source.is_localized();
    let mut world = World::new(config, source, localized, Default::default(), Vec::new(), Vec::new())?;
    // FO3 records retargeted onto FNV.esm are gone from the merged source; the creature planner follows the
    // same seeds the translate stage installs.
    for ((source_plugin, source_local), (target_plugin, target_local)) in &run.config.mapper_seed {
        let source = conv_translate::site::FormKey { plugin: world.names.intern(source_plugin), local: *source_local };
        let target = conv_translate::site::FormKey { plugin: world.names.intern(target_plugin), local: *target_local };
        world.mapper.insert(source, target);
    }
    Ok(world)
}

/// Runs `f` on the post-translate output world (only `sigs`' target records) and writes its changes back
/// into the target handle and the run's mapper.
pub(crate) fn with_output_world<R>(
    run: &mut ConversionRun,
    sigs: &[Sig],
    f: impl FnOnce(&mut conv_core::world::World<'_>) -> Result<R, ConversionError>,
) -> Result<R, ConversionError> {
    let output_plugin_name = run.config.output_plugin_name.clone();
    let mapper = run
        .mapper_state
        .get_or_insert_with(|| MapperState::new([], MapperOptions { output_plugin_name, ..MapperOptions::default() }));
    let handles = handles!(run);
    crate::rules_bridge::with_world(&mut RuleInputs::default(), &handles, Some(sigs), mapper, &run.interner, f)
}
