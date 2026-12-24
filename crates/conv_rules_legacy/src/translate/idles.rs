//! Source creature IDLEs: the admission-time shape check, the admit-time lowering of an IDLE a creature route selected, and the
//! serial pass's condition rewrite. `admit_creature_dependency` leaves an [`IdleBinding`] on each admitted IDLE with the behavior
//! path and event already resolved; [`lower_admitted_idle`] only applies it.

use conv_core::error::ConversionError;
use std::collections::BTreeMap;

use conv_translate::driver::mapper::Mapper;
use conv_translate::driver::Cand;
use conv_translate::site::FormKey;
use conv_translate::world::{Outcome, World};

use super::conditions::{never_condition, normalize_condition, reference_slots, translate_condition_function};
use super::fields::{edit, view, Entry, V};
use super::idle_lists::IdleLists;
use super::lane_a::raw_key;
use super::mgef::u32_at;
use super::named::{fit, N, NULL};
use super::serial::{Diag, Normalized};
use super::Family;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IdleBinding {
    pub source_kf: String,
    pub previous: Option<FormKey>,
    pub behavior_path: String,
    pub event: String,
    /// A human idle retargeted to the FO4 human skeleton: the clip an FO4 dynamic idle plays (`GNAM`, read by
    /// the human graph's `dyn_Activation` route), standalone like FO4's own (no parent, `Loose`).
    pub dynamic_clip: Option<String>,
    /// Only a script, package or line starts it: the conditions FO4 cannot express, which only steer the engine's own pick,
    /// go, and so does the parent, which may stay unconverted for the same reason.
    pub on_command: bool,
}

/// The IDLEs something names, rather than the engine picking them by their conditions.
pub struct NamedIdles {
    played: std::collections::BTreeSet<String>,
    started: std::collections::HashSet<FormKey>,
    listed: std::collections::HashSet<FormKey>,
}

impl NamedIdles {
    pub fn of_source(world: &World, family: Family) -> Self {
        let (mut played, mut started) = (std::collections::BTreeSet::new(), std::collections::HashSet::new());
        for sig in [*b"SCPT", *b"INFO", *b"QUST", *b"PACK", *b"TERM"].into_iter().filter(|_| family != Family::Oblivion) {
            for &id in world.source.form_ids(&sig) {
                let Some(rec) = world.source.read(id) else { continue };
                // An unreadable PlayIdle layout leaves that script's own receipt.
                if let Ok(found) = super::creatures::classify::compiled_playidle_names(rec.subs.iter().filter(|s| s.sig == *b"SCDA").map(|s| s.data.as_slice())) {
                    played.extend(found);
                }
                let starts: &[[u8; 4]] = match &sig {
                    b"PACK" => &[*b"INAM"],
                    b"INFO" => &[*b"SNAM", *b"LNAM"],
                    _ => &[],
                };
                started.extend(rec.subs.iter().filter(|s| starts.contains(&s.sig) && s.data.len() == 4).filter_map(|s| raw_key(world, u32_at(&s.data, 0))));
            }
        }
        NamedIdles { played, started, listed: IdleLists::of_source(world, family).idles().collect() }
    }

    /// A script, a package's own event or a spoken line starts it.
    pub fn commanded(&self, key: FormKey, editor_id: &str) -> bool {
        self.played.contains(&editor_id.to_ascii_lowercase()) || self.started.contains(&key)
    }

    /// A package or an idle marker lists it.
    pub fn listed(&self, key: FormKey) -> bool {
        self.listed.contains(&key)
    }
}

