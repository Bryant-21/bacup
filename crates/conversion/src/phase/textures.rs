// Params (JSON via `run_phase`): `textures`, `source_extracted`, `target_format_overrides`, `ao_multiplier`, `specular_multiplier`,
// `gloss_multiplier`, `spec_offset`, `gpu_min_pixels` (BC7 GPU cutoff), `conversion_workers`. Output: DDS files under
// `mod_path/data/Textures/`; `assets_written` counts files written, `records_dropped` target-owned outputs skipped, `warnings`
// conversions skipped or failed.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use materials_native::texture_convert::{
    TextureConversionParamsPayload, TexturePathInput, TexturePathOutput, TextureSetPathRequest,
};

// Each game's suffix list is ordered longest-first, so "_sk"/"_normal" match before "_s"/"_n".
pub fn game_texture_suffixes(game: &str) -> &'static [(&'static str, &'static str)] {
    match game {
        "fo76" => &[
            ("diffuse", "_d"),
            ("normal", "_n"),
            ("glow", "_g"),
            ("lighting", "_l"),
            ("reflectivity", "_r"),
        ],
        "skyrimse" | "skyrim" => &[
            // "_em" must precede "_m": "foo_em".ends_with("_m") is true.
            ("envmask", "_em"),
            ("subsurface", "_sk"),
            ("diffuse", "_d"),
            ("normal", "_n"),
            ("glow", "_g"),
            ("envmask", "_m"),
            ("cubemap", "_e"),
            // Skyrim "_s" is the greyscale specular map of model-space-normal shaders (skin);
            // "_sk" is the skin tint / subsurface map.
            ("specular", "_s"),
        ],
        "starfield" => &[
            ("normal", "_normal"),
            ("roughness", "_rough"),
            ("metallic", "_metal"),
            ("diffuse", "_color"),
            ("ao", "_ao"),
            ("glow", "_emissive"),
        ],
        "fo3" | "fnv" | "oblivion" => &[
            ("envmask", "_em"),
            ("diffuse", "_d"),
            ("normal", "_n"),
            ("glow", "_g"),
            ("envmask", "_m"),
            ("cubemap", "_e"),
            // The few authored "_s" maps are specular masks beside a normal. Read as bare diffuses, they wrote the same "_s" output as the normal's derived map.
            ("specular", "_s"),
        ],
        _ => &[
            ("subsurface", "_sk"),
            ("diffuse", "_d"),
            ("normal", "_n"),
            ("glow", "_g"),
            ("specular", "_s"),
            ("cubemap", "_e"),
        ],
    }
}

fn detect_role(
    stem: &str,
    suffixes: &'static [(&'static str, &'static str)],
) -> Option<&'static str> {
    let lower = stem.to_ascii_lowercase();
    for (role, sfx) in suffixes {
        if lower.ends_with(*sfx) {
            return Some(role);
        }
    }
    None
}

fn detect_role_for_source(
    stem: &str,
    suffixes: &'static [(&'static str, &'static str)],
    source_game: &str,
) -> Option<&'static str> {
    detect_role(stem, suffixes).or_else(|| {
        if supports_bare_diffuse(source_game) {
            Some("diffuse")
        } else {
            None
        }
    })
}

/// FNV/FO3 suffixes are a convention: `_e` window panes and lone `_m` outfits sit in the diffuse slot, so their suffix
/// roles write nothing (FO4 renders a missing diffuse purple).
/// shortcut: a lone `_m` used only as a mask (24 in FNV) also ships, unreferenced, until textures carry their slot.
fn is_legacy_misnamed_diffuse(path: &Path, role: &str, source_game: &str) -> bool {
    if !["fo3", "fnv", "oblivion"].iter().any(|game| source_game.eq_ignore_ascii_case(game)) {
        return false;
    }
    let stem = path.file_stem().and_then(|stem| stem.to_str()).unwrap_or_default().to_ascii_lowercase();
    match role {
        "cubemap" => directxtex_native::read_dds_probe(path).is_ok_and(|probe| !probe.is_cubemap),
        "envmask" if stem.ends_with("_m") => {
            sibling_path_with_suffix(path, "_m", "_n").is_some_and(|normal| !source_vfs::is_file(&normal))
        }
        _ => false,
    }
}

fn supports_bare_diffuse(source_game: &str) -> bool {
    ["fo76", "fo3", "fnv", "oblivion", "skyrim", "skyrimse"]
        .iter()
        .any(|game| source_game.eq_ignore_ascii_case(game))
}

fn role_stem_base(
    stem: &str,
    role: &str,
    suffixes: &'static [(&'static str, &'static str)],
    source_game: &str,
) -> String {
    if supports_bare_diffuse(source_game) && role == "diffuse" {
        if !stem
            .to_ascii_lowercase()
            .ends_with(suffix_for_role(suffixes, "diffuse").unwrap_or("_d"))
        {
            return stem.to_ascii_lowercase();
        }
    }
    let lower = stem.to_ascii_lowercase();
    // A role may have several spellings (envmask is "_m" and "_em"); strip the one this stem ends with.
    let sfx = suffixes
        .iter()
        .filter(|(r, _)| *r == role)
        .find(|(_, s)| lower.ends_with(&s.to_ascii_lowercase()))
        .or_else(|| suffixes.iter().find(|(r, _)| *r == role))
        .map(|(_, s)| *s)
        .unwrap_or("");
    let sfx_lower = sfx.to_ascii_lowercase();
    let idx = lower.rfind(&sfx_lower).unwrap_or(lower.len());
    stem[..idx].to_ascii_lowercase()
}

fn texture_group_base_alias(path: &Path, base: &str, role: &str, source_game: &str) -> String {
    // The FO76 eye lash bundle (eyebro_* maps plus the eyebrown_d diffuse) must group apart from the bare vanilla-named eye
    // diffuses: a shared group's bare eyebrown.dds output collides with the FO4 base texture and marks the group base-owned.
    if source_game.eq_ignore_ascii_case("fo76") && is_fo76_character_eye_lash_texture(path) {
        return "eyebrown_lashes".to_owned();
    }
    // `x.dds` and `x_d.dds` each build a diffuse; in one group both inputs share one diffuse output.
    if supports_bare_diffuse(source_game)
        && role == "diffuse"
        && has_suffixed_diffuse_sibling(path)
    {
        return format!("{base}__bare");
    }
    base.to_owned()
}

fn has_suffixed_diffuse_sibling(path: &Path) -> bool {
    let Some(stem) = path.file_stem().and_then(|value| value.to_str()) else {
        return false;
    };
    if stem.to_ascii_lowercase().ends_with("_d") {
        return false;
    }
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .map(|value| format!(".{value}"))
        .unwrap_or_default();
    source_vfs::is_file(&path.with_file_name(format!("{stem}_d{extension}")))
}

fn is_fo76_character_eye_lash_texture(path: &Path) -> bool {
    let Some(filename) = path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    let filename_lower = filename.to_ascii_lowercase();
    let is_lash_member = filename_lower.ends_with(".dds")
        && (filename_lower.starts_with("eyebro_") || filename_lower == "eyebrown_d.dds");
    if !is_lash_member {
        return false;
    }

    let rel = texture_relative_to_textures_root(&path.to_string_lossy(), Path::new(""));
    rel.to_ascii_lowercase() == format!("actors/character/eyes/{filename_lower}")
}

fn compression_for_role(role: &str) -> &'static str {
    match role {
        "normal" | "specular" => "BC5_UNORM",
        // FO4's vanilla cubemaps are uncompressed 32bpp (45/72).
        "cubemap" => "R8G8B8A8_UNORM",
        _ => "BC7_UNORM",
    }
}

fn fallback_role(role: &str) -> Option<&'static str> {
    match role {
        "lighting" => Some("glow"),
        "reflectivity" => Some("specular"),
        "roughness" | "metallic" => Some("specular"),
        "specular" => Some("reflectivity"),
        _ => None,
    }
}

/// None when the target game has no slot for the role.
fn output_role(
    src_role: &str,
    source_game: &str,
    target_game: &str,
    target_suffixes: &'static [(&'static str, &'static str)],
) -> Option<&'static str> {
    // fo76 -> fo4: the bundle path merges reflectivity/lighting; this is the fallback for partial sets.
    if source_game == "fo76" && target_game == "fo4" {
        if src_role == "reflectivity" || src_role == "lighting" {
            return Some("specular");
        }
    }

    if let Some((role, _)) = target_suffixes.iter().find(|(r, _)| *r == src_role) {
        return Some(role);
    }

    let alt = fallback_role(src_role)?;
    target_suffixes
        .iter()
        .find(|(r, _)| *r == alt)
        .map(|(r, _)| *r)
}

