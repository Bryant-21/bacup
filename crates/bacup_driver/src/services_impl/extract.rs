//! The extraction job lives in `mk_index::extract_job`; this adapts its error to [`DriverError`].

use mk_index::extract_job::{ExtractHandle, ExtractJob};

use crate::api::DriverError;

pub fn extract_games(jobs: &[ExtractJob]) -> Result<ExtractHandle, DriverError> {
    let (app, settings) = super::open_context();
    let sources = jobs.iter().filter_map(|job| {
        let paths = settings.get_game_paths(&job.game);
        let usmap = paths.get("usmap_path").and_then(serde_json::Value::as_str).unwrap_or_default();
        mk_core::unreal_source::UnrealSource::for_game(&job.game, &job.root, usmap.into(), &app)
    }).collect();
    mk_index::extract_job::extract_games_with_unreal(jobs, sources).map_err(DriverError::Other)
}
