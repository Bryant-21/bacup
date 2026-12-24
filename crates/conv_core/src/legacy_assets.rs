//! Every converted FNV or FO3 asset lives under `fnv`/`fo3` directly below its data root (`meshes\fnv\...`,
//! `textures\fo3\...`, `sound\fnv\...`), and every reference to it names the same path, so no converted asset ships at a
//! vanilla FO4 path and the two games never share a file. Writers and references both go through [`rooted_data_path`] /
//! [`rooted_relative_path`], which keep layouts the engine fixes or that are already per game or per plugin, and never
//! prefix a path twice.

use std::borrow::Cow;

/// The per-game asset root of `source_game` (`fnv`, `fo3`); `None` for any other game.
pub fn legacy_asset_root(source_game: &str) -> Option<&'static str> {
    if source_game.eq_ignore_ascii_case("fnv") {
        Some("fnv")
    } else if source_game.eq_ignore_ascii_case("fo3") {
        Some("fo3")
    } else {
        None
    }
}

pub const LEGACY_ASSET_ROOTS: [&str; 2] = ["fnv", "fo3"];

const DATA_ROOTS: [&str; 6] = ["meshes", "textures", "materials", "sound", "music", "interface"];

/// `(data root, first folder)` that keep their path: FO4's actor tree (facegen, generated creature
/// runtimes `actors\fnvfo3creature_<hash>`, human idle clips `actors\character\animations\<root>`,
/// vanilla rigs), engine-fixed precombine and LOD layouts, and per-plugin or per-game sound trees.
const KEPT: [(&str, &str); 8] = [
    ("meshes", "actors"),
    ("meshes", "precombined"),
    ("meshes", "lod"),
    ("meshes", "terrain"),
    ("textures", "actors"),
    ("textures", "terrain"),
    ("sound", "voice"),
    ("sound", "b21legacy"),
];

fn is_separator(c: char) -> bool {
    c == '/' || c == '\\'
}

fn segment(path: &str, from: usize) -> Option<(usize, usize)> {
    let rest = &path[from..];
    let start = from + (rest.len() - rest.trim_start_matches(is_separator).len());
    let len = path[start..].find(is_separator).unwrap_or(path.len() - start);
    (len > 0).then_some((start, start + len))
}

fn separator_of(path: &str) -> char {
    if path.contains('\\') { '\\' } else { '/' }
}

/// Generated per-game namespaces (the hash covers the game), e.g. debris `b21_fnvfo3_debr_<hash>`.
const GENERATED_PREFIX: &str = "b21_fnvfo3_";

fn keeps(data_root: &str, first: Option<&str>, root: &str) -> bool {
    let Some(first) = first else { return true };
    first.eq_ignore_ascii_case(root)
        || first.get(..GENERATED_PREFIX.len()).is_some_and(|prefix| prefix.eq_ignore_ascii_case(GENERATED_PREFIX))
        || KEPT.iter().any(|(kept_root, kept)| kept_root.eq_ignore_ascii_case(data_root) && kept.eq_ignore_ascii_case(first))
}

/// A data-relative `path` (`meshes/x.nif`, `Data\Textures\x.dds`, `sound\fx\x.wav`) under `root`: the root goes right
/// after the data root, keeping the `data\` prefix, the case and the separator style. Unchanged when the path has no
/// data root that takes one, names a kept layout, already carries the root, or has nothing below its data root.
pub fn rooted_data_path<'a>(path: &'a str, root: &str) -> Cow<'a, str> {
    let Some((mut start, mut end)) = segment(path, 0) else { return Cow::Borrowed(path) };
    if path[start..end].eq_ignore_ascii_case("data") {
        let Some(next) = segment(path, end) else { return Cow::Borrowed(path) };
        (start, end) = next;
    }
    let data_root = &path[start..end];
    if !DATA_ROOTS.iter().any(|known| known.eq_ignore_ascii_case(data_root)) {
        return Cow::Borrowed(path);
    }
    let first = segment(path, end);
    if keeps(data_root, first.map(|(s, e)| &path[s..e]), root) {
        return Cow::Borrowed(path);
    }
    let (insert, _) = first.unwrap();
    let separator = separator_of(path);
    Cow::Owned(format!("{}{root}{separator}{}", &path[..insert], &path[insert..]))
}