/// The reasons an IDLE is not a shape the lowering understands (empty: ready). FO3/FNV: `ANAM` = parent + previous, `DATA` =
/// 6/8 bytes of loop/replay data, `CTDA` 28 (`CTDT` 20). Oblivion: `ANAM` = one animation-group byte, `DATA` = parent +
/// previous, `CTDA` 24 (`CTDT` 20).
pub fn classify_legacy_idle(c: &Cand, family: Family) -> Vec<String> {
    let mut reasons = std::collections::BTreeSet::new();
    if c.rec.sig != *b"IDLE" {
        reasons.insert("legacy_idle_wrong_signature");
    }
    let tes4 = family == Family::Oblivion;
    let (anam_len, ctda_len) = if tes4 { (1, 24) } else { (8, 28) };
    let (mut eids, mut models, mut anams, mut datas) = (0, 0, 0, 0);
    for e in view(c) {
        let len = e.raw().map(<[u8]>::len);
        let is_str = matches!(e.v(), V::Str(_));
        match &e.sig {
            b"EDID" if is_str => eids += 1,
            b"MODL" if is_str => models += 1,
            b"MODB" if len == Some(4) => {}
            b"ANAM" if len == Some(anam_len) => anams += 1,
            b"DATA" if len == Some(8) || !tes4 && len == Some(6) => datas += 1,
            b"CTDA" | b"CTDT" if len == Some(20) || len == Some(ctda_len) => {}
            b"EDID" | b"MODL" | b"MODB" | b"ANAM" | b"DATA" | b"CTDA" | b"CTDT" => {
                reasons.insert("legacy_idle_field_shape_unverified");
            }
            _ => {
                reasons.insert("legacy_idle_subrecord_unverified");
            }
        }
    }
    if eids != 1 || models > 1 || anams != 1 || datas != 1 {
        reasons.insert("legacy_idle_field_multiplicity_unverified");
    }
    reasons.into_iter().map(str::to_string).collect()
}

fn links_sig(family: Family) -> &'static [u8; 4] {
    if family == Family::Oblivion { b"DATA" } else { b"ANAM" }
}

/// (source key, locator) of the parent/previous links and condition slots.
pub fn legacy_idle_embedded_references(world: &World, c: &Cand, family: Family) -> Result<Vec<(FormKey, String)>, ConversionError> {
    if c.rec.sig != *b"IDLE" {
        return Ok(Vec::new());
    }
    let links = links_sig(family);
    let label = String::from_utf8_lossy(links).to_string();
    let lower = label.to_ascii_lowercase();
    let mut out = Vec::new();
    let mut animation_index = 0usize;
    let mut condition_indices = BTreeMap::<[u8; 4], usize>::new();
    for e in view(c) {
        match &e.sig {
            sig if sig == links => {
                let b = e.raw().filter(|b| b.len() == 8).ok_or_else(|| ConversionError::InvalidData(format!("legacy_idle_{lower}_shape_unverified")))?;
                for (off, name) in [(0usize, "parent"), (4usize, "previous")] {
                    let raw = u32_at(b, off);
                    if raw == 0 {
                        continue;
                    }
                    let key = raw_key(world, raw).ok_or_else(|| ConversionError::InvalidData(format!("legacy_idle_unresolved_{lower}_{name}_formid_{raw:08x}")))?;
                    out.push((key, format!("{label}[{animation_index}].{name}@{off}")));
                }
                animation_index += 1;
            }
            sig @ (b"CTDA" | b"CTDT") => {
                let name = String::from_utf8_lossy(sig).to_string();
                let index = condition_indices.entry(*sig).or_default();
                let condition_index = *index;
                *index += 1;
                let slots = e.raw().and_then(|b| reference_slots(b, family)).ok_or_else(|| ConversionError::InvalidData(format!("legacy_idle_{}_shape_unverified", name.to_ascii_lowercase())))?;
                for (field, off, raw) in slots.into_iter().filter(|s| s.2 != 0) {
                    let key = raw_key(world, raw).ok_or_else(|| ConversionError::InvalidData(format!("legacy_idle_unresolved_ctda_{field}_formid_{raw:08x}")))?;
                    out.push((key, format!("{name}[{condition_index}].{field}@{off}")));
                }
            }
            _ => {}
        }
    }
    if animation_index != 1 {
        return Err(ConversionError::InvalidData(format!("legacy_idle_{lower}_multiplicity_unverified")));
    }
    Ok(out)
}

