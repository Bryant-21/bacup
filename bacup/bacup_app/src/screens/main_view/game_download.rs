//! "Download Fallout 76 from Steam": the latest public build or an older release from [`steam_depot::fo76::RELEASES`],
//! fetched with the player's own Steam account (the shared QR sign-in), each version into its own folder under a
//! download root (`<BACUP>\cache\games\fo76\` by default).
//!
//! A folder holds `.bacup_steam/version.json` (so a restarted BACUP can resume) and, once every depot verified,
//! mk_core's Steam-download marker. A folder without the marker never passes the store-install check, so an
//! incomplete download is never converted from.

use std::borrow::Cow;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use dear_app::imgui::Ui;
use mk_core::paths::AppPaths;
use mk_core::store_install::{SteamDownload, steam_download, validate_store_install_for_game, write_steam_download};
use serde_json::{Value, json};
use steam_depot::fo76::{APP, RELEASES};
use steam_depot::{DepotManifestId, GameVersion, Progress, SteamLogin};
use ui_kit::widgets::{scaled, status_indicator};

use super::steam_login;
use crate::app::Cx;

const OWNER: &str = "game_download";
const LANGUAGE: &str = "english";
const ROOT_KEY: &str = "fo76_steam_download_root";
const VERSION_FILE: &str = ".bacup_steam/version.json";
const RECHECK: Duration = Duration::from_secs(2);
pub const LATEST_LABEL: &str = "Latest (current Steam version)";
pub const OLD_VERSION_WARNING: &str = "Older versions may have broken features or quests and are not officially supported.";

fn default_root() -> PathBuf {
    AppPaths::exe_dir().join("cache").join("games").join("fo76")
}

/// The dropdown's choice; Latest is preselected every session.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Choice {
    #[default]
    Latest,
    /// An index into `RELEASES`.
    Release(usize),
}

#[derive(Clone, Debug, PartialEq)]
struct Plan {
    version: GameVersion,
    size: u64,
    latest: bool,
}

impl Plan {
    fn to_json(&self) -> Value {
        let depots: Vec<Value> = self.version.depots.iter().map(|d| json!([d.depot, d.manifest])).collect();
        json!({
            "label": self.version.label, "build_id": self.version.build_id, "time_updated": self.version.time_updated,
            "depots": depots, "size": self.size, "latest": self.latest,
        })
    }

    fn from_json(value: &Value) -> Option<Self> {
        let depots = value["depots"]
            .as_array()?
            .iter()
            .map(|pair| Some(DepotManifestId { depot: u32::try_from(pair[0].as_u64()?).ok()?, manifest: pair[1].as_u64()? }))
            .collect::<Option<Vec<_>>>()?;
        Some(Self {
            version: GameVersion {
                label: Cow::Owned(value["label"].as_str()?.to_owned()),
                build_id: value["build_id"].as_u64().and_then(|id| u32::try_from(id).ok()),
                time_updated: value["time_updated"].as_u64(),
                depots: depots.into(),
            },
            size: value["size"].as_u64()?,
            latest: value["latest"].as_bool().unwrap_or(false),
        })
    }

    fn read(folder: &Path) -> Option<Self> {
        Self::from_json(&serde_json::from_str(&std::fs::read_to_string(folder.join(VERSION_FILE)).ok()?).ok()?)
    }

    fn write(&self, folder: &Path) -> std::io::Result<()> {
        let path = folder.join(VERSION_FILE);
        std::fs::create_dir_all(path.parent().expect("has a parent"))?;
        std::fs::write(path, serde_json::to_string_pretty(&self.to_json())?)
    }

    /// "latest, build N (YYYY-MM-DD)" or the release's own label.
    fn label(&self) -> String {
        if !self.latest {
            return self.version.label.to_string();
        }
        let build = self.version.build_id.map_or_else(|| "latest".to_owned(), |id| format!("latest, build {id}"));
        match self.version.time_updated.and_then(|secs| chrono::DateTime::from_timestamp(secs as i64, 0)) {
            Some(date) => format!("{build} ({})", date.format("%Y-%m-%d")),
            None => build,
        }
    }

