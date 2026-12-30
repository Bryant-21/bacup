//! The source game's own title screen and loading art for non-FO76 conversions to FO4. Writes
//! `F4SE/Plugins/<companion>/menu-media/<theme>/catalog.json` and the media beside it, one folder per source game, so
//! the FNV and FO3 mods sharing the Legends companion install side by side. Fusion HUD scans for those catalogs.
//!
//! FNV and FO3 title screens are their background and logo images; their `.bik` files are the intro and ending
//! cinematics, not a loop, so none is a title video. Oblivion's are two images in its archives. Skyrim's is a 3D emblem
//! (drawn here on the GPU). Starfield's is a KB2j video FO4's Bink cannot play, under a Flash logo (one video frame
//! and the logo sprite are drawn here).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use audio_native::wwise_vorbis::codebooks_in;
use conversion_native::game::Game;
use conversion_native::phase::starfield_sounds::{convert_wem, wem_uses_vorbis};
use esp_authoring_core::plugin_api::{LoadOptions, Plugin};
use esp_authoring_core::plugin_runtime as esp_runtime;
use serde_json::{Value, json};

use super::catalogs::{log, native};
use super::legacy_config::copy_legacy_config;
use super::legacy_video::copy_legacy_videos;
use super::starfield_video::convert_videos;
use super::table::PostEnv;
use super::title_sequence;
use crate::api::LogLevel;
use crate::assets::legacy_music::{AudioConverter, convert_legacy_audio_to_xwm};
use crate::catalogs::companions::companion_for_source;
use crate::tales_ui::common::{Newline, write_manifest};
use crate::tales_ui::menu_presentation::deploy::write_always_loose;
use crate::unified::error::UnifiedResult;
use crate::unified::record::translate::starfield_codebook_executable;

const LEGACY_MUSIC: &str = "Music/Special/MainTitle.mp3";
const LEGACY_BACKGROUND: &str = "textures/interface/main/main_background.dds";
const LEGACY_LOGO: &str = "textures/interface/main/main_title.dds";
const FO3_LOADING_PLATE: &str = "textures/interface/loading/loading_background.dds";
const SKYRIM_MUSIC: &str = "music/special/mus_maintheme.xwm";
/// Anniversary Edition's emblem first, the original's after it.
const SKYRIM_EMBLEMS: [&str; 2] = ["meshes/interface/logo/logo01ae.nif", "meshes/interface/logo/logo.nif"];
const STARFIELD_SOUNDBANKS: &str = "sound/soundbanks";
const STARFIELD_THEME: &str = "MUS\\Score\\Special\\MUS_MainTheme.wav";
const STARFIELD_VIDEO: &str = "Video/MainMenuLoop.bk2";
/// The eclipse; the loop opens on black.
const STARFIELD_VIDEO_FRAME: u32 = 600;
const STARFIELD_MENU_MOVIE: &str = "interface/mainmenu.swf";
const STARFIELD_LOGO_SPRITE: &str = "MainMenu_fla.StarfieldLogoAnim_5";
const OBLIVION_MUSIC: &str = "Music/Special/tes4title.mp3";
const OBLIVION_BACKGROUND: &str = "textures/menus/loading/loading_background.dds";
/// Shivering Isles' logo is the one main_menu.xml shows; the base game's is the fallback.
const OBLIVION_LOGOS: [&str; 2] = ["textures/menus/loading/tesoblivionlogofinalse.dds", "textures/menus/loading/tes_oblivion_logo_bink.dds"];
const TITLE_SIZE: (u32, u32) = (1920, 1080);

#[derive(Debug)]
pub enum Art {
    File(PathBuf),
    Dds(Vec<u8>),
    Drawn(image::RgbaImage),
}

/// One title theme; a piece the install lacks is `None` and the rest still ships.
#[derive(Debug, Default)]
pub struct Theme {
    pub id: &'static str,
    pub music: Option<PathBuf>,
    pub background: Option<Art>,
    pub logo: Option<Art>,
    /// FO3's dark projector plate: its loading slides and title background are white-field art the game multiplies onto it.
    pub loading_plate: Option<PathBuf>,
}

fn existing(path: PathBuf) -> Option<PathBuf> {
    source_vfs::is_file(&path).then_some(path)
}

fn find(roots: &[PathBuf], relative: &str) -> Option<PathBuf> {
    roots.iter().find_map(|root| existing(root.join(relative)))
}

/// Loose under a root first, else a member of a root's BSA/BA2.
fn source_asset(roots: &[PathBuf], relative: &str) -> Option<Vec<u8>> {
    if let Some(path) = find(roots, relative) {
        return source_vfs::read(path).ok();
    }
    archives(roots).iter().find_map(|archive| bsarchive_native::archive_api::extract_one_impl(archive, relative).ok())
}

fn archives(roots: &[PathBuf]) -> Vec<PathBuf> {
    roots.iter().flat_map(|root| ["bsa", "ba2"].into_iter().flat_map(|kind| mk_index::extraction::find_archives(root, kind))).collect()
}

fn drawn(what: &str, result: Result<image::RgbaImage, String>, warn: &mut dyn FnMut(String)) -> Option<Art> {
    result.map(Art::Drawn).map_err(|error| warn(format!("{what}: {error}"))).ok()
}

