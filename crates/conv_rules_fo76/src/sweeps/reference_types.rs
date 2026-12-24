//! Strip or null references whose resolved target record type is illegal for the FO4 field ("Found a X
//! reference, expected: Y"), plus the FO4 shape invariants the same pass enforces. In order:
//!
//! 1. DOBJ `DNAM` object-use rows with FO76-only tags go.
//! 2. ACTI/SNDR/TERM conditions whose function needs a Parameter #1 reference that is null go (with
//!    their CIS1/CIS2 strings; CITC follows).
//! 3. ALCH `EFIT` without its `EFID` goes.
//! 4. INFO `ANAM` speakers: a VTYP is retargeted to the lowest-id NPC_ voiced by it (a proxy NPC_ is
//!    minted from a template when none is), any other non-NPC_ speaker is stripped.
//! 5. Single-FormID subrecords (`CLASS_C`): a wrong-typed target is nulled or the subrecord stripped,
//!    by the schema's NULL-allowed / required flags.
//! 6. Keyword lists drop wrong-typed entries.
//! 7. Struct FormIDs (RACE/MGEF/IDLE/COBJ/LVLI) of a wrong type are nulled where NULL is allowed; MGEF
//!    actor values that resolve to no AVIF are nulled (value-modifier effects demote to Script) and an
//!    aimed MGEF without a projectile becomes Self.
//! 8. An aimed SPEL none of whose (output) effects has a projectile becomes Self.
//! 9. Union FormIDs: SNDR `BNAM` must be a SNDR; PACK `PTDA`/`PLDT` never target LAND/CELL/...; a PTDA
//!    at a non-persistent REFR becomes Self.
//! 10. SCOL `ONAM` parts at a SCOL (or null) go with their `DATA`; SCOL `MNAM` goes.
//! 11. Array rows: MGEF `SNDD` and REGN `RDSA` rows whose sound is null, missing or not an SNDR go.
//!
//! A target's signature is read from the output first, then from the master its index names. Dangling
//! references are left to the sweeps that own them.

use conv_core::error::ConversionError;
use rustc_hash::{FxHashMap, FxHashSet};

use conv_core::plugin::{Rec, Sig, Sub};
use conv_core::world::{FormKey, World};
use esp_authoring_core::plugin_runtime::CompiledSchema;

use crate::decoded::{Decoder, Shape};
use crate::family::{Ctx, Tally, target_sigs, u32_at};

const RECORD_FLAG_DELETED: u32 = 0x20;
const RECORD_FLAG_PERSISTENT: u32 = 0x400;

const CLASS_C: &[(&[u8; 4], &[u8; 4])] = &[
    (b"DIAL", b"BNAM"),
    (b"DIAL", b"KNAM"),
    (b"FACT", b"VENC"),
    (b"WRLD", b"NAM2"),
    (b"WRLD", b"NAM3"),
    (b"COBJ", b"CNAM"),
    (b"REFR", b"XRFG"),
    (b"REFR", b"XLYR"),
    (b"REFR", b"XASP"),
];
const STRIP_DANGLING: &[(&[u8; 4], &[u8; 4])] = &[(b"REFR", b"XRFG"), (b"REFR", b"XLYR")];
const KEYWORD_LISTS: &[(&[u8; 4], &[u8; 4])] = &[(b"OMOD", b"MNAM"), (b"FURN", b"KWDA"), (b"WEAP", b"KWDA"), (b"NPC_", b"KWDA")];
const STRUCT_FK_SIGS: &[&[u8; 4]] = &[b"RACE", b"MGEF", b"IDLE", b"COBJ", b"LVLI"];
const PACK_TARGET_DENY: &[&str] = &["LAND", "CELL", "WRLD", "DIAL", "INFO", "NAVM", "NAVI", "LVLI"];
const PACK_TARGET_SELF_TYPE: i32 = 6;
/// `PTDA` Specific Reference / `PLDT` Near Reference: a raw id whose placed target did not convert reads as
/// whatever base record `Fallout4.esm` has at that id.
const PACK_UNION_REFERENCE_KIND: [u8; 4] = 0i32.to_le_bytes();
const PLDT_IN_CELL_KIND: [u8; 4] = 1i32.to_le_bytes();
const PACK_PLACED_TARGETS: &[&str] = &["ACHR", "REFR", "PARW", "PBAR", "PBEA", "PCON", "PFLA", "PGRE", "PHZD", "PLYR", "PMIS"];
const DOBJ_DNAM_ROW_LEN: usize = 8;
const DOBJ_FO76_ONLY_OBJECT_USE_TAGS: &[u32] = &[0x3346_4141, 0x484F_4641, 0x4441_4E4B, 0x5350_474C];
const MGEF_ACTOR_VALUE_FIELD_IDS: &[&str] = &["actor_value", "actor_value_1"];
const FO4_MGEF_ARCHETYPE_SCRIPT: u32 = 1;
const FO4_MGEF_ARCHETYPES_REQUIRING_ACTOR_VALUE: &[u32] = &[0, 5, 34];
const MAGIC_TARGET_SELF: u32 = 0;
const MAGIC_TARGET_AIMED: u32 = 2;
const NULL_REQUIRED_PARAM1_CONDITION_FUNCTIONS: &[u16] = &[14, 67, 149, 248];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    Null,
    Strip,
}

struct Sigs {
    output: FxHashMap<u32, Sig>,
    masters: Vec<FxHashMap<u32, Sig>>,
    master_count: u32,
}

impl Sigs {
    fn new(world: &World<'_>, sigs: &[Sig]) -> Self {
        let output = sigs.iter().flat_map(|sig| world.target_form_ids(sig).into_iter().map(move |raw| (raw, *sig))).collect();
        let masters = world
            .masters
            .iter()
            .map(|m| {
                let own = m.own_index();
                sigs.iter().flat_map(|sig| m.form_ids(sig).iter().filter(move |raw| *raw >> 24 == own).map(move |raw| (raw & 0x00FF_FFFF, *sig))).collect()
            })
            .collect();
        Self { output, masters, master_count: world.masters.len() as u32 }
    }

    fn encoded(&self, raw: u32) -> Option<Sig> {
        if raw & 0x00FF_FFFF == 0 {
            return None;
        }
        self.output.get(&raw).copied().or_else(|| self.masters.get((raw >> 24) as usize)?.get(&(raw & 0x00FF_FFFF)).copied())
    }

