//! The `animationName` of every `hkbClipGenerator` in a behavior directory's `.hkx` files (e.g. `"Animations\Idle.hkt"`).
//! These are the only clips that belong in `character.hkx`'s `animationBundleNameData.assetNames`;
//! `InjectAnimationNamesFixup` prefers them over a disk scan.

pub use super::inject_animation_names::collect_behavior_clip_names_from_dir as collect_behavior_clip_names;
