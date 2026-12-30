Event OnQuestInit()
	ResetLocalDeposits()
	InitializeLocalGatherStages()
	RebuildLocalItemFilters()
	Actor playerRef = Game.GetPlayer()
	If playerRef != None
		If ModuleExpeditionTeam_RefCollAlias != None && ModuleExpeditionTeam_RefCollAlias.Find(playerRef) < 0
			ModuleExpeditionTeam_RefCollAlias.AddRef(playerRef)
		EndIf
		RegisterForRemoteEvent(playerRef, "OnPlayerLoadGame")
		RegisterForRemoteEvent(playerRef, "OnItemAdded")
		RegisterForRemoteEvent(playerRef, "OnItemRemoved")
	EndIf
	PrepareLocalItemSets()
	StartTimer(5.0, 6431)
EndEvent

; FO4 keeps these rows between runs.
Function ResetLocalDeposits()
	Int slot = 0
	While ItemsToDepositStructArray != None && slot < ItemsToDepositStructArray.Length
		ItemsToDepositStructArray[slot].ItemsDeposited = False
		ItemsToDepositStructArray[slot].AllItemsGathered = False
		ItemsToDepositStructArray[slot].ItemsGathered = 0
		slot += 1
	EndWhile
EndFunction

Event OnTimer(Int aiTimerID)
	If aiTimerID == 6431 && IsRunning() && !IsStageDone(GetCompleteStage())
		StockLocalActors()
		StartTimer(5.0, 6431)
	EndIf
EndEvent

; FO76's server put these items on the wave actors.
Function StockLocalActors()
	Int setIndex = 0
	While setIndex < ItemsToDepositStructArray.Length
		ItemToDepositStruct row = ItemsToDepositStructArray[setIndex]
		Form item = row.ItemForm
		If !row.ItemsDeposited && row.ActorsToPopulate != None && item != None
			Int missing = row.ItemsToGatherTotal - Game.GetPlayer().GetItemCount(item)
			Int emptyHanded = 0
			Int index = 0
			While index < row.ActorsToPopulate.GetCount()
				Actor carrier = row.ActorsToPopulate.GetActorAt(index)
				If carrier != None
					Int carried = carrier.GetItemCount(item)
					missing -= carried
					If carried == 0 && !carrier.IsDead()
						emptyHanded += 1
					EndIf
				EndIf
				index += 1
			EndWhile
			index = 0
			While missing > 0 && emptyHanded > 0 && index < row.ActorsToPopulate.GetCount()
				Actor carrier = row.ActorsToPopulate.GetActorAt(index)
				If carrier != None && !carrier.IsDead() && carrier.GetItemCount(item) == 0
					; Rounded up, so a small wave still carries the whole total.
					Int share = (missing + emptyHanded - 1) / emptyHanded
					carrier.AddItem(item, share, True)
					missing -= share
					emptyHanded -= 1
				EndIf
				index += 1
			EndWhile
		EndIf
		setIndex += 1
	EndWhile
EndFunction

Event OnQuestShutdown()
	UnregisterForAllEvents()
	RemoveAllInventoryEventFilters()
EndEvent

Event Actor.OnPlayerLoadGame(Actor akSender)
	If akSender == Game.GetPlayer() && !IsStageDone(GetCompleteStage())
		RebuildLocalItemFilters()
		PrepareLocalItemSets()
	EndIf
EndEvent

Function RebuildLocalItemFilters()
	RemoveAllInventoryEventFilters()
	Int setIndex = 0
	While ItemsToDepositStructArray != None && setIndex < ItemsToDepositStructArray.Length
		Form itemFilter = ItemsToDepositStructArray[setIndex].ItemForm
		If itemFilter != None && !HasEarlierLocalItemFilter(itemFilter, setIndex)
			AddInventoryEventFilter(itemFilter)
		EndIf
		setIndex += 1
	EndWhile
EndFunction

Bool Function HasEarlierLocalItemFilter(Form itemFilter, Int beforeIndex)
	Int setIndex = 0
	While ItemsToDepositStructArray != None && setIndex < beforeIndex
		If ItemsToDepositStructArray[setIndex].ItemForm == itemFilter
			Return True
		EndIf
		setIndex += 1
	EndWhile
	Return False
EndFunction

