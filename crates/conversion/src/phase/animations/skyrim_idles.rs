//! The clip a Skyrim human IDLE plays. The record names only an event of the human behavior graph, so the clip is the
//! one the graph's state machines reach on that event.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use conv_core::error::ConversionError;
use conv_rules_legacy::translate::idles::{HUMAN_IDLE_EVENT, HUMAN_IDLE_LOOP_EVENT, HumanIdle, held_object_name, own_clip};
use conv_translate::default::zstring;
use conv_translate::site::FormKey;
use conv_translate::world::World;
use roxmltree::{Document, Node};

use super::skyrim_weapons::{melee, unpack};

const CHARACTER: &str = "Actors\\Character\\";
const ANIMATIONS: &str = "Animations\\";
const MASTER_GRAPH: &str = "actors\\character\\behaviors\\0_master.hkx";
/// The graphs that hold the standing idles, the movement one first: the other repeats a few of its events.
const GRAPHS: [&str; 2] = ["mt_behavior", "0_master"];
/// Enough for every enter clip to reach its loop.
const MAX_STEPS: usize = 4;
const MAX_DEPTH: usize = 25;
/// The state machine of the clips played on a cart. Only scripts play them: each sits until its exit.
const CART: &str = "Cart";
const CART_EXIT: &str = "ExitCartEnd";
/// The event that shows the anim object its payload names; its load may come long before (a book loads with the loose page).
const DRAW: &str = "AnimObjDraw";
const HEAD_TRACKING_ON: &str = "HeadTrackingOn";
const HEAD_TRACKING_OFF: &str = "HeadTrackingOff";

/// The human IDLEs a package or idle marker plays, and those of a cart's riders, in source order.
pub(crate) fn human_idles(world: &World, source_meshes: &Path, namespace: &str) -> Result<Vec<HumanIdle>, ConversionError> {
    let key = |id: &[u8]| world.source_key(u32::from_le_bytes(id.try_into().unwrap())).filter(|key| key.local != 0);
    let (mut listed, mut started, mut spoken) = (HashSet::<FormKey>::new(), HashSet::<FormKey>::new(), HashSet::<FormKey>::new());
    for sig in [*b"PACK", *b"IDLM", *b"INFO"] {
        for &raw in world.source.form_ids(&sig) {
            let Some(rec) = world.source.read(raw) else { continue };
            let mut event = false;
            for sub in &rec.subs {
                match &sub.sig {
                    b"IDLA" => listed.extend(sub.data.chunks_exact(4).filter_map(key)),
                    b"POBA" | b"POEA" | b"POCA" => event = true,
                    b"INAM" if event && sub.data.len() == 4 => started.extend(key(&sub.data)),
                    b"SNAM" | b"LNAM" if sig == *b"INFO" && sub.data.len() == 4 => spoken.extend(key(&sub.data)),
                    _ => {}
                }
            }
        }
    }
    let mut graphs = Vec::new();
    for name in GRAPHS {
        graphs.push(unpack(&melee::read(&source_meshes.join(format!("Actors/Character/Behaviors/{name}.hkx")))?)?);
    }
    let documents = graphs.iter().map(|xml| Document::parse(xml)).collect::<Result<Vec<_>, _>>().map_err(ConversionError::external)?;
    let graphs: Vec<Graph> = documents.iter().map(Graph::new).collect();
    let mut anim_objects = HashMap::new();
    for &raw in world.source.form_ids(b"ANIO") {
        let (Some(key), Some(rec)) = (world.source_key(raw), world.source.read(raw)) else { continue };
        let name = rec.first(b"EDID").map(zstring).unwrap_or_default();
        anim_objects.entry(name.to_ascii_lowercase()).or_insert_with(|| (key, held_object_name(&name, &world.config.source_game)));
    }
    let mut out = Vec::new();
    for &raw in world.source.form_ids(b"IDLE") {
        let (Some(key), Some(rec)) = (world.source_key(raw), world.source.read(raw)) else { continue };
        let text = |sig: &[u8; 4]| rec.first(sig).map(zstring).unwrap_or_default();
        if !text(b"DNAM").eq_ignore_ascii_case(MASTER_GRAPH) {
            continue;
        }
        let played = listed.contains(&key) || started.contains(&key);
        let Some(Played { animation, endless, cart, objects, head_tracks }) = graphs.iter().find_map(|graph| graph.clip(&text(b"ENAM"))).filter(|clip| played || clip.cart) else { continue };
        let rooted = animation.get(..ANIMATIONS.len()).is_some_and(|root| root.eq_ignore_ascii_case(ANIMATIONS));
        let leaf = if rooted { &animation[ANIMATIONS.len()..] } else { &animation };
        // A package event or a spoken line would leave its actor in an endless idle nothing stops.
        let looped = endless && !started.contains(&key) && !spoken.contains(&key);
        let holds: Vec<_> = objects.iter().filter_map(|name| anim_objects.get(&name.to_ascii_lowercase()).cloned()).collect();
        let editor_id = text(b"EDID");
        out.push(HumanIdle {
            key,
            clip: format!("{CHARACTER}{ANIMATIONS}{namespace}\\{}", own_clip(leaf, &editor_id, &holds)),
            editor_id,
            source_kf: format!("{CHARACTER}{animation}"),
            event: if looped { HUMAN_IDLE_LOOP_EVENT } else { HUMAN_IDLE_EVENT },
            on_command: false,
            climbs_down: (cart && !endless).then_some(CART_EXIT),
            holds,
            head_tracks,
        });
    }
    Ok(out)
}

