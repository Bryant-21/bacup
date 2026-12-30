use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use regex::Regex;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use super::source::{CatalogError, Result, invalid};

pub const HUMAN_GRAPH: &str = "meshes/actors/character/behaviors/weaponbehavior.hkx";
pub const POWER_ARMOR_GRAPH: &str = "meshes/actors/powerarmor/behaviors/powerarmorbehavior.hkx";
pub const POWER_ARMOR_SKELETON: &str = "meshes/actors/powerarmor/characterassets/skeleton.hkx";
const HUMAN_TRACKS: usize = 95;

pub fn sha(data: &[u8]) -> String {
    format!("{:x}", Sha256::digest(data))
}

/// An authoring record's `fields`: a dict as is, or a list of dicts merged (later keys win).
pub fn fields(record: &Value) -> Map<String, Value> {
    match record.get("fields") {
        Some(Value::Object(map)) => map.clone(),
        Some(Value::Array(rows)) => {
            let mut merged = Map::new();
            for row in rows.iter().filter_map(Value::as_object) {
                for (key, value) in row {
                    merged.insert(key.clone(), value.clone());
                }
            }
            merged
        }
        _ => Map::new(),
    }
}

pub fn reference(value: &Value) -> Result<String> {
    let reference = &value["reference"];
    if reference["plugin"] != "SeventySix.esm" {
        return invalid(format!("Unexpected source emote reference: {reference}"));
    }
    reference["object_id"].as_str().map(str::to_owned).ok_or_else(|| CatalogError::Invalid("reference has no object id".into()))
}

pub fn english(value: &Value) -> Result<String> {
    // A string present in one language only is serialized as `Value`, not `Values`.
    if value["TargetLanguage"] == "English" {
        if let Some(text) = value["Value"].as_str() {
            return Ok(text.to_owned());
        }
    }
    value["Values"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|row| row["Language"] == "English")
        .and_then(|row| row["String"].as_str())
        .map(str::to_owned)
        .ok_or_else(|| CatalogError::Invalid("No English string".into()))
}

fn xml_error(error: impl std::fmt::Display) -> CatalogError {
    CatalogError::Invalid(error.to_string())
}

type Node<'a, 'b> = roxmltree::Node<'a, 'b>;

struct Graph<'a, 'b> {
    /// hkobject by `name`, first-seen order; a later duplicate replaces the value.
    objects: Vec<(String, Node<'a, 'b>)>,
    index: HashMap<String, usize>,
    events: Vec<String>,
}

impl<'a, 'b> Graph<'a, 'b> {
    fn parse(document: &'a roxmltree::Document<'b>) -> Result<Self> {
        let mut graph = Graph { objects: Vec::new(), index: HashMap::new(), events: Vec::new() };
        for section in document.descendants().filter(|node| node.has_tag_name("hksection")) {
            for object in section.children().filter(|node| node.has_tag_name("hkobject")) {
                let name = object.attribute("name").ok_or_else(|| xml_error("hkobject without name"))?.to_owned();
                match graph.index.get(&name) {
                    Some(position) => graph.objects[*position].1 = object,
                    None => {
                        graph.index.insert(name.clone(), graph.objects.len());
                        graph.objects.push((name, object));
                    }
                }
            }
        }
        let strings = graph
            .objects
            .iter()
            .find(|(_, object)| object.attribute("class") == Some("hkbBehaviorGraphStringData"))
            .ok_or_else(|| xml_error("graph has no string data"))?
            .1;
        let names = param(strings, "eventNames").ok_or_else(|| xml_error("graph has no event names"))?;
        graph.events = names.children().filter(Node::is_element).map(|child| child.text().unwrap_or("").to_owned()).collect();
        Ok(graph)
    }

    fn get(&self, name: &str) -> Option<Node<'a, 'b>> {
        self.index.get(name).map(|position| self.objects[*position].1)
    }

