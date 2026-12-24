//! Converts an older season's FO76 main-menu video (`Data\Video\MainMenuLoop.bk2`) in place of the installed one.
//! Videos are downloaded from Steam into BACUP's cache, verified by size and SHA-1, and kept across launches.
//! Thumbnails use the player's own `bink2w64.dll`; nothing from the videos ships with BACUP.
//!
//! The enable toggle and the Steam login live in memory only; the picked row is a panel setting.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::time::SystemTime;

use bacup_driver::PairId;
use bacup_driver::tales_ui::menu_presentation::menu_videos::{
    MENU_VIDEOS, MenuVideo, PATH_IN_DEPOT, RECOMMENDED, STEAM_APP, STEAM_DEPOT, by_manifest,
};
use dear_app::imgui::{ManagedTextureId, TextureFormat, Ui, texture::OwnedTextureData};
use image::RgbaImage;
use mk_core::paths::AppPaths;
use steam_depot::{DepotFile, Expected, SteamLogin};
use ui_kit::image_inspector::TextureRegistry;
use ui_kit::widgets::{scaled, status_indicator, toggle};

use super::conversion_settings::{ColumnInputs, save, tooltip};
use super::panel_settings::{Key, PanelSettings};
use super::steam_login;
use crate::app::Cx;

const OWNER: &str = "intro_video";
/// Enough of a 1080p or 4K video for Bink to open it and decode `THUMB_FRAME`.
const HEAD_BYTES: u64 = 8 << 20;
const THUMB_FRAME: u32 = 30;
const THUMB_SIZE: (u32, u32) = (320, 180);

pub fn shown(pair: PairId) -> bool {
    pair == PairId::Fo76Fo4
}

pub fn cache_dir() -> PathBuf {
    AppPaths::exe_dir().join("cache").join("conversion").join("menu_video")
}

fn video_path(manifest: u64) -> PathBuf {
    cache_dir().join(format!("{manifest}.bk2"))
}

fn thumb_path(manifest: u64) -> PathBuf {
    cache_dir().join(format!("{manifest}.png"))
}

fn expected(video: &MenuVideo) -> Expected<'static> {
    Expected { size: video.size, sha1: video.sha1 }
}

fn target(video: &MenuVideo) -> DepotFile<'static> {
    DepotFile { app: STEAM_APP, depot: STEAM_DEPOT, manifest: video.manifest, path: PATH_IN_DEPOT }
}

#[derive(Default)]
struct Transfer {
    done: u64,
    total: u64,
    error: Option<String>,
}

#[derive(Clone, Copy, PartialEq)]
enum Task {
    Download(u64),
    Previews,
}

#[derive(Default)]
struct Session {
    enabled: bool,
    /// Cached videos whose size and SHA-1 matched, by the file time they were checked at.
    verified: HashMap<u64, SystemTime>,
    scanning: bool,
    scanned_once: bool,
    /// Turned on while the cache scan may still run: the choice between picker and sign-in waits for it.
    deciding: bool,
    downloads: HashMap<u64, Transfer>,
    previews: Option<String>,
    previews_running: bool,
    /// Turning the section off cancels this session's downloads and previews.
    cancel: Arc<AtomicBool>,
    thumbs_pending: Vec<(u64, RgbaImage)>,
    thumbs: HashMap<u64, ManagedTextureId>,
    thumbs_loaded: bool,
}

static SESSION: LazyLock<Mutex<Session>> = LazyLock::new(Mutex::default);
/// One Bink decode at a time: the runtime is shared process-wide.
static BINK: Mutex<()> = Mutex::new(());

fn session() -> MutexGuard<'static, Session> {
    SESSION.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The cached video conversions should use: the section is on and the picked row is downloaded and verified.
pub fn conversion_video(picked: Option<u64>) -> Option<PathBuf> {
    let session = session();
    let manifest = picked.filter(|manifest| session.enabled && session.verified.contains_key(manifest))?;
    Some(video_path(manifest))
}

/// Registers thumbnails decoded since the last frame; called from the app's prepare-frame hook.
pub fn upload_textures(registry: &mut dyn TextureRegistry) {
    let mut session = session();
    for (manifest, image) in std::mem::take(&mut session.thumbs_pending) {
        let (width, height) = image.dimensions();
        match OwnedTextureData::from_pixels(TextureFormat::RGBA32, width, height, image.as_raw()) {
            Ok(texture) => {
                if let Some(old) = session.thumbs.insert(manifest, registry.register_texture(texture)) {
                    registry.remove_texture(old);
                }
            }
            Err(error) => log::warn!("menu video thumbnail upload failed: {error}"),
        }
    }
}

