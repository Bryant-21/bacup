use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

use bsarchive_native::archive_api::{ArchiveReader, list_archive_files, replace_members_in_place};
use nif_core_native::model::{NifFile, NifValue};
use rayon::prelude::*;

const SAMPLE_FILES: usize = 20;

#[derive(Default)]
pub struct ModelCheck {
    pub models: usize,
    /// `(model, fault)`, sorted.
    pub faults: Vec<(String, String)>,
}

impl ModelCheck {
    /// `None` when every model is sound.
    pub fn failure(&self) -> Option<String> {
        if self.faults.is_empty() {
            return None;
        }
        let files = self.files();
        Some(format!(
            "{} of {} converted model(s) would crash or hang Fallout 4: {}; first files: {}",
            files.len(),
            self.models,
            self.kinds(),
            sample(&files),
        ))
    }

    fn files(&self) -> Vec<&str> {
        let mut files: Vec<&str> = self.faults.iter().map(|(file, _)| file.as_str()).collect();
        files.dedup();
        files
    }

    fn kinds(&self) -> String {
        let mut kinds: BTreeMap<&str, usize> = BTreeMap::new();
        for (_, fault) in &self.faults {
            *kinds.entry(fault.split(" (block").next().unwrap_or(fault)).or_default() += 1;
        }
        kinds.iter().map(|(kind, count)| format!("{kind} x{count}")).collect::<Vec<_>>().join(", ")
    }
}

fn sample(files: &[&str]) -> String {
    files.iter().take(SAMPLE_FILES).copied().collect::<Vec<_>>().join(", ")
}

/// Every model `leave_out_faulty_models` replaced, with its fault; in the run's report folder.
const LEFT_OUT_LIST: &str = "left_out_models.tsv";

/// Puts an empty model in the place of every faulty one, loose and packed, so none ships and the run goes on. An empty model
/// rather than none: the records still find a file, and a packed archive keeps its size and index. Returns the failures and
/// the warnings for the player.
pub fn leave_out_faulty_models(roots: &[PathBuf], report_dir: &Path, workers: usize) -> Result<(Vec<String>, Vec<String>), String> {
    let mut check = check_models(roots, workers)?;
    let list = report_dir.join(LEFT_OUT_LIST);
    if let Err(error) = std::fs::remove_file(&list)
        && error.kind() != std::io::ErrorKind::NotFound
    {
        return Err(format!("{}: {error}", list.display()));
    }
    let mut failures = Vec::new();
    // Actors are drawn on the bones of their skeleton file: an empty one is no safe stand-in.
    let (skeletons, others) = std::mem::take(&mut check.faults).into_iter().partition(|(model, _)| is_skeleton(model));
    check.faults = skeletons;
    if !check.faults.is_empty() {
        failures.push(format!(
            "{} skeleton(s) would crash Fallout 4 and cannot be left out, because the creatures that use them need them: {} ({}). \
             Turn off the mod they come from and convert again.",
            check.files().len(),
            sample(&check.files()),
            check.kinds(),
        ));
    }
    check.faults = others;
    if check.faults.is_empty() {
        return Ok((failures, Vec::new()));
    }
    let files = check.files();
    replace_models(roots, &files)?;
    let lines: String = check.faults.iter().map(|(model, fault)| format!("{model}\t{fault}\n")).collect();
    std::fs::write(&list, lines).map_err(|error| format!("{}: {error}", list.display()))?;
    let warning = format!(
        "{} of {} models were left out because they would crash or freeze Fallout 4. The things that use them are in the game, but you cannot \
         see or touch them. Everything else was converted. Left out: {}{}. All of them, with the reason: {}. Reasons: {}",
        files.len(),
        check.models,
        sample(&files),
        if files.len() > SAMPLE_FILES { format!(" and {} more", files.len() - SAMPLE_FILES) } else { String::new() },
        list.display(),
        check.kinds(),
    );
    Ok((failures, vec![warning]))
}

fn is_skeleton(model: &str) -> bool {
    Path::new(model).file_name().is_some_and(|name| name.to_string_lossy().to_ascii_lowercase().contains("skeleton"))
}

fn empty_model() -> Result<Vec<u8>, String> {
    let mut nif = NifFile::new("fo4");
    nif.blocks[0].set_field("Name", NifValue::String("Empty".into()));
    nif.to_bytes().map_err(|error| error.to_string())
}

