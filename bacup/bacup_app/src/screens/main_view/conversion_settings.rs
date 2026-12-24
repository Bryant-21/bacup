//! Also holds the pieces the other settings sections share, and the standalone fixture host for the settings screenshots.

use std::cell::RefCell;

use bacup_driver::services::{DeployState, InstallInformation, UpgradePlan};
use bacup_driver::{Fo76Source, InstallLocation, LodProfile, PairId, RunMode};
use dear_app::imgui::{Condition, Ui};
use ui_kit::widgets::{status_indicator, toggle};

use super::panel_settings::{ActionGates, DeployFormat, Key, PanelSettings};
use crate::app::{App, Cx, Route};
use crate::services::Services;

const FO76_SOURCES: [(Fo76Source, &str); 2] =
    [(Fo76Source::Retail, "Fallout 76"), (Fo76Source::Playtest, "Fallout 76 Public Test Server")];
const INSTALL_LOCATIONS: [(InstallLocation, &str); 4] = [
    (InstallLocation::Mo2, "Selected Folder (MO2)"),
    (InstallLocation::Game, "Game Dir"),
    (InstallLocation::Vortex, "Vortex"),
    (InstallLocation::None, "None"),
];
const ASSET_FORMATS: [(DeployFormat, &str); 2] =
    [(DeployFormat::Standard, "Packed BA2"), (DeployFormat::Loose, "Loose files")];
const LOD_PROFILES: [(LodProfile, &str); 2] =
    [(LodProfile::HighQuality, "High quality"), (LodProfile::Performance, "Performance")];

/// What the layout hands every settings section; refreshed from `Services` by the caller.
pub struct ColumnInputs<'a> {
    /// Any job is running: every control in the column is disabled.
    pub run_active: bool,
    pub deploy: &'a DeployState,
    pub gates: ActionGates,
    pub plan: &'a UpgradePlan,
    pub install: &'a InstallInformation,
    pub has_playtest_root: bool,
    pub max_workers: u32,
    pub worker_note: &'a str,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ConversionState {
    /// Once the user flips "Upgrade existing deployment" the automatic default stops applying.
    pub upgrade_user_toggled: bool,
    /// The install folder was edited and waits for the text field to lose focus before it is saved.
    install_path_dirty: bool,
    /// The selected "Partial run" mode, an index into `advanced::PARTIAL_RUNS`.
    pub partial_run: usize,
}

/// Which optional rows are visible, derived from the settings alone.
#[derive(Debug, PartialEq, Eq)]
pub struct Rules {
    pub fo76_source: bool,
    pub install_folder: bool,
    pub mo2_profile_ini: bool,
    pub f4fs_forced: bool,
    pub starfield_dlc: bool,
    /// The FNV/FO3 rows (`legends_rows`).
    pub legends: bool,
}

pub fn rules(settings: &PanelSettings, has_playtest_root: bool) -> Rules {
    let non_standard = settings.deploy_format != DeployFormat::Standard;
    Rules {
        fo76_source: settings.is_default_pair() && has_playtest_root,
        install_folder: settings.needs_install_folder(),
        mo2_profile_ini: settings.install_location == InstallLocation::Mo2 && non_standard,
        f4fs_forced: settings.native_assets_effective(),
        starfield_dlc: settings.pair == PairId::StarfieldFo4,
        legends: settings.converts_fnv_faces(),
    }
}

/// No manifest means no upgrade path, same as a manifest that demands a rebuild.
pub fn upgrade_requires_full(plan: &UpgradePlan) -> bool {
    !plan.manifest_found || plan.requires_full
}

pub fn sync_upgrade(settings: &mut PanelSettings, state: &ConversionState, deploy: &DeployState, plan: &UpgradePlan) {
    let forced_full = upgrade_requires_full(plan);
    if !state.upgrade_user_toggled {
        settings.upgrade = deploy.esm_exists && !forced_full;
    } else if forced_full {
        settings.upgrade = false;
    }
}

pub fn upgrade_text(settings: &PanelSettings, plan: &UpgradePlan) -> Vec<String> {
    if !plan.manifest_found {
        return vec!["No upgrade manifest found - full build only.".into()];
    }
    if plan.requires_full {
        return vec!["This upgrade requires a full conversion.".into()];
    }
    let detected = plan.detected.as_deref().unwrap_or("unknown");
    let mut lines = vec![format!("Detected installed: {detected}")];
    if settings.upgrade {
        lines.push(format!("Target: {} (this build)", plan.target));
        lines.extend(plan.preview.iter().cloned());
    }
    lines
}

