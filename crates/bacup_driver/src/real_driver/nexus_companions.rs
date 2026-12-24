//! The deploy uses an installed copy instead of the bundled one and writes only the conversion's settings beside it.

use std::path::{Path, PathBuf};

use mk_core::paths::AppPaths;
use mk_core::settings::ToolkitSettings;

use std::sync::OnceLock;

use toml_edit::{DocumentMut, Item, Table};

use crate::api::{DriverError, NexusCompanionStatus, PairId, RunRequest};
use crate::model::split_mods::{self, SPLIT_MODS};
use crate::real_driver::companions::companion_source;
use crate::real_driver::request_map::regen_paths;

/// One `[[companion]]` of `resources/companions.toml`.
pub struct NexusCompanion {
    pub name: String,
    pub label: String,
    pub marker: String,
    /// `None` while it ships in the zip (`nexus = "zip"`).
    pub url: Option<String>,
    needed: Vec<String>,
}

pub fn all() -> &'static [NexusCompanion] {
    static ALL: OnceLock<Vec<NexusCompanion>> = OnceLock::new();
    ALL.get_or_init(|| parse(include_str!("../../resources/companions.toml")))
}

fn parse(text: &str) -> Vec<NexusCompanion> {
    let doc: DocumentMut = text.parse().expect("companions.toml is valid TOML");
    let field = |table: &Table, key: &str| {
        let value = table.get(key).and_then(Item::as_str);
        value.unwrap_or_else(|| panic!("companions.toml: a [[companion]] has no {key}")).to_owned()
    };
    let companions = doc.get("companion").and_then(Item::as_array_of_tables).expect("companions.toml has [[companion]]");
    companions
        .iter()
        .map(|table| NexusCompanion {
            name: field(table, "name"),
            label: field(table, "label"),
            marker: field(table, "marker"),
            url: Some(field(table, "nexus")).filter(|url| url != "zip"),
            needed: table
                .get("needed")
                .and_then(Item::as_array)
                .map(|games| games.iter().filter_map(|game| game.as_str().map(str::to_owned)).collect())
                .unwrap_or_default(),
        })
        .collect()
}

/// Includes the optional ones the player switched on. `skip_shared_mods` leaves out all but the pair's own. Zip mods are
/// left out: BACUP installs its own copy.
pub fn required(request: &RunRequest) -> Vec<&'static NexusCompanion> {
    if request.pair == PairId::Fo4Starfield {
        return Vec::new();
    }
    let source = if request.pair == PairId::FolonFo4 { Some("folon") } else { companion_source(request.pair) };
    let shared = !request.skip_shared_mods;
    let wanted = |companion: &&NexusCompanion| {
        // As the deploy decides: where its conversion needs it, or picked (B21_Vehicles is needed by Starfield only).
        if let Some(module) = SPLIT_MODS.iter().find(|module| module.name == companion.name) {
            return companion.url.is_some() && shared && split_mods::installs(module, &request.excluded_mods, source.unwrap_or_default());
        }
        let needed = companion.needed.iter().any(|game| (game == "all" && shared) || Some(game.as_str()) == source);
        companion.url.is_some() && (needed || (shared && companion.needed.is_empty() && picked(companion, request)))
    };
    all().iter().filter(wanted).collect()
}

/// An optional companion's switch in the Companion mods section; Fusion HUD and Fusion Map are on unless excluded.
fn picked(companion: &NexusCompanion, request: &RunRequest) -> bool {
    match companion.name.as_str() {
        // As the deploy decides: Native Materials needs Fusion Shaders to render.
        "fusion-shaders-fo4" => request.install_f4fs || request.native_assets,
        "fusion-tools-fo4" => request.install_devtools,
        name => !request.excluded_mods.iter().any(|excluded| excluded == name),
    }
}

/// The folder that holds an installed copy: the game's Data, or another mod folder beside the deploy folder. The deploy
/// folder itself holds BACUP's own copies.
// shortcut: a mod-manager folder counts even when its profile leaves it disabled; read the profile's modlist.txt if
// players report a disabled copy being used.
pub fn find_installed(companion: &NexusCompanion, game_data: &Path, deploy: Option<&Path>) -> Option<PathBuf> {
    std::iter::once(game_data.to_path_buf())
        .chain(sibling_folders(deploy))
        .find(|folder| source_vfs::is_file(&folder.join(&companion.marker)))
}

fn sibling_folders(deploy: Option<&Path>) -> Vec<PathBuf> {
    let siblings = deploy.and_then(|deploy| {
        let entries = std::fs::read_dir(deploy.parent()?).ok()?;
        let mut folders: Vec<PathBuf> =
            entries.filter_map(Result::ok).map(|entry| entry.path()).filter(|path| path != deploy).collect();
        folders.sort();
        Some(folders)
    });
    siblings.unwrap_or_default()
}

