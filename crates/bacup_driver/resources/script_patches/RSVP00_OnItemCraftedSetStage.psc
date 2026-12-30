Event OnAliasInit()
    RegisterRecipeGateFilters()
    ReconcileUnsupportedRecipeGate()
EndEvent

Event OnPlayerLoadGame()
    RemoveAllInventoryEventFilters()
    RegisterRecipeGateFilters()
    ReconcileUnsupportedRecipeGate()
EndEvent

Event OnItemAdded(Form akBaseItem, Int aiItemCount, ObjectReference akItemReference, ObjectReference akSourceContainer)
    Quest owningQuest = GetOwningQuest()
    If owningQuest && aiItemCount > 0
        If akBaseItem == ItemToCraft
            Bool prereqMet = PrereqStage < 0 || owningQuest.IsStageDone(PrereqStage)
            If prereqMet && owningQuest.GetStage() < StageToSet && !owningQuest.IsStageDone(StageToSet)
                owningQuest.SetStage(StageToSet)
            EndIf
        Else
            ReconcileUnsupportedRecipeGate()
        EndIf
    EndIf
EndEvent

Event Quest.OnStageSet(Quest akSender, Int auiStageID, Int auiItemID)
    If auiStageID == PrereqStage
        ReconcileUnsupportedRecipeGate()
    EndIf
EndEvent

Function ReconcileUnsupportedRecipeGate()
    Quest owningQuest = GetOwningQuest()
    ObjectReference playerRef = GetReference()
    If !owningQuest || !playerRef || !ItemToCraft || !owningQuest.IsRunning() || owningQuest.IsStageDone(StageToSet)
        Return
    EndIf
    If PrereqStage >= 0 && !owningQuest.IsStageDone(PrereqStage)
        Return
    EndIf
    If playerRef.GetItemCount(ItemToCraft) > 0
        owningQuest.SetStage(StageToSet)
        Return
    EndIf

    Form cookedRibeye = Game.GetFormFromFile(0x04695A, "SeventySix.esm")
    If ItemToCraft != cookedRibeye
        Return
    EndIf
    Form rawBrahminMeat = Game.GetFormFromFile(0x04A13F, "SeventySix.esm")
    ; Brahmin of older conversions carry Fallout 4's meat, which the ribeye recipes do not take. They need two pieces.
    Form localMeat = Game.GetFormFromFile(0x04A13F, "Fallout4.esm")
    If rawBrahminMeat && localMeat
        Int swapped = 2 - playerRef.GetItemCount(rawBrahminMeat)
        If swapped > playerRef.GetItemCount(localMeat)
            swapped = playerRef.GetItemCount(localMeat)
        EndIf
        If swapped > 0
            playerRef.RemoveItem(localMeat, swapped, True)
            playerRef.AddItem(rawBrahminMeat, swapped, True)
        EndIf
    EndIf
    ; Tales brings the recipe to Fallout 4's cooking stations. Without it no station at hand can cook the ribeye.
    If Game.IsPluginInstalled("B21_TalesFromAppalachia.esm")
        Return
    EndIf
    Form wood = Game.GetFormFromFile(0x01FAC2, "Fallout4.esm")
    If rawBrahminMeat && wood && playerRef.GetItemCount(rawBrahminMeat) > 0 && playerRef.GetItemCount(wood) > 0
        playerRef.RemoveItem(rawBrahminMeat, 1, True)
        playerRef.RemoveItem(wood, 1, True)
        playerRef.AddItem(ItemToCraft, 1, False)
        If playerRef.GetItemCount(ItemToCraft) > 0 && !owningQuest.IsStageDone(StageToSet)
            owningQuest.SetStage(StageToSet)
        EndIf
    EndIf
EndFunction

Event OnAliasShutdown()
    RemoveAllInventoryEventFilters()
EndEvent

Function RegisterRecipeGateFilters()
    RegisterForRemoteEvent(GetOwningQuest(), "OnStageSet")
    If ItemToCraft
        AddInventoryEventFilter(ItemToCraft)
    EndIf

    Form cookedRibeye = Game.GetFormFromFile(0x04695A, "SeventySix.esm")
    If ItemToCraft != cookedRibeye
        Return
    EndIf

    Form rawBrahminMeat = Game.GetFormFromFile(0x04A13F, "SeventySix.esm")
    Form localMeat = Game.GetFormFromFile(0x04A13F, "Fallout4.esm")
    Form wood = Game.GetFormFromFile(0x01FAC2, "Fallout4.esm")
    If rawBrahminMeat
        AddInventoryEventFilter(rawBrahminMeat)
    EndIf
    If localMeat
        AddInventoryEventFilter(localMeat)
    EndIf
    If wood
        AddInventoryEventFilter(wood)
    EndIf
EndFunction
