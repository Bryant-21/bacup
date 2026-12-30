Function RefreshJarObjective()
	If !IsStageDone(180) || IsStageDone(3100)
		Return
	EndIf
	DefaultCollectableQuestScript tracker = (Self as Quest) as DefaultCollectableQuestScript
	If tracker != None
		Int batch = Game.GetPlayer().GetValue(RTSV_SQ01_TotalBatchesCollected) as Int
		If batch >= 0 && batch < tracker.BatchCollectedStages.Length
			Bool hasBatch = IsStageDone(tracker.BatchCollectedStages[batch]) && !IsStageDone(tracker.BatchRewardStages[batch])
			SetObjectiveDisplayed(20, !hasBatch)
			SetObjectiveDisplayed(30, hasBatch)
		EndIf
	EndIf
EndFunction

Function Fragment_Stage_0055_Item_00()
	; With all 60 jars found Marcs skips the single hand-in, so every open batch is paid here.
	DefaultCollectableQuestScript tracker = (Self as Quest) as DefaultCollectableQuestScript
	While tracker != None && !IsStageDone(3100) && tracker.GiveReward()
	EndWhile
EndFunction

Function Fragment_Stage_0100_Item_00()
	B21:QuestObjects.Refresh(Self)
	SetObjectiveDisplayed(5)
	DefaultCollectableQuestScript tracker = (Self as Quest) as DefaultCollectableQuestScript
	If tracker != None
		tracker.ReconcileCollectableProgress()
	EndIf
EndFunction

Function Fragment_Stage_0110_Item_00()
	If !IsStageDone(150)
		SetObjectiveDisplayed(5, True, True)
	EndIf
EndFunction

Function Fragment_Stage_0150_Item_00()
	SetObjectiveCompleted(5)
	If !IsStageDone(180)
		SetObjectiveDisplayed(10)
	EndIf
EndFunction

Function Fragment_Stage_0180_Item_00()
	SetObjectiveCompleted(10)
	; The deal scene takes the first jar; her other hand-in lines wait for its reward stage.
	DefaultCollectableQuestScript tracker = (Self as Quest) as DefaultCollectableQuestScript
	If tracker != None
		tracker.GiveReward()
	EndIf
	RefreshJarObjective()
EndFunction

Function Fragment_Stage_0200_Item_00()
	RefreshJarObjective()
EndFunction

Function Fragment_Stage_0300_Item_00()
	RefreshJarObjective()
EndFunction

Function Fragment_Stage_0400_Item_00()
	RefreshJarObjective()
EndFunction

Function Fragment_Stage_0500_Item_00()
	RefreshJarObjective()
EndFunction

Function Fragment_Stage_0600_Item_00()
	RefreshJarObjective()
EndFunction

Function Fragment_Stage_0700_Item_00()
	RefreshJarObjective()
EndFunction

Function Fragment_Stage_0800_Item_00()
	RefreshJarObjective()
EndFunction

Function Fragment_Stage_0900_Item_00()
	RefreshJarObjective()
EndFunction

Function Fragment_Stage_1000_Item_00()
	RefreshJarObjective()
EndFunction

Function Fragment_Stage_1100_Item_00()
	RefreshJarObjective()
EndFunction

Function Fragment_Stage_1200_Item_00()
	RefreshJarObjective()
EndFunction

Function Fragment_Stage_1300_Item_00()
	RefreshJarObjective()
EndFunction

Function Fragment_Stage_1400_Item_00()
	RefreshJarObjective()
EndFunction

Function Fragment_Stage_1500_Item_00()
	RefreshJarObjective()
EndFunction

Function Fragment_Stage_1600_Item_00()
	RefreshJarObjective()
EndFunction

Function Fragment_Stage_1700_Item_00()
	RefreshJarObjective()
EndFunction

Function Fragment_Stage_1800_Item_00()
	RefreshJarObjective()
EndFunction

Function Fragment_Stage_1900_Item_00()
	RefreshJarObjective()
EndFunction

Function Fragment_Stage_2000_Item_00()
	RefreshJarObjective()
EndFunction

Function Fragment_Stage_2100_Item_00()
	RefreshJarObjective()
EndFunction

Function Fragment_Stage_2200_Item_00()
	RefreshJarObjective()
EndFunction

Function Fragment_Stage_2300_Item_00()
	RefreshJarObjective()
EndFunction

Function Fragment_Stage_2400_Item_00()
	RefreshJarObjective()
EndFunction

Function Fragment_Stage_2500_Item_00()
	RefreshJarObjective()
EndFunction

Function Fragment_Stage_2600_Item_00()
	RefreshJarObjective()
EndFunction

Function Fragment_Stage_2700_Item_00()
	RefreshJarObjective()
EndFunction

Function Fragment_Stage_2800_Item_00()
	RefreshJarObjective()
EndFunction

Function Fragment_Stage_2900_Item_00()
	RefreshJarObjective()
EndFunction

Function Fragment_Stage_3000_Item_00()
	RefreshJarObjective()
EndFunction

Function Fragment_Stage_3100_Item_00()
	SetObjectiveCompleted(20)
	SetObjectiveCompleted(30)
	SetObjectiveDisplayed(40)
EndFunction