pub(super) use ui_kit::widgets::{grid, grid_cell as cell, tooltip};

pub(super) fn save(cx: &mut Cx, settings: &PanelSettings, key: Key) {
    if let Err(error) = settings.persist(cx.store, cx.settings, key) {
        eprintln!("cannot save {}: {error}", key.name());
    }
}

pub(super) fn flag(
    ui: &Ui,
    cx: &mut Cx,
    settings: &mut PanelSettings,
    key: Key,
    label: &str,
    tip: &str,
    field: fn(&mut PanelSettings) -> &mut bool,
) -> bool {
    let changed = toggle(ui, label, field(settings));
    tooltip(ui, tip);
    if changed {
        save(cx, settings, key);
    }
    changed
}

fn choice<T: Copy + PartialEq>(ui: &Ui, label: &str, options: &[(T, &str)], current: T) -> Option<T> {
    let names: Vec<&str> = options.iter().map(|(_, name)| *name).collect();
    let mut index = options.iter().position(|(value, _)| *value == current).unwrap_or(0);
    cell(ui, label);
    ui.combo_simple_string(format!("##{label}"), &mut index, &names).then(|| options[index].0)
}

pub fn draw(ui: &Ui, cx: &mut Cx, settings: &mut PanelSettings, inputs: &ColumnInputs, state: &mut ConversionState) {
    sync_upgrade(settings, state, inputs.deploy, inputs.plan);
    let _disabled = ui.begin_disabled_with_cond(inputs.run_active);
    let rules = rules(settings, inputs.has_playtest_root);
    grid(ui, "##conversion_target", || {
        if rules.fo76_source {
            if let Some(source) = choice(ui, "FO76 source", &FO76_SOURCES, settings.fo76_source) {
                settings.fo76_source = source;
                save(cx, settings, Key::Fo76Source);
            }
        }
        if let Some(location) = choice(ui, "Deploy to", &INSTALL_LOCATIONS, settings.install_location) {
            settings.install_location = location;
            save(cx, settings, Key::InstallLocation);
        }
        if let Some(format) = choice(ui, "Assets", &ASSET_FORMATS, settings.deploy_format) {
            settings.deploy_format = format;
            save(cx, settings, Key::DeployFormat);
        }
        tooltip(
            ui,
            "Packed writes standard BA2 archives. Loose copies the converted asset tree directly into the install folder.",
        );
    });
    if rules.install_folder {
        install_folder(ui, cx, settings, state);
    }
    let rules = self::rules(settings, inputs.has_playtest_root);
    grid(ui, "##conversion_options", || {
        if let Some(profile) = choice(ui, "LOD quality", &LOD_PROFILES, settings.lod_profile) {
            settings.lod_profile = profile;
            save(cx, settings, Key::LodProfile);
        }
        cell(ui, "Workers");
        let mut workers = settings.workers.min(inputs.max_workers) as i32;
        if ui.slider("##workers", 0, inputs.max_workers as i32, &mut workers) {
            settings.workers = workers as u32;
        }
        if ui.is_item_deactivated_after_edit() {
            save(cx, settings, Key::Workers);
        }
        let _wrap = ui.push_text_wrap_pos(0.0);
        status_indicator(ui, inputs.worker_note, "muted");
        if rules.starfield_dlc {
            cell(ui, "Starfield DLC");
            flag(ui, cx, settings, Key::StarfieldDlc, "##starfield_dlc",
                "On = also convert the installed Starfield DLC and add-on masters (Shattered Space, Terran Armada,                  Trackers Alliance, ship blueprints and the others BACUP knows); missing ones are skipped.                  Off = Starfield.esm only, plus SFBGS004 (REV-8), SFBGS00D (Free Lanes) and SFBGS047 (Moon Jumper) when installed.",
                |s| &mut s.starfield_dlc);
        }
        if rules.legends {
            legends_rows(ui, cx, settings);
        }
        if rules.mo2_profile_ini {
            cell(ui, "MO2 profile INI");
            flag(ui, cx, settings, Key::Mo2UseProfileIni, "##mo2ini",
                "Off = register archives in the global Documents\\My Games\\Fallout4\\Fallout4Custom.ini instead \
                 (for MO2 profiles that don't use profile-specific game INIs). Other folders use the global INI.",
                |s| &mut s.mo2_use_profile_ini);
        }
    });
}