fn param_node<'a, 'x>(node: Node<'a, 'x>, name: &str) -> Option<Node<'a, 'x>> {
    node.children().find(|child| child.attribute("name") == Some(name))
}

fn param<'a>(node: Node<'a, '_>, name: &str) -> Option<&'a str> {
    param_node(node, name)?.text().map(str::trim)
}

fn number(node: Node, name: &str) -> Option<i64> {
    param(node, name)?.parse().ok()
}

fn elements<'a, 'x>(node: Node<'a, 'x>, name: &str) -> Vec<Node<'a, 'x>> {
    param_node(node, name).into_iter().flat_map(|list| list.children().filter(Node::is_element)).collect()
}

struct Graph<'a, 'x> {
    objects: HashMap<&'a str, Node<'a, 'x>>,
    events: Vec<&'a str>,
    machines: Vec<Node<'a, 'x>>,
    parents: HashMap<&'a str, Vec<Node<'a, 'x>>>,
}

/// A clip generator and the state machine, with its state, that plays it (the innermost one).
#[derive(Clone)]
struct Leaf<'a, 'x> {
    clip: Node<'a, 'x>,
    state: Option<(Node<'a, 'x>, i64)>,
    entered: Vec<Node<'a, 'x>>,
}

struct Played<'a> {
    animation: String,
    /// Never ends by itself.
    endless: bool,
    /// A cart rider's.
    cart: bool,
    /// The anim objects the graph shows meanwhile, by EditorID.
    objects: Vec<&'a str>,
    head_tracks: bool,
}

impl<'a, 'x> Graph<'a, 'x> {
    fn new(doc: &'a Document<'x>) -> Self {
        let objects: Vec<Node> = doc.descendants().filter(|node| node.has_tag_name("hkobject") && node.attribute("name").is_some()).collect();
        let names = doc.descendants().find(|node| node.attribute("name") == Some("eventNames"));
        let mut parents: HashMap<&str, Vec<Node>> = HashMap::new();
        for &object in &objects {
            for reference in object.descendants().filter(|node| node.has_tag_name("hkparam")).filter_map(|node| node.text()).flat_map(str::split_whitespace).filter(|word| word.starts_with('#')) {
                parents.entry(reference).or_default().push(object);
            }
        }
        Graph {
            parents,
            events: names.into_iter().flat_map(|list| list.children().filter(Node::is_element)).map(|name| name.text().unwrap_or("")).collect(),
            machines: objects.iter().copied().filter(|node| node.attribute("class") == Some("hkbStateMachine")).collect(),
            objects: objects.into_iter().map(|node| (node.attribute("name").unwrap(), node)).collect(),
        }
    }

