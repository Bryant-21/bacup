//! `normalize_fo76_weather`: FO76 WTHR -> FO4 lighting and fog. FO76 weathers keep a green placeholder in the
//! DALC directional-ambient Y+ colour and FO76 fog height ranges; both are replaced from the Commonwealth
//! weather of the same kind, picked from the EditorID.

use crate::Sig;

const CLEAR_FOG_NEAR_FLOOR: f32 = 6_000.0;
const CLEAR_FOG_FAR_FLOOR: f32 = 600_000.0;
const FO76_GREEN_YPLUS: [u8; 3] = [0x05, 0xBC, 0x41];

const COMMONWEALTH_CLEAR_YPLUS: [[u8; 3]; 8] = [
    [0x22, 0x26, 0x2D],
    [0x52, 0x60, 0x6F],
    [0x25, 0x2B, 0x37],
    [0x0E, 0x14, 0x1B],
    [0x20, 0x24, 0x2B],
    [0x43, 0x4C, 0x5A],
    [0x3F, 0x48, 0x57],
    [0x16, 0x19, 0x1E],
];
const COMMONWEALTH_FOGGY_YPLUS: [[u8; 3]; 8] = [
    [0x17, 0x20, 0x27],
    [0x45, 0x59, 0x64],
    [0x17, 0x20, 0x27],
    [0x14, 0x1F, 0x25],
    [0x13, 0x1D, 0x25],
    [0x49, 0x51, 0x5C],
    [0x4D, 0x56, 0x61],
    [0x13, 0x1D, 0x25],
];
const COMMONWEALTH_MISTY_YPLUS: [[u8; 3]; 8] = [
    [0x1D, 0x25, 0x30],
    [0x4C, 0x5B, 0x66],
    [0x1B, 0x22, 0x2C],
    [0x10, 0x18, 0x1C],
    [0x14, 0x1D, 0x23],
    [0x46, 0x52, 0x5F],
    [0x46, 0x52, 0x5F],
    [0x14, 0x1D, 0x23],
];
const COMMONWEALTH_RAIN_YPLUS: [[u8; 3]; 8] = [
    [0x16, 0x1C, 0x20],
    [0x22, 0x2A, 0x2E],
    [0x16, 0x1C, 0x20],
    [0x09, 0x0D, 0x0F],
    [0x0A, 0x0E, 0x10],
    [0x1E, 0x23, 0x28],
    [0x1E, 0x23, 0x28],
    [0x0A, 0x0E, 0x10],
];
const COMMONWEALTH_OVERCAST_YPLUS: [[u8; 3]; 8] = [
    [0x13, 0x1B, 0x20],
    [0x23, 0x2F, 0x36],
    [0x13, 0x1B, 0x20],
    [0x07, 0x0A, 0x0C],
    [0x0D, 0x13, 0x16],
    [0x1C, 0x24, 0x2D],
    [0x1C, 0x24, 0x2D],
    [0x0D, 0x13, 0x16],
];
const COMMONWEALTH_RADSTORM_YPLUS: [[u8; 3]; 8] = [
    [0x12, 0x15, 0x0F],
    [0x15, 0x15, 0x0F],
    [0x12, 0x15, 0x0F],
    [0x10, 0x13, 0x0E],
    [0x12, 0x15, 0x0F],
    [0x12, 0x15, 0x0F],
    [0x12, 0x15, 0x0F],
    [0x12, 0x15, 0x0F],
];
const NUKA_WORLD_DUST_YPLUS: [[u8; 3]; 8] = [
    [0x19, 0x1D, 0x22],
    [0x3A, 0x49, 0x4E],
    [0x19, 0x1D, 0x22],
    [0x19, 0x1D, 0x22],
    [0x19, 0x1D, 0x22],
    [0x2D, 0x36, 0x3F],
    [0x2D, 0x36, 0x3F],
    [0x19, 0x1D, 0x22],
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Profile {
    None,
    Clear,
    Fog,
    Misty,
    Rain,
    Overcast,
    Radstorm,
    Dusty,
}

fn height_ranges(profile: Profile) -> Option<[f32; 4]> {
    match profile {
        Profile::Clear | Profile::Dusty => Some([25_000.0, 10_000.0, 15_000.0, 10_000.0]),
        Profile::Fog | Profile::Radstorm => Some([10_000.0; 4]),
        Profile::Misty => Some([10_000.0, 10_000.0, 15_000.0, 10_000.0]),
        Profile::Rain | Profile::Overcast => Some([15_000.0, 15_000.0, 10_000.0, 10_000.0]),
        Profile::None => None,
    }
}

fn dalc_yplus(profile: Profile) -> &'static [[u8; 3]; 8] {
    match profile {
        Profile::Clear | Profile::None => &COMMONWEALTH_CLEAR_YPLUS,
        Profile::Fog => &COMMONWEALTH_FOGGY_YPLUS,
        Profile::Misty => &COMMONWEALTH_MISTY_YPLUS,
        Profile::Rain => &COMMONWEALTH_RAIN_YPLUS,
        Profile::Overcast => &COMMONWEALTH_OVERCAST_YPLUS,
        Profile::Radstorm => &COMMONWEALTH_RADSTORM_YPLUS,
        Profile::Dusty => &NUKA_WORLD_DUST_YPLUS,
    }
}