Event ObjectReference.OnItemAdded(ObjectReference akSender, Form akBaseItem, Int aiItemCount, ObjectReference akItemReference, ObjectReference akSourceContainer)
	If akSender == Game.GetPlayer()
		ReconcileLocalItemCounts(akBaseItem)
	EndIf
EndEvent

Event ObjectReference.OnItemRemoved(ObjectReference akSender, Form akBaseItem, Int aiItemCount, ObjectReference akItemReference, ObjectReference akDestContainer)
	If akSender == Game.GetPlayer()
		ReconcileLocalItemCounts(akBaseItem)
	EndIf
EndEvent

Event ObjectReference.OnActivate(ObjectReference akSender, ObjectReference akActivator)
	If akActivator == Game.GetPlayer()
		DepositLocalItems(akSender)
	EndIf
EndEvent

Function InitializeLocalGatherStages()
	If !IsStageDone(GetWaitingStage())
		SetStage(GetWaitingStage())
	EndIf
	If !IsStageDone(GetActiveStage())
		SetStage(GetActiveStage())
	EndIf
	SetObjectiveCompleted(200, True)
	SetObjectiveDisplayed(300, True)
EndFunction

Function PrepareLocalItemSets()
	If IsStageDone(GetCompleteStage()) || ItemsToDepositStructArray == None
		Return
	EndIf

	ItemSetsGathered = 0
	ItemDepositsCompleted = 0
	EWS_Script = (Self as Quest) as defaultquestencounterwavescript
	If EWS_Script != None && Overall_EWS_Wave >= 0
		EWS_Script.StartEncounterWave(Overall_EWS_Wave)
	EndIf
	Int setIndex = 0
	While setIndex < ItemsToDepositStructArray.Length
		ItemToDepositStruct setData = ItemsToDepositStructArray[setIndex]
		If setData.ItemForm != None && setData.ItemsToGatherTotal > 0
			If setData.PlacedItemsToEnable != None
				setData.PlacedItemsToEnable.EnableAll()
			EndIf
			If setData.ContainersToPopulate != None
				setData.ContainersToPopulate.EnableAll()
				If !IsStageDone(setData.StageToSetOnItemsPrepared) && (setData.ItemForm == Game.GetFormFromFile(0x62B2D0, "SeventySix.esm") || setData.ItemForm == Game.GetFormFromFile(0x653200, "SeventySix.esm"))
					Int index = 0
					While index < setData.ContainersToPopulate.GetCount()
						ObjectReference containerRef = setData.ContainersToPopulate.GetAt(index)
						If containerRef != None && containerRef.GetItemCount(setData.ItemForm) == 0
							containerRef.AddItem(setData.ItemForm, 1, True)
						EndIf
						index += 1
					EndWhile
				EndIf
			EndIf
			If setData.ActorsToPopulate != None
				setData.ActorsToPopulate.EnableAll()
			EndIf
			If EWS_Script != None && setData.EWS_Wave >= 0
				EWS_Script.StartEncounterWave(setData.EWS_Wave)
			EndIf
			If setData.StageToSetOnItemsPrepared >= 0 && !IsStageDone(setData.StageToSetOnItemsPrepared)
				SetStage(setData.StageToSetOnItemsPrepared)
			EndIf
			If !setData.ItemsDeposited
				SetObjectiveDisplayed(setData.StageToSetOnItemsPrepared, True)
			EndIf
			ObjectReference depositPoint = setData.DepositPointAlias.GetReference()
			If depositPoint != None
				If !setData.ItemsDeposited && !IsStageDone(setData.StageToSetOnItemsDeposited)
					depositPoint.EnableNoWait()
				EndIf
				RegisterForRemoteEvent(depositPoint, "OnActivate")
			EndIf
			If setData.ItemsDeposited || IsStageDone(setData.StageToSetOnItemsDeposited)
				setData.ItemsDeposited = True
				ItemDepositsCompleted += 1
			EndIf
		EndIf
		setIndex += 1
	EndWhile
	ReconcileLocalItemCounts(None)
EndFunction

