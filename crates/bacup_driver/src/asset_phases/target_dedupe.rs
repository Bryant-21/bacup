use std::cell::OnceCell;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};
use walkdir::WalkDir;

use crate::model::models::AssetRef;
use crate::system::target_assets::TargetAssetStore;
use crate::util::paths::apply_asset_prefix;

const FO76_BUNDLE_SUFFIXES: [&str; 13] =
    ["_diffuse", "_albedo", "_color", "_normal", "_roughness", "_rough", "_lighting", "_flow", "_d", "_n", "_r", "_l", "_f"];

const HEURISTIC_CUBEMAPS: [&str; 11] = [
    "Shared/Cubemaps/mipblur_DefaultOutside1.dds",
    "Shared/Cubemaps/mipblur_DefaultOutside1_dielectric.dds",
    "Shared/Cubemaps/mipblur_DefaultOutside1_Copper.dds",
    "Shared/Cubemaps/mipblur_DefaultOutside1_bronze.dds",
    "Shared/Cubemaps/MetalChrome01Cube_e.dds",
    "Shared/Cubemaps/MetalCopperShine01Cube_e.dds",
    "Shared/Cubemaps/MetalBronzeCube_e.dds",
    "Shared/Cubemaps/MetalBrushedGold_e.dds",
    "Shared/Cubemaps/MetalBrushed01Cube_e.dds",
    "Shared/Cubemaps/EyeCubeMap.dds",
    "Shared/Cubemaps/Oil_e.dds",
];

/// Answers the native target-asset index lookup: `(source_path, asset_type) -> present`.
pub type TargetIndexLookup = Box<dyn Fn(&str, &str) -> bool>;

/// A user mod's assets on top of an already-converted base: the base ships what the mod only references.
#[derive(Clone, Debug, Default)]
pub struct ConvertedBase {
    /// The mod's own asset folders (loose files and extracted archives).
    pub mod_roots: Vec<PathBuf>,
    /// The source game's asset roots the base was converted from.
    pub base_roots: Vec<PathBuf>,
}

fn under_root<'a>(path: &'a str, root: &Path) -> Option<&'a str> {
    let root = root.to_string_lossy().replace('\\', "/").to_lowercase();
    let lower = path.replace('\\', "/").to_lowercase();
    let rest = lower.strip_prefix(root.trim_end_matches('/'))?.strip_prefix('/')?;
    path.get(path.len() - rest.len()..)
}

impl ConvertedBase {
    /// True when `resolved` is a base-game file the mod does not contain, or the mod's copy is byte-identical to
    /// the base's. A mod file that differs overrides the base and still ships.
    pub fn ships(&self, resolved: &str) -> bool {
        match self.mod_roots.iter().find_map(|root| under_root(resolved, root)) {
            None => self.base_roots.iter().any(|root| under_root(resolved, root).is_some()),
            Some(relative) => self.base_roots.iter().any(|root| same_bytes(&root.join(relative), Path::new(resolved))),
        }
    }
}

fn same_bytes(a: &Path, b: &Path) -> bool {
    let (Ok(a_len), Ok(b_len)) = (source_vfs::len(a), source_vfs::len(b)) else { return false };
    source_vfs::is_file(a) && a_len == b_len && matches!((source_vfs::read(a), source_vfs::read(b)), (Ok(x), Ok(y)) if x == y)
}

/// Orchestrator-side dedupe, output-path and asset-map state (the live part of `ConversionFixups`).
#[derive(Default)]
pub struct TargetDedupe {
    pub use_base_game_assets: bool,
    pub source_game: String,
    pub target_game: String,
    pub target_is_fo4: bool,
    pub preserve_stale_outputs: bool,
    pub target_extracted_dir: Option<PathBuf>,
    pub target_store: Option<Box<dyn TargetAssetStore>>,
    pub target_index: Option<TargetIndexLookup>,
    /// Lower-case Data-relative paths the native run overwrites on purpose.
    pub native_overwrite: HashSet<String>,
    pub converted_base: Option<ConvertedBase>,
    pub mod_path: PathBuf,
    /// A source profile is set: output paths get canonical Data roots.
    pub apply_source_prefix: bool,
    pub asset_map: Map<String, Value>,
    behavior_paths: OnceCell<HashSet<String>>,
    nif_paths: OnceCell<HashSet<String>>,
}

