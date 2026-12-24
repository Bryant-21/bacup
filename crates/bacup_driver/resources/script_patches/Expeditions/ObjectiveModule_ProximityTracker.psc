Event OnQuestInit()
	EnsureLocalModuleLocation()
	InitializeLocalTrackerStages()
	Actor playerRef = Game.GetPlayer()
	If playerRef != None
		If ModuleExpeditionTeam_RefCollAlias != None && ModuleExpeditionTeam_RefCollAlias.Find(playerRef) < 0
			ModuleExpeditionTeam_RefCollAlias.AddRef(playerRef)
		EndIf
		RegisterForRemoteEvent(playerRef, "OnPlayerLoadGame")
	EndIf
	PrepareNextLocalSignalSet()
EndEvent

Function EnsureLocalModuleLocation()
	LocationAlias moduleLocation = GetAlias(3) as LocationAlias
	Actor playerRef = Game.GetPlayer()
	If moduleLocation != None && playerRef != None
		Location currentLocation = playerRef.GetCurrentLocation()
		If currentLocation != None && moduleLocation.GetLocation() != currentLocation
			moduleLocation.ForceLocationTo(currentLocation)
		EndIf
	EndIf
EndFunction

Event OnQuestShutdown()
	UnregisterForAllEvents()
	AllPendingTargets.Clear()
EndEvent

Event Actor.OnPlayerLoadGame(Actor akSender)
	If akSender == Game.GetPlayer() && !IsStageDone(GetCompleteStage())
		If AllPendingTargets == None || AllPendingTargets.Length == 0
			PrepareNextLocalSignalSet()
		Else
			RegisterLocalSignalTargets()
		EndIf
	EndIf
EndEvent

Event ObjectReference.OnActivate(ObjectReference akSender, ObjectReference akActivator)
	If akActivator == Game.GetPlayer()
		HandleLocalSignalTarget(akSender)
	EndIf
EndEvent

Event ObjectReference.OnTriggerEnter(ObjectReference akSender, ObjectReference akActionRef)
	If akActionRef == Game.GetPlayer()
		HandleLocalSignalTarget(akSender)
	EndIf
EndEvent

Function InitializeLocalTrackerStages()
	If !IsStageDone(GetWaitingStage())
		SetStage(GetWaitingStage())
	EndIf
	If !IsStageDone(GetActiveStage())
		SetStage(GetActiveStage())
	EndIf
	SetObjectiveCompleted(200, True)
	SetObjectiveDisplayed(TrackerObjID, True)
	SignalTransmitter = Transmitter_Alias.GetReference()
	If SignalTransmitter != None
		SignalTransmitter.EnableNoWait()
	EndIf
	TargetSetsTrackedDown = 0
	TargetSetsTotal = 0
	If SignalTargetSets != None
		TargetSetsTotal = SignalTargetSets.Length
	EndIf
	; FO4 keeps these counts between runs and several missions share this module.
	Int setIndex = 0
	While setIndex < TargetSetsTotal
		SignalTargetSets[setIndex].SetTargetsTrackedDown = 0
		setIndex += 1
	EndWhile
	If NumRandomTargetSets > 0 && NumRandomTargetSets < TargetSetsTotal
		TargetSetsTotal = NumRandomTargetSets
	EndIf
	ConfigurePittSignalTargets()
EndFunction

Function ConfigurePittSignalTargets()
	LocationAlias area = GetAlias(3) as LocationAlias
	If area == None || area.GetLocation() == None || SignalTargetSets == None
		Return
	EndIf
	Location currentArea = area.GetLocation()
	Int slot = 0
	If currentArea == Game.GetFormFromFile(0x6274EA, "SeventySix.esm") as Location && SignalTargetSets.Length >= 4
		; The Foundry uses two different dead drops from four sets.
		TargetSetsTotal = 2
		XPD_ObjMod_ProximityTracker_ObjectTracked_Message = Game.GetFormFromFile(0x65730D, "SeventySix.esm") as Message
		While slot < TargetSetsTotal
			Int choice = Utility.RandomInt(slot, 3)
			SignalTargetData chosen = SignalTargetSets[choice]
			SignalTargetSets[choice] = SignalTargetSets[slot]
			SignalTargetSets[slot] = chosen
			chosen.NumRandomTargets = 1
			chosen.DisableActivatorOnActivation = True
			chosen.PlayMessageOnActivation = True
			slot += 1
		EndWhile
	ElseIf currentArea == Game.GetFormFromFile(0x64828C, "SeventySix.esm") as Location && SignalTargetSets.Length >= 3
		TargetSetsTotal = 3
		Keyword hazardLink = Game.GetFormFromFile(0x65B1D0, "SeventySix.esm") as Keyword
		Explosion neutralize = Game.GetFormFromFile(0x65B1CF, "SeventySix.esm") as Explosion
		While slot < TargetSetsTotal
			SignalTargetData row = SignalTargetSets[slot]
			row.NumRandomTargets = 1
			row.PlayMessageOnActivation = True
			row.EnableLinkedRefOnSelection = hazardLink
			row.DisableLinkedRefOnActivation = hazardLink
			row.ExplosionToPlaceOnActivation = neutralize
			slot += 1
		EndWhile
	EndIf
