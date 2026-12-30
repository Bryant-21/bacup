//! Skyrim dual wielding and spellcasting on FO4 humans: states in mod-owned clones of the human MeleeBehavior graphs, selected by additive RACE
//! subgraph blocks through actor keywords Northern Fables toggles (`B21_AB_DW_DualWieldActive`, `B21_AB_MAG_LeftHand`/`RightHand`).
//! Events sent: `B21DW_{Attack,Power}{Right,Left,Dual}` (right goes to FO4's attack states) and, per hand H, `B21MAG_{Charge,Ready,Release,Concentration,Stop}{H}`.
//! Pre-clips start with `BeginCastLeft/Right`; pre-clips and releases end with `B21MAG_NextClip`. FO4 resolves a subgraph's events by name in the root
//! graph's table, so an event only a clone declares is never delivered until Northern Fables adds it at load (`GraphEvents/Skyrim.esm.json`).

use conv_core::error::ConversionError;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

use super::super::AnimationEvent;
use super::super::weapon_retarget::Rigid;
use super::melee::{
    LEFT_WEAPON, MeleeProfile, RIGHT_WEAPON, SKYRIM_WEAPON_BASIS, actor_root, decode_reference_clip, encode_clip, load_rig, merge_events,
    read, source_clip, source_trigger_index, vanilla_clip,
};

pub(crate) const NEXT_CLIP: &str = "B21MAG_NextClip";
/// Game units the first-person casting clips sit their shoulders lower (`melee::lower_shoulders`): a cast holds the arm straight out, which shows FO4's open arm end.
const CAST_SHOULDER_DROP: f32 = 8.0;
pub(crate) const MAGIC_VARIANTS: [&str; 3] = ["Left", "Right", "Dual"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    DualWield,
    Magic,
    Staff,
}

struct Spec {
    stem: String,
    source: String,
    /// FO4 vanilla clip (3P, 1P) whose annotations fill what Skyrim lacks.
    reference: Option<(&'static str, &'static str)>,
    begin: Vec<&'static str>,
    next: bool,
}

fn spec(stem: &str, source: &str, reference: Option<(&'static str, &'static str)>) -> Spec {
    Spec { stem: stem.into(), source: source.into(), reference, begin: Vec::new(), next: false }
}

const ATTACK: Option<(&str, &str)> = Some(("AttackStandingA", "AttackA"));
const POWER: Option<(&str, &str)> = Some(("AttackStandingPower", "AttackPowerStanding"));

/// One hand's casting clips in state order: (stem, starts the cast, ends on `NEXT_CLIP`).
const CASTING: [(&str, bool, bool); 6] = [
    ("PreCharge", true, true),
    ("ChargeLoop", false, false),
    ("ReadyLoop", false, false),
    ("Release", false, true),
    ("PreConcentration", true, true),
    ("Concentration", false, false),
];

fn casting_specs<'a>(hand: &'a str, begin: &'static str, sources: [String; 6]) -> impl Iterator<Item = Spec> + 'a {
    CASTING.into_iter().zip(sources).map(move |((stem, begins, next), source)| Spec {
        stem: format!("MAG_{stem}{hand}"),
        source,
        reference: None,
        begin: if begins { vec![begin] } else { Vec::new() },
        next,
    })
}

fn specs(kind: Kind) -> Vec<Spec> {
    match kind {
        // Skyrim's LeftHandAttack state plays DW1HM1HM_AttackRight; attackStartDualWield plays DW1HM1HM_PowerAttack.
        Kind::DualWield => vec![
            spec("DW_Idle", "dw1hm1hmidle", Some(("Idle", "Idle"))),
            spec("DW_AttackLeft", "dw1hm1hm_attackright", ATTACK),
            spec("DW_PowerLeft", "dw_attackpowerstab", POWER),
            spec("DW_AttackDual", "dw1hm1hm_powerattack", ATTACK),
            spec("DW_PowerDual", "dw1hm1hm_specialattackpower", POWER),
            spec("DW_PowerDualDagger", "dw_attackpowerknifeslashcombo", POWER),
        ],
        Kind::Magic => {
            let mut out = vec![
                spec("MAG_IdleLeft", "mlh_idle", Some(("Idle", "Idle"))),
                spec("MAG_IdleRight", "mrh_idle", Some(("Idle", "Idle"))),
                spec("MAG_IdleDual", "dualmagic_idle", Some(("Idle", "Idle"))),
                spec("MAG_EquipLeft", "mlh_equip", Some(("Equip", "Equip"))),
                spec("MAG_EquipRight", "mrh_equip", Some(("Equip", "Equip"))),
                spec("MAG_EquipDual", "mrh_and_mlh_equip", Some(("Equip", "Equip"))),
                spec("MAG_UnEquipLeft", "mlh_unequip", Some(("UnEquip", "UnEquip"))),
                spec("MAG_UnEquipRight", "mrh_unequip", Some(("UnEquip", "UnEquip"))),
                spec("MAG_UnEquipDual", "mrh_and_mlh_unequip", Some(("UnEquip", "UnEquip"))),
            ];
            for (hand, prefix, begin) in [("Left", "mlh", "BeginCastLeft"), ("Right", "mrh", "BeginCastRight")] {
                let sources = ["precharge", "chargeloop", "readyloop", "release", "preaimedcon", "aimedconcentration"]
                    .map(|source| format!("{prefix}_{source}"));
                out.extend(casting_specs(hand, begin, sources));
            }
            let dual = |stem: &str, source: &str, begins: bool, next: bool| Spec {
                stem: format!("MAG_{stem}Dual"),
                source: source.into(),
                reference: None,
                begin: if begins { vec!["BeginCastLeft", "BeginCastRight"] } else { Vec::new() },
                next,
            };
            out.push(dual("PreCharge", "dmagpreaimconcharge", true, true));
            out.push(dual("ChargeLoop", "dmagaimconcharge", false, false));
            out.push(dual("Release", "dmagaimrelease", false, true));
            out.push(dual("PreConcentration", "dmagpreaimcon", true, true));
            out.push(dual("Concentration", "dmagaimconloop", false, false));
            out
        }
        Kind::Staff => {
            let sources = ["precharge", "chargeloop", "readyloop", "release", "preaimcon", "aimconloop"]
                .map(|source| format!("stfmagicright_{source}"));
            casting_specs("Right", "BeginCastRight", sources).collect()
        }
    }
}

