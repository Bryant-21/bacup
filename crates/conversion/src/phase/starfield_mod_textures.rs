//! The textures of a `starfield:fo4` mod run. The main conversion bakes Starfield's textures per material, so nothing it
//! shipped names the files a texture mod replaces. Every game material that samples one is baked again here with the mod's
//! files laid over the game's, to the paths the main conversion wrote.
//!
//! shortcut: distant models keep the look the main conversion baked into their atlas, and a mod's own `.mat` or material
//! database is not read; upgrade when a mod run rebuilds LOD or converts its own materials.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Instant;

use conv_core::plugin::Plugin;
use materials_native::cdb_to_bgsm::materials_sampling;
use materials_native::ce2::Ce2MaterialPayload;
use materials_native::sf_mat_bake::{ModTextures, SfMaterial, convert_modded, material_textures, texture_rel};
use regen_core::{AssetJob, DataPath, ItemFailure, JobCx, JobKey, JobKind, Jobs, SinkError};

use crate::game::Game;
use crate::phase::{LogLevel, PhaseCtx, PhaseError, PhaseEvent};

#[derive(Default)]
pub(crate) struct Rebaked {
    /// The mod's files some game material samples.
    pub sampled: HashSet<PathBuf>,
    pub written: u32,
    pub failed: u32,
}

/// Does nothing unless the run converts a Starfield mod.
pub(crate) fn rebake(ctx: &PhaseCtx<'_>) -> Result<Rebaked, PhaseError> {
    let config = &ctx.run.config;
    if !config.user_mod || ctx.run.source != Game::Starfield || ctx.run.target != Game::Fo4 {
        return Ok(Rebaked::default());
    }
    let mod_textures = mod_textures(&config.user_mod_asset_roots);
    if mod_textures.is_empty() {
        return Ok(Rebaked::default());
    }
    let started = Instant::now();
    let internal = |error: String| PhaseError::Internal(format!("starfield mod textures: {error}"));
    let named = NamedMaterials::read(&config.user_mod_base_masters).map_err(internal)?;
    let folders = crate::embedded::STARFIELD_MATERIAL_FOLDERS.lines().filter(|line| !line.starts_with('#')).chain(named.folders());
    let database = ctx.source_extracted_dir.join("materials").join("materialsbeta.cdb");
    let materials = materials_sampling(&database, folders, |texture| mod_textures.contains_key(texture)).map_err(internal)?;
    ctx.check_cancel()?;

    let sampled = materials.iter().flat_map(|material| material_textures(&material.payload)).filter_map(|texture| mod_textures.get(&texture).cloned()).collect();
    let (namespace, decal_namespace) = (crate::run::base_asset_namespace_for_run(ctx.run), crate::native_starfield::material_namespace(ctx.run));
    let native_assets = crate::run::native_assets_active(ctx.run);
    let jobs: Vec<Rebake<'_>> = materials
        .iter()
        .filter_map(|material| {
            let path = material.path.as_deref()?;
            Some(Rebake {
                source_root: ctx.source_extracted_dir,
                mod_textures: &mod_textures,
                path,
                material: &material.payload,
                namespace: &namespace,
                models: !native_assets,
                ground: named.ground.get(path).map(Vec::as_slice).unwrap_or_default(),
                decal_namespace: named.decals.contains(path).then_some(&decal_namespace),
            })
        })
        .collect();
    let core = crate::phase::nifs::outputs::job_core(ctx);
    let results = Jobs { workers: config.conversion_workers, budget: &core.budget, sink: &core.sink, gpu: None, cancel: ctx.cancel }.run(&jobs);

    let log = |level, message: String| {
        let _ = ctx.run.event_tx.try_send(PhaseEvent::Log { phase: "convert_textures_v2", level, message });
    };
    let mut rebaked = Rebaked { sampled, ..Rebaked::default() };
    for (job, result) in jobs.iter().zip(results) {
        match result {
            Ok(written) => rebaked.written += written,
            Err(ItemFailure::Cancelled) => return Err(PhaseError::Cancelled),
            Err(ItemFailure::Failed(error)) => {
                rebaked.failed += 1;
                log(LogLevel::Error, format!("{}: not baked again with the mod's textures: {error}", job.path));
            }
        }
    }
    let unnamed: Vec<&str> = materials.iter().filter(|material| material.path.is_none()).map(|material| material.payload.name.as_str()).collect();
    if !unnamed.is_empty() {
        log(LogLevel::Warn, format!("{} game material(s) keep their old look, their folder is not known: {}", unnamed.len(), unnamed.join(", ")));
    }
    log(
        LogLevel::Info,
        format!(
            "starfield mod textures: {} of {} file(s) feed {} game material(s); {} baked texture(s) written, {} failed, elapsed_ms={}",
            rebaked.sampled.len(),
            mod_textures.len(),
            materials.len(),
            rebaked.written,
            rebaked.failed,
            started.elapsed().as_millis()
        ),
    );
    Ok(rebaked)
}

