//! Syncs ARMO hand slots (BOD2 34/35) with the hand ARMA add-ons they reference.
//! 1. An ARMO `MODL` naming an FLST of add-ons (legacy armor) is replaced by the list's ARMA members.
//! 2. Legacy (FO3/FNV) armor whose biped models no attached add-on covers gets a synthesized ARMA. Alternate
//!    textures become MSWPs here.
//! 3. Per ARMO a human can wear, hand slots are added when it references a hand add-on and removed when every
//!    add-on it names is a non-hand one. A ghoul-capable armor using bare human hands gains the bare ghoul
//!    hands before them; bare human hands next to real hand add-ons go. The lone left-hand glove (the Pip-Boy
//!    glove) takes slot 61 and draws nothing.
//! 4. A mixed body+hands output ARMA loses its hand slots when every playable armor using it also has a
//!    dedicated hand add-on.
//! 5. FO4 draws an add-on only through a slot its armor also fills (`BipedAnim::SetBipedPart`), so an ARMO
//!    gains a free slot for each human add-on it shares none with.
//! 6. FO4 hides a worn mesh's sub-segments tagged with a slot other than its add-on's
//!    (`BipedAnim::HideShowSkinParts`): FO76 hats tag HairTop but fill only HairLong, so under a HairTop
//!    armor they also take HairTop.
//! 7. For the reason in 5, an ARMO without any slot takes those of the add-ons made for its race. FO76's radhog skins
//!    have none, which left the pet radhogs invisible.

use conv_core::error::ConversionError;
use rustc_hash::{FxHashMap, FxHashSet};

use conv_core::plugin::{Rec, Sub};
use conv_core::world::{FormKey, World};

use crate::decoded::{Decoder, Shape};
use crate::family::{Ctx, Tally, editor_id, u32_at, zstring};

const SLOT_30_HAIR_TOP: u8 = 30;
const SLOT_31_HAIR_LONG: u8 = 31;
const SLOT_34_LEFT_HAND: u8 = 34;
const SLOT_35_RIGHT_HAND: u8 = 35;
const SLOT_60_PIPBOY: u8 = 60;
const SLOT_61_FX: u8 = 61;
const HAND_SLOT_MASK: u32 = (1 << (SLOT_34_LEFT_HAND - 30)) | (1 << (SLOT_35_RIGHT_HAND - 30));
const ARMO_RECORD_FLAG_NON_PLAYABLE: u32 = 0x4;
const BARE_HUMAN_HAND_ADDONS: &[u32] = &[0x000D6C, 0x01D980, 0x0316C7];
const BARE_GHOUL_HAND_ADDON: u32 = 0x0EAFBA;
const GHOUL_RACE: u32 = 0x0EAFB6;
const HUMAN_RACE: u32 = 0x013746;
const LEGACY_ARMOR_BMDT_CODEC: &str = "struct:I,B,B,B,B";
const LEGACY_ARMOR_DATA_CODEC: &str = "struct:i,i,f";
const SYNTHETIC_ARMOR_ADDON_PLUGIN: &str = "__legacy_armor_addon__";
const FACE_MODEL_SLOTS: &[u8] = &[30, 31, 42, 43, 46];

fn slot_mask(slot: u8) -> u32 {
    1 << (slot - 30)
}

fn is_vanilla(world: &World<'_>, fk: FormKey, locals: &[u32]) -> bool {
    locals.contains(&fk.local) && ["Fallout4.esm", "SeventySix.esm"].iter().any(|p| world.name(fk).eq_ignore_ascii_case(p))
}

struct View<'a> {
    rec: &'a Rec,
    shapes: Vec<Shape>,
    codecs: Vec<Option<String>>,
}

impl<'a> View<'a> {
    fn new(decoder: &Decoder, rec: &'a Rec) -> Self {
        Self { rec, shapes: decoder.shapes(rec), codecs: decoder.codecs(rec).into_iter().map(|c| c.map(str::to_string)).collect() }
    }

    fn formid(&self, index: usize) -> Option<u32> {
        (self.shapes[index] == Shape::Scalar && self.codecs[index].as_deref() == Some("formid")).then(|| u32_at(&self.rec.subs[index].data, 0)).flatten().filter(|raw| *raw != 0)
    }

    fn mask(&self, index: usize) -> Option<u32> {
        (self.shapes[index] == Shape::Scalar && self.codecs[index].as_deref() == Some("uint32")).then(|| u32_at(&self.rec.subs[index].data, 0)).flatten()
    }

