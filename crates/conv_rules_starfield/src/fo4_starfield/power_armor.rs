//! FO4 power armor as wearable Starfield spacesuit-layer armour, driven from [`super::npc`]: no frame furniture, no PA
//! skeleton, no fusion core drain.
//!
//! A FO4 PA piece ARMO wears the shared stub addon `AA_Power_<Piece>` (an empty attach-point NIF); its look is the model
//! of the first OMOD of its default object template with a `MODL` (`PA_T45_Torso` ->
//! `Actors\PowerArmor\CharacterAssets\Mods\PA_T45_Body.nif`). That OMOD is rebuilt as the piece's Starfield ARMA, so every
//! PA set keeps its own mesh; `starfield_meshes` rebinds the NIFs onto the Starfield human rig. A PA ARMO with no such
//! OMOD (frames, the core glow) is skipped.
//!
//! [`PIECES`] is the slot table: each piece takes its own Starfield spacesuit-layer (`SS *`) slot so a whole set is worn at
//! once. Stats ([`rescaled`]) rescale so the median FO4 PA set equals the median vanilla Starfield spacesuit
//! ([`SF_SUIT`], [`FO4_PA_SET`]); health goes to 0 (Starfield armour has no condition) and radiation drops.
//!
//! First person: FO4 draws only the frame's `1stPersonPowerArmor.nif` (frame arms and hands, every frame ARMA's `MOD4`).
//! The torso piece owns Starfield's `SS BODY` slot, whose vanilla ARMA carries the suit's first-person arms, so its ARMA
//! takes [`FIRST_PERSON_MODEL`].

use conv_codecs::{Codec, Game};
use conv_codecs::obts::OmodData;
use conv_core::converter_ids::{form, ConverterKey};
use conv_core::error::ConversionError;
use conv_core::plugin::{Plugin, Rec, Sig};
use conv_translate::driver::mapper::{Mapper, MapperState};
use conv_translate::site::FormKey;
use conv_translate::world::World;
use rustc_hash::FxHashMap;

use super::material_swap::swap_key;
use super::weapon::default_template_mods;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Piece {
    Helmet,
    Torso,
    LeftArm,
    RightArm,
    LeftLeg,
    RightLeg,
}

/// `Spacesuit_Mark1_Helmet`.
pub const SF_PA_HELMET_ARMOR: u32 = 0x01_754F;
/// `Spacesuit_Mark1_Body`.
pub const SF_PA_BODY_ARMOR: u32 = 0x01_754D;
/// `AA_Spacesuit_Mark1_Body_01`: every piece's addon (the helmet addon's light graph needs helmet nodes).
pub const SF_PA_ADDON: u32 = 0x01_726F;

/// (piece, FO4 biped slot that names it, Starfield `BO64` slot (HumanRace `NAME` index), ARMO template).
/// The helmet is the PA ARMO with none of the body-piece slots. No FO4 piece takes `SS Backpack` (37):
/// the jetpack is a torso OMOD.
pub const PIECES: &[(Piece, Option<u32>, u32, u32)] = &[
    (Piece::Helmet, None, 36, SF_PA_HELMET_ARMOR),    // SS Helmet
    (Piece::Torso, Some(41), 35, SF_PA_BODY_ARMOR),   // [A] Torso → SS BODY
    (Piece::LeftArm, Some(42), 40, SF_PA_BODY_ARMOR), // [A] L Arm → SS Sleeves
    (Piece::RightArm, Some(43), 43, SF_PA_BODY_ARMOR), // [A] R Arm → SS U Body 2
    (Piece::LeftLeg, Some(44), 39, SF_PA_BODY_ARMOR), // [A] L Leg → SS Lower Body
    (Piece::RightLeg, Some(45), 44, SF_PA_BODY_ARMOR), // [A] R Leg → SS U Body 3
];

