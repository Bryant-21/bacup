//! The ids Starfield names voice files by. A response's `TRDA` holds one: `sound/voice/<plugin>/<voice type>/<id>.wem`.

use conv_core::plugin::{Plugin, Rec};
use rustc_hash::{FxHashMap, FxHashSet};

const FO4_RESPONSE_NUMBER: usize = 4;

/// The number of each FO4 response, which its voice files end in.
pub fn response_numbers(info: &Rec) -> impl Iterator<Item = u8> + '_ {
    info.subs.iter().filter(|s| s.sig == *b"TRDA").enumerate().map(|(i, s)| s.data.get(FO4_RESPONSE_NUMBER).copied().filter(|n| *n > 0).unwrap_or(i as u8 + 1))
}

/// (line's object id, response number) → voice id, for every line of the FO4 plugin. A line's first response takes the
/// line's own object id; the others count down from the top, past the ids of lines.
pub fn voice_ids(source: &Plugin) -> FxHashMap<(u32, u8), u32> {
    let lines: Vec<u32> = source.form_ids(b"INFO").to_vec();
    let taken: FxHashSet<u32> = lines.iter().map(|raw| raw & 0x00FF_FFFF).collect();
    let mut free = (1..=0x00FF_FFFFu32).rev().filter(|id| !taken.contains(id));
    let mut ids = FxHashMap::default();
    for raw in &lines {
        let (Some(rec), local) = (source.read(*raw), raw & 0x00FF_FFFF) else { continue };
        for (i, number) in response_numbers(&rec).enumerate() {
            let id = if i == 0 { Some(local) } else { free.next() };
            ids.extend(id.map(|id| ((local, number), id)));
        }
    }
    ids
}
