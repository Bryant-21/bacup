use std::path::Path;

use serde_json::{Map, Value, json};

use super::source::{Result, invalid};

const CURVES: [(u32, &str); 2] = [
    (3, "misc/curvetables/json/misc/expeditions/xpd_ac_slotmachinechances_3tumbler.json"),
    (5, "misc/curvetables/json/misc/expeditions/xpd_ac_slotmachinechances_5tumbler.json"),
];

/// Reward amounts are deliberately absent: the FO76 client receives those from its server.
/// (form id, editor id, game type, entry caps, tumblers)
const MACHINES: [(&str, &str, u32, u32, u32); 18] = [
    ("8554FE", "ATX_CAMP_Furniture_AtomicRouletteTable", 0, 50, 0),
    ("733848", "XPD_AC_RouletteTable", 0, 50, 0),
    ("6E58B4", "XPD_AC_Workshop_RouletteTable", 0, 50, 0),
    ("6EB413", "XPD_AC_HorseRacingMachine", 1, 100, 0),
    ("6D3A4E", "XPD_AC_Workshop_HorseRacingMachine", 1, 100, 0),
    ("851052", "ATX_CAMP_Furniture_AtomicDiceTable", 2, 50, 0),
    ("733849", "XPD_AC_DiceTable", 2, 50, 0),
    ("6E58B5", "XPD_AC_Workshop_DiceTable", 2, 50, 0),
    ("850EB0", "ATX_CAMP_AtomicRodeo_SlotMachine", 3, 10, 3),
    ("73C292", "XPD_AC_HoneyPotOGold_SlotMachine", 3, 10, 3),
    ("6F5195", "ATX_HoneyPotOGold_SlotMachine", 3, 10, 3),
    ("729BAF", "XPD_AC_SlotMachine1", 3, 10, 3),
    ("6D3A4F", "XPD_AC_Workshop_SlotMachine1", 3, 10, 3),
    ("61E026", "WestVirginia_SlotMachine", 3, 10, 3),
    ("729BAD", "XPD_AC_SlotMachine2", 4, 25, 3),
    ("6DAACC", "XPD_AC_Workshop_SlotMachine2", 4, 25, 3),
    ("729BB0", "XPD_AC_WorldsBiggestSlotMachine", 5, 100, 5),
    ("6D3A50", "XPD_AC_Workshop_WorldsBiggestSlotMachine", 5, 100, 5),
];

fn shape(result_type: u32, count: u32, symbol: u32) -> Value {
    json!({"result_type": result_type, "winning_symbol_count": count, "winning_symbol": symbol})
}

fn result_shapes() -> Value {
    let head = || vec![shape(0, 0, 0), shape(1, 1, 1), shape(1, 2, 1)];
    let mut three = head();
    three.extend([1, 2, 3, 4, 5, 0].map(|symbol| shape(2, 3, symbol)));
    let mut five = head();
    for count in [3, 4] {
        five.extend([1, 2, 3, 4, 5].map(|symbol| shape(2, count, symbol)));
    }
    five.push(shape(2, 5, 0));
    json!({"3": three, "5": five})
}

pub fn build_casino_catalog(source_root: &Path) -> Result<Value> {
    let mut curves = Map::new();
    for (tumblers, relative) in CURVES {
        let text = crate::util::named_fs::source::read_to_string(source_root.join(relative))?;
        let document: Value = serde_json::from_str(&text).map_err(|error| super::source::CatalogError::Invalid(error.to_string()))?;
        let points = document["curve"].as_array().cloned().unwrap_or_default();
        let thresholds: Vec<f64> = points.iter().map(|point| point["y"].as_f64().unwrap_or(f64::NAN)).collect();
        let contiguous = points.iter().enumerate().all(|(index, point)| point["x"].as_i64() == Some(index as i64));
        if !contiguous {
            return invalid(format!("Casino curve {relative} has non-contiguous result indices"));
        }
        if thresholds.last() != Some(&1.0) || thresholds.windows(2).any(|pair| pair[0] > pair[1]) {
            return invalid(format!("Casino curve {relative} is not a cumulative distribution"));
        }
        curves.insert(tumblers.to_string(), json!(thresholds));
    }
    let machines: Vec<Value> = MACHINES
        .iter()
        .map(|(form_id, editor_id, game_type, cost, tumblers)| {
            json!({"form_id": form_id, "editor_id": editor_id, "game_type": game_type,
                   "entry_caps": cost, "tumblers": tumblers})
        })
        .collect();
    Ok(json!({
        "schema_version": 1,
        "source_plugin": "SeventySix.esm",
        "machines": machines,
        "slot_cumulative_result_thresholds": curves,
        "result_shapes": result_shapes(),
        "payout_provenance": "local_policy_not_fo76_parity",
        "unsupported_source_data": [
            "FO76 server table-game odds and payouts",
            "FO76 server XPD slot cap/item rewards",
        ],
    }))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    #[test]
    fn matches_baseline_on_fo76_curves() {
        let dir = parity::skip_unless_parity!();
        let extracted = PathBuf::from(std::env::var_os("FO76_EXTRACTED_DIR").unwrap_or_default());
        if !source_vfs::is_file(&extracted.join(CURVES[0].1)) {
            eprintln!("skipped: FO76 extraction not found");
            return;
        }
        let golden: Value = serde_json::from_str(&source_vfs::read_to_string(dir.join("b2").join("casino.json")).unwrap()).unwrap();
        let actual = build_casino_catalog(&extracted).unwrap();
        assert_eq!(parity::json_diff(&golden, &actual), Vec::<String>::new());
    }
}