    fn indices(&self, sig: &'a [u8; 4]) -> impl Iterator<Item = usize> + '_ {
        self.rec.subs.iter().enumerate().filter(move |(_, s)| &s.sig == sig).map(|(i, _)| i)
    }

    fn masks(&self) -> Vec<u32> {
        self.indices(b"BOD2").filter_map(|i| self.mask(i)).collect()
    }

    fn addons(&self, world: &World<'_>) -> Vec<FormKey> {
        self.indices(b"MODL").filter_map(|i| self.formid(i)).map(|raw| world.target_key(raw)).collect()
    }

    fn race(&self, world: &World<'_>) -> Option<FormKey> {
        self.indices(b"RNAM").next().and_then(|i| self.formid(i)).map(|raw| world.target_key(raw))
    }

    fn allows_human(&self, world: &World<'_>) -> bool {
        self.race(world).is_none_or(|race| is_vanilla(world, race, &[HUMAN_RACE]))
    }
}

#[derive(Default)]
struct HandAddons {
    hand: FxHashSet<FormKey>,
    hand_bits: FxHashMap<FormKey, u32>,
    non_hand: FxHashSet<FormKey>,
    hand_only: FxHashSet<FormKey>,
    mixed: FxHashSet<FormKey>,
    ghoul_body: FxHashSet<FormKey>,
    ghoul_hand: Option<FormKey>,
    human_slots: FxHashMap<FormKey, u32>,
    race_slots: FxHashMap<FormKey, (Vec<FormKey>, u32)>,
    output: FxHashSet<FormKey>,
}

impl HandAddons {
    fn index(&mut self, world: &World<'_>, fk: FormKey, view: &View<'_>, output: bool) {
        let masks = view.masks();
        let slots = masks.iter().fold(0, |all, m| all | m);
        if view.allows_human(world) {
            self.human_slots.insert(fk, slots);
        }
        self.race_slots.insert(fk, (view.race(world).into_iter().chain(view.addons(world)).collect(), slots));
        if output {
            self.output.insert(fk);
        }
        let both_hands = masks.iter().any(|m| m & HAND_SLOT_MASK == HAND_SLOT_MASK);
        let non_hand = masks.iter().any(|m| m & !HAND_SLOT_MASK != 0);
        let hand_bits = masks.iter().fold(0, |bits, m| bits | (m & HAND_SLOT_MASK));
        if hand_bits != 0 {
            self.hand_bits.insert(fk, hand_bits);
        }
        if non_hand && !masks.iter().any(|m| m & HAND_SLOT_MASK != 0) {
            self.non_hand.insert(fk);
        }
        if both_hands {
            self.hand.insert(fk);
            if non_hand {
                if output {
                    self.mixed.insert(fk);
                }
            } else {
                self.hand_only.insert(fk);
            }
            if is_vanilla(world, fk, &[BARE_GHOUL_HAND_ADDON]) {
                self.ghoul_hand = Some(fk);
            }
            return;
        }
        let ghoul = |fk: FormKey| is_vanilla(world, fk, &[GHOUL_RACE]);
        if view.race(world).is_some_and(ghoul) || view.addons(world).into_iter().any(ghoul) {
            self.ghoul_body.insert(fk);
        }
    }
}

/// Each target master's records of `sig`, keyed by FormKey, with FormIDs renumbered into the target's master
/// list.
fn master_records(world: &World<'_>, decoder: &Decoder, sig: &[u8; 4]) -> Vec<(FormKey, Rec)> {
    world.masters.iter().flat_map(|m| m.form_ids(sig).iter().filter_map(|&raw| renumbered(world, decoder, m, raw))).collect()
}

pub(super) fn master_record(world: &World<'_>, decoder: &Decoder, fk: FormKey) -> Option<Rec> {
    let m = world.masters.iter().find(|m| world.plugin_id(&m.name) == Some(fk.plugin))?;
    renumbered(world, decoder, m, ((m.masters.len() as u32) << 24) | fk.local).map(|(_, rec)| rec)
}

fn renumbered(world: &World<'_>, decoder: &Decoder, m: &conv_core::plugin::Plugin, raw: u32) -> Option<(FormKey, Rec)> {
    let key = |raw: u32| {
        let name = m.masters.get((raw >> 24) as usize).unwrap_or(&m.name);
        Some(FormKey { plugin: world.plugin_id(name)?, local: raw & 0x00FF_FFFF })
    };
    let (fk, mut rec) = (key(raw)?, m.read(raw)?);
    for site in decoder.sites(&rec) {
        let data = &mut rec.subs[site.sub].data;
        let Some(leaf) = u32_at(data, site.offset).filter(|r| *r != 0) else { continue };
        let renumbered = key(leaf).and_then(|fk| world.target_raw(fk)).unwrap_or(0);
        data[site.offset..site.offset + 4].copy_from_slice(&renumbered.to_le_bytes());
    }
    Some((fk, rec))
}

fn uint_width(decoder: &Decoder, sig: &[u8; 4], sub: &[u8; 4]) -> usize {
    let probe = Rec { sig: *sig, form_id: 0, flags: 0, version_control: 0, form_version: 131, version2: 0, subs: vec![Sub { sig: *sub, data: vec![0; 4] }] };
    match decoder.codecs(&probe)[0] {
        Some("uint8" | "int8") => 1,
        Some("uint16" | "int16") => 2,
        _ => 4,
    }
}

pub fn run(world: &mut World<'_>, ctx: &Ctx) -> Result<Tally, ConversionError> {
    let mut tally = Tally::default();
    let decoder = Decoder::for_game(&ctx.target_game)?;
    let indx_width = uint_width(&decoder, b"ARMO", b"INDX");
    let mut edits: FxHashMap<u32, Rec> = FxHashMap::default();
    let mut order: Vec<u32> = Vec::new();
    let current = |edits: &FxHashMap<u32, Rec>, world: &World<'_>, raw: u32| edits.get(&raw).cloned().or_else(|| world.target_record(raw));

    let master_arma = master_records(world, &decoder, b"ARMA");
    let mut valid: FxHashSet<FormKey> = world.target_form_ids(b"ARMA").into_iter().map(|raw| world.target_key(raw)).collect();
    valid.extend(master_arma.iter().map(|(fk, _)| *fk));
    let mut lists: FxHashMap<FormKey, Vec<FormKey>> = FxHashMap::default();
    let output_lists: Vec<(FormKey, Rec)> = world.target_form_ids(b"FLST").into_iter().filter_map(|raw| world.target_record(raw).map(|r| (world.target_key(raw), r))).collect();
    for (fk, rec) in output_lists.into_iter().chain(master_records(world, &decoder, b"FLST")) {
        let view = View::new(&decoder, &rec);
        let mut seen = FxHashSet::default();
        let members = view.indices(b"LNAM").filter_map(|i| view.formid(i)).map(|raw| world.target_key(raw)).filter(|m| valid.contains(m) && seen.insert(*m)).collect();
        lists.insert(fk, members);
    }
    if !lists.is_empty() {
        for raw in world.target_form_ids(b"ARMO") {
            let Some(mut rec) = world.target_record(raw) else { continue };
            let (expanded, added) = expand_addon_lists(world, &decoder, &mut rec, &lists, indx_width);
            if expanded == 0 {
                continue;
            }
            if added == 0 {
                tally.warnings.push("sync_armo_hand_slots_from_addons:legacy_addon_list_had_no_arma_members".into());
            }
            tally.changed += 1;
            edits.insert(raw, world.encode_target_record(rec)?);
            order.push(raw);
        }
    }

    let mut synthesized = Vec::new();
    let asset_root = conv_core::legacy_assets::legacy_asset_root(&ctx.source_game);
    if is_legacy_armor_source(&ctx.source_game) && world.source.is_some() {
        synthesized = synthesize_legacy_addons(world, &decoder, &mut edits, &mut order, &mut tally, indx_width, asset_root)?;
    }
    if is_legacy_armor_source(&ctx.source_game) {
        let human = world.plugin_id("Fallout4.esm").and_then(|p| world.target_raw(FormKey { plugin: p, local: HUMAN_RACE })).unwrap_or(HUMAN_RACE);
        let children = child_only_addons(world, &edits);
        for raw in world.target_form_ids(b"ARMA").into_iter().chain(synthesized.iter().map(|(raw, _)| *raw)) {
            let Some(mut rec) = current(&edits, world, raw) else { continue };
            // Before the first-person models, so the refit gets its own. A child's add-on has none: the refit is
            // fitted to the adult female body.
            let refit = !children.contains(&raw) && add_female_refit(&decoder, &mut rec, human);
            if !(add_first_person_models(&decoder, &mut rec) || refit) {
                continue;
            }
            tally.changed += 1;
            if !edits.contains_key(&raw) {
                order.push(raw);
            }
            edits.insert(raw, world.encode_target_record(rec)?);
        }
        add_power_armor_footsteps(world, &decoder, &mut edits, &mut order, &mut tally)?;
        if ctx.whole_plugin {
            let root = swap_root(ctx, asset_root);
            let mut rows = material_swaps(world, &mut edits, &mut order, &mut tally, &synthesized, LEGACY_ARMOR_SWAP_SLOTS, &root)?;
            // Other records too: a mesh whose diffuse only its alternate texture fills (Long 15's poster clusters)
            // draws purple without the swap.
            let records = swap_records(world, &[*b"ARMO", *b"ARMA"]);
            for row in material_swaps(world, &mut edits, &mut order, &mut tally, &records, LEGACY_SWAP_SLOTS, &root)? {
                if !rows.contains(&row) {
                    rows.push(row);
                }
            }
            if let Some(mod_path) = &ctx.mod_path {
                write_material_swaps(mod_path, &rows)?;
                write_worn_models(mod_path, world, &decoder, &edits, &synthesized, &children)?;
            }
        }
        for raw in world.target_form_ids(b"ARMA").into_iter().chain(synthesized.iter().map(|(raw, _)| *raw)) {
            let Some(mut rec) = current(&edits, world, raw) else { continue };
            if !share_refit_swaps(&mut rec) {
                continue;
            }
            tally.changed += 1;
            if !edits.contains_key(&raw) {
                order.push(raw);
            }
            edits.insert(raw, world.encode_target_record(rec)?);
        }
    }
    if ctx.whole_plugin && ctx.source_game == "skyrimse" {
        let records = swap_records(world, &[]);
        let rows = material_swaps(world, &mut edits, &mut order, &mut tally, &records, SKYRIM_SWAP_SLOTS, &swap_root(ctx, None))?;
        if let Some(mod_path) = &ctx.mod_path {
            write_material_swaps(mod_path, &rows)?;
            write_worn_models(mod_path, world, &decoder, &edits, &synthesized, &child_only_addons(world, &edits))?;
        }
    }

    let mut index = HandAddons::default();
    for raw in world.target_form_ids(b"ARMA").into_iter().chain(synthesized.into_iter().map(|(raw, _)| raw)) {
        let Some(rec) = current(&edits, world, raw) else { continue };
        index.index(world, world.target_key(raw), &View::new(&decoder, &rec), true);
    }
    for (fk, rec) in &master_arma {
        index.index(world, *fk, &View::new(&decoder, rec), false);
    }
    if index.hand.is_empty() && index.non_hand.is_empty() {
        return finish(tally, edits, order);
    }
    let legacy_armor = if is_legacy_armor_source(&ctx.source_game) { legacy_armor_sources(world) } else { FxHashMap::default() };
    let mut strip = FxHashSet::default();
    let mut protected = FxHashSet::default();
    let mut hair_top = FxHashSet::default();
    for raw in world.target_form_ids(b"ARMO") {
        let Some(mut rec) = current(&edits, world, raw) else { continue };
        mixed_strip_candidates(world, &decoder, &rec, &index, &mut strip, &mut protected);
        let mut changed = sync_hand_slots(world, &decoder, &mut rec, &index);
        changed |= ensure_ghoul_hands(world, &decoder, &mut rec, &index, indx_width);
        changed |= prune_bare_human_hands(world, &decoder, &mut rec, &index);
        changed |= legacy_armor.contains_key(&world.target_key(raw)) && retire_lone_left_glove(world, &decoder, &mut rec);
        changed |= share_a_slot_with_every_addon(world, &decoder, &mut rec, &index);
        changed |= fill_empty_slots(world, &decoder, &mut rec, &index);
        hair_top_candidates(world, &decoder, &rec, &index, &mut hair_top);
        if changed {
            tally.changed += 1;
            if !edits.contains_key(&raw) {
                order.push(raw);
            }
            edits.insert(raw, world.encode_target_record(rec)?);
        }
    }

    // shortcut: mixed add-ons are written in FormID order (in place either way, so the plugin bytes do not
    // depend on it).
    let mut strip: Vec<FormKey> = strip.into_iter().filter(|fk| !protected.contains(fk)).collect();
    strip.sort_by_key(|fk| (fk.plugin, fk.local));
    for fk in strip {
        let Some(raw) = world.target_raw(fk) else { continue };
        let Some(mut rec) = current(&edits, world, raw) else { continue };
        if strip_hand_slots(&decoder, &mut rec) {
            tally.changed += 1;
            if !edits.contains_key(&raw) {
                order.push(raw);
            }
            edits.insert(raw, world.encode_target_record(rec)?);
        }
    }

    let mut hair_top: Vec<FormKey> = hair_top.into_iter().collect();
    hair_top.sort_by_key(|fk| (fk.plugin, fk.local));
    for fk in hair_top {
        let Some(raw) = world.target_raw(fk) else { continue };
        let Some(mut rec) = current(&edits, world, raw) else { continue };
        if add_slot(&decoder, &mut rec, SLOT_30_HAIR_TOP) {
            tally.changed += 1;
            if !edits.contains_key(&raw) {
                order.push(raw);
            }
            edits.insert(raw, world.encode_target_record(rec)?);
        }
    }
    finish(tally, edits, order)
}

fn finish(mut tally: Tally, mut edits: FxHashMap<u32, Rec>, order: Vec<u32>) -> Result<Tally, ConversionError> {
    tally.upserts = order.into_iter().filter_map(|raw| edits.remove(&raw)).collect();
    Ok(tally)
}

fn expand_addon_lists(world: &World<'_>, decoder: &Decoder, rec: &mut Rec, lists: &FxHashMap<FormKey, Vec<FormKey>>, indx_width: usize) -> (u32, u32) {
    let view = View::new(decoder, rec);
    let list_of: Vec<Option<&Vec<FormKey>>> = (0..rec.subs.len()).map(|i| (&rec.subs[i].sig == b"MODL").then(|| view.formid(i)).flatten().and_then(|raw| lists.get(&world.target_key(raw)))).collect();
    let mut seen: FxHashSet<FormKey> = view.addons(world).into_iter().filter(|fk| !lists.contains_key(fk)).collect();
    let (mut expanded, mut added) = (0, 0);
    let mut out: Vec<Sub> = Vec::with_capacity(rec.subs.len());
    for (sub, list) in std::mem::take(&mut rec.subs).into_iter().zip(list_of) {
        let Some(list) = list else {
            out.push(sub);
            continue;
        };
        expanded += 1;
        if out.last().is_some_and(|s| &s.sig == b"INDX") {
            out.pop();
        }
        for addon in list {
            if !seen.insert(*addon) {
                continue;
            }
            let Some(raw) = world.target_raw(*addon) else { continue };
            out.push(Sub { sig: *b"INDX", data: vec![0; indx_width] });
            out.push(Sub { sig: *b"MODL", data: raw.to_le_bytes().to_vec() });
            added += 1;
        }
    }
    rec.subs = out;
    (expanded, added)
}

pub(super) fn is_legacy_armor_source(source_game: &str) -> bool {
    let Ok(schema) = esp_authoring_core::plugin_runtime::compiled_schema_for_game_str(source_game) else { return false };
    let codec = |sub: &str| schema.record_def("ARMO").and_then(|r| r.subrecords.iter().find(|s| s.id == sub)).and_then(|s| s.codec.clone());
    codec("BMDT").as_deref() == Some(LEGACY_ARMOR_BMDT_CODEC) && codec("DATA").as_deref() == Some(LEGACY_ARMOR_DATA_CODEC)
}

#[derive(Clone, Default, PartialEq, Eq)]
pub(super) struct Models {
    pub(super) male: Option<String>,
    pub(super) female: Option<String>,
}

fn normalize_model_path(path: &str) -> Option<String> {
    let mut path = path.trim().trim_matches('\0').replace('/', "\\");
    path = path.trim_start_matches('\\').to_string();
    for prefix in ["data\\", "meshes\\"] {
        if path.get(..prefix.len()).is_some_and(|head| head.eq_ignore_ascii_case(prefix)) {
            path = path[prefix.len()..].to_string();
        }
    }
    (path.to_ascii_lowercase().ends_with(".nif") && !path.contains(':')).then_some(path)
}

pub(super) fn models(rec: &Rec, male: &[u8; 4], female: &[u8; 4]) -> Models {
    let first = |sig: &[u8; 4]| rec.subs.iter().filter(|s| &s.sig == sig).find_map(|s| normalize_model_path(&zstring(&s.data)));
    Models { male: first(male), female: first(female) }
}

impl Models {
    /// Source models as the translated records name them: FNV/FO3 meshes under the run's per-game asset
    /// `root` (`fnv\armor\x.nif`), where the NIF stage writes them.
    pub(super) fn rooted(mut self, root: Option<&str>) -> Self {
        let Some(root) = root else { return self };
        for model in [&mut self.male, &mut self.female].into_iter().flatten() {
            if let std::borrow::Cow::Owned(rooted) = conv_core::legacy_assets::rooted_relative_path(model, "meshes", root) {
                *model = rooted;
            }
        }
        self
    }
}

const POWER_ARMOR_FOOTSTEPS: u32 = 0x021ADC;
pub(super) const LEGACY_POWER_ARMOR_FLAG: u8 = 0x20;
const AFTER_FOOTSTEPS: [&[u8; 4]; 4] = [b"ONAM", b"BSMP", b"BSMB", b"BSMS"];

/// Whether an FNV armor is power armor: its own `BMDT` flag, else its audio template's (`TNAM`), which also
/// gives the armor that class's footsteps.
pub(super) fn is_power_armor<K: Copy + Eq>(armor: K, flagged: &impl Fn(K) -> bool, template_of: &impl Fn(K) -> Option<K>) -> bool {
    let mut current = armor;
    for _ in 0..8 {
        if flagged(current) {
            return true;
        }
        match template_of(current) {
            Some(next) if next != current => current = next,
            _ => return false,
        }
    }
    false
}

fn add_footsteps(rec: &mut Rec, set: u32) -> bool {
    if rec.subs.iter().any(|sub| &sub.sig == b"SNDD") {
        return false;
    }
    let at = rec.subs.iter().position(|sub| AFTER_FOOTSTEPS.contains(&&sub.sig)).unwrap_or(rec.subs.len());
    rec.subs.insert(at, Sub { sig: *b"SNDD", data: set.to_le_bytes().to_vec() });
    true
}

/// Power armor (its own flag or its audio template's) gives the add-ons it carries from the converted plugin
/// the power armor footstep set, which `SetArmorAudioTemplate` copies.
fn add_power_armor_footsteps(world: &mut World<'_>, decoder: &Decoder, edits: &mut FxHashMap<u32, Rec>, order: &mut Vec<u32>, tally: &mut Tally) -> Result<(), ConversionError> {
    let Some(set) = world.plugin_id("Fallout4.esm").and_then(|plugin| world.target_raw(FormKey { plugin, local: POWER_ARMOR_FOOTSTEPS })) else { return Ok(()) };
    let mut addons: Vec<u32> = Vec::new();
    {
        let sources = legacy_armor_sources(world);
        let flagged = |key: FormKey| world.source_record(key).and_then(|rec| rec.first(b"BMDT").and_then(|data| data.get(4).copied())).is_some_and(|flags| flags & LEGACY_POWER_ARMOR_FLAG != 0);
        let template_of = |key: FormKey| world.source_record(key).and_then(|rec| u32_at(rec.first(b"TNAM")?, 0)).filter(|raw| *raw != 0).map(|raw| world.source_key(raw));
        for raw in world.target_form_ids(b"ARMO") {
            let Some(&source) = sources.get(&world.target_key(raw)) else { continue };
            if !is_power_armor(source, &flagged, &template_of) {
                continue;
            }
            let Some(armor) = edits.get(&raw).cloned().or_else(|| world.target_record(raw)) else { continue };
            addons.extend(View::new(decoder, &armor).addons(world).into_iter().filter(|addon| world.is_target_plugin(*addon)).filter_map(|addon| world.target_raw(addon)));
        }
    }
    addons.sort_unstable();
    addons.dedup();
    for raw in addons {
        let Some(mut rec) = edits.get(&raw).cloned().or_else(|| world.target_record(raw)).filter(|rec| &rec.sig == b"ARMA") else { continue };
        if !add_footsteps(&mut rec, set) {
            continue;
        }
        tally.changed += 1;
        if !edits.contains_key(&raw) {
            order.push(raw);
        }
        edits.insert(raw, world.encode_target_record(rec)?);
    }
    Ok(())
}

pub(super) fn legacy_armor_sources(world: &World<'_>) -> FxHashMap<FormKey, FormKey> {
    let armor_keys: FxHashSet<FormKey> = world.target_form_ids(b"ARMO").iter().map(|raw| world.target_key(*raw)).collect();
    let mut mappings: Vec<(FormKey, FormKey)> = world.mappings().filter(|(_, t)| armor_keys.contains(t)).collect();
    mappings.sort_by(|(sa, ta), (sb, tb)| ta.local.cmp(&tb.local).then(sa.local.cmp(&sb.local)).then_with(|| world.name(*sa).cmp(world.name(*sb))));
    let mut source_by_target: FxHashMap<FormKey, FormKey> = FxHashMap::default();
    for (source, target) in mappings {
        source_by_target.entry(target).or_insert(source);
    }
    source_by_target
}

fn synthesize_legacy_addons(world: &mut World<'_>, decoder: &Decoder, edits: &mut FxHashMap<u32, Rec>, order: &mut Vec<u32>, tally: &mut Tally, indx_width: usize, root: Option<&str>) -> Result<Vec<(u32, FormKey)>, ConversionError> {
    let mut armors: Vec<u32> = world.target_form_ids(b"ARMO");
    armors.sort_by_key(|raw| raw & 0x00FF_FFFF);
    let source_by_target = legacy_armor_sources(world);

    let mut addon_models: FxHashMap<FormKey, Models> = FxHashMap::default();
    for raw in world.target_form_ids(b"ARMA") {
        if let Some(rec) = edits.get(&raw).cloned().or_else(|| world.target_record(raw)) {
            addon_models.insert(world.target_key(raw), models(&rec, b"MOD2", b"MOD3"));
        }
    }
    for (fk, rec) in master_records(world, decoder, b"ARMA") {
        addon_models.insert(fk, models(&rec, b"MOD2", b"MOD3"));
    }

    let mut added = Vec::new();
    for raw in armors {
        let armor_fk = world.target_key(raw);
        let Some(&source_fk) = source_by_target.get(&armor_fk) else { continue };
        let Some(source) = world.source_record(source_fk).filter(|r| &r.sig == b"ARMO") else { continue };
        let wanted = models(&source, b"MODL", b"MOD3").rooted(root);
        if wanted == Models::default() {
            continue;
        }
        let Some(mut armor) = edits.get(&raw).cloned().or_else(|| world.target_record(raw)) else { continue };
        let mut uncovered = wanted.clone();
        for addon in View::new(decoder, &armor).addons(world) {
            let Some(m) = addon_models.get(&addon) else { continue };
            if uncovered.male.as_ref().zip(m.male.as_ref()).is_some_and(|(a, b)| a.eq_ignore_ascii_case(b)) {
                uncovered.male = None;
            }
            if uncovered.female.as_ref().zip(m.female.as_ref()).is_some_and(|(a, b)| a.eq_ignore_ascii_case(b)) {
                uncovered.female = None;
            }
        }
        if uncovered == Models::default() {
            continue;
        }
        let source_plugin = world.name(source_fk).to_string();
        let synthetic = world.intern(&format!("{SYNTHETIC_ARMOR_ADDON_PLUGIN}:{source_plugin}:{:06X}", source_fk.local));
        let key = conv_core::converter_ids::ConverterKey::new("ARMA.legacy_addon", conv_core::converter_ids::form(&source_plugin, source_fk.local));
        let addon_fk = world.allocate_keyed(FormKey { plugin: synthetic, local: 1 }, &key)?;
        let addon_raw = world.target_raw(addon_fk).ok_or(ConversionError::InvalidData("synthesized ARMA outside the target".into()))?;
        if !addon_models.contains_key(&addon_fk) {
            added.push((synthetic_addon(world, decoder, addon_raw, source_fk.local, &armor, &wanted)?, source_fk));
            addon_models.insert(addon_fk, wanted.clone());
        }
        let view = View::new(decoder, &armor);
        let at = view.indices(b"MODL").last().map_or(armor.subs.len(), |i| i + 1);
        armor.subs.insert(at, Sub { sig: *b"INDX", data: vec![0; indx_width] });
        armor.subs.insert(at + 1, Sub { sig: *b"MODL", data: addon_raw.to_le_bytes().to_vec() });
        tally.changed += 1;
        if !edits.contains_key(&raw) {
            order.push(raw);
        }
        edits.insert(raw, world.encode_target_record(armor)?);
    }
    let ids = added.iter().map(|(rec, source)| (rec.form_id, *source)).collect();
    for (rec, _) in added {
        tally.added += 1;
        order.push(rec.form_id);
        edits.insert(rec.form_id, rec);
    }
    Ok(ids)
}

fn synthetic_addon(world: &mut World<'_>, decoder: &Decoder, raw: u32, source_local: u32, armor: &Rec, models: &Models) -> Result<Rec, ConversionError> {
    let armor_view = View::new(decoder, armor);
    let bod2 = armor_view.indices(b"BOD2").next().map(|i| armor.subs[i].data.clone());
    let suffix: String = editor_id(armor).unwrap_or_default().chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' }).take(64).collect();
    let eid = if suffix.is_empty() { format!("B21_Legacy_ARMA_{source_local:06X}") } else { format!("B21_Legacy_ARMA_{source_local:06X}_{suffix}") };
    let zs = |s: &str| {
        let mut d = s.as_bytes().to_vec();
        d.push(0);
        d
    };
    let fo4 = world.plugin_id("Fallout4.esm").and_then(|p| world.target_raw(FormKey { plugin: p, local: HUMAN_RACE })).unwrap_or(HUMAN_RACE);
    let mut subs = vec![
        Sub { sig: *b"EDID", data: zs(&eid) },
        Sub { sig: *b"BOD2", data: bod2.unwrap_or_else(|| vec![0; 4]) },
        Sub { sig: *b"RNAM", data: fo4.to_le_bytes().to_vec() },
        Sub { sig: *b"DNAM", data: vec![0; 12] },
    ];
    // FO4 reads the male world model first: a female-only armour gets its female model there too (the target hook's rule).
    let male = models.male.as_ref().or(models.female.as_ref());
    // No MO2F/MO3F: a flagged addon on a face-boned actor loads `<model>_faceBones.nif`
    // (TESObjectARMA::GetBipedTESModel), and legacy armour ships only the plain model.
    for (model, model_sig) in [(male, *b"MOD2"), (models.female.as_ref(), *b"MOD3")] {
        if let Some(model) = model {
            subs.push(Sub { sig: model_sig, data: zs(model) });
        }
    }
    world.encode_target_record(Rec { sig: *b"ARMA", form_id: raw, flags: 0, version_control: 0, form_version: 131, version2: 0, subs })
}

const FIRST_PERSON_SLOT_MASK: u32 = (1 << (33 - 30)) | (1 << (34 - 30)) | (1 << (35 - 30)) | (1 << (37 - 30)) | (1 << (38 - 30));

/// A legacy armour add-on covering the arms gets `MOD4`/`MOD5` naming the first-person models the NIF stage
/// cuts from its biped models (`<stem>_1stPerson.nif` beside each), as vanilla FO4 ARMAs carry. FNV/FO3 drew
/// the 3rd-person mesh in first person, so they have none of their own.
fn add_first_person_models(decoder: &Decoder, rec: &mut Rec) -> bool {
    let view = View::new(decoder, rec);
    if !view.masks().iter().any(|mask| mask & FIRST_PERSON_SLOT_MASK != 0) || view.indices(b"MOD4").next().is_some() || view.indices(b"MOD5").next().is_some() {
        return false;
    }
    let model = |sig: &[u8; 4]| rec.subs.iter().find(|s| &s.sig == sig).map(|s| zstring(&s.data)).filter(|p| p.to_ascii_lowercase().ends_with(".nif"));
    let first_person: Vec<Sub> = [(b"MOD2", *b"MOD4"), (b"MOD3", *b"MOD5")]
        .into_iter()
        .filter_map(|(from, to)| {
            let mut data = first_person_model_path(&model(from)?).into_bytes();
            data.push(0);
            Some(Sub { sig: to, data })
        })
        .collect();
    if first_person.is_empty() {
        return false;
    }
    let at = rec.subs.iter().rposition(|s| s.sig.starts_with(b"MO2") || s.sig.starts_with(b"MO3") || matches!(&s.sig, b"MOD2" | b"MOD3")).map_or(rec.subs.len(), |i| i + 1);
    rec.subs.splice(at..at, first_person);
    true
}

/// A HumanRace legacy add-on with a male model only gets a female one, `<stem>_femalefit.nif`, which the NIF
/// stage fits to FO4's female body and head. Without a `MOD3` FO4 draws the male model on women (neck on the
/// male body's seam, hat sized for the male head).
fn add_female_refit(decoder: &Decoder, rec: &mut Rec, human_race: u32) -> bool {
    let view = View::new(decoder, rec);
    let human = rec.first(b"RNAM").and_then(|data| u32_at(data, 0)) == Some(human_race);
    if !human || rec.first(b"MOD3").is_some() || view.masks().iter().any(|mask| mask & slot_mask(SLOT_60_PIPBOY) != 0) {
        return false;
    }
    let Some(male) = rec.first(b"MOD2").map(zstring).filter(|model| model.to_ascii_lowercase().ends_with(".nif")) else { return false };
    let Some(at) = rec.subs.iter().position(|s| &s.sig == b"MOD2") else { return false };
    let at = at + 1 + rec.subs[at + 1..].iter().take_while(|s| s.sig.starts_with(b"MO2")).count();
    let mut data = female_refit_model_path(&male).into_bytes();
    data.push(0);
    rec.subs.insert(at, Sub { sig: *b"MOD3", data });
    true
}

pub(super) fn female_refit_model_path(male: &str) -> String {
    let stem = male.rfind('.').map_or(male, |dot| &male[..dot]);
    format!("{stem}_femalefit.nif")
}

fn is_female_refit(male: Option<&String>, female: Option<&String>) -> bool {
    male.zip(female).is_some_and(|(male, female)| female.eq_ignore_ascii_case(&female_refit_model_path(male)))
}

fn share_refit_swaps(rec: &mut Rec) -> bool {
    let Models { male, female } = models(rec, b"MOD2", b"MOD3");
    if !is_female_refit(male.as_ref(), female.as_ref()) {
        return false;
    }
    let mut shared = false;
    for (swap, model, female_swap) in [(b"MO2S", b"MOD3", *b"MO3S"), (b"MO4S", b"MOD5", *b"MO5S")] {
        let Some(mswp) = rec.first(swap).and_then(|data| u32_at(data, 0)) else { continue };
        if rec.first(&female_swap).is_none() && rec.first(model).is_some() {
            insert_material_swap(rec, model, female_swap, mswp);
            shared = true;
        }
    }
    shared
}

pub(super) fn first_person_model_path(third_person: &str) -> String {
    let at = third_person.rfind(['/', '\\']).map_or(0, |slash| slash + 1);
    let (folder, file) = third_person.split_at(at);
    let stem = file.rfind('.').map_or(file, |dot| &file[..dot]);
    format!("{folder}{stem}_1stPerson.nif")
}

const LEGACY_MATERIAL_SWAPS_FILE: &str = "debug/legacy_material_swaps.json";
const LEGACY_WORN_MODELS_FILE: &str = "debug/legacy_worn_models.json";

fn is_headgear_mask(mask: u32) -> bool {
    FACE_MODEL_SLOTS.iter().chain(&[47]).any(|slot| mask & slot_mask(*slot) != 0)
}

#[derive(serde::Serialize, Debug, Default, PartialEq)]
struct WornModelRow {
    model: String,
    head: bool,
    female: bool,
    female_refit: bool,
    child: bool,
    /// Worn only by converted creature races.
    creature: bool,
}

const HUMAN_CHILD_RACE: u32 = 0x11_D83F;

/// Armor only Fallout3.esm's children wear, in records the fo3:fo4 run folds onto FNV.esm's copy
/// (`conv_rules_legacy`'s `fo3_fnv_retarget.json`). No FNV NPC wears them, yet the FNV run fits their models:
/// unflagged, Butch's vault suit took the adult neck.
pub const FO3_CHILD_ARMOR: &[&str] = &[
    "GlassesReadingChild",
    "HelmetMayorMacCready",
    "KIDHatPartyChild",
    "KIDHatPoliceChild",
    "KIDHatPrewarCapKid",
    "KIDOutfitLittleLamplighter01",
    "KIDOutfitLittleLamplighter01Hat",
    "KIDOutfitMayorMacCready",
    "KIDOutfitPrewarChild",
    "KIDOutfitPrewarChildOld",
    "KIDOutfitWastelandChild01",
    "KIDOutfitWastelandChild01Hat",
    "KIDOutfitWastelandChild02",
    "KIDOutfitWastelandChild03",
    "KIDOutfitWastelandChild04",
    "KIDOutfitWastelandChild05",
    "KIDVaultSuitChild101",
];

fn child_only_addons(world: &World<'_>, edits: &FxHashMap<u32, Rec>) -> FxHashSet<u32> {
    let fallout4 = world.plugin_id("Fallout4.esm");
    let (mut child, mut adult) = (FxHashSet::default(), FxHashSet::default());
    for raw in world.target_form_ids(b"ARMO") {
        let Some(armor) = edits.get(&raw).cloned().or_else(|| world.target_record(raw)) else { continue };
        if editor_id(&armor).is_some_and(|eid| FO3_CHILD_ARMOR.contains(&eid.as_str())) {
            child.extend(armor.subs.iter().filter(|sub| sub.sig == *b"MODL").filter_map(|sub| u32_at(&sub.data, 0)));
        }
    }
    for raw in world.target_form_ids(b"NPC_") {
        let Some(npc) = world.target_record(raw) else { continue };
        let is_child = npc.first(b"RNAM").and_then(|data| u32_at(data, 0)).map(|race| world.target_key(race)).is_some_and(|race| Some(race.plugin) == fallout4 && race.local == HUMAN_CHILD_RACE);
        let outfit = npc.first(b"DOFT").and_then(|data| u32_at(data, 0)).and_then(|raw| world.target_record(raw)).filter(|rec| rec.sig == *b"OTFT");
        let outfit_items = outfit.iter().flat_map(|outfit| outfit.first(b"INAM").unwrap_or_default().chunks_exact(4).filter_map(|c| u32_at(c, 0)).collect::<Vec<_>>());
        let inventory = npc.subs.iter().filter(|sub| sub.sig == *b"CNTO").filter_map(|sub| u32_at(&sub.data, 0));
        for item in outfit_items.chain(inventory).flat_map(|item| super::frame_power_armor::outfit_leaves(world, item)) {
            let Some(armor) = edits.get(&item).cloned().or_else(|| world.target_record(item)).filter(|rec| rec.sig == *b"ARMO") else { continue };
            let worn = if is_child { &mut child } else { &mut adult };
            worn.extend(armor.subs.iter().filter(|sub| sub.sig == *b"MODL").filter_map(|sub| u32_at(&sub.data, 0)));
        }
    }
    child.retain(|addon| !adult.contains(addon));
    child
}

/// shortcut: a model named as both `MOD2` and `MOD3` counts as male, which also covers a female-only
/// addon (its model is copied to `MOD2`); split them if such an addon shows the male neck on a woman.
fn legacy_worn_models(decoder: &Decoder, addons: &[(u32, Rec)], children: &FxHashSet<u32>, creatures: &FxHashSet<u32>) -> Vec<WornModelRow> {
    let mut rows = std::collections::BTreeMap::<String, (bool, bool, bool, bool, bool, bool)>::new();
    for (raw, addon) in addons {
        let view = View::new(decoder, addon);
        let head = view.masks().into_iter().any(is_headgear_mask);
        let Models { male, female } = models(addon, b"MOD2", b"MOD3");
        let refit = is_female_refit(male.as_ref(), female.as_ref());
        let female = female.filter(|_| !refit);
        for model in [&male, &female].into_iter().flatten() {
            let row = rows.entry(model.to_ascii_lowercase()).or_default();
            row.0 |= head;
            row.1 |= female.as_ref().is_some_and(|f| f.eq_ignore_ascii_case(model)) && !male.as_ref().is_some_and(|m| m.eq_ignore_ascii_case(model));
            row.2 |= male.as_ref().is_some_and(|m| m.eq_ignore_ascii_case(model));
            row.3 |= !children.contains(raw);
            row.4 |= refit;
            row.5 |= !creatures.contains(raw);
        }
    }
    rows.into_iter().map(|(model, (head, female, male, not_child, female_refit, not_creature))| WornModelRow { model, head, female: female && !male, child: !not_child, female_refit, creature: !not_creature }).collect()
}

fn write_worn_models(mod_path: &std::path::Path, world: &World<'_>, decoder: &Decoder, edits: &FxHashMap<u32, Rec>, synthesized: &[(u32, FormKey)], children: &FxHashSet<u32>) -> Result<(), ConversionError> {
    let addons: Vec<(u32, Rec)> = world.target_form_ids(b"ARMA").into_iter().chain(synthesized.iter().map(|(raw, _)| *raw)).filter_map(|raw| Some((raw, edits.get(&raw).cloned().or_else(|| world.target_record(raw))?))).collect();
    let creatures = addons
        .iter()
        .filter(|(_, addon)| addon.first(b"RNAM").and_then(|data| u32_at(data, 0)).is_some_and(|race| world.is_target_plugin(world.target_key(race))))
        .map(|(raw, _)| *raw)
        .collect();
    let path = mod_path.join(LEGACY_WORN_MODELS_FILE);
    let json = serde_json::to_vec_pretty(&legacy_worn_models(decoder, &addons, children, &creatures)).map_err(|error| ConversionError::InvalidData(error.to_string()))?;
    std::fs::write(&path, json).map_err(|error| ConversionError::context(format!("write {}: {error}", path.display()), error))
}

#[derive(serde::Serialize, Debug, Clone, PartialEq, Eq)]
struct MaterialSwapRow {
    model: String,
    shape: String,
    original: String,
    replacement: String,
    diffuse: String,
    normal: String,
    smooth_spec: String,
    index: u32,
}

/// FNV/FO3 and Skyrim alternate textures (`MODS`/`MO2S`..`MO5S`): count, then per row a u32-length 3D name,
/// the TXST and the 3D index (the shape's index among the NIF's geometry).
pub fn alternate_textures(data: &[u8]) -> Vec<(String, u32, u32)> {
    let mut rows = Vec::new();
    let mut at = 4;
    for _ in 0..u32_at(data, 0).unwrap_or(0) {
        let Some(len) = u32_at(data, at).map(|len| len as usize) else { break };
        let (Some(name), Some(txst), Some(index)) = (data.get(at + 4..at + 4 + len), u32_at(data, at + 4 + len), u32_at(data, at + 8 + len))
        else {
            break;
        };
        rows.push((zstring(name), txst, index));
        at += 4 + len + 8;
    }
    rows
}

/// FO4 orders a model's members `MO2S` after `MOD2` and its `MO2T`/`MO2C` (`MODS` after `MODL`, `MODT`,
/// `MODC`).
fn insert_material_swap(rec: &mut Rec, model: &[u8; 4], swap: [u8; 4], mswp: u32) {
    let Some(mut at) = rec.subs.iter().position(|s| &s.sig == model) else { return };
    at += 1;
    while rec.subs.get(at).is_some_and(|s| s.sig[..3] == swap[..3] && matches!(s.sig[3], b'T' | b'C')) {
        at += 1;
    }
    rec.subs.insert(at, Sub { sig: swap, data: mswp.to_le_bytes().to_vec() });
}

struct SwapSlot {
    alternates: [u8; 4],
    label: &'static str,
    models: &'static [([u8; 4], [u8; 4])],
}

const LEGACY_ARMOR_SWAP_SLOTS: &[SwapSlot] = &[
    SwapSlot { alternates: *b"MODS", label: "M", models: &[(*b"MOD2", *b"MO2S"), (*b"MOD4", *b"MO4S")] },
    SwapSlot { alternates: *b"MO3S", label: "F", models: &[(*b"MOD3", *b"MO3S"), (*b"MOD5", *b"MO5S")] },
];

const SKYRIM_SWAP_SLOTS: &[SwapSlot] = &[
    SwapSlot { alternates: *b"MODS", label: "MODL", models: &[(*b"MODL", *b"MODS")] },
    SwapSlot { alternates: *b"MO2S", label: "MOD2", models: &[(*b"MOD2", *b"MO2S")] },
    SwapSlot { alternates: *b"MO3S", label: "MOD3", models: &[(*b"MOD3", *b"MO3S")] },
    SwapSlot { alternates: *b"MO4S", label: "MOD4", models: &[(*b"MOD4", *b"MO4S")] },
    SwapSlot { alternates: *b"MO5S", label: "MOD5", models: &[(*b"MOD5", *b"MO5S")] },
];

const LEGACY_SWAP_SLOTS: &[SwapSlot] = &[SwapSlot { alternates: *b"MODS", label: "MODL", models: &[(*b"MODL", *b"MODS")] }];

const SWAP_RECORDS: [&[u8; 4]; 41] = [
    b"ACTI", b"ADDN", b"ALCH", b"AMMO", b"ANIO", b"APPA", b"ARMA", b"ARMO", b"ARTO", b"BOOK", b"BPTD", b"CAMS", b"CLMT", b"CONT", b"DOOR", b"EXPL", b"FLOR", b"FURN", b"GRAS", b"HAZD",
    b"HDPT", b"IDLM", b"INGR", b"IPCT", b"KEYM", b"LIGH", b"LVLN", b"MATO", b"MISC", b"MSTT", b"PROJ", b"SCOL", b"SCRL", b"SLGM", b"STAT", b"TACT", b"TERM", b"TREE", b"WEAP", b"WRLD", b"WTHR",
];

fn swap_records(world: &World<'_>, skip: &[[u8; 4]]) -> Vec<(u32, FormKey)> {
    let Some(source) = world.source.clone() else { return Vec::new() };
    SWAP_RECORDS
        .iter()
        .filter(|sig| !skip.contains(**sig))
        .flat_map(|sig| source.form_ids(sig).iter().copied())
        .filter_map(|raw| {
            let source_fk = world.source_key(raw);
            let target = world.map_source(source_fk).filter(|fk| world.is_target_plugin(*fk))?;
            Some((world.target_raw(target)?, source_fk))
        })
        .collect()
}

fn swap_root(ctx: &Ctx, asset_root: Option<&str>) -> String {
    match asset_root {
        Some(root) => root.to_string(),
        None => ctx.mod_path.as_deref().and_then(|p| p.file_name()).map_or("legacy".to_string(), |n| n.to_string_lossy().into_owned()),
    }
}

fn mod_namespace(world: &World<'_>) -> String {
    let name = world.source.as_ref().map_or("", |source| source.name.as_str());
    name.rsplit_once('.').map_or(name, |(stem, _)| stem).to_string()
}

fn write_material_swaps(mod_path: &std::path::Path, rows: &[MaterialSwapRow]) -> Result<(), ConversionError> {
    let path = mod_path.join(LEGACY_MATERIAL_SWAPS_FILE);
    let json = serde_json::to_vec_pretty(rows).map_err(|error| ConversionError::InvalidData(error.to_string()))?;
    path.parent().map(std::fs::create_dir_all).transpose().and_then(|_| std::fs::write(&path, json)).map_err(|error| ConversionError::context(format!("write {}: {error}", path.display()), error))
}

/// Alternate textures as FO4 material swaps. For each `(target, source)` record and each `slots` subrecord
/// the source carries: one MSWP, set on the slot's target models.
fn material_swaps(world: &mut World<'_>, edits: &mut FxHashMap<u32, Rec>, order: &mut Vec<u32>, tally: &mut Tally, records: &[(u32, FormKey)], slots: &[SwapSlot], root: &str) -> Result<Vec<MaterialSwapRow>, ConversionError> {
    let mut rows: Vec<MaterialSwapRow> = Vec::new();
    for &(addon_raw, source_fk) in records {
        let Some(source) = world.source_record(source_fk) else { continue };
        if !slots.iter().any(|slot| source.first(&slot.alternates).is_some()) {
            continue;
        }
        let Some(mut addon) = edits.get(&addon_raw).cloned().or_else(|| world.target_record(addon_raw)) else { continue };
        let mut changed = false;
        for slot in slots {
            let Some(alternates) = source.first(&slot.alternates).map(alternate_textures) else { continue };
            let Some(model) = addon.first(&slot.models[0].0).map(zstring) else { continue };
            // The own material is named by the 3D index, the shape's identity: every record swapping one
            // shape must name the same own material, and shapes of one name (Skyrim's "Rock:0", "Rock:1",
            // "Rock:8") must not share one, or every record's swap reaches all of them.
            let base = format!("{root}\\swaps\\{}", model.rsplit_once('.').map_or(model.as_str(), |(stem, _)| stem).to_ascii_lowercase());
            let mut pairs: Vec<(String, String)> = Vec::new();
            for (shape, txst, index) in alternates {
                let texture_set = world.map_source(world.source_key(txst)).and_then(|fk| world.target_raw(fk)).and_then(|raw| world.target_record(raw)).filter(|r| &r.sig == b"TXST");
                let Some(texture_set) = texture_set else {
                    tally.warnings.push(format!("sync_armo_hand_slots_from_addons:legacy_alternate_texture_set_not_translated:{txst:08X}"));
                    continue;
                };
                let texture = |sig: &[u8; 4]| texture_set.first(sig).map(zstring).unwrap_or_default();
                let unsuffixed = match shape.rsplit_once(':') {
                    Some((base, index)) if !index.is_empty() && index.bytes().all(|b| b.is_ascii_digit()) => base,
                    _ => shape.as_str(),
                };
                let tag: String = unsuffixed.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' { c.to_ascii_lowercase() } else { '_' }).collect();
                // Records may label one shape differently ("SoupHot:10", "Stew:10"): the first label names it for all.
                let original = rows.iter().find(|row| row.index == index && row.model.eq_ignore_ascii_case(&model)).map_or_else(|| format!("{base}_{tag}_{index}.bgsm"), |row| row.original.clone());
                let row = MaterialSwapRow {
                    model: model.clone(),
                    shape,
                    original,
                    replacement: format!("{base}_{tag}_{index}_{:06X}.bgsm", txst & 0x00FF_FFFF),
                    diffuse: texture(b"TX00"),
                    normal: texture(b"TX01"),
                    smooth_spec: texture(b"TX07"),
                    index,
                };
                if row.diffuse.is_empty() {
                    continue;
                }
                let replacement = format!("{root}\\{}\\{}", mod_namespace(world), row.replacement.get(root.len() + 1..).unwrap_or(&row.replacement));
                if let Some(original) = world.converted_master_material_swap(&model, index, &replacement, [&row.diffuse, &row.normal, &row.smooth_spec])? {
                    if !pairs.iter().any(|(known, _)| known.eq_ignore_ascii_case(&original)) {
                        pairs.push((original.clone(), conv_core::host::replacement_path(&replacement, &original)));
                    }
                    continue;
                }
                if !pairs.iter().any(|(original, _)| original.eq_ignore_ascii_case(&row.original)) {
                    pairs.push((row.original.clone(), row.replacement.clone()));
                }
                if !rows.contains(&row) {
                    rows.push(row);
                }
            }
            if pairs.is_empty() {
                continue;
            }
            let label = slot.label;
            let synthetic = format!("__legacy_material_swap__:{}:{:06X}:{label}", world.name(source_fk), source_fk.local);
            let synthetic = world.intern(&synthetic);
            let key = conv_core::converter_ids::ConverterKey::new("MSWP.legacy", format!("{}|{label}", conv_core::converter_ids::form(world.name(source_fk), source_fk.local)));
            let swap_fk = world.allocate_keyed(FormKey { plugin: synthetic, local: 1 }, &key)?;
            let swap_raw = world.target_raw(swap_fk).ok_or(ConversionError::InvalidData("synthesized MSWP outside the target".into()))?;
            let zs = |s: &str| [s.as_bytes(), &[0]].concat();
            let mut subs = vec![Sub { sig: *b"EDID", data: zs(&format!("B21_Legacy_MSWP_{:06X}_{label}", source_fk.local)) }];
            for (original, replacement) in &pairs {
                subs.push(Sub { sig: *b"BNAM", data: zs(original) });
                subs.push(Sub { sig: *b"SNAM", data: zs(replacement) });
            }
            let mswp = world.encode_target_record(Rec { sig: *b"MSWP", form_id: swap_raw, flags: 0, version_control: 0, form_version: 131, version2: 0, subs })?;
            if !edits.contains_key(&swap_raw) {
                tally.added += 1;
                order.push(swap_raw);
            }
            edits.insert(swap_raw, mswp);
            for (model_sig, swap_sig) in slot.models {
                insert_material_swap(&mut addon, model_sig, *swap_sig, swap_raw);
            }
            changed = true;
        }
        if changed {
            if !edits.contains_key(&addon_raw) {
                tally.changed += 1;
                order.push(addon_raw);
            }
            edits.insert(addon_raw, world.encode_target_record(addon)?);
        }
    }
    Ok(rows)
}

fn mixed_strip_candidates(world: &World<'_>, decoder: &Decoder, rec: &Rec, index: &HandAddons, strip: &mut FxHashSet<FormKey>, protected: &mut FxHashSet<FormKey>) {
    let view = View::new(decoder, rec);
    if rec.flags & ARMO_RECORD_FLAG_NON_PLAYABLE != 0 || !view.allows_human(world) {
        return;
    }
    let addons: FxHashSet<FormKey> = view.addons(world).into_iter().collect();
    let dedicated = addons.iter().any(|fk| index.hand_only.contains(fk));
    for fk in addons.into_iter().filter(|fk| index.mixed.contains(fk)) {
        if dedicated {
            strip.insert(fk);
        } else {
            protected.insert(fk);
        }
    }
}

fn first_bod2(decoder: &Decoder, rec: &Rec) -> Option<usize> {
    let view = View::new(decoder, rec);
    view.indices(b"BOD2").next().filter(|i| view.mask(*i).is_some())
}

fn strip_hand_slots(decoder: &Decoder, rec: &mut Rec) -> bool {
    let Some(i) = first_bod2(decoder, rec) else { return false };
    let mask = u32_at(&rec.subs[i].data, 0).unwrap_or(0);
    rec.subs[i].data[..4].copy_from_slice(&(mask & !HAND_SLOT_MASK).to_le_bytes());
    mask & HAND_SLOT_MASK != 0
}

fn add_slot(decoder: &Decoder, rec: &mut Rec, slot: u8) -> bool {
    let Some(i) = first_bod2(decoder, rec) else { return false };
    let mask = u32_at(&rec.subs[i].data, 0).unwrap_or(0);
    rec.subs[i].data[..4].copy_from_slice(&(mask | slot_mask(slot)).to_le_bytes());
    mask & slot_mask(slot) == 0
}

fn human_addon_slots(world: &World<'_>, view: &View<'_>, index: &HandAddons) -> Vec<(FormKey, u32)> {
    let mut seen = FxHashSet::default();
    view.addons(world).into_iter().filter(|fk| seen.insert(*fk)).filter_map(|fk| index.human_slots.get(&fk).map(|slots| (fk, *slots))).collect()
}

fn share_a_slot_with_every_addon(world: &World<'_>, decoder: &Decoder, rec: &mut Rec, index: &HandAddons) -> bool {
    let view = View::new(decoder, rec);
    let Some(i) = view.indices(b"BOD2").next() else { return false };
    let Some(before) = view.mask(i) else { return false };
    if !view.allows_human(world) {
        return false;
    }
    let addons = human_addon_slots(world, &view, index);
    let mut mask = before;
    for (fk, slots) in &addons {
        if slots & mask != 0 {
            continue;
        }
        let others = addons.iter().filter(|(other, _)| other != fk).fold(0, |all, (_, s)| all | s);
        let free = slots & !others & !(slot_mask(SLOT_60_PIPBOY) | slot_mask(SLOT_61_FX));
        mask |= free & free.wrapping_neg();
    }
    rec.subs[i].data[..4].copy_from_slice(&mask.to_le_bytes());
    mask != before
}

fn fill_empty_slots(world: &World<'_>, decoder: &Decoder, rec: &mut Rec, index: &HandAddons) -> bool {
    let view = View::new(decoder, rec);
    let Some(i) = view.indices(b"BOD2").next().filter(|i| view.mask(*i) == Some(0)) else { return false };
    let Some(race) = view.race(world) else { return false };
    let mask = view
        .addons(world)
        .iter()
        .filter_map(|fk| index.race_slots.get(fk))
        .filter(|(races, _)| races.contains(&race))
        .fold(0, |all, (_, slots)| all | slots);
    rec.subs[i].data[..4].copy_from_slice(&mask.to_le_bytes());
    mask != 0
}

fn hair_top_candidates(world: &World<'_>, decoder: &Decoder, rec: &Rec, index: &HandAddons, out: &mut FxHashSet<FormKey>) {
    let view = View::new(decoder, rec);
    let hair_top = slot_mask(SLOT_30_HAIR_TOP);
    if !view.allows_human(world) || !view.masks().first().is_some_and(|m| m & hair_top != 0) {
        return;
    }
    let addons = human_addon_slots(world, &view, index);
    if addons.iter().any(|(_, slots)| slots & hair_top != 0) {
        return;
    }
    out.extend(addons.into_iter().filter(|(fk, slots)| index.output.contains(fk) && slots & slot_mask(SLOT_31_HAIR_LONG) != 0).map(|(fk, _)| fk));
}

fn sync_hand_slots(world: &World<'_>, decoder: &Decoder, rec: &mut Rec, index: &HandAddons) -> bool {
    let view = View::new(decoder, rec);
    if !view.allows_human(world) {
        return false;
    }
    let addons = view.addons(world);
    if !addons.iter().any(|fk| index.hand.contains(fk)) && !covers_both_hands(addons.iter().filter_map(|fk| index.hand_bits.get(fk).copied())) {
        let modl: Vec<usize> = view.indices(b"MODL").collect();
        let all_non_hand = !modl.is_empty() && modl.iter().all(|i| view.formid(*i).is_some_and(|raw| index.non_hand.contains(&world.target_key(raw))));
        return all_non_hand && strip_hand_slots(decoder, rec);
    }
    let Some(i) = view.indices(b"BOD2").next() else { return false };
    if view.mask(i).is_none() {
        return false;
    }
    let mask = u32_at(&rec.subs[i].data, 0).unwrap_or(0);
    rec.subs[i].data[..4].copy_from_slice(&(mask | HAND_SLOT_MASK).to_le_bytes());
    mask | HAND_SLOT_MASK != mask
}

/// FO4's bare hands are one mesh over both hand slots, so a glove on the left one alone hides the right hand too, and
/// it takes off any clothes that cover the hands. Right-hand-only armour stays: FO3 hangs its ride-along train and boat there.
fn retire_lone_left_glove(world: &World<'_>, decoder: &Decoder, rec: &mut Rec) -> bool {
    let view = View::new(decoder, rec);
    let Some(i) = view.indices(b"BOD2").next() else { return false };
    if !view.allows_human(world) || view.mask(i) != Some(slot_mask(SLOT_34_LEFT_HAND)) {
        return false;
    }
    rec.subs[i].data[..4].copy_from_slice(&slot_mask(SLOT_61_FX).to_le_bytes());
    rec.subs.retain(|s| !matches!(&s.sig, b"INDX" | b"MODL"));
    true
}

fn covers_both_hands(hand_bits: impl Iterator<Item = u32>) -> bool {
    hand_bits.fold(0, |covered, bits| covered | bits) & HAND_SLOT_MASK == HAND_SLOT_MASK
}

fn ensure_ghoul_hands(world: &World<'_>, decoder: &Decoder, rec: &mut Rec, index: &HandAddons, indx_width: usize) -> bool {
    let Some(ghoul_hand) = index.ghoul_hand else { return false };
    let view = View::new(decoder, rec);
    let addons = view.addons(world);
    if addons.iter().any(|fk| is_vanilla(world, *fk, &[BARE_GHOUL_HAND_ADDON]))
        || !addons.iter().any(|fk| is_vanilla(world, *fk, BARE_HUMAN_HAND_ADDONS))
        || addons.iter().any(|fk| is_non_bare_hand(world, *fk, index))
        || !addons.iter().any(|fk| index.ghoul_body.contains(fk))
    {
        return false;
    }
    let Some(human) = view.indices(b"MODL").find(|i| view.formid(*i).is_some_and(|raw| is_vanilla(world, world.target_key(raw), BARE_HUMAN_HAND_ADDONS))) else {
        return false;
    };
    let Some(raw) = world.target_raw(ghoul_hand) else { return false };
    let at = human.checked_sub(1).filter(|i| &rec.subs[*i].sig == b"INDX").unwrap_or(human);
    rec.subs.insert(at, Sub { sig: *b"INDX", data: vec![0; indx_width] });
    rec.subs.insert(at + 1, Sub { sig: *b"MODL", data: raw.to_le_bytes().to_vec() });
    true
}

fn is_non_bare_hand(world: &World<'_>, fk: FormKey, index: &HandAddons) -> bool {
    index.hand.contains(&fk) && !is_vanilla(world, fk, BARE_HUMAN_HAND_ADDONS) && !is_vanilla(world, fk, &[BARE_GHOUL_HAND_ADDON])
}

fn prune_bare_human_hands(world: &World<'_>, decoder: &Decoder, rec: &mut Rec, index: &HandAddons) -> bool {
    let view = View::new(decoder, rec);
    let addons = view.addons(world);
    if !view.allows_human(world) || !addons.iter().any(|fk| is_vanilla(world, *fk, BARE_HUMAN_HAND_ADDONS)) || !addons.iter().any(|fk| is_non_bare_hand(world, *fk, index)) {
        return false;
    }
    let bare: Vec<bool> = (0..rec.subs.len()).map(|i| &rec.subs[i].sig == b"MODL" && view.formid(i).is_some_and(|raw| is_vanilla(world, world.target_key(raw), BARE_HUMAN_HAND_ADDONS))).collect();
    let mut keep = vec![true; rec.subs.len()];
    for i in 0..rec.subs.len() {
        if bare[i] {
            keep[i] = false;
            if i > 0 && &rec.subs[i - 1].sig == b"INDX" && keep[i - 1] {
                keep[i - 1] = false;
            }
        }
    }
    let changed = keep.iter().any(|k| !k);
    let mut keep = keep.into_iter();
    rec.subs.retain(|_| keep.next().unwrap_or(true));
    changed
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    #[test]
    fn power_armor_class_follows_the_audio_template_and_footsteps_are_added_once() {
        let flagged = |armor: u8| armor == 3;
        let template_of = |armor: u8| match armor {
            1 => Some(2),
            2 => Some(3),
            4 => Some(4),
            _ => None,
        };
        assert!(is_power_armor(3, &flagged, &template_of));
        assert!(is_power_armor(1, &flagged, &template_of));
        assert!(!is_power_armor(4, &flagged, &template_of));
        assert!(!is_power_armor(5, &flagged, &template_of));

        let sub = |sig: &[u8; 4]| Sub { sig: *sig, data: vec![0; 4] };
        let mut addon = Rec { sig: *b"ARMA", form_id: 1, flags: 0, version_control: 0, form_version: 131, version2: 0, subs: vec![sub(b"RNAM"), sub(b"MOD2"), sub(b"ONAM")] };
        assert!(add_footsteps(&mut addon, 0x0100_1ADC));
        assert_eq!(addon.subs.iter().map(|s| s.sig).collect::<Vec<_>>(), [*b"RNAM", *b"MOD2", *b"SNDD", *b"ONAM"]);
        assert_eq!(addon.subs[2].data, 0x0100_1ADCu32.to_le_bytes());
        assert!(!add_footsteps(&mut addon, 0x0100_1ADC));
    }

    #[test]
    fn worn_models_record_head_slots_and_female_only_models() {
        let decoder = Decoder::for_game("fo4").unwrap();
        let zs = |s: &str| [s.as_bytes(), &[0]].concat();
        let arma = |mask: u32, male: Option<&str>, female: Option<&str>| {
            let mut subs = vec![Sub { sig: *b"BOD2", data: mask.to_le_bytes().to_vec() }];
            subs.extend(male.map(|m| Sub { sig: *b"MOD2", data: zs(m) }));
            subs.extend(female.map(|f| Sub { sig: *b"MOD3", data: zs(f) }));
            Rec { sig: *b"ARMA", form_id: 0x800, flags: 0, version_control: 0, form_version: 131, version2: 0, subs }
        };
        let rows = legacy_worn_models(&decoder, &[
            (1, arma(slot_mask(30) | slot_mask(46), Some(r"Armor\Headgear\CowboyHat2.nif"), None)),
            (2, arma(slot_mask(47), Some(r"Armor\Headgear\Glasses.nif"), Some(r"Armor\Headgear\Glasses.nif"))),
            (3, arma(slot_mask(33), Some(r"Armor\Leather\OutfitM.nif"), Some(r"Armor\Leather\OutfitF.nif"))),
            (4, arma(slot_mask(46), Some(r"Armor\Headgear\PartyHat\M\PartyHatChild.nif"), None)),
            (5, arma(slot_mask(46), Some(r"Actors\Draugr\Beard.nif"), None)),
            (6, arma(slot_mask(47), Some(r"Armor\Headgear\Glasses.nif"), None)),
        ], &FxHashSet::from_iter([4]), &FxHashSet::from_iter([1, 2, 5]));
        let row = |model: &str| rows.iter().find(|r| r.model == model).unwrap();
        assert!(row(r"armor\headgear\cowboyhat2.nif").head);
        assert!(row(r"armor\headgear\glasses.nif").head && !row(r"armor\headgear\glasses.nif").female);
        assert!(row(r"armor\leather\outfitf.nif").female && !row(r"armor\leather\outfitf.nif").head);
        assert!(!row(r"armor\leather\outfitm.nif").female);
        assert!(row(r"actors\draugr\beard.nif").creature && !row(r"armor\headgear\glasses.nif").creature, "people wear the glasses too");
        assert!(row(r"armor\headgear\partyhat\m\partyhatchild.nif").child && !row(r"armor\headgear\cowboyhat2.nif").child);
    }

    #[test]
    fn fo3_child_headgear_inherited_by_fnv_is_child_only_unless_an_adult_here_wears_it() {
        use crate::npc_creature::test_plugin::{plugin, rec, sub};
        let (kid_hat, party_hat, kid_addon, party_addon) = (0x0100_0010_u32, 0x0100_0011_u32, 0x0100_0020_u32, 0x0100_0021_u32);
        let armor = |raw: u32, eid: &str, addon: u32| rec(b"ARMO", raw, vec![sub(b"EDID", format!("{eid}\0")), sub(b"MODL", addon.to_le_bytes())]);
        let adult = |item: u32| rec(b"NPC_", 0x0100_0030, vec![sub(b"RNAM", HUMAN_RACE.to_le_bytes()), sub(b"CNTO", [item.to_le_bytes(), 1_u32.to_le_bytes()].concat())]);
        let (kid_hat_rec, party_hat_rec) = (armor(kid_hat, "KIDHatPartyChild", kid_addon), armor(party_hat, "HatParty", party_addon));

        let world = World::new(plugin("FNV.esm", &["Fallout4.esm"], &[kid_hat_rec.clone(), party_hat_rec, adult(party_hat)]), vec![], None);
        assert_eq!(child_only_addons(&world, &FxHashMap::default()), FxHashSet::from_iter([kid_addon]));
        let world = World::new(plugin("FNV.esm", &["Fallout4.esm"], &[kid_hat_rec, adult(kid_hat)]), vec![], None);
        assert!(child_only_addons(&world, &FxHashMap::default()).is_empty());
    }

    #[test]
    fn a_male_only_human_addon_gets_a_female_refit_with_the_male_swaps() {
        let decoder = Decoder::for_game("fo4").unwrap();
        let zs = |s: &str| [s.as_bytes(), &[0]].concat();
        let arma = |mask: u32, race: u32| Rec {
            sig: *b"ARMA",
            form_id: 0x800,
            flags: 0,
            version_control: 0,
            form_version: 131,
            version2: 0,
            subs: vec![
                Sub { sig: *b"BOD2", data: mask.to_le_bytes().to_vec() },
                Sub { sig: *b"RNAM", data: race.to_le_bytes().to_vec() },
                Sub { sig: *b"MOD2", data: zs(r"fo3\Armor\VaultSuit\M\Outfit.NIF") },
                Sub { sig: *b"MO2T", data: vec![0; 4] },
            ],
        };
        let mut suit = arma(slot_mask(33), HUMAN_RACE);
        assert!(add_female_refit(&decoder, &mut suit, HUMAN_RACE));
        assert!(!add_female_refit(&decoder, &mut suit, HUMAN_RACE), "once");
        assert!(!add_female_refit(&decoder, &mut arma(slot_mask(33), 0x0FD49A0), HUMAN_RACE), "a creature race's add-on");
        assert!(!add_female_refit(&decoder, &mut arma(slot_mask(60), HUMAN_RACE), HUMAN_RACE), "the Pip-Boy");
        assert!(add_first_person_models(&decoder, &mut suit));
        insert_material_swap(&mut suit, b"MOD2", *b"MO2S", 0x0100_0810);
        insert_material_swap(&mut suit, b"MOD4", *b"MO4S", 0x0100_0810);
        assert!(share_refit_swaps(&mut suit));
        let sigs: Vec<[u8; 4]> = suit.subs.iter().map(|s| s.sig).collect();
        assert_eq!(sigs, [*b"BOD2", *b"RNAM", *b"MOD2", *b"MO2T", *b"MO2S", *b"MOD3", *b"MO3S", *b"MOD4", *b"MO4S", *b"MOD5", *b"MO5S"]);
        let model = |sig: &[u8; 4]| suit.first(sig).map(zstring).unwrap();
        assert_eq!((model(b"MOD3"), model(b"MOD5")), (r"fo3\Armor\VaultSuit\M\Outfit_femalefit.nif".to_string(), r"fo3\Armor\VaultSuit\M\Outfit_femalefit_1stPerson.nif".to_string()));
        assert_eq!(u32_at(suit.first(b"MO3S").unwrap(), 0), Some(0x0100_0810));

        let rows = legacy_worn_models(&decoder, &[(1, suit)], &FxHashSet::default(), &FxHashSet::default());
        assert_eq!(rows, [WornModelRow { model: r"fo3\armor\vaultsuit\m\outfit.nif".into(), head: false, female: false, female_refit: true, child: false, creature: false }], "the refit is the male model's row");
    }

    #[test]
    fn arm_covering_addons_name_their_first_person_models() {
        let decoder = Decoder::for_game("fo4").unwrap();
        let zs = |s: &str| [s.as_bytes(), &[0]].concat();
        let arma = |mask: u32| Rec {
            sig: *b"ARMA",
            form_id: 0x800,
            flags: 0,
            version_control: 0,
            form_version: 131,
            version2: 0,
            subs: vec![
                Sub { sig: *b"BOD2", data: mask.to_le_bytes().to_vec() },
                Sub { sig: *b"MOD2", data: zs(r"Armor\WastelandClothing01\OutfitM.NIF") },
                Sub { sig: *b"MOD3", data: zs(r"armor\wastelandclothing01\outfitf.nif") },
                Sub { sig: *b"MODL", data: 0x13746u32.to_le_bytes().to_vec() },
            ],
        };
        let mut body = arma(slot_mask(33) | slot_mask(36));
        assert!(add_first_person_models(&decoder, &mut body));
        let sigs: Vec<[u8; 4]> = body.subs.iter().map(|s| s.sig).collect();
        assert_eq!(sigs, [*b"BOD2", *b"MOD2", *b"MOD3", *b"MOD4", *b"MOD5", *b"MODL"]);
        assert_eq!(zstring(&body.subs[3].data), r"Armor\WastelandClothing01\OutfitM_1stPerson.nif");
        assert_eq!(zstring(&body.subs[4].data), r"armor\wastelandclothing01\outfitf_1stPerson.nif");
        assert!(!add_first_person_models(&decoder, &mut body), "once");
        assert!(!add_first_person_models(&decoder, &mut arma(slot_mask(30))));

        for (model, swap) in [(b"MOD2", *b"MO2S"), (b"MOD3", *b"MO3S"), (b"MOD4", *b"MO4S"), (b"MOD5", *b"MO5S")] {
            insert_material_swap(&mut body, model, swap, 0x0100_0810);
        }
        let sigs: Vec<[u8; 4]> = body.subs.iter().map(|s| s.sig).collect();
        assert_eq!(sigs, [*b"BOD2", *b"MOD2", *b"MO2S", *b"MOD3", *b"MO3S", *b"MOD4", *b"MO4S", *b"MOD5", *b"MO5S", *b"MODL"]);
        assert_eq!(u32_at(&body.subs[2].data, 0), Some(0x0100_0810));
    }

    pub(in crate::misc) struct Passthrough;

    impl conv_core::host::Host for Passthrough {
        fn sync(&mut self, _: &[(conv_core::mapper::NamedKey, conv_core::mapper::NamedKey)], _: &[conv_core::strings::TouchedString]) {}
        fn take_strings(&mut self) -> Vec<conv_core::strings::TouchedString> { Vec::new() }
        fn vanilla_for(&self, _: &conv_core::mapper::NamedKey, _: &str, _: conv_core::plugin::Sig) -> Option<conv_core::mapper::NamedKey> { None }
        fn find_vanilla(&self, _: &str, _: conv_core::plugin::Sig) -> Option<conv_core::mapper::NamedKey> { None }
        fn project_source_record(&mut self, _: &conv_core::mapper::NamedKey, _: &conv_core::mapper::NamedKey) -> Result<Rec, ConversionError> { unreachable!() }
        fn source_form_keys(&mut self, _: &conv_core::mapper::NamedKey) -> Result<Vec<conv_core::mapper::NamedKey>, ConversionError> { unreachable!() }
        fn source_text(&mut self, _: &conv_core::mapper::NamedKey, _: conv_core::plugin::Sig) -> Result<Option<String>, ConversionError> { unreachable!() }
        fn master_record_for_target(&mut self, _: &conv_core::mapper::NamedKey) -> Result<Rec, ConversionError> { unreachable!() }
        fn encode_target_record(&mut self, rec: Rec) -> Result<Rec, ConversionError> { Ok(rec) }
    }

    #[test]
    fn skyrim_alternate_textures_become_material_swaps_on_their_records() {
        use crate::npc_creature::test_plugin::{plugin, rec, sub};
        let zs = |s: &str| [s.as_bytes(), &[0]].concat();
        let alternates = |name: &str, txst: u32, index: u32| {
            [1u32.to_le_bytes().as_slice(), &(name.len() as u32).to_le_bytes(), name.as_bytes(), &txst.to_le_bytes(), &index.to_le_bytes()].concat()
        };
        let source = plugin("Skyrim.esm", &[], &[
            rec(b"TXST", 0x810, vec![sub(b"TX00", zs(r"Architecture\Test\Moss.dds"))]),
            rec(b"STAT", 0x800, vec![sub(b"MODL", zs(r"Architecture\Test\Wall.nif")), sub(b"MODS", alternates("Wall:1", 0x810, 2))]),
            rec(b"ARMA", 0x801, vec![sub(b"MOD2", zs(r"Armor\Iron\M.nif")), sub(b"MO2S", alternates("Cuirass", 0x810, 0)), sub(b"MOD3", zs(r"Armor\Iron\F.nif"))]),
            rec(b"STAT", 0x802, vec![sub(b"MODL", zs(r"Architecture\Test\Plain.nif"))]),
            rec(b"STAT", 0x803, vec![sub(b"MODL", zs(r"Architecture\Test\Wall.nif")), sub(b"MODS", alternates("Wall:0", 0x810, 0))]),
            rec(b"STAT", 0x804, vec![sub(b"MODL", zs(r"Architecture\Test\Wall.nif")), sub(b"MODS", alternates("Stew:9", 0x810, 2))]),
        ]);
        let target = plugin("Out.esm", &[], &[
            rec(b"TXST", 0x810, vec![sub(b"TX00", zs(r"Architecture\Test\Moss.dds")), sub(b"TX01", zs(r"Architecture\Test\Moss_n.dds"))]),
            rec(b"STAT", 0x800, vec![sub(b"EDID", zs("Wall")), sub(b"MODL", zs(r"Architecture\Test\Wall.nif")), sub(b"MODT", vec![0; 12])]),
            rec(b"ARMA", 0x801, vec![sub(b"MOD2", zs(r"Armor\Iron\M.nif")), sub(b"MO2T", vec![0; 12]), sub(b"MOD3", zs(r"Armor\Iron\F.nif"))]),
            rec(b"STAT", 0x802, vec![sub(b"MODL", zs(r"Architecture\Test\Plain.nif"))]),
            rec(b"STAT", 0x803, vec![sub(b"MODL", zs(r"Architecture\Test\Wall.nif"))]),
            rec(b"STAT", 0x804, vec![sub(b"MODL", zs(r"Architecture\Test\Wall.nif"))]),
        ]);
        let map = [0x800, 0x801, 0x802, 0x803, 0x804, 0x810].map(|id| (("Skyrim.esm".to_string(), id), ("Out.esm".to_string(), id))).to_vec();
        let mut host = Passthrough;
        let mut world = World::new(target, vec![], Some(std::sync::Arc::new(source)))
            .with_mapper(&conv_core::mapper::MapperTable { map, ..Default::default() })
            .with_host(&mut host);
        let dir = tempfile::tempdir().unwrap();
        let mod_path = dir.path().join("Skyrim");
        let ctx = Ctx { source_game: "skyrimse".into(), target_game: "fo4".into(), whole_plugin: true, mod_path: Some(mod_path.clone()), ..Ctx::default() };
        let tally = run(&mut world, &ctx).unwrap();

        let upsert = |sig: &[u8; 4], id: u32| tally.upserts.iter().find(|r| &r.sig == sig && r.form_id == id).unwrap();
        let sigs = |r: &Rec| r.subs.iter().map(|s| s.sig).collect::<Vec<_>>();
        let pairs = |r: &Rec, swap: &[u8; 4]| {
            let mswp = tally.upserts.iter().find(|m| Some(m.form_id) == r.first(swap).and_then(|d| u32_at(d, 0))).unwrap();
            let named = |sig: &[u8; 4]| mswp.subs.iter().filter(|s| &s.sig == sig).map(|s| zstring(&s.data)).collect::<Vec<_>>();
            (named(b"EDID"), named(b"BNAM"), named(b"SNAM"))
        };
        let wall = upsert(b"STAT", 0x800);
        assert_eq!(sigs(wall), [*b"EDID", *b"MODL", *b"MODT", *b"MODS"]);
        assert_eq!(pairs(wall, b"MODS"), (
            vec!["B21_Legacy_MSWP_000800_MODL".to_string()],
            vec![r"Skyrim\swaps\architecture\test\wall_wall_2.bgsm".to_string()],
            vec![r"Skyrim\swaps\architecture\test\wall_wall_2_000810.bgsm".to_string()],
        ));
        let (_, original, replacement) = pairs(upsert(b"STAT", 0x803), b"MODS");
        assert_eq!(
            (original, replacement),
            (vec![r"Skyrim\swaps\architecture\test\wall_wall_0.bgsm".to_string()], vec![r"Skyrim\swaps\architecture\test\wall_wall_0_000810.bgsm".to_string()]),
            "\"Wall:0\" has its own material, out of reach of the \"Wall:1\" swap"
        );
        assert_eq!(pairs(upsert(b"STAT", 0x804), b"MODS").1, pairs(wall, b"MODS").1, "a shape has one own material, however a record labels it");
        let cuirass = upsert(b"ARMA", 0x801);
        assert_eq!(sigs(cuirass), [*b"MOD2", *b"MO2T", *b"MO2S", *b"MOD3"], "MOD3 has no alternate textures");
        assert_eq!(pairs(cuirass, b"MO2S").1, [r"Skyrim\swaps\armor\iron\m_cuirass_0.bgsm"]);
        assert!(tally.upserts.iter().all(|r| r.form_id != 0x802), "a record without alternate textures stays");
        assert_eq!((tally.changed, tally.added), (4, 4));

        let rows: Vec<serde_json::Value> = serde_json::from_slice(&source_vfs::read(mod_path.join(LEGACY_MATERIAL_SWAPS_FILE)).unwrap()).unwrap();
        let row = rows.iter().find(|row| row["shape"] == "Wall:1").unwrap();
        assert_eq!((row["model"].as_str(), row["index"].as_u64()), (Some(r"Architecture\Test\Wall.nif"), Some(2)));
        assert_eq!((row["diffuse"].as_str(), row["normal"].as_str()), (Some(r"Architecture\Test\Moss.dds"), Some(r"Architecture\Test\Moss_n.dds")));
        assert_eq!(rows.len(), 4);

        let worn: Vec<serde_json::Value> = serde_json::from_slice(&source_vfs::read(mod_path.join(LEGACY_WORN_MODELS_FILE)).unwrap()).unwrap();
        let female: Vec<_> = worn.iter().map(|row| (row["model"].as_str().unwrap(), row["female"].as_bool().unwrap())).collect();
        assert_eq!(female, [(r"armor\iron\f.nif", true), (r"armor\iron\m.nif", false)]);
    }

    #[test]
    fn legacy_static_alternate_textures_become_material_swaps() {
        use crate::npc_creature::test_plugin::{plugin, rec, sub};
        let zs = |s: &str| [s.as_bytes(), &[0]].concat();
        let mods = [1u32.to_le_bytes().as_slice(), &21u32.to_le_bytes(), b"PosterCluster04:0.002", &0x52E4u32.to_le_bytes(), &2u32.to_le_bytes()].concat();
        let model = r"Long15Reloaded\clutter\L15R\Lamp Post Adverts\AdPostercluster01.nif";
        let source = plugin("Long15Reloaded.esm", &[], &[
            rec(b"TXST", 0x52E4, vec![sub(b"TX00", zs(r"Long15Reloaded\clutter\L15R\L15PostersRoman.dds"))]),
            rec(b"STAT", 0x135DF, vec![sub(b"MODL", zs(model)), sub(b"MODS", mods)]),
        ]);
        let target = plugin("Out.esm", &[], &[
            rec(b"TXST", 0x52E4, vec![sub(b"TX00", zs(r"fnv\Long15Reloaded\clutter\L15R\L15PostersRoman.dds"))]),
            rec(b"STAT", 0x135DF, vec![sub(b"MODL", zs(&format!(r"fnv\{model}"))), sub(b"MODT", vec![0; 12])]),
        ]);
        let map = [0x135DF, 0x52E4].map(|id| (("Long15Reloaded.esm".to_string(), id), ("Out.esm".to_string(), id))).to_vec();
        let mut host = Passthrough;
        let mut world = World::new(target, vec![], Some(std::sync::Arc::new(source)))
            .with_mapper(&conv_core::mapper::MapperTable { map, ..Default::default() })
            .with_host(&mut host);
        let dir = tempfile::tempdir().unwrap();
        let ctx = Ctx { source_game: "fnv".into(), target_game: "fo4".into(), whole_plugin: true, mod_path: Some(dir.path().to_path_buf()), ..Ctx::default() };
        let tally = run(&mut world, &ctx).unwrap();

        let poster = tally.upserts.iter().find(|r| &r.sig == b"STAT").unwrap();
        assert_eq!(poster.subs.iter().map(|s| s.sig).collect::<Vec<_>>(), [*b"MODL", *b"MODT", *b"MODS"]);
        let mswp = tally.upserts.iter().find(|m| Some(m.form_id) == poster.first(b"MODS").and_then(|d| u32_at(d, 0))).unwrap();
        let named = |sig: &[u8; 4]| mswp.subs.iter().filter(|s| &s.sig == sig).map(|s| zstring(&s.data)).collect::<Vec<_>>();
        let base = r"fnv\swaps\fnv\long15reloaded\clutter\l15r\lamp post adverts\adpostercluster01_postercluster04_0_002_2";
        assert_eq!((named(b"BNAM"), named(b"SNAM")), (vec![format!("{base}.bgsm")], vec![format!("{base}_0052E4.bgsm")]));
        let rows: Vec<serde_json::Value> = serde_json::from_slice(&source_vfs::read(dir.path().join(LEGACY_MATERIAL_SWAPS_FILE)).unwrap()).unwrap();
        assert_eq!((rows.len(), rows[0]["index"].as_u64(), rows[0]["diffuse"].as_str()), (1, Some(2), Some(r"fnv\Long15Reloaded\clutter\L15R\L15PostersRoman.dds")));
    }

    #[derive(Default)]
    struct ConvertedMaster {
        writes: Vec<(String, u32, String, [String; 3])>,
    }

    impl conv_core::host::Host for ConvertedMaster {
        fn sync(&mut self, _: &[(conv_core::mapper::NamedKey, conv_core::mapper::NamedKey)], _: &[conv_core::strings::TouchedString]) {}
        fn take_strings(&mut self) -> Vec<conv_core::strings::TouchedString> { Vec::new() }
        fn vanilla_for(&self, _: &conv_core::mapper::NamedKey, _: &str, _: conv_core::plugin::Sig) -> Option<conv_core::mapper::NamedKey> { None }
        fn find_vanilla(&self, _: &str, _: conv_core::plugin::Sig) -> Option<conv_core::mapper::NamedKey> { None }
        fn project_source_record(&mut self, _: &conv_core::mapper::NamedKey, _: &conv_core::mapper::NamedKey) -> Result<Rec, ConversionError> { unreachable!() }
        fn source_form_keys(&mut self, _: &conv_core::mapper::NamedKey) -> Result<Vec<conv_core::mapper::NamedKey>, ConversionError> { unreachable!() }
        fn source_text(&mut self, _: &conv_core::mapper::NamedKey, _: conv_core::plugin::Sig) -> Result<Option<String>, ConversionError> { unreachable!() }
        fn master_record_for_target(&mut self, _: &conv_core::mapper::NamedKey) -> Result<Rec, ConversionError> { unreachable!() }
        fn encode_target_record(&mut self, rec: Rec) -> Result<Rec, ConversionError> { Ok(rec) }
        fn converted_master_material_swap(&mut self, model: &str, index: u32, replacement: &str, textures: [&str; 3]) -> Result<Option<String>, ConversionError> {
            if !model.eq_ignore_ascii_case(r"fnv\clutter\flags\NV_NCR_Flag_STATIC.NIF") {
                return Ok(None);
            }
            self.writes.push((model.to_string(), index, replacement.to_string(), textures.map(str::to_string)));
            Ok((index == 0).then(|| r"fnv\gamebryo\gamebryo_1234.bgem".to_string()))
        }
    }

    #[test]
    fn user_mod_alternate_textures_on_a_converted_master_mesh_swap_its_material() {
        use crate::npc_creature::test_plugin::{plugin, rec, sub};
        let zs = |s: &str| [s.as_bytes(), &[0]].concat();
        let mods = |name: &str, index: u32| [1u32.to_le_bytes().as_slice(), &(name.len() as u32).to_le_bytes(), name.as_bytes(), &0x3755u32.to_le_bytes(), &index.to_le_bytes()].concat();
        let (flag, own) = (r"clutter\flags\NV_NCR_Flag_STATIC.NIF", r"Long15Reloaded\clutter\Flag.nif");
        let source = plugin("Long15Reloaded.esm", &[], &[
            rec(b"TXST", 0x3755, vec![sub(b"TX00", zs(r"Long15Reloaded\Flags\NCR_d.dds")), sub(b"TX01", zs(r"Long15Reloaded\Flags\NCR_n.dds"))]),
            rec(b"STAT", 0x800, vec![sub(b"MODL", zs(flag)), sub(b"MODS", mods("NV_NCRFlag01BASE:0", 0))]),
            rec(b"STAT", 0x801, vec![sub(b"MODL", zs(own)), sub(b"MODS", mods("Flag", 0))]),
        ]);
        let target = plugin("Out.esm", &[], &[
            rec(b"TXST", 0x3755, vec![sub(b"TX00", zs(r"fnv\Long15Reloaded\Flags\NCR_d.dds")), sub(b"TX01", zs(r"fnv\Long15Reloaded\Flags\NCR_n.dds"))]),
            rec(b"STAT", 0x800, vec![sub(b"MODL", zs(&format!(r"fnv\{flag}")))]),
            rec(b"STAT", 0x801, vec![sub(b"MODL", zs(&format!(r"fnv\{own}")))]),
        ]);
        let map = [0x800, 0x801, 0x3755].map(|id| (("Long15Reloaded.esm".to_string(), id), ("Out.esm".to_string(), id))).to_vec();
        let mut host = ConvertedMaster::default();
        let mut world = World::new(target, vec![], Some(std::sync::Arc::new(source)))
            .with_mapper(&conv_core::mapper::MapperTable { map, ..Default::default() })
            .with_host(&mut host);
        let dir = tempfile::tempdir().unwrap();
        let ctx = Ctx { source_game: "fnv".into(), target_game: "fo4".into(), whole_plugin: true, mod_path: Some(dir.path().to_path_buf()), ..Ctx::default() };
        let tally = run(&mut world, &ctx).unwrap();
        drop(world);

        let pairs = |id: u32| {
            let stat = tally.upserts.iter().find(|r| &r.sig == b"STAT" && r.form_id == id).unwrap();
            let mswp = tally.upserts.iter().find(|m| Some(m.form_id) == stat.first(b"MODS").and_then(|d| u32_at(d, 0))).unwrap();
            let named = |sig: &[u8; 4]| mswp.subs.iter().filter(|s| &s.sig == sig).map(|s| zstring(&s.data)).collect::<Vec<_>>();
            (named(b"BNAM"), named(b"SNAM"))
        };
        let replacement = r"fnv\Long15Reloaded\swaps\fnv\clutter\flags\nv_ncr_flag_static_nv_ncrflag01base_0_003755.bgsm";
        assert_eq!(pairs(0x800), (vec![r"fnv\gamebryo\gamebryo_1234.bgem".to_string()], vec![replacement.replace(".bgsm", ".bgem")]), "an effect swaps BGEMs");
        let textures = [r"fnv\Long15Reloaded\Flags\NCR_d.dds", r"fnv\Long15Reloaded\Flags\NCR_n.dds", ""].map(str::to_string);
        assert_eq!(host.writes, [(format!(r"fnv\{flag}"), 0, replacement.to_string(), textures)], "the host writes the replacement");
        let base = r"fnv\swaps\fnv\long15reloaded\clutter\flag_flag_0";
        assert_eq!(pairs(0x801), (vec![format!("{base}.bgsm")], vec![format!("{base}_003755.bgsm")]), "the run converts the mod's own mesh");
        let rows: Vec<serde_json::Value> = serde_json::from_slice(&source_vfs::read(dir.path().join(LEGACY_MATERIAL_SWAPS_FILE)).unwrap()).unwrap();
        assert_eq!(rows.iter().map(|row| row["model"].as_str().unwrap()).collect::<Vec<_>>(), [format!(r"fnv\{own}")], "the NIF stage gets only the mod's meshes");
    }

    #[test]
    fn a_lone_left_glove_leaves_both_hands_to_the_clothes() {
        use crate::npc_creature::test_plugin::{plugin, rec, sub};
        let decoder = Decoder::for_game("fo4").unwrap();
        let world = World::new(plugin("FNV.esm", &["Fallout4.esm"], &[]), vec![], None);
        let armor = |mask: u32| {
            rec(b"ARMO", 0x0102_5B83, vec![
                sub(b"BOD2", mask.to_le_bytes().to_vec()),
                sub(b"INDX", vec![0, 0]),
                sub(b"MODL", 0x01FE_77D8u32.to_le_bytes().to_vec()),
            ])
        };
        let mut glove = armor(slot_mask(34));
        assert!(retire_lone_left_glove(&world, &decoder, &mut glove));
        assert_eq!(glove.subs.len(), 1);
        assert_eq!(u32_at(&glove.subs[0].data, 0), Some(slot_mask(61)));
        for mask in [HAND_SLOT_MASK, slot_mask(35), slot_mask(33) | slot_mask(34)] {
            let mut kept = armor(mask);
            assert!(!retire_lone_left_glove(&world, &decoder, &mut kept));
            assert_eq!(kept.subs.len(), 3);
        }
    }

    #[test]
    fn every_human_addon_gets_a_slot_of_its_armor_and_hats_take_hair_top() {
        use crate::npc_creature::test_plugin::{plugin, rec, sub};
        let decoder = Decoder::for_game("fo4").unwrap();
        let world = World::new(plugin("SeventySix.esm", &["Fallout4.esm"], &[]), vec![], None);
        let slots = |list: &[u8]| list.iter().fold(0, |mask, slot| mask | slot_mask(*slot));
        let armor = |own: &[u8], addons: &[u32]| {
            let mut subs = vec![sub(b"BOD2", slots(own).to_le_bytes().to_vec())];
            subs.extend(addons.iter().flat_map(|raw| [sub(b"INDX", vec![0, 0]), sub(b"MODL", raw.to_le_bytes().to_vec())]));
            rec(b"ARMO", 0x0100_0010, subs)
        };
        let (hands, body, gloves, pipboy_gloves, hat) = (0x0000_0D6C, 0x0100_0001, 0x0100_0002, 0x0100_0003, 0x0100_0004);
        let mut index = HandAddons::default();
        for (raw, list) in [(hands, &[34, 35][..]), (body, &[33, 60]), (gloves, &[37, 38, 60]), (pipboy_gloves, &[60]), (hat, &[31, 46])] {
            index.human_slots.insert(world.target_key(raw), slots(list));
        }
        index.output.extend([body, gloves, pipboy_gloves, hat].map(|raw| world.target_key(raw)));

        let mut grelok = armor(&[33, 34, 35], &[hands, body, gloves]);
        assert!(share_a_slot_with_every_addon(&world, &decoder, &mut grelok, &index));
        assert_eq!(u32_at(&grelok.subs[0].data, 0), Some(slots(&[33, 34, 35, 37])));
        let mut pipboy_only = armor(&[33, 34, 35], &[hands, body, pipboy_gloves]);
        assert!(!share_a_slot_with_every_addon(&world, &decoder, &mut pipboy_only, &index), "the Pip-Boy slot is never taken");

        let mut out = FxHashSet::default();
        hair_top_candidates(&world, &decoder, &armor(&[30, 31, 46], &[hat]), &index, &mut out);
        assert_eq!(out, FxHashSet::from_iter([world.target_key(hat)]));
        out.clear();
        hair_top_candidates(&world, &decoder, &armor(&[31, 46], &[hat]), &index, &mut out);
        assert!(out.is_empty());
    }

    #[test]
    fn a_skin_without_slots_takes_those_of_its_own_race() {
        use crate::npc_creature::test_plugin::{plugin, rec, sub};
        let decoder = Decoder::for_game("fo4").unwrap();
        let world = World::new(plugin("SeventySix.esm", &["Fallout4.esm"], &[]), vec![], None);
        let id = |raw: u32| raw.to_le_bytes().to_vec();
        let (pet, wild, body, mohawk, wild_fur) = (0x0100_0001, 0x0100_0002, 0x0100_0011, 0x0100_0012, 0x0100_0013);
        let mut index = HandAddons::default();
        for (raw, race, slot) in [(body, pet, 33), (mohawk, pet, 31), (wild_fur, wild, 52)] {
            let arma = rec(b"ARMA", raw, vec![sub(b"BOD2", id(slot_mask(slot))), sub(b"RNAM", id(race))]);
            index.index(&world, world.target_key(raw), &View::new(&decoder, &arma), true);
        }
        let skin = |mask: u32| {
            let mut subs = vec![sub(b"BOD2", id(mask)), sub(b"RNAM", id(pet))];
            subs.extend([body, wild_fur, mohawk].iter().flat_map(|raw| [sub(b"INDX", vec![0, 0]), sub(b"MODL", id(*raw))]));
            rec(b"ARMO", 0x0100_0020, subs)
        };
        let mut empty = skin(0);
        assert!(fill_empty_slots(&world, &decoder, &mut empty, &index));
        assert_eq!(u32_at(&empty.subs[0].data, 0), Some(slot_mask(31) | slot_mask(33)));
        assert!(!fill_empty_slots(&world, &decoder, &mut skin(slot_mask(33)), &index));
    }
}