Function ReconcileLocalItemCounts(Form changedItem)
	If IsStageDone(GetCompleteStage()) || ItemsToDepositStructArray == None
		Return
	EndIf
	Actor playerRef = Game.GetPlayer()
	If playerRef == None
		Return
	EndIf

	ItemSetsGathered = 0
	Int setIndex = 0
	While setIndex < ItemsToDepositStructArray.Length
		ItemToDepositStruct setData = ItemsToDepositStructArray[setIndex]
		If setData.ItemForm != None && setData.ItemsToGatherTotal > 0 && (changedItem == None || changedItem == setData.ItemForm)
			setData.ItemsGathered = playerRef.GetItemCount(setData.ItemForm)
			If setData.ItemsGathered > setData.ItemsToGatherTotal
				setData.ItemsGathered = setData.ItemsToGatherTotal
			EndIf
			If setData.ItemsGathered >= setData.ItemsToGatherTotal
				If !setData.AllItemsGathered
					setData.AllItemsGathered = True
					If setData.StageToSetOnItemsGathered >= 0 && !IsStageDone(setData.StageToSetOnItemsGathered)
						SetStage(setData.StageToSetOnItemsGathered)
					EndIf
				EndIf
				SetObjectiveCompleted(setData.StageToSetOnItemsPrepared, True)
				SetObjectiveDisplayed(setData.StageToSetOnItemsGathered, True)
			ElseIf !setData.ItemsDeposited
				setData.AllItemsGathered = False
			EndIf
		EndIf
		If setData.AllItemsGathered
			ItemSetsGathered += 1
		EndIf
		B21:QuestVariables.Show(Self, setData.ItemsGatheredTextVariable, setData.ItemsGathered)
		B21:QuestVariables.Show(Self, setData.ItemsToGatherTotalTextVariable, setData.ItemsToGatherTotal)
		setIndex += 1
	EndWhile
	B21:QuestVariables.Show(Self, "ItemDepositsCompleted", ItemDepositsCompleted)
	B21:QuestVariables.Show(Self, "ItemDepositsToCompleteTotal", CountLocalItemSets())
EndFunction

Function DepositLocalItems(ObjectReference depositPoint)
	If IsStageDone(GetCompleteStage()) || depositPoint == None || ItemsToDepositStructArray == None
		Return
	EndIf
	Actor playerRef = Game.GetPlayer()
	Int setIndex = 0
	While setIndex < ItemsToDepositStructArray.Length
		ItemToDepositStruct setData = ItemsToDepositStructArray[setIndex]
		If !setData.ItemsDeposited && setData.DepositPointAlias.GetReference() == depositPoint && setData.ItemForm != None && setData.ItemsToGatherTotal > 0
			If playerRef.GetItemCount(setData.ItemForm) < setData.ItemsToGatherTotal
				Return
			EndIf
			setData.ItemsDeposited = True
			playerRef.RemoveItem(setData.ItemForm, setData.ItemsToGatherTotal, True, depositPoint)
			If setData.StageToSetOnItemsDeposited >= 0 && !IsStageDone(setData.StageToSetOnItemsDeposited)
				SetStage(setData.StageToSetOnItemsDeposited)
			EndIf
			SetObjectiveCompleted(setData.StageToSetOnItemsGathered, True)
			ItemDepositsCompleted += 1
			B21:QuestVariables.Show(Self, "ItemDepositsCompleted", ItemDepositsCompleted)
			If setData.ItemDeposited_Message != None
				setData.ItemDeposited_Message.Show()
			EndIf
			If setData.ExplosionToPlay != None
				depositPoint.PlaceAtMe(setData.ExplosionToPlay)
			EndIf
			If setData.DisableDepositPointOnCompletion
				depositPoint.DisableNoWait()
			EndIf
			If ItemDepositsCompleted >= CountLocalItemSets()
				SetObjectiveCompleted(300, True)
				SetStage(GetCompleteStage())
			EndIf
			Return
		EndIf
		setIndex += 1
	EndWhile
EndFunction

Int Function CountLocalItemSets()
	Int itemSetCount = 0
	Int setIndex = 0
	While ItemsToDepositStructArray != None && setIndex < ItemsToDepositStructArray.Length
		ItemToDepositStruct setData = ItemsToDepositStructArray[setIndex]
		If setData.ItemForm != None && setData.ItemsToGatherTotal > 0
			itemSetCount += 1
		EndIf
		setIndex += 1
	EndWhile
	Return itemSetCount
EndFunction
