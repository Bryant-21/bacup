Scriptname Fusion:JIP Native Hidden
{JIP LN NVSE script functions for Fallout 4 (FusionPapyrus.dll), for converted Fallout: New Vegas scripts.
Functions keep their JIP LN name, parameter order and return value, with the Fusion:NVSE rules (docs/JIP_FUNCTIONS.md):
- A reference-calling command (ref.Command) becomes a global taking the reference first.
- Commands that use the calling reference only as a default (AuxiliaryVariable*, RefMapArray*) keep JIP's order; the
  converter passes the calling reference as the optional form argument when the script gave none.
- string_var is a plain Papyrus String; array_var is an Int handle in Fusion:NVSE's array store (ar_* reads it).
- Format-string arguments take the finished String (the converter wraps them in Fusion:NVSE.sv_Construct).
Functions marked Native need FusionPapyrus.dll; the rest are plain Papyrus over Fallout 4.}

; =========================================================================================================
; Version
; =========================================================================================================

Float Function GetLNVersion() Global
{The JIP LN version whose command table this script covers (57.30; repository commit 5a30ac4).}
    Return 57.30
EndFunction

Float Function GetNVSEVersionFull() Global
{xNVSE version as major + minor/10 + beta/100: 6.49 for the 6.4.9 Fusion:NVSE covers.}
    Return 6.49
EndFunction

; =========================================================================================================
; Auxiliary variables: named arrays of numbers, forms and strings attached to a form, saved in the co-save
; (Fusion:Store). "*name" = temporary (not saved), "_name" = public. akOwner None fails, as JIP without a
; calling reference. Index < 0 reads the last value; set with index < 0 or = size appends.
; =========================================================================================================