    fn object(&self, reference: Option<&str>) -> Option<Node<'a, 'x>> {
        self.objects.get(reference?).copied()
    }

    fn states(&self, machine: Node<'a, 'x>) -> Vec<Node<'a, 'x>> {
        param(machine, "states").into_iter().flat_map(str::split_whitespace).filter_map(|state| self.object(Some(state))).collect()
    }

    fn state(&self, machine: Node<'a, 'x>, id: i64) -> Option<Node<'a, 'x>> {
        self.states(machine).into_iter().find(|state| number(*state, "stateId") == Some(id))
    }

    /// The clips `machine` reaches on an event from the state `from`, or from any state.
    fn reached(&self, machine: Node<'a, 'x>, from: Option<Node<'a, 'x>>, event: usize) -> Vec<Leaf<'a, 'x>> {
        let list = match from {
            Some(state) => param(state, "transitions"),
            None => param(machine, "wildcardTransitions"),
        };
        let transitions = self.object(list).map(|list| elements(list, "transitions")).unwrap_or_default();
        transitions
            .into_iter()
            .filter(|t| number(*t, "eventId") == Some(event as i64))
            .filter_map(|t| {
                let to = number(t, "toStateId")?;
                let state = self.state(machine, to)?;
                let mut leaf = self.leaf(self.object(param(state, "generator"))?, number(t, "toNestedStateId"), Some((machine, to)), 0)?;
                leaf.entered.push(state);
                Some(leaf)
            })
            .collect()
    }

    /// The first clip under `node`; `nested` picks the state of the first state machine below.
    fn leaf(&self, node: Node<'a, 'x>, nested: Option<i64>, state: Option<(Node<'a, 'x>, i64)>, depth: usize) -> Option<Leaf<'a, 'x>> {
        if depth > MAX_DEPTH {
            return None;
        }
        match node.attribute("class")? {
            "hkbClipGenerator" => return Some(Leaf { clip: node, state, entered: Vec::new() }),
            "hkbStateMachine" => {
                let start = || number(node, "startStateId").and_then(|id| Some((id, self.state(node, id)?)));
                let (id, next) = nested.and_then(|id| Some((id, self.state(node, id)?))).or_else(start)?;
                let mut leaf = self.leaf(self.object(param(next, "generator"))?, None, Some((node, id)), depth + 1)?;
                leaf.entered.push(next);
                return Some(leaf);
            }
            _ => {}
        }
        let single = ["generator", "pDefaultGenerator", "pGenerator", "pClipGenerator", "pBlenderGenerator", "pOffsetClipGenerator"];
        let many = ["children", "generators"];
        single
            .iter()
            .filter_map(|name| param(node, name))
            .chain(many.iter().filter_map(|name| param(node, name)).flat_map(str::split_whitespace))
            .find_map(|child| self.leaf(self.object(Some(child))?, nested, state, depth + 1))
    }

