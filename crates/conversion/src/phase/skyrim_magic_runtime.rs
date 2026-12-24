use conv_core::error::ConversionError;
use super::{LogLevel, Phase, PhaseCtx, PhaseError, PhaseEvent, PhaseReport};

#[path = "skyrim_creature_cast_publication.rs"]
mod casting;
pub(super) use casting::publish_creature_cast_catalog;

#[path = "skyrim_trap_publication.rs"]
mod traps;

pub struct PrepareSkyrimMagicRuntimePhase;

impl Phase for PrepareSkyrimMagicRuntimePhase {
    fn name(&self) -> &'static str {
        "prepare_skyrim_magic_runtime"
    }

    fn run(&self, ctx: &mut PhaseCtx<'_>) -> Result<PhaseReport, PhaseError> {
        ctx.check_cancel()?;
        let weapon_assets =
            crate::skyrimse_fo4_runtime::weapons_runtime::prepare_weapon_runtime_output(ctx.run)
                .map_err(|error| PhaseError::Internal(error.to_string()))?
                .map(|output| output.write(ctx.mod_path))
                .transpose()
                .map_err(|error| PhaseError::Internal(error.to_string()))?
                .unwrap_or(0);
        let riding_assets = publish_riding_runtime(ctx)?;
        let trap_assets = traps::publish_trap_scripts(ctx)?;
        let shout_assets = crate::skyrimse_fo4_runtime::shouts_runtime::prepare_shout_runtime_output(
            ctx.run,
            ctx.source_extracted_dir,
        )
        .map_err(|error| PhaseError::Internal(error.to_string()))?
        .map(|output| output.write(ctx.mod_path))
        .transpose()
        .map_err(|error| PhaseError::Internal(error.to_string()))?
        .unwrap_or(0);
        let skill_assets = crate::skyrimse_fo4_runtime::skills_runtime::prepare_skill_runtime_output(ctx.run)
            .map_err(|error| PhaseError::Internal(error.to_string()))?
            .map(|output| output.write(ctx.mod_path))
            .transpose()
            .map_err(|error| PhaseError::Internal(error.to_string()))?
            .unwrap_or(0);
        let origin_assets = match crate::skyrimse_fo4_runtime::race_origins::prepare_race_origin_output(ctx.run)
            .map_err(|error| PhaseError::Internal(error.to_string()))?
        {
            Some(catalog) => {
                catalog
                    .write(ctx.mod_path, &ctx.run.config.output_plugin_name)
                    .map_err(|error| PhaseError::Internal(error.to_string()))?;
                1
            }
            None => 0,
        };
        let Some(output) =
            crate::skyrimse_fo4_runtime::magic_resources::prepare_magic_runtime_output(ctx.run)
                .map_err(|error| PhaseError::Internal(error.to_string()))?
        else {
            return Ok(PhaseReport {
                assets_written: weapon_assets + riding_assets + trap_assets + shout_assets + skill_assets + origin_assets,
                ..Default::default()
            });
        };
        output.write(ctx.mod_path).map_err(|error| PhaseError::Internal(error.to_string()))?;
        for (list, (npcs, first)) in &output.lost_death_items {
            let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
                phase: self.name(),
                level: LogLevel::Warn,
                message: format!("death item {list} has no converted leveled list: {npcs} NPC(s) drop nothing from it, first {first}"),
            });
        }
        if !output.unworn_pieces.is_empty() {
            let pieces = output.unworn_pieces.iter().map(String::as_str).collect::<Vec<_>>().join(", ");
            let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
                phase: self.name(),
                level: LogLevel::Warn,
                message: format!(
                    "creature outfit pieces their race cannot wear: {pieces}; {} creatures go without the whole outfit, it holds such a body piece: {}",
                    output.unworn_outfits.len(),
                    output.unworn_outfits.join(", ")
                ),
            });
        }
        let scripts = ctx.mod_path.join("data").join("Scripts");
        let uncompiled = output
            .npc_scripts
            .iter()
            .filter(|name| !source_vfs::exists(&scripts.join(crate::script_conversion::relative_path(name, "pex"))))
            .map(String::as_str)
            .collect::<Vec<_>>();
        if !uncompiled.is_empty() {
            let _ = ctx.run.event_tx.try_send(PhaseEvent::Log {
                phase: self.name(),
                level: LogLevel::Warn,
                message: format!("{} scripts named by NPC_ records have no compiled script and will not run: {}", uncompiled.len(), uncompiled.join(", ")),
            });
        }
        Ok(PhaseReport {
            records_changed: output.records_changed,
            warnings: output.lost_death_items.len() as u32,
            assets_written: 1 + weapon_assets + riding_assets + trap_assets + shout_assets + skill_assets + origin_assets,
            ..Default::default()
        })
    }
}