/// `relative` (relative to `data_root`: a record MODL under `meshes`, a TXST slot or NIF texture under `textures`, an
/// SNDR file under `sound`) under `root`. A `relative` that itself starts with `data_root` or `data` is rooted as a
/// data path; any other first folder (`interface` below `meshes`) is just a folder.
pub fn rooted_relative_path<'a>(relative: &'a str, data_root: &str, root: &str) -> Cow<'a, str> {
    let Some((start, end)) = segment(relative, 0) else { return Cow::Borrowed(relative) };
    let first = &relative[start..end];
    if first.eq_ignore_ascii_case("data") || first.eq_ignore_ascii_case(data_root) {
        return rooted_data_path(relative, root);
    }
    if keeps(data_root, Some(first), root) {
        return Cow::Borrowed(relative);
    }
    let separator = separator_of(relative);
    Cow::Owned(format!("{}{root}{separator}{}", &relative[..start], &relative[start..]))
}

/// Folder under `Video` (and in `Game.PlayBink` names) every converted FNV/FO3 Bink video goes to, so none ships at
/// a vanilla FO4 path. Shared by both games because a script's PlayBink cannot tell which one it came from.
pub const VIDEO_ROOT: &str = "B21Legacy";

/// A source video (`Video\TheFrontier\TFChapter1.bik`, or `TheFrontier\TFChapter1.bik` as PlayBink spells it)
/// as the path under `Data\Video` the converted `.bk2` lands at: `B21Legacy/TheFrontier/TFChapter1.bk2`.
/// FO4's Bink 2 player loads a Bink 1 file renamed to `.bk2`. `None` for a file that is not a `.bik`.
pub fn legacy_video_relative(path: &str) -> Option<String> {
    let path = path.replace('\\', "/");
    let path = path.trim_start_matches('/');
    let path = path.get(..5).filter(|head| head.eq_ignore_ascii_case("data/")).map_or(path, |_| &path[5..]);
    let path = path.get(..6).filter(|head| head.eq_ignore_ascii_case("video/")).map_or(path, |_| &path[6..]);
    let (stem, extension) = path.split_at(path.len().checked_sub(4).filter(|at| path.is_char_boundary(*at))?);
    extension.eq_ignore_ascii_case(".bik").then_some(())?;
    Some(format!("{VIDEO_ROOT}/{stem}.bk2"))
}

pub fn strip_legacy_asset_root(relative: &str) -> &str {
    let trimmed = relative.trim_start_matches(is_separator);
    for root in LEGACY_ASSET_ROOTS {
        if let Some(head) = trimmed.get(..root.len() + 1)
            && head[..root.len()].eq_ignore_ascii_case(root)
            && head.ends_with(is_separator)
        {
            return &trimmed[root.len() + 1..];
        }
    }
    relative
}

