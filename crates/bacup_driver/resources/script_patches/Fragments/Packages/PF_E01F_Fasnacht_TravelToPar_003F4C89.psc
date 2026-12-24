Function Fragment_End(Actor akActor)
    If E01F_Fasnacht != None && E01F_Fasnacht.IsRunning() && E01F_Fasnacht.IsStageDone(6000) && !E01F_Fasnacht.IsStageDone(6100)
        E01F_Fasnacht.SetStage(6100)
    EndIf
EndFunction