fn publish_riding_runtime(ctx: &PhaseCtx<'_>) -> Result<u32, PhaseError> {
    use conv_legacy_model::ids::FormKey;
    use crate::game::Game;

    if ctx.run.source != Game::SkyrimSe || ctx.run.target != Game::Fo4 {
        return Ok(0);
    }
    let path = ctx
        .mod_path
        .join(super::creature_rider::REGISTRATION_RECEIPT);
    let warn = |message: String| {
        let _ = ctx.run.event_tx.try_send(PhaseEvent::Log { phase: "prepare_skyrim_magic_runtime", level: LogLevel::Warn, message });
    };
    if !source_vfs::exists(&path) {
        warn(format!(
            "horse and dragon riding are off: the creature corpus published no rider ({} is missing); look for a blocked horse family",
            super::creature_rider::REGISTRATION_RECEIPT
        ));
        return Ok(0);
    }
    let receipt: super::creature_rider::RiderPublicationReceipt = serde_json::from_slice(
        &source_vfs::read(&path).map_err(|error| PhaseError::Internal(error.to_string()))?,
    )
    .map_err(|error| PhaseError::Internal(error.to_string()))?;
    if receipt.version != 1 || receipt.stage.version != 1 {
        return Err(PhaseError::Internal(
            "Unsupported rider publication receipt".into(),
        ));
    }
    let key = |value: &str| FormKey::parse(value, &ctx.run.interner).map_err(|error| PhaseError::Internal(error.to_string()));
    let targets = [
        (&receipt.keyword, *b"KYWD"),
        (&receipt.additive_race, *b"RACE"),
        (&receipt.enter_idle, *b"IDLE"),
        (&receipt.exit_idle, *b"IDLE"),
        (&receipt.quick_exit_idle, *b"IDLE"),
        (&receipt.horse_enter_idle, *b"IDLE"),
        (&receipt.horse_exit_idle, *b"IDLE"),
        (&receipt.horse_quick_exit_idle, *b"IDLE"),
    ]
    .into_iter()
    .map(|(target, signature)| Ok((target, key(target)?, signature)))
    .collect::<Result<Vec<_>, PhaseError>>()?;
    crate::skyrimse_fo4_runtime::raw::read(ctx.run, |reader| {
        for (target, key, signature) in targets {
            if !reader.target(key).is_some_and(|record| record.sig == signature) {
                return Err(ConversionError::InvalidData(format!(
                    "Rider publication target {target} must resolve to {}",
                    String::from_utf8_lossy(&signature)
                )));
            }
        }
        Ok(())
    })
    .map_err(|error| PhaseError::Internal(error.to_string()))?;
    let output = crate::skyrimse_fo4_runtime::riding::prepare_riding_runtime_output(
        ctx.run,
        ctx.source_extracted_dir,
        &ctx.mod_path.join("data"),
        key(&receipt.enter_idle)?,
        key(&receipt.exit_idle)?,
        key(&receipt.keyword)?,
        receipt.stage.heading_radians,
    )
    .map_err(|error| PhaseError::Internal(error.to_string()))?;
    let Some(mut output) = output else {
        return Err(PhaseError::Internal(
            "Rider publication has no converted horse race".into(),
        ));
    };
    output.sync_states = receipt.stage.sync_states.clone();
    output.write(ctx.mod_path).map_err(|error| PhaseError::Internal(error.to_string()))?;
    let dragons = crate::skyrimse_fo4_runtime::riding::prepare_dragon_riding_output(ctx.run, &output)
        .map_err(|error| PhaseError::Internal(error.to_string()))?;
    let Some(dragons) = dragons else {
        warn("dragon riding is off: the output has no converted dragon race or no Bend Will tame spell".into());
        return Ok(1);
    };
    if !dragons.missing.is_empty() {
        warn(format!("dragon riding: no converted race for {}", dragons.missing.join(", ")));
    }
    dragons.write(ctx.mod_path).map_err(|error| PhaseError::Internal(error.to_string()))?;
    Ok(2)
}
