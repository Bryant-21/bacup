Event OnQuestInit()
	akPlayer = Game.GetPlayer()
	RegisterForRemoteEvent(akPlayer, "OnPlayerLoadGame")
	ReconcileCollectableProgress()
EndEvent

Event Actor.OnPlayerLoadGame(Actor akSender)
	ReconcileCollectableProgress()
EndEvent

Event OnQuestShutdown()
	UnregisterForRemoteEvent(akPlayer, "OnPlayerLoadGame")
EndEvent

Function ReconcileCollectableProgress()
	If !IsRunning() || IsCompleted()
		Return
	EndIf
	akPlayer = Game.GetPlayer()
	Int batch = akPlayer.GetValue(avTotalBatchesCollected) as Int
	iProgressToBatch = akPlayer.GetValue(avCountToNextBatch) as Int
	iTotalCollectables = akPlayer.GetValue(avTotalItemsCollected) as Int
	iBatchRequirement = 0
	If batch >= 0 && batch < CollectablesNeededPerBatch.Length
		iBatchRequirement = CollectablesNeededPerBatch[batch]
	EndIf
	B21:QuestVariables variables = (Self as Quest) as B21:QuestVariables
	If variables != None
		variables.SetVariable(sTotalCollectablesNumber, iTotalCollectables as Float)
		variables.SetVariable(sProgressToBatchNumber, iProgressToBatch as Float)
		variables.SetVariable(sBatchRequirementNumber, iBatchRequirement as Float)
	EndIf

	Int checkStage = InitialCollectableCheckStage
	If checkStage < 0
		; Masked Truth begins at 50 but the radio at 100 opens the collection objective.
		checkStage = 100
	EndIf
	bRewardReady = IsStageDone(checkStage) && iBatchRequirement > 0 && iProgressToBatch >= iBatchRequirement && akPlayer.GetItemCount(MiscItemToBeCollected) >= iBatchRequirement
	If bRewardReady && !IsStageDone(BatchCollectedStages[batch])
		SetStage(BatchCollectedStages[batch])
	EndIf
EndFunction

Bool Function GiveReward(Form akRewardItem = None)
	If !IsRunning() || !bRewardReady || akPlayer == None
		Return False
	EndIf
	Int batch = akPlayer.GetValue(avTotalBatchesCollected) as Int
	If batch < 0 || batch >= CollectablesNeededPerBatch.Length || !IsStageDone(BatchCollectedStages[batch]) || IsStageDone(BatchRewardStages[batch])
		Return False
	EndIf
	Int needed = CollectablesNeededPerBatch[batch]
	If akPlayer.GetValue(avCountToNextBatch) < needed || akPlayer.GetItemCount(MiscItemToBeCollected) < needed
		Return False
	EndIf

	RewardItemLists reward = RewardsList[batch]
	If akRewardItem == None
		akRewardItem = reward.ItemRewards
	EndIf
	bRewardReady = False
	akPlayer.ModValue(avCountToNextBatch, 0 - needed)
	akPlayer.SetValue(avTotalBatchesCollected, (batch + 1) as Float)
	akPlayer.RemoveItem(MiscItemToBeCollected, needed, True)
	If akRewardItem != None
		akPlayer.AddItem(akRewardItem, 1)
	EndIf
	If reward.CapsReward != None && reward.CapsReward.GetValueInt() > 0
		akPlayer.AddItem(Caps001, reward.CapsReward.GetValueInt(), True)
	EndIf
	If reward.XPReward != None && reward.XPReward.GetValueInt() > 0
		Game.RewardPlayerXP(reward.XPReward.GetValueInt())
	EndIf
	SetStage(BatchRewardStages[batch])
	ReconcileCollectableProgress()
	Return True
EndFunction
