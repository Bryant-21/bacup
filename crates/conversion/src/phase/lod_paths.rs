//! FO76 -> FO4 object-LOD path derivation: maps a base record's MODL to its LOD mesh paths.
//! FO76 ships LOD meshes by folder convention under `meshes\[dlcNN\]lod\...`; FO4 carries them in the base record's `MNAM`
//! "Distant LOD" subrecord. One MODL derives both sides, so `synthesize_object_lod` and `walk` agree byte for byte.

use crate::ascii_case::{strip_prefix_ignore_ascii_case, strip_suffix_ignore_ascii_case};
use crate::game::Game;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LodCandidate {
    /// LOD level 0..=3 (Level0..Level3 = LOD4..LOD32 in FO4 terms).
    pub level: usize,
    /// `true` for `_lod_0.nif`..`_lod_3.nif`, `false` for `_lod.nif` (always level 0).
    pub multi: bool,
    /// FO76 source mesh path: lowercase, `/`-separated, relative to `meshes`. Existence is checked under the source dir.
    pub source_rel: String,
    /// FO4 `MNAM` slot string: `Meshes\`-relative, backslash-separated, rooted at `LOD\...`, original MODL casing.
    pub mnam: String,
}

/// FO76 ships LOD meshes under a `lod` directory; Skyrim, FNV and FO3 keep `foo_lod[_N].nif` beside `foo.nif`.
/// The wrong convention finds nothing, so every base falls back to a synthesized proxy.
pub fn derive_lod_candidates(source_game: Game, modl: &str) -> Vec<LodCandidate> {
    match source_game {
        Game::Skyrim | Game::SkyrimSe => derive_skyrim_lod_candidates(modl),
        Game::Fnv | Game::Fo3 => derive_legacy_fallout_lod_candidates(modl),
        Game::Starfield => derive_starfield_lod_candidates(modl),
        _ => derive_fo76_lod_candidates(modl),
    }
}

/// Starfield ships the LOD of its `BGSLodOwner_Component` bases as
/// `meshes\lod\generated\<model>_lod_<0..3>.nif`, always all four levels.
fn derive_starfield_lod_candidates(modl: &str) -> Vec<LodCandidate> {
    let Some(stem) = normalize_sibling_modl(modl) else {
        return Vec::new();
    };
    (0..4)
        .map(|level| {
            let mnam = format!("LOD\\Generated\\{stem}_LOD_{level}.nif");
            LodCandidate { level, multi: true, source_rel: mnam.to_ascii_lowercase().replace('\\', "/"), mnam }
        })
        .collect()
}

/// FNV/FO3: the sibling convention under the run's per-game asset root. A translated MODL carries the root and `mnam`
/// keeps it; the source mesh has none, so `source_rel` drops it.
fn derive_legacy_fallout_lod_candidates(modl: &str) -> Vec<LodCandidate> {
    let mut out = derive_sibling_lod_candidates(modl);
    // FO3/FNV trees are statics flagged Has Tree LOD whose only shipped LOD is `_lod_flat`.
    push_flat_tree_lod_candidate(modl, &mut out);
    for candidate in &mut out {
        let root_len = candidate.source_rel.len() - conv_core::legacy_assets::strip_legacy_asset_root(&candidate.source_rel).len();
        candidate.source_rel.drain(..root_len);
    }
    out
}

/// Splits a base MODL into `(optional dlc prefix, stem)`; the stem is the `.nif`-less remainder after any
/// `dlcNN\` prefix, in original casing with backslash separators. `None` for an empty or non-`.nif` MODL.
fn normalize_modl(modl: &str) -> Option<(Option<String>, String)> {
    let trimmed = modl.trim().trim_end_matches('\0').trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut m = trimmed.replace('/', "\\");
    while let Some(stripped) = m.strip_prefix('\\') {
        m = stripped.to_string();
    }
    if let Some(rest) = strip_prefix_ignore_ascii_case(&m, "meshes\\") {
        m = rest.to_string();
    }
    if let Some(rest) = strip_prefix_ignore_ascii_case(&m, "fo76\\") {
        m = rest.to_string();
    }
    let body = strip_suffix_ignore_ascii_case(&m, ".nif")?;
    let lower = m.to_ascii_lowercase();
    let (prefix, stem) = if lower.starts_with("dlc03\\") || lower.starts_with("dlc04\\") {
        (Some(m[..5].to_string()), body[6..].to_string())
    } else {
        (None, body.to_string())
    };
    if stem.is_empty() {
        return None;
    }
    Some((prefix, stem))
}

