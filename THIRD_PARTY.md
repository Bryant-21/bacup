# Third-party components

BACUP is GPL-3.0 (see `LICENSE`). It builds on [creation-lib-rs](https://github.com/Bryant-21/creation-lib-rs),
whose `THIRD_PARTY.md` lists the components inside that library. The components below are in this repository
and keep their own licenses.

## Bundled in this repository

| Files | Component | License | Notice |
|---|---|---|---|
| `crates/lodl` | `.lodl` landscape writer ported from NifSkope Wild Wasteland Edition (`lodtfile.cpp`, `docs/LODGEN_BTD_FORMAT.md`), Copyright (c) 2005-2014 NIF File Format Library and Tools, with the NifSkope contributors and bungo | BSD-3-Clause | `LICENSE-NifSkope.txt` |
| `crates/steam_cdn` | steam-cdn 1.0.0, vendored and ported to steam-vent 0.5 (see its `VENDORED.md`) | Apache-2.0 | `crates/steam_cdn/LICENSE` |
| `crates/conv_rules_starfield/data/starfield_condition_functions.tsv`, `crates/conversion/src/embedded/skyrimse_condition_functions.yaml` | Condition function tables generated from xEdit's `wbDefinitionsSF1.pas`, `wbDefinitionsTES5.pas` and `wbDefinitionsFO4.pas` | MPL-2.0 | `LICENSE-MPL-2.0.txt`; upstream [TES5Edit/TES5Edit](https://github.com/TES5Edit/TES5Edit) |
| `crates/bacup_driver/src/regen/billboards.rs` (guillotine packer) | Bin packing after xEdit's `wbLOD.pas` `TwbBinPacker` | MPL-2.0 | `LICENSE-MPL-2.0.txt` |
| `crates/lipgen/data/cmudict.dict.gz` | The CMU Pronouncing Dictionary, Copyright (C) 1993-2015 Carnegie Mellon University | BSD-2-Clause | `crates/lipgen/data/CMUDICT_LICENSE` |
| `crates/renderer/shaders/sf_pbr_lut.frag`, `crates/renderer/src/ibl.rs` (`generate_sf_pbr_lut`) | Starfield PBR lookup table, matching fo76utils `pbr_lut.cpp` as NifSkope uses it, Copyright (c) 2021-2025 fo76utils | MIT | `LICENSE-fo76utils.txt` |
| `third_party/dear-imgui-cte`, `third_party/dear-imgui-cte-sys` | dear-imgui-cte bindings | MIT or Apache-2.0 | `LICENSE-MIT`, `LICENSE-APACHE` in each folder |
| `third_party/dear-imgui-cte-sys/third-party/cimCTE/ImGuiColorTextEdit` | ImGuiColorTextEdit, Copyright (c) 2024-2026 Johan A. Goossens | MIT | its `LICENSE` |
| `third_party/dear-imgui-cte-sys/third-party/cimCTE/ImGuiColorTextEdit/dtl.h` | Diff Template Library, Copyright (c) 2015 Tatsuhiko Kubo | BSD-3-Clause | file header |
| `third_party/dear-imgui-cte-sys/third-party/cimCTE/cimCTE.{cpp,h}` | cimCTE, the C interface to ImGuiColorTextEdit (cimgui project) | No license file at the pinned revision; README kept as it is | `third-party/README.md` |
| `third_party/opus-decoder` | opus-decoder 0.1.1 (a Rust port of libopus), with a cached DFT (see its `VENDORED.md`) | MIT or Apache-2.0 | its `Cargo.toml`; `crates/steam_cdn/LICENSE` has the Apache-2.0 text |

Record layouts throughout the conversion crates follow xEdit's definitions as the format reference.

## Fetched at build time (not in this repository)

Cargo downloads creation-lib-rs and the crates.io dependencies pinned in `Cargo.lock`; their licenses apply
to the built binaries. Run `cargo metadata --format-version 1` for the full list with each crate's license.

`devtools/bethesda_unreal` restores these NuGet packages when it is built: CUE4Parse (Apache-2.0),
AssetRipper.TextureDecoder (MIT) and Microsoft.Bcl.Memory (MIT).

## Not included

No game files, game executables or Bethesda tools: Fallout, Skyrim, Starfield, Oblivion and the Creation Kit
are not part of this project. BACUP converts the games you own, reading them from your own install. Some
crates carry data derived from the games, such as record IDs, function lists and lookup tables, never the
game files themselves.
