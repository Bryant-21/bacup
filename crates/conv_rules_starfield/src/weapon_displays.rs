//! Starfield weapon ammo displays for `WeaponData.json`'s `displays`.
//!
//! A WEAP's `BGSAnimationGraph_Component` graph plays named sequences of the EFSQ its `BGSEffectSequenceComponent` names,
//! with the rounds in the magazine as the frame index or the magazine's fill as the time percent. A sequence culls nodes
//! and picks flipbook cells, UV offsets and emissive colours on them. FO4 plays none of it, so each track is evaluated
//! here into steps (`[from, values...]`, held until the next one) B21_ToTheStars looks up by round count.
//!
//! UV offsets are for meshes that map one atlas cell (`nif_core::sf_convert`): the next cell is one cell's size away.

use serde::Serialize;
use serde_json::Value;

/// The sequences the weapon graphs drive, and what drives them.
const DRIVEN: [(&str, Input); 4] = [
    ("WeaponAmmoCounterIndex", Input::Count),
    ("WeaponPowerScreen", Input::Percent),
    ("WeaponAmmoCounter", Input::Percent),
    ("WeaponAmmoCounterCharge", Input::Percent),
];
/// shortcut: longer sequences (Starfield has none past four digits) are cut here; raise it if a counter needs more.
const MAX_FRAME: u64 = 9999;

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Input {
    /// Rounds in the magazine.
    Count,
    /// Rounds in the magazine over its capacity, times `last`.
    Percent,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DisplayNode {
    pub name: String,
    pub input: Input,
    /// Inputs above it show it.
    pub last: u32,
    /// The decimal place (1, 10, 100) this node shows from a ten-column digit atlas.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub digit: Option<u32>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub visible: Vec<(u32, bool)>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub uv: Vec<(u32, f32, f32)>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub color: Vec<(u32, f32, f32, f32)>,
}

/// The EFSQ form id a decoded `BGSEffectSequenceComponent` names.
pub fn sequence_form(component: &Value) -> Option<u32> {
    component["upMap"]["pParentForm"]["Value"].as_u64().map(|id| id as u32).filter(|id| *id != 0)
}

/// The display nodes of a decoded EFSQ `REFL`. `grid` gives a material's flipbook `[columns, rows]`.
pub fn display_nodes(form: &Value, grid: &mut dyn FnMut(&str) -> Option<[u32; 2]>) -> Vec<DisplayNode> {
    let mut out = Vec::new();
    for pair in array(&form["Map"]["Sequences"]) {
        let Some((_, input)) = DRIVEN.iter().find(|(name, _)| pair[0] == *name) else { continue };
        let last = pair[1]["LoopSegment"]["Max"].as_u64().unwrap_or(0).min(MAX_FRAME) as u32;
        for track in array(&pair[1]["Tracks"]["NestedTracks"]) {
            let Some(name) = track["NodeAttachmentConfiguration"]["Config"]["SearchMethod"]["Node"]["Name"].as_str() else { continue };
            let mut node = DisplayNode { name: name.into(), input: *input, last, digit: None, visible: Vec::new(), uv: Vec::new(), color: Vec::new() };
            let mut shown: Vec<Box<dyn Fn(u32) -> bool + '_>> = Vec::new();
            for child in array(&track["NestedTracks"]) {
                match kind(child) {
                    "VisibilityTrack" => shown.push(Box::new(|frame| visible(&child["Events"], frame))),
                    "MaterialTrack" => {
                        for property in array(&child["NestedTracks"]) {
                            material_track(property, child["Material"].as_str().unwrap_or_default(), grid, &mut node);
                            if property["MaterialProperty"] == "OverallOpacity" {
                                shown.push(Box::new(|frame| scalar(&property["Events"], frame).is_none_or(|opacity| opacity > 0.0)));
                            }
                        }
                    }
                    _ => {}
                }
            }
            if !shown.is_empty() {
                node.visible = steps(last, |frame| Some(shown.iter().all(|shown| shown(frame))));
            }
            // Razorback's bullets colour themselves in two tracks; the later one wins where they overlap.
            let colors: Vec<Value> = array(&track["NestedTracks"])
                .flat_map(|child| array(&child["NestedTracks"]))
                .filter(|property| matches!(property["MaterialProperty"].as_str(), Some("EmissiveColor" | "Emissive Color")))
                .flat_map(|property| array(&property["Events"]))
                .cloned()
                .collect();
            let colors = Value::Array(colors);
            node.color = steps(last, |frame| {
                let (event, t) = event_at(&colors, frame, true)?;
                let curve = &event["spController"]["Curve"];
                let channel = |name: &str| sample(&curve[name], t).map(|v| (v * 100.0).round() / 100.0);
                Some([channel("RedChannel")?, channel("GreenChannel")?, channel("BlueChannel")?])
            })
            .into_iter()
            .map(|(from, [r, g, b])| (from, r, g, b))
            .collect();
            if node.digit.is_some() || !node.visible.is_empty() || !node.uv.is_empty() || !node.color.is_empty() {
                out.push(node);
            }
        }
    }
    out
}

fn material_track(track: &Value, material: &str, grid: &mut dyn FnMut(&str) -> Option<[u32; 2]>, node: &mut DisplayNode) {
    let events = &track["Events"];
    if track["MaterialProperty"] == "OpacityBlenderUVOffset" {
        node.uv = steps(node.last, |frame| {
            let (event, t) = event_at(events, frame, true)?;
            let curve = &event["spController"]["Curve"];
            Some((sample(&curve["XCurve"], t)?, sample(&curve["YCurve"], t)?))
        })
        .into_iter()
        .map(|(from, (u, v))| (from, u, v))
        .collect();
    } else if kind(track) == "MaterialFlipbookIndexTrack" {
        let Some([columns, rows]) = grid(material) else { return };
        let generator = array(events).find(|event| kind(event) == "MaterialFlipbookIndexGeneratorEvent");
        let masked = generator.filter(|event| event["UseDigitMask"] == true).and_then(|event| event["DigitMask"].as_u64());
        // An unmasked index past a digit atlas wraps to its ones.
        let ones = generator.is_some_and(|event| event["Interval"]["Max"].as_u64() >= Some(10)).then_some(1);
        if let ([10, 1], Some(place)) = ([columns, rows], masked.or(ones)) {
            node.digit = Some(place as u32);
            return;
        }
        node.uv = steps(node.last, |frame| {
            let (event, t) = event_at(events, frame, true)?;
            let index = match kind(event) {
                "MaterialFlipbookIndexGeneratorEvent" => u64::from(frame).clamp(event["Interval"]["Min"].as_u64()?, event["Interval"]["Max"].as_u64()?) as u32,
                _ => (event_value(event, t)? + 1e-3) as u32,
            } % (columns * rows);
            Some(((index % columns) as f32 / columns as f32, (index / columns) as f32 / rows as f32))
        })
        .into_iter()
        .map(|(from, (u, v))| (from, u, v))
        .collect();
    }
}

/// `at` over every frame, as its changes.
fn steps<T: PartialEq + Copy>(last: u32, at: impl Fn(u32) -> Option<T>) -> Vec<(u32, T)> {
    let mut out: Vec<(u32, T)> = Vec::new();
    for frame in 0..=last {
        let Some(value) = at(frame) else { continue };
        if out.last().is_none_or(|(_, previous)| *previous != value) {
            out.push((frame, value));
        }
    }
    out
}

fn array(value: &Value) -> std::slice::Iter<'_, Value> {
    value.as_array().map(Vec::as_slice).unwrap_or_default().iter()
}