/// The piece a FO4 PA ARMO's `BOD2` slot bits (bit n = slot 30 + n) name.
pub fn piece(fo4_slots: u32) -> Piece {
    PIECES.iter().find(|(_, slot, ..)| slot.is_some_and(|s| fo4_slots >> (s - 30) & 1 == 1)).map_or(Piece::Helmet, |row| row.0)
}

fn row(piece: Piece) -> &'static (Piece, Option<u32>, u32, u32) {
    PIECES.iter().find(|r| r.0 == piece).expect("every piece has a row")
}

pub fn sf_slots(piece: Piece) -> u64 {
    1 << row(piece).2
}

pub fn armor_template(piece: Piece) -> u32 {
    row(piece).3
}

pub fn piece_model(source: &Plugin, armo: &Rec) -> Option<(u32, String)> {
    default_template_mods(armo).into_iter().find_map(|raw| {
        let path = source.read(raw)?.first(b"MODL").map(|m| String::from_utf8_lossy(m.strip_suffix(&[0]).unwrap_or(m)).into_owned())?;
        (!path.is_empty()).then_some((raw, path))
    })
}

/// Decision for a painted piece's model: JSON `{"model", "base", "swaps"}`, the baked NIF path, the FO4
/// NIF it converts from and its `[key, override]` `.mat` pairs ([`swap_key`] form).
pub const MATERIAL_BAKE: &str = "starfield_material_bake";

/// FO4 OMOD property `MaterialSwaps` (`value1` = the MSWP).
const MATERIAL_SWAPS: u16 = 13;

/// The `BNAM` -> `SNAM` pairs (as [`swap_key`]s) the piece's default build applies: each default OMOD's
/// `MaterialSwaps` rows in order (SET replaces the list, REM removes, ADD appends), a later swap winning
/// on the same key.
pub fn piece_swaps(source: &Plugin, armo: &Rec) -> Vec<(String, String)> {
    let mut mswps: Vec<u32> = Vec::new();
    for omod in default_template_mods(armo) {
        let Some(data) = source.read(omod).and_then(|r| OmodData::parse(r.first(b"DATA")?, Game::Fo4)) else { continue };
        for p in data.properties.iter().filter(|p| p.property == MATERIAL_SWAPS && source.sig(p.value1) == Some(*b"MSWP")) {
            match p.function_type {
                0 => mswps = vec![p.value1],
                1 => mswps.retain(|m| *m != p.value1),
                _ => mswps.push(p.value1),
            }
        }
    }
    let mut pairs: Vec<(String, String)> = Vec::new();
    for rec in mswps.into_iter().filter_map(|m| source.read(m)) {
        let mut base = None;
        for s in &rec.subs {
            let text = String::from_utf8_lossy(s.data.strip_suffix(&[0]).unwrap_or(&s.data)).into_owned();
            match &s.sig {
                b"BNAM" => base = Some(swap_key(&text)),
                b"SNAM" => {
                    let Some(key) = base.take().filter(|k| !k.is_empty() && !text.is_empty()) else { continue };
                    pairs.retain(|(k, _)| *k != key);
                    pairs.push((key, swap_key(&text)));
                }
                _ => {}
            }
        }
    }
    pairs
}

const PAINTS: &str = "fo4_starfield/pa-paints";
/// (model OMOD, its swaps) -> the generated ARMA that wears the baked model, and the paint's name: the EditorID of the
/// first ARMO that wears it, never the ARMA's id.
pub type Paints = FxHashMap<(FormKey, Vec<(String, String)>), (FormKey, String)>;

