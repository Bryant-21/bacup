Actor Function MTNS01_GetPlayer()
    Actor playerRef = None
    If currentPlayer != None
        playerRef = currentPlayer.GetActorReference()
    EndIf
    If playerRef == None
        playerRef = Game.GetPlayer()
    EndIf
    Return playerRef
EndFunction

Function MTNS01_MoveQuestItem(ReferenceAlias akItemAlias, ReferenceAlias akDestinationAlias)
    If MoveQuestItemSpinLock || akItemAlias == None || akDestinationAlias == None
        Return
    EndIf

    ObjectReference itemRef = akItemAlias.GetReference()
    ObjectReference destinationRef = akDestinationAlias.GetReference()
    If itemRef == None || destinationRef == None || itemRef == destinationRef
        Return
    EndIf

    If itemRef.GetContainer() == MTNS01_GetPlayer() || itemRef.GetContainer() == destinationRef
        Return
    EndIf
    MoveQuestItemSpinLock = True
    destinationRef.AddItem(itemRef, 1, True)
    MoveQuestItemSpinLock = False
EndFunction

Function MTNS01_TrackRadioRepeater(ObjectReference akItemReference)
    If akItemReference != None && RadioRepeater != None && RadioRepeater.GetReference() != akItemReference
        RadioRepeater.ForceRefTo(akItemReference)
    EndIf
    MTNS01_ReconcileProgress()
EndFunction

Function MTNS01_RestorePart(Actor playerRef, ReferenceAlias partAlias)
    ObjectReference part = partAlias.GetReference()
    If part && playerRef.GetItemCount(part.GetBaseObject()) == 0
        MTNS01_MoveQuestItem(partAlias, currentPlayer)
    EndIf
EndFunction

Function MTNS01_RestoreCheckpointItems(Actor playerRef)
    ; The checkpoint script sets only the saved stage. Both pickup aliases require stage 210.
    Int stage = GetStage()
    If stage == 220 || stage == 225
        If stage == 220
            MTNS01_RestorePart(playerRef, RadioParts01)
        Else
            MTNS01_RestorePart(playerRef, RadioParts02)
        EndIf
        SetStage(GetPartsStage)
        If stage == 220
            SetStage(GotPart01Stage)
        Else
            SetStage(GotPart02Stage)
        EndIf
    ElseIf stage == CraftStage && playerRef.GetItemCount(MTNS01_RadioRepeater) == 0
        MTNS01_RestorePart(playerRef, RadioParts01)
        MTNS01_RestorePart(playerRef, RadioParts02)
    ElseIf stage >= ArrayStage && stage < 410 && !IsStageDone(CraftStage) && playerRef.GetItemCount(MTNS01_RadioRepeater) == 0
        playerRef.AddItem(MTNS01_RadioRepeater, 1, True)
    EndIf
EndFunction

Function MTNS01_ReconcileProgress()
    Actor playerRef = MTNS01_GetPlayer()
    If playerRef == None || !IsRunning() || IsCompleted()
        Return
    EndIf

    MTNS01_ReconcileStateAliases()
    SetObjectiveDisplayed(212, False)
    If !CheckpointingInProgress && !IsStageDone(GetPartsStage)
        MTNS01_RestoreCheckpointItems(playerRef)
    EndIf
    MTNS01_ReleaseCraftParts()

    If IsStageDone(CraftStage) && !IsStageDone(ArrayStage) && MTNS01_RadioRepeater != None \
        && playerRef.GetItemCount(MTNS01_RadioRepeater) > 0
        SetStage(ArrayStage)
        Return
    EndIf

    If IsStageDone(GetPartsStage) && !IsStageDone(CraftStage)
        ObjectReference part01 = RadioParts01.GetReference()
        ObjectReference part02 = RadioParts02.GetReference()
        If part01 != None && part02 != None \
            && playerRef.GetItemCount(part01.GetBaseObject()) > 0 \
            && playerRef.GetItemCount(part02.GetBaseObject()) > 0
            SetStage(CraftStage)
        EndIf
    EndIf
EndFunction

Function MTNS01_ReconcileStateAliases()
    Actor playerRef = MTNS01_GetPlayer()
    If playerRef == None || !IsRunning() || IsCompleted()
        Return
    EndIf

    ReferenceAlias installed = GetAlias(93) as ReferenceAlias
    ReferenceAlias boosted = GetAlias(92) as ReferenceAlias
    Int stage = GetStage()
    If installed != None
        If stage >= 410
            installed.ForceRefIfEmpty(playerRef)
        ElseIf installed.GetReference() == playerRef
            installed.Clear()
        EndIf
    EndIf
    If boosted != None
        If stage >= 420
            boosted.ForceRefIfEmpty(playerRef)
        ElseIf boosted.GetReference() == playerRef
            boosted.Clear()
        EndIf
    EndIf
EndFunction

Function MTNS01_ReleaseCraftParts()
    Actor playerRef = MTNS01_GetPlayer()
    If playerRef == None || !IsRunning() || IsCompleted() \
        || GetStage() < CraftStage || GetStage() >= ArrayStage
        Return
    EndIf

    If RadioParts01 != None
        ObjectReference part01 = RadioParts01.GetReference()
        If part01 != None && part01.GetContainer() == playerRef
            RadioParts01.Clear()
        EndIf
    EndIf
    If RadioParts02 != None
        ObjectReference part02 = RadioParts02.GetReference()
        If part02 != None && part02.GetContainer() == playerRef
            RadioParts02.Clear()
        EndIf
    EndIf
EndFunction

Event OnQuestInit()
    Parent.OnQuestInit()
    MTNS01_ReconcileProgress()
EndEvent

Event OnQuestShutdown()
    MoveQuestItemSpinLock = False
EndEvent
