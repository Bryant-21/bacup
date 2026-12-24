//! One file out of one depot manifest: only that file's chunks, written beside the target and renamed into
//! place once its size and SHA-1 match.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use sha1::{Digest, Sha1};
use steam_cdn::{CDNClient, DepotManifest};
use steam_vent::Connection;
use tokio::io::AsyncWrite;

use crate::{Error, Result};

/// What the file must be: its byte size and lowercase hex SHA-1.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Expected<'a> {
    pub size: u64,
    pub sha1: &'a str,
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub fn verify_file(path: &Path, expected: Expected) -> Result<()> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha1::new();
    let mut buffer = vec![0; 1 << 20];
    let mut size = 0u64;
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
        size += read as u64;
    }
    check(size, &hex(&hasher.finalize()), expected, path)
}

fn check(size: u64, sha1: &str, expected: Expected, what: &Path) -> Result<()> {
    if size != expected.size || !sha1.eq_ignore_ascii_case(expected.sha1) {
        return Err(Error::Mismatch(format!(
            "{}: {size} bytes, SHA-1 {sha1}; expected {} bytes, SHA-1 {}",
            what.display(),
            expected.size,
            expected.sha1
        )));
    }
    Ok(())
}

/// Hashes and counts what passes through to the file, reporting `(written, total)`.
struct Hashing<'a, W> {
    inner: W,
    hasher: Sha1,
    written: u64,
    total: u64,
    progress: &'a mut (dyn FnMut(u64, u64) + Send),
}

impl<W: AsyncWrite + Unpin> AsyncWrite for Hashing<'_, W> {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<std::io::Result<usize>> {
        let this = &mut *self;
        let result = Pin::new(&mut this.inner).poll_write(cx, buf);
        if let Poll::Ready(Ok(written)) = result {
            this.hasher.update(&buf[..written]);
            this.written += written as u64;
            (this.progress)(this.written, this.total);
        }
        result
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

fn same_path(a: &str, b: &str) -> bool {
    a.replace('\\', "/").trim_matches('/').eq_ignore_ascii_case(b.replace('\\', "/").trim_matches('/'))
}

#[derive(Clone, Copy, Debug)]
pub struct DepotFile<'a> {
    pub app: u32,
    pub depot: u32,
    pub manifest: u64,
    pub path: &'a str,
}

/// The file's manifest listing (with the depot key), checked against `expected` before any chunk is fetched.
/// A manifest Steam no longer serves (no request code / HTTP 401) is [`Error::ManifestUnavailable`].
async fn open(connection: Connection, target: DepotFile<'_>, expected: Expected<'_>) -> Result<(DepotManifest, usize, [u8; 32])> {
    let DepotFile { app, depot, manifest, path: path_in_depot } = target;
    let client = CDNClient::discover(Arc::new(connection)).await.map_err(cdn)?;
    let (listing, key) = fetch_manifest(&client, app, depot, manifest).await?;
    let index = listing
        .files()
        .iter()
        .position(|file| same_path(&file.full_path(), path_in_depot))
        .ok_or_else(|| Error::Steam(format!("manifest {manifest} has no {path_in_depot}")))?;
    let file = &listing.files()[index];
    check(file.size(), &hex(&file.sha_content()), expected, Path::new(path_in_depot))?;
    Ok((listing, index, key))
}

/// `depot`'s `manifest` with its file names decrypted, and the depot key its chunks need.
/// A manifest Steam no longer serves (no request code / HTTP 401) is [`Error::ManifestUnavailable`].
/// Gives up after [`MANIFEST_TIMEOUT`] so a version Steam stalls on fails instead of hanging.
pub(crate) async fn fetch_manifest(client: &CDNClient, app: u32, depot: u32, manifest: u64) -> Result<(DepotManifest, [u8; 32])> {
    tokio::time::timeout(MANIFEST_TIMEOUT, fetch_manifest_now(client, app, depot, manifest))
        .await
        .map_err(|_| Error::Steam(format!("Steam did not answer for manifest {manifest} of depot {depot}; try again later")))?
}

const MANIFEST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(90);

