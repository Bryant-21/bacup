//! Panels live in a main-thread registry, one per project, so music keeps playing while another project is shown.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError, channel};

use dear_app::imgui::Ui;
use mk_core::paths::AppPaths;
use mk_core::settings::ToolkitSettings;
use serde_json::json;
use ui_kit::widgets::toggle;

use super::player::{DEFAULT_VOLUME, MusicPlayer, PlayerState};
use super::tracks::{self, GameSource};
use crate::app::Cx;
use crate::project::{self, ProjectId};
use crate::settings_store::SettingsStore;

pub const MUTED_KEY: &str = "conversion_music_muted";
pub const VOLUME_KEY: &str = "conversion_music_volume";

const ICON_PREVIOUS: &str = "\u{f048}";
const ICON_PLAY: &str = "\u{f04b}";
const ICON_PAUSE: &str = "\u{f04c}";
const ICON_NEXT: &str = "\u{f051}";

type Discover = Arc<dyn Fn(Vec<GameSource>) -> Vec<PathBuf> + Send + Sync>;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Command {
    SetEnabled(bool),
    Previous,
    TogglePause,
    Next,
    Volume(f32),
    VolumeCommitted(f32),
    Seek(f32),
}

pub struct MusicPanel {
    player: MusicPlayer,
    muted: bool,
    session_active: bool,
    sources: Vec<GameSource>,
    discovery: Option<Receiver<Vec<PathBuf>>>,
    discover: Discover,
    fixture_state: Option<PlayerState>,
}

pub fn read_muted(settings: &ToolkitSettings, store: &SettingsStore, project: ProjectId) -> bool {
    store.panel_get(settings, project, MUTED_KEY).and_then(|value| value.as_bool()).unwrap_or(true)
}

pub fn read_volume(settings: &ToolkitSettings, store: &SettingsStore, project: ProjectId) -> f32 {
    store
        .panel_get(settings, project, VOLUME_KEY)
        .and_then(|value| value.as_f64())
        .map_or(DEFAULT_VOLUME, |volume| (volume as f32).clamp(0.0, 1.0))
}

fn discover_on_disk(sources: Vec<GameSource>) -> Vec<PathBuf> {
    tracks::conversion_tracks(&sources, &AppPaths::exe_dir(), &tracks::decode_xwm)
}

impl MusicPanel {
    pub fn new(player: MusicPlayer, muted: bool, discover: Discover) -> Self {
        Self { player, muted, session_active: false, sources: Vec::new(), discovery: None, discover, fixture_state: None }
    }

    fn for_project(settings: &ToolkitSettings, store: &SettingsStore, project: ProjectId) -> Self {
        let player = MusicPlayer::with_cpal(read_volume(settings, store, project));
        Self::new(player, read_muted(settings, store, project), Arc::new(discover_on_disk))
    }

    pub fn session_active(&self) -> bool {
        self.session_active
    }

    pub fn muted(&self) -> bool {
        self.muted
    }

    pub fn snapshot(&self) -> PlayerState {
        self.fixture_state.clone().unwrap_or_else(|| self.player.snapshot())
    }

    pub fn show_canned(&mut self, state: Option<PlayerState>, session_active: bool) {
        self.fixture_state = state;
        self.session_active = session_active;
    }

    pub fn begin_session(&mut self, sources: Vec<GameSource>) {
        self.session_active = true;
        self.sources = sources;
        self.sync();
    }

    pub fn end_session(&mut self) {
        self.session_active = false;
        self.discovery = None;
        self.player.stop();
    }

    pub fn set_muted(&mut self, muted: bool) {
        self.muted = muted;
        self.sync();
    }

    /// Discovery runs on a worker because xWMA decoding can take a while.
    fn sync(&mut self) {
        if !self.session_active || self.muted {
            self.discovery = None;
            self.player.stop();
            return;
        }
        if self.discovery.is_some() || self.player.snapshot().active {
            return;
        }
        let (sender, receiver) = channel();
        let (discover, sources) = (self.discover.clone(), self.sources.clone());
        std::thread::spawn(move || {
            let _ = sender.send(discover(sources));
        });
        self.discovery = Some(receiver);
    }

    pub fn poll(&mut self) {
        let Some(receiver) = &self.discovery else { return };
        match receiver.try_recv() {
            Ok(found) => {
                self.discovery = None;
                if found.is_empty() {
                    eprintln!("No conversion themes were found");
                } else if self.session_active && !self.muted {
                    self.player.start(found);
                }
            }
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => self.discovery = None,
        }
    }

