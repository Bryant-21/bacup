//! The settings column is drawn by the sibling modules; this file owns the frame around them and the per-project view state.

use bacup_driver::PairId;
use dear_app::imgui::{
    ChildFlags, Condition, ManagedTextureId, StyleColor, TableColumnFlags, TableFlags, TableOptions, TableSizingPolicy, Ui,
    WindowFlags,
};
use serde_json::Value;
use ui_kit::widgets::{expandable_section, scaled};

pub mod action_bar;
pub mod advanced;
pub mod commonwealth;
pub mod companion_mods;
pub mod conversion_settings;
pub mod game_download;
pub mod header;
pub mod install_audit;
pub mod install_info;
pub mod intro_video;
pub mod log_view;
pub mod native_materials;
pub mod own_mod;
pub mod panel_settings;
pub mod pbr_upgrade;
pub mod progress_estimate;
pub mod run_state;
pub mod sidebar;
pub mod status_column;
pub mod steam_login;
pub mod storage;

use crate::app::{App, Cx, PanelState, Route};
use crate::project::{PROFILES, Profile};
use conversion_settings::SettingsColumn;
use header::PanelInfo;
use panel_settings::PanelSettings;
use log_view::LogView;
use run_state::RunPhaseView;

const INFO_REFRESH_SECONDS: f64 = 2.0;

/// What the content column shows: the selected project, or one of the sidebar's "Convert your own" pages.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Project,
    OwnMod,
    PbrUpgrade,
}

pub struct Logo {
    pub texture: ManagedTextureId,
    pub uv0: [f32; 2],
    pub uv1: [f32; 2],
    pub aspect: f32,
}

struct ProjectView {
    log: LogView,
    log_fraction: f32,
    phases_drawn: usize,
    info: Option<PanelInfo>,
    info_time: f64,
    info_run_view: RunPhaseView,
    column: Option<SettingsColumn>,
    storage: Option<storage::StorageState>,
    audit: install_audit::AuditState,
    bar: action_bar::BarState,
}

pub struct MainScreen {
    pub logos: Vec<Logo>,
    pub settings_scroll: f32,
    views: Vec<ProjectView>,
    show_logs: Option<bool>,
    page: Page,
    own_mod: own_mod::OwnModState,
    pbr_upgrade: Option<app_texture_tools::texture_upgrader::TextureUpgraderTool>,
}

pub fn draw(ui: &Ui, main: &mut Option<MainScreen>, panels: &mut [PanelState], cx: &mut Cx) {
    if let Some(screen) = main {
        screen.draw(ui, panels, cx);
    }
}

const RUNNING_STREAM: &str = include_str!("../../../fixtures/run_running.ndjson");
const ERROR_STREAM: &str = include_str!("../../../fixtures/run_error.ndjson");
const CANCELLED_STREAM: &str = include_str!("../../../fixtures/run_cancelled.ndjson");
const COMPLETED_STREAM: &str = include_str!("../../../fixtures/run_completed_deployed.ndjson");

pub fn fixture(name: &str) -> Option<App> {
    let rest = name.strip_prefix("main-")?;
    let (state, logs) = match rest.strip_suffix("-logs") {
        Some(state) => (state, true),
        None => (rest, false),
    };
    let stream = match state {
        "idle" | "other-project" => "",
        "running" => RUNNING_STREAM,
        "error" => ERROR_STREAM,
        "cancelled" => CANCELLED_STREAM,
        "completed" => COMPLETED_STREAM,
        _ => return None,
    };
    if state == "other-project" && logs {
        return None;
    }
    let mut app = App::for_fixture(Route::Main);
    if state == "other-project" {
        app.active_project = "wasteland";
    }
    if logs {
        app.store.set(&mut app.settings, sidebar::SHOW_LOGS_KEY, Value::Bool(true));
    }
    crate::fixtures::replay(&mut app, stream, 1000);
    Some(app)
}

impl MainScreen {
    pub fn new(logos: Vec<Logo>, _install_path: String) -> Self {
        let views = PROFILES
            .iter()
            .map(|profile| ProjectView {
                log: LogView::new(profile.id),
                log_fraction: status_column::DEFAULT_LOG_FRACTION,
                phases_drawn: 0,
                info: None,
                info_time: 0.0,
                info_run_view: RunPhaseView::Idle,
                column: None,
                storage: None,
                audit: install_audit::AuditState::new(),
                bar: action_bar::BarState::new(),
            })
            .collect();
        Self { logos, settings_scroll: 0.0, views, show_logs: None, page: Page::Project, own_mod: Default::default(), pbr_upgrade: None }
    }