fn skyrim_title(roots: &[PathBuf]) -> Result<image::RgbaImage, String> {
    use renderer::{AssetContext, GameId, Gpu, LightingSetup, OrbitCamera, SceneRenderer, TextureCache};
    let emblem = SKYRIM_EMBLEMS.iter().find_map(|nif| find(roots, nif)).ok_or("no emblem NIF in meshes/interface/logo")?;
    let gpu = Gpu::headless().map_err(|error| error.to_string())?;
    let assets = AssetContext { texture_dirs: roots.to_vec(), archives: archives(roots), game: GameId::SkyrimSe };
    let root = renderer::load_nif_to_scene(&gpu, &mut TextureCache::default(), &emblem, &assets).map_err(|error| error.to_string())?;
    let (mut low, mut high) = (glam::Vec3::splat(1e30), glam::Vec3::splat(-1e30));
    crate::regen::billboards::scene_bounds(&root, &mut low, &mut high);
    if low.x > high.x {
        return Err("emblem has no geometry".into());
    }
    let radius = (high - low).length() * 0.5;
    let mut camera = OrbitCamera::default();
    // The emblem's shape is turned 180 degrees about Z, so its face looks down -Y; from +Y only culled backs show.
    camera.set_back();
    camera.frame_on_bounds((low + high) * 0.5, radius);
    // Narrow FOV keeps it near orthographic, as the menu shows it; the emblem (+Z up) fills about 80% of the height.
    camera.fov = 5.0;
    camera.distance = 0.62 * (high.z - low.z) / (camera.fov.to_radians() * 0.5).tan();
    camera.near = (camera.distance - radius * 2.0).max(0.01);
    camera.far = camera.distance + radius * 2.0;
    let mut scene = SceneRenderer::new(&gpu);
    scene.ensure_game_backend(&gpu, assets.game);
    scene.update_default_env(&gpu, &assets);
    scene.ensure_fbo(&gpu, TITLE_SIZE.0, TITLE_SIZE.1);
    scene.bg_color = [0.03, 0.03, 0.035];
    scene.scene_root = Some(root);
    scene.try_render(&gpu, &camera, &LightingSetup::default()).map_err(|error| error.to_string())?;
    let target = scene.color_texture().ok_or("no render target")?;
    renderer::read_rgba(&gpu, target).map_err(|error| error.to_string())
}

/// `MUS_MainTheme`'s streamed media, found by its Wwise name so a patch renumbering ids still resolves.
fn starfield_theme_music(roots: &[PathBuf]) -> Option<PathBuf> {
    let info: Value = serde_json::from_slice(&source_asset(roots, &format!("{STARFIELD_SOUNDBANKS}/soundbanksinfo.json"))?).ok()?;
    info["SoundBanksInfo"]["StreamedFiles"]
        .as_array()?
        .iter()
        .filter(|media| media["ShortName"] == STARFIELD_THEME)
        .find_map(|media| find(roots, &format!("{STARFIELD_SOUNDBANKS}/{}.wem", media["Id"].as_str()?)))
}

fn starfield_backdrop(roots: &[PathBuf]) -> Result<image::RgbaImage, String> {
    let video = find(roots, STARFIELD_VIDEO).ok_or("no Video/MainMenuLoop.bk2")?;
    let runtime = video.parent().and_then(Path::parent).and_then(Path::parent).map(|game| game.join("bink2w64.dll"));
    let runtime = runtime.and_then(existing).ok_or("no bink2w64.dll beside Starfield's Data folder")?;
    let frame = bink_frame(&runtime, &video, STARFIELD_VIDEO_FRAME)?;
    Ok(image::imageops::resize(&frame, TITLE_SIZE.0, TITLE_SIZE.1, image::imageops::FilterType::Triangle))
}

/// BACUP's FO76 menu-video thumbnails use it too.
pub fn bink_frame(runtime: &Path, video: &Path, frame: u32) -> Result<image::RgbaImage, String> {
    let mut image = None;
    bink_frames(runtime, video, frame, &mut |movie, bgrx| {
        let pixels = bgrx.chunks_exact(4).flat_map(|p| [p[2], p[1], p[0], 255]).collect();
        image = image::RgbaImage::from_raw(movie.width, movie.height, pixels);
        false
    })?;
    image.ok_or_else(|| "Bink frame size mismatch".to_owned())
}

pub(super) struct BinkMovie {
    pub width: u32,
    pub height: u32,
    /// Frames per second as a fraction.
    pub rate: (u32, u32),
}

