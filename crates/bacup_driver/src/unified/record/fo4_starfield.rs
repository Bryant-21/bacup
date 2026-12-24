//! The fo4:starfield record track between translate and build_esp.
//!
//! Order is load-bearing: `terrain_btd_write` resolves the BTD's LTEX palette through the run's
//! mapper state; `starfield_cells` creates the CELL/REFR records `audio_rewire` later patches and follows
//! the BTD write only so the asset track's A3 terrain gate is released before its long walk;
//! `wwise_audio` allocates FormKeys through the mapper; `audio_rewire` joins on `wwise_audio`'s manifest.

use std::path::Path;

use serde_json::{Map, Value, json};

use crate::api::LogLevel;
use crate::unified::error::{UnifiedError, UnifiedResult};
use crate::unified::record::terrain::{PhaseEnv, dispatch_params};
use crate::unified::record::translate::starfield_codebook_executable;
use conversion_native::phase::PhaseId;
use conversion_native::game::Game;

/// The FO4 base-game worldspace, first of [`FO4_STARFIELD_WORLDSPACES`].
pub const FO4_STARFIELD_WORLDSPACE: &str = "Commonwealth";

/// This pair inverts the usual "everything targets FO4" assumption.
pub fn is_fo4_starfield(source_game: Game, target_game: Game) -> bool {
    (source_game, target_game) == (Game::Fo4, Game::Starfield)
}

pub fn fo4_starfield_object_lod(opts: &crate::model::models::PluginPortOptions) -> bool {
    opts.terrain.lod_mode != crate::api::LodMode::None
}

/// The exterior worldspaces the pair writes a BTD for when `TerrainOptions.worldspace_editor_id` is unset: Commonwealth
/// and its child worlds (Goodneighbor shows the Commonwealth's land and gets a cut of it), then the DLC ones (Far Harbor,
/// Dima's memory VR world, Nuka-World and its two children, cut the same way). The DLC test worlds get none.
pub const FO4_STARFIELD_WORLDSPACES: &[&str] =
    &[
        FO4_STARFIELD_WORLDSPACE,
        "DiamondCity",
        "Goodneighbor",
        "SanctuaryHillsWorld",
        "DLC03FarHarbor",
        "DLC03VRWorldspace",
        "NukaWorld",
        "NukaWorldAmphitheater",
        "NukaWorldMarket",
    ];

pub fn btd_params(worldspace_editor_id: &str) -> Value {
    let mut params = Map::new();
    if worldspace_editor_id.is_empty() {
        params.insert("worldspace_editor_ids".into(), json!(FO4_STARFIELD_WORLDSPACES));
    } else {
        params.insert("worldspace_editor_id".into(), json!(worldspace_editor_id));
    }
    Value::Object(params)
}

/// Starfield's voice files are Wwise Vorbis, whose codebooks are inside the game executable beside `Data`.
pub fn voice_params(target_data_dir: Option<&Path>) -> Value {
    starfield_codebook_executable(&target_data_dir.map(Path::to_path_buf).into_iter().collect::<Vec<_>>()).map_or_else(|| json!({}), |exe| json!({"codebook_executable": exe}))
}

pub struct StarfieldTail<'a> {
    pub convert_terrain: bool,
    /// `opts.terrain.worldspace_editor_id`; empty means every [`FO4_STARFIELD_WORLDSPACES`] one.
    pub worldspace_editor_id: &'a str,
    /// `ctx.source_data_dir` or else `request.source_data_dir`, or empty.
    pub source_extracted_dir: &'a str,
}

fn must_propagate(result: &UnifiedResult<()>) -> bool {
    matches!(result, Err(UnifiedError::Cancelled(_) | UnifiedError::AssetTrack(_)))
}

impl PhaseEnv<'_> {
    /// A failing native phase is logged and recorded but does not stop the tail; cancellation and an asset-track failure
    /// do. `mark_terrain_done` releases the A3 gate on every path.
    pub fn fo4_starfield_record_tail(
        &self,
        tail: &StarfieldTail<'_>,
        phase_offset: i32,
        mark_terrain_done: &dyn Fn(),
    ) -> UnifiedResult<i32> {
        if self.phase.is_none() {
            self.runner.emit_log(LogLevel::Warn, "fo4:starfield record tail: no rust run; skipping");
            mark_terrain_done();
            return Ok(0);
        }
        let mod_path = &self.ctx.mod_path;
        let step = |label: &str, native: PhaseId, source: &str, params: Value, used: &mut i32| -> UnifiedResult<()> {
            let dispatch = dispatch_params(mod_path, Path::new(source), params);
            let result = self.native(3 + phase_offset + *used, label, native, dispatch).map(|_| ());
            *used += 1;
            if must_propagate(&result) { result } else { Ok(()) }
        };
        let mut used = 0;

        if tail.convert_terrain {
            let params = btd_params(tail.worldspace_editor_id);
            step("Write Starfield BTD Terrain", PhaseId::TerrainBtdWrite, "", params, &mut used)?;
        }
        mark_terrain_done();

        step("Emit Starfield Cells + Placed Refs", PhaseId::StarfieldCells, "", json!({}), &mut used)?;
        step("Convert Navmeshes", PhaseId::StarfieldNavmesh, "", json!({}), &mut used)?;

        step("Wwise Audio (bank build)", PhaseId::WwiseAudio, tail.source_extracted_dir, json!({}), &mut used)?;

        step("Audio Rewire", PhaseId::AudioRewire, "", json!({}), &mut used)?;

        let params = voice_params(self.ctx.conversion.target_data_dir.as_deref());
        step("Convert Voices", PhaseId::Fo4StarfieldVoice, tail.source_extracted_dir, params, &mut used)?;
        Ok(used)
    }
}
