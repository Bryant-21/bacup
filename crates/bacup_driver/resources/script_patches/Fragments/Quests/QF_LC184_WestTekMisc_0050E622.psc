Function Fragment_Stage_0010_Item_00()
    SetObjectiveDisplayed(10, True)
EndFunction

Function Fragment_Stage_0020_Item_00()
    If !IsStageDone(25)
        If Game.GetPlayer().GetItemCount(LC184_ResearchWingPassword) > 0
            SetStage(25)
        Else
            SetObjectiveDisplayed(20, True)
        EndIf
    EndIf
    LC184_CheckCompletion()
EndFunction

Function Fragment_Stage_0025_Item_00()
    SetObjectiveCompleted(20, True)
EndFunction

Function Fragment_Stage_0030_Item_00()
    LC184_CheckCompletion()
EndFunction

Function Fragment_Stage_0040_Item_00()
    LC184_CheckCompletion()
EndFunction

Function LC184_CheckCompletion()
    If IsStageDone(20) && IsStageDone(30) && IsStageDone(40) && !IsStageDone(100)
        SetStage(100)
    EndIf
EndFunction

Function Fragment_Stage_0100_Item_00()
    CompleteAllObjectives()
    Stop()
EndFunction