EndFunction

Function PrepareNextLocalSignalSet()
	If IsStageDone(GetCompleteStage()) || SignalTargetSets == None
		Return
	EndIf
	While TargetSetsTrackedDown < TargetSetsTotal
		SignalTargetData setData = SignalTargetSets[TargetSetsTrackedDown]
		If setData.SignalTargets_RefColAlias != None && setData.SignalTargets_RefColAlias.GetCount() > 0
			If setData.StageToSetOnSetPrepared >= 0 && !IsStageDone(setData.StageToSetOnSetPrepared)
				SetStage(setData.StageToSetOnSetPrepared)
			EndIf
			If setData.StageToSetOnSetActive >= 0 && !IsStageDone(setData.StageToSetOnSetActive)
				SetStage(setData.StageToSetOnSetActive)
			EndIf
			If setData.StageToSetOnSetActive >= 0
				SetObjectiveDisplayed(setData.StageToSetOnSetActive, True)
			EndIf
			AllPendingTargets = new ObjectReference[0]
			Int targetLimit = setData.SignalTargets_RefColAlias.GetCount()
			If setData.NumRandomTargets > 0 && setData.NumRandomTargets < targetLimit
				targetLimit = setData.NumRandomTargets
			EndIf
			Int targetIndex = 0
			If setData.NumRandomTargets == 1
				targetIndex = Utility.RandomInt(0, setData.SignalTargets_RefColAlias.GetCount() - 1)
				targetLimit = targetIndex + 1
			EndIf
			While targetIndex < targetLimit
				ObjectReference targetRef = setData.SignalTargets_RefColAlias.GetAt(targetIndex)
				If targetRef != None && targetIndex >= setData.SetTargetsTrackedDown
					targetRef.EnableNoWait()
					If setData.EnableLinkedRefOnSelection != None
						ObjectReference linkedRef = targetRef.GetLinkedRef(setData.EnableLinkedRefOnSelection)
						If linkedRef != None
							linkedRef.EnableNoWait()
						EndIf
					EndIf
					AllPendingTargets.Add(targetRef)
				EndIf
				targetIndex += 1
			EndWhile
			If AllPendingTargets.Length > 0
				RegisterLocalSignalTargets()
				Return
			EndIf
			CompleteCurrentLocalSignalSet()
		Else
			TargetSetsTrackedDown += 1
		EndIf
	EndWhile
	SetObjectiveCompleted(TrackerObjID, True)
	SetStage(GetCompleteStage())
EndFunction

Function RegisterLocalSignalTargets()
	Int targetIndex = 0
	While AllPendingTargets != None && targetIndex < AllPendingTargets.Length
		ObjectReference targetRef = AllPendingTargets[targetIndex]
		If targetRef != None
			RegisterForRemoteEvent(targetRef, "OnActivate")
			RegisterForRemoteEvent(targetRef, "OnTriggerEnter")
		EndIf
		targetIndex += 1
	EndWhile
EndFunction

Function HandleLocalSignalTarget(ObjectReference targetRef)
	If IsStageDone(GetCompleteStage()) || AllPendingTargets == None
		Return
	EndIf
	Int pendingIndex = AllPendingTargets.Find(targetRef)
	If pendingIndex < 0
		Return
	EndIf

	AllPendingTargets.Remove(pendingIndex)
	SignalTargetData setData = SignalTargetSets[TargetSetsTrackedDown]
	setData.SetTargetsTrackedDown += 1
	If setData.PlayMessageOnActivation && XPD_ObjMod_ProximityTracker_ObjectTracked_Message != None
		XPD_ObjMod_ProximityTracker_ObjectTracked_Message.Show()
	EndIf
	If setData.ExplosionToPlaceOnActivation != None
		targetRef.PlaceAtMe(setData.ExplosionToPlaceOnActivation)
	EndIf
	If setData.DisableLinkedRefOnActivation != None
		ObjectReference linkedRef = targetRef.GetLinkedRef(setData.DisableLinkedRefOnActivation)
		If linkedRef != None
			linkedRef.DisableNoWait()
		EndIf
	EndIf
	If setData.DisableActivatorOnActivation
		targetRef.DisableNoWait()
	EndIf
	If AllPendingTargets.Length == 0
		CompleteCurrentLocalSignalSet()
		PrepareNextLocalSignalSet()
	EndIf
EndFunction

Function CompleteCurrentLocalSignalSet()
	If SignalTargetSets == None || TargetSetsTrackedDown < 0 || TargetSetsTrackedDown >= SignalTargetSets.Length
		Return
	EndIf
	SignalTargetData setData = SignalTargetSets[TargetSetsTrackedDown]
	If setData.SetTrackedDownDoneStage >= 0 && !IsStageDone(setData.SetTrackedDownDoneStage)
		SetStage(setData.SetTrackedDownDoneStage)
	EndIf
	If setData.StageToSetOnSetActive >= 0
		SetObjectiveCompleted(setData.StageToSetOnSetActive, True)
	EndIf
	TargetSetsTrackedDown += 1
EndFunction
