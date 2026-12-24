Function Fragment_Stage_0100_Item_00()
    ; The posters gate on this value and Mr. Clark's marketing-campaign line (INFO 5DB376) needs it at 1.
    Actor playerRef = Game.GetPlayer()
    If seenPosterValue != None && playerRef.GetValue(seenPosterValue) < 1.0
        playerRef.SetValue(seenPosterValue, 1.0)
    EndIf
    If !IsStageDone(200) && !IsStageDone(9000)
        SetStage(110)
    EndIf
EndFunction

Function Fragment_Stage_0110_Item_00()
    If IsStageDone(200) || IsStageDone(9000)
        Return
    EndIf
    SetObjectiveDisplayed(10)
EndFunction

Function Fragment_Stage_0200_Item_00()
    If IsStageDone(9000)
        Return
    EndIf
    SetObjectiveCompleted(10)
    SetStage(9000)
EndFunction

Function Fragment_Stage_9000_Item_00()
    Stop()
EndFunction
