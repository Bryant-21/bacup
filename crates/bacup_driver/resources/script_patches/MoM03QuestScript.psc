Event OnQuestInit()
    ReconcileRuntimeRegistrations()
EndEvent

Event Actor.OnPlayerLoadGame(Actor akSender)
    If akSender == Game.GetPlayer()
        ReconcileRuntimeRegistrations()
        If IsStageDone(CONST_MoM03_InfiltratedPleasantValley)
            PlaceMissionItems()
        Else
            CheckPleasantValley(akSender.GetCurrentLocation())
        EndIf
    EndIf
EndEvent

Event OnStageSet(Int auiStageID, Int auiItemID)
    If auiStageID == CONST_CHECKPOINT_MoM03_InfiltratePleasantValley
        CheckPleasantValley(Game.GetPlayer().GetCurrentLocation())
    ElseIf auiStageID == CONST_MoM03_InfiltratedPleasantValley
        PlaceMissionItems()
    EndIf
EndEvent

Function PlaceMissionItems()
    If !IsRunning() || IsCompleted() || !IsStageDone(CONST_MoM03_InfiltratedPleasantValley)
        Return
    EndIf
    PlaceMissionItem(ClueNote01, ClueMarker01, False)
    PlaceMissionItem(ClueNote02, ClueMarker02, False)
    PlaceMissionItem(ClueNote03, ClueMarker03, False)
    PlaceMissionItem(ClueNote04, ClueMarker04, False)
    PlaceMissionItem(ClueNote05, ClueMarker05, False)
    PlaceMissionItem(BrodysKeyBackpack, BrodysBackpack, True)
    PlaceMissionItem(RaiderSysadminNoteDuffleBag, BrodysDuffleBag, True)
EndFunction

Function PlaceMissionItem(ReferenceAlias itemAlias, ReferenceAlias targetAlias, Bool inContainer)
    ObjectReference item = itemAlias.GetReference()
    ObjectReference target = targetAlias.GetReference()
    ObjectReference holding = MoMHoldingContainer.GetReference()
    If item == None || target == None || holding == None || item.GetContainer() != holding
        Return
    EndIf
    If inContainer
        target.AddItem(item, 1, True)
    Else
        item.Drop(True)
        item.MoveTo(target)
    EndIf
EndFunction

Event OnQuestShutdown()
    ClearRuntimeRegistrations()
EndEvent

Function ClearRuntimeRegistrations()
    Actor player = Game.GetPlayer()
    If player != None
        UnregisterForRemoteEvent(player, "OnLocationChange")
        UnregisterForRemoteEvent(player, "OnPlayerLoadGame")
    EndIf
    ObjectReference doorTrigger = BrodysRoomDoorTrigger.GetReference()
    If doorTrigger != None
        UnregisterForRemoteEvent(doorTrigger, "OnTriggerEnter")
    EndIf
    ObjectReference roomTrigger = BrodysRoomInteriorTrigger.GetReference()
    If roomTrigger != None
        UnregisterForRemoteEvent(roomTrigger, "OnTriggerEnter")
    EndIf
EndFunction

Function ReconcileRuntimeRegistrations()
    ClearRuntimeRegistrations()
    If !IsRunning() || IsCompleted()
        Return
    EndIf

    Actor player = Game.GetPlayer()
    If player != None
        RegisterForRemoteEvent(player, "OnLocationChange")
        RegisterForRemoteEvent(player, "OnPlayerLoadGame")
    EndIf
    ObjectReference doorTrigger = BrodysRoomDoorTrigger.GetReference()
    If doorTrigger != None
        RegisterForRemoteEvent(doorTrigger, "OnTriggerEnter")
    EndIf
    ObjectReference roomTrigger = BrodysRoomInteriorTrigger.GetReference()
    If roomTrigger != None
        RegisterForRemoteEvent(roomTrigger, "OnTriggerEnter")
    EndIf
EndFunction

Event Actor.OnLocationChange(Actor akSender, Location akOldLoc, Location akNewLoc)
    If akSender == Game.GetPlayer()
        CheckPleasantValley(akNewLoc)
    EndIf
EndEvent

Function CheckPleasantValley(Location akNewLoc)
    If akNewLoc == None || !IsRunning() || IsCompleted() || !IsStageDone(CONST_CHECKPOINT_MoM03_InfiltratePleasantValley) || IsStageDone(CONST_MoM03_InfiltratedPleasantValley)
        Return
    EndIf

    If akNewLoc == PleasantValleyCabinsLocation.GetLocation() || akNewLoc == PleasantValleySkiResortLocation.GetLocation() || akNewLoc == TopOfTheWorldLocation.GetLocation()
        SetStage(CONST_MoM03_InfiltratedPleasantValley)
    EndIf
EndFunction

Event ObjectReference.OnTriggerEnter(ObjectReference akSender, ObjectReference akActionRef)
    If akActionRef != Game.GetPlayer() || !IsRunning() || IsCompleted()
        Return
    EndIf

    If akSender == BrodysRoomDoorTrigger.GetReference() && IsStageDone(CONST_MoM03_FoundClueToBrodysRoom) && !IsStageDone(CONST_MoM03_EnteredDoorTrigger)
        SetStage(CONST_MoM03_EnteredDoorTrigger)
    ElseIf akSender == BrodysRoomInteriorTrigger.GetReference() && IsStageDone(CONST_MoM03_EnteredDoorTrigger) && !IsStageDone(CONST_MoM03_EnteredRoomTrigger)
        SetStage(CONST_MoM03_EnteredRoomTrigger)
    EndIf
EndEvent
Function ReconcileTerminalState()
    Actor playerRef = Game.GetPlayer()
    If playerRef == None || MoM03TerminalValue == None
        Return
    EndIf
    If IsStageDone(100)
        playerRef.SetValue(MoM03TerminalValue, CONST_MoM03Value_DispensedHolotape)
    ElseIf IsStageDone(91)
        playerRef.SetValue(MoM03TerminalValue, CONST_MoM03Value_ViewedReadme)
    ElseIf IsStageDone(90)
        playerRef.SetValue(MoM03TerminalValue, CONST_MoM03Value_MountedHolotapeDrive)
    ElseIf IsStageDone(40)
        playerRef.SetValue(MoM03TerminalValue, CONST_MoM03Value_ReadyForPleasantValley)
    ElseIf IsStageDone(30)
        playerRef.SetValue(MoM03TerminalValue, CONST_MoM03Value_ReadyForMission)
    EndIf
EndFunction
