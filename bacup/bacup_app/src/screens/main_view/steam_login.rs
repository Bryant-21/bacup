//! One Steam QR sign-in per session, shared by every section that downloads from Steam. It lives in memory only and is never written or logged.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};

use dear_app::imgui::{Ui, WindowFlags};
use steam_depot::{SteamLogin, WebApiTransport};
use ui_kit::widgets::{scaled, status_indicator};

const POPUP: &str = "Sign in to Steam##steam_login";

type Waiter = (&'static str, Box<dyn FnOnce(Option<SteamLogin>) + Send>);

struct Popup {
    qr: Option<(usize, Vec<bool>)>,
    error: Option<String>,
    cancel: Arc<AtomicBool>,
}

#[derive(Default)]
struct State {
    login: Option<SteamLogin>,
    popup: Option<Popup>,
    waiting: Vec<Waiter>,
    /// The frame the popup was last drawn in: several sections call `draw_popup`, one draws it.
    drawn_frame: Option<usize>,
}

static STATE: LazyLock<Mutex<State>> = LazyLock::new(Mutex::default);

fn state() -> MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Runs `then(Some(login))` now when signed in. Otherwise opens the QR popup and runs it after the sign-in, or with
/// `None` when the player dismisses the popup. `owner` names the caller for [`withdraw`].
pub fn with_login(owner: &'static str, then: impl FnOnce(Option<SteamLogin>) + Send + 'static) {
    let mut state = state();
    if let Some(login) = state.login.clone() {
        drop(state);
        then(Some(login));
        return;
    }
    state.waiting.push((owner, Box::new(then)));
    if state.popup.is_some() {
        return;
    }
    let cancel = Arc::new(AtomicBool::new(false));
    state.popup = Some(Popup { qr: None, error: None, cancel: cancel.clone() });
    drop(state);
    std::thread::spawn(move || {
        let outcome = steam_depot::block_on(
            steam_depot::qr_login(&WebApiTransport::default(), |url| {
                if let Some(popup) = self::state().popup.as_mut() {
                    popup.qr = steam_depot::qr_modules(url).ok();
                }
            }),
            &cancel,
        );
        let mut state = self::state();
        let error = match outcome {
            Ok(Some(Ok(login))) => {
                state.popup = None;
                state.login = Some(login.clone());
                let waiting = std::mem::take(&mut state.waiting);
                drop(state);
                for (_, then) in waiting {
                    then(Some(login.clone()));
                }
                return;
            }
            Ok(None) => return,
            Ok(Some(Err(error))) => error.to_string(),
            Err(error) => error.to_string(),
        };
        if let Some(popup) = state.popup.as_mut() {
            popup.error = Some(error);
        }
    });
}

/// Drops `owner`'s waiting requests unrun, and cancels the sign-in when nobody else waits for it.
pub fn withdraw(owner: &'static str) {
    let mut state = state();
    state.waiting.retain(|(waiter, _)| *waiter != owner);
    if state.waiting.is_empty()
        && let Some(popup) = state.popup.take()
    {
        popup.cancel.store(true, Ordering::Relaxed);
    }
}

pub fn login() -> Option<SteamLogin> {
    state().login.clone()
}

/// The session's sign-in stopped working (a Steam connection was refused): the next request asks again.
pub fn forget() {
    state().login = None;
}

pub fn draw_popup(ui: &Ui) {
    let (qr, error) = {
        let mut state = state();
        let frame = ui.frame_count();
        let Some(popup) = state.popup.as_ref().filter(|_| state.drawn_frame != Some(frame)) else { return };
        let shown = (popup.qr.clone(), popup.error.clone());
        state.drawn_frame = Some(frame);
        shown
    };
    ui.open_popup(POPUP);
    let Some(_popup) = ui.begin_modal_popup_config(POPUP).flags(WindowFlags::ALWAYS_AUTO_RESIZE).begin() else {
        return;
    };
    let closing = if let Some(error) = &error {
        status_indicator(ui, &format!("Steam sign-in failed: {error}"), "error");
        ui.button("Close##steam_login_popup")
    } else {
        ui.text("Scan this code with the Steam mobile app (Steam Guard > Scan a QR code).");
        ui.text_disabled("BACUP never sees your password. The sign-in lasts until BACUP closes.");
        match &qr {
            Some((width, modules)) => draw_qr(ui, *width, modules),
            None => ui.text_disabled("Contacting Steam…"),
        }
        ui.button("Cancel##steam_login_popup")
    };
    if closing {
        ui.close_current_popup();
        let waiting = {
            let mut state = state();
            if let Some(popup) = state.popup.take() {
                popup.cancel.store(true, Ordering::Relaxed);
            }
            std::mem::take(&mut state.waiting)
        };
        for (_, then) in waiting {
            then(None);
        }
    }
}

fn draw_qr(ui: &Ui, width: usize, modules: &[bool]) {
    let module = scaled(ui, 5.0);
    let quiet = 4.0 * module;
    let side = width as f32 * module + 2.0 * quiet;
    let origin = ui.cursor_screen_pos();
    let draw = ui.get_window_draw_list();
    draw.add_rect(origin, [origin[0] + side, origin[1] + side], ui.get_color_u32_from_rgba([1.0; 4])).filled(true).build();
    let dark = ui.get_color_u32_from_rgba([0.0, 0.0, 0.0, 1.0]);
    for (index, _) in modules.iter().enumerate().filter(|(_, dark)| **dark) {
        let x = origin[0] + quiet + (index % width) as f32 * module;
        let y = origin[1] + quiet + (index / width) as f32 * module;
        draw.add_rect([x, y], [x + module, y + module], dark).filled(true).build();
    }
    ui.dummy([side, side]);
}