impl std::fmt::Debug for TargetDedupe {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TargetDedupe").field("mod_path", &self.mod_path).field("asset_map_len", &self.asset_map.len()).finish()
    }
}

pub fn asset_data_subpath(asset: &AssetRef) -> String {
    let mut path = asset.source_path.replace('\\', "/");
    let prefix = match asset.asset_type.as_str() {
        "nif" | "behavior" | "animation" | "support" => "meshes/",
        "texture" => "textures/",
        "material" => "materials/",
        "sound" | "audio" => "sound/",
        _ => return path,
    };
    if !path_has_prefix_ci(&path, prefix) {
        path = format!("{prefix}{path}");
    }
    path
}

fn path_has_prefix_ci(path: &str, prefix: &str) -> bool {
    path.get(..prefix.len()).is_some_and(|head| head.eq_ignore_ascii_case(prefix))
}

impl TargetDedupe {
    fn list_target_meshes(&self, suffix: &str, label: &str) -> HashSet<String> {
        if !self.use_base_game_assets {
            return HashSet::new();
        }
        if let Some(store) = &self.target_store {
            return store
                .list_assets("meshes/", suffix)
                .into_iter()
                .map(|p| p.strip_prefix("meshes/").map(str::to_string).unwrap_or(p))
                .collect();
        }
        let meshes_root = self.target_extracted_dir.as_deref().map(|d| d.join("Meshes"));
        let Some(root) = meshes_root.filter(|r| source_vfs::is_dir(&r)) else {
            log::warn!("No target extracted Meshes dir for {}; {label} base-game dedup skipped", self.target_game);
            return HashSet::new();
        };
        WalkDir::new(&root)
            .into_iter()
            .filter_map(Result::ok)
            .filter(|e| e.file_type().is_file() && e.file_name().to_string_lossy().to_lowercase().ends_with(suffix))
            .map(|e| {
                let rel = e.path().strip_prefix(&root).unwrap_or(e.path());
                rel.to_string_lossy().replace('\\', "/").to_lowercase()
            })
            .collect()
    }

    /// `.hkx` paths relative to `Meshes/` (lower-case, `/`) that the target game owns.
    pub fn target_behavior_paths(&self) -> &HashSet<String> {
        self.behavior_paths.get_or_init(|| self.list_target_meshes(".hkx", "HKX"))
    }

    /// `.nif` paths relative to `Meshes/` (lower-case, `/`) that the target game owns.
    pub fn target_nif_paths(&self) -> &HashSet<String> {
        self.nif_paths.get_or_init(|| self.list_target_meshes(".nif", "NIF"))
    }

    fn is_known_target_texture_ref(&self, texture_path: &str) -> bool {
        if !self.target_is_fo4 {
            return false;
        }
        let mut rel = texture_path.replace('\\', "/").trim_start_matches('/').to_string();
        if let Some(idx) = rel.to_lowercase().rfind("/data/") {
            rel = rel[idx + 6..].to_string();
        }
        if path_has_prefix_ci(&rel, "data/") {
            rel = rel[5..].to_string();
        }
        if path_has_prefix_ci(&rel, "textures/") {
            rel = rel[9..].to_string();
        }
        let rel = rel.to_lowercase();
        HEURISTIC_CUBEMAPS.iter().any(|c| c.to_lowercase() == rel)
    }

