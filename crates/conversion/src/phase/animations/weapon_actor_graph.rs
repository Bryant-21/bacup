use conv_core::error::ConversionError;
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};

/// Vanilla clip length by lowercased meshes-relative path; `None` is an unreadable clip.
pub(super) type VanillaClipDurations = Mutex<HashMap<String, Option<f64>>>;

/// Run-scoped: a donor graph's XML by meshes-relative path; decoding one costs as much as packing its clone.
pub(super) type DonorGraphXml = Mutex<HashMap<String, Arc<OnceLock<Result<Arc<str>, ConversionError>>>>>;

/// One actor set's clones by donor path: its donor graphs reference the same behavior graphs, and a clone depends only on what the set passes with every graph.
#[derive(Default)]
pub(super) struct ActorGraphClones(HashMap<String, GraphClone>);

struct GraphClone {
    packed: Vec<u8>,
    /// Each graph it references and the clone path written for it, in document order.
    references: Vec<(String, String)>,
    removed_draw_triggers: usize,
    removed_sheathe_triggers: usize,
}

#[derive(Clone, Copy)]
struct CloneContext<'a> {
    target: &'a Path,
    key: &'a str,
    mapped_events: &'a [&'a str],
    emitted_clip_paths: &'a [String],
    retime: Option<&'a TriggerRetime<'a>>,
    donor_xml: &'a DonorGraphXml,
}

/// Emitted clip lengths and the vanilla lengths an end-relative trigger was authored against.
pub(super) struct TriggerRetime<'a> {
    pub(super) emitted: &'a HashMap<String, f64>,
    pub(super) vanilla: &'a VanillaClipDurations,
    /// The weapon's SAPT folders: a 3P graph names `Animations\\<leaf>.hkx`, which only they hold.
    pub(super) donor_folders: &'a [String],
    /// The set's semi-auto refire (WEAP AttackDelay). A shot the engine allows while the graph is still in the attack state plays no fire
    /// clip, so a single-shot clip's end-relative triggers are pulled in to land before it.
    pub(super) refire: Option<f64>,
    /// A per-round reload set (`StagedActorSet::reload_capacity`): its reload state machines load one round per shot.
    pub(super) reload_capacity: Option<u32>,
    /// The set carries its gun low and raises it to fire (`legacy_weapons::aim_reference_from_fire`).
    pub(super) aims_from_fire: bool,
}

/// How far a fire clip's end-relative triggers (seconds before the clip's end, already scaled) move so the latest
/// one, the attack-state release, comes one frame before `refire`; zero when it already does.
fn release_shift(end_relative: &[f64], length: f64, refire: f64) -> f64 {
    let latest = end_relative.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let release_by = (refire - 1.0 / 30.0).max(0.0) - length;
    if latest > release_by { release_by - latest } else { 0.0 }
}

pub(super) struct StagedWeaponActorGraphs {
    pub(super) wrapper_path: String,
    pub(super) assets: Vec<(String, Vec<u8>)>,
    pub(super) removed_draw_triggers: usize,
    pub(super) removed_sheathe_triggers: usize,
}

pub(super) fn stage_source_attachment_graphs(
    donor_graph_path: &str,
    donor_bytes: &[u8],
    target_meshes_root: &Path,
    key: &str,
    mapped_events: &[&str],
    emitted_clip_paths: &[String],
    retime: Option<&TriggerRetime>,
) -> Result<StagedWeaponActorGraphs, ConversionError> {
    stage_actor_attachment_graphs(
        donor_graph_path,
        donor_bytes,
        target_meshes_root,
        key,
        mapped_events,
        emitted_clip_paths,
        retime,
        &DonorGraphXml::default(),
        &mut ActorGraphClones::default(),
    )
}

/// `stage_source_attachment_graphs` for one of an actor set's donor graphs. Every call sharing `clones` passes the same key, events, clips and
/// retime; every call sharing `donor_xml` reads from the same meshes root.
#[allow(clippy::too_many_arguments)]
pub(super) fn stage_actor_attachment_graphs(
    donor_graph_path: &str,
    donor_bytes: &[u8],
    target_meshes_root: &Path,
    key: &str,
    mapped_events: &[&str],
    emitted_clip_paths: &[String],
    retime: Option<&TriggerRetime>,
    donor_xml: &DonorGraphXml,
    clones: &mut ActorGraphClones,
) -> Result<StagedWeaponActorGraphs, ConversionError> {
    let mut result = StagedWeaponActorGraphs {
        wrapper_path: String::new(),
        assets: Vec::new(),
        removed_draw_triggers: 0,
        removed_sheathe_triggers: 0,
    };
    let mut visited = HashMap::new();
    let context = CloneContext { target: target_meshes_root, key, mapped_events, emitted_clip_paths, retime, donor_xml };
    result.wrapper_path =
        clone_graph(&normalize_path(donor_graph_path)?, donor_bytes, &context, &mut visited, &mut result, clones)?;
    Ok(result)
}

/// The clone path of a graph `path` references, cloning it first unless this donor graph already did.
fn clone_reference(
    referenced: &str,
    context: &CloneContext,
    visited: &mut HashMap<String, String>,
    result: &mut StagedWeaponActorGraphs,
    clones: &mut ActorGraphClones,
) -> Result<String, ConversionError> {
    if let Some(custom) = visited.get(&referenced.to_ascii_lowercase()) {
        return Ok(custom.clone());
    }
    let child = source_vfs::read(context.target.join(referenced))
        .map_err(|error| ConversionError::context(format!("referenced weapon graph {referenced}: {error}"), error))?;
    clone_graph(referenced, &child, context, visited, result, clones)
}

