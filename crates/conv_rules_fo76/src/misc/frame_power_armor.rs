//! FNV/FO3 power armor as FO4 frame power armor (the `frame_power_armor` run option). Per playable legacy
//! suit: five body pieces on the power armor race, a set list and a frame furniture holding it, cloned from
//! the vanilla T-45, T-51, T-60 or X-01 records by the suit's armor rating ([`class_of`]). Each power armor
//! helmet becomes its helmet piece in place, and each suit's FormID becomes the list of its body pieces, so
//! every leveled list, container, outfit and script that gave the suit gives the pieces. NPCs wearing a suit
//! stand in its frame ([`wear_frames`]) and a placed suit lies there as its pieces ([`place_pieces`]). The
//! torso stands for the suit wherever something tests for it: it takes the suit's scripts, a condition or
//! form list naming the suit names it ([`name_torsos`]), and it is the first entry of the suit's list, where
//! the converted scripts look.
//!
//! shortcut: a suit or helmet without a model or EditorID stays legacy; none of the vanilla ones lack them.

use std::collections::{HashMap, HashSet};

use conv_core::error::ConversionError;
use conv_core::plugin::{Rec, Sub};
use conv_core::strings::Kind;
use conv_core::world::{FormKey, World};

use conv_codecs::Codec;
use conv_codecs::obts::Obts;

use super::armor_hand_slots::{LEGACY_POWER_ARMOR_FLAG, is_legacy_armor_source, is_power_armor, legacy_armor_sources, master_record, models};
use crate::decoded::Decoder;
use crate::family::{Ctx, Tally, editor_id, u32_at, zstring};

const UPPER_BODY: u32 = 0x4;
const HEAD: u32 = 0x1 | 0x2;
const LEGACY_NON_PLAYABLE_FLAG: u8 = 0x40;

struct Piece {
    name: &'static str,
    label: &'static str,
    laid_at: f32,
}

const PIECES: [Piece; 6] = [
    Piece { name: "torso", label: "Torso", laid_at: 0.0 },
    Piece { name: "larm", label: "Left Arm", laid_at: -50.0 },
    Piece { name: "rarm", label: "Right Arm", laid_at: 50.0 },
    Piece { name: "lleg", label: "Left Leg", laid_at: -90.0 },
    Piece { name: "rleg", label: "Right Leg", laid_at: 90.0 },
    Piece { name: "helmet", label: "Helmet", laid_at: 0.0 },
];
const HELMET: usize = 5;

struct Class {
    name: &'static str,
    armors: [u32; 6],
    set_list: u32,
    furniture: u32,
}

const CLASSES: [Class; 4] = [
    Class { name: "T-45", armors: [0x154AC2, 0x154ABD, 0x154ABE, 0x154AC0, 0x154AC1, 0x154ABF], set_list: 0x18AE42, furniture: 0x17FB09 },
    Class { name: "T-51", armors: [0x140C51, 0x140C4C, 0x140C4D, 0x140C4F, 0x140C50, 0x140C4E], set_list: 0x18AE44, furniture: 0x108EA0 },
    Class { name: "T-60", armors: [0x140C42, 0x140C3D, 0x140C45, 0x140C49, 0x140C3F, 0x140C4A], set_list: 0x18AE4B, furniture: 0x17FB0A },
    Class { name: "X-01", armors: [0x154AC8, 0x154AC3, 0x154AC4, 0x154AC6, 0x154AC7, 0x154AC5], set_list: 0x18AE52, furniture: 0x1681E2 },
];

/// The `CLASSES` index a suit's legacy armor rating earns, against its own game's T-45d and T-51b: up to the
/// T-45d's the T-45, up to the T-51b's the T-51, one more such step the T-60, past that the X-01. FNV's
/// `DNAM` holds the damage threshold (f32 at 4; T-45d 22, T-51b 25), FO3's the armor rating x100 (u16 at 0;
/// 40, 50). A suit without a rating takes the T-51.
fn class_of(dnam: Option<&[u8]>) -> usize {
    let rating = dnam.and_then(|data| match data.len() {
        8.. => Some((f32::from_le_bytes(data[4..8].try_into().ok()?), [22.0, 25.0])),
        2.. => Some((f32::from(u16::from_le_bytes([data[0], data[1]])) / 100.0, [40.0, 50.0])),
        _ => None,
    });
    let Some((rating, [t45d, t51b])) = rating else { return 1 };
    [t45d, t51b, 2.0 * t51b - t45d].iter().take_while(|&&limit| rating > limit).count()
}

const LEGACY_POWER_ARMOR_MODELS_FILE: &str = "debug/legacy_power_armor_models.json";

const SYNTHETIC_PLUGIN: &str = "__legacy_frame_power_armor__";

fn dropped_from_armor(sig: &[u8; 4]) -> bool {
    matches!(sig, b"INRD" | b"DESC" | b"MO2T" | b"MO2S" | b"MOD4" | b"MO4T" | b"MO4S")
}

fn power_armor_model_path(model: &str, piece: &str) -> String {
    let stem = model.rfind('.').map_or(model, |dot| &model[..dot]);
    format!("{stem}_pa_{piece}.nif")
}

fn power_armor_ground_model_path(model: &str, piece: &str) -> String {
    let worn = power_armor_model_path(model, piece);
    format!("{}_go.nif", &worn[..worn.len() - ".nif".len()])
}

#[derive(serde::Serialize, Debug, PartialEq)]
struct ModelRow {
    model: String,
    pieces: Vec<&'static str>,
}

struct Suit {
    body: (u32, FormKey),
    helmet: Option<(u32, FormKey)>,
    editor_id: String,
}

pub fn applies(run: &conv_core::engine::RunContext<'_>) -> bool {
    run.frame_power_armor && crate::family::targets_fo4(run)
}

