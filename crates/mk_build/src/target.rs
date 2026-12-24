use std::path::{Path, PathBuf};

const DEFAULT_PROFILE: &str = "Default";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallTarget {
    pub deploy: bool,
    pub deploy_data_dir: Option<PathBuf>,
    pub runtime_ini_path: Option<PathBuf>,
    pub warning: Option<String>,
}

/// `mod_folder` is an MO2 mod folder laid out as `<instance>/mods/<Name>`. Returns
/// `<instance>/profiles/<profile>/<ini_name>` (e.g. `fallout4custom.ini`, `starfieldcustom.ini`),
/// or `None` when the parent is not `mods`.
pub fn resolve_mo2_profile_ini(mod_folder: &Path, ini_name: &str) -> Option<PathBuf> {
    let mods_dir = mod_folder.parent()?;
    if !mods_dir
        .file_name()?
        .to_string_lossy()
        .eq_ignore_ascii_case("mods")
    {
        return None;
    }
    let instance = mods_dir.parent()?;
    let profile = read_selected_profile(&instance.join("ModOrganizer.ini"));
    Some(instance.join("profiles").join(profile).join(ini_name))
}

fn read_selected_profile(organizer_ini: &Path) -> String {
    source_vfs::read_to_string(organizer_ini)
        .ok()
        .and_then(|text| selected_profile_value(&text))
        .and_then(|raw| interpolate(&raw))
        .map(|value| unquote(value.trim()).trim().to_owned())
        .filter(|value| !value.is_empty() && !value.starts_with("@ByteArray("))
        .unwrap_or_else(|| DEFAULT_PROFILE.to_owned())
}

/// Mirrors Python configparser (strict=False): the last `selected_profile` in `[General]` wins,
/// and any malformed line makes the whole file unreadable.
fn selected_profile_value(text: &str) -> Option<String> {
    let mut seen_section = false;
    let mut in_general = false;
    let mut found = None;
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some(rest) = line.strip_prefix('[') {
            let end = rest.find(']')?;
            in_general = &rest[..end] == "General";
            seen_section = true;
            continue;
        }
        if !seen_section {
            return None;
        }
        let delimiter = line.find(['=', ':'])?;
        if in_general
            && line[..delimiter]
                .trim()
                .eq_ignore_ascii_case("selected_profile")
        {
            found = Some(line[delimiter + 1..].trim().to_owned());
        }
    }
    found
}

/// configparser's BasicInterpolation: `%%` is a literal `%`; any other `%` is an error.
fn interpolate(raw: &str) -> Option<String> {
    if raw.replace("%%", "").contains('%') {
        return None;
    }
    Some(raw.replace("%%", "%"))
}

fn unquote(value: &str) -> &str {
    let bytes = value.as_bytes();
    let quoted = value.len() >= 2
        && bytes[0] == bytes[bytes.len() - 1]
        && (bytes[0] == b'"' || bytes[0] == b'\'');
    if quoted {
        value[1..value.len() - 1].trim()
    } else {
        value
    }
}

pub fn resolve_deploy_and_ini(
    install_location: &str,
    install_path: &str,
    docs_custom_ini: &Path,
    mo2_use_profile_ini: bool,
) -> InstallTarget {
    let docs = Some(docs_custom_ini.to_path_buf());
    match install_location.trim().to_lowercase().as_str() {
        "vortex" if install_path.trim().is_empty() => {
            disabled(Some("Vortex install folder not set"))
        }
        "vortex" => deployed(install_path, docs),
        "mo2" if install_path.trim().is_empty() => disabled(Some("Install folder not set")),
        "mo2" if !mo2_use_profile_ini => deployed(install_path, docs),
        "mo2" => {
            // MO2 keeps the game's Documents custom INI per profile, lower-cased.
            let name = docs_custom_ini
                .file_name()
                .map_or_else(|| "fallout4custom.ini".to_owned(), |n| n.to_string_lossy().to_lowercase());
            let ini = resolve_mo2_profile_ini(Path::new(install_path), &name);
            deployed(install_path, ini.or(docs))
        }
        "none" => disabled(None),
        // "game" and anything unrecognized.
        _ => InstallTarget {
            deploy: true,
            deploy_data_dir: None,
            runtime_ini_path: docs,
            warning: None,
        },
    }
}

fn disabled(warning: Option<&str>) -> InstallTarget {
    InstallTarget {
        deploy: false,
        deploy_data_dir: None,
        runtime_ini_path: None,
        warning: warning.map(str::to_owned),
    }
}

