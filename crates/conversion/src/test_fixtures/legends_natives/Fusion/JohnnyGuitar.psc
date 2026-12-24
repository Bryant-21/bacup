Scriptname Fusion:JohnnyGuitar Native Hidden
{JohnnyGuitar NVSE script functions for Fallout 4 (FusionPapyrus.dll), for converted Fallout: New Vegas scripts.
Functions keep their JohnnyGuitar name, parameter order and return value, with the Fusion:NVSE rules
(docs/JG_FUNCTIONS.md, docs/NVSE_FUNCTIONS.md):
- A reference-calling command (ref.Command) becomes a global taking the reference first.
- string_var is a plain Papyrus String; array_var is an Int handle into the Fusion:NVSE array store.
- Output script variables (RGBtoHSV h s v, GetPixelFromBMP r g b) become a returned array, in parameter order.
- File names are relative to the game folder (where Fallout4.exe is); drives, roots and ".." are refused.
Functions marked Native need FusionPapyrus.dll; the rest are plain Papyrus over Fallout 4.}

; =========================================================================================================
; Forms and files
; =========================================================================================================

Int Function GetAllGameRadios() Native Global
{Array of the radio references in the loaded cells (an activator with a radio receiver), or 0 when there are none. shortcut: unloaded cells' radios are not listed.}
String Function GetEditorID(Form akForm) Native Global
{Editor ID of the form. Fallout 4 keeps editor IDs at run time only for some form types (quests, globals, keywords, ...); others return "".}

Form Function EditorIDToFormID(String asEditorID) Native Global
{The form with that editor ID (same Fallout 4 limit as GetEditorID), else None.}

Int Function GetFormOverrideIndex(Form akForm) Native Global
{Load-order index of the last plugin that overrides the form (0xFF when none).}

String Function MD5File(String asPath) Native Global
{Lower-case MD5 hex digest of a file under the game folder, "" when it can't be read.}

String Function SHA1File(String asPath) Native Global
{Lower-case SHA-1 hex digest of a file under the game folder, "" when it can't be read.}

Int[] Function GetPixelFromBMP(String asPath, Int aiX, Int aiY) Native Global
{[R, G, B] of pixel (x, y) (y from the top) of an uncompressed 24-bit BMP under the game folder; empty on failure.}

Int Function GetTextureWidth(String asPath, Bool abUseDataTextures = False) Native Global
{Width of a DDS texture (path with or without "textures\"). Loose files under Data only; 0 when not found.}

Int Function GetTextureHeight(String asPath) Native Global
{Height of a DDS texture (loose files under Data), 0 when not found.}

Int Function GetTextureFormat(String asPath) Native Global
{Last digit of the DDS FourCC (DXT1 = 1, DXT3 = 3, DXT5 = 5, DX10 = 0), 0 when not found.}

Int Function GetTextureMipMapCount(String asPath) Native Global
{Mipmap count from the DDS header (loose files under Data), 0 when not found.}

; =========================================================================================================
; Utility
; =========================================================================================================

Bool Function IsDLLLoaded(String asName, Bool abOutsideGameFolder = False) Native Global
{Whether asName.dll is loaded; unless abOutsideGameFolder, only a DLL inside the game folder counts.}

Float Function GetTimePlayed(Int aiUnit = 0) Native Global
{Real time since the game started (since FusionPapyrus loaded): aiUnit 0 = milliseconds, 1 = seconds, 2 = minutes.}

Float Function Clamp(Float afValue, Float afMin, Float afMax) Global
{afValue limited to afMin..afMax.}
    If afValue < afMin
        Return afMin
    ElseIf afValue > afMax
        Return afMax
    EndIf
    Return afValue
EndFunction

Float Function Remap(Float afValue, Float afMinA, Float afMaxA, Float afMinB, Float afMaxB) Global
{afValue mapped linearly from afMinA..afMaxA to afMinB..afMaxB.}
    Return (afValue - afMinA) / (afMaxA - afMinA) * (afMaxB - afMinB) + afMinB
EndFunction

Float Function Lerp(Float afStart, Float afEnd, Float afT) Global
{Linear interpolation: (1 - t) * start + t * end.}
    Return (1.0 - afT) * afStart + afT * afEnd
EndFunction

Float Function Sign(Float afValue) Global
{1, -1 or 0.}
    If afValue > 0.0
        Return 1.0
    ElseIf afValue < 0.0
        Return -1.0
    EndIf
    Return 0.0
EndFunction

Float Function GetVector3DDistance(Float afX1, Float afY1, Float afZ1, Float afX2, Float afY2, Float afZ2) Global
{Distance between two points.}
    Float dx = afX2 - afX1
    Float dy = afY2 - afY1
    Float dz = afZ2 - afZ1
    Return Math.Sqrt(dx * dx + dy * dy + dz * dz)
EndFunction

Int Function GetRGBColor(Int aiR, Int aiG, Int aiB) Global
{0xRRGGBB from three 0-255 components; 0 when one is out of range.}
    If aiR < 0 || aiR > 255 || aiG < 0 || aiG > 255 || aiB < 0 || aiB > 255
        Return 0
    EndIf
    Return aiR * 65536 + aiG * 256 + aiB
EndFunction

Float[] Function RGBtoHSV(Float afR, Float afG, Float afB) Native Global
{[H 0-360, S 0-1, V 0-1] from R, G, B 0-255 (the out variables of the original, in order).}

Float[] Function HSVtoRGB(Float afH, Float afS, Float afV) Native Global
{[R, G, B] 0-255 (rounded) from H 0-360, S 0-1, V 0-1.}

; =========================================================================================================
; array_var (Fusion:NVSE array store)
; =========================================================================================================

Int Function ar_Shuffle(Int aiArray) Native Global
{A new Array with the elements of an Array in random order (empty for maps or a missing array).}

Int Function ar_SortEditor(Int aiArray, Bool abReverse = False) Native Global
{A new Array of the array's forms sorted by editor ID; empty when any element is not a form.}

Bool Function ar_IsFormInList(Int aiArray, FormList akList, Bool abFullMatch = False) Native Global
{Whether any form of the array is in akList; with abFullMatch, whether every element is a form in akList.}

; =========================================================================================================
; Gameplay
; =========================================================================================================

Bool Function TogglePipBoy(Int aiMenu = 0) Native Global
{Opens the Pip-Boy, or closes it when open. The FNV start tab (aiMenu) is ignored.}

Int Function GetLifeState(Actor akActor) Native Global
{Fallout 4 ACTOR_LIFE_STATE: 0 alive, 1 dying, 2 dead, 3 unconscious, 4 reanimate, 5 recycle, 6 restrained,
7 essential down, 8 bleedout; -1 for None. FNV numbers the first four the same.}

Bool Function GetQuestFailed(Quest akQuest) Native Global
{Whether the quest is flagged failed.}

WorldSpace Function GetPCRootWorldspace() Native Global
{Top parent of the player's current worldspace; None in interiors (JohnnyGuitar used the last exterior door's).}

Bool Function GetPCInRootWorldspace(WorldSpace akWorld) Native Global
{Whether akWorld is GetPCRootWorldspace().}

Float Function Get3DDistanceToNiNode(ObjectReference akRef, String asNode, Float afX, Float afY, Float afZ) Native Global
{World distance from the named node of akRef's loaded 3D to (x, y, z); 0 without 3D or node.}

Float Function Get3DDistanceBetweenNiNodes(ObjectReference akRefA, ObjectReference akRefB, String asNodeA, String asNodeB) Native Global
{World distance between a node of akRefA's 3D and a node of akRefB's 3D; 0 when either is missing.}

; =========================================================================================================
; Form data
; =========================================================================================================

ActorValue Function GetBaseEffectAV(MagicEffect akEffect) Native Global
{Primary actor value of the base effect (an ActorValue form; JohnnyGuitar returned the FNV code).}

Int Function GetBaseEffectArchetype(MagicEffect akEffect) Native Global
{Archetype of the base effect in Fallout 4's numbering (ValueModifier = 0, Script = 1, ...; differs from FNV's), -1 for None.}

Int Function GetActorEffectType(Spell akSpell) Native Global
{Spell type in Fallout 4's SPIT numbering (spell, disease, power, ..., ability; differs from FNV), -1 for None.}

Int Function GetFactionFlags(Faction akFaction) Native Global
{Faction DATA flags in Fallout 4 bit layout (differs from FNV).}

Function SetFactionFlags(Faction akFaction, Int aiFlags) Native Global
{Replaces the faction DATA flags (Fallout 4 bit layout).}

Int Function GetFactionMembers(Faction akFaction, Int aiRank = -1) Native Global
{Array of the actor bases whose faction list holds akFaction (at aiRank when 0 or more).}

Int Function GetNoteType(Holotape akNote) Native Global
{Fallout 4 holotape type: 0 voice, 1 scene, 2 program, 3 terminal; -1 for None. FNV numbered its note types differently.}

; =========================================================================================================
; Terminals
; =========================================================================================================

Int Function GetTerminalMenuItemCount(Terminal akTerminal) Native Global
{Number of menu items.}

String Function GetTerminalMenuItemText(Terminal akTerminal, Int aiTextType, Int aiIndex) Native Global
{Text of menu item aiIndex: aiTextType 1 = the item's text, 2 = its response text; "" otherwise.}

Int Function GetTerminalMenuItemFlags(Terminal akTerminal, Int aiIndex) Native Global
{Fallout 4 menu item type: 0 back to top, 1 redraw, 2 submenu, 3 text, 4 image, 5 holotape.}

Form Function GetTerminalMenuItemSubmenu(Terminal akTerminal, Int aiIndex) Native Global
{The terminal a submenu item opens, else None.}

Form Function GetTerminalMenuItemNote(Terminal akTerminal, Int aiIndex) Native Global
{The holotape a holotape item gives, else None.}

; =========================================================================================================
; Fallout: New Vegas systems in Fallout 4 (FNV-gap commands)
; =========================================================================================================

Bool Function IsCompassHostile(ObjectReference akRef) Native Global
{Whether the reference is a hostile the HUD compass shows: a living, loaded actor hostile to the player within
Fallout 4's compass enemy range.}

Int Function GetNearestCompassHostileDirection(Int aiSkipInvisible = 0) Native Global
{Sector of the nearest compass hostile around the player's heading: 0 ahead, 1 front-right, 2 right ... 7 front-left;
-1 when none. Non-zero aiSkipInvisible skips actors with Invisibility (Stealth Boy).}

Float[] Function GetCameraTranslation(Bool abLocal = False) Native Global
{[X, Y, Z] of the game camera (the out variables of the original, in order); abLocal: its local translation.}

Bool Function UnsetAV(Actor akActor, ActorValue akValue) Native Global
{Drops the actor's own value of the actor value (SetAV), back to its actor base's.}

Int Function GetPipBoyMode() Native Global
{FNV InterfaceManager Pip-Boy mode: 3 while the Pip-Boy is open, 0 otherwise.}

Bool Function SetCustomMapMarkerIcon(ObjectReference akMarker, String asIcon) Global
{The icon texture (path under Data\Textures) the map draws for this marker; read by the map
(FusionPapyrus_GetMapMarkerIcon).}
    Return akMarker && Fusion:Store.SetString("FNVFormData", akMarker, "MapMarkerIcon", asIcon)
EndFunction

Bool Function SetDisablePlayerControlsHUDVisibilityFlags(Int aiFlags = -1) Global
{The HUD elements that stay visible while player controls are disabled (FNV HUD visibility bits); -1 restores the
default. Read by FusionHUD (FusionPapyrus_GetDisabledControlsHUDFlags).}
    If aiFlags < 0
        Return Fusion:Store.Remove("FNVFormData", None, "DPCHUDFlags")
    EndIf
    Return Fusion:Store.SetInt("FNVFormData", None, "DPCHUDFlags", aiFlags)
EndFunction
; Sound and muzzle flash lights (src/JohnnyGuitarRender.cpp)
; =========================================================================================================

Function StopSoundAlt(Sound akSound, ObjectReference akRef, Float afFadeSeconds = 0.0) Native Global
{Stops every instance of the sound playing on the reference, fading out over afFadeSeconds when given.}
Function DisableMuzzleFlashLights(Int aiDisable = 1) Native Global
{1: muzzle flashes light nothing (MuzzleFlash::AttachLight skipped); 0: they light again.}
; =========================================================================================================
; Armor, weapon, actor and race data (FNVX lane T, src/JohnnyGuitarTitans.cpp)
; =========================================================================================================

Function ClearArmorAltTexture(Form akArmor, Int aiFemale, Int aiIndex) Native Global
{FNV alternate textures are material swaps on the converted models: the male (0) or female (1) world, biped and first-person models lose theirs (any aiIndex: the converter folds a model's alternate textures into one swap).}
Function SetWeapon1stPersonModel(Form akWeapon, Int aiModFlags, Form akStatic = None) Native Global
{Combination 0 sets the weapon's first-person model to akStatic's model, or with None to the weapon's world model (FNV draws a weapon without a 1st-person static with its world model). Session only.}
Float Function GetRunSpeed(Actor akSelf) Native Global
{akSelf's run speed in units per second (Actor::GetRunSpeed).}
Bool Function GetRaceFlag(Form akRace, Int aiFlag) Native Global
{FNV RACE flag mask: 1 playable, 2 child (Fallout 4's 0x4).}
Function RemoveScopeModelPath(Form akWeapon) Native Global
{Clears the weapon's FNV scope model (GetScopeModelPath reads ""). Session only.}
Int Function SetJohnnyOnStartQuestEventHandler(String asUdf, Int aiAddRemove, Form akQuest) Native Global
{JohnnyGuitar SetJohnnyOnStartQuestEventHandler (the converter passes the UDF first): runs the UDF (argument: the quest) when akQuest starts.}

Int Function SetJohnnyOnStopQuestEventHandler(String asUdf, Int aiAddRemove, Form akQuest) Native Global
{JohnnyGuitar SetJohnnyOnStopQuestEventHandler: runs the UDF (argument: the quest) when akQuest stops.}

Int Function SetJohnnyOnCompleteQuestEventHandler(String asUdf, Int aiAddRemove, Form akQuest) Native Global
{JohnnyGuitar SetJohnnyOnCompleteQuestEventHandler: runs the UDF (argument: the quest) when akQuest is completed.}

Int Function SetJohnnyOnFailQuestEventHandler(String asUdf, Int aiAddRemove, Form akQuest) Native Global
{JohnnyGuitar SetJohnnyOnFailQuestEventHandler: runs the UDF (argument: the quest) when akQuest fails.}

Int Function SetJohnnyOnRenderUpdateEventHandler(String asUdf, Int aiAddRemove, Int aiMode = 0) Native Global
{JohnnyGuitar SetJohnnyOnRenderUpdateEventHandler: runs the UDF every frame, in game mode and in menus (the Pip-Boy included). aiMode is JohnnyGuitar's optional flags (its fourth argument): 1 skips menus, 2 skips game mode; 4 (the pre-render variant) runs as game mode.}
