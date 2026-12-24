//! Fixup families. Each exports one [`RuleFactory`] per segment; the segment plan (`conversion::store2::fixups_v2`) runs
//! them and `regen_ab` registers them for `regen-ab ab`.

pub mod leveled_lists;
pub mod limb_blood;
pub mod starter_quests;

use crate::engine::RuleFactory;

pub fn all() -> Vec<RuleFactory> {
    vec![leveled_lists::CLEAN, leveled_lists::RECOVER, leveled_lists::SORT, starter_quests::DISABLE_STARTER_AUTOSTART, limb_blood::FILL_LIMB_BLOOD_TEXTURE_SETS]
}

pub fn find(name: &str) -> Option<RuleFactory> {
    let name = name.strip_prefix("fixup:").unwrap_or(name);
    all().into_iter().find(|f| f.name == name)
}