    fn leaf(&self, raw: u32) -> Option<Sig> {
        self.encoded(self.normalize(raw))
    }

    fn normalize(&self, raw: u32) -> u32 {
        if raw >> 24 > self.master_count { (self.master_count << 24) | (raw & 0x00FF_FFFF) } else { raw }
    }
}

fn sig_str(sig: &Sig) -> &str {
    std::str::from_utf8(sig).unwrap_or("")
}

struct State<'w, 'h> {
    world: &'w mut World<'h>,
    edits: FxHashMap<u32, Rec>,
    order: Vec<u32>,
    added: Vec<(Sig, u32)>,
}

impl State<'_, '_> {
    fn ids(&self, sig: &Sig) -> Vec<u32> {
        let mut ids = self.world.target_form_ids(sig);
        ids.extend(self.added.iter().filter(|(s, _)| s == sig).map(|(_, raw)| *raw));
        ids
    }

    fn get(&self, raw: u32) -> Option<Rec> {
        self.edits.get(&raw).cloned().or_else(|| self.world.target_record(raw))
    }

    fn put_raw(&mut self, raw: u32, rec: Rec) -> Result<(), ConversionError> {
        let first = !self.edits.contains_key(&raw);
        let rec = self.world.encode_target_record(rec)?;
        self.edits.insert(raw, rec);
        if first {
            self.order.push(raw);
        }
        Ok(())
    }

    fn update(&mut self, rec: Rec) -> Result<(), ConversionError> {
        let raw = rec.form_id;
        self.put_raw(raw, rec)
    }
}

pub fn run(world: &mut World<'_>, ctx: &Ctx) -> Result<Tally, ConversionError> {
    let mut tally = Tally::default();
    let decoder = Decoder::for_game(&ctx.target_game)?;
    let compiled = esp_authoring_core::plugin_runtime::compiled_schema_for_game_str(&ctx.target_game)?;
    let all_sigs = target_sigs(&decoder.defs);
    let sigs = Sigs::new(world, &all_sigs);
    if sigs.output.is_empty() {
        return Ok(tally);
    }
    let base_index = crate::actor_values::base_master_index(world.masters.iter().map(|m| m.name.as_str()), &ctx.target_game);
    let fo76_source = ctx.source_game == "fo76";
    let form_version = crate::family::target_form_version(&ctx.target_game);
    let mut state = State { world, edits: FxHashMap::default(), order: Vec::new(), added: Vec::new() };
    let mut acted = 0u32;

    acted += pass(&mut state, b"DOBJ", |rec| drop_fo76_only_dobj_rows(&decoder, rec))?;
    for sig in [b"ACTI", b"SNDR", b"TERM"] {
        acted += pass(&mut state, sig, |rec| drop_null_required_param1_conditions(&decoder, rec))?;
    }
    acted += pass(&mut state, b"ALCH", |rec| drop_orphan_effect_data(rec) as u32)?;
    let (speakers, proxies) = info_speakers(&mut state, &decoder, &sigs)?;
    acted += speakers;
    tally.added += proxies;

    let mut seen: Vec<&[u8; 4]> = Vec::new();
    for (record_sig, _) in CLASS_C {
        if seen.contains(record_sig) {
            continue;
        }
        seen.push(record_sig);
        let work: Vec<(Sig, Action, bool)> = CLASS_C
            .iter()
            .filter(|(r, _)| r == record_sig)
            .filter_map(|(r, s)| {
                let spec = compiled.allowed_targets(sig_str(r), sig_str(s))?;
                let required = compiled.record_def(sig_str(r)).and_then(|d| d.subrecords.iter().find(|sub| sub.id == sig_str(s))).is_some_and(|sub| sub.required());
                let action = if spec.null_allowed {
                    Action::Null
                } else if !required {
                    Action::Strip
                } else {
                    return None;
                };
                Some((**s, action, action == Action::Strip && STRIP_DANGLING.contains(&(r, s))))
            })
            .collect();
        if work.is_empty() {
            continue;
        }
        acted += pass(&mut state, record_sig, |rec| {
            let mut acted = 0;
            for (sub, action, strip_dangling) in &work {
                let allows = |sig: &Sig| compiled.allowed_targets(sig_str(record_sig), sig_str(sub)).is_none_or(|spec| spec.allows_target(sig_str(sig)));
                acted += class_c(&decoder, rec, sub, *action, *strip_dangling, &allows, &sigs);
            }
            acted
        })?;
    }

    for (record_sig, sub) in KEYWORD_LISTS {
        let Some(spec) = compiled.allowed_targets(sig_str(record_sig), sig_str(sub)) else { continue };
        acted += pass(&mut state, record_sig, |rec| filter_keyword_list(&decoder, rec, sub, &|sig| spec.allows_target(sig_str(sig)), &sigs))?;
    }

    for record_sig in STRUCT_FK_SIGS {
        acted += pass(&mut state, record_sig, |rec| validate_struct_formids(&decoder, &compiled, rec, &sigs, base_index, &ctx.target_game, fo76_source))?;
    }

    let projectiles: FxHashMap<FormKey, bool> = state
        .ids(b"MGEF")
        .into_iter()
        .filter_map(|raw| state.get(raw))
        .map(|rec| {
            let projectile = mgef_data_field(&decoder, &compiled, form_version, &rec, "projectile").unwrap_or(0);
            (state.world.target_key(rec.form_id), projectile != 0 && sigs.encoded(projectile).is_some_and(|s| &s == b"PROJ"))
        })
        .collect();
    let target_key = |raw: u32| -> FormKey { state.world.target_key(raw) };
    let effect_keys: Vec<(u32, Vec<FormKey>)> = state
        .ids(b"SPEL")
        .into_iter()
        .filter_map(|raw| state.get(raw).map(|rec| (raw, rec)))
        .filter(|(_, rec)| rec.has(b"SPIT"))
        .map(|(raw, rec)| (raw, effect_ids(&decoder, &rec).into_iter().map(target_key).collect()))
        .collect();
    let spit_offset = struct_offset(&compiled, form_version, "SPEL", "SPIT", "target_type");
    for (raw, effects) in effect_keys {
        let Some(mut rec) = state.get(raw) else { continue };
        let n = aimed_spell_without_projectile(&decoder, &mut rec, &effects, &projectiles, spit_offset);
        if n > 0 {
            acted += n;
            state.update(rec)?;
        }
    }

    acted += pass(&mut state, b"SNDR", |rec| sound_descriptor_union(&decoder, rec, &sigs))?;
    for sub in [b"PTDA", b"PLDT"] {
        let world_view = &*state.world;
        let persistent = |raw: u32| -> Option<bool> {
            let object_id = raw & 0x00FF_FFFF;
            let index = raw >> 24;
            let rec_flags = if index == world_view.target.own_index() {
                state_flags(&state.edits, world_view, raw)
            } else {
                let master = world_view.masters.get(index as usize)?;
                master.read((master.own_index() << 24) | object_id).map(|r| r.flags)
            };
            rec_flags.map(|flags| flags & RECORD_FLAG_PERSISTENT != 0)
        };
        let mut changed = Vec::new();
        for raw in state.ids(b"PACK") {
            let Some(mut rec) = state.get(raw) else { continue };
            if !rec.has(sub) {
                continue;
            }
            let mut n = package_union(&decoder, &mut rec, sub, &sigs);
            if sub == b"PTDA" {
                n += benignify_nonpersistent_ptda(&decoder, &mut rec, &sigs, &persistent);
            }
            if n > 0 {
                acted += n;
                changed.push(rec);
            }
        }
        for rec in changed {
            state.update(rec)?;
        }
    }

    acted += pass(&mut state, b"SCOL", |rec| {
        if !rec.has(b"ONAM") && !rec.has(b"MNAM") {
            return 0;
        }
        strip_scol_parts(&decoder, rec, &sigs) + strip_all(rec, b"MNAM")
    })?;
    acted += pass(&mut state, b"MGEF", |rec| array_rows(&decoder, rec, b"SNDD", 8, 4, &[b"SNDR"], &sigs))?;
    acted += pass(&mut state, b"REGN", |rec| array_rows(&decoder, rec, b"RDSA", 12, 0, &[b"SNDR"], &sigs))?;

    let State { edits, order, .. } = state;
    let mut edits = edits;
    for raw in order {
        if let Some(rec) = edits.remove(&raw) {
            tally.upserts.push(rec);
        }
    }
    tally.changed = tally.upserts.len() as u32 - tally.added;
    tally.dropped = acted;
    Ok(tally)
}

