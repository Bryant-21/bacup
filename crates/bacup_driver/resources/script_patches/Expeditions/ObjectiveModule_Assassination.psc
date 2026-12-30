Event OnQuestInit()
	AssassinationSetLeader_Alias.Clear()
	CurrentTerritory_Alias.Clear()
	InitializeLocalAssassinationStages()
	Actor playerRef = Game.GetPlayer()
	If playerRef != None
		If ModuleExpeditionTeam_RefCollAlias != None && ModuleExpeditionTeam_RefCollAlias.Find(playerRef) < 0
			ModuleExpeditionTeam_RefCollAlias.AddRef(playerRef)
		EndIf
		RegisterForRemoteEvent(playerRef, "OnPlayerLoadGame")
	EndIf
	PrepareLocalAssassination()
EndEvent

Event OnQuestShutdown()
	CancelTimer(1)
	UnregisterForAllEvents()
EndEvent

Event Actor.OnPlayerLoadGame(Actor akSender)
	If akSender == Game.GetPlayer() && !IsStageDone(GetCompleteStage())
		PrepareLocalAssassination()
	EndIf
EndEvent

Event Actor.OnDeath(Actor akSender, Actor akKiller)
	ObjectReference leaderRef = AssassinationSetLeader_Alias.GetReference()
	If akSender == leaderRef
		CompleteLocalAssassination()
	EndIf
EndEvent

Function InitializeLocalAssassinationStages()
	If !IsStageDone(GetWaitingStage())
		SetStage(GetWaitingStage())
	EndIf
	If !IsStageDone(GetActiveStage())
		SetStage(GetActiveStage())
	EndIf
EndFunction

Function PrepareLocalAssassination()
	If IsStageDone(GetCompleteStage()) || AssassinationSets == None
		Return
	EndIf
	SetObjectiveCompleted(200, True)
	CurrentAssassinationSet = 0
	While CurrentAssassinationSet < AssassinationSets.Length && IsStageDone(AssassinationSets[CurrentAssassinationSet].AssassinationTargetKilledStage)
		CurrentAssassinationSet += 1
	EndWhile
	If CurrentAssassinationSet >= AssassinationSets.Length
		SetStage(GetCompleteStage())
		Return
	EndIf

	Actor leaderRef = AssassinationSetLeader_Alias.GetReference() as Actor
	If leaderRef == None
		leaderRef = SpawnLocalAssassinationLeader(AssassinationSets[CurrentAssassinationSet])
		If leaderRef == None
			StartTimer(2.0, 1)
			Return
		EndIf
		AssassinationSetLeader_Alias.ForceRefTo(leaderRef)
	EndIf
	RegisterForRemoteEvent(leaderRef, "OnDeath")
	Int spawnedStage = AssassinationSets[CurrentAssassinationSet].AssassinationTargetSpawnedStage
	If !IsStageDone(spawnedStage)
		SetStage(spawnedStage)
	EndIf
	SetObjectiveDisplayed(spawnedStage, True)
	If leaderRef.IsDead()
		CompleteLocalAssassination()
	EndIf
EndFunction

Actor Function SpawnLocalAssassinationLeader(AssassinationSetData setData)
	Int territoryCount = Territories_RefCollAlias.GetCount()
	EWS_Script = (Self as Quest) as defaultquestencounterwavescript
	If territoryCount == 0 || EWS_Script == None
		Return None
	EndIf
	Int choice = Utility.RandomInt(0, territoryCount - 1)
	If Territories_RefCollAlias.GetAt(choice) == CurrentTerritory_Alias.GetReference()
		choice = (choice + 1) % territoryCount
	EndIf
	CurrentTerritory_Alias.ForceRefTo(Territories_RefCollAlias.GetAt(choice))
	AssassinationSetFollowers_RefCollAlias.RemoveAll()
	Return EWS_Script.SpawnWaveLeader(setData.WaveIndex, AssassinationSetFollowers_RefCollAlias)
EndFunction

Function CompleteLocalAssassination()
	If IsStageDone(GetCompleteStage()) || CurrentAssassinationSet >= AssassinationSets.Length
		Return
	EndIf
	AssassinationSetData setData = AssassinationSets[CurrentAssassinationSet]
	AssassinationSetLeader_Alias.Clear()
	If !IsStageDone(setData.AssassinationTargetKilledStage)
		SetStage(setData.AssassinationTargetKilledStage)
	EndIf
	SetObjectiveCompleted(setData.AssassinationTargetSpawnedStage, True)
	If XPD_ObjMod_Assassination_TargetAssassinated_Message != None
		XPD_ObjMod_Assassination_TargetAssassinated_Message.Show()
	EndIf
	PrepareLocalAssassination()
EndFunction

Event OnTimer(Int aiTimerID)
	If aiTimerID == 1 && IsRunning()
		PrepareLocalAssassination()
	EndIf
EndEvent
