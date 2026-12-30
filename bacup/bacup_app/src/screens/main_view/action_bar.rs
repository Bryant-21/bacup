use bacup_driver::RunMode;
use bacup_driver::services::DeployState;
use dear_app::imgui::Ui;
use ui_kit::widgets::{action_button, scaled};

use super::conversion_settings::{tooltip, upgrade_requires_full};
use super::panel_settings::{ActionGates, PanelSettings};
use super::storage::fixture_app;
use crate::actions::Action;
use crate::app::{App, Cx, Modal};
use crate::dialogs::tales_config::TalesConfigState;

const ICON_PLAY: &str = "\u{f04b}";
const ICON_SLIDERS: &str = "\u{f1de}";
const ICON_STOP: &str = "\u{f04d}";
const ICON_FOLDER_OPEN: &str = "\u{f07c}";
const REFRESH_SECONDS: f64 = 2.0;
pub const BUTTON_HEIGHT: f32 = 40.0;

const TALES_TIP: &str =
    "Tales from Appalachia settings (the in-game TFA CONFIG menu), written to its ini when the mod is installed.";
const NO_FEATURES_TIP: &str = "Only the Fallout 76 conversion has configurable features.";
const COMPANIONS_TIP: &str = "Deploy only the bundled companion mods using the installation settings above. \
    Requires a converted plugin in the workspace or install folder. The converted mod and its temporary files are kept.";

pub struct BarState {
    deploy: DeployState,
    upgrade_requires_full: bool,
    refreshed_at: f64,
}

impl BarState {
    pub fn new() -> Self {
        Self { deploy: DeployState::default(), upgrade_requires_full: true, refreshed_at: f64::NEG_INFINITY }
    }

    pub fn refresh(&mut self, cx: &Cx, settings: &PanelSettings, now: f64) {
        if now - self.refreshed_at <= REFRESH_SECONDS {
            return;
        }
        let request = settings.build_request(RunMode::Full);
        self.deploy = cx.services.deploy_state(&request).unwrap_or_default();
        // A chained run upgrades only when no pair needs a full build.
        self.upgrade_requires_full = settings.pairs().into_iter().any(|pair| {
            cx.services.upgrade_plan(pair, &request.install, None).map_or(true, |plan| upgrade_requires_full(&plan))
        });
        self.refreshed_at = now;
    }

    pub fn hint(&self) -> &str {
        &self.deploy.hint
    }
}

pub struct BarInputs<'a> {
    pub settings: &'a PanelSettings,
    pub run_active: bool,
    /// This project's job is the running one (Cancel replaces Deploy existing).
    pub owns_run: bool,
}

/// Convert: the Nexus companion check, then the free-space check; the wait / low-space dialogs start the run.
pub fn request_conversion(cx: &mut Cx, settings: &PanelSettings, upgrade_requires_full: bool, can_add_fallout3: bool) {
    let mut request = settings.build_request(settings.convert_mode(upgrade_requires_full));
    if can_add_fallout3 && settings.keep_new_vegas {
        request = bacup_driver::regen::chain::step_request(&request, bacup_driver::PairId::Fo3Fo4);
    }
    crate::dialogs::nexus_companions::check_then_convert(cx, request);
}

pub fn open_tales_config(cx: &mut Cx, settings: &PanelSettings) {
    let state = TalesConfigState::new(settings.build_request(RunMode::Full));
    cx.actions.push(Action::OpenModal(Modal::TalesConfig(Box::new(state))));
}

