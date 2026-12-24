# Building BACUP from source

## What you need

- Windows x64.
- The stable Rust toolchain, from [rustup](https://rustup.rs).
- Visual Studio Build Tools with the "Desktop development with C++" workload
  (MSVC and the Windows SDK). Several dependencies compile C or C++ code with
  it, including DirectXTex in the `creation-lib-rs` submodule.
- FreeType from [vcpkg](https://vcpkg.io), for the UI fonts:

      vcpkg install freetype[core]:x64-windows-static

  and set `VCPKG_ROOT` to your vcpkg folder.
- Git.

Only for Oblivion Remastered (`oblivionremastered:fo4`), which reads Unreal
archives through a separate .NET program in `devtools/bethesda_unreal/`:

- the .NET 10 SDK,
- PowerShell 7,
- CMake (its native decoder builds from source).

The `resource/` folder has no programs in it. It holds the app icons, the
project pictures and the catalog schemas; the Rust build compiles the icon and
pictures into the programs.

## Build

```powershell
git clone --recursive https://github.com/Bryant-21/bacup.git
cd bacup
cargo build --release -p bacup_app -p bacup_driver
```

If you cloned without `--recursive`, run `git submodule update --init`.

This gives two programs in `target\release\`:

- `bacup_app.exe`, the app (released as `BACUP.exe`);
- `bacup-regen.exe`, the same conversion from the command line.

Run them from inside the checkout. They find `resource\` and the runtime data
of the crates (Havok class files, shaders, script patches) there.
`.cargo/config.toml` links the C runtime statically, which the C++ code needs;
keep it.

A full release build takes a while and needs several GB of disk for `target\`.
To build one program only, use `-p bacup_app` or `-p bacup_driver --bin bacup-regen`.

## A release folder

`devtools/ship/ship_bacup.ps1` builds both programs with the `ship` profile
and copies them, with the runtime data they read, into one folder you can move
anywhere:

```powershell
powershell -File devtools/ship/ship_bacup.ps1 -NoMods -Regen -Out dist\BACUP
```

`-NoMods` leaves out the companion mods (they have their own repositories).
`-Regen` adds `bacup-regen.exe`. The script also builds the Oblivion Remastered
reader, so it needs the .NET and CMake tools listed above.

## Running a conversion

In the app, pick a project and follow the setup page. From the command line:

```powershell
.\target\release\bacup-regen.exe                       # fo76:fo4, the default
.\target\release\bacup-regen.exe --pair legends        # fnv:fo4, then fo3:fo4
.\target\release\bacup-regen.exe --pair skyrimse:fo4 --deploy
.\target\release\bacup-regen.exe --help                # every option
```

`bacup-regen` reads the game folders from the environment or a `.env` file at
the root of the checkout, for example:

```ini
FO4_DIR="C:/Program Files (x86)/Steam/steamapps/common/Fallout 4"
FO76_DIR="C:/Program Files (x86)/Steam/steamapps/common/Fallout76"
```

Quote values with spaces. The keys for the other games are `FONV_DIR`,
`FO3_DIR`, `SKYRIMSE_DIR`, `STARFIELD_DIR` and `OBLIVION_REMASTERED_DIR`
(`OBLIVION_REMASTERED_USMAP` is optional). Add `--source-archives` to read the source
game's archives in place instead of from an extracted folder.

You need your own copies of every game you convert from and to. A full
`fo76:fo4` regen needs a lot of free disk space; it is built to finish on a
machine with 16 GB of RAM.

## Tests

Test the package you change, one at a time:

```powershell
cargo test -p conversion_native
cargo test -p bacup_driver
cargo test -p conv_rules_fo76
```

Add `--lib <filter>` to run only the tests whose names match, for example
`cargo test -p conv_rules_fo76 --lib quests`.

Most tests need no game data: they use small fixtures checked into the crates
(`crates/conversion/src/test_fixtures/` and others). Tests that compare against
recorded goldens skip when `MK_PARITY_DIR` is unset; the goldens are not
distributed. Tests that read game files look in the same folders as a regen
and skip when the files are missing.

Never commit game files, extracted data or saves.