/// Decoded by a game's own `bink2w64.dll`: each frame from `first` (0: the start) as B, G, R, X until `each` returns false.
#[cfg(windows)]
pub(super) fn bink_frames(runtime: &Path, video: &Path, first: u32, each: &mut dyn FnMut(&BinkMovie, &[u8]) -> bool) -> Result<(), String> {
    type Movie = *mut u32;
    const SURFACE_32: u32 = 3; // BINKSURFACE32: B, G, R, X
    const COPY_ALL: u32 = 0x8000_0000;
    let path = std::ffi::CString::new(video.to_string_lossy().as_bytes()).map_err(|error| error.to_string())?;
    // SAFETY: Bink 2's documented x64 C exports; the movie handle is only used between BinkOpen and BinkClose, and its
    // u32s 0, 1, 2, 5 and 6 are its width, height, frame count and frame rate.
    unsafe {
        let library = libloading::Library::new(runtime).map_err(|error| error.to_string())?;
        let symbol = |name: &[u8]| library.get::<*const ()>(name).map(|symbol| *symbol).map_err(|error| error.to_string());
        let set_sound_track: unsafe extern "C" fn(u32, *const u32) = std::mem::transmute(symbol(b"BinkSetSoundTrack\0")?);
        let open: unsafe extern "C" fn(*const std::ffi::c_char, u32) -> Movie = std::mem::transmute(symbol(b"BinkOpen\0")?);
        let goto: unsafe extern "C" fn(Movie, u32, i32) = std::mem::transmute(symbol(b"BinkGoto\0")?);
        let next: unsafe extern "C" fn(Movie) = std::mem::transmute(symbol(b"BinkNextFrame\0")?);
        let do_frame: unsafe extern "C" fn(Movie) -> i32 = std::mem::transmute(symbol(b"BinkDoFrame\0")?);
        let copy: unsafe extern "C" fn(Movie, *mut u8, i32, u32, u32, u32, u32) -> i32 = std::mem::transmute(symbol(b"BinkCopyToBuffer\0")?);
        let close: unsafe extern "C" fn(Movie) = std::mem::transmute(symbol(b"BinkClose\0")?);
        set_sound_track(0, std::ptr::null());
        let movie = open(path.as_ptr(), 0);
        if movie.is_null() {
            return Err(format!("Bink could not open {}", video.display()));
        }
        let (width, height, count) = (*movie, *movie.add(1), *movie.add(2));
        let info = BinkMovie { width, height, rate: (*movie.add(5), *movie.add(6)) };
        if first > 0 {
            goto(movie, first, 0);
        }
        let mut pixels = vec![0u8; width as usize * height as usize * 4];
        for at in first.max(1)..=count {
            do_frame(movie);
            copy(movie, pixels.as_mut_ptr(), (width * 4) as i32, height, 0, 0, SURFACE_32 | COPY_ALL);
            if !each(&info, &pixels) || at == count {
                break;
            }
            next(movie);
        }
        close(movie);
        // Bink may keep IO threads past BinkClose; the runtime stays loaded for the process, as the game keeps it.
        std::mem::forget(library);
    }
    Ok(())
}

#[cfg(not(windows))]
pub(super) fn bink_frames(_runtime: &Path, _video: &Path, _first: u32, _each: &mut dyn FnMut(&BinkMovie, &[u8]) -> bool) -> Result<(), String> {
    Err("the Bink runtime is a Windows DLL".to_owned())
}

/// The STARFIELD wordmark ring as the logo sprite leaves it once its intro animation ends.
fn starfield_logo(roots: &[PathBuf]) -> Result<image::RgbaImage, String> {
    use swf_native::stage_render::{render_scaled, sprite_frame_count};
    let movie = source_asset(roots, STARFIELD_MENU_MOVIE).ok_or("no interface/mainmenu.swf")?;
    let (sprite, _) = swf_native::list_symbols(&movie)?.into_iter().find(|(_, name)| name == STARFIELD_LOGO_SPRITE).ok_or("no logo sprite")?;
    // Twice the authored size: the menu draws the logo 600 stage pixels wide, 1200 on a 4K screen.
    let image = render_scaled(&movie, sprite_frame_count(&movie, sprite)?, sprite, &[], 2.0)?;
    let image = image::load_from_memory(&image.png).map_err(|error| error.to_string())?.to_rgba8();
    trim(&image).ok_or_else(|| "logo sprite draws nothing".to_owned())
}

/// The drawn pixels only: the sprite's canvas also spans its invisible masks, and the menu sizes a logo by its width.
fn trim(image: &image::RgbaImage) -> Option<image::RgbaImage> {
    let drawn = image.enumerate_pixels().filter(|(_, _, pixel)| pixel[3] > 0);
    let (left, top, right, bottom) = drawn.fold(None, |bounds: Option<(u32, u32, u32, u32)>, (x, y, _)| {
        Some(bounds.map_or((x, y, x, y), |(l, t, r, b)| (l.min(x), t.min(y), r.max(x), b.max(y))))
    })?;
    Some(image::imageops::crop_imm(image, left, top, right - left + 1, bottom - top + 1).to_image())
}

/// `main` is the root holding the game's own plugin, where its loose music sits (FNV/FO3 keep music outside archives).
fn legacy_theme(id: &'static str, master: &str, art_root: &Path, roots: &[PathBuf]) -> Theme {
    let main = roots.iter().find(|root| source_vfs::is_file(&root.join(master)));
    Theme {
        id,
        music: main.and_then(|root| existing(root.join(LEGACY_MUSIC))),
        background: existing(art_root.join(LEGACY_BACKGROUND)).map(Art::File),
        logo: existing(art_root.join(LEGACY_LOGO)).map(Art::File),
        loading_plate: None,
    }
}

fn theme(source_game: Game, primary: &Path, additional: &[PathBuf], warn: &mut dyn FnMut(String)) -> Option<Theme> {
    let mut roots = vec![primary.to_path_buf()];
    roots.extend(additional.iter().cloned());
    match source_game {
        Game::Fnv => Some(legacy_theme("fnv", "FalloutNV.esm", primary, &roots)),
        Game::Fo3 => Some(Theme {
            loading_plate: existing(primary.join(FO3_LOADING_PLATE)),
            ..legacy_theme("fo3", "Fallout3.esm", primary, &roots)
        }),
        Game::SkyrimSe => Some(Theme {
            id: "skyrim",
            music: find(&roots, SKYRIM_MUSIC),
            background: drawn("Skyrim title emblem", skyrim_title(&roots), warn),
            ..Default::default()
        }),
        Game::Starfield => Some(Theme {
            id: "starfield",
            music: starfield_theme_music(&roots),
            background: drawn("Starfield title video frame", starfield_backdrop(&roots), warn),
            logo: drawn("Starfield title logo", starfield_logo(&roots), warn),
            loading_plate: None,
        }),
        Game::Oblivion => Some(Theme {
            id: "oblivion",
            music: find(&roots, OBLIVION_MUSIC),
            background: source_asset(&roots, OBLIVION_BACKGROUND).map(Art::Dds),
            logo: OBLIVION_LOGOS.iter().find_map(|logo| source_asset(&roots, logo)).map(Art::Dds),
            loading_plate: None,
        }),
        _ => None,
    }
}

