//! Old goldens carry fields for the retired `lod_mode=convert` path (its option, `btos_*` counters, `convert_btos_v2`
//! stages, `[BTO]` log lines and report rows) and for the partial-conversion options the models dropped; `strip` removes them.

use serde_json::Value;

const RETIRED_KEYS: [&str; 19] = [
    "convert_btos",
    "btos",
    "bto_phase",
    "btos_total",
    "btos_converted",
    "btos_failed",
    "btos_base_game_skipped",
    "include_interior",
    "cell_bounds",
    "extent_cells",
    "terrain_extent_cells",
    "mvp_melee_only",
    "fnv_quest_slice",
    "source_min_x",
    "source_min_y",
    "source_max_x",
    "source_max_y",
    "records_limit",
    "memory_budget_probe",
];

pub const RETIRED_STAGE: &str = "convert_btos_v2";

pub fn strip(value: &mut Value) {
    match value {
        Value::Object(map) => {
            for key in RETIRED_KEYS {
                map.shift_remove(key);
            }
            if map.get("lod_mode").is_some_and(|mode| mode == "convert") {
                map.insert("lod_mode".into(), Value::from("none"));
            }
            map.values_mut().for_each(strip);
        }
        Value::Array(items) => {
            items.retain(|item| {
                let bto_log = item.get(1).and_then(Value::as_str).is_some_and(|message| message.starts_with("[BTO] "));
                item.get("phase").is_none_or(|phase| phase != RETIRED_STAGE) && !bto_log
            });
            items.iter_mut().for_each(strip);
        }
        Value::String(text) if text.lines().any(is_bto_report_line) => {
            let kept: Vec<&str> = text.split('\n').filter(|line| !is_bto_report_line(line)).collect();
            *text = kept.join("\n");
        }
        _ => {}
    }
}

fn is_bto_report_line(line: &str) -> bool {
    line.starts_with("BTO | ") || line.trim_start().starts_with("BTOs:")
}

pub fn stripped(mut value: Value) -> Value {
    strip(&mut value);
    value
}
