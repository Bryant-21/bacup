use conv_core::error::ConversionError;
use std::collections::HashSet;

use conv_core::plugin::Sig;
use conv_core::world::{FormKey as OutKey, World as Out};
use conv_rules_legacy::creature::imagespace::{self, ImageSpaceOutput};
use conv_rules_legacy::creature::fnv_form_data::{self, FnvFormDataOutput};
use conv_rules_legacy::creature::karma_reputation::{self, KarmaReputationOutput};
use conv_rules_legacy::creature::minigames::{self, MinigamesOutput};
use conv_rules_legacy::creature::radiation::{self, FnvRadiationOutput};
use conv_rules_legacy::creature::recipes::{self, RecipeOutput};
use conv_rules_legacy::creature::weapon_skills::{self, LegacySkillsOutput};
use conv_rules_legacy::creature::{actor_stats, LEGENDS_RUNTIME_DIR};
use conv_rules_legacy::translate::Family;

use super::{Phase, PhaseCtx, PhaseError, PhaseReport};
use crate::game::Game;
use crate::run::ConversionRun;

pub struct PrepareFnvRadiationRuntimePhase;

impl Phase for PrepareFnvRadiationRuntimePhase {
    fn name(&self) -> &'static str {
        "prepare_fnv_radiation_runtime"
    }

    fn run(&self, ctx: &mut PhaseCtx<'_>) -> Result<PhaseReport, PhaseError> {
        ctx.check_cancel()?;
        let family = match (ctx.run.source, ctx.run.target) {
            (Game::Fnv, Game::Fo4) => Some(Family::Fnv),
            (Game::Fo3, Game::Fo4) => Some(Family::Fo3),
            _ => None,
        }
        .filter(|_| ctx.run.source_handle().is_some());
        let (stats, output, image_space) = match family {
            Some(family) => {
                let user_mod = ctx.run.config.user_mod;
                let src = super::creature_worlds::source_world(ctx.run).map_err(|error| PhaseError::Internal(error.to_string()))?;
                fnv_runtime_catalogs(ctx.run, &[*b"NPC_", *b"RACE", *b"LVLN", *b"AVIF", *b"WEAP", *b"FACT", *b"COBJ", *b"MISC", *b"FLST", *b"GLOB", *b"QUST"], |out| {
                    let skills = weapon_skills::prepare(family, out);
                    let karma = karma_reputation::prepare(family, out);
                    let recipes = recipes::prepare(out);
                    let minigames = minigames::prepare(out);
                    let form_data = fnv_form_data::prepare(out);
                    Ok(Some((actor_stats::prepare(&src, family, out, user_mod)?, skills, karma, recipes, minigames, form_data)))
                })
                .map_err(|error| PhaseError::Internal(error.to_string()))?
            }
            None => (None, None, None),
        };
        let (actor_stats, skills, karma, recipes, minigames, form_data) = stats.unwrap_or((None, None, None, None, None, None));
        if family.is_some() {
            let plugin = &ctx.run.config.output_plugin_name;
            match recipes {
                Some(recipes) => recipes.write(ctx.mod_path).map_err(|error| PhaseError::Internal(error.to_string()))?,
                None => match std::fs::remove_file(RecipeOutput::path(ctx.mod_path, plugin)) {
                    Ok(()) => {}
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => return Err(PhaseError::Internal(error.to_string())),
                },
            }
            match form_data {
                Some(form_data) => form_data.write(ctx.mod_path).map_err(|error| PhaseError::Internal(error.to_string()))?,
                None => match std::fs::remove_file(FnvFormDataOutput::path(ctx.mod_path, plugin)) {
                    Ok(()) => {}
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => return Err(PhaseError::Internal(error.to_string())),
                },
            }
            match minigames {
                Some(minigames) => {
                    let config = &ctx.run.config;
                    let roots: Vec<_> = config.source_extracted_dir.iter().chain(&config.additional_source_asset_roots).cloned().collect();
                    let missing = minigames.write(ctx.mod_path, &roots).map_err(|error| PhaseError::Internal(error.to_string()))?;
                    if let Some(first) = missing.first() {
                        let message = format!("minigames: {} card/table textures not in the source assets (first: {first})", missing.len());
                        let symbol = ctx.run.interner.intern(&message);
                        ctx.run.warnings.push(symbol);
                    }
                }
                None => match std::fs::remove_file(MinigamesOutput::path(ctx.mod_path, plugin)) {
                    Ok(()) => {}
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => return Err(PhaseError::Internal(error.to_string())),
                },
            }
            match karma {
                Some(karma) => karma.write(ctx.mod_path).map_err(|error| PhaseError::Internal(error.to_string()))?,
                None => match std::fs::remove_file(KarmaReputationOutput::path(ctx.mod_path, plugin)) {
                    Ok(()) => {}
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => return Err(PhaseError::Internal(error.to_string())),
                },
            }
            match skills {
                Some(skills) => {
                    skills.write(ctx.mod_path).map_err(|error| PhaseError::Internal(error.to_string()))?;
                }
                None => match std::fs::remove_file(LegacySkillsOutput::path(ctx.mod_path, plugin)) {
                    Ok(()) => {}
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => return Err(PhaseError::Internal(error.to_string())),
                },
            }
        }
        remove_stale_native_outputs(ctx.run, ctx.mod_path, output.is_some(), image_space.is_some()).map_err(|error| PhaseError::Internal(error.to_string()))?;
        let mut assets_written = 0;
        if let Some(output) = actor_stats {
            output.write(ctx.mod_path).map_err(|error| PhaseError::Internal(error.to_string()))?;
            assets_written += 1;
        } else if family.is_some() {
            let plugin = &ctx.run.config.output_plugin_name;
            if plugin.is_empty() || plugin.contains(['/', '\\', ':']) || matches!(plugin.as_str(), "." | "..") {
                return Err(PhaseError::Internal("Legacy stat output plugin must be a file name".into()));
            }
            let path = ctx.mod_path.join(LEGENDS_RUNTIME_DIR).join("LegacyStats").join(format!("{plugin}.json"));
            match std::fs::remove_file(path) {
                Ok(()) => {},
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {},
                Err(error) => return Err(PhaseError::Internal(error.to_string())),
            }
        }
        if let Some(output) = output {
            output.write(ctx.mod_path).map_err(|error| PhaseError::Internal(error.to_string()))?;
            assets_written += 1;
        }
        if let Some(output) = image_space {
            output.write(ctx.mod_path).map_err(|error| PhaseError::Internal(error.to_string()))?;
            assets_written += 1;
        }
        Ok(PhaseReport {
            assets_written,
            ..Default::default()
        })
    }
}