/// Every LSCR's ICON, as `textures/...` paths, sorted and without repeats.
fn loading_icons(plugins: &[PathBuf], game: Game) -> Result<Vec<String>, String> {
    let mut icons = std::collections::BTreeSet::new();
    for path in plugins {
        let options = LoadOptions { game: Some(game.as_str().to_owned()), ..Default::default() };
        let plugin = Plugin::load(path, &options).map_err(|error| error.to_string())?;
        for row in plugin.record_index_rows(Some(&["LSCR"]), None).map_err(|error| error.to_string())? {
            let subrecords = esp_runtime::plugin_handle_record_subrecords_native(plugin.handle(), row.4).ok().flatten().unwrap_or_default();
            for (signature, data, _) in subrecords {
                if signature != "ICON" {
                    continue;
                }
                let text: String = data.iter().take_while(|byte| **byte != 0).map(|byte| *byte as char).collect();
                if !text.is_empty() {
                    icons.insert(texture_path(&text));
                }
            }
        }
    }
    Ok(icons.into_iter().collect())
}

/// An `ICON` as `textures/...`; Starfield writes it from the `Data` folder.
fn texture_path(icon: &str) -> String {
    let icon = icon.replace('\\', "/").to_lowercase();
    format!("textures/{}", icon.trim_start_matches("data/").trim_start_matches("textures/"))
}

/// What FO3's loading menu shows: LoadingAnim01.nif draws the slide with src ZERO / dst SRC_COLOR over the plate,
/// so the slide's white field takes the plate's colour. Fusion HUD draws catalog screens as they are.
fn multiply_onto_plate(slide: &Path, plate: &directxtex_native::DdsRgbaImage, target: &Path) -> Result<(), String> {
    let image = directxtex_native::read_dds_rgba_image(slide)?;
    let (width, height) = (image.width as usize, image.height as usize);
    let (plate_width, plate_height) = (plate.width as usize, plate.height as usize);
    let mut rgba = image.rgba;
    for y in 0..height {
        for x in 0..width {
            let at = (y * width + x) * 4;
            let under = ((y * plate_height / height) * plate_width + x * plate_width / width) * 4;
            for channel in 0..3 {
                rgba[at + channel] = ((u32::from(rgba[at + channel]) * u32::from(plate.rgba[under + channel]) + 127) / 255) as u8;
            }
            rgba[at + 3] = 255;
        }
    }
    directxtex_native::write_dds_rgba_image(target, image.width, image.height, &rgba, "BC1_UNORM", false)
}

/// `None` when nothing was found.
pub fn publish(mod_dir: &Path, companion: &str, theme: &Theme, loading: &[PathBuf], transcode: AudioConverter<'_>) -> Result<Option<Value>, String> {
    let root = format!("F4SE/Plugins/{companion}/menu-media/{}", theme.id);
    let copy = |source: &Path, relative: &str| -> Result<String, String> {
        let target = mod_dir.join(&root).join(relative);
        crate::util::named_fs::create_dir_all(target.parent().unwrap_or(mod_dir)).map_err(|error| error.to_string())?;
        source_vfs::copy(source, &target).map_err(|error| format!("{}: {error}", source.display()))?;
        Ok(format!("{root}/{relative}"))
    };
    let mut row = BTreeMap::from([("id", json!(theme.id))]);
    if let Some(music) = &theme.music {
        if music.extension().is_some_and(|extension| extension.eq_ignore_ascii_case("xwm")) {
            copy(music, "music.xwm")?;
        } else {
            let target = mod_dir.join(&root).join("music.xwm");
            crate::util::named_fs::create_dir_all(target.parent().unwrap_or(mod_dir)).map_err(|error| error.to_string())?;
            transcode(music, &target)?;
        }
        // The game plays title music only from Data\Music (BSResource::PrepareName); deploy_always_loose.json puts it there.
        row.insert("music", json!(format!("Music/B21/{companion}/Menu/{}.xwm", theme.id)));
    }
    let art = |art: &Art, relative: &str, format: &str| -> Result<String, String> {
        let target = mod_dir.join(&root).join(relative);
        crate::util::named_fs::create_dir_all(target.parent().unwrap_or(mod_dir)).map_err(|error| error.to_string())?;
        match art {
            Art::File(source) => return copy(source, relative),
            Art::Dds(bytes) => crate::util::named_fs::write(&target, bytes).map_err(|error| error.to_string())?,
            Art::Drawn(image) => directxtex_native::write_dds_rgba_image(&target, image.width(), image.height(), image.as_raw(), format, false)?,
        }
        Ok(format!("{root}/{relative}"))
    };
    let plate = theme.loading_plate.as_deref().map(directxtex_native::read_dds_rgba_image).transpose()?;
    // FO3's title background is white-field art like its slides, and its main menu shows it on the same plate.
    let on_plate = |source: &Path, relative: &str| -> Result<String, String> {
        let Some(plate) = &plate else { return copy(source, relative) };
        let target = mod_dir.join(&root).join(relative);
        crate::util::named_fs::create_dir_all(target.parent().unwrap_or(mod_dir)).map_err(|error| error.to_string())?;
        multiply_onto_plate(source, plate, &target).map_err(|error| format!("{}: {error}", source.display()))?;
        Ok(format!("{root}/{relative}"))
    };
    if let Some(background) = &theme.background {
        let published = match background {
            Art::File(source) => on_plate(source, "background.dds")?,
            other => art(other, "background.dds", "BC1_UNORM")?,
        };
        row.insert("background", json!(published));
    }
    if let Some(logo) = &theme.logo {
        row.insert("logo", json!(art(logo, "logo.dds", "BC3_UNORM")?));
    }
    let themes: Vec<Value> = if row.len() > 1 { vec![json!(row)] } else { Vec::new() };
    let mut screens = Vec::new();
    for source in loading {
        let relative = format!("loading/{}", source.file_name().unwrap_or_default().to_string_lossy().to_lowercase());
        screens.push(json!(on_plate(source, &relative)?));
    }
    if themes.is_empty() && screens.is_empty() {
        return Ok(None);
    }
    let catalog = json!({"default": themes.first().map(|row| row["id"].clone()), "themes": themes, "loading": screens});
    write_manifest(&mod_dir.join(&root).join("catalog.json"), &catalog, Newline::Lf).map_err(|error| error.to_string())?;
    Ok(Some(catalog))
}