    fn apply(&mut self, command: Command, state: &PlayerState) {
        match command {
            Command::SetEnabled(enabled) => self.set_muted(!enabled),
            Command::Previous => self.player.previous(),
            Command::Next => self.player.next(),
            Command::TogglePause if state.paused => self.player.resume(),
            Command::TogglePause => self.player.pause(),
            Command::Volume(volume) | Command::VolumeCommitted(volume) => self.player.set_volume(volume),
            Command::Seek(progress) => self.player.seek(progress),
        }
    }
}

thread_local! {
    static PANELS: RefCell<HashMap<ProjectId, MusicPanel>> = RefCell::new(HashMap::new());
}

pub fn with_panel<R>(
    project: ProjectId,
    settings: &ToolkitSettings,
    store: &SettingsStore,
    use_panel: impl FnOnce(&mut MusicPanel) -> R,
) -> R {
    PANELS.with(|panels| use_panel(panels.borrow_mut().entry(project).or_insert_with(|| MusicPanel::for_project(settings, store, project))))
}

/// A conversion, resume or rebuild begins.
pub fn begin_session(project: ProjectId, settings: &ToolkitSettings, store: &SettingsStore) {
    let games = project::profile(project).map_or(&[][..], |profile| profile.source_games);
    let sources = tracks::game_sources(settings, games);
    with_panel(project, settings, store, |panel| panel.begin_session(sources));
}

/// A run finishes, fails or is cleaned up, or its output is deployed.
pub fn end_session(project: ProjectId) {
    PANELS.with(|panels| {
        if let Some(panel) = panels.borrow_mut().get_mut(project) {
            panel.end_session();
        }
    });
}

pub fn end_all_sessions() {
    PANELS.with(|panels| panels.borrow_mut().values_mut().for_each(MusicPanel::end_session));
}

/// Height [`draw`] needs beyond the collapsed toggle row, so the sidebar can size its footer.
pub fn extra_height(ui: &Ui, cx: &Cx) -> f32 {
    if with_panel(cx.project, cx.settings, cx.store, |panel| panel.muted) {
        return 0.0;
    }
    let spacing = ui.clone_style().item_spacing()[1];
    let (text, frame) = (ui.text_line_height(), ui.frame_height());
    text * 2.0 + frame * 3.0 + spacing * 5.0
}

pub fn draw(ui: &Ui, cx: &mut Cx) {
    let project = cx.project;
    let (commands, state) = with_panel(project, cx.settings, cx.store, |panel| {
        panel.poll();
        let state = panel.snapshot();
        let view = View { enabled: !panel.muted, running: panel.session_active, state: &state, volume: panel.player.volume() };
        (draw_controls(ui, project, &view), state)
    });
    for command in commands {
        if let Some((key, value)) = persisted(command) {
            persist(cx, key, value);
        }
        with_panel(project, cx.settings, cx.store, |panel| panel.apply(command, &state));
    }
}

/// Volume is saved once on slider release, not on every drag frame.
fn persisted(command: Command) -> Option<(&'static str, serde_json::Value)> {
    match command {
        Command::SetEnabled(enabled) => Some((MUTED_KEY, json!(!enabled))),
        Command::VolumeCommitted(volume) => Some((VOLUME_KEY, json!(volume))),
        _ => None,
    }
}

fn persist(cx: &mut Cx, key: &str, value: serde_json::Value) {
    cx.store.panel_set(cx.settings, cx.project, key, value);
    if let Err(error) = cx.store.save(cx.settings) {
        eprintln!("cannot save {key}: {error}");
    }
}

struct View<'a> {
    enabled: bool,
    running: bool,
    state: &'a PlayerState,
    volume: f32,
}

fn track_line(view: &View) -> String {
    match &view.state.current_track {
        Some(track) => format!(
            "{}/{}  \u{b7}  {}",
            view.state.track_index + 1,
            view.state.track_count,
            track.file_stem().unwrap_or_default().to_string_lossy()
        ),
        None if view.running => "Preparing source-game soundtrack...".to_owned(),
        None => "Playback starts with conversion.".to_owned(),
    }
}

fn hover_tip(ui: &Ui, text: &str) {
    if ui.is_item_hovered() {
        ui.set_tooltip(text);
    }
}