    /// The anim objects that entering `states`, or the first part of `clip`, shows; what a clip shows counted from its end belongs to the next one.
    fn draws(&self, states: &[Node<'a, 'x>], clip: Option<Node<'a, 'x>>) -> Vec<&'a str> {
        let enter = states.iter().filter_map(|state| self.object(param(*state, "enterNotifyEvents")));
        let triggers = clip.and_then(|clip| self.object(param(clip, "triggers"))).map(|list| elements(list, "triggers")).unwrap_or_default();
        let triggers = triggers.into_iter().filter(|trigger| !matches!(param(*trigger, "relativeToEndOfClip"), Some("true" | "1")));
        enter
            .chain(triggers)
            .flat_map(|list| list.descendants())
            .filter(|event| number(*event, "id").and_then(|id| self.events.get(usize::try_from(id).ok()?)) == Some(&DRAW))
            .filter_map(|event| param(self.object(param(event, "payload"))?, "data"))
            .collect()
    }

    /// The states around `node`, which its graph stays in meanwhile.
    fn around(&self, node: Node<'a, 'x>) -> Vec<Node<'a, 'x>> {
        let (mut states, mut seen, mut next) = (Vec::new(), HashSet::new(), vec![node]);
        while let Some(child) = next.pop() {
            for &parent in child.attribute("name").and_then(|name| self.parents.get(name)).into_iter().flatten() {
                if seen.insert(parent.id()) {
                    states.extend((parent.attribute("class") == Some("hkbStateMachineStateInfo")).then_some(parent));
                    next.push(parent);
                }
            }
        }
        states
    }

    /// The innermost state that switches head tracking as it is entered decides; it is on otherwise.
    fn head_tracks(&self, clip: Node<'a, 'x>) -> bool {
        let switch = |state: Node<'a, 'x>| {
            let entered = self.object(param(state, "enterNotifyEvents"))?;
            let mut events = entered.descendants().filter_map(|event| self.events.get(usize::try_from(number(event, "id")?).ok()?).copied());
            events.find(|name| [HEAD_TRACKING_ON, HEAD_TRACKING_OFF].contains(name))
        };
        self.around(clip).into_iter().find_map(switch) != Some(HEAD_TRACKING_OFF)
    }

    fn triggers(&self, clip: Node<'a, 'x>) -> Vec<usize> {
        let triggers = self.object(param(clip, "triggers")).map(|list| elements(list, "triggers")).unwrap_or_default();
        triggers
            .iter()
            .filter_map(|trigger| trigger.descendants().find(|node| node.attribute("name") == Some("id"))?.text()?.trim().parse().ok())
            .collect()
    }

    fn stops(&self, event: usize) -> bool {
        self.events.get(event).is_some_and(|name| name.starts_with("IdleStop"))
    }

    /// What `event` plays. A clip that leads in to a loop gives the loop.
    /// Sitting and paired animations are not standing idles, and the stop events play no clip of their own.
    fn clip(&self, event: &str) -> Option<Played<'a>> {
        let id = self.events.iter().position(|name| !name.is_empty() && name.eq_ignore_ascii_case(event))?;
        if self.stops(id) {
            return None;
        }
        let wildcards = self.machines.iter().flat_map(|machine| self.reached(*machine, None, id));
        let states = self.machines.iter().flat_map(|machine| self.states(*machine).into_iter().flat_map(|state| self.reached(*machine, Some(state), id)));
        let mut leaf = wildcards.chain(states).find(|leaf| !seated(leaf))?;
        let mut objects = leaf.state.map(|(machine, _)| self.draws(&self.around(machine), None)).unwrap_or_default();
        for _ in 0..MAX_STEPS {
            objects.extend(self.draws(&leaf.entered, Some(leaf.clip)));
            if looping(leaf.clip) {
                break;
            }
            let Some((machine, id)) = leaf.state else { break };
            let state = self.state(machine, id);
            let next = self.triggers(leaf.clip).into_iter().filter(|&event| !self.stops(event)).find_map(|event| {
                [state, None].into_iter().flat_map(|from| self.reached(machine, from, event)).find(|leaf| !seated(leaf))
            });
            match next {
                Some(next) => leaf = next,
                None => break,
            }
        }
        let endless = looping(leaf.clip) && !self.triggers(leaf.clip).into_iter().any(|event| self.stops(event));
        let cart = leaf.state.is_some_and(|(machine, _)| param(machine, "name") == Some(CART));
        let mut seen = HashSet::new();
        objects.retain(|object| seen.insert(object.to_ascii_lowercase()));
        Some(Played { animation: param(leaf.clip, "animationName")?.replace('/', "\\"), endless, cart, objects, head_tracks: self.head_tracks(leaf.clip) })
    }
}