/// Legends of the Wasteland's FNV/FO3 rows, inside a `grid`; "Convert your own" draws them for FNV/FO3 mods.
pub(super) fn legends_rows(ui: &Ui, cx: &mut Cx, settings: &mut PanelSettings) {
    cell(ui, "FO4 face morphs");
    flag(ui, cx, settings, Key::Fo4MorphFaces, "##fo4_morph_faces",
        "On = human and ghoul NPCs wear FO4's own head, shaped by FO4 face morphs fitted to their FNV/FO3 \
         faces (editable with LooksMenu, FO4 brows). Off = they keep their own FNV/FO3 heads, closest to the \
         originals. Children keep their FNV/FO3 heads either way.",
        |s| &mut s.fo4_morph_faces);
    if settings.fo4_morph_faces {
        cell(ui, "FO4 hair");
        flag(ui, cx, settings, Key::Fo4Hair, "##fo4_hair",
            "On = human NPCs with FO4 heads wear the FO4 hairstyle closest to their FNV/FO3 hair. Off = they wear \
             their own FNV/FO3 hair, converted. Ghouls keep their own hair either way: FO4 has no ghoul hair.",
            |s| &mut s.fo4_hair);
    }
    cell(ui, "Frame power armor");
    flag(ui, cx, settings, Key::FramePowerArmor, "##frame_power_armor",
        "FNV/FO3 power armor becomes FO4 frame power armor: separate torso, arm, leg and helmet pieces on a frame you enter.",
        |s| &mut s.frame_power_armor);
}

pub(super) fn upgrade(ui: &Ui, settings: &mut PanelSettings, inputs: &ColumnInputs, state: &mut ConversionState) {
    let forced_full = upgrade_requires_full(inputs.plan);
    let changed = {
        let _forced = ui.begin_disabled_with_cond(forced_full);
        let changed = toggle(ui, "Upgrade existing deployment##upgrade", &mut settings.upgrade);
        tooltip(
            ui,
            if forced_full {
                "This upgrade requires a full conversion."
            } else {
                "Reads the previous ESM from the install, or from the BACUP workspace if it was never deployed. \
                 Reuses the workspace when all eight loose-asset folders are present (the deployed BA2s are \
                 removed); otherwise extracts the deployed BA2s or copies a loose install back. Keeps the \
                 installed terrain, dense terrain, LOD and, when no meshes changed, precombines and previs. \
                 Then converts changed assets and redeploys the complete mod."
            },
        );
        changed
    };
    state.upgrade_user_toggled |= changed;
    let _wrap = ui.push_text_wrap_pos(0.0);
    status_indicator(ui, &upgrade_text(settings, inputs.plan).join("  ·  "), "muted");
}

fn install_folder(ui: &Ui, cx: &mut Cx, settings: &mut PanelSettings, state: &mut ConversionState) {
    let before = settings.install_path.clone();
    ui.align_text_to_frame_padding();
    ui.text_disabled("Install folder");
    let button = "Browse…##install_browse";
    let style = ui.clone_style();
    let button_width = ui.calc_text_size("Browse…")[0] + style.frame_padding()[0] * 2.0;
    ui.set_next_item_width(ui.content_region_avail()[0] - button_width - style.item_spacing()[0]);
    ui.input_text("##install_path", &mut settings.install_path).build();
    if ui.is_item_hovered() {
        ui.set_tooltip(settings.install_path.as_str());
    }
    ui.same_line();
    if ui.button(button) {
        if let Some(picked) = ui_kit::dialogs::pick_folder("Select install folder", &settings.install_path) {
            settings.install_path = picked.display().to_string();
        }
    }
    state.install_path_dirty |= settings.install_path != before;
    if state.install_path_dirty && !ui.is_any_item_active() {
        state.install_path_dirty = false;
        save(cx, settings, Key::InstallPath);
    }
    let _wrap = ui.push_text_wrap_pos(0.0);
    status_indicator(
        ui,
        "Choose a mod folder, such as MO2's mods/<Name> folder. Keep it outside the game installation folder",
        "muted",
    );
}

struct ColumnData {
    deploy: DeployState,
    plan: UpgradePlan,
    install: InstallInformation,
}

/// The live `PanelSettings` belong to `PanelState`; the main view calls `refresh` once per frame, then the four section methods.
pub struct SettingsColumn {
    state: ConversionState,
    data: ColumnData,
    refreshed_at: f64,
    run_active: bool,
    max_workers: u32,
    has_playtest_root: bool,
    worker_note: String,
}

