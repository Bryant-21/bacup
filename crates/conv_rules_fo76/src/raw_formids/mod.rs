//! `rewrite_raw_object_template_formids`: source-local `00xxxxxx` FormIDs left in the converted records would
//! be read as `Fallout4.esm` references; they are rewritten to the record the source FormID converted to, or
//! nulled / dropped where nothing claims them. Runs for every source game. For a non-FO76 source only an
//! index-0 id `Fallout4.esm` lacks can be a source id ([`Cx::new`], [`Cx::source_index`]). Each record is
//! held as [`Field`]s that carry the shape the decoder gave each subrecord (raw bytes for structs, `FormKey`
//! leaves for `formid` / `formid_array` and the split rows of [`crate::decoded`]); changed records go through
//! the host's decode/encode round trip.

use conv_core::error::ConversionError;
pub mod ctda;
mod npc;
mod pack;
mod regn;
mod vmad;

use rustc_hash::{FxHashMap, FxHashSet};

use conv_core::plugin::{Rec, Sig, Sub};
use conv_core::world::World;
use esp_authoring_core::plugin_runtime::authoring::authoring_serialize::rewrite_schema_form_ids_in_subrecord;
use esp_authoring_core::plugin_runtime::{CompiledSchema, SchemaSubrecordJson, compiled_schema_for_game, schema_record_spec, schema_subrecord_spec};

use crate::actor_values::fo4_hardcoded_actor_value;
use crate::decoded::{Decoder, Null, Shape};
use crate::family::{Ctx, Tally, target_sigs, u32_at};
use crate::sweeps::faction_relations::{SourceSpace, encode_target, encoded_targets_by_source_object_id};

pub use ctda::{RawConditionRewrite, rewrite_raw_condition_bytes};

pub const MASK: u32 = 0x00FF_FFFF;

#[derive(Clone)]
pub(crate) struct Field<'d> {
    pub sub: Sub,
    pub shape: Shape,
    pub codec: Option<&'d str>,
    pub leaves: Vec<(usize, Null)>,
}

impl Field<'_> {
    pub fn is_bytes(&self) -> bool {
        self.shape == Shape::Bytes
    }

    pub fn formid(&self) -> Option<Option<u32>> {
        (self.shape == Shape::Scalar && self.codec == Some("formid")).then(|| u32_at(&self.sub.data, 0).filter(|raw| *raw != 0))
    }
}

pub(crate) fn take_fields<'d>(decoder: &'d Decoder, rec: &mut Rec) -> Vec<Field<'d>> {
    decoder
        .metadata(&rec.sig, std::mem::take(&mut rec.subs))
        .map(|(sub, metadata)| Field { sub, shape: metadata.shape, codec: metadata.codec, leaves: metadata.leaves })
        .collect()
}

pub(crate) struct Cx {
    pub n: u32,
    pub encoded: FxHashMap<u32, u32>,
    pub footsteps: FxHashMap<u32, u32>,
    pub sigs: FxHashMap<u32, Sig>,
    pub master: Option<(FxHashSet<u32>, FxHashSet<u32>)>,
    /// Object ids under which `Fallout4.esm` keeps a different actor or list than the converted one.
    pub other_actors: FxHashSet<u32>,
    pub fo76_source: bool,
    /// FNV, FO3 and Oblivion conditions are lowered with target FormIDs already: an index-0 id there is
    /// Fallout4.esm's, never a source object id, so the CTDA rewrite must not run on them.
    pub target_encoded_conditions: bool,
}

impl Cx {
    /// Non-FO76 translates bind every FormID their rules understand, and their object ids overlap
    /// `Fallout4.esm`'s (FNV and FO3 merges, Skyrim, Starfield): an index-0 id the first master holds is
    /// already a target reference (an FNV IPDS material, a PKCU Travel template, an OMOD include), so no pass
    /// here may read it as a source id and move it onto the output record sharing that object id. FO76 struct
    /// bytes still hold source ids. Skyrim and Starfield never bind FSTS DATA, so its words are all source
    /// ids; `footsteps` keeps the mapped targets a footstep id would otherwise lose to a Fallout4.esm record
    /// of another signature.
    pub fn new(n: u32, mut encoded: FxHashMap<u32, u32>, sigs: FxHashMap<u32, Sig>, master: Option<(FxHashSet<u32>, FxHashSet<u32>)>, master_sig: &dyn Fn(u32) -> Option<Sig>, source_game: &str) -> Self {
        let fo76_source = source_game == "fo76";
        let mut footsteps = FxHashMap::default();
        if !fo76_source && let Some((ids, _)) = &master {
            let unbound_footsteps = matches!(source_game, "skyrimse" | "starfield");
            encoded.retain(|local, target| {
                let held = ids.contains(local);
                if held && unbound_footsteps && matches!((master_sig(*local), sigs.get(target)), (Some(sig), Some(mapped)) if sig != *mapped) {
                    footsteps.insert(*local, *target);
                }
                !held
            });
        }
        Cx { n, encoded, footsteps, sigs, master, other_actors: FxHashSet::default(), fo76_source, target_encoded_conditions: matches!(source_game, "fnv" | "fo3" | "oblivion") }
    }

    pub fn valid(&self, raw: u32) -> bool {
        if raw == 0 || raw >> 24 != 0 {
            return true;
        }
        self.master.as_ref().is_none_or(|(ids, _)| ids.contains(&(raw & MASK)))
    }

    pub fn valid_npc(&self, raw: u32) -> bool {
        raw != 0 && raw >> 24 == 0 && self.master.as_ref().is_some_and(|(_, npcs)| npcs.contains(&(raw & MASK)))
    }

    pub fn norm(&self, raw: u32) -> u32 {
        if raw & MASK == 0 { 0 } else { ((raw >> 24).min(self.n) << 24) | (raw & MASK) }
    }

    pub fn mapped_leaf(&self, raw: u32) -> Option<u32> {
        let local = raw & MASK;
        if local == 0 || !self.source_index(raw) {
            return None;
        }
        let encoded = *self.encoded.get(&local)?;
        if encoded != 0 && encoded >> 24 > self.n {
            return None;
        }
        (encoded != self.norm(raw)).then_some(encoded)
    }

    /// Whether a FormID's index can hold a source object id: any for FO76 (its decoded leaves sit at the
    /// output's index), only 0 otherwise (a master or output index is already the target's).
    pub fn source_index(&self, raw: u32) -> bool {
        self.fo76_source || raw >> 24 == 0
    }

    pub fn sig(&self, raw: u32) -> Option<&Sig> {
        self.sigs.get(&raw)
    }
}

