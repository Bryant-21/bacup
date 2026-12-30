use conv_translate::driver::Cand;
use conv_translate::world::World;

use super::fields::{edit, Entry, V};
use super::lane_a::{eid, key, FO4_MASTER};

/// Where a folder SOUN's files land: [`FOLDER_SLOTS`] fixed names that the Animation Bridge catalog stage fills from the source
/// folder. The namespace also keeps FNV/FO3 audio off FO4's own `Sound\FX\NPC\...` files, which the base-game copy dedup would
/// otherwise substitute.
pub const FOLDER_ROOT: &str = "data\\Sound\\B21Legacy";
/// shortcut: a folder with fewer files repeats them, one with more keeps the first 8; upgrade when a pass that can list
/// source assets runs before the plugin is written.
pub const FOLDER_SLOTS: usize = 8;

const STANDARD_DESCRIPTOR_TYPE: u32 = 0x1EEF_540A;
const RANDOM_FREQUENCY_SHIFT: u32 = 1 << 0;
const LOOP: u32 = 1 << 4;
const MENU_SOUND: u32 = 1 << 5;
const SOUND_2D: u32 = 1 << 6;
const DIALOGUE_SOUND: u32 = 1 << 8;
const ENVELOPE_FAST: u32 = 1 << 9;
const ENVELOPE_SLOW: u32 = 1 << 10;
#[cfg(test)]
const SOUND_2D_RADIUS: u32 = 1 << 11;
const AUDIO_CATEGORY_SFX: u32 = 0x0172A1;
const AUDIO_CATEGORY_UI: u32 = 0x064451;
const SOM_UI_DEFAULT: u32 = 0x0B75FB;
/// `AudioCategoryRadio` / `SOMStereo`: what every Diamond City Radio song SNDR uses, so a song plays through the receiver
/// like vanilla's.
const AUDIO_CATEGORY_RADIO: u32 = 0x021B16;
const SOM_STEREO: u32 = 0x07EDCA;
const SOM_DIALOGUE_3D_DEFAULT: u32 = 0x0B5184;
const DISTANCE_OUTPUT_MODELS: &[(u32, u32)] = &[(500, 0x099391), (800, 0x074808), (1_500, 0x05A28A), (3_000, 0x0ABEF3), (5_000, 0x03F77F), (10_000, 0x0B4248)];

#[derive(Clone, Copy)]
struct SoundData {
    max_attenuation: u8,
    frequency_adjustment: i8,
    flags: u32,
    static_attenuation_db: u16,
    priority: u8,
    /// TES4 SNDX start/stop hour (byte / 256 of a day); equal means always.
    hours: (u8, u8),
}

fn read_sound_data(entries: &[Entry], oblivion: bool) -> SoundData {
    let mut out = SoundData { max_attenuation: 10, frequency_adjustment: 0, flags: 0, static_attenuation_db: 0, priority: 128, hours: (0, 0) };
    let (mut short, mut extended) = (None, None);
    for e in entries {
        let Some(b) = e.raw().filter(|b| b.len() >= 12) else { continue };
        match &e.sig {
            b"SNDX" => short = Some(b),
            b"SNDD" => extended = Some(b),
            _ => {}
        }
    }
    if let Some(b) = extended.or(short) {
        out.max_attenuation = b[1];
        out.frequency_adjustment = b[2] as i8;
        out.flags = u32::from_le_bytes(b[4..8].try_into().unwrap());
        out.static_attenuation_db = if oblivion { u16::from_le_bytes([b[8], b[9]]) } else { i16::from_le_bytes([b[8], b[9]]).max(0) as u16 };
        if oblivion && extended.is_none() { out.hours = (b[10], b[11]); }
        if b.len() >= 28 {
            out.priority = i32::from_le_bytes(b[24..28].try_into().unwrap()).clamp(0, i32::from(u8::MAX)) as u8;
        }
    }
    if extended.is_none() {
        out.priority = entries
            .iter()
            .rev()
            .filter(|e| e.is(b"HNAM"))
            .find_map(|e| match e.v() {
                V::Int(v) => Some(v.clamp(0, i64::from(u8::MAX)) as u8),
                V::Uint(v) => Some(v.min(u64::from(u8::MAX)) as u8),
                V::Bytes(b) if b.len() >= 4 => Some(i32::from_le_bytes(b[0..4].try_into().unwrap()).clamp(0, i32::from(u8::MAX)) as u8),
                _ => None,
            })
            .unwrap_or(out.priority);
    }
    out
}

