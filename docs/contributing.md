# Contributing to BACUP

Help is welcome, from a one-line rule fix to a whole missing feature. You do
not need to know the whole codebase. Most fixes touch one rule module, one
script patch or one phase.

Read [how-conversion-works.md](how-conversion-works.md) first for the map,
and [building.md](building.md) to build and run the tests.

This repository is published from the maintainer's main tree. Open issues and
pull requests here as usual; a merged pull request is carried over and comes
back in the next published snapshot.

**No coding needed:** play Fallout 76 quests and report how they went on the
[FO76 Quest Testing board](https://github.com/users/Bryant-21/projects/5). Open
the quest's ticket and comment `/broken`, `/issues` or `/completed`. The board
also shows which quests need a fix.

**Using an AI coding tool?** Point it at [AGENTS.md](../AGENTS.md).

## Ground rules

- **No game files.** No plugins, meshes, textures, sounds, archives, saves or
  extracted data, not even small ones in tests. Build test records in code.
- **No Bethesda code.** Script patches must be your own Papyrus. Never paste
  decompiled game scripts (`crates/bacup_driver/resources/script_patches/README.md`
  explains why and how).
- **The output stays deterministic.** The same input must give the same
  plugin, byte for byte. Never let output depend on hash-map order or thread
  timing.
- **No caches between runs.** A regen is one cold run.
- **Fix the cause, in the converter.** A rule that repairs every record of a
  family beats a hand edit of one record.

## Worked example: a converted quest that does not work

Say a converted quest never starts, sticks on a stage, or has no dialogue.
This is the path from the symptom to a pull request.

### 1. Name the quest and the symptom

In game, open the console and find the quest's EditorID (the quest log entry,
or the record in a plugin viewer). Then check its state:

```text
sqv <QuestEditorID>        quest variables, aliases and what filled them
sqs <QuestEditorID>        its stages and which are done
getstage <QuestEditorID>   the current stage
```

An empty alias, a stage that never sets, or a script that never runs each
point to a different part of the converter.

### 2. Read what the regen said about it

Every run writes its logs to `mods/<ModName>/logs/<date>-<time>-pid<pid>/logs/`.
Search them for the EditorID and the quest's scripts:

| File | What to look for |
|---|---|
| `regen.log` | `[WARN]` lines, `[rules] finished <rule>` lines, and per-quest messages such as `fnv_quest_dropped_fields:`, `skyrim_runtime_component_unsupported`, `oblivion_stage_script_untranslated:` or `[Scripts] <name> decompiled with no logic` |
| `conversion_report.md` | records and fields that were skipped or not mapped |
| `script_port_report.json` | each script's status: `compiled`, `compile_failed`, `decompile_failed`, `unsupported` |
| `quest_runtime_inventory.json` | how each Story Manager start route was handled: native, adapted, unsupported |

For Fallout 3 and New Vegas, also look at `fnv_script_compile_manifest.json`;
for Skyrim, `skyrim_quest_script_compile_manifest.json`.

### 3. Inspect the converted records

