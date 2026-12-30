Event OnQuestInit()
	InitializeLocalPrisonStages()
	ChooseLocalPrisonDoors()
	Actor playerRef = Game.GetPlayer()
	If playerRef != None
		If ModuleExpeditionTeam_RefCollAlias != None && ModuleExpeditionTeam_RefCollAlias.Find(playerRef) < 0
			ModuleExpeditionTeam_RefCollAlias.AddRef(playerRef)
		EndIf
		RegisterForRemoteEvent(playerRef, "OnPlayerLoadGame")
	EndIf
	ResetDoorKeyInventoryListener(playerRef)
	ReconcileLocalPrisonState()
EndEvent

Function ResetDoorKeyInventoryListener(Actor playerRef)
	RemoveAllInventoryEventFilters()
	If playerRef != None
		UnregisterForRemoteEvent(playerRef, "OnItemAdded")
		If DoorKey != None
			AddInventoryEventFilter(DoorKey)
			RegisterForRemoteEvent(playerRef, "OnItemAdded")
		EndIf
	EndIf
EndFunction

Event OnQuestShutdown()
	CancelTimer(1)
	CloseLocalPrisonDoors()
	Int prisonerIndex = PrisonersRefCollection.GetCount() - 1
	While prisonerIndex >= 0
		ObjectReference prisonerRef = PrisonersRefCollection.GetAt(prisonerIndex)
		If prisonerRef != None
			prisonerRef.DisableNoWait()
			prisonerRef.Delete()
		EndIf
		prisonerIndex -= 1
	EndWhile
	PrisonersRefCollection.RemoveAll()
	UnregisterForAllEvents()
	RemoveAllInventoryEventFilters()
EndEvent

Event Actor.OnPlayerLoadGame(Actor akSender)
	If akSender == Game.GetPlayer() && !IsStageDone(GetCompleteStage())
		ResetDoorKeyInventoryListener(akSender)
		ReconcileLocalPrisonState()
	EndIf
EndEvent

Event ObjectReference.OnItemAdded(ObjectReference akSender, Form akBaseItem, Int aiItemCount, ObjectReference akItemReference, ObjectReference akSourceContainer)
	If akSender == Game.GetPlayer() && akBaseItem == DoorKey
		ReconcileLocalPrisonState()
	EndIf
EndEvent

Event Actor.OnDeath(Actor akSender, Actor akKiller)
	If akSender == JailorEnemy_Alias.GetReference()
		ReconcileLocalPrisonState()
	EndIf
EndEvent

Event ObjectReference.OnActivate(ObjectReference akSender, ObjectReference akActivator)
	If akActivator == Game.GetPlayer() && IsStageDone(PlayersHaveKeyStage) && !akSender.HasKeyword(XPD_ObjMod_FreePrisoners_DoorOpen_Keyword)
		OpenLocalPrisonDoor(akSender)
	EndIf
EndEvent

Function InitializeLocalPrisonStages()
	If !IsStageDone(GetWaitingStage())
		SetStage(GetWaitingStage())
	EndIf
	If !IsStageDone(GetActiveStage())
		SetStage(GetActiveStage())
	EndIf
	SetObjectiveCompleted(200, True)
	SetObjectiveDisplayed(300, True)
EndFunction

Function ReconcileLocalPrisonState()
	If IsStageDone(GetCompleteStage())
		Return
	EndIf

	JailorEnemy = JailorEnemy_Alias.GetReference() as Actor
	If JailorEnemy == None && !IsStageDone(JailorDeadStage)
		SpawnLocalJailor()
	EndIf
	If JailorEnemy != None
		If IsStageDone(JailorFoundStage)
			SetObjectiveCompleted(300, True)
			SetObjectiveDisplayed(400, True)
		ElseIf !JailorEnemy.IsDead()
			RegisterForDistanceLessThanEvent(Game.GetPlayer(), JailorEnemy, JailorDistanceToFind)
		EndIf
		If JailorEnemy.IsDead()
			If !IsStageDone(JailorDeadStage)
				SetStage(JailorDeadStage)
			EndIf
			SetObjectiveCompleted(300, True)
			SetObjectiveCompleted(400, True)
			SetObjectiveDisplayed(500, True)
		Else
			Actor playerRef = Game.GetPlayer()
			If DoorKey != None && JailorEnemy.GetItemCount(DoorKey) == 0 && (playerRef == None || playerRef.GetItemCount(DoorKey) == 0)
				JailorEnemy.AddItem(DoorKey, 1, True)
			EndIf
			RegisterForRemoteEvent(JailorEnemy, "OnDeath")
		EndIf
	EndIf

	Actor playerRef = Game.GetPlayer()
	If playerRef != None && DoorKey != None && playerRef.GetItemCount(DoorKey) > 0
		If !IsStageDone(PlayersHaveKeyStage)
			SetStage(PlayersHaveKeyStage)
		EndIf
		SetObjectiveCompleted(500, True)
		SetObjectiveDisplayed(600, True)
	EndIf
	ReconcileLocalPrisonDoors()
