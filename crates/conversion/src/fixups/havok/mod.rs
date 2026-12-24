//! Havok record-side code. The HKX post passes run only in the `postprocess_havok_assets` asset stage ([`crate::hkx_post`]); no record fixup
//! touches HKX files. `anim_text_data_emit` (RACE/IDLE decode for AnimTextData) is the AnimText stage's input reader.

pub mod anim_text_data_emit;
