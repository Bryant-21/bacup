//! "Repair Placed-Child Refs" sub-pass `placed_record_vmad` (FO76 → FO4): attach converter-owned Papyrus
//! adapters to copied placed records, from a declarative catalog. Each policy resolves its source FormKeys
//! through the mapper (or, for a projected placement, the preserved object id), checks the placed record,
//! its base, reference type and exact CELL topology, and only then appends an idempotent VMAD script (or
//! binds one Object property on a script the record already carries). Anything unexpected is a warning
//! and the record stays as it is. Raw bytes, no re-encode.

use conv_core::error::ConversionError;
use conv_core::engine::{Report, RuleFactory, RuleSet, RunContext};
use conv_core::plugin::{Rec, Sig, Sub};
use conv_core::world::{FormKey, World};
use esp_authoring_core::plugin_runtime::authoring::authoring_serialize::compact_vmad_payload_json;
use esp_authoring_core::plugin_runtime::build_vmad_bytes_from_payload;
use rustc_hash::FxHashSet;

pub const FACTORY: RuleFactory = RuleFactory { name: "placed_record_vmad", build };

const VMAD_VERSION: u16 = 6;
const VMAD_OBJECT_FORMAT: u16 = 2;
const VMAD_PROPERTY_FLAG_EDITED: u8 = 1;
const CELL_CHILD_GROUP: i32 = 6;
const SOURCE_PLUGIN: &str = "SeventySix.esm";

fn build(run: &RunContext<'_>) -> Result<Option<Box<dyn RuleSet>>, ConversionError> {
    Ok(crate::fo76_to_fo4(run).then(|| Box::new(Rules) as Box<dyn RuleSet>))
}

struct Rules;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CellSection {
    Persistent,
    Temporary,
}