pub fn run(world: &mut World<'_>, ctx: &Ctx) -> Result<Tally, ConversionError> {
    let mut tally = Tally::default();
    if !ctx.frame_power_armor || !is_legacy_armor_source(&ctx.source_game) || world.source.is_none() {
        return Ok(tally);
    }
    let Some(fallout4) = world.plugin_id("Fallout4.esm") else { return Ok(tally) };
    let vanilla = Vanilla { decoder: Decoder::for_game(&ctx.target_game)?, fallout4 };
    let root = conv_core::legacy_assets::legacy_asset_root(&ctx.source_game);
    let mut rows: Vec<ModelRow> = Vec::new();
    let mut cut = |model: &str, pieces: &[Piece]| {
        if !rows.iter().any(|row| row.model.eq_ignore_ascii_case(model)) {
            rows.push(ModelRow { model: model.to_string(), pieces: pieces.iter().map(|p| p.name).collect() });
        }
    };
    let mut converted = [0; CLASSES.len()];
    let (suits, helmets) = suits(world);
    let classes: Vec<usize> = suits.iter().map(|suit| class_of(world.source_record(suit.body.1).as_ref().and_then(|rec| rec.first(b"DNAM")))).collect();
    let mut helmet_pieces = HashSet::new();
    for (helmet_eid, helmet) in &helmets {
        let Some(model) = biped_model(world, helmet.1, root) else {
            tally.warnings.push(format!("legacy_frame_power_armor:no_model:{helmet_eid}"));
            continue;
        };
        let class = suits.iter().zip(&classes).find(|(suit, _)| suit.helmet.is_some_and(|(raw, _)| raw == helmet.0)).map_or(1, |(_, &class)| class);
        let name = source_name(world, helmet.1).unwrap_or_else(|| helmet_eid.clone());
        let synthetic = synthetic_plugin(world, helmet.1);
        let records = piece(world, &vanilla, synthetic, HELMET, &CLASSES[class], &model, (helmet.0, helmet.0), &name, [helmet_eid.clone(), format!("B21_FramePA_{helmet_eid}_Mod")])?;
        tally.added += 1;
        tally.changed += 1;
        tally.upserts.extend(records);
        helmet_pieces.insert(helmet.0);
        cut(&model, &PIECES[HELMET..]);
    }
    let (mut frames, mut bodies, mut piece_lists) = (HashMap::new(), HashMap::new(), Vec::new());
    for (suit, &class) in suits.iter().zip(&classes) {
        let Some(model) = biped_model(world, suit.body.1, root) else {
            tally.warnings.push(format!("legacy_frame_power_armor:no_model:{}", suit.editor_id));
            continue;
        };
        let helmet = suit.helmet.map(|(raw, _)| raw).filter(|raw| helmet_pieces.contains(raw));
        let (added, set) = frame_set(world, &vanilla, suit, &CLASSES[class], &model, helmet)?;
        frames.insert(suit.body.0, set.frame);
        bodies.insert(suit.body.0, set.body);
        tally.added += added.len() as u32;
        tally.upserts.extend(added);
        piece_lists.push(set.pieces_list);
        converted[class] += 1;
        cut(&model, &PIECES[..HELMET]);
    }
    if let Some(mod_path) = &ctx.mod_path {
        let path = mod_path.join(LEGACY_POWER_ARMOR_MODELS_FILE);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|error| ConversionError::context(format!("create {}: {error}", dir.display()), error))?;
        }
        let json = serde_json::to_vec_pretty(&rows).map_err(|error| ConversionError::InvalidData(error.to_string()))?;
        std::fs::write(&path, json).map_err(|error| ConversionError::context(format!("write {}: {error}", path.display()), error))?;
    }
    let power_armor: HashSet<u32> = frames.keys().copied().chain(helmet_pieces.iter().copied()).collect();
    // Before the suits become lists: an outfit's leaves would run on into the pieces.
    let (dressed, npcs) = wear_frames(world, &frames, &power_armor);
    tally.upserts.extend(dressed);
    let placed_count = place_pieces(world, &bodies)?;
    tally.changed += placed_count as u32;
    let torsos: HashMap<u32, u32> = bodies.iter().map(|(&suit, body)| (suit, body[0])).collect();
    let named = name_torsos(world, &torsos);
    tally.changed += named.len() as u32;
    tally.upserts.extend(named);
    tally.added += (placed_count * (HELMET - 1)) as u32;
    for pieces in piece_lists {
        world.place_in_group(pieces, Vec::new());
        tally.changed += 1;
    }
    let total: u32 = converted.iter().sum();
    if total > 0 {
        let classes: Vec<String> = CLASSES.iter().zip(converted).filter(|(_, n)| *n > 0).map(|(class, n)| format!("{} {n}", class.name)).collect();
        tally.message = Some(format!(
            "{total} legacy power armor suit(s) became frame power armor ({}), each now the list of its pieces, and {} helmet(s) their helmet pieces; {npcs} NPC(s) stand in their frames, {placed_count} placed suit(s) lie there as their pieces",
            classes.join(", "),
            helmet_pieces.len()
        ));
    }
    Ok(tally)
}

/// Each NPC whose outfit gives a converted suit (itself or through a leveled list) stands in that suit's
/// frame (`PFRN`, as FO4's Brotherhood soldiers do), and its outfit loses what gives only power armor: the
/// frame's set dresses it, and the human-sized suit would drop as loot beside the pieces.
///
/// shortcut: an outfit that can give more than one suit takes the first one's frame.
fn wear_frames(world: &World<'_>, frames: &HashMap<u32, u32>, power_armor: &HashSet<u32>) -> (Vec<Rec>, usize) {
    let (mut out, mut npcs, mut outfits) = (Vec::new(), 0, HashSet::new());
    for raw in world.target_form_ids(b"NPC_") {
        let Some(mut npc) = world.target_record(raw) else { continue };
        let Some(outfit_raw) = npc.first(b"DOFT").and_then(|data| u32_at(data, 0)) else { continue };
        let Some(mut outfit) = world.target_record(outfit_raw).filter(|rec| rec.sig == *b"OTFT" && world.is_target_plugin(world.target_key(outfit_raw))) else { continue };
        let items: Vec<u32> = outfit.first(b"INAM").map(|data| data.chunks_exact(4).filter_map(|c| u32_at(c, 0)).collect()).unwrap_or_default();
        let gives: Vec<Vec<u32>> = items.iter().map(|&item| outfit_leaves(world, item)).collect();
        let Some(&frame) = gives.iter().flatten().find_map(|item| frames.get(item)) else { continue };
        npc.subs.retain(|sub| sub.sig != *b"PFRN");
        let at = npc.subs.iter().position(|sub| sub.sig == *b"DOFT").unwrap_or(npc.subs.len());
        npc.subs.insert(at, Sub { sig: *b"PFRN", data: frame.to_le_bytes().to_vec() });
        out.push(npc);
        npcs += 1;
        if outfits.insert(outfit_raw) {
            let kept: Vec<u8> = items.iter().zip(&gives).filter(|(_, gives)| gives.is_empty() || !gives.iter().all(|item| power_armor.contains(item))).flat_map(|(item, _)| item.to_le_bytes()).collect();
            set_first(&mut outfit, b"INAM", kept);
            out.push(outfit);
        }
    }
    (out, npcs)
}

pub(super) fn outfit_leaves(world: &World<'_>, item: u32) -> Vec<u32> {
    let (mut out, mut stack) = (Vec::new(), vec![(item, 0)]);
    while let Some((item, depth)) = stack.pop() {
        match world.target_record(item).filter(|rec| rec.sig == *b"LVLI" && depth < 16) {
            Some(list) => stack.extend(list.subs.iter().filter(|sub| sub.sig == *b"LVLO").filter_map(|sub| u32_at(&sub.data, 4)).map(|entry| (entry, depth + 1))),
            None => out.push(item),
        }
    }
    out
}

/// A placed suit lies there as its body pieces, side by side along its own x, still turned the way it faced,
/// with no pitch or roll. The suit's reference becomes the torso; the other pieces are new references in its
/// cell group, with its ownership, enable parent and links. Returns the suits laid out.
///
/// shortcut: the row is about 200 units wide, so pieces laid on a shelf can fall off when they wake.
fn place_pieces(world: &mut World<'_>, bodies: &HashMap<u32, [u32; HELMET]>) -> Result<usize, ConversionError> {
    let suits: Vec<(Rec, [u32; HELMET])> = world
        .target_form_ids(b"REFR")
        .into_iter()
        .filter_map(|raw| {
            let placed = world.target_record(raw)?;
            let body = *bodies.get(&u32_at(placed.first(b"NAME")?, 0)?)?;
            Some((placed, body))
        })
        .collect();
    for (suit, body) in &suits {
        let group = world.group_path(suit.form_id).to_vec();
        let synthetic = world.intern(&format!("{SYNTHETIC_PLUGIN}:placed:{:08X}", suit.form_id));
        for (index, (piece, &armor)) in PIECES.iter().zip(body).enumerate() {
            let mut laid = suit.clone();
            if index > 0 {
                laid.form_id = allocate(world, synthetic, index as u32, *b"REFR")?;
                laid.subs.retain(|sub| &sub.sig != b"EDID");
            }
            for sub in &mut laid.subs {
                match &sub.sig {
                    b"NAME" => sub.data = armor.to_le_bytes().to_vec(),
                    b"DATA" if sub.data.len() >= 24 => {
                        let at = |offset: usize| f32::from_le_bytes(sub.data[offset..offset + 4].try_into().unwrap_or_default());
                        // The heading turns clockwise seen from above: the reference's own +x lies at (cos, -sin).
                        let yaw = at(20);
                        let (x, y) = (at(0) + piece.laid_at * yaw.cos(), at(4) - piece.laid_at * yaw.sin());
                        sub.data[0..4].copy_from_slice(&x.to_le_bytes());
                        sub.data[4..8].copy_from_slice(&y.to_le_bytes());
                        sub.data[12..20].fill(0);
                    }
                    _ => {}
                }
            }
            world.place_in_group(laid, group.clone());
        }
    }
    Ok(suits.len())
}

