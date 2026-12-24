Function Fragment_End(Actor akActor)
    ; Emerson_Instanced walks to the exit marker after stage 3196; arriving hands off to the
    ; EXITmarkerEND package (573B16), which is conditioned on stage 4300 ("Emerson Leaves").
    Quest owningQuest = GetOwningQuest()
    If owningQuest && owningQuest.IsRunning() && !owningQuest.IsStageDone(4300)
        owningQuest.SetStage(4300)
    EndIf
EndFunction