fn path_key(value: &str) -> String {
    let value = value.replace('\\', "/").to_ascii_lowercase();
    value.strip_prefix("meshes/").unwrap_or(&value).to_string()
}

/// An IDLE with an [`IdleBinding`] is rebuilt into the FO4 shape; an error fails the record (`source_creature_idle:`). An
/// admitted IDLM keeps the idles the run writes. An admitted ANIO swaps the idle it belongs to (`DATA`) for FO4's unload event.
pub fn lower_admitted_idle(world: &World, c: &mut Cand, family: Family, lists: &IdleLists) -> Outcome {
    if c.rec.sig == *b"ANIO" && c.note::<super::lane_c::Admitted>().is_some() {
        edit(c, |entries| {
            entries.retain(|e| matches!(&e.sig, b"EDID" | b"MODL"));
            if let Some(name) = entries.iter_mut().find(|e| e.is(b"EDID")).filter(|_| family == Family::Oblivion) {
                *name = Entry::str(b"EDID", &held_object_name(&name.text().unwrap_or_default(), &world.config.source_game));
            }
            entries.push(Entry::str(b"BNAM", ANIM_OBJECT_UNLOAD));
        });
        return Outcome::KEEP;
    }
    if c.rec.sig == *b"IDLM"
        && c.note::<super::lane_c::Admitted>().is_some()
        && let Some(list) = lists.markers.get(&c.source)
    {
        edit(c, |entries| {
            entries.retain(|e| matches!(&e.sig, b"EDID" | b"OBND"));
            entries.extend(list.entries());
        });
        return Outcome::KEEP;
    }
    let Some(binding) = c.note::<IdleBinding>().cloned() else { return Outcome::KEEP };
    match lower_source_idle(world, c, &binding, family) {
        Ok(()) => Outcome::KEEP,
        Err(e) => Outcome::fail(format!("source_creature_idle:{e}")),
    }
}

pub fn unlowerable_condition(c: &Cand, family: Family) -> Option<u16> {
    view(c)
        .into_iter()
        .filter(|e| e.is(b"CTDA") || e.is(b"CTDT"))
        .filter_map(|e| e.raw().filter(|b| matches!(b.len(), 20 | 24 | 28) && idle_constant_row(b).is_none()).map(|b| u16::from_le_bytes(b[8..10].try_into().unwrap())))
        .find(|&function| translate_condition_function(family, function).is_none())
}

const MENU_MODE: u16 = 36;
const GET_USED_ITEM_LEVEL: u16 = 258;

/// A legacy IDLE row that always reads 0 here, as the constant FO4 row it is: `MenuMode` (the root of every wolf idle), since
/// the game picks an idle only with no menu open, and `GetUsedItemLevel`, since FO4 picks none for the item being taken, so it
/// stays the ground pickup a marker or script asks for. `None` for any other row, or one compared against a global.
fn idle_constant_row(row: &[u8]) -> Option<[u8; conv_fnv_scripting::fnv_conditions::FO4_CTDA_LEN]> {
    if !matches!(u16::from_le_bytes(row[8..10].try_into().unwrap()), MENU_MODE | GET_USED_ITEM_LEVEL) || row[0] & 0x04 != 0 {
        return None;
    }
    let value = f32::from_le_bytes(row[4..8].try_into().unwrap());
    let holds = conv_fnv_scripting::fnv_conditions::compare_condition(row[0] >> 5, 0.0, value)?;
    Some(conv_fnv_scripting::fnv_conditions::constant_row(row[0], holds))
}

