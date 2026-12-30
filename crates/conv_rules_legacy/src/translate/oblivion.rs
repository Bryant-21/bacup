use conv_translate::default::Kind;
use conv_translate::driver::{Cand, Hooks};
use conv_translate::maps::layouts::{SourceFamily, normalize_efsh};
use conv_translate::site::SiteKind;
use conv_translate::world::{Outcome, Warning, World};

use super::fields::{Entry, edit};

pub mod terrain;
pub mod placed_sounds;
pub mod items;
pub mod weapons;
pub mod actors;
pub(crate) mod creatures;
pub mod armor;
pub mod voices;
pub mod progression;
pub mod magic;
pub mod sky;

pub const MODEL_SIGNATURES: &[[u8; 4]] = &[*b"STAT", *b"TREE", *b"DOOR", *b"ACTI", *b"CONT", *b"FURN", *b"LIGH", *b"MISC", *b"KEYM", *b"BOOK", *b"FLOR", *b"WEAP", *b"ALCH", *b"INGR", *b"SLGM", *b"APPA", *b"SGST"];

pub fn model_required(record: &conv_core::plugin::Rec) -> bool {
    MODEL_SIGNATURES.contains(&record.sig)
        && (record.sig != *b"LIGH" || record.first(b"MODL").is_some_and(|path| path.iter().any(|b| *b != 0)))
}

/// `TerrainHDDirt01dds` in Oblivion.esm: the ground Oblivion draws where a quadrant names no texture.
const DEFAULT_LTEX: u32 = 0x0008C0;

pub struct ModelBinding {
    pub path: String,
    pub bounds: [i16; 6],
}

pub type ModelBindings = rustc_hash::FxHashMap<conv_translate::site::FormKey, ModelBinding>;

pub fn model_bindings(world: &World) -> Option<&ModelBindings> {
    world.registries.try_get::<ModelBindings>("unreal/models").and_then(|rows| rows.first())
}

pub fn hooks(world: &World) -> Hooks {
    let lane = super::lane_c::steps(world, super::Family::Oblivion);
    let mut admit: Vec<_> = lane.admit.into_iter().map(|(_, step)| step).collect();
    admit.push(Box::new(super::lane_c::capture_fnv_scri_target));
    let idle_lists = std::sync::Arc::new(super::idle_lists::IdleLists::of_run(world, &super::lane_c::run_of(world), super::Family::Oblivion));
    let package_lists = idle_lists.clone();
    admit.push(Box::new(move |w, c| {
        let human = c.rec.sig == *b"ANIO" || c.note::<super::idles::IdleBinding>().is_some_and(|binding| binding.dynamic_clip.is_some());
        if human { super::idles::lower_admitted_idle(w, c, super::Family::Oblivion, &idle_lists) } else { Outcome::KEEP }
    }));
    admit.push(Box::new(|world, candidate| {
        if candidate.source_sig == *b"CREA" && world.mapper.contains_key(&candidate.source) {
            Outcome { verdict: conv_translate::world::Verdict::Defer(conv_translate::world::Deferred::V2Pipeline), warnings: Vec::new() }
        } else { Outcome::KEEP }
    }));
    let mut on_allocate: Vec<conv_translate::driver::SerialStep> = lane.on_allocate.into_iter().map(|(_, step)| step).collect();
    let serial = std::sync::Arc::new(super::serial::State::default());
    // `packages::lower_generic_legacy_package` keeps the TES4 rows raw; they lower here, where the mapper is.
    on_allocate.push(Box::new(move |w, m, c| {
        if c.rec.sig == *b"PACK" || c.rec.sig == *b"IDLE" && c.rec.subs.iter().any(|s| s.sig == *b"GNAM") { super::serial::step(w, m, c, super::Family::Oblivion, &serial) } else { Outcome::KEEP }
    }));
    Hooks {
        admit,
        pre: vec![Box::new(lower), super::lane_a::fit_land_step(Some(DEFAULT_LTEX)), Box::new(items::lower), Box::new(magic::lower), Box::new(weapons::lower), Box::new(armor::lower), Box::new(actors::lower), Box::new(progression::lower), Box::new(move |w, c| creatures::lower(w, c, &package_lists)), Box::new(sky::lower), Box::new(placed_sounds::capture)],
        on_allocate,
        gates: lane.gates,
        after_remap: vec![Box::new(|w, _, c| super::lane_c::append_fnv_scri_link(w, c))],
        on_deferred: vec![Box::new(super::lane_c::append_deferred_fnv_scri_link)],
        post: vec![Box::new(replace_model), Box::new(|w, c| { super::lane_a::add_preview_transform(w, c); Outcome::KEEP }), Box::new(placed_sounds::replace_base)],
        ..Hooks::default()
    }
}

fn replace_model(world: &World, c: &mut Cand) -> Outcome {
    let Some(model) = model_bindings(world).and_then(|bindings| bindings.get(&c.source)) else { return Outcome::KEEP };
    if !MODEL_SIGNATURES.contains(&c.rec.sig) { return Outcome::fail("Unreal model binding requires a supported model base record"); }
    let weapon = c.rec.sig == *b"WEAP";
    edit(c, |entries| {
        entries.retain(|e| !matches!(&e.sig, b"MODL" | b"MODB" | b"MODT" | b"OBND"));
        if weapon {
            entries.retain(|e| !e.is(b"MOD4"));
            entries.push(Entry::str(b"MOD4", &model.path));
        }
        entries.push(Entry::str(b"MODL", &model.path));
        entries.push(Entry::bytes(b"OBND", &model.bounds.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<_>>()));
    });
    Outcome::KEEP
}