fn state_flags(edits: &FxHashMap<u32, Rec>, world: &World<'_>, raw: u32) -> Option<u32> {
    edits.get(&raw).map(|r| r.flags).or_else(|| world.target_record(raw).map(|r| r.flags))
}

fn pass(state: &mut State<'_, '_>, sig: &[u8; 4], mut apply: impl FnMut(&mut Rec) -> u32) -> Result<u32, ConversionError> {
    let mut acted = 0;
    for raw in state.ids(sig) {
        let Some(mut rec) = state.get(raw) else { continue };
        let n = apply(&mut rec);
        if n > 0 {
            acted += n;
            state.update(rec)?;
        }
    }
    Ok(acted)
}

fn first_leaf(decoder: &Decoder, rec: &Rec, index: usize) -> Option<(usize, u32)> {
    let data = &rec.subs[index].data;
    decoder.sites(rec).into_iter().filter(|s| s.sub == index).find_map(|s| u32_at(data, s.offset).filter(|raw| *raw != 0).map(|raw| (s.offset, raw)))
}

fn decodes_to_none(decoder: &Decoder, rec: &Rec, index: usize) -> bool {
    decoder.shapes(rec)[index] == Shape::Scalar
        && decoder.codecs(rec)[index] == Some("formid")
        && u32_at(&rec.subs[index].data, 0).is_none_or(|raw| raw == 0)
}

fn drop_fo76_only_dobj_rows(decoder: &Decoder, rec: &mut Rec) -> u32 {
    let shapes = decoder.shapes(rec);
    let mut dropped = 0;
    let mut keep = Vec::with_capacity(rec.subs.len());
    for (sub, shape) in rec.subs.iter_mut().zip(&shapes) {
        if &sub.sig != b"DNAM" || *shape != Shape::Bytes || sub.data.len() % DOBJ_DNAM_ROW_LEN != 0 {
            keep.push(true);
            continue;
        }
        let rows: Vec<u8> = sub
            .data
            .chunks_exact(DOBJ_DNAM_ROW_LEN)
            .filter(|row| {
                let fo76_only = u32_at(row, 0).is_some_and(|tag| DOBJ_FO76_ONLY_OBJECT_USE_TAGS.contains(&tag));
                dropped += fo76_only as u32;
                !fo76_only
            })
            .flatten()
            .copied()
            .collect();
        keep.push(!rows.is_empty());
        sub.data = rows;
    }
    retain_by(rec, keep);
    dropped
}

fn retain_by(rec: &mut Rec, keep: Vec<bool>) {
    let mut keep = keep.into_iter();
    rec.subs.retain(|_| keep.next().unwrap_or(true));
}

fn drop_null_required_param1_conditions(decoder: &Decoder, rec: &mut Rec) -> u32 {
    if !rec.has(b"CTDA") && !rec.has(b"CTDT") {
        return 0;
    }
    let shapes = decoder.shapes(rec);
    let mut dropped = 0;
    let mut dropping_strings = false;
    let mut keep = Vec::with_capacity(rec.subs.len());
    for (sub, shape) in rec.subs.iter().zip(&shapes) {
        keep.push(match &sub.sig {
            b"CTDA" | b"CTDT" => {
                let drop = *shape == Shape::Bytes && {
                    let function = (sub.data.len() >= 10).then(|| u16::from_le_bytes([sub.data[8], sub.data[9]])).unwrap_or(0);
                    let parameter = (sub.data.len() >= 16).then(|| u32_at(&sub.data, 12).unwrap_or(0)).unwrap_or(0);
                    parameter == 0 && NULL_REQUIRED_PARAM1_CONDITION_FUNCTIONS.contains(&function)
                };
                dropping_strings = drop;
                dropped += drop as u32;
                !drop
            }
            b"CIS1" | b"CIS2" => !dropping_strings,
            _ => {
                dropping_strings = false;
                true
            }
        });
    }
    if dropped > 0 {
        retain_by(rec, keep);
        sync_condition_count(rec);
    }
    dropped
}