    /// What install.json records and the install row shows.
    fn marker_label(&self) -> String {
        let old = if self.latest { "" } else { " (older version)" };
        format!("Steam download: {}{old}", self.label())
    }

    /// `latest-<build id>`, or the release date.
    fn folder_name(&self) -> String {
        if self.latest {
            return self.version.build_id.map_or_else(|| "latest".to_owned(), |id| format!("latest-{id}"));
        }
        self.version.label.split(' ').next().unwrap_or("old").to_owned()
    }
}

#[derive(Clone, Debug)]
struct Download {
    folder: PathBuf,
    plan: Plan,
    finished: Option<SteamDownload>,
}

struct Job {
    progress: Arc<Progress>,
    cancel: Arc<AtomicBool>,
    started: Instant,
    phase: String,
    folder: Option<PathBuf>,
}

#[derive(Default)]
struct State {
    choice: Choice,
    root_override: Option<PathBuf>,
    job: Option<Job>,
    error: Option<String>,
    /// Verified this session; `tick` makes it the FO76 source.
    finished: Option<PathBuf>,
    confirm_delete: Option<PathBuf>,
    /// Whether the configured FO76 folder passes the store-install check, and its download marker if it is one.
    fo76_found: bool,
    source: Option<SteamDownload>,
    checked: Option<(Instant, String)>,
    downloads: Vec<Download>,
    /// The current public version from app info, looked up once signed in.
    latest: Option<Result<GameVersion, String>>,
    looking_up: bool,
    sizes: HashMap<DepotManifestId, Result<u64, String>>,
    sizing: bool,
}

static STATE: LazyLock<Mutex<State>> = LazyLock::new(Mutex::default);

fn state() -> MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn gb(bytes: u64) -> String {
    format!("{:.1} GB", bytes as f64 / 1e9)
}

fn fo76_root(cx: &Cx) -> String {
    cx.settings.get_game_paths("fo76").get("root_dir").and_then(Value::as_str).unwrap_or_default().trim().to_owned()
}

fn remembered_root(cx: &Cx) -> Option<PathBuf> {
    cx.store.get(cx.settings, ROOT_KEY).and_then(|v| v.as_str().filter(|s| !s.is_empty()).map(PathBuf::from))
}

/// Download folders (with a `version.json`) directly under `roots`, sorted by folder.
fn scan(roots: &[PathBuf]) -> Vec<Download> {
    let mut found: Vec<Download> = roots
        .iter()
        .filter_map(|root| std::fs::read_dir(root).ok())
        .flat_map(|entries| entries.flatten().map(|entry| entry.path()))
        .filter_map(|folder| {
            let plan = Plan::read(&folder)?;
            Some(Download { finished: steam_download(&folder), plan, folder })
        })
        .collect();
    found.sort_by(|a, b| a.folder.cmp(&b.folder));
    found.dedup_by(|a, b| a.folder == b.folder);
    found
}

/// Runs every frame: makes a just-verified download the FO76 source, remembers a picked root, and every couple of seconds rechecks the sources.
pub fn tick(cx: &mut Cx) {
    let (finished, picked_root) = {
        let mut state = state();
        (state.finished.take(), state.root_override.clone())
    };
    if let Some(folder) = finished {
        set_source(cx, &folder.display().to_string());
    }
    if let Some(root) = picked_root.filter(|root| remembered_root(cx).as_ref() != Some(root)) {
        cx.store.set(cx.settings, ROOT_KEY, Value::String(root.display().to_string()));
    }
    let root = fo76_root(cx);
    let due = state().checked.as_ref().is_none_or(|(at, checked)| at.elapsed() > RECHECK || *checked != root);
    if !due {
        return;
    }
    let found = !root.is_empty() && validate_store_install_for_game("fo76", &root).ok;
    let source = found.then(|| steam_download(Path::new(&root))).flatten();
    let mut roots = vec![default_root()];
    roots.extend(remembered_root(cx));
    let downloads = scan(&roots);
    let mut state = state();
    state.fo76_found = found;
    state.source = source;
    state.downloads = downloads;
    state.checked = Some((Instant::now(), root));
}

