Function Fragment_End(Actor akActor)
    Quest host = GetOwningQuest()
    If host == None || !host.IsRunning() || host.IsStopping() || host.IsStageDone(800) || host.IsStageDone(850) || akActor == None || akActor.IsDead()
        Return
    EndIf

    ; The movement package stops applying inside the destination radius. Interruptions also end packages.
    ReferenceAlias destinationAlias = host.GetAlias(21) as ReferenceAlias
    If destinationAlias != None
        ObjectReference destination = destinationAlias.GetReference()
        If destination != None && akActor.GetDistance(destination) <= 1000.0
            host.SetStage(800)
        EndIf
    EndIf
EndFunction