pub fn put(data: &mut [u8], offset: usize, value: u32) {
    data[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

pub fn rewrite_formid_at(bytes: &mut [u8], offset: usize, encoded: &FxHashMap<u32, u32>) -> bool {
    let Some(raw) = u32_at(bytes, offset) else { return false };
    if raw == 0 || raw >> 24 != 0 {
        return false;
    }
    match encoded.get(&raw) {
        Some(target) if *target != raw => {
            put(bytes, offset, *target);
            true
        }
        _ => false,
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(crate) enum Rewrite {
    Unchanged,
    Changed,
    Invalid,
}

pub(crate) fn rewrite_or_validate_formid_at(bytes: &mut [u8], offset: usize, cx: &Cx) -> Rewrite {
    let Some(raw) = u32_at(bytes, offset) else { return Rewrite::Unchanged };
    if raw == 0 || raw >> 24 != 0 {
        return Rewrite::Unchanged;
    }
    if let Some(target) = cx.encoded.get(&raw) {
        if *target == raw {
            return Rewrite::Unchanged;
        }
        put(bytes, offset, *target);
        return Rewrite::Changed;
    }
    if cx.valid(raw) { Rewrite::Unchanged } else { Rewrite::Invalid }
}

pub(crate) fn rewrite_or_null_formid_at(bytes: &mut [u8], offset: usize, cx: &Cx) -> bool {
    match rewrite_or_validate_formid_at(bytes, offset, cx) {
        Rewrite::Unchanged => false,
        Rewrite::Changed => true,
        Rewrite::Invalid => {
            put(bytes, offset, 0);
            true
        }
    }
}

fn rewrite_or_null_at(bytes: &mut [u8], offsets: &[usize], cx: &Cx) -> bool {
    offsets.iter().fold(false, |changed, offset| rewrite_or_null_formid_at(bytes, *offset, cx) | changed)
}

pub fn run(world: &mut World<'_>, ctx: &Ctx) -> Result<Tally, ConversionError> {
    let mut tally = Tally::default();
    let n = world.target.masters.len() as u32;
    let mut encoded = encoded_targets_by_source_object_id(world);
    let decoder = Decoder::for_game(&ctx.target_game)?;
    let source_space = SourceSpace::of(world);
    if encoded.is_empty() && source_space.is_none() {
        return Ok(tally);
    }
    let mut sigs = FxHashMap::default();
    let mut all = Vec::new();
    for sig in target_sigs(&decoder.defs) {
        let ids = world.target_form_ids(&sig);
        for &raw in &ids {
            let fk = world.target_key(raw);
            if let Some(target) = encode_target(world, fk) {
                sigs.insert(target, sig);
                if source_space.is_none() && fk.local != 0 && world.is_target_plugin(fk) {
                    encoded.entry(fk.local).or_insert(target);
                }
            }
        }
        all.extend(ids);
    }
    if ctx.source_game == "fo76"
        && let Some(source) = &world.source
    {
        let own = source.own_index() << 24;
        for (from, to) in world.mappings().filter(|(from, _)| world.name(*from).eq_ignore_ascii_case(&source.name)) {
            let Some(target) = encode_target(world, to) else { continue };
            if let std::collections::hash_map::Entry::Vacant(slot) = sigs.entry(target)
                && let Some(sig) = source.sig(own | from.local).filter(|sig| matches!(sig, b"CELL" | b"REFR" | b"ACHR" | b"PGRE" | b"PHZD"))
            {
                slot.insert(sig);
            }
        }
    }
    let master = world.masters.first().map(|m| {
        let ids: FxHashSet<u32> = m.all_form_ids().map(|raw| raw & MASK).filter(|id| *id != 0).collect();
        let npcs = [b"NPC_", b"LVLN"].iter().flat_map(|sig| m.form_ids(sig)).map(|raw| raw & MASK).filter(|id| *id != 0).collect();
        (ids, npcs)
    });
    let first_master = world.masters.first();
    let master_sig = |local: u32| first_master.and_then(|m| m.sig((m.own_index() << 24) | local));
    let mut cx = Cx::new(n, encoded, sigs, master, &master_sig, &ctx.source_game);
    if cx.fo76_source {
        cx.other_actors = npc::other_actors(world);
    }
    let schema = compiled_schema_for_game(&ctx.target_game).ok();
    let audited_fnv = ctx.source_game == "fnv" && ctx.target_game == "fo4";
    let skyrim_weather = ctx.source_game == "skyrimse" && ctx.target_game == "fo4";
    let localized = world.target.is_localized();

    let mut changed_packs: FxHashMap<u32, Vec<Field<'_>>> = FxHashMap::default();
    let mut changed = Vec::new();
    for raw in all {
        let Some(mut rec) = world.target_record(raw) else { continue };
        let self_raw = encode_target(world, world.target_key(raw));
        let mut fs = take_fields(&decoder, &mut rec);
        let audited = (audited_fnv && rec.sig == *b"PACK" && world.is_target_plugin(world.target_key(raw)))
            .then(|| pack::audited_template(raw & MASK))
            .flatten()
            .filter(|expected| {
                let fell_back = pack::fell_back(&fs, *expected);
                if fell_back {
                    tally.warnings.push(format!("audited FNV PACK {:06X} fell back to travel; its template contract is not applied", raw & MASK));
                }
                !fell_back
            });
        if let Some(expected) = audited {
            pack::validate_audited(&fs, raw, expected)?;
        }
        let mut hit = schema.as_deref().is_some_and(|schema| schema_rewrite(&rec.sig, &mut fs, schema, &cx, source_space.as_ref()));
        hit |= master_leaves(&mut fs, &cx);
        hit |= xmsp(&mut fs, &cx);
        hit |= templates(&rec.sig, &mut fs, &cx, self_raw, |id| world.strings().and_then(|s| s.resolve(id)).is_some_and(|t| !t.is_empty()), localized);
        if skyrim_weather && rec.sig == *b"WTHR" {
            hit |= skyrim_weather_refs(world, &mut fs);
        }
        if let Some(expected) = audited {
            hit |= pack::restore_audited(&mut fs, raw, expected)?;
        }
        hit |= pack::resolve_template_inputs(world, &decoder, &changed_packs, &mut fs, &rec.sig, &cx);
        if hit {
            if rec.sig == *b"PACK" {
                changed_packs.insert(cx.norm(raw), fs.clone());
            }
            changed.push(Rec { subs: fs.into_iter().map(|f| f.sub).collect(), ..rec });
        }
    }
    tally.changed = changed.len() as u32;
    for rec in changed {
        tally.upserts.push(world.encode_target_record(rec)?);
    }
    Ok(tally)
}

fn schema_rewrite(sig: &Sig, fs: &mut [Field<'_>], schema: &CompiledSchema, cx: &Cx, source_space: Option<&SourceSpace>) -> bool {
    let Some(spec) = std::str::from_utf8(sig).ok().and_then(|sig| schema_record_spec(schema, sig)) else { return false };
    let mut occurrences: FxHashMap<Sig, usize> = FxHashMap::default();
    let mut changed = false;
    for f in fs.iter_mut().filter(|f| f.is_bytes()) {
        let occurrence = occurrences.entry(f.sub.sig).or_insert(0);
        let sub_spec = std::str::from_utf8(&f.sub.sig).ok().and_then(|s| schema_subrecord_spec(spec, s, *occurrence));
        *occurrence += 1;
        let Some(sub_spec) = sub_spec else { continue };
        // The FO4 schema would turn a local stage into an unrelated FormID before quest validation.
        if cx.fo76_source && f.sub.sig == *b"CTDA" && source_space.is_none() && ctda::local_stage_collides_with_nonquest(&f.sub.data, cx) {
            continue;
        }
        // No earlier pass binds the items of a quest alias: a number Fallout4.esm also holds names another item
        // there, and the quest counts the converted one.
        let alias_item = cx.fo76_source && sig == b"QUST" && f.sub.sig == *b"CNTO";
        let mut rewrite = |raw: u32| {
            if let Some(target) = source_space.and_then(|space| space.resolve(raw)) {
                return (target != raw).then_some(target);
            }
            if raw == 0 || raw >> 24 != 0 || (cx.valid(raw) && !alias_item) {
                return None;
            }
            cx.encoded.get(&raw).copied().filter(|target| *target != raw)
        };
        if f.sub.sig == *b"CTDA" && f.sub.data.len() == 32 && source_space.is_none()
            && condition_has_aligned_formids(sub_spec)
            && !f.sub.data.chunks_exact(4).any(|word| rewrite(u32::from_le_bytes(word.try_into().unwrap())).is_some())
        {
            continue;
        }
        let before = (cx.fo76_source && f.sub.sig == *b"CTDA" && source_space.is_none()).then(|| f.sub.data.clone());
        changed |= rewrite_schema_form_ids_in_subrecord(sub_spec, schema, &mut f.sub.data, &mut rewrite);
        // `ctda::rewrite_record` runs next. A Fallout4.esm id written here can also be the number of another
        // source record, and it would be mapped a second time, to that record.
        for offset in before.iter().flat_map(|b| ctda::fo76_condition_reference_offsets(b)) {
            let (Some(raw), Some(mapped)) = (before.as_ref().and_then(|b| u32_at(b, offset)), u32_at(&f.sub.data, offset)) else { continue };
            if mapped != raw && cx.encoded.get(&mapped).is_some_and(|again| *again != mapped) {
                put(&mut f.sub.data, offset, raw);
            }
        }
    }
    changed
}

fn condition_has_aligned_formids(spec: &SchemaSubrecordJson) -> bool {
    // Every four-byte slot in this fixed layout starts on a word boundary, irrespective of the field union's
    // chosen arm.
    spec.kind == "parsed" && spec.codec.as_deref() == Some("struct:B,B,B,B,I,H,B,B,I,I,I,I,i")
        && spec.union_variants.is_empty() && spec.union_selector.is_none() && spec._array.is_none()
        && spec.fields.iter().all(|field| field.array.is_none())
}

fn master_leaves(fs: &mut [Field<'_>], cx: &Cx) -> bool {
    if cx.n == 0 {
        return false;
    }
    let mut changed = false;
    for f in fs.iter_mut() {
        for &(offset, _) in &f.leaves {
            let Some(raw) = u32_at(&f.sub.data, offset) else { continue };
            if raw == 0 || raw >> 24 != 0 || cx.valid(raw) {
                continue;
            }
            if let Some(target) = cx.mapped_leaf(raw) {
                put(&mut f.sub.data, offset, target);
                changed = true;
            }
        }
    }
    changed
}

fn xmsp(fs: &mut [Field<'_>], cx: &Cx) -> bool {
    let mut changed = false;
    for f in fs.iter_mut().filter(|f| f.sub.sig == *b"XMSP") {
        if f.is_bytes() {
            changed |= rewrite_formid_at(&mut f.sub.data, 0, &cx.encoded);
        } else if let Some(Some(raw)) = f.formid()
            && let Some(target) = cx.mapped_leaf(raw)
        {
            put(&mut f.sub.data, 0, target);
            changed = true;
        }
    }
    changed
}

#[allow(clippy::too_many_arguments)]
fn templates(sig: &Sig, fs: &mut Vec<Field<'_>>, cx: &Cx, self_raw: Option<u32>, lstring_set: impl Fn(u32) -> bool, localized: bool) -> bool {
    let mut changed = false;
    for f in fs.iter_mut().filter(|f| f.sub.sig == *b"OBTS" && f.is_bytes()) {
        changed |= obts_bytes(&mut f.sub.data, cx);
    }
    if sig == b"OMOD" {
        for f in fs.iter_mut().filter(|f| f.is_bytes()) {
            match &f.sub.sig {
                b"MODS" => changed |= rewrite_formid_at(&mut f.sub.data, 0, &cx.encoded),
                b"DATA" => changed |= omod_data_bytes(&mut f.sub.data, cx),
                _ => {}
            }
        }
    }
    changed |= npc::template_actors(fs, cx, self_raw);
    if sig == b"PACK" {
        for f in fs.iter_mut().filter(|f| f.sub.sig == *b"PKCU" && f.is_bytes()) {
            changed |= rewrite_formid_at(&mut f.sub.data, 4, &cx.encoded);
        }
    }
    for f in fs.iter_mut().filter(|f| f.sub.sig == *b"VMAD" && f.is_bytes()) {
        changed |= vmad::rewrite(&mut f.sub.data, sig, cx);
    }
    if !cx.target_encoded_conditions {
        changed |= ctda::rewrite_record(fs, cx, sig == b"QUST");
    }
    changed |= bytes_pass(fs, sig, b"IPDS", b"PNAM", |data| data.len() == 8 && (rewrite_formid_at(data, 0, &cx.encoded) | rewrite_formid_at(data, 4, &cx.encoded)));
    changed |= bytes_pass(fs, sig, b"EXPL", b"DATA", |data| rewrite_or_null_at(data, &[0, 4, 8, 12, 16, 20, 24], cx));
    changed |= bytes_pass(fs, sig, b"FSTS", b"DATA", |data| data.len() % 4 == 0 && (rewrite_all_words(data, &cx.encoded) | rewrite_all_words(data, &cx.footsteps)));
    changed |= regn::weather_lists(sig, fs, cx);
    changed |= regn::sanitize(sig, fs, cx, &lstring_set, localized);
    changed |= bytes_pass(fs, sig, b"RFCT", b"DATA", |data| rewrite_formid_at(data, 0, &cx.encoded));
    for f in fs.iter_mut().filter(|f| f.sub.sig == *b"DSTD" && f.is_bytes()) {
        changed |= rewrite_formid_at(&mut f.sub.data, 8, &cx.encoded) | rewrite_formid_at(&mut f.sub.data, 12, &cx.encoded);
    }
    // shortcut: AMMO DNAM / HAZD DNAM / PROJ DNAM are FO4 structs, which the decoder keeps as bytes; the
    // FormKey branch of the AMMO pass cannot fire on a FO4 target.
    changed |= bytes_pass(fs, sig, b"AMMO", b"DNAM", |data| rewrite_or_null_formid_at(data, 0, cx));
    changed |= bytes_pass(fs, sig, b"HAZD", b"DNAM", |data| rewrite_or_null_at(data, &[24, 28, 32, 36], cx));
    changed |= bytes_pass(fs, sig, b"PROJ", b"DNAM", |data| rewrite_or_null_at(data, &[16, 20, 32, 36, 52, 56, 60, 80, 84, 89], cx));
    for f in fs.iter_mut().filter(|f| f.sub.sig == *b"PRPS" && f.is_bytes()) {
        changed |= prps_bytes(&mut f.sub.data, cx);
    }
    changed |= bytes_pass(fs, sig, b"STAG", b"TNAM", |data| rewrite_formid_at(data, 0, &cx.encoded));
    changed |= placed_ref_locations(sig, fs, cx);
    changed |= npc::sanitize_runtime_refs(sig, fs, cx);
    changed
}

fn bytes_pass(fs: &mut [Field<'_>], sig: &Sig, rec: &Sig, sub: &Sig, mut f: impl FnMut(&mut Vec<u8>) -> bool) -> bool {
    if sig != rec {
        return false;
    }
    fs.iter_mut().filter(|field| field.sub.sig == *sub && field.is_bytes()).fold(false, |changed, field| f(&mut field.sub.data) | changed)
}

fn rewrite_all_words(data: &mut [u8], encoded: &FxHashMap<u32, u32>) -> bool {
    (0..data.len()).step_by(4).fold(false, |changed, offset| rewrite_formid_at(data, offset, encoded) | changed)
}

pub fn rewrite_obts_bytes(bytes: &mut [u8], encoded: &FxHashMap<u32, u32>, valid: &dyn Fn(u32) -> bool) -> bool {
    const FIXED_HEADER_LEN: usize = 16;
    const INCLUDE_ROW_LEN: usize = 7;
    const PROPERTY_ROW_LEN: usize = 24;
    if bytes.len() < FIXED_HEADER_LEN + 2 {
        return false;
    }
    let include_count = u32_at(bytes, 0).unwrap() as usize;
    let property_count = u32_at(bytes, 4).unwrap() as usize;
    let keyword_count = bytes[15] as usize;
    let includes_start = FIXED_HEADER_LEN + keyword_count * 4 + 2;
    let Some(includes_end) = include_count.checked_mul(INCLUDE_ROW_LEN).and_then(|len| includes_start.checked_add(len)) else { return false };
    if bytes.len() < includes_end {
        return false;
    }
    let can_scan_properties =
        property_count.checked_mul(PROPERTY_ROW_LEN).and_then(|len| includes_end.checked_add(len)).is_some_and(|end| end <= bytes.len());
    let mut changed = false;
    for index in 0..keyword_count {
        changed |= rewrite_formid_at(bytes, FIXED_HEADER_LEN + index * 4, encoded);
    }
    for index in 0..include_count {
        changed |= rewrite_formid_at(bytes, includes_start + index * INCLUDE_ROW_LEN, encoded);
    }
    if can_scan_properties {
        for index in 0..property_count {
            changed |= property_row(bytes, includes_end + index * PROPERTY_ROW_LEN, encoded, valid);
        }
    }
    changed
}

fn obts_bytes(bytes: &mut [u8], cx: &Cx) -> bool {
    rewrite_obts_bytes(bytes, &cx.encoded, &|raw| cx.valid(raw))
}

/// Value 1 is a FormID for value types 4/6 (xEdit's Value1 decider; an unmapped source-local residue is
/// nulled), and for material-swap rows (5/13/89) whatever the type (left as is when unmapped); Value 2 only
/// for material-swap rows.
fn property_row(bytes: &mut [u8], row: usize, encoded: &FxHashMap<u32, u32>, valid: &dyn Fn(u32) -> bool) -> bool {
    let material_swap = bytes.get(row + 8..row + 10).is_some_and(|p| matches!(u16::from_le_bytes([p[0], p[1]]), 5 | 13 | 89));
    let mut changed = false;
    if matches!(bytes.get(row), Some(4 | 6)) {
        changed |= rewrite_formid_at(bytes, row + 12, encoded);
        if let Some(raw) = u32_at(bytes, row + 12)
            && raw != 0
            && raw >> 24 == 0
            && !valid(raw)
        {
            put(bytes, row + 12, 0);
            changed = true;
        }
    } else if material_swap {
        changed |= rewrite_formid_at(bytes, row + 12, encoded);
    }
    if material_swap {
        changed |= rewrite_formid_at(bytes, row + 16, encoded);
    }
    changed
}

fn omod_data_bytes(bytes: &mut [u8], cx: &Cx) -> bool {
    const HEADER_LEN: usize = 20;
    const INCLUDE_ROW_LEN: usize = 7;
    const PROPERTY_ROW_LEN: usize = 24;
    if bytes.len() < HEADER_LEN + 4 {
        return false;
    }
    let include_count = u32_at(bytes, 0).unwrap() as usize;
    let property_count = u32_at(bytes, 4).unwrap() as usize;
    let slot_count = u32_at(bytes, HEADER_LEN).unwrap() as usize;
    let slots_start = HEADER_LEN + 4;
    let Some(includes_start) = slot_count.checked_mul(4).and_then(|len| slots_start.checked_add(len)).and_then(|s| s.checked_add(4)) else {
        return false;
    };
    let Some(includes_end) = include_count.checked_mul(INCLUDE_ROW_LEN).and_then(|len| includes_start.checked_add(len)) else { return false };
    let Some(properties_end) = property_count.checked_mul(PROPERTY_ROW_LEN).and_then(|len| includes_end.checked_add(len)) else { return false };
    if properties_end > bytes.len() {
        return false;
    }
    let mut changed = rewrite_formid_at(bytes, 16, &cx.encoded);
    for index in 0..slot_count {
        changed |= rewrite_formid_at(bytes, slots_start + index * 4, &cx.encoded);
    }
    for index in 0..include_count {
        changed |= rewrite_formid_at(bytes, includes_start + index * INCLUDE_ROW_LEN, &cx.encoded);
    }
    for index in 0..property_count {
        changed |= property_row(bytes, includes_end + index * PROPERTY_ROW_LEN, &cx.encoded, &|raw| cx.valid(raw));
    }
    changed
}

fn prps_bytes(bytes: &mut Vec<u8>, cx: &Cx) -> bool {
    if bytes.len() % 8 != 0 {
        return false;
    }
    let mut changed = false;
    let mut kept = Vec::with_capacity(bytes.len());
    for row in bytes.chunks_exact(8) {
        let raw = u32_at(row, 0).unwrap();
        if raw == 0 {
            changed = true;
            continue;
        }
        let mut row = row.to_vec();
        if raw >> 24 == 0 {
            let target = cx.encoded.get(&raw).copied().filter(|t| cx.sig(*t).is_none_or(|sig| sig == b"AVIF") || !cx.valid(raw));
            if let Some(target) = target {
                if target != raw {
                    put(&mut row, 0, target);
                    changed = true;
                }
            } else if !cx.valid(raw) && fo4_hardcoded_actor_value(raw, cx.fo76_source).is_none() {
                changed = true;
                continue;
            }
        }
        kept.extend_from_slice(&row);
    }
    if changed {
        *bytes = kept;
    }
    changed
}

fn placed_ref_locations(sig: &Sig, fs: &mut Vec<Field<'_>>, cx: &Cx) -> bool {
    if !matches!(sig, b"ACHR" | b"REFR" | b"PGRE") {
        return false;
    }
    let mut changed = false;
    fs.retain_mut(|f| {
        if !f.is_bytes() {
            return true;
        }
        let remove = match &f.sub.sig {
            b"XLCN" | b"XEZN" | b"XCZC" => match rewrite_or_validate_formid_at(&mut f.sub.data, 0, cx) {
                Rewrite::Invalid => {
                    changed = true;
                    true
                }
                rewrite => {
                    changed |= rewrite == Rewrite::Changed;
                    !location_signature_matches(&f.sub.sig, &f.sub.data, cx)
                }
            },
            b"XLRT" => {
                let had = !f.sub.data.is_empty();
                changed |= loc_ref_types(&mut f.sub.data, cx);
                had && f.sub.data.is_empty()
            }
            _ => false,
        };
        changed |= remove;
        !remove
    });
    changed
}

fn location_signature_matches(sub: &Sig, bytes: &[u8], cx: &Cx) -> bool {
    let Some(raw) = u32_at(bytes, 0) else { return true };
    if raw == 0 {
        return true;
    }
    match cx.sig(raw) {
        Some(target) => match sub {
            b"XLCN" => target == b"LCTN",
            b"XEZN" => target == b"ECZN",
            _ => true,
        },
        None => sub != b"XEZN" || (!cx.fo76_source && raw >> 24 < cx.n),
    }
}

fn loc_ref_types(bytes: &mut Vec<u8>, cx: &Cx) -> bool {
    if bytes.is_empty() || bytes.len() % 4 != 0 {
        return false;
    }
    let mut changed = false;
    let mut kept = Vec::with_capacity(bytes.len());
    for chunk in bytes.chunks(4) {
        let mut raw = chunk.to_vec();
        match rewrite_or_validate_formid_at(&mut raw, 0, cx) {
            Rewrite::Unchanged => kept.extend_from_slice(&raw),
            Rewrite::Changed => {
                changed = true;
                kept.extend_from_slice(&raw);
            }
            Rewrite::Invalid => changed = true,
        }
    }
    if changed {
        *bytes = kept;
    }
    changed
}

fn skyrim_weather_refs(world: &World<'_>, fs: &mut [Field<'_>]) -> bool {
    let mut changed = false;
    for f in fs.iter_mut().filter(|f| f.is_bytes()) {
        let offsets: Vec<usize> = match &f.sub.sig {
            b"WGDR" | b"IMSP" => (0..f.sub.data.len()).step_by(4).collect(),
            b"SNAM" => vec![0],
            b"UNAM" => vec![0, 8],
            _ => continue,
        };
        for offset in offsets {
            let Some(raw) = u32_at(&f.sub.data, offset) else { continue };
            if raw >> 24 == 0 {
                continue;
            }
            if let Some(target) = skyrim_mapped(world, raw)
                && target != raw
            {
                put(&mut f.sub.data, offset, target);
                changed = true;
            }
        }
    }
    changed
}

fn skyrim_mapped(world: &World<'_>, raw: u32) -> Option<u32> {
    let source = world.source.as_ref()?;
    let index = (raw >> 24) as usize;
    if index > source.masters.len() {
        return None;
    }
    let source_fk = world.source_key(raw);
    let target = world.map_source(source_fk).or_else(|| {
        let name = world.name(source_fk);
        let target_master = world.target.masters.iter().any(|m| m.eq_ignore_ascii_case(name));
        let deferred_output = world.preserve_source_ids() && name.eq_ignore_ascii_case(&world.target.name) && name.eq_ignore_ascii_case(&source.name);
        (target_master || deferred_output).then_some(source_fk)
    })?;
    if target.local == 0 {
        return Some(0);
    }
    let name = world.name(target);
    let index = if name.eq_ignore_ascii_case(&world.target.name) {
        world.target.masters.len()
    } else {
        world.target.masters.iter().position(|m| m.eq_ignore_ascii_case(name))?
    };
    (index <= 0xFF).then(|| ((index as u32) << 24) | (target.local & MASK))
}

crate::family::rule!(REWRITE_RAW_OBJECT_TEMPLATE_FORMIDS, "rewrite_raw_object_template_formids", run, crate::family::always);

pub const FACTORIES: &[conv_core::engine::RuleFactory] = &[REWRITE_RAW_OBJECT_TEMPLATE_FORMIDS];

#[cfg(test)]
mod tests {
    use super::*;

    fn legacy_fields<'d>(decoder: &'d Decoder, rec: &Rec) -> Vec<Field<'d>> {
        let shapes = decoder.shapes(rec);
        let codecs = decoder.codecs(rec);
        let mut leaves = vec![Vec::new(); rec.subs.len()];
        for site in decoder.sites(rec) {
            leaves[site.sub].push((site.offset, site.null));
        }
        rec.subs.iter().zip(shapes).zip(codecs).zip(leaves)
            .map(|(((sub, shape), codec), leaves)| Field { sub: sub.clone(), shape, codec, leaves }).collect()
    }

    fn assert_fields_eq(actual: &[Field<'_>], expected: &[Field<'_>]) {
        assert_eq!(actual.len(), expected.len());
        for (actual, expected) in actual.iter().zip(expected) {
            assert_eq!(actual.sub, expected.sub);
            assert_eq!(actual.shape, expected.shape);
            assert_eq!(actual.codec, expected.codec);
            assert_eq!(actual.leaves, expected.leaves);
        }
    }

    fn metadata_fixtures() -> Vec<Rec> {
        let rec = |sig: Sig, subs: Vec<Sub>| Rec { sig, form_id: OWN | SOURCE, flags: 0, version_control: 7, form_version: 131, version2: 9, subs };
        let sub = |sig: Sig, data: &[u8]| Sub { sig, data: data.to_vec() };
        let mut records: Vec<_> = BYTE_PASSES.iter().map(|(_, sig, field, _, build)| rec(**sig, vec![sub(**field, &build(SOURCE))])).collect();
        records.extend([
            rec(*b"PACK", vec![sub(*b"CNAM", &[1; 4]), sub(*b"PNAM", &[2; 4]), sub(*b"PKCU", &[0; 12]), sub(*b"ANAM", b"Object\0"), sub(*b"CNAM", &[3; 4]), sub(*b"UNAM", &[0]), sub(*b"XNAM", &[0; 4]), sub(*b"CNAM", &[4; 4]), sub(*b"PNAM", b"Travel\0")]),
            rec(*b"PERK", vec![sub(*b"DATA", &[0; 4]), sub(*b"PRKE", &[0, 0]), sub(*b"DATA", &[0; 4]), sub(*b"DATA", &[1; 8]), sub(*b"PRKF", &[]), sub(*b"DATA", &[2; 4]), sub(*b"PRKE", &[1, 0]), sub(*b"DATA", &[3; 3]), sub(*b"DATA", &[4; 4]), sub(*b"PRKE", &[2, 0, 0]), sub(*b"DATA", &[5; 8])]),
            rec(*b"SCEN", vec![sub(*b"TNAM", &[0; 4]), sub(*b"VNAM", &[0; 4]), sub(*b"TNAM", &[0xFF, 0, 0, 0]), sub(*b"HNAM", &[]), sub(*b"FNAM", &[0; 2]), sub(*b"HNAM", &[]), sub(*b"FNAM", &[0; 4])]),
            rec(*b"TERM", vec![sub(*b"SNAM", &[1; 4]), sub(*b"ZNAM", &[0; 24]), sub(*b"ZNAM", &[0; 23]), sub(*b"XMRK", &[]), sub(*b"SNAM", &[0; 4]), sub(*b"SNAM", &[])]),
            rec(*b"FURN", vec![sub(*b"SNAM", &[0; 4]), sub(*b"XMRK", &[]), sub(*b"SNAM", &[1; 4])]),
            rec(*b"QUST", vec![sub(*b"SNAM", &[0; 4])]),
            rec(*b"REGN", vec![sub(*b"RDWT", &[]), sub(*b"RDWT", &[0; 24]), sub(*b"RDWT", &[0; 13])]),
            rec(*b"LCTN", vec![sub(*b"LCUN", &[0; 24]), sub(*b"LCEP", &[0; 24]), sub(*b"LCEP", &[])]),
            rec(*b"LVLI", vec![sub(*b"LLKC", &[0; 12]), sub(*b"LLKC", &[0; 8]), sub(*b"LLKC", &[])]),
            rec(*b"LVLN", vec![sub(*b"LVLO", &[0; 12]), sub(*b"LVLO", &[0; 11])]),
            rec(*b"COBJ", vec![sub(*b"FVPA", &[0; 24]), sub(*b"FVPA", &[])]),
            rec(*b"IDLE", vec![sub(*b"ANAM", &[0; 8]), sub(*b"ANAM", &[0; 7])]),
            rec(*b"SHOU", vec![sub(*b"SNAM", &[0; 12])]),
            rec(*b"ARMO", vec![sub(*b"KWDA", &[0; 8]), sub(*b"KWDA", &[]), sub(*b"KWDA", &[0; 5]), sub(*b"RNAM", &[0; 3]), sub(*b"RNAM", &[0; 4]), sub(*b"ZZZZ", &[0; 4])]),
            rec(*b"WEAP", vec![sub(*b"DATA", &[0; 4]), sub(*b"BFCB", b"Component\0"), sub(*b"DATA", &[1; 4]), sub(*b"BFCE", &[]), sub(*b"DATA", &[2; 4])]),
        ]);
        records
    }

    #[test]
    fn owned_metadata_matches_three_walks_and_reuses_payloads() {
        for game in ["fo4", "fo76", "fnv", "skyrimse", "starfield"] {
            let decoder = Decoder::for_game(game).unwrap();
            for mut rec in metadata_fixtures() {
                let expected = legacy_fields(&decoder, &rec);
                let pointers: Vec<_> = rec.subs.iter().map(|sub| sub.data.as_ptr()).collect();
                let actual = take_fields(&decoder, &mut rec);
                assert!(rec.subs.is_empty());
                assert_fields_eq(&actual, &expected);
                assert_eq!(actual.iter().map(|field| field.sub.data.as_ptr()).collect::<Vec<_>>(), pointers);
            }
        }
    }

    #[test]
    fn owned_fields_preserve_fo76_and_fnv_rewrite_bytes() {
        let decoder = Decoder::for_game("fo4").unwrap();
        let schema = compiled_schema_for_game("fo4").unwrap();
        for source in ["fo76", "fnv"] {
            let cx = Cx::new(8, [(SOURCE, OWN | SOURCE)].into_iter().collect(), FxHashMap::default(), Some((FxHashSet::default(), FxHashSet::default())), &|_| None, source);
            for mut rec in metadata_fixtures() {
                let mut expected = legacy_fields(&decoder, &rec);
                let mut actual = take_fields(&decoder, &mut rec);
                let rewrite = |fs: &mut Vec<Field<'_>>| {
                    schema_rewrite(&rec.sig, fs, &schema, &cx, None)
                        | master_leaves(fs, &cx)
                        | xmsp(fs, &cx)
                        | templates(&rec.sig, fs, &cx, Some(rec.form_id), |_| false, false)
                };
                assert_eq!(rewrite(&mut actual), rewrite(&mut expected));
                assert_fields_eq(&actual, &expected);
            }
        }
    }

    #[test]
    fn prps_rows_naming_a_master_avif_survive_a_colliding_source_mapping() {
        let own = 0x0800_0000;
        let cx = Cx {
            n: 8,
            encoded: [(0x24_9E6B, own | 0x24_9E6B), (0x50, own | 0x60)].into_iter().collect(),
            footsteps: FxHashMap::default(),
            sigs: [(own | 0x24_9E6B, *b"MSTT"), (own | 0x60, *b"AVIF")].into_iter().collect(),
            master: Some(([0x24_9E6B, 0x50].into_iter().collect(), FxHashSet::default())),
            other_actors: FxHashSet::default(),
            fo76_source: true,
            target_encoded_conditions: false,
        };
        let row = |av: u32| [av.to_le_bytes(), 1.0f32.to_le_bytes()].concat();
        let mut prps = [row(0x24_9E6B), row(0x50)].concat();
        assert!(prps_bytes(&mut prps, &cx));
        assert_eq!(prps, [row(0x24_9E6B), row(own | 0x60)].concat());
    }

    #[test]
    fn user_mod_struct_formids_past_index_zero_resolve_through_its_own_index_space() {
        use conv_core::plugin::Plugin;
        use std::sync::Arc;
        const MOD: &str = "The Frontier.esm";
        let source_masters = ["FalloutNV.esm", "DeadMoney.esm", "HonestHearts.esm", "OldWorldBlues.esm", "LonesomeRoad.esm"];
        let target_masters = ["Fallout4.esm", "DLCRobot.esm", "DLCworkshop01.esm", "DLCCoast.esm", "DLCworkshop02.esm", "DLCworkshop03.esm", "DLCNukaWorld.esm", "XDI.esm", "FNV.esm"];
        let rec = |sig: &[u8; 4], form_id: u32, subs: Vec<Sub>| Rec { sig: *sig, form_id, flags: 0, version_control: 0, form_version: 131, version2: 0, subs };
        let workshop03 = Plugin::from_records("DLCworkshop03.esm", &["Fallout4.esm"], &[rec(b"FACT", 0x0100_0801, vec![])]).unwrap();
        let world = conv_core::world::World::new(
            Plugin::from_records(MOD, &target_masters, &[]).unwrap(),
            vec![Arc::new(Plugin::from_records("Fallout4.esm", &[], &[]).unwrap()), Arc::new(workshop03)],
            Some(Arc::new(Plugin::from_records(MOD, &source_masters, &[]).unwrap())),
        )
        .with_mapper_entries(
            &Default::default(),
            [
                ((MOD, 0x69_F740), (MOD, 0x69_F740)),
                (("FalloutNV.esm", 0x69_F740), ("FNV.esm", 0x69_F740)),
                (("DeadMoney.esm", 0x1234), ("FNV.esm", 0x80_1234)),
                ((MOD, 0x00_9DD6), (MOD, 0x00_9DD6)),
                (("DeadMoney.esm", 0x00_9DD6), ("FNV.esm", 0x80_9DD6)),
                (("FalloutNV.esm", 0x01_55A9), ("FNV.esm", 0x01_55A9)),
                (("HonestHearts.esm", 0x01_55A9), ("FNV.esm", 0x71_55A9)),
            ],
        );
        let encoded = encoded_targets_by_source_object_id(&world);
        assert_eq!(encoded.get(&0x69_F740), Some(&0x0869_F740), "index 0 is FalloutNV.esm, never the mod's record at the same object id");
        assert_eq!(encoded.get(&0x01_55A9), Some(&0x0801_55A9), "nor a DLC's");
        let space = SourceSpace::of(&world).unwrap();
        assert_eq!(space.resolve(0x0500_9DD6), Some(0x0900_9DD6), "the mod's own faction keeps its identity");
        assert_eq!(space.resolve(0x0100_9DD6), Some(0x0880_9DD6));
        assert_eq!(space.resolve(0x0900_9DD6), None, "an output FormID is past the source's index space");

        let mut rdot = vec![0u8; 104];
        rdot[..4].copy_from_slice(&0x01_55A9u32.to_le_bytes());
        let mut regn = rec(b"REGN", 0x0900_0900, vec![Sub { sig: *b"RDOT", data: rdot }]);

        let snam = |faction: u32| Sub { sig: *b"SNAM", data: [faction.to_le_bytes(), [0; 4]].concat() };
        let mut npc = rec(b"NPC_", 0x0900_0ADE, vec![snam(0x0569_F740), snam(0x0100_1234), snam(0x0400_5555), snam(0x0500_0801)]);
        let decoder = Decoder::for_game("fo4").unwrap();
        let schema = compiled_schema_for_game("fo4").unwrap();
        let cx = Cx::new(9, encoded, FxHashMap::default(), Some((FxHashSet::default(), FxHashSet::default())), &|_| None, "fnv");
        let mut conditions = [bytes_field(b"CTDA", with(word(32, 24, 0x0500_9DD6), 20, &2u32.to_le_bytes()))];
        assert!(schema_rewrite(b"INFO", &mut conditions, &schema, &cx, Some(&space)));
        assert_eq!(u32_at(&conditions[0].sub.data, 24), Some(0x0900_9DD6));
        let mut fs = take_fields(&decoder, &mut npc);
        assert!(schema_rewrite(b"NPC_", &mut fs, &schema, &cx, Some(&space)));
        let factions: Vec<u32> = fs.iter().map(|f| u32_at(&f.sub.data, 0).unwrap()).collect();
        assert_eq!(factions, [0x0969_F740, 0x0880_1234, 0, 0x0500_0801], "own → 09, DLC → FNV.esm, unconverted → null, bound DLCworkshop03 kept");
        let mut fs = take_fields(&decoder, &mut regn);
        schema_rewrite(b"REGN", &mut fs, &schema, &cx, Some(&space));
        assert_eq!(u32_at(&fs[0].sub.data, 0), Some(0x0801_55A9), "RDOT TreeDead03 stays FalloutNV.esm's");
        assert!(SourceSpace::of(&conv_core::world::World::new(Plugin::from_records("FNV.esm", &target_masters[..8], &[]).unwrap(), vec![], Some(Arc::new(Plugin::from_records("FalloutNV.esm", &[], &[]).unwrap())))).is_none());
    }

    fn bytes_field(sig: &Sig, data: Vec<u8>) -> Field<'static> {
        Field { sub: Sub { sig: *sig, data }, shape: Shape::Bytes, codec: None, leaves: Vec::new() }
    }

    const BOUND: u32 = 0x01_2F34;
    const SOURCE: u32 = 0x01_2F99;
    const OWN: u32 = 0x0800_0000;

    fn cx_for(fo76_source: bool) -> Cx {
        let encoded = [(BOUND, OWN | BOUND), (SOURCE, OWN | SOURCE)].into_iter().collect();
        let master = Some(([BOUND].into_iter().collect(), FxHashSet::default()));
        Cx::new(8, encoded, FxHashMap::default(), master, &|_| None, if fo76_source { "fo76" } else { "skyrimse" })
    }

    fn word(len: usize, at: usize, id: u32) -> Vec<u8> {
        let mut data = vec![0; len];
        put(&mut data, at, id);
        data
    }

    fn with(mut data: Vec<u8>, at: usize, bytes: &[u8]) -> Vec<u8> {
        data[at..at + bytes.len()].copy_from_slice(bytes);
        data
    }

    #[test]
    fn fo76_get_stage_done_keeps_local_stages_that_collide_with_mapped_form_ids() {
        let schema = compiled_schema_for_game("fo4").unwrap();
        let mut cx = cx_for(true);
        cx.encoded.insert(3000, OWN | 3000);
        cx.sigs.insert(OWN | 3000, *b"REFR");
        let local = with(word(32, 12, 3000), 8, &59u16.to_le_bytes());
        let explicit = with(local.clone(), 16, &230u32.to_le_bytes());
        let mut fields = [
            bytes_field(b"INDX", 3000u32.to_le_bytes().to_vec()),
            bytes_field(b"CTDA", local.clone()),
            bytes_field(b"CTDA", explicit),
        ];
        schema_rewrite(b"INFO", &mut fields, &schema, &cx, None);
        assert_eq!(fields[1].sub.data, local);
        assert_eq!(u32_at(&fields[2].sub.data, 12), Some(OWN | 3000));
        cx.fo76_source = false;
        schema_rewrite(b"QUST", &mut fields, &schema, &cx, None);
        assert_eq!(u32_at(&fields[1].sub.data, 12), Some(OWN | 3000));
        cx.fo76_source = true;
        fields[1].sub.data = local;
        cx.sigs.insert(OWN | 3000, *b"QUST");
        schema_rewrite(b"QUST", &mut fields, &schema, &cx, None);
        assert_eq!(u32_at(&fields[1].sub.data, 12), Some(OWN | 3000), "explicit quest at stage zero");
    }

    #[test]
    fn fo76_condition_ids_are_mapped_once_when_the_target_is_also_a_source_id() {
        const DUNGEON: u32 = 0x39_6B77;
        const FO4_DUNGEON: u32 = 0x02_54BC;
        let schema = compiled_schema_for_game("fo4").unwrap();
        let encoded = [(DUNGEON, FO4_DUNGEON), (FO4_DUNGEON, OWN | FO4_DUNGEON)].into_iter().collect();
        let master = Some(([FO4_DUNGEON].into_iter().collect(), FxHashSet::default()));
        let cx = Cx::new(8, encoded, FxHashMap::default(), master, &|_| None, "fo76");
        let row = |id| bytes_field(b"CTDA", with(word(32, 12, id), 8, &562u16.to_le_bytes()));
        let mut fs = vec![row(DUNGEON), row(FO4_DUNGEON)];
        schema_rewrite(b"QUST", &mut fs, &schema, &cx, None);
        ctda::rewrite_record(&mut fs, &cx, true);
        let ids: Vec<_> = fs.iter().map(|f| u32_at(&f.sub.data, 12)).collect();
        assert_eq!(ids, [Some(FO4_DUNGEON), Some(OWN | FO4_DUNGEON)]);
    }

    #[test]
    fn a_quest_alias_gives_the_converted_item_and_not_fallout4s_of_the_same_number() {
        let schema = compiled_schema_for_game("fo4").unwrap();
        let item = |sig: &Sig, id: u32| {
            let mut fs = [bytes_field(b"CNTO", [id.to_le_bytes(), 1u32.to_le_bytes()].concat())];
            schema_rewrite(sig, &mut fs, &schema, &cx_for(true), None);
            u32_at(&fs[0].sub.data, 0)
        };
        assert_eq!(item(b"QUST", BOUND), Some(OWN | BOUND));
        assert_eq!(item(b"QUST", 0x0F), Some(0x0F), "caps have no converted record");
        assert_eq!(item(b"NPC_", BOUND), Some(BOUND), "bound to Fallout 4's by the translation");
    }

    #[test]
    fn condition_schema_rewrite_matches_the_full_walker() {
        let schema = compiled_schema_for_game("fo4").unwrap();
        let info = schema_record_spec(&schema, "INFO").unwrap();
        let cx = cx_for(false);
        let mut condition = vec![0; 32];
        condition[0] = 4;
        condition[8..10].copy_from_slice(&258u16.to_le_bytes());
        put(&mut condition, 20, 2);
        let mut rows = vec![
            condition.clone(),
            with(condition.clone(), 4, &BOUND.to_le_bytes()),
            with(condition.clone(), 13, &SOURCE.to_le_bytes()),
            word(32, 4, SOURCE),
            vec![],
            vec![0; 3],
        ];
        rows.push(with(word(32, 12, SOURCE), 8, &u16::MAX.to_le_bytes()));
        for offset in [4, 12, 16, 24] {
            let mut data = condition.clone();
            put(&mut data, offset, SOURCE);
            let mut fs = [bytes_field(b"CTDA", data.clone())];
            assert!(schema_rewrite(b"INFO", &mut fs, &schema, &cx, None), "offset {offset}");
            assert_eq!(u32_at(&fs[0].sub.data, offset), Some(OWN | SOURCE));
            rows.push(data);
        }
        let mut irregular = with(condition, 4, &SOURCE.to_le_bytes());
        rows.push(irregular[..31].to_vec());
        irregular.push(0xff);
        rows.push(irregular);

        let mut fields: Vec<_> = rows.iter().cloned().map(|row| bytes_field(b"CTDA", row)).collect();
        let mut changed = false;
        for (occurrence, row) in rows.iter_mut().enumerate() {
            let spec = schema_subrecord_spec(info, "CTDA", occurrence).unwrap();
            changed |= rewrite_schema_form_ids_in_subrecord(spec, &schema, row, &mut |raw| (raw == SOURCE).then_some(OWN | SOURCE));
        }
        assert_eq!(schema_rewrite(b"INFO", &mut fields, &schema, &cx, None), changed);
        assert!(fields.iter().map(|f| &f.sub.data).eq(&rows));
    }

    #[test]
    fn unfamiliar_condition_layouts_use_the_schema_walker() {
        let fo4 = compiled_schema_for_game("fo4").unwrap();
        let mut info = schema_record_spec(&fo4, "INFO").unwrap().clone();
        let spec = info.subrecords.iter_mut().find(|s| s.id == "CTDA").unwrap();
        assert!(condition_has_aligned_formids(spec));
        spec.fields[0].array = Some(serde_json::from_value(serde_json::json!({"layout": "counted"})).unwrap());
        assert!(!condition_has_aligned_formids(spec));
        spec.fields[0].array = None;
        spec.union_variants.push(Default::default());
        assert!(!condition_has_aligned_formids(spec));
        spec.union_variants.clear();
        spec.kind = "custom_codec".into();
        assert!(!condition_has_aligned_formids(spec));
        spec.kind = "parsed".into();
        spec.codec = Some("struct:B,I".into());
        spec.fields[1].kind = "formid".into();
        assert!(!condition_has_aligned_formids(spec));
        let schema = CompiledSchema { records: [("INFO".into(), info)].into(), enums: Default::default() };
        let mut fs = [bytes_field(b"CTDA", word(32, 1, SOURCE))];
        assert!(schema_rewrite(b"INFO", &mut fs, &schema, &cx_for(false), None));
        assert_eq!(u32_at(&fs[0].sub.data, 1), Some(OWN | SOURCE));
    }

    fn after(cx: &Cx, rec: &Sig, field: Field<'static>, at: usize) -> Option<u32> {
        let sub = field.sub.sig;
        let mut fs = vec![field];
        master_leaves(&mut fs, cx);
        xmsp(&mut fs, cx);
        templates(rec, &mut fs, cx, None, |_| false, false);
        fs.iter().find(|f| f.sub.sig == sub).and_then(|f| u32_at(&f.sub.data, at))
    }

    type Build = fn(u32) -> Vec<u8>;

    const BYTE_PASSES: &[(&str, &Sig, &Sig, usize, Build)] = &[
        ("XMSP", b"REFR", b"XMSP", 0, |id| word(4, 0, id)),
        ("OBTS keyword", b"ARMO", b"OBTS", 16, |id| with(word(22, 16, id), 15, &[1])),
        ("OBTS include", b"ARMO", b"OBTS", 18, |id| with(word(25, 18, id), 0, &1u32.to_le_bytes())),
        ("OBTS property", b"ARMO", b"OBTS", 30, |id| with(with(word(42, 30, id), 4, &1u32.to_le_bytes()), 18, &[4])),
        ("OMOD MODS", b"OMOD", b"MODS", 0, |id| word(4, 0, id)),
        ("OMOD attach point", b"OMOD", b"DATA", 16, |id| word(28, 16, id)),
        ("OMOD attach slot", b"OMOD", b"DATA", 24, |id| with(word(32, 24, id), 20, &1u32.to_le_bytes())),
        ("OMOD include", b"OMOD", b"DATA", 28, |id| with(word(35, 28, id), 0, &1u32.to_le_bytes())),
        ("OMOD property", b"OMOD", b"DATA", 40, |id| with(with(word(52, 40, id), 4, &1u32.to_le_bytes()), 28, &[4])),
        ("PKCU", b"PACK", b"PKCU", 4, |id| word(12, 4, id)),
        ("VMAD", b"ACTI", b"VMAD", 21, |id| [&[5, 0, 2, 0, 1, 0, 1, 0, b'S', 0, 1, 0, 1, 0, b'P', 1, 1, 0, 0, 0, 0][..], &id.to_le_bytes()].concat()),
        ("CTDA", b"PERK", b"CTDA", 12, |id| with(word(32, 12, id), 8, &72u16.to_le_bytes())),
        ("IPDS", b"IPDS", b"PNAM", 0, |id| word(8, 0, id)),
        ("EXPL", b"EXPL", b"DATA", 0, |id| word(28, 0, id)),
        ("FSTS", b"FSTS", b"DATA", 0, |id| word(4, 0, id)),
        ("CLMT WLST", b"CLMT", b"WLST", 0, |id| word(12, 0, id)),
        ("WTHR SNAM", b"WTHR", b"SNAM", 0, |id| word(8, 0, id)),
        ("RFCT", b"RFCT", b"DATA", 0, |id| word(12, 0, id)),
        ("DSTD", b"ACTI", b"DSTD", 8, |id| word(20, 8, id)),
        ("AMMO", b"AMMO", b"DNAM", 0, |id| word(16, 0, id)),
        ("HAZD", b"HAZD", b"DNAM", 24, |id| word(40, 24, id)),
        ("PROJ", b"PROJ", b"DNAM", 16, |id| word(93, 16, id)),
        ("PRPS", b"STAT", b"PRPS", 0, |id| [id.to_le_bytes(), 1.0f32.to_le_bytes()].concat()),
        ("STAG", b"STAG", b"TNAM", 0, |id| word(4, 0, id)),
        ("XLCN", b"REFR", b"XLCN", 0, |id| word(4, 0, id)),
        ("XLRT", b"REFR", b"XLRT", 0, |id| word(4, 0, id)),
    ];

    #[test]
    fn skyrim_source_id_moves_off_a_master_record_of_another_type() {
        let encoded: FxHashMap<u32, u32> = [(BOUND, OWN | BOUND)].into_iter().collect();
        let sigs = [(OWN | BOUND, *b"FSTP")].into_iter().collect();
        let master = Some(([BOUND].into_iter().collect(), FxHashSet::default()));
        let cx = Cx::new(8, encoded, sigs, master, &|_| Some(*b"REFR"), "skyrimse");
        assert_eq!(after(&cx, b"FSTS", bytes_field(b"DATA", word(4, 0, BOUND)), 0), Some(OWN | BOUND));
        let cx = Cx::new(8, [(BOUND, OWN | BOUND)].into_iter().collect(), [(OWN | BOUND, *b"FSTP")].into_iter().collect(), Some(([BOUND].into_iter().collect(), FxHashSet::default())), &|_| Some(*b"FSTP"), "skyrimse");
        assert_eq!(after(&cx, b"FSTS", bytes_field(b"DATA", word(4, 0, BOUND)), 0), Some(BOUND), "a matching master record stays");
    }

    #[test]
    fn non_fo76_master_ids_survive_every_byte_pass() {
        let (legacy, fo76) = (cx_for(false), cx_for(true));
        for (pass, rec, sub, at, build) in BYTE_PASSES {
            let run = |cx: &Cx, id: u32| after(cx, rec, bytes_field(sub, build(id)), *at);
            assert_eq!(run(&legacy, BOUND), Some(BOUND), "{pass}: a Fallout4.esm id stays Fallout4.esm's");
            assert_eq!(run(&legacy, SOURCE), Some(OWN | SOURCE), "{pass}: a source id Fallout4.esm lacks is still remapped");
            let fo76_bound = if *pass == "VMAD" { BOUND } else { OWN | BOUND };
            assert_eq!(run(&fo76, BOUND), Some(fo76_bound), "{pass}: FO76 unchanged");
        }
    }

    #[test]
    fn quest_event_distance_defers_only_the_unmapped_marker_to_placed_child_repair() {
        let mut cx = cx_for(true);
        let distance = |marker, global, selector| {
            let mut data = word(32, 12, marker);
            data[0] = 0xA4;
            data[8] = 1;
            put(&mut data, 4, global);
            put(&mut data, 20, 7);
            put(&mut data, 28, selector);
            bytes_field(b"CTDA", data)
        };
        let marker = 0x2C8CB4;
        assert_eq!(after(&cx, b"QUST", distance(marker, SOURCE, 0x3152), 4), Some(OWN | SOURCE));
        assert_eq!(after(&cx, b"QUST", distance(marker, SOURCE, 0x3152), 12), Some(marker));
        assert_eq!(after(&cx, b"QUST", distance(marker, 0xFFFF, 0x3152), 12), None);
        assert_eq!(after(&cx, b"QUST", distance(marker, SOURCE, 0x3252), 12), None);
        assert_eq!(after(&cx, b"INFO", distance(marker, SOURCE, 0x3152), 12), None);
        assert_eq!(after(&cx_for(false), b"QUST", distance(marker, SOURCE, 0x3152), 12), None);
        cx.encoded.insert(marker, OWN | marker);
        assert_eq!(after(&cx, b"QUST", distance(marker, SOURCE, 0x3152), 12), Some(OWN | marker));
    }

    #[test]
    fn package_data_conditions_stay_and_a_drop_recounts_citc() {
        let cx = cx_for(false);
        let ctda = |flags: u8, function: u16, parameter_1: u32| with(with(word(32, 12, parameter_1), 8, &function.to_le_bytes()), 0, &[flags]);
        let mut fs = vec![
            bytes_field(b"ANAM", b"Procedure\0".to_vec()),
            bytes_field(b"CITC", 3u32.to_le_bytes().to_vec()),
            bytes_field(b"CTDA", ctda(0x08, 45, 0x11)),
            bytes_field(b"CTDA", ctda(0, 325, 0x4B)),
            bytes_field(b"CTDA", ctda(0, 72, 0x00_ABCD)),
            bytes_field(b"PNAM", b"Travel\0".to_vec()),
        ];
        assert!(ctda::rewrite_record(&mut fs, &cx, false));
        let functions: Vec<u16> = fs.iter().filter(|f| f.sub.sig == *b"CTDA").map(|f| u16::from_le_bytes([f.sub.data[8], f.sub.data[9]])).collect();
        assert_eq!(functions, [45, 325], "the package-data GetDetected stays, the unmapped GetIsID goes");
        assert_eq!(fs[1].sub.data, 2u32.to_le_bytes(), "CITC counts the conditions that are left");
        assert_eq!(u32_at(&fs[2].sub.data, 12), Some(0x11), "data input 17 is not remapped");
    }

    #[test]
    fn prps_rows_keep_shared_engine_actor_values_and_drop_fo76_only_slots() {
        let mut cx = Cx { n: 1, encoded: FxHashMap::default(), footsteps: FxHashMap::default(), sigs: FxHashMap::default(), master: Some((FxHashSet::default(), FxHashSet::default())), other_actors: FxHashSet::default(), fo76_source: true, target_encoded_conditions: false };
        let row = |av: u32| [av.to_le_bytes(), 1.0f32.to_le_bytes()].concat();
        let mut prps = [row(0x36F), row(0x2F5)].concat();
        assert!(prps_bytes(&mut prps, &cx));
        assert_eq!(prps, row(0x36F));
        cx.fo76_source = false;
        let mut prps = [row(0x36F), row(0x2F5)].concat();
        assert!(!prps_bytes(&mut prps, &cx));
    }
}
