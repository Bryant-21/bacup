use std::fs;
use std::path::{Path, PathBuf};

use esp_authoring_core::error::EspError;
use esp_authoring_core::mod_authoring;

use crate::error::BuildError;
use crate::hooks::BuildHooks;

const DEFAULT_GAME: &str = "fo4";

#[derive(Debug, Default)]
pub struct NativeHooks;

fn esp_error(err: EspError) -> BuildError {
    BuildError::Message(err.to_string())
}

fn io_error(path: &Path, source: std::io::Error) -> BuildError {
    BuildError::Io { path: path.to_path_buf(), source }
}

fn first_word_after(text: &str, key: &str) -> Option<String> {
    let head: String = text.chars().take(2048).collect();
    head.lines().find_map(|line| line.strip_prefix(key)?.split_whitespace().next().map(str::to_string))
}

fn read_game_file(dir: &Path) -> Option<String> {
    let text = source_vfs::read_to_string(dir.join(".game")).ok()?;
    Some(text.trim().to_ascii_lowercase()).filter(|game| !game.is_empty())
}

/// `.game` in the authoring dir or up to three ancestors (`<mod>/patches/<name>/yaml`),
/// else the `game:` key of plugin.yaml, else `DEFAULT_GAME` from the environment, else fo4.
fn resolve_game(authoring_dir: &Path) -> String {
    let start = if source_vfs::is_file(&authoring_dir) { authoring_dir.parent() } else { Some(authoring_dir) };
    if let Some(game) = start.into_iter().flat_map(|dir| dir.ancestors().take(4)).find_map(read_game_file) {
        return game;
    }
    if let Ok(text) = source_vfs::read_to_string(authoring_dir.join("plugin.yaml"))
        && let Some(game) = first_word_after(&text, "game:")
    {
        return game.trim_matches(['"', '\'']).to_ascii_lowercase();
    }
    std::env::var("DEFAULT_GAME")
        .ok()
        .map(|game| game.trim().to_ascii_lowercase())
        .filter(|game| !game.is_empty())
        .unwrap_or_else(|| DEFAULT_GAME.to_string())
}

fn render_row(row: &serde_json::Value) -> String {
    let field = |key: &str| row.get(key).map(|v| v.as_str().map_or_else(|| v.to_string(), str::to_string)).unwrap_or_default();
    format!("{}:{} [{}] \u{2014} {}", field("file"), field("line"), field("formkey"), field("reason"))
}

/// Plugin whose archive carries [`nif_core_native::skin::first_person_arms::FO4_ARMS`] and [`nif_core_native::skin::synth_heads::SYNTH_HEADS`].
const FO4_ARMS_PLUGIN: &str = "FusionFramework";

/// Reads Fallout 4's own meshes from `data_folder`: loose, else from `Fallout4 - Meshes.ba2`.
fn fo4_meshes(data_folder: &Path) -> impl Fn(&str) -> Result<nif_core_native::model::NifFile, String> {
    let data_folder = data_folder.to_path_buf();
    let archive = std::cell::OnceCell::new();
    move |member: &str| {
        let loose = data_folder.join(member);
        if source_vfs::is_file(&loose) {
            return nif_core_native::model::NifFile::load(loose).map_err(|e| e.to_string());
        }
        let reader = archive
            .get_or_init(|| bsarchive_native::archive_api::ArchiveReader::open(&data_folder.join("Fallout4 - Meshes.ba2")))
            .as_ref()
            .map_err(|e: &String| e.clone())?;
        nif_core_native::model::NifFile::from_bytes(&reader.read_file(member)?, None).map_err(|e| e.to_string())
    }
}

/// Cuts `SYNTH_HEADS` from the meshes in `data_folder` into `out_root/SYNTH_HEADS_DIR`; returns the files written.
fn write_fo4_synth_heads(data_folder: &Path, out_root: &Path) -> Result<Vec<PathBuf>, String> {
    use nif_core_native::skin::synth_heads::{SYNTH_HEADS, SYNTH_HEADS_DIR, synth_head};
    let load = fo4_meshes(data_folder);
    let folder = out_root.join(SYNTH_HEADS_DIR);
    fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
    SYNTH_HEADS
        .iter()
        .map(|head| {
            let path = folder.join(head.file);
            synth_head(head, &load)?.save(Some(path.clone())).map_err(|e| format!("{}: {e}", head.file))?;
            Ok(path)
        })
        .collect()
}

