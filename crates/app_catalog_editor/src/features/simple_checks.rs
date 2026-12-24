//! These features only check their rows and describe them; their findings are warnings and never block a save.

use serde_json::{Map, Value};
use ui_kit::dear_app::imgui::{TableColumnFlags, TableFlags, Ui};
use ui_kit::widgets::{scaled, semantic_color};

use super::weapon_model_swaps::pair_issues;
use super::{EntryView, FeatureExtension, RemoveWording, ResultView};
use crate::catalog_io::parse_form_key;
use crate::model::{FeatureDocument, Problem, Row, Status};
use crate::schema_form::humanize;
use crate::widgets::curve::read_points;
use crate::workbench_logic::value_text;

/// Python's `format(x, "g")` through the workbench's number text.
fn g(x: f64) -> String {
    value_text(Some(&Value::from(x)), &|key| key.to_owned(), 1000)
}

fn text_of(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(s)) => s.clone(),
        Some(other) if !other.is_null() => other.to_string(),
        _ => String::new(),
    }
}

fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) | Some(Value::Bool(false)) => false,
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
        Some(Value::Number(n)) => n.as_f64().is_some_and(|x| x != 0.0),
        Some(Value::Bool(true)) => true,
    }
}

fn commas(number: i64) -> String {
    let digits = number.unsigned_abs().to_string();
    let mut out = String::new();
    for (index, c) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    if number < 0 { format!("-{out}") } else { out }
}

/// The key Tales looks a form up by: plugin case-insensitive, leading zeros immaterial.
fn canon(key: &str) -> String {
    parse_form_key(key).map_or_else(|| key.to_owned(), |(plugin, id)| format!("{plugin}:{id:X}"))
}

fn rows_of(doc: &FeatureDocument, section: &str) -> Vec<Row> {
    doc.rows(section).unwrap_or_default()
}

fn entry_rows(doc: &FeatureDocument, section: &str) -> Vec<Row> {
    rows_of(doc, section).into_iter().filter(|row| row.status != Status::Removed && row.entry.is_object()).collect()
}

fn own_rows(doc: &FeatureDocument, section: &str) -> Vec<Row> {
    rows_of(doc, section)
        .into_iter()
        .filter(|row| matches!(row.status, Status::Added | Status::Overridden) && row.entry.is_object())
        .collect()
}

fn live_keys(doc: &FeatureDocument, section: &str) -> Vec<String> {
    rows_of(doc, section).into_iter().filter(|row| row.status != Status::Removed).map(|row| row.key).collect()
}

fn warn(doc: &FeatureDocument, section: &str, key: Option<&str>, message: String) -> Problem {
    Problem::new(&doc.name, Some(section), key, message, false)
}

fn object(value: &Value) -> Option<&Map<String, Value>> {
    value.as_object()
}

fn plot_and_table_flags() -> TableFlags {
    TableFlags::ROW_BG | TableFlags::BORDERS_INNER_H
}

fn plot(ui: &Ui, id: &str, values: &[f32]) {
    let height = scaled(ui, 80.0).max(ui.content_region_avail()[0] * 0.2);
    ui.plot_lines_config(id, values).overlay_text("level 1 to 100").graph_size([-1.0, height]).build();
}

pub mod npc_stats {
    use super::*;

    pub const SAMPLE_LEVELS: [i32; 6] = [1, 5, 10, 25, 50, 100];
    const SCALED_SECTIONS: [&str; 5] = ["npcs", "weapons", "explosions", "armors", "races"];

    /// Tales' CurveAt: authored order, x held to the previous x, flat outside the points, linear between.
    pub fn curve_at(points: &[(f64, f64)], level: f64) -> f64 {
        let Some(first) = points.first() else { return 0.0 };
        let mut xs: Vec<f64> = Vec::new();
        for point in points.iter().take(64) {
            xs.push(xs.last().map_or(point.0, |&last| point.0.max(last)));
        }
        if level <= xs[0] {
            return first.1;
        }
        for index in 1..xs.len() {
            if level <= xs[index] {
                let span = xs[index] - xs[index - 1];
                if span <= 0.0 {
                    return points[index].1;
                }
                return points[index - 1].1 + (points[index].1 - points[index - 1].1) * (level - xs[index - 1]) / span;
            }
        }
        points[xs.len() - 1].1
    }

    pub fn preview(points: &[(f64, f64)]) -> Vec<(i32, f64)> {
        SAMPLE_LEVELS.iter().map(|&level| (level, curve_at(points, f64::from(level)))).collect()
    }

    fn curve_points(doc: &FeatureDocument) -> Vec<(String, Vec<(f64, f64)>)> {
        entry_rows(doc, "curves")
            .into_iter()
            .map(|row| (canon(&row.key), read_points(row.entry.get("points").unwrap_or(&Value::Null))))
            .collect()
    }

    /// Every curve key a row of npcs/weapons/explosions/armors/races refers to (objects only, like the reader).
    pub fn used_curves(entry: &Value) -> Vec<String> {
        let mut out = Vec::new();
        fn walk(value: &Value, out: &mut Vec<String>) {
            if let Value::Object(map) = value {
                for (name, child) in map {
                    match child {
                        Value::String(s) if !s.is_empty() && matches!(name.as_str(), "curve" | "health_curve" | "xp_curve") => {
                            out.push(s.clone());
                        }
                        _ => walk(child, out),
                    }
                }
            }
        }
        walk(entry, &mut out);
        out
    }

    pub struct NpcStats;