Function Fragment_Stage_3200_Item_00()
	SetObjectiveCompleted(40)
	SetObjectiveDisplayed(50)
	; Alias 7 asks for the unused Copy01 type. The Brown House binds the original Iggy marker.
	ReferenceAlias iggyMarker = GetAlias(7) as ReferenceAlias
	If iggyMarker != None && iggyMarker.GetReference() == None
		LocationAlias house = GetAlias(4) as LocationAlias
		ObjectReference marker = Game.GetFormFromFile(0x008DA475, "SeventySix.esm") as ObjectReference
		If marker != None && house != None && house.GetLocation() != None && marker.GetCurrentLocation() == house.GetLocation()
			iggyMarker.ForceRefTo(marker)
		EndIf
	EndIf
	If Scene_RTSV_SQ01_Collectible_MarcsTerminalScene != None && !Scene_RTSV_SQ01_Collectible_MarcsTerminalScene.IsPlaying()
		Scene_RTSV_SQ01_Collectible_MarcsTerminalScene.Start()
	EndIf
EndFunction

Function Fragment_Stage_3225_Item_00()
	ObjectReference bunkerDoor = Alias_Door_BunkerDoor.GetReference()
	If bunkerDoor != None
		bunkerDoor.Lock(False)
		If bunkerDoor.GetOpenState() == 1
			SetStage(3230)
		Else
			RegisterForRemoteEvent(bunkerDoor, "OnOpen")
			bunkerDoor.SetOpen(True)
		EndIf
	EndIf
EndFunction

Event ObjectReference.OnOpen(ObjectReference akSender, ObjectReference akActionRef)
	If IsRunning() && akSender == Alias_Door_BunkerDoor.GetReference() && IsStageDone(3225) && !IsStageDone(3230)
		SetStage(3230)
	EndIf
EndEvent

Function Fragment_Stage_3230_Item_00()
	ObjectReference bunkerDoor = Alias_Door_BunkerDoor.GetReference()
	If bunkerDoor != None
		UnregisterForRemoteEvent(bunkerDoor, "OnOpen")
	EndIf
	Actor marcs = Alias_Actor_Marcs.GetActorReference()
	If marcs != None
		marcs.EvaluatePackage()
	EndIf
EndFunction

Function Fragment_Stage_3300_Item_00()
	SetObjectiveCompleted(50)
	SetObjectiveDisplayed(55)
	If Scene_RTSV_SQ01_Collectible_MarcsFinalScene != None && !Scene_RTSV_SQ01_Collectible_MarcsFinalScene.IsPlaying()
		Scene_RTSV_SQ01_Collectible_MarcsFinalScene.Start()
	EndIf
EndFunction

Function Fragment_Stage_3400_Item_00()
	SetObjectiveCompleted(55)
	SetStage(3700)
EndFunction

Function Fragment_Stage_3500_Item_00()
	SetObjectiveCompleted(55)
	SetObjectiveDisplayed(60)
	SetObjectiveDisplayed(70)
	Actor playerRef = Game.GetPlayer()
	RegisterForRemoteEvent(playerRef, "OnLocationChange")
	Actor marcs = Alias_Actor_Marcs.GetActorReference()
	If marcs != None
		marcs.SetEssential(False)
		marcs.StartCombat(playerRef)
	EndIf
EndFunction

Event Actor.OnLocationChange(Actor akSender, Location akOldLoc, Location akNewLoc)
	If !IsRunning() || akSender != Game.GetPlayer() || !IsStageDone(3500) || IsStageDone(3550) || IsStageDone(3600)
		Return
	EndIf
	LocationAlias house = GetAlias(4) as LocationAlias
	Actor marcs = Alias_Actor_Marcs.GetActorReference()
	If marcs != None && !marcs.IsDead() && house != None && akOldLoc != None && akOldLoc == house.GetLocation() && akNewLoc != akOldLoc
		SetStage(3600)
	EndIf
EndEvent

Function Fragment_Stage_3550_Item_00()
	If !IsStageDone(3700)
		SetObjectiveCompleted(60)
		SetObjectiveDisplayed(70, False)
		Game.GetPlayer().SetValue(MarcsKilled, 1.0)
		SetStage(3700)
	EndIf
EndFunction

Function Fragment_Stage_3600_Item_00()
	If !IsStageDone(3550) && !IsStageDone(3700)
		SetObjectiveCompleted(70)
		SetObjectiveDisplayed(60, False)
		Actor marcs = Alias_Actor_Marcs.GetActorReference()
		If marcs != None
			marcs.StopCombat()
		EndIf
		SetStage(3700)
	EndIf
EndFunction

Function Fragment_Stage_3700_Item_00()
	; QuestRewards receives stage 3700 in a separate OnStageSet event.
	StartTimer(1.0, 3700)
EndFunction

Event OnTimer(Int aiTimerID)
	If aiTimerID == 3700 && IsRunning() && IsStageDone(3700) && !IsStageDone(9000)
		SetStage(9000)
	EndIf
EndEvent

Function Fragment_Stage_5001_Item_00()
	If MarcsTalkMessage != None && !IsStageDone(3200)
		MarcsTalkMessage.Show()
	EndIf
EndFunction

Function Fragment_Stage_5008_Item_00()
	If MarcsTalkMessage != None && !IsStageDone(3200)
		MarcsTalkMessage.Show()
	EndIf
EndFunction

Function Fragment_Stage_5011_Item_00()
	If MarcsTalkMessage != None && !IsStageDone(3200)
		MarcsTalkMessage.Show()
	EndIf
EndFunction

Function Fragment_Stage_9000_Item_00()
	CompleteAllObjectives()
	Stop()
EndFunction

Event OnQuestShutdown()
	CancelTimer(3700)
	UnregisterForAllRemoteEvents()
EndEvent
