//! Install/deploy debug audit: is a mod's ESM + BA2 shards deployed and registered in the runtime INI's `[Archive]`
//! lists? [`ArchiveRegistry`] is the seam to the `mk_build` INI and archive code.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// `[Archive]` keys the audit reads: main, animation and texture index lists.
pub const ARCHIVE_KEYS: [&str; 3] = ["SResourceArchiveList", "SResourceArchiveList2", "sResourceIndexFileList"];

pub trait ArchiveRegistry {
    /// Generated BA2/BSA shards of `mod_name` in `deploy_dir`, sorted by lower-cased name.
    fn discover_mod_archives(&self, deploy_dir: &Path, mod_name: &str) -> Vec<PathBuf>;
    /// Archive names listed under each of `keys` in the INI's `[Archive]` section (absent keys omitted).
    fn archive_ini_values_by_key(&self, ini_path: &Path, keys: &[&str]) -> Vec<(String, Vec<String>)>;
    /// Archives in the managed keys that belong to one of `plugin_names` (`<plugin stem> - *.ba2`).
    fn ini_archive_names_for_plugins(&self, plugin_names: &[String], ini_path: &Path) -> Vec<String>;
    /// Replaces the plugins' entries with `archive_names`, seeding from `base_ini_path` if needed.
    fn reconcile_runtime_archive_ini_entries(&self, archive_names: &[String], plugin_names: &[String], ini_path: &Path, base_ini_path: &Path);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArchiveKind {
    Esm,
    Ba2,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArchiveAuditRow {
    pub name: String,
    pub kind: ArchiveKind,
    pub deployed: bool,
    /// `None` for the ESM row, or when the INI is absent.
    pub registered: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArchiveAuditReport {
    pub deploy_dir: PathBuf,
    pub ini_path: Option<PathBuf>,
    pub rows: Vec<ArchiveAuditRow>,
    pub missing_registration: Vec<String>,
    pub stale_registration: Vec<String>,
    pub note: Option<String>,
}

pub fn audit_archive_ini(
    registry: &dyn ArchiveRegistry,
    deploy_dir: &Path,
    ini_path: Option<&Path>,
    mod_name: &str,
    plugin_name: &str,
) -> ArchiveAuditReport {
    let mut rows = vec![ArchiveAuditRow {
        name: plugin_name.to_string(),
        kind: ArchiveKind::Esm,
        deployed: source_vfs::is_file(deploy_dir.join(plugin_name)),
        registered: None,
    }];

    let mut registered_names: Option<HashSet<String>> = None;
    let mut note = None;
    match ini_path {
        None => note = Some("No INI target for this install location.".to_string()),
        Some(ini) if !source_vfs::is_file(&ini) => note = Some(format!("INI not found: {}", ini.display())),
        Some(ini) => {
            registered_names = Some(
                registry
                    .archive_ini_values_by_key(ini, &ARCHIVE_KEYS)
                    .into_iter()
                    .flat_map(|(_, values)| values)
                    .map(|name| name.to_lowercase())
                    .collect(),
            );
        }
    }

    let archive_names: Vec<String> = registry
        .discover_mod_archives(deploy_dir, mod_name)
        .iter()
        .filter_map(|path| path.file_name())
        .map(|name| name.to_string_lossy().into_owned())
        .collect();

    let mut stale_registration = Vec::new();
    if let (Some(_), Some(ini)) = (&registered_names, ini_path) {
        let deployed: HashSet<String> = archive_names.iter().map(|n| n.to_lowercase()).collect();
        stale_registration = registry
            .ini_archive_names_for_plugins(&[plugin_name.to_string()], ini)
            .into_iter()
            .filter(|name| !deployed.contains(&name.to_lowercase()))
            .collect();
    }

    let mut missing_registration = Vec::new();
    for name in archive_names {
        let registered = registered_names.as_ref().map(|set| set.contains(&name.to_lowercase()));
        if registered == Some(false) {
            missing_registration.push(name.clone());
        }
        rows.push(ArchiveAuditRow { name, kind: ArchiveKind::Ba2, deployed: true, registered });
    }

    ArchiveAuditReport {
        deploy_dir: deploy_dir.to_path_buf(),
        ini_path: ini_path.map(Path::to_path_buf),
        rows,
        missing_registration,
        stale_registration,
        note,
    }
}

fn unique_archive_names(names: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    names
        .iter()
        .map(|name| Path::new(name).file_name().map_or_else(|| name.clone(), |f| f.to_string_lossy().into_owned()))
        .filter(|name| seen.insert(name.to_lowercase()))
        .collect()
}

/// Replaces this plugin's archive entries with its currently deployed names; returns the names
/// that were not registered before.
pub fn repair_archive_ini(
    registry: &dyn ArchiveRegistry,
    ini_path: &Path,
    base_ini_path: &Path,
    archive_names: &[String],
    plugin_name: &str,
) -> Vec<String> {
    let before: HashSet<String> = registry
        .archive_ini_values_by_key(ini_path, &ARCHIVE_KEYS)
        .into_iter()
        .flat_map(|(_, values)| values)
        .map(|name| name.to_lowercase())
        .collect();
    let current = unique_archive_names(archive_names);
    registry.reconcile_runtime_archive_ini_entries(&current, &[plugin_name.to_string()], ini_path, base_ini_path);
    let mut added: Vec<String> = current.into_iter().filter(|name| !before.contains(&name.to_lowercase())).collect();
    added.sort();
    added
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    struct FakeRegistry {
        lists: RefCell<Vec<(String, Vec<String>)>>,
    }

    impl ArchiveRegistry for FakeRegistry {
        fn discover_mod_archives(&self, dir: &Path, mod_name: &str) -> Vec<PathBuf> {
            let prefix = format!("{mod_name} - ");
            let mut found: Vec<PathBuf> = std::fs::read_dir(dir)
                .unwrap()
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.file_name().unwrap().to_string_lossy().starts_with(&prefix) && p.extension().is_some_and(|x| x == "ba2"))
                .collect();
            found.sort_by_key(|p| p.file_name().unwrap().to_string_lossy().to_lowercase());
            found
        }
        fn archive_ini_values_by_key(&self, _: &Path, keys: &[&str]) -> Vec<(String, Vec<String>)> {
            self.lists.borrow().iter().filter(|(k, _)| keys.contains(&k.as_str())).cloned().collect()
        }
        fn ini_archive_names_for_plugins(&self, plugins: &[String], _: &Path) -> Vec<String> {
            let stems: Vec<String> = plugins.iter().map(|p| p.trim_end_matches(".esm").to_lowercase()).collect();
            self.lists
                .borrow()
                .iter()
                .flat_map(|(_, v)| v.clone())
                .filter(|n| n.rsplit_once(" - ").is_some_and(|(stem, _)| stems.contains(&stem.to_lowercase())))
                .collect()
        }
        fn reconcile_runtime_archive_ini_entries(&self, names: &[String], plugins: &[String], ini: &Path, _: &Path) {
            let stale = self.ini_archive_names_for_plugins(plugins, ini);
            let mut lists = self.lists.borrow_mut();
            for (_, values) in lists.iter_mut() {
                values.retain(|n| !stale.contains(n));
            }
            lists.push(("SResourceArchiveList".into(), names.to_vec()));
        }
    }

    fn seed(dir: &Path) -> (PathBuf, PathBuf) {
        let deploy = dir.join("Data");
        std::fs::create_dir_all(&deploy).unwrap();
        for name in ["SeventySix.esm", "SeventySix - Main.ba2", "SeventySix - Textures.ba2"] {
            std::fs::write(deploy.join(name), b"x").unwrap();
        }
        let ini = dir.join("Fallout4Custom.ini");
        std::fs::write(&ini, b"[Archive]").unwrap();
        (deploy, ini)
    }

    #[test]
    fn audit_reports_deployed_and_registered_state_and_repair_closes_the_gap() {
        let dir = tempfile::tempdir().unwrap();
        let (deploy, ini) = seed(dir.path());
        let registry = FakeRegistry { lists: RefCell::new(vec![("sResourceIndexFileList".into(), vec!["SeventySix - Textures.ba2".into()])]) };
        let report = audit_archive_ini(&registry, &deploy, Some(&ini), "SeventySix", "SeventySix.esm");
        assert_eq!(report.note, None);
        assert_eq!(report.rows[0], ArchiveAuditRow { name: "SeventySix.esm".into(), kind: ArchiveKind::Esm, deployed: true, registered: None });
        assert_eq!(report.missing_registration, ["SeventySix - Main.ba2"]);
        assert!(report.stale_registration.is_empty());

        let names: Vec<String> = report.rows.iter().filter(|r| r.kind == ArchiveKind::Ba2).map(|r| r.name.clone()).collect();
        let added = repair_archive_ini(&registry, &ini, &dir.path().join("Fallout4.ini"), &names, "SeventySix.esm");
        assert_eq!(added, ["SeventySix - Main.ba2"]);
        let repaired = audit_archive_ini(&registry, &deploy, Some(&ini), "SeventySix", "SeventySix.esm");
        assert!(repaired.missing_registration.is_empty() && repaired.stale_registration.is_empty());
    }

    #[test]
    fn stale_registration_is_reported() {
        let dir = tempfile::tempdir().unwrap();
        let (deploy, ini) = seed(dir.path());
        let registry = FakeRegistry { lists: RefCell::new(vec![("SResourceArchiveList".into(), vec!["SeventySix - Gone.ba2".into()])]) };
        let report = audit_archive_ini(&registry, &deploy, Some(&ini), "SeventySix", "SeventySix.esm");
        assert_eq!(report.stale_registration, ["SeventySix - Gone.ba2"]);
    }
}