const REFRESH_SECONDS: f64 = 2.0;

impl SettingsColumn {
    pub fn new(cx: &mut Cx, settings: &PanelSettings) -> Self {
        let context = super::header::load_context(cx.settings);
        let data = read_data(cx, settings);
        Self {
            state: ConversionState::default(),
            data,
            refreshed_at: f64::NEG_INFINITY,
            run_active: false,
            max_workers: context.max_workers,
            has_playtest_root: context.has_playtest_root,
            worker_note: bacup_driver::util::worker_advice::system_worker_recommendation().note.clone(),
        }
    }

    pub fn refresh(&mut self, cx: &mut Cx, settings: &mut PanelSettings, now: f64, run_active: bool) {
        if now - self.refreshed_at > REFRESH_SECONDS || run_active != self.run_active {
            self.data = read_data(cx, settings);
            self.has_playtest_root = super::header::load_context(cx.settings).has_playtest_root;
            self.refreshed_at = now;
        }
        self.run_active = run_active;
        sync_upgrade(settings, &self.state, &self.data.deploy, &self.data.plan);
    }

    fn with_inputs<R>(
        &mut self,
        settings: &mut PanelSettings,
        body: impl FnOnce(&mut PanelSettings, &mut ConversionState, &ColumnInputs) -> R,
    ) -> R {
        let gates = ActionGates::new(&self.data.deploy, self.run_active, false, settings.install_location);
        let inputs = ColumnInputs {
            run_active: self.run_active,
            deploy: &self.data.deploy,
            gates,
            plan: &self.data.plan,
            install: &self.data.install,
            has_playtest_root: self.has_playtest_root,
            max_workers: self.max_workers,
            worker_note: &self.worker_note,
        };
        body(settings, &mut self.state, &inputs)
    }

    pub fn conversion(&mut self, ui: &Ui, cx: &mut Cx, settings: &mut PanelSettings) {
        self.with_inputs(settings, |settings, state, inputs| draw(ui, cx, settings, inputs, state));
    }

    pub fn native_materials(&mut self, ui: &Ui, cx: &mut Cx, settings: &mut PanelSettings) {
        self.with_inputs(settings, |settings, _, inputs| super::native_materials::draw(ui, cx, settings, inputs));
    }

    pub fn intro_video(&mut self, ui: &Ui, cx: &mut Cx, settings: &mut PanelSettings) {
        self.with_inputs(settings, |settings, _, inputs| super::intro_video::draw(ui, cx, settings, inputs));
    }

    pub fn install_info(&mut self, ui: &Ui, cx: &mut Cx, settings: &mut PanelSettings) {
        self.with_inputs(settings, |settings, _, inputs| super::install_info::draw(ui, cx, settings, inputs));
    }

    pub fn advanced(&mut self, ui: &Ui, cx: &mut Cx, settings: &mut PanelSettings) {
        self.with_inputs(settings, |settings, _, inputs| super::advanced::draw(ui, cx, settings, inputs));
    }

    pub fn archives(&mut self, ui: &Ui, cx: &mut Cx, settings: &mut PanelSettings) {
        self.with_inputs(settings, |settings, _, inputs| super::advanced::draw_archives(ui, cx, settings, inputs));
    }

    pub fn recovery(&mut self, ui: &Ui, cx: &mut Cx, settings: &mut PanelSettings) {
        self.with_inputs(settings, |settings, state, inputs| super::advanced::draw_recovery(ui, cx, settings, inputs, state));
    }

    pub fn commonwealth(&mut self, ui: &Ui, cx: &mut Cx, settings: &mut PanelSettings) {
        self.with_inputs(settings, |settings, _, inputs| super::commonwealth::draw(ui, cx, settings, inputs));
    }

    // Fallout 4 comes from the same folder every project uses; only London's own install needs a row.
    pub fn london_folder(&mut self, ui: &Ui, cx: &mut Cx, settings: &mut PanelSettings) {
        let games = [("folon", "Fallout: London folder")];
        self.with_inputs(settings, |_, _, inputs| super::commonwealth::game_folders(ui, cx, inputs, &games));
    }

    pub fn companion_mods(&mut self, ui: &Ui, cx: &mut Cx, settings: &mut PanelSettings) {
        self.with_inputs(settings, |settings, _, inputs| super::companion_mods::draw(ui, cx, settings, inputs));
    }
}

