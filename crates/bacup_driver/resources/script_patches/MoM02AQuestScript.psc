Event OnStageSet(Int auiStageID, Int auiItemID)
    If auiStageID == CONST_MoM02A_FabricatePhantomDevice
        ClearTargetEvents()
        Return
    ElseIf auiStageID != CONST_CHECKPOINT_MoM02A_LocateTargets
        Return
    EndIf

    ObjectReference gasContainer = GasCanisterContainer.GetReference()
    ObjectReference gasCanister = MoM02AGasCanister.GetReference()
    If gasContainer != None && gasCanister != None && gasCanister.GetContainer() != gasContainer
        gasContainer.AddItem(gasCanister, 1, True)
    EndIf

    ObjectReference stealthContainer = StealthBoyContainer.GetReference()
    ObjectReference stealthBoyRef = MoM02AStealthBoy.GetReference()
    If stealthContainer != None && stealthBoyRef != None && stealthBoyRef.GetContainer() != stealthContainer
        stealthContainer.AddItem(stealthBoyRef, 1, True)
    EndIf
    ObjectReference note = StealthBoyNote.GetReference()
    If stealthContainer != None && note != None && note.GetContainer() != stealthContainer
        stealthContainer.AddItem(note, 1, True)
    EndIf
    TrackTargets()
EndEvent

Function ClearTargetEvents()
    UnregisterForAllRemoteEvents()
    RemoveAllInventoryEventFilters()
EndFunction

Event OnQuestShutdown()
    ClearTargetEvents()
EndEvent

Function TrackTargets()
    ClearTargetEvents()
    If !IsRunning() || !IsStageDone(CONST_CHECKPOINT_MoM02A_LocateTargets) || IsStageDone(CONST_MoM02A_FabricatePhantomDevice)
        Return
    EndIf
    Actor player = Game.GetPlayer()
    AddInventoryEventFilter(HallucigenGasCanister)
    AddInventoryEventFilter(StealthBoy)
    RegisterForRemoteEvent(player, "OnItemAdded")
    RegisterForRemoteEvent(player, "OnPlayerLoadGame")
    ObjectReference safe = GasCanisterContainer.GetReference()
    ObjectReference trigger = GasCanisterSafeTrigger.GetReference()
    If safe != None && trigger != None
        RegisterForRemoteEvent(trigger, "OnTriggerEnter")
        RegisterForRemoteEvent(safe, "OnLockStateChanged")
    EndIf
    CheckTargets(player)
EndFunction

Event Actor.OnPlayerLoadGame(Actor akSender)
    If akSender == Game.GetPlayer()
        TrackTargets()
    EndIf
EndEvent

Event ObjectReference.OnItemAdded(ObjectReference akSender, Form akBaseItem, Int aiItemCount, ObjectReference akItemReference, ObjectReference akSourceContainer)
    If akSender == Game.GetPlayer()
        CheckTargets(akSender)
    EndIf
EndEvent

Function CheckTargets(ObjectReference player)
    If !IsRunning() || IsStageDone(CONST_MoM02A_FabricatePhantomDevice)
        Return
    EndIf
    If !IsStageDone(CONST_MoM02A_CollectedGasCanister) && player.GetItemCount(HallucigenGasCanister) > 0
        SetStage(CONST_MoM02A_CollectedGasCanister)
    EndIf
    If !IsStageDone(CONST_MoM02A_CollectedStealthBoy) && player.GetItemCount(StealthBoy) > 0
        SetStage(CONST_MoM02A_CollectedStealthBoy)
    EndIf
EndFunction

Event ObjectReference.OnTriggerEnter(ObjectReference akSender, ObjectReference akActionRef)
    If akActionRef == Game.GetPlayer() && akSender == GasCanisterSafeTrigger.GetReference() && !IsStageDone(CONST_MoM02A_CollectedGasCanister) && !IsStageDone(CONST_MoM02A_FoundGasCanisterSafeLocked) && GasCanisterContainer.GetReference().IsLocked()
        SetStage(CONST_MoM02A_FoundGasCanisterSafeLocked)
    EndIf
EndEvent

Event ObjectReference.OnLockStateChanged(ObjectReference akSender)
    If akSender == GasCanisterContainer.GetReference() && !akSender.IsLocked() && IsStageDone(CONST_MoM02A_FoundGasCanisterSafeLocked) && !IsStageDone(CONST_MoM02A_UnlockedGasCanisterSafe)
        SetStage(CONST_MoM02A_UnlockedGasCanisterSafe)
    EndIf
EndEvent

Function ReconcileTerminalState()
    Actor playerRef = Game.GetPlayer()
    If playerRef == None || MoM02ATerminalValue == None
        Return
    EndIf
    If IsStageDone(50)
        playerRef.SetValue(MoM02ATerminalValue, CONST_MoM02AValue_ReadyForFabrication)
    ElseIf IsStageDone(40)
        playerRef.SetValue(MoM02ATerminalValue, CONST_MoM02AValue_LocatedTargets)
    ElseIf IsStageDone(30)
        playerRef.SetValue(MoM02ATerminalValue, CONST_MoM02AValue_ReadyForTargets)
    EndIf
EndFunction
