Event OnGetUp(ObjectReference akFurniture)
    Quest owningQuest = GetOwningQuest()
    If owningQuest && owningQuest.IsStageDone(PreReqStage)
        owningQuest.SetStage(StageToSet)
    EndIf
EndEvent

; Already-set stages will not rerun their fragments when an older save is loaded.
Event OnPlayerLoadGame()
    W05_002P_Radical_QuestScript hunter = GetOwningQuest() as W05_002P_Radical_QuestScript
    Actor playerRef = GetActorReference()
    If !hunter || !hunter.IsRunning() || hunter.IsCompleted() || !playerRef
        Return
    EndIf
    If hunter.IsStageDone(1500) && !hunter.IsStageDone(2000)
        hunter.SetStage(2000)
    EndIf
    ActorValue checkpoint = Game.GetFormFromFile(0x40F666, "SeventySix.esm") as ActorValue
    If checkpoint && hunter.IsStageDone(2000) && playerRef.GetValue(checkpoint) < 50.0
        playerRef.SetValue(checkpoint, 50.0)
    ElseIf checkpoint && hunter.IsStageDone(150) && playerRef.GetValue(checkpoint) < 5.0
        playerRef.SetValue(checkpoint, 5.0)
    EndIf
    ReferenceAlias signPlans = hunter.GetAlias(5) as ReferenceAlias
    If signPlans && hunter.IsStageDone(110) && !hunter.IsStageDone(200)
        ObjectReference plansRef = signPlans.GetReference()
        If plansRef && plansRef.GetContainer() == playerRef
            ; Only a plan that is handed over anew can be read in these saves.
            plansRef.Drop(True)
            playerRef.AddItem(plansRef, 1, True)
        EndIf
    EndIf
    If !hunter.IsStageDone(400) || hunter.IsStageDone(hunter.iFirstEncSpawnedStage) || hunter.IsStageDone(2000)
        Return
    EndIf
    hunter.TrackCampSign(hunter.SpawnedSign.GetReference())
    If !hunter.IsStageDone(PreReqStage)
        ReferenceAlias radioPermission = hunter.GetAlias(58) as ReferenceAlias
        If radioPermission && radioPermission.GetReference() != playerRef
            radioPermission.ForceRefTo(playerRef)
        EndIf
        ReferenceAlias connectionTape = hunter.GetAlias(26) as ReferenceAlias
        If connectionTape
            ObjectReference tapeRef = connectionTape.GetReference()
            If tapeRef && !tapeRef.GetContainer() && playerRef.GetItemCount(tapeRef.GetBaseObject()) == 0
                playerRef.AddItem(tapeRef, 1, True)
            EndIf
        EndIf
        hunter.SetObjectiveDisplayed(400, False)
    EndIf
EndEvent
