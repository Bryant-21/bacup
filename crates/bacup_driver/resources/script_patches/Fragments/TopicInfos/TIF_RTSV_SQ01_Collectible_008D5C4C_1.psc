Function Fragment_End(ObjectReference akSpeakerRef)
	DefaultCollectableQuestScript tracker = GetOwningQuest() as DefaultCollectableQuestScript
	If tracker != None && tracker.IsStageDone(180) && !tracker.IsStageDone(3000)
		tracker.GiveReward()
	EndIf
EndFunction
