Event OnQuestInit()
    If !IsStageDone(9999) && !IsObjectiveDisplayed(500) && !IsObjectiveCompleted(500) && !IsObjectiveFailed(500)
        SetObjectiveDisplayed(500)
    EndIf
EndEvent

Event OnStageSet(Int auiStageID, Int auiItemID)
    If auiStageID == 9999 && IsObjectiveDisplayed(500) && !IsObjectiveCompleted(500) && !IsObjectiveFailed(500)
        SetObjectiveCompleted(500)
    EndIf
EndEvent
