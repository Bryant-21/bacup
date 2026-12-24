Function Fragment_Stage_0100_Item_00()
    RECollectionAliasScript enemies = GetAlias(25) as RECollectionAliasScript
    If enemies == None
        SetStage(600)
        Return
    EndIf
    ; FO4's death counter lacks FO76's dynamic collection size and remaining-count stage.
    enemies.TrackDeath = False
    RegisterForRemoteEvent(enemies, "OnDeath")
    SetObjectiveDisplayed(100, True)
    CheckDungeonOccupants(enemies, True)
EndFunction

Event RefCollectionAlias.OnDeath(RefCollectionAlias akSender, ObjectReference akSenderRef, Actor akKiller)
    If IsRunning() && akSender == GetAlias(25)
        CheckDungeonOccupants(akSender, False)
    EndIf
EndEvent

Function CheckDungeonOccupants(RefCollectionAlias enemies, Bool initialCheck)
    If IsStageDone(600) || IsStageDone(9999) || IsStopping()
        Return
    EndIf
    Int living = 0
    Int index = enemies.GetCount() - 1
    While index >= 0
        Actor occupant = enemies.GetAt(index) as Actor
        If occupant != None && !occupant.IsDead()
            living += 1
        EndIf
        index -= 1
    EndWhile
    If living == 0
        UnregisterForRemoteEvent(enemies, "OnDeath")
        If initialCheck
            SetStage(600)
        Else
            SetStage(9999)
        EndIf
    ElseIf living <= 4 && !IsStageDone(700)
        SetStage(700)
    EndIf
EndFunction

Function Fragment_Stage_0600_Item_00()
    SetObjectiveFailed(100, True)
    Stop()
EndFunction

Function Fragment_Stage_9999_Item_00()
    CompleteAllObjectives()
    Utility.Wait(1.0)
    Stop()
EndFunction
