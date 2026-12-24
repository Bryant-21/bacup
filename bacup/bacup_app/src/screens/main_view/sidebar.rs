use dear_app::imgui::Ui;
use serde_json::Value;
use ui_kit::widgets::{heading, navigation_item, scaled, toggle};

use bacup_driver::PairId;

use crate::actions::Action;
use crate::app::Cx;
use crate::project::{PROFILES, Profile};

use super::{Page, own_mod, pbr_upgrade};

pub const SHOW_LOGS_KEY: &str = "show_logs";

pub fn draw(ui: &Ui, cx: &mut Cx, running: [bool; PROFILES.len()], show_logs: &mut bool, page: &mut Page) {
    heading(ui, "B.A.C.U.P.", 17.0);
    ui.spacing();
    let footer = scaled(ui, 38.0) + crate::music::panel::extra_height(ui, cx);
    ui.child_window("##appalachia_project_list").size([0.0, -footer - ui.clone_style().item_spacing()[1]]).build(ui, || {
        let mut entry = |profile: &Profile, running: bool| {
            let label = if profile.coming_soon() {
                format!("{}\nComing soon", profile.title)
            } else if running {
                format!("{}\nConverting…", profile.title)
            } else {
                profile.title.to_owned()
            };
            let _disabled = ui.begin_disabled_with_cond(profile.coming_soon());
            if navigation_item(ui, profile.id, &label, *page == Page::Project && profile.id == cx.project, profile.icon) {
                *page = Page::Project;
                if profile.id != cx.project {
                    cx.actions.push(Action::SwitchProject(profile.id));
                }
            }
        };
        ui.text_disabled("Fallout 4");
        for (index, profile) in PROFILES.iter().enumerate().filter(|(_, p)| p.pair != PairId::Fo4Starfield) {
            entry(profile, running[index]);
        }
        ui.spacing();
        ui.separator();
        ui.text_disabled("Starfield");
        for (index, profile) in PROFILES.iter().enumerate().filter(|(_, p)| p.pair == PairId::Fo4Starfield) {
            entry(profile, running[index]);
        }
        ui.spacing();
        ui.separator();
        ui.text_disabled("Convert your own");
        if navigation_item(ui, own_mod::NAV_ID, own_mod::NAV_TITLE, *page == Page::OwnMod, own_mod::NAV_ICON) {
            *page = Page::OwnMod;
        }
        if navigation_item(ui, pbr_upgrade::NAV_ID, pbr_upgrade::NAV_TITLE, *page == Page::PbrUpgrade, pbr_upgrade::NAV_ICON) {
            *page = Page::PbrUpgrade;
        }
        ui.spacing();
        ui.separator();
        if toggle(ui, "Show logs##appalachia", show_logs) {
            cx.store.set(cx.settings, SHOW_LOGS_KEY, Value::Bool(*show_logs));
            if let Err(error) = cx.store.save(cx.settings) {
                eprintln!("cannot save show_logs: {error}");
            }
        }
    });
    ui.group(|| {
        ui.separator();
        crate::music::panel::draw(ui, cx);
    });
}
