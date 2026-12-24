# B21:WorkshopPackin

FO76's build menu can place a `PKIN`: several objects laid out together, linked and wired (the ammo
construction machine, for one). FO4 builds single objects, so those recipes used to be dropped.

`crates/conv_rules_fo76/src/workshop/packins.rs` picks the main piece of each pack-in (the powered one, else a
scripted one, else the largest), makes the recipe build it and attaches this script with the other
pieces as data:

- `Parts`: base object, offset, angle and scale of each piece, relative to the main piece.
- `Links`, `Wires`: linked references and power wires between pieces, by part index; -1 is the main piece.

The script places the pieces when the main one is built, moves them when it is moved and removes them when it
is scrapped or stored. Pieces hang off the main one by `WorkshopStackedItemParentKEYWORD`, so the player
builds, moves and scraps one object.