/// Returns the filename unchanged if no source suffix is recognised.
fn convert_filename(
    filename: &str,
    source_suffixes: &'static [(&'static str, &'static str)],
    target_suffixes: &'static [(&'static str, &'static str)],
) -> String {
    let path = Path::new(filename);
    let stem = match path.file_stem().and_then(|s| s.to_str()) {
        Some(s) => s,
        None => return filename.to_owned(),
    };
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| format!(".{e}"))
        .unwrap_or_default();
    let lower = stem.to_ascii_lowercase();

    let Some((role, src_sfx)) = source_suffixes.iter().find(|(_, s)| lower.ends_with(*s)) else {
        return filename.to_owned();
    };

    let target_sfx = target_suffixes
        .iter()
        .find(|(r, _)| *r == *role)
        .map(|(_, s)| *s)
        .or_else(|| {
            fallback_role(role).and_then(|alt| {
                target_suffixes
                    .iter()
                    .find(|(r, _)| *r == alt)
                    .map(|(_, s)| *s)
            })
        });

    let Some(tsuffix) = target_sfx else {
        return filename.to_owned();
    };

    let sfx_lower = src_sfx.to_ascii_lowercase();
    let idx = lower.rfind(&sfx_lower).unwrap_or(lower.len());
    format!("{}{}{}", &stem[..idx], tsuffix, ext)
}

pub struct TextureGroup {
    pub files: Vec<(PathBuf, String)>, // (abs_source_path, role)
}

#[derive(Clone)]
pub(crate) struct TextureEntry {
    pub(crate) source_path: String,
    pub(crate) output_subpath: Option<String>,
}

pub fn group_textures(
    texture_paths: &[String],
    source_dir: &Path,
    source_suffixes: &'static [(&'static str, &'static str)],
    source_game: &str,
) -> Vec<TextureGroup> {
    let mut map: HashMap<String, Vec<(PathBuf, String)>> = HashMap::new();

    for rel in texture_paths {
        let abs = {
            let p = Path::new(rel.as_str());
            if p.is_absolute() {
                p.to_path_buf()
            } else {
                source_dir.join(p)
            }
        };
        let filename = abs
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(rel.as_str());
        let stem = Path::new(filename)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or(filename);

        let role = detect_role_for_source(stem, source_suffixes, source_game)
            .map(|role| if is_legacy_misnamed_diffuse(&abs, role, source_game) { "diffuse" } else { role })
            .map(|role| if role == "envmask" && SKYRIM_GLOW_MAPS_NAMED_AS_MASKS.contains(&texture_group_rel_key(&abs).as_str()) { "glow" } else { role })
            .unwrap_or("unknown")
            .to_owned();

        let base = if role != "unknown" {
            role_stem_base(stem, &role, source_suffixes, source_game)
        } else {
            stem.to_ascii_lowercase()
        };
        let base = texture_group_base_alias(&abs, &base, &role, source_game);

        map.entry(base).or_default().push((abs, role));
    }

    add_implicit_fo76_bundle_siblings(&mut map, source_suffixes, source_game);
    add_implicit_fo76_glow_siblings(&mut map, source_suffixes);

    map.into_values()
        .map(|files| TextureGroup { files })
        .collect()
}

fn suffix_for_role(
    suffixes: &'static [(&'static str, &'static str)],
    role: &str,
) -> Option<&'static str> {
    suffixes
        .iter()
        .find(|(candidate, _)| *candidate == role)
        .map(|(_, suffix)| *suffix)
}

fn sibling_path_with_suffix(path: &Path, from_suffix: &str, to_suffix: &str) -> Option<PathBuf> {
    let stem = path.file_stem()?.to_str()?;
    let ext = path
        .extension()
        .and_then(|value| value.to_str())
        .map(|value| format!(".{value}"))
        .unwrap_or_default();
    let lower = stem.to_ascii_lowercase();
    let suffix_lower = from_suffix.to_ascii_lowercase();
    let idx = lower.rfind(&suffix_lower)?;
    let sibling_name = format!("{}{}{}", &stem[..idx], to_suffix, ext);
    Some(path.with_file_name(sibling_name))
}

fn path_with_role_suffix(path: &Path, from_suffix: &str, to_suffix: &str) -> Option<PathBuf> {
    let stem = path.file_stem()?.to_str()?;
    let ext = path
        .extension()
        .and_then(|value| value.to_str())
        .map(|value| format!(".{value}"))
        .unwrap_or_default();
    if from_suffix.is_empty() {
        return Some(path.with_file_name(format!("{stem}{to_suffix}{ext}")));
    }
    let lower = stem.to_ascii_lowercase();
    let suffix_lower = from_suffix.to_ascii_lowercase();
    let idx = lower.rfind(&suffix_lower)?;
    Some(path.with_file_name(format!("{}{}{}", &stem[..idx], to_suffix, ext)))
}

fn actual_role_suffix(
    path: &Path,
    role: &str,
    source_suffixes: &'static [(&'static str, &'static str)],
    source_game: &str,
) -> Option<&'static str> {
    let configured = suffix_for_role(source_suffixes, role)?;
    if supports_bare_diffuse(source_game) && role == "diffuse" {
        let stem = path.file_stem()?.to_str()?.to_ascii_lowercase();
        if !stem.ends_with(configured) {
            return Some("");
        }
    }
    Some(configured)
}

fn bundle_sibling_candidates(
    source_path: &Path,
    source_role: &str,
    target_role: &str,
    source_suffixes: &'static [(&'static str, &'static str)],
    source_game: &str,
) -> Vec<PathBuf> {
    let Some(from_suffix) =
        actual_role_suffix(source_path, source_role, source_suffixes, source_game)
    else {
        return Vec::new();
    };
    let Some(target_suffix) = suffix_for_role(source_suffixes, target_role) else {
        return Vec::new();
    };
    let mut candidates = Vec::new();
    if let Some(path) = path_with_role_suffix(source_path, from_suffix, target_suffix) {
        candidates.push(path);
    }
    if source_game.eq_ignore_ascii_case("fo76") && target_role == "diffuse" {
        if let Some(path) = path_with_role_suffix(source_path, from_suffix, "") {
            if !candidates.iter().any(|candidate| candidate == &path) {
                candidates.push(path);
            }
        }
    }
    candidates
}

fn add_implicit_fo76_glow_siblings(
    groups: &mut HashMap<String, Vec<(PathBuf, String)>>,
    source_suffixes: &'static [(&'static str, &'static str)],
) {
    let Some(lighting_suffix) = suffix_for_role(source_suffixes, "lighting") else {
        return;
    };
    let Some(glow_suffix) = suffix_for_role(source_suffixes, "glow") else {
        return;
    };

    for files in groups.values_mut() {
        if files.iter().any(|(_, role)| role == "glow") {
            continue;
        }
        let Some(lighting_path) = files
            .iter()
            .find(|(_, role)| role == "lighting")
            .map(|(path, _)| path.clone())
        else {
            continue;
        };
        let Some(glow_path) =
            sibling_path_with_suffix(&lighting_path, lighting_suffix, glow_suffix)
        else {
            continue;
        };
        if source_vfs::is_file(&glow_path) {
            files.push((glow_path, "glow".to_owned()));
        }
    }
}

fn add_implicit_fo76_bundle_siblings(
    groups: &mut HashMap<String, Vec<(PathBuf, String)>>,
    source_suffixes: &'static [(&'static str, &'static str)],
    source_game: &str,
) {
    let Some(diffuse_suffix) = suffix_for_role(source_suffixes, "diffuse") else {
        return;
    };
    let Some(reflectivity_suffix) = suffix_for_role(source_suffixes, "reflectivity") else {
        return;
    };
    let Some(lighting_suffix) = suffix_for_role(source_suffixes, "lighting") else {
        return;
    };
    let bundle_roles = [
        ("diffuse", diffuse_suffix),
        ("reflectivity", reflectivity_suffix),
        ("lighting", lighting_suffix),
    ];

    // One group per file, else both write its derived `_d`/`_s`/`_g`. Sorted keys put a stem's own
    // group ahead of its `__bare`/`_lashes` aliases, so `x_r` joins `x_d`, not the bare `x.dds`.
    let path_key = |path: &Path| path.to_string_lossy().replace('\\', "/").to_ascii_lowercase();
    let mut seen_paths: HashSet<String> =
        groups.values().flatten().map(|(path, _)| path_key(path)).collect();
    let mut keys: Vec<String> = groups.keys().cloned().collect();
    keys.sort();

    for key in keys {
        let files = groups.get_mut(&key).expect("key taken from this map");
        if !files.iter().any(|(_, role)| {
            bundle_roles
                .iter()
                .any(|(bundle_role, _)| role == bundle_role)
        }) {
            continue;
        }

        for (source_path, source_role) in files.clone() {
            if !bundle_roles.iter().any(|(role, _)| source_role == *role) {
                continue;
            }

            for (target_role, _) in bundle_roles {
                if files.iter().any(|(_, role)| role == target_role) {
                    continue;
                }
                for sibling_path in bundle_sibling_candidates(
                    &source_path,
                    &source_role,
                    target_role,
                    source_suffixes,
                    source_game,
                ) {
                    if !source_vfs::is_file(&sibling_path) {
                        continue;
                    }
                    if seen_paths.insert(path_key(&sibling_path)) {
                        files.push((sibling_path, target_role.to_owned()));
                        break;
                    }
                }
            }
        }
    }
}

