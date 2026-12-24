//! FO3 `NiControllerSequence` clips to a Havok behavior-graph XML.

use std::fmt::Write as _;
use std::fs;
use std::path::Path;

#[derive(Clone, Debug, PartialEq)]
pub struct ClipSpec {
    pub name: String,
    /// "loop", "clamp" or "reverse".
    pub cycle_type: String,
    pub frequency: f64,
    pub channel_priorities: Vec<i64>,
    pub event_texts: Vec<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum TranslateError {
    #[error("At least one animation clip is required")]
    NoClips,
    #[error("write {path}: {source}")]
    Write { path: String, source: std::io::Error },
}

const CATEGORIES: [&str; 7] = ["idle", "attack", "locomotion", "block", "equip", "aim", "misc"];

/// First match wins; each pattern is a case-insensitive substring.
const CATEGORY_PATTERNS: [(&str, &[&str]); 6] = [
    ("idle", &["idle"]),
    ("attack", &["attack", "power"]),
    ("locomotion", &["walk", "run"]),
    ("block", &["block"]),
    ("equip", &["equip", "holster"]),
    ("aim", &["aim"]),
];

struct Entry<'a> {
    clip: &'a ClipSpec,
    max_priority: i64,
}

type Grouped<'a> = Vec<(&'static str, Vec<Entry<'a>>)>;

fn classify(clip: &ClipSpec) -> (&'static str, i64) {
    let lower = clip.name.to_lowercase();
    let category = CATEGORY_PATTERNS
        .iter()
        .find(|(_, words)| words.iter().any(|w| lower.contains(w)))
        .map_or("misc", |(cat, _)| *cat);
    let max = clip.channel_priorities.iter().copied().fold(0, i64::max);
    (category, if max == 0 { 26 } else { max })
}

fn group_by_category(clips: &[ClipSpec]) -> Grouped<'_> {
    let mut grouped: Grouped<'_> = Vec::new();
    for clip in clips {
        let (category, max_priority) = classify(clip);
        let entry = Entry { clip, max_priority };
        match grouped.iter_mut().find(|(c, _)| *c == category) {
            Some((_, entries)) => entries.push(entry),
            None => grouped.push((category, vec![entry])),
        }
    }
    for (_, entries) in &mut grouped {
        entries.sort_by_key(|e| std::cmp::Reverse(e.max_priority));
    }
    grouped
}

fn entries_of<'a, 'b>(grouped: &'b Grouped<'a>, cat: &str) -> &'b [Entry<'a>] {
    grouped.iter().find(|(c, _)| *c == cat).map_or(&[], |(_, e)| e.as_slice())
}

fn sanitize(name: &str) -> String {
    name.chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' })
        .collect()
}

fn clip_filename(clip: &ClipSpec) -> String {
    format!("{}.hkx", sanitize(&clip.name).to_lowercase())
}

fn playback_mode(clip: &ClipSpec) -> &'static str {
    if clip.cycle_type == "loop" { "MODE_LOOPING" } else { "MODE_SINGLE_PLAY" }
}

fn capitalize(word: &str) -> String {
    let mut chars = word.chars();
    chars
        .next()
        .map_or_else(String::new, |f| f.to_uppercase().chain(chars.flat_map(char::to_lowercase)).collect())
}

