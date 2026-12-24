Event OnActivate(ObjectReference akActionRef)
    Actor playerRef = Game.GetPlayer()
    If bBusy || akActionRef != playerRef || ItemToGive == None
        Return
    EndIf

    If RequiredActorValue != None && playerRef.GetValue(RequiredActorValue) != RequiredActorValueValue
        Return
    EndIf

    ; TryToSetStage checks these gates too late to undo a one-shot pickup.
    Quest owningQuest = GetOwningQuest()
    If owningQuest == None
        Return
    EndIf
    If PrereqStage >= 0 && !owningQuest.IsStageDone(PrereqStage)
        Return
    EndIf
    If TurnOffStage >= 0 && owningQuest.GetCurrentStageID() >= TurnOffStage
        Return
    EndIf

    bBusy = True
    GoToState("done")
    playerRef.AddItem(ItemToGive, iItemCountToGive, !ShowItemAddMessage)

    ObjectReference activatedRef = GetReference()
    If activatedRef != None
        If ReferenceAliasToAddTo != None
            ReferenceAliasToAddTo.ForceRefTo(activatedRef)
        EndIf
        If ReferenceCollectionAliasToAddTo != None
            ReferenceCollectionAliasToAddTo.AddRef(activatedRef)
        EndIf
        If bDisableAfterGive
            activatedRef.Disable()
        EndIf
    EndIf

    TryToSetStage(PlayerCheckOverride = PlayerActivateOnly, RefToCheck = akActionRef, ReferenceArray = ActivatedByReferences, AliasArray = ActivatedByAliases, FactionArray = ActivatedByFactions)
EndEvent