pub fn lower_source_idle(world: &World, c: &mut Cand, binding: &IdleBinding, family: Family) -> Result<(), ConversionError> {
    if c.rec.sig != *b"IDLE" {
        return Err(ConversionError::InvalidData("source idle binding has a non-IDLE record".into()));
    }
    let container = !binding.source_kf.to_ascii_lowercase().ends_with(".kf");
    let tes4 = family == Family::Oblivion;
    let links = |b: &[u8]| -> Result<Entry, ConversionError> {
        if b.len() != 8 {
            return Err(ConversionError::InvalidData("source IDLE links must contain parent and previous".into()));
        }
        let parent = match u32_at(b, 0) {
            _ if binding.dynamic_clip.is_some() || binding.on_command => NULL,
            0 => NULL,
            raw => N::Fk(raw_key(world, raw).ok_or_else(|| ConversionError::InvalidData(format!("source IDLE parent {raw:08X} has no load-order owner")))?),
        };
        let previous = binding.previous.map_or(NULL, N::Fk);
        Ok(fit(world, b"IDLE", b"ANAM", &[("parent", parent), ("previous", previous)]))
    };
    let list_rows = (tes4 && binding.dynamic_clip.is_some())
        .then(|| super::idle_lists::oblivion_list_rows(world, c.source).ok_or(ConversionError::InvalidData("source IDLE never plays on a package".into())))
        .transpose()?;
    edit(c, |entries| {
        let mut fields = Vec::new();
        if let Some(rows) = &list_rows {
            fields.extend(rows.iter().map(|row| Entry::bytes(b"CTDA", row)));
        }
        for e in entries.iter() {
            match &e.sig {
                b"EDID" => fields.insert(0, e.clone()),
                b"CTDA" | b"CTDT" if list_rows.is_some() => {}
                b"CTDA" | b"CTDT" => {
                    let b = e.raw().ok_or(ConversionError::InvalidData("source IDLE condition is not raw".into()))?;
                    if !matches!(b.len(), 20 | 24 | 28) {
                        return Err(ConversionError::Unsupported("source IDLE condition length is unsupported".into()));
                    }
                    if let Some(row) = idle_constant_row(b) {
                        fields.push(Entry::bytes(&e.sig, &row));
                        continue;
                    }
                    let function = u16::from_le_bytes(b[8..10].try_into().unwrap());
                    if translate_condition_function(family, function).is_none() {
                        if binding.on_command {
                            continue;
                        }
                        return Err(ConversionError::InvalidData(format!("source IDLE condition {function} has no equivalent target function")));
                    }
                    fields.push(e.clone());
                }
                b"MODL" => {
                    let path = e.text().ok_or(ConversionError::InvalidData("source IDLE model is not a path".into()))?;
                    if path_key(&path) != path_key(&binding.source_kf) {
                        return Err(ConversionError::InvalidData("source IDLE path changed after admission".into()));
                    }
                }
                // TES4's ANAM is the animation-group section; the FO3/FNV lowering below zeroes it too.
                b"ANAM" if tes4 => {}
                b"ANAM" => fields.push(links(e.raw().ok_or(ConversionError::InvalidData("source IDLE ANAM is not raw".into()))?)?),
                b"DATA" if tes4 => {
                    fields.push(links(e.raw().ok_or(ConversionError::InvalidData("source IDLE DATA is not raw".into()))?)?);
                    // TES4 has no loop counts, replay delay or no-attacking flag.
                    fields.push(Entry::bytes(b"DATA", &[0, 0, u8::from(container || binding.dynamic_clip.is_some()), 0, 0, 0]));
                }
                b"DATA" => {
                    let b = e.raw().ok_or(ConversionError::InvalidData("source IDLE DATA is not raw".into()))?;
                    if !matches!(b.len(), 6 | 8) {
                        return Err(ConversionError::Unsupported("source IDLE DATA length is unsupported".into()));
                    }
                    let flags = b.get(6).copied().unwrap_or(0);
                    let loose = container || binding.dynamic_clip.is_some();
                    fields.push(Entry::bytes(b"DATA", &[b[1], b[2], ((flags & 1) << 2) | u8::from(loose), 0, b[4], b[5]]));
                }
                b"MODB" => {}
                other => return Err(ConversionError::Unsupported(format!("source IDLE field {} is unsupported", String::from_utf8_lossy(other)))),
            }
        }
        let at = fields.iter().position(|e| e.is(b"ANAM")).unwrap_or(fields.len());
        // Explicit FO4 idles dispatch ENAM on the actor's graph (AIProcess::SetupSpecialIdle); every
        // claiming rig installs this same event, so DNAM can use a stable representative.
        let (dnam, enam) = if container { ("", "") } else { (binding.behavior_path.as_str(), binding.event.as_str()) };
        fields.splice(at..at, [Entry::str(b"DNAM", dnam), Entry::str(b"ENAM", enam)]);
        if let Some(clip) = &binding.dynamic_clip {
            fields.push(Entry::str(b"GNAM", clip));
        }
        *entries = fields;
        Ok(())
    })
}

