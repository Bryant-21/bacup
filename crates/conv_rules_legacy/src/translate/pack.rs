//! An FNV/FO3 PACK read into an inventory (or rejected), without changing it. The generic lowering ([`super::packages`]) and
//! the run's PACK preflight ([`super::preflight`]) consume it. [`Fv`] is the view of a raw record's subrecords (the
//! decoder's kinds), plus [`Fv::Union`], the struct that replaces a raw `PLDT`/`PTDT`.

use std::collections::BTreeMap;

use conv_translate::default::{zstring, Kind};
use conv_translate::site::{FormKey, SiteKind};
use conv_translate::world::World;

use super::fields::Entry;
use super::Family;

pub const LEGACY_PKDT_LEN: usize = 12;
pub const LEGACY_PSDT_LEN: usize = 8;
pub const LEGACY_CTDA_LEN: usize = 28;
pub const LEGACY_OLD_CTDA_LEN: usize = 20;
pub const LEGACY_LOCATION_LEN: usize = 12;
pub const LEGACY_TARGET_LEN: usize = 16;
pub const LEGACY_PKW3_LEN: usize = 24;
pub const LEGACY_SCHR_LEN: usize = 20;

pub const AUDITED_FNV_PACK_COUNT: usize = 4_888;
pub const AUDITED_FO3_PACK_COUNT: usize = 4_567;

/// A run converts one legacy game: its PACKs are exactly that game's audited corpus.
pub fn exact_audited_pack_coverage(fnv_records: usize, fo3_records: usize) -> bool {
    matches!((fnv_records, fo3_records), (AUDITED_FNV_PACK_COUNT, 0) | (0, AUDITED_FO3_PACK_COUNT))
}

const AUDITED_SOURCE_PLUGIN: &str = "FalloutNV.esm";
const TEC_MINE_HOSTAGE_ESCAPE_LOCAL: u32 = 0x1231_B6;
const RENOLDS_DIALOGUE_PACK_LOCAL: u32 = 0x1328_9E;
const RENOLDS_PATROL_PACK_LOCAL: u32 = 0x133F_3E;
const TYPE_SPECIFIC_SIGS: [[u8; 4]; 8] = [*b"PKED", *b"PKE2", *b"PKFD", *b"PKPT", *b"PKW3", *b"PUID", *b"PKAM", *b"PKDD"];
const SCRIPT_MARKERS: [[u8; 4]; 3] = [*b"POBA", *b"POEA", *b"POCA"];

#[derive(Clone, Debug, PartialEq)]
pub enum Fv {
    Bytes(Vec<u8>),
    Fk(FormKey),
    Uint(u64),
    Int(i64),
    Float(f32),
    Bool(bool),
    Str(String),
    List,
    None,
    /// The decoded `PLDT`/`PLD2`/`PTDT`/`PTD2` struct: `type`, the `location`/`target` payload (a FormKey or `Uint`),
    /// `radius`/`count_distance`, and a target's `unknown`.
    Union { type_code: u32, payload: Box<Fv>, radius: i64, unknown: Option<u64> },
    Struct,
}

impl Fv {
    pub fn of(e: &Entry) -> Fv {
        let le = |d: &[u8]| d.iter().rev().fold(0u64, |acc, &x| acc << 8 | u64::from(x));
        match e.kind {
            Kind::Bytes | Kind::Relaid => Fv::Bytes(e.data.clone()),
            Kind::None => Fv::None,
            Kind::Uint(_) => Fv::Uint(le(&e.data)),
            Kind::Int(w) => {
                let shift = 64 - 8 * u32::from(w);
                Fv::Int(((le(&e.data) << shift) as i64) >> shift)
            }
            Kind::Float => Fv::Float(f32::from_le_bytes(e.data[..4].try_into().unwrap())),
            Kind::Bool => Fv::Bool(e.data.first().is_some_and(|b| *b != 0)),
            Kind::Str => Fv::Str(zstring(&e.data)),
            Kind::LStr => Fv::Str(e.text().unwrap_or_default()),
            Kind::FormId => e.sites.iter().find_map(|(off, s)| match s {
                SiteKind::FormRef(k) if *off == 0 => Some(Fv::Fk(*k)),
                _ => None,
            }).unwrap_or(Fv::None),
            Kind::FormIds => Fv::List,
            Kind::Hand(_) | Kind::Fitted => Fv::Struct,
        }
    }