/// Starfield streams its theme as a Wwise `.wem`; FNV, FO3 and Oblivion ship MP3.
fn transcode_music(source: &Path, target: &Path, source_archive_dirs: &[PathBuf]) -> Result<(), String> {
    if !source.extension().is_some_and(|extension| extension.eq_ignore_ascii_case("wem")) {
        return convert_legacy_audio_to_xwm(source, target);
    }
    let wem = source_vfs::read(source).map_err(|error| format!("{}: {error}", source.display()))?;
    let codebooks = if wem_uses_vorbis(&wem) {
        starfield_codebook_executable(source_archive_dirs).as_deref().map(codebooks_in).transpose()?
    } else {
        None
    };
    let xwm = convert_wem(&wem, true, codebooks.as_deref()).map_err(|error| format!("{}: {error}", source.display()))?;
    fs::write(target, xwm).map_err(|error| error.to_string())
}

fn convert_legacy_videos(env: &PostEnv) -> UnifiedResult<usize> {
    if !matches!(env.request.source_game, Game::Fnv | Game::Fo3) {
        return Ok(0);
    }
    // A user mod ships only its own videos: the base game's are in the converted base already.
    let roots: Vec<PathBuf> = if env.request.user_mod {
        env.request.user_mod_asset_roots.clone()
    } else {
        let mut roots: Vec<PathBuf> = env.ctx.source_data_dir.iter().cloned().collect();
        roots.extend(env.ctx.additional_source_asset_roots.iter().cloned());
        roots.extend(env.request.source_plugins.iter().filter_map(|plugin| plugin.parent().map(Path::to_path_buf)));
        roots
    };
    let copied = copy_legacy_videos(&roots, &env.ctx.mod_path).map_err(native)?;
    if copied > 0 {
        write_always_loose(&env.ctx.mod_path).map_err(native)?;
        log(env, LogLevel::Info, &format!("Legacy videos: {copied} .bik renamed to .bk2 under Video/B21Legacy"));
    }
    Ok(copied)
}

fn convert_starfield_videos(env: &PostEnv) -> UnifiedResult<usize> {
    if env.request.source_game != Game::Starfield || env.request.user_mod {
        return Ok(0);
    }
    let mut roots: Vec<PathBuf> = env.ctx.source_data_dir.iter().cloned().collect();
    roots.extend(env.ctx.additional_source_asset_roots.iter().cloned());
    roots.extend(env.request.source_plugins.iter().filter_map(|plugin| plugin.parent().map(Path::to_path_buf)));
    let Some(menu_loop) = find(&roots, STARFIELD_VIDEO) else {
        log(env, LogLevel::Warn, &format!("Videos not converted: no {STARFIELD_VIDEO}"));
        return Ok(0);
    };
    let (written, skipped) = convert_videos(menu_loop.parent().unwrap_or(&menu_loop), &env.ctx.mod_path).map_err(native)?;
    skipped.iter().for_each(|why| log(env, LogLevel::Warn, &format!("Video not converted: {why}")));
    if written > 0 {
        write_always_loose(&env.ctx.mod_path).map_err(native)?;
        log(env, LogLevel::Info, &format!("Videos: {written} written as Bink 1 under Video"));
    }
    Ok(written)
}

fn convert_legacy_config(env: &PostEnv) -> UnifiedResult<usize> {
    if !env.request.user_mod || !matches!(env.request.source_game, Game::Fnv | Game::Fo3) {
        return Ok(0);
    }
    let copied = copy_legacy_config(&env.request.user_mod_asset_roots, &env.ctx.mod_path).map_err(native)?;
    if copied > 0 {
        write_always_loose(&env.ctx.mod_path).map_err(native)?;
        log(env, LogLevel::Info, &format!("Mod config: {copied} files copied loose under config"));
    }
    Ok(copied)
}

pub fn convert_menu_media(env: &PostEnv) -> UnifiedResult<usize> {
    Ok(convert_legacy_videos(env)? + convert_starfield_videos(env)? + convert_legacy_config(env)? + convert_title_media(env)? + convert_title_sequence(env)?)
}