fn fo4_mnam_string_inner(prefix: &Option<String>, stem: &str, level: usize, multi: bool) -> String {
    let prefix_part = prefix
        .as_ref()
        .map(|p| format!("{p}\\"))
        .unwrap_or_default();
    let suffix = if multi {
        format!("_LOD_{level}.nif")
    } else {
        "_LOD.nif".to_string()
    };
    format!("{prefix_part}LOD\\{stem}{suffix}")
}

fn fo76_source_rel(prefix: &Option<String>, stem: &str, level: usize, multi: bool) -> String {
    let prefix_part = prefix
        .as_ref()
        .map(|p| format!("{}/", p.to_ascii_lowercase()))
        .unwrap_or_default();
    let stem_fs = stem.to_ascii_lowercase().replace('\\', "/");
    let suffix = if multi {
        format!("_lod_{level}.nif")
    } else {
        "_lod.nif".to_string()
    };
    format!("{prefix_part}lod/{stem_fs}{suffix}")
}

/// All LOD slot candidates for a base MODL: the single-level form plus the four multi-level forms. Callers
/// existence-check `source_rel` and keep the hits.
pub fn derive_fo76_lod_candidates(modl: &str) -> Vec<LodCandidate> {
    let Some((prefix, stem)) = normalize_modl(modl) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(5);
    out.push(LodCandidate {
        level: 0,
        multi: false,
        source_rel: fo76_source_rel(&prefix, &stem, 0, false),
        mnam: fo4_mnam_string_inner(&prefix, &stem, 0, false),
    });
    for level in 0..4 {
        out.push(LodCandidate {
            level,
            multi: true,
            source_rel: fo76_source_rel(&prefix, &stem, level, true),
            mnam: fo4_mnam_string_inner(&prefix, &stem, level, true),
        });
    }
    out
}

/// The sibling LOD convention of Skyrim, FNV and FO3: `foo_lod[_N].nif` beside `foo.nif`, with no `LOD` directory.
pub fn derive_sibling_lod_candidates(modl: &str) -> Vec<LodCandidate> {
    let Some(stem) = normalize_sibling_modl(modl) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(5);
    out.push(sibling_candidate(&stem, 0, false));
    for level in 0..4 {
        out.push(sibling_candidate(&stem, level, true));
    }
    out
}

fn derive_skyrim_lod_candidates(modl: &str) -> Vec<LodCandidate> {
    let mut out = derive_sibling_lod_candidates(modl);
    push_flat_tree_lod_candidate(modl, &mut out);
    out
}

fn push_flat_tree_lod_candidate(modl: &str, out: &mut Vec<LodCandidate>) {
    let Some(stem) = normalize_sibling_modl(modl) else {
        return;
    };
    let normalized = stem.to_ascii_lowercase().replace('\\', "/");
    if normalized.starts_with("landscape/trees/") || normalized.contains("/landscape/trees/") {
        let mnam = format!("{stem}_LOD_FLAT.nif");
        out.push(LodCandidate {
            level: 0,
            multi: false,
            source_rel: mnam.to_ascii_lowercase().replace('\\', "/"),
            mnam,
        });
    }
}

fn normalize_sibling_modl(modl: &str) -> Option<String> {
    let mut path = modl
        .trim()
        .trim_end_matches('\0')
        .trim()
        .trim_start_matches(['\\', '/'])
        .replace('/', "\\");
    if let Some(rest) = strip_prefix_ignore_ascii_case(&path, "meshes\\") {
        path = rest.to_string();
    }
    let stem_len = strip_suffix_ignore_ascii_case(&path, ".nif")?.len();
    path.truncate(stem_len);
    (!path.is_empty()).then_some(path)
}

fn sibling_candidate(stem: &str, level: usize, multi: bool) -> LodCandidate {
    let suffix = if multi {
        format!("_LOD_{level}.nif")
    } else {
        "_LOD.nif".to_string()
    };
    let mnam = format!("{stem}{suffix}");
    LodCandidate {
        level,
        multi,
        source_rel: mnam.to_ascii_lowercase().replace('\\', "/"),
        mnam,
    }
}