/// Re-checks cached videos whose file time changed since they were last verified (a full SHA-1 each).
fn scan_cache() {
    {
        let mut session = session();
        if session.scanning {
            return;
        }
        session.scanning = true;
    }
    std::thread::spawn(|| {
        let known = session().verified.clone();
        let mut verified = HashMap::new();
        for video in &MENU_VIDEOS {
            let path = video_path(video.manifest);
            let Some(modified) = std::fs::metadata(&path).ok().filter(|m| m.len() == video.size).and_then(|m| m.modified().ok())
            else {
                continue;
            };
            if known.get(&video.manifest) == Some(&modified) || steam_depot::verify_file(&path, expected(video)).is_ok() {
                verified.insert(video.manifest, modified);
            }
        }
        let mut session = session();
        session.verified = verified;
        session.scanning = false;
    });
}

fn load_cached_thumbs(session: &mut Session) {
    session.thumbs_loaded = true;
    for video in &MENU_VIDEOS {
        if let Ok(image) = image::open(thumb_path(video.manifest)) {
            session.thumbs_pending.push((video.manifest, image.into_rgba8()));
        }
    }
}

fn bink_runtime(cx: &Cx) -> Option<PathBuf> {
    let root = cx.settings.get_game_paths("fo76").get("root_dir").and_then(|v| v.as_str()).map(PathBuf::from)?;
    Some(root.join("bink2w64.dll")).filter(|dll| dll.is_file())
}

fn make_thumbnail(runtime: &Path, video: &Path, manifest: u64) -> Result<(), String> {
    let frame = {
        let _one = BINK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        bacup_driver::unified::post::menu_media::bink_frame(runtime, video, THUMB_FRAME)?
    };
    let thumb = image::imageops::resize(&frame, THUMB_SIZE.0, THUMB_SIZE.1, image::imageops::FilterType::Triangle);
    thumb.save(thumb_path(manifest)).map_err(|error| error.to_string())?;
    session().thumbs_pending.push((manifest, thumb));
    Ok(())
}

/// Runs `task` now when signed in, else after the shared QR sign-in. Dismissing it with nothing cached turns the section off.
fn request(task: Task, runtime: Option<PathBuf>) {
    let cancel = session().cancel.clone();
    steam_login::with_login(OWNER, move |login| match login {
        Some(login) => spawn(task, login, runtime, cancel),
        None => {
            if session().verified.is_empty() {
                set_enabled(false);
            }
        }
    });
}

fn spawn(task: Task, login: SteamLogin, runtime: Option<PathBuf>, cancel: Arc<AtomicBool>) {
    match task {
        Task::Download(manifest) => {
            let mut session = session();
            if session.downloads.get(&manifest).is_some_and(|transfer| transfer.error.is_none()) {
                return;
            }
            session.downloads.insert(manifest, Transfer::default());
        }
        Task::Previews => {
            let mut session = session();
            if session.previews_running {
                return;
            }
            session.previews_running = true;
            session.previews = Some("Loading previews…".into());
        }
    }
    std::thread::spawn(move || {
        let outcome = steam_depot::block_on(run(task, &login, runtime.as_deref()), &cancel);
        let mut session = session();
        let error = match outcome {
            Ok(Some(Ok(()))) | Ok(None) => None,
            Ok(Some(Err(error))) => Some(error),
            Err(error) => Some(error.to_string()),
        };
        match task {
            Task::Download(manifest) => match error {
                Some(error) => session.downloads.entry(manifest).or_default().error = Some(error),
                None => {
                    session.downloads.remove(&manifest);
                }
            },
            Task::Previews => {
                session.previews_running = false;
                if let Some(error) = error {
                    session.previews = Some(error);
                }
            }
        }
    });
}

