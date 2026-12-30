# Bethesda Unreal asset import

Shared installed-archive reader for BACUP sources that combine Bethesda records
with Unreal rendering assets. FModel is not required. The reader uses CUE4Parse
and the `<game>.usmap` beside it, or one the user picks; Rust performs DDS, BGSM, PBRM and NIF writing.
No source game assets are included in this repository.

Oblivion Remastered is the first registered adapter. Future sources supply their
own install layout, Unreal version/mappings, legacy record schema, material
recipes, object/component bindings and animation profiles. Do not infer these
from an engine family or register unknown future release IDs.

## Preview Regen (2026-11-03)

Normal Regen is enabled for `oblivionremastered:fo4`; complete Oblivion gameplay
is no longer a prerequisite. Setup still requires the installed games, extracted
source/index data, matching `.usmap` and the packaged Unreal reader.

The preview emits supported ESM/world/cell/LAND/sound records and reports omitted
content in the run diagnostics. One/two-handed blade and blunt weapons
reuse the FNV/Skyrim native FO4 melee templates. NPCs retain names, sex, health,
supported inventory and ACHR placements on a FO4 human template; source appearance,
race abilities, AI packages, factions and spells are incomplete. Bows, staves and
creature rigs are reported as unsupported rather than emitted with invalid behavior.

SCPT and QUST enter the existing legacy scripting pipeline. Supported scripts
are translated to Papyrus and compiled; VMAD attachments require positive PEX
evidence. Quests use the shared FO4 stage/fragment builders. TES4 conditions and
quest-target layouts still require adapters, so affected quests are reported
individually. DIAL/INFO conversion is not yet enabled. Original SCPT text and a
per-script source archive are preserved in diagnostics' `source_scripts/`; the
translation log and compile manifest describe conversion outcomes. Unsupported
scripts leave their world objects available without the missing behavior.
Animations and complete remastered mesh/PBR/BTD4 coverage remain incomplete.
Normal Regen still uses the legacy asset path; the explicit Unreal import and
world-plan commands below remain separate. Existing import receipts are consumed
by record conversion. This preview is not a whole-world playability claim.

Earlier validation notes below describe the old complete-gameplay gate; that
gate has been removed. Validation for this preview is offline only.

The installed-world/script preview on 2026-11-03 completed successfully and emitted
863,142 records, including 85 WRLD, 35,565 CELL, 31,832 LAND, 1,042 WEAP, 2,643 NPC_
and 2,331 ACHR, to `Oblivion.esm`. It translated 241 SCPT, compiled 229 and attached
148 script bindings. References to bases that failed conversion are now omitted.
The FO4 target-shape audit reported zero hazards. Asset conversion was disabled;
this does not prove asset coverage or playability. That run emitted no quests;
the subsequent QUST DATA adapter correction passed the production-reader fixture,
including stage output and VMAD attachment only after successful compile evidence.
The corrected quest path has not been rerun against the entire installed world.

The conversion library passed 1,500 tests (77 ignored); final Oblivion binding and
driver accounting tests passed. After correcting the new route/actor fixtures,
the broader regression run has only the two previously documented FO76 Crane
fixture failures outstanding. No game was launched or mod deployed.

## Run the connected prototype

From the repository root, with .NET 10 and the Rust/MSVC toolchain:

```powershell
dotnet build devtools/bethesda_unreal/Extract.csproj
cargo build -p bacup_driver --bin bacup-regen
bacup-regen unreal-import --manifest devtools/bethesda_unreal/samples/imperialcity-manhole.json --install "C:/Games/Oblivion Remastered" --usmap "C:/path/to/OblivionRemastered-5.3.2-.usmap" --output "C:/path/to/new/ImperialCitySample"
```

Use the bacup-regen executable just built, not an older executable on PATH.
The output must be a new directory outside the source installation. The importer
runs registered convert_unreal_materials then convert_unreal_meshes phases,
checks material-slot bindings, and publishes the staged directory only after both
succeed. It creates six assets (one NIF, BGSM, PBRM and three DDS textures),
source evidence under debug/unreal, .game=fo4 and unreal_import.json.
It does not create a plugin or deploy anything.