fn replace_models(roots: &[PathBuf], models: &[&str]) -> Result<(), String> {
    let empty = empty_model()?;
    let mut keys = HashSet::new();
    for model in models.iter().map(Path::new) {
        let Some(relative) = roots.iter().find_map(|root| model.strip_prefix(root).ok()) else {
            keys.insert(archive_key(model));
            continue;
        };
        // Removed first: the file may be a link to one outside the output.
        std::fs::remove_file(model).and_then(|()| std::fs::write(model, &empty)).map_err(|error| format!("{}: {error}", model.display()))?;
        keys.insert(archive_key(relative));
    }
    for root in roots {
        for entry in walkdir::WalkDir::new(root) {
            let entry = entry.map_err(|error| error.to_string())?;
            if !is(entry.path(), "ba2") {
                continue;
            }
            let packed: HashSet<String> = list_archive_files(entry.path())?.into_iter().filter(|name| keys.contains(&archive_key(Path::new(name)))).collect();
            if !packed.is_empty() {
                replace_members_in_place(entry.path(), &packed, &empty)?;
            }
        }
    }
    Ok(())
}

/// The loose models of a finished run and its archives, which a direct deploy packs straight into `archive_dir`.
pub fn output_models(output_root: &Path, archive_dir: &Path, archive_name: &str) -> Vec<PathBuf> {
    let prefix = format!("{archive_name} - ").to_ascii_lowercase();
    let archives = std::fs::read_dir(archive_dir).into_iter().flatten().flatten().map(|entry| entry.path()).filter(|path| {
        is(path, "ba2") && path.file_name().is_some_and(|name| name.to_string_lossy().to_ascii_lowercase().starts_with(&prefix))
    });
    std::iter::once(output_root.join("data")).filter(|data| data.is_dir()).chain(archives).collect()
}

fn is(path: &Path, extension: &str) -> bool {
    path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case(extension))
}

fn archive_key(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/").to_ascii_lowercase()
}

/// New Vegas and Fallout 3 ship their distant terrain under `landscape/lod`. FO4 loads its own from `meshes/terrain`.
fn fo4_loads(model: &Path) -> bool {
    is(model, "nif") && !archive_key(model).contains("/landscape/lod/")
}

/// Reads back every NIF in `roots`: folders (with the archives in them), archives or single files. An archived NIF that also
/// lies loose under a root is read once.
pub fn check_models(roots: &[PathBuf], workers: usize) -> Result<ModelCheck, String> {
    let mut files = Vec::new();
    let mut loose_keys = HashSet::new();
    for root in roots {
        for entry in walkdir::WalkDir::new(root) {
            let entry = entry.map_err(|error| error.to_string())?;
            if !entry.file_type().is_file() {
                continue;
            }
            if let Ok(relative) = entry.path().strip_prefix(root) {
                loose_keys.insert(archive_key(relative));
            }
            files.push(entry.into_path());
        }
    }
    let pool = rayon::ThreadPoolBuilder::new().num_threads(workers.max(1)).build().map_err(|error| error.to_string())?;
    pool.install(|| {
        let loose: Vec<_> = files.iter().filter(|path| fo4_loads(path)).collect();
        let mut check = ModelCheck { models: loose.len(), faults: Vec::new() };
        check.faults = loose
            .par_iter()
            .map(|path| {
                let bytes = std::fs::read(path).map_err(|error| format!("{}: {error}", path.display()))?;
                Ok(model_faults(&path.to_string_lossy(), &bytes))
            })
            .collect::<Result<Vec<_>, String>>()?
            .concat();
        for archive in files.iter().filter(|path| is(path, "ba2")) {
            let reader = ArchiveReader::open(archive)?;
            let names: Vec<String> = reader
                .list_files()
                .into_iter()
                .filter(|name| fo4_loads(Path::new(name)) && !loose_keys.contains(&archive_key(Path::new(name))))
                .collect();
            check.models += names.len();
            let found = names
                .par_chunks(64)
                .map(|names| {
                    let mut faults = Vec::new();
                    reader.visit_files(names, |name, bytes| {
                        faults.extend(model_faults(name, bytes));
                        Ok(())
                    })?;
                    Ok(faults)
                })
                .collect::<Result<Vec<_>, String>>()?;
            check.faults.extend(found.concat());
        }
        check.faults.sort_unstable();
        Ok(check)
    })
}