async fn fetch_manifest_now(client: &CDNClient, app: u32, depot: u32, manifest: u64) -> Result<(DepotManifest, [u8; 32])> {
    let key = client
        .get_depot_decryption_key(app, depot)
        .await
        .map_err(cdn)?
        .ok_or_else(|| Error::Steam(format!("this Steam account has no key for depot {depot}; does it own app {app}?")))?;
    let unavailable = || Error::ManifestUnavailable { depot, manifest };
    let code = match client.get_manifest_request_code(app, depot, manifest).await {
        Ok(code) if code != 0 => code,
        _ => return Err(unavailable()),
    };
    let listing = match client.get_manifest(depot, manifest, Some(code), Some(key)).await {
        Ok(listing) => listing,
        Err(steam_cdn::Error::HttpStatus(status)) if matches!(status.as_u16(), 401 | 403 | 404) => return Err(unavailable()),
        Err(error) => return Err(cdn(error)),
    };
    Ok((listing, key))
}

pub async fn download_file(
    connection: Connection,
    target: DepotFile<'_>,
    dest: &Path,
    expected: Expected<'_>,
    progress: &mut (dyn FnMut(u64, u64) + Send),
) -> Result<()> {
    let (listing, index, key) = open(connection, target, expected).await?;
    let file = &listing.files()[index];
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let partial = PathBuf::from(format!("{}.part", dest.display()));
    let result = async {
        let mut writer = Hashing {
            inner: tokio::fs::File::create(&partial).await?,
            hasher: Sha1::new(),
            written: 0,
            total: file.size(),
            progress,
        };
        file.download(key, &mut writer, None).await.map_err(cdn)?;
        writer.inner.sync_all().await?;
        let (written, sha1) = (writer.written, hex(&writer.hasher.finalize()));
        check(written, &sha1, expected, dest)
    }
    .await;
    match result {
        Ok(()) => Ok(std::fs::rename(&partial, dest)?),
        Err(error) => {
            let _ = std::fs::remove_file(&partial);
            Err(error)
        }
    }
}

/// Writes a zero-filled `dest` of the file's full size holding only the chunks that start below `head_bytes`, in
/// file-offset order: enough of a Bink video to open it and decode its first frames. Unverified by design.
pub async fn download_head(
    connection: Connection,
    target: DepotFile<'_>,
    dest: &Path,
    expected: Expected<'_>,
    head_bytes: u64,
) -> Result<()> {
    use tokio::io::{AsyncSeekExt, AsyncWriteExt};
    let (listing, index, key) = open(connection, target, expected).await?;
    let file = &listing.files()[index];
    let mut chunks: Vec<_> = file.chunks().iter().filter(|chunk| chunk.offset() < head_bytes).collect();
    chunks.sort_by_key(|chunk| chunk.offset());
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut out = tokio::fs::File::create(dest).await?;
    out.set_len(file.size()).await?;
    for chunk in chunks {
        let data = file.download_chunk(key, chunk).await.map_err(cdn)?;
        out.seek(std::io::SeekFrom::Start(chunk.offset())).await?;
        out.write_all(&data).await?;
    }
    out.flush().await?;
    Ok(())
}

pub(crate) fn cdn(error: steam_cdn::Error) -> Error {
    Error::Steam(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    const HELLO_SHA1: &str = "aaf4c61ddcc5e8a2dabede0f3b482cd9aea9434d";

    #[test]
    fn verify_file_checks_size_and_sha1() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("video.bk2");
        std::fs::write(&path, b"hello").unwrap();
        verify_file(&path, Expected { size: 5, sha1: HELLO_SHA1 }).unwrap();
        verify_file(&path, Expected { size: 5, sha1: &HELLO_SHA1.to_uppercase() }).unwrap();
        assert!(matches!(verify_file(&path, Expected { size: 6, sha1: HELLO_SHA1 }), Err(Error::Mismatch(_))));
        let wrong = Expected { size: 5, sha1: "0000000000000000000000000000000000000000" };
        assert!(matches!(verify_file(&path, wrong), Err(Error::Mismatch(_))));
        assert!(matches!(verify_file(&dir.path().join("missing"), Expected { size: 5, sha1: HELLO_SHA1 }), Err(Error::Io(_))));
    }

    #[tokio::test]
    async fn hashing_writer_reports_progress_and_digest() {
        use tokio::io::AsyncWriteExt;
        let mut seen = Vec::new();
        let mut progress = |written, total| seen.push((written, total));
        let mut writer = Hashing { inner: Vec::new(), hasher: Sha1::new(), written: 0, total: 5, progress: &mut progress };
        writer.write_all(b"hel").await.unwrap();
        writer.write_all(b"lo").await.unwrap();
        assert_eq!(writer.inner, b"hello");
        assert_eq!(hex(&writer.hasher.finalize()), HELLO_SHA1);
        assert_eq!(seen, [(3, 5), (5, 5)]);
    }
}
