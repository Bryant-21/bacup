pub mod casino;
pub mod challenge_map;
pub mod common;
pub mod daily_ops;
pub mod emotes;
pub mod expedition_results;
pub mod fishing;
pub mod fullscreen_map;
pub mod holotape;
pub mod hud_source;
pub mod image_ops;
pub mod item_icons;
pub mod legendary_perks;
pub mod menu_presentation;
pub mod mission_map;
pub mod perk_cards;
pub mod perk_vaultboys;
pub mod pet_progression;
pub mod photo_mode;
pub mod pipboy2000_anim_text;
pub mod power_armor_icons;
pub mod raid_rewards;
pub mod reputation_map;
pub mod resources;
pub mod respawn;
pub mod shared_art;
pub mod special_builds;
pub mod ui_contract;

#[derive(Debug, thiserror::Error)]
pub enum TalesUiError {
    #[error("{0}")]
    NotFound(String),
    #[error("{0}")]
    Invalid(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Swf(String),
    #[error(transparent)]
    Catalog(#[from] crate::catalogs::source::CatalogError),
}

pub type Result<T> = std::result::Result<T, TalesUiError>;