    /// `(relative_dir, base_stem, extension)` for FO76 `_d/_n/_r/_l/_f` shader bundles.
    pub fn fo76_texture_bundle_stem(&self, asset: &AssetRef) -> Option<(String, String, String)> {
        if asset.asset_type != "texture" || self.source_game != "fo76" || self.target_game != "fo4" {
            return None;
        }
        let mut rel = asset.source_path.replace('\\', "/");
        if path_has_prefix_ci(&rel, "textures/") {
            rel = rel[9..].to_string();
        }
        let (dir, file) = rel.rsplit_once('/').unwrap_or(("", &rel));
        let (stem, ext) = match file.rfind('.') {
            Some(i) if i > 0 => (&file[..i], &file[i..]),
            _ => (file, ""),
        };
        let stem_lower = stem.to_lowercase();
        FO76_BUNDLE_SUFFIXES
            .iter()
            .find(|suffix| stem_lower.ends_with(**suffix))
            .map(|suffix| (dir.to_string(), stem[..stem.len() - suffix.len()].to_string(), ext.to_string()))
    }

    pub fn target_has_fo76_texture_bundle(&self, asset: &AssetRef) -> bool {
        let Some((dir, stem, ext)) = self.fo76_texture_bundle_stem(asset) else {
            return false;
        };
        ["_d", "_n", "_s"].iter().all(|suffix| {
            let name = format!("{stem}{suffix}{ext}");
            let subpath = if dir.is_empty() { format!("Textures/{name}") } else { format!("Textures/{dir}/{name}") };
            match (&self.target_store, &self.target_extracted_dir) {
                (Some(store), _) => store.has_asset(&subpath),
                (None, Some(root)) => source_vfs::is_file(&root.join(&subpath)),
                (None, None) => false,
            }
        })
    }

    /// True when the target game already has `asset` at the same relative path. Never for an FNV/FO3
    /// run: its records name the asset under the per-game root, where only the conversion writes it.
    pub fn has_asset(&self, asset: &AssetRef) -> bool {
        let base_ships = |base: &ConvertedBase| asset.resolved_path.as_deref().is_some_and(|path| !path.is_empty() && base.ships(path));
        if self.converted_base.as_ref().is_some_and(base_ships) {
            return true;
        }
        if !self.use_base_game_assets || conv_core::legacy_assets::legacy_asset_root(&self.source_game).is_some() {
            return false;
        }
        let kind = asset.asset_type.as_str();
        if matches!(kind, "texture" | "material" | "nif")
            && self.native_overwrite.contains(&asset_data_subpath(asset).to_lowercase())
        {
            return false;
        }
        let index_hit = self.target_index.as_ref().map(|lookup| lookup(&asset.source_path, kind));
        if index_hit == Some(true) {
            return true;
        }
        let has_index = index_hit.is_some();

        let mut key = asset.source_path.to_lowercase().replace('\\', "/");
        if let Some(rest) = key.strip_prefix("meshes/") {
            key = rest.to_string();
        }

        match kind {
            "nif" => !has_index && self.target_nif_paths().contains(&key),
            "animation" | "animation_dir" | "behavior" => !has_index && self.target_behavior_paths().contains(&key),
            "texture" | "material" | "sound" => {
                if kind == "texture"
                    && (self.is_known_target_texture_ref(&asset.source_path) || self.target_has_fo76_texture_bundle(asset))
                {
                    return true;
                }
                !has_index && self.target_extracted_dir.as_ref().is_some_and(|root| source_vfs::is_file(&root.join(asset_data_subpath(asset))))
            }
            _ => false,
        }
    }

    pub fn asset_output_root_subpath(&self, root: &str) -> String {
        let subpath = root.replace('\\', "/");
        let subpath = subpath.trim().trim_matches('/');
        if self.apply_source_prefix { apply_asset_prefix(subpath) } else { subpath.to_string() }
    }

    /// Data-relative output path; an explicit `output_subpath` wins and uses OS separators. An
    /// FNV/FO3 asset lands under the run's per-game root.
    pub fn asset_output_subpath(&self, asset: &AssetRef) -> String {
        let subpath = match asset.output_subpath.as_deref().filter(|s| !s.is_empty()) {
            Some(explicit) => explicit.replace('\\', "/"),
            None => {
                let subpath = asset_data_subpath(asset);
                if self.apply_source_prefix { apply_asset_prefix(&subpath) } else { subpath }
            }
        };
        let subpath = match conv_core::legacy_assets::legacy_asset_root(&self.source_game) {
            Some(root) => conv_core::legacy_assets::rooted_data_path(&subpath, root).into_owned(),
            None => subpath,
        };
        if asset.output_subpath.as_deref().is_some_and(|s| !s.is_empty()) {
            subpath.replace('/', std::path::MAIN_SEPARATOR_STR)
        } else {
            subpath
        }
    }