/// Cuts Fallout 4's own first-person arms (`FO4_ARMS`) from `data_folder` (loose, else `Fallout4 - Meshes.ba2`) into
/// `out_root/FO4_ARMS_DIR`; returns each file written with its shapes, or the failures.
pub fn write_fo4_first_person_arms(
    data_folder: &Path,
    out_root: &Path,
) -> Result<Vec<(PathBuf, Vec<nif_core_native::skin::first_person_arms::ArmShape>)>, String> {
    use nif_core_native::skin::first_person_arms::{FO4_ARMS, FO4_ARMS_DIR, fo4_arms};
    let load = fo4_meshes(data_folder);
    let folder = FO4_ARMS_DIR.split('/').fold(out_root.to_path_buf(), |path, part| path.join(part));
    let (mut written, mut failed) = (Vec::new(), Vec::new());
    for arms in FO4_ARMS {
        let path = folder.join(arms.file);
        let made = fo4_arms(arms, &load).and_then(|(mut nif, shapes)| {
            fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
            nif.save(Some(path.clone())).map_err(|e| e.to_string())?;
            Ok(shapes)
        });
        match made {
            Ok(shapes) => written.push((path, shapes)),
            Err(error) => failed.push(format!("{}: {error}", arms.file)),
        }
    }
    if failed.is_empty() { Ok(written) } else { Err(format!("{} written; failed: {}", written.len(), failed.join("; "))) }
}

impl BuildHooks for NativeHooks {
    fn generate_game_derived_meshes(&self, plugin: &str, data_dir: &Path, data_folder: &Path) -> Result<Vec<PathBuf>, BuildError> {
        if !plugin.eq_ignore_ascii_case(FO4_ARMS_PLUGIN) {
            return Ok(Vec::new());
        }
        // A deploy to a mod manager folder names no game Data dir: fall back to FO4_DIR, then the detected install.
        let has_meshes = |data: &Path| source_vfs::is_file(&data.join("Fallout4 - Meshes.ba2"));
        let data_folder = Some(data_folder.to_path_buf())
            .filter(|data| has_meshes(data))
            .or_else(|| std::env::var_os("FO4_DIR").map(|root| Path::new(&root).join("Data")).filter(|data| has_meshes(data)))
            .or_else(|| mk_core::path_detector::detect_game_path("fo4").map(|root| Path::new(&root).join("Data")))
            .unwrap_or_else(|| data_folder.to_path_buf());
        let data_folder = data_folder.as_path();
        let failed = |what: &str, error: String| BuildError::Message(format!("{what} from {}: {error}", data_folder.display()));
        let arms = write_fo4_first_person_arms(data_folder, data_dir).map_err(|error| failed("first-person arms", error))?;
        let heads = write_fo4_synth_heads(data_folder, data_dir).map_err(|error| failed("synth heads", error))?;
        Ok(arms.into_iter().map(|(path, _)| path).chain(heads).collect())
    }

    fn validate_authoring(&self, authoring_dir: &Path) -> Result<Vec<String>, BuildError> {
        let (rows, _checked) = mod_authoring::validate_authoring(authoring_dir).map_err(esp_error)?;
        Ok(rows.iter().map(render_row).collect())
    }

    fn build_plugin(&self, authoring_dir: &Path, output: &Path) -> Result<(), BuildError> {
        self.build_plugin_for(authoring_dir, output, &resolve_game(authoring_dir), None)
    }

    fn build_plugin_for(
        &self,
        authoring_dir: &Path,
        output: &Path,
        game: &str,
        data_folder: Option<&Path>,
    ) -> Result<(), BuildError> {
        let data_folder = data_folder.filter(|dir| source_vfs::is_dir(&dir));
        mod_authoring::build_plugin(authoring_dir, output, game, data_folder, None).map(|_| ()).map_err(esp_error)
    }