    impl FeatureExtension for NpcStats {
        fn problems(&self, doc: &FeatureDocument, _forms: Option<&dyn crate::forms::FormSource>) -> Vec<Problem> {
            if doc.name != "NpcStats" {
                return Vec::new();
            }
            let known = curve_points(doc);
            let sections = doc.sections();
            let mut out = Vec::new();
            for section in SCALED_SECTIONS.iter().filter(|s| sections.contains(*s)) {
                for row in entry_rows(doc, section) {
                    for curve in used_curves(&row.entry) {
                        if !known.iter().any(|(key, _)| *key == canon(&curve)) {
                            out.push(warn(doc, section, Some(&row.key), format!("Curve {curve} is not in any Curves row, so the flat value is used.")));
                        }
                    }
                }
            }
            out
        }

        fn result_view(&self, _doc: &FeatureDocument, section: &str) -> Option<ResultView> {
            if section == "curves" {
                Some(ResultView { title: "Value by level", draw: draw_curve })
            } else if SCALED_SECTIONS.contains(&section) {
                Some(ResultView { title: "Stats by level", draw: draw_scaled })
            } else {
                None
            }
        }

        fn sentence(&self, view: &EntryView) -> String {
            if view.section == "curves" {
                "A curve turns an actor's level into a number. Between points it blends smoothly; below the first and above the last point it stays flat.".into()
            } else {
                String::new()
            }
        }

        fn remove_wording(&self, _doc: &FeatureDocument, section: &str) -> Option<RemoveWording> {
            SCALED_SECTIONS.contains(&section).then(|| RemoveWording {
                label: "Keep Fallout 4's stats".into(),
                tooltip: "Your plugin removes this row, so the record keeps the stats Fallout 4 gives it.".into(),
                removed_note: "Removed: the record keeps Fallout 4's own stats.".into(),
            })
        }
    }

    fn level_table(ui: &Ui, name: &str, points: &[(f64, f64)]) {
        let Some(_table) = ui.begin_table_with_flags(format!("##levels{name}"), 1 + SAMPLE_LEVELS.len(), plot_and_table_flags()) else { return };
        ui.table_setup_column("Curve", TableColumnFlags::NONE, None);
        for level in SAMPLE_LEVELS {
            ui.table_setup_column(format!("L{level}"), TableColumnFlags::NONE, None);
        }
        ui.table_headers_row();
        ui.table_next_row();
        ui.table_next_column();
        ui.text(name);
        for (_, value) in preview(points) {
            ui.table_next_column();
            ui.text(g(value));
        }
    }

    fn draw_curve(ui: &Ui, view: &EntryView) -> Option<Value> {
        let points = read_points(view.entry().get("points").unwrap_or(&Value::Null));
        if points.is_empty() {
            ui.text_disabled("The curve has no points yet.");
            return None;
        }
        let values: Vec<f32> = (1..=100).map(|level| curve_at(&points, f64::from(level)) as f32).collect();
        plot(ui, "##curve_values", &values);
        level_table(ui, "This curve", &points);
        None
    }

    fn draw_scaled(ui: &Ui, view: &EntryView) -> Option<Value> {
        let entry = object(view.entry())?;
        let curves = curve_points(view.doc);
        let mut used = used_curves(view.entry());
        let mut seen = std::collections::HashSet::new();
        used.retain(|name| seen.insert(name.clone()));
        if !used.is_empty() {
            ui.separator_with_text("Curves it follows");
        }
        for name in &used {
            match curves.iter().find(|(key, _)| *key == canon(name)).map(|(_, points)| points).filter(|p| !p.is_empty()) {
                Some(points) => level_table(ui, &view.name_of(name), points),
                None => ui.text_disabled(format!("{}: not in any Curves row, so the flat value is used.", view.name_of(name))),
            }
        }
        ui.separator_with_text("Values");
        let name_of = |key: &str| view.name_of(key);
        for (name, value) in entry {
            ui.bullet_text(format!("{}: {}", humanize(name), value_text(Some(value), &name_of, 300)));
        }
        None
    }
}

pub mod perk_cards {
    use super::*;

    const SPECIAL: [&str; 7] = ["Strength", "Perception", "Endurance", "Charisma", "Intelligence", "Agility", "Luck"];

    fn rank_perk(rank: &Value) -> String {
        rank.get("perk").and_then(|perk| perk.get("form")).and_then(Value::as_str).unwrap_or("").to_owned()
    }

    fn ranks(entry: &Value) -> Vec<&Value> {
        entry.get("ranks").and_then(Value::as_array).map(|a| a.iter().collect()).unwrap_or_default()
    }

    pub fn card_problems(entry: &Value) -> Vec<String> {
        let mut out = Vec::new();
        let ranks = ranks(entry);
        for (index, rank) in ranks.iter().enumerate() {
            let number = index + 1;
            if rank_perk(rank).is_empty() {
                out.push(format!("Rank {number} grants no perk, so it does nothing."));
            }
            if !truthy(rank.get("cost")) {
                out.push(format!("Rank {number} costs no SPECIAL points."));
            }
        }
        if ranks.is_empty() {
            out.push("The card has no ranks.".into());
        }
        out
    }

    pub fn card_summary(entry: &Value) -> String {
        let stat = entry
            .get("special")
            .and_then(Value::as_i64)
            .and_then(|index| usize::try_from(index).ok())
            .and_then(|index| SPECIAL.get(index))
            .copied()
            .unwrap_or("no SPECIAL stat");
        let costs: Vec<String> = ranks(entry).iter().map(|rank| rank.get("cost").map_or("0".to_owned(), |c| text_of(Some(c)))).collect();
        let who = match entry.get("race_restriction").and_then(Value::as_i64).unwrap_or(0) {
            1 => "humans only",
            2 => "ghouls only",
            _ => "everyone",
        };
        let min_level = entry.get("min_level").map_or("0".to_owned(), |v| text_of(Some(v)));
        let costs = if costs.is_empty() { "none".to_owned() } else { costs.join("/") };
        format!("{stat} card for {who}, from level {min_level}. Rank costs: {costs}.")
    }