const XDI_LABEL: &str = "Extended Dialogue Interface (XDI)";
const XDI_URL: &str = "https://www.nexusmods.com/fallout4/mods/27216";

/// Includes XDI, whose XDI.esm every converted plugin with dialogue masters. `None` means missing.
pub fn check(app: &AppPaths, settings: &ToolkitSettings, request: &RunRequest) -> Result<Vec<NexusCompanionStatus>, DriverError> {
    let mut found: Vec<NexusCompanionStatus> = Vec::new();
    for pair in request.pairs() {
        let step = crate::regen::chain::step_request(request, pair);
        let paths = regen_paths(app, settings, &step)?;
        let games = crate::model::source_pairs::get_pair(pair);
        let needs_xdi = !conversion_native::target_preflight::required_masters(games.source_game, games.target_game, true).is_empty();
        let mut needed: Vec<NexusCompanionStatus> = if needs_xdi {
            vec![NexusCompanionStatus {
                label: XDI_LABEL.into(),
                url: XDI_URL.into(),
                installed_at: crate::system::target_masters::find_xdi(&paths),
                locate_file: Some(crate::system::target_masters::XDI_ESM.into()),
                blocks_conversion: true,
            }]
        } else {
            Vec::new()
        };
        // A user mod rides on its base conversion's companions; its plugin still masters XDI.
        if request.user_mod.is_none() {
            needed.extend(required(&step).into_iter().map(|companion| NexusCompanionStatus {
                label: companion.label.clone(),
                url: companion.url.clone().unwrap_or_default(),
                installed_at: find_installed(companion, &paths.target_data_dir, paths.deploy_data_dir.as_deref())
                    .or_else(|| bundled_copy(app.app_root(), companion)),
                locate_file: None,
                blocks_conversion: false,
            }));
        }
        for status in needed {
            if found.iter().all(|known| known.label != status.label) {
                found.push(status);
            }
        }
    }
    Ok(found)
}

/// A full release zip still ships the companion under `BACUP/mods`, which the deploy installs, so Convert has
/// nothing to ask for; a checkout keeps a Fusion mod as `<name>-private`. The deploy's own view (`installed`)
/// leaves this out, or it would skip the bundled copy it is meant to install.
fn bundled_copy(app_root: &Path, companion: &NexusCompanion) -> Option<PathBuf> {
    [companion.name.clone(), format!("{}-private", companion.name)]
        .into_iter()
        .map(|dir| app_root.join("mods").join(dir))
        .find(|root| source_vfs::is_file(&root.join(&companion.marker)))
}