Int Function AuxiliaryVariableGetSize(String asName, Form akOwner = None) Native Global
Int Function AuxiliaryVariableGetType(String asName, Int aiIndex = 0, Form akOwner = None) Native Global
{0 none, 1 number, 2 form, 4 string.}
Float Function AuxiliaryVariableGetFloat(String asName, Int aiIndex = 0, Form akOwner = None) Native Global
Form Function AuxiliaryVariableGetRef(String asName, Int aiIndex = 0, Form akOwner = None) Native Global
String Function AuxiliaryVariableGetString(String asName, Int aiIndex = 0, Form akOwner = None) Native Global
Bool Function AuxiliaryVariableSetFloat(String asName, Float afValue, Int aiIndex = 0, Form akOwner = None) Native Global
Bool Function AuxiliaryVariableSetRef(String asName, Form akValue, Int aiIndex = 0, Form akOwner = None) Native Global
Bool Function AuxiliaryVariableSetString(String asName, String asValue, Int aiIndex = 0, Form akOwner = None) Native Global
Int Function AuxiliaryVariableGetAsArray(String asName, Form akOwner = None) Native Global
{Array of the variable's values, or 0 when it is empty.}
Int Function AuxiliaryVariableSetFromArray(String asName, Int aiArray, Form akOwner = None) Native Global
{Replaces the variable with the array's values; returns their count.}
Int Function AuxiliaryVariableGetAll(Int aiType, Form akOwner = None) Native Global
{StringMap name -> array of values. aiType: 0 private, 1 private temporary, 2 public, 3 public temporary.}
Int Function AuxiliaryVariableErase(String asName, Int aiIndex = -1, Form akOwner = None) Native Global
{aiIndex >= 0 erases one value and returns the remaining size (-1 if absent); -1 erases the variable.}
Function AuxiliaryVariableEraseAll(Int aiType, Form akOwner = None) Native Global

; =========================================================================================================
; Ref-map arrays: one value per key form, per array name (same name rules). akKey None fails.
; =========================================================================================================

Int Function RefMapArrayGetSize(String asName) Native Global
Int Function RefMapArrayGetType(String asName, Form akKey = None) Native Global
Float Function RefMapArrayGetFloat(String asName, Form akKey = None) Native Global
Form Function RefMapArrayGetRef(String asName, Form akKey = None) Native Global
String Function RefMapArrayGetString(String asName, Form akKey = None) Native Global
Int Function RefMapArrayGetValue(String asName, Form akKey = None) Native Global
{One-element array holding the value, or 0.}
Function RefMapArraySetFloat(String asName, Float afValue, Form akKey = None) Native Global
Function RefMapArraySetRef(String asName, Form akValue, Form akKey = None) Native Global
Function RefMapArraySetString(String asName, String asValue, Form akKey = None) Native Global
Function RefMapArraySetValue(String asName, Int aiArray, Form akKey = None) Native Global
{Stores the only element of a one-element array.}
Int Function RefMapArrayErase(String asName, Form akKey = None) Native Global
Function RefMapArrayDestroy(String asName) Native Global
Int Function RefMapArrayValidate(String asName) Native Global
{Drops keys whose form no longer exists; returns the remaining size.}
Int Function RefMapArrayGetKeys(String asName) Native Global
Int Function RefMapArrayGetAll(Int aiType) Native Global
{StringMap name -> array of key forms.}
Int Function RefMapArrayGetFirst(String asName) Native Global
{[key, value] of the first entry (in FormID order), or 0.}
Int Function RefMapArrayGetNext(String asName) Native Global
{[key, value] of the entry after the last one GetFirst/GetNext returned for this name, or 0 at the end.}

; =========================================================================================================
; Keywords: JIP's string tags on base forms (session only; scripts assign them at load). Not FO4 keywords.
; =========================================================================================================

Function AssignKeyword(Form akForm, String asKeyword) Native Global
{A FormList tags every form in it; a reference tags its base form.}
Bool Function HasKeyword(Form akForm, String asKeyword) Native Global
Int Function GetKeywordForms(String asKeyword) Native Global

; =========================================================================================================
; Files. INI files are Data\config\<asFile> with the extension forced to .ini; JIP's default file (the calling
; script's plugin name) does not exist here, so the converter passes it. Other paths: FileExists and the folder
; lists under Data\, Read/WriteStringToFile under the game folder. Absolute paths and ".." are refused.
; =========================================================================================================

Float Function GetINIFloat(String asSectionKey, String asFile = "") Native Global
{asSectionKey is "Section:Key" (or Section/Key).}
String Function GetINIString(String asSectionKey, String asFile = "") Native Global
Bool Function SetINIFloat(String asSectionKey, Float afValue, String asFile = "") Native Global
Bool Function SetINIString(String asSectionKey, String asValue, String asFile = "") Native Global
Bool Function RemoveINIKey(String asSectionKey, String asFile = "") Native Global
Bool Function RemoveINISection(String asSection, String asFile = "") Native Global
Int Function GetINISection(String asSection, String asFile = "", Bool abNumeric = False) Native Global
{StringMap key -> value (numbers when abNumeric).}
Bool Function SetINISection(String asSection, Int aiStringMap, String asFile = "") Native Global
Int Function GetINISectionNames(String asFile = "") Native Global
Bool Function FileExists(String asPath, Bool abFolder = False) Native Global
Int Function GetFilesInFolder(String asFolder, String asFilter = "*") Native Global
Int Function GetFoldersInFolder(String asFolder, String asFilter = "*") Native Global
Int Function GetLoadedTypeArray(Int aiFormType, Int aiModIndex = -1) Native Global
{JIP GetLoadedTypeArray: array of every loaded form of FNV form type aiFormType (Fusion:NVSE.GetType codes), of the plugin with load index aiModIndex (-1: any); 0 forms when Fallout 4 has no such type.}
String Function ReadStringFromFile(String asPath, Int aiStartLine = 0, Int aiLineCount = -1) Native Global
{At most 16 KB, as JIP.}
Bool Function WriteStringToFile(String asPath, Bool abAppend, String asText) Native Global
String Function GetTimeStamp() Native Global
{Local time as "HH-MM-SS".}

; =========================================================================================================
; Strings
; =========================================================================================================

Bool Function sv_RegexMatch(String asText, String asPattern) Native Global
{ECMAScript regex over the whole text; an invalid pattern matches nothing.}
Int Function sv_RegexSearch(String asText, String asPattern) Native Global
{Array of every match.}
String Function sv_RegexReplace(String asText, String asReplacementAndPattern) Native Global
{JIP's single argument "replacement|pattern"; returns the new string ("" on an invalid pattern).}

; =========================================================================================================
; Forms, references, actors
; =========================================================================================================

String Function RefToString(Form akForm, Bool abSelf = False) Native Global
{"Plugin.esp:XXXXXX" (":XXXXXX" for a created form). A reference argument gives its base form, as JIP; abSelf =
True for ref.RefToString without an argument (the reference itself).}
Form Function StringToRef(String asText) Native Global
{"Plugin.esp:XXXXXX", ":XXXXXX", an editor ID, or a hex FormID.}
Form Function GetFormFromMod(String asPlugin, String asHexID) Global
{Plugin-local hex ID, as JIP.}
    Return Game.GetFormFromFile(Fusion:Strings.HexToInt(asHexID), asPlugin)
EndFunction
Int Function ListToArray(FormList akList) Native Global
Int Function GetActorsByProcessingLevel(Int aiLevel) Native Global
{0 high, 1 middle-high, 2 middle-low, 3 low; 0 when none.}
Bool Function GetIsRagdolled(Actor akSelf) Native Global
{True while the actor is knocked down, ragdolled or getting up.}
Float Function GetDistance2D(ObjectReference akSelf, ObjectReference akRef) Global
{Horizontal distance; the largest float when the two are not in the same cell or worldspace.}
    If !akSelf || !akRef || akSelf.GetWorldSpace() != akRef.GetWorldSpace() || (!akSelf.GetWorldSpace() && akSelf.GetParentCell() != akRef.GetParentCell())
        Return 340282346638528859811704183484516925440.0
    EndIf
    Float dx = akSelf.GetPositionX() - akRef.GetPositionX()
    Float dy = akSelf.GetPositionY() - akRef.GetPositionY()
    Return Math.Sqrt(dx * dx + dy * dy)
EndFunction

; =========================================================================================================
; NIF blocks of a reference's loaded 3D. asBlock "" is the root; "Parent\Block" finds Block under an ancestor named
; Parent (any depth). aiPCModel picks the player's model: 1 = third person, 2 = first person, 0 = the current view;
; other references have one model. An FNV skeleton bone name ("Bip01 L Forearm") that is not found resolves to its
; FO4 bone through the converter's skeleton map. Every successful edit is kept per reference (InsertNode/AttachModel:
; per reference or base form) for the session and applied again whenever the 3D or equipment reloads (FO4 reloads 3D
; where FNV does not). Like JIP's, edits are not saved: the mods apply them again after a load. Equipped armor and
; weapon blocks are found by name: they are part of the actor's 3D. Rotations are Euler degrees X, Y, Z. FNV and FO4
; share only NiAVObject flag bit 0 (hidden); other bits are raw.
; =========================================================================================================

Int Function GetNifBlockTranslation(ObjectReference akSelf, String asBlock, Bool abWorld = False, Int aiPCModel = 0) Native Global
{Array [x, y, z], or 0 when the block is not loaded.}
Function SetNifBlockTranslation(ObjectReference akSelf, String asBlock, Float afX, Float afY, Float afZ, Int aiPCModel = 0, Int aiTransform = 0) Native Global
{aiTransform 0 sets, 1 adds, 2 adds along the block's world rotation.}
Int Function GetNifBlockRotation(ObjectReference akSelf, String asBlock, Int aiMode = 0, Int aiPCModel = 0) Native Global
{aiMode bit 0 = world rotation, bit 1 = inverse.}
Function SetNifBlockRotation(ObjectReference akSelf, String asBlock, Float afX, Float afY, Float afZ, Int aiTransform = 0, Int aiPCModel = 0) Native Global
{aiTransform 0 sets, 1 rotates by, 2/3 sets the inverse; JIP's 4 (world-relative) and 5 (look-at) do nothing.}
Float Function GetNifBlockScale(ObjectReference akSelf, String asBlock, Int aiPCModel = 0) Native Global
Function SetNifBlockScale(ObjectReference akSelf, String asBlock, Float afScale, Int aiPCModel = 0) Native Global
Bool Function GetNifBlockFlag(ObjectReference akSelf, String asBlock, Int aiFlag, Int aiPCModel = 0) Native Global
Function SetNifBlockFlag(ObjectReference akSelf, String asBlock, Int aiFlag, Bool abSet, Int aiPCModel = 0) Native Global
Int Function GetChildBlocks(ObjectReference akSelf, String asParent = "", Int aiPCModel = 0) Native Global
{Array of the names of every block under asParent (depth first), or 0 when it is not loaded.}
Int Function GetNifBlockParentNodes(ObjectReference akSelf, String asBlock, Int aiPCModel = 0) Native Global
{Array of the block's ancestor names, its parent first and the root last, or 0.}
Bool Function ModelHasBlock(Form akForm, String asBlock) Native Global
{A loaded reference: its 3D (both of the player's models); otherwise its base form's model file (an armor's addon models).}
Bool Function RenameNifBlock(ObjectReference akSelf, String asBlock, String asNewName, Int aiPCModel = 0) Native Global
Bool Function RemoveNifBlock(ObjectReference akSelf, String asBlock, Int aiPCModel = 0) Native Global
{Detaches the block and everything under it.}
Bool Function InsertNode(Form akForm, Int aiMode, String asTargetAndName) Native Global
{"Target|NewNode" adds a NiNode under Target; "Target|^NewNode" inserts it as Target's parent. aiMode 0/1 removes/adds
at the next 3D load, 2/3 also now (a reference only). A base form applies to every reference of it.}
Bool Function AttachModel(Form akForm, Int aiMode, String asTargetAndFile) Native Global
{"Target|path.nif" or "Target|*Suffix*path.nif" (path under Meshes; the suffix, at most 15 characters, is appended to
every attached block's name) attaches a copy of the model under Target. aiMode as InsertNode. Skinned shapes are
bound to the reference's skeleton by bone name and sit under its root, as equipped armor does.}
Function ReloadEquippedModels(Actor akActor, Int aiUnused = 0) Native Global
{Reloads the actor's equipment 3D (Actor.QueueUpdate(True)); JIP's int argument is ignored.}

; =========================================================================================================
; Gamepad (the first connected XInput pad) and actor commands (src/JIPActor2.cpp).
; Character velocity is in FNV's Havok unit: 10 = 1 m/s. Axis arguments are "X", "Y" or "Z".
; =========================================================================================================

Float Function GetLeftStickX() Native Global
{-1..1 after a dead zone.}
Float Function GetLeftStickY() Native Global
{-1..1 after a dead zone.}
Float Function GetLeftTrigger() Native Global
{0..1.}
Float Function GetRightTrigger() Native Global
{0..1.}
Int Function GetPressedButtons() Native Global
{XInput button bit mask (A 0x1000, B 0x2000, X 0x4000, Y 0x8000, ...).}

Function StopIdle(Actor akSelf) Native Global
Int Function GetDetectingActors(Actor akSelf) Native Global
{Array of the loaded actors that currently see or hear akSelf, or 0 when none do.}
Int Function GetAllItems(ObjectReference akSelf, Int aiType = -1, Int aiFlags1 = 0, Int aiFlags2 = 0, Int aiFlags3 = 0, FormList akFilter = None) Native Global
{Array of the base forms akSelf holds (one per item, not per stack); akFilter keeps only its forms. The type and flag arguments are accepted and ignored.}
Function CrippleLimb(Actor akSelf, Int aiLimb, ObjectReference akAttacker = None) Native Global
{Cripples a limb (0 head, 1 torso, 2 left arm, 3 right arm, 4 left leg, 5 right leg, 6 brain): its condition actor value drops to 0. JIP's attacker argument is ignored.}
Function ForceActorDetectionValue(Actor akSelf, Int aiValue = 0, Int aiUnused = 0) Native Global
{Sets the engine's detection modifier on akSelf (0 clears it, -100 hides it from detection); JIP's second argument is ignored.}
Float Function GetHitHealthDamage(Actor akSelf) Native Global
{Health damage of the last hit akSelf took, or 0.}
Function SetVATSTargetable(Actor akSelf, Int aiTargetable) Native Global
{0 makes VATS skip akSelf as a target, nonzero restores it; hooks the VATS target check on first use.}
Function SetCombatDisabled(Actor akSelf, Int aiDisabled, Actor akTarget = None) Native Global
{Bars akSelf from starting combat (with akTarget only, when given); hooks Actor::StartCombat on first use.}

Bool Function IsInWater(Actor akSelf) Native Global
Float Function GetWaterImmersionPerc(Actor akSelf) Native Global
{0..1: how much of akSelf's bound height is below the water surface.}

Float Function GetActorVelocity(Actor akSelf, String asAxis = "") Native Global
{Character-controller velocity along the axis, or its speed without one.}
Function SetActorVelocity(Actor akSelf, String asAxis, Float afValue) Native Global
Function PushActorNoRagdoll(Actor akSelf, Float afForce, Float afHeading, ObjectReference akSource = None, Int aiFlag = 0) Native Global
{Adds a horizontal velocity impulse of afForce along the compass heading afHeading (degrees, 0 = +Y, clockwise); akSource and aiFlag are ignored.}
Float Function GetActorTiltAngle(Actor akSelf, String asAxis) Native Global
{Degrees: X = pitch, Y = roll, Z = heading.}
Function SetActorTiltAngle(Actor akSelf, String asAxis, Float afDegrees) Native Global
{X = pitch, Y = roll; Z does nothing.}
Function ResetFallTime(Actor akSelf) Native Global
Function ReloadCharController(Actor akSelf) Native Global
{Refreshes the character controller's simulation settings and re-seats it at the actor's position.}

Int Function TogglePipBoyLight(Int aiState = -1) Native Global
{aiState 1 turns the Pip-Boy light on, 0 off; -1 only reads. Returns the resulting state.}
Function ToggleItemUnique(Form akItem, Int aiUnique) Native Global
{Flags (nonzero) or unflags a base form as unique for this session; Fallout 4 has no use for the flag yet.}

Function FaceObject(Actor akSelf, ObjectReference akTarget) Global
{Turns akSelf to face akTarget.}
    If akSelf == None || akTarget == None
        Return
    EndIf
    akSelf.SetAngle(akSelf.GetAngleX(), akSelf.GetAngleY(), akSelf.GetAngleZ() + akSelf.GetHeadingAngle(akTarget))
EndFunction

Function Turn(Actor akSelf, Float afDegrees) Global
{Rotates akSelf about Z by afDegrees.}
    If akSelf == None
        Return
    EndIf
    akSelf.SetAngle(akSelf.GetAngleX(), akSelf.GetAngleY(), akSelf.GetAngleZ() + afDegrees)
EndFunction

; =========================================================================================================
; Utility
; =========================================================================================================

Float Function GetMinOf(Float af1, Float af2, Float af3 = 340282346638528859811704183484516925440.0, Float af4 = 340282346638528859811704183484516925440.0, Float af5 = 340282346638528859811704183484516925440.0) Global
    Return Math.Min(Math.Min(Math.Min(af1, af2), Math.Min(af3, af4)), af5)
EndFunction

Float Function GetMaxOf(Float af1, Float af2, Float af3 = -340282346638528859811704183484516925440.0, Float af4 = -340282346638528859811704183484516925440.0, Float af5 = -340282346638528859811704183484516925440.0) Global
    Return Math.Max(Math.Max(Math.Max(af1, af2), Math.Max(af3, af4)), af5)
EndFunction

Int Function GetRandomInRange(Int aiMin, Int aiMax) Global
{Random integer from aiMin up to but not including aiMax.}
    If aiMax <= aiMin
        Return aiMin
    EndIf
    Return Utility.RandomInt(aiMin, aiMax - 1)
EndFunction

Function MessageExAlt(Float afSeconds, String asText) Global
{Corner notification; Fallout 4 notifications have a fixed display time, so afSeconds is ignored.}
    Debug.Notification(asText)
EndFunction

; =========================================================================================================
; World, references, projectiles and quests (src/JIPWorld.cpp)
; =========================================================================================================

Int Function GetObjectiveTargetAlias(Quest akQuest, Int aiObjective, Int aiIndex) Native Global
{The alias ID of the aiIndex-th target of objective aiObjective (Fallout 4 objective targets are aliases), or -1.}

Bool Function MarkQuestFailed(Quest akQuest) Native Global
{Sets the quest's Failed flag, which Fusion:JohnnyGuitar.GetQuestFailed reads.}

Bool Function SetObjectiveNthTarget(Quest akQuest, Int aiObjective, Int aiIndex, ObjectReference akTarget) Global
{JIP SetObjectiveNthTarget: the aiIndex-th target of the objective points at akTarget (None clears it). Fallout 4 objective targets are aliases, so this fills the target's reference alias. False when the quest has no such target.}
	Int aliasID = GetObjectiveTargetAlias(akQuest, aiObjective, aiIndex)
	If aliasID < 0
		Return False
	EndIf
	ReferenceAlias target = akQuest.GetAlias(aliasID) as ReferenceAlias
	If !target
		Return False
	EndIf
	If akTarget
		target.ForceRefTo(akTarget)
	Else
		target.Clear()
	EndIf
	Return True
EndFunction

Bool Function FailQuest(Quest akQuest) Global
{JIP FailQuest: sets the quest's Failed flag and fails its objectives.}
	If !MarkQuestFailed(akQuest)
		Return False
	EndIf
	akQuest.FailAllObjectives()
	Return True
EndFunction

Bool Function SetReferenceFlag(ObjectReference akRef, Int aiFlag, Int aiValue) Native Global
{JIP SetReferenceFlag (SetRefFlag): sets or clears the bits of aiFlag in the reference's form flags. Both games keep the form flags in one 32-bit word; a bit means what FNV's did only where Fallout 4 agrees (0x400 persistent, 0x800 initially disabled).}

Bool Function SetRefName(ObjectReference akRef, String asName = "") Native Global
{JIP SetRefName: gives the reference its own display name (empty restores the base name). False when the reference has no extra data list yet.}

Int Function GetEnableChildren(ObjectReference akRef) Native Global
{JIP GetEnableChildren: array of the loaded references whose enable-state parent is akRef, or 0.}

Bool Function MoveToCell(ObjectReference akRef, Form akCellOrWorld, Float afX, Float afY, Float afZ) Global
{JIP MoveToCell: moves akRef into the interior cell or worldspace at the position. Goes through Fusion:Geck.SpaceAnchor.}
	If !akRef || !akCellOrWorld
		Return False
	EndIf
	ObjectReference anchor = Fusion:Geck.SpaceAnchor(akCellOrWorld)
	If !anchor
		Return False
	EndIf
	akRef.MoveTo(anchor)
	akRef.SetPosition(afX, afY, afZ)
	Return True
EndFunction

ObjectReference Function PlaceAtCell(Form akBase, Int aiCount, Form akCellOrWorld, Float afX, Float afY, Float afZ) Global
{JIP PlaceAtCell: places aiCount of akBase in the interior cell or worldspace at the position; the last reference placed, or None.}
	If !akBase || !akCellOrWorld
		Return None
	EndIf
	ObjectReference anchor = Fusion:Geck.SpaceAnchor(akCellOrWorld)
	If !anchor
		Return None
	EndIf
	ObjectReference placed = anchor.PlaceAtMe(akBase, aiCount)
	If placed
		placed.SetPosition(afX, afY, afZ)
	EndIf
	Return placed
EndFunction

Bool Function ToggleObjectCollision(ObjectReference akRef, Int aiState) Native Global
{JIP ToggleObjectCollision (TOC): collision on (1) or off (0) for the reference's loaded 3D and everything under it.}

Float Function GetObjectVelocity(ObjectReference akRef, String asAxis = "") Native Global
{JIP GetObjectVelocity: the speed of the reference's body, or its "X", "Y" or "Z" component.}

Bool Function SynchronizePosition(ObjectReference akSubject = None, ObjectReference akTarget = None, Int aiFlags = 0, Float afOffset = 0.0, String asNode = "") Native Global
{JIP SynchronizePosition (SyncPos): every frame akSubject (the player when None) is put at akTarget's NIF node asNode (its origin when empty) plus afOffset up; no target stops it. aiFlags is not used.}

Float[] Function GetRayCastPos(ObjectReference akRef, Float afRotZ = 0.0, Int aiLayer = 6, String asNode = "", Float afMaxRange = 0.0) Native Global
{JIP GetRayCastPos: x, y, z where a ray from the reference (or its NIF node asNode) along its forward axis, turned afRotZ degrees about Z, first hits geometry (afMaxRange 0: 50000), or empty. JIP writes the position into three script variables and returns whether it hit; aiLayer is an FNV havok layer.}

Int Function GetRayCastMaterial(ObjectReference akRef, Int aiLayer = 6, String asNode = "") Native Global
{JIP GetRayCastMaterial: 1 when the ray (see GetRayCastPos) hits something, else 0; Fallout 4 materials are forms, not FNV's small ids.}

Int Function GetReticlePos(Int aiLayer = 0, Float afMaxRange = 0.0) Native Global
{JIP GetReticlePos: array of x, y, z where the crosshair ray first hits (afMaxRange 0: 50000), or 0.}

Float Function GetReticleRange(Int aiLayer = 0, Float afMaxRange = 0.0, Int aiFlags = 0) Native Global
{JIP GetReticleRange: the distance from the camera to where the crosshair ray hits, or -1. aiFlags is not used.}

Float Function GetTerrainHeight(Float afX, Float afY) Native Global
{JIP GetTerrainHeight: the height of the ground at x, y in the player's loaded cells, 0 where none is loaded.}

ObjectReference Function GetProjectileRefSource(ObjectReference akProjectile) Native Global
{JIP GetProjectileRefSource: the reference that fired the projectile.}

Bool Function SetProjectileRefSource(ObjectReference akProjectile, ObjectReference akSource = None) Native Global

Form Function GetProjectileRefWeapon(ObjectReference akProjectile) Native Global
{JIP GetProjectileRefWeapon: the weapon the projectile was fired from.}

Bool Function SetProjectileRefWeapon(ObjectReference akProjectile, Form akWeapon) Native Global
{The weapon's own modifications are not carried over: the projectile keeps the base weapon.}

ObjectReference Function GetProjectileRefImpactRef(ObjectReference akProjectile) Native Global
{JIP GetProjectileRefImpactRef: what the projectile's first impact hit.}

Bool Function SetDetonationTimer(ObjectReference akProjectile, Float afSeconds) Native Global
{JIP SetDetonationTimer: seconds until the projectile explodes; 0 or less explodes it at once. Fallout 4 reads 0 as no timer, so the timer is set to a millisecond.}

Int Function GetPCDetectionState() Native Global
{JIP GetPCDetectionState: 0 hidden, 1 caution, 2 detected, 3 danger. Danger is the player in combat; otherwise the highest detection level against the player, detected when an actor with line of sight has any, caution when not.}

Bool Function SetGameDifficulty(Int aiDifficulty) Native Global
{JIP SetGameDifficulty: 0 very easy to 4 very hard, Fallout 4's own levels.}

Float Function GetGlobalTimeMultiplier() Native Global
{JIP GetGlobalTimeMultiplier (GGTM): the engine's current time multiplier.}

Bool Function SetContainerRespawns(Int aiState, Form akContainer = None) Native Global
{JIP SetContainerRespawns: the container's Respawns flag. akContainer is the CONT or a reference to one (the converter passes the calling reference); the flag belongs to the base, so every reference to it follows.}

Int Function GetNoteRead(Form akNote) Native Global
{JIP GetNoteRead: 1 when the holotape or note has been read.}

Int Function GetDebugModeState(Int aiMode) Native Global
{JIP GetDebugModeState: mode 0 is god mode; the other FNV debug toggles read 0.}

Bool Function RefHasMapMarker(ObjectReference akRef) Native Global
{JIP RefHasMapMarker: true when the reference carries a map marker.}

Bool Function SetMapMarkerName(ObjectReference akRef, String asName) Native Global
{JIP SetMapMarkerName: the marker's own name replaces its location name.}

Int Function GetPCMovedCell() Native Global
{JIP GetPCMovedCell: 1 when the player is in a different cell than at the previous call (the first call reads 0).}


Function MarkActivatorAshPile(Form akActivator) Global
{JIP MarkActivatorAshPile: Fallout 4 has no ash-pile objects to mark; does nothing.}
EndFunction

Int Function GetHasContact(ObjectReference akSelf, Form akTarget) Native Global
{JIP GetHasContact: 1 when the actor's character controller touches akTarget (a reference, or a form list of references). Actors only: Fallout 4 keeps no contact list on a plain rigid body.}

Int Function GetContactRefs(ObjectReference akSelf) Native Global
{JIP GetContactRefs: array of the references the actor's character controller touches (the ground included), or 0. Actors only.}

Int Function IsAnimPlayingEx(ObjectReference akSelf, Int aiCategory, Int aiSubType = 0, Int aiFlags = 0, Int aiPOV = 0) Native Global
{JIP IsAnimPlayingEx: category 2 (movement) only, read from the actor's state since Fallout 4 has no FNV animation groups: sub type 1 forward, 2 back, 3 left, 4 right (dominant direction of the horizontal velocity against the heading), 5 jump (in the air); flag 1 running or sprinting. Dodge (flag 2), turn (flag 4) and the other categories read 0; aiPOV is not needed.}

Int Function ToggleCameraCollision(Int aiEnable = -1) Native Global
{JIP ToggleCameraCollision: 0 lets the third-person camera pass through geometry (ThirdPersonState::HandleCameraCollision is skipped), 1 restores it, -1 only reads. Returns the state before the call. Not saved, as in JIP.}

Int Function ToggleNoMovementCombat(Int aiEnable = -1) Native Global
{JIP ToggleNoMovementCombat: JIP makes FNV's "player movement disabled" test read false for combat; Fallout 4 combat never reads the player's movement controls, so only the state is kept. Returns the state before the call; -1 only reads.}

Bool Function SetPackageFlag(Form akPackage, Int aiFlag, Int aiValue) Native Global
{JIP SetPackageFlag: sets or clears FNV package flag bit aiFlag on the package. Bits that mean the same in Fallout 4 are set as is; the rest (26 Continue During Combat among them) have no Fallout 4 flag and fail.}

Int Function GetPCFastTravelled(Form akCaller) Native Global
{JIP GetPCFastTravelled: 1 once after each player fast travel since akCaller (the calling quest or reference; the converter passes it) last asked. A caller's first call registers it and reads 0; loading a game forgets every caller.}
; Fallout: New Vegas systems in Fallout 4 (FNV-gap commands). Values Fallout 4 draws elsewhere (load screens,
; map markers, NPC karma) are kept in Fusion:Store mod "FNVFormData" (owner = the form, saved in the co-save)
; and exported to the mods that draw them (src/LaneD.h).
; =========================================================================================================

Bool Function SetLoadScreenTexture(Form akLoadScreen, String asTexture) Global
{The texture (a path under Data\Textures, as FNV's) shown for this load screen. Converted FNV load screens have no
model; FusionHUD draws the texture as the backdrop (FusionPapyrus_GetLoadScreenTexture).}
    Return akLoadScreen && Fusion:Store.SetString("FNVFormData", akLoadScreen, "LoadScreenTexture", asTexture)
EndFunction

Bool Function ToggleHardcoreTracking(Int aiEnable) Global
{FNV Hardcore is Fallout 4's Survival: 0 stops the hunger, thirst and sleep needs (Survival's HC_Rule_SustenanceEffects
and HC_Rule_SleepEffects off), 1 turns them back on as they were. Saved, like JIP's flag.}
    GlobalVariable sustenance = Game.GetFormFromFile(0x000854, "Fallout4.esm") as GlobalVariable
    GlobalVariable sleep = Game.GetFormFromFile(0x000812, "Fallout4.esm") as GlobalVariable
    If !sustenance || !sleep
        Return False
    EndIf
    Bool paused = Fusion:Store.HasKey("FNVFormData", None, "HardcoreTrackingOff")
    If aiEnable == 0 && !paused
        Fusion:Store.SetInt("FNVFormData", None, "HardcoreTrackingOff", (sustenance.GetValue() as Int) + 2 * (sleep.GetValue() as Int))
        sustenance.SetValue(0.0)
        sleep.SetValue(0.0)
    ElseIf aiEnable != 0 && paused
        Int was = Fusion:Store.GetInt("FNVFormData", None, "HardcoreTrackingOff")
        sustenance.SetValue((was % 2) as Float)
        sleep.SetValue((was / 2) as Float)
        Fusion:Store.Remove("FNVFormData", None, "HardcoreTrackingOff")
    EndIf
    Return True
EndFunction

Bool Function SetMapMarkerRep(ObjectReference akMarker, Form akReputation) Global
{The reputation the map shows for this marker (the converted REPU's fame ActorValue); read by the map
(FusionPapyrus_GetMapMarkerReputation).}
    Return akMarker && Fusion:Store.SetForm("FNVFormData", akMarker, "MapMarkerRep", akReputation)
EndFunction

Bool Function SetBaseKarma(Int aiKarma, ActorBase akBase = None) Global
{The NPC's FNV karma (-1000 very evil .. 1000 very good), which decides the karma for killing it
(Fusion Framework's reputation module reads FusionPapyrus_GetBaseKarma).}
    Return akBase && Fusion:Store.SetInt("FNVFormData", akBase, "BaseKarma", aiKarma)
EndFunction

Int Function SaveHotkeys() Native Global
{The player's favorites (Fallout 4's 12 quickkeys stand for FNV's 8 hotkeys): an Array of 12 [item, health, 0]
entries (0 for an empty slot). Also kept for RestoreHotkeys() without an array.}

Bool Function RestoreHotkeys(Int aiArray = 0) Native Global
{Favorites back as SaveHotkeys returned them (aiArray), or as the last SaveHotkeys left them (0).}

Bool Function ToggleCreatureModel(String asModel, Int aiEnable, ActorBase akBase = None) Native Global
{Adds (1) or removes (0) a body part (an FNV NIFZ model, by file name) of the creature: Fallout 4 draws each converted
part as an armor addon of the creature's skin, so the addon goes on or off the skin and loaded creatures redraw.}

Bool Function CreatureHasModel(String asModel, ActorBase akBase = None) Native Global
{Whether the creature currently has the body part (FNV NIFZ model, by file name).}

Bool Function ToggleVanityWheel(Int aiEnable = -1) Native Global
{0 disables the mouse-wheel third-person zoom (Fallout 4's POV-switch user event), 1 enables it; returns whether it
was enabled. -1 only reads.}

Bool Function ToggleTeammateKillable(Actor akActor, Int aiSet = -1) Native Global
{1 lets the teammate die (its essential and protected flags off), 0 restores them; returns the previous state.
-1 only reads.}

Int Function ToggleNoGunWobble(Actor akActor, Int aiEnable = -1) Native Global
{1 makes the actor fire straight along its aim (no random fire cone), 0 restores the cone; returns the previous state.
-1 only reads. Like JIP, the flag lives in the loaded game only: a loaded save starts without it.}

Bool Function SetScriptDisabled(String asScript, Bool abDisable) Native Global
{Disables every instance of the script (the converted FNV script's name): its objects are unbound, so no event
reaches them; False binds them again.}

Int Function GetOptionalPatch(String asPatch) Global
{JIP LN's optional engine patches are FNV executable fixes; Fallout 4 needs none, so this reports what
SetOptionalPatch last set.}
    Return Fusion:Store.GetInt("FNVFormData", None, "OptionalPatch." + asPatch)
EndFunction

Function SetOptionalPatch(String asPatch, Int aiEnable) Global
    Fusion:Store.SetInt("FNVFormData", None, "OptionalPatch." + asPatch, (aiEnable != 0) as Int)
EndFunction

Int Function GetIsLAA() Global
{Fallout 4 is 64-bit: the whole address space, JIP's 2 (large-address aware with memory above 2 GB in use).}
    Return 2
EndFunction

Int Function GetSelfModIndex(String asPlugin = "") Global
{Load-order index of the calling script's plugin; Papyrus scripts are not tied to a plugin, so the converter passes
the script's plugin name.}
    Return Fusion:NVSE.GetModIndex(asPlugin)
EndFunction

Function DisableNavMeshAlt(Form akNavMesh) Global
{Keeps actors off the navmesh: Fusion:Geck.DisableNavMesh (its portal edges cut, redone on cell loads, saved).}
    Fusion:Geck.DisableNavMesh(akNavMesh)
EndFunction

Function EnableNavMeshAlt(Form akNavMesh) Global
    Fusion:Geck.EnableNavMesh(akNavMesh)
EndFunction
; Render, sound, weather, light and image space (src/JIPRender.cpp). Runtime only, as in JIP: nothing is saved.
; FNV trait numbers are mapped to Fallout 4 fields; the mapping tables are in src/JIPRenderPure.h.
; =========================================================================================================

Function SetSoundTraitNumeric(Sound akSound, Int aiTrait, Float afValue) Native Global
{2 frequency % (-100..100) and 3 static attenuation dB set the standard descriptor and every playing instance; 12 priority. 0/1 attenuation distances, 4/5 hours, 6-11 curve/reverb: Fallout 4 takes them from shared output models and conditions, not changed.}
Bool Function IsSoundPlaying(Sound akSound, ObjectReference akRef = None) Native Global
{Whether an instance of the sound is playing, on akRef's 3D when given. Instances are tracked from FusionPapyrus load on (every Sound.Play).}
String Function GetSoundSourceFile(Sound akSound) Native Global
{The first sound file. Fallout 4 keeps files as hashed resource IDs: a path set by SetSoundSourceFile comes back as given, any other as a "#res:" token that SetSoundSourceFile accepts.}
Function SetSoundSourceFile(Sound akSound, String asPath) Native Global
{Replaces the sound's files with one. An FNV path (relative to Data\Sound) resolves to the converted file under Data\Sound\fnv\.}
Int Function GetGameVolume(Int aiIndex) Native Global
{Volume 0-100 of 0 master, 1 footsteps (AudioCategoryFSTplayer), 2 voice, 3 effects, 4 music, 5 radio: the Fallout 4 sound category's volume.}
Function SetGameVolume(Int aiIndex, Int aiLevel = -1) Native Global
{Sets a GetGameVolume slot 0-100; a negative level restores the volume it had before the first change.}
Function SetMusicState(Int aiState) Native Global
{The current music: 0 finishes it (the next queued music plays), 1 pauses, 2 resumes.}
Sound Function GetWeaponSound(Weapon akWeapon, Int aiSlot) Native Global
{0/1 shoot 3D/distant -> attack, 2 shoot 2D, 3 shoot 3D looping, 4 no ammo / swing -> attack fail, 6 idle, 7 equip, 8 unequip, 12 pickup, 13 putdown; 5 block and 9-11 mod sounds have no Fallout 4 field (None).}
Function SetGrassTraitNumeric(Form akGrass, Int aiTrait, Float afValue) Native Global
{0 density, 1/2 min/max slope, 3 units from water, 4 water type, 5 position, 6 height, 7 color range, 8 wave period, 9 flags: Fallout 4's GRAS data has the same fields. Loaded grass takes it when it reloads.}
Function SetLightTraitNumeric(Light akLight, Int aiTrait, Float afValue) Native Global
{0 radius, 1-3 red/green/blue, 4 falloff exponent, 5 FOV, 6 fade. Lights AttachLight made from the form are rebuilt at once; placed lights take it when they load.}
Bool Function AttachLight(ObjectReference akSelf, String asNode, Light akLight, Float afX = 0.0, Float afY = 0.0, Float afZ = 0.0) Native Global
{Lights akLight at the named node of the reference's loaded 3D, offset in the node's space. Gone when the 3D unloads.}
Function RemoveLight(ObjectReference akSelf, String asNode) Native Global
{Removes one light AttachLight put on the node.}
Function SetMoonTexture(Int aiIndex, String asPath) Native Global
{Masser's texture for phase 0 full, 1-3 waning, 4 new, 5-7 waxing (Fallout 4 uses the same eight). FNV paths resolve under Data\Textures\fnv\.}
Function SetWeatherTransitionTimeOverride(Int aiSeconds = 0) Native Global
{Every weather transition takes aiSeconds of real time (fWeatherTransMin/Max at the current timescale); 0 restores them.}
Float Function GetWeatherTraitNumeric(Weather akWeather, Int aiTrait) Native Global
{0-3 cloud layer X speed, 4 wind speed, 5 transition delta, 6-12 sun glare/damage, precipitation and thunder fades, thunder frequency, 13 classification (1/2/4/8), 14 lightning color RRRGGGBBB, 15-20 fog near/far/power.}
Function SetWindDirection(Float afDegrees) Native Global
{Sets the sky's wind direction until the weather's own direction changes.}
Function TriggerLightningFX() Native Global
{A full lightning flash, when the current weather is rainy.}
Function RefreshCurrentClimate() Native Global
{Reloads the night sky, sun and moons from the current climate on the next sky update.}
Function ResetClouds() Global
{Fallout 4 keeps no accumulated cloud-layer translation (the sky shader scrolls clouds from the game timer), so there is nothing to reset.}
EndFunction
Float Function GetImageSpaceModTrait(ImageSpaceModifier akModifier, Int aiTrait) Native Global
{0 duration, 1/2 radial blur center, 45 blur, 46 double vision, 55-63 radial blur strength/ramp up/start, DoF strength/distance/range, radial blur ramp down/down start, motion blur, 64-67 flags. A keyframed value reads as its peak. FNV's HDR/cinematic pairs (3-44) and colors (47-54) are not mapped (0).}
Function SetImageSpaceModTrait(ImageSpaceModifier akModifier, Int aiTrait, Float afValue) Native Global
{Same traits; a keyframed value is scaled to the new peak, so a value read with GetImageSpaceModTrait restores it.}
Function SetMaterialPropertyValue(ObjectReference akSelf, String asBlock, Int aiTrait, Float afValue) Native Global
{On the named shape ("*" = all): 0-2 specular RGB, 3-5 emissive RGB, 6 glossiness (smoothness = value / 100), 7 alpha, 8 emissive multiplier. Specular and glossiness give the shape its own material copy.}
Bool Function ToggleHitEffects(Int aiEnable = -1) Native Global
{0 turns off the player's get-hit image space, 1 turns it on; returns whether it is on. The explosion-in-face image space and screen shake JIP also gates are not covered.}
Function UpdatePlayer3D() Native Global
{Rebuilds the player's 3D (Actor::Reset3D).}
Function SetNthEffectTraitNumeric(Form akMagicItem, Int aiIndex, Int aiTrait, Float afValue) Native Global
{Effect aiIndex of a spell, enchantment or potion: 0 magnitude, 1 area, 2 duration (3 range is read-only, as in JIP). Active effects keep the values they started with.}
; UI: FNV menu tiles through Fusion HUD's FNV menu bridge (Fusion:NVSE.SetUIFloat). Without Fusion HUD these return
; False and show nothing.
; =========================================================================================================

Bool Function IsComponentLoaded(String asPath) Native Global
{True when the tile path ("HUDMainMenu\TFSSTimer") is loaded.}
Bool Function InjectUIXML(String asMenu, String asFile) Native Global
{Adds an XML file's tiles to a menu (Data-relative path, "data\" prefix allowed). HUDMainMenu tiles draw over the HUD.}
Bool Function SetFontFile(Int aiFont, String asFile) Native Global
{Font aiFont draws at the size in the .fnt file's name (RobotoCondensed_18.fnt -> 18); FNV bitmap fonts are not loaded.}
Bool Function ShowTextInputMenu(String asUdfScript, Float afWidth, Float afHeight, String asTitle = "") Native Global
{JIP's text-input menu (Data\NVSE\plugins\textinput\texteditmenu.xml). asUdfScript is the converted UDF's script; on
OK its Call(String) runs with the text. Escape closes it without a call.}
Function ShowLevelUpMenuEx(Int aiSkillPoints) Native Global
{Opens Fusion HUD's FNV level-up menu (Legends of the Wasteland skills) after granting aiSkillPoints
to Legends (no-op without a Legends that exports the grant call).}
Bool Function ClickMenuTile(String asPath) Native Global
{Clicks a tile. FNV's vertical scroll bars (a tile including scrollbar_vert.xml) move by their up/down arrows
(scrollbar_vert_up / _down) and page areas (scrollbar_vert_page_up / _down); other tiles have no click behavior.}
Bool Function UnloadUIComponent(String asPath) Native Global
{Removes a tile ("ComputersMenu\Window\Post3") and its children.}
Bool Function AddTileFromTemplate(String asArgs) Native Global
{JIP's "parent path|template name|new tile name" (the converter's format string): adds a copy of a <template> from
the menu's injected XML under the parent tile, renamed when a name is given.}
ObjectReference Function GetMenuTargetRef(Int aiMenuID) Native Global
{The reference an open menu works on: 1053 the barter vendor, 1008 the container; None otherwise.}
Function RefreshItemsList() Native Global
{Rebuilds the open container or barter menu's item lists (after a script changed what either side holds).}
; FNVX lane F: The Frontier's JIP commands (src/JIPLaneF.cpp)
; =========================================================================================================

Bool Function IsButtonPressed(Int aiButton) Native Global
{True while any button of the XInput mask aiButton (0x1000 A, 0x2000 B, 0x4000 X, 0x8000 Y, 0x100 LB, 0x200 RB,
0x10 Start, 0x20 Back, 1/2/4/8 d-pad) is held on the first connected pad.}

Int Function StopSound(Sound akSound, ObjectReference akRef = None) Native Global
{Stops every playing instance of akSound (Sound.Play, PlaySound3D and engine plays alike); returns how many. akRef is
not checked: Fallout 4 does not keep which reference a sound instance follows.}

Function DismemberLimb(Actor akActor, Int aiLimb, Bool abExplode = False) Global
{FNV body part (0 torso, 1 head, 2 head 2, 3/4 left arm, 5/6 right arm, 7-9 left leg, 10-12 right leg, 13 brain) as
Actor.Dismember on the same Fallout 4 body part; abExplode explodes it. Fallout 4 dismembers dead actors only.}
    String[] parts = new String[14]
    parts[0] = "Torso"
    parts[1] = "Head1"
    parts[2] = "Head2"
    parts[3] = "LeftArm1"
    parts[4] = "LeftArm2"
    parts[5] = "RightArm1"
    parts[6] = "RightArm2"
    parts[7] = "LeftLeg1"
    parts[8] = "LeftLeg2"
    parts[9] = "LeftLeg3"
    parts[10] = "RightLeg1"
    parts[11] = "RightLeg2"
    parts[12] = "RightLeg3"
    parts[13] = "Brain"
    If akActor && aiLimb >= 0 && aiLimb < parts.Length
        akActor.Dismember(parts[aiLimb], abExplode, True, False)
    EndIf
EndFunction

Int Function GetLinkedChildren(ObjectReference akRef) Global
{array_var of the references whose linked reference (any keyword) is akRef (ObjectReference.GetRefsLinkedToMe).}
    Int result = Fusion:NVSE.ar_Construct("array")
    If akRef
        ObjectReference[] children = akRef.GetRefsLinkedToMe(None, None)
        Int i = 0
        While i < children.Length
            Fusion:NVSE.ar_Append(result, children[i])
            i += 1
        EndWhile
    EndIf
    Return result
EndFunction

Int Function GetTeammates() Native Global
{array_var of the loaded living actors that are the player's teammates.}

Form Function GetEquippedEx(Actor akActor, FormList akList) Global
{The first form of akList akActor has equipped, or None.}
    If akActor && akList
        Int i = 0
        Int count = akList.GetSize()
        While i < count
            Form item = akList.GetAt(i)
            If item && akActor.IsEquipped(item)
                Return item
            EndIf
            i += 1
        EndWhile
    EndIf
    Return None
EndFunction

Int Function GetEquippedItemsAsBitMask(Actor akActor) Global
{FNV biped-slot mask of what akActor has equipped: 4 upper body (Fallout 4 slot 33), 8 left hand (34), 16 right hand (35), 32 weapon. shortcut: head, hair and accessory bits stay 0; add them with the converter's slot map when a script reads them.}
    Int mask = 0
    If akActor
        If Fusion:Skyrim.GetEquippedArmorInSlot(akActor, 33)
            mask += 4
        EndIf
        If Fusion:Skyrim.GetEquippedArmorInSlot(akActor, 34)
            mask += 8
        EndIf
        If Fusion:Skyrim.GetEquippedArmorInSlot(akActor, 35)
            mask += 16
        EndIf
        If akActor.GetEquippedWeapon()
            mask += 32
        EndIf
    EndIf
    Return mask
EndFunction

Function PushActorAwayAlt(Actor akActor, Float afForce, Float afPosX = 0.0, Float afPosY = 0.0, Float afPosZ = 0.0, Int aiFlags = 0) Global
{Ragdolls akActor away from the point (afPosX, afPosY, afPosZ) relative to its position (a negative force pulls it
toward the point), through ObjectReference.PushActorAway from a temporary marker there. aiFlags is not used.}
    If !akActor
        Return
    EndIf
    ObjectReference origin = akActor.PlaceAtMe(Game.GetForm(0x0000003B), 1, False, True, False)
    If origin
        origin.MoveTo(akActor, afPosX, afPosY, afPosZ, False)
        origin.PushActorAway(akActor, afForce)
        origin.Delete()
    EndIf
EndFunction

Function ModLogPrint(Int aiIndent, String asText) Global
{Writes asText, indented by aiIndent tabs, to the user log ModLog (Logs/Script/User/ModLog.0.log); JIP writes one
file per mod, Papyrus does not know the calling mod. The converter formats the text (Fusion:NVSE.sv_Construct).}
    Debug.OpenUserLog("ModLog")
    String pad = ""
    Int i = 0
    While i < aiIndent
        pad += "\t"
        i += 1
    EndWhile
    Debug.TraceUser("ModLog", pad + asText)
EndFunction

; =========================================================================================================
; Reference map markers: Fusion HUD draws each reference in the set on the Pip-Boy world map at its live position
; (FusionPapyrus_GetRefMapMarkers). The set is saved.
; =========================================================================================================

Bool Function AddRefMapMarker(ObjectReference akRef) Native Global
{Shows akRef on the Pip-Boy world map as a marker that follows it (Fusion HUD draws it). Saved, unlike JIP's.}
Bool Function RemoveRefMapMarker(ObjectReference akRef) Native Global
{Removes akRef's marker added by AddRefMapMarker; False when it had none.}

; =========================================================================================================
; Radio (FNVX lane radio): a converted FNV radio is an FO4 radio activator (IsARadio + RADR); a converted station
; is a talking activator whose RADR holds the channel its transmitter broadcasts on.
; =========================================================================================================

Function SetActivatorRadioStation(Form akStation, Form akActivator = None) Native Global
{Tunes radio activator akActivator (a base, or a reference for its base; the converter passes the calling reference) to
talking activator akStation: its loaded references retune at once, later ones load tuned, and the edit is saved.
Nothing happens when akActivator is not a radio or akStation is not a converted station.}
Form Function GetActivatorRadioStation(Form akActivator = None) Native Global
{The station (talking activator) radio activator akActivator is tuned to; None when it is not a radio or no station
broadcasts on its channel.}
; =========================================================================================================
; Armor models, effects, actors and forms (FNVX lane T, src/JIPTitans.cpp; the sound, material and effect
; readers sit beside their setters in src/JIPRender.cpp). FNV mesh paths resolve to Meshes\fnv\<path> first,
; then to the path as given. FNV record values Fallout 4 has no field for come from the converter's catalog
; Data\F4SE\Plugins\FusionPapyrus\FNVFormData\<plugin>.json (src/TitansPure.h).
; =========================================================================================================

Function SetBipedModelPathAlt(Form akArmor, Int aiPath, String asPath) Native Global
{0/1 male/female biped model: the armor's own addon (the one covering most of its slots) and its <stem>_1stPerson.nif first-person model when it has one; 2/3 male/female ground model. Actors wearing it rebuild their 3D. Saved (Fusion:Store FNVFormData) and redone after each load.}
Function SetBipedModelList(Form akArmor, FormList akList) Native Global
{FNV's biped model list is the armor's extra addons: every addon but the armor's own becomes the list's addons (None: none). Saved and redone after each load.}
Float Function GetSoundTraitNumeric(Sound akSound, Int aiTrait) Native Global
{2 frequency %, 3 static attenuation dB, 12 priority (as SetSoundTraitNumeric); 0/1 min/max attenuation distance = the output model's fade-out start/end in units. Other traits 0.}
Function SetSoundFlag(Sound akSound, Int aiFlag, Int aiValue) Native Global
{FNV flag 4 loop / 9 envelope fast / 10 envelope slow set the looping type; 5 menu / 6 2D take SOMUIDefault (cleared: the sound's own output model). Other FNV flags (0-3, 7 360 LFE, 8, 11-13) have no per-sound Fallout 4 field (the output model, shared, decides them).}
Float Function GetMaterialPropertyValue(ObjectReference akSelf, String asBlock, Int aiTrait) Native Global
{The value SetMaterialPropertyValue sets (same traits; glossiness = smoothness x 100) on the named shape, the first shape for "*".}
Float Function GetNthEffectTraitNumeric(Form akMagicItem, Int aiIndex, Int aiTrait) Native Global
{0 magnitude, 1 area, 2 duration, 3 range (0 self, 1 touch, 2 target, from the item's delivery).}
Int Function GetNumEffects(Form akMagicItem) Native Global
Form Function GetNthEffectBase(Form akMagicItem, Int aiIndex) Native Global
{The effect's base effect (MagicEffect).}
Function SetObjectEffect(Form akItem, Form akEnchantment = None) Native Global
{The armor or weapon's object effect (enchantment); equipped items apply it when next equipped. Runtime only.}
Function SetActorGravityMult(Actor akSelf, Float afMult) Native Global
{The character controller's gravity scale (1 = normal) until its controller is rebuilt.}
Float Function GetFallTimeElapsed(Actor akSelf) Native Global
{Seconds akSelf has been falling (the character controller's fall time).}
Bool Function IsIdlePlayingEx(Actor akSelf, Form akIdle) Native Global
{Whether akIdle is the idle akSelf is playing.}
String Function GetIdleAnimPath(Form akIdle) Native Global
{The idle's animation file (Fallout 4 idles mostly play behavior events and have none: "").}
Function RefreshAnimData(Actor akSelf) Native Global
{Rebuilds akSelf's animation graph state from its current equipment and stance (BGSAnimationSystemUtils::InitializeActorInstant, the per-actor part of ReloadAnimationGraphs).}
Int Function GetActorProcessingLevel(Actor akSelf) Native Global
{0 high, 1 middle high, 2 middle low, 3 low; -1 without an AI process.}
Int Function GetGroundMaterial(Actor akSelf) Native Global
{FNV material type of the surface akSelf stands on (0 stone, 1 cloth, 2 dirt, 3 glass, 4 grass, 5 metal, 6 organic, 7 skin, 8 water, 9 wood, 10-12 heavy stone/metal/wood, 13 chain, 14 snow, 16 hollow metal, 17 sheet metal, 18 sand, 19 broken concrete), from the Fallout 4 material type's name; -1 in the air.}
Int Function GetCreatureType(Form akActor) Native Global
{FNV creature type (0 animal, 1 mutated animal, 2 mutated insect, 3 abomination, 4 super mutant, 5 feral ghoul, 6 robot, 7 giant), -1 for people: the catalog's CreatureType, else from the actor-type keywords of the base and its race.}
String Function GetFormDescription(Form akForm) Native Global
{The form's description text (a set one when SetFormDescription changed it).}
Function SetFormDescription(Form akForm, String asText) Native Global
{Every reader of the description (Message.Show included) gets asText until the game exits, as JIP: not saved.}
Function SetDelayElapsed(Quest akQuest, Float afSeconds) Native Global
{afSeconds of the quest's script delay have passed: its converted GameMode timer (timer 0) restarts with the rest of the delay (Fusion:Geck.GetQuestDelay, else the quest's own delay, else 5).}
Function SetBaseForm(ObjectReference akSelf, Form akBase) Native Global
{Replaces the reference's base object and reloads its 3D (not actors). Saved and redone after each load.}
Function SetNthPerkEntryValue1(Perk akPerk, Int aiIndex, Float afValue) Native Global
{Value 1 of entry aiIndex, when it is an entry point with one or two values.}
Function SetArmorAudioTemplate(Form akArmor, Form akTemplate = None) Native Global
{FNV armor sounds play as Fallout 4 armor-addon footstep sets: the armor's addons take the template armor's footstep set (None: none).}
Function SetPickupSound(Form akForm, Form akSound) Native Global
Function SetPutdownSound(Form akForm, Form akSound) Native Global
Int Function GetFormRefs(Form akBase, Int aiCellOnly = 0) Native Global
{Array of the references of akBase in memory (loaded cells and persistent references); aiCellOnly nonzero keeps those in the player's cell. 0 when none.}
Int Function GetExplosionFlag(Form akExplosion, Int aiFlag) Native Global
{Flags 1-8 are the FNV/Fallout 4 EXPL flags (9/10 Fallout 4's own); 31 is the camera shake (1 = the explosion shakes the camera, the default).}
Function SetExplosionFlag(Form akExplosion, Int aiFlag, Int aiValue) Native Global
{Same flags; flag 31 = 0 stops the explosion shaking the camera (Explosion::CheckInit3D's ShakeCamera skipped). Runtime only.}
Bool Function ToggleBipedSlotVisibility(Int aiSlot, Int aiVisible = -1) Native Global
{aiVisible 0 hides what loaded actors wear in FNV biped slot aiSlot (its converted Fallout 4 slot), 1 shows it; returns whether the slot is visible.}
Int Function GetBaseItems(Form akContainer) Native Global
{Array of the items in the base container (NPC or container, or a reference's base); 0 when empty.}
Int Function BaseGetItemCount(Form akItem, Form akContainer) Native Global
Function BaseRemoveItem(Form akItem, Int aiCount, Form akContainer) Native Global
{Removes up to aiCount of the item from the base container. Runtime only, as JIP.}
String Function GetWeaponModel(Form akWeapon, Int aiModFlags) Native Global
{The FNV world model for mod combination 0-7: SetWeaponModel's path, else the catalog's, else the weapon's model.}
Function SetWeaponModel(Form akWeapon, Int aiModFlags, String asPath) Native Global
{Combination 0 sets the weapon's world model (converted weapons draw one model for every combination; others are kept for GetWeaponModel). Loaded references and wielders rebuild their 3D. Session only.}
; Event handlers (src/JIPEvents.cpp): each runs the converted UDF script asUdf's Global Call(); a UDF that reads its
; calling reference (this) receives it as its B21This parameter. aiAddRemove 1 adds, 0 removes. Session only, as in JIP.
; =========================================================================================================

Int Function SetOnCriticalHitEventHandler(String asUdf, Int aiAddRemove, Form akTarget = None, Form akAttacker = None, Form akWeapon = None) Native Global
{Critical hits: called on the target with (attacker, weapon); the filters keep hits on/by/with those forms.}

Int Function SetOnDialogTopicEventHandler(String asUdf, Int aiAddRemove, Form akTopic = None) Native Global
{A line of akTopic (any topic when None) starts: called on the speaker with (topic).}

Int Function SetOnQuestStageEventHandler(String asUdf, Int aiAddRemove, Form akQuest = None, Int aiStage = 0) Native Global
{A stage of akQuest (any quest when None) is set: called with (quest, stage); aiStage 0 keeps every stage.}

Int Function SetOnFastTravelEventHandler(String asUdf, Int aiAddRemove) Native Global
{The player arrives from fast travel: called with (the destination map marker).}

Int Function SetOnLocationDiscoverEventHandler(String asUdf, Int aiAddRemove) Native Global
{The player discovers a map marker: called with (the map marker reference).}

Int Function SetOnNoteAddedEventHandler(String asUdf, Int aiAddRemove) Native Global
{The player gets a note (holotape): called with (the note).}

Int Function SetOnProjectileImpactEventHandler(String asUdf, Int aiAddRemove, Form akProjectile = None) Native Global
{A projectile of akProjectile (any when None) impacts: called on the projectile reference.}

Int Function SetGameMainLoopCallback(String asUdf, Int aiAddRemove, Int aiCallDelay = 1, Int aiModeFlag = 0) Native Global
{Calls asUdf every aiCallDelay frames while registered; aiModeFlag 0 in game mode only, 1 also in menus.}

ObjectReference Function GetHitAttacker(ObjectReference akRef) Native Global
{The reference that last hit akRef (inside its OnHit: the current hit), None when nothing has.}

Form Function GetHitWeapon(ObjectReference akRef) Native Global
{The weapon (or spell) of the last hit on akRef, None when nothing has.}

Int Function SetOnMenuOpenEventHandler(String asUdf, Int aiAddRemove, Int aiMenuID = 0) Native Global
{JIP SetOnMenuOpenEventHandler: runs the converted UDF (its menu code argument) when the Fallout 4 menu showing FNV menu aiMenuID opens (0: any). The Pip-Boy pages 1002, 1003 and 1023 are all PipboyMenu; codes with no Fallout 4 menu never fire.}

Int Function SetOnMenuCloseEventHandler(String asUdf, Int aiAddRemove, Int aiMenuID = 0) Native Global
{JIP SetOnMenuCloseEventHandler: as SetOnMenuOpenEventHandler, when the menu closes.}

Int Function SetOnControlDownEventHandler(String asUdf, Int aiAddRemove, Int aiControl) Native Global
{JIP SetOnControlDownEventHandler: runs the UDF (its control code argument) when the FNV control aiControl is pressed; the same handler as SetEventHandler "OnControlDown:<control>".}

Int Function SetOnKeyDownEventHandler(String asUdf, Int aiAddRemove, Int aiKey) Native Global
{JIP SetOnKeyDownEventHandler: runs the UDF (its key code argument) when the keyboard key or mouse button aiKey (DirectInput codes; 256+ mouse, 264/265 wheel up/down) is pressed, menus open or not.}

Int Function SetOnControlUpEventHandler(String asUdf, Int aiAddRemove, Int aiControl) Native Global
{JIP SetOnControlUpEventHandler: as SetOnControlDownEventHandler, when the FNV control aiControl is released; the same handler as SetEventHandler "OnControlUp:<control>".}

Int Function SetOnCrippledLimbEventHandler(String asUdf, Int aiAddRemove, Form akActor = None) Native Global
{JIP SetOnCrippledLimbEventHandler: runs the UDF (calling reference: the actor; argument: the FNV limb 0 head .. 5 right leg, 6 brain) when a limb condition of akActor (an actor or a FormList of actors; None: the player) reaches 0.}

Int Function SetOnPlayGroupEventHandler(String asUdf, Int aiAddRemove, Form akActor, String asGroup) Native Global
{JIP SetOnPlayGroupEventHandler: runs the UDF (calling reference: the actor) when akActor (an actor or a FormList of actors; None: any) starts FNV animation group asGroup. Equip, Unequip and the JumpStart / JumpLoop / JumpLand groups follow the Fallout 4 graph events weaponDraw, weaponSheathe, JumpUp, JumpFall and JumpDown; other groups return 0. The group argument reads 0.}
Int Function SetOnAnimActionEventHandler(String asUdf, Int aiAddRemove, Form akActor, Int aiAction) Native Global
{JIP SetOnAnimActionEventHandler: runs the UDF (calling reference: the actor; argument: aiAction) when akActor (an actor or a FormList of actors; None: any) starts FNV anim action aiAction, read from the Fallout 4 graph events that mark it: 0 equip (weaponDraw), 1 unequip (weaponSheathe), 2 attack (weaponFire, weaponSwing), 3 attack eject (EjectShellCasing), 5 attack throw (throwStartSlave, mineThrowStartSlave), 7 block (blockWinStart), 9 reload (reloadStateEnter); 13 (special idle) when AIProcess::SetupSpecialIdle starts one. Other actions (4, 6, 8 recoil, 10 stagger, 11 dodge, 12, 14-17) raise no Fallout 4 graph event at their start and return 0.}

; =========================================================================================================
; Another Millenia's leveled list command (FNVX lane AM, src/LaneAM.cpp).
; =========================================================================================================
Function LeveledListClear(Form akList) Global
{JIP LeveledListClear: removes every entry of the leveled item or actor list akList, its record entries and the script-added ones. Like JIP, the edit lasts until the game restarts.}
  If akList as LeveledItem
    (akList as LeveledItem).Revert()
  ElseIf akList as LeveledActor
    (akList as LeveledActor).Revert()
  EndIf
  LeveledListClearBase(akList)
EndFunction

Bool Function LeveledListClearBase(Form akList) Native Global
{Removes the record entries of a leveled item or actor list (Revert only drops script-added ones).}

Function SetActorVoiceType(ActorBase akBase, VoiceType akVoice) Native Global
{JIP SetActorVoiceType with a base: the base's voice type, for every actor of it.}

Function SetInteractionDisabled(Form akForm, Bool abDisabled) Native Global
{JIP SetInteractionDisabled with a form: a reference, or every reference of a base form, cannot be activated.}

Function SetWorldspaceClimate(WorldSpace akWorld, Form akClimate) Native Global
{JIP SetWorldspaceClimate: the worldspace's climate (a CLMT), until the game quits.}

Function SetWorldspaceImagespace(WorldSpace akWorld, Form akImageSpace) Native Global
{JIP SetWorldspaceImagespace: the worldspace's image space, until the game quits.}
