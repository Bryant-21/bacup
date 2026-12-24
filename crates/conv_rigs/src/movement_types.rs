//! Converted creature movement types (MOVT), shared by the FNV/FO3 and Skyrim creature paths. A race gets a vanilla FO4
//! MOVT when its forward walk and run are within [`ANALOG_TOLERANCE`] of the source clips' root speeds, else a MOVT
//! synthesized from those speeds (source-faithful speeds).

/// FO4 `SPED` order: left walk/run, right walk/run, forward walk/run, back walk/run (units per second).
pub type MovementSpeeds = [f32; 8];

pub const ANALOG_TOLERANCE: f32 = 0.2;

/// Fallout4.esm MOVTs with their forward walk / run, read from the ESM's SPED.
pub const FO4_GROUND_MOVEMENT_TYPES: &[(u32, &str, f32, f32)] = &[
    (0x03_580D, "NPC_Default_MT", 80.1, 370.0),
    (0x0D_20A7, "Behemoth_Default_MT", 98.45, 300.0),
    (0x02_C08D, "SuperMutant_MT", 105.0, 331.84),
    (0x01_E1EE, "Deathclaw_Default_MT", 132.58, 519.45),
    (0x0A_E46F, "Yaoguai_Default_MT", 112.43, 512.0),
    (0x0D_9C65, "Assaultron_Default_MT", 100.0, 400.0),
    (0x0C_9B0A, "MirelurkKing_Default_MT", 194.98, 359.94),
    (0x09_A694, "FEVHound_MT", 100.34, 545.46),
    (0x08_F4F7, "RadStag_Default_MT", 58.0, 500.0),
    (0x06_FAD3, "FeralGhoul_Default_MT", 53.17, 300.0),
    (0x02_4060, "Mirelurk_Default_MT", 60.71, 425.0),
    (0x18_F690, "Alien_Default_MT", 83.25, 345.74),
    (0x0E_75FF, "Gorilla_Default_MT", 48.0, 281.25),
    (0x05_5D28, "Wolf_Default_MT", 74.54, 555.56),
    (0x04_E5E0, "Dog_Default_MT", 94.66, 457.98),
    (0x02_0481, "Brahmin_Default_MT", 91.43, 426.66),
    (0x02_E00D, "Molerat_Default_MT", 118.77, 462.73),
    (0x06_0A9D, "RadScorpion_Default_MT", 158.93, 436.23),
];

/// Fallout4.esm flying MOVTs (forward walk / run).
pub const FO4_FLYING_MOVEMENT_TYPES: &[(u32, &str, f32, f32)] = &[
    (0x0D_8689, "Vertibird_Flying_MT", 300.0, 2200.0),
    (0x02_946A, "BloatFly_Default_MT", 256.0, 400.0),
    (0x05_FBB4, "Stingwing_Default_MT", 250.0, 450.0),
];

#[derive(Clone, Debug, PartialEq)]
pub enum MovementTypeChoice {
    /// A Fallout4.esm MOVT object id.
    Vanilla { local: u32, editor_id: &'static str },
    Synthesized(MovementSpeeds),
}

/// Whether a vanilla MOVT's forward walk and run are both within [`ANALOG_TOLERANCE`] of the source speeds.
pub fn within_tolerance(walk: f32, run: f32, source: &MovementSpeeds) -> bool {
    let close = |vanilla: f32, source: f32| (vanilla - source).abs() <= ANALOG_TOLERANCE * source;
    close(walk, source[4]) && close(run, source[5])
}

/// The closest vanilla MOVT of `candidates` (by the worse of the forward walk / run errors) when it is within
/// tolerance, else the source speeds.
pub fn nearest_vanilla(candidates: &[(u32, &'static str, f32, f32)], source: MovementSpeeds) -> MovementTypeChoice {
    let error = |walk: f32, run: f32| ((walk - source[4]).abs() / source[4]).max((run - source[5]).abs() / source[5]);
    candidates
        .iter()
        .filter(|(_, _, walk, run)| within_tolerance(*walk, *run, &source))
        .min_by(|a, b| error(a.2, a.3).total_cmp(&error(b.2, b.3)))
        .map_or(MovementTypeChoice::Synthesized(source), |&(local, editor_id, ..)| MovementTypeChoice::Vanilla { local, editor_id })
}

/// The 112-byte FO4 SPED of a synthesized MOVT: (standing, walk, run, sprint) for left, right, forward, back, then
/// pitch, roll and yaw rates. Rotation rates are Deathclaw_Default_MT's (pi rad/s); sprint equals run (bridged
/// creatures without a sprint clip refuse sprint) except the forward sprint of a gait that has one.
pub fn sped_bytes(speeds: &MovementSpeeds, forward_sprint: Option<f32>) -> Vec<u8> {
    let mut floats = Vec::with_capacity(28);
    for direction in 0..4 {
        let (walk, run) = (speeds[direction * 2], speeds[direction * 2 + 1]);
        let sprint = if direction == 2 { forward_sprint.unwrap_or(run) } else { run };
        floats.extend([0.0, walk, run, sprint]);
    }
    floats.extend([std::f32::consts::PI; 12]);
    floats.iter().flat_map(|value: &f32| value.to_le_bytes()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sped_is_the_vanilla_112_byte_layout() {
        let bytes = sped_bytes(&[1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0], None);
        assert_eq!(bytes.len(), 112);
        let float = |index: usize| f32::from_le_bytes(bytes[index * 4..index * 4 + 4].try_into().unwrap());
        assert_eq!([float(9), float(10), float(11), float(13), float(14)], [5.0, 6.0, 6.0, 7.0, 8.0]);
        assert_eq!(float(27), std::f32::consts::PI);
        let sprinting = sped_bytes(&[1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0], Some(9.0));
        assert_eq!(sprinting[44..48], 9.0f32.to_le_bytes());
        assert_eq!(sprinting[..44], bytes[..44]);
        assert_eq!(sprinting[48..], bytes[48..]);
    }
}
