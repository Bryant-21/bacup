Function Fragment_End(Actor akActor)
    ; Astronaut_Instanced walks to the exit marker after stage 4100; arriving hands off to the
    ; EXITmarkerEND package (573B17), which is conditioned on stage 4200 ("Astronaut Leaves").
    Quest owningQuest = GetOwningQuest()
    If owningQuest && owningQuest.IsRunning() && !owningQuest.IsStageDone(4200)
        owningQuest.SetStage(4200)
    EndIf
EndFunction
