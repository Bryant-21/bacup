Function Fragment_Stage_0100_Item_00()
    Actor playerRef = myPlayer.GetActorReference()
    If playerRef && (playerRef.GetItemCount(SafeKey) > 0 || playerRef.GetValue(unlockedSafeValue) > 0.0)
        If !IsStageDone(9000)
            SetStage(9000)
        EndIf
    ElseIf !IsStageDone(110) && !IsStageDone(9000)
        SetStage(110)
    EndIf
EndFunction

Function Fragment_Stage_0110_Item_00()
    If !IsStageDone(9000)
        SetObjectiveDisplayed(10)
    EndIf
EndFunction

Function Fragment_Stage_9000_Item_00()
    Actor playerRef = myPlayer.GetActorReference()
    If playerRef && playerRef.GetItemCount(SafeKey) > 0
        playerRef.SetValue(hasKeyValue, 1.0)
    EndIf
    If IsObjectiveDisplayed(10)
        SetObjectiveCompleted(10)
    EndIf
    Stop()
EndFunction