    pub fn asset_output_path(&self, asset: &AssetRef) -> PathBuf {
        self.mod_path.join("data").join(self.asset_output_subpath(asset))
    }

    pub fn asset_already_in_mod(&self, asset: &AssetRef) -> bool {
        source_vfs::is_file(&self.asset_output_path(asset))
    }

    pub fn remove_stale_output(&self, asset: &AssetRef) -> std::io::Result<bool> {
        if self.preserve_stale_outputs {
            return Ok(false);
        }
        let out = self.asset_output_path(asset);
        if !source_vfs::is_file(&out) {
            return Ok(false);
        }
        crate::util::named_fs::remove_file(out)?;
        Ok(true)
    }

    /// No-op without a resolved path.
    pub fn copy_as_is(&self, asset: &AssetRef) -> std::io::Result<()> {
        let Some(resolved) = asset.resolved_path.as_deref().filter(|p| !p.is_empty()) else {
            return Ok(());
        };
        let out = self.asset_output_path(asset);
        if let Some(parent) = out.parent() {
            crate::util::named_fs::create_dir_all(parent)?;
        }
        source_vfs::copy(Path::new(resolved), out).map(|_| ())
    }

    pub fn track(&mut self, asset: &AssetRef, strategy: &str, reason: &str) {
        let key = asset.source_path.replace('\\', "/");
        let mut entry = json!({ "strategy": strategy, "source_path": key });
        if !reason.is_empty() {
            entry["reason"] = json!(reason);
        }
        self.asset_map.insert(key, entry);
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::asset_phases::animation_expand::expand_animation_dirs;
    use std::collections::BTreeMap;

    #[test]
    fn a_file_only_in_the_extracted_tree_is_not_a_target_asset_when_an_index_answers() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("textures/sky")).unwrap();
        std::fs::write(root.path().join("textures/sky/phantom.dds"), b"dds").unwrap();
        let mut dedupe = TargetDedupe {
            use_base_game_assets: true,
            target_extracted_dir: Some(root.path().to_path_buf()),
            ..Default::default()
        };
        let cloud = AssetRef { asset_type: "texture".into(), source_path: r"Sky\Phantom.dds".into(), ..Default::default() };
        assert!(dedupe.has_asset(&cloud), "with no index the extracted tree is all there is");

        dedupe.target_index = Some(Box::new(|_: &str, _: &str| false));

