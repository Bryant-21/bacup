Function Fragment_End(Actor akActor)
    Quest host = GetOwningQuest()
    If host == None || !host.IsRunning() || host.IsStopping() || host.IsStageDone(800) || host.IsStageDone(850)
        Return
    EndIf
    If akActor == None || akActor.IsDead()
        Return
    EndIf
    ReferenceAlias destinationAlias = host.GetAlias(21) as ReferenceAlias
    If destinationAlias == None
        Return
    EndIf
    ObjectReference destination = destinationAlias.GetReference()
    If destination != None && akActor.GetDistance(destination) <= 1000.0
        host.SetStage(800)
    EndIf
EndFunction