EndFunction

Function SpawnLocalJailor()
	Int poolCount = JailorSCM_Pool_RefColAlias.GetCount()
	If JailorSCM_Alias.GetReference() == None && poolCount > 0
		JailorSCM_Alias.ForceRefTo(JailorSCM_Pool_RefColAlias.GetAt(Utility.RandomInt(0, poolCount - 1)))
	EndIf
	EWS_Script = (Self as Quest) as defaultquestencounterwavescript
	If EWS_Script != None
		JailorEnemy = EWS_Script.SpawnWaveLeader(JailorWaveIndex, JailorFollowers_RefColAlias)
	EndIf
	If JailorEnemy != None
		JailorEnemy_Alias.ForceRefTo(JailorEnemy)
	Else
		StartTimer(2.0, 1)
	EndIf
EndFunction

Event OnTimer(Int aiTimerID)
	If aiTimerID == 1 && IsRunning()
		ReconcileLocalPrisonState()
	EndIf
EndEvent

Event OnDistanceLessThan(ObjectReference akObj1, ObjectReference akObj2, Float afDistance)
	If !IsStageDone(JailorFoundStage)
		SetStage(JailorFoundStage)
		ReconcileLocalPrisonState()
	EndIf
EndEvent

; The placed doors start hidden and open like any two-state activator, so the key is this script's to check.
Function ChooseLocalPrisonDoors()
	CloseLocalPrisonDoors()
	Int doorCount = PrisonDoors_RefColAlias.GetCount()
	DoorsUnlocked = 0
	DoorsToUnlockTotal = doorCount
	If NumRandomPrisons > 0 && NumRandomPrisons < doorCount
		DoorsToUnlockTotal = NumRandomPrisons
	EndIf
	Int missing = DoorsToUnlockTotal
	Int doorIndex = 0
	While doorIndex < doorCount && missing > 0
		ObjectReference prisonDoor = PrisonDoors_RefColAlias.GetAt(doorIndex)
		If prisonDoor != None && Utility.RandomInt(1, doorCount - doorIndex) <= missing
			prisonDoor.BlockActivation(True, True)
			prisonDoor.Enable()
			PlaceLocalPrisoners(prisonDoor)
			missing -= 1
		EndIf
		doorIndex += 1
	EndWhile
EndFunction

Function CloseLocalPrisonDoors()
	Int doorIndex = 0
	While doorIndex < PrisonDoors_RefColAlias.GetCount()
		ObjectReference prisonDoor = PrisonDoors_RefColAlias.GetAt(doorIndex)
		If prisonDoor != None
			prisonDoor.RemoveKeyword(XPD_ObjMod_FreePrisoners_HasKey_Keyword)
			prisonDoor.RemoveKeyword(XPD_ObjMod_FreePrisoners_DoorOpen_Keyword)
			prisonDoor.DisableNoWait()
			Default2StateActivator doorState = prisonDoor as Default2StateActivator
			If doorState != None && doorState.isOpen
				doorState.SetOpenNoWait(False)
			EndIf
		EndIf
		doorIndex += 1
	EndWhile
EndFunction