fn set_source(cx: &mut Cx, root: &str) {
    if let Err(error) = cx.settings.set_game_root_dir("fo76", root) {
        state().error = Some(format!("cannot save the Fallout 76 folder: {error}"));
    }
    state().checked = None;
}

pub fn old_source_warning() -> Option<&'static str> {
    state().source.as_ref().filter(|source| !source.latest).map(|_| OLD_VERSION_WARNING)
}

/// `(percent, done, total, bytes per second)` of the running download.
fn transfer(job: &Job) -> (f32, u64, u64, f64) {
    let total = job.progress.total.load(Ordering::Relaxed);
    let done = job.progress.done.load(Ordering::Relaxed).min(total);
    let seconds = job.started.elapsed().as_secs_f64().max(1.0);
    let percent = if total == 0 { 0.0 } else { done as f32 * 100.0 / total as f32 };
    (percent, done, total, job.progress.fetched.load(Ordering::Relaxed) as f64 / seconds)
}

fn eta(remaining: u64, speed: f64) -> String {
    if speed < 1.0 {
        return "-".into();
    }
    let seconds = (remaining as f64 / speed) as u64;
    match seconds {
        0..60 => format!("{seconds} s"),
        60..3600 => format!("{} min", seconds / 60),
        _ => format!("{} h {} min", seconds / 3600, seconds / 60 % 60),
    }
}

pub fn compact_status() -> Option<String> {
    let state = state();
    let job = state.job.as_ref()?;
    let (percent, done, total, speed) = transfer(job);
    if total == 0 {
        return Some(format!("Fallout 76 download: {}", job.phase));
    }
    Some(format!("Fallout 76 download: {percent:.0}% · {} MB/s · {} left", (speed / 1e6).round(), eta(total - done, speed)))
}

/// Why Convert is unavailable for the FO76 pair, when FO76 itself is what is missing.
pub fn convert_blocker() -> Option<String> {
    let state = state();
    if state.fo76_found {
        return None;
    }
    Some(match state.job.as_ref() {
        Some(job) => format!(
            "Fallout 76 is still downloading ({:.0}%). Convert unlocks once the download finishes and verifies.",
            transfer(job).0
        ),
        None => "Fallout 76 not found. Download it from Steam under Game install information, or set its folder.".into(),
    })
}

fn release_version(choice: Choice) -> Option<GameVersion> {
    match choice {
        Choice::Latest => None,
        Choice::Release(index) => RELEASES.get(index).map(|release| release.version()),
    }
}

/// The dropdown rows, newest first after Latest; a release identical to the current public build is left out.
fn choices(latest: Option<&GameVersion>) -> Vec<(Choice, String)> {
    let same_as_latest = |index: usize| latest.is_some_and(|latest| *latest.depots == *RELEASES[index].version().depots);
    std::iter::once((Choice::Latest, LATEST_LABEL.to_owned()))
        .chain((0..RELEASES.len()).rev().filter(|&i| !same_as_latest(i)).map(|i| (Choice::Release(i), RELEASES[i].label())))
        .collect()
}