/// The FO4 `MNAM` slot string for one LOD level of a base MODL: `_LOD.nif` when `multi` is false,
/// `_LOD_{level}.nif` when true. `None` for a non-`.nif` MODL.
pub fn fo4_mnam_string(modl: &str, level: usize, multi: bool) -> Option<String> {
    let (prefix, stem) = normalize_modl(modl)?;
    Some(fo4_mnam_string_inner(&prefix, &stem, level, multi))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn single(c: &[LodCandidate]) -> &LodCandidate {
        c.iter().find(|c| !c.multi).expect("single candidate")
    }
    fn multi(c: &[LodCandidate], level: usize) -> &LodCandidate {
        c.iter()
            .find(|c| c.multi && c.level == level)
            .expect("multi candidate")
    }

    #[test]
    fn non_ascii_model_paths_do_not_panic() {
        assert!(normalize_modl("Armor\\Épée.nif").is_some());
        assert!(normalize_modl("€€").is_none());
        assert!(normalize_sibling_modl("Meshes\\Armor\\Épée.NIF").is_some_and(|stem| stem == "Armor\\Épée"));
        assert!(fo4_mnam_string("Armé\\X.nif", 0, false).is_some());
    }

    #[test]
    fn fo76_lod_candidates_insert_lod_directory_and_single_suffix() {
        let c = derive_fo76_lod_candidates("Architecture\\Foo\\Bar01.nif");
        assert_eq!(c.len(), 5);
        assert_eq!(c.iter().filter(|c| c.multi).count(), 4);
        assert_eq!(c.iter().filter(|c| !c.multi).count(), 1);

        let c = derive_fo76_lod_candidates("Architecture\\Airport\\AirportTerminalDestroyed01.nif");
        assert_eq!(
            single(&c).source_rel,
            "lod/architecture/airport/airportterminaldestroyed01_lod.nif"
        );
        assert_eq!(
            single(&c).mnam,
            "LOD\\Architecture\\Airport\\AirportTerminalDestroyed01_LOD.nif"
        );

        let c = derive_fo76_lod_candidates("DLC03\\Architecture\\Barn\\BarnCupolaMainRoof01.nif");
        assert_eq!(
            single(&c).source_rel,
            "dlc03/lod/architecture/barn/barncupolamainroof01_lod.nif"
        );
        assert_eq!(
            single(&c).mnam,
            "DLC03\\LOD\\Architecture\\Barn\\BarnCupolaMainRoof01_LOD.nif"
        );

        let c = derive_fo76_lod_candidates("Meshes/Architecture/Foo/Bar01.nif");
        assert_eq!(single(&c).source_rel, "lod/architecture/foo/bar01_lod.nif");
        assert_eq!(single(&c).mnam, "LOD\\Architecture\\Foo\\Bar01_LOD.nif");

        let c = derive_fo76_lod_candidates("Architecture\\Foo\\Bar01.nif");
        assert!(!c.iter().any(|c| c.source_rel.contains("_lod0")));
        assert!(!c.iter().any(|c| c.mnam.contains("_LOD0")));

        assert!(derive_fo76_lod_candidates("").is_empty());
        assert!(derive_fo76_lod_candidates("Foo\\Bar.dds").is_empty());
        assert!(fo4_mnam_string("", 0, false).is_none());
        assert!(fo4_mnam_string("Foo\\Bar.dds", 0, false).is_none());
    }

    #[test]
    fn multi_level_lod_naming_uses_underscore_index_after_stripping_fo76_namespace() {
        let c = derive_fo76_lod_candidates("DLC04\\Foo\\Bar01.nif");
        assert_eq!(multi(&c, 0).source_rel, "dlc04/lod/foo/bar01_lod_0.nif");
        assert_eq!(multi(&c, 3).source_rel, "dlc04/lod/foo/bar01_lod_3.nif");
        assert_eq!(multi(&c, 0).mnam, "DLC04\\LOD\\Foo\\Bar01_LOD_0.nif");
        assert_eq!(multi(&c, 3).mnam, "DLC04\\LOD\\Foo\\Bar01_LOD_3.nif");

        let c = derive_fo76_lod_candidates(
            "FO76\\Landscape\\Trees\\Chargen\\TreeMaplePreWar01Orange.nif",
        );
        assert_eq!(
            multi(&c, 3).source_rel,
            "lod/landscape/trees/chargen/treemapleprewar01orange_lod_3.nif"
        );
        assert_eq!(
            multi(&c, 3).mnam,
            "LOD\\Landscape\\Trees\\Chargen\\TreeMaplePreWar01Orange_LOD_3.nif"
        );
    }

    #[test]
    fn sibling_games_route_away_from_the_fo76_lod_directory() {
        for game in [Game::Skyrim, Game::SkyrimSe, Game::Fnv, Game::Fo3] {
            let candidates = derive_lod_candidates(
                game,
                "Architecture\\Urban\\DestroyedFacades\\Facade01Corner01.NIF",
            );
            assert_eq!(
                single(&candidates).source_rel,
                "architecture/urban/destroyedfacades/facade01corner01_lod.nif",
                "{game:?} must use the sibling convention"
            );
        }
        assert_eq!(
            single(&derive_lod_candidates(
                Game::Fo76,
                "Architecture\\Urban\\DestroyedFacades\\Facade01Corner01.NIF"
            ))
            .source_rel,
            "lod/architecture/urban/destroyedfacades/facade01corner01_lod.nif"
        );
    }

    #[test]
    fn starfield_lod_candidates_sit_under_lod_generated() {
        let c = derive_lod_candidates(Game::Starfield, "Landscape/Trees/TreeMesa/TreeMesaCanopyCard06.nif");
        assert_eq!(c.len(), 4);
        assert!(c.iter().all(|c| c.multi));
        assert_eq!(multi(&c, 0).source_rel, "lod/generated/landscape/trees/treemesa/treemesacanopycard06_lod_0.nif");
        assert_eq!(multi(&c, 3).mnam, r"LOD\Generated\Landscape\Trees\TreeMesa\TreeMesaCanopyCard06_LOD_3.nif");
        assert_eq!(
            multi(&derive_lod_candidates(Game::Starfield, r"Meshes\Landscape\Rocks\RockJaggedLargeA.nif"), 1).source_rel,
            "lod/generated/landscape/rocks/rockjaggedlargea_lod_1.nif"
        );
    }

    #[test]
    fn legacy_fallout_lod_keeps_the_root_in_mnam_and_drops_it_for_the_source() {
        for (game, root) in [(Game::Fnv, "fnv"), (Game::Fo3, "fo3")] {
            let candidates = derive_lod_candidates(game, &format!(r"{root}\Architecture\Urban\Facade01.NIF"));
            assert_eq!(single(&candidates).source_rel, "architecture/urban/facade01_lod.nif", "{game:?}");
            assert_eq!(single(&candidates).mnam, format!(r"{root}\Architecture\Urban\Facade01_LOD.nif"), "{game:?}");
            assert_eq!(multi(&candidates, 2).source_rel, "architecture/urban/facade01_lod_2.nif", "{game:?}");
        }
        assert_eq!(single(&derive_lod_candidates(Game::SkyrimSe, r"fnv\x.nif")).source_rel, "fnv/x_lod.nif");
    }

    #[test]
    fn skyrim_tree_candidates_include_flat_lod() {
        let candidates =
            derive_lod_candidates(Game::SkyrimSe, "DLC01\\Landscape\\Trees\\WinterAspen01.nif");
        let flat = candidates
            .iter()
            .find(|candidate| candidate.source_rel.ends_with("_lod_flat.nif"))
            .expect("Skyrim flat tree LOD");

        assert_eq!(
            flat.source_rel,
            "dlc01/landscape/trees/winteraspen01_lod_flat.nif"
        );
        assert_eq!(
            flat.mnam,
            "DLC01\\Landscape\\Trees\\WinterAspen01_LOD_FLAT.nif"
        );
        assert!(
            !derive_lod_candidates(Game::SkyrimSe, "Architecture\\Farmhouse\\Farmhouse01.nif")
                .iter()
                .any(|candidate| candidate.source_rel.ends_with("_lod_flat.nif"))
        );
    }
}