Function ReconcileLocalPrisonDoors()
	If IsStageDone(GetCompleteStage())
		Return
	EndIf
	DoorsUnlocked = 0
	Int doorIndex = 0
	While doorIndex < PrisonDoors_RefColAlias.GetCount()
		ObjectReference prisonDoor = PrisonDoors_RefColAlias.GetAt(doorIndex)
		If prisonDoor != None && prisonDoor.IsEnabled()
			If prisonDoor.HasKeyword(XPD_ObjMod_FreePrisoners_DoorOpen_Keyword)
				DoorsUnlocked += 1
			Else
				RegisterForRemoteEvent(prisonDoor, "OnActivate")
				If IsStageDone(PlayersHaveKeyStage)
					prisonDoor.AddKeyword(XPD_ObjMod_FreePrisoners_HasKey_Keyword)
					prisonDoor.BlockActivation(False)
				EndIf
			EndIf
		EndIf
		doorIndex += 1
	EndWhile

	B21:QuestVariables.Show(Self, DoorsUnlockedTextVariable, DoorsUnlocked)
	B21:QuestVariables.Show(Self, DoorsToUnlockTotalTextVariable, DoorsToUnlockTotal)
	If DoorsToUnlockTotal > 0 && DoorsUnlocked >= DoorsToUnlockTotal
		SetObjectiveCompleted(600, True)
		SetStage(GetCompleteStage())
	EndIf
EndFunction

Function OpenLocalPrisonDoor(ObjectReference prisonDoor)
	prisonDoor.AddKeyword(XPD_ObjMod_FreePrisoners_DoorOpen_Keyword)
	FreeLocalPrisoners(prisonDoor)
	ReconcileLocalPrisonDoors()
	Default2StateActivator doorState = prisonDoor as Default2StateActivator
	Utility.Wait(0.5)
	prisonDoor.BlockActivation(True, True)
	If doorState != None && !doorState.isOpen
		doorState.SetOpenNoWait(True)
	EndIf
EndFunction

Function PlaceLocalPrisoners(ObjectReference prisonDoor)
	ObjectReference[] markers = prisonDoor.GetRefsLinkedToMe(XPD_ObjMod_FreePrisoners_LinkPrisonerMarker_Keyword)
	ObjectReference[] furniture = prisonDoor.GetRefsLinkedToMe(XPD_ObjMod_FreePrisoners_LinkPrisonFurniture_Keyword)
	If furniture.Length == 0
		furniture = prisonDoor.GetRefsLinkedToMe(XPD_ObjMod_FreePrisoners_LinkPrisonerToFurniture_Keyword)
	EndIf
	Int markerIndex = 0
	While markerIndex < markers.Length
		Actor prisonerRef = markers[markerIndex].PlaceAtMe(PrisonerBase, 1, True) as Actor
		If prisonerRef != None
			prisonerRef.SetLinkedRef(prisonDoor, XPD_ObjMod_FreePrisoners_LinkPrisoner_Keyword)
			If markerIndex < furniture.Length
				prisonerRef.SetLinkedRef(furniture[markerIndex], XPD_ObjMod_FreePrisoners_LinkPrisonerToFurniture_Keyword)
			EndIf
			prisonerRef.AddToFaction(CaptiveFaction)
			prisonerRef.AddKeyword(XPD_ObjMod_FreePrisoners_PrisonerImprisoned_Keyword)
			PrisonersRefCollection.AddRef(prisonerRef)
		EndIf
		markerIndex += 1
	EndWhile
EndFunction

Function FreeLocalPrisoners(ObjectReference prisonDoor)
	Int prisonerIndex = 0
	While prisonerIndex < PrisonersRefCollection.GetCount()
		Actor prisonerRef = PrisonersRefCollection.GetActorAt(prisonerIndex)
		If prisonerRef != None && prisonerRef.GetLinkedRef(XPD_ObjMod_FreePrisoners_LinkPrisoner_Keyword) == prisonDoor
			prisonerRef.RemoveFromFaction(CaptiveFaction)
			prisonerRef.RemoveKeyword(XPD_ObjMod_FreePrisoners_PrisonerImprisoned_Keyword)
			prisonerRef.AddKeyword(XPD_ObjMod_FreePrisoners_PrisonerFreed_Keyword)
			prisonerRef.EvaluatePackage()
		EndIf
		prisonerIndex += 1
	EndWhile
EndFunction
