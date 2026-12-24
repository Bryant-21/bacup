use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use mk_core::settings::ToolkitSettings;

const FIRST_THEME_STEM: &str = "mus_maintheme";
const SECOND_THEME_STEM: &str = "maintitle";

pub type Decoder<'a> = &'a dyn Fn(&Path, &Path) -> Result<(), String>;

fn stem_lower(path: &Path) -> String {
    path.file_stem().unwrap_or_default().to_string_lossy().to_lowercase()
}

fn extension_lower(path: &Path) -> String {
    path.extension().unwrap_or_default().to_string_lossy().to_lowercase()
}

fn name_lower(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().to_lowercase()
}

fn theme_sort_key(path: &Path) -> (u8, String) {
    let priority = match stem_lower(path).as_str() {
        FIRST_THEME_STEM => 0,
        SECOND_THEME_STEM => 1,
        _ => 2,
    };
    (priority, name_lower(path))
}

/// De-duplicates, then puts `mus_maintheme`, `maintitle`, and the rest after them, each in input order.
pub fn prioritize(tracks: impl IntoIterator<Item = PathBuf>) -> Vec<PathBuf> {
    let mut seen = HashSet::new();
    let unique: Vec<PathBuf> = tracks.into_iter().filter(|track| seen.insert(track.clone())).collect();
    let with_stem = |stem: &str| unique.iter().filter(|track| stem_lower(track) == stem).cloned().collect::<Vec<_>>();
    let mut ordered = with_stem(FIRST_THEME_STEM);
    ordered.extend(with_stem(SECOND_THEME_STEM));
    ordered.extend(unique.iter().filter(|track| !matches!(stem_lower(track).as_str(), FIRST_THEME_STEM | SECOND_THEME_STEM)).cloned());
    ordered
}

fn files_in(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else { return Vec::new() };
    entries.filter_map(Result::ok).map(|entry| entry.path()).filter(|path| path.is_file()).collect()
}

fn ordered_wavs(dir: &Path) -> Vec<PathBuf> {
    let mut wavs: Vec<PathBuf> = files_in(dir).into_iter().filter(|path| extension_lower(path) == "wav").collect();
    wavs.sort_by_key(|path| theme_sort_key(path));
    wavs
}

/// `.wav` and `.xwm` files, one per stem (the `.wav` wins), in theme order.
fn ordered_sources(dir: &Path) -> Vec<PathBuf> {
    let mut files = files_in(dir);
    files.sort_by_key(|path| name_lower(path));
    let mut by_stem: HashMap<String, PathBuf> = HashMap::new();
    for path in files {
        let extension = extension_lower(&path);
        if extension != "wav" && extension != "xwm" {
            continue;
        }
        let stem = stem_lower(&path);
        if extension == "wav" || !by_stem.contains_key(&stem) {
            by_stem.insert(stem, path);
        }
    }
    let mut sources: Vec<PathBuf> = by_stem.into_values().collect();
    sources.sort_by_key(|path| theme_sort_key(path));
    sources
}

fn cache_is_current(destination: &Path, source: &Path) -> bool {
    let (Ok(cached), Ok(original)) = (fs::metadata(destination), fs::metadata(source)) else { return false };
    cached.len() > 44 && matches!((cached.modified(), original.modified()), (Ok(c), Ok(o)) if c >= o)
}

