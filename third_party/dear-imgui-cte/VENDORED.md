# Vendored dear-imgui-cte 0.21.0

Copied from crates.io and wired in by `[patch.crates-io]` in the root `Cargo.toml`.

## What was added

One constructor, `TextEditor::try_create_with_binding(ContextBinding)` in `src/text_editor/mod.rs`
(plus `CteContextBinding::from_binding` in `src/context.rs`); `try_create` now calls it.

Why: upstream only creates editors from `&Context`, but dear-app moves the `Context` into its
runtime after `configure_imgui` and never hands it out again. `toolkit_shell`'s
`TextEditorFactory` stores the context's binding instead, so workspaces such as the Papyrus
editor can open an editor per tab at any time. The binding refuses calls once the context is gone.

Every change is marked `ModBox21`.

## Upgrading

1. Copy the new `dear-imgui-cte` release from `~/.cargo/registry/src/*/` over this directory
   (drop `.cargo-ok`).
2. Re-apply the constructor: `rg -n ModBox21` in the old copy lists it. Drop this crate (and its
   `[patch]` line) if upstream gains an equivalent constructor.
3. Run `cargo test -p toolkit_shell --test hooks` and `cargo test -p app_papyrus`.