pub fn normalize_fo76_weather(subs: &mut [(Sig, Vec<u8>)]) -> bool {
    let profile = subs
        .iter()
        .find(|(sig, _)| sig == b"EDID")
        .and_then(|(_, data)| std::str::from_utf8(data).ok())
        .map_or(Profile::None, profile);
    let mut changed = false;
    let mut dalc_period = 0;
    for (sig, data) in subs.iter_mut() {
        match &*sig {
            b"DALC" => {
                changed |= normalize_dalc(data, profile, dalc_period);
                dalc_period += 1;
            }
            b"FNAM" => changed |= normalize_fog(data, profile),
            _ => {}
        }
    }
    changed
}

fn normalize_dalc(data: &mut [u8], profile: Profile, period: usize) -> bool {
    if data.len() < 29 || data[8..11] != FO76_GREEN_YPLUS {
        return false;
    }
    let Some(replacement) = dalc_yplus(profile).get(period) else { return false };
    data[8..11].copy_from_slice(replacement);
    true
}

fn normalize_fog(data: &mut [u8], profile: Profile) -> bool {
    if data.len() < 16 {
        return false;
    }
    let long = data.len() >= 72;
    let mut changed = false;
    let mut set = |at: usize, keep: &dyn Fn(f32) -> bool, value: f32| {
        let current = f32::from_le_bytes(data[at..at + 4].try_into().unwrap());
        if !keep(current) {
            data[at..at + 4].copy_from_slice(&value.to_le_bytes());
            changed = true;
        }
    };
    if profile == Profile::Clear {
        for (at, floor) in [(0, CLEAR_FOG_NEAR_FLOOR), (4, CLEAR_FOG_FAR_FLOOR), (8, CLEAR_FOG_NEAR_FLOOR), (12, CLEAR_FOG_FAR_FLOOR)] {
            set(at, &|v| v.is_nan() || v >= floor, floor);
        }
    }
    if long
        && let Some(ranges) = height_ranges(profile)
    {
        for (at, value) in [36, 44, 60, 68].into_iter().zip(ranges) {
            set(at, &|v| v == value, value);
        }
    }
    changed
}

fn profile(editor_id: &str) -> Profile {
    let has_clear_word = contains_word_start(editor_id, "clear");
    let id = editor_id.to_ascii_lowercase();
    let any = |needles: &[&str]| needles.iter().any(|n| id.contains(n));
    if id.contains("off") {
        Profile::None
    } else if any(&["radstorm", "nuke", "nukastorm", "corrupt"]) {
        Profile::Radstorm
    } else if any(&["ash", "desert", "sand", "outwaste"]) {
        Profile::Dusty
    } else if any(&["mistyrainy", "rain", "thunderstorm"]) {
        Profile::Rain
    } else if any(&["fog", "flooded"]) {
        Profile::Fog
    } else if any(&["misty", "pollen", "mothman"]) {
        Profile::Misty
    } else if has_clear_word || any(&["fireworks", "fallfoliage", "bigbloom", "aurora"]) {
        Profile::Clear
    } else if any(&["overcast", "storm", "snow"]) {
        Profile::Overcast
    } else {
        Profile::None
    }
}