/// Loose files win over the mod's archives, as the game loads them: `roots` lists them in that order.
fn mod_textures(roots: &[PathBuf]) -> ModTextures {
    let mut textures = ModTextures::new();
    for root in roots {
        for file in source_vfs::walk_files(root.join("textures")) {
            if let Some(name) = file.strip_prefix(root).ok().map(|relative| texture_rel(&relative.to_string_lossy())).filter(|name| name.ends_with(".dds")) {
                textures.entry(name).or_insert(file);
            }
        }
    }
    textures
}

/// The game's materials the main conversion bakes under other names too, by `materials/a/b.mat`.
#[derive(Default)]
struct NamedMaterials {
    decals: HashSet<String>,
    /// Material to the `textures/terrain/starfield/<layer>` its ground layers draw.
    ground: BTreeMap<String, Vec<String>>,
}

impl NamedMaterials {
    fn read(plugins: &[PathBuf]) -> Result<Self, String> {
        let mut named = Self::default();
        for path in plugins {
            let plugin = Plugin::open(path).map_err(|error| format!("{}: {error}", path.display()))?;
            named.decals.extend(plugin.form_ids(b"PDCL").iter().filter_map(|&decal| conv_rules_starfield::translate::decals::material(&plugin, decal)).map(|material| material_key(&material)));
            for layer in plugin.form_ids(b"LTEX").iter().filter_map(|&layer| plugin.read(layer)) {
                let text = |sig| layer.first(sig).map(|data| String::from_utf8_lossy(data).trim_end_matches('\0').to_owned());
                if let (Some(name), Some(material)) = (text(b"EDID"), text(b"BNAM")) {
                    let prefix = format!("textures/terrain/starfield/{}", crate::terrain_textures::ltex_walk::safe_name(&name));
                    named.ground.entry(material_key(&material)).or_default().push(prefix);
                }
            }
        }
        Ok(named)
    }

    fn folders(&self) -> impl Iterator<Item = &str> {
        self.decals.iter().chain(self.ground.keys()).filter_map(|path| Some(path.strip_prefix("materials/")?.rsplit_once('/').map_or("", |(folder, _)| folder)))
    }
}

fn material_key(path: &str) -> String {
    let path = path.trim().replace('\\', "/").to_ascii_lowercase();
    let path = path.strip_prefix("data/").unwrap_or(&path);
    format!("materials/{}", path.strip_prefix("materials/").unwrap_or(path))
}

struct Rebake<'a> {
    source_root: &'a Path,
    mod_textures: &'a ModTextures,
    path: &'a str,
    material: &'a Ce2MaterialPayload,
    namespace: &'a str,
    /// The models' own bake; with native assets they read the mod's textures by name instead.
    models: bool,
    ground: &'a [String],
    decal_namespace: Option<&'a String>,
}

impl AssetJob for Rebake<'_> {
    const KIND: JobKind = JobKind::Material;
    type Out = u32;

    fn key(&self) -> JobKey {
        JobKey::new(Self::KIND, format!("starfield mod textures {}", self.path).as_bytes(), &[])
    }

    fn estimate(&self) -> u64 {
        // A 4096² source is 64 MiB decoded; the four maps are rendered together.
        (material_textures(self.material).count() as u64 + 4) * 64 * regen_core::budget::MIB
    }

    fn run(&self, cx: &JobCx<'_>) -> Result<u32, ItemFailure> {
        self.bake(cx).map_err(ItemFailure::Failed)
    }
}

