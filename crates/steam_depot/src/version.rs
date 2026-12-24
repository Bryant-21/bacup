//! A downloadable game version as data: a label and the (depot, manifest) pairs that make it up. The current public
//! build comes from Steam's app info; a table of older builds can be written as `const` entries.

use std::borrow::Cow;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use steam_cdn::{AppDepots, CDNClient, Depot};
use steam_vent::Connection;

use crate::download::{cdn, fetch_manifest};
use crate::install::{InstallFile, Progress, check_space, install_depot, manifest_files, total_bytes};
use crate::{Error, Result};

pub const CURRENT_PUBLIC: &str = "current public";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DepotManifestId {
    pub depot: u32,
    pub manifest: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GameVersion {
    pub label: Cow<'static, str>,
    pub build_id: Option<u32>,
    /// Unix seconds the build went live, when known.
    pub time_updated: Option<u64>,
    pub depots: Cow<'static, [DepotManifestId]>,
}

/// The public branch's depots a Windows install in `language` needs: no shared redistributables (`depotfromapp`,
/// `sharedinstall`), no DLC, other OS, 32-bit, low-violence or other-language depots.
pub fn public_version(app: &AppDepots, language: &str) -> Result<GameVersion> {
    let mut depots: Vec<DepotManifestId> = app
        .depots
        .iter()
        .filter(|depot| wanted(depot, language))
        .filter_map(|depot| {
            let manifest = depot.manifests.iter().find(|m| m.branch == "public" && !m.encrypted)?.gid()?;
            Some(DepotManifestId { depot: depot.depot_id, manifest })
        })
        .collect();
    if depots.is_empty() {
        return Err(Error::Steam(format!("app {} lists no public Windows depots", app.app_id)));
    }
    depots.sort_by_key(|depot| depot.depot);
    let branch = app.branches.iter().find(|branch| branch.name == "public");
    Ok(GameVersion {
        label: CURRENT_PUBLIC.into(),
        build_id: branch.map(|branch| branch.build_id).filter(|id| *id != 0),
        time_updated: branch.and_then(|branch| branch.time_updated),
        depots: depots.into(),
    })
}

fn wanted(depot: &Depot, language: &str) -> bool {
    let config = |key: &str| depot.property(&format!("config/{key}")).unwrap_or("");
    let os = config("oslist");
    let lang = config("language");
    depot.property("depotfromapp").is_none()
        && depot.property("sharedinstall") != Some("1")
        && depot.property("dlcappid").is_none()
        && (os.is_empty() || os.split(',').any(|os| os.trim().eq_ignore_ascii_case("windows")))
        && (lang.is_empty() || lang.eq_ignore_ascii_case(language))
        && matches!(config("osarch"), "" | "64")
        && config("lowviolence") != "1"
}

/// The current public build of `app` from Steam's app info (needs a signed-in session that owns `app`).
pub async fn current_public_version(connection: Connection, app: u32, language: &str) -> Result<GameVersion> {
    let client = CDNClient::discover(Arc::new(connection)).await.map_err(cdn)?;
    let apps = client.get_depots(vec![app]).await.map_err(cdn)?;
    let info = apps.iter().find(|info| info.app_id == app).ok_or_else(|| Error::Steam(format!("Steam sent no app info for {app}")))?;
    public_version(info, language)
}

async fn manifests(client: &CDNClient, app: u32, version: &GameVersion) -> Result<Vec<(DepotManifestId, Vec<InstallFile>, [u8; 32])>> {
    let mut out = Vec::with_capacity(version.depots.len());
    for &id in version.depots.iter() {
        let (listing, key) = fetch_manifest(client, app, id.depot, id.manifest).await?;
        out.push((id, manifest_files(&listing), key));
    }
    Ok(out)
}

pub async fn version_size(connection: Connection, app: u32, version: &GameVersion) -> Result<u64> {
    Ok(manifest_sizes(connection, app, &version.depots).await?.iter().sum())
}

/// Bytes on disk of each manifest in `ids`, in order. A manifest Steam no longer serves is
/// [`Error::ManifestUnavailable`].
pub async fn manifest_sizes(connection: Connection, app: u32, ids: &[DepotManifestId]) -> Result<Vec<u64>> {
    let client = CDNClient::discover(Arc::new(connection)).await.map_err(cdn)?;
    let mut sizes = Vec::with_capacity(ids.len());
    for id in ids {
        let (listing, _) = fetch_manifest(&client, app, id.depot, id.manifest).await?;
        sizes.push(total_bytes(&manifest_files(&listing)));
    }
    Ok(sizes)
}

/// Installs every depot of `version` into `dest`, resuming an earlier attempt. The free-space check covers all
/// depots before any is fetched. `progress.total` is set to the whole version's size.
pub async fn install_version(
    connection: Connection,
    app: u32,
    version: &GameVersion,
    dest: &Path,
    progress: &Progress,
    cancel: &AtomicBool,
) -> Result<()> {
    let client = CDNClient::discover(Arc::new(connection)).await.map_err(cdn)?;
    let depots = manifests(&client, app, version).await?;
    progress.total.store(depots.iter().map(|(_, files, _)| total_bytes(files)).sum(), Ordering::Relaxed);
    let all: Vec<&[InstallFile]> = depots.iter().map(|(_, files, _)| files.as_slice()).collect();
    check_space(&all, dest)?;
    for (id, files, key) in &depots {
        install_depot(&client, id.depot, id.manifest, files, *key, dest, progress, cancel).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const APP_INFO: &str = r#""appinfo"
{
    "appid" "1151340"
    "common" { "name" "Fallout 76" }
    "depots"
    {
        "228990" { "depotfromapp" "228980" "sharedinstall" "1" "config" { "oslist" "windows" } }
        "1151341" { "config" { "oslist" "windows" } "manifests" { "public" { "gid" "111" "size" "99000000" } } }
        "1151342" { "manifests" { "public" { "gid" "222" "size" "99500000000" } } }
        "1151343" { "config" { "oslist" "windows" } "manifests" { "public" { "gid" "333" } } }
        "1151344" { "config" { "oslist" "windows" "language" "english" } "manifests" { "public" { "gid" "444" } } }
        "1151345" { "config" { "oslist" "windows" "osarch" "64" } "manifests" { "public" { "gid" "555" } } }
        "1151346" { "config" { "oslist" "windows" "language" "german" } "manifests" { "public" { "gid" "666" } } }
        "1151347" { "config" { "oslist" "macos" } "manifests" { "public" { "gid" "777" } } }
        "1151348" { "config" { "oslist" "windows" } "manifests" { "beta" { "gid" "888" } } }
        "1151349" { "config" { "oslist" "windows" "lowviolence" "1" } "manifests" { "public" { "gid" "999" } } }
        "branches"
        {
            "public" { "buildid" "21234567" "timeupdated" "1764547200" }
            "beta" { "buildid" "21234999" }
        }
    }
}"#;

    fn app() -> AppDepots {
        let mut app = AppDepots::new(1151340);
        app.vdf_parse(APP_INFO.as_bytes()).unwrap();
        app
    }

    #[test]
    fn current_public_takes_the_english_windows_depots_and_skips_redistributables() {
        let version = public_version(&app(), "english").unwrap();
        assert_eq!(version.label, CURRENT_PUBLIC);
        assert_eq!(version.build_id, Some(21234567));
        assert_eq!(version.time_updated, Some(1764547200));
        let picked: Vec<(u32, u64)> = version.depots.iter().map(|d| (d.depot, d.manifest)).collect();
        assert_eq!(picked, [(1151341, 111), (1151342, 222), (1151343, 333), (1151344, 444), (1151345, 555)]);
        let german: Vec<u32> = public_version(&app(), "german").unwrap().depots.iter().map(|d| d.depot).collect();
        assert_eq!(german, [1151341, 1151342, 1151343, 1151345, 1151346]);
    }
}
