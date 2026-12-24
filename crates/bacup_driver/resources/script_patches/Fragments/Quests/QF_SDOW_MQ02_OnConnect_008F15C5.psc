Function Fragment_Stage_0100_Item_00()
    Actor playerRef = Game.GetPlayer()
    If MQ02 != None
        MQ02.SendStoryEvent(None, playerRef, playerRef)
    EndIf
    Stop()
EndFunction
