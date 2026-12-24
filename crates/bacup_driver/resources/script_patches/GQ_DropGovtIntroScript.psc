Event OnQuestInit()
	Actor playerRef = Alias_Player.GetActorReference()
	If playerRef == None || GQ_DropGovt01Holotape == None || IsStageDone(Stage_FirstObjective)
		Return
	EndIf
	If playerRef.GetItemCount(GQ_DropGovt01Holotape) > 0
		SetStage(Stage_FirstObjective)
	Else
		AddInventoryEventFilter(GQ_DropGovt01Holotape)
		RegisterForRemoteEvent(playerRef, "OnItemAdded")
	EndIf
EndEvent

; Only the successful relay request can confirm upload. The last tape can also be dropped or sold.
Event ObjectReference.OnItemAdded(ObjectReference akSender, Form akBaseItem, Int aiItemCount, ObjectReference akItemReference, ObjectReference akSourceContainer)
	If akSender != Alias_Player.GetReference() || akBaseItem != GQ_DropGovt01Holotape || aiItemCount <= 0
		Return
	EndIf
	UnregisterForRemoteEvent(akSender, "OnItemAdded")
	RemoveAllInventoryEventFilters()
	If IsRunning() && !IsStageDone(Stage_FirstObjective) && !IsStageDone(Stage_HolotapeUsed)
		SetStage(Stage_FirstObjective)
	EndIf
EndEvent

Event OnQuestShutdown()
	Actor playerRef = Alias_Player.GetActorReference()
	If playerRef != None
		UnregisterForRemoteEvent(playerRef, "OnItemAdded")
	EndIf
	RemoveAllInventoryEventFilters()
EndEvent