    pub fn draw(&mut self, ui: &Ui, panels: &mut [PanelState], cx: &mut Cx) {
        let index = PROFILES.iter().position(|profile| profile.id == cx.project).unwrap_or(0);
        let profile = &PROFILES[index];
        let mut show_logs = *self.show_logs.get_or_insert_with(|| {
            cx.store.get(cx.settings, sidebar::SHOW_LOGS_KEY).is_some_and(|value| value.as_bool().unwrap_or(false))
        });
        let running = std::array::from_fn(|i| panels[i].run_state.is_running());

        let view = &mut self.views[index];
        let run_view = panels[index].run_state.view;
        let now = ui.time();
        if view.info.is_none() || now - view.info_time > INFO_REFRESH_SECONDS || view.info_run_view != run_view {
            let settings = panels[index].settings(cx.store, cx.settings, profile.id);
            view.info = Some(header::read_info(cx, profile, settings));
            view.info_time = now;
            view.info_run_view = run_view;
        }
        game_download::tick(cx);
        view.log.sync(&panels[index].run_state);
        let panel = &mut panels[index];
        let usage_generation = panel.usage_generation;
        let panel_settings = panel.settings(cx.store, cx.settings, profile.id);
        view.column
            .get_or_insert_with(|| SettingsColumn::new(cx, panel_settings))
            .refresh(cx, panel_settings, now, running.iter().any(|active| *active));
        view.storage.get_or_insert_with(|| storage::StorageState::new(cx)).refresh(cx, panel_settings, usage_generation);
        view.bar.refresh(cx, panel_settings, now);
        let chosen = panel_settings.profile();

        let info = view.info.clone().expect("refreshed above");
        let Self { logos, views, settings_scroll, page, own_mod: own_mod_state, pbr_upgrade, .. } = self;
        let view = &mut views[index];
        let scroll = *settings_scroll;
        let run_active = running.iter().any(|active| *active);
        let owns_run = running[index];
        let viewport = ui.main_viewport();
        ui.window("B.A.C.U.P.##appalachia")
            .flags(WindowFlags::NO_DECORATION)
            .position(viewport.work_pos(), Condition::Always)
            .size(viewport.work_size(), Condition::Always)
            .build(|| {
                let Some(_layout) = ui.begin_table_with_flags(
                    "##appalachia_project_layout",
                    2,
                    TableOptions::new().sizing_policy(TableSizingPolicy::FixedFit),
                ) else {
                    return;
                };
                ui.table_setup_column_fixed_width("Projects", TableColumnFlags::NONE, scaled(ui, 248.0));
                ui.table_setup_column_stretch_weight("Project", TableColumnFlags::NONE, 1.0);
                ui.table_next_row();
                ui.table_set_column_index(0);
                // The split table's bottom cell padding, so the sidebar card ends with the action bar and status cards.
                let bottom = ui.clone_style().cell_padding()[1];
                ui.child_window("##appalachia_sidebar")
                    .size([0.0, -bottom])
                    .child_flags(ChildFlags::ALWAYS_USE_WINDOW_PADDING | ChildFlags::BORDERS)
                    .build(ui, || sidebar::draw(ui, cx, running, &mut show_logs, page));
                ui.table_set_column_index(1);
                // ChildBg is not pushed around BeginChild: dear-imgui-rs rejects a pop inside the child, and the background
                // equals the parent's WindowBg. No padding of its own: the window edge and the layout table's cell gap already space it.
                ui.child_window("##appalachia_project_content")
                    .flags(WindowFlags::NO_BACKGROUND)
                    .build(ui, || {
                        match *page {
                            Page::OwnMod => {
                                let _id = ui.push_id(own_mod::NAV_ID);
                                if own_mod::draw(ui, cx, own_mod_state, panels, run_active) {
                                    *page = Page::Project;
                                }
                                return;
                            }
                            Page::PbrUpgrade => {
                                let _id = ui.push_id(pbr_upgrade::NAV_ID);
                                pbr_upgrade::draw(ui, cx, pbr_upgrade);
                                return;
                            }
                            Page::Project => {}
                        }
                        let PanelState { run_state: run, settings: panel_settings, .. } = &mut panels[index];
                        let panel_settings = panel_settings.as_mut().expect("loaded above");
                        let _id = ui.push_id(profile.id);
                        header::draw(ui, chosen, &logos[index], &info);
                        let status = status_column::StatusView {
                            run,
                            can_convert: info.can_convert,
                            show_logs,
                            log: &mut view.log,
                            log_fraction: &mut view.log_fraction,
                            phases_drawn: &mut view.phases_drawn,
                            notice: game_download::compact_status().or_else(|| {
                                (profile.pair == PairId::Fo76Fo4 && !info.can_convert).then(game_download::convert_blocker).flatten()
                            }),
                        };
                        let column = view.column.as_mut().expect("refreshed above");
                        let maintenance = Maintenance {
                            storage: view.storage.as_mut().expect("refreshed above"),
                            audit: &mut view.audit,
                            bar: &view.bar,
                            run_active,
                            owns_run,
                        };
                        draw_split(ui, cx, profile, scroll, status, column, panel_settings, maintenance);
                    });
            });
        self.show_logs = Some(show_logs);
    }
}

