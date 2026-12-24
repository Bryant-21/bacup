pub mod panel;
pub mod player;
pub mod tracks;

use std::path::PathBuf;

use serde_json::json;

use crate::app::{App, Route};
use crate::project::DEFAULT_PROJECT;
use player::PlayerState;

fn playing(paused: bool) -> PlayerState {
    PlayerState {
        active: true,
        paused,
        current_track: Some(PathBuf::from("maintitle.wav")),
        track_index: 1,
        track_count: 9,
        position_seconds: 72.0,
        duration_seconds: 220.0,
    }
}

/// The panel is drawn from a canned state with no player thread, discovery or audio device.
pub fn fixture(name: &str) -> Option<App> {
    let (session_active, state) = match name {
        "music-off" => (false, None),
        "music-playing" => (true, Some(playing(false))),
        "music-paused" => (true, Some(playing(true))),
        "music-preparing" => (true, Some(PlayerState::default())),
        "music-idle-waiting" => (false, Some(PlayerState::default())),
        _ => return None,
    };
    let mut app = App::for_fixture(Route::Main);
    app.store.panel_set(&mut app.settings, DEFAULT_PROJECT, panel::MUTED_KEY, json!(state.is_none()));
    panel::with_panel(DEFAULT_PROJECT, &app.settings, &app.store, |panel| panel.show_canned(state, session_active));
    Some(app)
}
