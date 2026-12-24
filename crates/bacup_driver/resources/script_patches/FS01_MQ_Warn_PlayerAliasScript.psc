Function ApplyNoCraftingProgress()
	Quest owningQuest = GetOwningQuest()
	If owningQuest == None || owningQuest.GetStageDone(1000)
		Return
	EndIf

	Int currentStage = owningQuest.GetCurrentStageID()
	If currentStage == 150 && !owningQuest.GetStageDone(200)
		owningQuest.SetStage(200)
	ElseIf currentStage >= 600 && currentStage < 700 && !owningQuest.GetStageDone(700)
		owningQuest.SetStage(700)
	EndIf
EndFunction

Function PlaceHeldComponent(ObjectReference source, ObjectReference item, ReferenceAlias destination)
	If item == None || destination == None || source == None || item.GetContainer() != source
		Return
	EndIf
	ObjectReference target = destination.GetReference()
	If target != None
		; The pickup callbacks belong to the original references.
		source.RemoveItem(item, 1, True, target)
	EndIf
EndFunction

Function ReconcileSearch(Quest owner)
	Actor playerRef = GetActorReference()
	If owner == None || playerRef == None || !owner.IsRunning() || owner.GetStageDone(1000)
		Return
	EndIf
	If owner.GetStageDone(100) && !owner.GetStageDone(150) && !owner.GetStageDone(200) && playerRef.GetItemCount(FS01_MQ_Warn_BrokenUplinkMiscItem) > 0
		owner.SetStage(150)
	EndIf
	FS01_MQ_Warn_QuestScript search = owner as FS01_MQ_Warn_QuestScript
	If search == None
		Return
	EndIf
	ObjectReference source = search.RegionHoldingContainerMireRef
	If owner.GetStageDone(400) && !owner.GetStageDone(405) && !owner.GetStageDone(500)
		Int index = search.Transmitters.GetCount()
		While index > 0
			index -= 1
			PlaceHeldComponent(source, search.Transmitters.GetAt(index), search.RaleighTransmitterContainer)
		EndWhile
	ElseIf owner.GetStageDone(500) && !owner.GetStageDone(560)
		PlaceHeldComponent(source, search.AmplifierAbbie01.GetReference(), search.AmplifierContainerAbbie)
		PlaceHeldComponent(source, search.AmplifierAbbie02.GetReference(), search.AmplifierContainerAbbie)
		PlaceHeldComponent(source, search.AmplifierElla03.GetReference(), search.AmplifierContainerElla)
		PlaceHeldComponent(source, search.AmplifierRaleigh04.GetReference(), search.AmplifierContainerRaleigh)
		PlaceHeldComponent(source, search.AmplifierRelay05.GetReference(), search.AmplifierContainerRelayTower)
	EndIf
EndFunction

Function ResumeSearch()
	Quest owner = GetOwningQuest()
	RegisterForRemoteEvent(owner, "OnStageSet")
	AddInventoryEventFilter(FS01_MQ_Warn_BrokenUplinkMiscItem)
	ReconcileSearch(owner)
	ApplyNoCraftingProgress()
EndFunction

Event Quest.OnStageSet(Quest akSender, Int auiStageID, Int auiItemID)
	If auiStageID == 100 || auiStageID == 400 || auiStageID == 500
		ReconcileSearch(akSender)
	EndIf
EndEvent

Event OnItemAdded(Form akBaseItem, Int aiItemCount, ObjectReference akItemReference, ObjectReference akSourceContainer)
	If akBaseItem == FS01_MQ_Warn_BrokenUplinkMiscItem
		ReconcileSearch(GetOwningQuest())
	EndIf
EndEvent

Event OnAliasInit()
	ResumeSearch()
EndEvent

Event OnPlayerLoadGame()
	ResumeSearch()
EndEvent

Event OnAliasShutdown()
	UnregisterForRemoteEvent(GetOwningQuest(), "OnStageSet")
	RemoveAllInventoryEventFilters()
EndEvent