/// Plain `.wav` themes of the first directory that has any; otherwise the first directory with `.wav`/`.xwm`
/// sources, each `.xwm` decoded into `cache_dir` unless cached. A source that fails to decode is skipped.
pub fn prepare(theme_dirs: &[PathBuf], cache_dir: &Path, decode: Decoder) -> Vec<PathBuf> {
    if let Some(ready) = theme_dirs.iter().map(|dir| ordered_wavs(dir)).find(|wavs| !wavs.is_empty()) {
        return ready;
    }
    for dir in theme_dirs {
        let sources = ordered_sources(dir);
        if sources.is_empty() {
            continue;
        }
        let mut prepared = Vec::new();
        for source in sources {
            if extension_lower(&source) == "wav" {
                prepared.push(source);
                continue;
            }
            let destination = cache_dir.join(format!("{}.wav", source.file_stem().unwrap_or_default().to_string_lossy()));
            if cache_is_current(&destination, &source) {
                prepared.push(destination);
            } else if let Err(error) = decode(&source, &destination) {
                eprintln!("Unable to decode conversion theme {}: {error}", source.display());
            } else {
                prepared.push(destination);
            }
        }
        return prepared;
    }
    Vec::new()
}

/// `mm:ss`, negative clamped to zero.
pub fn format_time(seconds: f64) -> String {
    let whole = seconds.max(0.0) as u64;
    format!("{:02}:{:02}", whole / 60, whole % 60)
}