/// `data\Sound\B21Legacy\<game>\<folder>\NN.wav` for a folder FNAM (trailing `\` or no extension).
pub fn folder_slot_paths(source: &str, game: &str) -> Option<Vec<String>> {
    let normalized = source.trim().trim_matches('\0').replace('/', "\\");
    let folder = normalized.trim_matches('\\');
    let is_folder = normalized.ends_with('\\') || !folder.rsplit('\\').next().unwrap_or_default().contains('.');
    if !is_folder || folder.is_empty() || folder.contains(':') {
        return None;
    }
    let folder = folder.get(..6).filter(|p| p.eq_ignore_ascii_case("sound\\")).map_or(folder, |_| &folder[6..]);
    Some((0..FOLDER_SLOTS).map(|i| format!("{FOLDER_ROOT}\\{game}\\{folder}\\{i:02}.wav")).collect())
}

/// `data\Sound\<relative>`; an FNV/FO3 file (`root`) lands under its per-game root, `data\Sound\<root>\<relative>`, where the
/// sound stage copies it.
pub fn canonical_fo4_sound_path(source: &str, root: Option<&str>) -> Option<String> {
    let normalized = source.trim().trim_matches('\0').replace('/', "\\").trim_start_matches('\\').to_string();
    if normalized.is_empty() || normalized.contains(':') {
        return None;
    }
    let mut relative = normalized.as_str();
    for prefix in ["data\\sound\\", "sound\\"] {
        if relative.get(..prefix.len()).is_some_and(|v| v.eq_ignore_ascii_case(prefix)) {
            relative = &relative[prefix.len()..];
            break;
        }
    }
    if relative.is_empty() {
        return None;
    }
    let path = format!("data\\Sound\\{relative}");
    Some(match root {
        Some(root) => conv_core::legacy_assets::rooted_data_path(&path, root).into_owned(),
        None => path,
    })
}

fn output_model(data: SoundData, ui: bool) -> u32 {
    // 2D Radius is still bounded by its attenuation distance, so it takes a distance model; as UI it
    // played everywhere (the Potomac water loop under the whole Wasteland at height 10500).
    if ui || data.flags & (MENU_SOUND | SOUND_2D) != 0 {
        SOM_UI_DEFAULT
    } else if data.flags & DIALOGUE_SOUND != 0 {
        SOM_DIALOGUE_3D_DEFAULT
    } else {
        // TES4, FO3 and FNV all store the maximum attenuation distance in hundreds of units.
        let target = u32::from(data.max_attenuation).saturating_mul(100);
        DISTANCE_OUTPUT_MODELS.iter().min_by_key(|(d, _)| d.abs_diff(target)).map(|(_, id)| *id).unwrap()
    }
}

const GET_CURRENT_TIME: u16 = 18;

/// FO4 CTDA rows limiting a TES4 timed sound to its hours, `[start, stop)`, wrapping past midnight as an OR pair.
fn playback_hours(hours: (u8, u8)) -> Vec<Entry> {
    let (start, stop) = hours;
    if start == stop { return Vec::new(); }
    let row = |comparison: u8, or: bool, byte: u8| {
        let mut data = vec![(comparison << 5) | u8::from(or), 0, 0, 0];
        data.extend((f32::from(byte) * 24.0 / 256.0).to_le_bytes());
        data.extend(GET_CURRENT_TIME.to_le_bytes());
        // Padding, parameters 1-2, run on subject, no reference, then parameter 3 unset.
        data.extend([0; 18]);
        data.extend((-1i32).to_le_bytes());
        Entry::bytes(b"CTDA", &data)
    };
    // Comparisons: 3 is >=, 4 is <.
    vec![row(3, start > stop, start), row(4, false, stop)]
}

fn looping_value(flags: u32) -> u8 {
    if flags & LOOP != 0 {
        8
    } else if flags & ENVELOPE_FAST != 0 {
        16
    } else if flags & ENVELOPE_SLOW != 0 {
        32
    } else {
        0
    }
}