impl CellSection {
    fn group_type(self) -> i32 {
        match self {
            Self::Persistent => 8,
            Self::Temporary => 9,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Persistent => "Persistent",
            Self::Temporary => "Temporary",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Requirement {
    signature: &'static str,
    local: u32,
}

const fn req(signature: &'static str, local: u32) -> Requirement {
    Requirement { signature, local }
}

#[derive(Clone, Copy, Debug)]
enum Adapter {
    StoryEventOnTriggerEnter { target_quest: Requirement, story_event_keyword: Requirement, stage_to_set: i32 },
    StoryEventOnActivateStartScene { target_quest: Requirement, story_event_keyword: Requirement, scene_to_start: Requirement },
    BindExistingPlacedObject {
        script_name: &'static str,
        property_name: &'static str,
        target: Requirement,
        target_parent_cell: Requirement,
        target_section: CellSection,
        target_base: Requirement,
    },
}

impl Adapter {
    fn script_name(self) -> &'static str {
        match self {
            Self::StoryEventOnTriggerEnter { .. } => "B21:StoryEventOnTriggerEnter",
            Self::StoryEventOnActivateStartScene { .. } => "B21:StoryEventOnActivateStartScene",
            Self::BindExistingPlacedObject { script_name, .. } => script_name,
        }
    }

    fn requirements(self) -> Vec<(&'static str, Requirement)> {
        match self {
            Self::StoryEventOnTriggerEnter { target_quest, story_event_keyword, .. } => {
                vec![("TargetQuest", target_quest), ("StoryEventKeyword", story_event_keyword)]
            }
            Self::StoryEventOnActivateStartScene { target_quest, story_event_keyword, scene_to_start } => {
                vec![("TargetQuest", target_quest), ("StoryEventKeyword", story_event_keyword), ("SceneToStart", scene_to_start)]
            }
            Self::BindExistingPlacedObject { .. } => Vec::new(),
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Policy {
    label: &'static str,
    placed: Requirement,
    parent_cell: Requirement,
    section: CellSection,
    base: Requirement,
    reference_type: Option<Requirement>,
    adapter: Adapter,
    evidence: &'static str,
}

const POLICIES: &[Policy] = &[
    Policy {
        label: "w05_mq_001p_alias15_whole_space_trigger",
        placed: req("REFR", 0x0041_A392),
        parent_cell: req("CELL", 0x0040_41F2),
        section: CellSection::Temporary,
        base: req("ACTI", 0x0018_DC72),
        reference_type: Some(req("LCRT", 0x0041_A350)),
        adapter: Adapter::StoryEventOnTriggerEnter {
            target_quest: req("QUST", 0x0040_5E14),
            story_event_keyword: req("KYWD", 0x0040_5EC6),
            stage_to_set: 400,
        },
        evidence: "QUST 405E14 alias 15 WholeSpaceTrigger uses RefType 41A350 and DefaultAliasOnTriggerEnter stage 400",
    },
    Policy {
        label: "w05_mq_001p_lacey_activation_compatibility_policy",
        placed: req("ACHR", 0x0040_5EC1),
        parent_cell: req("CELL", 0x0026_3D53),
        section: CellSection::Temporary,
        base: req("NPC_", 0x0040_5EB0),
        reference_type: None,
        adapter: Adapter::StoryEventOnActivateStartScene {
            target_quest: req("QUST", 0x0040_5E15),
            story_event_keyword: req("KYWD", 0x0040_5EC7),
            scene_to_start: req("SCEN", 0x0040_5ED2),
        },
        evidence: "compatibility policy for player activation after the source multiplayer interaction bridge was removed",
    },
    Policy {
        label: "w05_mq_001p_alias9_interior_scene_start_trigger",
        placed: req("REFR", 0x0040_BD12),
        parent_cell: req("CELL", 0x0040_41F2),
        section: CellSection::Temporary,
        base: req("ACTI", 0x0018_DC72),
        reference_type: Some(req("LCRT", 0x0040_BD14)),
        adapter: Adapter::StoryEventOnTriggerEnter {
            target_quest: req("QUST", 0x0040_5E14),
            story_event_keyword: req("KYWD", 0x0040_5EC6),
            stage_to_set: 500,
        },
        evidence: "QUST 405E14 alias 9 IntSceneStartTrigger uses RefType 40BD14 and stage 500 starts scene 40BD20",
    },
    Policy {
        label: "vault79_mine_collapse_trigger_marker_binding",
        placed: req("REFR", 0x0058_B424),
        parent_cell: req("CELL", 0x0040_1116),
        section: CellSection::Temporary,
        base: req("ACTI", 0x0018_DC72),
        reference_type: None,
        adapter: Adapter::BindExistingPlacedObject {
            script_name: "Vault79MineCollapseScript",
            property_name: "myCollapseMarker",
            target: req("REFR", 0x0055_862E),
            target_parent_cell: req("CELL", 0x0040_1116),
            target_section: CellSection::Persistent,
            target_base: req("MSTT", 0x0000_1D5E),
        },
        evidence: "source 58B424 omits mandatory myCollapseMarker; same-cell Vault79 tunnel controller 53AD43 binds that exact property to persistent CollapsingMine 55862E",
    },
];

pub fn target_locals(mappings: impl Iterator<Item = (u32, u32)>) -> FxHashSet<u32> {
    let mut sources = FxHashSet::default();
    for policy in POLICIES {
        sources.extend([policy.placed.local, policy.parent_cell.local, policy.base.local]);
        sources.extend(policy.reference_type.map(|r| r.local));
        sources.extend(policy.adapter.requirements().into_iter().map(|(_, r)| r.local));
        if let Adapter::BindExistingPlacedObject { target, target_parent_cell, target_base, .. } = policy.adapter {
            sources.extend([target.local, target_parent_cell.local, target_base.local]);
        }
    }
    // A projected placement can retain its source local or resolve to a different mapped local.
    let mut targets = sources.clone();
    targets.extend(mappings.filter(|(from, _)| sources.contains(from)).map(|(_, to)| to & 0x00FF_FFFF));
    targets
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Context {
    parent_cell: u32,
    section: CellSection,
    section_label: u32,
}

#[derive(Clone, Copy)]
struct Resolved {
    key: FormKey,
    raw: u32,
}

fn sig_of(signature: &str) -> Sig {
    signature.as_bytes().try_into().expect("4-byte signature")
}

struct Resolver<'w, 'h> {
    world: &'w World<'h>,
}

impl Resolver<'_, '_> {
    fn source_key(&self, requirement: Requirement) -> Option<FormKey> {
        Some(FormKey { plugin: self.world.plugin_id(SOURCE_PLUGIN)?, local: requirement.local })
    }

    fn mapped_key(&self, requirement: Requirement) -> Option<FormKey> {
        self.world.map_source(self.source_key(requirement)?)
    }

    fn raw_of_signature(&self, key: FormKey, signature: &str) -> Option<u32> {
        let raw = self.world.target_raw(key)?;
        (self.world.target_record(raw)?.sig == sig_of(signature)).then_some(raw)
    }

    fn mapped(&self, requirement: Requirement) -> Result<Resolved, ConversionError> {
        let Some(key) = self.mapped_key(requirement) else {
            return Err(ConversionError::InvalidData(format!("unmapped_source:{}:{:06X}", requirement.signature, requirement.local)));
        };
        if !self.world.is_target_plugin(key) {
            return Err(ConversionError::InvalidData(format!("mapped_outside_output:{}:{:06X}", requirement.signature, requirement.local)));
        }
        let raw = self
            .raw_of_signature(key, requirement.signature)
            .ok_or_else(|| ConversionError::InvalidData(format!("target_absent_or_wrong_signature:{}:{:06X}", requirement.signature, key.local)))?;
        Ok(Resolved { key, raw })
    }

    fn preserved_local(&self, requirement: Requirement) -> Result<Resolved, ConversionError> {
        let local = requirement.local & 0x00FF_FFFF;
        let missing = || format!("preserved_local_absent_or_ambiguous:{}:{local:06X}", requirement.signature);
        let plugin = self.world.plugin_id(&self.world.target.name).ok_or_else(missing)?;
        let key = FormKey { plugin, local };
        let raw = self.raw_of_signature(key, requirement.signature).ok_or_else(missing)?;
        Ok(Resolved { key, raw })
    }

    fn placement_identity(&self, requirement: Requirement) -> Result<Resolved, ConversionError> {
        if self.mapped_key(requirement).is_some() { self.mapped(requirement) } else { self.preserved_local(requirement) }
    }

    /// How often the target holds `raw` as a `signature` record (shadowed copies included).
    fn identity_count(&self, raw: u32, signature: &str) -> usize {
        let sig = sig_of(signature);
        let live = self.world.target_record(raw).is_some_and(|r| r.sig == sig) as usize;
        live + self.world.target.shadowed().iter().filter(|(id, s)| *id == raw && *s == sig).count()
    }

    /// The CELL child group and Persistent/Temporary group a placed record sits in.
    fn context(&self, raw: u32) -> Option<Context> {
        let mut cell = None;
        let mut section = None;
        for group in self.world.group_path(raw) {
            let label = u32::from_le_bytes(group.label);
            if group.kind == CELL_CHILD_GROUP {
                cell = Some(label);
                section = None;
            } else if cell.is_some() && (group.kind == 8 || group.kind == 9) {
                section = Some((if group.kind == 8 { CellSection::Persistent } else { CellSection::Temporary }, label));
            }
        }
        let (section, section_label) = section?;
        Some(Context { parent_cell: cell?, section, section_label })
    }

    /// The topology check: (placed identity count, parent cell identity count, contexts).
    fn inspect(&self, placed: u32, signature: &str, parent_cell: u32) -> (usize, usize, Vec<Context>) {
        let count = self.identity_count(placed, signature);
        let contexts = if count == 1 { self.context(placed).into_iter().collect() } else { Vec::new() };
        (count, self.identity_count(parent_cell, "CELL"), contexts)
    }
}

fn exact_single_form_id(rec: &Rec, sig: &[u8; 4], expected: u32) -> bool {
    let matching: Vec<&Sub> = rec.subs.iter().filter(|s| s.sig == *sig).collect();
    if matching.is_empty() || matching.iter().any(|s| s.data.is_empty() || s.data.len() % 4 != 0) {
        return false;
    }
    let mut values = matching.iter().flat_map(|s| s.data.chunks_exact(4)).map(|b| u32::from_le_bytes(b.try_into().unwrap()));
    values.next() == Some(expected) && values.next().is_none()
}

fn object_property(world: &World<'_>, name: &str, key: FormKey) -> serde_json::Value {
    serde_json::json!({
        "propertyName": name,
        "Type": "Object",
        "Flags": VMAD_PROPERTY_FLAG_EDITED,
        "Value": {
            "Alias": -1,
            "FormID": { "reference": { "plugin": world.name(key), "object_id": format!("{:06X}", key.local) } },
        },
    })
}

fn script_vmad(world: &World<'_>, adapter: Adapter, properties: &[FormKey]) -> Option<Vec<u8>> {
    let properties = match adapter {
        Adapter::StoryEventOnTriggerEnter { stage_to_set, .. } => vec![
            object_property(world, "TargetQuest", properties[0]),
            object_property(world, "StoryEventKeyword", properties[1]),
            serde_json::json!({ "propertyName": "StageToSet", "Type": "Int32", "Flags": VMAD_PROPERTY_FLAG_EDITED, "Value": stage_to_set }),
        ],
        Adapter::StoryEventOnActivateStartScene { .. } => vec![
            object_property(world, "TargetQuest", properties[0]),
            object_property(world, "StoryEventKeyword", properties[1]),
            object_property(world, "SceneToStart", properties[2]),
        ],
        Adapter::BindExistingPlacedObject { .. } => return None,
    };
    build_vmad_bytes_from_payload(
        &serde_json::json!({
            "Version": VMAD_VERSION,
            "Object Format": VMAD_OBJECT_FORMAT,
            "Scripts": [{ "ScriptName": adapter.script_name(), "Flags": 0, "Properties": properties }],
        }),
        &world.target.masters,
        &world.target.name,
    )
}

struct Reader<'a> {
    bytes: &'a [u8],
    offset: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, count: usize) -> Option<&'a [u8]> {
        let end = self.offset.checked_add(count)?;
        let value = self.bytes.get(self.offset..end)?;
        self.offset = end;
        Some(value)
    }

    fn u8(&mut self) -> Option<u8> {
        self.take(1).map(|b| b[0])
    }

    fn u16(&mut self) -> Option<u16> {
        Some(u16::from_le_bytes(self.take(2)?.try_into().ok()?))
    }

    fn count(&mut self) -> Option<usize> {
        usize::try_from(i32::from_le_bytes(self.take(4)?.try_into().ok()?)).ok()
    }

    fn string(&mut self) -> Option<&'a [u8]> {
        let length = self.u16()? as usize;
        self.take(length)
    }
}

fn skip_struct(reader: &mut Reader<'_>, object_format: u16) -> Option<()> {
    for _ in 0..reader.count()? {
        reader.string()?;
        let property_type = reader.u8()?;
        reader.u8()?;
        skip_value(reader, property_type, object_format)?;
    }
    Some(())
}

fn skip_value(reader: &mut Reader<'_>, property_type: u8, object_format: u16) -> Option<()> {
    match property_type {
        0 | 6 => {}
        1 if object_format == 1 || object_format == 2 => {
            reader.take(8)?;
        }
        2 => {
            reader.string()?;
        }
        3 | 4 | 16 => {
            reader.take(4)?;
        }
        5 => {
            reader.take(1)?;
        }
        7 => skip_struct(reader, object_format)?,
        11 => {
            let count = reader.count()?;
            reader.take(count.checked_mul(8)?)?;
        }
        12 => {
            for _ in 0..reader.count()? {
                reader.string()?;
            }
        }
        13 | 14 => {
            let count = reader.count()?;
            reader.take(count.checked_mul(4)?)?;
        }
        15 => {
            let count = reader.count()?;
            reader.take(count)?;
        }
        17 => {
            for _ in 0..reader.count()? {
                skip_struct(reader, object_format)?;
            }
        }
        _ => return None,
    }
    Some(())
}

/// The VMAD's script count and the byte spans of its scripts named `script_name`; `None` when malformed.
fn script_spans<'a>(bytes: &'a [u8], script_name: &str) -> Option<(u16, Vec<&'a [u8]>)> {
    let mut reader = Reader { bytes, offset: 0 };
    if reader.u16()? != VMAD_VERSION {
        return None;
    }
    let object_format = reader.u16()?;
    if object_format != VMAD_OBJECT_FORMAT {
        return None;
    }
    let script_count = reader.u16()?;
    let mut matching = Vec::new();
    for _ in 0..script_count {
        let start = reader.offset;
        let name = reader.string()?;
        reader.u8()?;
        for _ in 0..reader.u16()? {
            reader.string()?;
            let property_type = reader.u8()?;
            reader.u8()?;
            skip_value(&mut reader, property_type, object_format)?;
        }
        if name == script_name.as_bytes() {
            matching.push(&bytes[start..reader.offset]);
        }
    }
    (reader.offset == bytes.len()).then_some((script_count, matching))
}

#[derive(Debug, PartialEq, Eq)]
enum Attach {
    Changed,
    AlreadyPresent,
    Conflict(&'static str),
}

fn vmad_indices(rec: &Rec) -> Vec<usize> {
    rec.subs.iter().enumerate().filter(|(_, s)| s.sig == *b"VMAD").map(|(i, _)| i).collect()
}

fn attach_script(rec: &mut Rec, script_name: &str, vmad: &[u8]) -> Attach {
    if vmad.len() < 6 {
        return Attach::Conflict("generated_vmad_invalid");
    }
    let indices = vmad_indices(rec);
    if indices.len() > 1 {
        return Attach::Conflict("multiple_vmad_subrecords");
    }
    if let Some(&index) = indices.first() {
        let existing = &rec.subs[index].data;
        let Some((script_count, matching)) = script_spans(existing, script_name) else {
            return Attach::Conflict("unsupported_or_malformed_vmad");
        };
        match matching.as_slice() {
            [] => {}
            [script] if *script == &vmad[6..] => return Attach::AlreadyPresent,
            [_] => return Attach::Conflict("same_script_different_binding"),
            _ => return Attach::Conflict("duplicate_script_binding"),
        }
        let Some(next) = script_count.checked_add(1) else { return Attach::Conflict("script_count_overflow") };
        let data = &mut rec.subs[index].data;
        data[4..6].copy_from_slice(&next.to_le_bytes());
        data.extend_from_slice(&vmad[6..]);
        return Attach::Changed;
    }
    let at = rec.subs.iter().position(|s| s.sig == *b"NAME").unwrap_or(rec.subs.len());
    rec.subs.insert(at, Sub { sig: *b"VMAD", data: vmad.to_vec() });
    Attach::Changed
}

fn attach_object_property(world: &World<'_>, rec: &mut Rec, script_name: &str, property_name: &str, target: FormKey) -> Attach {
    let indices = vmad_indices(rec);
    let [index] = indices.as_slice() else {
        return Attach::Conflict(if indices.is_empty() { "missing_vmad" } else { "multiple_vmad_subrecords" });
    };
    let sig = std::str::from_utf8(&rec.sig).unwrap_or("");
    let Some(mut payload) = compact_vmad_payload_json(&rec.subs[*index].data, &world.target.masters, &world.target.name, Some(sig)) else {
        return Attach::Conflict("unsupported_or_malformed_vmad");
    };
    let Some(scripts) = payload.get_mut("Scripts").and_then(serde_json::Value::as_array_mut) else {
        return Attach::Conflict("missing_scripts_array");
    };
    let matching: Vec<usize> =
        scripts.iter().enumerate().filter(|(_, s)| s.get("ScriptName").and_then(serde_json::Value::as_str) == Some(script_name)).map(|(i, _)| i).collect();
    let [script] = matching.as_slice() else {
        return Attach::Conflict(if matching.is_empty() { "missing_target_script" } else { "duplicate_script_binding" });
    };
    let Some(properties) = scripts[*script].get_mut("Properties").and_then(serde_json::Value::as_array_mut) else {
        return Attach::Conflict("missing_properties_array");
    };
    let desired = object_property(world, property_name, target);
    let existing: Vec<&serde_json::Value> =
        properties.iter().filter(|p| p.get("propertyName").and_then(serde_json::Value::as_str) == Some(property_name)).collect();
    match existing.as_slice() {
        [] => properties.push(desired),
        [property] if **property == desired => return Attach::AlreadyPresent,
        [_] => return Attach::Conflict("same_property_different_binding"),
        _ => return Attach::Conflict("duplicate_property_binding"),
    }
    let Some(encoded) = build_vmad_bytes_from_payload(&payload, &world.target.masters, &world.target.name) else {
        return Attach::Conflict("vmad_encode_failed");
    };
    rec.subs[*index].data = encoded;
    Attach::Changed
}

/// The record a policy attaches to, or why it is skipped.
fn apply_policy(world: &World<'_>, policy: &Policy) -> Result<(Option<Rec>, &'static str), ConversionError> {
    let resolver = Resolver { world };
    let placed = resolver.placement_identity(policy.placed)?;
    let parent_cell = resolver.placement_identity(policy.parent_cell)?;
    let base = resolver.mapped(policy.base)?;
    let reference_type = policy.reference_type.map(|r| resolver.mapped(r)).transpose()?;
    let mut properties = Vec::new();
    for (name, requirement) in policy.adapter.requirements() {
        properties.push(resolver.mapped(requirement).map_err(|reason| ConversionError::context(format!("property:{name}:{reason}"), reason))?.key);
    }

    let bound_target = if let Adapter::BindExistingPlacedObject { property_name, target, target_parent_cell, target_section, target_base, .. } = policy.adapter {
        let target_ref = resolver.placement_identity(target).map_err(|reason| ConversionError::context(format!("property:{property_name}:{reason}"), reason))?;
        let target_parent =
            resolver.placement_identity(target_parent_cell).map_err(|reason| ConversionError::context(format!("property:{property_name}:parent:{reason}"), reason))?;
        let target_base = resolver.mapped(target_base).map_err(|reason| ConversionError::context(format!("property:{property_name}:base:{reason}"), reason))?;
        let (placed_count, cell_count, contexts) = resolver.inspect(target_ref.raw, target.signature, target_parent.raw);
        let expected = Context { parent_cell: target_parent.raw, section: target_section, section_label: target_parent.raw };
        if placed_count != 1 || cell_count != 1 || contexts != [expected] {
            return Err(ConversionError::InvalidData(format!("property:{property_name}:topology_mismatch:placed={placed_count};parent_cell={cell_count};actual={contexts:?}")));
        }
        let target_rec = world.target_record(target_ref.raw).expect("resolved record");
        if !exact_single_form_id(&target_rec, b"NAME", target_base.raw) {
            return Err(ConversionError::InvalidData(format!("property:{property_name}:base_mismatch:expected={:08X}", target_base.raw)));
        }
        Some((property_name, target_ref.key))
    } else {
        None
    };

    let (placed_count, cell_count, contexts) = resolver.inspect(placed.raw, policy.placed.signature, parent_cell.raw);
    if placed_count != 1 || cell_count != 1 {
        return Err(ConversionError::InvalidData(format!("physical_identity_mismatch:placed={placed_count};parent_cell={cell_count}")));
    }
    let expected = Context { parent_cell: parent_cell.raw, section: policy.section, section_label: parent_cell.raw };
    if contexts != [expected] {
        return Err(ConversionError::InvalidData(format!(
            "topology_mismatch:expected=CELL:{:08X}/{}({});actual={contexts:?}",
            parent_cell.raw,
            policy.section.label(),
            policy.section.group_type()
        )));
    }
    let mut rec = world.target_record(placed.raw).expect("resolved record");
    if !exact_single_form_id(&rec, b"NAME", base.raw) {
        return Err(ConversionError::InvalidData(format!("base_mismatch:expected={:08X}", base.raw)));
    }
    match reference_type {
        Some(reference_type) if !exact_single_form_id(&rec, b"XLRT", reference_type.raw) => {
            return Err(ConversionError::InvalidData(format!("reference_type_mismatch:expected={:08X}", reference_type.raw)));
        }
        None if rec.has(b"XLRT") => return Err(ConversionError::InvalidData("unexpected_reference_type".into())),
        _ => {}
    }

    let script = policy.adapter.script_name();
    let outcome = match bound_target {
        Some((property_name, target)) => attach_object_property(world, &mut rec, script, property_name, target),
        None => {
            let vmad = script_vmad(world, policy.adapter, &properties).ok_or_else(|| ConversionError::InvalidData(format!("encode_failed:{script}")))?;
            attach_script(&mut rec, script, &vmad)
        }
    };
    match outcome {
        Attach::Changed => Ok((Some(rec), "attached")),
        Attach::AlreadyPresent => Ok((None, "already_present")),
        Attach::Conflict(reason) => Err(ConversionError::Conflict(format!("vmad_conflict:{reason}:script={script}"))),
    }
}

impl RuleSet for Rules {
    fn run(&self, world: &mut World<'_>) -> Report {
        let name = FACTORY.name;
        let mut report = Report::default();
        let mut changed = Vec::new();
        for policy in POLICIES {
            match apply_policy(world, policy) {
                Ok((rec, outcome)) => {
                    changed.extend(rec);
                    report.diagnostic(name, format!("placed_record_vmad:{}:{outcome}", policy.label));
                }
                Err(reason) => report.warn(name, format!("placed_record_vmad:{}:skipped:{reason}; evidence={}", policy.label, policy.evidence)),
            }
        }
        report.changed(name, changed.len());
        world.commit(changed);
        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vmad(scripts: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend(VMAD_VERSION.to_le_bytes());
        out.extend(VMAD_OBJECT_FORMAT.to_le_bytes());
        out.extend((scripts.len() as u16).to_le_bytes());
        for (name, props) in scripts {
            out.extend((name.len() as u16).to_le_bytes());
            out.extend(name.as_bytes());
            out.push(0);
            out.extend_from_slice(props);
        }
        out
    }

    #[test]
    fn attach_appends_once_and_rejects_a_different_binding() {
        // One Int32 property "P" = 7.
        let int_prop: &[u8] = &[1, 0, 1, 0, b'P', 3, 1, 7, 0, 0, 0];
        let generated = vmad(&[("B21:Script", int_prop)]);
        let mut rec = Rec { sig: *b"REFR", form_id: 0x0900_0800, flags: 0, version_control: 0, form_version: 131, version2: 0, subs: vec![Sub { sig: *b"NAME", data: vec![1, 0, 0, 9] }] };
        assert_eq!(attach_script(&mut rec, "B21:Script", &generated), Attach::Changed);
        assert_eq!(rec.subs[0].sig, *b"VMAD");
        assert_eq!(attach_script(&mut rec, "B21:Script", &generated), Attach::AlreadyPresent);

        let mut other = Rec { subs: vec![Sub { sig: *b"VMAD", data: vmad(&[("Other", &[0, 0])]) }], ..rec.clone() };
        assert_eq!(attach_script(&mut other, "B21:Script", &generated), Attach::Changed);
        assert_eq!(script_spans(&other.subs[0].data, "B21:Script").map(|(n, m)| (n, m.len())), Some((2, 1)));
        let different = vmad(&[("B21:Script", &[1, 0, 1, 0, b'P', 3, 1, 8, 0, 0, 0])]);
        assert_eq!(attach_script(&mut other, "B21:Script", &different), Attach::Conflict("same_script_different_binding"));
        assert_eq!(attach_script(&mut other, "B21:Script", &[0; 3]), Attach::Conflict("generated_vmad_invalid"));
    }
}
