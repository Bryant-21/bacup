# Backpack skins and flairs

Converted Fallout 76 backpacks use Fallout 4's own object mod system. You can add new backpack skins and flairs in your own plugin with xEdit or the Creation Kit. You don't need a catalog for this, and you don't have to change any of our records.

Your plugin needs `SeventySix.esm` as a master. The backpack players craft and wear is `Armor_Backpack_Standard` (`4275E9` in `SeventySix.esm`).

## How a backpack is put together

- **Layouts.** The backpack armor lists 27 layout armor addons, `AA_BP_Attach_Layout01` to `AA_BP_Attach_Layout27`, at addon index 1 to 27. A layout has no visible mesh. Its NIF only holds the points the pack and the flairs attach to: `P-BackpackMod`, `P-BP_Flair|1` and `P-BP_Flair|2`.
- **Skin.** The visible pack is an object mod (OMOD) at the attach point `ap_Backpack_MaterialMod`. Its model attaches at `P-BackpackMod`, and its `AddonIndex` property picks the layout.
- **Flairs.** These are object mods at `ap_Backpack_FlairMod1` (left) and `ap_Backpack_FlairMod2` (right). Their models attach at `P-BP_Flair|1` and `P-BP_Flair|2`.
- With no skin crafted, the backpack shows the plain canvas pack. Any skin hides it.

## Make a skin

1. **Mesh.** Make one NIF that holds the whole visible pack, built around the origin. Give it a `BSConnectPoint::Children` block with the point `C-BackpackMod` and Skinned off. The origin lands on the layout's `P-BackpackMod`. Start from our `Meshes\ATX\BackPacks\Backpack_01\Backpack_01.nif` so the size and position match.
2. **Object mod.** Create an OMOD with these fields:

| Field | Value |
|---|---|
| Form Type | Armor |
| Name | The name the armor workbench shows |
| Model | Your NIF |
| Attach Point | `ap_Backpack_MaterialMod` (`47876F`) |
| Target OMOD Keywords | `ma_armor_BackPack_Art_MaterialMod` (`47876B`) |
| Property | `AddonIndex`, Int, Set, value `1` (the standard pack's layout, or another one from 1 to 27) |

   If you copy one of our skins instead (for example `mod_BackPack_Standard_Material_Default`, `478772`), set its `AddonIndex` again: ours carry numbers the conversion made. Also remove the copied `Keywords` property. Its `dn_...` keyword is how our naming rules recognise the skin you copied.

3. **Recipe.** Copy `ATX_co_Armor_Backpack_PatchworkOwl` (`8D1C80`), then set Created Object to your OMOD and pick your components. The copy keeps the armor workbench keyword `Workbench_Crafting_Armor`.

## Pick a layout

The 27 layouts differ in where the pack and the flairs sit. Their meshes are `Meshes\ATX\BackPacks\_Attachment_Layouts\BP_Attachment_LayoutNN.nif` (`_F` for the female body). Open one in NifSkope to see its points. Layout NN is addon index NN.

Use only 1 to 27. The conversion fills index 0 and the indexes above 27 itself (the plain pack and the straps of Fallout 76 skins), and their numbers change every time the conversion runs. A skin pointing at a number the backpack doesn't list draws someone else's straps, or nothing.

## Make a flair

1. **Mesh.** Make one NIF for each side. Its `BSConnectPoint::Children` point is `C-BP_Flair|1` for the left flair and `C-BP_Flair|2` for the right. If the flair has nodes whose names end in `|0` (our cloth bones do), rename them to end in `|1` or `|2` to match. Fallout 4's workbench can't pick the side for you: a NIF with a plain `C-BP_Flair` snaps to the left point even when it's crafted on the right. Ours ship as `<name>_slot1.nif` and `<name>_slot2.nif` for this reason.
2. **Object mod.** Make one OMOD per side. Copy `ATX_mod_BackPack_GewinnerMedal_Flair1` (`8D1C93`) or `ATX_mod_BackPack_GewinnerMedal_Flair2` (`8D1C94`), or set these fields yourself:

| Field | Left flair | Right flair |
|---|---|---|
| Attach Point | `ap_Backpack_FlairMod1` (`478771`) | `ap_Backpack_FlairMod2` (`4787FA`) |
| Target OMOD Keywords | `ma_armor_BackPack_Art_FlairMod` (`47876D`) | `ma_armor_BackPack_Art_FlairMod` (`47876D`) |
| Model | your `_slot1` NIF | your `_slot2` NIF |

   A flair needs no properties.
3. **Recipe.** Copy `ATX_co_BackPack_Flair1_GewinnerMedal` (`8D1C77`) or `ATX_co_BackPack_Flair2_GewinnerMedal` (`8D1C78`), then set Created Object to your OMOD.

## Good to know

- Your skin's mesh moves with the backpack as one rigid piece, so its straps don't bend with the body. Fallout 76 skins with bending straps get an extra armor addon each from the conversion. A plugin can only do that by overriding `Armor_Backpack_Standard`, and that override goes out of date every time the conversion runs.
- Cloth physics on a flair (`BSClothExtraData`) must be in Fallout 4's format. A flair without cloth needs none.
- A dropped backpack always shows the standard pack on the ground. Skins don't change the ground model.
- Skins and flairs work on conversions made with BACUP from 27 November 2026 or later. Older conversions draw the canvas pack under every skin, and a crafted flair doesn't replace the default one.
- A backpack made before you updated the conversion keeps its old default flairs, and a crafted flair is added next to them. Test with a newly crafted backpack.