fn looping(clip: Node) -> bool {
    matches!(param(clip, "mode"), Some("MODE_LOOPING" | "1"))
}

fn seated(leaf: &Leaf) -> bool {
    let name = |node: Node, field| param(node, field).unwrap_or_default().to_ascii_lowercase();
    let animation = name(leaf.clip, "animationName");
    ["chair", "stool", "bartable", "paired_"].iter().any(|word| animation.contains(word)) || leaf.state.is_some_and(|(machine, _)| name(machine, "name").contains("chair"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The page is loaded and drawn only as the clip ends; the book is the surrounding state's, as while one page turns.
    #[test]
    fn an_idle_holds_what_its_graph_draws() {
        let xml = r##"<hkpackfile>
            <hkobject name="#1" class="hkbStateMachine"><hkparam name="states">#2</hkparam></hkobject>
            <hkobject name="#2" class="hkbStateMachineStateInfo"><hkparam name="stateId">0</hkparam><hkparam name="generator">#4</hkparam><hkparam name="enterNotifyEvents">#3</hkparam></hkobject>
            <hkobject name="#3"><hkparam name="events"><hkobject><hkparam name="id">2</hkparam><hkparam name="payload">#20</hkparam></hkobject></hkparam></hkobject>
            <hkobject name="#4" class="hkbStateMachine"><hkparam name="states">#5</hkparam><hkparam name="wildcardTransitions">#6</hkparam></hkobject>
            <hkobject name="#5" class="hkbStateMachineStateInfo"><hkparam name="stateId">1</hkparam><hkparam name="generator">#8</hkparam><hkparam name="enterNotifyEvents">#7</hkparam></hkobject>
            <hkobject name="#6"><hkparam name="transitions"><hkobject><hkparam name="eventId">0</hkparam><hkparam name="toStateId">1</hkparam></hkobject></hkparam></hkobject>
            <hkobject name="#7"><hkparam name="events">
                <hkobject><hkparam name="id">1</hkparam><hkparam name="payload">#21</hkparam></hkobject>
                <hkobject><hkparam name="id">2</hkparam><hkparam name="payload">#22</hkparam></hkobject>
            </hkparam></hkobject>
            <hkobject name="#8" class="hkbClipGenerator"><hkparam name="animationName">Animations\Read.hkx</hkparam><hkparam name="triggers">#9</hkparam><hkparam name="mode">MODE_SINGLE_PLAY</hkparam></hkobject>
            <hkobject name="#9"><hkparam name="triggers"><hkobject><hkparam name="event"><hkobject><hkparam name="id">2</hkparam><hkparam name="payload">#21</hkparam></hkobject></hkparam><hkparam name="relativeToEndOfClip">true</hkparam></hkobject></hkparam></hkobject>
            <hkobject name="#20"><hkparam name="data">AnimObjectBook</hkparam></hkobject>
            <hkobject name="#21"><hkparam name="data">AnimObjectBookPage</hkparam></hkobject>
            <hkobject name="#22"><hkparam name="data">AnimObjectQuill</hkparam></hkobject>
            <hkobject name="#30"><hkparam name="eventNames"><hkcstring>IdleRead</hkcstring><hkcstring>AnimObjLoad</hkcstring><hkcstring>AnimObjDraw</hkcstring></hkparam></hkobject>
        </hkpackfile>"##;
        let doc = Document::parse(xml).unwrap();
        let played = Graph::new(&doc).clip("IdleRead").unwrap();
        assert_eq!((played.animation.as_str(), played.objects), (r"Animations\Read.hkx", vec!["AnimObjectBook", "AnimObjectQuill"]));
    }

    #[test]
    fn the_innermost_state_switches_head_tracking() {
        let tracks = |outer: &str, inner: &str| {
            let xml = format!(
                r##"<hkpackfile>
                <hkobject name="#1" class="hkbStateMachineStateInfo"><hkparam name="generator">#2</hkparam><hkparam name="enterNotifyEvents">{outer}</hkparam></hkobject>
                <hkobject name="#2" class="hkbStateMachine"><hkparam name="states">#3</hkparam><hkparam name="wildcardTransitions">#4</hkparam></hkobject>
                <hkobject name="#3" class="hkbStateMachineStateInfo"><hkparam name="stateId">0</hkparam><hkparam name="generator">#5</hkparam><hkparam name="enterNotifyEvents">{inner}</hkparam></hkobject>
                <hkobject name="#4"><hkparam name="transitions"><hkobject><hkparam name="eventId">0</hkparam><hkparam name="toStateId">0</hkparam></hkobject></hkparam></hkobject>
                <hkobject name="#5" class="hkbClipGenerator"><hkparam name="animationName">Animations\Sit.hkx</hkparam><hkparam name="mode">MODE_LOOPING</hkparam></hkobject>
                <hkobject name="#10"><hkparam name="events"><hkobject><hkparam name="id">1</hkparam></hkobject></hkparam></hkobject>
                <hkobject name="#11"><hkparam name="events"><hkobject><hkparam name="id">2</hkparam></hkobject></hkparam></hkobject>
                <hkobject name="#30"><hkparam name="eventNames"><hkcstring>IdleSit</hkcstring><hkcstring>HeadTrackingOn</hkcstring><hkcstring>HeadTrackingOff</hkcstring></hkparam></hkobject>
                </hkpackfile>"##
            );
            let doc = Document::parse(&xml).unwrap();
            Graph::new(&doc).clip("IdleSit").unwrap().head_tracks
        };
        let (none, on, off) = ("null", "#10", "#11");
        assert!(tracks(none, none));
        assert!(!tracks(none, off));
        assert!(!tracks(off, none));
        assert!(tracks(off, on));
        assert!(!tracks(on, off));
    }

    /// Helgen's prisoners look at whom they talk to on the cart; the driver keeps to the road.
    #[test]
    #[ignore = "requires extracted Skyrim SE and Fallout 4 character assets (B21_REPO)"]
    fn cart_prisoners_turn_their_heads() {
        let root = std::path::PathBuf::from(std::env::var("B21_REPO").unwrap()).join("extracted");
        let xml = unpack(&melee::read(&root.join("skyrimse/meshes/actors/character/behaviors/0_master.hkx")).unwrap()).unwrap();
        let doc = Document::parse(&xml).unwrap();
        let graph = Graph::new(&doc);
        let out = tempfile::tempdir().unwrap();
        for (event, tracks) in [("IdleCartPrisonerAIdle", true), ("IdleCartPrisonerASway", true), ("IdleCartPrisonerCIdle", true), ("IdleCartDriverIdle", false)] {
            let played = graph.clip(event).unwrap();
            assert_eq!((played.endless, played.head_tracks), (true, tracks), "{event}");
            let idle = HumanIdle {
                key: FormKey { plugin: 0, local: 0x0B8C50 },
                editor_id: event.into(),
                source_kf: format!("{CHARACTER}{}", played.animation),
                clip: format!("{event}.hkx"),
                event: HUMAN_IDLE_LOOP_EVENT,
                on_command: false,
                climbs_down: None,
                holds: Vec::new(),
                head_tracks: played.head_tracks,
            };
            super::super::human_idles::stage_skyrim(&[idle], &[root.join("skyrimse")], &root.join("fo4"), out.path()).unwrap().remove(0).unwrap();
            let clip = unpack(&std::fs::read(out.path().join(format!("{event}.hkx"))).unwrap()).unwrap();
            assert_eq!(clip.contains("EnableHeadTracking"), tracks, "{event}");
        }
    }
}