fn sync_condition_count(rec: &mut Rec) {
    for i in 0..rec.subs.len() {
        if &rec.subs[i].sig != b"CITC" {
            continue;
        }
        let count = rec.subs[i + 1..]
            .iter()
            .take_while(|s| matches!(&s.sig, b"CTDA" | b"CTDT" | b"CIS1" | b"CIS2"))
            .filter(|s| matches!(&s.sig, b"CTDA" | b"CTDT"))
            .count() as u32;
        let data = &mut rec.subs[i].data;
        if data.len() >= 4 {
            data[..4].copy_from_slice(&count.to_le_bytes());
        } else {
            *data = count.to_le_bytes().to_vec();
        }
    }
}

fn drop_orphan_effect_data(rec: &mut Rec) -> usize {
    if !rec.has(b"EFIT") {
        return 0;
    }
    let mut pending_efid = false;
    let before = rec.subs.len();
    rec.subs.retain(|sub| match &sub.sig {
        b"EFID" => {
            pending_efid = true;
            true
        }
        b"EFIT" => std::mem::replace(&mut pending_efid, false),
        _ => {
            pending_efid = false;
            true
        }
    });
    before - rec.subs.len()
}

fn info_speakers(state: &mut State<'_, '_>, decoder: &Decoder, sigs: &Sigs) -> Result<(u32, u32), ConversionError> {
    let infos = state.ids(b"INFO");
    if infos.is_empty() {
        return Ok((0, 0));
    }
    let mut by_voice: FxHashMap<FormKey, Vec<FormKey>> = FxHashMap::default();
    let mut template: Option<(Rec, (bool, usize, String, u32))> = None;
    for raw in state.ids(b"NPC_") {
        let Some(rec) = state.get(raw) else { continue };
        if rec.flags & RECORD_FLAG_DELETED != 0 {
            continue;
        }
        let key = state.world.target_key(raw);
        for index in (0..rec.subs.len()).filter(|i| &rec.subs[*i].sig == b"VTCK") {
            let Some((_, voice)) = first_leaf(decoder, &rec, index) else { continue };
            let voice = state.world.target_key(voice);
            if voice.local != 0 {
                by_voice.entry(voice).or_default().push(key);
            }
            let score = (rec.has(b"TPLT"), rec.subs.len(), state.world.name(key).to_string(), key.local);
            if template.as_ref().is_none_or(|(_, current)| score < *current) {
                template = Some((rec.clone(), score));
            }
        }
    }

    let mut missing: Vec<FormKey> = infos
        .iter()
        .filter_map(|raw| state.get(*raw))
        .filter_map(|rec| speaker(state.world, decoder, sigs, &rec))
        .filter(|(fk, sig)| sig.is_some_and(|s| &s == b"VTYP") && !by_voice.contains_key(fk))
        .map(|(fk, _)| fk)
        .collect::<FxHashSet<_>>()
        .into_iter()
        .collect();
    missing.sort_by(|a, b| state.world.name(*a).cmp(state.world.name(*b)).then(a.local.cmp(&b.local)));

    let mut added = 0u32;
    if let Some((template, _)) = template {
        for voice in missing {
            let plugin = state.world.name(voice).to_string();
            let synthetic = state.world.intern(&format!("__synth_info_speaker__{plugin}"));
            let key = conv_core::converter_ids::ConverterKey::new("NPC_.info_speaker", conv_core::converter_ids::form(&plugin, voice.local));
            let proxy = state.world.allocate_keyed(FormKey { plugin: synthetic, local: voice.local }, &key)?;
            let raw = state.world.target_raw(proxy).ok_or(ConversionError::InvalidData("proxy NPC_ outside the target".into()))?;
            let voice_raw = state.world.target_raw(voice).ok_or(ConversionError::InvalidData("voice type outside the master list".into()))?;
            let rec = info_speaker_proxy(&template, raw, voice_raw, &plugin, voice.local)?;
            state.added.push((*b"NPC_", raw));
            state.put_raw(raw, rec)?;
            by_voice.insert(voice, vec![proxy]);
            added += 1;
        }
    }

    let mut acted = 0;
    for raw in infos {
        let Some(mut rec) = state.get(raw) else { continue };
        let resolved = speaker(state.world, decoder, sigs, &rec).and_then(|(_, sig)| sig);
        let mut n = 0;
        let mut keep = Vec::with_capacity(rec.subs.len());
        let leaves: Vec<Option<(usize, u32)>> = (0..rec.subs.len()).map(|i| first_leaf(decoder, &rec, i)).collect();
        let none: Vec<bool> = (0..rec.subs.len()).map(|i| decodes_to_none(decoder, &rec, i)).collect();
        for (index, sub) in rec.subs.iter_mut().enumerate() {
            if &sub.sig != b"ANAM" {
                keep.push(true);
                continue;
            }
            let Some((at, fk_raw)) = leaves[index] else {
                keep.push(!none[index]);
                n += none[index] as u32;
                continue;
            };
            let fk = state.world.target_key(fk_raw);
            if fk.local == 0 {
                keep.push(false);
                n += 1;
                continue;
            }
            let Some(sig) = resolved else {
                keep.push(true);
                continue;
            };
            match &sig {
                b"NPC_" => keep.push(true),
                b"VTYP" => match by_voice.get(&fk).and_then(|c| c.iter().min_by_key(|c| c.local)).and_then(|c| state.world.target_raw(*c)) {
                    Some(candidate) => {
                        sub.data[at..at + 4].copy_from_slice(&candidate.to_le_bytes());
                        keep.push(true);
                        n += 1;
                    }
                    None => {
                        keep.push(false);
                        n += 1;
                    }
                },
                _ => {
                    keep.push(false);
                    n += 1;
                }
            }
        }
        if n > 0 {
            retain_by(&mut rec, keep);
            acted += n;
            state.update(rec)?;
        }
    }
    Ok((acted, added))
}

fn speaker(world: &World<'_>, decoder: &Decoder, sigs: &Sigs, rec: &Rec) -> Option<(FormKey, Option<Sig>)> {
    let index = rec.subs.iter().position(|s| &s.sig == b"ANAM")?;
    let (_, raw) = first_leaf(decoder, rec, index)?;
    let fk = world.target_key(raw);
    Some((fk, if fk.local == 0 { None } else { sigs.leaf(raw) }))
}