fn deployed(install_path: &str, runtime_ini_path: Option<PathBuf>) -> InstallTarget {
    InstallTarget {
        deploy: true,
        deploy_data_dir: Some(PathBuf::from(install_path)),
        runtime_ini_path,
        warning: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOCS_INI: &str = "C:/Users/tester/Documents/My Games/Fallout4/Fallout4Custom.ini";

    fn mod_folder_in(root: &Path, layout: &str) -> PathBuf {
        let folder = root.join(layout).join("SeventySix");
        std::fs::create_dir_all(&folder).unwrap();
        folder
    }

    #[test]
    fn mo2_profile_ini_reads_selected_profile() {
        let cases = [
            ("[General]\nselected_profile=MyProfile\n", "MyProfile"),
            ("[General]\nselected_profile=\"MyProfile\"\n", "MyProfile"),
            ("[General]\nselected_profile = 'MyProfile' \n", "MyProfile"),
            ("[General]\nselected_profile: My%%Profile\n", "My%Profile"),
            (
                "[General]\nselected_profile=@ByteArray(\\x8f\\x8e)\n",
                DEFAULT_PROFILE,
            ),
            ("[General]\nselected_profile=\"\"\n", DEFAULT_PROFILE),
            ("[General]\nselected_profile=\n", DEFAULT_PROFILE),
            (
                "[General]\nselected_profile=A\n[General]\nselected_profile=B\n",
                "B",
            ),
            ("[Other]\nselected_profile=X\n", DEFAULT_PROFILE),
            ("[General]\nselected_profile=50%\n", DEFAULT_PROFILE),
            ("[General]\nno_delimiter_here\n", DEFAULT_PROFILE),
            ("selected_profile=X\n[General]\n", DEFAULT_PROFILE),
        ];
        for (ini_text, expected) in cases {
            let tmp = tempfile::tempdir().unwrap();
            let mod_folder = mod_folder_in(tmp.path(), "mods");
            std::fs::write(tmp.path().join("ModOrganizer.ini"), ini_text).unwrap();
            let resolved = resolve_mo2_profile_ini(&mod_folder, "fallout4custom.ini").unwrap();
            assert_eq!(
                resolved,
                tmp.path()
                    .join("profiles")
                    .join(expected)
                    .join("fallout4custom.ini"),
                "input: {ini_text:?}"
            );
        }
    }

    #[test]
    fn deploy_and_ini_targets_per_location() {
        let docs = Path::new(DOCS_INI);
        let vortex = "C:/Games/Vortex/fallout4/mods/MyMod";

        let game = InstallTarget {
            deploy: true,
            deploy_data_dir: None,
            runtime_ini_path: Some(docs.into()),
            warning: None,
        };
        assert_eq!(resolve_deploy_and_ini("game", "", docs, true), game);
        assert_eq!(resolve_deploy_and_ini("  GaRbAgE  ", "", docs, true), game);

        assert_eq!(
            resolve_deploy_and_ini("  NONE  ", "", docs, true),
            InstallTarget {
                deploy: false,
                deploy_data_dir: None,
                runtime_ini_path: None,
                warning: None
            }
        );
        assert_eq!(
            resolve_deploy_and_ini("vortex", vortex, docs, true),
            InstallTarget {
                deploy: true,
                deploy_data_dir: Some(vortex.into()),
                runtime_ini_path: Some(docs.into()),
                warning: None,
            }
        );
        assert_eq!(
            resolve_deploy_and_ini("vortex", "   ", docs, true),
            InstallTarget {
                deploy: false,
                deploy_data_dir: None,
                runtime_ini_path: None,
                warning: Some("Vortex install folder not set".into()),
            }
        );
        assert_eq!(
            resolve_deploy_and_ini("mo2", "", docs, true),
            InstallTarget {
                deploy: false,
                deploy_data_dir: None,
                runtime_ini_path: None,
                warning: Some("Install folder not set".into()),
            }
        );
    }

    #[test]
    fn mo2_target_uses_profile_ini_or_docs_ini() {
        let tmp = tempfile::tempdir().unwrap();
        let mod_folder = mod_folder_in(tmp.path(), "mods");
        std::fs::write(
            tmp.path().join("ModOrganizer.ini"),
            "[General]\nselected_profile=MyProfile\n",
        )
        .unwrap();
        let docs = Path::new(DOCS_INI);
        let install_path = mod_folder.to_str().unwrap();
        let profile_ini = tmp
            .path()
            .join("profiles")
            .join("MyProfile")
            .join("fallout4custom.ini");

        assert_eq!(
            resolve_deploy_and_ini("mo2", install_path, docs, true),
            InstallTarget {
                deploy: true,
                deploy_data_dir: Some(mod_folder.clone()),
                runtime_ini_path: Some(profile_ini),
                warning: None,
            }
        );

        let starfield_docs = Path::new("C:/Users/tester/Documents/My Games/Starfield/StarfieldCustom.ini");
        assert_eq!(
            resolve_deploy_and_ini("mo2", install_path, starfield_docs, true).runtime_ini_path,
            Some(tmp.path().join("profiles").join("MyProfile").join("starfieldcustom.ini"))
        );

        let without_profile = resolve_deploy_and_ini("mo2", install_path, docs, false);
        assert_eq!(without_profile.runtime_ini_path, Some(docs.into()));
        assert_eq!(without_profile.deploy_data_dir, Some(mod_folder));

        let outside_mods = mod_folder_in(tmp.path(), "other");
        let fallback = resolve_deploy_and_ini("mo2", outside_mods.to_str().unwrap(), docs, true);
        assert!(fallback.deploy);
        assert_eq!(fallback.runtime_ini_path, Some(docs.into()));
    }
}
