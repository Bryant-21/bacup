//! Handles both shapes the catalogs use: `[{"x": .., "y": ..}]` and `[[x, y], ..]`.

use serde_json::{Value, json};
use ui_kit::dear_app::imgui::{NumericFormat, Ui};
use ui_kit::widgets::scaled;

pub fn is_object_points(node: &Value, value: &Value) -> bool {
    if let Some(first) = value.as_array().and_then(|points| points.first()) {
        return first.is_object();
    }
    node.get("items").and_then(|items| items.get("type")).and_then(Value::as_str) == Some("object")
}

pub fn read_points(value: &Value) -> Vec<(f64, f64)> {
    let number = |value: Option<&Value>| value.and_then(Value::as_f64).unwrap_or(0.0);
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|point| match point {
            Value::Object(map) => Some((number(map.get("x")), number(map.get("y")))),
            Value::Array(pair) if pair.len() >= 2 => Some((number(pair.first()), number(pair.get(1)))),
            _ => None,
        })
        .collect()
}

pub fn write_points(points: &[(f64, f64)], as_objects: bool) -> Value {
    points
        .iter()
        .map(|&(x, y)| if as_objects { json!({"x": x, "y": y}) } else { json!([x, y]) })
        .collect()
}

/// Returns the new value when the author changed a point.
pub fn draw(ui: &Ui, label: &str, node: &Value, value: &Value) -> Option<Value> {
    let as_objects = is_object_points(node, value);
    let mut points = read_points(value);
    let minimum = node.get("minItems").and_then(Value::as_u64).unwrap_or(0) as usize;
    let mut changed = false;
    if !label.is_empty() {
        ui.text(label);
    }
    if let Some(description) = node.get("description").and_then(Value::as_str) {
        ui.text_disabled(description);
    }
    if points.len() > 1 {
        let ys: Vec<f32> = points.iter().map(|&(_, y)| y as f32).collect();
        let height = scaled(ui, 60.0).max(ui.content_region_avail()[0] * 0.18);
        ui.plot_lines_config("##curve", &ys).graph_size([-1.0, height]).build();
    }
    let mut remove = None;
    for (index, point) in points.iter_mut().enumerate() {
        let _id = ui.push_id(index as i32);
        ui.set_next_item_width(scaled(ui, 220.0));
        let mut xy = [point.0 as f32, point.1 as f32];
        if ui.input_float2("x -> y", &mut xy).display_format(NumericFormat::<f32>::new("%g").expect("valid format")).build() {
            *point = (f64::from(xy[0]), f64::from(xy[1]));
            changed = true;
        }
        ui.same_line();
        if ui.small_button("x") {
            remove = Some(index);
        }
    }
    if let Some(index) = remove.filter(|_| points.len() > minimum) {
        points.remove(index);
        changed = true;
    }
    if ui.small_button("+ Point") {
        let last = points.last().copied().unwrap_or((-1.0, 0.0));
        points.push((last.0 + 1.0, last.1));
        changed = true;
    }
    ui.same_line();
    if ui.small_button("Sort by x") {
        let before = points.clone();
        points.sort_by(|a, b| a.0.total_cmp(&b.0));
        changed = changed || points != before;
    }
    changed.then(|| write_points(&points, as_objects))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_point_shapes_read_and_write_back_in_their_own_shape() {
        let objects = json!([{"x": 0, "y": 1.5}, {"x": 10}]);
        let pairs = json!([[0, 1.5], [10, 0]]);
        assert_eq!(read_points(&objects), vec![(0.0, 1.5), (10.0, 0.0)]);
        assert_eq!(read_points(&pairs), vec![(0.0, 1.5), (10.0, 0.0)]);
        assert!(is_object_points(&json!({}), &objects));
        assert!(!is_object_points(&json!({}), &pairs));
        assert!(is_object_points(&json!({"items": {"type": "object"}}), &json!([])));
        assert_eq!(write_points(&[(1.0, 2.0)], true), json!([{"x": 1.0, "y": 2.0}]));
        assert_eq!(write_points(&[(1.0, 2.0)], false), json!([[1.0, 2.0]]));
        assert!(read_points(&json!("nope")).is_empty());
    }
}