The `modkit` command line from
[modkit21](https://github.com/Bryant-21/modkit21) reads the output plugin. None
of these commands change it.

```powershell
# start wiring, Story Manager nodes, empty or missing script fragments
modkit esp quest-status mods\SeventySix\SeventySix.esm MyQuest --source-root mods\SeventySix\Scripts\Source\User

# every topic and response the quest owns
modkit esp quest-dialogue mods\SeventySix\SeventySix.esm MyQuest

# the quest's full script dependency closure
modkit esp quest-papyrus mods\SeventySix\SeventySix.esm MyQuest --source-root mods\SeventySix\Scripts\Source\User

# the record itself, and what it points to
modkit esp get-record mods\SeventySix\SeventySix.esm MyQuest --authoring
modkit esp explain mods\SeventySix\SeventySix.esm MyQuest
modkit esp vmad mods\SeventySix\SeventySix.esm MyQuest
```

The converted scripts are in `mods/<ModName>/Scripts/Source/User/` (source)
and `mods/<ModName>/data/Scripts/` (compiled). The `yaml/` folder in the mod
holds every record as YAML, which is easy to search.

Then look at the same record in the source game, for example
`modkit --game fo76 esp get-record "<FO76_DIR>\Data\SeventySix.esm" MyQuest`.
Most bugs show up as a field, alias, condition or script property that the
source has and the output lacks or has wrong.

### 4. Find the code that converts it

| Record or data | Fallout 76 | Fallout 3 / New Vegas | Skyrim SE | Starfield |
|---|---|---|---|---|
| QUST and aliases | `crates/conv_rules_fo76/src/translate/quests.rs`, rules in `crates/conv_rules_fo76/src/quests/` | `crates/conv_fnv_scripting/src/quest.rs`, `quest_alias.rs` | `crates/conv_rules_skyrim/src/translate/quests.rs`, `crates/conversion/src/skyrimse_fo4_runtime/` | `crates/conv_rules_starfield/src/translate/quests.rs` |
| DIAL, INFO, SCEN | `crates/conv_rules_fo76/src/translate/dialogue.rs`, `crates/conv_translate/src/tail/` | `crates/conv_fnv_scripting/src/dialogue.rs`, `scene.rs` | `skyrimse_fo4_runtime/dialogue.rs`, `scene.rs` | `crates/conv_rules_starfield/src/translate/quests.rs` |
| Conditions (CTDA) | `crates/conv_rules_fo76/src/translate/conditions.rs`, `quests/quest_conditions.rs` | `crates/conv_fnv_scripting/src/fnv_conditions.rs`, `crates/conv_rules_legacy/src/translate/conditions.rs` | `crates/conv_translate/src/default/skyrim_conditions.rs` | `crates/conv_rules_starfield/src/translate/conditions.rs` |
| Packages (PACK) | `translate/packages.rs`, `quests/pack_templates.rs` | `crates/conv_rules_legacy/src/translate/packages.rs` | `skyrimse_fo4_runtime/package.rs` | `translate/packages.rs` |
| Scripts on records (VMAD) | `translate/quest_vmad.rs`, `quests/vmad_refs.rs`, `quests/quest_script.rs` | `crates/conv_fnv_scripting/src/vmad.rs` | `skyrimse_fo4_runtime/fragments.rs` | |
| Story Manager nodes | `crates/conv_world/src/story_manager.rs` | `crates/conv_fnv_scripting/src/start_route.rs` | `skyrimse_fo4_runtime/story_manager.rs` | `crates/conv_world/src/story_manager.rs` |
| Script text | decompiled, then `crates/bacup_driver/resources/script_patches/` | GECK to Papyrus: `crates/conv_fnv_scripting/src/script_translator/`, function map in `src/data/fnv_to_fo4_script_functions.yaml` | `crates/bacup_driver/src/assets/skyrim_papyrus.rs` | decompiled (`crates/conversion/src/script_conversion.rs`) |

Oblivion Remastered goes through the same legacy scripting code as Fallout 3
and New Vegas (`crates/conversion/src/run/oblivion_scripting.rs`).

Converted scripts often call native functions from the Fusion Papyrus companion
mod, in namespaces such as `Fusion:FO76`, `Fusion:NVSE` or `Fusion:Skyrim`. If
a fix needs a native that does not exist yet, open an issue: it belongs in
that mod, not here.

### 5. Make the fix

Pick the smallest kind of fix that solves the whole family of records.

**A script that does nothing (Fallout 76).** Many Fallout 76 scripts ship with
their bodies removed. Write the missing events and functions as a patch in
`crates/bacup_driver/resources/script_patches/`, at the script's namespaced
path (`Fragments:Quests:Foo` is `Fragments/Quests/Foo.psc`). You write only the
bodies; the converter supplies the `Scriptname`, `Extends` and properties from
the game's own script. The README in that folder has the full format and the
directives (`; @extends`, `; @state-rename`, `; @pts-only`).

**A field, alias or condition that converts wrong.** Write or extend a rule.
A rule is one module with one function:

```rust
pub fn run(world: &mut World<'_>, ctx: &Ctx) -> Result<Tally, ConversionError> {
    // find the records, change them, count what changed
}
```

Register it in its group's `mod.rs`:

```rust
rule!(MY_QUEST_FIX, "my_quest_fix", my_quest_fix::run, fo76_to_fo4);
```

add it to the group's `FACTORIES`, and add it to the plan in
`crates/conversion/src/store2/fixups_v2.rs` (`build_default_segment_plan`,
as `fo76("my_quest_fix")`). **A rule that is not in the plan never runs.** Its
place in the plan matters: put it after the rules whose output it reads.
`crates/conv_rules_fo76/src/quests/quest_timers.rs` is a small example.

**A record that must change while it is translated.** Translate hooks run on
one record at a time (`fn(&World, &mut TRec) -> Outcome`, in
`crates/conv_translate/src/world.rs`). For Fallout 76, a hook is listed in
`PRE_ORDER` or `POST_ORDER` and registered in `lane_a_pre` or `lane_a_post` in
`crates/conv_rules_fo76/src/translate/mod.rs`.

**A GECK function with no Papyrus version (Fallout 3 / New Vegas).** See
`crates/conv_fnv_scripting/src/data/fnv_to_fo4_script_functions.yaml`. Many
entries are `drop_with_warning` today.

### 6. Test the fix

**Unit test first.** Rules are tested on records built in memory
(`Plugin::from_records(...)`), so they need no game data. See the tests in
`crates/conv_rules_fo76/src/quests/broadcast_scenes_radio.rs`. Run only what
you touched:

```powershell
cargo test -p conv_rules_fo76 --lib quests::
cargo test -p conv_rules_fo76 --lib translate::quests
cargo test -p conv_fnv_scripting --lib quest::tests
cargo test -p conv_rules_skyrim --lib translate::quests
cargo test -p conversion_native --lib script_patches::tests
cargo test -p conversion_native --lib skyrimse_fo4_runtime::quest
cargo test -p conv_world --lib story_manager
```

**Then a real run.** You need the games for this.

- For a script patch, `bacup-regen --scripts-only` (Fallout 76 and Starfield)
  converts and compiles the scripts again without the rest of the regen.
- For a record rule, `bacup-regen --records-only` skips the assets.
- To see exactly what your rule changed, record snapshots around it:

  ```powershell
  $env:MK_REGEN_TAP_STAGES = "fixup:my_quest_fix"
  $env:MK_REGEN_TAP_SIGS = "QUST,DIAL,INFO,SCEN"
  bacup-regen --records-only --taps taps
  ```

  `taps\` then holds a folder before and after the stage, each with a plain
  plugin file. Compare them with
  `modkit esp diff <before plugin> <after plugin> --type QUST`.
- Check the output with `modkit esp check-errors` and
  `modkit esp check-runtime-hazards` (both with `--no-fail` to see every hit).

**Then the game.** Deploy (`--deploy`), start the quest the normal way, and
check it with `sqv` and `sqs` as in step 1. A clean report does not prove the
quest works; only the game does.

### 7. Open the pull request

A good pull request:

- fixes one quest or one family of records;
- names the quest(s) by EditorID, and says what was broken and how it behaves
  now;
- adds or updates a unit test that fails without the fix;
- lists the `cargo test` commands you ran;
- quotes the log or report lines that changed, or the `modkit esp diff`
  output;
- says whether you tested it in game;
- contains no game files, no decompiled game scripts and no paths from your
  machine.

## Other places where help is welcome

- **Fallout 76 script patches.** Thousands of Fallout 76 scripts still have no
  patch. The status table in
  `crates/bacup_driver/resources/script_patches/README.md` lists them.
- **Fallout 3 and New Vegas.** GECK functions that are dropped with a warning
  (`fnv_to_fo4_script_functions.yaml`), and the condition shortcuts in
  `crates/conv_fnv_scripting/src/fnv_conditions.rs`.
- **Skyrim SE.** Quest features the minimal quest path still reports as
  unsupported, such as alias scripts and alias conditions
  (`crates/conversion/src/skyrimse_fo4_runtime/planner.rs`), and the dialogue
  menu shortcuts in `crates/conv_rules_skyrim/src/translate/dialogue_menu.rs`.
- **Oblivion Remastered.** A preview: dialogue, complex quests, actor
  appearance, creatures and animations are incomplete (`PREVIEW_NOTICE` in
  `crates/bacup_driver/src/unreal_import.rs`, and
  `devtools/bethesda_unreal/README.md`).
- **Starfield.** Scene actions (move, camera, effects, animation, timeline)
  and some Starfield-only conditions are dropped
  (`crates/conv_rules_starfield/src/translate/`). Record types that do not
  convert yet are in `STARFIELD_MVP_EXCLUDE_SIGNATURES`
  (`crates/bacup_driver/src/model/source_pairs.rs`).
- **The libraries.** NIF, Havok, archive, texture and Papyrus fixes belong in
  [creation-lib-rs](https://github.com/Bryant-21/creation-lib-rs).
- **Bug reports.** A good report names the pair, the BACUP version, the record
  or file, and attaches `regen.log` and `conversion_report.md` from the run.
  Leave out saves and game files.
