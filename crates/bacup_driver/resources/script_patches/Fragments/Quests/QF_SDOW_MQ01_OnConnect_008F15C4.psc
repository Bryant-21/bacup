Function Fragment_Stage_0100_Item_00()
    Actor playerRef = Game.GetPlayer()
    If SQ00 != None
        SQ00.SendStoryEvent(None, playerRef, playerRef)
    EndIf
    If MQ01 != None
        MQ01.SendStoryEvent(None, playerRef, playerRef)
    EndIf
    Stop()
EndFunction