`samples/imperialcity-terrain.json` runs the same `unreal-import` command for one
covered Tamriel cell. A manifest can supply multiple `terrain` entries, each with
its source packages, target worldspace EditorID, explicit cell coordinates and
calibrated transform. `target_plugin` must match the plugin owning that worldspace.
Terrain invokes `convert_unreal_terrain` after mesh/material conversion; a failed
phase leaves no published output directory.

The terrain phase extracts cooked landscape heights, normals, paint masks,
material instances and compiled shader bindings. It writes 129-by-129 BTD4 cell
geometry, authenticated `.uterrain` component/index files and DDS textures with
their original compressed mips and colour space under the mod's root `Terrain/`.
The existing pack/deploy path keeps this directory loose. The native Fusion terrain
consumer requires matching support; a BTD4 alone does not carry these materials.
Duplicate material instances share recipes. Unsupported shaders, missing masks,
incomplete cell coverage and conflicting shared texture banks fail conversion.
The supported material baseline is dry, unburnt forest/swamp/path terrain.

This sample produces terrain assets for an existing converted worldspace. It
does not generate its plugin, far LOD, grass instances or navigation.
When record conversion runs with this import receipt in its mod directory, it
updates the matching LAND heights and normals after rebuilding worldspace groups.
The target plugin and worldspace must match the BTD4 header, and every requested
cell must already have a LAND record. Missing cells, disabled height maps and
unrepresentable height deltas fail before any LAND edits are written.
Texture layers, colors, FormIDs and group placement stay intact. Native LAND
still uses 128-unit sample spacing and 8-unit height quantization; dense rendering
and collision retain the BTD4 grid. It is not the complete Tamriel conversion.

`samples/imperialcity-manhole-blueprint.json` imports the complete visible blueprint:
the manhole and its iron insert, with two materials and collision (11 assets).
Its source is a DOOR, so this visual sample intentionally has no STAT binding and
does not implement opening/teleport behavior.

The sample's explicit scale/offset are a **calibration hypothesis**, not a generic
Unreal-to-Bethesda transform. The offset incorporates the observed parent
blueprint component Z=5.735889 at scale 0.7. The symmetric manhole cannot verify
handedness; compare an asymmetric object and actual placement before world import.
Do not apply this transform globally.

## Supported boundaries

- Reads .pak/.utoc/.ucas through CUE4Parse, with inherited material parameters,
  parent evidence, raw mip payloads and static-mesh LOD0 render buffers. Scoped
  parameters preserve layer/blend identity instead of collapsing equal names.
- Decodes complete, single-layer UE5 virtual-texture top mips (BC1/BC3/BC5/BC7,
  RawGPU/ZippedGPU), checks bounds and coverage, and crops tile borders. Required
  channels can use these BGRA exports; missing base-color mips use sRGB filtering.
  `udim_tiles` gives the tiles across and down a UDIM sheet, whose UV unit covers one tile.
- Writes FO4 BSTriShape sections with explicit BGSM paths, material-slot overrides,
  affine component transforms and read-back checks. Normals use the inverse
  transpose, with winding corrected for reflected transforms.
  Meshes with vertex painting, invalid buffers or unresolved slots fail.
- Mesh imports accept a single `package`, explicit `parts`, or a `blueprint` package.
  Blueprint imports compose parent and instance matrices and assemble one NIF,
  including each part's collision and the root Havok flag. Repeated source meshes
  are decoded once per assembly. Material recipes must still cover every slot.
- The oblivion-base-nnrm-v1 recipe accepts a restricted opaque M_BaseMaterial
  family. Layered, masked and unhandled parameter
  overrides fail. Other material families need separate recipes.
- Compiled material bindings select scalar metallic or alpha remapped by
  `MetalicMin`/`MetalicMax`. Packed RG normals and B roughness were traced in the
  installed SM6 shaders. An inactive NNRE override is accepted only when the
  compiled texture bindings use NNRM. AO defaults to 1; Fusion normal orientation,
  weather/frost and dynamic effects remain unverified. Normalized material schema
  v2 replaces the incorrect alpha-times-scalar prototype; re-export old samples.
- Optional `static_collision` builds FO4 Havok collision from render triangles.
  Havok-degenerate triangles are omitted only from collision and counted in the
  mesh evidence. This does not preserve source physics, moving-body behavior or
  material-dependent collision. It needs an in-game physics test.