fn info_speaker_proxy(template: &Rec, raw: u32, voice_raw: u32, plugin: &str, voice_local: u32) -> Result<Rec, ConversionError> {
    let token: String = plugin.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
    let mut edid = format!("BACUP_InfoSpeaker_{token}_{voice_local:06X}").into_bytes();
    edid.push(0);
    let mut proxy = template.clone();
    proxy.form_id = raw;
    proxy.flags = 0;
    // FO4 subtitles name the INFO speaker; the template's own name ("Raider") would label every line it voices.
    proxy.subs.retain(|s| !matches!(&s.sig, b"VMAD" | b"FULL" | b"SHRT"));
    match proxy.subs.iter_mut().find(|s| &s.sig == b"EDID") {
        Some(sub) => sub.data = edid,
        None => proxy.subs.insert(0, Sub { sig: *b"EDID", data: edid }),
    }
    let vtck = proxy.subs.iter_mut().find(|s| &s.sig == b"VTCK").ok_or(ConversionError::InvalidData("INFO speaker proxy template has no VTCK".into()))?;
    vtck.data = voice_raw.to_le_bytes().to_vec();
    Ok(proxy)
}

fn class_c(decoder: &Decoder, rec: &mut Rec, sub_sig: &Sig, action: Action, strip_dangling: bool, allows: &dyn Fn(&Sig) -> bool, sigs: &Sigs) -> u32 {
    if !rec.has(sub_sig) {
        return 0;
    }
    let mut acted = 0;
    let mut keep = Vec::with_capacity(rec.subs.len());
    let leaves: Vec<Option<(usize, u32)>> = (0..rec.subs.len()).map(|i| first_leaf(decoder, rec, i)).collect();
    let none: Vec<bool> = (0..rec.subs.len()).map(|i| decodes_to_none(decoder, rec, i)).collect();
    let sites = decoder.sites(rec);
    for (index, sub) in rec.subs.iter_mut().enumerate() {
        if &sub.sig != sub_sig {
            keep.push(true);
            continue;
        }
        let Some((_, raw)) = leaves[index] else {
            let strip = action == Action::Strip && none[index];
            acted += strip as u32;
            keep.push(!strip);
            continue;
        };
        if raw & 0x00FF_FFFF == 0 {
            let strip = action == Action::Strip;
            acted += strip as u32;
            keep.push(!strip);
            continue;
        }
        let Some(sig) = sigs.leaf(raw) else {
            acted += strip_dangling as u32;
            keep.push(!strip_dangling);
            continue;
        };
        if allows(&sig) {
            keep.push(true);
            continue;
        }
        acted += 1;
        match action {
            Action::Null => {
                for site in sites.iter().filter(|s| s.sub == index) {
                    if u32_at(&sub.data, site.offset).is_some_and(|raw| raw != 0) {
                        sub.data[site.offset..site.offset + 4].copy_from_slice(&site.null.nulled().to_le_bytes());
                    }
                }
                keep.push(true);
            }
            Action::Strip => keep.push(false),
        }
    }
    if acted > 0 {
        retain_by(rec, keep);
    }
    acted
}

fn filter_keyword_list(decoder: &Decoder, rec: &mut Rec, sub_sig: &Sig, allows: &dyn Fn(&Sig) -> bool, sigs: &Sigs) -> u32 {
    if !rec.has(sub_sig) {
        return 0;
    }
    let shapes = decoder.shapes(rec);
    let mut removed = 0;
    let mut keep = Vec::with_capacity(rec.subs.len());
    for (sub, shape) in rec.subs.iter_mut().zip(&shapes) {
        if &sub.sig != sub_sig || *shape != Shape::Leaves || sub.data.len() % 4 != 0 {
            keep.push(true);
            continue;
        }
        let items: Vec<u8> = sub
            .data
            .chunks_exact(4)
            .filter(|item| {
                let raw = u32_at(item, 0).unwrap_or(0);
                let wrong = raw & 0x00FF_FFFF != 0 && sigs.leaf(raw).is_some_and(|sig| !allows(&sig));
                removed += wrong as u32;
                !wrong
            })
            .flatten()
            .copied()
            .collect();
        keep.push(!items.is_empty());
        sub.data = items;
    }
    if removed > 0 {
        retain_by(rec, keep);
    }
    removed
}

fn struct_offset(compiled: &CompiledSchema, form_version: u16, record: &str, sub: &str, field_id: &str) -> Option<usize> {
    compiled.struct_field_layout_versioned(record, sub, Some(form_version)).into_iter().find(|f| f.field_id == field_id && f.width == 4).map(|f| f.offset)
}

fn mgef_data_field(decoder: &Decoder, compiled: &CompiledSchema, form_version: u16, rec: &Rec, field_id: &str) -> Option<u32> {
    let offset = struct_offset(compiled, form_version, "MGEF", "DATA", field_id)?;
    let shapes = decoder.shapes(rec);
    rec.subs.iter().zip(shapes).find(|(s, shape)| &s.sig == b"DATA" && *shape == Shape::Bytes).and_then(|(s, _)| u32_at(&s.data, offset))
}

fn validate_struct_formids(decoder: &Decoder, compiled: &CompiledSchema, rec: &mut Rec, sigs: &Sigs, base_index: Option<usize>, target_game: &str, fo76_source: bool) -> u32 {
    let record_sig = sig_str(&rec.sig).to_string();
    let Some(definition) = compiled.record_def(&record_sig) else { return 0 };
    let form_version = crate::family::target_form_version(target_game);
    let shapes = decoder.shapes(rec);
    let mut acted = 0;
    for (sub, shape) in rec.subs.iter_mut().zip(&shapes) {
        if *shape != Shape::Bytes {
            continue;
        }
        let sub_sig = sig_str(&sub.sig).to_string();
        let has_formlinks = definition.subrecords.iter().find(|d| d.id == sub_sig).is_some_and(|d| {
            d.fields.iter().chain(d.union_variants.iter().flat_map(|v| &v.fields)).any(|f| !f.formlink_targets.is_empty())
        });
        if !has_formlinks {
            continue;
        }
        for field in compiled.struct_field_layout_versioned(&record_sig, &sub_sig, Some(form_version)) {
            if field.formlink_targets.is_empty() || field.width != 4 {
                continue;
            }
            let Some(raw) = u32_at(&sub.data, field.offset).filter(|raw| *raw != 0) else { continue };
            let Some(sig) = sigs.encoded(raw) else { continue };
            if field.formlink_targets.iter().any(|t| t.as_bytes() == sig) {
                continue;
            }
            if field.null_allowed {
                sub.data[field.offset..field.offset + 4].copy_from_slice(&0u32.to_le_bytes());
                acted += 1;
            }
        }
    }
    if &rec.sig == b"MGEF" {
        acted += mgef_actor_values(compiled, rec, &shapes, sigs, base_index, target_game, fo76_source);
        acted += mgef_aimed_without_projectile(compiled, form_version, rec, &shapes, sigs);
    }
    acted
}