fn clone_graph(
    path: &str,
    bytes: &[u8],
    context: &CloneContext,
    visited: &mut HashMap<String, String>,
    result: &mut StagedWeaponActorGraphs,
    clones: &mut ActorGraphClones,
) -> Result<String, ConversionError> {
    let CloneContext { target, key, mapped_events, emitted_clip_paths, retime, donor_xml } = *context;
    let lookup = path.to_ascii_lowercase();
    if let Some(custom) = visited.get(&lookup) {
        return Ok(custom.clone());
    }
    let (directory, filename) = path
        .rsplit_once('/')
        .ok_or(ConversionError::InvalidData("donor graph has no directory".into()))?;
    // A clone has no IDLE records of its own: the engine borrows the donor's IDLE roots only
    // for `*Wrapping*` names (AnimTextData `base_idle_root`), and `_<filename>` names the donor.
    let custom = if filename.to_ascii_lowercase().contains("wrapping") {
        format!("{directory}/{key}_{filename}")
    } else {
        format!("{directory}/{key}_Wrapping_{filename}")
    };
    visited.insert(lookup, custom.clone());
    if let Some(references) = clones.0.get(path).map(|known| known.references.clone()) {
        // Same bytes as last time unless a referenced graph was first reached under another spelling and has another clone path.
        let mut same = true;
        for (referenced, written) in &references {
            same &= clone_reference(referenced, context, visited, result, clones)? == *written;
        }
        if same {
            let known = &clones.0[path];
            result.removed_draw_triggers += known.removed_draw_triggers;
            result.removed_sheathe_triggers += known.removed_sheathe_triggers;
            result.assets.push((custom.clone(), known.packed.clone()));
            return Ok(custom);
        }
    }
    // Its own statement: the map lock is released before the decode, so only this graph's cell waits.
    let decoded = donor_xml.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).entry(path.to_string()).or_default().clone();
    let xml = decoded
        .get_or_init(|| Ok(havok_native::api::havok_hkx_to_xml(bytes).map_err(ConversionError::external)?.into()))
        .clone()?;
    let removed_before = (result.removed_draw_triggers, result.removed_sheathe_triggers);
    let doc = roxmltree::Document::parse(&xml).map_err(ConversionError::external)?;
    let mut edits = Vec::new();
    // Clip-trigger arrays whose owner's clip we replace with a shorter one -> emitted/vanilla length, then the
    // release shift of a single-shot clip and the clip start no trigger moves before.
    let mut trigger_scale: HashMap<&str, (f64, f64, f64)> = HashMap::new();
    let aims_from_fire = retime.is_some_and(|retime| retime.aims_from_fire);
    let emitted_as = |stem: &str| {
        emitted_clip_paths.iter().find(|path| {
            path.rsplit('/').next().and_then(|filename| filename.rsplit_once('.')).is_some_and(|(candidate, _)| candidate.eq_ignore_ascii_case(stem))
        })
    };
    for animation in doc
        .descendants()
        .filter(|node| node.attribute("name") == Some("animationName"))
    {
        let Some(name) = animation.text() else {
            continue;
        };
        let start = name.rfind(['/', '\\']).map_or(0, |index| index + 1);
        let stem = name[start..]
            .rsplit_once('.')
            .map_or(&name[start..], |(stem, _)| stem);
        // The donor's aim reference plays its ready idle; ours is a clip of its own, under the generator's name (`legacy_weapons::aim_reference_from_fire`).
        let aim_reference = animation
            .parent()
            .and_then(|generator| generator.children().find(|node| node.attribute("name") == Some("name"))?.text())
            .filter(|name| aims_from_fire && name.starts_with("DirectAt_CapturePose_"));
        if let Some(emitted) = aim_reference.and_then(emitted_as).or_else(|| emitted_as(stem)) {
            let filename = emitted.rsplit('/').next().unwrap_or(emitted);
            if let Some((triggers, retimed)) = retime.and_then(|retime| {
                let triggers = animation.parent()?.children().find(|node| node.attribute("name") == Some("triggers"))?.text().filter(|id| *id != "null")?;
                let vanilla = vanilla_clip_duration(retime.vanilla, target, path, name, retime.donor_folders)?;
                let length = *retime.emitted.get(emitted)?;
                let scale = (length / vanilla).min(1.0);
                let single_shot = ["wpnfiresingle", "sneakwpnfiresingle"].iter().any(|prefix| stem.to_ascii_lowercase().starts_with(prefix));
                let shift = retime.refire.filter(|_| single_shot).map_or(0.0, |refire| {
                    let end_relative: Vec<f64> = doc
                        .descendants()
                        .find(|node| node.attribute("name") == Some(triggers))
                        .into_iter()
                        .flat_map(|array| array.descendants().filter(|node| node.attribute("class").is_none() && node.tag_name().name() == "hkobject"))
                        .filter(|trigger| {
                            trigger.children().any(|node| node.attribute("name") == Some("relativeToEndOfClip") && node.text() == Some("1"))
                        })
                        .filter_map(|trigger| trigger.children().find(|node| node.attribute("name") == Some("localTime"))?.text()?.parse::<f64>().ok())
                        .map(|time| time * scale)
                        .collect();
                    release_shift(&end_relative, length, refire)
                });
                (scale > 0.0 && (scale < 1.0 || shift < 0.0)).then_some((triggers, (scale, shift, -length)))
            }) {
                trigger_scale.insert(triggers, retimed);
            }
            edits.push((
                animation.range(),
                format!(
                    "<hkparam name=\"animationName\">{}{}</hkparam>",
                    escape(&name[..start]),
                    escape(filename)
                ),
            ));
        }
    }
    if emitted_clip_paths.iter().any(|path| path.rsplit(['/', '\\']).next().is_some_and(|file| file.eq_ignore_ascii_case("wpnsightedadd.hkx"))) {
        edits.extend(bind_sighted_add_to_upper_body(&doc, &xml));
    }
    let event_names: Vec<_> = doc
        .descendants()
        .find(|node| node.attribute("name") == Some("eventNames"))
        .into_iter()
        .flat_map(|node| node.children().filter(roxmltree::Node::is_element))
        .filter_map(|node| node.text())
        .collect();
    let mapped_ids: Vec<_> = event_names
        .iter()
        .enumerate()
        .filter(|(_, name)| mapped_events.contains(name))
        .collect();
    let new_events: Vec<_> = mapped_events
        .iter()
        .copied()
        .filter(|name| name.starts_with("B21LegacyWeaponSpin") && !event_names.contains(name))
        .collect();
    if !new_events.is_empty() {
        for name in ["eventNames", "eventInfos"] {
            let array = doc
                .descendants()
                .find(|node| node.attribute("name") == Some(name))
                .ok_or_else(|| ConversionError::InvalidData(format!("source weapon graph has no {name}")))?;
            let elements: Vec<_> = array
                .children()
                .filter(roxmltree::Node::is_element)
                .collect();
            if elements.len() != event_names.len() {
                return Err(ConversionError::InvalidData("weapon graph event-name and metadata counts disagree".into()));
            }
            let mut contents = elements
                .iter()
                .map(|node| &xml[node.range()])
                .collect::<String>();
            for event in &new_events {
                if name == "eventNames" {
                    contents.push_str(&format!("<hkcstring>{}</hkcstring>", escape(event)));
                } else {
                    contents.push_str("<hkobject><hkparam name=\"flags\">0</hkparam></hkobject>");
                }
            }
            edits.push((
                array.range(),
                format!(
                    "<hkparam name=\"{name}\" numelements=\"{}\">{contents}</hkparam>",
                    elements.len() + new_events.len()
                ),
            ));
        }
    }
    let source_charge_arrays: Vec<_> =
        if mapped_events.contains(&super::weapon_events::SOURCE_SPIN_STOP_EVENT) {
            doc.descendants()
                .filter(|node| node.attribute("class") == Some("hkbClipGenerator"))
                .filter(|node| {
                    node.children()
                        .find(|child| child.attribute("name") == Some("animationName"))
                        .and_then(|child| child.text())
                        .is_some_and(|name| {
                            let name = name.replace('\\', "/");
                            let leaf = name.rsplit('/').next().unwrap_or("").to_ascii_lowercase();
                            leaf.starts_with("wpnchargedown") || leaf.starts_with("wpnchargeup")
                        })
                })
                .filter_map(|node| {
                    node.children()
                        .find(|child| child.attribute("name") == Some("triggers"))
                        .and_then(|child| child.text())
                })
                .collect()
        } else {
            Vec::new()
        };
    for object in doc
        .descendants()
        .filter(|node| node.has_tag_name("hkobject"))
    {
        let array_name = match object.attribute("class") {
            Some("hkbClipTriggerArray") => "triggers",
            Some("hkbStateMachineEventPropertyArray") => "events",
            _ => continue,
        };
        let Some(array) = object
            .children()
            .find(|node| node.attribute("name") == Some(array_name))
        else {
            continue;
        };
        let mut children = String::new();
        let mut count = 0;
        let mut removed = false;
        for child in array.children().filter(roxmltree::Node::is_element) {
            let id = child
                .descendants()
                .find(|node| node.attribute("name") == Some("id"))
                .and_then(|node| node.text())
                .and_then(|value| value.parse::<usize>().ok());
            // Only clip triggers yield to the source clip's timing. State enter/exit notifies stay: they are vanilla's draw/sheathe backstop when
            // a short source equip leaves its state on the donor's end-relative 00NextClip before its own weaponDraw key.
            let mapped_name = mapped_ids
                .iter()
                .filter(|_| array_name == "triggers")
                .find(|(mapped, _)| Some(*mapped) == id)
                .map(|(_, name)| **name);
            let source_charge_owns_event = source_charge_arrays
                .contains(&object.attribute("name").unwrap_or(""))
                && id.and_then(|id| event_names.get(id)).is_some_and(|name| {
                    matches!(
                        *name,
                        "attackRelease"
                            | "idleStop"
                            | "AttackEnd"
                            | "triggerEnd"
                            | "attackReleaseSlave"
                            | "attackReleaseCharge"
                            | "attackEndSlave"
                            | "attackReleaseChargeSlave"
                            | "initiateStart"
                            | "attackStartAuto"
                            | "vatsSpinningStart"
                            | "00NextClip"
                    )
                });
            if mapped_name.is_some() {
                if mapped_name == Some("weaponDraw") {
                    result.removed_draw_triggers += 1;
                }
                if mapped_name == Some("weaponSheathe") {
                    result.removed_sheathe_triggers += 1;
                }
                removed = true;
            } else {
                if source_charge_owns_event {
                    let range = child.range();
                    let mut trigger = xml[range.clone()].to_string();
                    let mut timing_edits = Vec::new();
                    for name in ["localTime", "relativeToEndOfClip"] {
                        let parameter = child
                            .children()
                            .find(|node| node.attribute("name") == Some(name))
                            .ok_or_else(|| ConversionError::InvalidData(format!("charge completion trigger has no {name}")))?;
                        let parameter_range = parameter.range();
                        timing_edits.push((
                            parameter_range.start - range.start..parameter_range.end - range.start,
                            format!(
                                "<hkparam name=\"{name}\">{}</hkparam>",
                                if name == "localTime" { "-0.00001" } else { "1" }
                            ),
                        ));
                    }
                    timing_edits.sort_by_key(|(range, _)| std::cmp::Reverse(range.start));
                    for (range, replacement) in timing_edits {
                        trigger.replace_range(range, &replacement);
                    }
                    children.push_str(&trigger);
                    removed = true;
                } else if let Some(retimed) = object.attribute("name").and_then(|name| trigger_scale.get(name)).and_then(|&(scale, shift, start)| {
                    let parameter = |name| child.children().find(|node| node.attribute("name") == Some(name));
                    let local_time = parameter("localTime")?;
                    (parameter("relativeToEndOfClip")?.text() == Some("1")).then_some(())?;
                    let range = child.range();
                    let parameter_range = local_time.range();
                    let mut trigger = xml[range.clone()].to_string();
                    trigger.replace_range(
                        parameter_range.start - range.start..parameter_range.end - range.start,
                        &format!("<hkparam name=\"localTime\">{:.6}</hkparam>", (local_time.text()?.parse::<f64>().ok()? * scale + shift).max(start)),
                    );
                    Some(trigger)
                }) {
                    children.push_str(&retimed);
                    removed = true;
                } else {
                    children.push_str(&xml[child.range()]);
                }
                count += 1;
            }
        }
        if removed {
            edits.push((
                array.range(),
                format!(
                    "<hkparam name=\"{array_name}\" numelements=\"{count}\">{children}</hkparam>"
                ),
            ));
        }
    }
    let removed = (result.removed_draw_triggers - removed_before.0, result.removed_sheathe_triggers - removed_before.1);
    let mut references = Vec::new();
    for reference in doc
        .descendants()
        .filter(|node| node.attribute("name") == Some("behaviorName"))
    {
        let Some(name) = reference.text().filter(|name| !name.trim().is_empty()) else {
            continue;
        };
        let referenced = resolve_reference(path, name)?;
        let child_custom = clone_reference(&referenced, context, visited, result, clones)?;
        let new_name = replace_reference_filename(name, &child_custom)?;
        references.push((referenced, child_custom));
        edits.push((
            reference.range(),
            format!(
                "<hkparam name=\"behaviorName\">{}</hkparam>",
                escape(&new_name)
            ),
        ));
    }
    // Named after its own file so two loaded subgraphs never share a root name.
    let graph_name = format!(
        "{}.hkb",
        Path::new(&custom).file_stem().and_then(|stem| stem.to_str()).unwrap_or_default()
    );
    for name in doc
        .descendants()
        .filter(|node| node.attribute("class") == Some("hkbBehaviorGraph"))
        .filter_map(|graph| graph.children().find(|node| node.attribute("name") == Some("name")))
    {
        edits.push((name.range(), format!("<hkparam name=\"name\">{}</hkparam>", escape(&graph_name))));
    }
    edits.sort_by_key(|(range, _)| std::cmp::Reverse(range.start));
    let mut changed = xml.to_string();
    for (range, replacement) in edits {
        changed.replace_range(range, &replacement);
    }
    if aims_from_fire {
        changed = hold_and_aim_as_our_clips(&changed, &|stem| emitted_as(stem).is_some())?;
    }
    if let Some(capacity) = retime.and_then(|retime| retime.reload_capacity) {
        if let Some(looped) = super::weapon_reload_loop::loop_per_round_reload(&changed, capacity)? {
            changed = looped;
        }
    }
    let packed =
        havok_native::api::havok_xml_to_hkx(&changed).map_err(ConversionError::external)?;
    havok_native::hkx::HkxFile::read(&packed).map_err(ConversionError::external)?;
    clones.0.insert(
        path.to_string(),
        GraphClone { packed: packed.clone(), references, removed_draw_triggers: removed.0, removed_sheathe_triggers: removed.1 },
    );
    result.assets.push((custom.clone(), packed));
    Ok(custom)
}