const ITEM_CONDITIONS: [u16; 2] = [47, 182];
const CONDITIONED: [&[u8; 4]; 13] = [b"INFO", b"ENCH", b"PERK", b"SPEL", b"MGEF", b"IDLE", b"PACK", b"QUST", b"SCEN", b"TERM", b"MESG", b"COBJ", b"ALCH"];

/// Every condition testing a suit with [`ITEM_CONDITIONS`] and every form list holding one (all are tests:
/// worn armor, repair lists, armor that breaks a perk) names its torso instead.
fn name_torsos(world: &World<'_>, torsos: &HashMap<u32, u32>) -> Vec<Rec> {
    let mut out = Vec::new();
    for record_sig in CONDITIONED.into_iter().chain([b"FLST"]) {
        let tests_a_suit = |sig: &[u8; 4], data: &[u8]| match sig {
            b"CTDA" => data.len() >= 16 && ITEM_CONDITIONS.contains(&u16::from_le_bytes([data[8], data[9]])) && u32_at(data, 12).is_some_and(|item| torsos.contains_key(&item)),
            b"LNAM" => record_sig == b"FLST" && u32_at(data, 0).is_some_and(|item| torsos.contains_key(&item)),
            _ => false,
        };
        for raw in world.target_form_ids(record_sig) {
            if !world.with_target_subrecords(raw, |mut subs| subs.any(|(sig, data)| tests_a_suit(&sig, data))).unwrap_or(false) {
                continue;
            }
            let Some(mut rec) = world.target_record(raw) else { continue };
            for sub in rec.subs.iter_mut().filter(|sub| tests_a_suit(&sub.sig, &sub.data)) {
                let at = if &sub.sig == b"CTDA" { 12 } else { 0 };
                let torso = torsos[&u32_at(&sub.data, at).expect("tested above")];
                sub.data[at..at + 4].copy_from_slice(&torso.to_le_bytes());
            }
            out.push(rec);
        }
    }
    out
}

fn power_armor_slots<K: Copy + Eq>(armor: K, biped: &impl Fn(K) -> Option<(u32, u8)>, template_of: &impl Fn(K) -> Option<K>) -> Option<u32> {
    let (slots, flags) = biped(armor)?;
    let flagged = |key: K| biped(key).is_some_and(|(_, flags)| flags & LEGACY_POWER_ARMOR_FLAG != 0);
    (flags & LEGACY_NON_PLAYABLE_FLAG == 0 && is_power_armor(armor, &flagged, template_of)).then_some(slots)
}

/// A legacy armor this option turns into the list of its body pieces: playable power armor on the upper body.
pub fn is_frame_suit<K: Copy + Eq>(armor: K, biped: &impl Fn(K) -> Option<(u32, u8)>, template_of: &impl Fn(K) -> Option<K>) -> bool {
    power_armor_slots(armor, biped, template_of).is_some_and(|slots| slots & UPPER_BODY != 0)
}

fn suits(world: &World<'_>) -> (Vec<Suit>, Vec<(String, (u32, FormKey))>) {
    let sources = legacy_armor_sources(world);
    let biped = |key: FormKey| world.source_record(key).and_then(|rec| rec.first(b"BMDT").and_then(|data| Some((u32_at(data, 0)?, *data.get(4)?))));
    let template_of = |key: FormKey| world.source_record(key).and_then(|rec| u32_at(rec.first(b"TNAM")?, 0)).filter(|raw| *raw != 0).map(|raw| world.source_key(raw));
    let (mut bodies, mut helmets) = (std::collections::BTreeMap::new(), std::collections::BTreeMap::new());
    for raw in world.target_form_ids(b"ARMO") {
        let Some(&source) = sources.get(&world.target_key(raw)) else { continue };
        let Some(slots) = power_armor_slots(source, &biped, &template_of) else { continue };
        let Some(eid) = world.source_record(source).as_ref().and_then(editor_id) else { continue };
        if slots & UPPER_BODY != 0 {
            bodies.entry(eid).or_insert((raw, source));
        } else if slots & HEAD != 0 {
            helmets.entry(eid).or_insert((raw, source));
        }
    }
    let suits = bodies
        .into_iter()
        .map(|(editor_id, body)| Suit { body, helmet: helmet_for(&editor_id, helmets.keys().map(String::as_str)).map(|helmet| helmets[helmet]), editor_id })
        .collect();
    (suits, helmets.into_iter().collect())
}

/// The helmet named like a suit: with `Helmet` (or `Helm`) taken out of its EditorID, the suit's contains it
/// (`ArmorPowerHelmetOutcast` for `ArmorPowerOutcast`) or ends with what follows their common start
/// (`ArmorPowerT51bHelmet` for `ArmorPowerBrotherhoodOfSteelT51B`). The longest name wins, a contained one on
/// a tie (`ArmorTeslaPower` wears `ArmorTeslaHelmet`, not `ArmorPowerHelmet`).
fn helmet_for<'a>(suit: &str, helmets: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    let suit = suit.to_ascii_lowercase();
    helmets
        .into_iter()
        .filter_map(|helmet| {
            let name = helmet.to_ascii_lowercase();
            let stem = ["helmet", "helm"].iter().map(|word| name.replacen(word, "", 1)).find(|stem| stem.len() < name.len()).filter(|stem| !stem.is_empty())?;
            let common = suit.bytes().zip(stem.bytes()).take_while(|(a, b)| a == b).count();
            let tail = stem.get(common..).unwrap_or_default();
            let contained = suit.contains(&stem);
            (contained || (tail.len() >= 3 && suit.ends_with(tail))).then_some(((stem.len(), contained), helmet))
        })
        .max_by_key(|(rank, _)| *rank)
        .map(|(_, helmet)| helmet)
}

fn biped_model(world: &World<'_>, source: FormKey, root: Option<&str>) -> Option<String> {
    world.source_record(source).and_then(|rec| models(&rec, b"MODL", b"MOD3").rooted(root).male)
}

fn source_name(world: &World<'_>, source: FormKey) -> Option<String> {
    world.source_record(source).and_then(|rec| rec.first(b"FULL").map(zstring)).filter(|n| !n.is_empty())
}

fn synthetic_plugin(world: &mut World<'_>, source: FormKey) -> u32 {
    world.intern(&format!("{SYNTHETIC_PLUGIN}:{}:{:06X}", world.name(source), source.local))
}

fn allocate(world: &mut World<'_>, synthetic: u32, local: u32, sig: [u8; 4]) -> Result<u32, ConversionError> {
    let source = FormKey { plugin: synthetic, local };
    let kind = format!("{}.frame_pa", String::from_utf8_lossy(&sig));
    let key = conv_core::converter_ids::ConverterKey::new(&kind, conv_core::converter_ids::form(world.name(source), local));
    let fk = world.allocate_keyed(source, &key)?;
    world.target_raw(fk).ok_or(ConversionError::InvalidData("frame power armor record outside the target".into()))
}

struct Vanilla {
    decoder: Decoder,
    fallout4: u32,
}

impl Vanilla {
    fn record(&self, world: &World<'_>, local: u32) -> Result<Rec, ConversionError> {
        master_record(world, &self.decoder, FormKey { plugin: self.fallout4, local }).ok_or_else(|| ConversionError::InvalidData(format!("Fallout4.esm {local:06X} missing")))
    }

    fn raw(&self, world: &World<'_>, local: u32) -> Option<u32> {
        world.target_raw(FormKey { plugin: self.fallout4, local })
    }
}

