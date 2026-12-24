# steam_cdn (vendored)

Vendored from the crates.io package `steam-cdn` 1.0.0 (Apache-2.0, see `LICENSE`).
Upstream pins `steam-vent` 0.3; this copy is ported to `steam-vent` 0.5.

Changes from upstream:

- Package renamed `steam_cdn`; protobufs come from `steam-vent-proto-steam` (0.5 no longer re-exports `steam_vent::proto`).
- `reqwest` 0.11 -> 0.13 (`query` feature for `.query()`).
- `CDNClient::get_manifest` returns `Error::HttpStatus` for a non-2xx manifest response instead of failing to unzip the error body.
- `depot_chunk::decrypt_and_decompress` also accepts zstd chunks (`VSZa` header).
- `try_get_u32` in `manifest/buf.rs` renamed `try_get_le_u32` (newer `bytes` has its own `Buf::try_get_u32`); `Vdf::parse` -> `keyvalues_parser::parse().map(Vdf::from)` (deprecated in 0.2.4).
- `ManifestFile::download_chunk` added: fetch one chunk, for partial (head-only) downloads.
- `CDNClient::get_chunk` added: fetch one chunk by id, for whole-depot installs that keep their own file list.
- `DepotManifest` re-exported from the crate root.
- `Depot::properties` keeps the depot's scalar keys and its `config` block (`config/oslist`, `config/language`), and
  `AppDepots::branches` is filled from appinfo `depots/branches` (build id, time updated); upstream left both out.
  `AppDepots`, `Depot`, `Branch` and `Manifest` are re-exported from the crate root.