fn param<'a, 'input>(node: roxmltree::Node<'a, 'input>, name: &str) -> Option<roxmltree::Node<'a, 'input>> {
    node.children().find(|child| child.attribute("name") == Some(name))
}

fn text<'a>(node: roxmltree::Node<'a, '_>, name: &str) -> Option<&'a str> {
    param(node, name)?.text().map(str::trim)
}

/// The nodes a generator, state or blend child plays; a transition or binding plays nothing.
fn played<'a>(node: roxmltree::Node<'a, '_>) -> Vec<&'a str> {
    node.descendants()
        .filter(|param| param.has_tag_name("hkparam"))
        .filter(|param| !matches!(param.attribute("name"), Some("transitions" | "wildcardTransitions" | "variableBindingSet")))
        .filter_map(|param| param.text())
        .flat_map(str::split_whitespace)
        .filter(|id| id.starts_with('#'))
        .collect()
}

/// Whether `id` plays a clip that holds the gun its own way (ours, or a reload, which moves it) and whether it plays one of FO4's.
/// Additive, camera and slave clips hold no gun.
fn holds<'a>(
    id: &'a str,
    objects: &HashMap<&'a str, roxmltree::Node<'a, '_>>,
    ours: &dyn Fn(&str) -> bool,
    known: &mut HashMap<&'a str, (bool, bool)>,
) -> (bool, bool) {
    if let Some(held) = known.get(id) {
        return *held;
    }
    known.insert(id, (false, false));
    let Some(node) = objects.get(id).copied() else { return (false, false) };
    let held = match node.attribute("class") {
        Some("hkbClipGenerator") => {
            let name = text(node, "animationName").unwrap_or_default().to_ascii_lowercase();
            let file = name.rsplit(['/', '\\']).next().unwrap_or_default();
            let stem = file.rsplit_once('.').map_or(file, |(stem, _)| stem);
            let own = ours(stem) || stem.contains("reload");
            (own, !own && !stem.contains("add") && !stem.contains("slave") && !stem.starts_with("camera"))
        }
        Some("hkbBehaviorReferenceGenerator") => {
            let hit = text(node, "behaviorName").is_some_and(|name| name.contains("HitReactionBehavior"));
            (!hit, hit)
        }
        _ => played(node).into_iter().fold((false, false), |held, child| {
            let child = holds(child, objects, ours, known);
            (held.0 | child.0, held.1 | child.1)
        }),
    };
    known.insert(id, held);
    held
}

