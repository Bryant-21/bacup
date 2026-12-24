//! Fetch single files or whole depots from Steam for an account that owns the app, signed in by QR code.

use std::sync::atomic::{AtomicBool, Ordering};

mod auth;
mod download;
pub mod fo76;
mod install;
mod version;

pub use steam_vent::Connection;

pub use auth::{AuthTransport, SteamLogin, WebApiTransport, qr_login, qr_modules};
pub use download::{DepotFile, Expected, download_file, download_head, verify_file};
pub use install::{
    ChunkSource, InstallChunk, InstallFile, Progress, STATE_DIR, available_space, depot_state, download_depot,
    ensure_free_space, install_files, manifest_files, required_bytes, total_bytes,
};
pub use version::{CURRENT_PUBLIC, DepotManifestId, GameVersion, current_public_version, install_version, manifest_sizes, public_version, version_size};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Io(#[from] std::io::Error),
    #[error("network: {0}")]
    Network(String),
    #[error("{0}")]
    Steam(String),
    #[error("Steam no longer serves manifest {manifest} of depot {depot} (no manifest request code)")]
    ManifestUnavailable { depot: u32, manifest: u64 },
    #[error("file does not match: {0}")]
    Mismatch(String),
    #[error("cancelled")]
    Cancelled,
    #[error("not enough free disk space: {:.1} GB still to download, {:.1} GB free (1 GB is kept spare)", *required as f64 / 1e9, *available as f64 / 1e9)]
    DiskSpace { required: u64, available: u64 },
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

/// Runs `future` on a private runtime, for callers without one (BACUP runs downloads on a worker thread).
/// Setting `cancel` drops the future within a quarter second and returns `None`.
pub fn block_on<F: std::future::Future>(future: F, cancel: &AtomicBool) -> Result<Option<F::Output>> {
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build()?;
    Ok(runtime.block_on(async {
        tokio::select! {
            output = future => Some(output),
            () = async {
                while !cancel.load(Ordering::Relaxed) {
                    tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                }
            } => None,
        }
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn block_on_finishes_or_cancels() {
        assert_eq!(block_on(async { 3 }, &AtomicBool::new(false)).unwrap(), Some(3));
        assert_eq!(block_on(std::future::pending::<()>(), &AtomicBool::new(true)).unwrap(), None);
    }
}