    pub struct PerkCards;

    impl FeatureExtension for PerkCards {
        fn problems(&self, doc: &FeatureDocument, _forms: Option<&dyn crate::forms::FormSource>) -> Vec<Problem> {
            if doc.name != "PerkCards" {
                return Vec::new();
            }
            entry_rows(doc, "cards")
                .iter()
                .flat_map(|row| card_problems(&row.entry).into_iter().map(|message| warn(doc, "cards", Some(&row.key), message)))
                .collect()
        }

        fn result_view(&self, _doc: &FeatureDocument, section: &str) -> Option<ResultView> {
            (section == "cards").then_some(ResultView { title: "Ranks", draw: draw_ranks })
        }

        fn sentence(&self, view: &EntryView) -> String {
            if view.section == "cards" && view.entry().is_object() { card_summary(view.entry()) } else { String::new() }
        }

        fn main_list(&self, _doc: &FeatureDocument, section: &str) -> Option<(&'static str, &'static str)> {
            (section == "cards").then_some(("ranks", "ranks"))
        }

        fn remove_wording(&self, _doc: &FeatureDocument, section: &str) -> Option<RemoveWording> {
            (section == "cards").then(|| RemoveWording {
                label: "Stop offering the card".into(),
                tooltip: "Your plugin removes the card, so Tales doesn't offer it.".into(),
                removed_note: "Removed: Tales doesn't offer this card.".into(),
            })
        }
    }

    fn draw_ranks(ui: &Ui, view: &EntryView) -> Option<Value> {
        if !view.entry().is_object() {
            return None;
        }
        let ranks = ranks(view.entry());
        if ranks.is_empty() {
            ui.text_disabled("The card has no ranks.");
            return None;
        }
        let flags = TableFlags::ROW_BG | TableFlags::BORDERS_INNER_H | TableFlags::RESIZABLE;
        let _table = ui.begin_table_with_flags("##ranks", 5, flags)?;
        for (title, weight) in [("Rank", 0.5), ("Cost", 0.5), ("Name", 1.5), ("Perk", 1.5), ("Does", 4.0)] {
            ui.table_setup_column_stretch_weight(title, TableColumnFlags::NONE, weight);
        }
        ui.table_headers_row();
        for (index, rank) in ranks.iter().enumerate() {
            ui.table_next_row();
            ui.table_next_column();
            ui.text((index + 1).to_string());
            ui.table_next_column();
            ui.text(rank.get("cost").map_or("0".to_owned(), |c| text_of(Some(c))));
            ui.table_next_column();
            let name = text_of(rank.get("name"));
            ui.text(if name.is_empty() { "(unnamed)" } else { &name });
            ui.table_next_column();
            let perk = rank_perk(rank);
            if perk.is_empty() { ui.text_disabled("no perk") } else { ui.text(view.name_of(&perk)) }
            ui.table_next_column();
            ui.text_wrapped(text_of(rank.get("description")));
        }
        None
    }
}

pub mod diseases {
    use super::*;