fn convert_title_sequence(env: &PostEnv) -> UnifiedResult<usize> {
    let (asset, convert): (_, fn(&[u8]) -> Result<Vec<u8>, String>) = match env.request.source_game {
        _ if env.request.user_mod => return Ok(0),
        Game::SkyrimSe => (title_sequence::SKYRIM_SOURCE, title_sequence::convert_titles),
        Game::Starfield => (title_sequence::STARFIELD_SOURCE, title_sequence::convert_intro),
        _ => return Ok(0),
    };
    let mut roots: Vec<PathBuf> = env.ctx.source_data_dir.iter().cloned().collect();
    roots.extend(env.ctx.additional_source_asset_roots.iter().cloned());
    let Some(source) = source_asset(&roots, asset) else {
        log(env, LogLevel::Warn, &format!("Title cards: {asset} not found"));
        return Ok(0);
    };
    let target = env.ctx.mod_path.join("data").join(title_sequence::TARGET);
    fs::create_dir_all(target.parent().unwrap_or(&env.ctx.mod_path)).map_err(native)?;
    fs::write(&target, convert(&source).map_err(native)?).map_err(native)?;
    log(env, LogLevel::Info, &format!("Title cards: {} rebuilt as AS3", title_sequence::TARGET));
    Ok(1)
}

