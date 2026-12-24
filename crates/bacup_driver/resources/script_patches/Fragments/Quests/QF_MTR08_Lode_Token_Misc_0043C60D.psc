Function Fragment_Stage_0100_Item_00()
    If !IsStageDone(110) && !IsStageDone(200)
        SetStage(110)
    EndIf
EndFunction

Function Fragment_Stage_0110_Item_00()
    SetObjectiveDisplayed(10, True)
EndFunction

Function Fragment_Stage_0200_Item_00()
    CompleteAllObjectives()
    Stop()
EndFunction