    fn place(kind: &str) -> &'static str {
        match kind {
            "water" => "water",
            "bed" => "a bed",
            "hazard" => "toxic air",
            "trap" => "a trap",
            _ => "a place",
        }
    }

    fn chance(entry: &Value) -> String {
        g(entry.get("chance").and_then(Value::as_f64).unwrap_or(0.0))
    }

    /// Plain-language ways the player can catch `disease` (a spell FormKey).
    pub fn sources_of(doc: &FeatureDocument, disease: &str) -> Vec<String> {
        let key = canon(disease);
        let mut out = Vec::new();
        for row in entry_rows(doc, "chance_rows") {
            let entry = &row.entry;
            if canon(&text_of(entry.get("disease"))) == key {
                out.push(format!("{}: {}% base chance ({})", place(&text_of(entry.get("type"))), chance(entry), text_of(entry.get("risk"))));
            }
        }
        for row in entry_rows(doc, "hits") {
            let entry = &row.entry;
            if canon(&text_of(entry.get("disease"))) == key {
                let aggressor = text_of(entry.get("aggressor"));
                let races: Vec<String> = entry.get("aggressor_races").and_then(Value::as_array).map(|a| a.iter().map(|r| text_of(Some(r))).collect()).unwrap_or_default();
                let who = if !aggressor.is_empty() {
                    aggressor
                } else if !races.is_empty() {
                    races.join(", ")
                } else {
                    "any creature".into()
                };
                out.push(format!("hit by {who}: {}% base chance", chance(entry)));
            }
        }
        for row in entry_rows(doc, "vectors") {
            let entry = &row.entry;
            let lists = entry.get("diseases").and_then(Value::as_array).is_some_and(|a| a.iter().any(|d| canon(&text_of(Some(d))) == key));
            if lists {
                let kind = text_of(entry.get("kind"));
                out.push(format!("{} with effect {}", if kind.is_empty() { "item" } else { &kind }, text_of(entry.get("effect"))));
            }
        }
        out
    }

    pub fn cure_count(doc: &FeatureDocument) -> usize {
        entry_rows(doc, "cures").len()
    }

    const NOTHING_GIVES: &str = "Nothing gives this disease. Add a water, bed or trap chance, a creature hit, or a food or drink effect that lists it.";

    /// (section, key, message)
    pub fn problem_messages(doc: &FeatureDocument) -> Vec<(&'static str, Option<String>, &'static str)> {
        let mut out = Vec::new();
        let diseases: Vec<Row> = rows_of(doc, "diseases").into_iter().filter(|row| row.status != Status::Removed).collect();
        for row in &diseases {
            let spell = row.entry.get("spell").and_then(Value::as_str).unwrap_or(&row.key);
            if sources_of(doc, spell).is_empty() {
                out.push(("diseases", Some(row.key.clone()), NOTHING_GIVES));
            }
        }
        if !diseases.is_empty() && cure_count(doc) == 0 {
            out.push(("cures", None, "There are diseases but no cure effects, so nothing can cure them early."));
        }
        if !entry_rows(doc, "carriers").is_empty() && entry_rows(doc, "hits").is_empty() {
            out.push(("carriers", None, "Creatures can be diseased but no creature hit gives a disease."));
        }
        out
    }

    pub struct Diseases;

    fn spell_of<'a>(view: &'a EntryView) -> &'a str {
        view.entry().get("spell").and_then(Value::as_str).unwrap_or(&view.row.key)
    }

    impl FeatureExtension for Diseases {
        fn problems(&self, doc: &FeatureDocument, _forms: Option<&dyn crate::forms::FormSource>) -> Vec<Problem> {
            if doc.name != "Diseases" {
                return Vec::new();
            }
            problem_messages(doc).into_iter().map(|(section, key, message)| Problem::new(&doc.name, Some(section), key.as_deref(), message.to_owned(), false)).collect()
        }

        fn has_detail(&self) -> bool {
            true
        }

        fn draw_detail(&self, ui: &Ui, view: &EntryView) {
            if view.row.status == Status::Removed || !view.entry().is_object() {
                return;
            }
            match view.section {
                "diseases" => ui.text_wrapped("The disease ends by itself after its duration, then can't return for the immunity time."),
                "chance_rows" => ui.text_wrapped("Each roll uses this base chance, made smaller by the player's Endurance, resistance and protective gear (see Settings), never below 1%."),
                "hits" => ui.text_wrapped("When this creature hits the player and is a carrier, the base chance is scaled by its level (see carrier settings) and capped at 85%."),
                _ => {}
            }
        }

        fn result_view(&self, _doc: &FeatureDocument, section: &str) -> Option<ResultView> {
            (section == "diseases").then_some(ResultView { title: "How it is caught", draw: draw_caught })
        }

        fn sentence(&self, view: &EntryView) -> String {
            if view.section != "diseases" || !view.entry().is_object() {
                return String::new();
            }
            let ways = sources_of(view.doc, spell_of(view));
            if ways.is_empty() {
                "Nothing gives this disease yet.".into()
            } else {
                format!("The player can catch this in {} way(s); {} cure effect(s) remove it early.", ways.len(), cure_count(view.doc))
            }
        }
    }

    fn draw_caught(ui: &Ui, view: &EntryView) -> Option<Value> {
        if !view.entry().is_object() {
            return None;
        }
        let ways = sources_of(view.doc, spell_of(view));
        if ways.is_empty() {
            ui.text_colored(semantic_color(ui, "warning"), NOTHING_GIVES);
        }
        for line in &ways {
            ui.bullet_text(line);
        }
        ui.spacing();
        ui.text_wrapped(format!("{} cure effect(s) can remove diseases early.", cure_count(view.doc)));
        None
    }
}

pub mod gold_bullion {
    use super::*;

    pub const HOLDING_LIMIT: i64 = 10_000;
    pub const HIGH_PRICE: i64 = 100_000;
    pub const VENDORS: [(&str, &str); 4] = [
        ("bullion", "Regs, Mortimer, Samuel, Minerva (25% discount) and Windy take gold bullion."),
        ("stamps", "Giuseppe's stamp shop takes stamps."),
        ("tadpole", "The tadpole vendors take tadpole badges."),
        ("possum", "The possum vendors take possum badges."),
    ];

    fn vendor(section: &str) -> Option<&'static str> {
        VENDORS.iter().find(|(name, _)| *name == section).map(|(_, text)| *text)
    }

    pub fn price_warning(section: &str, price: Option<&Value>) -> Option<String> {
        let price = price?.as_i64()?;
        if section == "bullion" && price > HOLDING_LIMIT {
            Some(format!("Costs more than the {} bullion a player can hold, so nobody can buy it.", commas(HOLDING_LIMIT)))
        } else if price > HIGH_PRICE {
            Some(format!("{} is unusually high.", commas(price)))
        } else {
            None
        }
    }

    pub fn discounted(price: i64) -> i64 {
        (price as f64 * 0.75).round_ties_even() as i64
    }

    pub struct GoldBullion;

    impl FeatureExtension for GoldBullion {
        fn problems(&self, doc: &FeatureDocument, _forms: Option<&dyn crate::forms::FormSource>) -> Vec<Problem> {
            if doc.name != "GoldBullion" {
                return Vec::new();
            }
            let mut out = Vec::new();
            for (section, _) in VENDORS {
                for row in entry_rows(doc, section) {
                    if let Some(message) = price_warning(section, row.entry.get("price")) {
                        out.push(warn(doc, section, Some(&row.key), message));
                    }
                }
            }
            out
        }

        fn result_view(&self, _doc: &FeatureDocument, section: &str) -> Option<ResultView> {
            vendor(section).map(|_| ResultView { title: "Who sells it", draw: draw_vendors })
        }

        fn sentence(&self, view: &EntryView) -> String {
            if vendor(view.section).is_none() {
                return String::new();
            }
            view.entry().get("price").and_then(Value::as_i64).map_or_else(String::new, |price| format!("Sold for {} {}.", commas(price), view.section))
        }

        fn remove_wording(&self, _doc: &FeatureDocument, section: &str) -> Option<RemoveWording> {
            vendor(section)?;
            Some(RemoveWording {
                label: "Stop selling it".into(),
                tooltip: format!("Your plugin removes the item from the {section} vendors' list, so they don't sell it."),
                removed_note: format!("Removed: the {section} vendors don't sell it."),
            })
        }
    }

    fn draw_vendors(ui: &Ui, view: &EntryView) -> Option<Value> {
        let text = vendor(view.section)?;
        if !view.entry().is_object() {
            return None;
        }
        ui.text_wrapped(format!("{text} Items missing from this list are not sold for it."));
        let price = view.entry().get("price");
        if let Some(price) = price.and_then(Value::as_i64) {
            ui.text(format!("Price: {}", commas(price)));
            if view.section == "bullion" {
                ui.text_disabled(format!("Minerva charges {} after her 25% discount.", commas(discounted(price))));
            }
        }
        if let Some(message) = price_warning(view.section, price) {
            ui.text_colored(semantic_color(ui, "warning"), message);
        }
        None
    }
}