/// Annotation events the converted clips may carry on top of the donor graph's own.
fn extra_events(kind: Kind) -> &'static [&'static str] {
    match kind {
        Kind::DualWield => &["weaponLeftSwing"],
        Kind::Magic | Kind::Staff => {
            &["MLh_SpellFire_Event", "MRh_SpellFire_Event", "BeginCastLeft", "BeginCastRight", NEXT_CLIP]
        }
    }
}

pub(crate) struct StagedClips {
    pub folder: String,
    pub clips: Vec<String>,
    pub receipts: Vec<serde_json::Value>,
    /// weaponDraw/weaponSheathe the clips carry; the cloned graphs drop their own copies.
    pub attachment_events: Vec<String>,
}

pub(crate) fn clip_folder(kind: Kind, first: bool, prefix: &str) -> String {
    match kind {
        Kind::DualWield => format!("{}/Animations/{prefix}_Weapons/DualWield", actor_root(first)),
        Kind::Magic => format!("{}/Animations/{prefix}_Magic", actor_root(first)),
        // Beside the Staff set's own clips, so its block's folder resolves them.
        Kind::Staff => format!("{}/Animations/{prefix}_Weapons/Staff", actor_root(first)),
    }
}

/// Converts the dual-wield, magic or staff-cast clips of one perspective through the shared weapon pipeline. Dual-wield clips place Weapon from Skyrim's
/// Weapon and WeaponLeft from its Shield, keyed relative to the one-handed sets' `grip`; staff casts place Weapon relative to the Staff set's `grip`.
pub(crate) fn stage_clips(
    kind: Kind,
    first: bool,
    prefix: &str,
    source_meshes: &Path,
    target_meshes: &Path,
    graph_events: &HashSet<String>,
    grip: Option<&Rigid>,
) -> Result<(StagedClips, Vec<(String, Vec<u8>)>), ConversionError> {
    let behaviors: &[&str] = match kind {
        Kind::DualWield => &["1hm_behavior.hkx"],
        Kind::Magic | Kind::Staff => &["magicbehavior.hkx"],
    };
    let triggers = source_trigger_index(source_meshes, first, behaviors)?;
    let (reference_profile, skyrim_idle) = match kind {
        Kind::DualWield => (super::melee::melee_profile(1).expect("1HSword profile"), "1hm_idle"),
        Kind::Magic => (MeleeProfile { key: "Magic", family: "", equip: "", fo4_chain: &["H2H"] }, "h2h_idle"),
        Kind::Staff => (super::melee::melee_profile(8).expect("Staff profile"), "staffright_idle"),
    };
    let fo4_idle = vanilla_clip(target_meshes, &reference_profile, first, "Idle")
        .ok_or(ConversionError::Missing("FO4 hand-state idle".into()))?;
    let mut rig = load_rig(source_meshes, target_meshes, first, skyrim_idle, &fo4_idle)?;
    let weapons: &[([&str; 4], [f32; 4])] = match kind {
        Kind::DualWield => {
            rig.map.insert(LEFT_WEAPON[0].into(), LEFT_WEAPON[1].into());
            &[(RIGHT_WEAPON, SKYRIM_WEAPON_BASIS), (LEFT_WEAPON, SKYRIM_WEAPON_BASIS)]
        }
        Kind::Magic => &[],
        Kind::Staff => &[(RIGHT_WEAPON, SKYRIM_WEAPON_BASIS)],
    };
    // FO4's 3P camera rides the Camera bone (melee::copy_camera): without its track the camera sits in the head.
    let idle_camera = (!first)
        .then(|| read(&fo4_idle).and_then(|bytes| decode_reference_clip(&bytes, &rig.skeletons.target_record)))
        .transpose()?;
    let decode_source = |path: &Path| super::decode_actor_clip(&super::unpack(&read(path)?)?, &rig.skeletons.source_record);
    let mut allowed = graph_events.clone();
    allowed.extend(extra_events(kind).iter().map(|event| event.to_string()));
    let folder = clip_folder(kind, first, prefix);
    let (mut clips, mut receipts, mut assets, mut attachment_events) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for spec in specs(kind) {
        let Some((leaf, path)) = source_clip(source_meshes, &reference_profile, first, &[spec.source.as_str()]) else {
            return Err(ConversionError::Missing(format!("Skyrim clip {} for {}", spec.source, spec.stem)));
        };
        let source = decode_source(&path)?;
        let mut vanilla = spec
            .reference
            .map(|(third, first_stem)| if first { first_stem } else { third })
            .and_then(|stem| vanilla_clip(target_meshes, &reference_profile, first, stem))
            .map(|path| read(&path).and_then(|bytes| decode_reference_clip(&bytes, &rig.skeletons.target_record)))
            .transpose()?;
        if kind == Kind::DualWield
            && let Some(vanilla) = vanilla.as_mut()
        {
            // FO4's right-hand swing cue must not be grafted onto a left or dual swing; Skyrim's own cues stay.
            vanilla.events.retain(|event| event.text != "weaponSwing");
        }
        let (mut events, dropped) = merge_events(&source, triggers.get(&leaf), vanilla.as_ref(), &allowed);
        for begin in &spec.begin {
            events.insert(0, AnimationEvent { time: 0.0, source_time: 0.0, text: (*begin).into() });
        }
        if spec.next {
            let time = (source.duration - 1.0 / 30.0).max(0.0);
            events.push(AnimationEvent { time, source_time: time, text: NEXT_CLIP.into() });
        }
        let output = format!("{folder}/{}.hkx", spec.stem);
        let shoulder_drop = if first && kind == Kind::Magic { CAST_SHOULDER_DROP } else { 0.0 };
        let camera = vanilla.as_ref().or(idle_camera.as_ref()).filter(|_| !first);
        let (bytes, clip) = encode_clip(&rig, &source, events, weapons, None, grip, camera, shoulder_drop, &output)?;
        for event in &clip.events {
            if matches!(event.text.as_str(), "weaponDraw" | "weaponSheathe") && !attachment_events.contains(&event.text) {
                attachment_events.push(event.text.clone());
            }
        }
        receipts.push(serde_json::json!({
            "stem": spec.stem, "source": format!("{}/Animations/{leaf}", actor_root(first)), "output": output,
            "duration": clip.duration,
            "events": clip.events.iter().map(|event| format!("{:.3}:{}", event.time, event.text)).collect::<Vec<_>>(),
            "dropped_source_events": dropped,
        }));
        clips.push(output.clone());
        assets.push((output, bytes));
    }
    Ok((StagedClips { folder, clips, receipts, attachment_events }, assets))
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum Target {
    Existing(i32),
    New(usize),
}

pub(crate) struct NewState {
    pub name: String,
    pub clip: String,
    pub looping: bool,
    pub exits: Vec<(String, Target)>,
}

pub(crate) struct Surgery {
    /// Clip stem -> clip stem: every clip generator playing the first plays the second.
    pub renames: Vec<(&'static str, String)>,
    /// Events the renamed clips no longer send. With any, those clips loop until the graph is told to leave them.
    pub held: Vec<&'static str>,
    /// Annotation events the graph must know so the clips' cues are raised.
    pub events: Vec<String>,
    pub states: Vec<NewState>,
    pub wildcards: Vec<(String, Target)>,
}

/// Attack state machine, its ready state, and FO4's right standing attack / power attack states, per perspective.
fn anchors(first: bool) -> (&'static str, i32, i32, i32) {
    if first { ("Melee_IdleLoc_SM", 0, 37, 34) } else { ("MeleeBaseStateMachine", 0, 50, 26) }
}

pub(crate) fn dual_wield_surgery(first: bool, dagger: bool) -> Surgery {
    let (_, _, right, power) = anchors(first);
    let attack = |name: &str, clip: &str| NewState {
        name: name.into(),
        clip: clip.into(),
        looping: false,
        exits: vec![("attackStop".into(), Target::Existing(0))],
    };
    Surgery {
        renames: vec![("Idle", "DW_Idle".into())],
        held: Vec::new(),
        events: vec!["weaponLeftSwing".into()],
        states: vec![
            attack("B21DW_AttackLeft", "DW_AttackLeft"),
            attack("B21DW_PowerLeft", "DW_PowerLeft"),
            attack("B21DW_AttackDual", "DW_AttackDual"),
            attack("B21DW_PowerDual", if dagger { "DW_PowerDualDagger" } else { "DW_PowerDual" }),
        ],
        wildcards: vec![
            ("B21DW_AttackLeft".into(), Target::New(0)),
            ("B21DW_PowerLeft".into(), Target::New(1)),
            ("B21DW_AttackDual".into(), Target::New(2)),
            ("B21DW_PowerDual".into(), Target::New(3)),
            ("B21DW_AttackRight".into(), Target::Existing(right)),
            ("B21DW_PowerRight".into(), Target::Existing(power)),
        ],
    }
}

/// `variant` is the hand set the graph is selected for (Left, Right, Dual); it picks the idle and equip clips, and every variant carries both hands' casting states and the dual cast.
pub(crate) fn magic_surgery(variant: &str) -> Surgery {
    Surgery {
        renames: vec![
            ("Idle", format!("MAG_Idle{variant}")),
            ("Equip", format!("MAG_Equip{variant}")),
            ("EquipFast", format!("MAG_Equip{variant}")),
            ("UnEquip", format!("MAG_UnEquip{variant}")),
        ],
        held: Vec::new(),
        ..casting_surgery(&MAGIC_VARIANTS)
    }
}

/// The casting states of `hands` (each Left, Right or Dual), their wildcards and the events their clips raise.
pub(crate) fn casting_surgery(hands: &[&str]) -> Surgery {
    let mut states = Vec::new();
    let mut wildcards = Vec::new();
    for &hand in hands {
        let base = states.len();
        let state = |name: &str, looping: bool, exits: Vec<(String, Target)>| NewState {
            name: format!("B21MAG_{name}{hand}"),
            clip: format!("MAG_{name}{hand}"),
            looping,
            exits,
        };
        // Stop is a per-state exit, not a wildcard: NF sends it as soon as a cast releases, and the release clip must
        // play out to B21MAG_NextClip instead of being cut.
        let stop = (format!("B21MAG_Stop{hand}"), Target::Existing(0));
        let next = |target| vec![(NEXT_CLIP.to_string(), target), stop.clone()];
        let dual = hand == "Dual";
        states.push(state("PreCharge", false, next(Target::New(base + 1))));
        states.push(state("ChargeLoop", true, vec![stop.clone()]));
        let ready = if dual {
            base + 1
        } else {
            states.push(state("ReadyLoop", true, vec![stop.clone()]));
            base + 2
        };
        let release = states.len();
        states.push(state("Release", false, vec![(NEXT_CLIP.to_string(), Target::Existing(0))]));
        states.push(state("PreConcentration", false, next(Target::New(release + 2))));
        states.push(state("Concentration", true, vec![stop.clone()]));
        for (event, target) in [
            ("Charge", Target::New(base)),
            ("Ready", Target::New(ready)),
            ("Release", Target::New(release)),
            ("Concentration", Target::New(release + 1)),
        ] {
            wildcards.push((format!("B21MAG_{event}{hand}"), target));
        }
    }
    Surgery {
        renames: Vec::new(),
        held: Vec::new(),
        events: extra_events(Kind::Magic).iter().map(|event| event.to_string()).collect(),
        states,
        wildcards,
    }
}

fn field(name: &str, value: &str) -> String {
    format!("<hkparam name=\"{name}\">{value}</hkparam>")
}

/// A state machine transition row. FO4 only takes a wildcard row that says it is one: every vanilla row of a
/// wildcard array has FLAG_IS_LOCAL_WILDCARD, and a row without it never fires.
fn transition(effect: &str, event: usize, state: i32, wildcard: bool) -> String {
    let interval = format!(
        "<hkobject>{}{}{}{}</hkobject>",
        field("enterEventId", "-1"),
        field("exitEventId", "-1"),
        field("enterTime", "0.000000"),
        field("exitTime", "0.000000")
    );
    format!(
        "<hkobject><hkparam name=\"triggerInterval\">{interval}</hkparam><hkparam name=\"initiateInterval\">{interval}</hkparam>{}{}{}{}{}{}{}{}</hkobject>",
        field("transition", effect),
        field("condition", "null"),
        field("eventId", &event.to_string()),
        field("toStateId", &state.to_string()),
        field("fromNestedStateId", "0"),
        field("toNestedStateId", "0"),
        field("priority", "0"),
        field("flags", if wildcard { "FLAG_IS_LOCAL_WILDCARD" } else { "0" })
    )
}

pub(crate) fn add_states(xml: &str, first: bool, surgery: &Surgery) -> Result<String, ConversionError> {
    let doc = roxmltree::Document::parse(xml).map_err(ConversionError::external)?;
    let named = |name: &str| {
        doc.descendants()
            .find(|node| node.attribute("name") == Some(name))
            .ok_or_else(|| ConversionError::InvalidData(format!("melee graph has no {name}")))
    };
    fn param<'a, 'i>(node: roxmltree::Node<'a, 'i>, name: &str) -> Option<roxmltree::Node<'a, 'i>> {
        node.children().find(|child| child.attribute("name") == Some(name))
    }
    fn text(node: roxmltree::Node<'_, '_>, name: &str) -> String {
        param(node, name).and_then(|child| child.text()).unwrap_or("").trim().to_string()
    }
    let mut edits: Vec<(std::ops::Range<usize>, String)> = Vec::new();

    let names_node = named("eventNames")?;
    let infos_node = named("eventInfos")?;
    let mut names: Vec<String> =
        names_node.children().filter(roxmltree::Node::is_element).map(|node| node.text().unwrap_or("").to_string()).collect();
    let original = names.len();
    let wanted = surgery
        .events
        .iter()
        .chain(surgery.wildcards.iter().map(|(event, _)| event))
        .chain(surgery.states.iter().flat_map(|state| state.exits.iter().map(|(event, _)| event)));
    for event in wanted {
        if !names.contains(event) {
            names.push(event.clone());
        }
    }
    if names.len() > original {
        let added = names.len() - original;
        let strings: String = names.iter().map(|name| format!("<hkcstring>{name}</hkcstring>")).collect();
        edits.push((names_node.range(), format!("<hkparam name=\"eventNames\" numelements=\"{}\">{strings}</hkparam>", names.len())));
        let infos = &xml[infos_node.range()];
        let close = infos.rfind("</hkparam>").ok_or(ConversionError::InvalidData("eventInfos is not closed".into()))?;
        let open = infos.find('>').unwrap_or(0) + 1;
        edits.push((
            infos_node.range(),
            format!(
                "<hkparam name=\"eventInfos\" numelements=\"{}\">{}{}</hkparam>",
                names.len(),
                &infos[open..close],
                "<hkobject><hkparam name=\"flags\">0</hkparam></hkobject>".repeat(added)
            ),
        ));
    }
    let event_id = |event: &str| names.iter().position(|name| name == event).expect("event registered above");

    let mut renamed = 0;
    let mut held_triggers = std::collections::BTreeSet::new();
    for animation in doc.descendants().filter(|node| node.attribute("name") == Some("animationName")) {
        let Some(name) = animation.text() else { continue };
        let start = name.rfind(['/', '\\']).map_or(0, |index| index + 1);
        let stem = name[start..].rsplit_once('.').map_or(&name[start..], |(stem, _)| stem);
        if let Some((_, to)) = surgery.renames.iter().find(|(from, _)| from.eq_ignore_ascii_case(stem)) {
            edits.push((animation.range(), field("animationName", &format!("{}{to}.hkx", &name[..start]))));
            renamed += 1;
            if !surgery.held.is_empty() {
                let clip = animation.parent().ok_or(ConversionError::InvalidData("clip has no generator".into()))?;
                let mode = param(clip, "mode").ok_or(ConversionError::InvalidData("clip has no mode".into()))?;
                edits.push((mode.range(), field("mode", "MODE_LOOPING")));
                held_triggers.insert(text(clip, "triggers"));
            }
        }
    }
    if !surgery.renames.is_empty() && renamed == 0 {
        return Err(ConversionError::InvalidData("melee graph plays none of the renamed clips".into()));
    }
    let dropped: Vec<String> = surgery.held.iter().filter_map(|event| names.iter().position(|name| name == event)).map(|id| id.to_string()).collect();
    for id in held_triggers.iter().filter(|id| *id != "null") {
        let rows = param(named(id)?, "triggers").ok_or(ConversionError::InvalidData("clip triggers are absent".into()))?;
        let kept: Vec<_> = rows
            .children()
            .filter(roxmltree::Node::is_element)
            .filter(|row| !row.descendants().any(|node| node.attribute("name") == Some("id") && node.text().is_some_and(|id| dropped.contains(&id.trim().to_string()))))
            .map(|row| &xml[row.range()])
            .collect();
        edits.push((rows.range(), format!("<hkparam name=\"triggers\" numelements=\"{}\">{}</hkparam>", kept.len(), kept.concat())));
    }

    let (machine_name, _, _, _) = anchors(first);
    let machine = doc
        .descendants()
        .find(|node| node.attribute("class") == Some("hkbStateMachine") && text(*node, "name") == machine_name)
        .ok_or_else(|| ConversionError::InvalidData(format!("melee graph has no {machine_name}")))?;
    let objects: HashMap<&str, roxmltree::Node> = doc
        .descendants()
        .filter(|node| node.has_tag_name("hkobject"))
        .filter_map(|node| Some((node.attribute("name")?, node)))
        .collect();
    let states_param = param(machine, "states").ok_or(ConversionError::InvalidData("state machine has no states".into()))?;
    let state_refs: Vec<&str> = states_param.text().unwrap_or("").split_whitespace().collect();
    let state_ids: Vec<i32> = state_refs
        .iter()
        .filter_map(|reference| objects.get(reference))
        .filter_map(|state| text(*state, "stateId").parse().ok())
        .collect();
    let wildcard_ref = text(machine, "wildcardTransitions");
    let wildcard = objects
        .get(wildcard_ref.as_str())
        .ok_or_else(|| ConversionError::InvalidData(format!("{machine_name} has no wildcard transitions")))?;
    let wildcard_array =
        param(*wildcard, "transitions").ok_or(ConversionError::InvalidData("wildcard array has no transitions".into()))?;
    // Reuse the machine's own blend so the new states cross-fade like FO4's.
    let effect = wildcard_array
        .children()
        .find(roxmltree::Node::is_element)
        .map(|first| text(first, "transition"))
        .unwrap_or_else(|| "null".into());
    let first_new = state_ids.iter().copied().max().unwrap_or(0) + 1;
    let resolve = |target: Target| match target {
        Target::Existing(id) if state_ids.contains(&id) => Ok(id),
        Target::Existing(id) => Err(ConversionError::InvalidData(format!("{machine_name} has no state {id}"))),
        Target::New(index) if index < surgery.states.len() => Ok(first_new + index as i32),
        Target::New(index) => Err(ConversionError::InvalidData(format!("no new state {index}"))),
    };
    let mut next_object = objects
        .keys()
        .filter_map(|name| name.strip_prefix('#')?.parse::<usize>().ok())
        .max()
        .unwrap_or(0)
        + 1;
    let mut take = || {
        let id = format!("#{next_object:04}");
        next_object += 1;
        id
    };
    let mut added = String::new();
    let mut new_refs = Vec::new();
    for (index, state) in surgery.states.iter().enumerate() {
        let (info, clip) = (take(), take());
        let transitions = if state.exits.is_empty() {
            "null".to_string()
        } else {
            let id = take();
            let rows = state
                .exits
                .iter()
                .map(|(event, target)| Ok(transition(&effect, event_id(event), resolve(*target)?, false)))
                .collect::<Result<Vec<_>, ConversionError>>()?;
            added.push_str(&format!(
                "<hkobject name=\"{id}\" class=\"hkbStateMachineTransitionInfoArray\" signature=\"0x704a19af\"><hkparam name=\"transitions\" numelements=\"{}\">{}</hkparam></hkobject>",
                rows.len(),
                rows.join("")
            ));
            id
        };
        added.push_str(&format!(
            "<hkobject name=\"{clip}\" class=\"hkbClipGenerator\" signature=\"0x0d4cc9f6\">{}{}{}{}{}{}{}{}{}{}{}{}{}{}{}{}</hkobject>",
            field("variableBindingSet", "null"),
            field("userData", "0"),
            field("name", &state.clip),
            field("animationBundleName", "null"),
            field("animationName", &format!("Animations\\{}.hkx", state.clip)),
            field("triggers", "null"),
            field("userPartitionMask", "0"),
            field("cropStartAmountLocalTime", "0.000000"),
            field("cropEndAmountLocalTime", "0.000000"),
            field("startTime", "0.000000"),
            field("playbackSpeed", "1.000000"),
            field("enforcedDuration", "0.000000"),
            field("userControlledTimeFraction", "0.000000"),
            field("animationBindingIndex", "-1"),
            field("mode", if state.looping { "MODE_LOOPING" } else { "MODE_SINGLE_PLAY" }),
            field("flags", "0"),
        ));
        added.push_str(&format!(
            "<hkobject name=\"{info}\" class=\"hkbStateMachineStateInfo\" signature=\"0x39d76713\">{}<hkparam name=\"listeners\" numelements=\"0\"></hkparam>{}{}{}{}{}{}{}{}</hkobject>",
            field("variableBindingSet", "null"),
            field("enterNotifyEvents", "null"),
            field("exitNotifyEvents", "null"),
            field("transitions", &transitions),
            field("generator", &clip),
            field("name", &state.name),
            field("stateId", &(first_new + index as i32).to_string()),
            field("probability", "1.000000"),
            field("enable", "1"),
        ));
        new_refs.push(info);
    }
    edits.push((
        states_param.range(),
        format!(
            "<hkparam name=\"states\" numelements=\"{}\">{} {}</hkparam>",
            state_refs.len() + new_refs.len(),
            state_refs.join(" "),
            new_refs.join(" ")
        ),
    ));
    let rows = surgery
        .wildcards
        .iter()
        .map(|(event, target)| Ok(transition(&effect, event_id(event), resolve(*target)?, true)))
        .collect::<Result<Vec<_>, ConversionError>>()?;
    let existing = wildcard_array.children().filter(roxmltree::Node::is_element).count();
    let inner: String = wildcard_array.children().filter(roxmltree::Node::is_element).map(|row| &xml[row.range()]).collect();
    edits.push((
        wildcard_array.range(),
        format!("<hkparam name=\"transitions\" numelements=\"{}\">{inner}{}</hkparam>", existing + rows.len(), rows.join("")),
    ));
    let section_end = xml.rfind("</hksection>").ok_or(ConversionError::InvalidData("melee graph has no section".into()))?;
    edits.push((section_end..section_end, added));
    edits.sort_by_key(|(range, _)| std::cmp::Reverse(range.start));
    let mut output = xml.to_string();
    for (range, replacement) in edits {
        output.replace_range(range, &replacement);
    }
    Ok(output)
}

/// Clones each donor graph under `key` (wrappers redirected to the clones, triggers `retime`d to the clips) and
/// adds `surgery` to the cloned MeleeBehavior. Returns donor graph -> cloned graph.
#[allow(clippy::too_many_arguments)]
pub(in crate::phase::animations) fn stage_graphs(
    graphs: &[(String, Vec<u8>)],
    target_meshes: &Path,
    key: &str,
    attachment_events: &[String],
    renamed_clips: &[String],
    first: bool,
    surgery: &Surgery,
    assets: &mut BTreeMap<String, Vec<u8>>,
    retime: Option<&super::super::weapon_actor_graph::TriggerRetime>,
) -> Result<HashMap<String, String>, ConversionError> {
    let mut wrappers = HashMap::new();
    for (graph, bytes) in graphs {
        let cloned = super::super::weapon_actor_graph::stage_source_attachment_graphs(
            graph,
            bytes,
            target_meshes,
            key,
            &attachment_events.iter().map(String::as_str).collect::<Vec<_>>(),
            renamed_clips,
            retime,
        )?;
        let mut surgeries = 0;
        for (path, bytes) in cloned.assets {
            let bytes = if path.to_ascii_lowercase().ends_with("_meleebehavior.hkx") {
                surgeries += 1;
                let packed = havok_native::api::havok_xml_to_hkx(&add_states(&super::unpack(&bytes)?, first, surgery)?)
                    .map_err(ConversionError::external)?;
                havok_native::hkx::HkxFile::read(&packed).map_err(ConversionError::external)?;
                packed
            } else {
                bytes
            };
            super::phase::insert_asset(assets, &path, bytes)?;
        }
        if surgeries != 1 {
            return Err(ConversionError::InvalidData(format!("{graph} does not resolve to one MeleeBehavior ({surgeries})")));
        }
        wrappers.insert(graph.clone(), cloned.wrapper_path);
    }
    Ok(wrappers)
}

pub(crate) fn graph_events(graphs: &[(String, Vec<u8>)]) -> Result<HashSet<String>, ConversionError> {
    let mut events = HashSet::new();
    for (_, bytes) in graphs {
        events.extend(super::melee::graph_event_names(&super::unpack(bytes)?));
    }
    Ok(events)
}

/// The unarmed human MeleeBehavior of one perspective (FO4 HumanRace's unarmed weapon blocks).
pub(crate) fn unarmed_graph(first: bool) -> String {
    format!("{}/Behaviors/MeleeBehavior.hkx", actor_root(first))
}

#[cfg(test)]
mod tests {
    use super::*;

    const GRAPH: &str = r##"<hkpackfile><hksection name="__data__">
<hkobject name="#0001" class="hkbStateMachine"><hkparam name="name">Melee_IdleLoc_SM</hkparam><hkparam name="states" numelements="2">#0002 #0003</hkparam><hkparam name="wildcardTransitions">#0004</hkparam></hkobject>
<hkobject name="#0002" class="hkbStateMachineStateInfo"><hkparam name="name">Ready</hkparam><hkparam name="stateId">0</hkparam></hkobject>
<hkobject name="#0003" class="hkbStateMachineStateInfo"><hkparam name="name">Attack</hkparam><hkparam name="stateId">37</hkparam></hkobject>
<hkobject name="#0004" class="hkbStateMachineTransitionInfoArray"><hkparam name="transitions" numelements="1"><hkobject><hkparam name="transition">#0100</hkparam><hkparam name="eventId">0</hkparam></hkobject></hkparam></hkobject>
<hkobject name="#0005" class="hkbClipGenerator"><hkparam name="animationName">Animations\1HM\Idle.hkt</hkparam></hkobject>
<hkobject name="#0006" class="hkbBehaviorGraphStringData"><hkparam name="eventNames" numelements="2"><hkcstring>attackStop</hkcstring><hkcstring>idle</hkcstring></hkparam></hkobject>
<hkobject name="#0007" class="hkbBehaviorGraphData"><hkparam name="eventInfos" numelements="2"><hkobject><hkparam name="flags">0</hkparam></hkobject><hkobject><hkparam name="flags">0</hkparam></hkobject></hkparam></hkobject>
</hksection></hkpackfile>"##;

    #[test]
    fn a_held_clip_loops_and_keeps_only_its_other_events() {
        let row = |event: usize| format!("<hkobject><hkparam name=\"localTime\">0.667</hkparam><hkparam name=\"event\"><hkobject><hkparam name=\"id\">{event}</hkparam></hkobject></hkparam></hkobject>");
        let graph = GRAPH
            .replace("<hkparam name=\"animationName\">Animations\\1HM\\Idle.hkt</hkparam>", "<hkparam name=\"animationName\">Animations\\1HM\\Block.hkt</hkparam><hkparam name=\"triggers\">#0008</hkparam><hkparam name=\"mode\">MODE_SINGLE_PLAY</hkparam>")
            .replace("</hksection>", &format!("<hkobject name=\"#0008\" class=\"hkbClipTriggerArray\"><hkparam name=\"triggers\" numelements=\"2\">{}{}</hkparam></hkobject></hksection>", row(0), row(1)));
        let surgery = Surgery {
            renames: vec![("Block", "Shield_Block".into())],
            held: vec!["attackStop"],
            events: Vec::new(),
            states: Vec::new(),
            wildcards: Vec::new(),
        };
        let output = add_states(&graph, true, &surgery).unwrap();
        assert!(output.contains("MODE_LOOPING") && !output.contains("MODE_SINGLE_PLAY"));
        assert!(output.contains(&format!("<hkparam name=\"triggers\" numelements=\"1\">{}</hkparam>", row(1))), "{output}");
    }

    #[test]
    fn dual_wield_surgery_adds_states_events_and_wildcards() {
        let surgery = Surgery {
            renames: vec![("Idle", "DW_Idle".into())],
            held: Vec::new(),
            events: vec!["weaponLeftSwing".into()],
            states: vec![NewState {
                name: "B21DW_AttackLeft".into(),
                clip: "DW_AttackLeft".into(),
                looping: false,
                exits: vec![("attackStop".into(), Target::Existing(0))],
            }],
            wildcards: vec![("B21DW_AttackLeft".into(), Target::New(0)), ("B21DW_AttackRight".into(), Target::Existing(37))],
        };
        let out = add_states(GRAPH, true, &surgery).unwrap();
        let doc = roxmltree::Document::parse(&out).unwrap();
        let names: Vec<_> = doc
            .descendants()
            .find(|node| node.attribute("name") == Some("eventNames"))
            .unwrap()
            .children()
            .filter_map(|node| node.text())
            .collect();
        assert_eq!(names, ["attackStop", "idle", "weaponLeftSwing", "B21DW_AttackLeft", "B21DW_AttackRight"]);
        assert!(out.contains(r"Animations\1HM\DW_Idle.hkx"));
        assert!(out.contains(r#"<hkparam name="eventInfos" numelements="5">"#));
        assert!(out.contains(r#"<hkparam name="states" numelements="3">#0002 #0003 #0008</hkparam>"#));
        assert!(out.contains(r#"<hkparam name="stateId">38</hkparam>"#));
        let transitions = |event: usize, state: i32, wildcard: bool| transition("#0100", event, state, wildcard);
        assert!(out.contains(&transitions(0, 0, false)));
        assert!(out.contains(&format!(r#"<hkparam name="transitions" numelements="3">"#)));
        assert!(out.contains(&transitions(3, 38, true)) && out.contains(&transitions(4, 37, true)));
        assert_eq!(out.matches("FLAG_IS_LOCAL_WILDCARD").count(), 2, "the wildcard rows only");
        assert!(add_states(GRAPH, false, &surgery).is_err(), "3P anchors on MeleeBaseStateMachine");
    }

    #[test]
    fn magic_surgery_wires_every_hand_and_resolves() {
        let surgery = magic_surgery("Left");
        assert_eq!(surgery.states.len(), 6 + 6 + 5);
        assert_eq!(surgery.wildcards.len(), 12);
        for state in &surgery.states {
            let stops = state.exits.iter().any(|(event, _)| event.starts_with("B21MAG_Stop"));
            assert_eq!(stops, !state.name.starts_with("B21MAG_Release"), "{}: Stop must not cut a release", state.name);
        }
        let out = add_states(GRAPH, true, &surgery).unwrap();
        assert!(out.contains(r"Animations\1HM\MAG_IdleLeft.hkx"));
        for clip in ["MAG_PreChargeRight", "MAG_ConcentrationDual", "MAG_ReadyLoopLeft"] {
            assert!(out.contains(&format!(r"Animations\{clip}.hkx")), "{clip}");
        }
        assert!(!out.contains("MAG_ReadyLoopDual"));
    }
}