fn read_data(cx: &Cx, settings: &PanelSettings) -> ColumnData {
    let request = settings.build_request(RunMode::Full);
    let plan = FIXTURE_HINTS
        .with(|hints| hints.borrow().plan.clone())
        .or_else(|| cx.services.upgrade_plan(settings.pair, &request.install, None).ok())
        .unwrap_or_default();
    ColumnData {
        deploy: cx.services.deploy_state(&request).unwrap_or_default(),
        plan,
        install: FIXTURE_HINTS
            .with(|hints| hints.borrow().install.clone())
            .unwrap_or_else(|| cx.services.install_information(settings.pair).unwrap_or_default()),
    }
}

/// Fixture-only: what the canned services and the first frame should show.
#[derive(Default)]
struct FixtureHints {
    plan: Option<UpgradePlan>,
    install: Option<InstallInformation>,
    /// Native materials, install info, advanced, companion mods.
    open: [bool; 4],
}

thread_local! {
    static FIXTURE_HINTS: RefCell<FixtureHints> = RefCell::new(FixtureHints::default());
}

/// Call right before a section header (0 native, 1 install info, 2 archives, recovery and advanced, 3 companion mods): opens it on the
/// first frame when a `main-settings-*` fixture asks for it.
pub fn open_for_fixture(ui: &Ui, section: usize) {
    if FIXTURE_HINTS.with(|hints| hints.borrow().open[section]) {
        ui.set_next_item_open_with_cond(true, Condition::Once);
    }
}

fn fixture_settings(project: &'static str, pair: PairId, edit: impl FnOnce(&mut PanelSettings)) -> PanelSettings {
    let context =
        super::panel_settings::LoadContext { has_playtest_root: true, recommended_workers: 16, max_workers: 31 };
    let mut settings = PanelSettings::defaults(project, pair, context);
    settings.install_path = r"C:\Modding\MO2\mods\SeventySix".into();
    edit(&mut settings);
    settings
}

pub fn fixture(name: &str) -> Option<App> {
    let default_pair = |edit: fn(&mut PanelSettings)| fixture_settings("appalachia", PairId::Fo76Fo4, edit);
    let mut install = None;
    let (settings, open, running, plan) = match name {
        "main-settings-native-pbr" => (
            default_pair(|s| {
                s.native_assets = true;
                s.replace_fo4_materials = true;
                s.upgrade_fo4_materials = true;
                s.bake_lighting = true;
            }),
            [true, false, false, false],
            false,
            available_plan(),
        ),
        "main-settings-install-info-open" => {
            install = Some(install_info_needing_setup());
            (default_pair(|_| {}), [false, true, false, false], false, available_plan())
        }
        "main-settings-mo2-loose" => (
            default_pair(|s| s.deploy_format = DeployFormat::Loose),
            [false, false, false, false],
            false,
            available_plan(),
        ),
        "main-settings-mo2-packed" => (default_pair(|_| {}), [false, true, false, false], false, available_plan()),
        "main-settings-loose-game" => (
            default_pair(|s| {
                s.install_location = InstallLocation::Game;
                s.deploy_format = DeployFormat::Loose;
            }),
            [false, true, false, false],
            false,
            available_plan(),
        ),
        "main-settings-native-on" => (default_pair(|s| s.native_assets = true), [true, false, false, false], false, available_plan()),
        "main-settings-native-starfield" => (
            fixture_settings("stars", PairId::StarfieldFo4, |s| s.native_assets = true),
            [true, false, false, false],
            false,
            available_plan(),
        ),
        "main-settings-london" => {
            (fixture_settings("london", PairId::FolonFo4, |_| {}), [false, false, false, false], false, available_plan())
        }
        "main-settings-wasteland-faces" => (
            fixture_settings("wasteland", PairId::FnvFo4, |s| s.fo4_morph_faces = true),
            [false, false, false, false],
            false,
            available_plan(),
        ),
        "main-settings-advanced-open" => (default_pair(|_| {}), [false, false, true, false], false, available_plan()),
        "main-settings-companions-open" => (
            default_pair(|s| s.excluded_mods = vec!["B21_Legendary".into()]),
            [false, false, false, true],
            false,
            available_plan(),
        ),
        "main-settings-running-disabled" => {
            (default_pair(|s| s.native_assets = true), [true, false, true, false], true, available_plan())
        }
        "main-settings-upgrade-available" => (default_pair(|_| {}), [false, false, false, false], false, available_plan()),
        "main-settings-upgrade-forced-full" => (
            default_pair(|_| {}),
            [false, false, false, false],
            false,
            UpgradePlan { requires_full: true, ..available_plan() },
        ),
        _ => return None,
    };
    let mut app = App::for_fixture(Route::Main);
    app.active_project = settings.project;
    settings.persist_all(&app.store, &mut app.settings).ok()?;
    FIXTURE_HINTS.with(|hints| *hints.borrow_mut() = FixtureHints { plan: Some(plan), install, open });
    if running {
        crate::fixtures::replay(&mut app, include_str!("../../../fixtures/run_running.ndjson"), 1000);
    }
    Some(app)
}

