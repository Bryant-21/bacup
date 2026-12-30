Scriptname Fusion:SKSE Native Hidden
{SKSE64 Papyrus functions for Fallout 4 (FusionPapyrus.dll).
Only the SKSE functions Fallout 4 and F4SE lack or changed are here; the rest run unchanged. Every function keeps
its SKSE name, parameter order and return value. A member function (Form.X, Actor.X, ...) becomes a global that
takes the object first (akSelf); a name several SKSE scripts declare is one function on their nearest common
base type, and a name that cannot be shared takes the script as a prefix (Script_Name).
Native functions need FusionPapyrus.dll; the rest are plain Papyrus. Functions not implemented yet, or that do not
apply to Fallout 4, are in Fusion:SKSEMissing.}

; ---------------------------------------------------------------------------------------------------------
; ActiveMagicEffect
; ---------------------------------------------------------------------------------------------------------

Function RegisterForModEvent(ScriptObject akSelf, String eventName, String callbackName) Native Global
{Registers akSelf's form, alias or effect for the mod event eventName: SendModEvent and ModEvent.Send call callbackName on every script bound to it. Co-saved. (ActiveMagicEffect, Alias, Form)}

Function SendModEvent(ScriptObject akSelf, String eventName, String strArg = "", Float numArg = 0.0) Native Global
{Calls each registered callback with (eventName, strArg, numArg, sender), the sender being akSelf's form (None for an alias or effect). (ActiveMagicEffect, Alias, Form)}

Function UnregisterForAllModEvents(ScriptObject akSelf) Native Global
{Ends every mod event registration of akSelf. (ActiveMagicEffect, Alias, Form)}

Function UnregisterForModEvent(ScriptObject akSelf, String eventName) Native Global
{Ends akSelf's registration for eventName. (ActiveMagicEffect, Alias, Form)}

; ---------------------------------------------------------------------------------------------------------
; Actor
; ---------------------------------------------------------------------------------------------------------

Function EquipItemEx(Actor akSelf, Form item, Int equipSlot = 0, Bool preventUnequip = false, Bool equipSound = true) Global
{Fallout 4's EquipItem (equipSlot is Skyrim's hand slot, unused); equipSound False equips silently.}
    akSelf.EquipItem(item, preventUnequip, !equipSound)
EndFunction

Bool Function IsSwimming(Actor akSelf) Global
{Whether the actor swims.}
    Return Fusion:Geck.IsSwimming(akSelf) != 0
EndFunction

Function SheatheWeapon(Actor akSelf) Global
{Holsters the actor's weapon.}
    Fusion:Starfield.SheatheWeapon(akSelf)
EndFunction

Function UnequipItemEx(Actor akSelf, Form item, Int equipSlot = 0, Bool preventEquip = false) Global
{Fallout 4's UnequipItem (equipSlot unused).}
    akSelf.UnequipItem(item, preventEquip)
EndFunction

; ---------------------------------------------------------------------------------------------------------
; ActorValueInfo
; ---------------------------------------------------------------------------------------------------------

ActorValue Function GetActorValueInfoByName(String avName) Global
{The actor value with that editor ID.}
    Return Fusion:Skyrim.ActorValueByName(avName)
EndFunction

ActorValue Function GetAVIByName(String avName) Global
{SKSE's alias of GetActorValueInfoByName.}
    Return Fusion:Skyrim.ActorValueByName(avName)
EndFunction

Float Function GetBaseValue(ActorValue akSelf, Actor akActor) Global
{Fallout 4's GetBaseValue.}
    Return akActor.GetBaseValue(akSelf)
EndFunction

Float Function GetCurrentValue(ActorValue akSelf, Actor akActor) Global
{Fallout 4's GetValue.}
    Return akActor.GetValue(akSelf)
EndFunction

Float Function GetMaximumValue(ActorValue akSelf, Actor akActor) Global
{Base plus permanent modifiers plus buffs.}
    Return Fusion:Skyrim.GetValueMax(akActor, akSelf)
EndFunction

; ---------------------------------------------------------------------------------------------------------
; Alias
; ---------------------------------------------------------------------------------------------------------

Int Function GetID(Alias akSelf) Native Global
{The alias's ID within its quest, or -1 for None.}

String Function GetName(ScriptObject akSelf) Native Global
{The alias's name, or (for a form) its full name as F4SE's Form.GetName. (Alias, Form)}

; ---------------------------------------------------------------------------------------------------------
; Cell
; ---------------------------------------------------------------------------------------------------------

ObjectReference Function GetNthRef(Cell akSelf, Int n, Int formTypeFilter = 0) Native Global
{The cell's nth reference counted the same way.}

Int Function GetNumRefs(Cell akSelf, Int formTypeFilter = 0) Native Global
{How many references the cell holds, of Skyrim form type formTypeFilter when it is not 0 (codes as GetType).}

; ---------------------------------------------------------------------------------------------------------
; ColorComponent
; ---------------------------------------------------------------------------------------------------------

Int Function GetAlpha(Int argb) Native Global
{Pure arithmetic on a 0xAARRGGBB color; hue in degrees, saturation and value 0-1.}

Int Function GetBlue(Int argb) Native Global
{Pure arithmetic on a 0xAARRGGBB color; hue in degrees, saturation and value 0-1.}

Int Function GetGreen(Int argb) Native Global
{Pure arithmetic on a 0xAARRGGBB color; hue in degrees, saturation and value 0-1.}

Float Function GetHue(Int argb) Native Global
{Pure arithmetic on a 0xAARRGGBB color; hue in degrees, saturation and value 0-1.}

Int Function GetRed(Int argb) Native Global
{Pure arithmetic on a 0xAARRGGBB color; hue in degrees, saturation and value 0-1.}

Float Function GetSaturation(Int argb) Native Global
{Pure arithmetic on a 0xAARRGGBB color; hue in degrees, saturation and value 0-1.}

Float Function GetValue(Int argb) Native Global
{Pure arithmetic on a 0xAARRGGBB color; hue in degrees, saturation and value 0-1.}

Int Function SetAlpha(Int argb, Int a) Native Global
{Pure arithmetic on a 0xAARRGGBB color; hue in degrees, saturation and value 0-1.}

Int Function SetBlue(Int argb, Int b) Native Global
{Pure arithmetic on a 0xAARRGGBB color; hue in degrees, saturation and value 0-1.}

Int Function SetGreen(Int argb, Int g) Native Global
{Pure arithmetic on a 0xAARRGGBB color; hue in degrees, saturation and value 0-1.}

Int Function SetHue(Int argb, Float h) Native Global
{Pure arithmetic on a 0xAARRGGBB color; hue in degrees, saturation and value 0-1.}

Int Function SetRed(Int argb, Int r) Native Global
{Pure arithmetic on a 0xAARRGGBB color; hue in degrees, saturation and value 0-1.}

Int Function SetSaturation(Int argb, Float s) Native Global
{Pure arithmetic on a 0xAARRGGBB color; hue in degrees, saturation and value 0-1.}

Int Function SetValue(Int argb, Float v) Native Global
{Pure arithmetic on a 0xAARRGGBB color; hue in degrees, saturation and value 0-1.}

; ---------------------------------------------------------------------------------------------------------
; Enchantment
; ---------------------------------------------------------------------------------------------------------

Int Function GetCostliestEffectIndex(Form akSelf) Native Global
{The index of the effect that costs the most (Fallout 4's costliest-effect rule), -1 without effects. (Enchantment, Ingredient, Potion, Scroll, Spell)}

Int Function GetNthEffectArea(Form akSelf, Int index) Native Global
{The area of effect index. (Enchantment, Ingredient, Potion, Scroll, Spell)}

Int Function GetNthEffectDuration(Form akSelf, Int index) Native Global
{The duration of effect index, in seconds. (Enchantment, Ingredient, Potion, Scroll, Spell)}

MagicEffect Function GetNthEffectMagicEffect(Form akSelf, Int index) Native Global
{The magic effect of effect index. (Enchantment, Ingredient, Potion, Scroll, Spell)}

Float Function GetNthEffectMagnitude(Form akSelf, Int index) Native Global
{The magnitude of effect index. (Enchantment, Ingredient, Potion, Scroll, Spell)}

Int Function GetNumEffects(Form akSelf) Native Global
{How many effects the spell, potion, ingredient, enchantment or scroll has. (Enchantment, Ingredient, Potion, Scroll, Spell)}

Function SetNthEffectArea(Form akSelf, Int index, Int value) Native Global
{Sets the area of effect index on the base form. (Enchantment, Ingredient, Potion, Scroll, Spell)}

Function SetNthEffectDuration(Form akSelf, Int index, Int value) Native Global
{Sets the duration of effect index on the base form. (Enchantment, Ingredient, Potion, Scroll, Spell)}

Function SetNthEffectMagnitude(Form akSelf, Int index, Float value) Native Global
{Sets the magnitude of effect index on the base form. (Enchantment, Ingredient, Potion, Scroll, Spell)}

; ---------------------------------------------------------------------------------------------------------
; Form
; ---------------------------------------------------------------------------------------------------------

Int Function GetType(Form akSelf) Native Global
{Skyrim's form type code of akSelf (Fallout 4 forms are mapped by record type, e.g. WEAP 41, ARMO 26, NPC_ 43), so Skyrim scripts' comparisons hold; a HeadPart returns its part type as F4SE's HeadPart.GetType does. (Form, HeadPart)}

Bool Function IsPlayable(Form akSelf) Global
{Whether the form (item or race) is playable. (Form, Race)}
    Return Fusion:NVSE.IsPlayable(akSelf)
EndFunction

; ---------------------------------------------------------------------------------------------------------
; FormList
; ---------------------------------------------------------------------------------------------------------

Function AddForms(FormList akSelf, Form[] forms) Global
{Adds every form of forms.}
    Int i = 0
    While forms && i < forms.Length
        akSelf.AddForm(forms[i])
        i += 1
    EndWhile
EndFunction

Form[] Function ToArray(FormList akSelf) Global
{The list's forms in order.}
    Int count = akSelf.GetSize()
    Form[] out = Fusion:Array.CreateForm(count)
    Int i = 0
    While i < count
        out[i] = akSelf.GetAt(i)
        i += 1
    EndWhile
    Return out
EndFunction

; ---------------------------------------------------------------------------------------------------------
; Game
; ---------------------------------------------------------------------------------------------------------

ObjectReference Function GetCurrentCrosshairRef() Global
{The reference under the crosshair.}
    Return Fusion:NVSE.GetCrosshairRef()
EndFunction

Form Function GetFormEx(Int formId) Global
{Fallout 4's Game.GetForm reads every loaded form id, light plugins included.}
    Return Game.GetForm(formId)
EndFunction

String Function GetLightModAuthor(Int idx) Native Global
{The author field of the light plugin at idx.}

Int Function GetLightModByName(String name) Native Global
{The light load index of the plugin named name, 0xFFFF when it is not loaded.}

Int Function GetLightModCount() Native Global
{How many light plugins are loaded.}

Int Function GetLightModDependencyCount(Int idx) Native Global
{How many masters the light plugin at idx has.}

String Function GetLightModDescription(Int idx) Native Global
{The description field of the light plugin at idx.}

String Function GetLightModName(Int idx) Native Global
{The file name of the light plugin at idx.}

String Function GetModAuthor(Int modIndex) Native Global
{The author field of the full plugin at modIndex.}

Int Function GetModByName(String name) Native Global
{The load index of the full plugin named name (ignoring case), 255 when it is not loaded.}

Int Function GetModCount() Native Global
{How many full (non-light) plugins are loaded.}

Int Function GetModDependencyCount(Int modIndex) Native Global
{How many masters the full plugin at modIndex has.}

String Function GetModDescription(Int modIndex) Native Global
{The description field of the full plugin at modIndex.}

String Function GetModName(Int modIndex) Native Global
{The file name of the loaded full plugin at modIndex, "" out of range.}

Int Function GetNthLightModDependency(Int modIdx, Int idx) Native Global
{The load index of the idx-th master of the light plugin at modIdx (a full master's index, or 0x100 + its light index), 255 when there is none.}

Int Function GetPerkPoints() Native Global
{The player's unspent perk points.}

Function ModPerkPoints(Int perkPoints) Native Global
{Adds perkPoints (may be negative) to the player's unspent perk points, kept within 0-255.}

Function SetMiscStat(String name, Int value) Global
{Sets the misc stat by moving Fallout 4's counter to value (IncrementStat by the difference).}
    Game.IncrementStat(name, value - Game.QueryStat(name))
EndFunction

Function SetPerkPoints(Int perkPoints) Native Global
{Sets the player's unspent perk points (0-255).}

; ---------------------------------------------------------------------------------------------------------
; HeadPart
; ---------------------------------------------------------------------------------------------------------

HeadPart Function GetHeadPart(String name) Native Global
{The head part whose editor ID is name.}

; ---------------------------------------------------------------------------------------------------------
; Ingredient
; ---------------------------------------------------------------------------------------------------------

Int[] Function GetEffectAreas(Form akSelf) Native Global
{Every effect's area. (Ingredient, Potion, Scroll, Spell)}

Int[] Function GetEffectDurations(Form akSelf) Native Global
{Every effect's duration. (Ingredient, Potion, Scroll, Spell)}

Float[] Function GetEffectMagnitudes(Form akSelf) Native Global
{Every effect's magnitude. (Ingredient, Potion, Scroll, Spell)}

MagicEffect[] Function GetMagicEffects(Form akSelf) Native Global
{Every effect's magic effect. (Ingredient, Potion, Scroll, Spell)}

; ---------------------------------------------------------------------------------------------------------
; Input
; ---------------------------------------------------------------------------------------------------------

Int Function GetNthKeyPressed(Int n) Global
{The nth held key's DirectInput code.}
    Return Fusion:NVSE.GetKeyPress(n)
EndFunction

Int Function GetNumKeysPressed() Global
{How many keys are held.}
    Return Fusion:NVSE.GetNumKeysPressed()
EndFunction

Function HoldKey(Int dxKeycode) Global
{Holds the key down until ReleaseKey.}
    Fusion:NVSE.HoldKey(dxKeycode)
EndFunction

Bool Function IsKeyPressed(Int dxKeycode) Global
{Whether the DirectInput key is held.}
    Return Fusion:NVSE.IsKeyPressed(dxKeycode)
EndFunction

Function ReleaseKey(Int dxKeycode) Global
{Releases a key HoldKey held.}
    Fusion:NVSE.ReleaseKey(dxKeycode)
EndFunction

Function TapKey(Int dxKeycode) Global
{Presses and releases the key.}
    Fusion:NVSE.TapKey(dxKeycode)
EndFunction

; ---------------------------------------------------------------------------------------------------------
; Keyword
; ---------------------------------------------------------------------------------------------------------

Keyword Function GetKeyword(String aKey) Native Global
{The keyword whose editor ID is key.}

; ---------------------------------------------------------------------------------------------------------
; LeveledActor
; ---------------------------------------------------------------------------------------------------------

Int Function GetNthCount(Form akSelf, Int n) Native Global
{The count of the leveled list's nth entry. (LeveledActor, LeveledItem)}

Form Function GetNthForm(Form akSelf, Int n) Global
{The nth entry of a leveled list, or the nth item of a container (Fusion:Form.GetInventoryItems). (LeveledActor, LeveledItem, LeveledSpell, ObjectReference)}
    If akSelf as ObjectReference
        Form[] items = Fusion:Form.GetInventoryItems(akSelf as ObjectReference)
        If n < 0 || n >= items.Length
            Return None
        EndIf
        Return items[n]
    EndIf
    Return LeveledEntryForm(akSelf, n)
EndFunction

Int Function GetNthLevel(Form akSelf, Int n) Native Global
{The level of the leveled list's nth entry. (LeveledActor, LeveledItem, LeveledSpell)}

Int Function GetNumForms(Form akSelf) Native Global
{How many entries the leveled list has. (LeveledActor, LeveledItem, LeveledSpell)}

Function SetNthCount(Form akSelf, Int n, Int count) Native Global
{Sets the count of the leveled list's nth entry. (LeveledActor, LeveledItem)}

Function SetNthLevel(Form akSelf, Int n, Int level) Native Global
{Sets the level of the leveled list's nth entry. (LeveledActor, LeveledItem, LeveledSpell)}

; ---------------------------------------------------------------------------------------------------------
; LeveledItem
; ---------------------------------------------------------------------------------------------------------

GlobalVariable Function GetChanceGlobal(LeveledItem akSelf) Native Global
{The global the leveled list reads its chance of none from.}

Int Function GetChanceNone(Form akSelf) Native Global
{The leveled list's chance of none (0-100). (LeveledItem, LeveledSpell)}

Function SetChanceGlobal(LeveledItem akSelf, GlobalVariable glob) Native Global
{Sets the global the leveled list reads its chance of none from.}

Function SetChanceNone(Form akSelf, Int chance) Native Global
{Sets the leveled list's chance of none (0-100). (LeveledItem, LeveledSpell)}

; ---------------------------------------------------------------------------------------------------------
; ModEvent
; ---------------------------------------------------------------------------------------------------------

Int Function Create(String eventName) Native Global
{A new mod event named eventName, 0 when eventName is empty: push its arguments, then Send or Release it.}

Function PushBool(Int handle, Bool value) Native Global
{Adds an argument to the event.}

Function PushFloat(Int handle, Float value) Native Global
{Adds an argument to the event.}

Function PushForm(Int handle, Form value) Native Global
{Adds an argument to the event.}

Function PushInt(Int handle, Int value) Native Global
{Adds an argument to the event.}

Function PushString(Int handle, String value) Native Global
{Adds an argument to the event.}

Function Release(Int handle) Native Global
{Frees the handle without sending.}

Bool Function Send(Int handle) Native Global
{Calls each callback registered for the event with the pushed arguments and frees the handle; False for an unknown handle.}

; ---------------------------------------------------------------------------------------------------------
; NetImmerse
; ---------------------------------------------------------------------------------------------------------

Bool Function GetNodeLocalPosition(ObjectReference ref, String node, Float[] in, Bool firstPerson) Global
{Writes the node's position relative to its parent into in[0..2].}
    Return CopyFloats(NodeVector(ref, node, firstPerson, 1), in)
EndFunction

Float Function GetNodeLocalPositionX(ObjectReference ref, String node, Bool firstPerson) Global
{The node's local X.}
    Return FloatAt(NodeVector(ref, node, firstPerson, 1), 0)
EndFunction

Float Function GetNodeLocalPositionY(ObjectReference ref, String node, Bool firstPerson) Global
{The node's local Y.}
    Return FloatAt(NodeVector(ref, node, firstPerson, 1), 1)
EndFunction

Float Function GetNodeLocalPositionZ(ObjectReference ref, String node, Bool firstPerson) Global
{The node's local Z.}
    Return FloatAt(NodeVector(ref, node, firstPerson, 1), 2)
EndFunction

Bool Function GetNodeLocalRotationEuler(ObjectReference ref, String node, Float[] in, Bool firstPerson) Global
{Writes the node's local rotation as Euler angles in degrees into in[0..2].}
    Return CopyFloats(NodeVector(ref, node, firstPerson, 3), in)
EndFunction

Bool Function GetNodeLocalRotationMatrix(ObjectReference ref, String node, Float[] in, Bool firstPerson) Global
{Writes the node's local rotation matrix, row by row, into in[0..8].}
    Return CopyFloats(NodeVector(ref, node, firstPerson, 5), in)
EndFunction

Float Function GetNodePositionX(ObjectReference ref, String node, Bool firstPerson) Global
{SKSE's alias of GetNodeWorldPositionX.}
    Return FloatAt(NodeVector(ref, node, firstPerson, 0), 0)
EndFunction

Float Function GetNodePositionY(ObjectReference ref, String node, Bool firstPerson) Global
{SKSE's alias of GetNodeWorldPositionY.}
    Return FloatAt(NodeVector(ref, node, firstPerson, 0), 1)
EndFunction

Float Function GetNodePositionZ(ObjectReference ref, String node, Bool firstPerson) Global
{SKSE's alias of GetNodeWorldPositionZ.}
    Return FloatAt(NodeVector(ref, node, firstPerson, 0), 2)
EndFunction

Float Function GetNodeScale(ObjectReference ref, String node, Bool firstPerson) Native Global
{The node's local scale (0.0 without the node).}

Bool Function GetNodeWorldPosition(ObjectReference ref, String node, Float[] in, Bool firstPerson) Global
{Writes the node's world position into in[0..2].}
    Return CopyFloats(NodeVector(ref, node, firstPerson, 0), in)
EndFunction

Float Function GetNodeWorldPositionX(ObjectReference ref, String node, Bool firstPerson) Global
{The node's world X.}
    Return FloatAt(NodeVector(ref, node, firstPerson, 0), 0)
EndFunction

Float Function GetNodeWorldPositionY(ObjectReference ref, String node, Bool firstPerson) Global
{The node's world Y.}
    Return FloatAt(NodeVector(ref, node, firstPerson, 0), 1)
EndFunction

Float Function GetNodeWorldPositionZ(ObjectReference ref, String node, Bool firstPerson) Global
{The node's world Z.}
    Return FloatAt(NodeVector(ref, node, firstPerson, 0), 2)
EndFunction

Bool Function GetNodeWorldRotationEuler(ObjectReference ref, String node, Float[] in, Bool firstPerson) Global
{Writes the node's world rotation as Euler angles in degrees (heading, attitude, bank) into in[0..2].}
    Return CopyFloats(NodeVector(ref, node, firstPerson, 2), in)
EndFunction

Bool Function GetNodeWorldRotationMatrix(ObjectReference ref, String node, Float[] in, Bool firstPerson) Global
{Writes the node's world rotation matrix, row by row, into in[0..8].}
    Return CopyFloats(NodeVector(ref, node, firstPerson, 4), in)
EndFunction

Bool Function GetRelativeNodePosition(ObjectReference ref, String nodeA, String nodeB, Float[] in, Bool firstPerson) Global
{Writes nodeB's world position minus nodeA's into in[0..2].}
    Return CopyFloats(RelativeNodePosition(ref, nodeA, nodeB, firstPerson), in)
EndFunction

Float Function GetRelativeNodePositionX(ObjectReference ref, String nodeA, String nodeB, Bool firstPerson) Global
{X of GetRelativeNodePosition.}
    Return FloatAt(RelativeNodePosition(ref, nodeA, nodeB, firstPerson), 0)
EndFunction

Float Function GetRelativeNodePositionY(ObjectReference ref, String nodeA, String nodeB, Bool firstPerson) Global
{Y of GetRelativeNodePosition.}
    Return FloatAt(RelativeNodePosition(ref, nodeA, nodeB, firstPerson), 1)
EndFunction

Float Function GetRelativeNodePositionZ(ObjectReference ref, String nodeA, String nodeB, Bool firstPerson) Global
{Z of GetRelativeNodePosition.}
    Return FloatAt(RelativeNodePosition(ref, nodeA, nodeB, firstPerson), 2)
EndFunction

Bool Function HasNode(ObjectReference ref, String node, Bool firstPerson) Native Global
{Whether the reference's 3D has a node named node.}

Bool Function SetNodeLocalPosition(ObjectReference ref, String node, Float[] in, Bool firstPerson) Global
{Moves the node to in[0..2] relative to its parent.}
    Return SetNodeVector(ref, node, firstPerson, 1, in)
EndFunction

Function SetNodeLocalPositionX(ObjectReference ref, String node, Float x, Bool firstPerson) Global
{Sets the node's local X.}
    Float[] v = NodeVector(ref, node, firstPerson, 1)
    If v.Length == 3
        v[0] = x
        SetNodeVector(ref, node, firstPerson, 1, v)
    EndIf
EndFunction

Function SetNodeLocalPositionY(ObjectReference ref, String node, Float y, Bool firstPerson) Global
{Sets the node's local Y.}
    Float[] v = NodeVector(ref, node, firstPerson, 1)
    If v.Length == 3
        v[1] = y
        SetNodeVector(ref, node, firstPerson, 1, v)
    EndIf
EndFunction

Function SetNodeLocalPositionZ(ObjectReference ref, String node, Float z, Bool firstPerson) Global
{Sets the node's local Z.}
    Float[] v = NodeVector(ref, node, firstPerson, 1)
    If v.Length == 3
        v[2] = z
        SetNodeVector(ref, node, firstPerson, 1, v)
    EndIf
EndFunction

Bool Function SetNodeLocalRotationEuler(ObjectReference ref, String node, Float[] in, Bool firstPerson) Global
{Sets the node's local rotation from Euler angles in degrees in[0..2].}
    Return SetNodeVector(ref, node, firstPerson, 3, in)
EndFunction

Bool Function SetNodeLocalRotationMatrix(ObjectReference ref, String node, Float[] in, Bool firstPerson) Global
{Sets the node's local rotation matrix from in[0..8], row by row.}
    Return SetNodeVector(ref, node, firstPerson, 5, in)
EndFunction

Function SetNodePositionX(ObjectReference ref, String node, Float x, Bool firstPerson) Global
{SKSE's alias of SetNodeLocalPositionX.}
    SetNodeLocalPositionX(ref, node, x, firstPerson)
EndFunction

Function SetNodePositionY(ObjectReference ref, String node, Float y, Bool firstPerson) Global
{SKSE's alias of SetNodeLocalPositionY.}
    SetNodeLocalPositionY(ref, node, y, firstPerson)
EndFunction

Function SetNodePositionZ(ObjectReference ref, String node, Float z, Bool firstPerson) Global
{SKSE's alias of SetNodeLocalPositionZ.}
    SetNodeLocalPositionZ(ref, node, z, firstPerson)
EndFunction

Function SetNodeScale(ObjectReference ref, String node, Float scale, Bool firstPerson) Native Global
{Sets the node's local scale (the 3D's update applies it on the next frame).}

; ---------------------------------------------------------------------------------------------------------
; ObjectReference
; ---------------------------------------------------------------------------------------------------------

Function GetAllForms(ObjectReference akSelf, FormList toFill) Global
{Adds the container's distinct items to toFill.}
    Form[] items = Fusion:Form.GetInventoryItems(akSelf)
    Int i = 0
    While toFill && i < items.Length
        toFill.AddForm(items[i])
        i += 1
    EndWhile
EndFunction

Form[] Function GetContainerForms(ObjectReference akSelf) Global
{The container's distinct items.}
    Return Fusion:Form.GetInventoryItems(akSelf)
EndFunction

Int Function GetNumItems(ObjectReference akSelf) Global
{How many distinct items the container holds.}
    Return Fusion:Form.GetInventoryItems(akSelf).Length
EndFunction

; ---------------------------------------------------------------------------------------------------------
; Quest
; ---------------------------------------------------------------------------------------------------------

Alias Function GetAliasById(Quest akSelf, Int aliasId) Global
{Fallout 4's Quest.GetAlias.}
    Return akSelf.GetAlias(aliasId)
EndFunction

Alias Function GetAliasByName(Quest akSelf, String name) Native Global
{Through the quest's alias list.}

Alias[] Function GetAliases(Quest akSelf) Native Global
{Through the quest's alias list.}

Alias Function GetNthAlias(Quest akSelf, Int index) Native Global
{Through the quest's alias list.}

Int Function GetNumAliases(Quest akSelf) Native Global
{Through the quest's alias list.}

Int Function GetPriority(Quest akSelf) Native Global
{The quest's priority.}

Quest Function GetQuest(String editorId) Native Global
{The quest whose editor ID is editorId.}

; ---------------------------------------------------------------------------------------------------------
; Race
; ---------------------------------------------------------------------------------------------------------

Race Function GetRace(String editorId) Native Global
{The race whose editor ID is editorId.}

; ---------------------------------------------------------------------------------------------------------
; SKSE
; ---------------------------------------------------------------------------------------------------------

Int Function GetScriptVersionRelease() Global
{The script release index of SKSE64 2.3.1.}
    Return 74
EndFunction

Int Function GetVersion() Global
{2: the SKSE64 major version whose script API Fusion:SKSE carries (2.3.1), so version gates in SKSE mods pass.}
    Return 2
EndFunction

Int Function GetVersionBeta() Global
{1 (SKSE64 2.3.1).}
    Return 1
EndFunction

Int Function GetVersionMinor() Global
{3 (SKSE64 2.3.1).}
    Return 3
EndFunction

Int Function GetVersionRelease() Global
{75, SKSE64 2.3.1's release index (one past GetScriptVersionRelease, as SKSE64 reports it).}
    Return 75
EndFunction

; ---------------------------------------------------------------------------------------------------------
; StringUtil
; ---------------------------------------------------------------------------------------------------------

String Function AsChar(Int c) Global
{The one-character string for code c; "" past 255.}
    If c < 0 || c > 255
        Return ""
    EndIf
    Return Fusion:Strings.FromCharCode(c)
EndFunction

Int Function AsOrd(String c) Global
{The character code of the first character of c (0 for "").}
    If c == ""
        Return 0
    EndIf
    Return Fusion:Strings.GetCharCode(c, 0)
EndFunction

Int Function Find(String s, String toFind, Int startIndex = 0) Global
{Index of toFind in s from startIndex, ignoring case; -1 when absent or startIndex is past the end.}
    If startIndex < 0
        startIndex = 0
    EndIf
    If startIndex >= Fusion:Strings.GetLength(s)
        Return -1
    EndIf
    Return Fusion:Strings.IndexOf(s, toFind, startIndex, False)
EndFunction

Int Function GetLength(String s) Global
{Length of s.}
    Return Fusion:Strings.GetLength(s)
EndFunction

String Function GetNthChar(String s, Int index) Global
{The character at index, "" out of range.}
    If index < 0 || index >= Fusion:Strings.GetLength(s)
        Return ""
    EndIf
    Return Fusion:Strings.CharAt(s, index)
EndFunction

Bool Function IsDigit(String c) Global
{Whether the first character of c is a digit.}
    Return c != "" && Fusion:NVSE.IsDigit(Fusion:Strings.GetCharCode(c, 0))
EndFunction

Bool Function IsLetter(String c) Global
{Whether the first character of c is a letter.}
    Return c != "" && Fusion:NVSE.IsLetter(Fusion:Strings.GetCharCode(c, 0))
EndFunction

Bool Function IsPrintable(String c) Global
{Whether the first character of c is printable.}
    Return c != "" && Fusion:NVSE.IsPrintable(Fusion:Strings.GetCharCode(c, 0))
EndFunction

Bool Function IsPunctuation(String c) Global
{Whether the first character of c is punctuation.}
    Return c != "" && Fusion:NVSE.IsPunctuation(Fusion:Strings.GetCharCode(c, 0))
EndFunction

String[] Function Split(String s, String delim) Native Global
{The tokens of s between any of the characters in delim (matched ignoring case); empty tokens are dropped.}

String Function Substring(String s, Int startIndex, Int len = 0) Global
{len characters of s from startIndex (len 0: to the end); "" when startIndex is outside s.}
    If startIndex < 0 || startIndex >= Fusion:Strings.GetLength(s)
        Return ""
    EndIf
    If len <= 0
        Return Fusion:Strings.Substring(s, startIndex)
    EndIf
    Return Fusion:Strings.Substring(s, startIndex, len)
EndFunction

; ---------------------------------------------------------------------------------------------------------
; Utility
; ---------------------------------------------------------------------------------------------------------

Alias[] Function CreateAliasArray(Int size, Alias fill = None) Global
{A new Alias array of size elements set to fill (Fallout 4 creates up to 128).}
    Alias[] out = new Alias[size]
    If fill
        Int i = 0
        While i < size
            out[i] = fill
            i += 1
        EndWhile
    EndIf
    Return out
EndFunction

Bool[] Function CreateBoolArray(Int size, Bool fill = false) Global
{A new Bool array of size elements set to fill (Fallout 4 creates up to 128).}
    Bool[] out = new Bool[size]
    If fill
        Int i = 0
        While i < size
            out[i] = fill
            i += 1
        EndWhile
    EndIf
    Return out
EndFunction

Float[] Function CreateFloatArray(Int size, Float fill = 0.0) Global
{A new Float array of size elements set to fill.}
    Return Fusion:Array.CreateFloat(size, fill)
EndFunction

Form[] Function CreateFormArray(Int size, Form fill = None) Global
{A new Form array of size elements set to fill.}
    Return Fusion:Array.CreateForm(size, fill)
EndFunction

Int[] Function CreateIntArray(Int size, Int fill = 0) Global
{A new Int array of size elements set to fill.}
    Return Fusion:Array.CreateInt(size, fill)
EndFunction

String[] Function CreateStringArray(Int size, String fill = "") Global
{A new String array of size elements set to fill.}
    Return Fusion:Array.CreateString(size, fill)
EndFunction

Bool Function GetINIBool(String ini) Global
{The game INI setting ini ("bName:Section").}
    Return Fusion:NVSE.GetNumericIniSetting(ini) != 0.0
EndFunction

Float Function GetINIFloat(String ini) Global
{The game INI setting ini ("fName:Section").}
    Return Fusion:NVSE.GetNumericIniSetting(ini)
EndFunction

Int Function GetINIInt(String ini) Global
{The game INI setting ini ("iName:Section").}
    Return Fusion:NVSE.GetNumericIniSetting(ini) as Int
EndFunction

String Function GetINIString(String ini) Global
{The game INI setting ini ("sName:Section").}
    Return Fusion:NVSE.GetStringIniSetting(ini)
EndFunction

Alias[] Function ResizeAliasArray(Alias[] source, Int size, Alias fill = None) Global
{A copy of source with size elements: cut, or padded with fill (Fallout 4 creates up to 128).}
    Alias[] out = CreateAliasArray(size, fill)
    Int i = 0
    While source && i < source.Length && i < size
        out[i] = source[i]
        i += 1
    EndWhile
    Return out
EndFunction

Bool[] Function ResizeBoolArray(Bool[] source, Int size, Bool fill = false) Global
{A copy of source with size elements: cut, or padded with fill (Fallout 4 creates up to 128).}
    Bool[] out = CreateBoolArray(size, fill)
    Int i = 0
    While source && i < source.Length && i < size
        out[i] = source[i]
        i += 1
    EndWhile
    Return out
EndFunction

Float[] Function ResizeFloatArray(Float[] source, Int size, Float fill = 0.0) Global
{A copy of source with size elements: cut, or padded with fill.}
    If source && size <= source.Length
        Return Fusion:Array.SliceFloat(source, 0, size)
    EndIf
    Int have = 0
    If source
        have = source.Length
    EndIf
    Return Fusion:Array.ConcatFloat(source, Fusion:Array.CreateFloat(size - have, fill))
EndFunction

Form[] Function ResizeFormArray(Form[] source, Int size, Form fill = None) Global
{A copy of source with size elements: cut, or padded with fill.}
    If source && size <= source.Length
        Return Fusion:Array.SliceForm(source, 0, size)
    EndIf
    Int have = 0
    If source
        have = source.Length
    EndIf
    Return Fusion:Array.ConcatForm(source, Fusion:Array.CreateForm(size - have, fill))
EndFunction

Int[] Function ResizeIntArray(Int[] source, Int size, Int fill = 0) Global
{A copy of source with size elements: cut, or padded with fill.}
    If source && size <= source.Length
        Return Fusion:Array.SliceInt(source, 0, size)
    EndIf
    Int have = 0
    If source
        have = source.Length
    EndIf
    Return Fusion:Array.ConcatInt(source, Fusion:Array.CreateInt(size - have, fill))
EndFunction

String[] Function ResizeStringArray(String[] source, Int size, String fill = "") Global
{A copy of source with size elements: cut, or padded with fill.}
    If source && size <= source.Length
        Return Fusion:Array.SliceString(source, 0, size)
    EndIf
    Int have = 0
    If source
        have = source.Length
    EndIf
    Return Fusion:Array.ConcatString(source, Fusion:Array.CreateString(size - have, fill))
EndFunction

; ---------------------------------------------------------------------------------------------------------
; Helpers (not SKSE functions)
; ---------------------------------------------------------------------------------------------------------

Float[] Function NodeVector(ObjectReference ref, String node, Bool firstPerson, Int aiKind) Native Global
{The named node of ref's loaded 3D (first-person skeleton with firstPerson): aiKind 0 world position, 1 local
position, 2 world Euler angles, 3 local Euler angles (degrees), 4 world rotation matrix, 5 local rotation matrix (9
floats, row by row). An empty array without the node.}

Bool Function SetNodeVector(ObjectReference ref, String node, Bool firstPerson, Int aiKind, Float[] afValues) Native Global
{Writes NodeVector's local kinds (1 position, 3 Euler angles, 5 rotation matrix) back to the node. False without the
node or with too few values.}

Float[] Function RelativeNodePosition(ObjectReference ref, String nodeA, String nodeB, Bool firstPerson) Native Global
{nodeB's world position minus nodeA's; empty without either node.}

Form Function LeveledEntryForm(Form akSelf, Int n) Native Global
{The form of a leveled list's nth entry, None out of range.}

Bool Function CopyFloats(Float[] afFrom, Float[] afTo) Global
{Copies afFrom into the start of afTo (Papyrus arrays are references, so the caller sees it). False when afFrom is
empty.}
    If !afFrom || !afTo || afFrom.Length == 0
        Return False
    EndIf
    Int i = 0
    While i < afFrom.Length && i < afTo.Length
        afTo[i] = afFrom[i]
        i += 1
    EndWhile
    Return True
EndFunction

Float Function FloatAt(Float[] afValues, Int aiIndex) Global
{afValues[aiIndex], 0.0 out of range.}
    If !afValues || aiIndex < 0 || aiIndex >= afValues.Length
        Return 0.0
    EndIf
    Return afValues[aiIndex]
EndFunction