- Layered window materials (tinted glass, iron, grime) are baked to one texture set from their mask, in the mask's UV
  set. Stained-glass overlays, breakup masks and other blends are refused, and the model keeps its classic NIF.
- Emissive light planes behind windows are light sources and are left out of the model.
- Standard mesh output uses UV0, or the UV set its material was baked for, and recalculated tangents.
  Only trees read their whole Nanite geometry (operation `nanite-mesh`, a binary vertex and triangle file): the importer
  keeps trunk and limbs as simplified geometry, bakes the leaves and twigs into alpha-tested branch cards and writes
  a distant model (`<model>_lod.nif`) that the object LOD ships as it is. Other meshes use their render LOD0, Unreal's reduced
  stand-in for Nanite. Where that lost more than a fifth of the surface (walls and steps of separate stones, lattices), the `mesh`
  operation returns the coarsest Nanite level that keeps the surface, at most 50,000 triangles (`nanite_error`). Separate experimental phases now
  handle skeletal meshes/animation tracks, cooked navigation and BTD4 landscape
  geometry; these phases are not a complete full-world Regen adapter.
- Experimental Oblivion record rules cover WRLD/CELL/LAND/REFR/STAT layouts,
  typed embedded references and source topology with FO4 group headers. Unsupported
  record types and placed refs to their bases are excluded before allocation.
  This is not complete world conversion: LTEX synthesis, other base objects,
  actors and gameplay records still need integration. An imported mesh can specify
  `source_form` (`ObjectID:Plugin`); record translation reads `unreal_import.json`,
  validates its built NIF and source STAT, replaces MODL and OBND, and prevents
  vanilla EditorID substitution. This does not schedule a full world asset import.
- Form indexing follows FormID -> blueprint inheritance -> active SCS/native
  components, inherited templates, material overrides and child actor templates.
  It preserves the component hierarchy and original affine instance matrices.
  Empty instance overrides remain empty. Null SCS templates skip their unexecuted
  children; cooked instancing without a template remains unsupported. Sockets,
  instance custom material data and unresolved parents remain explicit failures.
  Skeletal mesh components are marked `skeletal` and particle effects are listed
  in `notes`: WEAP models bake the skeletal mesh at its reference pose (the "mesh"
  export reads LOD0 of a skeletal mesh too) and report the left-out effect; every
  other record type refuses both. Construction scripts are not executed.

BACUP setup recognizes the nested legacy Data directory and sibling Unreal Paks,
stores a .usmap path if the user picks one and writes `.bacup/unreal_inventory.json`, Oblivion's
`.bacup/unreal_bindings.json` and `.bacup/unreal_localization.json` during extraction.
These are source indexes, not proof that every listed asset is convertible. Setup
requires all three files. The
project is displayed as experimental. Full conversion is deliberately rejected
before regeneration because no complete Oblivion record/world/runtime adapter
exists yet; remaster input must never fall through to FNV's NIF/animation route.
Setup requires index revision 4, invalidating indexes without source localization
and complete component metadata. A failed refresh clears the revision marker.

The source snapshot assembles the complete `AltarESPMain.esp` master lineage before
translation, preserving source ownership and the winning record's cell topology.
English `LOC_` values come from the installed `Game/en/Game.locres`, with conflicting
namespace values rejected. Missing player-facing text blocks assembly. A missing
name on a faction marked HiddenFromPlayer retains its exact source token and is
listed separately in `provenance.json`; it is never replaced with an invented name.

Schema Forge already supports `oblivion`. The `oblivion-remaster-bindings`
correction adds optional XAAG GUID words and a byte-preserving XACN map buffer to
placed records. The GUID words are integers, never FormIDs. Apply it with
`cargo run -p schema_forge -- correct oblivion-remaster-bindings --game oblivion`;
this refreshes both the schema store and generated embedded schema. Unreal asset
properties continue to use the matching `.usmap`, independently of the ESP schema.

Animation decoding also needs `CUE4Parse-Natives.dll`. Build the pinned native
decoder with `devtools/bethesda_unreal/build-natives.ps1 -OutputDirectory <reader-dir>`.
BACUP shipping invokes this build and requires the DLL plus its bundled licenses.
The installed first- and third-person sprint clips decode successfully offline;
this does not establish FO4 humanoid retargeting or runtime behavior.

## Reader protocol

BACUP.Unreal accepts one JSON request-file argument:

