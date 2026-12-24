Function Fragment_Stage_0010_Item_00()
    SetObjectiveDisplayed(10, True)
EndFunction

Function Fragment_Stage_0020_Item_00()
    If IsStageDone(30) && IsStageDone(40) && !IsStageDone(100)
        SetStage(100)
    EndIf
EndFunction

Function Fragment_Stage_0030_Item_00()
    If IsStageDone(20) && IsStageDone(40) && !IsStageDone(100)
        SetStage(100)
    EndIf
EndFunction

Function Fragment_Stage_0040_Item_00()
    If IsStageDone(20) && IsStageDone(30) && !IsStageDone(100)
        SetStage(100)
    EndIf
EndFunction

Function Fragment_Stage_0100_Item_00()
    Actor playerRef = Game.GetPlayer()
    If playerRef != None && FF20_MiscComplete != None
        playerRef.SetValue(FF20_MiscComplete, 1.0)
    EndIf
    CompleteAllObjectives()
    ; Let B21:QuestRewards process the stage 100 caps row.
    Utility.Wait(1.0)
    Stop()
EndFunction