/// One generated ARMA per distinct painted (model OMOD, swaps) of the FO4 ARMOs, keyed by both: ARMA and ARMO take no
/// Starfield model swap list, so each paint wears its own converted NIF ([`baked_model`]).
pub fn seed_paints(world: &mut World, state: &mut MapperState) -> Result<usize, ConversionError> {
    let source = &world.source;
    let mut combos: Vec<(FormKey, Vec<(String, String)>, String)> = Vec::new();
    for rec in source.form_ids(b"ARMO").iter().filter_map(|raw| source.read(*raw)) {
        let Some(omod) = piece_model(source, &rec).and_then(|(omod, _)| world.source_key(omod)) else { continue };
        let swaps = piece_swaps(source, &rec);
        if !swaps.is_empty() && !combos.iter().any(|(o, s, _)| *o == omod && *s == swaps) {
            let name = rec.first(b"EDID").map(|e| String::from_utf8_lossy(e.strip_suffix(&[0]).unwrap_or(e)).into_owned()).unwrap_or_else(|| format!("{:06X}", rec.form_id & 0x00FF_FFFF));
            combos.push((omod, swaps, name));
        }
    }
    if combos.is_empty() {
        return Ok(0);
    }
    // Generated ids must not take a source id the run preserves.
    state.reserved.extend(world.source.all_form_ids().map(|raw| raw & 0x00FF_FFFF));
    // A source key no record has: a paint's id comes from its key, and its OMOD keeps its own mapping.
    let scratch = FormKey { plugin: world.names.intern("__b21_scratch__"), local: 0 };
    let mut mapper = Mapper { state, map: &mut world.mapper };
    let paints = combos
        .into_iter()
        .map(|(omod, swaps, name)| {
            let list = swaps.iter().map(|(from, to)| format!("{from}>{to}")).collect::<Vec<_>>().join(",");
            let id = mapper.allocate_keyed(scratch, &ConverterKey::new("ARMA.sf_paint", format_args!("{}|{list}", form(world.names.name(omod.plugin), omod.local))));
            mapper.map.remove(&scratch);
            Ok(((omod, swaps), (id?, name)))
        })
        .collect::<Result<Paints, ConversionError>>()?;
    let count = paints.len();
    world.registries.insert(PAINTS, vec![paints]);
    Ok(count)
}

/// The generated ARMA [`seed_paints`] gave this (model OMOD, swaps), and the paint's name.
pub fn paint_addon(world: &World, omod: FormKey, swaps: &[(String, String)]) -> Option<(FormKey, String)> {
    world.registries.try_get::<Paints>(PAINTS)?.first()?.get(&(omod, swaps.to_vec())).cloned()
}

/// `model` with the paint's name ([`Paints`]) before its extension: `PA_T51_Body.nif` -> `PA_T51_Body_T51Torso.nif`.
pub fn baked_model(model: &str, paint: &str) -> String {
    let (stem, ext) = model.rsplit_once('.').unwrap_or((model, "nif"));
    format!("{stem}_{paint}.{ext}")
}

/// FO4 `dtEnergy`; `Starfield.esm` has `dtEnergy` at the same FormID.
const DT_ENERGY: u32 = 0x06_0A81;
/// `Starfield.esm` `dtPhysical`: vanilla armour keeps it equal to the `FNAM` rating.
const DT_PHYSICAL: u32 = 0x02_3190;

/// The FO4 frame's first-person model (`MOD4` of `AAPowerArmorFrame` and every frame variant).
pub const FIRST_PERSON_MODEL: &str = "Actors\\PowerArmor\\CharacterAssets\\1stPersonPowerArmor.nif";

/// (rating, value, weight) of the median playable vanilla Starfield spacesuit: SS BODY 74 / 9060 / 8.4 (61 suits) +
/// SS Helmet 32 / 2200 / 2.2 (44) + SS Backpack 32 / 2700 / 7.0 (40).
pub const SF_SUIT: [f32; 3] = [74.0 + 32.0 + 32.0, 9060.0 + 2200.0 + 2700.0, 8.4 + 2.2 + 7.0];
/// (rating, value, weight) of the median FO4 PA set (helmet + torso + four limbs) of T-45, Raider,
/// T-51, T-60 and X-01: the T-51.
pub const FO4_PA_SET: [f32; 3] = [740.0, 780.0, 92.0];
/// (rating, value, weight) of the median FO4 regular armor set (torso + two arms + two legs) of Raider (10 / 46 / 19),
/// Leather (9 / 61 / 13), Metal (40 / 100 / 20), Combat (49 / 160 / 18) and Synth (38 / 195 / 19), each stat's median on
/// its own.
pub const FO4_ARMOR_SET: [f32; 3] = [38.0, 100.0, 19.0];
const RATING: usize = 0;
const VALUE: usize = 1;
const WEIGHT: usize = 2;

