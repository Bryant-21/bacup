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

Function AddScriptPackage(Actor akActor, Package akPackage) Native Global
{The package runs now and stays until it completes.}

Function RemoveScriptPackage(Actor akActor, Package akPackage = None) Native Global

Function StartConversation(ObjectReference akSpeaker, Actor akTarget, Topic akTopic = None) Native Global
{As Fallout 4's handler: the speaker's dialogue package picks the greeting, the topic is unused.}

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

Function SendAssaultAlarm(Form akArg0, Form akArg1) Global
	Run(None, "SendAssaultAlarm " + Arg(akArg0) + " " + Arg(akArg1))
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
