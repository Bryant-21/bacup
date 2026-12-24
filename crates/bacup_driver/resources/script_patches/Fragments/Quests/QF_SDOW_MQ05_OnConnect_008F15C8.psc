Function Fragment_Stage_0100_Item_00()
    Actor playerRef = Game.GetPlayer()
    If MQ05 != None
        MQ05.SendStoryEvent(None, playerRef, playerRef)
    EndIf
    Stop()
EndFunction
