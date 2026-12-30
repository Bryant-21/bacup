Event OnQuestInit()
	InitializeLocalDestructionStages()
	Actor playerRef = Game.GetPlayer()
	If playerRef != None
		RegisterForRemoteEvent(playerRef, "OnPlayerLoadGame")
	EndIf
	PrepareLocalDestructionSets()
EndEvent

Event OnQuestShutdown()
	UnregisterForAllEvents()
EndEvent

Event Actor.OnPlayerLoadGame(Actor akSender)
	If akSender == Game.GetPlayer() && !IsStageDone(GetCompleteStage())
		PrepareLocalDestructionSets()
	EndIf
EndEvent

Event ObjectReference.OnDestructionStageChanged(ObjectReference akSender, Int aiOldStage, Int aiCurrentStage)
	ReconcileLocalDestructionSets()
EndEvent

Event ObjectReference.OnActivate(ObjectReference akSender, ObjectReference akActivator)
	If akActivator == Game.GetPlayer()
		ReconcileLocalDestructionSets()
	EndIf
EndEvent

Function InitializeLocalDestructionStages()
	If !IsStageDone(GetWaitingStage())
		SetStage(GetWaitingStage())
	EndIf
	If !IsStageDone(GetActiveStage())
		SetStage(GetActiveStage())
	EndIf
	SetObjectiveCompleted(200, True)
EndFunction

Function PrepareLocalDestructionSets()
	If IsStageDone(GetCompleteStage()) || DestructionSets == None
		Return
	EndIf
	Int setLimit = GetLocalDestructionSetLimit()
	Int setIndex = 0
	Int selectedSets = 0
	While setIndex < DestructionSets.Length && selectedSets < setLimit
		DestructionSetData setData = DestructionSets[setIndex]
		If setData.DestructibleObjects != None && setData.DestructibleObjects.GetCount() > 0
			selectedSets += 1
			Int objectLimit = setData.DestructibleObjects.GetCount()
			If setData.NumObjectsToEnable > 0 && setData.NumObjectsToEnable < objectLimit
				objectLimit = setData.NumObjectsToEnable
			EndIf
			setData.NumGoal = setData.NumObjectsToDestroy
			If setData.NumGoal <= 0 || setData.NumGoal > objectLimit
				setData.NumGoal = objectLimit
			EndIf
			Int objectIndex = 0
			While objectIndex < objectLimit
				ObjectReference destructibleRef = setData.DestructibleObjects.GetAt(objectIndex)
				If destructibleRef != None
					destructibleRef.EnableNoWait()
					RegisterForRemoteEvent(destructibleRef, "OnDestructionStageChanged")
					RegisterForRemoteEvent(destructibleRef, "OnActivate")
				EndIf
				objectIndex += 1
			EndWhile
			If setData.StageToSetOnThisSetActive >= 0 && !IsStageDone(setData.StageToSetOnThisSetActive)
				SetStage(setData.StageToSetOnThisSetActive)
			EndIf
			If setData.StageToSetOnThisSetActive >= 0
				SetObjectiveDisplayed(setData.StageToSetOnThisSetActive, True)
			EndIf
		EndIf
		setIndex += 1
	EndWhile
	ReconcileLocalDestructionSets()
EndFunction

Function ReconcileLocalDestructionSets()
	If IsStageDone(GetCompleteStage()) || DestructionSets == None
		Return
	EndIf
	DestructionSetsComplete = 0
	Int setLimit = GetLocalDestructionSetLimit()
	Int setIndex = 0
	Int selectedSets = 0
	While setIndex < DestructionSets.Length && selectedSets < setLimit
		DestructionSetData setData = DestructionSets[setIndex]
		If setData.DestructibleObjects != None && setData.DestructibleObjects.GetCount() > 0
			selectedSets += 1
			setData.NumDestroyed = CountDestroyedLocalObjects(setData)
			B21:QuestVariables.Show(Self, setData.DestObjs_Destroyed_TxtVar, setData.NumDestroyed)
			B21:QuestVariables.Show(Self, setData.DestObjs_Goal_TxtVar, setData.NumGoal)
			Int remainingCount = setData.NumGoal - setData.NumDestroyed
			If remainingCount <= setData.ShowDirectQTsWhenXnumRemaining && setData.StageToSetOnXnumRemaining >= 0 && !IsStageDone(setData.StageToSetOnXnumRemaining)
				SetStage(setData.StageToSetOnXnumRemaining)
			EndIf
			If setData.NumGoal > 0 && setData.NumDestroyed >= setData.NumGoal
				If setData.StageToSetOnComplete >= 0 && !IsStageDone(setData.StageToSetOnComplete)
					SetStage(setData.StageToSetOnComplete)
				EndIf
				If setData.StageToSetOnThisSetActive >= 0
					SetObjectiveCompleted(setData.StageToSetOnThisSetActive, True)
				EndIf
				DestructionSetsComplete += 1
			EndIf
		EndIf
		setIndex += 1
	EndWhile
	If setLimit > 0 && DestructionSetsComplete >= setLimit
		SetStage(GetCompleteStage())
	EndIf
EndFunction

Int Function CountDestroyedLocalObjects(DestructionSetData setData)
	Int destroyedCount = 0
	Int objectLimit = setData.DestructibleObjects.GetCount()
	If setData.NumObjectsToEnable > 0 && setData.NumObjectsToEnable < objectLimit
		objectLimit = setData.NumObjectsToEnable
	EndIf
	Int objectIndex = 0
	While objectIndex < objectLimit
		ObjectReference destructibleRef = setData.DestructibleObjects.GetAt(objectIndex)
		If destructibleRef != None && (destructibleRef.IsDestroyed() || destructibleRef.IsDisabled())
			destroyedCount += 1
		EndIf
		objectIndex += 1
	EndWhile
	Return destroyedCount
EndFunction

Int Function GetLocalDestructionSetLimit()
	Int validCount = 0
	Int setIndex = 0
	While DestructionSets != None && setIndex < DestructionSets.Length
		DestructionSetData setData = DestructionSets[setIndex]
		If setData.DestructibleObjects != None && setData.DestructibleObjects.GetCount() > 0
			validCount += 1
		EndIf
		setIndex += 1
	EndWhile
	Int requestedSets = NumSetsToDestroy
	If requestedSets > 0 && requestedSets < validCount
		validCount = requestedSets
	EndIf
	Return validCount
EndFunction
