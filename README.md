# B.A.C.U.P.

**Beth Asset Converter Universal Platform** converts a whole Bethesda game
into another one: its plugins, meshes, materials, textures, Havok files,
animations, sounds, voices, terrain, LOD, scripts and quests. The main target
is Fallout 4. The output is an ordinary mod folder: one `.esm`, its BA2
archives and a few loose files.

BACUP is written in Rust and has two programs:

- `BACUP.exe`, the app: pick a project, point it at your games, convert, deploy.
- `bacup-regen.exe`, the same conversion from the command line.

The last Python version is the `python-final` tag.

## What it converts

| Pair | From | Output plugin | Project in the app |
|---|---|---|---|
| `fo76:fo4` | Fallout 76 | `SeventySix.esm` | Tales From Appalachia |
| `fnv:fo4` | Fallout: New Vegas | `FNV.esm` | Legends of the Wasteland |
| `fo3:fo4` | Fallout 3 | `FO3.esm` | Legends of the Wasteland |
| `skyrimse:fo4` | Skyrim Special Edition | `Skyrim.esm` | Fables of the North |
| `starfield:fo4` | Starfield | `Starfield.esm` | To The Stars |
| `oblivionremastered:fo4` | Oblivion Remastered | `Oblivion.esm` | Imperial City (coming soon, not selectable in the app) |
| `folon:fo4` | Fallout: London | `LondonWorldSpace.esm` | London Immigration |
| `fo4:starfield` | Fallout 4, into Starfield | `Fallout4_SF.esm` | Tales of the Commonwealth (coming soon, not selectable in the app) |

`fo76:fo4` is the most complete. The other pairs convert most records and
assets and report what they leave out.

You need your own copies of the games you convert from and to. BACUP ships no
game files.

Converted content uses features Fallout 4 does not have, so it needs companion
F4SE mods: Fusion Framework, Fusion Papyrus and the mod for each project.
They are separate projects with their own repositories and are not in this
repository. `crates/bacup_driver/resources/companions.toml` lists them with
their Nexus pages; a few still ship inside the BACUP release zip instead. When
BACUP deploys a conversion it finds the installed copies and writes the
conversion's settings beside them.

## Documentation

- [How the conversion works](docs/how-conversion-works.md): from the source
  game's files to the finished mod, step by step, with the crate and file for
  each step.
- [Contributing](docs/contributing.md): how to find and fix a broken quest,
  what a good pull request looks like, and where else help is welcome.
- [Building from source](docs/building.md): tools, build commands, a release
  folder, running a conversion and the tests.
- [AGENTS.md](AGENTS.md): the same rules in short form for AI coding tools.
- [FO76 Quest Testing board](https://github.com/users/Bryant-21/projects/5):
  which Fallout 76 quests work, and where to report the ones you played.

## Quick start from source

```powershell
git clone --recursive https://github.com/Bryant-21/bacup.git
cd bacup
cargo build --release -p bacup_app -p bacup_driver
.\target\release\bacup_app.exe
```

You need Windows x64, the stable Rust toolchain, the MSVC C++ build tools and
FreeType from vcpkg. [docs/building.md](docs/building.md) has the details.

## Layout

| Path | What |
|---|---|
| `bacup/bacup_app` | the app, `BACUP.exe` |
| `crates/bacup_driver` | pairs, the regen driver, run modes, catalogs, companion install, `bacup-regen` |
| `crates/conversion` | the conversion phases: records, meshes, materials, textures, Havok, sound, terrain, packing |
| `crates/conv_core`, `crates/conv_translate`, `crates/conv_translate_stage` | the record store, the schema-driven translator and its stage |
| `crates/conv_rules_*` | the rules for each source game |
| `crates/conv_world` | worldspace, cell, navmesh and encounter zone stages |
| `crates/conv_fnv_scripting`, `crates/conv_quest_runtime` | Fallout 3 and New Vegas scripts, quests and dialogue; shared quest plans |
| `crates/conv_rigs`, `crates/conv_anims`, `crates/conv_legacy_model` | creature rigs, animation clips, the older record model they share |
| `crates/regen_taps` | optional record snapshots between stages, for diffing runs |
| `crates/item_icons`, `crates/lipgen`, `crates/lodl`, `crates/transport_bake` | item icons, lip sync, landscape LOD file, lighting bake |
| `crates/steam_depot`, `crates/steam_cdn` | Steam downloads; the app uses them to fetch older Fallout 76 menu videos you choose |
| other `crates/` | UI, renderer, build and index helpers shared with modkit21 |
| `creation-lib-rs/` | submodule: [creation-lib-rs](https://github.com/Bryant-21/creation-lib-rs), the plugin, NIF, Havok, archive, texture and Papyrus libraries |
| `crates/bacup_driver/resources` | script patches, script additions, companion list, UI templates, translations |
| `bacup/scripts/lod_settings` | LOD quality profiles per pair |
| `resource/` | icons, project pictures and catalog schemas |
| `devtools/bethesda_unreal` | the .NET reader for Oblivion Remastered's Unreal archives |
| `devtools/ship` | the script that stages a release folder |

## License

GPL-3.0, see `LICENSE`. Code that came from elsewhere keeps its own licence:
see `creation-lib-rs/THIRD_PARTY.md`, and the `VENDORED.md` in each vendored
crate (`third_party/`, `crates/steam_cdn`). Family:
[creation-lib-rs](https://github.com/Bryant-21/creation-lib-rs) and
[modkit21](https://github.com/Bryant-21/modkit21).
