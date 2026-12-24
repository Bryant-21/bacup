Function Fragment_Stage_0100_Item_00()
    Actor playerRef = Game.GetPlayer()
    SetObjectiveDisplayed(10)
    If playerRef.GetValue(ListenedToBroadcast) > 0.0
        SetStage(200)
    ElseIf Radio != None
        Radio.SendStoryEvent(None, playerRef, playerRef)
    EndIf
EndFunction

Function Fragment_Stage_0200_Item_00()
    SetObjectiveCompleted(10)
    SetObjectiveDisplayed(15)
    DefaultQuestOnKillManager manager = (Self as Quest) as DefaultQuestOnKillManager
    If manager != None
        manager.StartTrackingKills()
    EndIf
EndFunction

Function Fragment_Stage_0300_Item_00()
    If IsObjectiveDisplayed(15)
        SetObjectiveCompleted(15)
    EndIf
    If IsObjectiveDisplayed(20)
        SetObjectiveCompleted(20)
    EndIf
    SetStage(9000)
EndFunction

Function Fragment_Stage_9000_Item_00()
    ; Let the separate reward listener finish the preceding stage before shutdown.
    Utility.Wait(1.0)
    Stop()
EndFunction