async fn run(task: Task, login: &SteamLogin, runtime: Option<&Path>) -> Result<(), String> {
    let connection = match login.connect().await {
        Ok(connection) => connection,
        Err(error) => {
            steam_login::forget();
            return Err(format!("{error} - sign in again"));
        }
    };
    match task {
        Task::Download(manifest) => {
            let video = by_manifest(manifest).ok_or("unknown manifest")?;
            let dest = video_path(manifest);
            let mut progress = |done, total| {
                if let Some(transfer) = session().downloads.get_mut(&manifest) {
                    (transfer.done, transfer.total) = (done, total);
                }
            };
            steam_depot::download_file(connection, target(video), &dest, expected(video), &mut progress)
                .await
                .map_err(|error| error.to_string())?;
            if let Ok(modified) = std::fs::metadata(&dest).and_then(|m| m.modified()) {
                session().verified.insert(manifest, modified);
            }
            if let Some(runtime) = runtime.filter(|_| !thumb_path(manifest).is_file()) {
                if let Err(error) = make_thumbnail(runtime, &dest, manifest) {
                    log::warn!("menu video thumbnail {manifest}: {error}");
                }
            }
            Ok(())
        }
        Task::Previews => {
            let runtime = runtime.ok_or("Previews need bink2w64.dll from the Fallout 76 install folder")?;
            let missing: Vec<&MenuVideo> = MENU_VIDEOS.iter().filter(|v| !thumb_path(v.manifest).is_file()).collect();
            let mut failed = 0;
            for (index, video) in missing.iter().enumerate() {
                session().previews = Some(format!("Loading previews {}/{}…", index + 1, missing.len()));
                let full = video_path(video.manifest);
                let result = if session().verified.contains_key(&video.manifest) {
                    make_thumbnail(runtime, &full, video.manifest)
                } else {
                    let head = cache_dir().join(format!("{}.head.bk2", video.manifest));
                    let fetched = steam_depot::download_head(connection.clone(), target(video), &head, expected(video), HEAD_BYTES)
                        .await
                        .map_err(|error| error.to_string());
                    let made = fetched.and_then(|()| make_thumbnail(runtime, &head, video.manifest));
                    // Bink may still hold the file for a moment; a leftover is overwritten next time.
                    let _ = std::fs::remove_file(&head);
                    made
                };
                if let Err(error) = result {
                    failed += 1;
                    log::warn!("menu video preview {}: {error}", video.manifest);
                }
            }
            session().previews = (failed > 0).then(|| format!("{failed} previews could not be loaded"));
            Ok(())
        }
    }
}

/// The row to preselect when the section turns on with videos cached.
fn preselect(picked: Option<u64>, verified: &HashMap<u64, SystemTime>) -> Option<u64> {
    picked
        .filter(|manifest| verified.contains_key(manifest))
        .or(Some(RECOMMENDED).filter(|manifest| verified.contains_key(manifest)))
        .or_else(|| MENU_VIDEOS.iter().map(|video| video.manifest).find(|manifest| verified.contains_key(manifest)))
}

pub fn draw(ui: &Ui, cx: &mut Cx, settings: &mut PanelSettings, inputs: &ColumnInputs) {
    if !shown(settings.pair) {
        return;
    }
    {
        let mut session = session();
        if !session.scanned_once {
            session.scanned_once = true;
            drop(session);
            scan_cache();
        } else if !session.thumbs_loaded {
            load_cached_thumbs(&mut session);
        }
    }
    let _running = ui.begin_disabled_with_cond(inputs.run_active);
    let mut enabled = session().enabled;
    if toggle(ui, "Use an older main menu video##intro_video", &mut enabled) {
        set_enabled(enabled);
    }
    tooltip(
        ui,
        "Fallout 76 replaces its main menu video every season. On: convert an older one instead, downloaded from \
         Steam with your account (sign in once per session by scanning a QR code with the Steam mobile app). \
         Off: the installed video. Downloads and previews stay cached in BACUP's cache folder.",
    );
    decide(cx, settings);
    steam_login::draw_popup(ui);
    let (enabled, deciding) = {
        let session = session();
        (session.enabled, session.deciding)
    };
    if deciding {
        ui.text_disabled("Checking cached videos…");
    } else if enabled {
        draw_picker(ui, cx, settings);
    }
}

fn set_enabled(enabled: bool) {
    let mut session = session();
    session.enabled = enabled;
    if !enabled {
        session.cancel.store(true, Ordering::Relaxed);
        session.cancel = Arc::default();
        session.deciding = false;
        drop(session);
        steam_login::withdraw(OWNER);
        return;
    }
    session.deciding = true;
    drop(session);
    scan_cache();
}

/// Once the cache scan is done after turning on: pick a cached video, or sign in when nothing is cached.
fn decide(cx: &mut Cx, settings: &mut PanelSettings) {
    let mut session = session();
    if !session.deciding || session.scanning {
        return;
    }
    session.deciding = false;
    if session.verified.is_empty() {
        drop(session);
        request(Task::Previews, bink_runtime(cx));
        return;
    }
    let pick = preselect(settings.fo76_menu_video, &session.verified);
    drop(session);
    if pick != settings.fo76_menu_video {
        settings.fo76_menu_video = pick;
        save(cx, settings, Key::Fo76MenuVideo);
    }
}

fn row_label(video: &MenuVideo) -> String {
    let dates = match video.last_seen {
        Some(last) if last != video.first_seen => format!("{} to {last}", video.first_seen),
        Some(_) => video.first_seen.to_owned(),
        None => format!("{} to now", video.first_seen),
    };
    match video.note {
        Some(note) => format!("{dates}  ({note})"),
        None => dates,
    }
}