/// Once signed in: looks up the latest version and measures the selected one, each at most once at a time.
fn refresh_sizes(choice: Choice) {
    let Some(login) = steam_login::login() else { return };
    let mut guard = state();
    if guard.latest.is_none() && !guard.looking_up {
        guard.looking_up = true;
        let login = login.clone();
        std::thread::spawn(move || {
            let outcome = steam_depot::block_on(look_up_latest(&login), &AtomicBool::new(false));
            let mut state = state();
            state.looking_up = false;
            state.latest = Some(match outcome {
                Ok(Some(result)) => result,
                Ok(None) => Err("cancelled".into()),
                Err(error) => Err(error.to_string()),
            });
        });
    }
    let ids: Vec<DepotManifestId> = match (choice, &guard.latest) {
        (Choice::Latest, Some(Ok(latest))) => latest.depots.to_vec(),
        (Choice::Latest, _) => return,
        (choice, _) => release_version(choice).map(|version| version.depots.to_vec()).unwrap_or_default(),
    };
    let missing: Vec<DepotManifestId> = ids.into_iter().filter(|id| !guard.sizes.contains_key(id)).collect();
    if missing.is_empty() || guard.sizing {
        return;
    }
    guard.sizing = true;
    drop(guard);
    std::thread::spawn(move || {
        let outcome = steam_depot::block_on(measure(&login, &missing), &AtomicBool::new(false));
        let mut state = state();
        state.sizing = false;
        match outcome {
            Ok(Some(Ok(sizes))) => state.sizes.extend(missing.into_iter().zip(sizes.into_iter().map(Ok))),
            Ok(Some(Err(error))) => state.sizes.extend(missing.into_iter().map(|id| (id, Err(error.clone())))),
            Ok(None) => {}
            Err(error) => state.sizes.extend(missing.into_iter().map(|id| (id, Err(error.to_string())))),
        }
    });
}

async fn connect(login: &SteamLogin) -> Result<steam_depot::Connection, String> {
    login.connect().await.map_err(|error| {
        steam_login::forget();
        format!("{error} - sign in again")
    })
}

async fn look_up_latest(login: &SteamLogin) -> Result<GameVersion, String> {
    steam_depot::current_public_version(connect(login).await?, APP, LANGUAGE).await.map_err(|error| error.to_string())
}

async fn measure(login: &SteamLogin, ids: &[DepotManifestId]) -> Result<Vec<u64>, String> {
    steam_depot::manifest_sizes(connect(login).await?, APP, ids).await.map_err(unavailable)
}

fn unavailable(error: steam_depot::Error) -> String {
    match error {
        steam_depot::Error::ManifestUnavailable { .. } => format!("This version is not available from Steam any more ({error})."),
        error => error.to_string(),
    }
}

fn size_text(choice: Choice, signed_in: bool) -> Result<String, String> {
    if !signed_in {
        return Ok("size shown after sign-in".into());
    }
    let state = state();
    let ids: Vec<DepotManifestId> = match (choice, &state.latest) {
        (Choice::Latest, Some(Ok(latest))) => latest.depots.to_vec(),
        (Choice::Latest, Some(Err(error))) => return Err(error.clone()),
        (Choice::Latest, None) => return Ok("looking up the current build…".into()),
        (choice, _) => release_version(choice).map(|version| version.depots.to_vec()).unwrap_or_default(),
    };
    let mut total = 0;
    for id in &ids {
        match state.sizes.get(id) {
            Some(Ok(size)) => total += size,
            Some(Err(error)) => return Err(error.clone()),
            None => return Ok("measuring…".into()),
        }
    }
    Ok(gb(total))
}

fn begin(choice: Choice, root: PathBuf, resume: Option<(Plan, PathBuf)>) {
    let progress = Arc::new(Progress::default());
    let cancel = Arc::new(AtomicBool::new(false));
    {
        let mut state = state();
        if state.job.is_some() {
            return;
        }
        state.error = None;
        state.confirm_delete = None;
        let phase = "Waiting for the Steam sign-in…".to_owned();
        let folder = resume.as_ref().map(|(_, folder)| folder.clone());
        state.job = Some(Job { progress: progress.clone(), cancel: cancel.clone(), started: Instant::now(), phase, folder });
    }
    steam_login::with_login(OWNER, move |login| {
        let Some(login) = login else {
            state().job = None;
            return;
        };
        std::thread::spawn(move || {
            let run = download(&login, choice, root, resume, &progress, &cancel);
            let outcome = steam_depot::block_on(run, &cancel);
            let mut state = state();
            state.job = None;
            state.checked = None;
            match outcome {
                Ok(Some(Ok(folder))) => state.finished = Some(folder),
                _ if cancel.load(Ordering::Relaxed) => {}
                Ok(Some(Err(error))) => state.error = Some(error),
                Ok(None) => {}
                Err(error) => state.error = Some(error.to_string()),
            }
        });
    });
}

fn set_phase(phase: String) {
    if let Some(job) = state().job.as_mut() {
        job.phase = phase;
    }
}