/// FO4's 3P graph is built on clips that all hold the gun one way, level when ready. Ours hold it as the source game does and carry it low until
/// they fire, so three of its shortcuts put the gun off:
/// - The gun and fingers come from `WPNAssemblyPose` (FO4's hold) except while a reload moves the gun. They follow the clip instead, but for the
///   states that play only FO4's clips (hits, stumbles, cover): some of those key the gun 40 degrees off the hold their arms are posed for.
/// - The spine aims from the pose playing once a shot ends, which bends the actor back until the low carry points at the target. The captured firing
///   hold stays the reference instead.
/// - Only the alert state, FO4's own low carry, captures on entry. The ready state now does too.
fn hold_and_aim_as_our_clips(xml: &str, ours: &dyn Fn(&str) -> bool) -> Result<String, ConversionError> {
    let doc = roxmltree::Document::parse(xml).map_err(ConversionError::external)?;
    let objects: HashMap<&str, roxmltree::Node> =
        doc.descendants().filter(|node| node.has_tag_name("hkobject")).filter_map(|node| Some((node.attribute("name")?, node))).collect();
    let object = |class: &str, name: &str| {
        doc.descendants().find(|node| node.attribute("class") == Some(class) && text(*node, "name") == Some(name))
    };
    let state = |name: &str| object("hkbStateMachineStateInfo", name);
    let linked = |node: roxmltree::Node, name: &str| text(node, name).and_then(|id| objects.get(id).copied());
    let mut edits = Vec::new();
    if let (Some(full), Some(partial)) = (state("WeaponAssemblyBlend"), state("WeaponAssemblyPartialBlend")) {
        let blend = linked(full, "generator").ok_or_else(|| ConversionError::InvalidData("weapon assembly state has no blend".into()))?;
        let children: Vec<_> = played(blend).into_iter().filter_map(|id| objects.get(id).copied()).collect();
        let (Some(from), Some(to), &[hold, body, ..]) = (param(partial, "generator"), param(full, "generator"), children.as_slice()) else {
            return Err(ConversionError::InvalidData("weapon assembly blend has no hold and body".into()));
        };
        edits.push((to.range(), xml[from.range()].to_string()));
        let copy = |node: roxmltree::Node, id: &str, name: &str, value: &str| {
            let (whole, param) = (node.range(), param(node, name).expect("read above").range());
            format!("{}{value}{}", &xml[whole.start..param.start], &xml[param.end..whole.end])
                .replacen(&format!("name=\"{}\"", node.attribute("name").unwrap_or_default()), &format!("name=\"{id}\""), 1)
        };
        let mut next = objects.keys().filter_map(|id| id.strip_prefix('#')?.parse::<usize>().ok()).max().unwrap_or(0) + 1;
        let (mut added, mut known, mut seen) = (String::new(), HashMap::new(), std::collections::HashSet::new());
        let mut pending: Vec<&str> = text(body, "generator").into_iter().collect();
        while let Some(id) = pending.pop() {
            let Some(node) = objects.get(id).copied().filter(|_| seen.insert(id)) else { continue };
            let generator = param(node, "generator").filter(|_| node.attribute("class") == Some("hkbStateMachineStateInfo"));
            let Some(generator) = generator.filter(|_| holds(id, &objects, ours, &mut known) == (false, true)) else {
                pending.extend(played(node));
                continue;
            };
            let [blend_id, hold_id, body_id] = [next, next + 1, next + 2].map(|id| format!("#{id:04}"));
            next += 3;
            added.push_str(&copy(blend, &blend_id, "children", &format!("<hkparam name=\"children\" numelements=\"2\">{hold_id} {body_id}</hkparam>")));
            added.push_str(&copy(hold, &hold_id, "generator", &xml[param(hold, "generator").expect("a blend child plays one").range()]));
            added.push_str(&copy(body, &body_id, "generator", &xml[generator.range()]));
            edits.push((generator.range(), format!("<hkparam name=\"generator\">{blend_id}</hkparam>")));
        }
        let section = doc.descendants().find(|node| node.has_tag_name("hksection") && node.attribute("name") == Some("__data__"));
        let end = section.ok_or_else(|| ConversionError::InvalidData("weapon graph has no data section".into()))?.range().end - "</hksection>".len();
        edits.push((end..end, added));
    }
    if let Some(clear) = object("BSDirectAtModifier", "RifleReady_DirectAt").and_then(|aim| param(aim, "useCurrentSourceBonePoseEventId")) {
        edits.push((clear.range(), "<hkparam name=\"useCurrentSourceBonePoseEventId\">-1</hkparam>".to_string()));
    }
    let entered = |name: &str| param(linked(state(name)?, "enterNotifyEvents")?, "events");
    let events = |array: roxmltree::Node| array.children().filter(roxmltree::Node::is_element).map(|event| xml[event.range()].to_string()).collect::<Vec<_>>();
    if let (Some(ready), Some(alert)) = (entered("ReadyState"), entered("AlertState")) {
        if let Some(capture) = events(alert).pop() {
            let events = [events(ready), vec![capture]].concat();
            edits.push((ready.range(), format!("<hkparam name=\"events\" numelements=\"{}\">{}</hkparam>", events.len(), events.concat())));
        }
    }
    edits.sort_by_key(|(range, _)| std::cmp::Reverse(range.start));
    let mut changed = xml.to_string();
    for (range, replacement) in edits {
        changed.replace_range(range, &replacement);
    }
    Ok(changed)
}

