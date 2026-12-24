Function Fragment_Stage_0200_Item_00()
    Game.GetPlayer().SetValue(ListenedToBroadcast, 1.0)
    If MQ01 != None && MQ01.IsRunning() && MQ01.IsStageDone(50) && !MQ01.IsStageDone(100)
        MQ01.SetStage(100)
    EndIf
EndFunction

Function Fragment_Stage_9999_Item_00()
    Stop()
EndFunction
