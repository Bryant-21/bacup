Scriptname Fusion:Geck Native Hidden
{Fallout 3 / New Vegas GECK functions for Fallout 4 (FusionPapyrus.dll, docs/GECK.md).
Every function keeps its GECK name, parameter order and return value. A reference function (Ref.X) becomes a global
here that takes the calling reference first. Most run Fallout 4's own implementation of the same script command,
which Fallout 4 keeps with the GECK parameters: Eval calls its condition function, Run compiles the line as the
console does. Functions marked Native need FusionPapyrus.dll; the rest are plain Papyrus.}

; ---------------------------------------------------------------------------------------------------------
; Fallout 4's own script commands
; ---------------------------------------------------------------------------------------------------------

Float Function Eval(ObjectReference akSubject, String asFunction, Form akParam1 = None, Form akParam2 = None) Native Global
{Fallout 4's condition function for a script command (GetCurrentAIPackage, IsInCriticalStage ...) on akSubject,
with form parameters; 0 when Fallout 4 has no such condition function.}

Float Function EvalInt(ObjectReference akSubject, String asFunction, Int aiParam1 = 0, Int aiParam2 = 0) Native Global
{Eval with integer parameters.}

Function Run(ObjectReference akSelf, String asLine) Native Global
{Runs one line through Fallout 4's script compiler, as the console does, with akSelf as the calling reference (None
for a command that takes none). Forms go in by Arg.}