fn draw_picker(ui: &Ui, cx: &mut Cx, settings: &mut PanelSettings) {
    let runtime = bink_runtime(cx);
    let (picked_ready, any_thumb_missing, previews) = {
        let session = session();
        (
            settings.fo76_menu_video.is_none_or(|m| session.verified.contains_key(&m)),
            MENU_VIDEOS.iter().any(|v| !session.thumbs.contains_key(&v.manifest)),
            (session.previews.clone(), session.previews_running),
        )
    };
    let _wrap = ui.push_text_wrap_pos(0.0);
    if !picked_ready {
        status_indicator(ui, "Conversions use the installed video until the picked one has downloaded.", "warning");
    }
    if let Some(status) = &previews.0 {
        status_indicator(ui, status, "muted");
    }
    if any_thumb_missing && !previews.1 {
        if ui.small_button("Load previews##intro_video") {
            request(Task::Previews, runtime.clone());
        }
        tooltip(ui, "Downloads the first 8 MB of each video and draws one frame with your Fallout 76 bink2w64.dll.");
    }

    if ui.radio_button_bool("Installed video##intro_installed", settings.fo76_menu_video.is_none()) {
        settings.fo76_menu_video = None;
        save(cx, settings, Key::Fo76MenuVideo);
    }
    let thumb = [scaled(ui, 112.0), scaled(ui, 63.0)];
    for video in MENU_VIDEOS.iter().rev() {
        let manifest = video.manifest;
        let (texture, verified, transfer) = {
            let session = session();
            let transfer = session.downloads.get(&manifest).map(|t| (t.done, t.total, t.error.clone()));
            (session.thumbs.get(&manifest).copied(), session.verified.contains_key(&manifest), transfer)
        };
        let id = format!("intro_{manifest}");
        let _id = ui.push_id(&id);
        ui.separator();
        match texture {
            Some(texture) => ui.image(texture, thumb),
            None => {
                let origin = ui.cursor_screen_pos();
                let color = ui.get_color_u32_from_rgba(ui_kit::widgets::semantic_color(ui, "input"));
                ui.get_window_draw_list().add_rect(origin, [origin[0] + thumb[0], origin[1] + thumb[1]], color).filled(true).build();
                ui.dummy(thumb);
            }
        }
        ui.same_line();
        ui.group(|| {
            if ui.radio_button_bool(row_label(video), settings.fo76_menu_video == Some(manifest)) {
                settings.fo76_menu_video = Some(manifest);
                save(cx, settings, Key::Fo76MenuVideo);
                if !verified {
                    request(Task::Download(manifest), runtime.clone());
                }
            }
            ui.text_disabled(video.summary());
            match (verified, transfer) {
                (true, _) => status_indicator(ui, "Downloaded", "success"),
                (false, Some((done, total, None))) => {
                    let fraction = if total == 0 { 0.0 } else { done as f32 / total as f32 };
                    ui.progress_bar(fraction).size([scaled(ui, 200.0), 0.0]).overlay_text("Downloading").build();
                }
                (false, transfer) => {
                    if let Some((_, _, Some(error))) = transfer {
                        status_indicator(ui, &error, "error");
                    }
                    if ui.small_button("Download") {
                        request(Task::Download(manifest), runtime.clone());
                    }
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preselection_prefers_the_picked_then_recommended_then_first_cached() {
        let at = |manifests: &[u64]| manifests.iter().map(|m| (*m, SystemTime::UNIX_EPOCH)).collect::<HashMap<_, _>>();
        let picked = MENU_VIDEOS[0].manifest;
        let other = MENU_VIDEOS[5].manifest;
        assert_eq!(preselect(Some(picked), &at(&[picked, RECOMMENDED])), Some(picked));
        assert_eq!(preselect(Some(picked), &at(&[other, RECOMMENDED])), Some(RECOMMENDED));
        assert_eq!(preselect(None, &at(&[other])), Some(other));
        assert_eq!(preselect(Some(picked), &at(&[])), None);
    }

    #[test]
    fn conversions_use_a_cached_video_only_while_the_section_is_on() {
        let manifest = MENU_VIDEOS[1].manifest;
        session().verified.insert(manifest, SystemTime::UNIX_EPOCH);
        assert_eq!(conversion_video(Some(manifest)), None, "off by default");
        session().enabled = true;
        assert_eq!(conversion_video(Some(manifest)), Some(video_path(manifest)));
        assert_eq!(conversion_video(Some(MENU_VIDEOS[2].manifest)), None, "not downloaded");
        assert_eq!(conversion_video(None), None, "installed video");
        session().enabled = false;
        session().verified.remove(&manifest);
    }
}