/// FO4's own standalone human idles (`IdleClapping`, `Salute`): the human root graph routes this event to its
/// dynamic animation generator, which plays the IDLE's `GNAM` clip.
pub const HUMAN_IDLE_BEHAVIOR: &str = "Actors\\Character\\Behaviors\\RaiderRootBehavior.hkx";
pub const HUMAN_IDLE_EVENT: &str = "dyn_Activation";
/// FO4's own endless standalone idles (`IdleStandInPlaceLoop`, its lock picking markers).
pub const HUMAN_IDLE_LOOP_EVENT: &str = "dyn_ActivationLoop";
pub(crate) const HUMAN_KF_ROOT: &str = "characters\\_male\\";
pub const ANIM_OBJECT_UNLOAD: &str = "AnimObjUnequip";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HumanIdle {
    pub key: FormKey,
    pub editor_id: String,
    pub source_kf: String,
    pub clip: String,
    pub event: &'static str,
    pub on_command: bool,
    /// Skyrim's way off a cart: the clip travels as Skyrim's does and raises this event as it ends, which quests wait for.
    pub climbs_down: Option<&'static str>,
    /// The ANIOs (key, converted EditorID) the actor holds meanwhile. FO4 loads one only from the clip, by EditorID.
    pub holds: Vec<(FormKey, String)>,
    /// The actor turns its head to whom it looks at meanwhile. FO4's endless idles hold the head still unless the clip asks.
    /// Skyrim's graph says so here; an FNV or FO3 clip says so itself.
    pub head_tracks: bool,
}

/// The EditorID of a converted TES anim object. FO4 finds one by name alone and takes the last plugin's, so names FO4 already
/// uses are avoided.
pub fn held_object_name(editor_id: &str, source_game: &str) -> String {
    format!("{editor_id}{source_game}")
}

pub fn own_clip(stem: &str, editor_id: &str, holds: &[(FormKey, String)]) -> String {
    let end = stem.len().saturating_sub(4);
    let stem = if stem.get(end..).is_some_and(|extension| extension.eq_ignore_ascii_case(".hkx")) { &stem[..end] } else { stem };
    if holds.is_empty() { format!("{stem}.hkx") } else { format!("{stem}_{editor_id}.hkx") }
}

fn held_objects(world: &World, family: Family) -> std::collections::HashMap<FormKey, Vec<(FormKey, String)>> {
    let mut out: std::collections::HashMap<_, Vec<_>> = Default::default();
    for &id in world.source.form_ids(b"ANIO") {
        let (Some(key), Some(rec)) = (world.source_key(id), world.source.read(id)) else { continue };
        let text = |sig: &[u8; 4]| rec.first(sig).map(conv_translate::default::zstring).filter(|text| !text.is_empty());
        let idle = rec.first(b"DATA").filter(|data| data.len() == 4).and_then(|data| raw_key(world, u32_at(data, 0)));
        if let (Some(editor_id), Some(_), Some(idle)) = (text(b"EDID"), text(b"MODL"), idle) {
            let name = if family == Family::Oblivion { held_object_name(&editor_id, &world.config.source_game) } else { editor_id };
            out.entry(idle).or_default().push((key, name));
        }
    }
    out
}