/// The deploy's view: the needed companions the player installed, with their folders. With a bundled copy, one in the
/// game's Data does not count: the zip ships only the latest, so it overwrites (or, from its mod folder, loads over) it.
pub(crate) fn installed(
    request: &RunRequest,
    app_root: &Path,
    game_data: &Path,
    deploy: &Path,
) -> Vec<(&'static NexusCompanion, PathBuf)> {
    let deploy = Some(deploy).filter(|deploy| *deploy != game_data);
    required(request)
        .into_iter()
        .filter_map(|companion| {
            let at = if bundled_copy(app_root, companion).is_some() {
                sibling_folders(deploy).into_iter().find(|folder| source_vfs::is_file(&folder.join(&companion.marker)))
            } else {
                find_installed(companion, game_data, deploy)
            };
            Some((companion, at?))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(path: &Path) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b"x").unwrap();
    }

    fn request(pair: PairId, skip_shared_mods: bool) -> RunRequest {
        RunRequest { pair, skip_shared_mods, install_f4fs: false, ..RunRequest::default() }
    }

    fn names(request: &RunRequest) -> Vec<&'static str> {
        required(request).iter().map(|companion| companion.name.as_str()).collect()
    }

    fn by_name(name: &str) -> &'static NexusCompanion {
        all().iter().find(|companion| companion.name == name).unwrap()
    }

    #[test]
    fn each_pair_needs_the_shared_fusion_mods_and_its_own() {
        let split: Vec<&str> = all().iter().map(|c| c.name.as_str()).filter(|name| SPLIT_MODS.iter().any(|m| m.name == *name)).collect();
        let fusion_and_tales = ["fusion-framework-fo4", "fusion-papyrus-fo4", "fusion-hud-fo4", "fusion-map-fo4", "B21_TalesFromAppalachia"];
        assert_eq!(names(&request(PairId::Fo76Fo4, false)), [&fusion_and_tales[..], &split[..]].concat());
        assert_eq!(names(&request(PairId::Fo3Fo4, true)), ["B21_LegendsOfTheWasteland"]);
        assert_eq!(names(&request(PairId::FolonFo4, true)), ["B21_LondonImmigration"]);
        assert_eq!(names(&request(PairId::OblivionRemasteredFo4, true)), ["B21_ImperialCity"]);
        assert!(names(&request(PairId::Fo4Starfield, false)).is_empty());
        assert!(by_name("B21_VertibirdTravel").url.is_none());
        let native = RunRequest { native_assets: true, install_devtools: true, ..request(PairId::FnvFo4, false) };
        assert!(names(&native).contains(&"fusion-map-fo4"));
        let unticked = RunRequest { excluded_mods: vec!["fusion-map-fo4".into(), "fusion-hud-fo4".into()], ..request(PairId::FnvFo4, false) };
        assert!(!names(&unticked).iter().any(|name| ["fusion-map-fo4", "fusion-hud-fo4"].contains(name)));
        assert!(names(&native).contains(&"fusion-shaders-fo4") && names(&native).contains(&"fusion-tools-fo4"));
        assert!(!names(&RunRequest { skip_shared_mods: true, ..native }).contains(&"fusion-tools-fo4"));
        assert_eq!(by_name("B21_ToTheStars").url.as_deref().unwrap(), "https://www.nexusmods.com/fallout4/mods/112134");
    }

    #[test]
    fn every_split_mod_is_on_nexus_and_needed_where_its_conversion_needs_it() {
        for module in &SPLIT_MODS {
            let companion = by_name(module.name);
            assert!(companion.url.as_deref().is_some_and(|url| url.starts_with("https://www.nexusmods.com/")), "{}", module.name);
            assert_eq!(companion.needed, module.required_by, "{}: companions.toml needed vs split_mods required_by", module.name);
        }
        // Unticked, a mod its conversion needs is still asked for: the Tales ESM masters B21_CND.
        let unticked = RunRequest { excluded_mods: SPLIT_MODS.iter().map(|m| m.name.to_owned()).collect(), ..request(PairId::Fo76Fo4, false) };
        assert!(names(&unticked).contains(&"B21_CND") && !names(&unticked).contains(&"B21_Teams"));
        let stars = RunRequest { excluded_mods: vec!["B21_Vehicles".into()], ..request(PairId::StarfieldFo4, false) };
        assert!(names(&stars).contains(&"B21_Vehicles"));
        assert!(["B21_Vehicles", "B21_CND"].iter().all(|name| names(&request(PairId::FnvFo4, false)).contains(name)));
    }

    #[test]
    fn an_install_is_found_in_data_or_a_sibling_mod_folder_but_not_the_deploy_folder() {
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path().join("Fallout 4/Data");
        let mods = temp.path().join("manager/mods");
        let deploy = mods.join("SeventySix");
        let tales = by_name("B21_TalesFromAppalachia");
        put(&deploy.join("F4SE/Plugins/B21_TalesFromAppalachia.dll"));
        assert_eq!(find_installed(tales, &data, Some(&deploy)), None);

        put(&mods.join("Tales from Appalachia-112128-1-0/F4SE/Plugins/B21_TalesFromAppalachia.dll"));
        assert_eq!(find_installed(tales, &data, Some(&deploy)), Some(mods.join("Tales from Appalachia-112128-1-0")));

        put(&data.join("F4SE/Plugins/B21_TalesFromAppalachia.dll"));
        assert_eq!(find_installed(tales, &data, None), Some(data.clone()));
        let app = temp.path().join("BACUP");
        let found = installed(&request(PairId::Fo76Fo4, true), &app, &data, &data);
        // A zip that ships the mod counts for Convert; one with only its scripts and settings templates does not.
        put(&app.join("mods/B21_TalesFromAppalachia/data/Scripts/x.pex"));
        assert_eq!(bundled_copy(&app, tales), None);
        put(&app.join("mods/B21_TalesFromAppalachia/F4SE/Plugins/B21_TalesFromAppalachia.dll"));
        assert_eq!(bundled_copy(&app, tales), Some(app.join("mods/B21_TalesFromAppalachia")));
        assert_eq!(found.iter().map(|(c, at)| (c.name.as_str(), at.clone())).collect::<Vec<_>>(), [("B21_TalesFromAppalachia", data.clone())]);

        // The zip ships the latest: a copy in Data is overwritten, whether the deploy is Data or a mod folder.
        let fo76 = request(PairId::Fo76Fo4, true);
        assert!(installed(&fo76, &app, &data, &data).is_empty());
        let in_mod_folder = installed(&fo76, &app, &data, &deploy);
        assert_eq!(in_mod_folder.iter().map(|(_, at)| at.clone()).collect::<Vec<_>>(), [mods.join("Tales from Appalachia-112128-1-0")]);
        std::fs::remove_dir_all(mods.join("Tales from Appalachia-112128-1-0")).unwrap();
        assert!(installed(&fo76, &app, &data, &deploy).is_empty());
    }
}
