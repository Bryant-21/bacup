Function Fragment_Stage_0100_Item_00()
    Actor playerRef = myPlayer.GetActorReference()
    If playerRef && playerRef.GetItemCount(SafeKey) > 0
        playerRef.SetValue(hasKeyValue, 1.0)
    EndIf
    If !IsStageDone(110) && !IsStageDone(300) && !IsStageDone(9000)
        SetStage(110)
    EndIf
EndFunction

Function Fragment_Stage_0110_Item_00()
    If !IsStageDone(300) && !IsStageDone(9000)
        SetObjectiveDisplayed(10, True)
    EndIf
EndFunction

Function Fragment_Stage_0300_Item_00()
    Actor playerRef = myPlayer.GetActorReference()
    If playerRef
        playerRef.SetValue(unlockedSafeValue, 1.0)
        playerRef.SetValue(playerKnowsPasswordAV, 1.0)
    EndIf
    SetObjectiveCompleted(10)
    If !IsStageDone(9000)
        SetObjectiveDisplayed(20)
    EndIf
EndFunction

Function Fragment_Stage_9000_Item_00()
    SetObjectiveCompleted(20)
    Stop()
EndFunction