/// FO3 and FNV on PC load a texture a mesh names under an `xbox` folder from the `pc` folder beside it: the two
/// differ in their button prompts (the Pip-Boy's LT/RT, the terminals' bumpers). `path` with that folder swapped.
pub fn pc_platform_path(path: &str) -> Cow<'_, str> {
    let mut from = 0;
    while let Some((start, end)) = segment(path, from) {
        if end < path.len() && path[start..end].eq_ignore_ascii_case("xbox") {
            return Cow::Owned(format!("{}pc{}", &path[..start], &path[end..]));
        }
        from = end;
    }
    Cow::Borrowed(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xbox_texture_folders_load_from_pc() {
        assert_eq!(pc_platform_path(r"textures\pipboy3000\xbox\english\PipBoyArm01.dds"), r"textures\pipboy3000\pc\english\PipBoyArm01.dds");
        assert_eq!(pc_platform_path("terminals/XBox/bbltoff.dds"), "terminals/pc/bbltoff.dds");
        assert!(matches!(pc_platform_path(r"textures\xboxlike\xbox.dds"), Cow::Borrowed(_)));
    }

    #[test]
    fn data_paths_take_the_root_after_their_data_root() {
        assert_eq!(rooted_data_path("meshes/architecture/x.nif", "fnv"), "meshes/fnv/architecture/x.nif");
        assert_eq!(rooted_data_path(r"Data\Textures\Clutter\x.dds", "fo3"), r"Data\Textures\fo3\Clutter\x.dds");
        assert_eq!(rooted_data_path(r"data\Sound\fx\amb\x.wav", "fnv"), r"data\Sound\fnv\fx\amb\x.wav");
        assert_eq!(rooted_data_path("Music/Explore/a.xwm", "fo3"), "Music/fo3/Explore/a.xwm");
        assert_eq!(rooted_data_path("textures/interface/loading/a.dds", "fnv"), "textures/fnv/interface/loading/a.dds");
        assert_eq!(rooted_data_path("Materials/FNV_Mod/gamebryo/x.bgsm", "fnv"), "Materials/fnv/FNV_Mod/gamebryo/x.bgsm");
    }

    #[test]
    fn rooted_and_kept_paths_stay() {
        for path in [
            "meshes/fnv/architecture/x.nif",
            r"Meshes\FNV\x.nif",
            "meshes/actors/fnvfo3creature_0123456789abcdef/characterassets/skeleton.nif",
            "meshes/actors/character/animations/fnv/idle.hkx",
            "meshes/precombined/FNV.esm/x.nif",
            "textures/actors/character/facecustomization/FNV.esm/x.dds",
            r"data\Sound\Voice\FNV.esm\x.fuz",
            r"data\Sound\B21Legacy\fnv\fx\00.wav",
            "Materials/FNV/gamebryo/x.bgsm",
            "scripts/x.pex",
            "meshes",
            "",
        ] {
            assert_eq!(rooted_data_path(path, "fnv"), path, "{path}");
        }
        let twice = rooted_data_path("meshes/x.nif", "fnv").into_owned();
        assert_eq!(rooted_data_path(&twice, "fnv"), twice);
    }

    #[test]
    fn relative_paths_take_the_root_first() {
        assert_eq!(rooted_relative_path(r"Architecture\Urban\x.NIF", "meshes", "fnv"), r"fnv\Architecture\Urban\x.NIF");
        assert_eq!(rooted_relative_path("architecture/x.dds", "textures", "fo3"), "fo3/architecture/x.dds");
        assert_eq!(rooted_relative_path(r"textures\architecture\x.dds", "textures", "fo3"), r"textures\fo3\architecture\x.dds");
        assert_eq!(rooted_relative_path(r"fnv\x.nif", "meshes", "fnv"), r"fnv\x.nif");
        assert_eq!(rooted_relative_path(r"Actors\FnvFo3Creature_0123\Behaviors\x.hkx", "meshes", "fnv"), r"Actors\FnvFo3Creature_0123\Behaviors\x.hkx");
        assert_eq!(rooted_relative_path("", "meshes", "fnv"), "");
        assert_eq!(rooted_relative_path(r"interface\loading\x.nif", "meshes", "fnv"), r"fnv\interface\loading\x.nif");
        assert_eq!(rooted_relative_path(r"b21_fnvfo3_debr_0123456789abcdef\x.nif", "meshes", "fnv"), r"b21_fnvfo3_debr_0123456789abcdef\x.nif");
    }

    #[test]
    fn the_root_strips_back_off() {
        assert_eq!(strip_legacy_asset_root(r"fnv\architecture\x.nif"), r"architecture\x.nif");
        assert_eq!(strip_legacy_asset_root("FO3/x.nif"), "x.nif");
        assert_eq!(strip_legacy_asset_root("fnvx/x.nif"), "fnvx/x.nif");
        assert_eq!(strip_legacy_asset_root("architecture/x.nif"), "architecture/x.nif");
    }
    #[test]
    fn videos_are_renamed_to_bk2_under_the_legacy_video_root() {
        for source in [r"Video\TheFrontier\TFChapter1.bik", "video/TheFrontier/TFChapter1.BIK", r"TheFrontier\TFChapter1.bik", r"Data\Video\TheFrontier\TFChapter1.bik"] {
            assert_eq!(legacy_video_relative(source).as_deref(), Some("B21Legacy/TheFrontier/TFChapter1.bk2"), "{source}");
        }
        assert_eq!(legacy_video_relative("Intro.bik").as_deref(), Some("B21Legacy/Intro.bk2"));
        assert_eq!(legacy_video_relative("Intro.bk2"), None);
    }
}
