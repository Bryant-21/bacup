//! FO4 hazards, explosions, magic effects and effect shaders in Starfield's layouts: `HAZD.DNAM` 52 → 92 bytes, `EXPL.DATA`
//! (84) → `ENAM` (164), `MGEF.DATA` 152 → 136, `EFSH.DNAM` 157 → 97. FormIDs in them become sites. The reverse pair's `translate::serial` lays them out the
//! other way.
//!
//! Sounds stay empty: FO4's are `SNDR` forms, Starfield's Wwise events.

use conv_rules_fo76::translate::fields::{edit, Entry};
use conv_translate::default::Kind;
use conv_translate::driver::Cand;
use conv_translate::site::SiteKind;
use conv_translate::world::{Outcome, World};

use super::relayout::{f32_at, fitted, u32_at, FO4_TO_SF_SPATIAL};

/// A hazard's radii are in feet of 64/3 units.
pub(super) const FO4_FEET_TO_METERS: f32 = 64.0 / 3.0 * FO4_TO_SF_SPATIAL;
/// FO4 loud, normal, silent, very loud, quiet → Starfield's sound level (3 is normal in every vanilla sample).
const SF_SOUND_LEVELS: [u32; 5] = [4, 3, 1, 5, 2];

pub(super) struct Block<'a> {
    world: &'a World,
    source: &'a [u8],
    entry: Entry,
}

impl<'a> Block<'a> {
    pub(super) fn new(world: &'a World, sig: &[u8; 4], source: &'a [u8], len: usize) -> Self {
        Block { world, source, entry: fitted(sig, vec![0; len]) }
    }

    pub(super) fn put(&mut self, at: usize, bytes: &[u8]) {
        self.entry.data[at..at + bytes.len()].copy_from_slice(bytes);
    }

    pub(super) fn copy(&mut self, pairs: &[(usize, usize)]) {
        for (from, to) in pairs {
            let source = self.source;
            self.put(*to, &source[*from..from + 4]);
        }
    }

    pub(super) fn scale(&mut self, pairs: &[(usize, usize)], by: f32) {
        for (from, to) in pairs {
            let value = f32_at(self.source, *from) * by;
            self.put(*to, &value.to_le_bytes());
        }
    }

    pub(super) fn links(&mut self, pairs: &[(usize, usize)]) {
        for (from, to) in pairs {
            let Some(key) = Some(u32_at(self.source, *from)).filter(|raw| *raw != 0).and_then(|raw| self.world.source_key(raw)) else { continue };
            self.put(*to, &key.local.to_le_bytes());
            self.entry.sites.push((*to as u32, SiteKind::FormRef(key)));
        }
    }

    fn sound_level(&mut self, from: usize, to: usize) {
        let level = SF_SOUND_LEVELS.get(u32_at(self.source, from) as usize).copied().unwrap_or(3);
        self.put(to, &level.to_le_bytes());
    }

    pub(super) fn done(mut self) -> Entry {
        self.entry.sites.sort_by_key(|(at, _)| *at);
        self.entry
    }
}

const FO4_HAZD_LEN: usize = 52;
const SF_HAZD_LEN: usize = 92;

fn hazard(world: &World, d: &[u8]) -> Entry {
    let mut b = Block::new(world, b"DNAM", d, SF_HAZD_LEN);
    b.links(&[(24, 40), (28, 44), (32, 48)]);
    b.scale(&[(4, 52), (12, 60), (40, 68)], FO4_FEET_TO_METERS);
    b.copy(&[(8, 56), (16, 64), (44, 72), (48, 76), (0, 84), (20, 88)]);
    b.put(80, &1f32.to_le_bytes());
    b.done()
}

const FO4_EXPL_LEN: usize = 84;
const SF_EXPL_LEN: usize = 164;
/// The duration vanilla explosions carry.
const SF_EXPL_DURATION: f32 = 10.0;

fn explosion(world: &World, d: &[u8]) -> Entry {
    let mut b = Block::new(world, b"ENAM", d, SF_EXPL_LEN);
    b.links(&[(0, 0), (12, 84), (16, 88), (20, 92)]);
    b.scale(&[(32, 108), (36, 112), (40, 116)], FO4_TO_SF_SPATIAL);
    b.copy(&[(24, 100), (28, 104), (44, 120), (48, 124), (56, 132), (60, 136), (64, 140), (68, 144), (72, 148), (76, 152), (80, 156)]);
    b.sound_level(52, 128);
    b.put(160, &SF_EXPL_DURATION.to_le_bytes());
    b.done()
}