fn scale(set: &[f32; 3], stat: usize, fo4: f32) -> f32 {
    fo4 * SF_SUIT[stat] / set[stat]
}

fn u32_le(d: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(d.get(at..at + 4)?.try_into().ok()?))
}

/// The template's `sig` payload with the FO4 piece's stats rescaled in: `DATA` value and weight (health 0), the `FNAM`
/// rating, and the `DAMA` physical (= rating) and energy rows (Starfield rows are `(type, amount, curve)`, FO4 ones
/// `(type, amount)`), so the median FO4 `set` sums to [`SF_SUIT`]. `None` keeps the template's.
pub fn rescaled(sig: &Sig, template: &[u8], fo4: &[(Sig, Vec<u8>)], set: &[f32; 3]) -> Option<Vec<u8>> {
    let scale = |stat, fo4| scale(set, stat, fo4);
    let fo4_of = |s: &Sig| fo4.iter().find(|(x, _)| x == s).map(|(_, d)| d.as_slice());
    let rating = || fo4_of(b"FNAM").and_then(|f| f.get(..2)).map(|b| u16::from_le_bytes([b[0], b[1]]) as f32);
    let mut out = template.to_vec();
    match sig {
        b"DATA" if out.len() >= 12 => {
            let d = fo4_of(b"DATA")?;
            let weight = f32::from_le_bytes(d.get(4..8)?.try_into().ok()?);
            out[..4].copy_from_slice(&(scale(VALUE, u32_le(d, 0)? as f32).round() as u32).to_le_bytes());
            out[4..8].copy_from_slice(&scale(WEIGHT, weight).to_le_bytes());
            out[8..12].fill(0);
        }
        b"FNAM" if out.len() >= 2 => out[..2].copy_from_slice(&(scale(RATING, rating()?).round() as u16).to_le_bytes()),
        b"DAMA" => {
            let energy = fo4_of(b"DAMA").unwrap_or_default().chunks_exact(8).find(|c| u32_le(c, 0).is_some_and(|t| t & 0xFF_FFFF == DT_ENERGY)).and_then(|c| u32_le(c, 4)).unwrap_or(0);
            let (physical, energy) = (scale(RATING, rating()?).round() as u32, scale(RATING, energy as f32).round() as u32);
            for row in out.chunks_exact_mut(12) {
                match u32_le(row, 0).map(|t| t & 0xFF_FFFF) {
                    Some(DT_PHYSICAL) => row[4..8].copy_from_slice(&physical.to_le_bytes()),
                    Some(DT_ENERGY) => row[4..8].copy_from_slice(&energy.to_le_bytes()),
                    _ => {}
                }
            }
        }
        _ => return None,
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_pa_piece_takes_its_own_spacesuit_slot() {
        let bit = |slot: u32| 1u32 << (slot - 30);
        assert_eq!(piece(bit(41)), Piece::Torso);
        assert_eq!(piece(bit(42)), Piece::LeftArm);
        assert_eq!(piece(bit(43)), Piece::RightArm);
        assert_eq!(piece(bit(44)), Piece::LeftLeg);
        assert_eq!(piece(bit(45)), Piece::RightLeg);
        assert_eq!(piece(bit(30) | bit(31) | bit(32) | bit(46) | bit(47)), Piece::Helmet, "Armor_Power_T45_Helm");
        let all = PIECES.iter().fold(0u64, |bits, (p, ..)| {
            assert_eq!(bits & sf_slots(*p), 0, "{p:?} shares a slot");
            bits | sf_slots(*p)
        });
        assert_eq!(all, 1 << 35 | 1 << 36 | 1 << 39 | 1 << 40 | 1 << 43 | 1 << 44);
        assert!(PIECES.iter().all(|(_, _, sf, _)| (32..=47).contains(sf)), "spacesuit layer only");
        assert_eq!(armor_template(Piece::Helmet), SF_PA_HELMET_ARMOR);
        assert_eq!(armor_template(Piece::RightLeg), SF_PA_BODY_ARMOR);
    }

    #[test]
    fn stats_rescale_so_the_median_pa_set_is_the_median_spacesuit() {
        let fo4_rows = |r: &[(u32, u32)]| r.iter().flat_map(|(t, a)| [t.to_le_bytes(), a.to_le_bytes()].concat()).collect::<Vec<u8>>();
        let sf_rows = |r: &[(u32, u32)]| r.iter().flat_map(|(t, a)| [t.to_le_bytes(), a.to_le_bytes(), [0; 4]].concat()).collect::<Vec<u8>>();
        let data = |value: u32, weight: f32, health: u32| [value.to_le_bytes(), weight.to_le_bytes(), health.to_le_bytes()].concat();
        let fnam = |rating: u16| [&rating.to_le_bytes()[..], &[0; 6]].concat();
        // FO4 Armor_Power_T51_*: (value, weight, health, rating, energy) of helmet, torso, four limbs.
        let t51 = [(80, 12.0, 80, 140, 90), (180, 20.0, 320, 240, 160), (130, 15.0, 80, 90, 60), (130, 15.0, 80, 90, 60), (130, 15.0, 80, 90, 60), (130, 15.0, 80, 90, 60)];
        // Spacesuit_Mark1_Body.
        let template = (data(35410, 7.5, 0), fnam(128), sf_rows(&[(0x02_3190, 128), (0x06_0A81, 128)]));
        let (mut rating, mut value, mut weight, mut energy) = (0u32, 0u32, 0f32, 0u32);
        for (v, w, h, ar, en) in t51 {
            let fo4 = [(*b"DATA", data(v, w, h)), (*b"FNAM", fnam(ar)), (*b"DAMA", fo4_rows(&[(0x06_0A81, en), (0x06_0A85, 150)]))];
            let d = rescaled(b"DATA", &template.0, &fo4, &FO4_PA_SET).unwrap();
            assert_eq!(u32_le(&d, 8), Some(0), "Starfield armour has no condition");
            value += u32_le(&d, 0).unwrap();
            weight += f32::from_le_bytes(d[4..8].try_into().unwrap());
            let f = rescaled(b"FNAM", &template.1, &fo4, &FO4_PA_SET).unwrap();
            assert_eq!(f[2..], template.1[2..]);
            let r = u16::from_le_bytes([f[0], f[1]]) as u32;
            rating += r;
            let dama = rescaled(b"DAMA", &template.2, &fo4, &FO4_PA_SET).unwrap();
            assert_eq!(dama.len(), template.2.len(), "radiation drops, the rows stay the template's");
            assert_eq!(u32_le(&dama, 4), Some(r), "physical resistance = rating");
            energy += u32_le(&dama, 16).unwrap();
        }
        assert!((rating as f32 - SF_SUIT[RATING]).abs() <= 3.0, "{rating}");
        assert!((value as f32 - SF_SUIT[VALUE]).abs() <= 3.0, "{value}");
        assert!((weight - SF_SUIT[WEIGHT]).abs() < 0.01, "{weight}");
        assert_eq!(energy, 17 + 30 + 4 * 11, "energy keeps the FO4 energy/physical ratio");
        assert_eq!(rescaled(b"OBND", &[1, 2], &[], &FO4_PA_SET), None);
        assert_eq!(rescaled(b"FNAM", &template.1, &[], &FO4_PA_SET), None, "no FO4 rating: the template's stays");
    }
}