struct Maintenance<'a> {
    storage: &'a mut storage::StorageState,
    audit: &'a mut install_audit::AuditState,
    bar: &'a action_bar::BarState,
    run_active: bool,
    owns_run: bool,
}

fn draw_split(
    ui: &Ui,
    cx: &mut Cx,
    profile: &Profile,
    scroll: f32,
    status: status_column::StatusView,
    column: &mut SettingsColumn,
    settings: &mut PanelSettings,
    maintenance: Maintenance,
) {
    // ImGui forces the inner vertical border on resizable tables; hide it for the split's EndTable and
    // restore the colors for the tables drawn inside the cells.
    let (light, strong) = (ui.style_color(StyleColor::TableBorderLight), ui.style_color(StyleColor::TableBorderStrong));
    let _hidden_light = ui.push_style_color(StyleColor::TableBorderLight, [0.0; 4]);
    let _hidden_strong = ui.push_style_color(StyleColor::TableBorderStrong, [0.0; 4]);
    let Some(_split) =
        ui.begin_table_with_flags("##appalachia_split", 2, TableFlags::RESIZABLE)
    else {
        return;
    };
    let _light = ui.push_style_color(StyleColor::TableBorderLight, light);
    let _strong = ui.push_style_color(StyleColor::TableBorderStrong, strong);
    ui.table_setup_column_stretch_weight("Settings", TableColumnFlags::NONE, 0.67);
    ui.table_setup_column_stretch_weight("Status", TableColumnFlags::NONE, 0.33);
    ui.table_next_row();
    ui.table_set_column_index(0);
    let available = ui.content_region_avail();
    let spacing = ui.clone_style().item_spacing();
    let rows = if available[0] >= scaled(ui, 480.0) + spacing[0] { 2 } else { 4 };
    let action_height = rows as f32 * (scaled(ui, action_bar::BUTTON_HEIGHT) + spacing[1]);
    ui.child_window("##appalachia_settings_pane")
        .size([0.0, scaled(ui, 60.0).max(available[1] - action_height)])
        .flags(WindowFlags::NO_BACKGROUND)
        .build(ui, || {
            if scroll > 0.0 {
                ui.set_scroll_y(scroll);
            }
            draw_settings_column(ui, cx, profile, column, settings, maintenance.storage, maintenance.audit, maintenance.run_active);
            if maintenance.owns_run {
                busy_overlay(ui, "Conversion In Progress");
            }
        });
    let bar_inputs = action_bar::BarInputs { settings, run_active: maintenance.run_active, owns_run: maintenance.owns_run };
    action_bar::draw(ui, cx, maintenance.bar, &bar_inputs);
    ui.table_set_column_index(1);
    ui.child_window("##appalachia_status_pane")
        .flags(WindowFlags::NO_SCROLLBAR | WindowFlags::NO_SCROLL_WITH_MOUSE | WindowFlags::NO_BACKGROUND)
        .build(ui, || status_column::draw(ui, status));
}

fn busy_overlay(ui: &Ui, message: &str) {
    use std::f32::consts::{PI, TAU};
    let (pos, size) = (ui.window_pos(), ui.window_size());
    let draw = ui.get_window_draw_list();
    let mut dim = ui.style_color(StyleColor::WindowBg);
    dim[3] = 0.75;
    draw.add_rect(pos, [pos[0] + size[0], pos[1] + size[1]], dim).filled(true).build();
    let radius = scaled(ui, 22.0);
    let center = [pos[0] + size[0] / 2.0, pos[1] + size[1] / 2.0 - radius];
    let start = (ui.time() as f32 * TAU) % TAU;
    draw.path_arc_to(center, radius, start, start + PI * 1.5, std::num::NonZeroUsize::new(32).unwrap());
    draw.path_stroke(ui.get_color_u32(StyleColor::CheckMark), scaled(ui, 4.0), Default::default());
    let text = ui.calc_text_size(message);
    let text_pos = [center[0] - text[0] / 2.0, center[1] + radius + scaled(ui, 14.0)];
    draw.add_text(text_pos, ui.get_color_u32(StyleColor::Text), message);
}