    fn reachable(&self) -> Result<BTreeSet<String>> {
        let graph = self
            .objects
            .iter()
            .find(|(_, object)| object.attribute("class") == Some("hkbBehaviorGraph"))
            .ok_or_else(|| xml_error("no hkbBehaviorGraph"))?
            .1;
        let pattern = Regex::new(r"#\d+").expect("static pattern");
        let mut pending = vec![text(graph, "rootGenerator")];
        let mut seen = BTreeSet::new();
        while let Some(node_id) = pending.pop() {
            let Some(node) = self.get(&node_id) else { continue };
            if !seen.insert(node_id) {
                continue;
            }
            // Searches the serialized element: attribute values and text nodes.
            for descendant in node.descendants() {
                for attribute in descendant.attributes() {
                    pending.extend(pattern.find_iter(attribute.value()).map(|found| found.as_str().to_owned()));
                }
                if descendant.is_text() {
                    pending.extend(pattern.find_iter(descendant.text().unwrap_or("")).map(|found| found.as_str().to_owned()));
                }
            }
        }
        Ok(seen)
    }
}

fn param<'a, 'b>(object: Node<'a, 'b>, name: &str) -> Option<Node<'a, 'b>> {
    object.children().find(|child| child.has_tag_name("hkparam") && child.attribute("name") == Some(name))
}

/// `hkparam[@name=name]` text before its first child element, stripped.
fn text(object: Node, name: &str) -> String {
    param(object, name)
        .and_then(|node| node.first_child())
        .filter(|first| first.is_text())
        .map(|first| first.text().unwrap_or("").trim().to_owned())
        .unwrap_or_default()
}

pub fn consuming_route(xml: &str, event: &str) -> Result<Value> {
    let document = roxmltree::Document::parse(xml).map_err(xml_error)?;
    let graph = Graph::parse(&document)?;
    let Some(event_id) = graph.events.iter().position(|name| name == event) else {
        return invalid(format!("No graph event {event}"));
    };
    let live = graph.reachable()?;
    for (machine_id, machine) in &graph.objects {
        if machine.attribute("class") != Some("hkbStateMachine") || !live.contains(machine_id) {
            continue;
        }
        let mut states: Vec<(String, Node)> = Vec::new();
        for state_id in text(*machine, "states").split_whitespace() {
            let state = graph.get(state_id).ok_or_else(|| xml_error(format!("missing state {state_id}")))?;
            let key = text(state, "stateId");
            match states.iter_mut().find(|(existing, _)| *existing == key) {
                Some(slot) => slot.1 = state,
                None => states.push((key, state)),
            }
        }
        let mut arrays = vec![text(*machine, "wildcardTransitions")];
        arrays.extend(states.iter().map(|(_, state)| text(*state, "transitions")));
        for array_id in arrays {
            let Some(array) = graph.get(&array_id) else { continue };
            let Some(transitions) = param(array, "transitions") else { continue };
            for transition in transitions.children().filter(|child| child.has_tag_name("hkobject")) {
                if text(transition, "eventId") != event_id.to_string() || text(transition, "condition") != "null" {
                    continue;
                }
                let target = text(transition, "toStateId");
                let Some((_, state)) = states.iter().find(|(key, _)| *key == target) else { continue };
                let mut pending = vec![text(*state, "generator")];
                let mut seen = BTreeSet::new();
                while let Some(node_id) = pending.pop() {
                    let Some(node) = graph.get(&node_id) else { continue };
                    if !seen.insert(node_id.clone()) {
                        continue;
                    }
                    if node.attribute("class") == Some("DynamicAnimationTaggingGenerator") {
                        return Ok(json!({
                            "event": event, "event_id": event_id, "machine": machine_id,
                            "state": state.attribute("name"), "state_name": text(*state, "name"),
                            "dynamic_generator": node_id, "graph_sha256": sha(xml.as_bytes()),
                        }));
                    }
                    // Only generator ownership links establish a playback route.
                    for name in ["generator", "children"] {
                        pending.extend(text(node, name).split_whitespace().map(str::to_owned));
                    }
                }
            }
        }
    }
    invalid(format!("Event {event} has no unconditional transition to a dynamic animation generator"))
}

/// The PA root forwards the event into the race's weapon subgraph, which is the human one.
pub fn power_armor_route(root_xml: &str, weapon_route: &Value) -> Result<Value> {
    let document = roxmltree::Document::parse(root_xml).map_err(xml_error)?;
    let graph = Graph::parse(&document)?;
    let event = weapon_route["event"].as_str().unwrap_or_default();
    let Some(event_id) = graph.events.iter().position(|name| name == event) else {
        return invalid(format!("Power armor graph lacks {event}"));
    };
    let swaps: Vec<String> = graph
        .reachable()?
        .into_iter()
        .filter(|id| graph.get(id).is_some_and(|object| object.attribute("class") == Some("BSBehaviorGraphSwapGenerator")))
        .collect();
    if swaps.is_empty() {
        return invalid("Power armor graph has no reachable subgraph swap generator");
    }
    Ok(json!({
        "event": event, "root_graph": POWER_ARMOR_GRAPH, "root_event_id": event_id,
        "swap_generators": swaps, "root_graph_sha256": sha(root_xml.as_bytes()), "subgraph": HUMAN_GRAPH,
        "subgraph_state": weapon_route["state_name"], "dynamic_generator": weapon_route["dynamic_generator"],
    }))
}

