//! FO76 workshop snapping for Tales (`CampSnap/<plugin>.json`).
//!
//! FO76 snaps CAMP pieces by template, not by NIF connect points. A base form's SNTP names its
//! snap template (STMP); each template ENAM places a snap node (STND) at a transform. Two nodes
//! join when their types are the same and the type self-snaps (STND FNAM bit 0), or when either
//! type lists the other in NNAM. A child template (PNAM) inherits its parent's nodes: ONAM + TNAM
//! moves the parent node with that id, a bare ONAM drops it, and a child ENAM with the same id
//! replaces it. GNAM is a leaf template's own offset and is applied after flattening.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use super::source::*;

pub const FEATURE: &str = "CampSnap";
const VERSION: i64 = 1;

/// STND EditorID (lowercase) -> FO4 connect point name. P-WS-* are not snap partners; Tales decides.
const FO4_ALIASES: [(&str, &str); 14] = [
    ("defaultsnapnode_origin", "P-WS-Origin"),
    ("defaultsnapnode_rotation", "P-WS-Rotation"),
    ("defaultsnapnode_sinkmax", "P-WS-SinkMax"),
    ("snapnode_floor01", "P-Floor"),
    ("snapnode_floor01_nofoundationsnap", "P-Floor"),
    ("snapnode_floor01foundation", "P-Floor"),
    ("snapnode_floor01foundation_ramp", "P-Floor"),
    ("snapnode_floor01foundation_stairside", "P-Floor"),
    ("snapnode_stairswithturn_top", "P-Floor"),
    ("snapnode_floor01sm_a", "P-Balcony01-Dif"),
    ("snapnode_floor01sm_b", "P-Balcony01"),
    ("snapnode_roof01twinpeak", "P-WrhsRoofTwinPk01"),
    ("snapnode_roof01l", "P-WrhsRoof02-Dif"),
    ("snapnode_roof01r", "P-WrhsRoof02-Dif2"),
];

type Vec3 = [f64; 3];
type Transform = (Vec3, Vec3);

#[derive(Clone, Debug)]
pub struct SnapNode {
    pub id: u32,
    pub kind: u32,
    pub pos: Vec3,
    pub rot: Vec3,
}

#[derive(Default, Debug)]
pub struct SnapTemplate {
    pub editor_id: String,
    pub parent: Option<u32>,
    pub category: u32,
    pub offset: Vec3,
    pub nodes: Vec<SnapNode>,
    /// parent node id -> new transform, or None to drop the node
    pub overrides: HashMap<u32, Option<Transform>>,
}

#[derive(Debug)]
pub struct NodeType {
    pub editor_id: String,
    pub self_snap: bool,
    pub adjacent: Vec<u32>,
}

type Subrecords = [(String, Vec<u8>)];

fn finite(values: &[f64]) -> bool {
    values.iter().all(|value| value.is_finite())
}

fn floats(data: &[u8], offset: usize, count: usize) -> Vec<f64> {
    (0..count).map(|index| f64::from(try_f32_at(data, offset + index * 4).unwrap())).collect()
}

/// x,y,z,rx,ry,rz (24 bytes) or x,y,z,rz (16 bytes, the older form).
pub fn parse_transform(data: &[u8], offset: usize) -> Option<Transform> {
    let remaining = data.len().saturating_sub(offset);
    let (pos, rot) = if remaining >= 24 {
        let values = floats(data, offset, 6);
        ([values[0], values[1], values[2]], [values[3], values[4], values[5]])
    } else if remaining >= 16 {
        let values = floats(data, offset, 4);
        ([values[0], values[1], values[2]], [0.0, 0.0, values[3]])
    } else {
        return None;
    };
    (finite(&pos) && finite(&rot)).then_some((pos, rot))
}

/// id, STND, transform; 36-byte entries (form v187+) end in a float Tales does not use.
fn parse_enam(data: &[u8]) -> Option<SnapNode> {
    if data.len() < 24 {
        return None;
    }
    let (pos, rot) = parse_transform(data, 8)?;
    Some(SnapNode { id: try_u32_at(data, 0)?, kind: try_u32_at(data, 4)?, pos, rot })
}

fn cstring(data: &[u8]) -> String {
    let end = data.iter().position(|&byte| byte == 0).unwrap_or(data.len());
    String::from_utf8_lossy(&data[..end]).into_owned()
}

pub fn parse_template(subrecords: &Subrecords) -> SnapTemplate {
    let mut template = SnapTemplate::default();
    let mut pending: Option<u32> = None;
    for (signature, data) in subrecords {
        if signature == "TNAM"
            && let Some(id) = pending.take()
        {
            template.overrides.insert(id, parse_transform(data, 0));
            continue;
        }
        if let Some(id) = pending.take() {
            template.overrides.insert(id, None);
        }
        match signature.as_str() {
            "EDID" => template.editor_id = cstring(data),
            "PNAM" if data.len() >= 4 => template.parent = try_u32_at(data, 0),
            "STPT" if data.len() >= 4 => template.category = try_u32_at(data, 0).unwrap(),
            "GNAM" if data.len() >= 12 => {
                let offset = floats(data, 0, 3);
                if finite(&offset) {
                    template.offset = [offset[0], offset[1], offset[2]];
                }
            }
            "ENAM" => template.nodes.extend(parse_enam(data)),
            "ONAM" if data.len() >= 4 => pending = try_u32_at(data, 0),
            _ => {}
        }
    }
    if let Some(id) = pending {
        template.overrides.insert(id, None);
    }
    template
}

