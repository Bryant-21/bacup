# Vendored opus-decoder 0.1.1

Copied from crates.io (MIT OR Apache-2.0, https://github.com/TadeuszWolfGang/Rusopus) and wired in by
`[patch.crates-io]` in the root `Cargo.toml`.

## What changed

`flat_fft_forward` in `src/celt/kiss_fft.rs` is a naive O(n²) DFT that called `sin_cos` for every term of
every frame: 230,400 calls per 20 ms frame, about 80% of an Oblivion Remastered voice conversion (an hour of
a regen). The terms depend only on `n`, so `dft_terms` computes them once per process for each CELT size
(60, 120, 240, 480) from the same expression. Every term, hence the decoded audio, is bit-identical;
`cached_dft_terms_are_bit_identical_to_per_term_trig` checks it against the upstream loop.

Every change is marked `ModBox21`.

## Upgrading

1. Copy the new release from `~/.cargo/registry/src/*/` over this directory (drop `.cargo-ok`).
2. Re-apply the change if upstream still recomputes the DFT terms per frame (`rg -n ModBox21` in the old
   copy). Drop this crate and its `[patch]` line once upstream caches them or uses a real FFT.
3. Run `cargo test --lib kiss_fft` here, and the ignored `opus_folder_decode_hash` in `crates/audio` (set
   `MK_OPUS_DIR` to a folder of `.opus` voice files) before and after: the hash must not change.
