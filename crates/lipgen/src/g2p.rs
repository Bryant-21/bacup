//! Transcript -> phoneme words: the pronunciations the vanilla LIPs use
//! (`data/vanilla_words.dict`, `examples/build_lexicon.rs`) first, then the vendored CMUdict
//! (`data/cmudict.dict.gz`, BSD-2-Clause, see `data/CMUDICT_LICENSE`) overlaid with FO4 proper nouns,
//! then letter-to-sound rules for anything still missing.

use std::collections::HashMap;
use std::io::Read;

use crate::phoneme::Phoneme;

const CMUDICT_GZ: &[u8] = include_bytes!("../data/cmudict.dict.gz");

const FO4_WORDS: &str = include_str!("../data/fo4_words.dict");

/// Vanilla LIP pronunciations, in surface form (diphthongs split, no HH, FLAP where the vanilla LIPs have it).
const VANILLA_WORDS: &str = include_str!("../data/vanilla_words.dict");

pub struct Lexicon {
    words: HashMap<String, Vec<Phoneme>>,
    variants: HashMap<String, Vec<Vec<Phoneme>>>,
}

impl Default for Lexicon {
    fn default() -> Self {
        let mut lexicon = Self::without_vanilla_words();
        lexicon.load_cmudict(VANILLA_WORDS);
        for line in VANILLA_WORDS.lines().filter(|l| !l.starts_with(";;;")) {
            let mut parts = line.split_whitespace();
            let Some((word, _)) = parts.next().and_then(|w| w.strip_suffix(')')).and_then(|w| w.split_once('(')) else { continue };
            if let Some(phones) = parts.map(Phoneme::from_arpabet).collect::<Option<Vec<_>>>().filter(|p| !p.is_empty()) {
                lexicon.variants.entry(word.to_lowercase()).or_default().push(phones);
            }
        }
        lexicon
    }
}

impl Lexicon {
    pub fn without_vanilla_words() -> Self {
        let mut text = String::new();
        flate2::read::GzDecoder::new(CMUDICT_GZ).read_to_string(&mut text).expect("vendored cmudict is valid gzip");
        let mut lexicon = Self { words: HashMap::with_capacity(140_000), variants: HashMap::new() };
        lexicon.load_cmudict(&text);
        lexicon.load_cmudict(FO4_WORDS);
        lexicon
    }

    /// Adds a CMUdict-format file (`word PH1 PH2 ... # comment`, `;;;` comment lines, `word(2)`
    /// variants skipped so the first pronunciation wins). Later files override earlier ones.
    pub fn load_cmudict(&mut self, text: &str) {
        for line in text.lines().filter(|l| !l.starts_with(";;;")) {
            let line = line.split('#').next().unwrap_or("");
            if !line.split_whitespace().next().is_some_and(|w| w.ends_with(')')) {
                self.insert_line(line);
            }
        }
    }

    pub fn contains(&self, word: &str) -> bool {
        self.words.contains_key(word)
    }

    fn insert_line(&mut self, line: &str) {
        let mut parts = line.split_whitespace();
        let Some(word) = parts.next() else { return };
        let phones: Option<Vec<Phoneme>> = parts.map(Phoneme::from_arpabet).collect();
        if let Some(phones) = phones.filter(|p| !p.is_empty()) {
            self.words.insert(word.to_lowercase(), phones);
        }
    }

    /// Each spoken word's phonemes, in order; a vanilla context entry (`word@LR`) overrides the word's
    /// own pronunciation.
    pub fn transcribe(&self, text: &str) -> Vec<Word> {
        let mut words: Vec<(String, Word)> = Vec::new();
        let mut pause = false;
        for token in normalize(text) {
            if token == PAUSE {
                pause = true;
                continue;
            }
            let phonemes = self.word(&token);
            if !phonemes.is_empty() {
                words.push((token, Word::new(phonemes, pause && !words.is_empty())));
                pause = false;
            }
        }
        let surfaces: Vec<Vec<Phoneme>> = words.iter().map(|(_, w)| crate::align::surface(&w.phonemes)).collect();
        let mut out: Vec<Word> = Vec::with_capacity(words.len());
        for (i, (token, word)) in words.iter().enumerate() {
            let prev = (i > 0 && !word.pause_before).then(|| &surfaces[i - 1][..]);
            let next = words.get(i + 1).filter(|(_, n)| !n.pause_before).map(|_| &surfaces[i + 1][..]);
            let phonemes = self.words.get(&context_key(token, prev, next)).cloned().unwrap_or_else(|| word.phonemes.clone());
            let chosen = crate::align::surface(&phonemes);
            let mut variants: Vec<Vec<Phoneme>> = self.variants.get(token).into_iter().flatten().filter(|v| crate::align::surface(v) != chosen).cloned().collect();
            if crate::align::surface(&word.phonemes) != chosen {
                variants.insert(0, word.phonemes.clone());
            }
            out.push(Word { phonemes, variants, pause_before: word.pause_before });
        }
        out
    }