    pub fn bytes(&self) -> Option<&[u8]> {
        match self {
            Fv::Bytes(b) => Some(b),
            _ => None,
        }
    }
}

pub struct PackView {
    pub source: FormKey,
    pub plugin: String,
    pub editor_id: Option<String>,
    pub fields: Vec<([u8; 4], Fv)>,
}

impl PackView {
    pub fn new(world: &World, source: FormKey, editor_id: Option<String>, entries: &[Entry]) -> Self {
        PackView { source, plugin: world.names.name(source.plugin).to_string(), editor_id, fields: entries.iter().map(|e| (e.sig, Fv::of(e))).collect() }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum LegacyPackType {
    Find,
    Follow,
    Escort,
    Eat,
    Sleep,
    Wander,
    Travel,
    Accompany,
    UseItemAt,
    Ambush,
    FleeNotCombat,
    PackageType11,
    Sandbox,
    Patrol,
    Guard,
    Dialogue,
    UseWeapon,
}

impl LegacyPackType {
    pub const fn from_code(code: u8) -> Option<Self> {
        use LegacyPackType::*;
        Some(match code {
            0 => Find,
            1 => Follow,
            2 => Escort,
            3 => Eat,
            4 => Sleep,
            5 => Wander,
            6 => Travel,
            7 => Accompany,
            8 => UseItemAt,
            9 => Ambush,
            10 => FleeNotCombat,
            11 => PackageType11,
            12 => Sandbox,
            13 => Patrol,
            14 => Guard,
            15 => Dialogue,
            16 => UseWeapon,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pkdt {
    pub general_flags: u32,
    pub package_type_code: u8,
    pub package_type: LegacyPackType,
    pub fallout_behavior_flags: u16,
    pub type_specific_flags: u16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Schedule {
    pub month: i8,
    pub day_of_week: i8,
    pub date: i8,
    pub hour: i8,
    pub duration_hours: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocationType {
    NearReference,
    InCell,
    NearCurrentLocation,
    NearEditorLocation,
    ObjectId,
    ObjectType,
    NearLinkedReference,
    AtPackageLocation,
}

impl LocationType {
    pub fn code(self) -> u32 {
        self as u32
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetType {
    SpecificReference,
    ObjectId,
    ObjectType,
    LinkedReference,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnionKind {
    Location(LocationType),
    Target(TargetType),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Payload {
    Reference { present: bool, source_form_key: Option<FormKey> },
    ObjectType { value: u32 },
    Implicit,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Union {
    pub sig: [u8; 4],
    pub type_code: u32,
    pub union_kind: UnionKind,
    pub payload: Payload,
    pub radius_or_distance: i32,
    pub trailing_unknown_nonzero: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScriptEvent {
    OnBegin,
    OnEnd,
    OnChange,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Script {
    pub event: ScriptEvent,
    pub requires_port: bool,
    pub compiled_size_matches: bool,
    pub reference_count_matches: bool,
    pub variable_count_matches: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Patrol {
    pub repeatable: bool,
    pub unused_byte_nonzero: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypeSpecific {
    pub sig: [u8; 4],
    pub count: usize,
    pub observed_sizes: Vec<usize>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Inventory {
    pub source: Family,
    pub package_type_code: u8,
    pub package_type: LegacyPackType,
    pub pkdt: Pkdt,
    pub schedule: Schedule,
    /// One per `CTDA` (its companions belong to it).
    pub conditions: usize,
    pub unions: Vec<Union>,
    pub scripts: Vec<Script>,
    pub type_specific: Vec<TypeSpecific>,
    pub patrol_data: Option<Patrol>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Rejection {
    UnresolvedRecordIdentity,
    MissingRequiredSubrecord,
    DuplicateSubrecord,
    MalformedSubrecord,
    UnknownPackageType,
    UnknownUnionType,
    DuplicateConditionCompanion,
    OrphanConditionCompanion,
    MalformedScriptBlock,
    OrphanScriptSubrecord,
    UnknownSubrecord,
}

impl Rejection {
    pub fn tag(&self) -> &'static str {
        match self {
            Rejection::UnresolvedRecordIdentity => "unresolved_record_identity",
            Rejection::MissingRequiredSubrecord => "missing_required_subrecord",
            Rejection::DuplicateSubrecord => "duplicate_subrecord",
            Rejection::MalformedSubrecord => "malformed_subrecord",
            Rejection::UnknownPackageType => "unknown_package_type",
            Rejection::UnknownUnionType => "unknown_union_type",
            Rejection::DuplicateConditionCompanion => "duplicate_condition_companion",
            Rejection::OrphanConditionCompanion => "orphan_condition_companion",
            Rejection::MalformedScriptBlock => "malformed_script_block",
            Rejection::OrphanScriptSubrecord => "orphan_script_subrecord",
            Rejection::UnknownSubrecord => "unknown_subrecord",
        }
    }
}

/// `Ok` with the inventory when accepted, `Err` with every rejection.
pub fn classify_legacy_pack(view: &PackView, family: Family) -> Result<Inventory, Vec<Rejection>> {
    let mut rejections = Vec::new();
    for (sig, _) in &view.fields {
        if !is_known_subrecord(sig) {
            rejections.push(Rejection::UnknownSubrecord);
        }
    }
    let pkdt = unique_required(view, b"PKDT", &mut rejections, parse_pkdt);
    let schedule = unique_required(view, b"PSDT", &mut rejections, parse_schedule);
    let conditions = classify_conditions(view, &mut rejections);
    let raw_reference_plugin = audited_raw_reference_plugin(view, family);
    let mut unions = Vec::new();
    for (sig, value) in view.fields.iter().filter(|(s, _)| matches!(s, b"PLDT" | b"PLD2" | b"PTDT" | b"PTD2")) {
        match parse_union(sig, value, raw_reference_plugin) {
            Ok(u) => unions.push(u),
            Err(r) => rejections.push(r),
        }
    }
    let (scripts, owned) = classify_scripts(view, &mut rejections);
    for (j, (sig, _)) in view.fields.iter().enumerate() {
        if is_script_member(sig) && !owned[j] {
            rejections.push(Rejection::OrphanScriptSubrecord);
        }
    }
    let (type_specific, patrol_data) = classify_type_specific(view, &mut rejections);
    match (pkdt, schedule) {
        (Some(pkdt), Some(schedule)) if rejections.is_empty() => {
            Ok(Inventory { source: family, package_type_code: pkdt.package_type_code, package_type: pkdt.package_type, pkdt, schedule, conditions, unions, scripts, type_specific, patrol_data })
        }
        _ => Err(rejections),
    }
}

/// The package type of the record's single `PKDT`.
pub fn legacy_pack_type_hint(view: &PackView) -> Option<(u8, LegacyPackType)> {
    let mut all = view.fields.iter().filter(|(s, _)| s == b"PKDT");
    let (_, v) = all.next()?;
    if all.next().is_some() {
        return None;
    }
    parse_pkdt(v).ok().map(|p| (p.package_type_code, p.package_type))
}

fn unique_required<T>(view: &PackView, sig: &[u8; 4], rejections: &mut Vec<Rejection>, parse: fn(&Fv) -> Result<T, Rejection>) -> Option<T> {
    let found: Vec<&Fv> = view.fields.iter().filter(|(s, _)| s == sig).map(|(_, v)| v).collect();
    match found.as_slice() {
        [] => {
            rejections.push(Rejection::MissingRequiredSubrecord);
            None
        }
        [v] => parse(v).map_err(|r| rejections.push(r)).ok(),
        _ => {
            rejections.push(Rejection::DuplicateSubrecord);
            None
        }
    }
}

fn parse_pkdt(value: &Fv) -> Result<Pkdt, Rejection> {
    let b = value.bytes().filter(|b| matches!(b.len(), 4 | 8 | LEGACY_PKDT_LEN)).ok_or(Rejection::MalformedSubrecord)?;
    // Oblivion's oldest 561 packages: u16 flags, u8 type, filler.
    if b.len() == 4 {
        let package_type = LegacyPackType::from_code(b[2]).ok_or(Rejection::UnknownPackageType)?;
        return Ok(Pkdt { general_flags: u32::from(u16_at(b, 0)), package_type_code: b[2], package_type, fallout_behavior_flags: 0, type_specific_flags: 0 });
    }
    let long = b.len() == LEGACY_PKDT_LEN;
    let type_specific_flags = if long { u16_at(b, 8) } else { 0 };
    let package_type = LegacyPackType::from_code(b[4]).ok_or(Rejection::UnknownPackageType)?;
    Ok(Pkdt {
        general_flags: u32_at(b, 0),
        package_type_code: b[4],
        package_type,
        fallout_behavior_flags: u16_at(b, 6),
        type_specific_flags,
    })
}

fn parse_schedule(value: &Fv) -> Result<Schedule, Rejection> {
    let b = value.bytes().filter(|b| b.len() == LEGACY_PSDT_LEN).ok_or(Rejection::MalformedSubrecord)?;
    Ok(Schedule { month: b[0] as i8, day_of_week: b[1] as i8, date: b[2] as i8, hour: b[3] as i8, duration_hours: i32::from_le_bytes(b[4..8].try_into().unwrap()) })
}

fn classify_conditions(view: &PackView, rejections: &mut Vec<Rejection>) -> usize {
    let f = &view.fields;
    let mut conditions = 0;
    let mut index = 0;
    while index < f.len() {
        match &f[index].0 {
            b"CTDA" | b"CTDT" => {
                if !matches!(value_size(&f[index].1), Some(LEGACY_OLD_CTDA_LEN | 24 | LEGACY_CTDA_LEN)) {
                    rejections.push(Rejection::MalformedSubrecord);
                }
                let (mut cis1, mut cis2) = (false, false);
                index += 1;
                while index < f.len() && matches!(&f[index].0, b"CIS1" | b"CIS2") {
                    let present = if &f[index].0 == b"CIS1" { &mut cis1 } else { &mut cis2 };
                    if *present {
                        rejections.push(Rejection::DuplicateConditionCompanion);
                    }
                    if !is_text_payload(&f[index].1) {
                        rejections.push(Rejection::MalformedSubrecord);
                    }
                    *present = true;
                    index += 1;
                }
                conditions += 1;
                continue;
            }
            b"CIS1" | b"CIS2" => rejections.push(Rejection::OrphanConditionCompanion),
            _ => {}
        }
        index += 1;
    }
    conditions
}

/// The plugin raw union references of the three audited FNV packages resolve into (the source's own).
fn audited_raw_reference_plugin(view: &PackView, family: Family) -> Option<u16> {
    if family != Family::Fnv || !view.plugin.eq_ignore_ascii_case(AUDITED_SOURCE_PLUGIN) {
        return None;
    }
    let eid = view.editor_id.as_deref()?;
    let local = view.source.local;
    let exact = (local == RENOLDS_PATROL_PACK_LOCAL && eid.eq_ignore_ascii_case("TechaticupNCRRenoldsPatrolPackage"))
        || (local == TEC_MINE_HOSTAGE_ESCAPE_LOCAL && eid.eq_ignore_ascii_case("TecMineHostageEscape"))
        || (local == RENOLDS_DIALOGUE_PACK_LOCAL && eid.eq_ignore_ascii_case("TechaticupNCRRenoldsDialoguePackage"));
    exact.then_some(view.source.plugin)
}

fn parse_union(sig: &[u8; 4], value: &Fv, raw_reference_plugin: Option<u16>) -> Result<Union, Rejection> {
    let is_location = matches!(sig, b"PLDT" | b"PLD2");
    let expected: &[usize] = if is_location { &[LEGACY_LOCATION_LEN] } else { &[12, LEGACY_TARGET_LEN] };
    let (type_code, payload_value, payload_is_reference, source_form_key, radius, trailing) = match value {
        Fv::Bytes(b) if expected.contains(&b.len()) => {
            let type_code = u32_at(b, 0);
            let payload = u32_at(b, 4);
            let reference_typed = if is_location { matches!(type_code, 0 | 1 | 4) } else { matches!(type_code, 0 | 1) };
            let key = raw_reference_plugin.filter(|_| reference_typed && payload != 0 && payload & 0xFF00_0000 == 0).map(|plugin| FormKey { plugin, local: payload });
            (type_code, payload, key.is_some(), key, i32_at(b, 8), !is_location && b.len() == LEGACY_TARGET_LEN && u32_at(b, 12) != 0)
        }
        Fv::Union { type_code, payload, radius, unknown } => {
            let is_ref = matches!(**payload, Fv::Fk(_));
            let key = match **payload {
                Fv::Fk(k) if k.local != 0 => Some(k),
                _ => None,
            };
            let value = numeric_value(payload).unwrap_or(u64::from(is_ref));
            let radius = i32::try_from(*radius).map_err(|_| Rejection::MalformedSubrecord)?;
            (*type_code, u32::try_from(value).unwrap_or(u32::MAX), is_ref, key, radius, unknown.is_some_and(|u| u != 0))
        }
        _ => return Err(Rejection::MalformedSubrecord),
    };
    let reference = || Payload::Reference { present: payload_is_reference || payload_value != 0, source_form_key };
    let (union_kind, payload) = if is_location {
        use LocationType::*;
        let t = match type_code {
            0 => NearReference,
            1 => InCell,
            2 => NearCurrentLocation,
            3 => NearEditorLocation,
            4 => ObjectId,
            5 => ObjectType,
            6 => NearLinkedReference,
            7 => AtPackageLocation,
            _ => return Err(Rejection::UnknownUnionType),
        };
        let payload = match t {
            NearReference | InCell | ObjectId => reference(),
            ObjectType => Payload::ObjectType { value: payload_value },
            _ => Payload::Implicit,
        };
        (UnionKind::Location(t), payload)
    } else {
        use TargetType::*;
        let t = match type_code {
            0 => SpecificReference,
            1 => ObjectId,
            2 => ObjectType,
            3 => LinkedReference,
            _ => return Err(Rejection::UnknownUnionType),
        };
        let payload = match t {
            SpecificReference | ObjectId => reference(),
            ObjectType => Payload::ObjectType { value: payload_value },
            LinkedReference => Payload::Implicit,
        };
        (UnionKind::Target(t), payload)
    };
    Ok(Union { sig: *sig, type_code, union_kind, payload, radius_or_distance: radius, trailing_unknown_nonzero: trailing })
}

fn classify_scripts(view: &PackView, rejections: &mut Vec<Rejection>) -> (Vec<Script>, Vec<bool>) {
    let markers: Vec<usize> = view.fields.iter().enumerate().filter(|(_, (s, _))| SCRIPT_MARKERS.contains(s)).map(|(i, _)| i).collect();
    let mut owned = vec![false; view.fields.len()];
    let mut scripts = Vec::new();
    for (k, &start) in markers.iter().enumerate() {
        let end = markers.get(k + 1).copied().unwrap_or(view.fields.len());
        owned[start..end].fill(true);
        match parse_script_block(&view.fields[start..end]) {
            Ok(s) => scripts.push(s),
            Err(r) => rejections.push(r),
        }
    }
    (scripts, owned)
}

fn parse_script_block(fields: &[([u8; 4], Fv)]) -> Result<Script, Rejection> {
    let event = match &fields[0].0 {
        b"POBA" => ScriptEvent::OnBegin,
        b"POEA" => ScriptEvent::OnEnd,
        _ => ScriptEvent::OnChange,
    };
    let err = Rejection::MalformedScriptBlock;
    if value_size(&fields[0].1) != Some(0) {
        return Err(err);
    }
    for (sig, v) in &fields[1..] {
        let valid = match sig {
            b"INAM" | b"TNAM" | b"SCRO" => matches!(v, Fv::None | Fv::Fk(_) | Fv::Uint(_) | Fv::Int(_)) || matches!(v, Fv::Bytes(b) if b.len() == 4),
            b"SCDA" => matches!(v, Fv::Bytes(_)),
            b"SCTX" => matches!(v, Fv::Bytes(_) | Fv::Str(_)),
            b"SLSD" => matches!(v, Fv::Bytes(b) if b.len() == 24) || matches!(v, Fv::Struct | Fv::Union { .. }),
            b"SCVR" => is_text_payload(v),
            b"SCRV" => numeric_value(v).is_some() || matches!(v, Fv::Bytes(b) if b.len() == 4),
            b"SCHR" => true,
            _ => return Err(err),
        };
        if !valid {
            return Err(err);
        }
    }
    let count = |sig: &[u8; 4]| fields.iter().filter(|(s, _)| s == sig).count();
    let headers: Vec<&Fv> = fields.iter().filter(|(s, _)| s == b"SCHR").map(|(_, v)| v).collect();
    if headers.len() != 1 {
        return Err(err);
    }
    let (refs, compiled_size, vars) = match headers[0] {
        Fv::Bytes(b) if b.len() == LEGACY_SCHR_LEN => (u32_at(b, 4), u32_at(b, 8), u32_at(b, 12)),
        _ => return Err(err),
    };
    if count(b"SCDA") > 1 || count(b"SCTX") > 1 {
        return Err(err);
    }
    let size_of = |sig: &[u8; 4]| fields.iter().find(|(s, _)| s == sig).and_then(|(_, v)| value_size(v)).unwrap_or(0);
    let (compiled, source) = (size_of(b"SCDA"), size_of(b"SCTX"));
    let (slsd, scvr, scro, scrv) = (count(b"SLSD"), count(b"SCVR"), count(b"SCRO"), count(b"SCRV"));
    let idle = fields.iter().any(|(s, v)| s == b"INAM" && value_nonzero(v));
    let topic = fields.iter().any(|(s, v)| s == b"TNAM" && value_nonzero(v));
    Ok(Script {
        event,
        requires_port: compiled != 0 || source != 0 || slsd != 0 || scvr != 0 || scro != 0 || scrv != 0 || idle || topic,
        compiled_size_matches: compiled_size as usize == compiled,
        reference_count_matches: refs as usize == scro + scrv,
        variable_count_matches: vars as usize == slsd && slsd == scvr,
    })
}

fn classify_type_specific(view: &PackView, rejections: &mut Vec<Rejection>) -> (Vec<TypeSpecific>, Option<Patrol>) {
    let mut inventory = Vec::new();
    let mut patrol = None;
    for sig in TYPE_SPECIFIC_SIGS {
        let found: Vec<&Fv> = view.fields.iter().filter(|(s, _)| *s == sig).map(|(_, v)| v).collect();
        if found.is_empty() {
            continue;
        }
        if found.len() > 1 {
            rejections.push(Rejection::DuplicateSubrecord);
        }
        let expected = expected_type_specific_size(&sig);
        let sizes: &[usize] = match &sig {
            b"PKPT" => &[1, 2],
            b"PKDD" => &[12, 16, 20, 24],
            _ => std::slice::from_ref(&expected),
        };
        let mut observed_sizes = Vec::new();
        for v in &found {
            let observed = if matches!(v, Fv::Struct | Fv::Union { .. }) { Some(expected) } else { value_size(v) };
            if !observed.is_some_and(|s| sizes.contains(&s)) {
                rejections.push(Rejection::MalformedSubrecord);
            }
            observed_sizes.push(observed.unwrap_or(0));
        }
        if &sig == b"PKW3" && found.len() == 1 && !matches!(found[0], Fv::Bytes(b) if b.len() == LEGACY_PKW3_LEN) {
            rejections.push(Rejection::MalformedSubrecord);
        }
        if &sig == b"PKPT" && found.len() == 1 {
            match found[0] {
                Fv::Bytes(b) if matches!(b.len(), 1 | 2) => patrol = Some(Patrol { repeatable: b[0] != 0, unused_byte_nonzero: b.get(1).is_some_and(|x| *x != 0) }),
                _ => rejections.push(Rejection::MalformedSubrecord),
            }
        }
        inventory.push(TypeSpecific { sig, count: found.len(), observed_sizes });
    }
    (inventory, patrol)
}

fn expected_type_specific_size(sig: &[u8; 4]) -> usize {
    match sig {
        b"PKED" | b"PUID" | b"PKAM" => 0,
        b"PKPT" => 2,
        b"PKW3" => LEGACY_PKW3_LEN,
        b"PKDD" => 24,
        _ => 4,
    }
}

fn is_known_subrecord(sig: &[u8; 4]) -> bool {
    matches!(
        sig,
        b"EDID" | b"PKDT" | b"PLDT" | b"PLD2" | b"PSDT" | b"PTDT" | b"PTD2" | b"CTDA" | b"CTDT" | b"CIS1" | b"CIS2" | b"IDLF" | b"IDLC" | b"IDLT" | b"IDLA" | b"IDLB" | b"CNAM" | b"PKED" | b"PKE2" | b"PKFD" | b"PKPT" | b"PKW3" | b"PUID"
            | b"PKAM" | b"PKDD" | b"POBA" | b"POEA" | b"POCA" | b"INAM" | b"SCHR" | b"SCDA" | b"SCTX" | b"SLSD" | b"SCVR" | b"SCRO" | b"SCRV" | b"TNAM"
    )
}

fn is_script_member(sig: &[u8; 4]) -> bool {
    matches!(sig, b"INAM" | b"SCHR" | b"SCDA" | b"SCTX" | b"SLSD" | b"SCVR" | b"SCRO" | b"SCRV" | b"TNAM")
}

pub fn numeric_value(v: &Fv) -> Option<u64> {
    match v {
        Fv::Uint(x) => Some(*x),
        Fv::Int(x) => u64::try_from(*x).ok(),
        Fv::Bool(x) => Some(u64::from(*x)),
        Fv::None => Some(0),
        _ => None,
    }
}

fn value_nonzero(v: &Fv) -> bool {
    match v {
        Fv::None => false,
        Fv::Bool(x) => *x,
        Fv::Int(x) => *x != 0,
        Fv::Uint(x) => *x != 0,
        Fv::Float(x) => *x != 0.0,
        Fv::Bytes(b) => b.iter().any(|x| *x != 0),
        Fv::Fk(k) => k.local != 0,
        Fv::Str(_) | Fv::List | Fv::Struct | Fv::Union { .. } => true,
    }
}

fn value_size(v: &Fv) -> Option<usize> {
    match v {
        Fv::None => Some(0),
        Fv::Bool(_) => Some(1),
        Fv::Int(_) | Fv::Uint(_) | Fv::Float(_) | Fv::Fk(_) => Some(4),
        Fv::Str(s) => Some(s.len() + 1),
        Fv::Bytes(b) => Some(b.len()),
        Fv::List | Fv::Struct | Fv::Union { .. } => None,
    }
}

fn is_text_payload(v: &Fv) -> bool {
    match v {
        Fv::Str(_) => true,
        Fv::Bytes(b) => b.last() == Some(&0) && std::str::from_utf8(&b[..b.len() - 1]).is_ok(),
        _ => false,
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CorpusReport {
    pub total_records: usize,
    pub fnv_records: usize,
    pub fo3_records: usize,
    pub oblivion_records: usize,
    pub accepted_records: usize,
    pub rejected_records: usize,
    pub by_type: BTreeMap<u8, usize>,
    pub exact_audited_coverage: bool,
}

impl CorpusReport {
    pub fn add(&mut self, family: Family, result: &Result<Inventory, Vec<Rejection>>) {
        self.total_records += 1;
        match family {
            Family::Fnv => self.fnv_records += 1,
            Family::Fo3 => self.fo3_records += 1,
            Family::Oblivion => self.oblivion_records += 1,
        }
        match result {
            Ok(inv) => {
                self.accepted_records += 1;
                *self.by_type.entry(inv.package_type_code).or_default() += 1;
            }
            Err(_) => self.rejected_records += 1,
        }
        self.exact_audited_coverage = self.oblivion_records == 0 && exact_audited_pack_coverage(self.fnv_records, self.fo3_records);
    }
}

pub fn u16_at(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes(b[o..o + 2].try_into().unwrap())
}

pub fn u32_at(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}

pub fn i32_at(b: &[u8], o: usize) -> i32 {
    i32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}