pub(crate) fn bucket_textures_by_output_subdir(
    texture_entries: &[TextureEntry],
    source_dir: &Path,
) -> BTreeMap<String, Vec<String>> {
    let mut buckets: BTreeMap<String, Vec<String>> = BTreeMap::new();
    // Data paths are case-insensitive: `Effects` and `effects` are one folder, else both write its files.
    let mut spelling: HashMap<String, String> = HashMap::new();
    // One source per output file: a user mod's own copy (outside the base extract) over the base game's.
    let mut owner: HashMap<String, usize> = HashMap::new();
    let from_base = |path: &str| Path::new(path).starts_with(source_dir);
    for texture in texture_entries {
        let subdir = texture_output_subdir_for_entry(texture, source_dir);
        let subdir = spelling.entry(subdir.to_ascii_lowercase()).or_insert(subdir).clone();
        let name = Path::new(&texture.source_path).file_name().map(|name| name.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
        let key = format!("{}/{name}", subdir.to_ascii_lowercase());
        let files = buckets.entry(subdir).or_default();
        match owner.get(&key) {
            Some(index) if from_base(&texture.source_path) || !from_base(&files[*index]) => {}
            Some(index) => files[*index] = texture.source_path.clone(),
            None => {
                owner.insert(key, files.len());
                files.push(texture.source_path.clone());
            }
        }
    }
    buckets
}

fn texture_output_subdir_for_entry(entry: &TextureEntry, source_dir: &Path) -> String {
    if let Some(output_subpath) = entry.output_subpath.as_deref() {
        return texture_output_subdir_from_data_subpath(output_subpath);
    }
    texture_output_subdir(&entry.source_path, source_dir)
}

fn texture_output_subdir_from_data_subpath(output_subpath: &str) -> String {
    let rel = output_subpath
        .trim()
        .replace('\\', "/")
        .trim_matches('/')
        .to_owned();
    let lower = rel.to_ascii_lowercase();
    let without_root = if lower.starts_with("data/textures/") {
        &rel[14..]
    } else if lower.starts_with("textures/") {
        &rel[9..]
    } else if lower.starts_with("data/") {
        &rel[5..]
    } else {
        rel.as_str()
    };
    without_root
        .rsplit_once('/')
        .map(|(parent, _)| parent.trim_matches('/').to_owned())
        .unwrap_or_default()
}

fn texture_output_subdir(texture_path: &str, source_dir: &Path) -> String {
    let rel = texture_relative_to_textures_root(texture_path, source_dir);
    rel.rsplit_once('/')
        .map(|(parent, _)| parent.trim_matches('/').to_owned())
        .unwrap_or_default()
}

pub(crate) fn texture_relative_to_textures_root(texture_path: &str, source_dir: &Path) -> String {
    let clean = texture_path
        .trim()
        .replace('\\', "/")
        .trim_matches('/')
        .to_owned();
    if clean.is_empty() {
        return clean;
    }

    let source_root = source_dir
        .to_string_lossy()
        .replace('\\', "/")
        .trim_end_matches('/')
        .to_owned();
    if !source_root.is_empty() {
        let source_prefix = format!("{source_root}/");
        if let Some(rest) = strip_prefix_ignore_ascii_case(&clean, &source_prefix) {
            return strip_texture_root_and_profile(rest);
        }
    }

    if let Some(rest) = after_path_segment_ignore_ascii_case(&clean, "textures") {
        return strip_known_profile_component(rest);
    }

    if is_absolute_path_like(&clean) {
        return clean
            .rsplit('/')
            .next()
            .unwrap_or(clean.as_str())
            .to_owned();
    }

    strip_texture_root_and_profile(&clean)
}

fn strip_texture_root_and_profile(path: &str) -> String {
    let rel = path.trim_matches('/');
    let lower = rel.to_ascii_lowercase();
    let without_root = if lower.starts_with("data/textures/") {
        &rel[14..]
    } else if lower.starts_with("textures/") {
        &rel[9..]
    } else if lower.starts_with("data/") {
        &rel[5..]
    } else {
        rel
    };
    strip_known_profile_component(without_root)
}

fn strip_known_profile_component(path: &str) -> String {
    let rel = path.trim_matches('/');
    let Some((first, rest)) = rel.split_once('/') else {
        return rel.to_owned();
    };
    if mk_core::asset_path::is_known_asset_prefix(first) {
        rest.to_owned()
    } else {
        rel.to_owned()
    }
}

fn strip_prefix_ignore_ascii_case<'a>(value: &'a str, prefix: &str) -> Option<&'a str> {
    crate::ascii_case::strip_prefix_ignore_ascii_case(value, prefix)
}

fn after_path_segment_ignore_ascii_case<'a>(path: &'a str, segment: &str) -> Option<&'a str> {
    let mut offset = 0usize;
    for part in path.split('/') {
        let next_offset = offset + part.len() + 1;
        if part.eq_ignore_ascii_case(segment) {
            return Some(path.get(next_offset..).unwrap_or_default());
        }
        offset = next_offset;
    }
    None
}

fn is_absolute_path_like(path: &str) -> bool {
    path.starts_with('/')
        || path.starts_with("//")
        || path.as_bytes().get(1).is_some_and(|value| *value == b':')
}

fn rel_to_pathbuf(rel: &str) -> PathBuf {
    rel.split('/')
        .filter(|component| !component.is_empty())
        .collect()
}

pub(crate) const MATTE_FO76_GLOSS_MULTIPLIER: f32 = 0.33;
const MATTE_FO76_LIGHTING_TEXTURES: &[&str] = &[
    "architecture/unique/bridge01/bridgeconcrete01details_l.dds",
    "interiors/vault/vltconduitsvents01_l.dds",
    "interiors/vault/vltutilpipes01_l.dds",
    "landscape/roads/roadrailings01_l.dds",
    "landscape/rocks/rockcliff76_l.dds",
];

/// Skyrim models read these as glow or effect maps, so they ship like one instead of folding into `_s` as an env mask.
/// shortcut: a fixed list, until textures carry the slot that reads them. `modkit archive missing-textures` names new ones.
const SKYRIM_GLOW_MAPS_NAMED_AS_MASKS: &[&str] = &[
    "architecture/farmhouse/farmwindowinterior01_m.dds",
    "architecture/winterhold/winterholdwindow02_em.dds",
    "dlc01/soulcairn/sc_chest01glow_m.dds",
    "dlc01/soulcairn/sccrater1_m.dds",
    "white_em.dds",
];

fn texture_group_rel_key(path: &Path) -> String {
    texture_relative_to_textures_root(&path.to_string_lossy(), Path::new(""))
        .replace('\\', "/")
        .to_ascii_lowercase()
}

fn conversion_params_for_group(
    group: &TextureGroup,
    source_game: &str,
    target_game: &str,
    params: TextureConversionParamsPayload,
) -> TextureConversionParamsPayload {
    if !source_game.eq_ignore_ascii_case("fo76") || !target_game.eq_ignore_ascii_case("fo4") {
        return params;
    }

    let has_matte_lighting = group.files.iter().any(|(path, role)| {
        role == "lighting"
            && MATTE_FO76_LIGHTING_TEXTURES.contains(&texture_group_rel_key(path).as_str())
    });
    if !has_matte_lighting {
        return params;
    }

    let mut adjusted = params;
    adjusted.gloss_multiplier = adjusted.gloss_multiplier.min(MATTE_FO76_GLOSS_MULTIPLIER);
    adjusted
}

/// FNV/FO3/Oblivion/Skyrim sources synthesize FO4's `_s` from the normal's alpha plus an optional
/// `_m`/`_em` env mask. FO4 has no env-mask slot, so the mask folds into `_s.R` and gets no output.
pub(crate) fn is_gamebryo_spec_source(source_game: &str, target_game: &str) -> bool {
    target_game.eq_ignore_ascii_case("fo4")
        && matches!(
            source_game.to_ascii_lowercase().as_str(),
            "fnv" | "fo3" | "oblivion" | "skyrim" | "skyrimse"
        )
}

