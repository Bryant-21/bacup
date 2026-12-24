Function Fragment_Stage_0020_Item_00()
    SetObjectiveDisplayed(20)
EndFunction

Function Fragment_Stage_0021_Item_00()
    If IsStageDone(22) && !IsStageDone(30)
        SetStage(30)
    EndIf
EndFunction

Function Fragment_Stage_0022_Item_00()
    If IsStageDone(21) && !IsStageDone(30)
        SetStage(30)
    EndIf
EndFunction

Function Fragment_Stage_0031_Item_00()
    SetObjectiveCompleted(30)
EndFunction

Function Fragment_Stage_0040_Item_00()
    SetObjectiveDisplayed(40)
EndFunction

Function Fragment_Stage_0050_Item_00()
    SetObjectiveCompleted(40)
    SetObjectiveDisplayed(50)
EndFunction

Function Fragment_Stage_0060_Item_00()
    SetObjectiveCompleted(50)
    SetObjectiveDisplayed(60)
EndFunction

Function Fragment_Stage_0100_Item_00()
    CompleteQuest()
    SetObjectiveCompleted(60)
    CompleteAllObjectives()
    Stop()
EndFunction

Function Fragment_Stage_0255_Item_00()
    Stop()
EndFunction

Function Fragment_Stage_0030_Item_00()
    SetObjectiveCompleted(20, True)
    If !IsStageDone(31)
        SetObjectiveDisplayed(30, True)
    EndIf
EndFunction