    fn pack_behavior_xml(&self, xml: &Path, hkx: &Path) -> Result<(), BuildError> {
        let text = source_vfs::read_to_string(xml).map_err(|err| io_error(xml, err))?;
        let bytes = havok_native::api::havok_xml_to_hkx(&text)
            .map_err(|err| BuildError::Message(format!("{}: {err}", xml.display())))?;
        if let Some(parent) = hkx.parent() {
            fs::create_dir_all(parent).map_err(|err| io_error(parent, err))?;
        }
        fs::write(hkx, bytes).map_err(|err| io_error(hkx, err))
    }

    fn resize_textures(
        &self,
        src_dir: &Path,
        dst_dir: &Path,
        max_px: u32,
        ignore: &[&str],
    ) -> Result<(), BuildError> {
        let ignore: Vec<String> = ignore.iter().map(|pattern| (*pattern).to_string()).collect();
        let report = directxtex_native::texture_resize::resize_textures(src_dir, dst_dir, max_px, &ignore);
        if report.failed > 0 {
            return Err(BuildError::Message(format!(
                "texture resize failed for {} file(s): {}",
                report.failed,
                report.errors.join("; ")
            )));
        }
        Ok(())
    }

    fn list_patches(&self, mod_dir: &Path) -> Result<Vec<String>, BuildError> {
        let patches_dir = mod_dir.join("patches");
        if !source_vfs::is_dir(&patches_dir) {
            return Ok(Vec::new());
        }
        let mut names = Vec::new();
        for entry in fs::read_dir(&patches_dir).map_err(|err| io_error(&patches_dir, err))?.flatten() {
            if source_vfs::is_file(&entry.path().join("yaml").join("plugin.yaml")) {
                names.push(entry.file_name().to_string_lossy().into_owned());
            }
        }
        names.sort();
        Ok(names)
    }

    fn patch_yaml_dir(&self, mod_dir: &Path, patch: &str) -> PathBuf {
        mod_dir.join("patches").join(patch).join("yaml")
    }

    fn patch_plugin_name(&self, mod_dir: &Path, patch: &str) -> String {
        let manifest = self.patch_yaml_dir(mod_dir, patch).join("plugin.yaml");
        let text = source_vfs::read(&manifest).map(|bytes| String::from_utf8_lossy(&bytes).into_owned()).unwrap_or_default();
        first_word_after(&text, "plugin:").unwrap_or_else(|| format!("{patch}.esp"))
    }

    fn plugin_ext(&self, mod_dir: &Path, source: Option<&str>) -> String {
        mod_authoring::get_plugin_ext(mod_dir, source.map(Path::new))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// With `FO4_DIR` set: packing a FusionFramework mod puts the first-person arms and the synth heads in its archive.
    #[test]
    fn the_fusion_framework_archive_carries_the_meshes_made_from_the_game() {
        let Some(fo4) = std::env::var_os("FO4_DIR").filter(|root| Path::new(root).join("Data/Fallout4 - Meshes.ba2").is_file()) else { return };
        let root = tempfile::tempdir().unwrap();
        fs::create_dir_all(root.path().join("mods/FusionFramework")).unwrap();
        let mut opts = crate::packer::PackOptions::new("FusionFramework");
        opts.game_dir = fo4.to_string_lossy().into_owned();
        opts.project_root = Some(root.path().to_path_buf());
        crate::packer::pack_mod(&opts, &NativeHooks).unwrap();
        let members = bsarchive_native::archive_api::list_archive_files(&root.path().join("mods/FusionFramework/FusionFramework - Main.ba2")).unwrap();
        let arms = ["synthgen1arms", "synthgen2arms", "valentinearms", "supermutantarms"].map(|file| format!("1stperson/{file}"));
        let heads = ["synthgen1skull", "synthgen2neckmale", "synthgen2neckfemale"].map(|file| format!("synths/{file}"));
        for file in arms.into_iter().chain(heads) {
            let member = format!("meshes/fusionframework/{file}.nif");
            assert!(members.iter().any(|m| m.replace('\\', "/").eq_ignore_ascii_case(&member)), "{member} in {members:?}");
        }
    }
}