pub(crate) fn is_fnv_run(run: &ConversionRun) -> bool {
    run.source == Game::Fnv && run.target == Game::Fo4 && run.source_handle().is_some()
}

/// The FNV radiation and Nellis image-space catalogs (FNV runs only), after `first` (which may edit the
/// output) has run on the post-translate world. `sigs` are the target records `first` needs beyond the
/// catalogs' own.
pub(crate) fn fnv_runtime_catalogs<T>(
    run: &mut ConversionRun,
    sigs: &[Sig],
    first: impl FnOnce(&mut Out<'_>) -> Result<Option<T>, ConversionError>,
) -> Result<(Option<T>, Option<FnvRadiationOutput>, Option<ImageSpaceOutput>), ConversionError> {
    let fnv = is_fnv_run(run);
    let resolve = |key: conv_legacy_model::ids::FormKey| run.interner.resolve(key.plugin).unwrap_or_default().to_string();
    let admitted: HashSet<(String, u32, Sig)> = run.legacy.creature_dependency_admissions.values()
        .map(|a| (resolve(a.source_form_key), a.source_form_key.local, a.source_signature.0))
        .collect();
    let ancillary: Vec<((String, u32), (String, u32))> = run.legacy.creature_ancillary_npc_reservations.iter()
        .map(|r| ((resolve(r.source), r.source.local), (resolve(r.target), r.target.local)))
        .collect();
    let imad_admitted = admitted.contains(&("FalloutNV.esm".to_string(), 0x019CED, *b"IMAD"));
    let mut all = sigs.to_vec();
    all.extend([*b"EXPL", *b"NPC_", *b"RACE", *b"IMAD"]);
    super::creature_worlds::with_output_world(run, &all, |out| {
        let first = first(out)?;
        if !fnv {
            return Ok((first, None, None));
        }
        let ancillary: Vec<(OutKey, OutKey)> = ancillary.iter()
            .map(|((sp, sl), (tp, tl))| (OutKey { plugin: out.intern(sp), local: *sl }, OutKey { plugin: out.intern(tp), local: *tl }))
            .collect();
        let out: &Out<'_> = out;
        let radiation = radiation::prepare_fnv_radiation_output(out, |k, sig| admitted.contains(&(out.name(k).to_string(), k.local, *sig)), &ancillary)?;
        let image_space = imagespace::prepare_output(out, imad_admitted)?;
        Ok((first, radiation, image_space))
    })
}

pub(crate) fn remove_stale_native_outputs(run: &ConversionRun, mod_path: &std::path::Path, radiation_present: bool, imagespace_present: bool) -> Result<(), ConversionError> {
    radiation::remove_stale_native_outputs(is_fnv_run(run), &run.config.output_plugin_name, mod_path, radiation_present, imagespace_present)
}