async fn download(
    login: &SteamLogin,
    choice: Choice,
    root: PathBuf,
    resume: Option<(Plan, PathBuf)>,
    progress: &Progress,
    cancel: &AtomicBool,
) -> Result<PathBuf, String> {
    set_phase("Connecting to Steam…".into());
    let connection = connect(login).await?;
    let (plan, folder) = match resume {
        Some(resume) => resume,
        None => {
            let (version, latest) = match release_version(choice) {
                Some(version) => (version, false),
                None => {
                    set_phase("Looking up the current Fallout 76 build…".into());
                    let version = steam_depot::current_public_version(connection.clone(), APP, LANGUAGE).await.map_err(|e| e.to_string())?;
                    (version, true)
                }
            };
            set_phase("Reading the version's manifests…".into());
            let size = steam_depot::version_size(connection.clone(), APP, &version).await.map_err(unavailable)?;
            let plan = Plan { version, size, latest };
            let folder = root.join(plan.folder_name());
            (plan, folder)
        }
    };
    plan.write(&folder).map_err(|error| format!("cannot write to {}: {error}", folder.display()))?;
    if let Some(job) = state().job.as_mut() {
        job.folder = Some(folder.clone());
    }
    set_phase(format!("Downloading Fallout 76 ({})", plan.label()));
    progress.total.store(plan.size, Ordering::Relaxed);
    steam_depot::install_version(connection, APP, &plan.version, &folder, progress, cancel).await.map_err(unavailable)?;
    let marker = SteamDownload { app_id: APP, label: plan.marker_label(), latest: plan.latest };
    write_steam_download(&folder, &marker).map_err(|error| error.to_string())?;
    Ok(folder)
}

fn stop(delete_after: bool) {
    let mut state = state();
    let Some(job) = state.job.as_ref() else { return };
    job.cancel.store(true, Ordering::Relaxed);
    let folder = job.folder.clone();
    if delete_after {
        state.confirm_delete = folder;
    }
}

/// Removes a BACUP download folder (one with `version.json`), finished or not.
fn delete_download(folder: &Path) -> Result<(), String> {
    if !folder.join(VERSION_FILE).is_file() {
        return Err(format!("{} is not a BACUP Fallout 76 download", folder.display()));
    }
    std::fs::remove_dir_all(folder).map_err(|error| format!("cannot delete {}: {error}", folder.display()))
}

pub fn draw(ui: &Ui, cx: &mut Cx, run_active: bool) {
    steam_login::draw_popup(ui);
    let _wrap = ui.push_text_wrap_pos(0.0);
    let (error, found, downloads, job_folder, running) = {
        let state = state();
        let job_folder = state.job.as_ref().and_then(|job| job.folder.clone());
        (state.error.clone(), state.fo76_found, state.downloads.clone(), job_folder, state.job.is_some())
    };
    if let Some(error) = error {
        status_indicator(ui, &error, "error");
    }
    if running {
        draw_job(ui);
    }
    let source = fo76_root(cx);
    for download in downloads.iter().filter(|download| Some(&download.folder) != job_folder.as_ref()) {
        let id = download.folder.display().to_string();
        let _id = ui.push_id(id.as_str());
        ui.separator();
        draw_download(ui, cx, download, Path::new(&source) == download.folder, running || run_active);
    }
    if running {
        return;
    }
    ui.separator();
    let _disabled = ui.begin_disabled_with_cond(run_active);
    draw_new_download(ui, cx, found);
}

fn draw_job(ui: &Ui) {
    let shown = state().job.as_ref().map(|job| {
        (job.phase.clone(), transfer(job), job.progress.depot.load(Ordering::Relaxed), job.progress.current_file())
    });
    let Some((phase, (percent, done, total, speed), depot, file)) = shown else { return };
    ui.text(&phase);
    if total > 0 {
        let overlay = format!("{percent:.1}%  ·  {} of {}", gb(done), gb(total));
        ui.progress_bar(percent / 100.0).size([scaled(ui, 360.0), 0.0]).overlay_text(overlay).build();
        if speed < 1.0 {
            ui.text_disabled("Checking files already downloaded…");
        } else {
            ui.text_disabled(format!("{:.1} MB/s, {} left", speed / 1e6, eta(total - done, speed)));
        }
        if depot != 0 {
            ui.text_disabled(format!("Depot {depot}  ·  {file}"));
        }
    }
    if ui.button("Pause##fo76_download") {
        stop(false);
    }
    ui.same_line();
    if ui.button("Cancel##fo76_download") {
        stop(true);
    }
}

