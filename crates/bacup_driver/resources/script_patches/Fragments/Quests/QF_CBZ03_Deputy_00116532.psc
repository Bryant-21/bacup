Function Fragment_Stage_0050_Item_00()
    SetObjectiveDisplayed(50)
EndFunction

Function Fragment_Stage_0100_Item_00()
    SetObjectiveCompleted(50)
    SetObjectiveDisplayed(100)

    If CBZ03_Pre_MiscQuestObjective
        CBZ03_Pre_MiscQuestObjective.SetStage(100)
    EndIf

    If Alias_MapMarker && Alias_MapMarker.GetReference()
        Alias_MapMarker.GetReference().AddToMap()
    EndIf
EndFunction

Function Fragment_Stage_0300_Item_00()
    Stop()
EndFunction

Event OnStageSet(Int auiStageID, Int auiItemID)
    If auiStageID == 200
        SetObjectiveCompleted(100, True)
        CancelTimer(1165321)
        StartTimer(20.0, 1165321)
    EndIf
EndEvent

Event OnTimer(Int aiTimerID)
    If aiTimerID == 1165321
        ; Stage 300 is the quest's only Stop(), and FO76 set it from the server-side
        ; broadcast that played the chief's congratulation on stage 200.
        If IsRunning() && IsStageDone(200) && !IsStageDone(300)
            SetStage(300)
        EndIf
    EndIf
EndEvent

Event OnQuestShutdown()
    CancelTimer(1165321)
EndEvent