        assert!(!dedupe.has_asset(&cloud));
    }

    #[test]
    fn a_user_mod_does_not_reship_what_the_converted_base_has() {
        let tmp = tempfile::tempdir().unwrap();
        let (base, mod_root) = (tmp.path().join("fnv"), tmp.path().join("mod"));
        let write = |root: &Path, name: &str, body: &[u8]| {
            std::fs::create_dir_all(root.join("textures")).unwrap();
            std::fs::write(root.join("textures").join(name), body).unwrap();
            root.join("textures").join(name).to_string_lossy().into_owned()
        };
        let referenced = write(&base, "only_in_base.dds", b"base");
        let same = write(&mod_root, "same.dds", b"same");
        write(&base, "same.dds", b"same");
        let replaced = write(&mod_root, "replaced.dds", b"mod");
        write(&base, "replaced.dds", b"base");
        let own = write(&mod_root, "own.dds", b"own");
        let dedupe = TargetDedupe { converted_base: Some(ConvertedBase { mod_roots: vec![mod_root], base_roots: vec![base] }), ..Default::default() };
        let asset = |path: &str| AssetRef { asset_type: "texture".into(), resolved_path: Some(path.into()), ..Default::default() };
        assert!(dedupe.has_asset(&asset(&referenced)), "the mod only references it");
        assert!(dedupe.has_asset(&asset(&same)), "identical to the base's");
        assert!(!dedupe.has_asset(&asset(&replaced)), "overrides the base");
        assert!(!dedupe.has_asset(&asset(&own)), "new in the mod");
    }

    struct FakeStore {
        present: Vec<String>,
    }
    impl TargetAssetStore for FakeStore {
        fn has_asset(&self, path: &str) -> bool {
            self.present.contains(&path.replace('\\', "/").to_lowercase())
        }
        fn has_asset_for_type(&self, path: &str, _: &str) -> bool {
            self.has_asset(path)
        }
        fn list_assets(&self, prefix: &str, suffix: &str) -> Vec<String> {
            self.present.iter().filter(|p| p.starts_with(prefix) && p.ends_with(suffix)).cloned().collect()
        }
        fn dependency_closure(&self, _: &[String]) -> Vec<String> {
            Vec::new()
        }
        fn resolve(&self, _: &str) -> Option<PathBuf> {
            None
        }
        fn data_root(&self) -> PathBuf {
            PathBuf::new()
        }
        fn archive_paths(&self) -> Vec<PathBuf> {
            Vec::new()
        }
        fn asset_count(&self) -> u64 {
            0
        }
        fn warnings(&self) -> Vec<String> {
            Vec::new()
        }
        fn stats(&self) -> BTreeMap<String, u64> {
            BTreeMap::new()
        }
        fn open_timings(&self) -> BTreeMap<String, f64> {
            BTreeMap::new()
        }
    }

    fn sub(text: &str, root: &str) -> String {
        text.replace("{ROOT}", root)
    }

    fn normalize(text: &str, root: &str) -> String {
        let slashed = text.replace('\\', "/");
        if slashed.contains(root) { slashed.replace(root, "{ROOT}") } else { text.to_string() }
    }

    fn asset(spec: &Value, root: &str) -> AssetRef {
        let text = |k: &str| spec[k].as_str().map(|s| sub(s, root));
        AssetRef {
            asset_type: text("asset_type").unwrap_or_default(),
            source_path: text("source_path").unwrap_or_default(),
            resolved_path: text("resolved_path"),
            output_subpath: text("output_subpath"),
            ..Default::default()
        }
    }

    fn profile_id(spec: &Value) -> Option<String> {
        spec.as_str().map(str::to_string).or_else(|| spec["id"].as_str().map(str::to_string))
    }

    fn dedupe_for(input: &Value, root: &str) -> TargetDedupe {
        let orch = &input["orch"];
        let mut d = TargetDedupe {
            use_base_game_assets: orch["use_base_game_assets"].as_bool().unwrap_or(false),
            source_game: profile_id(&input["source_profile"]).unwrap_or_default(),
            target_game: profile_id(&input["target_profile"]).unwrap_or_default(),
            apply_source_prefix: !input["source_profile"].is_null(),
            target_extracted_dir: orch["target_extracted_dir"].as_str().map(|s| PathBuf::from(sub(s, root))),
            mod_path: orch["mod_path"].as_str().map(|s| PathBuf::from(sub(s, root))).unwrap_or_default(),
            ..Default::default()
        };
        d.target_is_fo4 = d.target_game == "fo4";
        if let Some(present) = input["target_store"]["present"].as_array() {
            let present = present.iter().filter_map(|p| p.as_str().map(str::to_string)).collect();
            d.target_store = Some(Box::new(FakeStore { present }));
        }
        if let Some(hits) = input["target_index_hits"].as_array() {
            let hits: Vec<String> = hits.iter().filter_map(|p| p.as_str().map(str::to_string)).collect();
            d.target_index = Some(Box::new(move |path, _| hits.iter().any(|h| h == path)));
        }
        if let Some(paths) = input["native_overwrite"].as_array() {
            d.native_overwrite = paths.iter().filter_map(|p| p.as_str().map(str::to_string)).collect();
        }
        d
    }

    fn asset_json(a: &AssetRef, root: &str) -> Value {
        json!({
            "asset_type": a.asset_type, "force_convert": false, "output_subpath": null, "provenance": null,
            "resolution_error": null,
            "resolved_path": a.resolved_path.as_deref().map(|p| normalize(p, root)),
            "source_path": a.source_path,
        })
    }

    /// Replays every golden case of one helper; returns (passed, total, failures).
    fn replay(helper: &str) -> Option<(usize, usize, Vec<String>)> {
        let base = std::env::var_os("MK_PARITY_DIR")?;
        let dir = Path::new(&base).join("b4/params/helpers").join(helper);
        let mut cases: Vec<PathBuf> = fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path()).collect();
        cases.sort();
        let tmp_base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tmp");
        fs::create_dir_all(&tmp_base).unwrap();
        let (mut passed, mut failures) = (0, Vec::new());
        for case_path in &cases {
            let case: Value = serde_json::from_str(&source_vfs::read_to_string(case_path).unwrap()).unwrap();
            let tmp = tempfile::tempdir_in(&tmp_base).unwrap();
            let root = tmp.path().canonicalize().unwrap().to_string_lossy().replace('\\', "/");
            let root = root.strip_prefix("//?/").unwrap_or(&root).to_string();
            let input = &case["input"];
            for file in input["files"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                let path = Path::new(&root).join(file);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, b"").unwrap();
            }
            let assets: Vec<AssetRef> = input["assets"].as_array().into_iter().flatten().map(|a| asset(a, &root)).collect();
            let first_arg = &input["args"][0];
            let target = first_arg["asset"].as_u64().map(|i| &assets[i as usize]);
            let d = dedupe_for(input, &root);
            let actual = match helper {
                "fx__target_has_asset" => json!(d.has_asset(target.unwrap())),
                "fx__asset_output_subpath" => json!(d.asset_output_subpath(target.unwrap())),
                "fx__asset_output_path" => json!(normalize(&d.asset_output_path(target.unwrap()).to_string_lossy(), &root)),
                "fx__asset_output_root_subpath" => json!(d.asset_output_root_subpath(first_arg.as_str().unwrap())),
                "fx__asset_data_subpath" => json!(asset_data_subpath(target.unwrap())),
                "fx__expand_animation_dirs" => {
                    let dir = first_arg.as_str().map(|s| PathBuf::from(sub(s, &root)));
                    Value::Array(expand_animation_dirs(&assets, dir.as_deref()).iter().map(|a| asset_json(a, &root)).collect())
                }
                other => panic!("no replay for {other}"),
            };
            let expected = case["expected"].clone();
            if actual == expected {
                passed += 1;
            } else {
                failures.push(format!("{}: expected {expected} got {actual}", case["name"]));
            }
        }
        Some((passed, cases.len(), failures))
    }

    #[test]
    fn replay_helper_goldens() {
        let helpers = [
            "fx__target_has_asset",
            "fx__asset_output_subpath",
            "fx__asset_output_path",
            "fx__asset_output_root_subpath",
            "fx__asset_data_subpath",
            "fx__expand_animation_dirs",
        ];
        let mut bad = Vec::new();
        for helper in helpers {
            let Some((passed, total, failures)) = replay(helper) else {
                eprintln!("skipped: MK_PARITY_DIR is not set");
                return;
            };
            eprintln!("{helper}: {passed}/{total}");
            bad.extend(failures);
        }
        assert!(bad.is_empty(), "{}", bad.join("\n"));
    }

    #[test]
    fn side_effects_remove_stale_copy_and_track() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src.nif");
        fs::write(&src, b"x").unwrap();
        let mut d = TargetDedupe { mod_path: tmp.path().join("mod"), ..Default::default() };
        let a = AssetRef {
            asset_type: "nif".into(),
            source_path: "A/x.nif".into(),
            resolved_path: Some(src.to_string_lossy().into_owned()),
            ..Default::default()
        };
        assert!(!d.remove_stale_output(&a).unwrap());
        d.copy_as_is(&a).unwrap();
        assert!(d.asset_already_in_mod(&a));
        assert!(d.remove_stale_output(&a).unwrap());
        assert!(!d.asset_already_in_mod(&a));
        d.track(&a, "skip", "");
        d.track(&a, "skip", "base game");
        assert_eq!(d.asset_map["A/x.nif"]["reason"], "base game");
    }
}