fn draw_controls(ui: &Ui, project: ProjectId, view: &View) -> Vec<Command> {
    let mut commands = Vec::new();
    let mut enabled = view.enabled;
    if toggle(ui, &format!("Conversion music##music_{project}"), &mut enabled) {
        commands.push(Command::SetEnabled(enabled));
    }
    hover_tip(
        ui,
        "Plays themes extracted from the selected source game during conversion. Music and volume preferences are remembered.",
    );
    if !view.enabled {
        return commands;
    }
    let state = view.state;
    {
        let _wrap = ui.push_text_wrap_pos(0.0);
        ui.text_disabled(track_line(view));
    }
    {
        let _transport = ui.begin_disabled_with_cond(!state.active);
        if ui.button(format!("{ICON_PREVIOUS}##music_previous_{project}")) {
            commands.push(Command::Previous);
        }
        hover_tip(ui, "Previous track");
        ui.same_line();
        if ui.button(format!("{}##music_pause_{project}", if state.paused { ICON_PLAY } else { ICON_PAUSE })) {
            commands.push(Command::TogglePause);
        }
        hover_tip(ui, if state.paused { "Resume" } else { "Pause" });
        ui.same_line();
        if ui.button(format!("{ICON_NEXT}##music_next_{project}")) {
            commands.push(Command::Next);
        }
        hover_tip(ui, "Next track");
    }
    ui.text_disabled("Volume");
    ui.same_line();
    ui.set_next_item_width(-1.0);
    let mut percent = view.volume * 100.0;
    if ui.slider_config(format!("##conversion_music_volume_{project}"), 0.0, 100.0).try_display_format("%.0f%%").expect("static format").build(&mut percent) {
        commands.push(Command::Volume(percent / 100.0));
    }
    if ui.is_item_deactivated_after_edit() {
        commands.push(Command::VolumeCommitted(percent / 100.0));
    }
    let _timeline = ui.begin_disabled_with_cond(!state.active || state.duration_seconds <= 0.0);
    ui.text_disabled(format!("{} / {}", tracks::format_time(state.position_seconds), tracks::format_time(state.duration_seconds)));
    ui.set_next_item_width(-1.0);
    let mut progress = state.progress();
    if ui.slider_config(format!("##conversion_music_timeline_{project}"), 0.0, 1.0).try_display_format("").expect("static format").build(&mut progress) {
        commands.push(Command::Seek(progress));
    }
    commands
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::super::player::tests::{null_output, write_wav};
    use super::*;

    fn test_panel(muted: bool, found: Vec<PathBuf>) -> MusicPanel {
        let (open, _) = null_output();
        MusicPanel::new(MusicPlayer::new(0.12, open), muted, Arc::new(move |_| found.clone()))
    }

    fn wait_until(what: &str, mut condition: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !condition() {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn settings_default_to_muted_and_twelve_percent_and_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let mut settings = ToolkitSettings::from_path(dir.path().join("toolkit_settings.json"), dir.path().join("editor_settings.json"));
        let store = SettingsStore;
        assert!(read_muted(&settings, &store, "north"));
        assert_eq!(read_volume(&settings, &store, "north"), 0.12);
        store.panel_set(&mut settings, "north", MUTED_KEY, json!(false));
        store.panel_set(&mut settings, "north", VOLUME_KEY, json!(0.5));
        store.save(&settings).unwrap();
        let reloaded = ToolkitSettings::from_path(dir.path().join("toolkit_settings.json"), dir.path().join("editor_settings.json"));
        assert!(!read_muted(&reloaded, &store, "north"));
        assert_eq!(read_volume(&reloaded, &store, "north"), 0.5);
        assert!(read_muted(&reloaded, &store, "stars"));
        store.panel_set(&mut settings, "north", VOLUME_KEY, json!(7.0));
        assert_eq!(read_volume(&settings, &store, "north"), 1.0);
    }

    #[test]
    fn a_session_plays_only_while_enabled_and_stops_when_it_ends() {
        let dir = tempfile::tempdir().unwrap();
        let track = dir.path().join("mus_maintheme.wav");
        write_wav(&track, 8000, 480_000, 1000);
        let mut panel = test_panel(true, vec![track]);

        panel.begin_session(Vec::new());
        assert!(panel.discovery.is_none(), "muted: nothing starts");
        panel.set_muted(false);
        wait_until("playback", || {
            panel.poll();
            panel.snapshot().active
        });
        assert_eq!(panel.snapshot().track_count, 1);

        panel.set_muted(true);
        assert!(!panel.snapshot().active);
        panel.set_muted(false);
        wait_until("playback again", || {
            panel.poll();
            panel.snapshot().active
        });
        panel.end_session();
        assert!(!panel.snapshot().active && !panel.session_active());
    }

    #[test]
    fn ending_a_session_before_discovery_finishes_starts_nothing() {
        let mut panel = test_panel(false, vec![PathBuf::from("never.wav")]);
        panel.begin_session(Vec::new());
        panel.end_session();
        std::thread::sleep(Duration::from_millis(50));
        panel.poll();
        assert!(!panel.snapshot().active);
    }
}