fn kind(value: &Value) -> &str {
    let name = value["$type"].as_str().unwrap_or_default();
    name.strip_prefix("BSSequence::").unwrap_or(name)
}

/// The event running at `frame` (a later one wins) and how far through it is; between events the last one's end, when `hold`.
fn event_at(events: &Value, frame: u32, hold: bool) -> Option<(&Value, f32)> {
    let span = |event: &Value| (event["Interval"]["Min"].as_u64().unwrap_or(0) as u32, event["Interval"]["Max"].as_u64().unwrap_or(0) as u32);
    let running = array(events).filter(|event| (span(event).0..=span(event).1).contains(&frame)).max_by_key(|event| span(event).0);
    if let Some(event) = running {
        let (min, max) = span(event);
        return Some((event, if max > min { (frame - min) as f32 / (max - min) as f32 } else { 0.0 }));
    }
    let past = array(events).filter(|event| span(event).1 < frame).max_by_key(|event| span(event).1);
    past.filter(|_| hold).map(|event| (event, 1.0))
}

fn visible(events: &Value, frame: u32) -> bool {
    // A cull ends with its event.
    match event_at(events, frame, false) {
        Some((event, _)) if kind(event) == "CullEvent" => event["Culled"] != true,
        None if array(events).any(|event| kind(event) == "CullEvent") => true,
        _ => scalar(events, frame).is_none_or(|value| value > 0.0),
    }
}