#[allow(clippy::too_many_arguments)]
fn draw_settings_column(
    ui: &Ui,
    cx: &mut Cx,
    profile: &Profile,
    column: &mut SettingsColumn,
    settings: &mut PanelSettings,
    storage_state: &mut storage::StorageState,
    audit: &mut install_audit::AuditState,
    run_active: bool,
) {
    ui.set_next_item_open_with_cond(true, Condition::Once);
    expandable_section(ui, "Storage and maintenance##appalachia", "Projected disk use, elevation and cleanup", || {
        storage::draw(ui, cx, storage_state, audit, &storage::StorageInputs { settings, run_active })
    });
    if profile.pair == PairId::FolonFo4 {
        // London takes the install target and workers; it always packs archives and builds no LOD.
        ui.set_next_item_open_with_cond(true, Condition::Once);
        expandable_section(ui, "London Immigration##appalachia", "London's folder and what this build converts", || {
            column.london_folder(ui, cx, settings);
            ui.spacing();
            ui.text_wrapped(
                "Fallout: London's plugin becomes its own world beside the Commonwealth: each Fallout 4 record \
                 London edits becomes London's own record or is left as it is in Fallout 4. London's files that \
                 change Fallout 4's own move to their own paths and London's records, meshes and materials point \
                 at them, so the Commonwealth keeps its look. London's ATTA-Boy becomes a Pip-Boy model to fit at \
                 the armor workbench. Its scripts, load screens and battle music come along, and London \
                 Immigration adds the Fallout: London new game start and the vertibird to London. Not converted \
                 yet: the creature sounds London's behavior graphs name (Fallout 4's play) and character creation.",
            );
        });
        ui.set_next_item_open_with_cond(true, Condition::Once);
        expandable_section(ui, "Conversion settings##appalachia", "Install target and workers", || {
            column.conversion(ui, cx, settings)
        });
        expandable_section(ui, "Companion mods##appalachia", "Fusion tools and standalone B21 mods installed with the conversion", || {
            column.companion_mods(ui, cx, settings)
        });
        expandable_section(ui, "Game install information##appalachia", "Detected game installs and source paths", || {
            column.install_info(ui, cx, settings)
        });
        return;
    }
    ui.set_next_item_open_with_cond(true, Condition::Once);
    expandable_section(ui, "Conversion settings##appalachia", "Install target, assets, LOD and workers", || {
        column.conversion(ui, cx, settings)
    });
    if profile.pair == PairId::Fo4Starfield {
        ui.set_next_item_open_with_cond(true, Condition::Once);
        expandable_section(ui, "Starfield conversion##appalachia", "Fallout 4 source and Starfield target", || {
            column.commonwealth(ui, cx, settings)
        });
    } else {
        conversion_settings::open_for_fixture(ui, 3);
        expandable_section(ui, "Companion mods##appalachia", "Fusion tools and standalone B21 mods installed with the conversion", || {
        column.companion_mods(ui, cx, settings)
        });
    }
    if native_materials::applies(profile.pair) && crate::menu::developer_options(cx.settings) {
        conversion_settings::open_for_fixture(ui, 0);
        expandable_section(
            ui,
            "Native PBR Materials##appalachia",
            "Native materials and PBR textures, rendered by Fusion Shaders",
            || column.native_materials(ui, cx, settings),
        );
    }
    if intro_video::shown(profile.pair) {
        expandable_section(
            ui,
            "Intro Video##appalachia",
            "Pick which Fallout 76 main menu video the conversion uses",
            || column.intro_video(ui, cx, settings),
        );
    }
    conversion_settings::open_for_fixture(ui, 1);
    expandable_section(ui, "Game install information##appalachia", "Detected game installs and source paths", || {
        column.install_info(ui, cx, settings)
    });
    conversion_settings::open_for_fixture(ui, 2);
    expandable_section(ui, "Archives##appalachia", "Reading the game's archives, and BA2 packing and compression", || {
        column.archives(ui, cx, settings)
    });
    conversion_settings::open_for_fixture(ui, 2);
    expandable_section(ui, "Upgrade and Recovery##appalachia", "Upgrade, resume, partial runs, repair and undeploy", || {
        column.recovery(ui, cx, settings)
    });
    conversion_settings::open_for_fixture(ui, 2);
    expandable_section(ui, "Advanced##appalachia", "Textures, previs, baking and diagnostics", || {
        column.advanced(ui, cx, settings)
    });
}
