Function Fragment_End(Actor akActor)
    Quest host = GetOwningQuest()
    If host != None && host.IsStageDone(1000) && !host.IsStageDone(1100) && !host.IsStageDone(5500)
        host.SetStage(1100)
    EndIf
EndFunction