fn mgef_actor_values(compiled: &CompiledSchema, rec: &mut Rec, shapes: &[Shape], sigs: &Sigs, base_index: Option<usize>, target_game: &str, fo76_source: bool) -> u32 {
    let form_version = crate::family::target_form_version(target_game);
    let layout = compiled.struct_field_layout_versioned("MGEF", "DATA", Some(form_version));
    let offsets: Vec<usize> = layout.iter().filter(|f| f.width == 4 && MGEF_ACTOR_VALUE_FIELD_IDS.contains(&f.field_id)).map(|f| f.offset).collect();
    if offsets.is_empty() {
        return 0;
    }
    let primary = struct_offset(compiled, form_version, "MGEF", "DATA", "actor_value");
    let archetype = struct_offset(compiled, form_version, "MGEF", "DATA", "archetype");
    let valid = |raw: u32| {
        raw == 0
            || sigs.encoded(raw).is_some_and(|s| &s == b"AVIF")
            || (base_index == Some((raw >> 24) as usize) && crate::actor_values::target_hardcoded_actor_value(target_game, raw & 0x00FF_FFFF, fo76_source))
    };
    let mut acted = 0;
    for (sub, shape) in rec.subs.iter_mut().zip(shapes) {
        if &sub.sig != b"DATA" || *shape != Shape::Bytes {
            continue;
        }
        for &offset in &offsets {
            let Some(raw) = u32_at(&sub.data, offset) else { continue };
            if !valid(raw) {
                sub.data[offset..offset + 4].copy_from_slice(&0u32.to_le_bytes());
                acted += 1;
            }
        }
        // Value-modifier effects dereference their actor value unchecked: an unresolved one runs as Script.
        if let (Some(primary), Some(archetype)) = (primary, archetype)
            && u32_at(&sub.data, archetype).is_some_and(|a| FO4_MGEF_ARCHETYPES_REQUIRING_ACTOR_VALUE.contains(&a))
            && u32_at(&sub.data, primary) == Some(0)
            && sub.data.len() >= archetype + 4
        {
            sub.data[archetype..archetype + 4].copy_from_slice(&FO4_MGEF_ARCHETYPE_SCRIPT.to_le_bytes());
            acted += 1;
        }
    }
    acted
}

fn mgef_aimed_without_projectile(compiled: &CompiledSchema, form_version: u16, rec: &mut Rec, shapes: &[Shape], sigs: &Sigs) -> u32 {
    let (Some(delivery), Some(projectile)) = (struct_offset(compiled, form_version, "MGEF", "DATA", "delivery"), struct_offset(compiled, form_version, "MGEF", "DATA", "projectile")) else {
        return 0;
    };
    let mut acted = 0;
    for (sub, shape) in rec.subs.iter_mut().zip(shapes) {
        if &sub.sig != b"DATA" || *shape != Shape::Bytes || u32_at(&sub.data, delivery) != Some(MAGIC_TARGET_AIMED) {
            continue;
        }
        let raw = u32_at(&sub.data, projectile).unwrap_or(0);
        if raw != 0 && sigs.encoded(raw).is_some_and(|s| &s == b"PROJ") {
            continue;
        }
        sub.data[delivery..delivery + 4].copy_from_slice(&MAGIC_TARGET_SELF.to_le_bytes());
        acted += 1;
    }
    acted
}

fn effect_ids(decoder: &Decoder, rec: &Rec) -> Vec<u32> {
    (0..rec.subs.len()).filter(|i| &rec.subs[*i].sig == b"EFID").filter_map(|i| first_leaf(decoder, rec, i)).map(|(_, raw)| raw).filter(|raw| raw & 0x00FF_FFFF != 0).collect()
}

fn aimed_spell_without_projectile(decoder: &Decoder, rec: &mut Rec, effects: &[FormKey], projectiles: &FxHashMap<FormKey, bool>, target_type: Option<usize>) -> u32 {
    let Some(target_type) = target_type else { return 0 };
    if effects.iter().any(|fk| !projectiles.contains_key(fk)) || effects.iter().any(|fk| projectiles.get(fk) == Some(&true)) {
        return 0;
    }
    let shapes = decoder.shapes(rec);
    let mut acted = 0;
    for (sub, shape) in rec.subs.iter_mut().zip(shapes) {
        if &sub.sig == b"SPIT" && shape == Shape::Bytes && u32_at(&sub.data, target_type) == Some(MAGIC_TARGET_AIMED) {
            sub.data[target_type..target_type + 4].copy_from_slice(&MAGIC_TARGET_SELF.to_le_bytes());
            acted += 1;
        }
    }
    acted
}

fn sound_descriptor_union(decoder: &Decoder, rec: &mut Rec, sigs: &Sigs) -> u32 {
    if !rec.has(b"BNAM") {
        return 0;
    }
    let shapes = decoder.shapes(rec);
    let mut acted = 0;
    let keep: Vec<bool> = rec
        .subs
        .iter()
        .zip(&shapes)
        .map(|(sub, shape)| {
            if &sub.sig != b"BNAM" || *shape != Shape::Bytes || sub.data.len() != 4 {
                return true;
            }
            let raw = u32_at(&sub.data, 0).unwrap_or(0);
            let ok = sigs.encoded(raw).is_some_and(|s| &s == b"SNDR");
            acted += !ok as u32;
            ok
        })
        .collect();
    if acted > 0 {
        retain_by(rec, keep);
    }
    acted
}

fn package_fk_offset(sub: &Sig, data: &[u8]) -> Option<usize> {
    if data.len() < 8 {
        return None;
    }
    let kind = i32::from_le_bytes(data[..4].try_into().unwrap());
    let holds = match sub {
        b"PTDA" => matches!(kind, 0 | 1 | 3 | 7),
        b"PLDT" => matches!(kind, 0 | 1 | 4 | 6),
        _ => false,
    };
    holds.then_some(4)
}