pub fn draw(ui: &Ui, cx: &mut Cx, bar: &BarState, inputs: &BarInputs) {
    let BarInputs { settings, run_active, owns_run } = *inputs;
    let gates = ActionGates::new(&bar.deploy, run_active, false, settings.install_location);
    let default_pair = settings.is_default_pair();
    let available = ui.content_region_avail()[0];
    let gap = ui.clone_style().item_spacing()[0];
    let side_by_side = available >= scaled(ui, 480.0) + gap;
    let width = if side_by_side { (available - gap) / 2.0 } else { available };
    let height = scaled(ui, BUTTON_HEIGHT);

    if action_button(ui, "Convert##appalachia", true, width, height, ICON_PLAY, gates.can_convert) {
        request_conversion(cx, settings, bar.upgrade_requires_full, bar.deploy.can_add_fallout3);
    }
    let fo76 = settings.pair == bacup_driver::PairId::Fo76Fo4;
    let blocker = fo76.then(super::game_download::convert_blocker).flatten();
    if !gates.can_convert
        && let Some(hint) = blocker.as_deref().or(bar.deploy.convert_blocker.as_deref())
    {
        tooltip(ui, hint);
    } else if gates.can_convert
        && let Some(warning) = fo76.then(super::game_download::old_source_warning).flatten()
    {
        tooltip(ui, warning);
    }
    if side_by_side {
        ui.same_line();
    }
    if action_button(ui, "Configure features##appalachia", false, width, height, ICON_SLIDERS, default_pair && !run_active) {
        open_tales_config(cx, settings);
    }
    tooltip(ui, if default_pair { TALES_TIP } else { NO_FEATURES_TIP });
    if run_active && owns_run {
        if action_button(ui, "Cancel##appalachia", false, width, height, ICON_STOP, true) {
            cx.actions.push(Action::Cancel);
        }
    } else if action_button(
        ui,
        "Deploy existing mod##appalachia",
        false,
        width,
        height,
        ICON_FOLDER_OPEN,
        gates.can_deploy_existing,
    ) {
        cx.actions.push(Action::StartMode(settings.project, RunMode::DeployExisting));
    }
    if !(run_active && owns_run) && !bar.hint().is_empty() {
        tooltip(ui, bar.hint());
    }
    if side_by_side {
        ui.same_line();
    }
    if action_button(
        ui,
        "Deploy companion mods##appalachia",
        false,
        width,
        height,
        ICON_FOLDER_OPEN,
        gates.can_deploy_companions,
    ) {
        cx.actions.push(Action::StartMode(settings.project, RunMode::DeployCompanions));
    }
    tooltip(ui, COMPANIONS_TIP);
}

pub fn fixture(name: &str) -> Option<App> {
    if name != "main-actions-running" {
        return None;
    }
    let mut app = fixture_app(|_| {});
    crate::fixtures::replay(&mut app, include_str!("../../../fixtures/run_running.ndjson"), 1000);
    Some(app)
}

#[cfg(test)]
pub(super) fn with_cx(body: impl FnOnce(&mut Cx)) -> Vec<Action> {
    let dir = tempfile::tempdir().unwrap();
    let mut settings = mk_core::settings::ToolkitSettings::from_path(
        dir.path().join("toolkit_settings.json"),
        dir.path().join("editor_settings.json"),
    );
    let mut store = crate::settings_store::SettingsStore;
    let driver: std::sync::Arc<dyn bacup_driver::Driver> = std::sync::Arc::new(bacup_driver::FakeDriver::from_ndjson("").unwrap());
    let mut actions = crate::actions::ActionQueue::default();
    let mut cx = Cx {
        settings: &mut settings,
        store: &mut store,
        driver: &driver,
        services: &crate::services::FakeServices,
        actions: &mut actions,
        project: "appalachia",
    };
    body(&mut cx);
    actions.drain()
}

#[cfg(test)]
mod tests {
    use bacup_driver::PairId;

    use super::super::panel_settings::LoadContext;
    use super::*;

    fn settings() -> PanelSettings {
        let context = LoadContext { has_playtest_root: false, recommended_workers: 4, max_workers: 7 };
        PanelSettings::defaults("appalachia", PairId::Fo76Fo4, context)
    }

    fn convert_modes(s: &PanelSettings, requires_full: bool) -> Vec<RunMode> {
        with_cx(|cx| request_conversion(cx, s, requires_full, false))
            .into_iter()
            .map(|action| match action {
                Action::OpenModal(Modal::SpaceWait { request, .. }) => request.mode,
                other => panic!("Convert must open the space check first, got {other:?}"),
            })
            .collect()
    }

    #[test]
    fn convert_opens_the_space_check_with_full_or_upgrade_mode() {
        let mut s = settings();
        assert_eq!(convert_modes(&s, false), [RunMode::Full]);
        s.upgrade = true;
        assert_eq!(convert_modes(&s, false), [RunMode::Upgrade]);
        assert_eq!(convert_modes(&s, true), [RunMode::Full], "a forced full build ignores the toggle");
    }
}
