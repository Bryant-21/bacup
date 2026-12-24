Event OnQuestInit()
    If !IsStageDone(10) && !IsObjectiveDisplayed(10)
        SetObjectiveDisplayed(10, True)
    EndIf
EndEvent
