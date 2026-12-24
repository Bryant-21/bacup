Event OnQuestInit()
    If Alias_Collectors == None || Alias_Collectors.GetCount() == 0
        Return
    EndIf
    Int index = 0
    While index < Alias_Collectors.GetCount()
        ObjectReference collector = Alias_Collectors.GetAt(index)
        If collector != None
            RegisterForRemoteEvent(collector, "OnPowerOn")
            RegisterForRemoteEvent(collector, "OnPowerOff")
        EndIf
        index += 1
    EndWhile
    SetStage(ShowObjectiveStage)
    UpdateCollectorPower()
EndEvent

Event ObjectReference.OnPowerOn(ObjectReference akSender, ObjectReference akPowerGenerator)
    UpdateCollectorPower()
EndEvent

Event ObjectReference.OnPowerOff(ObjectReference akSender)
    UpdateCollectorPower()
EndEvent

Function UpdateCollectorPower()
    If !IsRunning() || IsStageDone(DoneStage) || IsStageDone(FailStage)
        Return
    EndIf
    Int powered = 0
    Int index = 0
    Int total = Alias_Collectors.GetCount()
    While index < total
        ObjectReference collector = Alias_Collectors.GetAt(index)
        If collector != None && collector.IsPowered()
            powered += 1
        EndIf
        index += 1
    EndWhile
    CurrentCount = powered
    TotalCount = total
    B21:QuestVariables variables = (Self as Quest) as B21:QuestVariables
    If variables != None
        variables.SetVariable("currentCount", powered as Float)
        variables.SetVariable("totalCount", total as Float)
    EndIf
    If total > 0 && powered == total
        SetStage(DoneStage)
    EndIf
EndFunction

Event OnQuestShutdown()
    UnregisterForAllRemoteEvents()
EndEvent