/// The human IDLEs (`Characters\_Male\*.kf`, not admitted for a creature) something plays, in source order. One only a list
/// names stays unconverted when FO4 has no function for a condition of it.
pub fn human_idles(world: &World, records: &[Cand], family: Family, admitted: &std::collections::HashSet<FormKey>, namespace: &str) -> Vec<HumanIdle> {
    const ENDLESS: u8 = 0xFF;
    let named = NamedIdles::of_source(world, family);
    let tes4 = family == Family::Oblivion;
    let mut held = held_objects(world, family);
    let mut out = Vec::new();
    for c in records.iter().filter(|c| c.source_sig == *b"IDLE" && !admitted.contains(&c.source)) {
        let entries = view(c);
        let text = |sig: &[u8; 4]| entries.iter().find(|e| e.is(sig)).and_then(Entry::text);
        let (Some(editor_id), Some(model)) = (text(b"EDID"), text(b"MODL")) else { continue };
        let model = model.replace('/', "\\");
        let lower = model.to_ascii_lowercase();
        let played = named.commanded(c.source, &editor_id);
        if !(played || named.listed(c.source)) || !lower.starts_with(HUMAN_KF_ROOT) || !lower.ends_with(".kf") {
            continue;
        }
        if !classify_legacy_idle(c, family).is_empty() {
            continue;
        }
        // Oblivion's rows were already folded for its package lists.
        let unlowerable = !tes4 && unlowerable_condition(c, family).is_some();
        if !tes4 && (unlowerable && !played || legacy_idle_embedded_references(world, c, family).is_err()) {
            continue;
        }
        // A script, package event or spoken line would leave its actor in an endless idle nothing stops.
        let endless = !tes4 && !played && entries.iter().any(|e| e.is(b"DATA") && e.raw().is_some_and(|b| b.get(2) == Some(&ENDLESS)));
        let stem = &model[HUMAN_KF_ROOT.len()..model.len() - 3];
        let holds = held.remove(&c.source).unwrap_or_default();
        out.push(HumanIdle {
            key: c.source,
            clip: format!("Actors\\Character\\Animations\\{namespace}\\{}", own_clip(stem, &editor_id, &holds)),
            editor_id,
            source_kf: model,
            event: if endless { HUMAN_IDLE_LOOP_EVENT } else { HUMAN_IDLE_EVENT },
            on_command: unlowerable,
            climbs_down: None,
            holds,
            head_tracks: false,
        });
    }
    out
}

/// The markers that list one of `idles`.
pub fn idle_markers(world: &World, family: Family, idles: &std::collections::HashSet<FormKey>) -> Vec<FormKey> {
    let mut out: Vec<FormKey> = IdleLists::of_source(world, family).markers.into_iter().filter(|(_, list)| list.idles.iter().any(|idle| idles.contains(idle))).map(|(marker, _)| marker).collect();
    out.sort();
    out
}

pub fn normalize_source_idle_conditions(_world: &World, mapper: &mut Mapper, c: &mut Cand, family: Family) -> Normalized {
    let result = edit(c, |entries| {
        let dynamic = entries.iter().any(|e| e.is(b"GNAM"));
        for e in entries.iter_mut().filter(|e| e.is(b"CTDA") || e.is(b"CTDT")) {
            let mut raw = e.raw().map(<[u8]>::to_vec);
            if let Some(b) = raw.as_mut().filter(|b| matches!(b.len(), 20 | 24)) {
                b.resize(28, 0);
            }
            let target = match normalize_condition(raw.as_deref(), family, mapper) {
                Ok((target, _)) => target,
                // Packages and markers list a dynamic idle, so it stays and fails closed, as their own rows do.
                Err(_) if dynamic => never_condition(raw.as_deref().map_or(0, |b| b[0])).to_vec(),
                Err(err) => return Err(format!("source creature IDLE condition cannot be preserved: {err:?}").into()),
            };
            *e = Entry::bytes(b"CTDA", &target);
        }
        Ok::<(), ConversionError>(())
    });
    match result {
        Ok(()) => Normalized::default(),
        Err(message) => Normalized { diagnostics: vec![Diag::new(false, message.to_string())], drop: true, ..Normalized::default() },
    }
}
