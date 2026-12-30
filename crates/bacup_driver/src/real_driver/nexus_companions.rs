//! The deploy uses an installed copy instead of the bundled one and writes only the conversion's settings beside it.

use std::path::{Path, PathBuf};

use mk_core::paths::AppPaths;
use mk_core::settings::ToolkitSettings;

use std::sync::OnceLock;

use toml_edit::{DocumentMut, Item, Table};

use crate::api::{DriverError, NexusCompanionStatus, PairId, RunRequest};
use crate::model::split_mods::{self, SPLIT_MODS};
use crate::real_driver::companions::{F4FS_MOD, companion_source};
use crate::real_driver::request_map::{MODS_PATH_KEY, fusion_shaders_dll, picked_path, regen_paths};

/// One `[[companion]]` of `resources/companions.toml`.
pub struct NexusCompanion {
    pub name: String,
    pub label: String,
    pub marker: String,
    /// `None` while it ships in the zip (`nexus = "zip"`).
    pub url: Option<String>,
    needed: Vec<String>,
    /// False while its Nexus page is not public.
    released: bool,
    /// The oldest version that will do.
    version: Option<String>,
}

impl NexusCompanion {
    fn is_recent(&self, folder: &Path) -> bool {
        let Some(oldest) = &self.version else { return true };
        let oldest: Vec<u16> = oldest.split('.').map(|part| part.parse().expect("companions.toml: version is numbers and dots")).collect();
        source_vfs::read(folder.join(&self.marker)).ok().and_then(|dll| dll_version(&dll)).is_some_and(|version| version[..] >= oldest[..])
    }
}

/// The file version in a DLL's version resource (VS_FIXEDFILEINFO).
fn dll_version(dll: &[u8]) -> Option<[u16; 4]> {
    const SIGNATURE_AND_LAYOUT: [u8; 8] = [0xBD, 0x04, 0xEF, 0xFE, 0, 0, 1, 0];
    let at = dll.windows(8).rposition(|bytes| bytes == SIGNATURE_AND_LAYOUT)? + 8;
    let word = |index: usize| Some(u16::from_le_bytes(dll.get(at + index * 2..)?.first_chunk().copied()?));
    Some([word(1)?, word(0)?, word(3)?, word(2)?])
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
            released: table.get("released").and_then(Item::as_bool).unwrap_or(true),
            version: table.get("version").and_then(Item::as_str).map(str::to_owned),
        })
        .collect()
}

pub(crate) fn released(name: &str) -> bool {
    all().iter().find(|companion| companion.name == name).is_none_or(|companion| companion.released)
}

/// Whether the player can have Fusion Shaders: it is on Nexus, comes with this build, or is installed.
pub fn shaders_available(app_root: &Path, settings: &ToolkitSettings, request: &RunRequest) -> bool {
    let picked = picked_path(&settings.get_game_paths("fo4"), MODS_PATH_KEY);
    let in_picked = |companion: &NexusCompanion| {
        mod_folders(None, picked.as_deref()).iter().any(|folder| source_vfs::is_file(&folder.join(&companion.marker)))
    };
    all()
        .iter()
        .filter(|companion| companion.name == F4FS_MOD)
        .any(|companion| companion.released || bundled_copy(app_root, companion).is_some() || in_picked(companion))
        || fusion_shaders_dll(settings, request).is_some()
}