fn size(entry: &Entry, expected: usize) -> Result<(), String> {
    if entry.data.len() != expected {
        return Err(format!("{} requires {expected} bytes, got {}", String::from_utf8_lossy(&entry.sig), entry.data.len()));
    }
    Ok(())
}

pub(crate) fn embedded_reference(world: &World, entry: &mut Entry, offset: usize) {
    let raw = u32::from_le_bytes(entry.data[offset..offset + 4].try_into().unwrap());
    entry.sites.retain(|(at, _)| *at != offset as u32);
    if let Some(key) = world.source_key(raw) {
        entry.sites.push((offset as u32, SiteKind::FormRef(key)));
        entry.data[offset..offset + 4].copy_from_slice(&key.local.to_le_bytes());
    }
    entry.kind = Kind::Fitted;
}

/// The ENCH an item carries. TES4 stores it as `ENAM`, which the source schema (`EITM`) leaves raw.
fn enchantment(world: &World, entries: &[Entry]) -> Option<conv_translate::site::FormKey> {
    let raw = entries.iter().find(|e| e.is(b"ENAM"))?.data.as_slice().try_into().ok().map(u32::from_le_bytes)?;
    (raw != 0).then(|| world.source_key(raw)).flatten()
}

/// LTEX and GRAS in FO4's shape; the LTEX's texture set is made from its icon by the `ltex_txst_synth` fixup.
fn lower_ground(world: &World, c: &mut Cand) -> Outcome {
    if terrain::plan(world).is_some() {
        return Outcome::drop("oblivion_ground_generated", "the remaster's landscape records replace the source ground");
    }
    if c.rec.sig == *b"LTEX" {
        edit(c, |entries| {
            // Eleven land textures ship without either; the engine gives them what the others carry.
            if !entries.iter().any(|e| e.is(b"HNAM")) { entries.push(Entry::bytes(b"HNAM", &[2, 30, 30])); }
            if !entries.iter().any(|e| e.is(b"SNAM")) { entries.push(Entry { kind: Kind::Uint(1), ..Entry::bytes(b"SNAM", &[30]) }); }
        });
        super::lane_a::relayout_legacy_ltex(world, c);
        return Outcome::KEEP;
    }
    edit(c, |entries| {
        entries.retain(|e| !matches!(&e.sig, b"MODB" | b"MODT"));
        entries.push(Entry::bytes(b"OBND", &[0; 12]));
    });
    super::lane_a::scale_legacy_grass_density(c);
    Outcome::KEEP
}