fn descriptor_data(data: SoundData) -> Vec<u8> {
    let (shift, variance) = if data.flags & RANDOM_FREQUENCY_SHIFT != 0 {
        (0, i16::from(data.frequency_adjustment).unsigned_abs().min(i8::MAX as u16) as u8)
    } else {
        (data.frequency_adjustment as u8, 0)
    };
    let mut b = vec![shift, variance, data.priority, 0];
    b.extend_from_slice(&data.static_attenuation_db.to_le_bytes());
    b
}

/// SOUN → SNDR (standard descriptor). It keeps its `EDID`: the Animation Bridge catalog resolves `Sound: <EditorID>` clip keys
/// and creature sound slots by it.
pub fn rewrite_legacy_sound_descriptor(world: &World, c: &mut Cand) {
    let editor_id = eid(c);
    let game = world.config.source_game.as_str();
    let oblivion = game == "oblivion";
    let root = conv_core::legacy_assets::legacy_asset_root(game);
    edit(c, |entries| {
        let paths: Vec<String> = entries
            .iter()
            .filter(|e| e.is(b"FNAM") && matches!(e.v(), V::Str(_)))
            .filter_map(|e| e.text())
            .flat_map(|text| folder_slot_paths(&text, game).unwrap_or_else(|| canonical_fo4_sound_path(&text, root).into_iter().collect()))
            .collect();
        let mut data = read_sound_data(entries, oblivion);
        data.static_attenuation_db = radio_song_attenuation(&paths, data.static_attenuation_db);
        let ui = editor_id.as_deref().is_some_and(|e| e.to_ascii_lowercase().starts_with("ui"))
            || paths.iter().any(|p| {
                let lower = p.to_ascii_lowercase();
                lower.contains("\\ui\\") || lower.contains("\\pipboy\\")
            });
        let song = is_radio_song(&paths);
        let category = if song { AUDIO_CATEGORY_RADIO } else if ui { AUDIO_CATEGORY_UI } else { AUDIO_CATEGORY_SFX };
        let mut out: Vec<Entry> = entries.iter().filter(|e| e.is(b"EDID")).cloned().collect();
        out.extend([Entry::uint(b"CNAM", STANDARD_DESCRIPTOR_TYPE), Entry::fk(b"GNAM", key(world, FO4_MASTER, category))]);
        out.extend(paths.iter().map(|p| Entry::str(b"ANAM", p)));
        out.push(Entry::fk(b"ONAM", key(world, FO4_MASTER, if song { SOM_STEREO } else { output_model(data, ui) })));
        out.extend(playback_hours(data.hours));
        out.push(Entry::bytes(b"LNAM", &[0, looping_value(data.flags), 0, 0]));
        out.push(Entry::bytes(b"BNAM", &descriptor_data(data)));
        *entries = out;
    });
    c.rec.sig = *b"SNDR";
}

/// FO3/FNV radio songs live under `sound\songs\radio\` (GNR, Enclave, Vault 101, Agatha's violin) and
/// `sound\songs\radionv\` (Radio New Vegas).
fn is_radio_song(paths: &[String]) -> bool {
    paths.iter().any(|p| p.to_ascii_lowercase().contains("\\songs\\radio"))
}

