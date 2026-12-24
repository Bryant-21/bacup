# Vendored dear-imgui-cte-sys 0.21.0

Copied from crates.io and wired in by `[patch.crates-io]` in the root `Cargo.toml`, so the
Papyrus editor (`crates/app_papyrus`) gets a native ColorTextEdit language. The upstream
`TextEditor::Language` holds `std::` members, so it is built here, in the same C++ library as the
editor, rather than in another crate.

## What was added

- `shim/cte_bridge.cpp`: the `papyrus_*` helpers and `Language_Papyrus()` at the end of the file
  (case-insensitive keywords, `;` line comments, `;/ /;` and `{ }` block comments as two comment
  levels, `"` strings with `\` escapes, and a custom tokenizer that colours PascalCase words as
  ClassName in the `preprocessor` slot or, before `(`, FunctionCall in the `string` slot).
- `shim/cte_bridge.h`: the `Language_Papyrus` declaration.
- `src/lib.rs`: a hand-written `extern "C"` declaration after the `include!` of the bindings.
- `build.rs`: `force_source = true`, and `CTE_SYS_SKIP_CC` now panics, so a prebuilt archive
  (`CTE_SYS_LIB_DIR`, `CTE_SYS_PREBUILT_URL`, the `prebuilt` feature) can never replace the
  patched shim. It no longer watches upstream's `../../dear-imgui-sys`: that folder is missing here, so every
  build recompiled this crate and all that uses it.

Every change is marked `ModBox21`.

## Upgrading

1. Copy the new `dear-imgui-cte-sys` release from `~/.cargo/registry/src/*/` over this directory
   (drop `.cargo-ok`).
2. Re-apply the changes above: `rg -n ModBox21` in the old copy lists them all.
3. If upstream renamed `Iterator`, `Color` or the `Language` fields, fix the shim to match
   (`third-party/cimCTE/ImGuiColorTextEdit/TextEditor.h`, struct `Language`).
4. Run `cargo test -p app_papyrus` (its language tests cover comments and strings).