fn present_categories(grouped: &Grouped<'_>) -> Vec<&'static str> {
    CATEGORIES.iter().copied().filter(|c| grouped.iter().any(|(g, _)| g == c)).collect()
}

/// Pairwise `<src>To<Dst>` events between present categories, `wildcardToIdle`, then clip-embedded events.
fn transition_events(grouped: &Grouped<'_>) -> Vec<String> {
    let present = present_categories(grouped);
    let mut events: Vec<String> = Vec::new();
    let mut add = |name: String| {
        if !events.contains(&name) {
            events.push(name);
        }
    };
    for src in &present {
        for dst in &present {
            if src != dst {
                add(format!("{src}To{}", capitalize(dst)));
            }
        }
    }
    if present.contains(&"idle") {
        add("wildcardToIdle".into());
    }
    for (_, entries) in grouped {
        for entry in entries {
            for text in &entry.clip.event_texts {
                add(text.clone());
            }
        }
    }
    events
}

struct IdAlloc(usize);

impl IdAlloc {
    fn alloc(&mut self, tag: &str) -> String {
        let name = if tag.is_empty() { format!("obj_{}", self.0) } else { format!("{tag}_{}", self.0) };
        self.0 += 1;
        name
    }
}

fn event_index(events: &[String], name: &str) -> i64 {
    events.iter().position(|e| e == name).map_or(-1, |i| i as i64)
}

/// Python `str(float)`: `{:?}` matches for the magnitudes clip frequencies take.
fn py_float(value: f64) -> String {
    format!("{value:?}")
}

fn clip_generator(entry: &Entry<'_>, obj_name: &str, objects: &mut Vec<String>) {
    let clip = entry.clip;
    objects.push(format!(
        "\n  <!-- Clip: {} (priority={}, cycle={}) -->\n  <hkobject name=\"{obj_name}\" class=\"hkbClipGenerator\" signature=\"0x333b85b9\">\n    <hkparam name=\"animationName\">{}</hkparam>\n    <hkparam name=\"playbackSpeed\">{}</hkparam>\n    <hkparam name=\"mode\">{}</hkparam>\n  </hkobject>",
        clip.name,
        entry.max_priority,
        clip.cycle_type,
        clip_filename(clip),
        py_float(clip.frequency),
        playback_mode(clip),
    ));
}

fn blend_generator(entries: &[Entry<'_>], obj_name: &str, ids: &mut IdAlloc, objects: &mut Vec<String>) {
    let child_names: Vec<String> =
        entries.iter().map(|e| ids.alloc(&format!("blendChild_{}", sanitize(&e.clip.name)))).collect();
    let child_refs = child_names.iter().map(|n| format!("      #{n}")).collect::<Vec<_>>().join("\n");
    objects.push(format!(
        "\n  <!-- Locomotion blend generator ({} clips, priority-ordered) -->\n  <hkobject name=\"{obj_name}\" class=\"hkbBlenderGenerator\" signature=\"0x22df7f\">\n    <hkparam name=\"children\" numelements=\"{}\">\n{child_refs}\n    </hkparam>\n    <hkparam name=\"flags\">0</hkparam>\n  </hkobject>",
        entries.len(),
        entries.len(),
    ));
    for (entry, child) in entries.iter().zip(&child_names) {
        clip_generator(entry, child, objects);
    }
}

fn sub_state_machine(
    entries: &[Entry<'_>],
    obj_name: &str,
    category: &str,
    ids: &mut IdAlloc,
    objects: &mut Vec<String>,
) {
    let mut state_names = Vec::new();
    let mut clip_names = Vec::new();
    for entry in entries {
        let safe = sanitize(&entry.clip.name);
        state_names.push(ids.alloc(&format!("subState_{category}_{safe}")));
        clip_names.push(ids.alloc(&format!("subClip_{category}_{safe}")));
    }
    let refs = state_names.iter().map(|n| format!("      #{n}")).collect::<Vec<_>>().join("\n");
    objects.push(format!(
        "\n  <!-- Sub-state machine for {category} ({} variants) -->\n  <hkobject name=\"{obj_name}\" class=\"hkbStateMachine\" signature=\"0x816c1dcb\">\n    <hkparam name=\"startStateId\">0</hkparam>\n    <hkparam name=\"states\" numelements=\"{}\">\n{refs}\n    </hkparam>\n    <hkparam name=\"wildcardTransitions\">#null</hkparam>\n  </hkobject>",
        entries.len(),
        entries.len(),
    ));
    for (i, entry) in entries.iter().enumerate() {
        objects.push(format!(
            "\n  <hkobject name=\"{}\" class=\"hkbStateMachineStateInfo\" signature=\"0xed7f9d0\">\n    <hkparam name=\"stateId\">{i}</hkparam>\n    <hkparam name=\"name\">{}</hkparam>\n    <hkparam name=\"generator\">#{}</hkparam>\n    <hkparam name=\"transitions\">#null</hkparam>\n  </hkobject>",
            state_names[i],
            sanitize(&entry.clip.name),
            clip_names[i],
        ));
        clip_generator(entry, &clip_names[i], objects);
    }
}

fn data_objects(events: &[String], data_name: &str, str_data_name: &str, objects: &mut Vec<String>) {
    let n = events.len();
    let (infos, names) = if events.is_empty() {
        (
            "    <hkparam name=\"eventInfos\" numelements=\"0\"></hkparam>".to_string(),
            "    <hkparam name=\"eventNames\" numelements=\"0\"></hkparam>".to_string(),
        )
    } else {
        let info_entries = events
            .iter()
            .map(|_| "      <hkobject>\n        <hkparam name=\"flags\">0</hkparam>\n      </hkobject>")
            .collect::<Vec<_>>()
            .join("\n");
        let name_entries =
            events.iter().map(|e| format!("      <hkcstring>{e}</hkcstring>")).collect::<Vec<_>>().join("\n");
        (
            format!("    <hkparam name=\"eventInfos\" numelements=\"{n}\">\n{info_entries}\n    </hkparam>"),
            format!("    <hkparam name=\"eventNames\" numelements=\"{n}\">\n{name_entries}\n    </hkparam>"),
        )
    };
    objects.push(format!(
        "\n  <hkobject name=\"{data_name}\" class=\"hkbBehaviorGraphData\" signature=\"0x95aca5d\">\n    <hkparam name=\"stringData\">#{str_data_name}</hkparam>\n    <hkparam name=\"variableInfos\" numelements=\"0\"></hkparam>\n{infos}\n  </hkobject>"
    ));
    objects.push(format!(
        "\n  <hkobject name=\"{str_data_name}\" class=\"hkbBehaviorGraphStringData\" signature=\"0xc713064e\">\n{names}\n  </hkobject>"
    ));
}

fn build_full_xml(grouped: &Grouped<'_>) -> String {
    let mut ids = IdAlloc(0);
    let mut objects: Vec<String> = Vec::new();
    let events = transition_events(grouped);
    let present = present_categories(grouped);
    let idle_index = present.iter().position(|c| *c == "idle");

    let bg_name = ids.alloc("behaviorGraph");
    let sm_root = ids.alloc("rootSM");
    let data_name = ids.alloc("behaviorData");
    let str_data_name = ids.alloc("stringData");
    objects.push(format!(
        "  <!-- Root behavior graph - translated from FO3 NiControllerManager -->\n  <hkobject name=\"{bg_name}\" class=\"hkbBehaviorGraph\" signature=\"0xb1218f86\">\n    <hkparam name=\"variableMode\">VARIABLE_MODE_CONTINUOUS</hkparam>\n    <hkparam name=\"rootGenerator\">#{sm_root}</hkparam>\n    <hkparam name=\"data\">#{data_name}</hkparam>\n  </hkobject>"
    ));

    let mut state_names = Vec::new();
    let mut gen_names = Vec::new();
    for cat in &present {
        state_names.push(ids.alloc(&format!("catState_{cat}")));
        gen_names.push(ids.alloc(&format!("catGen_{cat}")));
    }
    let state_refs = state_names.iter().map(|n| format!("      #{n}")).collect::<Vec<_>>().join("\n");

    let mut wildcard_ref = "#null".to_string();
    if let Some(idle_state) = idle_index {
        let wildcard_name = ids.alloc("wildcardTrans");
        let idle_event = event_index(&events, "wildcardToIdle");
        wildcard_ref = format!("#{wildcard_name}");
        // Consumes an id that is never used; later object names depend on it.
        ids.alloc("wtInfo");
        objects.push(format!(
            "\n  <!-- Wildcard transition: any state -> idle (default fallback) -->\n  <hkobject name=\"{wildcard_name}\" class=\"hkbStateMachineTransitionInfoArray\" signature=\"0xe397b11e\">\n    <hkparam name=\"transitions\" numelements=\"1\">\n      <hkobject>\n        <hkparam name=\"eventId\">{idle_event}</hkparam>\n        <hkparam name=\"toStateId\">{idle_state}</hkparam>\n        <hkparam name=\"transition\">#null</hkparam>\n        <hkparam name=\"flags\">0</hkparam>\n      </hkobject>\n    </hkparam>\n  </hkobject>"
        ));
    }

    let start_state = idle_index.unwrap_or(0);
    objects.push(format!(
        "\n  <!-- Root state machine - one state per animation category -->\n  <hkobject name=\"{sm_root}\" class=\"hkbStateMachine\" signature=\"0x816c1dcb\">\n    <hkparam name=\"startStateId\">{start_state}</hkparam>\n    <hkparam name=\"states\" numelements=\"{}\">\n{state_refs}\n    </hkparam>\n    <hkparam name=\"wildcardTransitions\">{wildcard_ref}</hkparam>\n  </hkobject>",
        present.len(),
    ));

    for (cat_idx, cat) in present.iter().enumerate() {
        let count = entries_of(grouped, cat).len();
        let transitions: Vec<(i64, usize)> = present
            .iter()
            .enumerate()
            .filter(|(_, dst)| *dst != cat)
            .filter_map(|(dst_idx, dst)| {
                let ev = event_index(&events, &format!("{cat}To{}", capitalize(dst)));
                (ev >= 0).then_some((ev, dst_idx))
            })
            .collect();
        let mut trans_ref = "#null".to_string();
        if !transitions.is_empty() {
            let trans_name = ids.alloc(&format!("trans_{cat}"));
            trans_ref = format!("#{trans_name}");
            let mut rows = String::new();
            for (i, (eid, tid)) in transitions.iter().enumerate() {
                if i > 0 {
                    rows.push('\n');
                }
                let _ = write!(
                    rows,
                    "      <hkobject>\n        <hkparam name=\"eventId\">{eid}</hkparam>\n        <hkparam name=\"toStateId\">{tid}</hkparam>\n        <hkparam name=\"transition\">#null</hkparam>\n        <hkparam name=\"flags\">0</hkparam>\n      </hkobject>"
                );
            }
            objects.push(format!(
                "\n  <hkobject name=\"{trans_name}\" class=\"hkbStateMachineTransitionInfoArray\" signature=\"0xe397b11e\">\n    <hkparam name=\"transitions\" numelements=\"{}\">\n{rows}\n    </hkparam>\n  </hkobject>",
                transitions.len()
            ));
        }
        objects.push(format!(
            "\n  <!-- Category state: {cat} ({count} clip(s)) -->\n  <hkobject name=\"{}\" class=\"hkbStateMachineStateInfo\" signature=\"0xed7f9d0\">\n    <hkparam name=\"stateId\">{cat_idx}</hkparam>\n    <hkparam name=\"name\">{cat}</hkparam>\n    <hkparam name=\"generator\">#{}</hkparam>\n    <hkparam name=\"transitions\">{trans_ref}</hkparam>\n  </hkobject>",
            state_names[cat_idx], gen_names[cat_idx],
        ));
    }

    for (cat_idx, cat) in present.iter().enumerate() {
        let entries = entries_of(grouped, cat);
        let gen_name = &gen_names[cat_idx];
        if *cat == "locomotion" && entries.len() > 1 {
            blend_generator(entries, gen_name, &mut ids, &mut objects);
        } else if entries.len() == 1 {
            clip_generator(&entries[0], gen_name, &mut objects);
        } else {
            sub_state_machine(entries, gen_name, cat, &mut ids, &mut objects);
        }
    }

    data_objects(&events, &data_name, &str_data_name, &mut objects);

    format!(
        "<?xml version=\"1.0\" encoding=\"ascii\"?>\n<hkpackfile classversion=\"11\" contentsversion=\"hk_2014.1.0-r1\">\n<hksection name=\"__data__\">\n\n{}\n\n</hksection>\n</hkpackfile>\n",
        objects.join("\n")
    )
}

pub fn build_behavior_xml(clips: &[ClipSpec]) -> Result<String, TranslateError> {
    if clips.is_empty() {
        return Err(TranslateError::NoClips);
    }
    Ok(build_full_xml(&group_by_category(clips)))
}

pub fn translate_behavior(clips: &[ClipSpec], output_path: &Path) -> Result<(), TranslateError> {
    let xml = build_behavior_xml(clips)?;
    let write = |source| TranslateError::Write { path: output_path.display().to_string(), source };
    if let Some(parent) = output_path.parent() {
        fs::create_dir_all(parent).map_err(write)?;
    }
    fs::write(output_path, xml).map_err(write)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clip(name: &str, cycle: &str, freq: f64, priorities: &[i64], events: &[&str]) -> ClipSpec {
        ClipSpec {
            name: name.into(),
            cycle_type: cycle.into(),
            frequency: freq,
            channel_priorities: priorities.to_vec(),
            event_texts: events.iter().map(|s| s.to_string()).collect(),
        }
    }

    fn sample() -> Vec<ClipSpec> {
        vec![
            clip("Idle", "loop", 1.0, &[5, 30], &["start"]),
            clip("AttackLeft", "clamp", 1.0, &[], &["hit"]),
            clip("AttackRight", "clamp", 0.5, &[40], &["hit", "end"]),
            clip("WalkForward", "loop", 1.0, &[10], &[]),
            clip("RunForward", "loop", 1.5, &[20], &[]),
            clip("Whatever 1", "reverse", 1.0, &[], &[]),
        ]
    }

    #[test]
    fn xml_matches_baseline_golden() {
        let xml = build_behavior_xml(&sample()).unwrap();
        let golden = include_str!("translator_golden.xml").replace("\r\n", "\n");
        assert_eq!(xml, golden);
    }
}