pub mod food_spoilage {
    use super::*;

    pub const SAMPLE_LEVELS: [i32; 5] = [1, 10, 25, 50, 100];

    /// Tales' CurveAt: flat before the first and after the last point, linear between.
    pub fn curve_at(points: &[(f64, f64)], x: f64) -> f64 {
        let Some(first) = points.first() else { return 0.0 };
        if x <= first.0 {
            return first.1;
        }
        for pair in points.windows(2) {
            let (left, right) = (pair[0], pair[1]);
            if x <= right.0 {
                return if right.0 == left.0 { right.1 } else { left.1 + (right.1 - left.1) * (x - left.0) / (right.0 - left.0) };
            }
        }
        points[points.len() - 1].1
    }

    /// Minutes of play until fresh food at `level` spoils; `None` when it never does.
    pub fn minutes_to_spoil(points: &[(f64, f64)], level: f64, points_per_minute: f64, rate: f64) -> Option<f64> {
        let speed = points_per_minute * rate;
        (speed > 0.0).then(|| curve_at(points, level) / speed)
    }

    pub fn duration(minutes: Option<f64>) -> String {
        let Some(minutes) = minutes else { return "never".into() };
        if minutes < 60.0 {
            return format!("{minutes:.0} min");
        }
        let hours = minutes / 60.0;
        if hours < 48.0 { format!("{hours:.1} h") } else { format!("{:.1} days", hours / 24.0) }
    }

    pub fn strictly_increasing(points: &[(f64, f64)]) -> bool {
        points.windows(2).all(|pair| pair[1].0 > pair[0].0)
    }

    fn points_of(entry: &Value) -> Vec<(f64, f64)> {
        read_points(entry.get("curve").unwrap_or(&Value::Null))
    }

    fn speed(doc: &FeatureDocument) -> f64 {
        let setting = doc.settings().into_iter().find(|s| s.name == "points_per_minute").map(|s| s.value);
        match setting {
            None => 1.0,
            Some(value) => value.as_f64().unwrap_or(0.0),
        }
    }

    pub struct FoodSpoilage;

    impl FeatureExtension for FoodSpoilage {
        fn problems(&self, doc: &FeatureDocument, _forms: Option<&dyn crate::forms::FormSource>) -> Vec<Problem> {
            if doc.name != "FoodSpoilage" {
                return Vec::new();
            }
            entry_rows(doc, "foods")
                .iter()
                .filter(|row| !strictly_increasing(&points_of(&row.entry)))
                .map(|row| warn(doc, "foods", Some(&row.key), "The curve's levels (x) must increase from point to point.".into()))
                .collect()
        }

        fn result_view(&self, _doc: &FeatureDocument, section: &str) -> Option<ResultView> {
            (section == "foods").then_some(ResultView { title: "Spoilage over time", draw: draw_spoilage })
        }

        fn sentence(&self, view: &EntryView) -> String {
            if view.section != "foods" || !view.entry().is_object() {
                return String::new();
            }
            let points = points_of(view.entry());
            if points.is_empty() {
                return "This food has no curve of its own, so it spoils like its category's default (see Settings).".into();
            }
            let speed = speed(view.doc);
            format!(
                "Fresh at level 25, it spoils after {} of play; at level 100 after {}.",
                duration(minutes_to_spoil(&points, 25.0, speed, 1.0)),
                duration(minutes_to_spoil(&points, 100.0, speed, 1.0))
            )
        }

        fn remove_wording(&self, _doc: &FeatureDocument, section: &str) -> Option<RemoveWording> {
            (section == "foods").then(|| RemoveWording {
                label: "Use the category default".into(),
                tooltip: "Your plugin removes this food's own curve, so it spoils like its category's default from Settings.".into(),
                removed_note: "Removed: the food spoils like its category's default.".into(),
            })
        }
    }

    fn draw_spoilage(ui: &Ui, view: &EntryView) -> Option<Value> {
        let points = points_of(view.entry());
        if points.is_empty() {
            ui.text_wrapped("This food has no curve of its own; it uses its category's default from Settings.");
            return None;
        }
        let speed = speed(view.doc);
        let storage: Vec<(String, f64)> = view
            .doc
            .settings()
            .into_iter()
            .find(|s| s.name == "storage")
            .and_then(|s| s.value.as_object().map(|map| map.iter().map(|(kind, body)| (kind.clone(), body.get("rate").and_then(Value::as_f64).unwrap_or(1.0))).collect()))
            .unwrap_or_default();
        ui.text_disabled(format!("Minutes of play until fresh food spoils, by level. Ageing speed {} point(s) per minute.", g(speed)));
        let minutes: Vec<f32> = (1..=100).map(|level| minutes_to_spoil(&points, f64::from(level), speed, 1.0).unwrap_or(0.0) as f32).collect();
        plot(ui, "##spoilage", &minutes);
        let _table = ui.begin_table_with_flags("##spoil_table", 2 + storage.len(), plot_and_table_flags())?;
        ui.table_setup_column("Level", TableColumnFlags::NONE, None);
        ui.table_setup_column("Fresh", TableColumnFlags::NONE, None);
        for (kind, _) in &storage {
            ui.table_setup_column(format!("In {kind}"), TableColumnFlags::NONE, None);
        }
        ui.table_headers_row();
        for level in SAMPLE_LEVELS {
            ui.table_next_row();
            ui.table_next_column();
            ui.text(level.to_string());
            ui.table_next_column();
            ui.text(duration(minutes_to_spoil(&points, f64::from(level), speed, 1.0)));
            for (_, rate) in &storage {
                ui.table_next_column();
                ui.text(duration(minutes_to_spoil(&points, f64::from(level), speed, *rate)));
            }
        }
        None
    }
}