impl Rebake<'_> {
    fn bake(&self, cx: &JobCx<'_>) -> Result<u32, String> {
        let mut written = 0;
        let mut put = |path: &str, bytes: &[u8]| {
            let at = DataPath::new(path).map_err(|error| error.to_string())?;
            match cx.sink().put(&at, bytes, cx.by()) {
                Ok(_) => written += 1,
                // Materials share the maps they use unchanged: the same bytes each time.
                Err(SinkError::Duplicate { .. }) => {}
                Err(error) => return Err(error.to_string()),
            }
            Ok(())
        };
        if self.models || !self.ground.is_empty() {
            let baked = convert_modded(self.material, self.source_root, self.path, self.namespace, self.mod_textures)?;
            if self.models {
                baked.textures.iter().try_for_each(|texture| put(&texture.path, &texture.bytes))?;
            }
            if let SfMaterial::Bgsm(material) = &baked.material {
                for (suffix, slot) in [("d", &material.DiffuseTexture), ("n", &material.NormalTexture), ("s", &material.SmoothSpecTexture)] {
                    let Some(texture) = baked.textures.iter().find(|texture| texture.path.strip_prefix("textures/") == Some(slot.as_str())) else { continue };
                    self.ground.iter().try_for_each(|layer| put(&format!("{layer}_{suffix}.dds"), &texture.bytes))?;
                }
            }
        }
        if let Some(namespace) = self.decal_namespace {
            // As `starfield_decals` bakes it: a texture set takes a lit material only.
            let mut lit = self.material.clone();
            lit.surface.effect = false;
            let baked = convert_modded(&lit, self.source_root, self.path, namespace, self.mod_textures)?;
            baked.textures.iter().try_for_each(|texture| put(&texture.path, &texture.bytes))?;
        }
        Ok(written)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::merge_sources::test_util::{rec, write_test_plugin};
    use crate::phase::{Phase, materials_v2::ConvertMaterialsV2Phase, textures_v2::ConvertTexturesV2Phase};
    use crate::run::{RunConfig, RunError, RunParams, create_run};
    use esp_authoring_core::plugin_runtime::ParsedSubrecord;
    use std::sync::atomic::AtomicBool;

    const COLOR: &str = "setdressing/bar_items/crate_color.dds";
    const METAL: &str = "setdressing/bar_items/crate_metal.dds";
    const OTHER: &str = "setdressing/bar_items/other_color.dds";
    const CRATE: &str = "materials/setdressing/bar_items/crate.mat";

    fn dds(root: &Path, texture: &str, rgb: [u8; 3]) -> PathBuf {
        let path = root.join("textures").join(texture);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let pixels = [rgb[0], rgb[1], rgb[2], 255].repeat(8 * 8);
        std::fs::write(&path, directxtex_native::encode_dds_rgba8_array(8, 8, &[&pixels], "BC1_UNORM", false, false).unwrap()).unwrap();
        path
    }

    fn game(root: &Path) {
        dds(root, COLOR, [200, 40, 40]);
        dds(root, METAL, [255; 3]);
        dds(root, OTHER, [40, 40, 200]);
        let cdb = materials_native::synthetic::synthetic_cdb(&[
            (CRATE, &[(0, COLOR), (4, METAL)]),
            ("materials/setdressing/bar_items/plain.mat", &[(0, COLOR)]),
            ("materials/setdressing/bar_items/other.mat", &[(0, OTHER), (4, METAL)]),
            // Folders only the plugin names.
            ("materials/b21decals/stain.mat", &[(0, COLOR), (4, METAL)]),
            ("materials/b21terrain/rock.mat", &[(0, COLOR), (4, METAL)]),
        ]);
        std::fs::create_dir_all(root.join("materials")).unwrap();
        std::fs::write(root.join("materials/materialsbeta.cdb"), cdb).unwrap();
    }

    fn master(dir: &Path) -> PathBuf {
        let sub = |signature: &str, data: Vec<u8>| ParsedSubrecord { signature: signature.into(), data: data.into(), semantic_type: None };
        let path = b"Materials\\b21decals\\Stain.mat\0";
        let form = [&0u32.to_le_bytes()[..], &(path.len() as u16).to_le_bytes(), path].concat();
        let chunk = |tag: &[u8; 4], data: &[u8]| [tag.as_slice(), &(data.len() as u32).to_le_bytes(), data].concat();
        let mut decal = rec("PDCL", 0x800, "Stain");
        decal.subrecords.push(sub("DODT", 0x801u32.to_le_bytes().to_vec()));
        let mut material = rec("MTPT", 0x801, "");
        material.subrecords.push(sub("REFL", [chunk(b"BETH", &[4, 0, 0, 0, 1, 0, 0, 0]), chunk(b"OBJT", &form)].concat()));
        let mut layer = rec("LTEX", 0x802, "LRock 01");
        layer.subrecords.push(sub("BNAM", b"Materials\\b21terrain\\Rock.mat\0".to_vec()));
        write_test_plugin(dir, "Game.esm", "starfield", vec![decal, material, layer])
    }

    /// Every file the phase shipped, by lower-case path.
    fn convert(phase: &dyn Phase, source: &Path, output: &Path, config: RunConfig, params: serde_json::Value) -> BTreeMap<String, Vec<u8>> {
        let config = RunConfig { output_plugin_name: "Out.esp".into(), source_extracted_dir: Some(source.into()), ..config };
        let run = RunParams { source: Game::Starfield, target: Game::Fo4, source_handle_id: 9999, target_handle_id: 9998, master_handle_ids: vec![], config };
        let report = create_run(run)
            .unwrap()
            .with(|run| {
                let cancel = AtomicBool::new(false);
                let mut ctx =
                    PhaseCtx { run, mod_path: output, source_extracted_dir: source, target_extracted_dir: None, target_data_dir: None, params: &params, cancel: &cancel };
                phase.run(&mut ctx).map_err(|error| RunError::InvalidConfig(error.to_string()))
            })
            .unwrap();
        assert_eq!(report.items_failed, 0);
        let data = output.join("data");
        source_vfs::walk_files(&data)
            .into_iter()
            .map(|file| (file.strip_prefix(&data).unwrap().to_string_lossy().replace('\\', "/").to_ascii_lowercase(), std::fs::read(&file).unwrap()))
            .collect()
    }

    /// A mod that replaces [`COLOR`] and adds a texture of its own.
    fn convert_mod(temp: &Path, native_assets: bool) -> BTreeMap<String, Vec<u8>> {
        let (source, own) = (temp.join("game"), temp.join("mod"));
        game(&source);
        let textures = [dds(&own, COLOR, [40, 200, 40]), dds(&own, "b21/new_color.dds", [90; 3])];
        let config = RunConfig { native_assets, user_mod: true, user_mod_asset_roots: vec![own], user_mod_base_masters: vec![master(temp)], ..Default::default() };
        convert(&ConvertTexturesV2Phase, &source, &temp.join("out"), config, serde_json::json!({"textures": textures, "source_extracted": source, "use_gpu": false}))
    }

    const DECAL_AND_GROUND: [&str; 4] = [
        "textures/starfield/materials/b21decals/stain_d.dds",
        "textures/starfield/materials/b21decals/stain_s.dds",
        "textures/terrain/starfield/lrock01_d.dds",
        "textures/terrain/starfield/lrock01_s.dds",
    ];

    #[test]
    fn a_replaced_colour_ships_every_bake_it_feeds_and_nothing_else_of_the_game() {
        let temp = tempfile::tempdir().unwrap();
        let shipped = convert_mod(temp.path(), false);
        let (own, game): (Vec<&str>, Vec<&str>) = shipped.keys().map(String::as_str).partition(|path| path.starts_with("textures/b21/"));
        let mut expected = vec![
            "textures/materials/b21decals/stain_d.dds",
            "textures/materials/b21decals/stain_s.dds",
            "textures/materials/b21terrain/rock_d.dds",
            "textures/materials/b21terrain/rock_s.dds",
            "textures/materials/setdressing/bar_items/crate_d.dds",
            "textures/materials/setdressing/bar_items/crate_s.dds",
            // `plain.mat` uses the colour unchanged, under its own name.
            "textures/setdressing/bar_items/crate_color.dds",
        ];
        expected.extend(DECAL_AND_GROUND);
        expected.sort_unstable();
        assert_eq!(game, expected);
        assert!(own.contains(&"textures/b21/new_d.dds"), "a texture no game material samples converts as before: {own:?}");

        // The main conversion of a game that came with the mod's file.
        let patched = temp.path().join("patched");
        self::game(&patched);
        dds(&patched, COLOR, [40, 200, 40]);
        let materials: Vec<_> = ["setdressing/bar_items/crate", "setdressing/bar_items/plain", "b21decals/stain", "b21terrain/rock"]
            .map(|name| serde_json::json!({"source_path": format!("materials/{name}.mat")}))
            .into();
        let mut main = convert(&ConvertMaterialsV2Phase, &patched, &temp.path().join("main"), RunConfig::default(), serde_json::json!({"materials": materials}));
        main.retain(|path, _| path.starts_with("textures/"));
        assert!(main.remove("textures/materials/setdressing/bar_items/plain_s.dds").is_some(), "the colour does not feed it, so the mod ships none");
        assert_eq!(main.len(), 7);
        for (path, bytes) in main {
            assert!(shipped.get(&path) == Some(&bytes), "{path}");
        }
    }

    #[test]
    fn with_native_assets_the_mods_file_ships_as_it_is_beside_the_decals_and_ground_it_feeds() {
        let temp = tempfile::tempdir().unwrap();
        let shipped = convert_mod(temp.path(), true);
        let mut expected = vec!["textures/b21/new_color.dds", "textures/setdressing/bar_items/crate_color.dds"];
        expected.extend(DECAL_AND_GROUND);
        expected.sort_unstable();
        assert_eq!(shipped.keys().collect::<Vec<_>>(), expected);
        assert_eq!(shipped["textures/setdressing/bar_items/crate_color.dds"], std::fs::read(temp.path().join("mod/textures").join(COLOR)).unwrap());
    }
}
