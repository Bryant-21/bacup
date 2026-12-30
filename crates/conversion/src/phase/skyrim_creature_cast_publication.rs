use conv_core::error::ConversionError;
use std::path::Path;

use conv_legacy_model::ids::{FormKey, SigCode};
use crate::run::ConversionRun;
use crate::skyrimse_fo4_runtime::creature_casting::CreatureCastCatalog;
use crate::source_rig::TargetFormKey;

pub(crate) fn publish_creature_cast_catalog(
    run: &ConversionRun,
    staged_path: &Path,
    mod_path: &Path,
) -> Result<(), ConversionError> {
    let catalog: CreatureCastCatalog = serde_json::from_slice(
        &source_vfs::read(staged_path)
            .map_err(|error| ConversionError::context(format!("{}: {error}", staged_path.display()), error))?,
    ).map_err(ConversionError::external)?;
    let data = runtime_catalog(&catalog, |target, signature| {
        let key = FormKey {
            local: target.local,
            plugin: run.interner.intern(&target.plugin),
        };
        run.read_target_record_if_available(key)
            .map(|record| record.is_some_and(|record| record.sig == signature)).map_err(ConversionError::external)
    })?;
    let directory = mod_path.join(crate::game::NORTHERN_FABLES_RUNTIME_DIR);
    std::fs::create_dir_all(&directory).map_err(|error| ConversionError::context(format!("{}: {error}", directory.display()), error))?;
    let stem = Path::new(&run.config.output_plugin_name)
        .file_stem()
        .and_then(|name| name.to_str())
        .ok_or(ConversionError::InvalidData("Creature cast output plugin has no filename".into()))?;
    let path = directory.join(format!("{stem}.creature-casts.json"));
    std::fs::write(&path, serde_json::to_vec_pretty(&data).map_err(ConversionError::external)?)
        .map_err(|error| ConversionError::context(format!("{}: {error}", path.display()), error))
}

fn runtime_catalog(
    catalog: &CreatureCastCatalog,
    mut exists: impl FnMut(&TargetFormKey, SigCode) -> Result<bool, ConversionError>,
) -> Result<serde_json::Value, ConversionError> {
    let mut data = serde_json::to_value(catalog).map_err(ConversionError::external)?;
    let mut seen = std::collections::BTreeSet::new();
    for (actor, output) in catalog
        .actors
        .iter()
        .zip(data["actors"].as_array_mut().unwrap())
    {
        if !seen.insert((actor.npc.clone(), actor.race.clone())) {
            return Err(ConversionError::InvalidData(format!("Duplicate creature casting actor {:?}", actor.npc)));
        }
        validate_target(&actor.npc, SigCode(*b"NPC_"), &mut exists)?;
        validate_target(&actor.race, SigCode(*b"RACE"), &mut exists)?;
        output["npc"] = runtime_key(&actor.npc).into();
        output["race"] = runtime_key(&actor.race).into();
        for (ability, output) in actor
            .abilities
            .iter()
            .zip(output["abilities"].as_array_mut().unwrap())
        {
            for (word, output) in ability
                .words
                .iter()
                .zip(output["words"].as_array_mut().unwrap())
            {
                validate_target(&word.spell, SigCode(*b"SPEL"), &mut exists)?;
                output["spell"] = runtime_key(&word.spell).into();
            }
        }
    }
    Ok(data)
}

fn validate_target(
    target: &TargetFormKey,
    signature: SigCode,
    exists: &mut impl FnMut(&TargetFormKey, SigCode) -> Result<bool, ConversionError>,
) -> Result<(), ConversionError> {
    if target.local == 0 || !exists(target, signature)? {
        return Err(ConversionError::InvalidData(format!(
            "Creature cast target {} must resolve to {}",
            runtime_key(target),
            signature.as_str()
        )));
    }
    Ok(())
}

fn runtime_key(target: &TargetFormKey) -> String {
    format!("{:06X}:{}", target.local, target.plugin)
}