/// EditorIDs are CamelCase, so a word starts at an uppercase letter or after a non-letter; this keeps
/// "Clear" from matching inside "Nuclear".
fn contains_word_start(editor_id: &str, word: &str) -> bool {
    let bytes = editor_id.as_bytes();
    editor_id
        .to_ascii_lowercase()
        .match_indices(word)
        .any(|(at, _)| at == 0 || bytes[at].is_ascii_uppercase() || !bytes[at - 1].is_ascii_alphabetic())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn floats(values: &[f32]) -> Vec<u8> {
        values.iter().flat_map(|v| v.to_le_bytes()).collect()
    }

    fn weather(editor_id: &str, dalc: Vec<u8>, fog: &[f32]) -> Vec<(Sig, Vec<u8>)> {
        vec![(*b"EDID", [editor_id.as_bytes(), b"\0"].concat()), (*b"DALC", dalc), (*b"FNAM", floats(fog))]
    }

    fn fog(subs: &[(Sig, Vec<u8>)]) -> Vec<f32> {
        let data = &subs.iter().find(|(s, _)| s == b"FNAM").unwrap().1;
        data.chunks_exact(4).map(|v| f32::from_le_bytes(v.try_into().unwrap())).collect()
    }

    #[test]
    fn fo76_green_dalc_yplus_replaced_from_profile_donor() {
        let mut sunrise = vec![0; 32];
        sunrise[8..11].copy_from_slice(&[100, 100, 100]);
        let mut day = sunrise.clone();
        day[8..11].copy_from_slice(&FO76_GREEN_YPLUS);
        let mut subs = weather("NewWeatherClear_i", sunrise, &[6_000.0; 6]);
        subs.insert(2, (*b"DALC", day));
        assert!(normalize_fo76_weather(&mut subs));
        assert_eq!(&subs[1].1[8..11], &[100, 100, 100]);
        assert_eq!(&subs[2].1[8..11], &[82, 96, 111]);
        assert!(!normalize_fo76_weather(&mut subs));

        for (profile, expected) in [
            (Profile::None, [82, 96, 111]),
            (Profile::Clear, [82, 96, 111]),
            (Profile::Fog, [69, 89, 100]),
            (Profile::Misty, [76, 91, 102]),
            (Profile::Rain, [34, 42, 46]),
            (Profile::Overcast, [35, 47, 54]),
            (Profile::Radstorm, [21, 21, 15]),
            (Profile::Dusty, [58, 73, 78]),
        ] {
            let mut dalc = vec![0; 32];
            dalc[8..11].copy_from_slice(&FO76_GREEN_YPLUS);
            assert!(normalize_dalc(&mut dalc, profile, 1));
            assert_eq!(&dalc[8..11], &expected);
        }

        let mut subs = weather("ATX_Weather_Clear", vec![0; 28], &[6_000.0; 6]);
        subs[2].1 = vec![0; 15];
        assert!(!normalize_fo76_weather(&mut subs));
    }

    #[test]
    fn clear_weather_fog_distances_are_floored_never_lowered() {
        let mut subs = weather("NewWeatherClear_i", vec![0; 29], &[500.0, 135_000.0, 500.0, 100_000.0, 1.0, 0.5]);
        assert!(normalize_fo76_weather(&mut subs));
        assert_eq!(fog(&subs), [6_000.0, 600_000.0, 6_000.0, 600_000.0, 1.0, 0.5]);

        let mut subs =
            weather("Shelters_Weather_Flatlands_Clear", vec![0; 29], &[69_000.0, 200_000.0, 800.0, 650_000.0, 1.0, 0.5]);
        assert!(normalize_fo76_weather(&mut subs));
        assert_eq!(fog(&subs), [69_000.0, 600_000.0, 6_000.0, 650_000.0, 1.0, 0.5]);
    }

    #[test]
    fn replaces_height_ranges_with_fo4_profile_donors() {
        let source = [
            6_000.0, 600_000.0, 6_000.0, 600_000.0, 1.0, 0.7, 0.5, 0.85, 4_000.0, 8_000.0, 4_000.0, 8_000.0, 0.7, 0.975,
            4_000.0, 5_000.0, 4_000.0, 7_000.0,
        ];
        for (editor_id, expected) in [
            ("NewWeatherClear_i", [25_000.0, 10_000.0, 15_000.0, 10_000.0]),
            ("Burn_DesertSandStormWeather", [25_000.0, 10_000.0, 15_000.0, 10_000.0]),
            ("NewWeatherFoggy", [10_000.0; 4]),
            ("NewWeatherMisty", [10_000.0, 10_000.0, 15_000.0, 10_000.0]),
            ("NewWeatherRain", [15_000.0, 15_000.0, 10_000.0, 10_000.0]),
            ("NewWeatherOvercast", [15_000.0, 15_000.0, 10_000.0, 10_000.0]),
            ("NewWeatherRadstorm", [10_000.0; 4]),
        ] {
            let mut subs = weather(editor_id, vec![0; 29], &source);
            assert!(normalize_fo76_weather(&mut subs), "{editor_id}");
            let fog = fog(&subs);
            assert_eq!([fog[9], fog[11], fog[15], fog[17]], expected, "{editor_id}");
            assert_eq!(
                [fog[8], fog[10], fog[12], fog[13], fog[14], fog[16]],
                [source[8], source[10], source[12], source[13], source[14], source[16]]
            );
        }
        let mut subs = weather("Babylon_WeatherSear", vec![0; 29], &source);
        assert!(!normalize_fo76_weather(&mut subs));
        assert_eq!(fog(&subs), source);
    }
}