pub fn flatten(
    key: u32,
    templates: &HashMap<u32, SnapTemplate>,
    cache: &mut HashMap<u32, Vec<SnapNode>>,
    visiting: &mut HashSet<u32>,
) -> Vec<SnapNode> {
    if let Some(found) = cache.get(&key) {
        return found.clone();
    }
    let Some(template) = templates.get(&key) else { return Vec::new() };
    if visiting.contains(&key) {
        return Vec::new();
    }
    visiting.insert(key);
    let mut nodes: Vec<SnapNode> = Vec::new();
    if let Some(parent) = template.parent {
        for node in flatten(parent, templates, cache, visiting) {
            match template.overrides.get(&node.id) {
                None => nodes.push(node),
                Some(Some((pos, rot))) => nodes.push(SnapNode { id: node.id, kind: node.kind, pos: *pos, rot: *rot }),
                Some(None) => {}
            }
        }
    }
    let mut by_id: HashMap<u32, usize> = nodes.iter().enumerate().map(|(index, node)| (node.id, index)).collect();
    for node in &template.nodes {
        match by_id.get(&node.id) {
            Some(&index) => nodes[index] = node.clone(),
            None => {
                by_id.insert(node.id, nodes.len());
                nodes.push(node.clone());
            }
        }
    }
    visiting.remove(&key);
    cache.insert(key, nodes.clone());
    nodes
}

pub fn parse_node_type(subrecords: &Subrecords) -> NodeType {
    let mut node = NodeType { editor_id: String::new(), self_snap: false, adjacent: Vec::new() };
    for (signature, data) in subrecords {
        match signature.as_str() {
            "EDID" => node.editor_id = cstring(data),
            "FNAM" if data.len() >= 4 => node.self_snap = try_u32_at(data, 0).unwrap() & 1 != 0,
            "NNAM" if data.len() >= 4 => node.adjacent.push(try_u32_at(data, 0).unwrap()),
            _ => {}
        }
    }
    node
}

/// Shortest decimal that reads back as the same f32, so the JSON shows 64.0, not 63.99999...
pub fn short_float(value: f64) -> f64 {
    if value == 0.0 {
        return 0.0;
    }
    let target = (value as f32).to_bits();
    for digits in 1..10 {
        let candidate: f64 = format!("{value:.precision$e}", precision = digits - 1).parse().unwrap();
        if (candidate as f32).to_bits() == target {
            return candidate;
        }
    }
    value
}

pub fn build_document(
    node_types: &BTreeMap<u32, NodeType>,
    templates: &HashMap<u32, SnapTemplate>,
    form_templates: &BTreeMap<u32, u32>,
    key: &dyn Fn(u32) -> Result<String>,
) -> Result<Value> {
    let mut cache = HashMap::new();
    let flattened: HashMap<u32, Vec<SnapNode>> =
        templates.keys().map(|&raw| (raw, flatten(raw, templates, &mut cache, &mut HashSet::new()))).collect();

    let mut template_keys: Vec<(String, u32)> = Vec::new();
    for &raw in templates.keys() {
        template_keys.push((key(raw)?, raw));
    }
    template_keys.sort();
    let mut document_templates = Map::new();
    for (template_key, raw) in &template_keys {
        let template = &templates[raw];
        let mut nodes = Vec::new();
        for node in &flattened[raw] {
            let pos: Vec<f64> = node.pos.iter().zip(template.offset).map(|(v, o)| short_float(v + o)).collect();
            let rot: Vec<f64> = node.rot.iter().map(|&v| short_float(v)).collect();
            nodes.push(json!({"id": node.id, "type": key(node.kind)?, "pos": pos, "rot": rot}));
        }
        document_templates.insert(
            template_key.clone(),
            json!({"editor_id": template.editor_id, "category": template.category, "nodes": nodes}),
        );
    }

    let mut forms: BTreeMap<String, String> = BTreeMap::new();
    for (&form, &template) in form_templates {
        if flattened.get(&template).is_some_and(|nodes| !nodes.is_empty()) {
            forms.insert(key(form)?, key(template)?);
        }
    }

    let aliases_by_editor_id: HashMap<&str, &str> = FO4_ALIASES.iter().copied().collect();
    let mut node_keys: Vec<(String, u32)> = Vec::new();
    for &raw in node_types.keys() {
        node_keys.push((key(raw)?, raw));
    }
    node_keys.sort();
    let mut aliases: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut document_node_types = Map::new();
    for (node_key, raw) in &node_keys {
        let node = &node_types[raw];
        if let Some(name) = aliases_by_editor_id.get(node.editor_id.to_lowercase().as_str()) {
            aliases.entry(name.to_string()).or_default().push(node_key.clone());
        }
        let adjacent = node.adjacent.iter().map(|&other| key(other)).collect::<Result<Vec<_>>>()?;
        document_node_types.insert(
            node_key.clone(),
            json!({"editor_id": node.editor_id, "self_snap": node.self_snap, "adjacent": adjacent}),
        );
    }
    Ok(json!({
        "version": VERSION,
        "settings": {},
        "node_types": document_node_types,
        "templates": document_templates,
        "forms": forms,
        "fo4_aliases": aliases,
    }))
}