#[allow(clippy::too_many_arguments)]
pub fn build_request(
    group: &TextureGroup,
    output_dir: &Path,
    source_game: &str,
    target_game: &str,
    source_suffixes: &'static [(&'static str, &'static str)],
    target_suffixes: &'static [(&'static str, &'static str)],
    format_overrides: &HashMap<String, String>,
    params: TextureConversionParamsPayload,
    use_gpu: bool,
    gpu_min_pixels: u32,
) -> Option<TextureSetPathRequest> {
    let params = conversion_params_for_group(group, source_game, target_game, params);
    let roles: HashSet<&str> = group.files.iter().map(|(_, r)| r.as_str()).collect();

    let is_fo76_fo4_spec_pair = source_game == "fo76"
        && target_game == "fo4"
        && roles.contains("reflectivity")
        && roles.contains("lighting");
    let is_fo76_fo4_bundle = is_fo76_fo4_spec_pair && roles.contains("diffuse");
    // A `_l` with no `_r` reaches neither the bundle nor the spec/gloss remix,
    // yet the BGSM downgrade still binds it as the glow map.
    let is_fo76_fo4_lone_lighting = source_game == "fo76"
        && target_game == "fo4"
        && roles.contains("lighting")
        && !roles.contains("reflectivity")
        && !roles.contains("glow");

    let mut inputs: Vec<TexturePathInput> = Vec::new();
    let mut outputs: Vec<TexturePathOutput> = Vec::new();
    let mut seen_out: HashSet<(String, String)> = HashSet::new();

    for (abs_path, role) in &group.files {
        if role == "unknown" || !source_vfs::is_file(&abs_path) {
            continue;
        }

        inputs.push(TexturePathInput {
            role: role.clone(),
            path: abs_path.clone(),
        });

        // FO76 reflectivity+lighting pairs merge into one FO4 spec/gloss map, so they get no output of their own.
        if is_fo76_fo4_spec_pair && (role == "reflectivity" || role == "lighting") {
            continue;
        }

        let out_role = if is_fo76_fo4_lone_lighting && role == "lighting" {
            "glow"
        } else {
            match output_role(role, source_game, target_game, target_suffixes) {
                Some(r) => r,
                None => continue,
            }
        };

        let filename = abs_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(role.as_str());
        let out_name = convert_filename(filename, source_suffixes, target_suffixes);

        let key = (out_role.to_owned(), out_name.clone());
        if seen_out.contains(&key) {
            continue;
        }
        seen_out.insert(key);

        let fmt = format_overrides
            .get(filename)
            .map(String::as_str)
            .unwrap_or_else(|| compression_for_role(out_role))
            .to_owned();

        outputs.push(TexturePathOutput {
            role: out_role.to_owned(),
            path: output_dir.join(&out_name),
            format: fmt,
        });
    }

    if is_gamebryo_spec_source(source_game, target_game)
        && let Some((normal_path, _)) = group.files.iter().find(|(_, r)| r == "normal")
        && source_vfs::is_file(&normal_path)
        && let Some(filename) = normal_path.file_name().and_then(|n| n.to_str())
    {
        let normal_sfx = suffix_for_role(source_suffixes, "normal").unwrap_or("_n");
        let spec_sfx = suffix_for_role(target_suffixes, "specular").unwrap_or("_s");
        if let Some(spec_name) = path_with_role_suffix(Path::new(filename), normal_sfx, spec_sfx)
            .and_then(|p| p.file_name().and_then(|n| n.to_str()).map(str::to_owned))
        {
            let key = ("specular".to_owned(), spec_name.clone());
            if !seen_out.contains(&key) {
                seen_out.insert(key);
                let fmt = format_overrides
                    .get(filename)
                    .map(String::as_str)
                    .unwrap_or_else(|| compression_for_role("specular"))
                    .to_owned();
                outputs.push(TexturePathOutput {
                    role: "specular".to_owned(),
                    path: output_dir.join(&spec_name),
                    format: fmt,
                });
            }
        }
    }

    // fo76 -> fo4: add the merged specular output whenever _r + _l exist, even without a diffuse.
    if is_fo76_fo4_spec_pair {
        if let Some((refl_path, _)) = group.files.iter().find(|(_, r)| r == "reflectivity") {
            if let Some(filename) = refl_path.file_name().and_then(|n| n.to_str()) {
                let spec_name = convert_filename(filename, source_suffixes, target_suffixes);
                let key = ("specular".to_owned(), spec_name.clone());
                if !seen_out.contains(&key) {
                    seen_out.insert(key);
                    let fmt = format_overrides
                        .get(filename)
                        .map(String::as_str)
                        .unwrap_or_else(|| compression_for_role("specular"))
                        .to_owned();
                    outputs.push(TexturePathOutput {
                        role: "specular".to_owned(),
                        path: output_dir.join(&spec_name),
                        format: fmt,
                    });
                }
            }
        }

        // Full diffuse bundles also synthesize glow from lighting; _r/_l-only utility pairs need just
        // the spec/gloss _s output.
        if is_fo76_fo4_bundle
            && let Some((light_path, _)) = group.files.iter().find(|(_, r)| r == "lighting")
        {
            if let Some(filename) = light_path.file_name().and_then(|n| n.to_str()) {
                let glow_name = {
                    let glow_sfx = target_suffixes
                        .iter()
                        .find(|(r, _)| *r == "glow")
                        .map(|(_, s)| *s)
                        .unwrap_or("_g");
                    let src_sfx = source_suffixes
                        .iter()
                        .find(|(r, _)| *r == "lighting")
                        .map(|(_, s)| *s)
                        .unwrap_or("_l");
                    let stem = Path::new(filename)
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or(filename);
                    let ext = Path::new(filename)
                        .extension()
                        .and_then(|e| e.to_str())
                        .map(|e| format!(".{e}"))
                        .unwrap_or_default();
                    let lower = stem.to_ascii_lowercase();
                    let sfx_lower = src_sfx.to_ascii_lowercase();
                    let idx = lower.rfind(&sfx_lower).unwrap_or(lower.len());
                    format!("{}{}{}", &stem[..idx], glow_sfx, ext)
                };
                let key = ("glow".to_owned(), glow_name.clone());
                if !seen_out.contains(&key) {
                    seen_out.insert(key);
                    let fmt = format_overrides
                        .get(filename)
                        .map(String::as_str)
                        .unwrap_or_else(|| compression_for_role("glow"))
                        .to_owned();
                    outputs.push(TexturePathOutput {
                        role: "glow".to_owned(),
                        path: output_dir.join(&glow_name),
                        format: fmt,
                    });
                }
            }
        }
    }

    if inputs.is_empty() || outputs.is_empty() {
        return None;
    }

    Some(TextureSetPathRequest {
        source_game: source_game.to_owned(),
        target_game: target_game.to_owned(),
        inputs,
        outputs,
        params,
        use_gpu,
        gpu_min_pixels,
        // One rayon worker per texture group, so each image compresses single-threaded: DirectXTex's per-image threads would
        // nest in the pool and oversubscribe the CPU.
        parallel_compression: false,
    })
}

pub(crate) struct TextureWorkItem {
    pub(crate) group: TextureGroup,
    pub(crate) output_dir: PathBuf,
}

pub(crate) fn enumerate_source_textures(source_extracted: &Path) -> Vec<String> {
    let mut out = Vec::new();
    collect_dds_files(&source_extracted.join("Textures"), &mut out);
    out.sort();
    out
}

fn collect_dds_files(dir: &Path, out: &mut Vec<String>) {
    let Ok(entries) = source_vfs::read_dir(dir) else {
        return;
    };
    for path in entries {
        if source_vfs::is_dir(&path) {
            collect_dds_files(&path, out);
        } else if path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("dds"))
            .unwrap_or(false)
        {
            out.push(path.to_string_lossy().replace('\\', "/"));
        }
    }
}

pub(crate) fn parse_texture_entries(value: Option<&serde_json::Value>) -> Vec<TextureEntry> {
    let Some(arr) = value.and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|item| {
            if let Some(path) = item.as_str() {
                return Some(TextureEntry {
                    source_path: path.to_owned(),
                    output_subpath: None,
                });
            }
            let obj = item.as_object()?;
            let source_path = obj
                .get("source_path")
                .and_then(|value| value.as_str())
                .filter(|value| !value.is_empty())?
                .to_owned();
            let output_subpath = obj
                .get("output_subpath")
                .and_then(|value| value.as_str())
                .filter(|value| !value.is_empty())
                .map(str::to_owned);
            Some(TextureEntry {
                source_path,
                output_subpath,
            })
        })
        .collect()
}

pub(crate) fn build_texture_work_items(
    buckets: &BTreeMap<String, Vec<String>>,
    source_dir: &Path,
    source_suffixes: &'static [(&'static str, &'static str)],
    source_game: &str,
    base_output_dir: &Path,
) -> Vec<TextureWorkItem> {
    let mut items = Vec::new();
    for (subdir, bucket) in buckets {
        let bucket_output_dir = if subdir.is_empty() {
            base_output_dir.to_path_buf()
        } else {
            base_output_dir.join(rel_to_pathbuf(subdir))
        };
        for group in group_textures(bucket, source_dir, source_suffixes, source_game) {
            items.push(TextureWorkItem {
                group,
                output_dir: bucket_output_dir.clone(),
            });
        }
    }
    items
}

pub(crate) fn output_exists_in_target(
    output_path: &Path,
    data_root: &Path,
    target_dirs: &[PathBuf],
) -> bool {
    if target_dirs.is_empty() {
        return false;
    }
    let Ok(rel) = output_path.strip_prefix(data_root) else {
        return false;
    };
    target_dirs.iter().any(|t| source_vfs::is_file(&t.join(rel)))
}