const FO4_MGEF_LEN: usize = 152;
const SF_MGEF_LEN: usize = 136;
/// Archetypes only FO4 has; an effect with one becomes an inert Script effect.
const FO4_ONLY_ARCHETYPES: [u32; 1] = [36];
const SCRIPT_ARCHETYPE: u32 = 1;

fn magic_effect(world: &World, d: &[u8]) -> Entry {
    let mut b = Block::new(world, b"DATA", d, SF_MGEF_LEN);
    b.links(&[
        (8, 0),
        (92, 8),
        (32, 16),
        (36, 20),
        (116, 24),
        (128, 28),
        (76, 32),
        (96, 36),
        (132, 40),
        (100, 44),
        (24, 48),
        (136, 52),
        (68, 56),
        (72, 60),
        (16, 64),
        (88, 68),
    ]);
    b.copy(&[(148, 72), (144, 76), (48, 88), (4, 92), (112, 102), (0, 106), (40, 110), (60, 116), (104, 120), (52, 124), (56, 128), (28, 132)]);
    let archetype = u32_at(d, 64);
    b.put(80, &if FO4_ONLY_ARCHETYPES.contains(&archetype) { SCRIPT_ARCHETYPE } else { archetype }.to_le_bytes());
    b.put(84, &(u32_at(d, 44) as f32).to_le_bytes());
    b.sound_level(140, 96);
    b.put(100, &[d[80], d[84]]);
    b.done()
}

const FO4_EFSH_LEN: usize = 157;
const SF_EFSH_LEN: usize = 97;
/// The flags vanilla shaders use; the others steer the fill.
const SF_EFSH_FLAGS: u32 = 0x2009;

/// Starfield's shader is the edge glow and the holes; the fill that FO4 textures is a material there.
// shortcut: the fill texture drops; bake a layered material from `ICON` and `NAM8` when an effect must show it.
fn effect_shader(world: &World, d: &[u8]) -> Entry {
    let mut b = Block::new(world, b"DNAM", d, SF_EFSH_LEN);
    b.copy(&[(48, 0), (52, 4), (56, 8), (60, 12), (64, 16), (68, 20), (72, 24), (76, 28), (84, 32), (92, 36), (96, 40), (100, 44), (104, 48)]);
    b.put(92, &d[124..125]);
    b.put(93, &(u32_at(d, 145) & SF_EFSH_FLAGS).to_le_bytes());
    b.done()
}

type Lay = fn(&World, &[u8]) -> Entry;

/// `pre`: a payload already in Starfield's length stays; one of any other length goes.
pub fn effect_data(world: &World, c: &mut Cand) -> Outcome {
    let (sig, from, to, lay): (&[u8; 4], usize, usize, Lay) = match &c.rec.sig {
        b"HAZD" => (b"DNAM", FO4_HAZD_LEN, SF_HAZD_LEN, hazard),
        b"EXPL" => (b"DATA", FO4_EXPL_LEN, SF_EXPL_LEN, explosion),
        b"MGEF" => (b"DATA", FO4_MGEF_LEN, SF_MGEF_LEN, magic_effect),
        b"EFSH" => (b"DNAM", FO4_EFSH_LEN, SF_EFSH_LEN, effect_shader),
        // Its rows are written as they are: elsewhere Starfield's `PNAM` is a number.
        b"IPDS" => {
            edit(c, |entries| entries.iter_mut().filter(|e| e.is(b"PNAM")).for_each(|e| e.kind = Kind::Fitted));
            return Outcome::KEEP;
        }
        _ => return Outcome::KEEP,
    };
    let record = c.rec.sig;
    edit(c, |entries| {
        let Some(at) = entries.iter().position(|e| e.is(sig) && e.kind != Kind::Fitted) else { return };
        match entries[at].raw().map(|d| d.len()) {
            Some(len) if len == to => {}
            Some(len) if len >= from || (sig == b"DATA" && len >= from - 32) => {
                // Shorter vanilla explosions end before the spawn block.
                let mut full = entries[at].data.clone();
                // The long effect shaders start with one more byte.
                if record == *b"EFSH" && len > from {
                    full.remove(0);
                }
                full.resize(from, 0);
                entries[at] = lay(world, &full);
            }
            _ => {
                entries.remove(at);
            }
        }
    });
    Outcome::KEEP
}
