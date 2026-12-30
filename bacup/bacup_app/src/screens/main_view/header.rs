use bacup_driver::{PairId, RunMode};
use bacup_driver::util::worker_advice::system_worker_recommendation;
use dear_app::imgui::Ui;
use mk_core::settings::ToolkitSettings;
use ui_kit::widgets::{heading, scaled, status_indicator};

use super::{Logo, panel_settings::{LoadContext, PanelSettings}};
use crate::app::Cx;
use crate::project::Profile;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PanelInfo {
    pub status_line: String,
    pub can_convert: bool,
}

pub fn load_context(settings: &ToolkitSettings) -> LoadContext {
    let recommendation = system_worker_recommendation();
    let max_workers = (recommendation.cpu_count as u32).saturating_sub(1).max(1);
    LoadContext { has_playtest_root: settings.get_game_paths("fo76").get("pts_root_dir").and_then(|v| v.as_str()).is_some_and(|dir| !dir.is_empty()), recommended_workers: recommendation.recommended as u32, max_workers }
}

pub fn read_info(cx: &mut Cx, profile: &Profile, settings: &PanelSettings) -> PanelInfo {
    let request = settings.build_request(RunMode::Full);
    let version = cx.services.detect_installed_version(profile.pair, &request.install).unwrap_or_default();
    let deploy = cx.services.deploy_state(&request).unwrap_or_default();
    let exe = version.game_exe.unwrap_or_else(|| {
        let root = version.checked_root.map_or_else(|| "(not set)".to_owned(), |root| root.display().to_string());
        format!("unknown (checked: {root})")
    });
    let left = if profile.pair == PairId::Fo76Fo4 {
        format!("Installed: {}", version.plugin.unwrap_or_else(|| "(not deployed)".into()))
    } else {
        let pairs: Vec<&str> = settings.pairs().into_iter().map(PairId::as_str).collect();
        format!("Pair: {}", pairs.join(" then "))
    };
    PanelInfo { status_line: format!("{left}  ·  Game (Fallout4.exe): {exe}"), can_convert: deploy.can_convert }
}

pub fn draw(ui: &Ui, profile: &Profile, logo: &Logo, info: &PanelInfo) {
    let pos = ui.cursor_screen_pos();
    let available = ui.content_region_avail();
    let logo_width = scaled(ui, 200.0).min(available[0] * 0.32);
    image_in_box(ui, logo, [pos[0] + available[0] - logo_width, pos[1]], [logo_width, scaled(ui, 56.0)]);
    let wrap = ui.push_text_wrap_pos(ui.cursor_pos()[0] + available[0] - logo_width - scaled(ui, 16.0));
    heading(ui, profile.title, 26.0);
    status_indicator(ui, &format!("{}  →  Fallout 4  ·  {}", profile.source_label, info.status_line), "muted");
    drop(wrap);
}

fn image_in_box(ui: &Ui, logo: &Logo, position: [f32; 2], size: [f32; 2]) {
    let width = size[0].min(size[1] * logo.aspect);
    let height = width / logo.aspect;
    let left = position[0] + (size[0] - width) / 2.0;
    let top = position[1] + (size[1] - height) / 2.0;
    let draw = ui.get_window_draw_list();
    let _clip = draw.push_clip_rect(position, [position[0] + size[0], position[1] + size[1]], true);
    draw.add_image(logo.texture, [left, top], [left + width, top + height], logo.uv0, logo.uv1, ui.get_color_u32_from_rgba([1.0; 4]));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playtest_root_follows_the_fo76_pts_root_dir_setting() {
        let dir = tempfile::tempdir().unwrap();
        let path = |name: &str| dir.path().join(name);
        let mut settings = ToolkitSettings::from_path(path("toolkit_settings.json"), path("editor_settings.json"));
        assert!(!load_context(&settings).has_playtest_root);
        settings.paths.insert("fo76".into(), serde_json::json!({"pts_root_dir": "C:/Playtest"}));
        assert!(load_context(&settings).has_playtest_root);
    }
}