fn key_function(plugin: &str, masters: Vec<String>) -> impl Fn(u32) -> Result<String> {
    let plugin = plugin.to_string();
    move |raw| {
        let index = (raw >> 24) as usize;
        if index > masters.len() {
            return invalid(format!("Invalid master index {index} for {plugin}:{raw:08X}"));
        }
        Ok(form_key(masters.get(index).unwrap_or(&plugin), raw & 0xFF_FFFF))
    }
}

pub struct SnapSummary {
    pub path: PathBuf,
    pub node_types: usize,
    pub templates: usize,
    pub forms: usize,
    pub skipped_forms: usize,
}

pub fn emit_camp_snap(handle: &Plugin, output_mod: &Path) -> Result<SnapSummary> {
    let raw_ids = |signature: &str| -> Result<Vec<u32>> {
        Ok(handle.index_rows(signature)?.into_iter().map(|row| row.4).collect())
    };
    let mut node_types = BTreeMap::new();
    for raw in raw_ids("STND")? {
        node_types.insert(raw, parse_node_type(&handle.subrecords(raw)?));
    }
    let mut templates = HashMap::new();
    for raw in raw_ids("STMP")? {
        templates.insert(raw, parse_template(&handle.subrecords(raw)?));
    }
    let mut forms = BTreeMap::new();
    for raw in handle.ids_with_subrecords(&["SNTP"])? {
        let rows = handle.subrecords(raw)?;
        let sntp = rows.iter().find(|(name, data)| name == "SNTP" && data.len() >= 4);
        if let Some((_, data)) = sntp {
            forms.insert(raw, try_u32_at(data, 0).unwrap());
        }
    }
    let name = handle.file_name.clone();
    let key = key_function(&name, handle.masters()?);
    let document = build_document(&node_types, &templates, &forms, &key)?;
    let path = write_document(FEATURE, &name, &object(document.clone()), output_mod)?;
    let forms_written = document["forms"].as_object().map_or(0, Map::len);
    Ok(SnapSummary {
        path,
        node_types: document["node_types"].as_object().map_or(0, Map::len),
        templates: document["templates"].as_object().map_or(0, Map::len),
        forms: forms_written,
        skipped_forms: forms.len() - forms_written,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalogs::golden;

    fn enam(id: u32, kind: u32, pos: [f32; 3], rot: [f32; 3]) -> Vec<u8> {
        let mut data = Vec::new();
        data.extend(id.to_le_bytes());
        data.extend(kind.to_le_bytes());
        data.extend(pos.iter().chain(rot.iter()).flat_map(|value| value.to_le_bytes()));
        data
    }

    #[test]
    fn child_template_moves_drops_and_replaces_parent_nodes() {
        let parent = parse_template(&[
            ("ENAM".into(), enam(1, 10, [0.0; 3], [0.0; 3])),
            ("ENAM".into(), enam(2, 11, [1.0, 0.0, 0.0], [0.0; 3])),
            ("ENAM".into(), enam(3, 12, [2.0, 0.0, 0.0], [0.0; 3])),
        ]);
        let mut move_data = Vec::new();
        move_data.extend(1u32.to_le_bytes());
        let transform: Vec<u8> = [5.0f32, 0.0, 0.0, 0.0, 0.0, 0.0].iter().flat_map(|value| value.to_le_bytes()).collect();
        let child = parse_template(&[
            ("PNAM".into(), 100u32.to_le_bytes().to_vec()),
            ("ONAM".into(), move_data),
            ("TNAM".into(), transform),
            ("ONAM".into(), 2u32.to_le_bytes().to_vec()),
            ("ENAM".into(), enam(3, 13, [9.0, 0.0, 0.0], [0.0; 3])),
        ]);
        let templates = HashMap::from([(100, parent), (200, child)]);
        let nodes = flatten(200, &templates, &mut HashMap::new(), &mut HashSet::new());
        let summary: Vec<(u32, u32, f64)> = nodes.iter().map(|node| (node.id, node.kind, node.pos[0])).collect();
        assert_eq!(summary, [(1, 10, 5.0), (3, 13, 9.0)]);
    }

    #[test]
    fn matches_baseline_on_fo76_source() {
        let Some(inputs) = golden::inputs() else { return };
        let out = tempfile::tempdir().unwrap();
        emit_camp_snap(&Plugin::load(&inputs.source, "fo76").unwrap(), out.path()).unwrap();
        golden::assert_matches("camp_snap", out.path(), FEATURE, "SeventySix.esm");
    }
}