fn convert_title_media(env: &PostEnv) -> UnifiedResult<usize> {
    // The title theme and loading screens belong to the converted base; a user mod's copy would replace its catalog.
    if env.request.user_mod {
        return Ok(0);
    }
    let game = env.request.source_game;
    let (Some(primary), Some(companion)) = (env.ctx.source_data_dir.as_deref(), companion_for_source(game.as_str())) else {
        return Ok(0);
    };
    // A standalone run's plugin folder is the only root with its loose music.
    let mut additional = env.ctx.additional_source_asset_roots.clone();
    additional.extend(env.request.source_plugins.iter().filter_map(|plugin| plugin.parent().map(Path::to_path_buf)));
    let Some(theme) = theme(game, primary, &additional, &mut |warning| log(env, LogLevel::Warn, &warning)) else {
        return Ok(0);
    };
    // The art roots win in order, so the primary install's copy of a name wins.
    let mut roots = vec![primary.to_path_buf()];
    roots.extend(additional.iter().cloned());
    let mut loading = Vec::new();
    if matches!(game, Game::Fnv | Game::Fo3 | Game::Starfield) {
        for icon in loading_icons(&env.request.source_plugins, game).map_err(native)? {
            match roots.iter().find_map(|root| existing(root.join(&icon))) {
                Some(found) => loading.push(found),
                None => log(env, LogLevel::Warn, &format!("Loading screen art missing: {icon}")),
            }
        }
    }
    let transcode = |source: &Path, target: &Path| transcode_music(source, target, &env.request.source_archive_dirs);
    let Some(catalog) = publish(&env.ctx.mod_path, companion, &theme, &loading, &transcode).map_err(native)? else {
        log(env, LogLevel::Warn, "Menu media skipped: no title music or art found in the source install");
        return Ok(0);
    };
    // A deploy that skips the regen stage (`modkit mod deploy`) reads this list to put the title music in Data\Music.
    write_always_loose(&env.ctx.mod_path).map_err(native)?;
    let shipped = catalog["themes"].as_array().map_or(0, Vec::len);
    log(env, LogLevel::Info, &format!("Menu media: {shipped} title theme(s), {} loading screen(s)", loading.len()));
    Ok(shipped + loading.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: PathBuf) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, b"source").unwrap();
    }

    fn stub(source: &Path, target: &Path) -> Result<(), String> {
        assert_eq!(source.extension().unwrap(), "mp3");
        fs::write(target, b"RIFF").map_err(|error| error.to_string())
    }

    fn quiet(game: Game, primary: &Path, additional: &[PathBuf]) -> Option<Theme> {
        theme(game, primary, additional, &mut |_| {})
    }

    fn file(art: &Option<Art>) -> &Path {
        match art {
            Some(Art::File(path)) => path,
            other => panic!("expected a file, got {other:?}"),
        }
    }

    /// `(extracted FNV, extracted FO3, FO3 Data, FNV Data)`: both installs, as a machine with both games has them.
    fn both_installs(root: &Path) -> (PathBuf, PathBuf, PathBuf, PathBuf) {
        let (fnv, fo3, fo3_data, fnv_data) = (root.join("x/fnv"), root.join("x/fo3"), root.join("fo3/Data"), root.join("fnv/Data"));
        for art in [&fnv, &fo3] {
            write(art.join(LEGACY_BACKGROUND));
            write(art.join(LEGACY_LOGO));
        }
        write(fo3_data.join("Fallout3.esm"));
        write(fo3_data.join(LEGACY_MUSIC));
        write(fnv_data.join("FalloutNV.esm"));
        write(fnv_data.join(LEGACY_MUSIC));
        (fnv, fo3, fo3_data, fnv_data)
    }

    #[test]
    fn fnv_and_fo3_runs_publish_side_by_side_catalogs_in_the_shared_companion() {
        let dir = tempfile::tempdir().unwrap();
        let (fnv, fo3, fo3_data, fnv_data) = both_installs(dir.path());
        // Each run offers only its own game's theme, even with the other game's install listed.
        let fnv_theme = quiet(Game::Fnv, &fnv, &[fo3.clone(), fo3_data.clone(), fnv_data.clone()]).unwrap();
        let fo3_theme = quiet(Game::Fo3, &fo3, &[fo3_data.clone(), fnv_data.clone()]).unwrap();
        assert_eq!((fnv_theme.id, fo3_theme.id), ("fnv", "fo3"));
        assert!(fnv_theme.music.as_ref().unwrap().starts_with(&fnv_data) && file(&fnv_theme.background).starts_with(&fnv));
        assert!(fo3_theme.music.as_ref().unwrap().starts_with(&fo3_data) && file(&fo3_theme.background).starts_with(&fo3));

        // Both mods deploy into one Data folder: nothing either writes may share a path.
        let data = dir.path().join("Data");
        let fnv_screen = dir.path().join("x/fnv/textures/interface/loading/Loading_A.dds");
        let fo3_screen = dir.path().join("x/fo3/textures/interface/loading/Loading_A.dds");
        write(fnv_screen.clone());
        write(fo3_screen.clone());
        let companion = "B21_LegendsOfTheWasteland";
        let fnv_catalog = publish(&data, companion, &fnv_theme, &[fnv_screen], &stub).unwrap().unwrap();
        let fo3_catalog = publish(&data, companion, &fo3_theme, &[fo3_screen], &stub).unwrap().unwrap();
        let media = data.join("F4SE/Plugins/B21_LegendsOfTheWasteland/menu-media");
        for (id, catalog) in [("fnv", &fnv_catalog), ("fo3", &fo3_catalog)] {
            assert_eq!(catalog["default"], id);
            assert_eq!(catalog["themes"].as_array().unwrap().len(), 1);
            assert_eq!(catalog["themes"][0]["music"], format!("Music/B21/{companion}/Menu/{id}.xwm"));
            assert_eq!(catalog["themes"][0]["logo"], format!("F4SE/Plugins/{companion}/menu-media/{id}/logo.dds"));
            assert_eq!(catalog["loading"][0], format!("F4SE/Plugins/{companion}/menu-media/{id}/loading/loading_a.dds"));
            let written: Value = serde_json::from_slice(&source_vfs::read(media.join(id).join("catalog.json")).unwrap()).unwrap();
            assert_eq!(&written, catalog, "{id}: the other run's catalog does not overwrite it");
            for file in ["music.xwm", "background.dds", "logo.dds", "loading/loading_a.dds"] {
                assert!(media.join(id).join(file).is_file(), "{id}/{file}");
            }
        }
        assert!(!media.join("catalog.json").exists());
    }

    #[test]
    fn loading_art_paths_start_at_textures_in_every_game() {
        assert_eq!(texture_path(r"Interface\Loading\A.dds"), "textures/interface/loading/a.dds");
        assert_eq!(texture_path(r"Data\Textures\Interface\LoadScreens\A.dds"), "textures/interface/loadscreens/a.dds");
    }

    #[test]
    fn fo3_loading_slides_and_title_background_are_multiplied_onto_the_plate() {
        let dir = tempfile::tempdir().unwrap();
        let art = dir.path().join("x/fo3");
        let dds = |path: PathBuf, rgb: [u8; 3]| {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            let pixels: Vec<u8> = std::iter::repeat_n([rgb[0], rgb[1], rgb[2], 255], 16 * 8).flatten().collect();
            directxtex_native::write_dds_rgba_image(&path, 16, 8, &pixels, "BC1_UNORM", false).unwrap();
            path
        };
        dds(art.join(FO3_LOADING_PLATE), [40, 90, 60]);
        let white = dds(art.join("textures/interface/loading/white.dds"), [255, 255, 255]);
        let black = dds(art.join("textures/interface/loading/black.dds"), [0, 0, 0]);
        dds(art.join(LEGACY_BACKGROUND), [255, 255, 255]);
        let fo3 = quiet(Game::Fo3, &art, &[]).unwrap();
        let mod_dir = dir.path().join("mod");
        publish(&mod_dir, "B21_LegendsOfTheWasteland", &fo3, &[white, black], &stub).unwrap().unwrap();
        let pixel = |name: &str| {
            let path = mod_dir.join("F4SE/Plugins/B21_LegendsOfTheWasteland/menu-media/fo3").join(name);
            let image = directxtex_native::read_dds_rgba_image(&path).unwrap();
            [image.rgba[0], image.rgba[1], image.rgba[2]]
        };
        let plate = directxtex_native::read_dds_rgba_image(&art.join(FO3_LOADING_PLATE)).unwrap();
        let near = |a: [u8; 3], b: &[u8]| a.iter().zip(b).all(|(x, y)| x.abs_diff(*y) <= 4);
        assert!(near(pixel("loading/white.dds"), &plate.rgba[..3]), "{:?} vs {:?}", pixel("loading/white.dds"), &plate.rgba[..3]);
        assert_eq!(pixel("loading/black.dds"), [0, 0, 0]);
        assert!(near(pixel("background.dds"), &plate.rgba[..3]), "{:?} vs {:?}", pixel("background.dds"), &plate.rgba[..3]);
        assert!(quiet(Game::Fnv, &art, &[]).unwrap().loading_plate.is_none());
    }

    #[test]
    fn missing_pieces_ship_the_rest() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("x/skyrim");
        write(root.join(SKYRIM_MUSIC));
        let mut warnings = Vec::new();
        let found = theme(Game::SkyrimSe, &root, &[], &mut |warning| warnings.push(warning)).unwrap();
        assert!(found.background.is_none());
        assert_eq!(warnings, ["Skyrim title emblem: no emblem NIF in meshes/interface/logo"]);
        let catalog = publish(&dir.path().join("mod"), "B21_NorthernFables", &found, &[], &stub).unwrap().unwrap();
        assert_eq!(catalog["themes"][0]["id"], "skyrim");
        assert!(catalog["themes"][0].get("background").is_none());
        assert!(dir.path().join("mod/F4SE/Plugins/B21_NorthernFables/menu-media/skyrim/music.xwm").is_file());
        assert_eq!(write_always_loose(&dir.path().join("mod")).unwrap(), 1);
        let listing = source_vfs::read_to_string(dir.path().join("mod/deploy_always_loose.json")).unwrap();
        assert!(listing.contains("Music/B21/B21_NorthernFables/Menu/skyrim.xwm"));

        let empty = quiet(Game::Fo3, &dir.path().join("x/nothing"), &[]).unwrap();
        assert!(publish(&dir.path().join("mod2"), "B21_LegendsOfTheWasteland", &empty, &[], &stub).unwrap().is_none());
        // FO76's title comes from Tales' provider, not a catalog.
        assert!(quiet(Game::Fo76, &root, &[]).is_none());
    }

    #[test]
    fn oblivion_reads_its_title_art_from_the_archives_and_prefers_the_shivering_isles_logo() {
        let dir = tempfile::tempdir().unwrap();
        let (extracted, data) = (dir.path().join("x/oblivion"), dir.path().join("Oblivion/Data"));
        write(data.join("Oblivion.esm"));
        write(data.join(OBLIVION_MUSIC));
        let packed = dir.path().join("packed");
        for (relative, bytes) in [(OBLIVION_BACKGROUND, b"parchment".as_slice()), (OBLIVION_LOGOS[0], b"si"), (OBLIVION_LOGOS[1], b"base")] {
            fs::create_dir_all(packed.join(relative).parent().unwrap()).unwrap();
            fs::write(packed.join(relative), bytes).unwrap();
        }
        let archive = data.join("Oblivion - Textures - Compressed.ba2");
        bsarchive_native::archive_api::pack_archive_impl(&packed, &archive, "fo4", false, 0, false, None, None, vec![], vec![]).unwrap();

        let found = quiet(Game::Oblivion, &extracted, &[data.clone()]).unwrap();
        assert_eq!(found.id, "oblivion");
        assert_eq!(found.music.as_deref(), Some(data.join(OBLIVION_MUSIC).as_path()));
        assert!(matches!(&found.background, Some(Art::Dds(bytes)) if bytes == b"parchment"));
        assert!(matches!(&found.logo, Some(Art::Dds(bytes)) if bytes == b"si"));
        // A loose copy wins over the archive's, as the game loads it.
        let loose = extracted.join(OBLIVION_LOGOS[0]);
        fs::create_dir_all(loose.parent().unwrap()).unwrap();
        fs::write(&loose, b"loose").unwrap();
        assert!(matches!(quiet(Game::Oblivion, &extracted, &[data.clone()]).unwrap().logo, Some(Art::Dds(bytes)) if bytes == b"loose"));

        let catalog = publish(&dir.path().join("mod"), "B21_ImperialCity", &found, &[], &stub).unwrap().unwrap();
        let media = "F4SE/Plugins/B21_ImperialCity/menu-media/oblivion";
        assert_eq!(catalog["default"], "oblivion");
        assert_eq!(catalog["themes"][0]["background"], format!("{media}/background.dds"));
        assert_eq!(catalog["themes"][0]["logo"], format!("{media}/logo.dds"));
        assert_eq!(source_vfs::read(dir.path().join("mod").join(media).join("logo.dds")).unwrap(), b"si");
    }

    #[test]
    fn starfield_title_music_is_found_by_its_wwise_name_and_drawn_art_is_encoded() {
        let dir = tempfile::tempdir().unwrap();
        let extracted = dir.path().join("x/starfield");
        let banks = extracted.join(STARFIELD_SOUNDBANKS);
        let info = json!({"SoundBanksInfo": {"StreamedFiles": [
            {"Id": "1", "ShortName": "MUS\\Score\\Special\\MUS_Other.wav"},
            {"Id": "2", "ShortName": STARFIELD_THEME},
            {"Id": "3", "ShortName": STARFIELD_THEME},
        ]}});
        fs::create_dir_all(&banks).unwrap();
        fs::write(banks.join("soundbanksinfo.json"), info.to_string()).unwrap();
        // The first listing has no media file on disk; the one that does is taken.
        write(banks.join("1.wem"));
        write(banks.join("3.wem"));
        assert_eq!(starfield_theme_music(std::slice::from_ref(&extracted)), Some(banks.join("3.wem")));

        let mut warnings = Vec::new();
        let mut found = theme(Game::Starfield, &extracted, &[], &mut |warning| warnings.push(warning)).unwrap();
        assert_eq!((found.id, found.background.is_none(), found.logo.is_none()), ("starfield", true, true));
        assert_eq!(warnings, ["Starfield title video frame: no Video/MainMenuLoop.bk2", "Starfield title logo: no interface/mainmenu.swf"]);

        found.music = None;
        found.logo = Some(Art::Drawn(image::RgbaImage::from_pixel(8, 4, image::Rgba([255, 255, 255, 0]))));
        let catalog = publish(&dir.path().join("mod"), "B21_ToTheStars", &found, &[], &stub).unwrap().unwrap();
        assert_eq!(catalog["themes"][0]["logo"], "F4SE/Plugins/B21_ToTheStars/menu-media/starfield/logo.dds");
        let logo = directxtex_native::read_dds_rgba_image(&dir.path().join("mod/F4SE/Plugins/B21_ToTheStars/menu-media/starfield/logo.dds")).unwrap();
        assert_eq!((logo.width, logo.height, logo.rgba[3]), (8, 4, 0));
    }

    #[test]
    fn a_drawn_logo_is_trimmed_to_its_visible_pixels() {
        let mut image = image::RgbaImage::new(10, 8);
        image.put_pixel(2, 3, image::Rgba([255, 255, 255, 255]));
        image.put_pixel(6, 5, image::Rgba([255, 255, 255, 10]));
        let trimmed = trim(&image).unwrap();
        assert_eq!(trimmed.dimensions(), (5, 3));
        assert_eq!(trimmed.get_pixel(0, 0)[3], 255);
        assert!(trim(&image::RgbaImage::new(4, 4)).is_none());
    }
}