pub fn skeleton_bones(data: &[u8]) -> Result<Vec<String>> {
    let xml = match havok_native::api::havok_hkx_to_xml(data) {
        Ok(xml) => xml,
        Err(_) => {
            let converted = havok_native::api::havok_convert_bytes(data, "hk_2014.1.0-r1").map_err(xml_error)?;
            havok_native::api::havok_hkx_to_xml(&converted).map_err(xml_error)?
        }
    };
    let document = roxmltree::Document::parse(&xml).map_err(xml_error)?;
    let rigs: Vec<Node> = document
        .descendants()
        .filter(|node| node.has_tag_name("hkobject") && node.attribute("class") == Some("hkaSkeleton") && text(*node, "name") == "Root")
        .collect();
    if rigs.len() != 1 {
        return invalid("Expected one Root skeleton");
    }
    let bones = param(rigs[0], "bones").ok_or_else(|| xml_error("skeleton has no bones"))?;
    Ok(bones.children().filter(Node::is_element).map(|bone| text(bone, "name")).collect())
}

pub fn unpack_graph_xml(path: &Path) -> Result<String> {
    havok_native::api::havok_hkx_to_xml(&crate::util::named_fs::source::read(path)?).map_err(xml_error)
}

/// `<directory>/<stem>.hkx` for the first directory under `source_root` that has the clip.
pub fn source_clip(source_root: &Path, directories: &[&str], stem: &str) -> Option<String> {
    let name = stem.to_lowercase();
    directories
        .iter()
        .map(|directory| format!("{directory}/{name}.hkx"))
        .find(|relative| source_vfs::is_file(&source_root.join(relative)))
}

pub struct ClipConverter {
    source_root: PathBuf,
    pa_bones: Vec<String>,
    done: HashMap<String, (Vec<u8>, Vec<u8>, Value)>,
}

impl ClipConverter {
    pub fn new(source_root: &Path, target_root: &Path) -> Result<Self> {
        let pa_bones = skeleton_bones(&crate::util::named_fs::source::read(target_root.join(POWER_ARMOR_SKELETON))?)?;
        let source_bones = skeleton_bones(&crate::util::named_fs::source::read(source_root.join(POWER_ARMOR_SKELETON))?)?;
        if source_bones.get(..pa_bones.len()) != Some(pa_bones.as_slice()) {
            return invalid("FO76 PA skeleton no longer extends the FO4 PA skeleton");
        }
        Ok(Self { source_root: source_root.to_owned(), pa_bones, done: HashMap::new() })
    }

    /// (original bytes, converted bytes, metadata). Cached by source path alone.
    pub fn convert(&mut self, source: &str, power_armor: bool) -> Result<(Vec<u8>, Vec<u8>, Value)> {
        if !self.done.contains_key(source) {
            let original = crate::util::named_fs::source::read(self.source_root.join(source))?;
            let (bones, tracks) =
                if power_armor { (Some(self.pa_bones.as_slice()), self.pa_bones.len()) } else { (None, HUMAN_TRACKS) };
            let (converted, metadata) =
                conversion_native::ui_animation::convert(&original, bones, tracks).map_err(|error| CatalogError::Invalid(error.to_string()))?;
            self.done.insert(source.to_owned(), (original, converted, metadata));
        }
        Ok(self.done[source].clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn english_reads_single_and_multi_language_strings() {
        assert_eq!(english(&json!({"TargetLanguage": "English", "Value": "Pet"})).unwrap(), "Pet");
        let multi = json!({"Values": [{"Language": "French", "String": "Chien"}, {"Language": "English", "String": "Dog"}]});
        assert_eq!(english(&multi).unwrap(), "Dog");
        assert!(english(&json!({"TargetLanguage": "French", "Value": "Chien"})).is_err());
    }
}
