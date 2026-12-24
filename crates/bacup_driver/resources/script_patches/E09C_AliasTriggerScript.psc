Event OnActivate(ObjectReference akActionRef)
	If akActionRef != Game.GetPlayer() || ItemToRemove == None || iItemsToRemove <= 0
		Return
	EndIf
	E09C_QuestScript owner = GetOwningQuest() as E09C_QuestScript
	If owner == None || !owner.IsRunning() || owner.IsEventOver()
		Return
	EndIf
	If sFunctionToCall == "DecorationPlaced"
		; Decorations spawn at 110, but placement opens only after the door at 120.
		If !owner.IsStageDone(120) || owner.IsStageDone(owner.iDecoStageToSetOnComplete)
			Return
		EndIf
	ElseIf sFunctionToCall == "BuildHandy"
		If !owner.IsStageDone(owner.iHandyStartStage) || owner.IsStageDone(owner.iHandyStageToSetOnComplete)
			Return
		EndIf
	Else
		Return
	EndIf
	If akActionRef.GetItemCount(ItemToRemove) < iItemsToRemove
		If NotEnoughItemMSG != None
			NotEnoughItemMSG.Show()
		EndIf
		Return
	EndIf
	akActionRef.RemoveItem(ItemToRemove, iItemsToRemove, True)
	If LinkedAlias != None && LinkedAlias.GetReference() != None
		LinkedAlias.GetReference().Enable()
	EndIf
	If sFunctionToCall == "DecorationPlaced"
		owner.DecorationPlaced()
	Else
		owner.BuildHandy()
	EndIf
	If bDisableOnActivate && GetReference() != None
		GetReference().Disable()
	EndIf
EndEvent