pub mod camp_emotes_reputation {
    use super::*;

    pub fn wallpaper_issues(entry: &Value, model_sets: &[String]) -> Vec<String> {
        let (material, swap) = (truthy(entry.get("material_swap")), text_of(entry.get("model_swap")));
        if truthy(entry.get("strip")) {
            return if material || !swap.is_empty() { vec!["the 'Remove Wallpaper' row carries no swaps; Tales ignores them".into()] } else { Vec::new() };
        }
        let mut out = Vec::new();
        if !material {
            out.push("no material swap; Tales drops this wallpaper from the build menu".to_owned());
        }
        if swap.is_empty() {
            out.push("no mesh swap set; Tales drops this wallpaper from the build menu".into());
        } else if !model_sets.contains(&swap) {
            out.push(format!("mesh swap set '{swap}' is not in the Mesh swap sets section; Tales drops this wallpaper"));
        }
        out
    }

    fn clip_ok(path: &str) -> bool {
        path.len() >= 5 && !path.contains("..") && !path.contains(':') && path.to_lowercase().ends_with(".hkx")
    }

    pub fn emote_issues(entry: &Value, categories: &[String]) -> Vec<String> {
        let kind = text_of(entry.get("kind"));
        if kind == "pet" {
            return vec!["pet emotes are withheld; Tales has no pet emote system".into()];
        }
        let mut out = Vec::new();
        if !entry.get("category_id").and_then(Value::as_str).is_some_and(|id| categories.iter().any(|c| c == id)) {
            out.push("category is not one of the categories; Tales drops the emote".to_owned());
        }
        if !truthy(entry.get("name")) || !truthy(entry.get("icon")) {
            out.push("name and icon are required; Tales drops the emote".into());
        }
        if !entry.get("duration").and_then(Value::as_f64).is_some_and(|d| d > 0.0 && d <= 60.0) {
            out.push("duration must be above 0 and at most 60 seconds; Tales drops the emote".into());
        }
        if !(0.0..=100.0).contains(&entry.get("dice_faces").and_then(Value::as_f64).unwrap_or(0.0)) {
            out.push("dice faces must be 0 to 100; Tales drops the emote".into());
        }
        if kind == "human" {
            if !truthy(entry.get("idle_id")) {
                out.push("a character emote needs an idle; Tales drops the emote".into());
            }
            let clips: Vec<String> = ["animation", "animation_female", "animation_power_armor"].iter().map(|k| text_of(entry.get(*k))).collect();
            if clips.iter().all(String::is_empty) {
                out.push("a character emote needs at least one animation clip; Tales drops the emote".into());
            }
            out.extend(clips.iter().filter(|c| !c.is_empty() && !clip_ok(c)).map(|c| format!("animation '{c}' must be a relative .hkx path; Tales drops the emote")));
        }
        out
    }

    pub fn faction_issues(entry: &Value) -> Vec<String> {
        let mut out = Vec::new();
        if !matches!(entry.get("code").and_then(Value::as_str), Some("Crater" | "Foundation")) {
            out.push("only the Crater and Foundation factions have HUD art; Tales skips others".to_owned());
        }
        if !truthy(entry.get("name")) || !truthy(entry.get("actor_value")) {
            out.push("a faction needs a name and an actor value; Tales skips it".into());
        }
        let thresholds: Vec<Option<f64>> = entry
            .get("tiers")
            .and_then(Value::as_array)
            .map(|tiers| tiers.iter().filter(|t| t.is_object()).map(|t| t.get("threshold").and_then(Value::as_f64)).collect())
            .unwrap_or_default();
        if thresholds.len() != 7 {
            out.push(format!("needs exactly 7 tiers, has {}; Tales skips the faction", thresholds.len()));
        } else if thresholds.iter().any(Option::is_none) || thresholds.windows(2).any(|pair| pair[0] >= pair[1]) {
            out.push("tier thresholds must rise strictly from tier 1 to tier 7; Tales skips the faction".into());
        }
        out
    }

    pub struct CampWallpapers;
    pub struct Emotes;
    pub struct Reputation;

    impl FeatureExtension for CampWallpapers {
        fn problems(&self, doc: &FeatureDocument, _forms: Option<&dyn crate::forms::FormSource>) -> Vec<Problem> {
            if doc.name != "CampWallpapers" {
                return Vec::new();
            }
            let sets = live_keys(doc, "model_swaps");
            let mut out: Vec<Problem> = own_rows(doc, "wallpapers")
                .iter()
                .flat_map(|row| wallpaper_issues(&row.entry, &sets).into_iter().map(|m| warn(doc, "wallpapers", Some(&row.key), m)))
                .collect();
            for row in rows_of(doc, "model_swaps").iter().filter(|r| matches!(r.status, Status::Added | Status::Overridden)) {
                let pairs = row.entry.as_array().cloned().unwrap_or_default();
                out.extend(pair_issues(&pairs).into_iter().map(|m| warn(doc, "model_swaps", Some(&row.key), m)));
            }
            out
        }
    }

