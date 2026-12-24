Actor Function MTR06_GetPlayer()
    Actor playerRef = ActivePlayer.GetActorReference()
    If playerRef == None
        playerRef = Game.GetPlayer()
        If playerRef != None && ActivePlayer.GetReference() == None
            ActivePlayer.ForceRefTo(playerRef)
        EndIf
    EndIf
    Return playerRef
EndFunction

Function MTR06_ReconcileCheckpoint()
    If bStartupOnce || IsCompleted()
        Return
    EndIf

    Actor playerRef = MTR06_GetPlayer()
    If playerRef == None || MTR06_CheckpointValue == None
        Return
    EndIf

    bStartupOnce = True
    fStartupCheckpointVal = playerRef.GetValue(MTR06_CheckpointValue)
    bPECKComplete = fStartupCheckpointVal >= iCompletedPEAV
    bFinalComplete = fStartupCheckpointVal >= iCompletedFinalAV

    Int targetStage = -1
    If fStartupCheckpointVal >= iCompletedFinalAV
        targetStage = iFinalWrappedUpStage
    ElseIf fStartupCheckpointVal >= iCompletedPEAV
        targetStage = iPhysicalWrapUpStage
    ElseIf fStartupCheckpointVal >= iCompletedKnowledgeAV
        targetStage = iKnowledgeExamStage
    ElseIf fStartupCheckpointVal >= iCompletedMiscAV
        targetStage = iMiscCompletedStage
    EndIf

    If targetStage >= 0 && GetStage() < targetStage && !IsStageDone(targetStage)
        SetStage(targetStage)
    EndIf
EndFunction

Function MTR06_HandlePhysicalExamComplete()
    Actor playerRef = MTR06_GetPlayer()
    If playerRef == None || MTR06_PhysExamCompleted == None || !IsRunning() || IsCompleted()
        Return
    EndIf

    If IsStageDone(iKnowledgeExamStage) && playerRef.GetValue(MTR06_PhysExamCompleted) >= 1.0 && GetStage() < iPhysicalCompleteStage && !IsStageDone(iPhysicalCompleteStage)
        SetStage(iPhysicalCompleteStage)
    EndIf
EndFunction

Event OnQuestInit()
    MTR06_ReconcileCheckpoint()
EndEvent

; The terminal choice that starts this quest happens before the aliases can listen for it.
Event OnStoryScript(Keyword akKeyword, Location akLocation, ObjectReference akRef1, ObjectReference akRef2, Int aiValue1, Int aiValue2)
    MTR06_ReconcileCheckpoint()
    If (aiValue1 == 5 || aiValue1 == iMiscCompletedStage) && GetStage() < aiValue1 && !IsCompleted()
        SetStage(aiValue1)
    EndIf
EndEvent