fn draw_download(ui: &Ui, cx: &mut Cx, download: &Download, is_source: bool, busy: bool) {
    let label = download.plan.label();
    match &download.finished {
        Some(_) => status_indicator(ui, &format!("Downloaded: {label}"), "success"),
        None => status_indicator(ui, &format!("Not finished: {label}"), "warning"),
    }
    ui.text_disabled(format!("{}  ·  {}", gb(download.plan.size), download.folder.display()));
    if !download.plan.latest {
        status_indicator(ui, OLD_VERSION_WARNING, "warning");
    }
    if state().confirm_delete.as_ref() == Some(&download.folder) {
        ui.text(format!("Delete {} ({})? This cannot be undone.", download.folder.display(), gb(download.plan.size)));
        if ui.button("Delete##fo76_download") {
            let result = delete_download(&download.folder);
            if result.is_ok() && is_source {
                set_source(cx, "");
            }
            let mut state = state();
            state.confirm_delete = None;
            state.checked = None;
            if let Err(error) = result {
                state.error = Some(error);
            }
        }
        ui.same_line();
        if ui.button("Keep##fo76_download") {
            state().confirm_delete = None;
        }
        return;
    }
    let _busy = ui.begin_disabled_with_cond(busy);
    if download.finished.is_some() {
        if is_source {
            ui.text_disabled("This is the Fallout 76 source for conversions.");
        } else if ui.small_button("Use as the Fallout 76 source##fo76_download") {
            set_source(cx, &download.folder.display().to_string());
        }
    } else if ui.small_button("Resume download##fo76_download") {
        let root = download.folder.parent().map(Path::to_path_buf).unwrap_or_else(default_root);
        begin(Choice::Latest, root, Some((download.plan.clone(), download.folder.clone())));
    }
    ui.same_line();
    if ui.small_button("Delete…##fo76_download") {
        state().confirm_delete = Some(download.folder.clone());
    }
}

fn draw_new_download(ui: &Ui, cx: &mut Cx, found: bool) {
    let (choice, root_override, latest) = {
        let state = state();
        (state.choice, state.root_override.clone(), state.latest.clone())
    };
    let root = root_override.or_else(|| remembered_root(cx)).unwrap_or_else(default_root);
    if found {
        ui.text_disabled("Download a Fallout 76 version from Steam with your own account:");
    } else {
        status_indicator(ui, "Fallout 76 not found", "warning");
        ui.text_disabled(
            "Download it from Steam with your own account (you must own the game). Sign in by scanning a QR code \
             with the Steam mobile app; BACUP never sees your password.",
        );
    }
    let rows = choices(latest.as_ref().and_then(|latest| latest.as_ref().ok()));
    let mut index = rows.iter().position(|(row, _)| *row == choice).unwrap_or(0);
    let labels: Vec<&str> = rows.iter().map(|(_, label)| label.as_str()).collect();
    ui.set_next_item_width(scaled(ui, 260.0));
    if ui.combo_simple_string("Version##fo76_download", &mut index, &labels) {
        state().choice = rows[index].0;
    }
    let choice = rows[index].0;
    let signed_in = steam_login::login().is_some();
    refresh_sizes(choice);
    match size_text(choice, signed_in) {
        Ok(size) => ui.text_disabled(format!("Download size: {size}")),
        Err(error) => status_indicator(ui, &error, "error"),
    }
    if !signed_in {
        ui.same_line();
        if ui.small_button("Sign in##fo76_download_size") {
            steam_login::with_login(OWNER, |_| {});
        }
    }
    if choice != Choice::Latest {
        status_indicator(ui, OLD_VERSION_WARNING, "warning");
    }
    let clicked = if found {
        ui.small_button("Download from Steam##fo76_download")
    } else {
        ui.button("Download Fallout 76 from Steam##fo76_download")
    };
    if clicked {
        begin(choice, root.clone(), None);
    }
    ui.text_disabled(format!("Into: {}{}<version>", root.display(), std::path::MAIN_SEPARATOR));
    ui.same_line();
    if ui.small_button("Change…##fo76_download_folder")
        && let Some(picked) = ui_kit::dialogs::pick_folder("Folder for Fallout 76 downloads", &root.display().to_string())
    {
        state().root_override = Some(picked);
    }
}

