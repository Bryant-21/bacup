//! The 43 phonemes in Fallout 4 LIP track order: track `i` of a LIP is phoneme `i`.

pub const COUNT: usize = 43;

#[allow(clippy::upper_case_acronyms)]
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Phoneme {
    IY,
    IH,
    EH,
    EY,
    AE,
    AA,
    AW,
    AY,
    AH,
    AO,
    OY,
    OW,
    UH,
    UW,
    ER,
    AX,
    S,
    SH,
    Z,
    ZH,
    F,
    TH,
    V,
    DH,
    M,
    N,
    NG,
    L,
    R,
    W,
    Y,
    HH,
    B,
    D,
    JH,
    G,
    P,
    T,
    K,
    CH,
    SIL,
    SHORTSIL,
    FLAP,
}

use Phoneme::*;

const ALL: [Phoneme; COUNT] = [
    IY, IH, EH, EY, AE, AA, AW, AY, AH, AO, OY, OW, UH, UW, ER, AX, S, SH, Z, ZH, F, TH, V, DH, M, N, NG, L, R, W, Y, HH, B, D, JH, G, P, T, K, CH, SIL,
    SHORTSIL, FLAP,
];

pub const NAMES: [&str; COUNT] = [
    "IY", "IH", "EH", "EY", "AE", "AA", "AW", "AY", "AH", "AO", "OY", "OW", "UH", "UW", "ER", "AX", "S", "SH", "Z", "ZH", "F", "TH", "V", "DH", "M", "N", "NG", "L",
    "R", "W", "Y", "HH", "B", "D", "JH", "G", "P", "T", "K", "CH", "SIL", "SHORTSIL", "FLAP",
];

/// How strongly each phoneme holds its shape against a short neighbour (0..1).
const DOMINANCE: [f32; COUNT] = [
    0.5, 0.4, 0.5, 0.5, 0.5, 0.5, 0.5, 0.5, 0.5, 0.5, 0.5, 0.5, 0.5, 0.6, 0.5, 0.5, 0.2, 0.75, 0.6, 0.75, 0.95, 0.95, 0.95, 0.95, 1.0, 0.35, 0.45, 0.4, 0.65, 0.85,
    0.65, 0.1, 1.0, 0.45, 0.75, 0.1, 1.0, 0.5, 0.1, 0.75, 0.05, 0.1, 0.5,
];

/// Seconds the curve peak sits before the phoneme starts.
const ANTICIPATION: [f32; COUNT] = [
    0.03, 0.03, 0.03, 0.03, 0.03, 0.03, 0.03, 0.03, 0.03, 0.03, 0.03, 0.03, 0.03, 0.03, 0.03, 0.03, 0.03, 0.03, 0.03, 0.03, 0.06, 0.03, 0.05, 0.03, 0.06, 0.03,
    0.03, 0.03, 0.03, 0.03, 0.03, 0.03, 0.06, 0.06, 0.05, 0.03, 0.06, 0.06, 0.03, 0.03, 0.03, 0.03, 0.03,
];

impl Phoneme {
    pub fn index(self) -> usize {
        self as usize
    }

    pub fn from_index(index: usize) -> Phoneme {
        ALL[index]
    }

    /// ARPAbet with optional stress digits, in any case; AX reads as AH.
    pub fn from_arpabet(text: &str) -> Option<Phoneme> {
        let name = text.trim_end_matches(|c: char| c.is_ascii_digit()).to_ascii_uppercase();
        if name == "AX" {
            return Some(AH);
        }
        NAMES.iter().position(|n| *n == name).map(Phoneme::from_index)
    }

    pub fn dominance(self) -> f32 {
        DOMINANCE[self.index()]
    }

    pub fn anticipation(self) -> f32 {
        ANTICIPATION[self.index()]
    }

    pub fn is_vowel(self) -> bool {
        self.index() <= AX.index()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_arpabet_strips_stress_folds_case_and_ax() {
        assert_eq!(Phoneme::from_arpabet("ah12"), Some(AH));
        assert_eq!(Phoneme::from_arpabet("AX0"), Some(AH));
        assert_eq!(Phoneme::from_arpabet("shortsil"), Some(SHORTSIL));
        assert_eq!(Phoneme::from_arpabet("A1A"), None);
        assert_eq!(Phoneme::from_arpabet(" AA"), None);
        assert_eq!(Phoneme::from_arpabet(""), None);
    }

}