/// FO4's moving-while-aimed 3P blend weighs `WPNSightedAdd` evenly against the walk over the whole body, and no even blend turns a bone more than
/// 90 degrees from the walk's. A set that ships its own add (`legacy_weapons::hold_through_3p_locomotion`) gets the masks of the graph's
/// turn-while-aimed blend instead: the character's upper-body weights on the add, the lower-body ones on the walk.
fn bind_sighted_add_to_upper_body(doc: &roxmltree::Document, xml: &str) -> Vec<(std::ops::Range<usize>, String)> {
    let objects: HashMap<&str, roxmltree::Node> =
        doc.descendants().filter(|node| node.has_tag_name("hkobject")).filter_map(|node| Some((node.attribute("name")?, node))).collect();
    let linked = |node: roxmltree::Node, name: &str| text(node, name).and_then(|id| objects.get(id).copied());
    let children = |blender: roxmltree::Node| -> Vec<roxmltree::Node> {
        text(blender, "children").map_or(Vec::new(), |ids| ids.split_whitespace().filter_map(|id| objects.get(id).copied()).collect())
    };
    let clip = |child: roxmltree::Node| linked(child, "generator").filter(|generator| generator.attribute("class") == Some("hkbClipGenerator"));
    let bone_weights = |child: roxmltree::Node| {
        linked(child, "variableBindingSet").filter(|set| {
            let mut paths = set.descendants().filter(|node| node.attribute("name") == Some("memberPath")).peekable();
            paths.peek().is_some() && paths.all(|path| path.text() == Some("boneWeights"))
        })
    };
    let mut blenders: Vec<_> = objects.values().copied().filter(|node| node.attribute("class") == Some("hkbBlenderGenerator")).collect();
    blenders.sort_by_key(|node| node.range().start);
    let masks = blenders.iter().find_map(|&blender| {
        let pair = children(blender);
        let upper = pair.iter().copied().find(|&child| {
            clip(child).and_then(|generator| text(generator, "name")).is_some_and(|name| name.to_ascii_lowercase().contains("upperbodypose"))
        })?;
        let lower = pair.iter().copied().find(|child| child.id() != upper.id())?;
        Some((bone_weights(upper)?, bone_weights(lower)?))
    });
    let section = doc.descendants().find(|node| node.has_tag_name("hksection") && node.attribute("name") == Some("__data__"));
    let (Some((upper, lower)), Some(section)) = (masks, section) else { return Vec::new() };
    let mut next = objects.keys().filter_map(|id| id.strip_prefix('#')?.parse::<usize>().ok()).max().unwrap_or(0) + 1;
    let (mut edits, mut added) = (Vec::new(), String::new());
    for &blender in &blenders {
        let pair = children(blender);
        let Some(add) = pair.iter().position(|&child| {
            clip(child).and_then(|generator| text(generator, "animationName")).is_some_and(|name| {
                let file = name.rsplit(['/', '\\']).next().unwrap_or(name);
                file.rsplit_once('.').map_or(file, |(stem, _)| stem).eq_ignore_ascii_case("WPNSightedAdd")
            })
        }) else {
            continue;
        };
        for (index, &child) in pair.iter().enumerate() {
            let Some(binding) = param(child, "variableBindingSet") else { continue };
            if text(child, "variableBindingSet") != Some("null") || text(child, "boneWeights") != Some("null") {
                continue;
            }
            let source = if index == add { upper } else { lower };
            let id = format!("#{next:04}");
            next += 1;
            added.push_str(&xml[source.range()].replacen(&format!("name=\"{}\"", source.attribute("name").unwrap_or_default()), &format!("name=\"{id}\""), 1));
            edits.push((binding.range(), format!("<hkparam name=\"variableBindingSet\">{id}</hkparam>")));
        }
    }
    if !added.is_empty() {
        let end = section.range().end - "</hksection>".len();
        edits.push((end..end, added));
    }
    edits
}

/// The length of the vanilla clip a donor graph names, read once per run. An end-relative trigger is clamped to the clip start once the clip is
/// shorter than its offset (`hkbClipGenerator::sortTriggers`), so a short emitted clip exits its state before its own weaponFire key.
fn vanilla_clip_duration(memo: &VanillaClipDurations, target: &Path, graph: &str, animation: &str, donor_folders: &[String]) -> Option<f64> {
    let named = resolve_reference(graph, animation).ok()?;
    let named = match named.rsplit_once('.') {
        Some((stem, _)) => format!("{stem}.hkx"),
        None => named,
    };
    let leaf = named.rsplit('/').next()?.to_string();
    std::iter::once(named.clone())
        .chain(donor_folders.iter().map(|folder| format!("{}/{leaf}", folder.replace('\\', "/"))))
        .find_map(|relative| {
            *memo.lock().ok()?.entry(relative.to_ascii_lowercase()).or_insert_with(|| {
                let xml = havok_native::api::havok_hkx_to_xml(&source_vfs::read(target.join(&relative)).ok()?).ok()?;
                let doc = roxmltree::Document::parse(&xml).ok()?;
                doc.descendants()
                    .find(|node| node.attribute("name") == Some("duration"))
                    .and_then(|node| node.text()?.trim().parse::<f64>().ok())
            })
        })
}

pub(super) fn resolve_reference(path: &str, reference: &str) -> Result<String, ConversionError> {
    let reference = reference.replace('\\', "/");
    if reference.to_ascii_lowercase().starts_with("actors/") {
        return normalize_path(&reference);
    }
    let lower = path.to_ascii_lowercase();
    let actor_end = lower
        .find("/behaviors/")
        .ok_or(ConversionError::InvalidData("weapon graph is outside a Behaviors folder".into()))?;
    normalize_path(&format!("{}/{}", &path[..actor_end], reference))
}

fn normalize_path(path: &str) -> Result<String, ConversionError> {
    let mut parts = Vec::new();
    let normalized = path.replace('\\', "/");
    if Path::new(&normalized).is_absolute() || normalized.contains(':') {
        return Err(ConversionError::InvalidData(format!("invalid mesh-relative graph path: {path}")));
    }
    for part in normalized.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop().ok_or(ConversionError::InvalidData("weapon graph path escapes meshes".into()))?;
            }
            _ => parts.push(part),
        }
    }
    Ok(parts.join("/"))
}

fn replace_reference_filename(reference: &str, custom: &str) -> Result<String, ConversionError> {
    let filename = custom
        .rsplit('/')
        .next()
        .ok_or(ConversionError::Missing("custom graph filename is missing".into()))?;
    let offset = reference.rfind(['/', '\\']).map_or(0, |index| index + 1);
    Ok(format!("{}{filename}", &reference[..offset]))
}

