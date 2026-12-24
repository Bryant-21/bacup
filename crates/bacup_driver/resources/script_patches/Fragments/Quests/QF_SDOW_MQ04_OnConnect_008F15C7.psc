Function Fragment_Stage_0100_Item_00()
    Actor playerRef = Game.GetPlayer()
    If MQ04 != None
        MQ04.SendStoryEvent(None, playerRef, playerRef)
    EndIf
    Stop()
EndFunction