pub(crate) fn output_is_base_overwrite_allowed(
    output_path: &Path,
    data_root: &Path,
    prefixes: &[String],
) -> bool {
    if prefixes.is_empty() {
        return false;
    }
    let Ok(rel) = output_path.strip_prefix(data_root) else {
        return false;
    };
    let rel = rel.to_string_lossy();
    !crate::relocation::is_target_cubemap_path(&rel)
        && materials_native::convert::path_is_base_overwrite_allowed(&rel, prefixes)
}

pub(crate) fn output_overwrites_target(
    output_path: &Path,
    data_root: &Path,
    overwrite_paths: &std::collections::HashSet<String>,
) -> bool {
    !overwrite_paths.is_empty()
        && output_path.strip_prefix(data_root).is_ok_and(|rel| {
            !crate::relocation::is_target_cubemap_path(&rel.to_string_lossy())
                && overwrite_paths.contains(
                &rel.to_string_lossy()
                    .replace('\\', "/")
                    .to_ascii_lowercase(),
            )
        })
}

pub(crate) fn output_exists_in_target_game(
    output_path: &Path,
    data_root: &Path,
    target_dirs: &[PathBuf],
    target_assets: Option<&crate::target_assets::TargetAssetStore>,
) -> bool {
    if let Some(store) = target_assets
        && let Ok(relative) = output_path.strip_prefix(data_root)
        && store.has_asset(&relative.to_string_lossy())
    {
        return true;
    }
    output_exists_in_target(output_path, data_root, target_dirs)
}

/// A texture group is "base-owned" when the target game already ships it, so converting it would overwrite base-game textures.
/// Keyed on the diffuse output: if it exists in the target the whole set is skipped, including synthesized outputs the base lacks
/// (a per-group `all()` would convert the set when one synthesized output was new and clobber the colliding diffuse). Groups with no
/// diffuse fall back to "every output already exists in the target". `base_overwrite_prefixes` opts a kit out of the skip.
pub(crate) fn group_is_base_owned(
    outputs: &[TexturePathOutput],
    data_root: &Path,
    target_dirs: &[PathBuf],
    target_assets: Option<&crate::target_assets::TargetAssetStore>,
    base_overwrite_prefixes: &[String],
) -> bool {
    if target_dirs.is_empty() && target_assets.is_none() {
        return false;
    }
    if outputs.iter().any(|output| {
        output_is_base_overwrite_allowed(&output.path, data_root, base_overwrite_prefixes)
    }) {
        return false;
    }
    let exists =
        |output: &Path| output_exists_in_target_game(output, data_root, target_dirs, target_assets);
    let diffuse_in_target = outputs
        .iter()
        .find(|output| output.role == "diffuse")
        .is_some_and(|output| exists(&output.path));
    let all_in_target = outputs.iter().all(|output| exists(&output.path));
    diffuse_in_target || all_in_target
}

pub(crate) fn extract_f32(params: &serde_json::Value, key: &str, default: f32) -> f32 {
    params
        .get(key)
        .and_then(|v| v.as_f64())
        .map(|f| f as f32)
        .unwrap_or(default)
}