fn model_faults(name: &str, bytes: &[u8]) -> Vec<(String, String)> {
    let faults = nif_core_native::fo4_layout::faults(bytes).unwrap_or_else(|error| vec![format!("unreadable: {error}")]);
    faults.into_iter().map(|fault| (name.to_owned(), fault)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model(sound: bool) -> Vec<u8> {
        let mut nif = NifFile::new("fo4");
        let modifier = nif.add_block("NiPSysGrowFadeModifier", None);
        if !sound {
            nif.blocks[modifier].fields.shift_remove("Base Scale");
        }
        nif.to_bytes().unwrap()
    }

    #[test]
    fn a_short_block_is_reported_from_loose_and_archived_models() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data/Meshes/A");
        std::fs::create_dir_all(&data).unwrap();
        for (name, sound) in [("good.nif", true), ("bad.nif", false)] {
            std::fs::write(data.join(name), model(sound)).unwrap();
        }
        let packed = dir.path().join("packed.nif");
        std::fs::write(&packed, model(false)).unwrap();
        let entries = ["Meshes/A/bad.nif", "Meshes/A/archived.nif", "Meshes/FNV/Landscape/LOD/W/w.level4.nif"].map(|name| (packed.to_string_lossy().into_owned(), name.to_owned()));
        let archive = dir.path().join("Mod - Main.ba2");
        bsarchive_native::archive_api::pack_archive_entries_impl(entries.to_vec(), &archive, "fo4", true, 1, false, None, Some(1)).unwrap();
        std::fs::copy(&archive, dir.path().join("Other - Main.ba2")).unwrap();

        let check = check_models(&output_models(dir.path(), dir.path(), "Mod"), 2).unwrap();
        assert_eq!(check.models, 3, "the loose twin of an archived model is read once, another mod's archive not at all");
        assert_eq!(check.faults.len(), 2);
        let failure = check.failure().unwrap();
        assert!(failure.starts_with("2 of 3 converted model(s)") && failure.contains("NiPSysGrowFadeModifier ends before Base Scale x2"), "{failure}");

        assert!(check_models(&[dir.path().join("missing")], 2).is_err(), "a mistyped path is not a sound folder");
    }

    #[test]
    fn faulty_models_are_replaced_loose_and_packed_and_a_skeleton_stops_the_run() {
        for compress in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let data = dir.path().join("data/Meshes/A");
            std::fs::create_dir_all(&data).unwrap();
            let good = model(true);
            std::fs::write(data.join("good.nif"), &good).unwrap();
            // Linked, as a cached output may be: the other name must keep its bytes.
            let cached = dir.path().join("cached.nif");
            std::fs::write(&cached, model(false)).unwrap();
            std::fs::hard_link(&cached, data.join("bad.nif")).unwrap();
            let entries = [("data/Meshes/A/good.nif", "Meshes/A/good.nif"), ("cached.nif", "Meshes/A/bad.nif"), ("cached.nif", "Meshes/A/packed.nif")]
                .map(|(file, name)| (dir.path().join(file).to_string_lossy().into_owned(), name.to_owned()));
            let archive = dir.path().join("Mod - Main.ba2");
            bsarchive_native::archive_api::pack_archive_entries_impl(entries.to_vec(), &archive, "fo4", compress, 1, true, None, Some(1)).unwrap();
            let size = std::fs::metadata(&archive).unwrap().len();
            let roots = output_models(dir.path(), dir.path(), "Mod");

            let (failures, warnings) = leave_out_faulty_models(&roots, dir.path(), 2).unwrap();

            assert!(failures.is_empty(), "{failures:?}");
            assert!(warnings.len() == 1 && warnings[0].contains("2 of 3 models were left out"), "{warnings:?}");
            assert!(warnings[0].contains("bad.nif") && warnings[0].contains("packed.nif") && !warnings[0].contains("good.nif"), "{warnings:?}");
            let list = std::fs::read_to_string(dir.path().join(LEFT_OUT_LIST)).unwrap();
            assert_eq!(list.lines().count(), 2, "{list}");
            assert_eq!(std::fs::read(&cached).unwrap(), model(false));
            assert_eq!(std::fs::metadata(&archive).unwrap().len(), size, "a redeploy knows the archive by its size");
            let empty = empty_model().unwrap();
            let reader = ArchiveReader::open(&archive).unwrap();
            assert_eq!(reader.read_file("Meshes/A/good.nif").unwrap(), good);
            assert_eq!(reader.read_file("Meshes/A/bad.nif").unwrap(), empty, "the archived twin of a loose model");
            assert_eq!(reader.read_file("Meshes/A/packed.nif").unwrap(), empty);
            assert_eq!(std::fs::read(data.join("bad.nif")).unwrap(), empty);
            drop(reader);
            assert_eq!(leave_out_faulty_models(&roots, dir.path(), 2).unwrap(), (Vec::new(), Vec::new()));
            assert!(!dir.path().join(LEFT_OUT_LIST).exists());

            std::fs::write(data.join("skeleton.nif"), model(false)).unwrap();
            let (failures, warnings) = leave_out_faulty_models(&roots, dir.path(), 2).unwrap();
            assert!(failures.len() == 1 && failures[0].contains("skeleton.nif") && warnings.is_empty(), "{failures:?} {warnings:?}");
        }
    }
}