fn install_info_needing_setup() -> InstallInformation {
    let mut info = crate::services::FakeServices.install_information(PairId::Fo76Fo4).unwrap_or_default();
    let fo76 = &mut info.games[1].status;
    fo76.ok = false;
    fo76.message = "Fallout 76 was not found in Steam or GOG. Set its install folder in setup.".into();
    info.warning = Some("Fallout 76 is not verified; conversion cannot start.".into());
    info
}

fn available_plan() -> UpgradePlan {
    UpgradePlan {
        manifest_found: true,
        requires_full: false,
        detected: Some("alpha_v0.0.1".into()),
        target: "alpha_v0.0.2".into(),
        preview: vec!["Will regenerate: weapons, armor; redeploy the complete mod as Standard BA2s.".into()],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(pair: PairId, edit: impl FnOnce(&mut PanelSettings)) -> PanelSettings {
        fixture_settings("appalachia", pair, edit)
    }

    #[test]
    fn visibility_rules_table() {
        let default = rules(&settings(PairId::Fo76Fo4, |_| {}), true);
        assert!(default.fo76_source && default.install_folder);
        assert!(!default.mo2_profile_ini && !default.f4fs_forced);

        assert!(!rules(&settings(PairId::Fo76Fo4, |_| {}), false).fo76_source);
        assert!(!rules(&settings(PairId::StarfieldFo4, |_| {}), true).fo76_source);
        assert!(rules(&settings(PairId::StarfieldFo4, |_| {}), true).starfield_dlc);
        assert!(!default.starfield_dlc);

        let game_loose = rules(
            &settings(PairId::Fo76Fo4, |s| {
                s.install_location = InstallLocation::Game;
                s.deploy_format = DeployFormat::Loose;
            }),
            true,
        );
        assert!(!game_loose.install_folder && !game_loose.mo2_profile_ini);

        let mo2_loose = rules(&settings(PairId::Fo76Fo4, |s| s.deploy_format = DeployFormat::Loose), true);
        assert!(mo2_loose.mo2_profile_ini);

        let vortex = rules(&settings(PairId::Fo76Fo4, |s| s.install_location = InstallLocation::Vortex), true);
        assert!(vortex.install_folder);
        let none = rules(&settings(PairId::Fo76Fo4, |s| s.install_location = InstallLocation::None), true);
        assert!(!none.install_folder);

        assert!(rules(&settings(PairId::Fo76Fo4, |s| s.native_assets = true), true).f4fs_forced);
        assert!(rules(&settings(PairId::StarfieldFo4, |s| s.native_assets = true), true).f4fs_forced);
        for pair in [PairId::FnvFo4, PairId::Fo3Fo4] {
            assert!(!rules(&settings(pair, |s| s.native_assets = true), true).f4fs_forced);
        }
    }

    #[test]
    fn upgrade_defaults_follow_esm_and_manifest() {
        let deploy = DeployState { esm_exists: true, ..Default::default() };
        let mut s = settings(PairId::Fo76Fo4, |_| {});
        let mut state = ConversionState::default();

        sync_upgrade(&mut s, &state, &deploy, &available_plan());
        assert!(s.upgrade, "esm present, no rebuild needed: on by default");

        sync_upgrade(&mut s, &state, &DeployState::default(), &available_plan());
        assert!(!s.upgrade, "no previous esm: off");

        state.upgrade_user_toggled = true;
        s.upgrade = true;
        sync_upgrade(&mut s, &state, &DeployState::default(), &available_plan());
        assert!(s.upgrade, "user choice sticks");

        let forced = UpgradePlan { requires_full: true, ..available_plan() };
        sync_upgrade(&mut s, &state, &deploy, &forced);
        assert!(!s.upgrade, "forced full build switches it off even after a user toggle");

        assert!(upgrade_requires_full(&UpgradePlan::default()));
    }
}
