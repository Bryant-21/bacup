Function Fragment_Stage_0050_Item_00()
    If !IsStageDone(100)
        SetObjectiveDisplayed(10)
    EndIf
EndFunction

Event OnStageSet(Int auiStageID, Int auiItemID)
    If auiStageID == 100
        SetObjectiveCompleted(10)
    EndIf
EndEvent