fn name(world: &mut World<'_>, text: &str) -> Vec<u8> {
    match world.strings_mut() {
        Some(strings) => strings.id_for_text(text, Kind::Strings).unwrap_or_else(|| strings.allocate(text, Kind::Strings)).to_le_bytes().to_vec(),
        None => zstring_bytes(text),
    }
}

fn zstring_bytes(text: &str) -> Vec<u8> {
    let mut data = text.as_bytes().to_vec();
    data.push(0);
    data
}

fn set_first(rec: &mut Rec, sig: &[u8; 4], data: Vec<u8>) {
    match rec.subs.iter_mut().find(|sub| &sub.sig == sig) {
        Some(sub) => sub.data = data,
        None => rec.subs.insert(0, Sub { sig: *sig, data }),
    }
}

/// One piece: its armor at the legacy armor's `raw` FormID or a new one, cloned from the class's, and the
/// object mod its templates attach, cloned from the class's base one (`PA_T51_LArm`) to name the model the
/// NIF stage cuts out of `model`. FO4 draws a piece through that mod: worn, its model joins the add-on's bare
/// connect point, and an empty frame draws nothing else (`PowerArmor::SyncFurnitureVisualsToInventory`). An
/// arm's first-person model is the NIF stage's `_1st` beside it, found by the mod's suffix.
#[allow(clippy::too_many_arguments)]
fn piece(world: &mut World<'_>, vanilla: &Vanilla, synthetic: u32, index: usize, class: &Class, model: &str, (legacy, armor_raw): (u32, u32), name: &str, editor_ids: [String; 2]) -> Result<[Rec; 2], ConversionError> {
    let piece = &PIECES[index];
    let swap = (|| {
        let addon = u32_at(world.target_record(legacy)?.first(b"MODL")?, 0)?;
        world.target_record(addon)?.first(b"MO2S").map(<[u8]>::to_vec)
    })();
    let ground = match index {
        HELMET => world.target_record(legacy).and_then(|rec| rec.first(b"MOD2").map(<[u8]>::to_vec)),
        _ => Some(zstring_bytes(&power_armor_ground_model_path(model, piece.name))),
    };
    let ground_swap = swap.clone().filter(|_| index != HELMET);
    let [armor_eid, mod_eid] = editor_ids;

    let mut armor = vanilla.record(world, class.armors[index])?;
    armor.form_id = armor_raw;
    armor.subs.retain(|sub| !dropped_from_armor(&sub.sig));
    if let Some(at) = armor.subs.iter().position(|sub| &sub.sig == b"OBTE") {
        let templates = armor.subs.split_off(at);
        armor.subs.extend(templates.into_iter().filter(|sub| &sub.sig != b"FULL"));
    }
    let base = base_mod(world, vanilla, &armor).ok_or_else(|| ConversionError::InvalidData(format!("Fallout4.esm {:06X}: no object template attaches a model", class.armors[index])))?;
    let mod_raw = allocate(world, synthetic, 11 + index as u32, *b"OMOD")?;
    let mut object_mod = master_record(world, &vanilla.decoder, world.target_key(base)).ok_or_else(|| ConversionError::InvalidData(format!("object mod {base:08X} missing")))?;
    object_mod.form_id = mod_raw;
    object_mod.subs.retain(|sub| !matches!(&sub.sig, b"DESC" | b"MODT" | b"MODC" | b"MODS" | b"MODF"));
    set_first(&mut object_mod, b"MODL", zstring_bytes(&power_armor_model_path(model, piece.name)));
    if let (Some(data), Some(at)) = (swap, object_mod.subs.iter().position(|sub| &sub.sig == b"MODL")) {
        object_mod.subs.insert(at + 1, Sub { sig: *b"MODS", data });
    }
    for sub in armor.subs.iter_mut().filter(|sub| &sub.sig == b"OBTS") {
        if let Some(mut template) = Obts::parse(&sub.data, ()) {
            template.includes.iter_mut().filter(|include| include.omod == base).for_each(|include| include.omod = mod_raw);
            sub.data = template.encode();
        }
    }
    let label = self::name(world, name);
    set_first(&mut object_mod, b"FULL", label.clone());
    set_first(&mut object_mod, b"EDID", zstring_bytes(&mod_eid));
    set_first(&mut armor, b"FULL", label);
    match ground {
        Some(ground) => set_first(&mut armor, b"MOD2", ground),
        None => armor.subs.retain(|sub| &sub.sig != b"MOD2"),
    }
    if let (Some(data), Some(at)) = (ground_swap, armor.subs.iter().position(|sub| &sub.sig == b"MOD2")) {
        armor.subs.insert(at + 1, Sub { sig: *b"MO2S", data });
    }
    set_first(&mut armor, b"EDID", zstring_bytes(&armor_eid));
    if (index == 0 || index == HELMET) && let Some(scripts) = world.target_record(legacy).and_then(|rec| rec.first(b"VMAD").map(<[u8]>::to_vec)) {
        let at = armor.subs.iter().position(|sub| &sub.sig == b"EDID").map_or(0, |edid| edid + 1);
        armor.subs.insert(at, Sub { sig: *b"VMAD", data: scripts });
    }
    Ok([world.encode_target_record(object_mod)?, world.encode_target_record(armor)?])
}

/// The object mod `armor`'s templates attach that carries a model: the piece's look (`PA_T51_LArm`).
fn base_mod(world: &World<'_>, vanilla: &Vanilla, armor: &Rec) -> Option<u32> {
    armor
        .subs
        .iter()
        .filter(|sub| &sub.sig == b"OBTS")
        .filter_map(|sub| Obts::parse(&sub.data, ()))
        .flat_map(|template| template.includes)
        .map(|include| include.omod)
        .find(|&omod| master_record(world, &vanilla.decoder, world.target_key(omod)).is_some_and(|rec| rec.first(b"MODL").is_some()))
}

fn set_list(world: &mut World<'_>, vanilla: &Vanilla, class: &Class, pieces: &[(u32, u32)], form_id: u32, editor_id: &str) -> Result<Rec, ConversionError> {
    let mut set = vanilla.record(world, class.set_list)?;
    set.form_id = form_id;
    set.subs.retain(|sub| &sub.sig != b"LLKC");
    let swaps: Vec<(u32, u32)> = pieces.iter().filter_map(|&(local, ours)| Some((vanilla.raw(world, local)?, ours))).collect();
    let ours = |item: u32| swaps.iter().find(|(v, _)| *v == item).map(|(_, ours)| *ours);
    set.subs.retain(|sub| &sub.sig != b"LVLO" || u32_at(&sub.data, 4).and_then(ours).is_some());
    for sub in set.subs.iter_mut().filter(|sub| &sub.sig == b"LVLO") {
        let item = ours(u32_at(&sub.data, 4).unwrap_or(0)).unwrap_or(0);
        sub.data[4..8].copy_from_slice(&item.to_le_bytes());
    }
    let rank = |sub: &Sub| pieces.iter().position(|&(_, ours)| u32_at(&sub.data, 4) == Some(ours));
    let mut entries: Vec<Sub> = set.subs.iter().filter(|sub| &sub.sig == b"LVLO").cloned().collect();
    entries.sort_by_key(rank);
    let mut entries = entries.into_iter();
    for sub in set.subs.iter_mut().filter(|sub| &sub.sig == b"LVLO") {
        *sub = entries.next().expect("as many entries as LVLO rows");
    }
    let count = set.subs.iter().filter(|sub| &sub.sig == b"LVLO").count() as u8;
    set_first(&mut set, b"LLCT", vec![count]);
    set_first(&mut set, b"EDID", zstring_bytes(editor_id));
    world.encode_target_record(set)
}

struct FrameSet {
    frame: u32,
    pieces_list: Rec,
    body: [u32; HELMET],
}