    impl FeatureExtension for Emotes {
        fn problems(&self, doc: &FeatureDocument, _forms: Option<&dyn crate::forms::FormSource>) -> Vec<Problem> {
            if doc.name != "Emotes" {
                return Vec::new();
            }
            let categories = live_keys(doc, "categories");
            own_rows(doc, "entries")
                .iter()
                .flat_map(|row| emote_issues(&row.entry, &categories).into_iter().map(|m| warn(doc, "entries", Some(&row.key), m)))
                .collect()
        }
    }

    impl FeatureExtension for Reputation {
        fn problems(&self, doc: &FeatureDocument, _forms: Option<&dyn crate::forms::FormSource>) -> Vec<Problem> {
            if doc.name != "Reputation" {
                return Vec::new();
            }
            own_rows(doc, "factions")
                .iter()
                .flat_map(|row| faction_issues(&row.entry).into_iter().map(|m| warn(doc, "factions", Some(&row.key), m)))
                .collect()
        }

        fn result_view(&self, doc: &FeatureDocument, section: &str) -> Option<ResultView> {
            (doc.name == "Reputation" && section == "factions").then_some(ResultView { title: "Tiers", draw: draw_tiers })
        }

        fn main_list(&self, _doc: &FeatureDocument, section: &str) -> Option<(&'static str, &'static str)> {
            (section == "factions").then_some(("tiers", "tiers"))
        }
    }