/// Fallout 4 crashes on PBR materials without Fusion Shaders, so a run makes or installs them only with it, or when the player chose to.
pub(crate) fn pbr_allowed(app_root: &Path, settings: &ToolkitSettings, request: &RunRequest) -> bool {
    request.pbr_without_shaders || shaders_available(app_root, settings, request)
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

/// An optional companion's switch in the Companion mods section; the ones without a flag of their own are on unless excluded.
fn picked(companion: &NexusCompanion, request: &RunRequest) -> bool {
    match companion.name.as_str() {
        // As the deploy decides: Native Materials needs Fusion Shaders to render.
        F4FS_MOD => request.install_f4fs || request.native_assets,
        "fusion-tools-fo4" => request.install_devtools,
        name => !request.excluded_mods.iter().any(|excluded| excluded == name),
    }
}

/// The folder that holds an installed copy: the game's Data, another mod folder beside the deploy folder, or one in the
/// mods folder the player picked. The deploy folder itself holds BACUP's own copies.
// shortcut: a mod-manager folder counts even when its profile leaves it disabled; read the profile's modlist.txt if
// players report a disabled copy being used.
pub fn find_installed(companion: &NexusCompanion, game_data: &Path, deploy: Option<&Path>, picked: Option<&Path>) -> Option<PathBuf> {
    installs(companion, game_data, deploy, picked).next()
}

fn installs(companion: &NexusCompanion, game_data: &Path, deploy: Option<&Path>, picked: Option<&Path>) -> impl Iterator<Item = PathBuf> {
    std::iter::once(game_data.to_path_buf())
        .chain(mod_folders(deploy, picked))
        .filter(|folder| source_vfs::is_file(folder.join(&companion.marker)))
}

/// `picked` may be the mods folder or one mod's own folder.
fn mod_folders(deploy: Option<&Path>, picked: Option<&Path>) -> Vec<PathBuf> {
    let children = |folder: &Path| {
        let entries = std::fs::read_dir(folder).into_iter().flatten();
        let mut folders: Vec<PathBuf> = entries.filter_map(Result::ok).map(|entry| entry.path()).collect();
        folders.sort();
        folders
    };
    let mut folders = deploy.and_then(Path::parent).map(children).unwrap_or_default();
    if let Some(picked) = picked {
        folders.push(picked.to_path_buf());
        folders.extend(children(picked));
    }
    folders.retain(|folder| Some(folder.as_path()) != deploy);
    folders
}

/// One mod a run needs, by the file that shows it is installed.
pub(crate) struct NeededFile {
    pub label: String,
    pub name: String,
    pub marker: String,
    /// False while the player cannot download it yet.
    pub released: bool,
}

pub(crate) fn needed_files(request: &RunRequest) -> Vec<NeededFile> {
    let mut needed: Vec<NeededFile> = Vec::new();
    for pair in request.pairs() {
        if needs_xdi(pair) && needed.is_empty() {
            let marker = crate::system::target_masters::XDI_ESM.to_owned();
            needed.push(NeededFile { label: XDI_LABEL.into(), name: "XDI".into(), marker, released: true });
        }
        for companion in required(&crate::regen::chain::step_request(request, pair)) {
            if needed.iter().all(|known| known.name != companion.name) {
                let NexusCompanion { label, name, marker, released, .. } = companion;
                needed.push(NeededFile { label: label.clone(), name: name.clone(), marker: marker.clone(), released: *released });
            }
        }
    }
    needed
}

/// Whether a mod folder of `mods` holds `marker`.
pub(crate) fn holds(mods: Option<&Path>, marker: &str) -> bool {
    mod_folders(None, mods).iter().any(|folder| source_vfs::is_file(folder.join(marker)))
}

const LEGENDS_MOD: &str = "B21_LegendsOfTheWasteland";
/// The option of the Legends installer whose plugin has the same name and ids but does not master FO3.esm.
pub(crate) const NEW_VEGAS_ONLY_DIR: &str = "fomod/options/New Vegas only";
const FALLOUT3_PLUGIN: &str = "FO3.esm";

/// In `deploy` or a mod folder beside it.
pub(crate) fn fallout3_installed(deploy: &Path) -> bool {
    source_vfs::is_file(deploy.join(FALLOUT3_PLUGIN)) || mod_folders(Some(deploy), None).iter().any(|folder| source_vfs::is_file(folder.join(FALLOUT3_PLUGIN)))
}

/// Whether the Legends installed in `folder` was installed for the games it will run with. The game does not start with
/// a plugin whose master is missing, and the other one lacks Fallout 3's landing pad.
fn fits_games(companion: &NexusCompanion, folder: &Path, with_fallout3: bool) -> bool {
    if companion.name != LEGENDS_MOD {
        return true;
    }
    let Ok(masters) = crate::model::user_mod::read_masters(&folder.join(format!("{LEGENDS_MOD}.esp"))) else { return true };
    let has = |name: &str| masters.iter().any(|master| master.eq_ignore_ascii_case(name));
    has(FALLOUT3_PLUGIN) == with_fallout3 || !has("FNV.esm")
}

fn needs_xdi(pair: PairId) -> bool {
    let games = crate::model::source_pairs::get_pair(pair);
    !conversion_native::target_preflight::required_masters(games.source_game, games.target_game, true).is_empty()
}

const XDI_LABEL: &str = "Extended Dialogue Interface (XDI)";
const XDI_URL: &str = "https://www.nexusmods.com/fallout4/mods/27216";

/// Includes XDI, whose XDI.esm every converted plugin with dialogue masters. `None` means missing.
pub fn check(app: &AppPaths, settings: &ToolkitSettings, request: &RunRequest) -> Result<Vec<NexusCompanionStatus>, DriverError> {
    let mut found: Vec<NexusCompanionStatus> = Vec::new();
    for pair in request.pairs() {
        let step = crate::regen::chain::step_request(request, pair);
        let paths = regen_paths(app, settings, &step)?;
        let mut needed: Vec<NexusCompanionStatus> = if needs_xdi(pair) {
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
            let deploy = paths.deploy_data_dir.as_deref();
            let with_fallout3 = request.pairs().contains(&PairId::Fo3Fo4) || fallout3_installed(deploy.unwrap_or(&paths.target_data_dir));
            needed.extend(required(&step).into_iter().filter_map(|companion| {
                let recent: Vec<PathBuf> = installs(companion, &paths.target_data_dir, deploy, paths.mods_dir.as_deref())
                    .filter(|folder| companion.is_recent(folder))
                    .collect();
                let fitting = recent.iter().find(|folder| fits_games(companion, folder, with_fallout3)).cloned();
                let wrong_choice = fitting.is_none() && !recent.is_empty();
                let mut status = status(companion, fitting.or_else(|| bundled_copy(app.app_root(), companion)))?;
                if status.installed_at.is_none() && (wrong_choice || (companion.name == LEGENDS_MOD && !with_fallout3)) {
                    let choice = if with_fallout3 { "New Vegas and Fallout 3" } else { "New Vegas only" };
                    let again = if wrong_choice { "install it again and" } else { "in its installer," };
                    status.label = format!("{} ({again} pick \"{choice}\")", status.label);
                }
                Some(status)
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

/// `None` for a missing companion the player cannot download yet.
fn status(companion: &NexusCompanion, installed_at: Option<PathBuf>) -> Option<NexusCompanionStatus> {
    (companion.released || installed_at.is_some()).then(|| NexusCompanionStatus {
        label: match &companion.version {
            Some(version) => format!("{} {version} or newer", companion.label),
            None => companion.label.clone(),
        },
        url: companion.url.clone().unwrap_or_default(),
        installed_at,
        locate_file: None,
        blocks_conversion: false,
    })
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
    picked: Option<&Path>,
) -> Vec<(&'static NexusCompanion, PathBuf)> {
    let deploy = Some(deploy).filter(|deploy| *deploy != game_data);
    required(request)
        .into_iter()
        .filter_map(|companion| {
            let at = if bundled_copy(app_root, companion).is_some() {
                mod_folders(deploy, picked).into_iter().find(|folder| source_vfs::is_file(&folder.join(&companion.marker)))
            } else {
                find_installed(companion, game_data, deploy, picked)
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
        let fusion_and_tales = ["fusion-framework-fo4", "fusion-papyrus-fo4", "fusion-hud-fo4", "fusion-map-fo4", "B21_VertibirdTravel", "B21_TalesFromAppalachia"];
        assert_eq!(names(&request(PairId::Fo76Fo4, false)), [&fusion_and_tales[..], &split[..]].concat());
        assert_eq!(names(&request(PairId::Fo3Fo4, true)), ["B21_LegendsOfTheWasteland"]);
        assert_eq!(names(&request(PairId::FolonFo4, true)), ["B21_LondonImmigration"]);
        assert_eq!(names(&request(PairId::OblivionRemasteredFo4, true)), ["B21_ImperialCity"]);
        assert!(names(&request(PairId::Fo4Starfield, false)).is_empty());
        assert!(names(&request(PairId::FolonFo4, false)).contains(&"B21_VertibirdTravel"));
        assert!(by_name("B21_Trains").url.is_none());
        let native = RunRequest { native_assets: true, install_devtools: true, ..request(PairId::FnvFo4, false) };
        assert!(names(&native).contains(&"fusion-map-fo4"));
        let unticked = RunRequest { excluded_mods: vec!["fusion-map-fo4".into(), "fusion-hud-fo4".into()], ..request(PairId::FnvFo4, false) };
        assert!(!names(&unticked).iter().any(|name| ["fusion-map-fo4", "fusion-hud-fo4"].contains(name)));
        assert!(names(&native).contains(&"fusion-shaders-fo4") && names(&native).contains(&"fusion-tools-fo4"));
        assert!(!names(&RunRequest { skip_shared_mods: true, ..native }).contains(&"fusion-tools-fo4"));
        assert_eq!(by_name("B21_ToTheStars").url.as_deref().unwrap(), "https://www.nexusmods.com/fallout4/mods/112134");
    }

    #[test]
    fn players_are_never_asked_for_a_mod_that_is_not_out_yet() {
        let defaults = RunRequest { pair: PairId::Fo76Fo4, ..RunRequest::default() };
        assert!(defaults.install_f4fs && names(&defaults).contains(&F4FS_MOD));
        for asks in [defaults.clone(), RunRequest { native_assets: true, ..defaults }] {
            let asked: Vec<String> = required(&asks).into_iter().filter_map(|c| status(c, None)).map(|s| s.label).collect();
            assert!(asked.iter().any(|label| label.starts_with("Fusion Framework")) && !asked.contains(&"Fusion Shaders".to_owned()), "{asked:?}");
        }
        let copy = PathBuf::from("mods/F4FS");
        assert_eq!(status(by_name(F4FS_MOD), Some(copy.clone())).unwrap().installed_at, Some(copy));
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
    fn an_outdated_install_does_not_count() {
        let temp = tempfile::tempdir().unwrap();
        let framework = NexusCompanion { version: Some("4.1.0".into()), ..parse(include_str!("../../resources/companions.toml")).remove(0) };
        let dll = temp.path().join(&framework.marker);
        put(&dll);
        assert!(!framework.is_recent(temp.path()));
        for (version, recent) in [([4u16, 0, 9], false), ([4, 1, 0], true), ([4, 12, 0], true), ([5, 0, 0], true), ([3, 9, 9], false)] {
            let [major, minor, patch] = version;
            let words = [0x04BD, 0xFEEF, 0, 1, minor, major, 0, patch];
            let mut bytes = b"MZ code".to_vec();
            bytes.extend(words.iter().flat_map(|word| word.to_le_bytes()));
            std::fs::write(&dll, bytes).unwrap();
            assert_eq!(framework.is_recent(temp.path()), recent, "{version:?}");
        }
        assert!(NexusCompanion { version: None, ..framework }.is_recent(temp.path()));
    }

    #[test]
    fn legends_has_to_be_installed_for_the_games_that_are_converted() {
        let temp = tempfile::tempdir().unwrap();
        let install = |masters: &[&str]| {
            let plugin = conv_core::plugin::Plugin::from_records("B21_LegendsOfTheWasteland.esp", masters, &[]).unwrap();
            std::fs::write(temp.path().join("B21_LegendsOfTheWasteland.esp"), plugin.bytes()).unwrap();
        };
        let fits = |with_fallout3| fits_games(by_name(LEGENDS_MOD), temp.path(), with_fallout3);
        assert!(fits(true) && fits(false), "no plugin there");
        install(&["Fallout4.esm", "FNV.esm", "FO3.esm"]);
        assert!(fits(true) && !fits(false));
        install(&["Fallout4.esm", "FNV.esm"]);
        assert!(!fits(true) && fits(false));
        install(&["Fallout4.esm"]);
        assert!(fits(true) && fits(false), "a release from before the landing pads");
    }

    #[test]
    fn an_install_is_found_in_data_or_a_sibling_mod_folder_but_not_the_deploy_folder() {
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path().join("Fallout 4/Data");
        let mods = temp.path().join("manager/mods");
        let deploy = mods.join("SeventySix");
        let tales = by_name("B21_TalesFromAppalachia");
        put(&deploy.join("F4SE/Plugins/B21_TalesFromAppalachia.dll"));
        assert_eq!(find_installed(tales, &data, Some(&deploy), None), None);

        // Installed where nothing looks: found once the player picks the mods folder, or the mod's own folder.
        let elsewhere = temp.path().join("D/Mod Organizer/mods");
        let copy = elsewhere.join("Tales");
        put(&copy.join("F4SE/Plugins/B21_TalesFromAppalachia.dll"));
        assert_eq!(find_installed(tales, &data, Some(&deploy), None), None);
        assert_eq!(find_installed(tales, &data, Some(&deploy), Some(&elsewhere)), Some(copy.clone()));
        assert_eq!(find_installed(tales, &data, Some(&deploy), Some(&copy)), Some(copy.clone()));
        assert_eq!(find_installed(tales, &data, Some(&deploy), Some(&mods)), None, "the deploy folder holds BACUP's own copy");
        let used = installed(&request(PairId::Fo76Fo4, true), &temp.path().join("BACUP"), &data, &deploy, Some(&elsewhere));
        assert_eq!(used.iter().map(|(_, at)| at.clone()).collect::<Vec<_>>(), [copy]);

        put(&mods.join("Tales from Appalachia-112128-1-0/F4SE/Plugins/B21_TalesFromAppalachia.dll"));
        assert_eq!(find_installed(tales, &data, Some(&deploy), None), Some(mods.join("Tales from Appalachia-112128-1-0")));

        put(&data.join("F4SE/Plugins/B21_TalesFromAppalachia.dll"));
        assert_eq!(find_installed(tales, &data, None, None), Some(data.clone()));
        let app = temp.path().join("BACUP");
        let found = installed(&request(PairId::Fo76Fo4, true), &app, &data, &data, None);
        // A zip that ships the mod counts for Convert; one with only its scripts and settings templates does not.
        put(&app.join("mods/B21_TalesFromAppalachia/data/Scripts/x.pex"));
        assert_eq!(bundled_copy(&app, tales), None);
        put(&app.join("mods/B21_TalesFromAppalachia/F4SE/Plugins/B21_TalesFromAppalachia.dll"));
        assert_eq!(bundled_copy(&app, tales), Some(app.join("mods/B21_TalesFromAppalachia")));
        assert_eq!(found.iter().map(|(c, at)| (c.name.as_str(), at.clone())).collect::<Vec<_>>(), [("B21_TalesFromAppalachia", data.clone())]);

        // The zip ships the latest: a copy in Data is overwritten, whether the deploy is Data or a mod folder.
        let fo76 = request(PairId::Fo76Fo4, true);
        assert!(installed(&fo76, &app, &data, &data, None).is_empty());
        let in_mod_folder = installed(&fo76, &app, &data, &deploy, None);
        assert_eq!(in_mod_folder.iter().map(|(_, at)| at.clone()).collect::<Vec<_>>(), [mods.join("Tales from Appalachia-112128-1-0")]);
        std::fs::remove_dir_all(mods.join("Tales from Appalachia-112128-1-0")).unwrap();
        assert!(installed(&fo76, &app, &data, &deploy, None).is_empty());
    }
}
