//! A release's FOMOD installer, from the mod's `fomod/` folder. With `fomod/ModuleConfig.xml` present the zip holds
//! `fomod/` (that folder), `options/` (its `options/` subfolder: files the player picks) and `core/` (the mod itself).

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use crate::native_release::tree_files;

type Files = Vec<(PathBuf, String)>;

fn install_path(path: &str) -> String {
    path.replace('\\', "/").trim_matches('/').to_lowercase()
}

fn xml_text(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// `files` laid out for the mod's installer, or unchanged for a mod without one. Fails when the installer names a file
/// the zip lacks, or leaves one out that it would then never install. An `info.xml` is written to `release_dir` for a
/// mod that has none.
pub fn arrange(mod_dir: &Path, release_dir: &Path, name: &str, version: &str, files: Files) -> Result<Files, String> {
    let source = mod_dir.join("fomod");
    let config = source.join("ModuleConfig.xml");
    if !config.is_file() {
        return Ok(files);
    }
    let xml = fs::read_to_string(&config).map_err(|e| format!("{} (it must be UTF-8): {e}", config.display()))?;
    let document = roxmltree::Document::parse(xml.trim_start_matches('\u{feff}')).map_err(|e| format!("{}: {e}", config.display()))?;

    let mut zip: Files = files.into_iter().map(|(path, name)| (path, format!("core/{name}"))).collect();
    let mut installer: Files = Vec::new();
    for (path, name) in tree_files(&source) {
        if name.starts_with("options/") {
            zip.push((path, name));
        } else {
            installer.push((path, format!("fomod/{name}")));
        }
    }
    let payload: Vec<String> = zip.iter().map(|(_, name)| name.to_lowercase()).collect();

    let mut problems = BTreeSet::new();
    let mut installed = vec![false; payload.len()];
    for node in document.descendants() {
        match node.tag_name().name() {
            kind @ ("file" | "folder") => {
                let wanted = node.attribute("source").unwrap_or_default();
                let path = install_path(wanted);
                let folder = format!("{path}/");
                let mut found = false;
                for (name, installed) in payload.iter().zip(&mut installed) {
                    if if kind == "file" { *name == path } else { name.starts_with(&folder) } {
                        found = true;
                        *installed = true;
                    }
                }
                if !found {
                    problems.insert(format!("<{kind} source=\"{wanted}\"> is not in the release"));
                }
            }
            "image" | "moduleImage" => {
                let Some(wanted) = node.attribute("path") else { continue };
                let path = install_path(wanted);
                if !installer.iter().any(|(_, name)| name.to_lowercase() == path) {
                    problems.insert(format!("the image {wanted} is not in the release"));
                }
            }
            _ => {}
        }
    }
    for ((_, name), installed) in zip.iter().zip(&installed) {
        if !installed {
            problems.insert(format!("nothing installs {name}"));
        }
    }
    if !problems.is_empty() {
        return Err(format!("{}:\n  {}", config.display(), problems.into_iter().collect::<Vec<_>>().join("\n  ")));
    }

    if !installer.iter().any(|(_, name)| name.eq_ignore_ascii_case("fomod/info.xml")) {
        let info = release_dir.join("info.xml");
        let text = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<fomod>\n    <Name>{}</Name>\n    <Version>{}</Version>\n</fomod>\n",
            xml_text(name),
            xml_text(version)
        );
        fs::create_dir_all(release_dir).and_then(|()| fs::write(&info, text)).map_err(|e| format!("{}: {e}", info.display()))?;
        installer.push((info, "fomod/info.xml".into()));
    }
    zip.extend(installer);
    Ok(zip)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONFIG: &str = r#"<config><moduleName>Test</moduleName><moduleImage path="fomod\images\Logo.png"/>
        <requiredInstallFiles><folder source="Core" destination=""/></requiredInstallFiles>
        <installSteps><installStep name="a"><optionalFileGroups><group name="b" type="SelectAny"><plugins><plugin name="c">
        <files><file source="options\HD\Big.ba2" destination="Big.ba2"/></files></plugin></plugins></group></optionalFileGroups></installStep></installSteps></config>"#;

    fn run(config: &str, extra: &[&str]) -> (tempfile::TempDir, Result<Vec<String>, String>) {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        for name in ["fomod/options/HD/Big.ba2", "fomod/images/logo.png"].iter().chain(extra) {
            fs::create_dir_all(dir.join(name).parent().unwrap()).unwrap();
            fs::write(dir.join(name), "x").unwrap();
        }
        fs::write(dir.join("fomod/ModuleConfig.xml"), config).unwrap();
        let files = vec![(dir.join("a"), "B21_Test.esp".to_owned()), (dir.join("b"), "F4SE/Plugins/B21_Test.dll".to_owned())];
        let names = arrange(dir, &dir.join("release"), "Tom & Co", "1.2.0", files).map(|files| files.into_iter().map(|(_, name)| name).collect());
        (temp, names)
    }

    #[test]
    fn the_mod_moves_to_core_beside_the_options_and_installer() {
        let (temp, names) = run(CONFIG, &[]);
        assert_eq!(
            names.unwrap(),
            [
                "core/B21_Test.esp",
                "core/F4SE/Plugins/B21_Test.dll",
                "options/HD/Big.ba2",
                "fomod/ModuleConfig.xml",
                "fomod/images/logo.png",
                "fomod/info.xml"
            ]
        );
        let info = fs::read_to_string(temp.path().join("release/info.xml")).unwrap();
        assert!(info.contains("<Name>Tom &amp; Co</Name>") && info.contains("<Version>1.2.0</Version>"), "{info}");
    }

    #[test]
    fn the_mods_own_info_is_kept() {
        let (temp, names) = run(CONFIG, &["fomod/Info.xml"]);
        assert!(names.unwrap().contains(&"fomod/Info.xml".to_owned()));
        assert!(!temp.path().join("release/info.xml").exists());
    }

    #[test]
    fn missing_and_forgotten_files_stop_the_release() {
        let error = run(&CONFIG.replace("Big.ba2\" d", "Gone.ba2\" d").replace("Logo", "gone"), &[]).1.unwrap_err();
        for problem in ["options\\HD\\Gone.ba2", "the image fomod\\images\\gone.png", "nothing installs options/HD/Big.ba2"] {
            assert!(error.contains(problem), "{problem} not in {error}");
        }
        let error = run(&CONFIG.replace("<folder source=\"Core\" destination=\"\"/>", ""), &[]).1.unwrap_err();
        assert!(error.contains("nothing installs core/B21_Test.esp"), "{error}");
        assert!(run("<config>", &[]).1.is_err());
    }
}