    fn draw_tiers(ui: &Ui, view: &EntryView) -> Option<Value> {
        let entry = view.entry();
        let name_of = |key: &str| view.name_of(key);
        let name = text_of(entry.get("name"));
        ui.text_wrapped(format!(
            "{} counts reputation in {}.",
            if name.is_empty() { "This faction" } else { &name },
            value_text(entry.get("actor_value").or(Some(&Value::String(String::new()))), &name_of, 300)
        ));
        for message in faction_issues(entry) {
            ui.text_colored(semantic_color(ui, "warning"), message);
        }
        let tiers: Vec<&Map<String, Value>> = entry.get("tiers").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_object).collect()).unwrap_or_default();
        if tiers.is_empty() {
            return None;
        }
        let _table = ui.begin_table_with_flags("##tiers", 3, plot_and_table_flags())?;
        for title in ["Tier", "From", "Details"] {
            ui.table_setup_column(title, TableColumnFlags::NONE, None);
        }
        ui.table_headers_row();
        for (index, tier) in tiers.iter().enumerate() {
            ui.table_next_row();
            ui.table_next_column();
            ui.text((index + 1).to_string());
            ui.table_next_column();
            ui.text(value_text(tier.get("threshold"), &name_of, 300));
            ui.table_next_column();
            let rest: Map<String, Value> = tier.iter().filter(|(k, _)| *k != "threshold").map(|(k, v)| (k.clone(), v.clone())).collect();
            ui.text_wrapped(value_text(Some(&Value::Object(rest)), &name_of, 300));
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use serde_json::json;

    use super::camp_emotes_reputation::*;
    use super::*;
    use crate::model::{FeatureSource, Schemas};

    fn document(feature: &str) -> FeatureDocument {
        let schema_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../resource/catalog_schemas");
        let source = FeatureSource {
            plugin: "Mod.esp".into(),
            author_path: "Mod_catalog.json".into(),
            layers: Vec::new(),
            layer_problems: Vec::new(),
            author_doc: None,
            author_problems: Vec::new(),
        };
        FeatureDocument::new(feature, Rc::new(Schemas::load(&schema_dir).unwrap()), source).unwrap()
    }

    fn messages(extension: &dyn FeatureExtension, doc: &FeatureDocument) -> Vec<String> {
        extension.problems(doc, None).into_iter().map(|p| p.message).collect()
    }

    const FORM: &str = "SeventySix.esm:000800";

    fn emote() -> Value {
        json!({"form": FORM, "name": "Wave", "category_id": "SeventySix.esm:000900", "kind": "human", "icon": "icon",
               "idle_id": "SeventySix.esm:000801", "animation": "Actors\\Character\\Animations\\B21\\Emotes\\Wave.hkx",
               "duration": 3.0, "dice_faces": 0, "sound_ids": []})
    }

    #[test]
    fn wallpaper_rows_that_tales_drops_are_reported() {
        let sets = vec!["Set".to_owned()];
        assert!(wallpaper_issues(&json!({"form": FORM, "material_swap": FORM, "model_swap": "Set"}), &sets).is_empty());
        assert!(wallpaper_issues(&json!({"form": FORM, "strip": true}), &sets).is_empty());
        assert_eq!(wallpaper_issues(&json!({"form": FORM, "model_swap": "Other"}), &sets).len(), 2);
        assert!(wallpaper_issues(&json!({"form": FORM, "strip": true, "model_swap": "Set"}), &sets)[0].contains("carries no swaps"));
    }

    #[test]
    fn emote_rules_match_the_reader() {
        let categories = vec!["SeventySix.esm:000900".to_owned()];
        let human = emote();
        let with = |key: &str, value: Value| {
            let mut entry = human.clone();
            entry[key] = value;
            entry
        };
        assert!(emote_issues(&human, &categories).is_empty());
        assert!(!emote_issues(&with("duration", json!(61)), &categories).is_empty());
        assert!(!emote_issues(&with("animation", json!("x.nif")), &categories).is_empty());
        assert!(!emote_issues(&with("animation", json!("")), &categories).is_empty());
        assert!(!emote_issues(&with("category_id", json!("SeventySix.esm:000999")), &categories).is_empty());
        assert!(emote_issues(&json!({"kind": "icon", "category_id": "SeventySix.esm:000900", "name": "n", "icon": "i", "duration": 4}), &categories).is_empty());
        assert!(emote_issues(&json!({"kind": "pet"}), &categories)[0].contains("pet"));
    }

    #[test]
    fn reputation_needs_seven_rising_tiers() {
        let tiers: Vec<Value> = (0..7).map(|i| json!({"index": i, "label": format!("T{i}"), "threshold": i * 10, "global": null})).collect();
        let faction = json!({"code": "Crater", "name": "Crater", "actor_value": FORM, "tiers": tiers});
        assert!(faction_issues(&faction).is_empty());
        let mut short = faction.clone();
        short["tiers"] = Value::Array(tiers[..6].to_vec());
        assert!(faction_issues(&short).iter().any(|m| m.contains("7 tiers")));
        let mut flat = faction.clone();
        flat["tiers"] = Value::Array(tiers.iter().map(|t| json!({"threshold": 5, "index": t["index"]})).collect());
        assert!(faction_issues(&flat).iter().any(|m| m.contains("rise strictly")));
        let mut other = faction.clone();
        other["code"] = json!("Other");
        assert!(faction_issues(&other).iter().any(|m| m.contains("HUD art")));
    }

    #[test]
    fn diseases_warn_about_dead_ends() {
        let mut doc = document("Diseases");
        doc.set_entry("diseases", json!({"spell": "Mod.esp:000A01"}), None).unwrap();
        let found = messages(&diseases::Diseases, &doc);
        assert!(found.iter().any(|m| m.contains("Nothing gives this disease")) && found.iter().any(|m| m.contains("no cure effects")));
        doc.set_entry("chance_rows", json!({"type": "water", "risk": "Mod.esp:000A02", "disease": "mod.esp:0A01", "chance": 5}), None).unwrap();
        doc.set_entry("cures", json!({"effect": "Mod.esp:000A03"}), None).unwrap();
        assert!(messages(&diseases::Diseases, &doc).is_empty());
        let row = doc.rows("diseases").unwrap().remove(0);
        assert_eq!(diseases::sources_of(&doc, row.entry["spell"].as_str().unwrap()), vec!["water: 5% base chance (Mod.esp:000A02)"]);
    }

    #[test]
    fn food_spoilage_shows_time_to_spoil() {
        use food_spoilage::*;
        let points = [(1.0, 60.0), (50.0, 600.0)];
        assert_eq!(minutes_to_spoil(&points, 1.0, 1.0, 1.0), Some(60.0));
        assert_eq!(minutes_to_spoil(&points, 100.0, 2.0, 1.0), Some(300.0));
        assert_eq!(minutes_to_spoil(&points, 1.0, 1.0, 0.5), Some(120.0));
        assert_eq!(minutes_to_spoil(&points, 1.0, 1.0, 0.0), None);
        assert_eq!(duration(Some(90.0)), "1.5 h");
        assert_eq!(duration(None), "never");
        let mut doc = document("FoodSpoilage");
        doc.set_entry("foods", json!({"form": "Mod.esp:000B01", "curve": [{"x": 5, "y": 1}, {"x": 5, "y": 2}]}), None).unwrap();
        assert_eq!(messages(&FoodSpoilage, &doc), vec!["The curve's levels (x) must increase from point to point."]);
    }

    #[test]
    fn gold_bullion_warns_about_prices_nobody_can_pay() {
        use gold_bullion::*;
        let mut doc = document("GoldBullion");
        doc.set_entry("bullion", json!({"form": "Mod.esp:000C01", "price": 20000}), None).unwrap();
        doc.set_entry("stamps", json!({"form": "Mod.esp:000C02", "price": 20000}), None).unwrap();
        doc.set_entry("tadpole", json!({"form": "Mod.esp:000C03", "price": 500000}), None).unwrap();
        let found = messages(&GoldBullion, &doc);
        assert!(found.len() == 2 && found[0].contains("hold") && found[1].contains("unusually high"), "{found:?}");
        assert_eq!(price_warning("stamps", Some(&json!(20000))), None);
        assert_eq!(discounted(1250), 938);
    }

    #[test]
    fn perk_cards_describe_and_check_ranks() {
        use perk_cards::*;
        let entry = json!({"form": "Mod.esp:000D01", "special": 6, "min_level": 5, "race_restriction": 2,
                           "ranks": [{"cost": 1, "perk": {"form": "Mod.esp:000D02"}}, {"cost": 0}]});
        assert_eq!(card_summary(&entry), "Luck card for ghouls only, from level 5. Rank costs: 1/0.");
        assert_eq!(card_problems(&entry), ["Rank 2 grants no perk, so it does nothing.", "Rank 2 costs no SPECIAL points."]);
        let mut doc = document("PerkCards");
        doc.set_entry("cards", entry, None).unwrap();
        assert_eq!(messages(&PerkCards, &doc).len(), 2);
    }

    #[test]
    fn npc_stats_curve_preview_follows_tales_rules() {
        use npc_stats::*;
        let points = [(1.0, 10.0), (11.0, 20.0), (5.0, 99.0)]; // the last x is held to the previous x
        assert_eq!(curve_at(&points, 0.0), 10.0);
        assert_eq!(curve_at(&points, 6.0), 15.0);
        assert_eq!(curve_at(&points, 50.0), 99.0);
        let mut doc = document("NpcStats");
        doc.set_entry("npcs", json!({"source": "Mod.esp:000E01", "health_curve": "Mod.esp:000E02"}), Some("Mod.esp:000E01")).unwrap();
        assert_eq!(messages(&NpcStats, &doc), vec!["Curve Mod.esp:000E02 is not in any Curves row, so the flat value is used."]);
        doc.set_entry("curves", json!({"points": [[1, 10], [11, 20], [5, 99]]}), Some("Mod.esp:000E02")).unwrap();
        assert!(messages(&NpcStats, &doc).is_empty());
    }
}
