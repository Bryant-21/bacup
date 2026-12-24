# How the conversion works

This page follows one conversion from the source game's files to a Fallout 4
plugin and its archives. Each step names the crate and file that does the work,
so you can open the code next to it.

Paths are relative to the root of this repository. Crates under `crates/` are
BACUP's own. Crates under `creation-lib-rs/crates/` are the shared libraries
(plugins, NIF, Havok, archives, textures, Papyrus) from the
[creation-lib-rs](https://github.com/Bryant-21/creation-lib-rs) submodule.

## The short version

1. You pick a **pair**, a source game and a target game, such as `fo76:fo4`.
2. BACUP reads the source game's plugins and merges the DLC into one plugin.
3. A **regen** runs two tracks:
   - the **record track** translates every record into the target game's
     layout, applies the pair's rules, converts scripts and builds the plugin;
   - the **asset track** converts meshes, materials, textures, Havok files,
     animations, sounds and faces.
4. **Post steps** finish the plugin, build precombines, previs and LOD, write
   runtime catalogs and pack the BA2 archives.
5. The result is a mod folder: one `.esm`, its archives and some loose files.
   Companion mods add the game-side features the converted content needs.

A regen is one cold run over the whole game. It does not keep caches between
runs, and its output does not depend on thread timing or hash-map order.

## Pairs

A pair is one entry in `crates/bacup_driver/src/model/source_pairs.rs`
(`SourcePair`, built by `build_source_pairs()`). The pair ids are `PairId` in
`crates/bacup_driver/src/api.rs`. The default is `fo76:fo4`.

| Pair | Source | Output plugin | App project |
|---|---|---|---|
| `fo76:fo4` | Fallout 76 | `SeventySix.esm` | Tales From Appalachia |
| `fnv:fo4` | Fallout: New Vegas | `FNV.esm` | Legends of the Wasteland |
| `fo3:fo4` | Fallout 3 | `FO3.esm` (masters `FNV.esm`) | Legends of the Wasteland |
| `skyrimse:fo4` | Skyrim Special Edition | `Skyrim.esm` | Fables of the North |
| `starfield:fo4` | Starfield | `Starfield.esm` | To The Stars |
| `oblivionremastered:fo4` | Oblivion Remastered | `Oblivion.esm` | Imperial City (coming soon, not selectable in the app) |
| `folon:fo4` | Fallout: London | `LondonWorldSpace.esm` | London Immigration |
| `fo4:starfield` | Fallout 4 | `Fallout4_SF.esm` | Tales of the Commonwealth (coming soon, not selectable in the app) |

A `SourcePair` names the source and target games, the source plugins (and the
optional ones, such as DLC), the output mod name, the setting keys for the game
folders, how the source plugins merge, and which pair it depends on.

`fo3:fo4` depends on `fnv:fo4`: `FO3.esm` masters `FNV.esm`, so New Vegas
converts first. `bacup-regen --pair legends` (or `--pair fnv:fo4,fo3:fo4`) runs
both in order (`crates/bacup_driver/src/regen/chain.rs`). The app's
Legends of the Wasteland project does the same.

The maturity of each pair differs. `fo76:fo4` is the most complete. The others
convert most records and assets, and report what they leave out (see
[contributing.md](contributing.md) for the known gaps).

## What a regen reads

- **The source game.** Its install folder, found from the app's settings or,
  for `bacup-regen`, the environment and `.env` (`read_env_path()` in
  `crates/bacup_driver/src/cli.rs`). The keys follow the game:
  `FO76_DIR`, `FONV_DIR`, `FO3_DIR`, `SKYRIMSE_DIR`, `STARFIELD_DIR`,
  `OBLIVION_REMASTERED_DIR` and so on.
- **Fallout 4.** `FO4_DIR`. The official DLC must be installed; the regen
  stops if one is missing (`crates/bacup_driver/src/system/target_masters.rs`).
- **The source archives.** Either a folder of BA2/BSA-extracted files
  (`<GAME>_EXTRACTED_DIR`), or the archives themselves read in place with
  `--source-archives`. Reading in place mounts each archive at its loose-file
  path (`creation-lib-rs/crates/source_vfs`, used by
  `crates/bacup_driver/src/regen/source_archives.rs`); a real file at that path
  wins.
- **Oblivion Remastered** also needs a `.usmap` mappings file. One ships with the
  reader; for another game build, dump your own and point
  `OBLIVION_REMASTERED_USMAP` or `--unreal-usmap` at it. Its Unreal
  archives are read by a separate .NET program in `devtools/bethesda_unreal/`.

Before a run, the app checks the inputs (`crates/bacup_driver/src/real_driver/preflight.rs`).

### Merging the source plugins

Most games ship a main plugin plus DLC. The merge stage flattens them into one
source plugin, keeps the winning version of each record, and gives each DLC its
own FormID range (`dlc_id_slots` in the pair). Code:
`crates/bacup_driver/src/regen/sources.rs` and `crates/conversion/src/merge_sources/`.

## The regen graph

`run_full_regen` in `crates/bacup_driver/src/regen/full.rs` prepares the run
and calls `run_unified` in `crates/bacup_driver/src/unified/driver.rs`. That
builds a stage graph (`creation-lib-rs/crates/regen_core`, `Graph` and
`StageSpec`):

```text
RecordTrack ─┐
             ├─> JoinTracks ─> post steps ... ─> PackBa2 ─> BakeLighting
AssetTrack ──┘
```

By default the asset track starts when the record track is done. With
`--concurrent-tracks` the two overlap, and each asset wave waits for the
record-track step it needs (meshes wait for the record fixups, for example).
Post steps run one at a time, in the order of `post_steps()` in
`crates/bacup_driver/src/unified/post/table.rs`; each has a gate that decides
whether it runs for this pair and these options.

`crates/conversion` (package `conversion_native`) holds the conversion phases.
Each phase is a `Phase` impl with a `PhaseId` in
`crates/conversion/src/phase/mod.rs`. The driver calls them through
`crates/conversion/src/api/`. Phases never call back into the driver or the
UI; they send events over a channel.

## The record track

`crates/bacup_driver/src/unified/record/track.rs` (`convert_record_track`) runs
these steps in order:

1. **Collect asset references** (`collect_assets.rs`): which meshes,
   textures and sounds the records use, for the asset track.
2. **Translate records** (`unified/record/translate.rs`).
3. **Creatures, equipment and weapon animations.**
4. **Fixups**: the pair's rules.
5. **Terrain**: convert it, or graft it from an earlier run.
6. **World** steps. For `fo76:fo4`: navmeshes, interior cells, persistent
   cells, locations, encounter zones, sky regions, vendor dialogue.
7. **NPC faces** and **object LOD** records.
8. **Scaffold the mod**, **convert scripts**, **build the plugin**.
9. **Validate the output** and **check runtime hazards**.

### Translation

Translation turns each source record into a target record. It is driven by the
record schemas, not by hand-written code per record type.

- The schemas are generated per game into `creation-lib-rs/crates/esp_schema`.
- `crates/conv_translate` is the schema-driven core: the per-pair plan of
  default rules (`plan.rs`; a snapshot of each pair's plan is in
  `tests/snapshots/plan_<pair>.txt`), field defaults, record order and
  emission.
- `crates/conv_translate_stage` runs the translate stage for every pair. The
  `TranslateV2` phase (`crates/conversion/src/phase/translate_v2.rs`) calls it.
- `crates/conv_core` holds the record store, the `World` that rules work on,
  and the FormID mapper (`mapper.rs`).
- `creation-lib-rs/crates/conv_codecs` reads and writes the packed subrecords
  that rules edit by hand (VMAD scripts, CTDA conditions, OMOD data, NVNM
  navmeshes) byte for byte.

### FormIDs

Source records keep a mapped FormID (`crates/conv_core/src/mapper.rs`).
Records the converter creates get stable ids from a registry, counted down from
the top of the plugin's range, so a new release does not move them
(`crates/conv_core/src/converter_ids.rs`, registries in
`crates/conv_core/src/converter_ids/<plugin>.tsv`). A run writes the ids it used
to `debug/converter_ids.tsv` in the mod folder. `bacup-regen
check-converter-ids` checks a run against the registry.

### Rules

A rule fixes one family of problems. It is a function in its own module:

```rust
pub fn run(world: &mut World<'_>, ctx: &Ctx) -> Result<Tally, ConversionError>
```

It reads and edits records through `World` and returns a `Tally` (counts and a
message for the report). Example:
`crates/conv_rules_fo76/src/misc/vault_status_token.rs`.

A rule is registered with the `rule!` macro in its group's `mod.rs`, which
names it and says which pairs it runs for:

```rust
rule!(FILL_FO76_VAULT_STATUS_TOKEN, "fill_fo76_vault_status_token", vault_status_token::run, fo76_to_fo4);
```

The group lists it in `FACTORIES`, and the crate's `rules()` collects every
group. The order rules run in is the plan in
`crates/conversion/src/store2/fixups_v2.rs`.

| Crate | Rules for |
|---|---|
| `crates/conv_rules_fo76` | Fallout 76 to Fallout 4 |
| `crates/conv_rules_legacy` | Fallout 3 and New Vegas to Fallout 4 |
| `crates/conv_rules_skyrim` | Skyrim SE to Fallout 4 (mostly translate hooks) |
| `crates/conv_rules_starfield` | Starfield and Fallout 4, both directions (mostly translate hooks) |
| `crates/conv_world` | world stages: encounter zones, interior cells, sky regions, vendor dialogue, navmesh info |

Older fixups in `crates/conversion/src/fixups/` still run from the same plan.

### Scripts and quests

- **Fallout 76 and Starfield** scripts come from the game's compiled
  scripts. BACUP decompiles them, adapts them to Fallout 4 and compiles them
  again
  (`crates/conversion/src/script_conversion.rs`,
  `crates/bacup_driver/src/unified/record/scripts.rs`).
  Many Fallout 76 scripts ship with their bodies removed. Hand-written method
  bodies in `crates/bacup_driver/resources/script_patches/` are spliced into
  them, and new scripts come from `resources/script_additions/fo76_fo4/`
  (`crates/conversion/src/script_patches.rs`). The `README.md` in
  `script_patches/` explains the patch format.
- **Fallout 3 and New Vegas** scripts are written in the GECK language.
  `crates/conv_fnv_scripting` translates them to Papyrus and builds the
  quest, dialogue, scene and voice data around them.
- **Skyrim** quests: `crates/bacup_driver/src/unified/record/skyrim_quests.rs`.
- Quest runtime plans shared by the legacy and Skyrim quests:
  `crates/conv_quest_runtime`.
- Scripts compile with the built-in Papyrus compiler
  (`creation-lib-rs/crates/papyrus_core`, called from
  `unified/record/script_compile.rs`). The Creation Kit is not needed.

### Building and checking the plugin

The plugin is built in memory and handed to the post steps. Validation
(`unified/record/validate.rs`) checks the output plugin and known Fallout 4
load-time crash patterns. `--deep-invariants` adds whole-run checks
(`crates/bacup_driver/src/regen/invariants.rs`).

## The asset track

`crates/bacup_driver/src/asset_plan/` plans the asset jobs from what the
records reference. `crates/bacup_driver/src/unified/waves/track.rs` runs them
in four waves:

| Wave | Needs (with `--concurrent-tracks`) | Converts |
|---|---|---|
| A1 | asset collection | sounds |
| A2 | record fixups | meshes |
| A3 | terrain | textures and materials |
| A4 | the whole record track | Havok files, behavior drivers, faces |

The work itself is phases in `crates/conversion/src/phase/`:

| Kind | Phases |
|---|---|
| Meshes | `ConvertNifsV2` (Creation Engine games), `ConvertGamebryoNifs` (Fallout 3, New Vegas, Oblivion), `StarfieldMeshes`, `ConvertUnrealMeshes` |
| Materials | `ConvertMaterialsV2`, `StarfieldMaterials`, `ConvertUnrealMaterials` |
| Textures | `ConvertTexturesV2`, `StarfieldTextures` |
| Havok and animation | `ConvertHavok`, `PostprocessHavokAssets`, `SynthesizeDrivers`, `StarfieldAnimations`, `ConvertUnrealAnimations` |
| Creatures | `DiscoverCreatureCorpus`, `PlanCreatureDependencies`, `ExecuteCreatureCorpus`, `ConvertCreatures` |
| Sound and voice | `CopySounds`, `WwiseAudio`, `AudioRewire`, `StarfieldSounds`, `StarfieldVoice` |
| Faces | `ConvertFace`, `CopyMaterializedFacegen`, `StarfieldFacegen` |
| Terrain | `ConvertTerrain`, `GraftTerrain`, `TerrainBtdWrite` |

They use the libraries in `creation-lib-rs/crates/`: `nif_core`, `havok`,
`materials`, `directxtex`, `terrain`, `audio`, `bsarchive`. Creature rigs and
clips also use `crates/conv_rigs` and `crates/conv_anims`.

Every job writes through one sink (`creation-lib-rs/crates/regen_core/src/sink.rs`,
`crates/conversion/src/sinks/`). With `--stream-archives`, assets go straight
into the BA2 archives instead of loose files first.

## Post steps

After both tracks join, `post_steps()` runs, in this order where they apply:

1. **Finalize plugin records** (`unified/post/plugin_finalize.rs`): regenerate
   model data and worldspace cell offsets.
2. **Build precombines** and **generate previs**
   (`unified/post/precombine_previs.rs`, on `creation-lib-rs/crates/previs`).
   No Creation Kit is needed.
3. **Write ESM**: the plugin is written once, here.
4. **Pair stages.** Fallout 3 and New Vegas get a converted Pip-Boy and weapon
   mods. Fallout 76 gets its menus and features rebuilt for the Tales From
   Appalachia companion (`unified/post/tales_ui.rs`, `unified/post/catalogs.rs`,
   `crates/bacup_driver/src/tales_ui/`).
5. **Item icons** for every pair into Fallout 4 (`crates/item_icons`).
6. **Upgrade Fallout 4 materials** (`--upgrade-fo4-materials`) and, for
   `fo76:fo4`, **repair face heads**.
7. **AnimTextData**, when the pair or options need it
   (`unified/post/anim_text.rs`, generated by `creation-lib-rs/crates/ck`
   without the Creation Kit).
8. **LOD** (`crates/bacup_driver/src/regen/lod.rs` on
   `creation-lib-rs/crates/lodgen`). LOD quality profiles are JSON files in
   `bacup/scripts/lod_settings/`.
9. **Collision validation** (`--validate-collision`, report only).
10. **Pack BA2** (`crates/bacup_driver/src/unified/pack.rs`). The default is
    `<plugin> - Main.ba2` and `<plugin> - Textures.ba2`, split when they pass
    the size cap. `--expanded-archives` packs one archive per kind (Meshes,
    Materials, Sounds, Animations, and so on).
11. **Bake lighting** (`--bake-lighting`; `unified/post/lighting.rs` on
    `crates/transport_bake`).

## Catalogs

Some converted features need data the plugin format cannot carry: menu
layouts, perk cards, challenge lists, pet rewards, music sets and more. BACUP
writes that data as JSON **catalogs**, one file per plugin, at
`F4SE/Plugins/<owner>/<feature>/<plugin>.json`
(`creation-lib-rs/crates/mk_core/src/plugin_catalog.rs`). The owner is the
companion mod that reads it at run time. Catalogs from several plugins stack in
load order, so another mod can add to them.

The emitters are in `crates/bacup_driver/src/catalogs/` and the post steps
above. The JSON schemas for hand-edited catalogs are in
`resource/catalog_schemas/`; the catalog editor
(`crates/app_catalog_editor`, Tools menu in BACUP) edits catalog files with
forms built from those schemas.

## Companion mods

Converted content calls code that Fallout 4 does not have: Fusion Framework,
Fusion Papyrus natives, Fusion HUD and the per-pair mods (Tales From
Appalachia, Legends of the Wasteland and the others). These are F4SE plugins
with their own repositories; they are not in this repository.

`crates/bacup_driver/resources/companions.toml` lists them: name, label, Nexus
page, the file that marks an install, and which pairs need it. When BACUP
deploys a conversion it also installs the companions the pair needs
(`crates/bacup_driver/src/real_driver/companions.rs`), and uses a copy you
installed from Nexus if there is one. Settings pages for the companions come
from each mod's shipped `.toml` (`crates/bacup_driver/src/model/split_mods.rs`).

## The output

A regen writes a mod folder, `mods/<ModName>/` under the BACUP folder, where
`<ModName>` is `SeventySix`, `FNV`, `FO3`, `Skyrim`, `Starfield`,
`OblivionRemastered`, `London` or `Fallout4_SF`. It holds:

- the plugin, such as `SeventySix.esm`, and its `Strings/`;
- the BA2 archives;
- `data/` for loose assets that were not packed;
- `F4SE/` for catalogs and other runtime files (never packed);
- `yaml/`, the plugin exported as YAML records (`--export-yaml`, on by
  default), handy for reading and diffing;
- `debug/`, with `converter_ids.tsv` and other run data;
- `logs/<date>-<time>-pid<pid>/logs/` (from `bacup-regen`): `regen.log`,
  `conversion_report.md` (what converted and what failed),
  `conversion_timing.json` and `run_state.json`.

`--deploy` copies the result into Fallout 4's Data folder and adds the archives
to `Fallout4Custom.ini` (`crates/bacup_driver/src/regen/deploy.rs`).
`--undeploy` removes it again (`regen/undeploy.rs`).

## Other run modes

`bacup-regen --help` lists every option. The main ones:

| Option | What it does | Code |
|---|---|---|
| (none) | full regen | `regen/full.rs` |
| `--upgrade` | update an earlier conversion to a new release | `regen/upgrade.rs` |
| `--assets-only` | convert assets only, against an existing plugin | `regen/assets_only.rs` |
| `--scripts-only` | convert and compile scripts only | `regen/scripts_only.rs` |
| `--previs-only`, `--lod-only`, `--pack-only` | resume from that step | `regen/resume.rs` |
| `--records-only` | records only, no assets | `cli.rs` |
| `--user-mod <plugin>` | convert a mod made for the source game, against an existing conversion | `regen/user_mod.rs` |
| `--no-scripts`, `--no-nifs`, `--no-textures`, `--no-lod`, ... | skip one kind of work | `cli.rs` (`PHASE_FLAGS`) |
| `--taps <folder>` | write raw-record snapshots between stages, for diffing | `crates/regen_taps` |

The app (`bacup/bacup_app`) runs the same code. `app.rs::start_run` hands a
`RunRequest` to `crates/bacup_driver/src/real_driver/jobs.rs`, which calls the
same `run_full_regen` and resume functions. The projects in
`bacup/bacup_app/src/project.rs` map to the pairs in the table above.

## Where to look

| You want to change | Start in |
|---|---|
| how one record type translates | `crates/conv_translate` (plan, defaults) and the pair's `conv_rules_*` crate |
| a fix for one family of records | a rule module in `crates/conv_rules_<pair>/src/<group>/` |
| world data (cells, navmesh, encounter zones) | `crates/conv_world`, `crates/conversion/src/world_stages.rs` |
| a Fallout 76 script that does nothing | `crates/bacup_driver/resources/script_patches/` |
| Fallout 3 or New Vegas scripts and quests | `crates/conv_fnv_scripting` |
| mesh, material or texture conversion | the phase in `crates/conversion/src/phase/` and the library in `creation-lib-rs/crates/` |
| Havok, skeletons, creature rigs | `crates/conv_rigs`, `crates/conv_anims`, `creation-lib-rs/crates/havok` |
| stage order, gates, packing | `crates/bacup_driver/src/unified/` |
| the app | `bacup/bacup_app` |
