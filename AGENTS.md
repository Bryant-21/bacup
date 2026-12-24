# BACUP: guide for AI coding agents

For AI tools (Claude Code, Codex, Cursor, Copilot and others) helping someone
contribute to BACUP, the converter that turns one Bethesda game into content for
another. People should start with [docs/contributing.md](docs/contributing.md).

## Read first

- [docs/how-conversion-works.md](docs/how-conversion-works.md): the stages, and
  the crate and file behind each one. Its last table says where to start for a
  given change.
- [docs/contributing.md](docs/contributing.md): a broken quest from symptom to
  pull request, with a table of which file converts which record.
- [docs/building.md](docs/building.md): tools, build, running a conversion, tests.
- `crates/bacup_driver/resources/script_patches/README.md`: before you write any
  Papyrus patch.

## Hard rules

- **No game files** in the repository, in tests or in a pull request: no
  plugins, meshes, textures, sounds, archives, saves or extracted data. Tests
  build their records in code.
- **No Bethesda code.** Never paste decompiled game scripts. A script patch holds
  only original `Event` and `Function` bodies.
- **Same input, same output, byte for byte.** Never depend on hash-map order or
  thread timing.
- **No caches between runs.** Sharing work inside one run is fine.
- **Fix the family, not the record.** Find why the converter gets it wrong and
  fix that. Do not special-case one FormID when a rule covers the cause.
- **Never guess a FormID, EditorID or property name.** Look it up in the
  contributor's own game files with `modkit esp search` and `esp get-record`.
- **Do not write into the game's folders.** Only the contributor decides to
  deploy (`--deploy`).

## Working in the code

Windows x64 only. Always name the package; the workspace is large.

```powershell
cargo check -p conv_rules_fo76                      # fastest check while editing
cargo test -p conv_rules_fo76 --lib quests::        # only the tests you touched
cargo build --release -p bacup_driver --bin bacup-regen
```

- Package names can differ from folder names: `crates/conversion` is
  `conversion_native`. Look in the crate's `Cargo.toml`.
- `creation-lib-rs/` is a submodule with its own workspace. Do not edit it here:
  plugin, NIF, Havok, archive, texture and Papyrus library fixes are pull
  requests to [creation-lib-rs](https://github.com/Bryant-21/creation-lib-rs).
- Match the code around you, keep the diff to the one problem, and comment only
  why something is done.
- A full regen takes long and needs a lot of disk space. Ask before you start
  one. Prefer unit tests, then `--scripts-only` or `--records-only`.

## Fixing a quest

1. Get the quest's EditorID and what goes wrong. Ask for the `sqv` and `sqs`
   console output and the run's `logs/` folder if you do not have them.
2. Search `regen.log`, `conversion_report.md` and `script_port_report.json` for
   the EditorID and its scripts.
3. Compare the quest in the source game with the converted one, using `modkit`
   from [modkit21](https://github.com/Bryant-21/modkit21): `esp quest-status`,
   `esp quest-dialogue`, `esp quest-papyrus`, `esp get-record --authoring`.
4. Pick the kind of fix:
   - the script has no logic (common in Fallout 76): a patch in
     `crates/bacup_driver/resources/script_patches/`;
   - a field, alias, condition or package is wrong: the pair's `conv_rules_*`
     crate, or `crates/conv_fnv_scripting` for Fallout 3 and New Vegas;
   - it needs a game function that does not exist: open an issue, it belongs in
     the Fusion Papyrus mod.
5. A new Fallout 76 rule must also be in the plan in
   `crates/conversion/src/store2/fixups_v2.rs`, or it never runs.
6. Add a unit test that fails without the fix.

Fallout 76 scripts lost their server-side logic, so a patch rebuilds behaviour
from evidence: stages, objectives, dialogue, properties and aliases. Say which
evidence you used, and say when you are guessing.

## Before the pull request

- Run the tests of each package you changed and list the commands.
- Say plainly what was not tested. A clean build or report does not prove a
  quest works; only playing it does.
- Check the diff for game files, decompiled scripts and paths from the
  contributor's machine.
