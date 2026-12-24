Function Fragment_Stage_0200_Item_00()
    Game.GetPlayer().SetValue(ListenedToBroadcast, 1.0)
    If MQ05 != None && MQ05.IsRunning() && MQ05.IsStageDone(100) && !MQ05.IsStageDone(200)
        MQ05.SetStage(200)
    EndIf
EndFunction

Function Fragment_Stage_9999_Item_00()
    Stop()
EndFunction