```json
{
  "schema": 1,
  "paks": "C:/Games/Source/Content/Paks",
  "usmap": "C:/Mappings/source.usmap",
  "engine": "GAME_UE5_3",
  "game": "oblivionremastered",
  "operation": "mesh",
  "package": "/Game/Art/Example",
  "output": "C:/Scratch/new-export"
}
```

Operations: inventory, metadata, material, mesh, nanite-mesh, scene, oblivion-forms. Inventory and
oblivion-forms use the package field as an optional substring filter. The latter
records per-form status and error counts, including duplicate FormIDs. Output
manifest schema is bethesda-unreal-export-v1,
with operation/source/engine/game, usmap SHA-256, mapping compatibility and reader version. Unsupported
inherited optional textures are recorded, not silently dropped; recipes decide
which channels are required. Source export directories remain disposable.

`BACUP.Unreal --serve` reads the same request as one JSON line per stdin line and answers each with
`{"ok":true|false,"error":...}` on stdout; the archives are mounted once per process, so bulk mesh and
material exports skip the per-asset .NET start and mount. An optional `source_stamp` is copied into the
manifest verbatim; `"metadata": true` exports meshes without geometry and material textures without pixels
(planning), and `texture_store` hard-links each material texture payload from one shared copy. BACUP's `ExportPool` (mk_core) runs one server per worker thread and caches regen
record-model exports under `extracted/<game>/.bacup/exports/<operation>/`, reused while the source stamp matches.

The old list/dump/sample export CLI remains available for prototype compatibility.
Its assembly is now BACUP.Unreal, in this directory.

`BACUP.Unreal --self-test` checks component inheritance, overrides, active-node
selection, child actors, null references and cycle rejection without game files.
The optional mesh `component_transform` is a row-major 3x4 affine matrix applied
before the sample's scale/offset. `material_overrides` is a slot-indexed array of
package paths; null slots keep the mesh's original material.

## Runtime ownership

Fallout 4: Imperial City uses B21_ImperialCity for game rules and
FusionFramework (AnimationBridge) for shared clip playback. The generated asset/plugin directory
is OblivionRemastered; it must not overwrite the authored companion.

AnimationBridge already has sprint/mount/dismount roles and per-actor clip
availability checks. Preserve actual Remastered sprint clips independently of
FNV's available animations. Player first/third-person graphs need their own path.
Horse clip playback is shared already; Northern Fables' mount interaction and
camera fixes still need separation from Skyrim combat and saddle assumptions.

Shared resource selection, cast-phase consumption, regeneration, cost dispatch
and magicka HUD now live in FusionFramework. Northern Fables registers its pools and
Skyrim cost callbacks through ResourceAPI v1; its level/skill formulas, stamina,
disease, invisibility and casting input stay in Northern Fables. Both DLLs build;
the shared resource tests and Northern Fables' 104 formula assertions pass.
BACUP ships FusionFramework with every conversion.
An isolated FO4 1.11.240 test registered a Northern Fables resource pool through
FusionFramework: damaging magicka from 100 to 50 set a two-second regeneration delay,
then it recovered to 100 with delay zero. Casting, cost callbacks, the HUD and
Oblivion spell policies still need in-game verification.

## Validation and packaging

Use cargo test for mk_core, mk_index, materials_native, conversion_native,
bacup_driver and bacup_app. The material writer reads DDS/BGSM back; the mesh
writer reads NIF back. Validate PBRM with the actual Fusion parser using
../oblivion_remastered/validate_pbrm.cpp, then test visually in FO4.
Static checks do not establish in-game support.

`oblivionremastered.usmap` is our own dump of the installed game, made with UE4SS's `DumpUSMAP()`. Where an enum has
several names for one value the shipped file keeps the first: that is the name the engine uses, and CUE4Parse would
take the last. A game patch that changes its classes needs a new dump.

The reader rejects object deserialization failures instead of accepting CUE4Parse's
partially decoded objects. The release mapping with SHA-256
`8DB7A6D90C4797DCCE0A6602EDCCC68B19AF14377A281ADC7FA6C89803FC08CC`
omits BodyInstance's `bOneWayInteraction`, `bOverrideSolverAsyncDeltaTime` and
`SolverAsyncDeltaTime` at indexes 21–23. The Oblivion adapter corrects only that
exact mapping in memory; other games and mapping hashes are untouched.
The property order was verified offline against the installed executable
SHA-256 `B7BE7E6EBE9424F6FDF274F5E7A59372DE103E043AB5B66C60E021C0C89DF457`:
the reflected property array has CollisionProfileName at RVA `0x77479B8`,
with the three omitted descriptors immediately preceding it. No game was launched.

