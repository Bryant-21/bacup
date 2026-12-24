//! Starfield<->FO4 translator rules over raw records, filling the driver's slots.
//!
//! - `translate`: Starfield -> FO4 (`pre`, `on_allocate`, `post`).
//! - `fo4_starfield`: FO4 -> Starfield (`pre`, `post`).

pub mod biomes;
pub mod catalogs;
pub mod fo4_starfield;
pub mod legendary;
pub mod runtime_data;
pub mod translate;
pub mod vehicle_data;
pub mod weapon_displays;
