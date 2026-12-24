Function Fragment_End(ObjectReference akSpeakerRef)
	DefaultCollectableQuestScript tracker = GetOwningQuest() as DefaultCollectableQuestScript
	While tracker != None && !tracker.IsStageDone(3100) && tracker.GiveReward()
	EndWhile
EndFunction
