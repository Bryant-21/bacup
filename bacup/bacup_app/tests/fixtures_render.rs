use bacup_app::fixtures;

#[test]
fn sidebar_draws_every_project_with_last_project_running() {
    use bacup_app::{app::Cx, project::PROFILES, screens::main_view::{Page, sidebar}};
    use dear_app::imgui::{Condition, Context};

    let mut app = fixtures::build("main-idle").unwrap();
    let mut ctx = Context::create();
    ctx.set_ini_filename(None::<std::path::PathBuf>).unwrap();
    ctx.font_atlas().try_claim_legacy_renderer().expect("legacy font atlas").build();
    ctx.io_mut().set_display_size([1000.0, 900.0]);
    ctx.io_mut().set_delta_time(1.0 / 60.0);
    let mut show_logs = false;
    for profile in &PROFILES {
        let mut cx = Cx {
            settings: &mut app.settings,
            store: &mut app.store,
            driver: &app.driver,
            services: &*app.services,
            actions: &mut app.actions,
            project: profile.id,
        };
        for _ in 0..2 {
            let ui = ctx.frame();
            ui.window("Sidebar").size([260.0, 900.0], Condition::Always).build(|| {
                let running = std::array::from_fn(|i| i == PROFILES.len() - 1);
                sidebar::draw(ui, &mut cx, running, &mut show_logs, &mut Page::Project);
            });
            let _ = ctx.render_legacy();
        }
    }
}
