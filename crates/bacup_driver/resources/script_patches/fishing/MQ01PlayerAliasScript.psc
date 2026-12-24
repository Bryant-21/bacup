Event OnAliasInit()
EndEvent

Event OnAliasShutdown()
EndEvent

Event OnItemAdded(Form akBaseItem, Int aiItemCount, ObjectReference akItemReference, ObjectReference akSourceContainer)
EndEvent

Event OnPlayerLoadGame()
    UpdateCatchCount(0)
EndEvent

Function OnFishingCatch(Int aiItemCount)
    If aiItemCount > 0
        UpdateCatchCount(aiItemCount)
    EndIf
EndFunction

Function UpdateCatchCount(Int newCatches)
    Quest owningQuest = GetOwningQuest()
    Actor playerRef = GetActorReference()
    If owningQuest == None || !owningQuest.IsRunning() || playerRef == None || FishCaughtAV == None
        Return
    EndIf
    If !owningQuest.IsStageDone(500) || owningQuest.IsStageDone(600)
        Return
    EndIf
    If newCatches > 0
        playerRef.ModValue(FishCaughtAV, newCatches as Float)
    EndIf
    Float caught = playerRef.GetValue(FishCaughtAV)
    If caught > 3.0
        caught = 3.0
    EndIf
    B21:QuestVariables variables = owningQuest as B21:QuestVariables
    If variables != None
        variables.SetVariable("iAmountOfCaughtFish", caught)
    EndIf
    If caught >= 3.0
        owningQuest.SetStage(600)
    EndIf
EndFunction