fn frame_set(world: &mut World<'_>, vanilla: &Vanilla, suit: &Suit, class: &Class, model: &str, helmet: Option<u32>) -> Result<(Vec<Rec>, FrameSet), ConversionError> {
    let synthetic = synthetic_plugin(world, suit.body.1);
    let suit_name = source_name(world, suit.body.1).unwrap_or_else(|| suit.editor_id.clone());
    let prefix = format!("B21_FramePA_{}", suit.editor_id);
    let mut out = Vec::new();
    let mut body = Vec::new();
    for (index, piece) in PIECES[..HELMET].iter().enumerate() {
        let armor_raw = allocate(world, synthetic, 1 + index as u32, *b"ARMO")?;
        let eid = format!("{prefix}_{}", piece.label.replace(' ', ""));
        let name = format!("{suit_name} {}", piece.label);
        out.extend(self::piece(world, vanilla, synthetic, index, class, model, (suit.body.0, armor_raw), &name, [eid.clone(), format!("{eid}_Mod")])?);
        body.push((class.armors[index], armor_raw));
    }
    let body_pieces: [u32; HELMET] = std::array::from_fn(|index| body[index].1);
    let set_raw = allocate(world, synthetic, 20, *b"LVLI")?;
    let set = [body.as_slice(), &helmet.map(|raw| (class.armors[HELMET], raw)).into_iter().collect::<Vec<_>>()].concat();
    out.push(set_list(world, vanilla, class, &set, set_raw, &format!("{prefix}_Set"))?);
    let pieces = set_list(world, vanilla, class, &body, suit.body.0, &suit.editor_id)?;

    let frame_raw = allocate(world, synthetic, 21, *b"FURN")?;
    let mut frame = vanilla.record(world, class.furniture)?;
    frame.form_id = frame_raw;
    let vanilla_set = vanilla.raw(world, class.set_list);
    for sub in frame.subs.iter_mut().filter(|sub| &sub.sig == b"CNTO") {
        if u32_at(&sub.data, 0).is_some_and(|item| Some(item) == vanilla_set) {
            sub.data[0..4].copy_from_slice(&set_raw.to_le_bytes());
        }
    }
    let frame_name = name(world, &suit_name);
    set_first(&mut frame, b"FULL", frame_name);
    let enter = name(world, "Enter");
    set_first(&mut frame, b"ATTX", enter);
    set_first(&mut frame, b"EDID", zstring_bytes(&format!("{prefix}_Frame")));
    out.push(world.encode_target_record(frame)?);
    Ok((out, FrameSet { frame: frame_raw, pieces_list: pieces, body: body_pieces }))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Passthrough;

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
    fn the_t51b_becomes_pieces_a_set_and_a_frame() {
        use crate::npc_creature::test_plugin::{plugin, rec, sub};
        let zs = |s: &str| zstring_bytes(s);
        let id = |raw: u32| raw.to_le_bytes().to_vec();
        let lvlo = |item: u32| [1u16.to_le_bytes().as_slice(), &[0, 0], &item.to_le_bytes(), &1u16.to_le_bytes(), &[0, 0]].concat();
        const ADDONS: [u32; 6] = [0x140C41, 0x140C3E, 0x140C46, 0x18E8C3, 0x18E8C4, 0x140C48];
        const NULL_PAINT: u32 = 0x077D3B;
        let base_mod = |class: usize, piece: usize| 0x170000 + 0x10 * class as u32 + piece as u32;
        let template = |omods: &[u32]| {
            let include = |omod: u32| conv_codecs::obts::Include { omod, attach_point_index: 0, optional: 0, dont_use_all: 1 };
            Obts { level_min: 0, unknown1: 0, level_max: 0, unknown2: 0, parent_combination_index: -1, default: 1, keywords: vec![0x197DEE], min_level_for_ranks: 0, alt_levels_per_tier: 0, includes: omods.iter().map(|&o| include(o)).collect(), properties: vec![] }.encode()
        };
        let mut templates = vec![rec(b"OMOD", NULL_PAINT, vec![sub(b"EDID", zs("PA_Material_Null")), sub(b"DATA", vec![0; 4])])];
        for (index, class) in CLASSES.iter().enumerate() {
            for (piece, &armor) in class.armors.iter().enumerate() {
                templates.push(rec(b"OMOD", base_mod(index, piece), vec![
                    sub(b"EDID", zs("PA_T51_LArm")), sub(b"FULL", zs("Standard Lining")), sub(b"DESC", id(9)), sub(b"MODL", zs(r"Actors\PowerArmor\CharacterAssets\Mods\PA_T51_LArm.nif")), sub(b"MODT", vec![0; 12]), sub(b"DATA", vec![1; 4]),
                ]));
                templates.push(rec(b"ARMO", armor, vec![
                    sub(b"EDID", zs("Armor_Power")), sub(b"FULL", zs(class.name)), sub(b"MOD2", zs(r"Actors\PowerArmor\CharacterAssets\Mods\GO_Body.nif")), sub(b"MO2T", vec![0; 12]),
                    sub(b"BOD2", vec![0; 4]), sub(b"RNAM", id(0x013746)), sub(b"KSIZ", id(1)), sub(b"KWDA", id(0x04D8A1)), sub(b"DESC", id(7)), sub(b"INRD", id(0x188160)),
                    sub(b"INDX", vec![0; 2]), sub(b"MODL", id(ADDONS[piece])), sub(b"DATA", vec![index as u8; 12]), sub(b"APPR", id(0x055F8C)), sub(b"OBTE", id(1)),
                    sub(b"OBTS", template(&[base_mod(index, piece), NULL_PAINT])), sub(b"FULL", zs("Default")), sub(b"STOP", vec![]),
                ]));
            }
            templates.push(rec(b"LVLI", class.set_list, [vec![sub(b"EDID", zs("LL_Armor_Power_Set_A")), sub(b"LVLF", vec![4]), sub(b"LLCT", vec![6])], class.armors.iter().map(|&a| sub(b"LVLO", lvlo(a))).collect(), vec![sub(b"LLKC", vec![0; 8])]].concat()));
            templates.push(rec(b"FURN", class.furniture, vec![sub(b"EDID", zs("PowerArmorFurniture")), sub(b"FULL", zs("Power Armor")), sub(b"ATTX", zs("Enter")), sub(b"CNTO", [id(0x075FE4), id(1)].concat()), sub(b"CNTO", [id(class.set_list), id(1)].concat())]));
        }
        let fallout4 = plugin("Fallout4.esm", &[], &templates);
        let ctda = |function: u16, item: u32| [[0u8; 8].as_slice(), &function.to_le_bytes(), &[0, 0], &item.to_le_bytes(), &[0; 16]].concat();
        let bmdt = |biped: u32, flags: u8| [biped.to_le_bytes().as_slice(), &[flags, 0, 0, 0]].concat();
        let dt = |threshold: f32| [[0; 4].as_slice(), &threshold.to_le_bytes(), &[0; 4]].concat();
        let source = plugin("FalloutNV.esm", &[], &[
            rec(b"ARMO", 0xA6F77, vec![sub(b"EDID", zs("ArmorPowerT51b")), sub(b"FULL", zs("T-51b Power Armor")), sub(b"BMDT", bmdt(4, 0x20)), sub(b"MODL", zs(r"Armor\T-51bPowerArmor\Outfit.NIF")), sub(b"DNAM", dt(25.0))]),
            rec(b"ARMO", 0xA6F78, vec![sub(b"EDID", zs("ArmorPowerT51bHelmet")), sub(b"FULL", zs("T-51b Power Helmet")), sub(b"BMDT", bmdt(1, 0x20)), sub(b"MODL", zs(r"Armor\T-51bPowerArmor\Helmet.NIF"))]),
            rec(b"ARMO", 0xA6F79, vec![sub(b"EDID", zs("ArmorLeather")), sub(b"BMDT", bmdt(4, 0)), sub(b"MODL", zs(r"Armor\Leather\Outfit.NIF"))]),
            rec(b"ARMO", 0xEE68D, vec![sub(b"EDID", zs("ArmorPowerBrotherhoodOfSteelT51B")), sub(b"FULL", zs("Brotherhood T-51b Power Armor")), sub(b"BMDT", bmdt(4, 0xA0)), sub(b"MODL", zs(r"Armor\T-51bPowArmVar\T-51bPowArmVar.NIF")), sub(b"DNAM", dt(25.0))]),
            rec(b"ARMO", 0x25083, vec![sub(b"EDID", zs("ArmorPowerUnplayable")), sub(b"BMDT", bmdt(4, 0xE0)), sub(b"MODL", zs(r"Armor\PowerArmor\Outfit.NIF"))]),
            rec(b"ARMO", 0xA7E1B, vec![sub(b"EDID", zs("ArmorPowerRemnants")), sub(b"FULL", zs("Remnants Power Armor")), sub(b"BMDT", bmdt(4, 0xA0)), sub(b"MODL", zs(r"Armor\AdvancedPowerArmor\ADPowerArmor.NIF")), sub(b"DNAM", dt(28.0))]),
        ]);
        let target = plugin("Out.esm", &["Fallout4.esm"], &[
            rec(b"ARMO", 0x010A6F77, vec![sub(b"EDID", zs("ArmorPowerT51b")), sub(b"VMAD", vec![6, 0, 2, 0, 0, 0]), sub(b"MOD2", zs(r"fnv\Armor\T-51bPowerArmor\Outfit_go.NIF"))]),
            rec(b"ARMO", 0x010A6F78, vec![sub(b"EDID", zs("ArmorPowerT51bHelmet")), sub(b"VMAD", vec![6, 0, 2, 0, 0, 1]), sub(b"MOD2", zs(r"fnv\Armor\T-51bPowerArmor\Helmet_go.NIF")), sub(b"INDX", vec![0; 2]), sub(b"MODL", id(0x01000900))]),
            rec(b"ARMA", 0x01000900, vec![sub(b"EDID", zs("ArmorPowerT51bHelmetAA")), sub(b"MOD2", zs(r"fnv\Armor\T-51bPowerArmor\Helmet.NIF")), sub(b"MO2S", id(0x01000901))]),
            rec(b"ARMO", 0x010A6F79, vec![sub(b"EDID", zs("ArmorLeather"))]),
            rec(b"ARMO", 0x010EE68D, vec![sub(b"EDID", zs("ArmorPowerBrotherhoodOfSteelT51B"))]),
            rec(b"ARMO", 0x01025083, vec![sub(b"EDID", zs("ArmorPowerUnplayable"))]),
            rec(b"ARMO", 0x010A7E1B, vec![sub(b"EDID", zs("ArmorPowerRemnants"))]),
            rec(b"LVLI", 0x01000A02, vec![sub(b"EDID", zs("HVArmorBoSHelmets")), sub(b"LVLO", lvlo(0x010A6F78))]),
            rec(b"OTFT", 0x01000A01, vec![sub(b"EDID", zs("Out_OTFT_0E27E2")), sub(b"INAM", [0x010A6F77u32, 0x01000A02, 0x010A6F79].iter().flat_map(|r| r.to_le_bytes()).collect::<Vec<u8>>())]),
            rec(b"NPC_", 0x01000A00, vec![sub(b"EDID", zs("HVBrotherhoodOfSteelPaladinCM")), sub(b"DOFT", id(0x01000A01)), sub(b"DPLT", id(0))]),
            rec(b"OTFT", 0x01000A04, vec![sub(b"EDID", zs("Out_OTFT_000A04")), sub(b"INAM", id(0x010A6F79))]),
            rec(b"NPC_", 0x01000A03, vec![sub(b"EDID", zs("Settler")), sub(b"DOFT", id(0x01000A04))]),
            rec(b"REFR", 0x01000A05, vec![sub(b"NAME", id(0x010A6F77)), sub(b"DATA", [1.0f32, 2.0, 3.0, 1.5, 0.25, 0.75].iter().flat_map(|f| f.to_le_bytes()).collect::<Vec<u8>>())]),
            rec(b"REFR", 0x01000A06, vec![sub(b"NAME", id(0x010A6F79)), sub(b"DATA", vec![0; 24])]),
            rec(b"INFO", 0x01000A07, vec![sub(b"CTDA", ctda(182, 0x010A6F77)), sub(b"CTDA", ctda(47, 0x010A6F79))]),
            rec(b"FLST", 0x01000A08, vec![sub(b"EDID", zs("RepairPowerArmor")), sub(b"LNAM", id(0x010A6F77)), sub(b"LNAM", id(0x010A6F79))]),
        ]);
        let map = [0xA6F77, 0xA6F78, 0xA6F79, 0xEE68D, 0x25083, 0xA7E1B].map(|id| (("FalloutNV.esm".to_string(), id), ("Out.esm".to_string(), id))).to_vec();
        let mut host = Passthrough;
        let mut world = World::new(target, vec![std::sync::Arc::new(fallout4)], Some(std::sync::Arc::new(source)))
            .with_mapper(&conv_core::mapper::MapperTable { map, ..Default::default() })
            .with_host(&mut host);
        let dir = tempfile::tempdir().unwrap();
        let ctx = Ctx { source_game: "fnv".into(), target_game: "fo4".into(), whole_plugin: true, mod_path: Some(dir.path().to_path_buf()), frame_power_armor: true, ..Ctx::default() };
        let tally = run(&mut world, &ctx).unwrap();

        let by_eid = |eid: &str| tally.upserts.iter().find(|r| editor_id(r).as_deref() == Some(eid)).unwrap_or_else(|| panic!("{eid}"));
        let by_eid_or_id = |raw: u32| tally.upserts.iter().find(|r| r.form_id == raw).unwrap_or_else(|| panic!("{raw:08X}"));
        let text = |r: &Rec, sig: &[u8; 4]| r.first(sig).map(zstring);
        let torso = by_eid("B21_FramePA_ArmorPowerT51b_Torso");
        assert_eq!(
            torso.subs.iter().map(|s| s.sig).collect::<Vec<_>>(),
            [*b"EDID", *b"VMAD", *b"FULL", *b"MOD2", *b"BOD2", *b"RNAM", *b"KSIZ", *b"KWDA", *b"INDX", *b"MODL", *b"DATA", *b"APPR", *b"OBTE", *b"OBTS", *b"STOP"],
            "the T-51's slots and templates and the suit's scripts; no naming, description or template names"
        );
        assert_eq!(torso.first(b"VMAD"), Some(&[6u8, 0, 2, 0, 0, 0][..]));
        assert!(by_eid("B21_FramePA_ArmorPowerT51b_LeftArm").first(b"VMAD").is_none(), "only the torso stands for the suit");
        assert_eq!((torso.first(b"DATA"), torso.first(b"MODL")), (Some(&[1u8; 12][..]), Some(&id(ADDONS[0])[..])), "the T-51's stats and add-on");
        assert_eq!(
            (text(torso, b"FULL"), text(torso, b"MOD2")),
            (Some("T-51b Power Armor Torso".into()), Some(r"fnv\Armor\T-51bPowerArmor\Outfit_pa_torso_go.nif".into())),
            "its own ground model, not the whole suit's"
        );
        let includes = |armor: &Rec| Obts::parse(armor.first(b"OBTS").unwrap(), ()).unwrap().includes.iter().map(|i| i.omod).collect::<Vec<_>>();
        let mod_of = |armor: &Rec| tally.upserts.iter().find(|r| r.form_id == includes(armor)[0]).unwrap();
        let object_mod = mod_of(torso);
        assert_eq!(includes(torso)[1], NULL_PAINT, "the template's other mods stay");
        assert_eq!(
            (editor_id(object_mod).as_deref(), text(object_mod, b"MODL").as_deref(), text(object_mod, b"FULL").as_deref()),
            (Some("B21_FramePA_ArmorPowerT51b_Torso_Mod"), Some(r"fnv\Armor\T-51bPowerArmor\Outfit_pa_torso.nif"), Some("T-51b Power Armor Torso")),
            "the base mod names the cut model: an empty frame draws only the mods"
        );
        assert!(object_mod.first(b"MODT").is_none() && object_mod.first(b"DESC").is_none() && object_mod.first(b"DATA") == Some(&[1u8; 4][..]), "keeps its attach point and lining");
        let arm = mod_of(by_eid("B21_FramePA_ArmorPowerT51b_LeftArm"));
        assert_eq!(text(arm, b"MODL").as_deref(), Some(r"fnv\Armor\T-51bPowerArmor\Outfit_pa_larm.nif"), "its `_1st` model is found by the mod's suffix");
        let helmet = by_eid("ArmorPowerT51bHelmet");
        assert_eq!((helmet.form_id, text(helmet, b"FULL"), text(helmet, b"MOD2")), (0x010A6F78, Some("T-51b Power Helmet".into()), Some(r"fnv\Armor\T-51bPowerArmor\Helmet_go.NIF".into())), "the helmet is its piece in place");
        assert_eq!(helmet.first(b"DATA"), Some(&[1u8; 12][..]), "with the T-51's stats");
        assert_eq!(helmet.first(b"VMAD"), Some(&[6u8, 0, 2, 0, 0, 1][..]), "and its own scripts");
        assert_eq!(helmet.first(b"MODL"), Some(&id(ADDONS[HELMET])[..]));
        let helmet_mod = mod_of(helmet);
        assert_eq!((editor_id(helmet_mod).as_deref(), text(helmet_mod, b"MODL").as_deref()), (Some("B21_FramePA_ArmorPowerT51bHelmet_Mod"), Some(r"fnv\Armor\T-51bPowerArmor\Helmet_pa_helmet.nif")));
        assert_eq!(helmet_mod.first(b"MODS"), Some(&id(0x01000901)[..]), "the helmet's alternate textures carry over");
        assert!(object_mod.first(b"MODS").is_none());

        let set = by_eid("B21_FramePA_ArmorPowerT51b_Set");
        let items: Vec<u32> = set.subs.iter().filter(|s| &s.sig == b"LVLO").filter_map(|s| u32_at(&s.data, 4)).collect();
        let body: Vec<u32> = PIECES[..HELMET].iter().map(|p| by_eid(&format!("B21_FramePA_ArmorPowerT51b_{}", p.label.replace(' ', ""))).form_id).collect();
        let sorted = |mut items: Vec<u32>| { items.sort_unstable(); items };
        assert_eq!((sorted(items), set.first(b"LLCT"), set.first(b"LLKC")), (sorted([body.clone(), vec![0x010A6F78]].concat()), Some(&[6u8][..]), None));
        let bos_set = by_eid("B21_FramePA_ArmorPowerBrotherhoodOfSteelT51B_Set");
        assert!(bos_set.subs.iter().any(|s| &s.sig == b"LVLO" && u32_at(&s.data, 4) == Some(0x010A6F78)), "the Brotherhood suit wears the T-51b helmet");
        let suit = world.target_record(0x010A6F77).unwrap();
        let listed: Vec<u32> = suit.subs.iter().filter(|s| &s.sig == b"LVLO").filter_map(|s| u32_at(&s.data, 4)).collect();
        assert_eq!((&suit.sig, editor_id(&suit).as_deref(), sorted(listed.clone()), suit.first(b"LLCT")), (b"LVLI", Some("ArmorPowerT51b"), sorted(body.clone()), Some(&[5u8][..])), "the suit is now the list of its body pieces");
        assert_eq!(listed[0], torso.form_id, "torso first, where the converted scripts look");
        assert!(suit.first(b"VMAD").is_none());
        let condition = |index: usize| u32_at(&by_eid_or_id(0x01000A07).subs[index].data, 12);
        assert_eq!((condition(0), condition(1)), (Some(torso.form_id), Some(0x010A6F79)), "a condition testing the suit tests its torso; leather stays");
        let repair: Vec<u32> = by_eid("RepairPowerArmor").subs.iter().filter(|s| &s.sig == b"LNAM").filter_map(|s| u32_at(&s.data, 0)).collect();
        assert_eq!(repair, [torso.form_id, 0x010A6F79]);
        assert!(!world.target_form_ids(b"ARMO").contains(&0x010A6F77) && world.target_form_ids(b"LVLI").contains(&0x010A6F77));
        assert!(world.group_path(0x010A6F77).is_empty(), "moved with no group path: the write-back puts it in the LVLI top group");
        let frame = by_eid("B21_FramePA_ArmorPowerT51b_Frame");
        let held: Vec<u32> = frame.subs.iter().filter(|s| &s.sig == b"CNTO").filter_map(|s| u32_at(&s.data, 0)).collect();
        assert_eq!((held, text(frame, b"FULL")), (vec![0x075FE4, set.form_id], Some("T-51b Power Armor".into())));

        let remnants = by_eid("B21_FramePA_ArmorPowerRemnants_Torso");
        assert_eq!(remnants.first(b"DATA"), Some(&[2u8; 12][..]), "the Remnants suit takes the T-60's stats");
        let set = by_eid("B21_FramePA_ArmorPowerRemnants_Set");
        assert_eq!(set.subs.iter().filter(|s| &s.sig == b"LVLO").count(), 5, "its T-60 set list holds its five pieces (no helmet)");
        let frame = by_eid("B21_FramePA_ArmorPowerRemnants_Frame");
        assert_eq!(frame.subs.iter().filter(|s| &s.sig == b"CNTO").filter_map(|s| u32_at(&s.data, 0)).collect::<Vec<_>>(), [0x075FE4, set.form_id]);
        assert_eq!(tally.added, 41, "per suit 5 pieces, their mods, the set and the frame, the helmet's mod, and 4 pieces laid beside a placed suit's torso; leather and the NPC-only suit untouched");
        assert!(!tally.upserts.iter().any(|r| editor_id(r).is_some_and(|eid| eid.contains("Unplayable"))));

        let t51b_frame = by_eid("B21_FramePA_ArmorPowerT51b_Frame").form_id;
        let paladin = by_eid("HVBrotherhoodOfSteelPaladinCM");
        assert_eq!(paladin.subs.iter().map(|s| s.sig).collect::<Vec<_>>(), [*b"EDID", *b"PFRN", *b"DOFT", *b"DPLT"]);
        assert_eq!(paladin.first(b"PFRN"), Some(&id(t51b_frame)[..]), "the paladin stands in the T-51b's frame");
        assert_eq!(by_eid("Out_OTFT_0E27E2").first(b"INAM"), Some(&id(0x010A6F79)[..]), "the suit and the helmet list leave the outfit; the leather stays");
        let suit_group = world.group_path(0x01000A05).to_vec();
        for (piece, eid) in PIECES[..HELMET].iter().zip(["Torso", "LeftArm", "RightArm", "LeftLeg", "RightLeg"]) {
            let armor = by_eid(&format!("B21_FramePA_ArmorPowerT51b_{eid}")).form_id;
            let laid: Vec<u32> = world.target_form_ids(b"REFR").into_iter().filter(|&r| world.target_record(r).unwrap().first(b"NAME") == Some(&id(armor)[..])).collect();
            assert_eq!(laid.len(), 1, "{eid}");
            assert_eq!(world.group_path(laid[0]), suit_group.as_slice(), "{eid} lies in the suit's cell group");
            let data: Vec<f32> = world.target_record(laid[0]).unwrap().first(b"DATA").unwrap().chunks_exact(4).map(|c| f32::from_le_bytes(c.try_into().unwrap())).collect();
            let at = [1.0 + piece.laid_at * 0.75f32.cos(), 2.0 - piece.laid_at * 0.75f32.sin()];
            assert!((data[0] - at[0]).abs() < 1e-4 && (data[1] - at[1]).abs() < 1e-4 && data[2..] == [3.0, 0.0, 0.0, 0.75], "{eid} lies beside the torso along the suit's own x, still turned: {data:?}");
        }
        assert_eq!(world.target_record(0x01000A05).unwrap().first(b"NAME"), Some(&id(by_eid("B21_FramePA_ArmorPowerT51b_Torso").form_id)[..]), "the suit's own reference is the torso");
        for untouched in ["Settler", "Out_OTFT_000A04"] {
            assert!(!tally.upserts.iter().any(|r| editor_id(r).as_deref() == Some(untouched)), "{untouched}");
        }
        assert!(!tally.upserts.iter().any(|r| r.form_id == 0x01000A06), "placed leather stays");
        assert_eq!(tally.upserts.len(), 42, "plus the helmet, the paladin and its outfit, the condition and the repair list");
        assert_eq!(tally.message.as_deref(), Some("3 legacy power armor suit(s) became frame power armor (T-51 2, T-60 1), each now the list of its pieces, and 1 helmet(s) their helmet pieces; 1 NPC(s) stand in their frames, 1 placed suit(s) lie there as their pieces"));

        let rows: Vec<serde_json::Value> = serde_json::from_slice(&std::fs::read(dir.path().join(LEGACY_POWER_ARMOR_MODELS_FILE)).unwrap()).unwrap();
        assert_eq!(rows, serde_json::json!([
            { "model": r"fnv\Armor\T-51bPowerArmor\Helmet.NIF", "pieces": ["helmet"] },
            { "model": r"fnv\Armor\T-51bPowArmVar\T-51bPowArmVar.NIF", "pieces": ["torso", "larm", "rarm", "lleg", "rleg"] },
            { "model": r"fnv\Armor\AdvancedPowerArmor\ADPowerArmor.NIF", "pieces": ["torso", "larm", "rarm", "lleg", "rleg"] },
            { "model": r"fnv\Armor\T-51bPowerArmor\Outfit.NIF", "pieces": ["torso", "larm", "rarm", "lleg", "rleg"] },
        ]).as_array().unwrap().clone(), "the shared helmet is cut once");

        let off = Ctx { frame_power_armor: false, ..ctx };
        assert!(run(&mut world, &off).unwrap().upserts.is_empty(), "the option is off by default");
    }

    #[test]
    fn a_suit_finds_its_helmet_by_editor_id() {
        let fnv = [
            "ArmorPowerT45dHelmet", "ArmorPowerT51bHelmet", "ArmorPowerNCRHelmet", "ArmorPowerRemnantsHelmet", "ArmorRemnantsTeslaHelm", "ArmorGannonTeslaHelmet",
            "ArmorEnclaveHelmet", "ArmorUniqueEnclaveHelmet", "ArmorTeslaHelmet", "HVBrokenArmorPowerHelmet",
        ];
        for (suit, helmet) in [
            ("ArmorPowerT45d", Some("ArmorPowerT45dHelmet")),
            ("ArmorPowerT51b", Some("ArmorPowerT51bHelmet")),
            ("ArmorPowerBrotherhoodOfSteelT51B", Some("ArmorPowerT51bHelmet")),
            ("ArmorPowerBrotherhoodOfSteelT45D", Some("ArmorPowerT45dHelmet")),
            ("ArmorPowerNCRSalvaged", Some("ArmorPowerNCRHelmet")),
            ("NVDLC04ArmorPowerNCRScorched", Some("ArmorPowerNCRHelmet")),
            ("ArmorPowerRemnants", Some("ArmorPowerRemnantsHelmet")),
            ("ArmorRemnantsTesla", Some("ArmorRemnantsTeslaHelm")),
            ("ArmorGannonTesla", Some("ArmorGannonTeslaHelmet")),
            ("ArmorEnclave", Some("ArmorEnclaveHelmet")),
            ("ArmorUniqueEnclave", Some("ArmorUniqueEnclaveHelmet")),
            ("ArmorTeslaPower", Some("ArmorTeslaHelmet")),
            ("MS14PowerArmorMorphine", None),
        ] {
            assert_eq!(helmet_for(suit, fnv), helmet, "FNV {suit}");
        }
        let fo3 = [
            "ArmorPowerHelmet", "ArmorPowerT51bHelmet", "ArmorPowerHelmetBrotherhoodOfSteel", "ArmorPowerHelmetOutcast", "ArmorEnclaveHelmet",
            "DLC03ArmorEnclaveHelmet", "ArmorUniqueEnclaveHelmet", "ArmorTeslaHelmet", "ArmorUniqueTeslaHelmet", "DLC02ArmorPowerT51bHelmet",
            "DLC02ArmorPowerT51bHelmetWasteland",
        ];
        for (suit, helmet) in [
            ("ArmorPower", Some("ArmorPowerHelmet")),
            ("ArmorPowerT51b", Some("ArmorPowerT51bHelmet")),
            ("ArmorPowerBrotherhoodOfSteel", Some("ArmorPowerHelmetBrotherhoodOfSteel")),
            ("ArmorPowerLyons", Some("ArmorPowerHelmet")),
            ("ArmorPowerOutcast", Some("ArmorPowerHelmetOutcast")),
            ("ArmorEnclave", Some("ArmorEnclaveHelmet")),
            ("DLC03ArmorEnclave", Some("DLC03ArmorEnclaveHelmet")),
            ("ArmorUniqueEnclave", Some("ArmorUniqueEnclaveHelmet")),
            ("ArmorTeslaPower", Some("ArmorTeslaHelmet")),
            ("DLC03ArmorTeslaPowerShock", Some("ArmorTeslaHelmet")),
            ("ArmorUniqueTeslaPower", Some("ArmorUniqueTeslaHelmet")),
            ("DLC02ArmorPowerT51b", Some("DLC02ArmorPowerT51bHelmet")),
            ("DLC02ArmorPowerT51bWasteland", Some("DLC02ArmorPowerT51bHelmetWasteland")),
            ("MS14PowerArmorMorphine", None),
        ] {
            assert_eq!(helmet_for(suit, fo3), helmet, "FO3 {suit}");
        }
        assert_eq!(helmet_for("ArmorPowerTesla", ["ArmorPowerHelmet", "ArmorTeslaHelmet"]), Some("ArmorPowerHelmet"), "a contained name wins a tie");
    }

    #[test]
    fn a_suit_wears_the_class_its_rating_earns() {
        let fnv = |dt: f32| class_of(Some(&[[0; 4].as_slice(), &dt.to_le_bytes(), &[0; 4]].concat()));
        let fo3 = |ar: u16| class_of(Some(&[ar.to_le_bytes().as_slice(), &[0, 0]].concat()));
        let name = |index: usize| CLASSES[index].name;
        for (suit, dt, class) in [
            ("NCR Salvaged", 20.0, "T-45"), ("Tesla", 20.0, "T-45"), ("T-45d", 22.0, "T-45"), ("Scorched Sierra", 24.0, "T-51"), ("T-51b", 25.0, "T-51"),
            ("Remnants Tesla", 25.0, "T-51"), ("Gannon Tesla", 26.0, "T-60"), ("Remnants", 28.0, "T-60"), ("Enclave", 32.0, "X-01"),
        ] {
            assert_eq!(name(fnv(dt)), class, "FNV {suit}");
        }
        for (suit, ar, class) in [("Tribal", 3500, "T-45"), ("T-45d", 4000, "T-45"), ("Enclave", 4000, "T-45"), ("Tesla", 4300, "T-51"), ("Winterized T-51b", 4500, "T-51"), ("Hellfire", 5000, "T-51")] {
            assert_eq!(name(fo3(ar)), class, "FO3 {suit}");
        }
        assert_eq!(name(class_of(None)), "T-51");
    }
}