String Function Arg(Form akForm) Native Global
{A form's ID as the script compiler reads it ("0001A4D7"); "0" for None.}

Function EssentialDeathReload(String asMessage) Native Global
{Run with the message quoted.}

; ---------------------------------------------------------------------------------------------------------
; Challenges and chargen (state Fallout 4 does not keep; co-save)
; ---------------------------------------------------------------------------------------------------------

Function IncrementScriptedChallenge(String asChallenge, Int aiAmount = 1) Native Global
{Challenges are kept by the source CHAL EditorID (Fallout 4 has none).}

Function UnlockChallenge(String asChallenge) Native Global

Bool Function GetChallengeCompleted(String asChallenge) Native Global

Function RemoveRecurringFromChallenge(String asChallenge) Native Global

Bool Function ChallengeLocked(String asChallenge) Global
	Return !GetChallengeCompleted(asChallenge)
EndFunction

Function RecordInChargen(Bool abInChargen) Native Global
{The flag GetInCharGen reads; SetInCharGen sets it.}

Bool Function GetInCharGen() Native Global

Function SetInCharGen(Bool abInChargen) Global
{SetInCharGen 1 blocks saving and waiting until SetInCharGen 0.}
	Game.SetInChargen(abInChargen, abInChargen, false)
	RecordInChargen(abInChargen)
EndFunction

; ---------------------------------------------------------------------------------------------------------
; Engine reads and commands
; ---------------------------------------------------------------------------------------------------------

Bool Function IsImageSpaceActive(ImageSpaceModifier akModifier) Native Global

Bool Function GetForceSneak(Actor akActor) Native Global

Bool Function GetForceRun(Actor akActor) Native Global

ObjectReference Function GetParentRef(ObjectReference akRef) Native Global
{The reference's enable-state parent.}

Float Function ScriptEffectElapsedSeconds(Actor akTarget, MagicEffect akEffect) Native Global
{Seconds since the target's active effect of akEffect started (the effect script passes its own target and effect).}

Function SetMerchantContainer(Actor akActor, ObjectReference akContainer) Native Global
{Fallout 4 keeps the merchant container on the actor's vendor faction, shared by its members.}

Function RemoveMerchantContainer(Actor akActor) Global
	SetMerchantContainer(akActor, None)
EndFunction

Function ShowSleepWaitMenu() Native Global
{Fallout 4 picks sleep (from a bed) or wait itself.}

Function SwapTextureOnRef(ObjectReference akRef, String asBlock, String asTexture) Native Global
{asBlock is "Shape:Slot" ("##Shape" matches every shape containing the name), asTexture a path under textures\
with or without .dds.}

Bool Function IsPlayerTagSkill(ActorValue akSkill) Native Global
{Tag skills belong to the mod that runs FNV/FO3 skills (B21_LegendsOfTheWasteland); false without one.}

Function SetPlayerTagSkill(ActorValue akSkill, Bool abTagged) Native Global

Function DisablePlayerControls(Bool abMovement = true, Bool abPipboy = true, Bool abFighting = true, Bool abPOV = true, Bool abLooking = false, Bool abRollover = false, Bool abSneaking = false) Native Global
{One Fusion:Geck input layer, kept in the co-save.}

Function EnablePlayerControls(Bool abMovement = true, Bool abPipboy = true, Bool abFighting = true, Bool abPOV = true, Bool abLooking = false, Bool abRollover = false, Bool abSneaking = false) Native Global

Function EnableFastTravel(Bool abEnable) Native Global

Function EvaluatePackage(Actor akActor) Native Global
Function AddScriptPackage(Actor akActor, Package akPackage) Native Global
{The package runs now and stays until it completes.}

Function RemoveScriptPackage(Actor akActor, Package akPackage = None) Native Global

Function StartConversation(ObjectReference akSpeaker, Actor akTarget, Topic akTopic = None) Native Global
{Between two NPCs with a topic: the speaker says the topic to the target (SayReply carries it on). Otherwise as
Fallout 4's handler: the speaker's dialogue package picks the greeting.}

Function SayReply(TopicInfo akSaid, Actor akSpeaker, TopicInfo akReply, Bool abKeepSpeaker = false, TopicInfo akFallback = None) Native Global
{GECK conversation choices (TCLT), from the end fragment of akSaid: the conversation partner (abKeepSpeaker: the
speaker) says akReply's topic back, or the other one when it has no line there. A reply nobody can voice still runs a
result script: the matched INFO's when its actor is dead or disabled, else akFallback's.}

Function SayToActor(ObjectReference akSpeaker, Topic akTopic, ObjectReference akTarget) Native Global
{GECK SayTo with an actor target. Fallout 4's Say judges a loaded speaker's INFO conditions against its dialogue item target and ignores its target argument, so akTarget becomes that target first (as BGSProcedureSay::Process does). A player, None or non-actor target, or a speaker that is no actor, takes plain Say.}

Bool Function IsAnimPlaying(ObjectReference akRef, String asGroup = "") Native Global

Bool Function GetTalkedToPC(Actor akActor) Native Global

Function SetTalkingActivatorActor(ObjectReference akActivator, Actor akVoice) Native Global

Function UseWeapon(Actor akActor, Weapon akWeapon, ObjectReference akLocation, ObjectReference akTarget, Int aiShots, Bool abCrouch = true, Bool abHoldFire = true, Bool abAlwaysHit = false, Bool abDoNoDamage = false, ObjectReference akTargetLocation = None) Native Global

Function SetIgnoreCrime(Actor akActor, Bool abIgnore) Native Global
{The GECK IgnoreCrime: the actor ignores every crime it witnesses (co-save).}

Bool Function GetIgnoreCrime(Actor akActor) Native Global

Function SetQuestDelay(Quest akQuest, Float afDelay) Native Global
{Fallout 4 runs no quest scripts on a delay; converted quests' GameMode timers read GetQuestDelay (co-save).}

Float Function GetQuestDelay(Quest akQuest, Float afDefault) Native Global

Function StopQuest(Quest akQuest) Global
	If akQuest && !DeferQuestStop(akQuest)
		akQuest.Stop()
	EndIf
EndFunction

Bool Function DeferQuestStop(Quest akQuest) Native Global
{The quest's SetQuestDelay, else afDefault.}

Function RemoveAllTypedItems(ObjectReference akFrom, ObjectReference akTo, Bool abKeepOwnership = false, Bool abRemoveQuestItems = false, Int aiGeckFormType = 0, FormList akExcept = None) Native Global
{aiGeckFormType is a GECK form type code (40 weapon, 41 ammo ...); 0 is every type.}

Bool Function IsSpellTarget(Actor akActor, Form akSpell) Native Global

Bool Function IsCombatTarget(Actor akActor, Actor akTarget) Native Global

Bool Function IsCurrentFurnitureRef(Actor akActor, ObjectReference akFurniture) Native Global

Bool Function GetInCell(ObjectReference akRef, Cell akCell) Native Global
{GECK GetInCell: true in akCell and in every cell whose EditorID starts with akCell's.}

; ---------------------------------------------------------------------------------------------------------
; New Vegas systems Fallout 4 does not have (state in the co-save)
; ---------------------------------------------------------------------------------------------------------

Function RegisterForSayToDone(ObjectReference akSpeaker, String asScript) Native Global
{GECK Begin SayToDone with no topic: after every line akSpeaker says, its script asScript runs B21_SayToDone().}

Int Function GetStoredDisposition(Actor akActor, Actor akTarget) Native Global
{The disposition SetDisposition stored for the pair, -1 when none was.}

Function StoreDisposition(Actor akActor, Actor akTarget, Int aiDisposition) Native Global

Int Function DispositionRank(Int aiDisposition) Native Global
{The Fallout 4 relationship rank a disposition (0 to 100, 50 neutral) compares as in converted conditions.}

Int Function GetDisposition(Actor akActor, Actor akTarget) Global
{The stored disposition, else the one the relationship rank stands for.}
	Int stored = GetStoredDisposition(akActor, akTarget)
	If stored >= 0
		Return stored
	EndIf
	Return 50 + (akActor.GetRelationshipRank(akTarget) * 25) / 2
EndFunction

Function SetDisposition(Actor akActor, Actor akTarget, Int aiDisposition) Global
{Also sets the relationship rank, which converted GetDisposition conditions read.}
	If akActor == None || akTarget == None
		Return
	EndIf
	StoreDisposition(akActor, akTarget, aiDisposition)
	akActor.SetRelationshipRank(akTarget, DispositionRank(GetStoredDisposition(akActor, akTarget)))
EndFunction

Function ModDisposition(Actor akActor, Actor akTarget, Int aiAmount) Global
	SetDisposition(akActor, akTarget, GetDisposition(akActor, akTarget) + aiAmount)
EndFunction

Function SetQuestObject(Form akItem, Bool abQuestObject) Native Global
{Every item of this base is a quest item (cannot be dropped, sold or stored) while set.}

Float Function GetFatigue(Actor akActor) Native Global
{New Vegas fatigue (Fallout 4's Fatigue is Survival tiredness): 90 + 20 x Endurance + 10 x level plus ModFatigue,
regenerating one point a second. At 0 or below the actor is knocked out until it regenerates above 0.}

Float Function GetBaseFatigue(Actor akActor) Native Global

Function DamageFatigue(Actor akActor, Float afAmount) Native Global

Function RestoreFatigue(Actor akActor, Float afAmount) Native Global

Function ModFatigue(Actor akActor, Float afAmount) Native Global
{GECK ModAV: changes the base.}

Function SetBaseFatigue(Actor akActor, Float afValue) Native Global
{GECK SetAV.}

Function ForceFatigue(Actor akActor, Float afValue) Native Global
{GECK ForceAV: sets the current value.}

Function DisableNavMesh(Form akNavMesh) Native Global
{Cuts every portal of the NAVM, so actors path neither onto nor off it.}

Function EnableNavMesh(Form akNavMesh) Native Global

Function SetNoActivationSound(Form akSound) Native Global
{The sound played when something cannot be activated.}

Function ClearNoActivationSound() Native Global

Function PlayMusic(MusicType akType) Native Global
{GECK PlayMusic: one selection of the type (music made to loop loops), replacing the music the last PlayMusic
started. Calling it again while it plays keeps it.}

Function SetSecuritronExpression(ObjectReference akSecuritron, String asFace, String asExpression) Global
{New Vegas face screens: textures\creatures\securitron\<face>_<expression>.dds (Police, Infantry, Jane, Marilyn,
MrHouse, Victor, YesMan; Neutral, Alert) on the screen shape Screen01:0.}
	SwapTextureOnRef(akSecuritron, "Screen01:0:0", "creatures\\securitron\\" + asFace + "_" + asExpression)
EndFunction

; ---------------------------------------------------------------------------------------------------------
; Plain Papyrus
; ---------------------------------------------------------------------------------------------------------

Int Function GetAnimAction(Actor akActor) Global
{2 while the actor attacks (Fallout 4's IsAttacking), else -1: the GECK values scripts compare against.}
	If EvalInt(akActor, "IsAttacking") != 0.0
		Return 2
	EndIf
	Return -1
EndFunction

Float Function GetGameSetting(String asSetting) Global
{Float and integer settings alike; Fallout 4's float getter returns 0 for an integer one.}
	Float value = Game.GetGameSettingFloat(asSetting)
	If value == 0.0
		value = Game.GetGameSettingInt(asSetting) as Float
	EndIf
	Return value
EndFunction

Float Function Sin(Float afValue, Bool abRadians = false) Global
{Degrees; abRadians takes radians.}
	If abRadians
		afValue = Math.RadiansToDegrees(afValue)
	EndIf
	Return Math.sin(afValue)
EndFunction

Float Function Cos(Float afValue, Bool abRadians = false) Global
	If abRadians
		afValue = Math.RadiansToDegrees(afValue)
	EndIf
	Return Math.cos(afValue)
EndFunction

Float Function Tan(Float afValue, Bool abRadians = false) Global
	If abRadians
		afValue = Math.RadiansToDegrees(afValue)
	EndIf
	Return Math.tan(afValue)
EndFunction

Float Function Log(Float afValue, Float afBase = 0.0) Global
{Natural log without a base. Papyrus has no log, so ln comes from a series on the mantissa.}
	If afValue <= 0.0
		Return 0.0
	EndIf
	Float exponent = 0.0
	While afValue > 2.0
		afValue /= 2.0
		exponent += 1.0
	EndWhile
	While afValue < 1.0
		afValue *= 2.0
		exponent -= 1.0
	EndWhile
	; ln(m) = 2 atanh((m - 1) / (m + 1)), m in [1, 2]
	Float y = (afValue - 1.0) / (afValue + 1.0)
	Float term = y
	Float sum = 0.0
	Int k = 1
	While k < 40
		sum += term / k
		term *= y * y
		k += 2
	EndWhile
	Float ln = 2.0 * sum + exponent * 0.69314718
	If afBase > 0.0 && afBase != 1.0
		Return ln / Log(afBase, 0.0)
	EndIf
	Return ln
EndFunction

Int Function AxisCode(String asAxis) Global
{The condition parameter value of a GECK axis ('X' 88, 'Y' 89, 'Z' 90).}
	If asAxis == "Y"
		Return 89
	ElseIf asAxis == "Z"
		Return 90
	EndIf
	Return 88
EndFunction

Float Function GetStartingPos(ObjectReference akSelf, String asAxis) Global
	Return EvalInt(akSelf, "GetStartingPos", AxisCode(asAxis))
EndFunction

Float Function GetStartingAngle(ObjectReference akSelf, String asAxis) Global
	Return EvalInt(akSelf, "GetStartingAngle", AxisCode(asAxis))
EndFunction

Function SetCellOwnership(Cell akCell, Form akOwner = None) Global
{No owner is the player.}
	Faction owningFaction = akOwner as Faction
	If owningFaction
		akCell.SetFactionOwner(owningFaction)
	ElseIf akOwner
		akCell.SetActorOwner(akOwner as ActorBase)
	Else
		akCell.SetActorOwner(Game.GetPlayer().GetActorBase())
	EndIf
EndFunction

Function SetOwnership(ObjectReference akRef, Form akOwner = None) Global
	Faction owningFaction = akOwner as Faction
	If owningFaction
		akRef.SetFactionOwner(owningFaction)
	Else
		akRef.SetActorOwner(akOwner as ActorBase)
	EndIf
EndFunction

Int Function GetWeaponAnimType(Actor akActor) Global
{GECK numbers: 0 hand to hand, 1 one-hand melee, 2 two-hand melee, 3+ guns. Fallout 4 numbers its weapon types
0 hand to hand, 1-4 one-hand melee, 5, 6, 8 two-hand melee, 9 gun, 10 grenade, 11 mine.}
	Int fo4 = EvalInt(akActor, "GetWeaponAnimType") as Int
	If fo4 == 0
		Return 0
	ElseIf fo4 <= 4
		Return 1
	ElseIf fo4 == 5 || fo4 == 6 || fo4 == 8
		Return 2
	ElseIf fo4 == 9
		Return 5
	ElseIf fo4 == 7
		Return 9
	EndIf
	Return 10
EndFunction

Int Function GetPCMiscStat(String asStat) Native Global
{GECK GetPCMiscStat for an FNV stat Fallout 4 does not track ("Caravan Games Won"): Fusion's own counter, 0 until something counts it.}

Function ModPCMiscStat(String asStat, Int aiAmount) Global
{FO3 "Bobbleheads Found" is Fallout 4's "Bobbleheads Collected".}
	If asStat == "Bobbleheads Found"
		asStat = "Bobbleheads Collected"
	EndIf
	Game.IncrementStat(asStat, aiAmount)
EndFunction

Function SetAngle(ObjectReference akRef, String asAxis, Float afDegrees) Global
	If asAxis == "X"
		akRef.SetAngle(afDegrees, akRef.GetAngleY(), akRef.GetAngleZ())
	ElseIf asAxis == "Y"
		akRef.SetAngle(akRef.GetAngleX(), afDegrees, akRef.GetAngleZ())
	Else
		akRef.SetAngle(akRef.GetAngleX(), akRef.GetAngleY(), afDegrees)
	EndIf
EndFunction

Function SetPos(ObjectReference akRef, String asAxis, Float afValue) Global
	If asAxis == "X"
		akRef.SetPosition(afValue, akRef.GetPositionY(), akRef.GetPositionZ())
	ElseIf asAxis == "Y"
		akRef.SetPosition(akRef.GetPositionX(), afValue, akRef.GetPositionZ())
	Else
		akRef.SetPosition(akRef.GetPositionX(), akRef.GetPositionY(), afValue)
	EndIf
EndFunction

Function Rotate(ObjectReference akSelf, String asAxis, String asDegreesPerSecond) Global
	Run(akSelf, "Rotate " + asAxis + " " + asDegreesPerSecond)
EndFunction

; ---------------------------------------------------------------------------------------------------------
; Condition functions (Eval) and console commands (Run). Numbers a command line takes are passed as text, as the
; console reads them; an optional argument left blank (None, "") is left out of the line.
; ---------------------------------------------------------------------------------------------------------

Bool Function IsPlayerInRegion(Form akArg0) Global
	Return Eval(Game.GetPlayer(), "IsPlayerInRegion", akArg0) != 0.0
EndFunction

Int Function GetMapMarkerVisible(ObjectReference akSelf) Global
	Return Eval(akSelf, "GetMapMarkerVisible") as Int
EndFunction

Int Function GetCurrentAIProcedure(ObjectReference akSelf) Global
	Return Eval(akSelf, "GetCurrentAIProcedure") as Int
EndFunction

Int Function GetCurrentAIPackage(ObjectReference akSelf) Global
	Return Eval(akSelf, "GetCurrentAIPackage") as Int
EndFunction

Bool Function IsOwner(ObjectReference akSelf, Form akArg0 = None) Global
	If akArg0
		Return Eval(akSelf, "IsOwner", akArg0) != 0.0
	Else
		Return Eval(akSelf, "IsOwner") != 0.0
	EndIf
EndFunction

Int Function GetDayOfWeek() Global
	Return Eval(Game.GetPlayer(), "GetDayOfWeek") as Int
EndFunction

Bool Function GetInZone(ObjectReference akSelf, Form akArg0) Global
	Return Eval(akSelf, "GetInZone", akArg0) != 0.0
EndFunction

Bool Function IsIdlePlaying(ObjectReference akSelf) Global
	Return Eval(akSelf, "IsIdlePlaying") != 0.0
EndFunction

Bool Function IsInCriticalStage(ObjectReference akSelf, Int aiArg0) Global
	Return EvalInt(akSelf, "IsInCriticalStage", aiArg0) != 0.0
EndFunction

Bool Function IsGoreDisabled() Global
	Return Eval(Game.GetPlayer(), "IsGoreDisabled") != 0.0
EndFunction

Bool Function GetIsCreatureType(ObjectReference akSelf, Int aiArg0) Global
	Return EvalInt(akSelf, "GetIsCreatureType", aiArg0) != 0.0
EndFunction

Bool Function GetRestrained(ObjectReference akSelf) Global
	Return Eval(akSelf, "GetRestrained") != 0.0
EndFunction

Bool Function GetShouldAttack(ObjectReference akSelf, Form akArg0) Global
	Return Eval(akSelf, "GetShouldAttack", akArg0) != 0.0
EndFunction

Bool Function HasBeenEaten(ObjectReference akSelf) Global
	Return Eval(akSelf, "HasBeenEaten") != 0.0
EndFunction

Bool Function IsPlayerMovingIntoNewSpace() Global
	Return Eval(Game.GetPlayer(), "IsPlayerMovingIntoNewSpace") != 0.0
EndFunction

Int Function GetKnockedState(ObjectReference akSelf) Global
	Return Eval(akSelf, "GetKnockedState") as Int
EndFunction

Bool Function IsPC1stPerson() Global
	Return Eval(Game.GetPlayer(), "IsPC1stPerson") != 0.0
EndFunction

Int Function GetKillingBlowLimb(ObjectReference akSelf) Global
	Return Eval(akSelf, "GetKillingBlowLimb") as Int
EndFunction

Bool Function IsPCSleeping() Global
	Return Eval(Game.GetPlayer(), "IsPCSleeping") != 0.0
EndFunction

Bool Function IsPlayerActionActive(Int aiArg0) Global
	Return EvalInt(Game.GetPlayer(), "IsPlayerActionActive", aiArg0) != 0.0
EndFunction

Int Function GetFriendHit(ObjectReference akSelf) Global
	Return Eval(akSelf, "GetFriendHit") as Int
EndFunction

Int Function GetVATSMode() Global
	Return Eval(Game.GetPlayer(), "GetVATSMode") as Int
EndFunction

Int Function GetCauseofDeath(ObjectReference akSelf) Global
	Return Eval(akSelf, "GetCauseofDeath") as Int
EndFunction

Int Function GetHitLocation(ObjectReference akSelf) Global
	Return Eval(akSelf, "GetHitLocation") as Int
EndFunction

Bool Function GetIsCreature(ObjectReference akSelf) Global
	Return Eval(akSelf, "GetIsCreature") != 0.0
EndFunction

Int Function GetLastPlayerAction() Global
	Return Eval(Game.GetPlayer(), "GetLastPlayerAction") as Int
EndFunction

Bool Function IsCurrentFurnitureObj(ObjectReference akSelf, Form akArg0) Global
	Return Eval(akSelf, "IsCurrentFurnitureObj", akArg0) != 0.0
EndFunction

Function SetActorFullName(ObjectReference akSelf, Form akArg0) Global
	Run(akSelf, "SetActorFullName " + Arg(akArg0))
EndFunction

Function ClearOwnership(ObjectReference akSelf) Global
	Run(akSelf, "ClearOwnership")
EndFunction

Function ResetInventory(ObjectReference akSelf) Global
	Run(akSelf, "ResetInventory")
EndFunction

Function SetCellImageSpace(Form akArg0, Form akArg1) Global
	Run(None, "SetCellImageSpace " + Arg(akArg0) + " " + Arg(akArg1))
EndFunction

Function SetVATSTarget(ObjectReference akSelf, String asArg0) Global
	Run(akSelf, "SetVATSTarget " + asArg0)
EndFunction

Function SexChange(ObjectReference akSelf, String asArg0 = "", String asArg1 = "") Global
	If asArg1 != ""
		Run(akSelf, "SexChange " + asArg0 + " " + asArg1)
	ElseIf asArg0 != ""
		Run(akSelf, "SexChange " + asArg0)
	Else
		Run(akSelf, "SexChange")
	EndIf
EndFunction

Function ForceFlee(ObjectReference akSelf, Form akArg0 = None, Form akArg1 = None) Global
	If akArg1
		Run(akSelf, "ForceFlee " + Arg(akArg0) + " " + Arg(akArg1))
	Else
		Run(akSelf, "ForceFlee")
	EndIf
EndFunction

Function Reset3DState(ObjectReference akSelf) Global
	Run(akSelf, "Reset3DState")
EndFunction

Function SetPackDuration(ObjectReference akSelf, String asArg0) Global
	Run(akSelf, "SetPackDuration " + asArg0)
EndFunction

Function SetItemValue(ObjectReference akSelf, String asArg0) Global
	Run(akSelf, "SetItemValue " + asArg0)
EndFunction

Function MatchRace(ObjectReference akSelf, Form akArg0) Global
	Run(akSelf, "MatchRace " + Arg(akArg0))
EndFunction

Function MatchFaceGeometry(ObjectReference akSelf, Form akArg0, String asArg1 = "") Global
	If asArg1 != ""
		Run(akSelf, "MatchFaceGeometry " + Arg(akArg0) + " " + asArg1)
	Else
		Run(akSelf, "MatchFaceGeometry " + Arg(akArg0))
	EndIf
EndFunction

Function SetCellFullName(Form akArg0, Form akArg1) Global
	Run(None, "SetCellFullName " + Arg(akArg0) + " " + Arg(akArg1))
EndFunction

Function SetGlobalTimeMultiplier(String asArg0) Global
	Run(None, "SetGlobalTimeMultiplier " + asArg0)
EndFunction

Function TriggerHitShader(String asArg0 = "") Global
	If asArg0 != ""
		Run(None, "TriggerHitShader " + asArg0)
	Else
		Run(None, "TriggerHitShader")
	EndIf
EndFunction

Function SetLevel(ObjectReference akSelf, String asArg0) Global
	Run(akSelf, "SetLevel " + asArg0)
EndFunction

Function SetAllVisible(String asArg0) Global
	Run(None, "SetAllVisible " + asArg0)
EndFunction

Function SetAllReachable(String asArg0) Global
	Run(None, "SetAllReachable " + asArg0)
EndFunction

Function SetLastExtDoorActivated(Form akArg0) Global
	Run(None, "SetLastExtDoorActivated " + Arg(akArg0))
EndFunction

Function SetPCSleepHours(String asArg0) Global
	Run(None, "SetPCSleepHours " + asArg0)
EndFunction

Function FadeSFX(String asArg0) Global
	Run(None, "FadeSFX " + asArg0)
EndFunction

Function SetFactionReaction(Form akArg0, Form akArg1, String asArg2) Global
	Run(None, "SetFactionReaction " + Arg(akArg0) + " " + Arg(akArg1) + " " + asArg2)
EndFunction

Function SetZoneRespawns(Form akArg0, String asArg1) Global
	Run(None, "SetZoneRespawns " + Arg(akArg0) + " " + asArg1)
EndFunction

Function SetMinimalUse(ObjectReference akSelf, String asArg0) Global
	Run(akSelf, "SetMinimalUse " + asArg0)
EndFunction

Function SetNoAvoidance(String asArg0) Global
	Run(None, "SetNoAvoidance " + asArg0)
EndFunction

Function WakeUpPC(String asArg0 = "") Global
	If asArg0 != ""
		Run(None, "WakeUpPC " + asArg0)
	Else
		Run(None, "WakeUpPC")
	EndIf
EndFunction

Function ClearActorsFactionsPlayerEnemyFlag(ObjectReference akSelf) Global
	Run(akSelf, "ClearActorsFactionsPlayerEnemyFlag")
EndFunction

Function PickIdle(ObjectReference akSelf) Global
	Run(akSelf, "PickIdle")
EndFunction

Function SetSceneIsComplex(String asArg0) Global
	Run(None, "SetSceneIsComplex " + asArg0)
EndFunction

Function StartMisterSandMan(ObjectReference akSelf, Form akArg0) Global
	Run(akSelf, "StartMisterSandMan " + Arg(akArg0))
EndFunction

Function StopWaiting(ObjectReference akSelf, Form akArg0) Global
	Run(akSelf, "StopWaiting " + Arg(akArg0))
EndFunction

Function Wait(ObjectReference akSelf, Form akArg0) Global
	Run(akSelf, "Wait " + Arg(akArg0))
EndFunction

Function EnterTrigger(ObjectReference akSelf, Form akArg0) Global
	Run(akSelf, "EnterTrigger " + Arg(akArg0))
EndFunction

Function AddTopic(Form akArg0) Global
	Run(None, "AddTopic " + Arg(akArg0))
EndFunction

Function SendAssaultAlarm(ObjectReference akSelf, Form akVictim = None, Form akFaction = None) Global
{Fallout 4's handler needs the calling actor (it does nothing without one).}
	String line = "SendAssaultAlarm"
	If akVictim
		line += " " + Arg(akVictim)
		If akFaction
			line += " " + Arg(akFaction)
		EndIf
	EndIf
	Run(akSelf, line)
EndFunction

Int Function GetActorAggroRadiusViolated(ObjectReference akSelf) Global
	Return Eval(akSelf, "GetActorAggroRadiusViolated") as Int
EndFunction

Int Function GetActorCrimePlayerEnemy(ObjectReference akSelf) Global
	Return Eval(akSelf, "GetActorCrimePlayerEnemy") as Int
EndFunction

Int Function GetActorsInHigh(ObjectReference akSelf) Global
	Return Eval(akSelf, "GetActorsInHigh") as Int
EndFunction

Int Function GetAttacked(ObjectReference akSelf) Global
	Return Eval(akSelf, "GetAttacked") as Int
EndFunction

Int Function GetCannibal(ObjectReference akSelf) Global
	Return Eval(akSelf, "GetCannibal") as Int
EndFunction

Int Function GetDefaultOpen(ObjectReference akSelf) Global
	Return Eval(akSelf, "GetDefaultOpen") as Int
EndFunction

Int Function GetGroupMemberCount(ObjectReference akSelf) Global
	Return Eval(akSelf, "GetGroupMemberCount") as Int
EndFunction

Int Function GetGroupTargetCount(ObjectReference akSelf) Global
	Return Eval(akSelf, "GetGroupTargetCount") as Int
EndFunction

Int Function GetIdleDoneOnce(ObjectReference akSelf) Global
	Return Eval(akSelf, "GetIdleDoneOnce") as Int
EndFunction

Int Function GetIsPlayableRace(ObjectReference akSelf) Global
	Return Eval(akSelf, "GetIsPlayableRace") as Int
EndFunction

Int Function GetLastHitCritical(ObjectReference akSelf) Global
	Return Eval(akSelf, "GetLastHitCritical") as Int
EndFunction

Int Function GetOffersServicesNow(ObjectReference akSelf) Global
	Return Eval(akSelf, "GetOffersServicesNow") as Int
EndFunction

Int Function GetPlantedExplosive(ObjectReference akSelf) Global
	Return Eval(akSelf, "GetPlantedExplosive") as Int
EndFunction

Int Function GetPlayerTeammateCount(ObjectReference akSelf) Global
	Return Eval(akSelf, "GetPlayerTeammateCount") as Int
EndFunction

Int Function GetTrespassWarningLevel(ObjectReference akSelf) Global
	Return Eval(akSelf, "GetTrespassWarningLevel") as Int
EndFunction

Int Function IsActorAVictim(ObjectReference akSelf) Global
	Return Eval(akSelf, "IsActorAVictim") as Int
EndFunction

Int Function IsCloudy(ObjectReference akSelf) Global
	Return Eval(akSelf, "IsCloudy") as Int
EndFunction

Int Function IsContinuingPackagePCNear(ObjectReference akSelf) Global
	Return Eval(akSelf, "IsContinuingPackagePCNear") as Int
EndFunction

Int Function IsInDangerousWater(ObjectReference akSelf) Global
	Return Eval(akSelf, "IsInDangerousWater") as Int
EndFunction

Int Function IsInMyOwnedCell(ObjectReference akSelf) Global
	Return Eval(akSelf, "IsInMyOwnedCell") as Int
EndFunction

Int Function IsMoving(ObjectReference akSelf) Global
	Return Eval(akSelf, "IsMoving") as Int
EndFunction

Int Function IsPCAMurderer(ObjectReference akSelf) Global
	Return Eval(akSelf, "IsPCAMurderer") as Int
EndFunction

Int Function IsPleasant(ObjectReference akSelf) Global
	Return Eval(akSelf, "IsPleasant") as Int
EndFunction

Int Function IsRunning(ObjectReference akSelf) Global
	Return Eval(akSelf, "IsRunning") as Int
EndFunction

Int Function IsSnowing(ObjectReference akSelf) Global
	Return Eval(akSelf, "IsSnowing") as Int
EndFunction

Int Function IsSwimming(ObjectReference akSelf) Global
	Return Eval(akSelf, "IsSwimming") as Int
EndFunction

Int Function IsTimePassing(ObjectReference akSelf) Global
	Return Eval(akSelf, "IsTimePassing") as Int
EndFunction

Int Function IsTrespassing(ObjectReference akSelf) Global
	Return Eval(akSelf, "IsTrespassing") as Int
EndFunction

Int Function IsTurning(ObjectReference akSelf) Global
	Return Eval(akSelf, "IsTurning") as Int
EndFunction

Int Function IsWaiting(ObjectReference akSelf) Global
	Return Eval(akSelf, "IsWaiting") as Int
EndFunction

Int Function IsWaterObject(ObjectReference akSelf) Global
	Return Eval(akSelf, "IsWaterObject") as Int
EndFunction

Int Function SameFactionAsPC(ObjectReference akSelf) Global
	Return Eval(akSelf, "SameFactionAsPC") as Int
EndFunction

Int Function SameRaceAsPC(ObjectReference akSelf) Global
	Return Eval(akSelf, "SameRaceAsPC") as Int
EndFunction

Int Function SameSexAsPC(ObjectReference akSelf) Global
	Return Eval(akSelf, "SameSexAsPC") as Int
EndFunction

Float Function GetTimeDead(ObjectReference akSelf) Global
	Return Eval(akSelf, "GetTimeDead")
EndFunction

Float Function GetClothingValue(ObjectReference akSelf) Global
	Return Eval(akSelf, "GetClothingValue")
EndFunction

Float Function GetCurrentWeatherPercent(ObjectReference akSelf) Global
	Return Eval(akSelf, "GetCurrentWeatherPercent")
EndFunction

Float Function GetWindSpeed(ObjectReference akSelf) Global
	Return Eval(akSelf, "GetWindSpeed")
EndFunction

Int Function Exists(ObjectReference akSelf, Form akArg0) Global
	Return Eval(akSelf, "Exists", akArg0) as Int
EndFunction

Int Function GetFactionCombatReaction(ObjectReference akSelf, Form akArg0, Form akArg1) Global
	Return Eval(akSelf, "GetFactionCombatReaction", akArg0, akArg1) as Int
EndFunction

Int Function GetFactionRankDifference(ObjectReference akSelf, Form akArg0, Form akArg1) Global
	Return Eval(akSelf, "GetFactionRankDifference", akArg0, akArg1) as Int
EndFunction

Int Function GetIsClass(ObjectReference akSelf, Form akArg0) Global
	Return Eval(akSelf, "GetIsClass", akArg0) as Int
EndFunction

Int Function GetIsUsedItem(ObjectReference akSelf, Form akArg0) Global
	Return Eval(akSelf, "GetIsUsedItem", akArg0) as Int
EndFunction

Int Function GetIsUsedItemEquipType(ObjectReference akSelf, Form akArg0) Global
	Return Eval(akSelf, "GetIsUsedItemEquipType", akArg0) as Int
EndFunction

Int Function GetIsVoiceType(ObjectReference akSelf, Form akArg0) Global
	Return Eval(akSelf, "GetIsVoiceType", akArg0) as Int
EndFunction

Int Function GetPCExpelled(ObjectReference akSelf, Form akArg0) Global
	Return Eval(akSelf, "GetPCExpelled", akArg0) as Int
EndFunction

Int Function GetPCFactionAttack(ObjectReference akSelf, Form akArg0) Global
	Return Eval(akSelf, "GetPCFactionAttack", akArg0) as Int
EndFunction

Int Function GetPCFactionMurder(ObjectReference akSelf, Form akArg0) Global
	Return Eval(akSelf, "GetPCFactionMurder", akArg0) as Int
EndFunction

Int Function GetSpellUsageNum(ObjectReference akSelf, Form akArg0) Global
	Return Eval(akSelf, "GetSpellUsageNum", akArg0) as Int
EndFunction

Int Function GetTalkedToPCParam(ObjectReference akSelf, Form akArg0) Global
	Return Eval(akSelf, "GetTalkedToPCParam", akArg0) as Int
EndFunction

Int Function IsCellOwner(ObjectReference akSelf, Form akArg0, Form akArg1 = None) Global
	If akArg1
		Return Eval(akSelf, "IsCellOwner", akArg0, akArg1) as Int
	Else
		Return Eval(akSelf, "IsCellOwner", akArg0) as Int
	EndIf
EndFunction

Int Function IsLastIdlePlayed(ObjectReference akSelf, Form akArg0) Global
	Return Eval(akSelf, "IsLastIdlePlayed", akArg0) as Int
EndFunction

Int Function IsTalkingActivatorActor(ObjectReference akSelf, Form akArg0) Global
	Return Eval(akSelf, "IsTalkingActivatorActor", akArg0) as Int
EndFunction

Int Function IsWeaponSkillType(ObjectReference akSelf, Form akArg0) Global
	Return Eval(akSelf, "IsWeaponSkillType", akArg0) as Int
EndFunction

Int Function SameFaction(ObjectReference akSelf, Form akArg0) Global
	Return Eval(akSelf, "SameFaction", akArg0) as Int
EndFunction

Int Function SameRace(ObjectReference akSelf, Form akArg0) Global
	Return Eval(akSelf, "SameRace", akArg0) as Int
EndFunction

Int Function SameSex(ObjectReference akSelf, Form akArg0) Global
	Return Eval(akSelf, "SameSex", akArg0) as Int
EndFunction

Float Function GetThreatRatio(ObjectReference akSelf, Form akArg0) Global
	Return Eval(akSelf, "GetThreatRatio", akArg0)
EndFunction

Int Function GetPCIsClass(Form akArg0) Global
	Return Eval(Game.GetPlayer(), "GetIsClass", akArg0) as Int
EndFunction

Int Function PlayerInRegion(Form akArg0) Global
	Return Eval(Game.GetPlayer(), "IsPlayerInRegion", akArg0) as Int
EndFunction

Int Function GetIsObjectType(ObjectReference akSelf, Int aiArg0) Global
	Return EvalInt(akSelf, "GetIsObjectType", aiArg0) as Int
EndFunction

Int Function GetIsUsedItemType(ObjectReference akSelf, Int aiArg0) Global
	Return EvalInt(akSelf, "GetIsUsedItemType", aiArg0) as Int
EndFunction

Function AdvancePCLevel() Global
	Run(None, "AdvancePCLevel")
EndFunction

Function DisableAllActors() Global
	Run(None, "DisableAllActors")
EndFunction

Function DuplicateAllItems(ObjectReference akSelf, Form akArg0 = None, String asArg1 = "") Global
	If asArg1 != ""
		Run(akSelf, "DuplicateAllItems " + Arg(akArg0) + " " + asArg1)
	ElseIf akArg0
		Run(akSelf, "DuplicateAllItems " + Arg(akArg0))
	Else
		Run(akSelf, "DuplicateAllItems")
	EndIf
EndFunction

Function DuplicateNPCStats(ObjectReference akSelf, Form akArg0 = None) Global
	If akArg0
		Run(akSelf, "DuplicateNPCStats " + Arg(akArg0))
	Else
		Run(akSelf, "DuplicateNPCStats")
	EndIf
EndFunction

Function EvaluateSpellConditions(ObjectReference akSelf) Global
	Run(akSelf, "EvaluateSpellConditions")
EndFunction

Function KillAllActors(Form akArg0 = None) Global
	If akArg0
		Run(None, "KillAllActors " + Arg(akArg0))
	Else
		Run(None, "KillAllActors")
	EndIf
EndFunction

Function ModAmountSoldStolen(ObjectReference akSelf, String asArg0) Global
	Run(akSelf, "ModAmountSoldStolen " + asArg0)
EndFunction

Function ModFactionReaction(Form akArg0, Form akArg1, String asArg2) Global
	Run(None, "ModFactionReaction " + Arg(akArg0) + " " + Arg(akArg1) + " " + asArg2)
EndFunction

Function PlayMagicEffectVisuals(ObjectReference akSelf, Form akArg0, String asArg1 = "") Global
	If asArg1 != ""
		Run(akSelf, "PlayMagicEffectVisuals " + Arg(akArg0) + " " + asArg1)
	Else
		Run(akSelf, "PlayMagicEffectVisuals " + Arg(akArg0))
	EndIf
EndFunction

Function ResetFallDamageTimer(ObjectReference akSelf) Global
	Run(akSelf, "ResetFallDamageTimer")
EndFunction

Function SelectPlayerSpell(Form akArg0) Global
	Run(None, "SelectPlayerSpell " + Arg(akArg0))
EndFunction

Function SetActorRefraction(ObjectReference akSelf, String asArg0) Global
	Run(akSelf, "SetActorRefraction " + asArg0)
EndFunction

Function SetAudioMultithreading(String asArg0) Global
	Run(None, "SetAudioMultithreading " + asArg0)
EndFunction

Function SetClass(ObjectReference akSelf, Form akArg0) Global
	Run(akSelf, "SetClass " + Arg(akArg0))
EndFunction

Function SetDefaultOpen(ObjectReference akSelf, String asArg0) Global
	Run(akSelf, "SetDefaultOpen " + asArg0)
EndFunction

Function SetForceRun(ObjectReference akSelf, String asArg0) Global
	Run(akSelf, "SetForceRun " + asArg0)
EndFunction

Function SetImageSpace(ObjectReference akSelf, Form akArg0 = None) Global
	If akArg0
		Run(akSelf, "SetImageSpace " + Arg(akArg0))
	Else
		Run(akSelf, "SetImageSpace")
	EndIf
EndFunction

Function SetPCExpelled(Form akArg0, String asArg1) Global
	Run(None, "SetPCExpelled " + Arg(akArg0) + " " + asArg1)
EndFunction

Function SetPCFactionAttack(Form akArg0, String asArg1) Global
	Run(None, "SetPCFactionAttack " + Arg(akArg0) + " " + asArg1)
EndFunction

Function SetPCFactionMurder(Form akArg0, String asArg1) Global
	Run(None, "SetPCFactionMurder " + Arg(akArg0) + " " + asArg1)
EndFunction

Function SetRigidBodyMass(ObjectReference akSelf, String asArg0) Global
	Run(akSelf, "SetRigidBodyMass " + asArg0)
EndFunction

Function SetShowQuestItems(String asArg0) Global
	Run(None, "SetShowQuestItems " + asArg0)
EndFunction

Function SetSize(ObjectReference akSelf, String asArg0) Global
	Run(akSelf, "SetSize " + asArg0)
EndFunction

Function ShowQuestStages(Form akArg0) Global
	Run(None, "ShowQuestStages " + Arg(akArg0))
EndFunction

Function StopMagicEffectVisuals(ObjectReference akSelf, Form akArg0) Global
	Run(akSelf, "StopMagicEffectVisuals " + Arg(akArg0))
EndFunction

Function ToggleActorsAI() Global
	Run(None, "ToggleActorsAI")
EndFunction

Function ToggleMotionBlur() Global
	Run(None, "ToggleMotionBlur")
EndFunction

Function ShowLockpickMenu(ObjectReference akSelf, String asArg0 = "") Global
	If asArg0 != ""
		Run(akSelf, "ShowLockpickMenu " + asArg0)
	Else
		Run(akSelf, "ShowLockpickMenu")
	EndIf
EndFunction

Function ShowLockpickMenuDebug(ObjectReference akSelf, String asArg0 = "") Global
	If asArg0 != ""
		Run(akSelf, "ShowLockpickMenuDebug " + asArg0)
	Else
		Run(akSelf, "ShowLockpickMenuDebug")
	EndIf
EndFunction

Function SetCameraFOV(String asArg0 = "", String asArg1 = "") Global
	If asArg1 != ""
		Run(None, "fov " + asArg0 + " " + asArg1)
	ElseIf asArg0 != ""
		Run(None, "fov " + asArg0)
	Else
		Run(None, "fov")
	EndIf
EndFunction

Int Function GetVATSBackAreaFree(ObjectReference akSelf, Form akArg0 = None) Global
	If akArg0
		Return Eval(akSelf, "GetVATSBackAreaFree", akArg0) as Int
	Else
		Return Eval(akSelf, "GetVATSBackAreaFree") as Int
	EndIf
EndFunction

Int Function GetVATSBackTargetVisible(ObjectReference akSelf, Form akArg0) Global
	Return Eval(akSelf, "GetVATSBackTargetVisible", akArg0) as Int
EndFunction

Int Function GetVATSFrontAreaFree(ObjectReference akSelf, Form akArg0 = None) Global
	If akArg0
		Return Eval(akSelf, "GetVATSFrontAreaFree", akArg0) as Int
	Else
		Return Eval(akSelf, "GetVATSFrontAreaFree") as Int
	EndIf
EndFunction

Int Function GetVATSFrontTargetVisible(ObjectReference akSelf, Form akArg0) Global
	Return Eval(akSelf, "GetVATSFrontTargetVisible", akArg0) as Int
EndFunction

Int Function GetVATSLeftAreaFree(ObjectReference akSelf, Form akArg0 = None) Global
	If akArg0
		Return Eval(akSelf, "GetVATSLeftAreaFree", akArg0) as Int
	Else
		Return Eval(akSelf, "GetVATSLeftAreaFree") as Int
	EndIf
EndFunction

Int Function GetVATSLeftTargetVisible(ObjectReference akSelf, Form akArg0) Global
	Return Eval(akSelf, "GetVATSLeftTargetVisible", akArg0) as Int
EndFunction

Int Function GetVATSRightAreaFree(ObjectReference akSelf, Form akArg0 = None) Global
	If akArg0
		Return Eval(akSelf, "GetVATSRightAreaFree", akArg0) as Int
	Else
		Return Eval(akSelf, "GetVATSRightAreaFree") as Int
	EndIf
EndFunction

Int Function GetVATSRightTargetVisible(ObjectReference akSelf, Form akArg0) Global
	Return Eval(akSelf, "GetVATSRightTargetVisible", akArg0) as Int
EndFunction

; =========================================================================================================
; Oblivion (TES4 Construction Set) functions under their CS names (docs/OBLIVION_FUNCTIONS.md, src/GeckOblivion.cpp).
; Same conventions as above: the calling reference first, then the CS arguments.
; =========================================================================================================

; ---- Crime: TES4 keeps one bounty every guard knows; these keep it on every FO4 crime faction (Track Crime) ----

Int Function GetCrimeGold(Actor akActor) Native Global
{The largest crime gold the actor has with any crime faction.}

Function ModCrimeGold(Actor akActor, Int aiAmount) Native Global
{Changes the actor's (non-violent) crime gold with every crime faction.}

Function SetCrimeGold(Actor akActor, Int aiAmount) Native Global

Function PayFine(Bool abRemoveStolenItems = true) Native Global
{The player pays every crime faction's bounty; TES4 PayFine takes the stolen items, PayFineThief does not.}

Function PayFineThief() Global
	PayFine(false)
EndFunction

Function GoToJail() Native Global
{To the jail of the crime faction with the largest bounty.}

Bool Function IsPlayerInJail() Native Global

Bool Function GetCrimeKnown(Actor akKnower, Int aiCrimeType, Actor akCriminal, Actor akVictim) Native Global
{Fallout 4's own GetCrimeKnown: 0 steal, 1 pickpocket, 2 trespass, 3 attack, 4 murder.}

Int Function GetAmountSoldStolen() Native Global
{The value of stolen goods the player sold, as Fallout 4's ModAmountSoldStolen keeps it.}

Bool Function GetPCFactionSteal(Faction akFaction) Native Global
{Fallout 4 keeps no PC steal flag per faction: scripts set it with SetPCFactionSteal (co-save).}

Function SetPCFactionSteal(Faction akFaction, Bool abStole) Native Global

Bool Function IsGuard(ObjectReference akSelf) Global
	Return Eval(akSelf, "IsGuard") != 0.0
EndFunction

Function SetNoRumors(ObjectReference akSelf, String asFlag) Global
	Run(akSelf, "SetNoRumors " + asFlag)
EndFunction

; ---- Actors -------------------------------------------------------------------------------------------------

Int Function GetGold(ObjectReference akSelf) Global
	Return akSelf.GetItemCount(Game.GetCaps())
EndFunction

Bool Function IsActorUsingATorch(ObjectReference akSelf) Global
	Return Eval(akSelf, "IsActorUsingATorch") != 0.0
EndFunction

Bool Function IsPlayersLastRiddenHorse(ObjectReference akSelf) Global
{Fallout 4's mount state (IsPlayersLastRiddenMount); nothing in Fallout 4 is a ridden horse.}
	Return Eval(akSelf, "IsPlayersLastRiddenMount") != 0.0
EndFunction

Bool Function IsRidingHorse(ObjectReference akSelf) Global
	Return Eval(akSelf, "IsRidingMount") != 0.0
EndFunction

Bool Function GetVampire(Actor akActor) Global
{Fallout 4 has no vampirism, as the GetVampire condition reads: 0.}
	Return False
EndFunction

Bool Function HasVampireFed(Actor akActor) Native Global
{Reads and clears the fed flag Fallout 4's vampire feed package sets.}

Function VampireFeed(Actor akVampire, Actor akTarget) Native Global
{Fallout 4's vampire feed package on a target asleep in a bed.}

Function Yield(Actor akActor) Global
{The actor leaves combat.}
	akActor.StopCombat()
	akActor.StopCombatAlarm()
EndFunction

Actor Function CreateFullActorCopy(Actor akActor) Global
{A new actor of the actor's base at the actor, with a copy of its inventory.}
	Actor copy = akActor.PlaceActorAtMe(akActor.GetLeveledActorBase())
	DuplicateAllItems(akActor, copy)
	Return copy
EndFunction

Function DeleteFullActorCopy(Actor akCopy) Global
	akCopy.Disable()
	akCopy.Delete()
EndFunction

Float Function Say(ObjectReference akSelf, Topic akTopic, Bool abForceSubtitle = false, Actor akSpeakAs = None) Global
{TES4 Say returns the seconds the speaker takes to finish the line, which Fallout 4's Say does not report.}
	akSelf.Say(akTopic, akSpeakAs, false, None)
	Return SpokenLineSeconds(akSelf, akTopic)
EndFunction

Float Function SayTo(ObjectReference akSelf, ObjectReference akTarget, Topic akTopic, Bool abForceSubtitle = false) Global
	SayToActor(akSelf, akTopic, akTarget)
	Return SpokenLineSeconds(akSelf, akTopic)
EndFunction

Float Function SpokenLineSeconds(ObjectReference akSpeaker, Topic akTopic) Native Global
{Seconds until akSpeaker finishes the line of akTopic it is saying, timed from the voice files as the engine times
them; 0 when it is not saying akTopic.}

; ---- Doors, positions, presentation --------------------------------------------------------------------------

Function SetDoorDefaultOpen(ObjectReference akSelf, String asFlag) Global
	SetDefaultOpen(akSelf, asFlag)
EndFunction

Int Function GetDoorDefaultOpen(ObjectReference akSelf) Global
	Return GetDefaultOpen(akSelf)
EndFunction

ObjectReference Function SpaceAnchor(Form akCellOrWorldSpace) Native Global
{A reference in the interior cell or the worldspace's persistent cell, to MoveTo before SetPosition.}

Function PositionCell(ObjectReference akSelf, Float afX, Float afY, Float afZ, Float afZRotRadians, Form akCell) Global
	If akSelf.GetParentCell() != akCell as Cell
		ObjectReference anchor = SpaceAnchor(akCell)
		If anchor
			akSelf.MoveTo(anchor)
		EndIf
	EndIf
	akSelf.SetPosition(afX, afY, afZ)
	akSelf.SetAngle(akSelf.GetAngleX(), akSelf.GetAngleY(), Math.RadiansToDegrees(afZRotRadians))
EndFunction

Function PositionWorld(ObjectReference akSelf, Float afX, Float afY, Float afZ, Float afZRotRadians, Form akWorldSpace) Global
	If akSelf.GetWorldSpace() != akWorldSpace as WorldSpace
		ObjectReference anchor = SpaceAnchor(akWorldSpace)
		If anchor
			akSelf.MoveTo(anchor)
		EndIf
	EndIf
	akSelf.SetPosition(afX, afY, afZ)
	akSelf.SetAngle(akSelf.GetAngleX(), akSelf.GetAngleY(), Math.RadiansToDegrees(afZRotRadians))
EndFunction

Function ShowDialogSubtitles(Bool abShow) Native Global
{Fallout 4's bDialogueSubtitles setting.}

; ---- Oblivion gates -----------------------------------------------------------------------------------------

ObjectReference Function GetOblivionGateEntryDoor() Native Global
{The last door the player took from one worldspace's exterior into another's (the gate into an Oblivion plane).}

Float[] Function GetOblivionGateEntryPosition() Native Global
{Where the player stood at that door: x, y, z, heading in degrees; empty when none.}

Function ClearOblivionGateEntry() Native Global

Function CloseOblivionGate(ObjectReference akGate, Bool abNoReset = false) Global
{The gate is marked destroyed (GetDestroyed) and can no longer be used. Fallout 4 cannot reset a worldspace, so
abNoReset changes nothing.}
	akGate.BlockActivation(true, true)
	akGate.SetDestroyed(true)
EndFunction

Function ForceCloseOblivionGate(ObjectReference akGate) Global
	CloseOblivionGate(akGate)
EndFunction

Function CloseCurrentOblivionGate(Bool abNoReset = false) Global
{The player returns to where he entered the gate, facing it, and the gate closes.}
	ObjectReference gate = GetOblivionGateEntryDoor()
	If !gate
		Return
	EndIf
	Float[] at = GetOblivionGateEntryPosition()
	Actor player = Game.GetPlayer()
	player.MoveTo(gate)
	If at.Length == 4
		player.SetPosition(at[0], at[1], at[2])
		player.SetAngle(0.0, 0.0, at[3])
	EndIf
	CloseOblivionGate(gate, abNoReset)
	ClearOblivionGateEntry()
EndFunction

; ---- FO3/FNV systems Fallout 4 lacks (src/GeckGaps.cpp, docs/GECK.md) ------------------------------------------

Float Function GetLegacyActorValue(Actor akActor, String asName) Native Global
{FO3/FNV AI actor values Fallout 4 has none of (Responsibility, Mood): the value kept for akActor. Mood 0 and Responsibility 50 until set.}

Function SetLegacyActorValue(Actor akActor, String asName, Float afValue) Native Global
{Sets a kept legacy actor value. Mood (0 neutral, 1 afraid, 2 annoyed, 3 cocky, 4 drugged, 5 pleasant, 6 angry, 7 sad) also changes akActor's face archetype.}

Function ModLegacyActorValue(Actor akActor, String asName, Float afAmount) Native Global

Function RegisterForOwnerHits(ObjectReference akItem, Actor akOwner) Native Global
{FNV weapon OnHit: while registered, every hit akOwner lands with akItem's weapon sends akItem's scripts OnHit, akTarget being what was hit and akAggressor akOwner.}

Function UnregisterForOwnerHits(ObjectReference akItem) Native Global

ObjectReference Function GetOwnerLastTarget(ObjectReference akSelf) Native Global
{FNV GetOwnerLastTarget: the last target hit by akSelf's owner (the actor akSelf registered with RegisterForOwnerHits, or akSelf itself when it is an actor); before any hit, the owner's combat target.}

ObjectReference Function PlaceAtReticle(Form akForm, Int aiCount = 1, Float afMinDistance = 0.0, Float afMaxDistance = 0.0) Native Global
{FNV PlaceAtReticle: places aiCount of akForm where the player's crosshair ray hits, when that point is between afMinDistance and afMaxDistance (0: no limit) from the camera. The placed reference, or None.}

Function DetonatePlacedExplosives(Actor akOwner) Native Global
{FNV DetonatePlacedExplosives: explodes every live explosive akOwner placed (placed or thrown C4-style explosives and mines).}

Int Function GetArmorRating(Actor akActor) Native Global
{FO3/FNV GetArmorRating: the physical damage resistance of the armor akActor has equipped.}

Function SetHardcore(Bool abHardcore) Native Global
{FNV SetHardcore: Hardcore is Fallout 4's Survival difficulty. True sets Survival; false leaves Survival for Normal.}

Function DisableAllMines() Native Global
{FO3 DisableAllMines: disables every mine placed in the player's cell.}

Function RemapWaterType(Form akFrom, Form akTo) Native Global
{FO3 RemapWaterType: water of type akFrom is akTo from now on, in loaded cells and in cells that load later (saved).}

Function CastImmediateOnSelf(ObjectReference akSelf, Form akMagicItem) Native Global
{GECK CIOS with any magic item (FO3/FNV cast enchantments and ingestibles too): akSelf casts it on itself, instantly.}

Function Dispel(Actor akActor, Form akMagicItem) Native Global
{GECK Dispel with any magic item: removes akActor's active effects of it, an enchantment's too.}

ObjectReference Function GetActionRef(ObjectReference akSelf) Native Global
{GECK ActionRef of a reference: what last activated akSelf, or None. A bare Ref.Activate in a quest or result script activates Ref with it.}

Function AgeRace(Actor akActor, Int aiSteps) Global
{FO3/FNV AgeRace: the converted human races are Fallout 4's HumanRace and HumanChildRace, one age step apart.}
	Race human = Game.GetFormFromFile(0x013746, "Fallout4.esm") as Race
	Race child = Game.GetFormFromFile(0x11D83F, "Fallout4.esm") as Race
	Race current = akActor.GetRace()
	If aiSteps < 0 && current == human
		akActor.SetRace(child)
	ElseIf aiSteps > 0 && current == child
		akActor.SetRace(human)
	EndIf
EndFunction

Function ResetXP() Global
{FNV ResetXP: the player's experience back to 0, the base value of Fallout 4's Experience actor value (Actor::RewardExperience mods it).}
	Game.GetPlayer().SetValue(Game.GetFormFromFile(0x0002C9, "Fallout4.esm") as ActorValue, 0.0)
EndFunction

; ---- GECK commands the converter had no Fallout 4 call for (src/GeckFnvx.cpp, docs/GECK.md) -----------------

Bool Function HasFlames(ObjectReference akRef) Native Global
{GECK HasFlames: whether the reference's loaded 3D has flame nodes attached.}

Function ForceTerminalBack() Native Global
{GECK ForceTerminalBack, from a terminal menu item's fragment: the terminal goes back one level (its back button), or closes at the top level.}

Function ShowRepairMenu(Actor akRepairer) Native Global
{GECK ShowRepairMenu: the player repairs gear, paying akRepairer (None: with own means). Needs a condition mod's provider (B21_CND); Fallout 4's own command does nothing, as its gear has no condition.}

Function ForceRadioStationUpdate(ObjectReference akSelf) Global
{GECK ForceRadioStationUpdate: nothing to do. Fallout 4 updates radio broadcasts every frame (its own ForceRadioStationUpdate command is empty).}
EndFunction

Function AlwaysShowActorSubtitles(Actor akActor, Bool abAlways) Native Global
{FNV AlwaysShowActorSubtitles: akActor's lines are subtitled whatever the player's subtitle settings. Cleared on every load, as in FNV.}

ObjectReference Function GetPackageTarget(Actor akActor) Native Global
{GECK GetPackageTarget: the target of akActor's running AI package, or None (Fallout 4's own GetPackageTarget).}

Function ToggleDemigodMode() Global
{FNV tdm: the player takes damage but cannot die. Fallout 4's ToggleImmortalMode (tim) is that mode.}
	Run(None, "ToggleImmortalMode")
EndFunction

Function PurgeCellBuffers() Global
{GECK pcb: Fallout 4's own PurgeCellBuffers.}
	Run(None, "PurgeCellBuffers")
EndFunction

Float Function GetWalkSpeed(Actor akActor) Native Global
{GECK GetWalkSpeed: akActor's current walk speed in units per second.}

Float Function GetRadiationLevel(Actor akActor) Native Global
{GECK GetRadiationLevel: rads per second akActor takes from radiation around it (rad zones, water, storms), after its radiation resistance; 0 outside radiation.}

Function AddAchievement(Int aiAchievement) Global
{GECK AddAchievement: Fallout New Vegas / Fallout 3 achievements do not exist in Fallout 4 and Fallout 4's own ids mean other achievements, so nothing is unlocked; the call is logged.}
	Debug.Trace("Fusion:Geck: AddAchievement " + aiAchievement + " (no Fallout 4 achievement)")
EndFunction

Bool Function GetIsFormType(ObjectReference akSelf, String asFormType) Native Global
{GECK GetIsFormType: akSelf's base object is of the record type asFormType ("TERM", "NPC_", "WEAP" ...). Fallout 4 types only; FNV-only types (CREA ...) never match.}

ObjectReference Function ObjectUnderReticle(Int aiUnused, Float afMaxDistance) Native Global
{FNV ObjectUnderReticle: the reference under the crosshair within afMaxDistance units (0: no limit), actors and items included; None for land, sky or nothing. The first argument (0 at every known call) is not used.}

; xNVSE console commands called as script commands (con_<Command>): Fallout 4's console command of the same job.

Function con_ToggleMenus() Global
{tm: hides or shows every menu and the HUD.}
	Run(None, "ToggleMenus")
EndFunction

Function con_CloseAllMenus() Native Global
{CloseAllMenus: closes every open menu (Fallout 4's UI::CloseAllMenus; the HUD stays).}

Function con_Save(String asName) Global
{Save <name>: saves the game under asName (names without spaces).}
	Run(None, "SaveGame " + asName)
EndFunction
