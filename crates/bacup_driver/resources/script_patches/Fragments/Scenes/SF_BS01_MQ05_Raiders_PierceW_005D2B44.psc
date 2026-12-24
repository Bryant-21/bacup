; Last phase of the War Room dialogue: stage 900 is "spoke to Pierce at the Crater" and completes objective 70.
Function Fragment_Action_13()
    Quest owningQuest = GetOwningQuest()
    If owningQuest == None
        Return
    EndIf
    If !owningQuest.IsStageDone(850)
        owningQuest.SetStage(850)
    EndIf
    If !owningQuest.IsStageDone(900)
        owningQuest.SetStage(900)
    EndIf
EndFunction