pub(super) fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fire_clip_leaves_its_attack_state_before_the_next_shot_is_allowed() {
        let frame = 1.0 / 30.0;
        let shift = release_shift(&[-0.16, -0.1333], 0.3333, 0.1667);
        assert!((0.3333 - 0.1333 + shift - (0.1667 - frame)).abs() < 1e-9, "release lands one frame before the refire");
        assert_eq!(release_shift(&[-0.2727, -0.1778], 0.4545, 0.3636), 0.0);
        assert!((0.2 - 0.05 + release_shift(&[-0.1, -0.05], 0.2, 0.02)).abs() < 1e-9);
    }

    fn bone_weight_bindings(xml: &str, blender: &str) -> Vec<Option<String>> {
        let doc = roxmltree::Document::parse(xml).unwrap();
        let object = |id: &str| doc.descendants().find(|node| node.attribute("name") == Some(id));
        let param = |node: roxmltree::Node, name: &str| node.children().find(|child| child.attribute("name") == Some(name)).and_then(|child| child.text()).unwrap_or("").to_string();
        let blender = doc.descendants().find(|node| node.attribute("class") == Some("hkbBlenderGenerator") && param(*node, "name") == blender).unwrap();
        param(blender, "children")
            .split_whitespace()
            .map(|child| {
                let set = object(&param(object(child).unwrap(), "variableBindingSet"))?;
                let binding = set.descendants().find(|node| node.attribute("name") == Some("variableIndex"))?;
                binding.text().map(str::to_string)
            })
            .collect()
    }

    fn apply(xml: &str, mut edits: Vec<(std::ops::Range<usize>, String)>) -> String {
        edits.sort_by_key(|(range, _)| std::cmp::Reverse(range.start));
        let mut changed = xml.to_string();
        for (range, replacement) in edits {
            changed.replace_range(range, &replacement);
        }
        changed
    }

    /// FNV in 3P, aimed while moving: a shipped add takes the turn-while-aimed blend's upper-body mask, the walk the lower-body one, each in its own binding set.
    #[test]
    fn a_shipped_sighted_add_drives_the_upper_body_like_the_aimed_turn() {
        let set = |id: &str, index: u32| {
            format!("<hkobject name=\"{id}\" class=\"hkbVariableBindingSet\"><hkparam name=\"bindings\" numelements=\"1\"><hkobject><hkparam name=\"memberPath\">boneWeights</hkparam><hkparam name=\"variableIndex\">{index}</hkparam></hkobject></hkparam></hkobject>")
        };
        let child = |id: &str, set: &str, generator: &str| {
            format!("<hkobject name=\"{id}\" class=\"hkbBlenderGeneratorChild\"><hkparam name=\"variableBindingSet\">{set}</hkparam><hkparam name=\"generator\">{generator}</hkparam><hkparam name=\"boneWeights\">null</hkparam></hkobject>")
        };
        let clip = |id: &str, name: &str, animation: &str| {
            format!("<hkobject name=\"{id}\" class=\"hkbClipGenerator\"><hkparam name=\"name\">{name}</hkparam><hkparam name=\"animationName\">{animation}</hkparam></hkobject>")
        };
        let blender = |id: &str, name: &str, children: &str| {
            format!("<hkobject name=\"{id}\" class=\"hkbBlenderGenerator\"><hkparam name=\"name\">{name}</hkparam><hkparam name=\"children\" numelements=\"2\">{children}</hkparam></hkobject>")
        };
        let xml = [
            "<hkpackfile><hksection name=\"__data__\">".to_string(),
            blender("#0001", "SightedRightTurnUpperLowerBodyBlend", "#0002 #0005"),
            child("#0002", "#0003", "#0004"),
            set("#0003", 8),
            clip("#0004", "SightedUpperBodyPoseRight", r"Animations\SightedUpperBodyPoseRight.hkx"),
            child("#0005", "#0006", "#0099"),
            set("#0006", 7),
            blender("#0010", "CombatWalkSightedStateBlend", "#0011 #0013"),
            child("#0011", "null", "#0012"),
            clip("#0012", "WPNSightedAdd", r"Animations\WPNSightedAdd.hkt"),
            child("#0013", "null", "#0099"),
            "</hksection></hkpackfile>".to_string(),
        ]
        .concat();
        let doc = roxmltree::Document::parse(&xml).unwrap();
        let changed = apply(&xml, bind_sighted_add_to_upper_body(&doc, &xml));
        assert_eq!(bone_weight_bindings(&changed, "CombatWalkSightedStateBlend"), [Some("8".into()), Some("7".into())]);
        assert_eq!(bone_weight_bindings(&changed, "SightedRightTurnUpperLowerBodyBlend"), [Some("8".into()), Some("7".into())]);
        assert!(changed.contains("name=\"#0014\"") && changed.contains("name=\"#0015\""), "its own binding sets: {changed}");
        let without_add = xml.replace("WPNSightedAdd.hkt", "WPNIdleSighted.hkt");
        assert!(bind_sighted_add_to_upper_body(&roxmltree::Document::parse(&without_add).unwrap(), &without_add).is_empty());
    }

    #[test]
    fn actor_relative_graph_resolution_preserves_pov_and_directory_depth() {
        assert_eq!(
            resolve_reference(
                "Actors/Character/_1stPerson/Behaviors/pistol.hkx",
                r"Behaviors\GunBehavior.hkx"
            )
            .unwrap(),
            "Actors/Character/_1stPerson/Behaviors/GunBehavior.hkx"
        );
        assert_eq!(
            resolve_reference(
                "Actors/Character/Behaviors/wrapper.hkx",
                r"Behaviors\WeaponBehavior.hkx"
            )
            .unwrap(),
            "Actors/Character/Behaviors/WeaponBehavior.hkx"
        );
        assert_eq!(
            replace_reference_filename(
                r"Behaviors\GunBehavior.hkx",
                "Actors/Character/_1stPerson/Behaviors/Test_GunBehavior.hkx"
            )
            .unwrap(),
            r"Behaviors\Test_GunBehavior.hkx"
        );
        assert!(normalize_path("../../outside.hkx").is_err());
    }

    fn next_clip_offset(xml: &str, clip: &str) -> Option<f64> {
        let doc = roxmltree::Document::parse(xml).unwrap();
        let names: Vec<_> = doc
            .descendants()
            .find(|node| node.attribute("name") == Some("eventNames"))?
            .children()
            .filter(roxmltree::Node::is_element)
            .map(|node| node.text().unwrap_or(""))
            .collect();
        let generator = doc.descendants().find(|node| {
            node.attribute("class") == Some("hkbClipGenerator")
                && node.children().find(|c| c.attribute("name") == Some("name")).and_then(|c| c.text()) == Some(clip)
        })?;
        let triggers = generator.children().find(|c| c.attribute("name") == Some("triggers"))?.text()?;
        let array = doc.descendants().find(|node| node.attribute("name") == Some(triggers))?;
        array
            .children()
            .filter(|node| node.attribute("name") == Some("triggers"))
            .flat_map(|node| node.children().filter(roxmltree::Node::is_element))
            .find(|trigger| {
                trigger.descendants().find(|n| n.attribute("name") == Some("id")).and_then(|n| n.text()).and_then(|id| id.parse::<usize>().ok()).and_then(|id| names.get(id)) == Some(&"00NextClip")
            })
            .and_then(|trigger| trigger.children().find(|c| c.attribute("name") == Some("localTime"))?.text()?.parse::<f64>().ok())
    }

    /// A sighted clip shorter than the vanilla offset allows must not leave its state before the weaponFire key (clamping at 0 did).
    #[test]
    #[ignore = "requires extracted vanilla FO4 actor behavior graphs"]
    fn short_emitted_fire_clip_scales_end_relative_triggers_after_its_fire_key() {
        let root = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../extracted/fo4/meshes"));
        let donor = "Actors/Character/_1stPerson/Behaviors/pistol_gunwrappingbehavior.hkx";
        let bytes = source_vfs::read(root.join(donor)).unwrap();
        let emitted = "Actors/Character/_1stPerson/Animations/Test/WPNFireSingleSighted.hkx".to_string();
        let durations = HashMap::from([(emitted.clone(), 0.4_f64)]);
        let memo = VanillaClipDurations::default();
        let staged = stage_source_attachment_graphs(
            donor, &bytes, root, "TestSource", &[], std::slice::from_ref(&emitted),
            Some(&TriggerRetime { emitted: &durations, vanilla: &memo, donor_folders: &[], refire: None, reload_capacity: None, aims_from_fire: false }),
        )
        .unwrap();
        let graph = staged.assets.iter().find_map(|(path, bytes)| path.contains("GunBehavior").then_some(bytes)).unwrap();
        let xml = havok_native::api::havok_hkx_to_xml(graph).unwrap();
        let offset = next_clip_offset(&xml, "WPNFireSingleSighted").unwrap();
        let vanilla = memo.lock().unwrap().values().flatten().copied().next().unwrap();
        let fire_time = 0.026667;
        let before = (0.4_f64 - 0.402).max(0.0);
        assert!(before <= fire_time, "the unfixed offset must expose the bug: {before}");
        eprintln!("vanilla clip {vanilla:.3}s; 00NextClip offset {offset:.3} -> exit at {:.3}s, weaponFire at {fire_time}", 0.4 + offset);
        assert!((offset - (-0.402 * 0.4 / vanilla)).abs() < 1e-3, "{offset}");
        assert!(0.4 + offset > fire_time, "exit must follow the fire key");
    }

    /// (state enter/exit notifies, clip triggers) naming weaponDraw or weaponSheathe.
    fn attachment_event_uses(bytes: &[u8]) -> (usize, usize) {
        let xml = havok_native::api::havok_hkx_to_xml(bytes).unwrap();
        let doc = roxmltree::Document::parse(&xml).unwrap();
        let names: Vec<_> = doc
            .descendants()
            .find(|node| node.attribute("name") == Some("eventNames"))
            .map(|array| array.children().filter(roxmltree::Node::is_element).map(|node| node.text().unwrap_or("")).collect())
            .unwrap_or_default();
        let mut uses = (0, 0);
        for object in doc.descendants().filter(|node| node.has_tag_name("hkobject")) {
            let count = || {
                object
                    .descendants()
                    .filter(|node| node.attribute("name") == Some("id"))
                    .filter_map(|node| node.text()?.parse::<usize>().ok())
                    .filter(|id| matches!(names.get(*id), Some(&"weaponDraw" | &"weaponSheathe")))
                    .count()
            };
            match object.attribute("class") {
                Some("hkbStateMachineEventPropertyArray") => uses.0 += count(),
                Some("hkbClipTriggerArray") => uses.1 += count(),
                _ => {}
            }
        }
        uses
    }

    /// `B21_REPO` = a checkout holding `extracted/fo4`. Shared clones and decoded XML must give what staging each graph alone gives (same graphs, order, bytes, trigger counts).
    #[test]
    #[ignore = "requires extracted vanilla FO4 actor behavior graphs"]
    fn shared_actor_clones_match_staging_each_donor_graph_alone() {
        let root = std::path::PathBuf::from(std::env::var("B21_REPO").unwrap()).join("extracted/fo4/meshes");
        let events = [
            "weaponDraw",
            "weaponSheathe",
            super::super::weapon_events::SOURCE_SPIN_START_EVENT,
            super::super::weapon_events::SOURCE_SPIN_STOP_EVENT,
        ];
        let donor_xml = DonorGraphXml::default();
        let mut reused = 0;
        for (actor, donors) in [
            ("Actors/Character", &["WeaponBehavior", "RightArmInjuredWeaponWrappingBehavior", "LeftArmInjuredWeaponWrappingBehavior"][..]),
            ("Actors/Character/_1stPerson", &["pistol_gunwrappingbehavior", "BigGuns_GunWrappingBehavior"][..]),
        ] {
            let clips = ["WPNChargeUp", "WPNChargeDown", "WPNFireAutoReady", "WPNFireSingleSighted"]
                .map(|clip| format!("{actor}/Animations/Test/{clip}.hkx"));
            let durations = HashMap::from([(clips[3].clone(), 0.4_f64)]);
            let vanilla = VanillaClipDurations::default();
            let retime = TriggerRetime { emitted: &durations, vanilla: &vanilla, donor_folders: &[], refire: None, reload_capacity: None, aims_from_fire: false };
            let mut clones = ActorGraphClones::default();
            for donor in donors.iter().chain(donors) {
                let donor = format!("{actor}/Behaviors/{donor}.hkx");
                let bytes = source_vfs::read(root.join(&donor)).unwrap();
                let alone = stage_source_attachment_graphs(&donor, &bytes, &root, "Test", &events, &clips, Some(&retime)).unwrap();
                let known = clones.0.len();
                let shared =
                    stage_actor_attachment_graphs(&donor, &bytes, &root, "Test", &events, &clips, Some(&retime), &donor_xml, &mut clones)
                        .unwrap();
                reused += shared.assets.len() - (clones.0.len() - known);
                assert_eq!(alone.wrapper_path, shared.wrapper_path);
                assert_eq!(
                    (alone.removed_draw_triggers, alone.removed_sheathe_triggers),
                    (shared.removed_draw_triggers, shared.removed_sheathe_triggers),
                    "{donor}"
                );
                assert!(alone.assets == shared.assets, "{donor}: shared clones changed the staged graphs");
            }
        }
        assert!(reused > 5, "the donor graphs must share clones for this to test anything: {reused}");
    }

    #[test]
    #[ignore = "requires extracted vanilla FO4 actor behavior graphs"]
    fn real_actor_graphs_preserve_references_and_remove_only_source_attachment_events() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../extracted/fo4/meshes");
        for donor in [
            "Actors/Character/Behaviors/WeaponBehavior.hkx",
            "Actors/Character/_1stPerson/Behaviors/pistol_gunwrappingbehavior.hkx",
            "Actors/Character/_1stPerson/Behaviors/BigGuns_GunWrappingBehavior.hkx",
        ] {
            let bytes = source_vfs::read(root.join(donor)).unwrap();
            let staged = stage_source_attachment_graphs(
                donor,
                &bytes,
                &root,
                "TestSource",
                &[
                    "weaponDraw",
                    "weaponSheathe",
                    super::super::weapon_events::SOURCE_SPIN_START_EVENT,
                    super::super::weapon_events::SOURCE_SPIN_STOP_EVENT,
                ],
                &[
                    "Actors/Character/Animations/Test/WPNChargeUp.hkx".into(),
                    "Actors/Character/Animations/Test/WPNChargeDown.hkx".into(),
                    "Actors/Character/Animations/Test/WPNFireAutoReady.hkx".into(),
                    "Actors/Character/Animations/Test/WPNIdleReady.hkx".into(),
                    "Actors/Character/Animations/Test/DirectAt_CapturePose_ReadyState.hkx".into(),
                ],
                Some(&TriggerRetime {
                    emitted: &HashMap::new(),
                    vanilla: &VanillaClipDurations::default(),
                    donor_folders: &[],
                    refire: None,
                    reload_capacity: None,
                    aims_from_fire: true,
                }),
            )
            .unwrap();
            assert!(staged.removed_draw_triggers > 0);
            if donor.ends_with("/WeaponBehavior.hkx") {
                let (_, bytes) = staged.assets.iter().find(|(path, _)| path == &staged.wrapper_path).unwrap();
                let xml = havok_native::api::havok_hkx_to_xml(bytes).unwrap();
                assert_eq!(xml.matches(r"Animations\DirectAt_CapturePose_ReadyState.hkx").count(), 1, "the aim reference plays its own clip");
                assert!(xml.contains(r"Animations\WPNIdleReady.hkx"), "the idle stays the idle");
                let doc = roxmltree::Document::parse(&xml).unwrap();
                let object = |name: &str| {
                    doc.descendants()
                        .filter(|node| matches!(node.attribute("class"), Some("hkbStateMachineStateInfo" | "BSDirectAtModifier")))
                        .find(|node| text(*node, "name") == Some(name))
                        .unwrap()
                };
                assert_eq!(text(object("WeaponAssemblyBlend"), "generator"), text(object("WeaponAssemblyPartialBlend"), "generator"), "our clips hold the gun");
                let played_by = |name: &str| text(object(name), "generator").and_then(|id| doc.descendants().find(|node| node.attribute("name") == Some(id))).unwrap();
                assert_eq!(text(played_by("RifleStumble"), "name"), Some("WeaponAssemblyBlend"), "FO4's stumble keeps FO4's hold");
                assert_ne!(text(played_by("DefaultFireAuto"), "name"), Some("WeaponAssemblyBlend"), "our shot keeps ours");
                assert_eq!(text(object("RifleReady_DirectAt"), "useCurrentSourceBonePoseEventId"), Some("-1"), "the low carry never becomes the reference");
                let entered = text(object("ReadyState"), "enterNotifyEvents").unwrap();
                let events = doc.descendants().find(|node| node.attribute("name") == Some(entered)).and_then(|node| param(node, "events")).unwrap();
                assert_eq!(events.attribute("numelements"), Some("2"), "drawing the gun captures the reference");
            }
            assert!(
                staged
                    .assets
                    .iter()
                    .any(|(path, _)| path == &staged.wrapper_path)
            );
            assert!(
                staged
                    .assets
                    .iter()
                    .all(|(path, _)| path.to_ascii_lowercase().contains("wrapping"))
            );
            assert_eq!(source_vfs::read(root.join(donor)).unwrap(), bytes);
            for (path, bytes) in &staged.assets {
                let xml = havok_native::api::havok_hkx_to_xml(bytes).unwrap();
                let doc = roxmltree::Document::parse(&xml).unwrap();
                let names: Vec<_> = doc
                    .descendants()
                    .find(|node| node.attribute("name") == Some("eventNames"))
                    .unwrap()
                    .children()
                    .filter(roxmltree::Node::is_element)
                    .map(|node| node.text().unwrap())
                    .collect();
                assert!(names.contains(&super::super::weapon_events::SOURCE_SPIN_START_EVENT));
                assert!(names.contains(&super::super::weapon_events::SOURCE_SPIN_STOP_EVENT));
                let infos = doc
                    .descendants()
                    .find(|node| node.attribute("name") == Some("eventInfos"))
                    .unwrap()
                    .children()
                    .filter(roxmltree::Node::is_element)
                    .count();
                assert_eq!(names.len(), infos);
                let graph_name = doc
                    .descendants()
                    .filter(|node| node.attribute("class") == Some("hkbBehaviorGraph"))
                    .find_map(|graph| graph.children().find(|node| node.attribute("name") == Some("name")))
                    .and_then(|node| node.text())
                    .unwrap();
                let stem = Path::new(path).file_stem().unwrap().to_str().unwrap();
                assert_eq!(graph_name, format!("{stem}.hkb"));
                for animation in doc
                    .descendants()
                    .filter(|node| node.attribute("name") == Some("animationName"))
                {
                    let name = animation.text().unwrap();
                    if ["WPNChargeUp", "WPNChargeDown", "WPNFireAutoReady"]
                        .iter()
                        .any(|stem| {
                            name.rsplit(['/', '\\']).next() == Some(format!("{stem}.hkt").as_str())
                        })
                    {
                        panic!("emitted alias still references obsolete extension: {name}");
                    }
                }
                for generator in doc
                    .descendants()
                    .filter(|node| node.attribute("class") == Some("hkbClipGenerator"))
                {
                    let animation = generator
                        .children()
                        .find(|node| node.attribute("name") == Some("animationName"))
                        .and_then(|node| node.text())
                        .unwrap_or("");
                    if !animation.contains("WPNChargeUp") && !animation.contains("WPNChargeDown") {
                        continue;
                    }
                    let triggers = generator
                        .children()
                        .find(|node| node.attribute("name") == Some("triggers"))
                        .and_then(|node| node.text())
                        .unwrap_or("");
                    let Some(array) = doc
                        .descendants()
                        .find(|node| node.attribute("name") == Some(triggers))
                    else {
                        continue;
                    };
                    for trigger in array
                        .children()
                        .filter(|node| node.attribute("name") == Some("triggers"))
                        .flat_map(|node| node.children().filter(roxmltree::Node::is_element))
                    {
                        let id = trigger
                            .descendants()
                            .find(|node| node.attribute("name") == Some("id"))
                            .and_then(|node| node.text())
                            .and_then(|id| id.parse::<usize>().ok());
                        if id.and_then(|id| names.get(id)).is_some_and(|name| {
                            matches!(
                                *name,
                                "attackStartAuto"
                                    | "triggerEnd"
                                    | "00NextClip"
                                    | "vatsSpinningStart"
                            )
                        }) {
                            let parameter = |name| {
                                trigger
                                    .children()
                                    .find(|node| node.attribute("name") == Some(name))
                                    .and_then(|node| node.text())
                                    .unwrap()
                            };
                            assert_eq!(parameter("relativeToEndOfClip"), "1");
                            assert!(
                                (parameter("localTime").parse::<f64>().unwrap() + 0.00001).abs()
                                    < 1e-7
                            );
                        }
                    }
                }
                for reference in doc
                    .descendants()
                    .filter(|node| node.attribute("name") == Some("behaviorName"))
                {
                    let resolved = resolve_reference(path, reference.text().unwrap()).unwrap();
                    assert!(
                        staged
                            .assets
                            .iter()
                            .any(|(path, _)| path.eq_ignore_ascii_case(&resolved)),
                        "{resolved}"
                    );
                }
            }
            let mut state_notifies = 0;
            for (path, bytes) in &staged.assets {
                let (state, clip) = attachment_event_uses(bytes);
                let file = Path::new(path).file_name().unwrap().to_str().unwrap();
                let source = file.strip_prefix("TestSource_").unwrap().trim_start_matches("Wrapping_");
                let vanilla = source_vfs::read(root.join(Path::new(path).with_file_name(source))).unwrap();
                assert_eq!(clip, 0, "{path}");
                assert_eq!(state, attachment_event_uses(&vanilla).0, "{path}");
                state_notifies += state;
            }
            assert!(state_notifies > 0, "{donor}: no state weaponDraw/weaponSheathe backstop");
            eprintln!(
                "{donor}: {} cloned graphs, removed draw {}, sheathe {}",
                staged.assets.len(),
                staged.removed_draw_triggers,
                staged.removed_sheathe_triggers
            );
        }
    }
}