The installed ANCastleBase01 Form (0001B79A) resolves to its remastered Anvil mesh,
a -90 degree component yaw and MIC_ancastle_base material override, while its
legacy record names a Skingrad NIF. ANCastleComplete01 now resolves to 294 components
and 262 mesh placements, including 180 instances recovered from 19 ISM components.
The earlier claim that those instances were absent was incorrect: the old mapping
failed before instance deserialization and the reader silently returned partial objects.

The strict installed-source scan covered 48,475 Form packages: 14,431 resolved
component graphs, 28,082 forms without blueprints, 3,177 unsupported forms and
2,785 errors. Those counts describe scene indexing, not successful mesh/material
conversion or playability. Full Regen remains blocked.

The installed `TBasePassPSFNoLightMapPolicy` shaders were extracted from IoStore
and disassembled with Windows SDK DXC, without a game launch. For the manhole,
shader `47FC21E594948F73C9F9034C21C0415C9B162CD6` reads scalar `Metallic` at
preshader float offset 38. Iron-cast shader
`3AA45A79855FDF13B59DB799EEAECA3D0D9021A7` instead reads `MetalicMax`/`MetalicMin`
at offsets 38/39 and remaps sampled NNRM alpha. Both remap B for roughness and
reconstruct tangent normal Z from RG. The material output trace uses UE5.3's
[GBuffer encoding](https://github.com/chenyong2github/UnrealEngine/blob/5.3/Engine/Shaders/Private/DeferredShadingCommon.ush#L847)
and [preshader opcode definitions](https://github.com/chenyong2github/UnrealEngine/blob/5.3/Engine/Source/Runtime/Engine/Public/Shader/Preshader.h#L17).
The reader rejects shader-map decoding errors as well as object errors.
The castle material has 15 layer
entries, UV1 detail masks and world-aligned breakup; the current single-layer
recipe correctly rejects it. The required 2048x2048 virtual masks now export,
including separate Blendmask parameters at layer indices 1 and 7. Exporting the
pixels does not reproduce the shader's blend, UV1 and world-position semantics.

Offline checks on 2026-11-02 passed 1,674 tests across the record translator,
legacy rules, translation stage, conversion and material libraries (77 ignored),
plus the additional Oblivion header/topology regression and the archive-reader
self-tests. Full regeneration remains blocked. No game was launched for these
checks; the user's stop-testing instruction remains in effect.

After integrating main, the app, driver, conversion, core and extraction library
suites passed 2,075 tests (78 ignored). Companion deployment's self-contained
TES test and shipping-script checks passed. The first combined run exposed a bad
FNV fixture assertion in the new topology test; correcting that assertion cleared
the failure and the following shared-store failures.

ship_bacup.ps1 -Build publishes a self-contained win-x64 reader to
resource/bethesda_unreal. Development builds resolve the Debug/net10.0 helper.
The public BACUP snapshot includes this source directory and excludes bin/obj.
The standalone Imperial City companion is an authoring workspace until it has
runtime code; it is not added as an empty required binary to release packaging.

Verified 2026-11-02: connected import from the installed game wrote all six assets.
The NIF contains 1,619 vertices and 2,706 triangles, confirmed by modkit inspect.
DDS/BGSM/NIF read-back passed; the existing Fusion PBRM parser accepted the new
material and found all referenced textures. Repeating the import to the same
destination was refused without changing its receipt. A self-contained published
reader successfully inventoried 13 matching source packages.

The touched-crate suite reported 2,862 passes, 86 ignored and two failures in
the bacup_driver quest-runtime tests callable_counts_match_live_bound_manifests
and requested_22_quest_patches_have_exact_reconciled_member_sets. They expect 66 Crane quest members while the patch also contains Scene.OnEnd.
Shipping-script tests passed. See the later installed-game results below.

Further verification 2026-11-02: the updated mesh importer produced the same six
assets with a rotated component, explicit material override and FO4 static
collision. `modkit nif inspect` confirmed bhkNPCollisionObject, bhkPhysicsSystem
and BSXFlags alongside the visual BSTriShape. Of 2,706 visual triangles, 1,282
fell below Havok's collision tolerance and were omitted from collision only.
This fallback remains unverified in-game. Reusing the output directory was
refused and its receipt stayed unchanged.

The latest five-crate run (mk_core, mk_index, conversion_native, bacup_driver,
bacup_app) reported 2,762 passes, 83 ignored and the same two baseline FO76 quest
failures. Scene-reader self-tests and .NET build passed. Full game extraction,
record/world translation and whole-area gameplay validation remain incomplete.

Installed-game verification 2026-11-02 used B21_ImperialCityProbe in an isolated
mod-manager profile, entered QASmoke without loading or saving a user save, and
loaded TES, migrated Northern Fables and Fusion Shaders. The first mesh load
crashed because FO4 reads Backlight Power only when Rimlight Power is FLT_MAX;
the importer now writes that sentinel, with a regression assertion. The next
spawn loaded 3D and remained stable, but appeared purple. Its linked texture set
was empty. The importer now copies diffuse and normal paths from the generated
BGSM into that set; read-back tests pass. The regenerated asset has not been
visually retested: the user stopped in-game testing, and no game test process
remains. Do not resume in-game tests without a new user instruction.
The conversion library suite passed 1,457 tests, with 73 ignored.
A self-contained companion integration test checks TES deployment and removal
for all three TES source identifiers while preserving unrelated plugins.
The two older companion parity tests require MK_PARITY_DIR and did not execute
their fixture comparisons in this run. This is not whole-world playability.

The composite/instance and compiled-material fixes passed 2,622 library tests
across nine crates (109 ignored), plus the reader self-tests and a clean .NET
build. The complete manhole blueprint imported 11 assets: one composite NIF,
two BGSM/PBRM pairs and six DDS files. Both PBRMs passed the actual Fusion
parser with all texture paths present; modkit confirmed two mesh shapes and
their static collision. These are offline checks; full Regen remains blocked.

Serial verification on 2026-11-02 assembled all 12 installed source plugins into
1,188,526 winning records and resolved 50,135 localized fields. The sole missing
token is the name of hidden faction AltVoiceFaction; the snapshot preserves and
reports it. First- and third-person sprint exports pass with the pinned native
ACL decoder. The Tamriel landscape index visited 3,075 packages without errors,
finding 225 landscape packages and 900 components; this is inventory coverage,
not converted terrain coverage.

The installed castle check now passes after fixing BC5 detail-normal decoding
and floating-point cancellation in the affine surface encoding. All 1,626 visual triangles,
static collision, texture bindings and layered PBR materials survive read-back.
`F4FS_UnrealSurface_v2` stores `FUS2`, version 2, with the same 32-byte header and
eight float4 rows per triangle. The first two rows' W values hold the triangle's
UV0 origin; XYZ reconstruct each value from `(UV0 - origin, 1)`. Remaining W values
are zero. This requires the matching Fusion Shaders reader and HLSL; v1 metadata
must be regenerated. Both versions remain protected against index-order changes.
The shader layer passes six Unreal layer tests with 258 assertions,
including GPU evaluation through the opaque prepass; a shader input-order error
found by that test is fixed. It is not deployed.

The navigation reader now preserves the source's double-precision coarse and
detail vertices. CUE4Parse's FVector conversion rounded them to floats before
the UE-to-FO4 transform, causing the earlier failure on tile [-88,-80,0]. The
replacement reader is verified for UE 5.3 native navigation version 26; other
layouts are rejected. Navigation exports carry `vertex_precision: source-f64`,
and the importer refuses older rounded exports with a re-export instruction.
Binary reader self-tests cover precision, detail indices, invalid coordinates,
truncation, version rejection and the end position. Fresh installed-game exports
successfully read the persistent Tamriel owner and a 378-tile chunk containing
18,112 detail triangles.

The source contains malformed detail triangulations, including tile [-81,-74,0],
polygon 26. None of the chunk's 378 tiles contains a cooked heightfield cache.
UE routing links use coarse polygon neighbors, while detail triangles supply
heights ([UE 5.3 navigation source](https://raw.githubusercontent.com/chenyong2github/UnrealEngine/5.3/Engine/Source/Runtime/Navmesh/Private/Detour/DetourNavMesh.cpp)).
Valid detail surfaces now pass through without clipping. A malformed surface can
be retriangulated only when every referenced height sample lies on the polygon's
boundary and every boundary segment exists in its detail mesh. The repair keeps
all these samples and minimizes the worst height change over the source's
first-hit height surface. Uncovered regions that cannot be reconstructed from a
complete boundary remain errors. `debug/unreal/navigation/conversion.json` lists
each repaired tile and polygon, uncovered area in squared FO4 units, and maximum
height change in FO4 units. Repairs change height interpolation between source
samples. Edge matching also excludes a triangle's own vertices and tests
horizontal position before height, preventing artificial vertical slivers.

The installed 378-tile fixture now passes: 18,112 source detail triangles become
30 FO4 navmeshes with 21,575 triangles and 3,468 portal links. Binary roundtrip and
finalized topology checks pass. A separate per-tile check compares source neighbor
connectivity against finalized FO4 connectivity: all 649 connected components
retain the same coarse source vertices. There are 34 recorded repairs; the largest
height change is 41.1549 FO4 units. Collision clearance, exact cross-tile route
parity have not been validated.

The regen's `Convert Unreal Navmeshes` step lists every map (operation `maps`), binds
each `L_<EditorID>` map to its CELL or WRLD and imports its humanoid navigation.
Doorway-sized off-mesh links become floor strips; jumps and drops are left out. The
installed remaster covers 1,816 interiors and 56 worlds (19,414 navmeshes, 29.7M
triangles); 4,543 of 4,558 load doors bind, and 718 of the 951 interiors with
several load doors are walkable from each door to every other. The step needs a
reader built after the `maps` operation was added.

The full conv_world, conversion_native and bacup_driver suites pass 2,592 tests,
ignore 88 and report only the two previously documented FO76 Crane quest fixture
failures. Both installed navigation checks pass when explicitly enabled. BACUP
builds successfully. No in-game test, deployment or full Regen was performed.

Full Regen stays disabled until the requested complete gameplay conversion is
implemented and verified. Remaining blockers include native layered-draw binding
to FO4's mutable pooled index buffers, whole-world terrain material coverage,
grass placement, terrain LOD, actor retargeting/runtime
and Oblivion gameplay systems. The external BTD4 path now includes a native dense
collision adapter; its game lifecycle remains untested. Offline
asset and schema checks are not evidence of whole-world playability. No full Regen,
deployment or additional game test has been performed in this pass.

Terrain verification on 2026-11-03 passed through the production phase for 56
covered cells, four source components, three deduplicated material recipes and
31 files. The public `unreal-import` CLI also produced the committed one-cell
sample with the loose root `Terrain/` layout. Packaging tests keep those files
out of BA2 archives. The four affected Rust suites passed 2,730 tests, ignored
94 and reported the same two FO76 quest-fixture failures described above.

The matching Fusion terrain implementation builds the F4FS DLL and uses the actual dense render vertices for external
terrain collision, retaining native surfaces where dense geometry was not built.
The native branch passed all 3,697 host tests; the combined main revision passed
386 focused checks and the CLI-artifact D3D11 test. That test stages four source
components, compiles both shader variants, reads finite material pixels and unit
normals back from the GPU, and verifies resource/sampler restoration. No game was
launched and nothing was deployed. Whole-world material coverage, far LOD and
source grass placement remain unfinished.

LAND synchronization now passes the installed-source one-cell CLI artifact:
all 1,089 native posts encode with at most 4 world units of rounding error.
Synthetic checks verify coordinate orientation, negative cell coordinates,
world isolation, preserved topology/texture fields and rejection without partial
edits. This is an offline record test, not an in-game height-query test; finer
terrain details between native LAND posts are still absent from native queries.
The affected conversion/driver regression suites passed 2,488 tests, ignored 87
and reported only the same two FO76 Crane fixture failures. The installed-source
LAND sample was run separately, together with the two synthetic checks.
The BACUP driver rebuild passed.

The terrain follow-up adds `landscape-catalog` for a complete `/Game/Maps` scan,
including component transforms, every cooked material quality variant and grass
definitions. The installed scan read 15,655 map packages without decoder errors:
332 contain landscape, with 1,891 components across 60 map roots. Its 5,429 cooked
material entries contain 537 distinct shader hashes; three hashes are currently
verified, covering 21 quality entries. This is an inventory, not whole-world
material support. Grass comprises 46 types, 282 varieties and 55 mesh references;
their material overrides require 111 distinct mesh/material combinations. The
planner preserves the ordered override slots and records the converted model for
each grass type and variety index. The source includes grid and Halton placement,
Uniform, Free and LockXY scale modes, and custom `GrassControlPoints` in 33
varieties. Actual remastered grass placement and runtime rendering remain
incomplete.

`unreal-world-plan` now records coverage for every legacy WRLD in the winning
plugin load order and fills terrain imports from complete catalog coverage of
native LAND cells. Missing exterior grids, uncovered samples, unverified material
variants, grass placement and unbound landscape maps stay explicit blocking
issues. Catalog geometry coverage still requires actual height/visibility export
validation. Object calibration retains double precision until NIF conversion.
The installed-source report covers 85 worldspaces: 22,458 of 31,815 located LAND
cells have catalog coverage, producing import plans for 56 worlds. Another 9,357
cells lack complete coverage, 17 LAND parents lack exterior grid coordinates,
and four landscape maps need explicit world/interior bindings. The installed
catalog check verifies all 282 grass variety bindings and 111 mesh/material
dependencies; empty cooked grass types preserve Unreal's default-empty array
semantics. Null material slots retain the source mesh material, and different
overrides on the same mesh produce separate NIFs.

The grass binding regression run passed 2,492 conversion/driver tests with 88
ignored; the only failures were the two existing FO76 Crane member-count
fixtures. The driver rebuild and installed catalog check passed. Fusion Shaders
validates grass transform payloads before caching components; six
terrain host tests (735 assertions), the offline GPU harness and the DLL build
passed. These checks do not implement or validate grass placement or gameplay.

External BTD4 terrain now feeds all four far-LOD geometry levels without the FO76
half-cell offset. The LOD compositor authenticates UTRN components and DDS files,
evaluates the verified source materials, and writes diffuse, world-normal and
RMAOS textures through the existing LOD output path. It uses the declared dry,
unburnt baseline and a distant overhead Fresnel bake; changing-view Fresnel and
dynamic weather are not preserved in those static textures. Missing or invalid
external material data fails generation instead of silently producing LAND-only
textures. Native LAND still supplies areas outside the published BTD4 cells.
That fallback retains native normals and neutral roughness/reflectance as well
as diffuse color.

The CPU material evaluator matched 16 sample positions (112 channels) from the
actual Fusion D3D11 shader across the four-component installed-source sample.
The comparison caught duplicate sRGB linearization; the new encoded DDS reader
preserves stored texels until sampling, without changing existing callers.
The final DDS regression also covers uncompressed sRGB without a same-format
DirectXTex conversion. The installed sample writes readable BTR geometry and
diffuse, world-normal and RMAOS DDS files at LOD4/8/16/32. The matching offline
Fusion GPU reference harness is in place; no production shader was
changed by that test addition. Final isolated Rust regression checks passed
3,070 tests, ignored 97 and reported only the two previously documented FO76
Crane fixture failures. All documentation tests passed; the isolated build
resolved the earlier shared-cache dependency errors. The driver rebuild and six
companion integration checks passed against current main, and the final installed
LOD output check also verified the native LAND normal/PBR fallback. No game was
launched, no mod was deployed, and full Regen remains gated on complete gameplay
and world conversion.

The earlier seven-crate regression run (conversion, driver, NIF, previs, LOD,
materials and Schema Forge) passed 3,641 tests, ignored 125 and reported only the
two previously documented FO76 Crane quest fixture failures. The separate app,
core, terrain, material, animation, rig and navigation suites passed 788 tests
with 26 ignored. These totals overlap and exclude the explicitly run
castle/navigation source checks above. Migration-golden comparisons
that require `MK_PARITY_DIR` were not exercised.

The subsequent eight-crate regression run, including navigation, passed 3,743
tests, ignored 127 and reported the same two FO76 quest-fixture failures. The
Fusion Shaders passed all 200 GPU tests (1,092,711 assertions),
including the updated layered-material evaluator and shared opaque prepass.
These checks do not exercise the unresolved native index-buffer lifecycle.
The matching renderer's F4FS DLL builds after disabling automatic
install during dependency builds. It remains undeployed.