fn package_union(decoder: &Decoder, rec: &mut Rec, sub_sig: &Sig, sigs: &Sigs) -> u32 {
    let shapes = decoder.shapes(rec);
    let mut acted = 0;
    for (sub, shape) in rec.subs.iter_mut().zip(shapes) {
        if &sub.sig != sub_sig || shape != Shape::Bytes {
            continue;
        }
        let Some(at) = package_fk_offset(sub_sig, &sub.data) else { continue };
        let raw = u32_at(&sub.data, at).unwrap_or(0);
        let takes_placed_only = sub.data[..4] == PACK_UNION_REFERENCE_KIND;
        let in_cell = sub_sig == b"PLDT" && sub.data[..4] == PLDT_IN_CELL_KIND;
        if !sigs.encoded(raw).is_some_and(|sig| {
            if in_cell {
                return &sig != b"CELL";
            }
            PACK_TARGET_DENY.contains(&sig_str(&sig)) || (takes_placed_only && !PACK_PLACED_TARGETS.contains(&sig_str(&sig)))
        }) {
            continue;
        }
        acted += 1;
        sub.data[at..at + 4].copy_from_slice(&0u32.to_le_bytes());
        if sub_sig == b"PTDA" {
            sub.data[..4].copy_from_slice(&PACK_TARGET_SELF_TYPE.to_le_bytes());
        }
    }
    acted
}

fn benignify_nonpersistent_ptda(decoder: &Decoder, rec: &mut Rec, sigs: &Sigs, persistent: &dyn Fn(u32) -> Option<bool>) -> u32 {
    let shapes = decoder.shapes(rec);
    let invalid: FxHashSet<u32> = rec
        .subs
        .iter()
        .zip(&shapes)
        .filter(|(sub, shape)| &sub.sig == b"PTDA" && **shape == Shape::Bytes)
        .filter_map(|(sub, _)| package_fk_offset(b"PTDA", &sub.data).and_then(|at| u32_at(&sub.data, at)))
        .filter(|raw| raw & 0x00FF_FFFF != 0 && sigs.encoded(*raw).is_some_and(|s| &s == b"REFR") && persistent(*raw) == Some(false))
        .collect();
    if invalid.is_empty() {
        return 0;
    }
    let mut acted = 0;
    for (sub, shape) in rec.subs.iter_mut().zip(shapes) {
        if &sub.sig != b"PTDA" || shape != Shape::Bytes {
            continue;
        }
        let Some(at) = package_fk_offset(b"PTDA", &sub.data) else { continue };
        if u32_at(&sub.data, at).is_some_and(|raw| invalid.contains(&raw)) {
            sub.data[..4].copy_from_slice(&PACK_TARGET_SELF_TYPE.to_le_bytes());
            sub.data[at..at + 4].copy_from_slice(&0u32.to_le_bytes());
            acted += 1;
        }
    }
    acted
}

fn strip_scol_parts(decoder: &Decoder, rec: &mut Rec, sigs: &Sigs) -> u32 {
    let shapes = decoder.shapes(rec);
    let drop_onam: Vec<bool> = (0..rec.subs.len())
        .map(|i| {
            if &rec.subs[i].sig != b"ONAM" {
                return false;
            }
            let data = &rec.subs[i].data;
            let null = match shapes[i] {
                Shape::Bytes => u32_at(data, 0).is_some_and(|raw| raw & 0x00FF_FFFF == 0),
                _ => match first_leaf(decoder, rec, i) {
                    Some((_, raw)) => raw & 0x00FF_FFFF == 0,
                    None => decodes_to_none(decoder, rec, i),
                },
            };
            null || first_leaf(decoder, rec, i).is_some_and(|(_, raw)| sigs.leaf(raw).is_some_and(|s| &s == b"SCOL"))
        })
        .collect();
    let mut acted = 0;
    let mut drop_next_data = false;
    let mut keep = Vec::with_capacity(rec.subs.len());
    for (sub, drop) in rec.subs.iter().zip(drop_onam) {
        if std::mem::replace(&mut drop_next_data, false) && &sub.sig == b"DATA" {
            keep.push(false);
            continue;
        }
        if drop {
            acted += 1;
            drop_next_data = true;
        }
        keep.push(!drop);
    }
    retain_by(rec, keep);
    acted
}

fn strip_all(rec: &mut Rec, sig: &Sig) -> u32 {
    let before = rec.subs.len();
    rec.subs.retain(|s| &s.sig != sig);
    (before - rec.subs.len()) as u32
}

