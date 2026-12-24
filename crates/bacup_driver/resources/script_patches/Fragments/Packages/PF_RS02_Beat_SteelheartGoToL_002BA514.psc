Function Fragment_End(Actor akActor)
    Quest host = GetOwningQuest()
    If host != None && host.IsStageDone(1401) && !host.IsStageDone(5000) && !host.IsStageDone(5500)
        host.SetStage(5000)
    EndIf
EndFunction