fn lower(world: &World, c: &mut Cand) -> Outcome {
    let sig = c.rec.sig;
    if matches!(&sig, b"LTEX" | b"GRAS") { return lower_ground(world, c); }
    if sig == *b"EFSH" {
        // TES4's 224 bytes are the start of FO3's layout.
        normalize_efsh(c, SourceFamily::LegacyFallout);
        return Outcome::KEEP;
    }
    if !MODEL_SIGNATURES.contains(&sig) && !matches!(&sig, b"WRLD" | b"CELL" | b"REFR" | b"LAND" | b"SOUN") { return Outcome::KEEP; }
    if sig == *b"TREE" && !model_bindings(world).is_some_and(|models| models.contains_key(&c.source)) {
        return Outcome::fail("Oblivion TREE requires a built remastered NIF; SpeedTree SPT fallback is unsupported");
    }
    if sig == *b"MISC" && c.rec.flags & 0xc0 == 0xc0 { return Outcome::fail("Oblivion MISC actor-value records require a gameplay adapter"); }
    let result = edit(c, |entries| -> Result<Vec<Warning>, String> {
        let mut warnings = Vec::new();
        if sig == *b"TREE" { warnings.push(Warning::new("oblivion_tree_baked_geometry", "Source SpeedTree wind animation is not converted")); }
        for entry in entries.iter_mut() {
            // The pre-SNDX layout (BlockHeavy, BlockLight): SNDX without static attenuation and playback hours.
            if sig == *b"SOUN" && entry.is(b"SNDD") && entry.data.len() == 8 {
                entry.sig = *b"SNDX";
                entry.data.extend([0; 4]);
            }
            if entry.is(b"SCRI") {
                size(entry, 4)?;
                if entry.data != [0; 4] {
                    warnings.push(Warning::new("oblivion_script_pending", format!(
                        "Source script {:08X} is attached only after successful legacy translation and Papyrus compilation",
                        u32::from_le_bytes(entry.data.as_slice().try_into().unwrap()))));
                }
            }
            match (&sig, &entry.sig) {
                (b"DOOR", b"FNAM") => {
                    size(entry, 1)?;
                    if entry.data[0] & !0x0f != 0 { return Err(format!("Unsupported DOOR flags {:#04X}", entry.data[0])); }
                    // 0x01 marks an Oblivion gate, a bit FO4 does not use: the door is an ordinary load door, and scripts close it through Fusion:Geck.
                    entry.data[0] &= !1;
                }
                (b"CONT", b"DATA") => {
                    size(entry, 5)?;
                    if entry.data[0] & !2 != 0 { return Err(format!("Unsupported CONT flags {:#04X}", entry.data[0])); }
                    entry.kind = Kind::Fitted;
                }
                (b"CONT", b"CNTO") => {
                    size(entry, 8)?;
                    embedded_reference(world, entry, 0);
                }
                (b"MISC" | b"KEYM", b"DATA") => {
                    size(entry, 8)?;
                    // TES4 MISC's schema includes actor-value union variants; inventory data is i32/f32.
                    entry.kind = Kind::Fitted;
                    entry.sites.clear();
                }
                (b"LIGH", b"DATA") => {
                    // 559 Oblivion.esm lights (non-carried) end before value and weight.
                    if entry.data.len() == 24 { entry.data.resize(32, 0); }
                    size(entry, 32)?;
                    let flags = u32::from_le_bytes(entry.data[12..16].try_into().unwrap());
                    // The mapping drops 0x10, TES4's unused bit (set on carried torches such as Torch02 02CF9F), and Negative (0x4), which FO4 has no light for.
                    if flags & !0x7ff != 0 { return Err(format!("LIGH flags {flags:#010X} include unknown light behavior")); }
                    // Slow flicker/pulse (0x40/0x100) stay for `tune_legacy_lighting`, which turns them into FO4 rates.
                    let mapped = (flags & 0x1ea) | if flags & 0x400 != 0 { 0x400 } else if flags & 0x200 != 0 { 0x4000 } else { 0 };
                    let value_weight = entry.data[24..32].to_vec();
                    entry.data.resize(64, 0);
                    entry.data[24..].fill(0);
                    entry.data[12..16].copy_from_slice(&mapped.to_le_bytes());
                    super::lane_a::put_fo4_light_defaults(&mut entry.data);
                    entry.data[56..64].copy_from_slice(&value_weight);
                    entry.kind = Kind::Fitted;
                }
                (b"SOUN", b"SNDX") => {
                    size(entry, 12)?;
                    // 0x80 "360 LFE" routes the sound to the Xbox 360 subwoofer channel; FO4 has no per-sound LFE.
                    entry.data[4] &= !0x80;
                    if entry.data[4] & 0x02 != 0 {
                        entry.data[4] &= !0x02;
                        warnings.push(Warning::new("oblivion_sound_play_at_random", "TES4 Play At Random has no FO4 descriptor equivalent; the sound plays when triggered"));
                    }
                    let flags = u16::from_le_bytes(entry.data[4..6].try_into().unwrap());
                    if flags & !0x71 != 0 { return Err(format!("SOUN flags {flags:#06X} require unsupported playback behavior")); }
                    // Bytes 10/11 (start/stop hour) become SNDR GetCurrentTime conditions (sounds::rewrite_legacy_sound_descriptor).
                    entry.data[6..8].fill(0);
                    entry.kind = Kind::Bytes;
                }
                (b"SOUN", b"SNDD") => return Err(format!("SOUN SNDD has {} bytes; only the 8-byte TES4 layout converts", entry.data.len())),
                (b"CELL", b"DATA") => {
                    size(entry, 1)?;
                    let source = entry.data[0];
                    // Oblivion's bit 3 is not FO4's No LOD Water; bit 7 enables both sky and sky lighting.
                    let flags = u16::from(source & 0x67) | if source & 0x80 != 0 { 0x180 } else { 0 };
                    if source & 0x18 != 0 { warnings.push(Warning::new("oblivion_cell_flags", format!("Unmapped source CELL flags: {:#04X}", source & 0x18))); }
                    entry.data = flags.to_le_bytes().to_vec();
                    entry.kind = Kind::Uint(2);
                }
                (b"CELL", b"XCLC") => {
                    size(entry, 8)?;
                    entry.data.resize(12, 0);
                    entry.kind = Kind::Fitted;
                }
                (b"CELL", b"XCLL") => {
                    size(entry, 36)?;
                    let ambient: [u8; 3] = entry.data[..3].try_into().unwrap();
                    let fog: [u8; 4] = entry.data[8..12].try_into().unwrap();
                    entry.data.resize(136, 0);
                    for offset in [36, 68, 76, 108, 112, 116, 120, 124] {
                        entry.data[offset..offset + 4].copy_from_slice(&1f32.to_le_bytes());
                    }
                    for offset in [40, 44, 48, 52, 56, 60] { entry.data[offset..offset + 3].copy_from_slice(&ambient); }
                    for offset in [72, 100, 104] { entry.data[offset..offset + 4].copy_from_slice(&fog); }
                    entry.kind = Kind::Fitted;
                }
                (b"WRLD", b"DATA") => {
                    size(entry, 1)?;
                    let source = entry.data[0];
                    entry.data[0] = super::wrld::map_legacy_wrld_data_flags(source);
                    if source & !0x13 != 0 { warnings.push(Warning::new("oblivion_world_flags", format!("Unmapped source WRLD flags: {:#04X}", source & !0x13))); }
                }
                (b"REFR", b"XTEL") => {
                    size(entry, 28)?;
                    entry.data.resize(36, 0);
                    embedded_reference(world, entry, 0);
                }
                (b"REFR", b"DATA") => size(entry, 24)?,
                (b"REFR", b"XLOC") => {
                    size(entry, 12)?;
                    entry.data.resize(16, 0);
                    entry.data[0] = super::lane_a::fo4_lock_level(entry.data[0]);
                    embedded_reference(world, entry, 4);
                }
                (b"REFR", b"XESP") => {
                    size(entry, 8)?;
                    embedded_reference(world, entry, 0);
                }
                (b"LAND", b"BTXT" | b"ATXT") => {
                    size(entry, 8)?;
                    if entry.data[4] > 3 { return Err("LAND texture quadrant exceeds 3".into()); }
                    embedded_reference(world, entry, 0);
                }
                (b"LAND", b"VTXT") if entry.data.len() % 8 != 0 => return Err("Truncated LAND alpha rows".into()),
                (b"LAND", b"VHGT") => size(entry, 1096)?,
                (b"LAND", b"VNML" | b"VCLR") => size(entry, 3267)?,
                _ => {}
            }
        }
        entries.retain(|e| !e.is(b"SCRI"));
        // Oblivion's XLCM is a signed level offset (-12..12 in Oblivion.esm); FO4's is an Easy..Very Hard
        // band with no offset equivalent, so the ref keeps FO4's default.
        if sig == *b"REFR" { entries.retain(|e| !e.is(b"XLCM")); }
        // TES4 XCCM names a climate; FO4's names the region a sky interior takes its weather from.
        if sig == *b"CELL" && entries.iter().any(|e| e.is(b"XCCM")) {
            entries.retain(|e| !e.is(b"XCCM"));
            warnings.push(Warning::new("oblivion_cell_climate", "TES4 cell climate override has no FO4 equivalent; the cell keeps its worldspace weather"));
        }
        let required: &[&[u8; 4]] = match &sig {
            b"DOOR" => &[b"FNAM"],
            b"CONT" | b"MISC" | b"KEYM" | b"LIGH" => &[b"DATA"],
            _ => &[],
        };
        for field in required {
            if !entries.iter().any(|e| e.is(field)) { return Err(format!("missing required {}", String::from_utf8_lossy(*field))); }
        }
        if MODEL_SIGNATURES.contains(&sig) {
            entries.retain(|e| !matches!(&e.sig, b"MODB" | b"MODT"));
            if !entries.iter().any(|e| e.is(b"OBND")) { entries.push(Entry::bytes(b"OBND", &[0; 12])); }
        }
        if matches!(&sig, b"DOOR" | b"CONT" | b"LIGH") {
            entries.push(Entry::uint(b"KSIZ", 0));
            entries.push(Entry::bytes(b"KWDA", &[]));
        }
        // TES4 lights without a fade burn at full strength.
        if sig == *b"LIGH" && !entries.iter().any(|e| e.is(b"FNAM")) {
            entries.push(Entry { kind: Kind::Float, ..Entry::bytes(b"FNAM", &1f32.to_le_bytes()) });
        }
        if sig == *b"CONT" {
            entries.push(Entry::uint(b"COCT", entries.iter().filter(|e| e.is(b"CNTO")).count() as u32));
        }
        if sig == *b"STAT" {
            if !entries.iter().any(|e| e.is(b"DNAM")) {
                let data = [90f32.to_le_bytes(), 0u32.to_le_bytes(), 1f32.to_le_bytes(), 1f32.to_le_bytes()].concat();
                entries.push(Entry::fitted(b"DNAM", data, &[]));
            }
        }
        if sig == *b"SOUN" && (!entries.iter().any(|e| e.is(b"SNDX")) || !entries.iter().any(|e| e.is(b"FNAM") && !e.data.is_empty() && e.data[0] != 0)) {
            return Err("SOUN requires a sound path and SNDX playback data".into());
        }
        Ok(warnings)
    });
    if result.is_ok() && sig == *b"SOUN" { super::sounds::rewrite_legacy_sound_descriptor(world, c); }
    // Gamebryo lights, as FO3/FNV's: fade into linear space, FO4 radius and flicker/pulse rates.
    if result.is_ok() && matches!(&sig, b"LIGH" | b"REFR") { super::lane_a::tune_legacy_lighting(world, c); }
    // TES4 FURN is FO3/FNV's (MODL, MNAM markers with bit 31 sleep), so it takes their keywords, markers and entry points.
    if result.is_ok() && sig == *b"FURN" { super::lane_a::legacy_furniture(world, c); }
    match result {
        Ok(warnings) => Outcome { warnings, ..Outcome::KEEP },
        Err(error) => Outcome::fail(format!("oblivion {} {:06X}: {error}", String::from_utf8_lossy(&sig), c.source.local)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use conv_core::plugin::{Plugin, Rec, Sub};
    use conv_translate::default::Decoder;
    use conv_translate::world::{RunConfig, Verdict};
    use rustc_hash::FxHashMap;

    fn run(sig: &[u8; 4], subs: Vec<Sub>) -> (Cand, Outcome) {
        let source = Rec { sig: *sig, form_id: 0x800, flags: 0, version_control: 0, form_version: 0, version2: 0, subs };
        let plugin = Plugin::from_records("Oblivion.esm", &[], &[source.clone()]).unwrap();
        let world = World::new(RunConfig { source_game: "oblivion".into(), target_game: "fo4".into(), output_plugin: "ImperialCity.esm".into(), target_localized: false }, Arc::new(plugin), false, FxHashMap::default(), vec![], vec![]).unwrap();
        let decoded = Decoder::new(&world).decode(&world, &source);
        let mut cand = Cand::new(decoded.trec.key, decoded.trec, decoded.kinds);
        let result = lower(&world, &mut cand);
        (cand, result)
    }

    fn sub(sig: &[u8; 4], data: Vec<u8>) -> Sub { Sub { sig: *sig, data } }

    #[test]
    fn carried_items_get_a_preview_framed_by_their_new_model() {
        let source = Rec { sig: *b"MISC", form_id: 0x800, flags: 0, version_control: 0, form_version: 0, version2: 0,
            subs: vec![sub(b"EDID", b"Vase\0".to_vec()), sub(b"MODL", b"old.nif\0".to_vec()), sub(b"DATA", vec![0; 8])] };
        let plugin = Plugin::from_records("Oblivion.esm", &[], &[source.clone()]).unwrap();
        let mut world = World::new(RunConfig { source_game: "oblivion".into(), target_game: "fo4".into(), output_plugin: "ImperialCity.esm".into(), target_localized: false }, Arc::new(plugin), false, FxHashMap::default(), vec![], vec![]).unwrap();
        let mut bindings = ModelBindings::default();
        bindings.insert(world.source_key(0x800).unwrap(), ModelBinding { path: "new.nif".into(), bounds: [-20, -20, 0, 20, 20, 60] });
        world.registries.insert("unreal/models", vec![bindings]);
        let decoded = Decoder::new(&world).decode(&world, &source);
        let mut c = Cand::new(decoded.trec.key, decoded.trec, decoded.kinds);
        for step in hooks(&world).post { step(&world, &mut c); }
        assert_eq!(c.rec.first(b"PTRN").unwrap()[..3], 0x1A_E45Eu32.to_le_bytes()[..3]);
    }

    #[test]
    fn cell_flags_lighting_and_grid_use_fo4_layouts() {
        let mut light = vec![0; 36];
        light[..3].copy_from_slice(&[20, 30, 40]);
        light[8..12].copy_from_slice(&[50, 60, 70, 0]);
        let (c, result) = run(b"CELL", vec![sub(b"DATA", vec![0x89]), sub(b"XCLC", [(-2i32).to_le_bytes(), 3i32.to_le_bytes()].concat()), sub(b"XCLL", light)]);
        assert_eq!(result.verdict, Verdict::Keep);
        assert_eq!(c.rec.subs[0].data, 0x181u16.to_le_bytes());
        assert_eq!(c.rec.subs[1].data.len(), 12);
        assert_eq!(&c.rec.subs[1].data[..4], &(-2i32).to_le_bytes());
        let lighting = &c.rec.subs[2].data;
        assert_eq!(lighting.len(), 136);
        for offset in [40, 44, 48, 52, 56, 60] { assert_eq!(&lighting[offset..offset + 3], &[20, 30, 40]); }
        assert_eq!(&lighting[72..76], &[50, 60, 70, 0]);
        assert_eq!(&lighting[76..80], &1f32.to_le_bytes());
        assert_eq!(result.warnings.len(), 1);
    }

    #[test]
    fn door_and_land_links_remain_typed_for_formid_remapping() {
        let mut teleport = vec![0; 28];
        teleport[..4].copy_from_slice(&0x1234u32.to_le_bytes());
        teleport[4..8].copy_from_slice(&17f32.to_le_bytes());
        let (c, result) = run(b"REFR", vec![sub(b"XTEL", teleport)]);
        assert_eq!(result.verdict, Verdict::Keep);
        assert_eq!(c.rec.subs[0].data.len(), 36);
        assert_eq!(&c.rec.subs[0].data[4..8], &17f32.to_le_bytes());
        assert!(matches!(c.rec.sites[0].kind, SiteKind::FormRef(key) if key.local == 0x1234));
        let (c, result) = run(b"LAND", vec![sub(b"BTXT", [0x4321u32.to_le_bytes(), [2, 0, 0, 0]].concat())]);
        assert_eq!(result.verdict, Verdict::Keep);
        assert!(matches!(c.rec.sites[0].kind, SiteKind::FormRef(key) if key.local == 0x4321));
    }

    #[test]
    fn lock_levels_take_fo4_brackets_and_level_offsets_are_dropped() {
        for (level, fo4) in [(7u8, 1u8), (40, 25), (99, 75), (100, 100), (0, 0)] {
            let mut lock = vec![level, 0, 0, 0];
            lock.extend(0x1234u32.to_le_bytes());
            lock.extend([4, 0, 0, 0]);
            let (c, result) = run(b"REFR", vec![sub(b"XLOC", lock), sub(b"XLCM", (-2i32).to_le_bytes().to_vec())]);
            assert_eq!(result.verdict, Verdict::Keep);
            let xloc = &c.rec.subs.iter().find(|s| s.sig == *b"XLOC").unwrap().data;
            assert_eq!((xloc[0], xloc[8], xloc.len()), (fo4, 4, 16), "level {level}");
            assert!(!c.rec.subs.iter().any(|s| s.sig == *b"XLCM"));
        }
    }

    #[test]
    fn world_bases_preserve_inventory_and_light_values_at_target_offsets() {
        let value_weight = [17i32.to_le_bytes(), 0.125f32.to_le_bytes()].concat();
        for sig in [b"MISC", b"KEYM"] {
            let (c, outcome) = run(sig, vec![sub(b"DATA", value_weight.clone())]);
            assert_eq!(outcome.verdict, Verdict::Keep);
            assert_eq!(c.rec.subs.iter().find(|s| s.sig == *b"DATA").unwrap().data, value_weight);
            assert!(c.rec.subs.iter().any(|s| s.sig == *b"OBND" && s.data.len() == 12));
        }
        let (c, outcome) = run(b"CONT", vec![sub(b"DATA", [vec![2], 10f32.to_le_bytes().to_vec()].concat()),
            sub(b"CNTO", [0x1234u32.to_le_bytes(), 3i32.to_le_bytes()].concat())]);
        assert_eq!(outcome.verdict, Verdict::Keep);
        assert_eq!(c.rec.subs.iter().find(|s| s.sig == *b"COCT").unwrap().data, 1u32.to_le_bytes());
        assert!(c.rec.sites.iter().any(|s| matches!(s.kind, SiteKind::FormRef(key) if key.local == 0x1234)));
        let mut light = vec![0; 32];
        light[12..16].copy_from_slice(&0x202u32.to_le_bytes());
        light[24..32].copy_from_slice(&value_weight);
        let (c, outcome) = run(b"LIGH", vec![sub(b"DATA", light), sub(b"FNAM", 1f32.to_le_bytes().to_vec())]);
        assert_eq!(outcome.verdict, Verdict::Keep);
        let light = &c.rec.subs.iter().find(|s| s.sig == *b"DATA").unwrap().data;
        assert_eq!(light.len(), 64);
        assert_eq!(&light[12..16], &0x4003u32.to_le_bytes());
        assert_eq!(&light[24..28], &super::super::lane_a::FO4_LIGHT_NEAR_CLIP.to_le_bytes());
        assert_eq!(&light[28..44], &[0; 16]);
        assert_eq!(&light[56..64], value_weight.as_slice());
        let (c, outcome) = run(b"LIGH", vec![sub(b"DATA", vec![0; 24]), sub(b"FNAM", 1f32.to_le_bytes().to_vec())]);
        assert_eq!(outcome.verdict, Verdict::Keep);
        assert_eq!(c.rec.subs.iter().find(|s| s.sig == *b"DATA").unwrap().data[56..64], [0; 8]);
        let mut torch = vec![0; 32];
        torch[12..16].copy_from_slice(&0x3bu32.to_le_bytes());
        let (c, outcome) = run(b"LIGH", vec![sub(b"DATA", torch), sub(b"FNAM", 1f32.to_le_bytes().to_vec())]);
        assert_eq!(outcome.verdict, Verdict::Keep);
        let flags = u32::from_le_bytes(c.rec.subs.iter().find(|s| s.sig == *b"DATA").unwrap().data[12..16].try_into().unwrap());
        assert_eq!(flags & 0x10, 0, "the unused bit does not reach FO4");
    }

    #[test]
    fn preview_keeps_scripted_world_geometry_and_reports_missing_behavior() {
        let (c, outcome) = run(b"ACTI", vec![sub(b"SCRI", 0x1234u32.to_le_bytes().to_vec())]);
        assert_eq!(outcome.verdict, Verdict::Keep);
        assert_eq!(outcome.warnings.len(), 1);
        assert!(!c.rec.subs.iter().any(|s| s.sig == *b"SCRI"));
        assert!(matches!(run(b"ACTI", vec![sub(b"SCRI", vec![1, 2])]).1.verdict, Verdict::Fail(_)));
        assert!(run(b"ACTI", vec![sub(b"SCRI", vec![0; 4])]).1.warnings.is_empty());
    }

    fn grouped_world(cells: &[(u32, i32, u32, Vec<Sub>)]) -> Plugin {
        let rec = |sig: &[u8; 4], id: u32, subs: &[Sub]| -> Vec<u8> {
            let payload: Vec<u8> = subs.iter().flat_map(|s| [s.sig.as_slice(), &(s.data.len() as u16).to_le_bytes(), &s.data].concat()).collect();
            [sig.as_slice(), &(payload.len() as u32).to_le_bytes(), &0u32.to_le_bytes(), &id.to_le_bytes(), &[0; 8], &payload].concat()
        };
        let group = |label: [u8; 4], kind: u32, body: Vec<u8>| -> Vec<u8> {
            [b"GRUP".as_slice(), &((body.len() + 24) as u32).to_le_bytes(), &label, &kind.to_le_bytes(), &[0; 8], &body].concat()
        };
        let mut children = Vec::new();
        for (cell, x, land, subs) in cells {
            children.extend(rec(b"CELL", *cell, &[sub(b"XCLC", [x.to_le_bytes(), 0i32.to_le_bytes()].concat())]));
            children.extend(group(cell.to_le_bytes(), 6, rec(b"LAND", *land, subs)));
        }
        let world = [rec(b"WRLD", 0x3C, &[]), group(0x3Cu32.to_le_bytes(), 1, children)].concat();
        let header = rec(b"TES4", 0, &[sub(b"HEDR", vec![0, 0, 0x80, 0x3F, 0, 0, 0, 0, 0, 8, 0, 0])]);
        Plugin::from_bytes("Oblivion.esm", [header, group(*b"WRLD", 0, world)].concat()).unwrap()
    }

    #[test]
    fn land_drops_a_layer_at_a_cell_edge_the_neighbour_lacks() {
        let head = |sig: &[u8; 4], texture: u32, quadrant: u8, layer: i16| sub(sig, [texture.to_le_bytes().as_slice(), &[quadrant, 0], &layer.to_le_bytes()].concat());
        // West cell quadrant 1 (its east column 16) meets east cell quadrant 0 (column 0); only the west one has texture 0x14.
        let alpha: Vec<u8> = (0..17u16).flat_map(|row| [row * 17 + 15, row * 17 + 16]).flat_map(|v| [v.to_le_bytes().as_slice(), &[0, 0], &0.8f32.to_le_bytes()].concat()).collect();
        let west = vec![head(b"BTXT", 1, 1, -1), head(b"ATXT", 0x14, 1, 0), sub(b"VTXT", alpha)];
        let east = vec![head(b"BTXT", 1, 0, -1)];
        let plugin = Arc::new(grouped_world(&[(0x10, 0, 0x11, west), (0x20, 1, 0x21, east)]));
        let world = World::new(RunConfig { source_game: "oblivion".into(), target_game: "fo4".into(), output_plugin: "ImperialCity.esm".into(), target_localized: false }, plugin.clone(), false, FxHashMap::default(), vec![], vec![]).unwrap();
        let decoded = Decoder::new(&world).decode(&world, &plugin.read(0x11).unwrap());
        let mut c = Cand::new(decoded.trec.key, decoded.trec, decoded.kinds);
        assert_eq!(lower(&world, &mut c).verdict, Verdict::Keep);
        assert_eq!(super::super::lane_a::fit_land_step(Some(DEFAULT_LTEX))(&world, &mut c).verdict, Verdict::Keep);
        let at = c.rec.subs.iter().position(|s| s.sig == *b"ATXT" && s.data[..4] == 0x14u32.to_le_bytes()).expect("the layer stays inside the cell");
        let weight = |vertex: u16| c.rec.subs[at + 1].data.chunks_exact(8).find(|r| u16::from_le_bytes([r[0], r[1]]) == vertex).map_or(0.0, |r| f32::from_le_bytes(r[4..8].try_into().unwrap()));
        assert_eq!(weight(8 * 17 + 16), 0.0, "the shared edge draws what both cells have");
        assert_eq!(weight(8 * 17 + 15), 0.8, "one vertex in keeps the source weight");
    }

    #[test]
    fn slow_flicker_lights_convert_and_take_the_legacy_light_tuning() {
        let mut light = vec![0; 32];
        light[4..8].copy_from_slice(&200u32.to_le_bytes());
        light[12..16].copy_from_slice(&0x40u32.to_le_bytes());
        let (c, outcome) = run(b"LIGH", vec![sub(b"DATA", light), sub(b"FNAM", 0.5f32.to_le_bytes().to_vec())]);
        assert_eq!(outcome.verdict, Verdict::Keep);
        let data = &c.rec.subs.iter().find(|s| s.sig == *b"DATA").unwrap().data;
        let f32_at = |o: usize| f32::from_le_bytes(data[o..o + 4].try_into().unwrap());
        assert_eq!(u32::from_le_bytes(data[12..16].try_into().unwrap()), 0x9, "slow flicker becomes FO4 flicker (plus Dynamic)");
        assert_eq!(u32::from_le_bytes(data[4..8].try_into().unwrap()), 250, "FO4 radius");
        assert!(f32_at(28) > 0.0, "a flicker rate, not 0 (steady)");
        let fade = f32::from_le_bytes(c.rec.subs.iter().find(|s| s.sig == *b"FNAM").unwrap().data[..4].try_into().unwrap());
        assert!((fade - 0.5f32.powf(2.2)).abs() < 1e-6, "fade in linear space: {fade}");
    }

    #[test]
    fn a_light_without_a_fade_and_a_negative_light_convert() {
        let mut light = vec![0; 24];
        light[12..16].copy_from_slice(&5u32.to_le_bytes());
        let (c, outcome) = run(b"LIGH", vec![sub(b"DATA", light)]);
        assert_eq!(outcome.verdict, Verdict::Keep);
        let data = |sig: &[u8; 4]| c.rec.subs.iter().find(|s| s.sig == *sig).unwrap().data.clone();
        assert_eq!(data(b"FNAM"), 1f32.to_le_bytes());
        assert_eq!(data(b"DATA")[12..16], 1u32.to_le_bytes(), "Dynamic without Negative");
    }

    #[test]
    fn oblivion_gates_are_doors_and_malformed_bases_fail() {
        let (gate, outcome) = run(b"DOOR", vec![sub(b"FNAM", vec![5])]);
        assert_eq!((outcome.verdict, gate.rec.subs[0].data.as_slice()), (Verdict::Keep, &[4][..]));
        assert!(matches!(run(b"DOOR", vec![sub(b"FNAM", vec![0x10])]).1.verdict, Verdict::Fail(_)));
        assert!(matches!(run(b"CONT", vec![sub(b"DATA", vec![0; 4])]).1.verdict, Verdict::Fail(_)));
        let mut light = vec![0; 32];
        light[12..16].copy_from_slice(&0x800u32.to_le_bytes());
        assert!(matches!(run(b"LIGH", vec![sub(b"DATA", light), sub(b"FNAM", vec![0; 4])]).1.verdict, Verdict::Fail(_)));
        assert_eq!(run(b"DOOR", vec![sub(b"FNAM", vec![0x0e])]).1.verdict, Verdict::Keep);
    }

    #[test]
    fn oblivion_sound_rewrites_descriptor_and_uses_its_distance_units() {
        let mut data = vec![0; 12];
        data[1] = 20;
        data[2] = (-5i8) as u8;
        data[8..10].copy_from_slice(&705u16.to_le_bytes());
        let (c, outcome) = run(b"SOUN", vec![sub(b"FNAM", b"FX\\Doors\\Open.wav\0".to_vec()), sub(b"SNDX", data.clone())]);
        assert_eq!(outcome.verdict, Verdict::Keep);
        assert_eq!(c.rec.sig, *b"SNDR");
        assert_eq!(c.rec.subs.iter().find(|s| s.sig == *b"ANAM").unwrap().data, b"data\\Sound\\FX\\Doors\\Open.wav\0");
        let output = c.rec.subs.iter().position(|s| s.sig == *b"ONAM").unwrap() as u32;
        assert!(c.rec.sites.iter().any(|s| s.sub == output && matches!(s.kind, SiteKind::FormRef(key) if key.local == 0x05a28a)));
        assert_eq!(c.rec.subs.iter().find(|s| s.sig == *b"BNAM").unwrap().data, [251, 0, 128, 0, 193, 2]);
        data[4] = 4;
        assert!(matches!(run(b"SOUN", vec![sub(b"FNAM", b"open.wav\0".to_vec()), sub(b"SNDX", data)]).1.verdict, Verdict::Fail(_)));
        let (_, outcome) = run(b"SOUN", vec![sub(b"FNAM", b"fx\\ambient\\thunder\\\0".to_vec()), sub(b"SNDX", vec![0x3d, 0x1a, 4, 0, 2, 0, 0, 0, 0x14, 5, 0, 0])]);
        assert_eq!(outcome.verdict, Verdict::Keep);
        assert!(outcome.warnings.iter().any(|w| format!("{w:?}").contains("oblivion_sound_play_at_random")), "{:?}", outcome.warnings);
        let (c, outcome) = run(b"SOUN", vec![sub(b"FNAM", b"fx\\ambient\\crickets\\\0".to_vec()), sub(b"SNDX", vec![0x3c, 0x14, 2, 0, 1, 0, 0, 0, 0xd1, 4, 0x31, 0xe1])]);
        assert_eq!(outcome.verdict, Verdict::Keep);
        let order: Vec<_> = c.rec.subs.iter().map(|s| s.sig).collect();
        let ctda = order.iter().position(|s| s == b"CTDA").unwrap();
        assert!(order[ctda - 1] == *b"ONAM" && order[ctda + 2] == *b"LNAM", "{order:?}");
        let (c, outcome) = run(b"SOUN", vec![sub(b"FNAM", b"FX\\Combat\\TES4-Combat-BlockLight.wav\0".to_vec()), sub(b"SNDD", vec![0, 0x8c, 0, 1, 0, 0, 0, 0])]);
        assert_eq!(outcome.verdict, Verdict::Keep);
        assert_eq!(c.rec.sig, *b"SNDR");
        let jyggalag = vec![0x6e, 0x2d, 3, 0, 0x81, 0, 0, 0, 0, 0, 0, 0];
        let (_, outcome) = run(b"SOUN", vec![sub(b"FNAM", b"fx\\npc\\jiggylag\\death\\npc_jiggylag_death.wav\0".to_vec()), sub(b"SNDX", jyggalag)]);
        assert_eq!(outcome.verdict, Verdict::Keep);
    }

    #[test]
    fn world_water_flag_does_not_disable_landscape_and_short_payloads_fail() {
        let (c, result) = run(b"WRLD", vec![sub(b"DATA", vec![0x13])]);
        assert_eq!(result.verdict, Verdict::Keep);
        assert_eq!(c.rec.subs[0].data, [0x0b]);
        for (rec, field, bytes) in [(b"CELL", b"XCLL", 35), (b"CELL", b"XCLC", 7), (b"REFR", b"XTEL", 27), (b"LAND", b"VHGT", 1095)] {
            let (_, result) = run(rec, vec![sub(field, vec![0; bytes])]);
            assert!(matches!(result.verdict, Verdict::Fail(_)));
        }
    }
}

/// A seed record's FormKey by its stable key (`conv_core::converter_ids`): `kind` names the record family, `identity` the
/// source identities that make it. The record is mapped from a synthetic source named by the key, and from itself: rules
/// write its own key into the records that use it, and the unmapped-reference sweep nulls a key no mapping knows.
pub(crate) fn keyed(
    names: &mut conv_translate::site::PluginNames,
    mapper: &mut conv_translate::driver::mapper::Mapper,
    kind: &str,
    identity: impl std::fmt::Display,
) -> Result<conv_translate::site::FormKey, conv_core::error::ConversionError> {
    let key = conv_core::converter_ids::ConverterKey::new(kind, identity);
    let source = conv_translate::site::FormKey { plugin: names.intern(&format!("__b21_oblivion_keyed__:{key}")), local: 1 };
    let target = mapper.allocate_keyed(source, &key)?;
    mapper.add_mapping(target, target);
    Ok(target)
}

pub(crate) fn source_form(names: &conv_translate::site::PluginNames, key: conv_translate::site::FormKey) -> impl std::fmt::Display + '_ {
    conv_core::converter_ids::form(names.name(key.plugin), key.local)
}
