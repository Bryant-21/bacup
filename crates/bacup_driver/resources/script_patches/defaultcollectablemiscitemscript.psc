Event OnContainerChanged(ObjectReference akNewContainer, ObjectReference akOldContainer)
	Actor playerRef = Game.GetPlayer()
	If playerRef == None || akNewContainer != playerRef
		Return
	EndIf
	DefaultCollectableQuestScript tracker = qMasterCollectableQuest as DefaultCollectableQuestScript
	If tracker == None || tracker.IsCompleted() || tracker.MiscItemToBeCollected != GetBaseObject()
		Return
	EndIf
	If MasterQuestInstance != None
		tracker.ReconcileCollectableProgress()
		Return
	EndIf
	If Collectables_NonIncrementing != None && GetBaseObject().HasKeyword(Collectables_NonIncrementing)
		Return
	EndIf

	If !tracker.IsRunning() && CollectableQuestStartKeyword != None
		If CollectableQuestStartKeyword.SendStoryEventAndWait(playerRef.GetCurrentLocation(), playerRef, Self) && mStartMessage != None
			mStartMessage.Show()
		EndIf
	EndIf
	If !tracker.IsRunning() || MasterQuestInstance != None
		Return
	EndIf

	MasterQuestInstance = qMasterCollectableQuest
	playerRef.ModValue(avTotalItemsCollected, iNumberOfItemsToAdd as Float)
	playerRef.ModValue(avCountToNextBatch, iNumberOfItemsToAdd as Float)
	If AmountOfXPToGive != None && AmountOfXPToGive.GetValueInt() > 0
		Game.RewardPlayerXP(AmountOfXPToGive.GetValueInt())
	EndIf
	tracker.ReconcileCollectableProgress()
EndEvent