fn scalar(events: &Value, frame: u32) -> Option<f32> {
    let (event, t) = event_at(events, frame, true)?;
    event_value(event, t)
}

fn event_value(event: &Value, t: f32) -> Option<f32> {
    let number = |key: &str| event[key].as_f64().map(|v| v as f32);
    match kind(event) {
        "FloatTriggerEvent" => number("Value"),
        "FloatLerpEvent" => Some(number("Start")? + (number("End")? - number("Start")?) * t),
        "FloatCurveEvent" => sample(&event["Curve"], t),
        "PropertyControllerEvent" => sample(&event["spController"]["Curve"], t),
        _ => None,
    }
}

/// A clamped linear curve.
fn sample(curve: &Value, t: f32) -> Option<f32> {
    let mut previous: Option<(f32, f32)> = None;
    for control in array(&curve["Controls"]) {
        let (input, value) = (control["Input"].as_f64()? as f32, control["Value"].as_f64()? as f32);
        if t <= input {
            return Some(previous.map_or(value, |(from, start)| start + (value - start) * (t - from) / (input - from)));
        }
        previous = Some((input, value));
    }
    previous.map(|(_, value)| value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn event(kind: &str, min: u32, max: u32, fields: Value) -> Value {
        let mut event = json!({ "$type": format!("BSSequence::{kind}"), "Interval": { "Min": min, "Max": max } });
        event.as_object_mut().unwrap().extend(fields.as_object().unwrap().clone());
        event
    }

    fn curve(points: &[(f32, f32)]) -> Value {
        json!({ "Controls": points.iter().map(|(i, v)| json!({ "Input": i, "Value": v })).collect::<Vec<_>>() })
    }

    fn node(name: &str, tracks: Value) -> Value {
        json!({ "NodeAttachmentConfiguration": { "Config": { "SearchMethod": { "Node": { "Name": name } } } }, "NestedTracks": tracks })
    }

    fn material(material: &str, tracks: Value) -> Value {
        json!({ "$type": "BSSequence::MaterialTrack", "Material": material, "NestedTracks": tracks })
    }

    fn flipbook(events: Value) -> Value {
        json!({ "$type": "BSSequence::MaterialFlipbookIndexTrack", "Events": events })
    }

    fn property(name: &str, events: Value) -> Value {
        json!({ "$type": "BSSequence::MaterialPropertyTrack", "MaterialProperty": name, "Events": events })
    }

    fn visibility(events: Value) -> Value {
        json!({ "$type": "BSSequence::VisibilityTrack", "Events": events })
    }

    fn sequence(name: &str, last: u32, nodes: Value) -> Value {
        json!({ "Map": { "Sequences": [[name, { "LoopSegment": { "Min": 0, "Max": last }, "Tracks": { "NestedTracks": nodes } }], ["fxReload", {}]] } })
    }

    fn grid(material: &str) -> Option<[u32; 2]> {
        match material {
            "digits" => Some([10, 1]),
            "grid" => Some([3, 2]),
            "power" => Some([3, 3]),
            _ => None,
        }
    }

    #[test]
    fn counter_digits_and_the_low_ammo_grid() {
        let generator = |max: u32, mask: Value| flipbook(json!([event("MaterialFlipbookIndexGeneratorEvent", 0, max, mask)]));
        let nodes = display_nodes(
            &sequence(
                "WeaponAmmoCounterIndex",
                99,
                json!([
                    node("Ones", json!([material("digits", json!([generator(99, json!({ "UseDigitMask": false, "DigitMask": 1 }))]))])),
                    node("Tens", json!([
                        material("digits", json!([
                            generator(99, json!({ "UseDigitMask": true, "DigitMask": 10 })),
                            property("OverallOpacity", json!([
                                event("PropertyControllerEvent", 0, 9, json!({ "spController": { "Curve": curve(&[(0.0, 0.0)]) } })),
                                event("PropertyControllerEvent", 10, 99, json!({ "spController": { "Curve": curve(&[(0.0, 1.0)]) } })),
                            ])),
                        ])),
                    ])),
                    node("Final", json!([
                        material("digits", json!([generator(9, json!({ "UseDigitMask": false, "DigitMask": 1 }))])),
                        visibility(json!([event("CullEvent", 10, 99, json!({ "Culled": true }))])),
                    ])),
                    node("Grid", json!([material("grid", json!([flipbook(json!([
                        event("FloatLerpEvent", 0, 5, json!({ "Start": 5.0, "End": 0.0 })),
                        event("FloatLerpEvent", 6, 99, json!({ "Start": 6.0, "End": 6.0 })),
                    ]))]))])),
                    node("Icon", json!([visibility(json!([
                        event("FloatCurveEvent", 0, 2, json!({ "Curve": curve(&[(0.8, 1.0), (1.0, 0.0)]) })),
                        event("FloatCurveEvent", 3, 98, json!({ "Curve": curve(&[(0.0, 0.0)]) })),
                    ]))])),
                ]),
            ),
            &mut grid,
        );
        assert_eq!(nodes.iter().map(|n| n.digit).collect::<Vec<_>>(), [Some(1), Some(10), None, None, None]);
        assert!(nodes.iter().all(|n| n.input == Input::Count && n.last == 99));
        assert_eq!(nodes[1].visible, [(0, false), (10, true)]);
        assert_eq!(nodes[2].visible, [(0, true), (10, false)]);
        assert_eq!((nodes[2].uv.len(), nodes[2].uv[9]), (10, (9, 0.9, 0.0)));
        assert_eq!(nodes[3].uv, [(0, 2.0 / 3.0, 0.5), (1, 1.0 / 3.0, 0.5), (2, 0.0, 0.5), (3, 2.0 / 3.0, 0.0), (4, 1.0 / 3.0, 0.0), (5, 0.0, 0.0)]);
        assert_eq!(nodes[4].visible, [(0, true), (2, false)], "held past the last event");
    }

    #[test]
    fn percent_meters_bars_and_overlapping_colours() {
        let red = json!({ "spController": { "Curve": { "RedChannel": curve(&[(0.0, 1.0)]), "GreenChannel": curve(&[(0.0, 0.0)]), "BlueChannel": curve(&[(0.0, 0.0)]) } } });
        let lit = json!({ "spController": { "Curve": { "RedChannel": curve(&[(0.1, 1.0)]), "GreenChannel": curve(&[(0.1, 0.0), (0.2, 0.458)]), "BlueChannel": curve(&[(0.1, 0.0)]) } } });
        let power = display_nodes(
            &sequence("WeaponPowerScreen", 101, json!([node("Power", json!([material("power", json!([flipbook(json!([
                event("FloatTriggerEvent", 0, 0, json!({ "Value": 0.0 })),
                event("FloatLerpEvent", 1, 9, json!({ "Start": 1.0, "End": 1.0 })),
                event("FloatLerpEvent", 10, 95, json!({ "Start": 2.0, "End": 8.0 })),
                event("FloatLerpEvent", 96, 101, json!({ "Start": 8.0, "End": 8.0 })),
            ]))]))]))])),
            &mut grid,
        );
        assert_eq!(power[0].input, Input::Percent);
        assert_eq!((power[0].uv.len(), power[0].uv[1], power[0].uv[8]), (9, (1, 1.0 / 3.0, 0.0), (95, 2.0 / 3.0, 2.0 / 3.0)));
        let count = display_nodes(
            &sequence("WeaponAmmoCounterIndex", 6, json!([node("Bullet", json!([material("bar", json!([
                property("OpacityBlenderUVOffset", json!([event("PropertyControllerEvent", 0, 6, json!({ "spController": { "Curve": { "XCurve": curve(&[(0.0, 0.0)]), "YCurve": curve(&[(0.0, 0.5), (1.0, 1.0)]) } } }))])),
                property("EmissiveColor", json!([event("PropertyControllerEvent", 0, 4, red)])),
                property("EmissiveColor", json!([event("PropertyControllerEvent", 4, 6, lit)])),
            ]))]))])),
            &mut grid,
        );
        assert_eq!((count[0].uv[0], count[0].uv[3], count[0].uv[6]), ((0, 0.0, 0.5), (3, 0.0, 0.75), (6, 0.0, 1.0)));
        assert_eq!(count[0].color, [(0, 1.0, 0.0, 0.0), (5, 1.0, 0.46, 0.0)]);
        assert_eq!(sequence_form(&json!({ "upMap": { "pParentForm": { "Value": 0 } } })), None);
        assert_eq!(sequence_form(&json!({ "upMap": { "pParentForm": { "Value": 7 } } })), Some(7));
    }
}