/// Radio New Vegas' files are mastered about 10 dB below Diamond City Radio's (-31 dB against -21 dB), and the Enclave songs
/// carry 6 dB more attenuation than every other station: both were nearly silent beside vanilla's stations.
fn radio_song_attenuation(paths: &[String], attenuation: u16) -> u16 {
    let in_folder = |folder: &str| paths.iter().any(|p| p.to_ascii_lowercase().contains(folder));
    if in_folder("\\songs\\radionv\\") {
        attenuation.saturating_sub(1_050)
    } else if in_folder("\\songs\\radio\\enclave\\") {
        attenuation.min(1_233)
    } else {
        attenuation
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn radius_limited_2d_sounds_keep_a_distance_model() {
        let data = SoundData { max_attenuation: 20, frequency_adjustment: 0, flags: LOOP | SOUND_2D_RADIUS, static_attenuation_db: 1454, priority: 90, hours: (0, 0) };
        assert!(DISTANCE_OUTPUT_MODELS.iter().any(|(_, id)| *id == output_model(data, false)));
        assert_eq!(output_model(SoundData { flags: SOUND_2D, ..data }, false), SOM_UI_DEFAULT);
        assert_eq!(output_model(SoundData { flags: MENU_SOUND, ..data }, false), SOM_UI_DEFAULT);
        {
            // FNV AMBDustDevilLPM (052188): SNDD max attenuation 31 = 3100 units (min 48 = 240); the dust devil
            // circles about 800 units from its ref, so SOMMono01500 left it audible only at the centre.
            let data = SoundData { max_attenuation: 31, frequency_adjustment: 0, flags: ENVELOPE_FAST, static_attenuation_db: 1762, priority: 128, hours: (0, 0) };
            assert_eq!(output_model(data, false), 0x0ABEF3, "SOMMono03000");
        }
    }

    #[test]
    fn quiet_stations_play_as_loud_as_vanilla_ones() {
        let at = |path: &str, attenuation| radio_song_attenuation(&[path.to_string()], attenuation);
        assert_eq!(at("data\\Sound\\fnv\\songs\\RadioNV\\MUS_Big_Iron.mp3", 1_233), 183);
        assert_eq!(at("data\\Sound\\fnv\\songs\\radionv\\mus_newvegasvalley.mp3", 0), 0);
        assert_eq!(at("data\\Sound\\fo3\\songs\\radio\\enclave\\mus_enclave_dixie.mp3", 1_850), 1_233);
        assert_eq!(at("data\\Sound\\fo3\\songs\\radio\\licensed\\mus_roybrown_butcher.mp3", 1_233), 1_233);
    }

    #[test]
    fn timed_sounds_play_only_in_their_hours() {
        let night = playback_hours((0xc4, 0x60));
        assert_eq!(night.len(), 2);
        assert_eq!(night[0].data[0], (3 << 5) | 1);
        assert_eq!(f32::from_le_bytes(night[0].data[4..8].try_into().unwrap()), 18.375);
        assert_eq!(u16::from_le_bytes([night[0].data[8], night[0].data[9]]), GET_CURRENT_TIME);
        assert_eq!((night[1].data[0], f32::from_le_bytes(night[1].data[4..8].try_into().unwrap())), (4 << 5, 9.0));
        assert!(night.iter().all(|row| row.data.len() == 32));
        let day = playback_hours((0x40, 0xdf));
        assert_eq!(day[0].data[0], 3 << 5);
        assert!(playback_hours((0, 0)).is_empty());
    }

    #[test]
    fn sound_paths_land_under_data_sound() {
        assert_eq!(canonical_fo4_sound_path("fx\\amb\\x.wav", None).as_deref(), Some("data\\Sound\\fx\\amb\\x.wav"));
        assert_eq!(canonical_fo4_sound_path("Sound/fx/x.wav", None).as_deref(), Some("data\\Sound\\fx\\x.wav"));
        assert_eq!(canonical_fo4_sound_path("c:\\x.wav", None), None);
        {
            assert_eq!(canonical_fo4_sound_path("fx\\amb\\x.wav", Some("fnv")).as_deref(), Some("data\\Sound\\fnv\\fx\\amb\\x.wav"));
            assert_eq!(canonical_fo4_sound_path("Sound/fx/x.wav", Some("fo3")).as_deref(), Some("data\\Sound\\fo3\\fx\\x.wav"));
            assert_eq!(canonical_fo4_sound_path("sound\\fnv\\fx\\x.wav", Some("fnv")).as_deref(), Some("data\\Sound\\fnv\\fx\\x.wav"), "no double prefix");
            assert!(is_radio_song(&canonical_fo4_sound_path("songs\\radionv\\mus_bluemoon.ogg", Some("fnv")).into_iter().collect::<Vec<_>>()));
        }
    }

    #[test]
    fn folder_sounds_become_namespaced_fixed_slots() {
        let slots = folder_slot_paths("fx\\npc\\deathclaw\\idle\\", "fnv").unwrap();
        assert_eq!(slots.len(), FOLDER_SLOTS);
        assert_eq!(slots[0], "data\\Sound\\B21Legacy\\fnv\\fx\\npc\\deathclaw\\idle\\00.wav");
        assert_eq!(slots[7], "data\\Sound\\B21Legacy\\fnv\\fx\\npc\\deathclaw\\idle\\07.wav");
        assert_eq!(folder_slot_paths("sound\\fx\\npc\\mirelurk\\attack", "fo3").unwrap()[1], "data\\Sound\\B21Legacy\\fo3\\fx\\npc\\mirelurk\\attack\\01.wav");
        assert_eq!(folder_slot_paths("fx\\npc\\deathclaw\\npc_deathclaw_conscious_lp.wav", "fnv"), None);
    }
}