/// Rows of an `array_struct` FormID subrecord: wrong-typed sounds are nulled, or with `drop_rows` every null
/// or wrong-typed row goes (a subrecord left empty with it).
#[allow(clippy::too_many_arguments)]
fn array_rows(decoder: &Decoder, rec: &mut Rec, sub_sig: &Sig, row: usize, at: usize, allow: &[&[u8; 4]], sigs: &Sigs) -> u32 {
    if !rec.has(sub_sig) {
        return 0;
    }
    let shapes = decoder.shapes(rec);
    let mut acted = 0;
    let mut keep = Vec::with_capacity(rec.subs.len());
    for (sub, shape) in rec.subs.iter_mut().zip(shapes) {
        if &sub.sig != sub_sig || shape != Shape::Bytes || sub.data.len() % row != 0 {
            keep.push(true);
            continue;
        }
        // The engine keeps a row whose sound names no SNDR as a null sound and dereferences it (REGN: the
        // region-sound update AL 2226933, CTD), so such a row goes: null, missing or another record type.
        let rows: Vec<u8> = sub
            .data
            .chunks_exact(row)
            .filter(|r| {
                let drop = sigs.encoded(u32_at(r, at).unwrap_or(0)).is_none_or(|sig| !allow.contains(&&sig));
                acted += drop as u32;
                !drop
            })
            .flatten()
            .copied()
            .collect();
        keep.push(!rows.is_empty());
        sub.data = rows;
    }
    if acted > 0 {
        retain_by(rec, keep);
    }
    acted
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(sig: &[u8; 4], subs: &[(&[u8; 4], Vec<u8>)]) -> Rec {
        Rec { sig: *sig, form_id: 0x0100_0800, flags: 0, version_control: 0, form_version: 131, version2: 0, subs: subs.iter().map(|(s, d)| Sub { sig: **s, data: d.clone() }).collect() }
    }

    #[test]
    fn region_sound_rows_without_an_sndr_go() {
        let decoder = Decoder::for_game("fo4").unwrap();
        let (cicadas, marker) = (0x08_F3E0u32, 0x08_F3E1u32);
        let sigs = Sigs { output: FxHashMap::default(), masters: vec![FxHashMap::from_iter([(cicadas, *b"SNDR"), (marker, *b"SOUN")])], master_count: 1 };
        let row = |sound: u32| [sound.to_le_bytes(), 0u32.to_le_bytes(), 50f32.to_le_bytes()].concat();
        let rdsa = [row(cicadas), row(0), row(marker), row(0x0201_DF89), row(cicadas)].concat();
        let mut region = rec(b"REGN", &[(b"RDAT", vec![7, 0, 0, 0, 0, 50, 0, 0]), (b"RDSA", rdsa)]);
        assert_eq!(array_rows(&decoder, &mut region, b"RDSA", 12, 0, &[b"SNDR"], &sigs), 3);
        assert_eq!(region.subs[1].data, [row(cicadas), row(cicadas)].concat());
        let mut silent = rec(b"REGN", &[(b"RDAT", vec![7, 0, 0, 0, 0, 50, 0, 0]), (b"RDSA", row(0))]);
        array_rows(&decoder, &mut silent, b"RDSA", 12, 0, &[b"SNDR"], &sigs);
        assert_eq!(silent.subs.iter().map(|s| s.sig).collect::<Vec<_>>(), [*b"RDAT"], "a sound list left empty goes");
    }

    #[test]
    fn info_speaker_proxy_carries_no_template_name() {
        let template = rec(b"NPC_", &[(b"EDID", b"EncRaider\0".to_vec()), (b"FULL", vec![1, 0, 0, 0]), (b"SHRT", vec![2, 0, 0, 0]), (b"VTCK", vec![0; 4])]);
        let proxy = info_speaker_proxy(&template, 0x0100_0900, 0x0102_B92F, "SeventySix.esm", 0x2B92F0).unwrap();
        assert_eq!(proxy.subs.iter().map(|s| s.sig).collect::<Vec<_>>(), [*b"EDID", *b"VTCK"]);
        assert_eq!(proxy.subs[1].data, 0x0102_B92Fu32.to_le_bytes());
    }

    #[test]
    fn specific_reference_at_a_base_record_goes_self_and_object_id_stays() {
        let decoder = Decoder::for_game("fo4").unwrap();
        let npc = 0x17_E6F2u32;
        let sigs = Sigs { output: FxHashMap::default(), masters: vec![FxHashMap::from_iter([(npc, *b"NPC_")])], master_count: 1 };
        let union = |kind: i32| [kind.to_le_bytes(), npc.to_le_bytes(), 0i32.to_le_bytes()].concat();
        let mut pack = rec(b"PACK", &[(b"PTDA", union(0)), (b"PTDA", union(1))]);
        assert_eq!(package_union(&decoder, &mut pack, b"PTDA", &sigs), 1);
        assert_eq!(pack.subs[0].data, [PACK_TARGET_SELF_TYPE.to_le_bytes(), [0; 4], [0; 4]].concat());
        assert_eq!(pack.subs[1].data, union(1), "an Object ID target may name a base record");
        let mut near = rec(b"PACK", &[(b"PLDT", [0i32.to_le_bytes(), npc.to_le_bytes(), [0; 4], [0; 4]].concat())]);
        assert_eq!(package_union(&decoder, &mut near, b"PLDT", &sigs), 1);
        assert_eq!(u32_at(&near.subs[0].data, 4), Some(0));
    }

    #[test]
    fn in_cell_location_keeps_its_cell() {
        let decoder = Decoder::for_game("fo4").unwrap();
        let (cell, npc) = (0x0818_F3C3u32, 0x0800_43C4u32);
        let sigs = Sigs { output: FxHashMap::from_iter([(cell, *b"CELL"), (npc, *b"NPC_")]), masters: vec![FxHashMap::default()], master_count: 8 };
        let in_cell = |raw: u32| [1i32.to_le_bytes(), raw.to_le_bytes(), [0; 4], [0; 4]].concat();
        let mut pack = rec(b"PACK", &[(b"PLDT", in_cell(cell)), (b"PLDT", in_cell(npc))]);
        assert_eq!(package_union(&decoder, &mut pack, b"PLDT", &sigs), 1);
        assert_eq!((u32_at(&pack.subs[0].data, 4), u32_at(&pack.subs[1].data, 4)), (Some(cell), Some(0)));
    }

    #[test]
    fn scol_part_pairs_and_orphan_effects_drop() {
        let decoder = Decoder::for_game("fo4").unwrap();
        let sigs = Sigs { output: FxHashMap::from_iter([(0x0100_0900, *b"SCOL")]), masters: vec![FxHashMap::default()], master_count: 1 };
        let mut scol = rec(b"SCOL", &[(b"ONAM", 0x0100_0900u32.to_le_bytes().to_vec()), (b"DATA", vec![0; 28]), (b"ONAM", 0x0000_0010u32.to_le_bytes().to_vec()), (b"DATA", vec![1; 28])]);
        assert_eq!(strip_scol_parts(&decoder, &mut scol, &sigs), 1);
        assert_eq!(scol.subs.iter().map(|s| s.sig).collect::<Vec<_>>(), [*b"ONAM", *b"DATA"]);
        let mut alch = rec(b"ALCH", &[(b"EFID", vec![0; 4]), (b"EFIT", vec![0; 12]), (b"EFIT", vec![0; 12])]);
        assert_eq!(drop_orphan_effect_data(&mut alch), 1);
    }

    #[test]
    fn mgef_actor_values_keep_shared_engine_values_and_null_fo76_only_slots() {
        let decoder = Decoder::for_game("fo4").unwrap();
        let compiled = esp_authoring_core::plugin_runtime::compiled_schema_for_game_str("fo4").unwrap();
        let offset = struct_offset(&compiled, 131, "MGEF", "DATA", "actor_value").unwrap();
        let sigs = Sigs { output: FxHashMap::default(), masters: vec![FxHashMap::default()], master_count: 1 };
        let effect = |actor_value: u32| {
            let mut data = vec![0; 200];
            data[offset..offset + 4].copy_from_slice(&actor_value.to_le_bytes());
            rec(b"MGEF", &[(b"DATA", data)])
        };
        let actor_value = |rec: &Rec| u32_at(&rec.subs[0].data, offset);
        for (raw, kept) in [(0x2C3, 0x2C3), (0x32C, 0)] {
            let mut mgef = effect(raw);
            let shapes = decoder.shapes(&mgef);
            mgef_actor_values(&compiled, &mut mgef, &shapes, &sigs, Some(0), "fo4", true);
            assert_eq!(actor_value(&mgef), Some(kept));
        }
    }
}
