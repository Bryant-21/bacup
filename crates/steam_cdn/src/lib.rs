#[macro_use]
extern crate serde;
#[macro_use]
extern crate thiserror;

mod cdn;
mod crypto;
mod error;
mod utils;
mod web_api;

pub use cdn::depot::{AppDepots, Branch, Depot, Manifest};
pub use cdn::manifest::DepotManifest;
pub use cdn::CDNClient;
pub use error::Error;