    pub fn word(&self, word: &str) -> Vec<Phoneme> {
        if let Some(phones) = self.words.get(word) {
            return phones.clone();
        }
        for (suffix, tail) in [("'s", None), ("'ll", Some(&[Phoneme::L][..])), ("'re", Some(&[Phoneme::R][..])), ("'ve", Some(&[Phoneme::V][..])), ("'d", Some(&[Phoneme::D][..])), ("n't", Some(&[Phoneme::N, Phoneme::T][..]))] {
            if let Some(stem) = word.strip_suffix(suffix).filter(|s| !s.is_empty()) {
                let mut phones = self.word(stem);
                match tail {
                    Some(tail) => phones.extend_from_slice(tail),
                    None => phones.push(plural_ending(phones.last().copied())),
                }
                return phones;
            }
        }
        // Dropped g ("somethin'", the apostrophe already trimmed): the -ing word with NG -> N.
        if let Some(mut phones) = word.ends_with("in").then(|| self.words.get(&format!("{word}g")).cloned()).flatten() {
            if phones.last() == Some(&Phoneme::NG) {
                *phones.last_mut().unwrap() = Phoneme::N;
            }
            return phones;
        }
        letter_to_sound(&word.replace('\'', ""))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Word {
    pub phonemes: Vec<Phoneme>,
    /// Other pronunciations the vanilla LIPs use for the word; the aligner picks one acoustically.
    pub variants: Vec<Vec<Phoneme>>,
    pub pause_before: bool,
}

impl Word {
    pub fn new(phonemes: Vec<Phoneme>, pause_before: bool) -> Self {
        Self { phonemes, variants: Vec::new(), pause_before }
    }
}

pub const PAUSE: &str = "|";

/// `word@LR`: the word with the class of its neighbouring phonemes, L = previous word's last, R =
/// next word's first (`v` vowel, `c` consonant, `p` a pause or the line edge, passed as None).
pub fn context_key(word: &str, prev: Option<&[Phoneme]>, next: Option<&[Phoneme]>) -> String {
    let class = |p: Option<&Phoneme>| match p {
        None => 'p',
        Some(p) if p.is_vowel() => 'v',
        Some(_) => 'c',
    };
    format!("{word}@{}{}", class(prev.and_then(|p| p.last())), class(next.and_then(|p| p.first())))
}

/// Lowercase words and `PAUSE` marks at clause punctuation; stage directions in {} [] <> are dropped, numbers spelled
/// out. Text in *asterisks* stays, since the vanilla LIPs voice it.
pub fn normalize(text: &str) -> Vec<String> {
    let mut clean = String::with_capacity(text.len());
    let mut depth = 0;
    for c in text.chars() {
        match c {
            '{' | '[' | '<' => depth += 1,
            '}' | ']' | '>' => depth = (depth - 1).max(0),
            '*' => clean.push_str(" | "),
            _ if depth > 0 => {}
            c if c.is_alphanumeric() || c == '\'' || c == '\u{2019}' => clean.extend(c.to_lowercase().map(|c| if c == '\u{2019}' { '\'' } else { c })),
            '.' | ',' | '!' | '?' | ';' | ':' | '\u{2014}' | '\u{2026}' => clean.push_str(" | "),
            _ => clean.push(' '),
        }
    }
    clean
        .split_whitespace()
        .map(|w| if w == PAUSE { w } else { w.trim_matches('\'') })
        .filter(|w| !w.is_empty())
        .flat_map(|w| match w.parse::<u32>() {
            Ok(n) => number_words(n),
            Err(_) => vec![w.to_string()],
        })
        .collect()
}

fn number_words(n: u32) -> Vec<String> {
    const ONES: [&str; 20] = ["zero", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten", "eleven", "twelve", "thirteen", "fourteen", "fifteen", "sixteen", "seventeen", "eighteen", "nineteen"];
    const TENS: [&str; 10] = ["", "", "twenty", "thirty", "forty", "fifty", "sixty", "seventy", "eighty", "ninety"];
    let mut out = Vec::new();
    let push_below_100 = |n: u32, out: &mut Vec<String>| {
        if n < 20 {
            out.push(ONES[n as usize].into());
        } else {
            out.push(TENS[(n / 10) as usize].into());
            if !n.is_multiple_of(10) {
                out.push(ONES[(n % 10) as usize].into());
            }
        }
    };
    if n >= 1_000_000 {
        return n.to_string().chars().map(|d| ONES[d.to_digit(10).unwrap() as usize].to_string()).collect();
    }
    if n >= 1000 {
        out.extend(number_words(n / 1000));
        out.push("thousand".into());
        if n.is_multiple_of(1000) {
            return out;
        }
    }
    let rest = n % 1000;
    if rest >= 100 {
        push_below_100(rest / 100, &mut out);
        out.push("hundred".into());
    }
    if !rest.is_multiple_of(100) || n == 0 {
        push_below_100(rest % 100, &mut out);
    }
    out
}

fn plural_ending(last: Option<Phoneme>) -> Phoneme {
    use Phoneme::*;
    match last {
        Some(P | T | K | F | TH | HH) => S,
        Some(S | Z | SH | ZH | CH | JH) => Z,
        _ => Z,
    }
}

fn is_vowel_letter(c: u8) -> bool {
    matches!(c, b'a' | b'e' | b'i' | b'o' | b'u')
}

pub fn letter_to_sound(word: &str) -> Vec<Phoneme> {
    use Phoneme::*;
    let w: Vec<u8> = word.bytes().filter(u8::is_ascii_alphabetic).map(|b| b.to_ascii_lowercase()).collect();
    let n = w.len();
    let at = |i: usize| w.get(i).copied().unwrap_or(b' ');
    let rest = |i: usize, s: &str| w[i..].starts_with(s.as_bytes());
    let mut out: Vec<Phoneme> = Vec::new();
    let (stem_len, ending) = if n > 3 && rest(n - 2, "ed") && !is_vowel_letter(at(n - 3)) {
        (n - 2, Some(b'd'))
    } else if n > 3 && rest(n - 2, "es") && matches!(at(n - 3), b's' | b'x' | b'z' | b'h') {
        (n - 2, Some(b's'))
    } else {
        (n, None)
    };
    let magic_e = |i: usize| -> bool {
        stem_len >= 3 && at(stem_len - 1) == b'e' && i + 2 == stem_len - 1 && !is_vowel_letter(at(i + 1)) && at(i + 1) != b'r'
    };
    let soft = |c: u8| matches!(c, b'e' | b'i' | b'y');
    let mut i = 0;
    while i < stem_len {
        let c = at(i);
        let rules: &[(&str, &[Phoneme])] = &[
            ("tion", &[SH, AH, N]), ("sion", &[ZH, AH, N]), ("ture", &[CH, ER]), ("ough", &[AO]), ("augh", &[AO]),
            ("eigh", &[EY]), ("igh", &[AY]), ("tch", &[CH]), ("dge", &[JH]), ("air", &[EH, R]), ("ear", &[IH, R]),
            ("sch", &[S, K]), ("ch", &[CH]), ("sh", &[SH]), ("th", &[TH]), ("ph", &[F]), ("wh", &[W]), ("ck", &[K]),
            ("ng", &[NG]), ("nk", &[NG, K]), ("qu", &[K, W]), ("ee", &[IY]), ("ea", &[IY]), ("oo", &[UW]),
            ("ou", &[AW]), ("oa", &[OW]), ("oi", &[OY]), ("oy", &[OY]), ("ai", &[EY]), ("ay", &[EY]), ("au", &[AO]),
            ("aw", &[AO]), ("ei", &[EY]), ("ue", &[UW]), ("ew", &[UW]), ("ar", &[AA, R]), ("or", &[AO, R]),
            ("er", &[ER]), ("ir", &[ER]), ("ur", &[ER]),
        ];
        if i == 0 && (rest(0, "kn") || rest(0, "wr") || rest(0, "gn")) {
            i += 1;
            continue;
        }
        if rest(i, "ow") {
            out.push(if i + 2 >= stem_len { OW } else { AW });
            i += 2;
            continue;
        }
        if rest(i, "ey") && i + 2 >= stem_len {
            out.push(IY);
            i += 2;
            continue;
        }
        if rest(i, "gh") {
            if i == 0 {
                out.push(G);
            }
            i += 2;
            continue;
        }
        if let Some((pattern, phones)) = rules.iter().find(|(p, _)| i + p.len() <= stem_len && rest(i, p)) {
            out.extend_from_slice(phones);
            i += pattern.len();
            continue;
        }
        let next = at(i + 1);
        let silent_mb = c == b'b' && i + 1 == stem_len && i > 0 && at(i - 1) == b'm';
        if silent_mb || (c == next && !is_vowel_letter(c)) {
            i += 1;
            continue;
        }
        match c {
            b'a' | b'e' | b'i' | b'o' | b'u' => {
                if c == b'e' && i + 1 == stem_len && stem_len > 2 && ending.is_none() {
                } else if magic_e(i) {
                    out.push(match c { b'a' => EY, b'e' => IY, b'i' => AY, b'o' => OW, _ => UW });
                } else if i + 1 == stem_len && c != b'e' {
                    out.push(match c { b'a' => AA, b'i' => IY, b'o' => OW, _ => UW });
                } else {
                    out.push(match c { b'a' => AE, b'e' => EH, b'i' => IH, b'o' => AA, _ => AH });
                }
            }
            b'y' => out.push(if i == 0 {
                Y
            } else if i + 1 == stem_len {
                if stem_len <= 3 { AY } else { IY }
            } else {
                IH
            }),
            b'c' => out.push(if soft(next) { S } else { K }),
            b'g' => out.push(if soft(next) && i + 1 < stem_len - 1 { JH } else { G }),
            b's' => out.push(if i > 0 && is_vowel_letter(at(i - 1)) && (is_vowel_letter(next) || i + 1 == stem_len) { Z } else { S }),
            b'x' => out.extend_from_slice(&[K, S]),
            b'b' => out.push(B),
            b'd' => out.push(D),
            b'f' => out.push(F),
            b'h' => out.push(HH),
            b'j' => out.push(JH),
            b'k' => out.push(K),
            b'l' => out.push(L),
            b'm' => out.push(M),
            b'n' => out.push(N),
            b'p' => out.push(P),
            b'r' => out.push(R),
            b't' => out.push(T),
            b'v' => out.push(V),
            b'w' => out.push(W),
            b'z' => out.push(Z),
            _ => {}
        }
        i += 1;
    }
    match ending {
        Some(b'd') => out.extend_from_slice(match at(n - 3) {
            b't' | b'd' => &[IH, D],
            b'p' | b'k' | b's' | b'f' | b'x' | b'h' => &[T],
            _ => &[D],
        }),
        Some(_) => out.extend_from_slice(&[IH, Z]),
        None => {}
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use Phoneme::*;

    #[test]
    fn rules_cover_common_patterns() {
        assert_eq!(letter_to_sound("make"), vec![M, EY, K]);
        assert_eq!(letter_to_sound("ship"), vec![SH, IH, P]);
        assert_eq!(letter_to_sound("nation"), vec![N, AE, SH, AH, N]);
        assert_eq!(letter_to_sound("lamb"), vec![L, AE, M]);
        assert_eq!(letter_to_sound("wanted"), vec![W, AE, N, T, IH, D]);
        assert_eq!(letter_to_sound("knight"), vec![N, AY, T]);
        assert_eq!(letter_to_sound("city"), vec![S, IH, T, IY]);
    }

    #[test]
    fn transcribes_text_with_directions_numbers_and_contractions() {
        let lexicon = Lexicon::without_vanilla_words();
        let words = lexicon.transcribe("{laughs} I'm here, 21 raiders' guns!");
        let phones: Vec<&[Phoneme]> = words.iter().map(|w| &w.phonemes[..]).collect();
        assert_eq!(phones[..4], [&[AY, M][..], &[HH, IY, R], &[T, W, EH, N, T, IY], &[W, AH, N]]);
        assert_eq!(words.len(), 6);
        let pauses: Vec<bool> = words.iter().map(|w| w.pause_before).collect();
        assert_eq!(pauses, [false, false, true, false, false, false]);
    }

    #[test]
    fn starred_text_is_spoken_and_contexts_key_on_neighbours() {
        assert_eq!(normalize("*sighs* {laughs} Fine."), ["|", "sighs", "|", "fine", "|"]);
        assert_eq!(context_key("the", Some(&[T, UW]), Some(&[AE, P])), "the@vv");
        assert_eq!(context_key("the", None, Some(&[K])), "the@pc");
    }

    #[test]
    fn vanilla_pronunciations_take_priority() {
        let line = VANILLA_WORDS.lines().find(|l| !l.starts_with(";;;") && !l.contains('@')).unwrap();
        let mut parts = line.split_whitespace();
        let word = parts.next().unwrap();
        let vanilla: Vec<Phoneme> = parts.map(|p| Phoneme::from_arpabet(p).unwrap()).collect();
        assert_eq!(Lexicon::default().word(word), vanilla);
        assert_ne!(Lexicon::without_vanilla_words().word(word), vanilla);
    }

    #[test]
    fn cmudict_lines_load() {
        let mut lexicon = Lexicon::default();
        lexicon.load_cmudict(";;; comment\nTOMATO  T AH0 M EY1 T OW2\nTOMATO(2)  T AH0 M AA1 T OW2\n");
        assert_eq!(lexicon.word("tomato"), vec![T, AH, M, EY, T, OW]);
    }
}