pub fn theme_dir_groups(game: &str, extracted_dir: Option<&Path>, exe_dir: &Path) -> [(&'static str, Vec<PathBuf>); 3] {
    let mut roots: Vec<PathBuf> = extracted_dir.map(Path::to_path_buf).into_iter().collect();
    roots.push(exe_dir.join("extracted").join(game));
    if game == "fo76" {
        roots.extend(extracted_dir.and_then(Path::parent).map(|parent| parent.join("fo76sound")));
        roots.push(exe_dir.join("extracted").join("fo76sound"));
    }
    let mut seen = HashSet::new();
    roots.retain(|root| seen.insert(root.clone()));
    let under = |suffix: &[&str]| roots.iter().map(|root| suffix.iter().fold(root.clone(), |path, part| path.join(part))).collect();
    [
        ("special", under(&["music", "special"])),
        ("radio_licensed", under(&["sound", "songs", "radio", "licensed"])),
        ("radio", under(&["sound", "fx", "mus", "radio"])),
    ]
}

#[derive(Clone, Debug)]
pub struct GameSource {
    pub game: String,
    pub root_dir: Option<PathBuf>,
    pub extracted_dir: Option<PathBuf>,
}

pub fn game_sources(settings: &ToolkitSettings, games: &[&str]) -> Vec<GameSource> {
    games
        .iter()
        .map(|game| {
            let paths = settings.get_game_paths(game);
            let path = |key: &str| paths.get(key).and_then(|value| value.as_str()).filter(|value| !value.is_empty()).map(PathBuf::from);
            GameSource { game: (*game).to_owned(), root_dir: path("root_dir"), extracted_dir: path("extracted_dir") }
        })
        .collect()
}

/// Every playable track for the project's source games: `MainTitle.wav`, then each theme group.
pub fn conversion_tracks(sources: &[GameSource], exe_dir: &Path, decode: Decoder) -> Vec<PathBuf> {
    let cache_root = exe_dir.join("cache").join("conversion").join("music");
    let mut tracks = Vec::new();
    for source in sources {
        tracks.extend(source.root_dir.as_ref().map(|root| root.join("MainTitle.wav")).filter(|path| path.is_file()));
        for (group, dirs) in theme_dir_groups(&source.game, source.extracted_dir.as_deref(), exe_dir) {
            tracks.extend(prepare(&dirs, &cache_root.join(&source.game).join(group), decode));
        }
    }
    prioritize(tracks)
}

/// The audio crate's native decoder, written to a temp name first so a half-decoded file never looks cached.
pub fn decode_xwm(source: &Path, destination: &Path) -> Result<(), String> {
    let temporary = destination.with_file_name(format!(".{}.tmp.wav", destination.file_stem().unwrap_or_default().to_string_lossy()));
    let result = audio_native::extract::decode_xwm(source, &temporary)
        .and_then(|_| fs::rename(&temporary, destination).map_err(|error| error.to_string()));
    let _ = fs::remove_file(&temporary);
    result
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;

    fn touch(dir: &Path, name: &str, bytes: usize) -> PathBuf {
        fs::create_dir_all(dir).unwrap();
        let path = dir.join(name);
        fs::write(&path, vec![0u8; bytes]).unwrap();
        path
    }

    fn names(paths: &[PathBuf]) -> Vec<String> {
        paths.iter().map(|path| path.file_name().unwrap().to_string_lossy().into_owned()).collect()
    }

    #[test]
    fn prioritize_puts_main_theme_then_main_title_then_rest_without_duplicates() {
        let tracks = ["b.wav", "MainTitle.wav", "a.wav", "MUS_MainTheme.wav", "b.wav"].map(PathBuf::from);
        assert_eq!(names(&prioritize(tracks)), ["MUS_MainTheme.wav", "MainTitle.wav", "b.wav", "a.wav"]);
    }

    #[test]
    fn plain_wavs_are_ordered_and_win_over_decoding() {
        let dir = tempfile::tempdir().unwrap();
        touch(dir.path(), "z.wav", 100);
        touch(dir.path(), "mus_maintheme.wav", 100);
        touch(dir.path(), "A.wav", 100);
        touch(dir.path(), "skip.xwm", 100);
        let decoded = RefCell::new(0);
        let decode = |_: &Path, _: &Path| {
            *decoded.borrow_mut() += 1;
            Ok(())
        };
        let tracks = prepare(&[dir.path().to_path_buf()], &dir.path().join("cache"), &decode);
        assert_eq!(names(&tracks), ["mus_maintheme.wav", "A.wav", "z.wav"]);
        assert_eq!(*decoded.borrow(), 0);
    }

    #[test]
    fn xwm_sources_are_decoded_once_skipped_on_failure_and_reuse_a_current_cache() {
        let dir = tempfile::tempdir().unwrap();
        let themes = dir.path().join("themes");
        touch(&themes, "good.xwm", 10);
        touch(&themes, "bad.xwm", 10);
        touch(&themes, "both.xwm", 10);
        let cache = dir.path().join("cache");
        let calls = RefCell::new(Vec::new());
        let decode = |source: &Path, destination: &Path| {
            calls.borrow_mut().push(name_lower(source));
            if name_lower(source) == "bad.xwm" {
                return Err("boom".to_owned());
            }
            fs::create_dir_all(destination.parent().unwrap()).unwrap();
            fs::write(destination, vec![0u8; 100]).unwrap();
            Ok(())
        };
        let first = prepare(std::slice::from_ref(&themes), &cache, &decode);
        assert_eq!(names(&first), ["both.wav", "good.wav"]);
        let second = prepare(&[themes], &cache, &decode);
        assert_eq!(second, first);
        assert_eq!(calls.borrow().iter().filter(|call| *call == "good.xwm").count(), 1);
        assert_eq!(calls.borrow().iter().filter(|call| *call == "bad.xwm").count(), 2);
    }

    #[test]
    fn a_wav_beats_an_xwm_of_the_same_stem() {
        let dir = tempfile::tempdir().unwrap();
        touch(dir.path(), "song.xwm", 10);
        touch(dir.path(), "other.xwm", 10);
        assert_eq!(names(&ordered_sources(dir.path())), ["other.xwm", "song.xwm"]);
        touch(dir.path(), "song.wav", 10);
        assert_eq!(names(&ordered_sources(dir.path())), ["other.xwm", "song.wav"]);
    }

    #[test]
    fn fo76_adds_the_sound_roots_and_groups_search_every_root() {
        let groups = theme_dir_groups("fo76", Some(Path::new("D:/x/fo76")), Path::new("C:/app"));
        let special = &groups[0].1;
        assert_eq!(special.len(), 4);
        assert!(special[0].ends_with(Path::new("fo76/music/special")));
        assert!(special[2].ends_with(Path::new("x/fo76sound/music/special")));
        assert_eq!(theme_dir_groups("fo4", None, Path::new("C:/app"))[2].1.len(), 1);
    }
}
