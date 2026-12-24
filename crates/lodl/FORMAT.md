# `.lodl` changes on top of WWE's `docs/LODGEN_BTD_FORMAT.md`

The contract is NifSkope Wild Wasteland Edition's `docs/LODGEN_BTD_FORMAT.md` (versions 1-4). This crate writes it
and adds the two changes below; both need to reach that document and every reader.

## Version 5: local form ids (2026-12-03)

A runtime FormID's top byte is a load-order index, so a file baked for one load order names other records once the
user reorders plugins, and a converter that ships a mod cannot know its load index at all. Version 5 stores every
form id LOCALLY, as F4FS's form specs do (`Plugin.esm|0xLOCALID`).

| offset | type | field |
|---|---|---|
| 0x110 | uint64 | offset: plugin table (absolute) |
| 0x118 | uint32 | plugin count, 1..255 |
| 0x11C | uint32 | reserved, 0 |

Header 0x120 bytes; everything at 0x00..0x10F is version 4's. The plugin table is `count * { uint16 bytes, UTF-8
filename, no NUL }`, written after the last section.

Every form id the file stores is `(index << 24) | localId`: `index` into the plugin table, `localId` the record's
24-bit local id. That covers the LTEX, WATR and GCVR tables, the default water type at 0x9C and the body table's WATR
form at 0x08. A plugin's own FormIDs are already in this form when its table is its masters followed by itself.
0 still means "none" (local id 0 is the file header, never a record). A reader refuses an index past the table.
Resolve with `TESDataHandler::LookupForm(localId, table[index])`.

## Body flow source 5: source flowmap

Byte 0x29 of a body record gains value 5: the body's direction (and per-texel words at confidence 8) come from the
source game's own flowmaps (Fallout 76 `textures/water/flowmaps/<plugin>/<world>/flow.X.Y.dds`), replacing WWE's
potential solve. The magnitude is still the form's NAM0, or the mean source speed when NAM0 is absent or zero.
