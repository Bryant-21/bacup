Function Fragment_Stage_0100_Item_00()
    SetObjectiveDisplayed(100, True)
EndFunction

Function Fragment_Stage_0200_Item_00()
    CompleteAllObjectives()
    Stop()
EndFunction

Function Fragment_Stage_0300_Item_00()
    FailAllObjectives()
    Stop()
EndFunction

Function Fragment_Stage_1000_Item_00()
    If !IsStageDone(200) && !IsStageDone(300)
        SetStage(300)
    EndIf
EndFunction
