//! Music, sound descriptors and sound references.

mod combat_music;
mod enemy_music_keywords;
mod projectile_loop_sounds;
mod scene_sound_refs;
mod stag_sound_refs;

use conv_core::engine::RuleFactory;

pub const COMBAT_MUSIC: RuleFactory = combat_music::FACTORY;
pub const ENEMY_MUSIC_KEYWORDS: RuleFactory = enemy_music_keywords::FACTORY;
pub const SCENE_SOUND_REFS: RuleFactory = scene_sound_refs::FACTORY;
pub const STAG_SOUND_REFS: RuleFactory = stag_sound_refs::FACTORY;
pub const PROJECTILE_LOOP_SOUNDS: RuleFactory = projectile_loop_sounds::FACTORY;

pub const FACTORIES: &[RuleFactory] = &[COMBAT_MUSIC, ENEMY_MUSIC_KEYWORDS, SCENE_SOUND_REFS, STAG_SOUND_REFS, PROJECTILE_LOOP_SOUNDS];

const OBJECT_ID: u32 = 0x00FF_FFFF;

fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().unwrap()))
}

fn form_ids(bytes: &[u8]) -> impl Iterator<Item = u32> + '_ {
    bytes.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap()))
}

fn fo76_to_fo4(source_game: &str, target_game: &str) -> bool {
    source_game == "fo76" && target_game == "fo4"
}
