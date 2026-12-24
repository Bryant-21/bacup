//! Havok-adjacent records: IDLE trees, AACT anchors, RACE skeleton paths.

mod idle_anchor_actions;
mod incompatible_player_idles;
mod subcreature_skeleton_paths;

use conv_core::engine::RuleFactory;

pub const REMAP_IDLE_ANCHOR_ACTIONS: RuleFactory = idle_anchor_actions::FACTORY;
pub const FIX_SUBCREATURE_SKELETON_PATHS: RuleFactory = subcreature_skeleton_paths::FACTORY;
pub const DROP_INCOMPATIBLE_PLAYER_IDLES: RuleFactory = incompatible_player_idles::FACTORY;

pub const FACTORIES: &[RuleFactory] = &[REMAP_IDLE_ANCHOR_ACTIONS, FIX_SUBCREATURE_SKELETON_PATHS, DROP_INCOMPATIBLE_PLAYER_IDLES];

fn zstring<'a>(rec: &'a conv_core::plugin::Rec, sig: &[u8; 4]) -> Option<&'a [u8]> {
    rec.first(sig).map(trim_nul)
}

fn trim_nul(data: &[u8]) -> &[u8] {
    data.iter().position(|b| *b == 0).map_or(data, |end| &data[..end])
}
