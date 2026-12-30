//! Credits > Alpha Testers: who sent code, and everyone who posted in the alpha bug channels on Discord.

use dear_app::imgui::{Condition, TableOptions, Ui};

use crate::actions::Action;
use crate::app::{App, Cx, DialogResult, Modal, Route};
use ui_kit::widgets::{heading, scaled};

const POPUP: &str = "Credits##alpha_testers";

const THANKS: &str = "I would like to thank all of the users below who helped me make this possible. None of this \
happens without you playing it, crashing, finding bugs, and reporting collision issues... all the collision issues.";

const CONTRIBUTORS: &[&str] = &["absterge (previs)"];

// Server name, then the Discord username in parentheses when they differ. Alphabetical, so no ranking.
const MOST_ACTIVE: &[&str] = &[
    "absterge", "Carbon1992#9805 (carbon1992)", "Dakotah (maplerift)",
    "eX gHOaL aRmy00", "guac (guacomanny)", "MoonHowler (moonhowler_3962)", "Soleful Phoenix", "Stringendi (Collision Pingu)",
    "ThreeMeatTray", "valerapan",
];

// Names whose glyphs the app font lacks (math bold, emoji, syllabics) are spelled in plain letters.
const EVERYONE_ELSE: &[&str] = &[
    "77wanderer", "Artycular", "AtomicTexan", "BerryDangerous",
    "BlahBlahDEEBlahBlah (blahblahdeeblahblah_midforever)", "CandleLight (idarkcastro)",
    "CAUTION!! (caution8755)", "Cololee", "DarkStar", "dgknix (dgknix_35035)", "Dominothecat804",
    "Donald Binks", "Fallout helper (bibobibobio)", "Frank Jack31", "Goostack (ghustak)", "HeroicPie",
    "iammrmikeman", "Ivy_Mike (syrianleadturn_)", "J_then (j_th3n)", "John Fallout (awokenfan)",
    "JohnyCashMachine", "Kyle (kylev24)", "Malignant_9 (ordomalleus)", "mikelit240", "Mr.Wifi", "MYCART",
    "N-Rant", "Neeher", "Nikkilak", "omn (omn.1)", "PepperMarquis (peppermarquis_74504)",
    "PowerGaming8590", "Ravelirio (ravelino8429)", "Real Sugar", "Resident Skybaby (haugbui.)",
    "sexyball (sexygolfball)", "silver ronin", "SkyBorik", "Surge122", "Toasted Dog (t0astedcat)",
    "VIKTOR (viktor7741)", "WanderingAce457", "xDunceCapn (duncecapn)", "xInfamousRYANx", "Zebrak",
];

pub fn draw(ui: &Ui, _cx: &mut Cx) -> DialogResult {
    ui.open_popup(POPUP);
    unsafe {
        dear_app::imgui::sys::igSetNextWindowSize(
            [scaled(ui, 640.0), scaled(ui, 560.0)].into(),
            Condition::Appearing as i32,
        );
    }
    let Some(_popup) = ui.begin_modal_popup_config(POPUP).begin() else {
        return DialogResult::Closed;
    };
    heading(ui, "Alpha Testers", 17.0);
    ui.separator();
    ui.child_window("##credits_body").size([0.0, -ui.frame_height_with_spacing()]).build(ui, || {
        ui.text_wrapped(THANKS);
        ui.spacing();
        heading(ui, "Contributors", 15.0);
        name_grid(ui, "##contributors", CONTRIBUTORS);
        ui.spacing();
        heading(ui, "Special thanks to our most active Alpha Testers", 15.0);
        name_grid(ui, "##most_active", MOST_ACTIVE);
        ui.spacing();
        heading(ui, "And everyone else who helped, talked with me, and just chatted along the way", 15.0);
        name_grid(ui, "##everyone_else", EVERYONE_ELSE);
    });
    if ui.button("Close") {
        ui.close_current_popup();
        return DialogResult::Closed;
    }
    DialogResult::Open
}

fn name_grid(ui: &Ui, id: &str, names: &[&str]) {
    let Some(_table) = ui.begin_table_with_flags(id, 2, TableOptions::new()) else { return };
    for name in names {
        ui.table_next_column();
        ui.text_wrapped(name);
    }
}

pub fn fixture(name: &str) -> Option<App> {
    (name == "credits").then(|| {
        let mut app = App::for_fixture(Route::Main);
        app.actions.push(Action::OpenModal(Modal::Credits));
        app
    })
}