#[cfg(test)]
mod tests {
    use mk_core::store_install::STEAM_DOWNLOAD_MARKER;

    use super::*;

    fn latest_plan() -> Plan {
        Plan {
            version: GameVersion {
                label: steam_depot::CURRENT_PUBLIC.into(),
                build_id: Some(21234567),
                time_updated: Some(1764547200),
                depots: vec![DepotManifestId { depot: 1151341, manifest: 1 }, DepotManifestId { depot: 1151342, manifest: u64::MAX }].into(),
            },
            size: 103_500_000_000,
            latest: true,
        }
    }

    fn launch_plan() -> Plan {
        Plan { version: RELEASES[0].version(), size: 90_000_000_000, latest: false }
    }

    #[test]
    fn the_folder_records_the_version_for_resuming() {
        let dir = tempfile::tempdir().unwrap();
        assert!(Plan::read(dir.path()).is_none());
        for plan in [latest_plan(), launch_plan()] {
            plan.write(dir.path()).unwrap();
            assert_eq!(Plan::read(dir.path()), Some(plan));
        }
    }

    #[test]
    fn the_dropdown_starts_with_latest_then_newest_first_without_a_duplicate_of_latest() {
        let rows = choices(None);
        assert_eq!(rows.len(), RELEASES.len() + 1);
        assert_eq!(rows[0], (Choice::Latest, LATEST_LABEL.to_owned()));
        assert_eq!(rows[1].0, Choice::Release(RELEASES.len() - 1));
        assert_eq!(rows.last().unwrap().1, "2020-04-14 — Steam launch");
        let newest = RELEASES.last().unwrap().version();
        let rows = choices(Some(&newest));
        assert_eq!(rows.len(), RELEASES.len());
        assert_eq!(rows[1].0, Choice::Release(RELEASES.len() - 2));
        assert_eq!(Choice::default(), Choice::Latest);
    }

    #[test]
    fn scanning_finds_finished_and_partial_downloads_side_by_side() {
        let dir = tempfile::tempdir().unwrap();
        let (latest, old) = (dir.path().join("latest-21234567"), dir.path().join("2020-04-14"));
        latest_plan().write(&latest).unwrap();
        launch_plan().write(&old).unwrap();
        let marker = SteamDownload { app_id: APP, label: latest_plan().marker_label(), latest: true };
        write_steam_download(&latest, &marker).unwrap();
        std::fs::create_dir_all(dir.path().join("unrelated")).unwrap();
        let found = scan(&[dir.path().to_path_buf(), dir.path().join("missing")]);
        assert_eq!(found.len(), 2);
        assert_eq!((found[0].folder.clone(), found[0].finished.is_some()), (old, false));
        assert_eq!((found[1].folder.clone(), found[1].finished.clone()), (latest, Some(marker)));
    }

    #[test]
    fn only_a_bacup_download_folder_can_be_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("fo76");
        std::fs::create_dir_all(&folder).unwrap();
        assert!(delete_download(&folder).is_err(), "not a download");
        launch_plan().write(&folder).unwrap();
        write_steam_download(&folder, &SteamDownload { app_id: APP, label: launch_plan().marker_label(), latest: false }).unwrap();
        assert!(folder.join(STEAM_DOWNLOAD_MARKER).is_file());
        delete_download(&folder).unwrap();
        assert!(!folder.exists());
    }
}