pub(crate) fn parse_conversion_workers(
    params: &serde_json::Value,
    fallback: Option<usize>,
) -> Option<usize> {
    params
        .get("conversion_workers")
        .and_then(|v| v.as_u64())
        .and_then(|workers| usize::try_from(workers).ok())
        .filter(|workers| *workers > 0)
        .or_else(|| fallback.filter(|workers| *workers > 0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use crate::phase::Phase;

    #[test]
    fn output_folders_differing_only_in_case_are_one_bucket() {
        let entry = |path: &str| TextureEntry { source_path: format!("x/{path}"), output_subpath: Some(path.into()) };
        let buckets = bucket_textures_by_output_subdir(
            &[entry("Textures/fnv/Effects/a.dds"), entry("textures/fnv/effects/b.dds")],
            Path::new("x"),
        );
        assert_eq!(buckets.len(), 1, "{buckets:?}");
    }

    #[test]
    fn a_user_mods_texture_replaces_the_base_copy_at_the_same_output() {
        let entry = |path: &str| TextureEntry { source_path: path.into(), output_subpath: Some("textures/fnv/effects/a.dds".into()) };
        let buckets = bucket_textures_by_output_subdir(&[entry("base/textures/effects/a.dds"), entry("mod/Textures/Effects/A.dds")], Path::new("base"));
        assert_eq!(buckets.into_values().collect::<Vec<_>>(), [vec!["mod/Textures/Effects/A.dds".to_string()]]);
    }

    #[test]
    fn fnv_group_with_normal_and_env_mask_declares_a_specular_output() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        std::fs::write(dir.join("crate01.dds"), b"d").unwrap();
        std::fs::write(dir.join("crate01_n.dds"), b"n").unwrap();
        std::fs::write(dir.join("crate01_m.dds"), b"m").unwrap();

        let paths = vec![
            dir.join("crate01.dds").to_string_lossy().to_string(),
            dir.join("crate01_n.dds").to_string_lossy().to_string(),
            dir.join("crate01_m.dds").to_string_lossy().to_string(),
        ];
        let groups = group_textures(&paths, dir, game_texture_suffixes("fnv"), "fnv");
        assert_eq!(groups.len(), 1, "all three files share one base");

        let out_dir = dir.join("out");
        let request = build_request(
            &groups[0],
            &out_dir,
            "fnv",
            "fo4",
            game_texture_suffixes("fnv"),
            game_texture_suffixes("fo4"),
            &HashMap::new(),
            TextureConversionParamsPayload::default(),
            false,
            0,
        )
        .expect("request built");

        let input_roles: HashSet<&str> = request.inputs.iter().map(|i| i.role.as_str()).collect();
        assert!(input_roles.contains("diffuse"));
        assert!(input_roles.contains("normal"));
        assert!(input_roles.contains("envmask"));

        let diffuse = request
            .outputs
            .iter()
            .find(|o| o.role == "diffuse")
            .expect("diffuse output declared");
        assert_eq!(
            diffuse.path.file_name().unwrap().to_str().unwrap(),
            "crate01.dds"
        );

        let specular = request
            .outputs
            .iter()
            .find(|o| o.role == "specular")
            .expect("specular output declared");
        assert_eq!(
            specular.path.file_name().unwrap().to_str().unwrap(),
            "crate01_s.dds"
        );
        assert_eq!(specular.format, "BC5_UNORM");

        assert!(
            !request.outputs.iter().any(|o| o.role == "envmask"),
            "env mask has no standalone output"
        );
    }

    #[test]
    fn fnv_flat_e_and_lone_m_are_diffuses_and_keep_their_names() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let rgba = vec![200u8; 16 * 16 * 4];
        for name in ["CraftsmanWindow_e.dds", "Starlet_M.dds", "crate01_m.dds", "crate01_n.dds"] {
            directxtex_native::write_dds_rgba_image(&dir.join(name), 16, 16, &rgba, "BC1_UNORM", true).unwrap();
        }
        let paths: Vec<String> = ["CraftsmanWindow_e.dds", "Starlet_M.dds", "crate01_m.dds", "crate01_n.dds"]
            .iter()
            .map(|name| dir.join(name).to_string_lossy().to_string())
            .collect();

        let groups = group_textures(&paths, dir, game_texture_suffixes("fnv"), "fnv");
        let role_of = |stem: &str| {
            groups
                .iter()
                .flat_map(|group| &group.files)
                .find(|(path, _)| path.file_stem().unwrap() == stem)
                .map(|(_, role)| role.clone())
                .unwrap()
        };
        assert_eq!(role_of("CraftsmanWindow_e"), "diffuse");
        assert_eq!(role_of("Starlet_M"), "diffuse");
        assert_eq!(role_of("crate01_m"), "envmask", "a mask beside its normal stays a mask");

        let group = groups.iter().find(|group| group.files.iter().any(|(path, _)| path.ends_with("CraftsmanWindow_e.dds"))).unwrap();
        let request = build_request(
            group,
            &dir.join("out"),
            "fnv",
            "fo4",
            game_texture_suffixes("fnv"),
            game_texture_suffixes("fo4"),
            &HashMap::new(),
            TextureConversionParamsPayload::default(),
            false,
            0,
        )
        .unwrap();
        assert_eq!(request.outputs[0].role, "diffuse");
        assert!(request.outputs[0].path.ends_with("CraftsmanWindow_e.dds"));
    }

    #[test]
    fn skyrim_glow_map_named_as_a_mask_keeps_its_own_file() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("textures/architecture/farmhouse");
        std::fs::create_dir_all(&dir).unwrap();
        let paths = ["farmwindowinterior01.dds", "farmwindowinterior01_m.dds", "farmwall01.dds", "farmwall01_m.dds"].map(|name| {
            std::fs::write(dir.join(name), b"d").unwrap();
            dir.join(name).to_string_lossy().to_string()
        });
        let groups = group_textures(&paths, tmp.path(), game_texture_suffixes("skyrimse"), "skyrimse");
        let role = |name: &str| groups.iter().flat_map(|group| &group.files).find(|(path, _)| path.ends_with(name)).map(|(_, role)| role.as_str());
        assert_eq!(role("farmwindowinterior01_m.dds"), Some("glow"));
        assert_eq!(role("farmwall01_m.dds"), Some("envmask"));
    }

    #[test]
    fn skyrim_group_without_env_mask_still_declares_a_specular_output() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        std::fs::write(dir.join("ebony.dds"), b"d").unwrap();
        std::fs::write(dir.join("ebony_n.dds"), b"n").unwrap();

        let paths = vec![
            dir.join("ebony.dds").to_string_lossy().to_string(),
            dir.join("ebony_n.dds").to_string_lossy().to_string(),
        ];
        let groups = group_textures(&paths, dir, game_texture_suffixes("skyrimse"), "skyrimse");
        let request = build_request(
            &groups[0],
            &dir.join("out"),
            "skyrimse",
            "fo4",
            game_texture_suffixes("skyrimse"),
            game_texture_suffixes("fo4"),
            &HashMap::new(),
            TextureConversionParamsPayload::default(),
            false,
            0,
        )
        .expect("request built");

        let specular = request
            .outputs
            .iter()
            .find(|o| o.role == "specular")
            .expect("specular output declared even with no env mask");
        assert_eq!(
            specular.path.file_name().unwrap().to_str().unwrap(),
            "ebony_s.dds"
        );
    }

    #[test]
    fn group_textures_groups_by_base_name_and_subdir() {
        let suffixes = game_texture_suffixes("fo76");
        let groups = group_textures(
            &[
                "Textures/armor_d.dds".to_owned(),
                "Textures/armor_r.dds".to_owned(),
                "Textures/armor_l.dds".to_owned(),
            ],
            Path::new("/nonexistent"),
            suffixes,
            "fo76",
        );
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].files.len(), 3);

        let suffixes = game_texture_suffixes("fo4");
        let groups = group_textures(
            &[
                "Textures/weapon_d.dds".to_owned(),
                "Textures/armor_d.dds".to_owned(),
            ],
            Path::new("/nonexistent"),
            suffixes,
            "fo4",
        );
        assert_eq!(groups.len(), 2);

        let groups = group_textures(
            &["Textures/pent.dds".to_owned(), "Textures/pent_n.dds".to_owned(), "Textures/pent_s.dds".to_owned()],
            Path::new("/nonexistent"),
            game_texture_suffixes("fnv"),
            "fnv",
        );
        assert_eq!(groups.len(), 1);
        assert!(groups[0].files.iter().any(|(path, role)| path.ends_with("pent_s.dds") && role == "specular"));

        let mut buckets: BTreeMap<String, Vec<String>> = BTreeMap::new();
        buckets.insert(
            "Architecture".to_owned(),
            vec!["Textures/Architecture/foo_d.dds".to_owned()],
        );
        buckets.insert(
            "Clutter".to_owned(),
            vec!["Textures/Clutter/foo_d.dds".to_owned()],
        );
        let suffixes = game_texture_suffixes("fo4");
        let base = Path::new("/mod/data/Textures");
        let items = build_texture_work_items(&buckets, Path::new(""), suffixes, "fo4", base);
        assert_eq!(items.len(), 2);
        let dirs: HashSet<PathBuf> = items.iter().map(|i| i.output_dir.clone()).collect();
        assert!(dirs.contains(&base.join("Architecture")));
        assert!(dirs.contains(&base.join("Clutter")));
    }

    #[test]
    fn group_textures_adds_existing_fo76_sibling_bundles() {
        let tmp = std::env::temp_dir().join("group_textures_fo76_implicit_glow");
        let textures_dir = tmp.join("Textures");
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&textures_dir).unwrap();
        for name in ["armor_d.dds", "armor_r.dds", "armor_l.dds", "armor_g.dds"] {
            std::fs::write(textures_dir.join(name), b"dds").unwrap();
        }

        let suffixes = game_texture_suffixes("fo76");
        let groups = group_textures(
            &[
                textures_dir
                    .join("armor_d.dds")
                    .to_string_lossy()
                    .to_string(),
                textures_dir
                    .join("armor_r.dds")
                    .to_string_lossy()
                    .to_string(),
                textures_dir
                    .join("armor_l.dds")
                    .to_string_lossy()
                    .to_string(),
            ],
            &tmp,
            suffixes,
            "fo76",
        );

        assert_eq!(groups.len(), 1);
        let roles: HashSet<&str> = groups[0]
            .files
            .iter()
            .map(|(_, role)| role.as_str())
            .collect();
        assert_eq!(
            roles,
            HashSet::from(["diffuse", "reflectivity", "lighting", "glow"])
        );
        let _ = std::fs::remove_dir_all(&tmp);

        let tmp = std::env::temp_dir().join("group_textures_fo76_implicit_bundle");
        let textures_dir = tmp.join("Textures");
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&textures_dir).unwrap();
        for name in ["rock_d.dds", "rock_r.dds", "rock_l.dds"] {
            std::fs::write(textures_dir.join(name), b"dds").unwrap();
        }

        let suffixes = game_texture_suffixes("fo76");
        let groups = group_textures(
            &[textures_dir
                .join("rock_r.dds")
                .to_string_lossy()
                .to_string()],
            &tmp,
            suffixes,
            "fo76",
        );

        assert_eq!(groups.len(), 1);
        let roles: HashSet<&str> = groups[0]
            .files
            .iter()
            .map(|(_, role)| role.as_str())
            .collect();
        assert_eq!(
            roles,
            HashSet::from(["diffuse", "reflectivity", "lighting"])
        );
        let _ = std::fs::remove_dir_all(&tmp);

        let tmp = std::env::temp_dir().join("group_textures_fo76_bare_diffuse_bundle");
        let textures_dir = tmp.join("Textures");
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&textures_dir).unwrap();
        for name in ["woodcratedynamite.dds", "woodcratedynamite_r.dds"] {
            std::fs::write(textures_dir.join(name), b"dds").unwrap();
        }

        let suffixes = game_texture_suffixes("fo76");
        let groups = group_textures(
            &[textures_dir
                .join("woodcratedynamite_r.dds")
                .to_string_lossy()
                .to_string()],
            &tmp,
            suffixes,
            "fo76",
        );

        assert_eq!(groups.len(), 1);
        assert!(groups[0].files.iter().any(|(path, role)| {
            role == "diffuse"
                && path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.eq_ignore_ascii_case("woodcratedynamite.dds"))
        }));
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn fnv_bare_diffuse_and_d_sibling_group_apart() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        for name in ["wall.dds", "wall_d.dds"] {
            std::fs::write(dir.join(name), b"dds").unwrap();
        }
        let paths: Vec<String> = ["wall.dds", "wall_d.dds"].iter().map(|n| dir.join(n).to_string_lossy().to_string()).collect();
        let groups = group_textures(&paths, dir, game_texture_suffixes("fnv"), "fnv");
        assert_eq!(groups.len(), 2);
        assert!(groups.iter().all(|group| group.files.len() == 1));
    }

    #[test]
    fn fo76_bundle_siblings_have_one_owner_so_every_output_has_one_producer() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let sets: [(&str, &[&str]); 3] = [
            ("effects", &["smokeburstpuffanim", "smokeburstpuffanim_d", "smokeburstpuffanim_n", "smokeburstpuffanim_r", "smokeburstpuffanim_l"]),
            ("actors/character/eyes", &["eyebrown", "eyebrown_d", "eyebrown_n", "eyebrown_r", "eyebrown_l", "eyebro_n", "eyebro_r", "eyebro_l"]),
            ("lod/generated/texturearrays/alphatested", &["alphatested_25", "alphatested_25_d", "alphatested_25_n", "alphatested_25_r", "alphatested_25_l"]),
        ];
        for (dir, stems) in sets {
            std::fs::create_dir_all(root.join("Textures").join(dir)).unwrap();
            for stem in stems {
                std::fs::write(root.join("Textures").join(dir).join(format!("{stem}.dds")), b"dds").unwrap();
            }
        }
        let listed = [
            "effects/smokeburstpuffanim.dds",
            "effects/smokeburstpuffanim_d.dds",
            "effects/smokeburstpuffanim_n.dds",
            "actors/character/eyes/eyebrown.dds",
            "actors/character/eyes/eyebrown_d.dds",
            "actors/character/eyes/eyebrown_n.dds",
            "actors/character/eyes/eyebrown_r.dds",
            "actors/character/eyes/eyebrown_l.dds",
            "actors/character/eyes/eyebro_n.dds",
            "actors/character/eyes/eyebro_r.dds",
            "actors/character/eyes/eyebro_l.dds",
            "lod/generated/texturearrays/alphatested/alphatested_25.dds",
            "lod/generated/texturearrays/alphatested/alphatested_25_d.dds",
            "lod/generated/texturearrays/alphatested/alphatested_25_n.dds",
            "lod/generated/texturearrays/alphatested/alphatested_25_r.dds",
            "lod/generated/texturearrays/alphatested/alphatested_25_l.dds",
        ];
        let entries: Vec<TextureEntry> = listed
            .iter()
            .map(|rel| TextureEntry { source_path: format!("{}/Textures/{rel}", root.display()), output_subpath: None })
            .collect();
        let buckets = bucket_textures_by_output_subdir(&entries, root);
        let source_suffixes = game_texture_suffixes("fo76");
        let output_dir = root.join("out").join("Textures");
        let items = build_texture_work_items(&buckets, root, source_suffixes, "fo76", &output_dir);

        let name = |path: &Path| path.file_name().unwrap().to_string_lossy().to_ascii_lowercase();
        let mut producers: HashMap<String, usize> = HashMap::new();
        let mut owner_of: HashMap<String, Vec<String>> = HashMap::new();
        for item in &items {
            let members: Vec<String> = item.group.files.iter().map(|(path, _)| name(path)).collect();
            for member in &members {
                assert!(owner_of.insert(member.clone(), members.clone()).is_none(), "{member} is in two groups");
            }
            let request = build_request(
                &item.group,
                &item.output_dir,
                "fo76",
                "fo4",
                source_suffixes,
                game_texture_suffixes("fo4"),
                &HashMap::new(),
                TextureConversionParamsPayload::default(),
                false,
                0,
            )
            .unwrap();
            for output in &request.outputs {
                let key = output.path.to_string_lossy().replace('\\', "/").to_ascii_lowercase();
                *producers.entry(key).or_default() += 1;
            }
        }
        let doubled: Vec<_> = producers.iter().filter(|(_, count)| **count > 1).collect();
        assert!(doubled.is_empty(), "outputs with two producers: {doubled:?}");

        for stem in ["smokeburstpuffanim", "alphatested_25"] {
            assert!(owner_of[&format!("{stem}_r.dds")].contains(&format!("{stem}_d.dds")));
            assert_eq!(owner_of[&format!("{stem}.dds")], [format!("{stem}.dds")]);
        }
        assert!(owner_of["eyebrown_d.dds"].contains(&"eyebro_r.dds".to_owned()));
        assert!(!owner_of["eyebrown_r.dds"].iter().any(|member| member.starts_with("eyebrown_d") || member == "eyebrown.dds"));
    }

    #[test]
    fn build_request_converts_fo76_reflectivity_lighting_without_diffuse_to_specular() {
        let tmp = std::env::temp_dir().join("build_request_fo76_rl_no_diffuse");
        let textures_dir = tmp.join("Textures").join("Effects");
        let output = tmp.join("out");
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&textures_dir).unwrap();
        std::fs::write(textures_dir.join("1_generic_lighting_dark_r.dds"), b"dds").unwrap();
        std::fs::write(textures_dir.join("1_generic_lighting_dark_l.dds"), b"dds").unwrap();

        let source_suffixes = game_texture_suffixes("fo76");
        let target_suffixes = game_texture_suffixes("fo4");
        let groups = group_textures(
            &[
                textures_dir
                    .join("1_generic_lighting_dark_r.dds")
                    .to_string_lossy()
                    .to_string(),
                textures_dir
                    .join("1_generic_lighting_dark_l.dds")
                    .to_string_lossy()
                    .to_string(),
            ],
            &tmp,
            source_suffixes,
            "fo76",
        );
        let request = build_request(
            &groups[0],
            &output,
            "fo76",
            "fo4",
            source_suffixes,
            target_suffixes,
            &HashMap::new(),
            TextureConversionParamsPayload::default(),
            false,
            0,
        )
        .expect("_r/_l pair without _d should build a conversion request");

        let specular_outputs: Vec<&TexturePathOutput> = request
            .outputs
            .iter()
            .filter(|output| output.role == "specular")
            .collect();
        assert_eq!(specular_outputs.len(), 1);
        assert!(
            specular_outputs[0]
                .path
                .ends_with("1_generic_lighting_dark_s.dds")
        );
        assert!(
            !request
                .outputs
                .iter()
                .any(|output| output.role == "specular"
                    && output.path.ends_with("1_generic_lighting_dark_g.dds"))
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn build_request_caps_reported_matte_fo76_gloss_multipliers() {
        let tmp = std::env::temp_dir().join("build_request_matte_fo76_gloss");
        let output = tmp.join("out");
        let _ = std::fs::remove_dir_all(&tmp);

        let source_suffixes = game_texture_suffixes("fo76");
        let target_suffixes = game_texture_suffixes("fo4");
        for lighting_rel in MATTE_FO76_LIGHTING_TEXTURES {
            let lighting_path = tmp
                .join("Textures")
                .join(lighting_rel.replace('/', std::path::MAIN_SEPARATOR_STR));
            let stem = lighting_path
                .file_stem()
                .and_then(|value| value.to_str())
                .unwrap()
                .strip_suffix("_l")
                .unwrap();
            let diffuse_path = lighting_path.with_file_name(format!("{stem}_d.dds"));
            let reflectivity_path = lighting_path.with_file_name(format!("{stem}_r.dds"));
            std::fs::create_dir_all(lighting_path.parent().unwrap()).unwrap();
            std::fs::write(&diffuse_path, b"dds").unwrap();
            std::fs::write(&reflectivity_path, b"dds").unwrap();
            std::fs::write(&lighting_path, b"dds").unwrap();

            let groups = group_textures(
                &[diffuse_path.to_string_lossy().to_string()],
                &tmp,
                source_suffixes,
                "fo76",
            );
            let request = build_request(
                &groups[0],
                &output,
                "fo76",
                "fo4",
                source_suffixes,
                target_suffixes,
                &HashMap::new(),
                TextureConversionParamsPayload::default(),
                false,
                0,
            )
            .expect("reported matte bundle should build a conversion request");

            assert!(
                (request.params.gloss_multiplier - MATTE_FO76_GLOSS_MULTIPLIER).abs()
                    < f32::EPSILON,
                "unexpected gloss multiplier for {lighting_rel}"
            );
        }
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn convert_textures_skip_existing_counts_existing_output() {
        use crate::phase::{PhaseCtx, PhaseReport};
        use crate::run::{RunConfig, RunError, RunParams, create_run};
        use crate::game::Game;
        use std::sync::atomic::AtomicBool;

        let tmp =
            std::env::temp_dir().join("convert_textures_skip_existing_counts_existing_output");
        let source = tmp.join("source");
        let output = tmp.join("mod");
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(source.join("Textures")).unwrap();
        std::fs::create_dir_all(output.join("data").join("Textures")).unwrap();
        std::fs::write(source.join("Textures").join("foo_d.dds"), b"not a dds").unwrap();
        std::fs::write(
            output.join("data").join("Textures").join("foo_d.dds"),
            b"existing",
        )
        .unwrap();

        let owned = create_run(RunParams {
            source: Game::Fo76,
            target: Game::Fo4,
            source_handle_id: 9999,
            target_handle_id: 9998,
            master_handle_ids: vec![],
            config: RunConfig {
                output_plugin_name: "Output.esp".into(),
                ..Default::default()
            },
        })
        .unwrap();

        let report = owned.with(|run| -> Result<PhaseReport, RunError> {
            let cancel = std::sync::Arc::new(AtomicBool::new(false));
            let params = serde_json::json!({
                "textures": [source.join("Textures").join("foo_d.dds").to_string_lossy()],
                "source_extracted": source.to_string_lossy(),
                "skip_existing": true
            });
            let mut ctx = PhaseCtx {
                run,
                mod_path: &output,
                source_extracted_dir: &source,
                target_extracted_dir: None,
                target_data_dir: None,
                params: &params,
                cancel: &cancel,
            };
            crate::phase::textures_v2::ConvertTexturesV2Phase
                .run(&mut ctx)
                .map_err(|e| RunError::InvalidConfig(e.to_string()))
        })
        .unwrap();

        assert_eq!(report.assets_written, 1);
        assert_eq!(report.warnings, 0);
        drop(owned);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn scoped_convert_textures_skips_target_owned_output() {
        use crate::phase::{PhaseCtx, PhaseEvent, PhaseReport};
        use crate::run::{RunConfig, RunError, RunParams, create_run};
        use crate::game::Game;
        use std::sync::atomic::AtomicBool;

        let tmp = std::env::temp_dir().join("scoped_convert_textures_skips_target_owned_output");
        let source = tmp.join("source");
        let output = tmp.join("mod");
        let target = tmp.join("target");
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(source.join("Textures")).unwrap();
        std::fs::create_dir_all(target.join("Textures")).unwrap();
        std::fs::write(source.join("Textures").join("foo_d.dds"), b"not a dds").unwrap();
        std::fs::write(target.join("Textures").join("foo_d.dds"), b"target").unwrap();

        let owned = create_run(RunParams {
            source: Game::Fo76,
            target: Game::Fo4,
            source_handle_id: 9999,
            target_handle_id: 9998,
            master_handle_ids: vec![],
            config: RunConfig {
                output_plugin_name: "Output.esp".into(),
                ..Default::default()
            },
        })
        .unwrap();

        let report = owned.with(|run| -> Result<PhaseReport, RunError> {
            let cancel = AtomicBool::new(false);
            let params = serde_json::json!({
                "textures": [source.join("Textures").join("foo_d.dds").to_string_lossy()],
                "source_extracted": source.to_string_lossy(),
                "skip_existing": false
            });
            let mut ctx = PhaseCtx {
                run,
                mod_path: &output,
                source_extracted_dir: &source,
                target_extracted_dir: Some(&target),
                target_data_dir: None,
                params: &params,
                cancel: &cancel,
            };
            crate::phase::textures_v2::ConvertTexturesV2Phase
                .run(&mut ctx)
                .map_err(|e| RunError::InvalidConfig(e.to_string()))
        })
        .unwrap();

        assert_eq!(report.assets_written, 0);
        assert_eq!(report.records_dropped, 1);
        assert_eq!(report.warnings, 0);

        let v2_summary_seen = owned.with(|run| -> Result<bool, RunError> {
            let mut seen = false;
            while let Ok(ev) = run.event_rx.try_recv() {
                if let PhaseEvent::Log { message, .. } = ev {
                    if message.contains("base_owned_groups=1") {
                        seen = true;
                    }
                }
            }
            Ok(seen)
        })
        .unwrap();
        assert!(v2_summary_seen);
        drop(owned);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn scoped_namespaced_fo76_reflectivity_uses_bundle_conversion() {
        use crate::phase::{PhaseCtx, PhaseReport};
        use crate::run::{RunConfig, RunError, RunParams, create_run};
        use crate::game::Game;
        use std::sync::atomic::AtomicBool;

        let tmp =
            std::env::temp_dir().join("scoped_namespaced_fo76_reflectivity_bundle_conversion");
        let source = tmp.join("source");
        let output = tmp.join("mod");
        let textures_dir = source.join("Textures").join("Landscape").join("Rocks");
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&textures_dir).unwrap();

        directxtex_native::write_dds_rgba_image(
            &textures_dir.join("rock_d.dds"),
            8,
            8,
            &vec![128u8; 8 * 8 * 4],
            "R8G8B8A8_UNORM",
            false,
        )
        .unwrap();
        directxtex_native::write_dds_rgba_image(
            &textures_dir.join("rock_r.dds"),
            4,
            4,
            &vec![0u8; 4 * 4 * 4],
            "BC4_UNORM",
            false,
        )
        .unwrap();
        directxtex_native::write_dds_rgba_image(
            &textures_dir.join("rock_l.dds"),
            8,
            8,
            &vec![128u8; 8 * 8 * 4],
            "R8G8B8A8_UNORM",
            false,
        )
        .unwrap();

        let owned = create_run(RunParams {
            source: Game::Fo76,
            target: Game::Fo4,
            source_handle_id: 9999,
            target_handle_id: 9998,
            master_handle_ids: vec![],
            config: RunConfig {
                output_plugin_name: "Output.esp".into(),
                ..Default::default()
            },
        })
        .unwrap();

        let report = owned.with(|run| -> Result<PhaseReport, RunError> {
            let cancel = AtomicBool::new(false);
            let params = serde_json::json!({
                "textures": [{
                    "source_path": textures_dir.join("rock_r.dds").to_string_lossy(),
                    "output_subpath": "Textures/FO76/Landscape/Rocks/rock_r.dds"
                }],
                "source_extracted": source.to_string_lossy(),
                "skip_existing": false,
                "use_gpu": false
            });
            let mut ctx = PhaseCtx {
                run,
                mod_path: &output,
                source_extracted_dir: &source,
                target_extracted_dir: None,
                target_data_dir: None,
                params: &params,
                cancel: &cancel,
            };
            crate::phase::textures_v2::ConvertTexturesV2Phase
                .run(&mut ctx)
                .map_err(|e| RunError::InvalidConfig(e.to_string()))
        })
        .unwrap();

        assert_eq!(report.warnings, 0);
        assert_eq!(report.assets_written, 3);
        let spec = output
            .join("data")
            .join("Textures")
            .join("FO76")
            .join("Landscape")
            .join("Rocks")
            .join("rock_s.dds");
        let image = directxtex_native::read_dds_float_rgba_image(&spec).unwrap();
        assert_eq!(image.width, 8);
        assert_eq!(image.height, 8);
        assert_eq!(image.dxgi_format, 83);

        drop(owned);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    fn texture_output(role: &str, path: PathBuf) -> TexturePathOutput {
        TexturePathOutput {
            role: role.to_owned(),
            path,
            format: "BC7_UNORM".to_owned(),
        }
    }

    #[test]
    fn group_is_base_owned_only_when_target_owns_the_diffuse() {
        // The group must still be skipped (base-owned): its synthesized glow is new but the diffuse collides with base.
        let tmp = std::env::temp_dir().join("group_is_base_owned_diffuse_keyed");
        let _ = fs::remove_dir_all(&tmp);
        let data_root = tmp.join("mod").join("data");
        let target = tmp.join("target");
        fs::create_dir_all(target.join("Textures").join("Actors")).unwrap();
        fs::write(
            target.join("Textures").join("Actors").join("body_d.dds"),
            b"x",
        )
        .unwrap();

        let outputs = vec![
            texture_output(
                "diffuse",
                data_root.join("Textures").join("Actors").join("body_d.dds"),
            ),
            texture_output(
                "glow",
                data_root.join("Textures").join("Actors").join("body_g.dds"),
            ),
        ];
        let targets = vec![target.clone()];

        assert!(group_is_base_owned(
            &outputs,
            &data_root,
            &targets,
            None,
            &[]
        ));
        let _ = fs::remove_dir_all(&tmp);

        let tmp = std::env::temp_dir().join("group_is_base_owned_new_diffuse");
        let _ = fs::remove_dir_all(&tmp);
        let data_root = tmp.join("mod").join("data");
        let target = tmp.join("target");
        fs::create_dir_all(target.join("Textures")).unwrap();
        fs::write(target.join("Textures").join("body_g.dds"), b"x").unwrap();

        let outputs = vec![
            texture_output("diffuse", data_root.join("Textures").join("body_d.dds")),
            texture_output("glow", data_root.join("Textures").join("body_g.dds")),
        ];
        let targets = vec![target.clone()];

        assert!(!group_is_base_owned(
            &outputs,
            &data_root,
            &targets,
            None,
            &[]
        ));
        let _ = fs::remove_dir_all(&tmp);

        let data_root = Path::new("/mod/data");
        let outputs = vec![texture_output(
            "diffuse",
            PathBuf::from("/mod/data/Textures/body_d.dds"),
        )];
        assert!(!group_is_base_owned(&outputs, data_root, &[], None, &[]));
    }

    #[test]
    fn base_overwrite_prefix_lets_only_its_colliding_group_through() {
        let tmp = std::env::temp_dir().join("group_base_overwrite_allowed");
        let _ = fs::remove_dir_all(&tmp);
        let data_root = tmp.join("mod").join("data");
        let target = tmp.join("target");
        let kit = target.join("Textures").join("Weapons").join("handmade");
        fs::create_dir_all(&kit).unwrap();
        fs::write(kit.join("piperifle_d.dds"), b"x").unwrap();

        let outputs = vec![texture_output(
            "diffuse",
            data_root
                .join("Textures")
                .join("Weapons")
                .join("handmade")
                .join("piperifle_d.dds"),
        )];
        let targets = vec![target.clone()];
        let allow = vec!["textures/weapons/handmade/".to_string()];

        assert!(group_is_base_owned(
            &outputs,
            &data_root,
            &targets,
            None,
            &[]
        ));
        assert!(!group_is_base_owned(
            &outputs, &data_root, &targets, None, &allow
        ));
        let _ = fs::remove_dir_all(&tmp);

        // A prefix match that ignored the trailing slash would wrongly cover a different kit.
        let tmp = std::env::temp_dir().join("group_base_overwrite_sibling");
        let _ = fs::remove_dir_all(&tmp);
        let data_root = tmp.join("mod").join("data");
        let target = tmp.join("target");
        let kit = target
            .join("Textures")
            .join("Weapons")
            .join("handmade_hotrod");
        fs::create_dir_all(&kit).unwrap();
        fs::write(kit.join("hotrod_d.dds"), b"x").unwrap();

        let outputs = vec![texture_output(
            "diffuse",
            data_root
                .join("Textures")
                .join("Weapons")
                .join("handmade_hotrod")
                .join("hotrod_d.dds"),
        )];
        let targets = vec![target.clone()];
        let allow = vec!["textures/weapons/handmade/".to_string()];

        assert!(group_is_base_owned(
            &outputs, &data_root, &targets, None, &allow
        ));
        let _ = fs::remove_dir_all(&tmp);
    }
}
